//! Système de mise à jour in-app sans recompilation (Steam Frame ARM64 & Linux x86_64).
//!
//! Fonctionnement :
//! 1. Interroge l'API GitHub Releases (`bleackstorm/SteamFrame-FPV-Control-Center`) via `curl`.
//! 2. Sélectionne la version SemVer la plus récente selon le canal (Stable ou Stable + Pré-versions).
//! 3. Télécharge l'archive précompilée correspondant à l'architecture (`aarch64` ou `x86_64`),
//!    vérifie son empreinte `SHA256SUMS.txt` (si présente) ainsi que l'en-tête ELF du binaire.
//! 4. Sauvegarde l'exécutable courant en `.bak` (rollback) puis remplace le binaire de manière
//!    atomique (`rename` sur le même système de fichiers).

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const GITHUB_REPO: &str = "bleackstorm/SteamFrame-FPV-Control-Center";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub prerelease: bool,
    pub published_at: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_api_url: Option<String>,
    pub asset_size: u64,
    pub checksum_url: Option<String>,
    pub checksum_api_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate {
        checked_at: String,
        latest_tag: Option<String>,
    },
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Installing {
        info: ReleaseInfo,
        stage: String,
    },
    Installed {
        version: String,
        backup_available: bool,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct UpdateSnapshot {
    pub status: UpdateStatus,
    pub backup_available: bool,
    pub arch: &'static str,
    pub current_exe_display: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    #[serde(default)]
    url: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Clone)]
pub struct UpdateManager {
    state: Arc<Mutex<UpdateStatus>>,
    revision: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
}

impl UpdateManager {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateStatus::Idle)),
            revision: Arc::new(AtomicU64::new(0)),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Retourne uniquement le statut courant sous verrou (aucun syscall fichier — sûr pour la boucle VR).
    pub fn status_clone(&self) -> UpdateStatus {
        self.state.lock().clone()
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        let status = self.state.lock().clone();
        let current_exe = current_exe_path().ok();
        let backup_available = current_exe
            .as_deref()
            .map(|p| backup_path_for(p).exists())
            .unwrap_or(false);
        let current_exe_display = current_exe
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Inconnu".to_string());
        UpdateSnapshot {
            status,
            backup_available,
            arch: target_arch_token(),
            current_exe_display,
        }
    }

    fn set_status(state: &Arc<Mutex<UpdateStatus>>, rev: &Arc<AtomicU64>, next: UpdateStatus) {
        *state.lock() = next;
        rev.fetch_add(1, Ordering::Release);
    }

    /// Lance une vérification asynchrone des mises à jour sur un thread dédié.
    /// `silent_on_error`: si vrai (ex: check discret au démarrage hors-ligne), une erreur réseau
    /// remet l'état sur `Idle` au lieu d'afficher une erreur intrusive.
    pub fn check_async(
        &self,
        include_prereleases: bool,
        initial_delay: Option<Duration>,
        silent_on_error: bool,
    ) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let state = Arc::clone(&self.state);
        let rev = Arc::clone(&self.revision);
        let busy = Arc::clone(&self.busy);

        if !silent_on_error {
            Self::set_status(&state, &rev, UpdateStatus::Checking);
        }

        std::thread::spawn(move || {
            if let Some(delay) = initial_delay {
                std::thread::sleep(delay);
            }
            let arch = target_arch_token();
            let res = check_for_updates_blocking(CURRENT_VERSION, arch, include_prereleases);
            match res {
                Ok(Some(info)) => {
                    log::info!(
                        "[Updater] Nouvelle version disponible : {} (actuelle v{}, canal={})",
                        info.tag_name,
                        CURRENT_VERSION,
                        if info.prerelease { "pré-version" } else { "stable" }
                    );
                    Self::set_status(&state, &rev, UpdateStatus::Available(info));
                }
                Ok(None) => {
                    let now = chrono::Local::now().format("%H:%M:%S").to_string();
                    if !silent_on_error {
                        log::info!(
                            "[Updater] Application à jour (v{}, arch={}).",
                            CURRENT_VERSION,
                            arch
                        );
                        Self::set_status(
                            &state,
                            &rev,
                            UpdateStatus::UpToDate {
                                checked_at: now,
                                latest_tag: Some(format!("v{}", CURRENT_VERSION)),
                            },
                        );
                    }
                }
                Err(e) => {
                    if silent_on_error {
                        log::debug!("[Updater] Vérification silencieuse ignorée : {}", e);
                    } else {
                        log::warn!("[Updater] Échec vérification mises à jour : {}", e);
                        Self::set_status(&state, &rev, UpdateStatus::Error(e.to_string()));
                    }
                }
            }
            busy.store(false, Ordering::Release);
        });
    }

    /// Télécharge, vérifie et installe la mise à jour de manière atomique sans recompilation.
    pub fn download_and_install_async(&self, info: ReleaseInfo) {
        if self.busy.swap(true, Ordering::AcqRel) {
            log::warn!("[Updater] Une opération de mise à jour est déjà en cours.");
            return;
        }
        let state = Arc::clone(&self.state);
        let rev = Arc::clone(&self.revision);
        let busy = Arc::clone(&self.busy);

        Self::set_status(
            &state,
            &rev,
            UpdateStatus::Downloading {
                info: info.clone(),
                downloaded_bytes: 0,
                total_bytes: info.asset_size,
            },
        );

        std::thread::spawn(move || {
            let result = perform_download_and_install(&info, &state, &rev);
            match result {
                Ok(backup_available) => {
                    log::info!(
                        "[Updater] Mise à jour {} installée avec succès ! Redémarrage requis.",
                        info.tag_name
                    );
                    Self::set_status(
                        &state,
                        &rev,
                        UpdateStatus::Installed {
                            version: info.tag_name.clone(),
                            backup_available,
                        },
                    );
                }
                Err(e) => {
                    log::error!("[Updater] Échec de l'installation : {:#}", e);
                    Self::set_status(&state, &rev, UpdateStatus::Error(format!("{:#}", e)));
                }
            }
            busy.store(false, Ordering::Release);
        });
    }

    /// Restaure la sauvegarde `.bak` de la version précédente.
    pub fn rollback_async(&self) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let state = Arc::clone(&self.state);
        let rev = Arc::clone(&self.revision);
        let busy = Arc::clone(&self.busy);

        std::thread::spawn(move || {
            match rollback_current_exe() {
                Ok(()) => {
                    log::info!("[Updater] Version précédente (.bak) restaurée avec succès.");
                    Self::set_status(
                        &state,
                        &rev,
                        UpdateStatus::Installed {
                            version: "version précédente (.bak)".to_string(),
                            backup_available: true,
                        },
                    );
                }
                Err(e) => {
                    log::error!("[Updater] Échec restauration .bak : {:#}", e);
                    Self::set_status(&state, &rev, UpdateStatus::Error(format!("{:#}", e)));
                }
            }
            busy.store(false, Ordering::Release);
        });
    }
}

