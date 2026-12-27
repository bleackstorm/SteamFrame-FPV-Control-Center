use anyhow::{anyhow, Context, Result};
use chrono::Local;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Plafond mémoire de la file `appsrc` DVR (32 Mo) pour empêcher tout OOM si le stockage ralentit.
const DVR_MAX_QUEUE_BYTES: u64 = 32 * 1024 * 1024;
/// Fenêtre du pré-buffer Instant Replay (30 s) et plafond RAM (48 Mo).
pub const REPLAY_WINDOW_SECS: u64 = 30;
const REPLAY_MAX_BYTES: usize = 48 * 1024 * 1024;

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

/// Formate un décalage en millisecondes au format SubRip (`HH:MM:SS,mmm`).
pub fn format_srt_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let mins = (ms % 3_600_000) / 60_000;
    let secs = (ms % 60_000) / 1_000;
    let millis = ms % 1_000;
    format!("{hours:02}:{mins:02}:{secs:02},{millis:03}")
}

/// Écrivain de sous-titres télémétrie `.srt` synchronisés avec le fichier DVR (0 % coût encodage vidéo).
struct SrtWriterState {
    writer: Option<BufWriter<File>>,
    path: PathBuf,
    seq: u32,
    last_emit_ms: Option<u64>,
    pending_text: Option<(u64, String)>,
}

impl SrtWriterState {
    fn open_for_video(video_path: &Path) -> Self {
        let srt_path = video_path.with_extension("srt");
        let writer = File::create(&srt_path).ok().map(BufWriter::new);
        Self {
            writer,
            path: srt_path,
            seq: 0,
            last_emit_ms: None,
            pending_text: None,
        }
    }

    fn push_caption(&mut self, elapsed_ms: u64, text: &str) {
        if let Some(last) = self.last_emit_ms {
            if elapsed_ms.saturating_sub(last) < 950 {
                return;
            }
        }
        self.last_emit_ms = Some(elapsed_ms);

        // Fermer le bloc précédent jusqu'à `elapsed_ms`
        if let Some((prev_start, prev_text)) = self.pending_text.take() {
            let end_ms = elapsed_ms.max(prev_start + 500);
            self.write_block(prev_start, end_ms, &prev_text);
        }
        self.pending_text = Some((elapsed_ms, text.to_string()));
    }

    fn write_block(&mut self, start_ms: u64, end_ms: u64, text: &str) {
        let Some(ref mut w) = self.writer else {
            return;
        };
        self.seq = self.seq.saturating_add(1);
        let _ = writeln!(
            w,
            "{}\n{} --> {}\n{}\n",
            self.seq,
            format_srt_timestamp(start_ms),
            format_srt_timestamp(end_ms),
            text.trim()
        );
    }

