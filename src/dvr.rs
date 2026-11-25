use anyhow::{Context, Result};
use chrono::Local;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Plafond mémoire de la file `appsrc` DVR (32 Mo) pour empêcher tout OOM si le stockage ralentit.
const DVR_MAX_QUEUE_BYTES: u64 = 32 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvrContainer {
    Mkv,
    Mp4,
}

impl DvrContainer {
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("mp4") {
            Self::Mp4
        } else {
            Self::Mkv
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            Self::Mkv => "mkv",
            Self::Mp4 => "mp4",
        }
    }

    pub fn muxer_element(&self) -> &'static str {
        match self {
            Self::Mkv => "matroskamux",
            // fMP4 (fragment-duration=2000) est déjà résistant aux coupures sans réécriture `faststart` à l'EOS
            Self::Mp4 => "mp4mux fragment-duration=2000",
        }
    }
}

/// Mode d'enregistrement DVR
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvrMode {
    /// Copie directe du flux compressé H.264/H.265 (Zéro-CPU, qualité 1:1 d'origine)
    StreamCopy,
    /// Enregistrement de la trame compositée (avec OSD et correction optique)
    CompositedOsd,
}

impl DvrMode {
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("osd") || s.eq_ignore_ascii_case("composited") {
            Self::CompositedOsd
        } else {
            Self::StreamCopy
        }
    }

    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            Self::StreamCopy => "Flux Natif (Zéro-CPU)",
            Self::CompositedOsd => "Avec OSD incrusté",
        }
    }
}

/// Enregistreur vidéo DVR asynchrone basé sur GStreamer
pub struct DvrRecorder {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    file_path: PathBuf,
    mode: DvrMode,
    start_time: Instant,
    bytes_written: Arc<AtomicU64>,
    frames_recorded: Arc<AtomicU64>,
    is_recording: Arc<AtomicBool>,
}

impl DvrRecorder {
    /// Démarre un enregistrement en mode copie de flux direct H.264 / H.265 (Zéro-CPU)
    pub fn start_stream_copy(
        dir: &str,
        container: DvrContainer,
        codec: &str,
    ) -> Result<Arc<Self>> {
        gst::init().context("Échec d'initialisation GStreamer pour le DVR")?;

        fs::create_dir_all(dir)
            .with_context(|| format!("Impossible de créer le répertoire DVR '{}'", dir))?;

        let file_path = Self::generate_filepath(dir, container);

        let codec_lower = codec.to_lowercase();
        let is_h264 = codec_lower == "h264";
        let parser = if is_h264 { "h264parse" } else { "h265parse" };
        let caps = if is_h264 {
            "video/x-h264,stream-format=byte-stream"
        } else {
            "video/x-h265,stream-format=byte-stream"
        };
        let muxer = container.muxer_element();

        let pipeline_str = format!(
            "appsrc name=dvr_src is-live=true format=time do-timestamp=true max-bytes={DVR_MAX_QUEUE_BYTES} caps={caps} ! \
             {parser} config-interval=-1 ! \
             {muxer} ! \
             filesink name=dvr_sink sync=false"
        );

        log::info!(
            "[DVR] Démarrage enregistrement StreamCopy ({}) -> {:?}",
            codec.to_uppercase(),
            file_path
        );

        Self::launch(pipeline_str, file_path, DvrMode::StreamCopy)
    }

    /// Démarre un enregistrement en mode incrustation OSD (sonde encodeur H.264 matériel puis repli x264enc)
    pub fn start_composited_osd(
        dir: &str,
        container: DvrContainer,
        width: u32,
        height: u32,
    ) -> Result<Arc<Self>> {
        gst::init().context("Échec d'initialisation GStreamer pour le DVR")?;

        fs::create_dir_all(dir)
            .with_context(|| format!("Impossible de créer le répertoire DVR '{}'", dir))?;

        let file_path = Self::generate_filepath(dir, container);
        let muxer = container.muxer_element();

        let make_pipeline = |encoder: &str| {
            format!(
                "appsrc name=dvr_src is-live=true format=time do-timestamp=true max-bytes={DVR_MAX_QUEUE_BYTES} \
                 caps=video/x-raw,format=RGBA,width={width},height={height},framerate=0/1 ! \
                 videoconvert ! \
                 {encoder} ! \
                 h264parse config-interval=-1 ! \
                 {muxer} ! \
                 filesink name=dvr_sink sync=false"
            )
        };

        // En production, tenter un encodeur matériel (v4l2h264enc / vah264enc) avant x264enc CPU
        #[cfg(not(test))]
        for &(factory, desc) in &[
            ("v4l2h264enc", "v4l2h264enc"),
            ("vah264enc", "vah264enc bitrate=8000"),
        ] {
            if gst::ElementFactory::find(factory).is_some() {
                if let Ok(rec) = Self::launch(make_pipeline(desc), file_path.clone(), DvrMode::CompositedOsd) {
                    log::info!(
                        "[DVR] Démarrage enregistrement OSD HW ({factory}, {width}x{height} VFR) -> {:?}",
                        file_path
                    );
                    return Ok(rec);
                }
            }
        }

        let pipeline_str = make_pipeline(
            "x264enc tune=zerolatency speed-preset=ultrafast bitrate=8000 key-int-max=60",
        );

        log::info!(
            "[DVR] Démarrage enregistrement OSD ({width}x{height} VFR) -> {:?}",
            file_path
        );

        Self::launch(pipeline_str, file_path, DvrMode::CompositedOsd)
    }