pub fn target_arch_token() -> &'static str {
    std::env::consts::ARCH
}

fn current_exe_path() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("Impossible de déterminer le chemin du binaire courant")?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

fn backup_path_for(exe_path: &Path) -> PathBuf {
    let mut name = exe_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "steamframe-fpv".into());
    name.push(".bak");
    exe_path.with_file_name(name)
}

fn parse_tag_version(tag: &str) -> Option<Version> {
    let cleaned = tag.trim().strip_prefix('v').or_else(|| tag.trim().strip_prefix('V')).unwrap_or(tag.trim());
    Version::parse(cleaned).ok()
}

fn select_best_release(
    releases: &[GithubRelease],
    current_version_str: &str,
    arch: &str,
    include_prereleases: bool,
) -> Result<Option<ReleaseInfo>> {
    let current = parse_tag_version(current_version_str)
        .ok_or_else(|| anyhow!("Version courante invalide : {}", current_version_str))?;
    let expected_suffix = format!("-linux-{}.tar.gz", arch);

    let mut best: Option<(Version, ReleaseInfo)> = None;

    for rel in releases {
        if rel.draft {
            continue;
        }
        let Some(ver) = parse_tag_version(&rel.tag_name) else {
            continue;
        };
        let is_pre = rel.prerelease || !ver.pre.is_empty();
        if is_pre && !include_prereleases {
            continue;
        }
        if ver <= current {
            continue;
        }
        let Some(asset) = rel
            .assets
            .iter()
            .find(|a| a.name.ends_with(&expected_suffix) && a.browser_download_url.starts_with("https://"))
        else {
            continue;
        };
        let checksum_asset = rel
            .assets
            .iter()
            .find(|a| a.name == "SHA256SUMS.txt" && a.browser_download_url.starts_with("https://"));
        let checksum_url = checksum_asset.map(|a| a.browser_download_url.clone());
        let checksum_api_url = checksum_asset
            .filter(|a| a.url.starts_with("https://"))
            .map(|a| a.url.clone());
        let asset_api_url = if asset.url.starts_with("https://") {
            Some(asset.url.clone())
        } else {
            None
        };

        let is_newer = best.as_ref().map(|(bv, _)| &ver > bv).unwrap_or(true);
        if is_newer {
            let info = ReleaseInfo {
                tag_name: rel.tag_name.clone(),
                version: ver.to_string(),
                name: rel
                    .name
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| rel.tag_name.clone()),
                body: rel.body.clone().unwrap_or_default().trim().to_string(),
                html_url: rel.html_url.clone(),
                prerelease: is_pre,
                published_at: rel.published_at.clone().unwrap_or_default(),
                asset_name: asset.name.clone(),
                asset_url: asset.browser_download_url.clone(),
                asset_api_url,
                asset_size: asset.size,
                checksum_url,
                checksum_api_url,
            };
            best = Some((ver, info));
        }
    }

    Ok(best.map(|(_, info)| info))
}