    fn finish(&mut self, end_ms: u64) {
        if let Some((prev_start, prev_text)) = self.pending_text.take() {
            let final_end = end_ms.max(prev_start + 1000);
            self.write_block(prev_start, final_end, &prev_text);
        }
        if let Some(ref mut w) = self.writer {
            let _ = w.flush();
        }
        self.writer = None;
        // Supprimer le .srt si aucune télémétrie n'a été écrite
        if self.seq == 0 {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Écrivain de trace GPS `.gpx` 1.1 compagnon du fichier DVR (throttlé ~1 Hz, supprimé si 0 point GPS).
struct GpxWriterState {
    writer: Option<BufWriter<File>>,
    path: PathBuf,
    points: u32,
    last_emit: Option<Instant>,
}

impl GpxWriterState {
    fn open_for_video(video_path: &Path) -> Self {
        let gpx_path = video_path.with_extension("gpx");
        let mut writer = File::create(&gpx_path).ok().map(BufWriter::new);
        if let Some(ref mut w) = writer {
            let name = video_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("steamframe_fpv");
            let _ = writeln!(
                w,
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <gpx version=\"1.1\" creator=\"steamframe-fpv\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n\
                   <trk>\n\
                     <name>{}</name>\n\
                     <trkseg>",
                name
            );
        }
        Self {
            writer,
            path: gpx_path,
            points: 0,
            last_emit: None,
        }
    }

    fn push_point(&mut self, lat_deg: f64, lon_deg: f64, alt_m: f32) {
        if !lat_deg.is_finite() || !lon_deg.is_finite() || (lat_deg.abs() < 1e-4 && lon_deg.abs() < 1e-4) {
            return;
        }
        if let Some(last) = self.last_emit {
            if last.elapsed() < Duration::from_millis(950) {
                return;
            }
        }
        self.last_emit = Some(Instant::now());
        if let Some(ref mut w) = self.writer {
            let iso_utc = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
            let ele = if alt_m.is_finite() { alt_m } else { 0.0 };
            if writeln!(
                w,
                "      <trkpt lat=\"{:.7}\" lon=\"{:.7}\"><ele>{:.1}</ele><time>{}</time></trkpt>",
                lat_deg, lon_deg, ele, iso_utc
            )
            .is_ok()
            {
                self.points = self.points.saturating_add(1);
            }
        }
    }

    fn finish(&mut self) {
        if let Some(ref mut w) = self.writer {
            let _ = writeln!(w, "    </trkseg>\n  </trk>\n</gpx>");
            let _ = w.flush();
        }
        self.writer = None;
        if self.points == 0 {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Détecte si un paquet bitstream H.264 ou H.265 contient une image clé (IDR / SPS / IRAP / VPS).
pub fn detect_keyframe(bytes: &[u8], codec: &str, gst_is_delta: bool) -> bool {
    if !gst_is_delta {
        return true;
    }
    let is_h265 = codec.eq_ignore_ascii_case("h265") || codec.eq_ignore_ascii_case("hevc");
    let mut i = 0usize;
    while i + 4 < bytes.len() {
        let sc_len = if bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1 {
            3
        } else if bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_idx = i + sc_len;
        if nal_idx < bytes.len() {
            let hdr = bytes[nal_idx];
            if is_h265 {
                let nal_type = (hdr >> 1) & 0x3F;
                if matches!(nal_type, 19..=21 | 32 | 33) {
                    return true;
                }
            } else {
                let nal_type = hdr & 0x1F;
                if matches!(nal_type, 5 | 7) {
                    return true;
                }
            }
        }
        i = nal_idx + 1;
    }
    false
}

#[derive(Clone)]
struct ReplayPacket {
    data: Vec<u8>,
    received_at: Instant,
    is_keyframe: bool,
}

#[derive(Clone)]
struct ReplayCaption {
    text: String,
    received_at: Instant,
}

/// Pré-buffer circulaire en RAM (Blackbox 30 s) pour Instant Replay zéro-CPU en flux H.264/H.265.
pub struct ReplayRingBuffer {
    packets: Mutex<VecDeque<ReplayPacket>>,
    captions: Mutex<VecDeque<ReplayCaption>>,
    total_bytes: AtomicU64,
    window: Duration,
    max_bytes: usize,
}

impl Default for ReplayRingBuffer {
    fn default() -> Self {
        Self::new(Duration::from_secs(REPLAY_WINDOW_SECS), REPLAY_MAX_BYTES)
    }
}

impl ReplayRingBuffer {
    pub fn new(window: Duration, max_bytes: usize) -> Self {
        Self {
            packets: Mutex::new(VecDeque::with_capacity(1800)),
            captions: Mutex::new(VecDeque::with_capacity(64)),
            total_bytes: AtomicU64::new(0),
            window,
            max_bytes,
        }
    }

    /// Empile un paquet compressé H.264/H.265 dans le pré-buffer circulaire.
    pub fn push_encoded_packet(&self, data: &[u8], codec: &str, gst_is_delta: bool) {
        if data.is_empty() || data.len() > self.max_bytes / 2 {
            return;
        }
        let now = Instant::now();
        let is_keyframe = detect_keyframe(data, codec, gst_is_delta);
        let pkt_len = data.len();

        let mut q = self.packets.lock();
        q.push_back(ReplayPacket {
            data: data.to_vec(),
            received_at: now,
            is_keyframe,
        });
        let mut cur_bytes = self.total_bytes.load(Ordering::Relaxed) as usize + pkt_len;

        while let Some(front) = q.front() {
            let expired = now.saturating_duration_since(front.received_at) > self.window;
            let over_cap = cur_bytes > self.max_bytes;
            if (expired || over_cap) && q.len() > 1 {
                let removed = q.pop_front().unwrap();
                cur_bytes = cur_bytes.saturating_sub(removed.data.len());
            } else {
                break;
            }
        }
        self.total_bytes.store(cur_bytes as u64, Ordering::Relaxed);
    }

    /// Empile un sous-titre télémétrie horodaté (1 Hz) pour accompagner l'Instant Replay.
    pub fn push_caption(&self, text: String) {
        let now = Instant::now();
        let mut q = self.captions.lock();
        if let Some(back) = q.back() {
            if now.saturating_duration_since(back.received_at) < Duration::from_millis(950) {
                return;
            }
        }
        q.push_back(ReplayCaption {
            text,
            received_at: now,
        });
        while let Some(front) = q.front() {
            if now.saturating_duration_since(front.received_at) > self.window + Duration::from_secs(2)
            {
                q.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn buffered_bytes(&self) -> u64 {
        self.total_bytes.load(Ordering::Relaxed)
    }

    pub fn clear(&self) {
        self.packets.lock().clear();
        self.captions.lock().clear();
        self.total_bytes.store(0, Ordering::Relaxed);
    }

    /// Exporte les 30 dernières secondes (à partir de la plus ancienne image-clé) vers `replay_YYYYMMDD_HHMMSS.<ext>` + `.srt`.
    pub fn save_instant_replay(
        &self,
        dir: &str,
        container: DvrContainer,
        codec: &str,
    ) -> Result<(PathBuf, usize, f32)> {
        let snapshot: Vec<ReplayPacket> = {
            let q = self.packets.lock();
            if q.is_empty() {
                return Err(anyhow!(
                    "Pré-buffer Replay vide (aucun flux H.264/H.265 reçu récemment)"
                ));
            }
            let start_idx = q.iter().position(|p| p.is_keyframe).unwrap_or(0);
            q.iter().skip(start_idx).cloned().collect()
        };
        if snapshot.is_empty() {
            return Err(anyhow!("Aucune trame exploitable dans le pré-buffer Replay"));
        }
        let t0 = snapshot.first().unwrap().received_at;
        let t_end = snapshot.last().unwrap().received_at;
        let duration_s = t_end.saturating_duration_since(t0).as_secs_f32();

        let captions: Vec<ReplayCaption> = {
            let c = self.captions.lock();
            let min_t = t0.checked_sub(Duration::from_secs(1)).unwrap_or(t0);
            c.iter().filter(|cap| cap.received_at >= min_t).cloned().collect()
        };

        gst::init().context("Échec d'initialisation GStreamer pour Instant Replay")?;
        fs::create_dir_all(dir)
            .with_context(|| format!("Impossible de créer le répertoire DVR '{}'", dir))?;

        let file_path = DvrRecorder::generate_prefixed_filepath(dir, "replay", container);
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
            "appsrc name=rep_src format=time caps={caps} ! \
             {parser} config-interval=-1 ! \
             {muxer} ! \
             filesink name=rep_sink sync=false"
        );
        let element = gst::parse::launch(&pipeline_str)
            .map_err(|e| anyhow!("Erreur pipeline Replay : {}", e))?;
        let pipeline = element
            .dynamic_cast::<gst::Pipeline>()
            .map_err(|_| anyhow!("L'élément Replay n'est pas un Pipeline"))?;
        let appsrc = pipeline
            .by_name("rep_src")
            .context("rep_src introuvable")?
            .dynamic_cast::<gst_app::AppSrc>()
            .map_err(|_| anyhow!("Conversion rep_src -> AppSrc échouée"))?;
        let filesink = pipeline.by_name("rep_sink").context("rep_sink introuvable")?;
        filesink.set_property(
            "location",
            file_path
                .to_str()
                .ok_or_else(|| anyhow!("Chemin Replay invalide"))?,
        );

        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(anyhow!("Démarrage pipeline Replay échoué : {}", e));
        }

        let pkt_count = snapshot.len();
        for pkt in snapshot {
            let pts_ns = pkt.received_at.saturating_duration_since(t0).as_nanos() as u64;
            let mut buf = gst::Buffer::from_slice(pkt.data);
            if let Some(bref) = buf.get_mut() {
                bref.set_pts(gst::ClockTime::from_nseconds(pts_ns));
            }
            if let Err(err) = appsrc.push_buffer(buf) {
                log::warn!("[Replay] Arrêt anticipé push_buffer : {:?}", err);
                break;
            }
        }
        let _ = appsrc.end_of_stream();

        if let Some(bus) = pipeline.bus() {
            let deadline = Instant::now() + Duration::from_millis(3000);
            while Instant::now() < deadline {
                if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(50)) {
                    use gst::MessageView;
                    match msg.view() {
                        MessageView::Eos(..) | MessageView::Error(..) => break,
                        _ => {}
                    }
                }
            }
        }
        let _ = pipeline.set_state(gst::State::Null);

        // Écrire le fichier sous-titres .srt synchronisé avec l'Instant Replay
        if !captions.is_empty() {
            let mut srt = SrtWriterState::open_for_video(&file_path);
            for cap in &captions {
                let rel_ms = cap.received_at.saturating_duration_since(t0).as_millis() as u64;
                srt.push_caption(rel_ms, &cap.text);
            }
            srt.finish((duration_s * 1000.0) as u64);
        }

        log::info!(
            "[Replay] Instant Replay sauvegardé : {:?} ({} paquets, {:.1} s)",
            file_path,
            pkt_count,
            duration_s
        );
        Ok((file_path, pkt_count, duration_s))
    }
}

/// Enregistreur vidéo DVR asynchrone basé sur GStreamer avec sous-titres télémétrie `.srt` synchronisés.
pub struct DvrRecorder {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    file_path: PathBuf,
    mode: DvrMode,
    start_time: Instant,
    bytes_written: Arc<AtomicU64>,
    frames_recorded: Arc<AtomicU64>,
    is_recording: Arc<AtomicBool>,
    finalized: AtomicBool,
    srt_writer: Mutex<SrtWriterState>,
    gpx_writer: Mutex<GpxWriterState>,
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
            "[DVR] Démarrage enregistrement StreamCopy ({}) -> {:?} (+ .srt télémétrie)",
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
                if let Ok(rec) =
                    Self::launch(make_pipeline(desc), file_path.clone(), DvrMode::CompositedOsd)
                {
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
            log::error!(
                "[DVR] Erreur pipeline GStreamer : {} (Cmd: {})",
                e,
                pipeline_str
            );
            anyhow!("Erreur pipeline DVR : {}", e)
        })?;

        let pipeline = element
            .dynamic_cast::<gst::Pipeline>()
            .map_err(|_| anyhow!("L'élément DVR n'est pas un Pipeline"))?;

        let appsrc = pipeline
            .by_name("dvr_src")
            .context("Appsrc 'dvr_src' introuvable dans le pipeline DVR")?
            .dynamic_cast::<gst_app::AppSrc>()
            .map_err(|_| anyhow!("Impossible de convertir dvr_src en AppSrc"))?;

        let filesink = pipeline
            .by_name("dvr_sink")
            .context("Filesink 'dvr_sink' introuvable dans le pipeline DVR")?;
        let path_str = file_path
            .to_str()
            .ok_or_else(|| anyhow!("Chemin DVR invalide"))?;
        filesink.set_property("location", path_str);

        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(anyhow!("Impossible de démarrer le pipeline DVR : {}", e));
        }

        let srt_writer = Mutex::new(SrtWriterState::open_for_video(&file_path));
        let gpx_writer = Mutex::new(GpxWriterState::open_for_video(&file_path));

        Ok(Arc::new(Self {
            pipeline,
            appsrc,
            file_path,
            mode,
            start_time: Instant::now(),
            bytes_written: Arc::new(AtomicU64::new(0)),
            frames_recorded: Arc::new(AtomicU64::new(0)),
            is_recording: Arc::new(AtomicBool::new(true)),
            finalized: AtomicBool::new(false),
            srt_writer,
            gpx_writer,
        }))
    }

    /// Génère un nom de fichier horodaté `fpv_YYYYMMDD_HHMMSS.<ext>` sans écrasement
    pub fn generate_filepath(dir: &str, container: DvrContainer) -> PathBuf {
        Self::generate_prefixed_filepath(dir, "fpv", container)
    }

    pub fn generate_prefixed_filepath(dir: &str, prefix: &str, container: DvrContainer) -> PathBuf {
        let now = Local::now();
        let stamp = now.format("%Y%m%d_%H%M%S");
        let ext = container.extension();
        let base_dir = Path::new(dir);
        let candidate = base_dir.join(format!("{}_{}.{}", prefix, stamp, ext));
        if !candidate.exists() {
            return candidate;
        }
        for n in 1..1000 {
            let numbered = base_dir.join(format!("{}_{}_{}.{}", prefix, stamp, n, ext));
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

    /// Enregistre une entrée télémétrie dans le fichier sous-titres `.srt` compagnon (throttlé ~1 Hz).
    pub fn push_telemetry_caption(&self, caption: &str) {
        if !self.is_recording.load(Ordering::Acquire) || caption.trim().is_empty() {
            return;
        }
        let elapsed_ms = self.start_time.elapsed().as_millis() as u64;
        self.srt_writer.lock().push_caption(elapsed_ms, caption);
    }

    /// Enregistre un point GPS dans la trace `.gpx` compagnon (throttlé ~1 Hz).
    pub fn push_gps_point(&self, lat_deg: f64, lon_deg: f64, alt_m: f32) {
        if !self.is_recording.load(Ordering::Acquire) {
            return;
        }
        self.gpx_writer.lock().push_point(lat_deg, lon_deg, alt_m);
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
        if self.appsrc.current_level_bytes() >= DVR_MAX_QUEUE_BYTES {
            return;
        }
        let buffer = gst::Buffer::from_slice(slice.to_vec());
        self.push_buffer(buffer);
    }

    /// Arrête proprement l'enregistrement en envoyant un signal EOS pour finaliser les en-têtes + `.srt`.
    pub fn stop(&self) {
        self.is_recording.store(false, Ordering::SeqCst);
        if self.finalized.swap(true, Ordering::SeqCst) {
            return;
        }

        log::info!(
            "[DVR] Finalisation de l'enregistrement {:?}...",
            self.file_path
        );

        let end_ms = self.start_time.elapsed().as_millis() as u64;
        self.srt_writer.lock().finish(end_ms);
        self.gpx_writer.lock().finish();

        let _ = self.appsrc.end_of_stream();

        if let Some(bus) = self.pipeline.bus() {
            let deadline = Instant::now() + Duration::from_millis(2500);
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

// =========================================================================
// Gestionnaire d'Enregistrements DVR (Scan, Tri, Renommage, Suppression)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingKind {
    Dvr,
    Replay,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingFilter {
    All,
    DvrOnly,
    ReplayOnly,
    WithGpx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingSortOrder {
    NewestFirst,
    OldestFirst,
    LargestFirst,
    NameAsc,
}

#[derive(Debug, Clone)]
pub struct RecordingEntry {
    pub path: PathBuf,
    pub filename: String,
    pub stem: String,
    pub extension: String,
    pub kind: RecordingKind,
    pub size_bytes: u64,
    pub companion_size_bytes: u64,
    pub modified_secs: i64,
    pub modified_display: String,
    pub srt_path: Option<PathBuf>,
    pub gpx_path: Option<PathBuf>,
    pub is_active: bool,
}

impl RecordingEntry {
    pub fn matches_filter(&self, filter: RecordingFilter) -> bool {
        match filter {
            RecordingFilter::All => true,
            RecordingFilter::DvrOnly => self.kind == RecordingKind::Dvr,
            RecordingFilter::ReplayOnly => self.kind == RecordingKind::Replay,
            RecordingFilter::WithGpx => self.gpx_path.is_some(),
        }
    }

    /// Taille cumulée du fichier vidéo et de ses fichiers compagnons (.srt / .gpx) — précalculée au scan.
    pub fn total_size_bytes(&self) -> u64 {
        self.size_bytes.saturating_add(self.companion_size_bytes)
    }
}

/// Formate une taille en octets de façon lisible en français (o, Ko, Mo, Go).
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} Go", b / GB)
    } else if b >= MB {
        format!("{:.1} Mo", b / MB)
    } else if b >= KB {
        format!("{:.1} Ko", b / KB)
    } else {
        format!("{} o", bytes)
    }
}

fn is_supported_video_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mkv" | "mp4" | "ts" | "mov" | "webm"
    )
}

/// Scanne le répertoire DVR et retourne les enregistrements vidéo détectés (triés du plus récent au plus ancien).
pub fn scan_recordings(dir: &str, active_filename: Option<&str>) -> Result<Vec<RecordingEntry>> {
    let dir_path = Path::new(dir);
    if !dir_path.exists() {
        return Ok(Vec::new());
    }

    let read_dir = fs::read_dir(dir_path)
        .with_context(|| format!("Impossible de lire le répertoire DVR '{}'", dir))?;

    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext_os) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !is_supported_video_extension(ext_os) {
            continue;
        }
        let Some(filename) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&filename)
            .to_string();

        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let size_bytes = meta.len();
        let (modified_secs, modified_display) = match meta.modified() {
            Ok(sys_time) => {
                let dt: chrono::DateTime<Local> = sys_time.into();
                (dt.timestamp(), dt.format("%d/%m/%Y %H:%M:%S").to_string())
            }
            Err(_) => (0, "Date inconnue".to_string()),
        };

        let lower_name = filename.to_ascii_lowercase();
        let kind = if lower_name.starts_with("replay_") {
            RecordingKind::Replay
        } else if lower_name.starts_with("fpv_") {
            RecordingKind::Dvr
        } else {
            RecordingKind::Other
        };

        let srt_candidate = path.with_extension("srt");
        let (srt_path, srt_size) = match fs::metadata(&srt_candidate) {
            Ok(m) if m.is_file() => (Some(srt_candidate), m.len()),
            _ => (None, 0),
        };
        let gpx_candidate = path.with_extension("gpx");
        let (gpx_path, gpx_size) = match fs::metadata(&gpx_candidate) {
            Ok(m) if m.is_file() => (Some(gpx_candidate), m.len()),
            _ => (None, 0),
        };
        let companion_size_bytes = srt_size.saturating_add(gpx_size);

        let is_active = active_filename
            .map(|act| !act.is_empty() && act == filename)
            .unwrap_or(false);

        let extension = ext_os.to_ascii_uppercase();
        entries.push(RecordingEntry {
            path,
            filename,
            stem,
            extension,
            kind,
            size_bytes,
            companion_size_bytes,
            modified_secs,
            modified_display,
            srt_path,
            gpx_path,
            is_active,
        });
    }

    sort_recordings(&mut entries, RecordingSortOrder::NewestFirst);
    Ok(entries)
}

/// Trie une liste d'enregistrements selon l'ordre demandé.
pub fn sort_recordings(entries: &mut [RecordingEntry], order: RecordingSortOrder) {
    match order {
        RecordingSortOrder::NewestFirst => entries.sort_by(|a, b| {
            b.modified_secs
                .cmp(&a.modified_secs)
                .then_with(|| b.filename.cmp(&a.filename))
        }),
        RecordingSortOrder::OldestFirst => entries.sort_by(|a, b| {
            a.modified_secs
                .cmp(&b.modified_secs)
                .then_with(|| a.filename.cmp(&b.filename))
        }),
        RecordingSortOrder::LargestFirst => entries.sort_by(|a, b| {
            b.size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| b.modified_secs.cmp(&a.modified_secs))
        }),
        RecordingSortOrder::NameAsc => entries.sort_by(|a, b| {
            a.filename
                .to_ascii_lowercase()
                .cmp(&b.filename.to_ascii_lowercase())
        }),
    }
}

