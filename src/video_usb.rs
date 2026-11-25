use crate::dvr::DvrRecorder;
use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Délai sans trame au-delà duquel le superviseur considère le signal comme perdu.
const SIGNAL_LOST_AFTER: Duration = Duration::from_secs(1);
/// Délai initial / maximal entre deux reconstructions complètes du pipeline après une erreur.
const REBUILD_BACKOFF_MIN: Duration = Duration::from_secs(1);
const REBUILD_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Délai initial / maximal entre deux réarmements doux (NULL -> PLAYING) en l'absence de signal.
const SOFT_RESTART_MIN: Duration = Duration::from_secs(5);
const SOFT_RESTART_MAX: Duration = Duration::from_secs(60);
/// Intervalle minimal entre deux logs d'avertissement GStreamer (anti-spam).
const WARN_LOG_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone)]
#[allow(dead_code)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba_data: Vec<u8>,
    pub frame_id: u64,
    pub received_at: Instant,
}

/// État de la liaison vidéo tel qu'observé par le superviseur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoLinkState {
    /// Pipeline actif, aucune trame reçue depuis le (re)démarrage.
    Waiting,
    /// Trames reçues en continu.
    Live,
    /// Des trames ont été reçues, puis plus rien depuis `SIGNAL_LOST_AFTER`.
    Lost,
    /// Construction ou exécution du pipeline en échec (nouvel essai programmé).
    Error(String),
}

/// Paramètres nécessaires pour (re)construire le pipeline GStreamer.
#[derive(Clone)]
struct PipelineParams {
    usb_video_mode: String,
    uvc_device: String,
    bind_ip: String,
    port: u16,
    codec: String,
    stream_transport: String,
    target_width: u32,
    target_height: u32,
}

/// Récepteur vidéo USB (RNDIS/UDP ou UVC).
///
/// Le cycle de vie du pipeline (surveillance du bus, détection de perte de signal,
/// réarmement et reconstruction avec délai croissant) est entièrement géré par un
/// thread superviseur dédié : la boucle de rendu se contente de lire `latest_frame`
/// et n'est jamais bloquée par GStreamer.
pub struct UsbVideoReceiver {
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
    link_state: Arc<Mutex<VideoLinkState>>,
    dvr_sink: Arc<Mutex<Option<Arc<DvrRecorder>>>>,
    stop_flag: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
}

impl UsbVideoReceiver {
    /// Démarre l'acquisition vidéo USB depuis le VRX Radxa Zero 3W (Sphere Link) :
    /// - Mode `"rndis"` : Réception du flux RTP H.265/H.264 via le port USB OTG (`usb0`, UDP :5600)
    /// - Mode `"uvc"`   : Réception directe depuis la sortie Mini-HDMI du VRX via une carte d'acquisition USB-C UVC (`/dev/video0`)
    ///
    /// Seule l'initialisation de GStreamer peut échouer ici. Les échecs de construction
    /// du pipeline (périphérique absent, port occupé...) sont réessayés en arrière-plan.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        usb_video_mode: &str,
        uvc_device: &str,
        bind_ip: &str,
        port: u16,
        codec: &str,
        stream_transport: &str,
        target_width: u32,
        target_height: u32,
    ) -> Result<Self> {
        gst::init().context(
            "Impossible d'initialiser GStreamer (vérifiez l'installation de gst-plugins-base/good/bad)",
        )?;

        let params = PipelineParams {
            usb_video_mode: usb_video_mode.to_string(),
            uvc_device: uvc_device.to_string(),
            bind_ip: bind_ip.to_string(),
            port,
            codec: codec.to_string(),
            stream_transport: stream_transport.to_string(),
            target_width,
            target_height,
        };

        let latest_frame: Arc<Mutex<Option<VideoFrame>>> = Arc::new(Mutex::new(None));
        let link_state = Arc::new(Mutex::new(VideoLinkState::Waiting));
        let dvr_sink = Arc::new(Mutex::new(None));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let supervisor = {
            let latest_frame = Arc::clone(&latest_frame);
            let link_state = Arc::clone(&link_state);
            let dvr_sink = Arc::clone(&dvr_sink);
            let stop_flag = Arc::clone(&stop_flag);
            thread::Builder::new()
                .name("gst-video-supervisor".into())
                .spawn(move || supervisor_loop(params, latest_frame, link_state, dvr_sink, stop_flag))
                .context("Impossible de créer le thread superviseur vidéo")?
        };

        Ok(Self {
            latest_frame,
            link_state,
            dvr_sink,
            stop_flag,
            supervisor: Some(supervisor),
        })
    }

    pub fn latest_frame(&self) -> Arc<Mutex<Option<VideoFrame>>> {
        Arc::clone(&self.latest_frame)
    }

    pub fn set_dvr_sink(&self, dvr: Option<Arc<DvrRecorder>>) {
        let mut lock = self.dvr_sink.lock();
        *lock = dvr;
    }

    /// État courant de la liaison vidéo (mis à jour par le superviseur).
    pub fn link_state(&self) -> VideoLinkState {
        self.link_state.lock().clone()
    }

    pub fn render_standby_pattern(width: u32, height: u32, tick: u32, data: &mut [u8]) {
        let expected_len = (width * height * 4) as usize;
        if data.len() < expected_len {
            return;
        }
        let cx = (width / 2) as i32;
        let cy = (height / 2) as i32;
        let pulse = ((tick % 120) as f32 / 120.0 * std::f32::consts::TAU).sin() * 0.5 + 0.5;
        let accent = (80.0 + pulse * 140.0) as u8;

        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let idx = ((y as u32 * width + x as u32) * 4) as usize;
                let dx = (x - cx).abs();
                let dy = (y - cy).abs();

                let dist_sq = (x - cx) * (x - cx) + (y - cy) * (y - cy);
                let on_crosshair = (dx < 2 && dy < 40) || (dy < 2 && dx < 60);
                let on_ring = (dist_sq - 120 * 120).abs() < 350;

                if on_crosshair || on_ring {
                    data[idx] = 0;
                    data[idx + 1] = accent;
                    data[idx + 2] = 255;
                    data[idx + 3] = 255;
                } else {
                    data[idx] = 14;
                    data[idx + 1] = 18;
                    data[idx + 2] = 26;
                    data[idx + 3] = 255;
                }
            }
        }
    }
}