fn github_token_file_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("steamframe-fpv").join("github_token"));
        }
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(|h| PathBuf::from(h).join(".config").join("steamframe-fpv").join("github_token"))
}

fn read_token_from_file(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Recherche un token GitHub optionnel (pour les dépôts privés) :
/// 1. Variables d'environnement `STEAMFRAME_FPV_GITHUB_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN`
/// 2. Fichier `~/.config/steamframe-fpv/github_token`
fn resolve_github_token() -> Option<String> {
    for var in ["STEAMFRAME_FPV_GITHUB_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    github_token_file_path().and_then(|p| read_token_from_file(&p))
}

fn is_allowed_github_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.bytes().any(|b| b.is_ascii_control() || b == b' ' || b == b'"') {
        return false;
    }
    let host_port = rest.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    matches!(
        host.to_ascii_lowercase().as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "uploads.github.com"
            | "codeload.github.com"
    )
}

fn is_safe_asset_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && Path::new(name).file_name().and_then(|s| s.to_str()) == Some(name)
}

fn curl_fetch_text(
    url: &str,
    timeout_secs: u64,
    accept_header: &str,
    token: Option<&str>,
) -> Result<String> {
    if !is_allowed_github_url(url) {
        bail!("URL non autorisée ou non HTTPS refusée : {}", url);
    }
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "8",
        "--max-time",
        &timeout_secs.to_string(),
        "-H",
        &format!("Accept: {}", accept_header),
        "-H",
        "X-GitHub-Api-Version: 2022-11-28",
        "-H",
        &format!("User-Agent: SteamFrame-FPV/{}", CURRENT_VERSION),
    ]);
    let stdin_cfg = if let Some(tok) = token {
        if tok.bytes().any(|b| b.is_ascii_control() || b == b'"') {
            bail!("Token GitHub invalide (caractères de contrôle)");
        }
        cmd.args(["--config", "-"]);
        Some(format!("header = \"Authorization: Bearer {}\"\n", tok))
    } else {
        None
    };
    let mut child = cmd
        .arg(url)
        .stdin(if stdin_cfg.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Impossible de lancer `curl` (vérifiez que curl est installé)")?;
    if let Some(cfg_line) = stdin_cfg {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(cfg_line.as_bytes());
        }
    }
    let out = child
        .wait_with_output()
        .context("Échec d'attente du processus `curl`")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if token.is_none() && stderr.contains("404") {
            bail!(
                "Erreur HTTP 404 (dépôt GitHub privé ou introuvable). Ajoutez un token lecture-seule dans ~/.config/steamframe-fpv/github_token ou GITHUB_TOKEN."
            );
        }
        if stderr.is_empty() {
            bail!("Erreur HTTP / réseau (curl exit={})", out.status);
        }
        bail!("Erreur réseau : {}", stderr);
    }
    String::from_utf8(out.stdout).context("Réponse GitHub non UTF-8")
}