/// Supprime un enregistrement vidéo ainsi que ses fichiers compagnons `.srt` et `.gpx`.
/// Retourne le nombre total de fichiers supprimés.
pub fn delete_recording(entry: &RecordingEntry) -> Result<usize> {
    if entry.is_active {
        return Err(anyhow!(
            "Impossible de supprimer '{}' pendant que l'enregistrement est en cours",
            entry.filename
        ));
    }
    let mut removed = 0usize;
    fs::remove_file(&entry.path)
        .with_context(|| format!("Échec de suppression de '{}'", entry.filename))?;
    removed += 1;

    if let Some(ref srt) = entry.srt_path {
        if srt.exists() && fs::remove_file(srt).is_ok() {
            removed += 1;
        }
    }
    if let Some(ref gpx) = entry.gpx_path {
        if gpx.exists() && fs::remove_file(gpx).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Valide un nom de fichier de base (sans extension) pour le renommage d'un enregistrement.
fn validate_recording_stem(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Le nom de l'enregistrement ne peut pas être vide"));
    }
    if trimmed.len() > 120 {
        return Err(anyhow!("Le nom est trop long (120 caractères max)"));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(anyhow!("Nom de fichier invalide"));
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err(anyhow!(
            "Caractères interdits dans le nom (/, \\, :, *, ?, \", <, >, |)"
        ));
    }
    Ok(trimmed.to_string())
}

/// Renomme un enregistrement vidéo (en conservant son extension) ainsi que ses compagnons `.srt` et `.gpx`.
pub fn rename_recording(entry: &RecordingEntry, new_stem_raw: &str) -> Result<PathBuf> {
    if entry.is_active {
        return Err(anyhow!(
            "Impossible de renommer '{}' pendant que l'enregistrement est en cours",
            entry.filename
        ));
    }
    let new_stem = validate_recording_stem(new_stem_raw)?;
    if new_stem == entry.stem {
        return Ok(entry.path.clone());
    }

    let parent = entry
        .path
        .parent()
        .ok_or_else(|| anyhow!("Répertoire parent introuvable"))?;
    let ext = entry
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mkv");
    let new_video_path = parent.join(format!("{}.{}", new_stem, ext));
    if new_video_path.exists() {
        return Err(anyhow!(
            "Un fichier nommé '{}.{}' existe déjà",
            new_stem,
            ext
        ));
    }

    fs::rename(&entry.path, &new_video_path).with_context(|| {
        format!(
            "Échec du renommage de '{}' vers '{}.{}'",
            entry.filename, new_stem, ext
        )
    })?;

    if let Some(ref srt) = entry.srt_path {
        if srt.exists() {
            let new_srt = parent.join(format!("{}.srt", new_stem));
            if !new_srt.exists() {
                let _ = fs::rename(srt, new_srt);
            }
        }
    }
    if let Some(ref gpx) = entry.gpx_path {
        if gpx.exists() {
            let new_gpx = parent.join(format!("{}.gpx", new_stem));
            if !new_gpx.exists() {
                let _ = fs::rename(gpx, new_gpx);
            }
        }
    }

    Ok(new_video_path)
}

/// Génère une courte vidéo DVR de test locale (avec sous-titres de télémétrie `.srt`)
/// directement dans le répertoire DVR, sans avoir besoin de la voiture ni du Radxa.
pub fn generate_test_recording_file(
    dir: &str,
    container: DvrContainer,
    duration_secs: u32,
) -> Result<PathBuf> {
    gst::init().context("Impossible d'initialiser GStreamer pour la création de vidéo de test")?;

    let dir_path = Path::new(dir);
    fs::create_dir_all(dir_path)
        .with_context(|| format!("Impossible de créer le répertoire DVR '{}'", dir))?;

    let duration_secs = duration_secs.clamp(2, 30);
    let fps = 30u32;
    let num_buffers = duration_secs * fps;
    let ts = Local::now().format("%Y%m%d_%H%M%S");
    let stem = format!("fpv_test_{}", ts);
    let mut video_path = dir_path.join(format!("{}.{}", stem, container.extension()));
    if video_path.exists() {
        let ms = Local::now().timestamp_subsec_millis();
        video_path = dir_path.join(format!("{}_{:03}.{}", stem, ms, container.extension()));
    }
    let srt_path = video_path.with_extension("srt");

    // Auto-détection d'un encodeur vidéo disponible (H.264 prioritaire pour compatibilité universelle)
    let encoder_candidates: &[(&str, &str, &str)] = &[
        (
            "x264enc",
            "x264enc tune=zerolatency speed-preset=ultrafast bitrate=3500 key-int-max=30",
            "h264parse",
        ),
        (
            "openh264enc",
            "openh264enc bitrate=3500000 gop-size=30",
            "h264parse",
        ),
        (
            "x265enc",
            "x265enc tune=zerolatency speed-preset=ultrafast bitrate=3500 key-int-max=30",
            "h265parse",
        ),
        (
            "vah264enc",
            "vah264enc target-usage=7 bitrate=3500 key-int-max=30",
            "h264parse",
        ),
        (
            "vaapih264enc",
            "vaapih264enc rate-control=cbr bitrate=3500 keyframe-period=30",
            "h264parse",
        ),
    ];

    let (_, encoder_desc, parser_name) = encoder_candidates
        .iter()
        .copied()
        .find(|(factory, _, _)| gst::ElementFactory::find(factory).is_some())
        .ok_or_else(|| {
            anyhow!(
                "Aucun encodeur vidéo GStreamer disponible (installez gst-plugins-ugly ou gst-plugins-bad)"
            )
        })?;

    let muxer = match container {
        DvrContainer::Mkv => "matroskamux",
        DvrContainer::Mp4 => "mp4mux faststart=true",
    };

    let desc = format!(
        "videotestsrc num-buffers={num_buffers} pattern=ball ! \
         video/x-raw,format=I420,width=1280,height=720,framerate={fps}/1 ! \
         videoconvert ! \
         {encoder_desc} ! {parser_name} ! {muxer} ! \
         filesink name=test_video_sink"
    );

    let elem = gst::parse::launch(&desc)
        .with_context(|| format!("Échec de création du pipeline de génération vidéo : {}", desc))?;
    let pipeline = elem
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("Le pipeline de génération vidéo n'est pas un gst::Pipeline"))?;

    let sink = pipeline
        .by_name("test_video_sink")
        .context("Élément 'test_video_sink' introuvable")?;
    let path_str = video_path
        .to_str()
        .ok_or_else(|| anyhow!("Chemin de fichier non UTF-8"))?;
    sink.set_property("location", path_str);

    pipeline
        .set_state(gst::State::Playing)
        .context("Impossible de démarrer la génération de la vidéo de test")?;

    let bus = pipeline
        .bus()
        .ok_or_else(|| anyhow!("Bus GStreamer introuvable"))?;

    let mut generation_err: Option<String> = None;
    for msg in bus.iter_timed(gst::ClockTime::from_seconds(30)) {
        match msg.view() {
            gst::MessageView::Eos(_) => break,
            gst::MessageView::Error(err) => {
                generation_err = Some(format!(
                    "{} ({})",
                    err.error(),
                    err.debug().unwrap_or_default()
                ));
                break;
            }
            _ => {}
        }
    }

    let _ = pipeline.set_state(gst::State::Null);

    if let Some(err) = generation_err {
        let _ = fs::remove_file(&video_path);
        return Err(anyhow!("Erreur GStreamer pendant la génération : {}", err));
    }

    let meta = fs::metadata(&video_path)
        .with_context(|| format!("Fichier vidéo non créé : {:?}", video_path))?;
    if meta.len() == 0 {
        let _ = fs::remove_file(&video_path);
        return Err(anyhow!("La vidéo de test générée est vide"));
    }

    // Génère un fichier .srt de télémétrie simulée synchronisé pour tester aussi l'overlay SRT
    if let Ok(mut srt_file) = File::create(&srt_path) {
        let mut idx = 1u32;
        let mut sec = 0u32;
        while sec < duration_secs {
            let next_sec = (sec + 2).min(duration_secs);
            let bat = 16.0 - (sec as f32) * 0.05;
            let speed = 18 + (sec * 7) % 45;
            let gear = if speed < 25 { 1 } else if speed < 45 { 2 } else { 3 };
            let rssi = -54i32 - (sec as i32 % 8);
            let _ = writeln!(
                srt_file,
                "{}\n00:00:{:02},000 --> 00:00:{:02},000\nTEST FPV | BAT {:.2}V | RSSI {} dBm | G{} | {} km/h\n",
                idx, sec, next_sec, bat, rssi, gear, speed
            );
            idx += 1;
            sec = next_sec;
        }
    }

    log::info!(
        "[DVR] Vidéo de test générée : {:?} ({} o, {}s)",
        video_path,
        meta.len(),
        duration_secs
    );
    Ok(video_path)
}

