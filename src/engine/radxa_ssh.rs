use crate::engine::vr_menu::VrMenuState;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

/// IP par défaut du VTX OpenIPC (RunCam WiFiLink 2) via le tunnel IP `wfb-ng` (`gs-wfb`).
pub const VTX_TUNNEL_IP: &str = "10.5.0.10";

/// Mode de puissance d'émission du VTX OpenIPC (à chaud uniquement, ou Adaptive Link `AUTO`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VtxTxPowerMode {
    Auto,
    Manual(u8),
}

impl Default for VtxTxPowerMode {
    fn default() -> Self {
        Self::Manual(15)
    }
}

impl VtxTxPowerMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Manual(1) => "1 (BUR)",
            Self::Manual(15) => "15 (APP)",
            Self::Manual(25) => "25",
            Self::Manual(35) => "35",
            Self::Manual(45) => "45",
            Self::Manual(55) => "55 (MAX)",
            Self::Manual(_) => "MANUEL",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Manual(1) => "1 • Bureau",
            Self::Manual(15) => "15 • Appart",
            Self::Manual(25) => "25",
            Self::Manual(35) => "35",
            Self::Manual(45) => "45",
            Self::Manual(55) => "55 • Max",
            Self::Manual(_) => "Manuel",
        }
    }
}

/// Paliers de puissance VTX disponibles (échelle RTL8812EU : `txpower * 50 mBm`, appliqué à chaud).
pub const VTX_TX_POWER_PRESETS: &[VtxTxPowerMode] = &[
    VtxTxPowerMode::Auto,
    VtxTxPowerMode::Manual(1),
    VtxTxPowerMode::Manual(15),
    VtxTxPowerMode::Manual(25),
    VtxTxPowerMode::Manual(35),
    VtxTxPowerMode::Manual(45),
    VtxTxPowerMode::Manual(55),
];

const SSH_EXEC_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn run_ssh_with_timeout(args: &[&str]) -> std::result::Result<(), String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let mut child = Command::new("ssh")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("erreur exécution ssh: {}", e))?;

    let deadline = Instant::now() + SSH_EXEC_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                let mut err_buf = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut err_buf);
                }
                return Err(format!("exit={}: {}", status, err_buf.trim()));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timeout SSH ({} s)", SSH_EXEC_TIMEOUT.as_secs()));
                }
                thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("erreur attente ssh: {}", e));
            }
        }
    }
}

/// Exécute de façon synchrone la mise à jour du canal 5.8 GHz sur la Radxa Zero 3W via SSH sécurisé.
pub fn apply_radxa_wifi_channel_ssh(ch: u16, ip: std::net::IpAddr) -> std::result::Result<(), String> {
    // Vérifie qu'au moins la mise à jour config ou `iw` réussit (exit != 0 si tout échoue)
    let remote_cmd = format!(
        "ok=0; \
         if [ -f /etc/wifibroadcast.cfg ]; then sed -i 's/^wifi_channel.*/wifi_channel = {ch}/' /etc/wifibroadcast.cfg && ok=1; fi; \
         if [ -f /etc/wfb.conf ]; then sed -i 's/^channel=.*/channel={ch}/' /etc/wfb.conf && ok=1; fi; \
         for iface in wlan0 wlx*; do if [ -d \"/sys/class/net/$iface\" ]; then iw dev \"$iface\" set channel {ch} HT20 2>/dev/null && ok=1; fi; done; \
         [ \"$ok\" -eq 1 ]"
    );

    let target = format!("root@{}", ip);
    run_ssh_with_timeout(&[
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=2",
        "-o",
        "ServerAliveInterval=2",
        "-o",
        "ServerAliveCountMax=2",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "--",
        &target,
        &remote_cmd,
    ])
}

/// Applique à chaud la puissance d'émission (`iw wlan0 set txpower fixed ...`) ou le mode `AUTO`
/// (`alink_drone`) sur le VTX OpenIPC (`10.5.0.10`) en rebondissant via la Radxa Zero 3W.
/// Ne modifie pas `/etc/wfb.yaml` afin de garantir un redémarrage à puissance sûre sur bureau.
pub fn apply_vtx_txpower_ssh(
    mode: VtxTxPowerMode,
    radxa_ip: std::net::IpAddr,
) -> std::result::Result<(), String> {
    let vtx_cmd = match mode {
        VtxTxPowerMode::Auto => {
            // Pas de guillemets simples internes car `vtx_cmd` est entouré de '...' sur la Radxa
            "killall alink_drone 2>/dev/null || true; \
             if [ -f /etc/alink.conf ]; then sed -i \"s/^power_level_0_to_4=0$/power_level_0_to_4=3/\" /etc/alink.conf; fi; \
             nohup /usr/bin/alink_drone >/dev/null 2>&1 </dev/null & \
             sleep 0.2; pidof alink_drone >/dev/null"
                .to_string()
        }
        VtxTxPowerMode::Manual(pwr) => {
            let clamped = pwr.clamp(1, 58) as u32;
            let mbm = clamped * 50;
            format!(
                "killall alink_drone 2>/dev/null || true; \
                 iw wlan0 set txpower fixed {mbm}"
            )
        }
    };

    let radxa_hop_cmd = format!(
        "ssh -o BatchMode=yes -o ConnectTimeout=2 -o ServerAliveInterval=2 -o ServerAliveCountMax=2 -o StrictHostKeyChecking=accept-new -- root@{VTX_TUNNEL_IP} '{vtx_cmd}'"
    );

    let target = format!("root@{}", radxa_ip);
    run_ssh_with_timeout(&[
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=3",
        "-o",
        "ServerAliveInterval=2",
        "-o",
        "ServerAliveCountMax=2",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "--",
        &target,
        &radxa_hop_cmd,
    ])
}