fn check_for_updates_blocking(
    current_version: &str,
    arch: &str,
    include_prereleases: bool,
) -> Result<Option<ReleaseInfo>> {
    let url = format!(
        "https://api.github.com/repos/{}/releases?per_page=20",
        GITHUB_REPO
    );
    let token = resolve_github_token();
    let raw = curl_fetch_text(&url, 15, "application/vnd.github+json", token.as_deref())?;
    let releases: Vec<GithubRelease> =
        serde_json::from_str(&raw).context("Impossible de parser la réponse JSON GitHub Releases")?;
    select_best_release(&releases, current_version, arch, include_prereleases)
}

fn parse_sha256sums(content: &str, asset_name: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let fname = parts.next()?.trim_start_matches('*');
        if fname == asset_name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("Ouverture {:?} impossible", path))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    Ok(hex)
}

fn download_file_with_progress(
    url: &str,
    dest: &Path,
    info: &ReleaseInfo,
    token: Option<&str>,
    use_octet_stream: bool,
    state: &Arc<Mutex<UpdateStatus>>,
    rev: &Arc<AtomicU64>,
) -> Result<()> {
    if !is_allowed_github_url(url) {
        bail!("URL de téléchargement non autorisée ou non HTTPS refusée");
    }
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
        "--max-time",
        "300",
        "-H",
        &format!("User-Agent: SteamFrame-FPV/{}", CURRENT_VERSION),
    ]);
    if use_octet_stream {
        cmd.args(["-H", "Accept: application/octet-stream"]);
    }
    let stdin_cfg = if let Some(tok) = token {
        if tok.bytes().any(|b| b.is_ascii_control() || b == b'"') {
            bail!("Token GitHub invalide (caractères de contrôle)");
        }
        cmd.args(["-H", "X-GitHub-Api-Version: 2022-11-28", "--config", "-"]);
        Some(format!("header = \"Authorization: Bearer {}\"\n", tok))
    } else {
        None
    };
    let mut child = cmd
        .arg("-o")
        .arg(dest)
        .arg(url)
        .stdin(if stdin_cfg.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("Impossible de lancer `curl` pour le téléchargement")?;
    if let Some(cfg_line) = stdin_cfg {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(cfg_line.as_bytes());
        }
    }

    let mut last_bytes = 0u64;
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                let mut err_buf = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut err_buf);
                }
                bail!(
                    "Échec du téléchargement ({}) : {}",
                    status,
                    err_buf.trim()
                );
            }
            break;
        }
        let downloaded = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        if downloaded != last_bytes {
            last_bytes = downloaded;
            UpdateManager::set_status(
                state,
                rev,
                UpdateStatus::Downloading {
                    info: info.clone(),
                    downloaded_bytes: downloaded,
                    total_bytes: info.asset_size,
                },
            );
        }
        std::thread::sleep(Duration::from_millis(120));
    }

    let final_size = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    if final_size == 0 {
        bail!("Archive téléchargée vide");
    }
    UpdateManager::set_status(
        state,
        rev,
        UpdateStatus::Downloading {
            info: info.clone(),
            downloaded_bytes: final_size,
            total_bytes: info.asset_size.max(final_size),
        },
    );
    Ok(())
}

fn find_extracted_binary(staging_dir: &Path) -> Option<PathBuf> {
    let direct = staging_dir.join("steamframe-fpv");
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(staging_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let nested = p.join("steamframe-fpv");
                if nested.is_file() {
                    return Some(nested);
                }
            }
        }
    }
    None
}

fn verify_elf_magic(path: &Path) -> Result<()> {
    let mut f = fs::File::open(path)?;
    let mut hdr = [0u8; 20];
    let n = f
        .read(&mut hdr)
        .context("Binaire extrait trop petit ou corrompu")?;
    if n < 4 || &hdr[..4] != b"\x7fELF" {
        bail!("Le fichier extrait n'est pas un exécutable Linux ELF valide");
    }
    if n >= 20 {
        let e_machine = u16::from_le_bytes([hdr[18], hdr[19]]);
        let expected_machine: Option<u16> = match target_arch_token() {
            "x86_64" => Some(0x003E),
            "arm64" => Some(0x00B7),
            _ => None,
        };
        if let Some(exp) = expected_machine {
            if e_machine != 0 && e_machine != exp {
                bail!(
                    "Architecture ELF incompatible (e_machine=0x{:04x}, attendu 0x{:04x})",
                    e_machine,
                    exp
                );
            }
        }
    }
    Ok(())
}