// =========================================================================
// Sous-titres .srt & Lecteur Vidéo DVR pour le Casque VR (RGBA redimensionné)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrtCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Parse un horodatage SubRip `HH:MM:SS,mmm` (ou `.mmm`) en millisecondes.
pub fn parse_srt_timestamp_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let (hms, ms_str) = trimmed
        .split_once(',')
        .or_else(|| trimmed.split_once('.'))?;
    let mut parts = hms.split(':');
    let h: u64 = parts.next()?.trim().parse().ok()?;
    let m: u64 = parts.next()?.trim().parse().ok()?;
    let s: u64 = parts.next()?.trim().parse().ok()?;
    let ms: u64 = ms_str.trim().parse().ok()?;
    let h_ms = h.checked_mul(3_600_000)?;
    let m_ms = m.checked_mul(60_000)?;
    let s_ms = s.checked_mul(1_000)?;
    h_ms.checked_add(m_ms)?.checked_add(s_ms)?.checked_add(ms)
}

/// Parse un contenu `.srt` en liste de sous-titres horodatés.
pub fn parse_srt_content(content: &str) -> Vec<SrtCue> {
    let mut cues = Vec::new();
    let normalized = content.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let mut lines = block.lines().map(str::trim).filter(|l| !l.is_empty());
        let Some(first) = lines.next() else {
            continue;
        };
        let timing_line = if first.contains("-->") {
            first
        } else {
            match lines.next() {
                Some(l) if l.contains("-->") => l,
                _ => continue,
            }
        };
        let Some((start_s, end_s)) = timing_line.split_once("-->") else {
            continue;
        };
        let (Some(start_ms), Some(end_ms)) = (
            parse_srt_timestamp_ms(start_s),
            parse_srt_timestamp_ms(end_s),
        ) else {
            continue;
        };
        let text: String = lines.collect::<Vec<_>>().join(" | ");
        if !text.is_empty() {
            cues.push(SrtCue {
                start_ms,
                end_ms,
                text,
            });
        }
    }
    cues
}