impl Drop for UsbVideoReceiver {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.supervisor.take() {
            let _ = handle.join();
        }
        log::info!("[USB Vidéo] Pipeline GStreamer arrêté proprement.");
    }
}

/// Construit la description textuelle du pipeline GStreamer sans interpoler de chaînes externes non sûres
/// (`device`, `address` et `port` sont injectés par `set_property` après création).
fn pipeline_description(p: &PipelineParams) -> String {
    let (w, h) = (p.target_width, p.target_height);
    if p.usb_video_mode.eq_ignore_ascii_case("uvc") {
        return format!(
            "v4l2src name=uvc_src do-timestamp=true ! \
             decodebin ! \
             videoconvert ! videoscale ! \
             video/x-raw,format=RGBA,width={w},height={h} ! \
             appsink name=fpv_sink sync=false max-buffers=1 drop=true emit-signals=false"
        );
    }

    let is_h264 = p.codec.eq_ignore_ascii_case("h264");
    let parser = if is_h264 { "h264parse name=nal_parser" } else { "h265parse name=nal_parser" };
    let stream_caps = if is_h264 {
        "video/x-h264,stream-format=byte-stream"
    } else {
        "video/x-h265,stream-format=byte-stream"
    };
    let codec_name = if is_h264 { "H264" } else { "H265" };
    let depay = if is_h264 { "rtph264depay" } else { "rtph265depay" };
    let decoder = if is_h264 {
        "avdec_h264 max-threads=1 discard-corrupted-frames=true"
    } else {
        "avdec_h265 max-threads=1 discard-corrupted-frames=true"
    };

    let depay_and_parse = if p.stream_transport.eq_ignore_ascii_case("rtp") {
        format!(
            "application/x-rtp,media=video,clock-rate=90000,encoding-name={codec_name},payload=96 ! \
             rtpjitterbuffer latency=0 drop-on-latency=true ! \
             {depay} ! {parser} config-interval=-1 ! {stream_caps}"
        )
    } else {
        format!("{parser} config-interval=-1 ! {stream_caps}")
    };

    format!(
        "udpsrc name=udp_src buffer-size=4194304 retrieve-sender-address=false ! \
         {depay_and_parse} ! \
         {decoder} ! \
         videoscale ! videoconvert ! \
         video/x-raw,format=RGBA,width={w},height={h} ! \
         appsink name=fpv_sink sync=false max-buffers=1 drop=true emit-signals=false"
    )
}