fn is_cargo_target_dir(exe_dir: &Path) -> bool {
    let dir_name = exe_dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let parent_name = exe_dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("");
    (dir_name == "release" || dir_name == "debug") && parent_name == "target"
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ftype = entry.file_type()?;
        if ftype.is_symlink() {
            log::warn!(
                "[Updater] Lien symbolique ignoré dans l'archive : {:?}",
                entry.path()
            );
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if ftype.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if ftype.is_file() {
            let tmp = dst_path.with_extension("tmp");
            fs::copy(&src_path, &tmp)?;
            if let Ok(meta) = fs::metadata(&src_path) {
                let _ = fs::set_permissions(&tmp, meta.permissions());
            }
            fs::rename(&tmp, &dst_path)?;
        }
    }
    Ok(())
}

/// Remplace atomiquement `target_exe` par `new_binary` après sauvegarde en `.bak`.
fn atomic_replace_binary(target_exe: &Path, new_binary: &Path) -> Result<bool> {
    verify_elf_magic(new_binary)?;
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| anyhow!("Dossier parent du binaire introuvable"))?;

    // 1. Sauvegarde de la version actuelle en `.bak` (pour rollback)
    let backup_path = backup_path_for(target_exe);
    let backup_tmp = target_dir.join(".steamframe-fpv.bak.tmp");
    let backup_ok = if target_exe.is_file() {
        fs::copy(target_exe, &backup_tmp)
            .and_then(|_| fs::rename(&backup_tmp, &backup_path))
            .is_ok()
    } else {
        false
    };

    // 2. Copie sur le même système de fichiers + chmod +x + rename atomique
    let staged_new = target_dir.join(".steamframe-fpv.new");
    fs::copy(new_binary, &staged_new).with_context(|| {
        format!(
            "Impossible de préparer le nouveau binaire dans {:?} (vérifiez les droits d'écriture)",
            target_dir
        )
    })?;
    fs::set_permissions(&staged_new, fs::Permissions::from_mode(0o755))?;
    fs::rename(&staged_new, target_exe)
        .with_context(|| format!("Échec du remplacement atomique de {:?}", target_exe))?;

    Ok(backup_ok)
}