struct VrPlayerFrameSlot {
    rgba: Vec<u8>,
    seq: u64,
}

/// Lecteur vidéo GStreamer RGBA (redimensionné à la résolution du moteur VR/Bureau) pour lire un DVR dans le casque.
pub struct VrDvrPlayer {
    filename: String,
    target_w: u32,
    target_h: u32,
    pipeline: gst::Pipeline,
    frame_slot: Arc<Mutex<VrPlayerFrameSlot>>,
    paused: bool,
    eos_reached: bool,
    srt_cues: Vec<SrtCue>,
}

impl VrDvrPlayer {
    pub fn open(path: &Path, target_w: u32, target_h: u32) -> Result<Self> {
        gst::init().context("Échec d'initialisation GStreamer pour la lecture VR")?;
        if !path.is_file() {
            return Err(anyhow!("Fichier DVR introuvable : {:?}", path));
        }

        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("video")
            .to_string();

        let pipeline = gst::Pipeline::new();
        let filesrc = gst::ElementFactory::make("filesrc")
            .property(
                "location",
                path.to_str().ok_or_else(|| anyhow!("Chemin UTF-8 invalide"))?,
            )
            .build()
            .context("Élément GStreamer 'filesrc' introuvable")?;
        // Utiliser `decodebin3` en priorité (fallback `decodebin`) : sur V4L2 ARM64 (`v4l2h265dec` /
        // `v4l2h264dec`), `decodebin` négocie `memory:DMABuf / DMA_DRM` avant liaison avec `videoconvert`,
        // provoquant `not-negotiated` (`Internal data stream error`). `decodebin3` négocie la sortie
        // matérielle `video/x-raw, format=NV12` compatible avec `videoconvert`.
        let decodebin = gst::ElementFactory::make("decodebin3")
            .build()
            .or_else(|_| gst::ElementFactory::make("decodebin").build())
            .context("Élément GStreamer 'decodebin3'/'decodebin' introuvable")?;
        let videoconvert = gst::ElementFactory::make("videoconvert")
            .build()
            .context("Élément GStreamer 'videoconvert' introuvable")?;
        let videoscale = gst::ElementFactory::make("videoscale")
            .property("add-borders", true)
            .build()
            .context("Élément GStreamer 'videoscale' introuvable")?;
        let capsfilter = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("format", "RGBA")
                    .field("width", target_w as i32)
                    .field("height", target_h as i32)
                    .build(),
            )
            .build()
            .context("Élément GStreamer 'capsfilter' introuvable")?;
        let appsink = gst_app::AppSink::builder()
            .name("vr_player_sink")
            .sync(true)
            .max_buffers(2)
            .drop(true)
            .build();