    fn launch(pipeline_str: String, file_path: PathBuf, mode: DvrMode) -> Result<Arc<Self>> {
        let element = gst::parse::launch(&pipeline_str).map_err(|e| {
            log::error!("[DVR] Erreur pipeline GStreamer : {} (Cmd: {})", e, pipeline_str);
            anyhow::anyhow!("Erreur pipeline DVR : {}", e)
        })?;

        let pipeline = element
            .dynamic_cast::<gst::Pipeline>()
            .map_err(|_| anyhow::anyhow!("L'élément DVR n'est pas un Pipeline"))?;

        let appsrc = pipeline
            .by_name("dvr_src")
            .context("Appsrc 'dvr_src' introuvable dans le pipeline DVR")?
            .dynamic_cast::<gst_app::AppSrc>()
            .map_err(|_| anyhow::anyhow!("Impossible de convertir dvr_src en AppSrc"))?;

        let filesink = pipeline
            .by_name("dvr_sink")
            .context("Filesink 'dvr_sink' introuvable dans le pipeline DVR")?;
        let path_str = file_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Chemin DVR invalide"))?;
        filesink.set_property("location", path_str);

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| anyhow::anyhow!("Impossible de démarrer le pipeline DVR : {}", e))?;

        Ok(Arc::new(Self {
            pipeline,
            appsrc,
            file_path,
            mode,
            start_time: Instant::now(),
            bytes_written: Arc::new(AtomicU64::new(0)),
            frames_recorded: Arc::new(AtomicU64::new(0)),
            is_recording: Arc::new(AtomicBool::new(true)),
        }))
    }

    /// Génère un nom de fichier horodaté `fpv_YYYYMMDD_HHMMSS.<ext>` sans écrasement
    pub fn generate_filepath(dir: &str, container: DvrContainer) -> PathBuf {
        let now = Local::now();
        let stamp = now.format("%Y%m%d_%H%M%S");
        let ext = container.extension();
        let base_dir = Path::new(dir);
        let candidate = base_dir.join(format!("fpv_{}.{}", stamp, ext));
        if !candidate.exists() {
            return candidate;
        }
        for n in 1..1000 {
            let numbered = base_dir.join(format!("fpv_{}_{}.{}", stamp, n, ext));
            if !numbered.exists() {
                return numbered;
            }
        }
        candidate
    }

    pub fn mode(&self) -> DvrMode {
        self.mode
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn elapsed_secs(&self) -> u64 {
        self.start_time.elapsed().as_secs()
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written.load(Ordering::Relaxed)
    }

    pub fn frames_recorded(&self) -> u64 {
        self.frames_recorded.load(Ordering::Relaxed)
    }

    #[allow(dead_code)]
    pub fn is_recording(&self) -> bool {
        self.is_recording.load(Ordering::Relaxed)
    }

    /// Sonde le bus GStreamer (non-bloquant) et rafraîchit la taille réelle du fichier sur disque.
    fn poll_health_and_size(&self) {
        if let Some(bus) = self.pipeline.bus() {
            while let Some(msg) = bus.pop() {
                use gst::MessageView;
                match msg.view() {
                    MessageView::Error(err) => {
                        log::error!(
                            "[DVR] Erreur pipeline en cours d'enregistrement ({:?}) : {} — arrêt DVR.",
                            self.file_path,
                            err.error()
                        );
                        self.is_recording.store(false, Ordering::Release);
                        break;
                    }
                    MessageView::Eos(..) => {
                        log::warn!("[DVR] EOS inattendu reçu pendant l'enregistrement.");
                        self.is_recording.store(false, Ordering::Release);
                        break;
                    }
                    _ => {}
                }
            }
        }
        if let Ok(meta) = fs::metadata(&self.file_path) {
            self.bytes_written.store(meta.len(), Ordering::Relaxed);
        }
    }

    /// Pousse un buffer GStreamer existant (zéro-copie de pointeur GstBuffer, avec garde-fou anti-OOM)
    pub fn push_buffer(&self, buffer: gst::Buffer) {
        if !self.is_recording.load(Ordering::Acquire) {
            return;
        }
        if self.appsrc.current_level_bytes() >= DVR_MAX_QUEUE_BYTES {
            // File saturée (stockage lent) : abandonner la trame plutôt que saturer la RAM en vol.
            return;
        }
        let buf_len = buffer.size() as u64;
        if let Err(flow_err) = self.appsrc.push_buffer(buffer) {
            log::error!(
                "[DVR] Échec push_buffer ({:?}) : arrêt de l'enregistrement.",
                flow_err
            );
            self.is_recording.store(false, Ordering::Release);
            return;
        }
        let frame_num = self.frames_recorded.fetch_add(1, Ordering::Relaxed) + 1;
        if self.mode == DvrMode::StreamCopy {
            self.bytes_written.fetch_add(buf_len, Ordering::Relaxed);
        }
        if frame_num.is_multiple_of(30) {
            self.poll_health_and_size();
        }
    }

    /// Pousse un bloc d'octets mémoire (ex: trame RGBA compositée)
    pub fn push_slice(&self, slice: &[u8]) {
        if !self.is_recording.load(Ordering::Acquire) {
            return;
        }
        // Vérifier la saturation AVANT l'allocation `slice.to_vec()` (4 à 8 Mo)
        if self.appsrc.current_level_bytes() >= DVR_MAX_QUEUE_BYTES {
            return;
        }
        let buffer = gst::Buffer::from_slice(slice.to_vec());
        self.push_buffer(buffer);
    }

    /// Arrête proprement l'enregistrement en envoyant un signal EOS pour finaliser les en-têtes
    pub fn stop(&self) {
        if !self.is_recording.swap(false, Ordering::SeqCst) {
            return;
        }

        log::info!(
            "[DVR] Finalisation de l'enregistrement {:?}...",
            self.file_path
        );

        let _ = self.appsrc.end_of_stream();

        if let Some(bus) = self.pipeline.bus() {
            let deadline = Instant::now() + std::time::Duration::from_millis(2500);
            while Instant::now() < deadline {
                if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) {
                    use gst::MessageView;
                    match msg.view() {
                        MessageView::Eos(..) => {
                            log::info!("[DVR] En-têtes finalisés (EOS reçu).");
                            break;
                        }
                        MessageView::Error(err) => {
                            log::error!(
                                "[DVR] Erreur GStreamer pendant la finalisation : {}",
                                err.error()
                            );
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }

        let _ = self.pipeline.set_state(gst::State::Null);
        if let Ok(meta) = fs::metadata(&self.file_path) {
            self.bytes_written.store(meta.len(), Ordering::Relaxed);
        }
        log::info!(
            "[DVR] Fichier sauvegardé : {:?} ({} trames, {:.2} Mo)",
            self.file_path,
            self.frames_recorded.load(Ordering::Relaxed),
            self.bytes_written.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)
        );
    }
}

impl Drop for DvrRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dvr_filename_generation() {
        let path = DvrRecorder::generate_filepath("/tmp/test_dvr", DvrContainer::Mkv);
        assert!(path.to_str().unwrap().starts_with("/tmp/test_dvr/fpv_"));
        assert!(path.to_str().unwrap().ends_with(".mkv"));

        let path_mp4 = DvrRecorder::generate_filepath("/tmp/test_dvr", DvrContainer::Mp4);
        assert!(path_mp4.to_str().unwrap().ends_with(".mp4"));
    }

    #[test]
    fn test_dvr_mode_parsing() {
        assert_eq!(DvrMode::from_str("composited"), DvrMode::CompositedOsd);
        assert_eq!(DvrMode::from_str("COMPOSITED"), DvrMode::CompositedOsd);
        assert_eq!(DvrMode::from_str("osd"), DvrMode::CompositedOsd);
        assert_eq!(DvrMode::from_str("copy"), DvrMode::StreamCopy);
    }

    #[test]
    fn test_dvr_recording_mkv_and_stop() {
        let dir = format!("/tmp/test_dvr_run_{}", std::process::id());
        let dvr = DvrRecorder::start_composited_osd(&dir, DvrContainer::Mkv, 320, 240)
            .expect("start dvr failed");
        let fake_rgba = vec![0u8; 320 * 240 * 4];
        for _ in 0..10 {
            dvr.push_slice(&fake_rgba);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let path = dvr.file_path().to_path_buf();
        dvr.stop();
        assert!(path.exists());
        let meta = std::fs::metadata(&path).expect("file metadata");
        assert!(meta.len() > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