fn rewrite_desktop_entry_paths(content: &str, install_dir: &Path) -> String {
    let dir_str = install_dir.display().to_string();
    let mut out = Vec::new();
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("Exec=") {
            let script = if rest.contains("launch_vr.sh") {
                "launch_vr.sh"
            } else {
                "launch.sh"
            };
            out.push(format!("Exec={}/{}", dir_str, script));
        } else if line.starts_with("Path=") {
            out.push(format!("Path={}", dir_str));
        } else if line.starts_with("Icon=") {
            out.push(format!("Icon={}/assets/icon.png", dir_str));
        } else {
            out.push(line.to_string());
        }
    }
    let mut joined = out.join("\n");
    if content.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn perform_download_and_install(
    info: &ReleaseInfo,
    state: &Arc<Mutex<UpdateStatus>>,
    rev: &Arc<AtomicU64>,
) -> Result<bool> {
    let target_exe = current_exe_path()?;
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| anyhow!("Dossier d'installation introuvable"))?;

    let staging_dir = target_dir.join(".steamframe-fpv-update-tmp");
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir).with_context(|| {
        format!(
            "Impossible de créer le dossier temporaire {:?} (droits insuffisants ?)",
            staging_dir
        )
    })?;

    // Assurer le nettoyage du dossier temporaire quoi qu'il arrive
    struct StagingGuard(PathBuf);
    impl Drop for StagingGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _guard = StagingGuard(staging_dir.clone());

    let token = resolve_github_token();
    let (download_url, use_api_asset) = match (token.as_deref(), info.asset_api_url.as_deref()) {
        (Some(_), Some(api_url)) => (api_url, true),
        _ => (info.asset_url.as_str(), false),
    };

    if !is_safe_asset_filename(&info.asset_name) {
        bail!("Nom d'archive invalide ou dangereux : {}", info.asset_name);
    }
    let archive_path = staging_dir.join(&info.asset_name);
    download_file_with_progress(
        download_url,
        &archive_path,
        info,
        token.as_deref(),
        use_api_asset,
        state,
        rev,
    )?;

    // Vérification SHA-256 si SHA256SUMS.txt est fourni par la release
    if info.checksum_url.is_some() || info.checksum_api_url.is_some() {
        UpdateManager::set_status(
            state,
            rev,
            UpdateStatus::Installing {
                info: info.clone(),
                stage: "Vérification SHA-256...".to_string(),
            },
        );
        let (sums_url, sums_accept) = match (token.as_deref(), info.checksum_api_url.as_deref()) {
            (Some(_), Some(api_url)) => (api_url, "application/octet-stream"),
            _ => (
                info.checksum_url.as_deref().unwrap_or_default(),
                "text/plain, */*",
            ),
        };
        let sums_txt = curl_fetch_text(sums_url, 15, sums_accept, token.as_deref())?;
        if let Some(expected) = parse_sha256sums(&sums_txt, &info.asset_name) {
            let actual = compute_file_sha256(&archive_path)?;
            if actual != expected {
                bail!(
                    "Empreinte SHA-256 invalide pour {} (attendu {}, obtenu {})",
                    info.asset_name,
                    expected,
                    actual
                );
            }
            log::info!("[Updater] Empreinte SHA-256 vérifiée OK ({})", &actual[..12]);
        } else {
            bail!(
                "SHA256SUMS.txt ne contient aucune empreinte pour {} — installation annulée par sécurité",
                info.asset_name
            );
        }
    }

    // Extraction de l'archive tar.gz
    UpdateManager::set_status(
        state,
        rev,
        UpdateStatus::Installing {
            info: info.clone(),
            stage: "Extraction de l'archive...".to_string(),
        },
    );
    let extract_dir = staging_dir.join("extracted");
    fs::create_dir_all(&extract_dir)?;
    let tar_out = Command::new("tar")
        .arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&extract_dir)
        .output()
        .context("Impossible de lancer `tar` pour extraire la mise à jour")?;
    if !tar_out.status.success() {
        bail!(
            "Échec extraction tar : {}",
            String::from_utf8_lossy(&tar_out.stderr).trim()
        );
    }

    let extracted_bin = find_extracted_binary(&extract_dir)
        .ok_or_else(|| anyhow!("Binaire `steamframe-fpv` introuvable dans l'archive"))?;

    UpdateManager::set_status(
        state,
        rev,
        UpdateStatus::Installing {
            info: info.clone(),
            stage: "Remplacement atomique du binaire...".to_string(),
        },
    );
    let backup_ok = atomic_replace_binary(&target_exe, &extracted_bin)?;

    // En installation release autonome (hors dossier cargo target/), mettre aussi à jour scripts et lanceurs
    if !is_cargo_target_dir(target_dir) {
        if let Some(extracted_root) = extracted_bin.parent() {
            for fname in ["install.sh", "launch.sh", "launch_vr.sh"] {
                let src = extracted_root.join(fname);
                if src.is_file() {
                    let dst = target_dir.join(fname);
                    let tmp = target_dir.join(format!(".{}.tmp", fname));
                    if fs::copy(&src, &tmp).is_ok() {
                        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
                        let _ = fs::rename(&tmp, &dst);
                    }
                }
            }
            for fname in ["steamframe-fpv.desktop", "steamframe-fpv-vr.desktop"] {
                let src = extracted_root.join(fname);
                if let Ok(content) = fs::read_to_string(&src) {
                    let rewritten = rewrite_desktop_entry_paths(&content, target_dir);
                    let dst = target_dir.join(fname);
                    let tmp = target_dir.join(format!(".{}.tmp", fname));
                    if fs::write(&tmp, rewritten).is_ok() {
                        let _ = fs::rename(&tmp, &dst);
                    }
                }
            }
            for dir_name in ["scripts", "assets"] {
                let src_dir = extracted_root.join(dir_name);
                if src_dir.is_dir() {
                    let _ = copy_dir_recursive(&src_dir, &target_dir.join(dir_name));
                }
            }
        }
    }

    Ok(backup_ok)
}

fn rollback_current_exe() -> Result<()> {
    let target_exe = current_exe_path()?;
    let backup_path = backup_path_for(&target_exe);
    if !backup_path.is_file() {
        bail!("Aucune sauvegarde .bak disponible");
    }
    verify_elf_magic(&backup_path)?;
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| anyhow!("Dossier parent introuvable"))?;
    let staged = target_dir.join(".steamframe-fpv.rollback.tmp");
    fs::copy(&backup_path, &staged)?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    fs::rename(&staged, &target_exe)?;
    Ok(())
}