        pipeline
            .add_many([
                &filesrc,
                &decodebin,
                &videoconvert,
                &videoscale,
                &capsfilter,
                appsink.upcast_ref(),
            ])
            .context("Impossible d'ajouter les éléments au pipeline lecture VR")?;
        gst::Element::link_many([&filesrc, &decodebin])
            .context("Impossible de relier filesrc -> decodebin")?;
        gst::Element::link_many([&videoconvert, &videoscale, &capsfilter, appsink.upcast_ref()])
            .context("Impossible de relier videoconvert -> videoscale -> capsfilter -> appsink")?;

        let vc_weak = videoconvert.downgrade();
        decodebin.connect_pad_added(move |_src, new_pad| {
            let Some(vc) = vc_weak.upgrade() else {
                return;
            };
            let Some(sink_pad) = vc.static_pad("sink") else {
                return;
            };
            if sink_pad.is_linked() {
                return;
            }
            let is_video = new_pad
                .stream()
                .map(|s| s.stream_type().contains(gst::StreamType::VIDEO))
                .unwrap_or(false)
                || new_pad
                    .current_caps()
                    .or_else(|| Some(new_pad.query_caps(None)))
                    .and_then(|caps| caps.structure(0).map(|s| s.name().starts_with("video/")))
                    .unwrap_or(false);
            if is_video {
                if let Err(err) = new_pad.link(&sink_pad) {
                    log::warn!("[Lecture VR] Échec liaison pad vidéo : {:?}", err);
                }
            }
        });