/// Lance en arrière-plan la mise à jour du canal 5.8 GHz sur la Radxa Zero 3W via SSH sécurisé.
/// Protégé par un verrou atomique `ssh_busy` pour empêcher les exécutions concurrentes.
pub fn spawn_apply_radxa_channel(
    ch: u16,
    ip_str: String,
    menu_ref: Arc<Mutex<VrMenuState>>,
    ssh_busy: Arc<AtomicBool>,
) {
    if ssh_busy.swap(true, Ordering::AcqRel) {
        menu_ref.lock().set_feedback("SSH DEJA EN COURS", true);
        return;
    }
    let guard = BusyGuard(ssh_busy);

    let Ok(ip) = ip_str.trim().parse::<std::net::IpAddr>() else {
        menu_ref.lock().set_feedback("IP RADXA INVALIDE", true);
        return;
    };

    menu_ref.lock().set_feedback("ENVOI CANAL SSH...", false);

    let menu_bg = Arc::clone(&menu_ref);
    if let Err(e) = thread::Builder::new()
        .name("radxa-ssh-ch".into())
        .spawn(move || {
            let _guard = guard;
            let res = apply_radxa_wifi_channel_ssh(ch, ip);
            match res {
                Ok(()) => {
                    log::info!("[Menu VR] Canal 5.8GHz {} appliqué sur Radxa {}", ch, ip);
                    menu_bg.lock().set_feedback("CANAL RADXA OK", false);
                }
                Err(err_msg) => {
                    log::warn!("[Menu VR] Échec SSH canal Radxa ({})", err_msg);
                    menu_bg.lock().set_feedback("ECHEC SSH RADXA", true);
                }
            }
        })
    {
        log::warn!("[Menu VR] Échec spawn thread SSH canal : {}", e);
        menu_ref.lock().set_feedback("ECHEC THREAD SSH", true);
    }
}

/// Lance en arrière-plan le réglage à chaud de la puissance VTX (ou mode `AUTO`) via Radxa -> VTX.
pub fn spawn_apply_vtx_txpower(
    mode: VtxTxPowerMode,
    ip_str: String,
    menu_ref: Arc<Mutex<VrMenuState>>,
    ssh_busy: Arc<AtomicBool>,
) {
    if ssh_busy.swap(true, Ordering::AcqRel) {
        menu_ref.lock().set_feedback("SSH DEJA EN COURS", true);
        return;
    }
    let guard = BusyGuard(ssh_busy);

    let Ok(ip) = ip_str.trim().parse::<std::net::IpAddr>() else {
        menu_ref.lock().set_feedback("IP RADXA INVALIDE", true);
        return;
    };

    menu_ref.lock().set_feedback("ENVOI VTX PWR...", false);

    let menu_bg = Arc::clone(&menu_ref);
    if let Err(e) = thread::Builder::new()
        .name("radxa-ssh-vtx".into())
        .spawn(move || {
            let _guard = guard;
            let res = apply_vtx_txpower_ssh(mode, ip);
            match res {
                Ok(()) => {
                    log::info!(
                        "[Menu VR] Puissance VTX ({}) appliquée à chaud via Radxa {}",
                        mode.label(),
                        ip
                    );
                    let msg = match mode {
                        VtxTxPowerMode::Auto => "VTX AUTO (ALINK) OK".to_string(),
                        VtxTxPowerMode::Manual(p) => format!("VTX PWR {} OK", p),
                    };
                    menu_bg.lock().set_feedback(msg, false);
                }
                Err(err_msg) => {
                    log::warn!("[Menu VR] Échec SSH puissance VTX ({})", err_msg);
                    menu_bg.lock().set_feedback("ECHEC SSH VTX", true);
                }
            }
        })
    {
        log::warn!("[Menu VR] Échec spawn thread SSH VTX : {}", e);
        menu_ref.lock().set_feedback("ECHEC THREAD SSH", true);
    }
}