/// Lance une nouvelle instance de l'application (à appeler juste avant la fermeture propre).
pub fn spawn_relaunch_process() -> Result<()> {
    let exe = current_exe_path()?;
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Si un script launch.sh est présent juste à côté du binaire, on le préfère pour conserver
    // LD_LIBRARY_PATH / GST_REGISTRY propres sur SteamOS.
    if let Some(dir) = exe.parent() {
        let launch_sh = dir.join("launch.sh");
        if launch_sh.is_file() {
            Command::new("bash")
                .arg(&launch_sh)
                .args(&args)
                .current_dir(dir)
                .stdin(Stdio::null())
                .spawn()
                .with_context(|| format!("Impossible de relancer {:?}", launch_sh))?;
            return Ok(());
        }
    }

    Command::new(&exe)
        .args(&args)
        .stdin(Stdio::null())
        .spawn()
        .with_context(|| format!("Impossible de relancer {:?}", exe))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_releases() -> Vec<GithubRelease> {
        vec![
            GithubRelease {
                tag_name: "v0.5.0-beta.1".to_string(),
                name: Some("v0.5.0 Beta 1".to_string()),
                body: Some("Nouveautés bêta".to_string()),
                html_url: "https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases/tag/v0.5.0-beta.1".to_string(),
                draft: false,
                prerelease: true,
                published_at: Some("2026-12-18T12:00:00Z".to_string()),
                assets: vec![
                    GithubAsset {
                        name: "steamframe-fpv-v0.5.0-beta.1-linux-aarch64.tar.gz".to_string(),
                        url: "https://api.github.com/repos/bleackstorm/SteamFrame-FPV-Control-Center/releases/assets/101".to_string(),
                        browser_download_url: "https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases/download/v0.5.0-beta.1/steamframe-fpv-v0.5.0-beta.1-linux-aarch64.tar.gz".to_string(),
                        size: 12_000_000,
                    },
                    GithubAsset {
                        name: "SHA256SUMS.txt".to_string(),
                        url: "https://api.github.com/repos/bleackstorm/SteamFrame-FPV-Control-Center/releases/assets/102".to_string(),
                        browser_download_url: "https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases/download/v0.5.0-beta.1/SHA256SUMS.txt".to_string(),
                        size: 256,
                    },
                ],
            },
            GithubRelease {
                tag_name: "v0.4.2".to_string(),
                name: Some("v0.4.2 Stable".to_string()),
                body: Some("Correctifs stables".to_string()),
                html_url: "https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases/tag/v0.4.2".to_string(),
                draft: false,
                prerelease: false,
                published_at: Some("2026-12-10T12:00:00Z".to_string()),
                assets: vec![
                    GithubAsset {
                        name: "steamframe-fpv-v0.4.2-linux-aarch64.tar.gz".to_string(),
                        url: "https://api.github.com/repos/bleackstorm/SteamFrame-FPV-Control-Center/releases/assets/201".to_string(),
                        browser_download_url: "https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases/download/v0.4.2/steamframe-fpv-v0.4.2-linux-aarch64.tar.gz".to_string(),
                        size: 11_500_000,
                    },
                    GithubAsset {
                        name: "steamframe-fpv-v0.4.2-linux-x86_64.tar.gz".to_string(),
                        url: "https://api.github.com/repos/bleackstorm/SteamFrame-FPV-Control-Center/releases/assets/202".to_string(),
                        browser_download_url: "https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases/download/v0.4.2/steamframe-fpv-v0.4.2-linux-x86_64.tar.gz".to_string(),
                        size: 11_800_000,
                    },
                ],
            },
            GithubRelease {
                tag_name: "v0.4.0".to_string(),
                name: Some("v0.4.0".to_string()),
                body: None,
                html_url: String::new(),
                draft: false,
                prerelease: false,
                published_at: None,
                assets: vec![],
            },
        ]
    }

    #[test]
    fn test_select_stable_vs_prerelease() {
        let releases = sample_releases();

        // Canal Stable uniquement : doit choisir v0.4.2 et ignorer v0.5.0-beta.1
        let stable = select_best_release(&releases, "0.4.0", "aarch64", false)
            .unwrap()
            .expect("v0.4.2 attendue");
        assert_eq!(stable.tag_name, "v0.4.2");
        assert!(!stable.prerelease);
        assert!(stable.asset_name.ends_with("linux-aarch64.tar.gz"));

        // Canal Stable + Pré-versions : doit choisir v0.5.0-beta.1 sur aarch64
        let beta = select_best_release(&releases, "0.4.0", "aarch64", true)
            .unwrap()
            .expect("v0.5.0-beta.1 attendue");
        assert_eq!(beta.tag_name, "v0.5.0-beta.1");
        assert!(beta.prerelease);
        assert!(beta.checksum_url.is_some());

        // Sur x86_64, v0.5.0-beta.1 n'a pas d'asset x86_64 -> doit retomber sur v0.4.2
        let x86 = select_best_release(&releases, "0.4.0", "x86_64", true)
            .unwrap()
            .expect("v0.4.2 attendue pour x86_64");
        assert_eq!(x86.tag_name, "v0.4.2");

        // Déjà en v0.4.2 sur canal stable -> aucune mise à jour
        assert!(select_best_release(&releases, "0.4.2", "aarch64", false)
            .unwrap()
            .is_none());
    }

    #[test]
    fn test_sha256sums_parse_and_compute() {
        let tmp = std::env::temp_dir().join("steamframe_updater_sha_test.bin");
        fs::write(&tmp, b"steamframe-fpv-test-payload").unwrap();
        let hash = compute_file_sha256(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        let sums = format!(
            "0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz\n\
             {}  steamframe-fpv-v0.5.0-linux-aarch64.tar.gz\n",
            hash
        );
        assert_eq!(
            parse_sha256sums(&sums, "steamframe-fpv-v0.5.0-linux-aarch64.tar.gz").as_deref(),
            Some(hash.as_str())
        );
        assert!(parse_sha256sums(&sums, "missing.tar.gz").is_none());
    }

    #[test]
    fn test_atomic_replace_and_backup() {
        let dir = std::env::temp_dir().join("steamframe_updater_swap_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("steamframe-fpv");
        let new_bin = dir.join("candidate");
        fs::write(&target, b"\x7fELF-old-binary").unwrap();
        fs::write(&new_bin, b"\x7fELF-new-binary").unwrap();

        let backup_ok = atomic_replace_binary(&target, &new_bin).unwrap();
        assert!(backup_ok);
        assert_eq!(fs::read(&target).unwrap(), b"\x7fELF-new-binary");
        assert_eq!(fs::read(backup_path_for(&target)).unwrap(), b"\x7fELF-old-binary");

        // Rejeter un fichier qui n'est pas un ELF
        let bad_bin = dir.join("not_elf");
        fs::write(&bad_bin, b"<html>404</html>").unwrap();
        assert!(atomic_replace_binary(&target, &bad_bin).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_api_asset_urls_and_desktop_rewrite() {
        let releases = sample_releases();
        let beta = select_best_release(&releases, "0.4.0", "aarch64", true)
            .unwrap()
            .expect("v0.5.0-beta.1 attendue");
        assert_eq!(
            beta.asset_api_url.as_deref(),
            Some("https://api.github.com/repos/bleackstorm/SteamFrame-FPV-Control-Center/releases/assets/101")
        );
        assert_eq!(
            beta.checksum_api_url.as_deref(),
            Some("https://api.github.com/repos/bleackstorm/SteamFrame-FPV-Control-Center/releases/assets/102")
        );

        let desktop_vr = "[Desktop Entry]\nName=SteamFrame FPV (Mode VR)\nExec=/home/deck/projects/steamframe_fpv/launch_vr.sh\nPath=/home/deck/projects/steamframe_fpv\nIcon=/home/deck/projects/steamframe_fpv/assets/icon.png\n";
        let rewritten = rewrite_desktop_entry_paths(desktop_vr, Path::new("/opt/steamframe-fpv"));
        assert!(rewritten.contains("Exec=/opt/steamframe-fpv/launch_vr.sh\n"));
        assert!(rewritten.contains("Path=/opt/steamframe-fpv\n"));
        assert!(rewritten.contains("Icon=/opt/steamframe-fpv/assets/icon.png\n"));

        let tok_file = std::env::temp_dir().join("steamframe_updater_token_test.txt");
        fs::write(&tok_file, "  github_pat_example_123 \n").unwrap();
        assert_eq!(
            read_token_from_file(&tok_file).as_deref(),
            Some("github_pat_example_123")
        );
        let _ = fs::remove_file(&tok_file);
    }
}