/// Construit le pipeline, configure les propriétés sources de façon sécurisée, branche l'appsink et passe en PLAYING.
fn build_pipeline(
    params: &PipelineParams,
    latest_frame: &Arc<Mutex<Option<VideoFrame>>>,
    sequence: &Arc<AtomicU64>,
    dvr_sink: &Arc<Mutex<Option<Arc<DvrRecorder>>>>,
) -> Result<gst::Pipeline> {
    let pipeline_str = pipeline_description(params);

    let element = gst::parse::launch(&pipeline_str)
        .map_err(|e| anyhow::anyhow!("Erreur pipeline GStreamer : {} (Pipeline: {})", e, pipeline_str))?;

    let pipeline = element
        .dynamic_cast::<gst::Pipeline>()
        .map_err(|_| anyhow::anyhow!("L'élément GStreamer n'est pas un Pipeline"))?;

    if params.usb_video_mode.eq_ignore_ascii_case("uvc") {
        let uvc_src = pipeline
            .by_name("uvc_src")
            .context("Élément 'uvc_src' introuvable dans le pipeline")?;
        uvc_src.set_property("device", params.uvc_device.trim());
    } else {
        let parsed_ip: std::net::IpAddr = params
            .bind_ip
            .trim()
            .parse()
            .with_context(|| format!("Adresse IP d'écoute vidéo invalide : '{}'", params.bind_ip))?;
        let udp_src = pipeline
            .by_name("udp_src")
            .context("Élément 'udp_src' introuvable dans le pipeline")?;
        udp_src.set_property("address", parsed_ip.to_string());
        udp_src.set_property("port", params.port as i32);
    }

    let appsink = pipeline
        .by_name("fpv_sink")
        .context("Appsink 'fpv_sink' introuvable dans le pipeline")?
        .dynamic_cast::<gst_app::AppSink>()
        .map_err(|_| anyhow::anyhow!("Impossible de convertir fpv_sink en AppSink"))?;

    if let Some(nal_parser) = pipeline.by_name("nal_parser") {
        if let Some(src_pad) = nal_parser.static_pad("src") {
            let dvr_slot = Arc::clone(dvr_sink);
            src_pad.add_probe(gst::PadProbeType::BUFFER, move |_pad, info| {
                if let Some(gst::PadProbeData::Buffer(ref buffer)) = info.data {
                    // Cloner l'Arc hors du verrou pour ne jamais bloquer set_dvr_sink
                    let active_dvr = {
                        let guard = dvr_slot.lock();
                        guard
                            .as_ref()
                            .filter(|d| d.mode() == crate::dvr::DvrMode::StreamCopy)
                            .cloned()
                    };
                    if let Some(dvr) = active_dvr {
                        // Copie shallow du GstBuffer + remise à NONE des PTS/DTS pour que
                        // `appsrc do-timestamp=true` horodate proprement depuis le début du DVR.
                        let mut clean_buf = buffer.copy();
                        if let Some(buf_mut) = clean_buf.get_mut() {
                            buf_mut.set_pts(gst::ClockTime::NONE);
                            buf_mut.set_dts(gst::ClockTime::NONE);
                        }
                        dvr.push_buffer(clean_buf);
                    }
                }
                gst::PadProbeReturn::Ok
            });
        }
    }

    let frame_store = Arc::clone(latest_frame);
    // Compteur partagé entre les reconstructions : les identifiants de trame restent
    // strictement croissants, la boucle de rendu ne rate donc jamais une nouvelle trame.
    let sequence = Arc::clone(sequence);
    let mut first_frame = true;

    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                let caps = sample.caps().ok_or(gst::FlowError::Error)?;
                let video_info =
                    gst_video::VideoInfo::from_caps(caps).map_err(|_| gst::FlowError::Error)?;
                let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                let frame_id = sequence.fetch_add(1, Ordering::Relaxed) + 1;

                if first_frame {
                    first_frame = false;
                    log::info!(
                        "[USB Vidéo] Première image reçue depuis le VRX Sphere Link ({}x{}) !",
                        video_info.width(),
                        video_info.height()
                    );
                }

                let mut lock = frame_store.lock();
                if let Some(ref mut vf) = *lock {
                    vf.width = video_info.width();
                    vf.height = video_info.height();
                    vf.frame_id = frame_id;
                    vf.received_at = Instant::now();
                    vf.rgba_data.clear();
                    vf.rgba_data.extend_from_slice(map.as_slice());
                } else {
                    *lock = Some(VideoFrame {
                        width: video_info.width(),
                        height: video_info.height(),
                        rgba_data: map.as_slice().to_vec(),
                        frame_id,
                        received_at: Instant::now(),
                    });
                }

                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    if let Err(e) = pipeline.set_state(gst::State::Playing) {
        let _ = pipeline.set_state(gst::State::Null);
        anyhow::bail!(
            "Échec démarrage GStreamer ({}) : {}",
            params.usb_video_mode,
            e
        );
    }

    Ok(pipeline)
}