        let expected_bytes = (target_w as usize) * (target_h as usize) * 4;
        let frame_slot = Arc::new(Mutex::new(VrPlayerFrameSlot {
            rgba: vec![0u8; expected_bytes],
            seq: 0,
        }));
        let slot_cb = Arc::clone(&frame_slot);

        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let Some(caps) = sample.caps() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Ok(info) = gst_video::VideoInfo::from_caps(caps) else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Some(buffer) = sample.buffer() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let Ok(vframe) =
                        gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
                    else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    let w = vframe.width();
                    let h = vframe.height();
                    if w != target_w || h != target_h {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let Some(&raw_stride) = vframe.plane_stride().first() else {
                        return Ok(gst::FlowSuccess::Ok);
                    };
                    if raw_stride <= 0 {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let stride = raw_stride as usize;
                    let row_bytes = (w as usize) * 4;
                    let data = vframe.plane_data(0).unwrap_or(&[]);

                    let mut slot = slot_cb.lock();
                    if stride == row_bytes && data.len() >= expected_bytes {
                        slot.rgba.copy_from_slice(&data[..expected_bytes]);
                    } else {
                        for row in 0..(h as usize) {
                            let src_start = row * stride;
                            let src_end = src_start + row_bytes;
                            let dst_start = row * row_bytes;
                            if src_end <= data.len() && dst_start + row_bytes <= slot.rgba.len() {
                                slot.rgba[dst_start..dst_start + row_bytes]
                                    .copy_from_slice(&data[src_start..src_end]);
                            }
                        }
                    }
                    slot.seq = slot.seq.wrapping_add(1);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(anyhow!("Impossible de démarrer la lecture VR : {}", e));
        }

        let srt_path = path.with_extension("srt");
        let srt_cues = if srt_path.is_file() {
            fs::read_to_string(&srt_path)
                .map(|c| parse_srt_content(&c))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        log::info!(
            "[Lecture VR] Démarrage '{}' ({}x{}, {} sous-titres .srt)",
            filename,
            target_w,
            target_h,
            srt_cues.len()
        );

        Ok(Self {
            filename,
            target_w,
            target_h,
            pipeline,
            frame_slot,
            paused: false,
            eos_reached: false,
            srt_cues,
        })
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn is_eos(&self) -> bool {
        self.eos_reached
    }

    /// Copie la dernière trame RGBA dans `dst` si elle est plus récente que `last_seq`.
    pub fn copy_frame_if_newer(&self, dst: &mut Vec<u8>, last_seq: u64) -> Option<u64> {
        let slot = self.frame_slot.lock();
        let expected = (self.target_w as usize) * (self.target_h as usize) * 4;
        if slot.seq != last_seq && slot.rgba.len() == expected {
            if dst.len() != expected {
                dst.resize(expected, 0);
            }
            dst.copy_from_slice(&slot.rgba);
            Some(slot.seq)
        } else {
            None
        }
    }

    pub fn poll_bus(&mut self) {
        if let Some(bus) = self.pipeline.bus() {
            while let Some(msg) = bus.pop() {
                use gst::MessageView;
                match msg.view() {
                    MessageView::Eos(..) => {
                        self.eos_reached = true;
                        self.paused = true;
                        let _ = self.pipeline.set_state(gst::State::Paused);
                    }
                    MessageView::Error(err) => {
                        log::warn!(
                            "[Lecture VR] Erreur pipeline : {} (détail: {:?})",
                            err.error(),
                            err.debug()
                        );
                        self.paused = true;
                        let _ = self.pipeline.set_state(gst::State::Paused);
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn toggle_play_pause(&mut self) {
        if self.paused {
            if self.eos_reached {
                self.seek_to_secs(0.0);
                self.eos_reached = false;
            }
            let _ = self.pipeline.set_state(gst::State::Playing);
            self.paused = false;
        } else {
            let _ = self.pipeline.set_state(gst::State::Paused);
            self.paused = true;
        }
    }

    pub fn seek_to_secs(&mut self, secs: f64) {
        let ns = (secs.max(0.0) * 1_000_000_000.0) as u64;
        let _ = self.pipeline.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
            gst::ClockTime::from_nseconds(ns),
        );
        self.eos_reached = false;
    }

    pub fn seek_relative_secs(&mut self, delta_secs: f64) {
        let (pos, dur) = self.position_and_duration_secs();
        let target = if dur > 0.0 {
            (pos + delta_secs).clamp(0.0, dur)
        } else {
            (pos + delta_secs).max(0.0)
        };
        self.seek_to_secs(target);
    }

    pub fn position_and_duration_secs(&self) -> (f64, f64) {
        let pos = self
            .pipeline
            .query_position::<gst::ClockTime>()
            .map(|t| t.nseconds() as f64 / 1_000_000_000.0)
            .unwrap_or(0.0);
        let dur = self
            .pipeline
            .query_duration::<gst::ClockTime>()
            .map(|t| t.nseconds() as f64 / 1_000_000_000.0)
            .unwrap_or(0.0);
        (pos, dur)
    }

    pub fn active_subtitle(&self, pos_secs: f64) -> Option<&str> {
        if self.srt_cues.is_empty() || !pos_secs.is_finite() || pos_secs < 0.0 {
            return None;
        }
        let pos_ms = (pos_secs * 1000.0) as u64;
        self.srt_cues
            .iter()
            .find(|c| pos_ms >= c.start_ms && pos_ms <= c.end_ms)
            .map(|c| c.text.as_str())
    }
}

impl Drop for VrDvrPlayer {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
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
    fn test_srt_timestamp_and_keyframe_detection() {
        assert_eq!(format_srt_timestamp(0), "00:00:00,000");
        assert_eq!(format_srt_timestamp(3_723_456), "01:02:03,456");

        // H.264 IDR (NAL type 5 = 0x65) et SPS (NAL type 7 = 0x67)
        assert!(detect_keyframe(&[0, 0, 0, 1, 0x65, 0x88], "h264", true));
        assert!(detect_keyframe(&[0, 0, 1, 0x67, 0x42], "h264", true));
        // H.264 P-frame (NAL type 1 = 0x41)
        assert!(!detect_keyframe(&[0, 0, 0, 1, 0x41, 0x9A], "h264", true));
        // H.265 IDR_W_RADL (NAL type 19 -> (19 << 1) = 0x26)
        assert!(detect_keyframe(&[0, 0, 0, 1, 0x26, 0x01], "h265", true));
        // Non-delta GStreamer flag -> toujours keyframe
        assert!(detect_keyframe(&[0, 0, 0, 1, 0x41], "h264", false));
    }

    #[test]
    fn test_replay_ring_buffer_cap_and_eviction() {
        let rb = ReplayRingBuffer::new(Duration::from_secs(30), 2048);
        let idr = vec![0u8, 0, 0, 1, 0x65, 1, 2, 3];
        let pframe = vec![0u8; 600];
        rb.push_encoded_packet(&idr, "h264", true);
        for _ in 0..5 {
            rb.push_encoded_packet(&pframe, "h264", true);
        }
        assert!(rb.buffered_bytes() <= 2048);
        assert!(rb.buffered_bytes() >= 600);
    }

    #[test]
    fn test_dvr_recording_mkv_srt_and_stop() {
        gst::init().expect("gst init");
        if gst::ElementFactory::find("x264enc").is_none() {
            eprintln!("SKIP test_dvr_recording_mkv_srt_and_stop: x264enc absent sur cet hôte");
            return;
        }
        let dir = format!("/tmp/test_dvr_run_{}", std::process::id());
        let dvr = DvrRecorder::start_composited_osd(&dir, DvrContainer::Mkv, 320, 240)
            .expect("start dvr failed");
        dvr.push_telemetry_caption("BAT 15.2V (3.80V/c) | LQ 99% | G2 | 24 km/h");
        dvr.push_gps_point(48.856614, 2.3522219, 35.4);
        let fake_rgba = vec![0u8; 320 * 240 * 4];
        for _ in 0..10 {
            dvr.push_slice(&fake_rgba);
            std::thread::sleep(Duration::from_millis(10));
        }
        let path = dvr.file_path().to_path_buf();
        let srt_path = path.with_extension("srt");
        let gpx_path = path.with_extension("gpx");
        dvr.stop();
        assert!(path.exists());
        assert!(srt_path.exists());
        assert!(gpx_path.exists());
        let srt_content = fs::read_to_string(&srt_path).expect("read srt");
        assert!(srt_content.contains("BAT 15.2V"));
        assert!(srt_content.contains("-->"));
        let gpx_content = fs::read_to_string(&gpx_path).expect("read gpx");
        assert!(gpx_content.contains("<gpx"));
        assert!(gpx_content.contains("48.8566140"));
        assert!(gpx_content.contains("</gpx>"));
        let meta = fs::metadata(&path).expect("file metadata");
        assert!(meta.len() > 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_recordings_scan_sort_rename_and_delete() {
        let dir = format!("/tmp/test_dvr_mgr_{}", std::process::id());
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        // Créer un DVR avec .srt + .gpx, un Replay avec .srt, et un fichier non vidéo ignoré
        let dvr_path = Path::new(&dir).join("fpv_20261220_100000.mkv");
        fs::write(&dvr_path, vec![0u8; 2048]).unwrap();
        fs::write(dvr_path.with_extension("srt"), "1\n00:00:00,000 --> 00:00:01,000\nBAT 15V\n").unwrap();
        fs::write(dvr_path.with_extension("gpx"), "<gpx></gpx>").unwrap();

        let replay_path = Path::new(&dir).join("replay_20261220_100500.mp4");
        fs::write(&replay_path, vec![0u8; 512]).unwrap();
        fs::write(replay_path.with_extension("srt"), "1\n").unwrap();

        fs::write(Path::new(&dir).join("notes.txt"), "ignored").unwrap();

        let mut list = scan_recordings(&dir, Some("replay_20261220_100500.mp4")).expect("scan");
        assert_eq!(list.len(), 2);

        let dvr_entry = list.iter().find(|e| e.kind == RecordingKind::Dvr).unwrap().clone();
        assert_eq!(dvr_entry.extension, "MKV");
        assert!(dvr_entry.srt_path.is_some());
        assert!(dvr_entry.gpx_path.is_some());
        assert!(!dvr_entry.is_active);
        assert!(dvr_entry.matches_filter(RecordingFilter::DvrOnly));
        assert!(dvr_entry.matches_filter(RecordingFilter::WithGpx));
        assert!(!dvr_entry.matches_filter(RecordingFilter::ReplayOnly));

        let replay_entry = list.iter().find(|e| e.kind == RecordingKind::Replay).unwrap().clone();
        assert!(replay_entry.is_active);
        // Impossible de supprimer ou renommer un fichier en cours d'enregistrement
        assert!(delete_recording(&replay_entry).is_err());
        assert!(rename_recording(&replay_entry, "new_name").is_err());

        // Tri par taille décroissante
        sort_recordings(&mut list, RecordingSortOrder::LargestFirst);
        assert_eq!(list[0].kind, RecordingKind::Dvr);
        assert_eq!(list[1].kind, RecordingKind::Replay);

        // Renommage avec noms invalides rejeté
        assert!(rename_recording(&dvr_entry, "").is_err());
        assert!(rename_recording(&dvr_entry, "../hack").is_err());
        assert!(rename_recording(&dvr_entry, "a/b").is_err());

        // Renommage valide -> déplace aussi .srt et .gpx
        let renamed_path = rename_recording(&dvr_entry, "session_foret_4s").expect("rename");
        assert!(renamed_path.exists());
        assert!(renamed_path.with_extension("srt").exists());
        assert!(renamed_path.with_extension("gpx").exists());
        assert!(!dvr_path.exists());

        // Re-scan et suppression complète (vidéo + srt + gpx = 3 fichiers)
        let list_after = scan_recordings(&dir, None).expect("rescan");
        let renamed_entry = list_after
            .iter()
            .find(|e| e.stem == "session_foret_4s")
            .unwrap();
        let removed_count = delete_recording(renamed_entry).expect("delete");
        assert_eq!(removed_count, 3);
        assert!(!renamed_path.exists());
        assert!(!renamed_path.with_extension("srt").exists());
        assert!(!renamed_path.with_extension("gpx").exists());

        assert_eq!(format_file_size(512), "512 o");
        assert_eq!(format_file_size(2048), "2.0 Ko");
        assert_eq!(format_file_size(5 * 1024 * 1024), "5.0 Mo");
        assert_eq!(format_file_size(2 * 1024 * 1024 * 1024), "2.00 Go");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_generate_test_recording_file_creates_mkv_and_srt() {
        let dir = std::env::temp_dir().join(format!(
            "steamframe_gen_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let dir_str = dir.to_string_lossy().to_string();

        let video_path = generate_test_recording_file(&dir_str, DvrContainer::Mkv, 2)
            .expect("génération vidéo de test");
        assert!(video_path.is_file());
        assert!(fs::metadata(&video_path).unwrap().len() > 1000);
        let srt_path = video_path.with_extension("srt");
        assert!(srt_path.is_file());
        let srt_text = fs::read_to_string(&srt_path).unwrap();
        assert!(srt_text.contains("TEST FPV"));

        // Vérifier également la lecture réelle dans VrDvrPlayer (décodage + RGBA 320x180)
        let mut vr_player = VrDvrPlayer::open(&video_path, 320, 180).expect("ouverture VrDvrPlayer");
        let mut rgba = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got_frame = false;
        while Instant::now() < deadline {
            vr_player.poll_bus();
            if vr_player.copy_frame_if_newer(&mut rgba, 0).is_some() {
                assert_eq!(rgba.len(), 320 * 180 * 4);
                got_frame = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(got_frame, "aucune trame RGBA reçue par VrDvrPlayer");
        drop(vr_player);

        let _ = fs::remove_dir_all(&dir);
    }
}