/// Boucle du thread superviseur : possède le pipeline, surveille le bus et la
/// fraîcheur des trames, et (re)démarre le pipeline avec un délai croissant.
fn supervisor_loop(
    params: PipelineParams,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
    link_state: Arc<Mutex<VideoLinkState>>,
    dvr_sink: Arc<Mutex<Option<Arc<DvrRecorder>>>>,
    stop_flag: Arc<AtomicBool>,
) {
    let source_desc = if params.usb_video_mode.eq_ignore_ascii_case("uvc") {
        format!("UVC {}", params.uvc_device)
    } else {
        format!(
            "{} {} sur {}:{}",
            if params.stream_transport.eq_ignore_ascii_case("rtp") { "RTP" } else { "Raw NAL" },
            params.codec.to_uppercase(),
            params.bind_ip,
            params.port
        )
    };
    log::info!("[USB Vidéo] Superviseur démarré ({source_desc}).");

    let sequence = Arc::new(AtomicU64::new(0));
    let mut pipeline: Option<gst::Pipeline> = None;

    let mut rebuild_backoff = REBUILD_BACKOFF_MIN;
    let mut next_build_at = Instant::now();
    let mut last_build_error: Option<String> = None;

    let mut soft_restart_backoff = SOFT_RESTART_MIN;
    let mut last_soft_restart = Instant::now();

    let mut was_live = false;
    let mut last_warn_log: Option<Instant> = None;
    let mut suppressed_warnings: u32 = 0;

    let set_state = |s: VideoLinkState| {
        let mut st = link_state.lock();
        if *st != s {
            *st = s;
        }
    };

    while !stop_flag.load(Ordering::Acquire) {
        // 1. (Re)construction du pipeline si nécessaire
        if pipeline.is_none() {
            if Instant::now() < next_build_at {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            match build_pipeline(&params, &latest_frame, &sequence, &dvr_sink) {
                Ok(p) => {
                    if last_build_error.take().is_some() {
                        log::info!("[USB Vidéo] Pipeline reconstruit avec succès ({source_desc}).");
                    }
                    pipeline = Some(p);
                    last_soft_restart = Instant::now();
                    if !was_live {
                        set_state(VideoLinkState::Waiting);
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    // Ne logger que si l'erreur change, pour éviter de remplir le journal
                    if last_build_error.as_deref() != Some(msg.as_str()) {
                        log::error!(
                            "[USB Vidéo] {} — nouvel essai dans {:?} (délai max {:?})",
                            msg,
                            rebuild_backoff,
                            REBUILD_BACKOFF_MAX
                        );
                    }
                    set_state(VideoLinkState::Error(msg.clone()));
                    last_build_error = Some(msg);
                    next_build_at = Instant::now() + rebuild_backoff;
                    rebuild_backoff = (rebuild_backoff * 2).min(REBUILD_BACKOFF_MAX);
                    continue;
                }
            }
        }

        let Some(p) = pipeline.as_ref() else { continue };
        let mut needs_rebuild = false;

        // 2. Messages du bus GStreamer (bloquant au plus 100 ms : cadence la boucle)
        if let Some(bus) = p.bus() {
            if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) {
                use gst::MessageView;
                match msg.view() {
                    MessageView::Error(err) => {
                        let src_name = err
                            .src()
                            .map(|s| s.path_string().to_string())
                            .unwrap_or_else(|| "inconnu".into());
                        log::error!(
                            "[GStreamer ERREUR] Source={} : {} (Détail debug: {:?})",
                            src_name,
                            err.error(),
                            err.debug()
                        );
                        set_state(VideoLinkState::Error(err.error().to_string()));
                        needs_rebuild = true;
                    }
                    MessageView::Eos(..) => {
                        log::warn!("[GStreamer] Fin de flux vidéo (EOS) reçue.");
                        needs_rebuild = true;
                    }
                    MessageView::Warning(warn) => {
                        // Anti-spam : au plus un avertissement toutes les WARN_LOG_INTERVAL
                        let due = last_warn_log.is_none_or(|t| t.elapsed() >= WARN_LOG_INTERVAL);
                        if due {
                            if suppressed_warnings > 0 {
                                log::warn!(
                                    "[GStreamer WARN] {} (Détail: {:?}) [+{} avertissements similaires masqués]",
                                    warn.error(),
                                    warn.debug(),
                                    suppressed_warnings
                                );
                            } else {
                                log::warn!(
                                    "[GStreamer WARN] {} (Détail: {:?})",
                                    warn.error(),
                                    warn.debug()
                                );
                            }
                            last_warn_log = Some(Instant::now());
                            suppressed_warnings = 0;
                        } else {
                            suppressed_warnings += 1;
                        }
                    }
                    _ => {}
                }
            }
        } else {
            thread::sleep(Duration::from_millis(100));
        }

        // 3. Fraîcheur des trames : transitions Live <-> Lost (un seul log par transition)
        let live = latest_frame
            .lock()
            .as_ref()
            .is_some_and(|f| f.received_at.elapsed() < SIGNAL_LOST_AFTER);

        if live && !was_live {
            log::info!("[USB Vidéo] Signal vidéo actif ({source_desc}).");
            set_state(VideoLinkState::Live);
            rebuild_backoff = REBUILD_BACKOFF_MIN;
            soft_restart_backoff = SOFT_RESTART_MIN;
        } else if !live && was_live {
            log::warn!(
                "[USB Vidéo] Signal vidéo perdu (aucune trame depuis {:?}). Réarmement automatique en arrière-plan.",
                SIGNAL_LOST_AFTER
            );
            set_state(VideoLinkState::Lost);
            last_soft_restart = Instant::now();
        }
        was_live = live;

        // 4. Réarmement doux en l'absence de signal (purge décodeur / socket), délai croissant.
        //    Log en debug uniquement : n'encombre pas le journal quand le drone est éteint.
        if !live && !needs_rebuild && last_soft_restart.elapsed() >= soft_restart_backoff {
            log::debug!(
                "[USB Vidéo] Réarmement doux du pipeline (prochain dans {:?}).",
                (soft_restart_backoff * 2).min(SOFT_RESTART_MAX)
            );
            let _ = p.set_state(gst::State::Null);
            if p.set_state(gst::State::Playing).is_err() {
                needs_rebuild = true;
            }
            last_soft_restart = Instant::now();
            soft_restart_backoff = (soft_restart_backoff * 2).min(SOFT_RESTART_MAX);
        }

        // 5. Reconstruction complète après erreur / EOS, avec délai croissant
        if needs_rebuild {
            if let Some(p) = pipeline.take() {
                let _ = p.set_state(gst::State::Null);
            }
            log::warn!(
                "[USB Vidéo] Reconstruction du pipeline dans {:?}.",
                rebuild_backoff
            );
            next_build_at = Instant::now() + rebuild_backoff;
            rebuild_backoff = (rebuild_backoff * 2).min(REBUILD_BACKOFF_MAX);
        }
    }

    if let Some(p) = pipeline.take() {
        let _ = p.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(mode: &str, codec: &str, transport: &str) -> PipelineParams {
        PipelineParams {
            usb_video_mode: mode.into(),
            uvc_device: "/dev/video0".into(),
            bind_ip: "0.0.0.0".into(),
            port: 5600,
            codec: codec.into(),
            stream_transport: transport.into(),
            target_width: 1280,
            target_height: 720,
        }
    }

    #[test]
    fn test_pipeline_description_raw_h264() {
        let d = pipeline_description(&params("rndis", "h264", "raw"));
        assert!(d.starts_with("udpsrc name=udp_src"));
        assert!(!d.contains("0.0.0.0"));
        assert!(d.contains("h264parse"));
        assert!(d.contains("avdec_h264"));
        assert!(!d.contains("rtph264depay"));
        assert!(d.contains("width=1280,height=720"));
    }

    #[test]
    fn test_pipeline_description_rtp_h265() {
        let d = pipeline_description(&params("rndis", "H265", "rtp"));
        assert!(d.contains("encoding-name=H265"));
        assert!(d.contains("rtph265depay ! h265parse"));
        assert!(d.contains("avdec_h265"));
    }

    #[test]
    fn test_pipeline_description_uvc() {
        let mut p = params("UVC", "h264", "raw");
        p.uvc_device = "/dev/video0 ! filesink location=/tmp/pwn".into();
        let d = pipeline_description(&p);
        assert!(d.starts_with("v4l2src name=uvc_src"));
        assert!(!d.contains("filesink"));
        assert!(!d.contains("udpsrc"));
    }
}
