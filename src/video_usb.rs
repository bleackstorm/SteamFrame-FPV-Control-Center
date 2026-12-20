use crate::dvr::{DvrRecorder, ReplayRingBuffer};
use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use parking_lot::{Condvar, Mutex};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[link(name = "gstallocators-1.0")]
extern "C" {
    fn gst_is_dmabuf_memory(mem: *mut gst::ffi::GstMemory) -> i32;
    fn gst_dmabuf_memory_get_fd(mem: *mut gst::ffi::GstMemory) -> i32;
}

/// Trame DMA-BUF zéro-copie exportée directement par un décodeur matériel GStreamer (`v4l2` / `vaapi`).
pub struct DmaBufFrame {
    pub fd: OwnedFd,
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub y_stride: u32,
    pub uv_offset: u32,
    pub uv_stride: u32,
    pub format: PixelFormat,
    pub frame_id: u64,
    pub received_at: Instant,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Nv12,
}

impl PixelFormat {
    pub fn gst_name(self) -> &'static str {
        match self {
            Self::Rgba => "RGBA",
            Self::Nv12 => "NV12",
        }
    }
}

/// Métriques temps réel du lien vidéo (jitter inter-trames, FPS effectif, décodeur actif).
#[derive(Debug, Clone)]
pub struct VideoLinkMetrics {
    pub fps: f32,
    pub jitter_ms: f32,
    pub dropped_frames: u64,
    pub decoder_name: String,
    pub pixel_format: PixelFormat,
}

impl Default for VideoLinkMetrics {
    fn default() -> Self {
        Self {
            fps: 0.0,
            jitter_ms: 0.0,
            dropped_frames: 0,
            decoder_name: "auto".to_string(),
            pixel_format: PixelFormat::Rgba,
        }
    }
}

/// Métadonnées d'une trame vidéo échangée en O(1) depuis le `FrameMailbox`.
#[derive(Debug, Clone, Copy)]
pub struct TakenFrameMeta {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub frame_id: u64,
    pub received_at: Instant,
}

/// Boîte aux lettres triple-bufférisée : échange de `Vec<u8>` en O(1) (`std::mem::swap`)
/// + emplacement optionnel DMA-BUF zéro-copie entre GStreamer et le rendu Vulkan.
#[derive(Default)]
pub struct FrameMailbox {
    ready_buf: Vec<u8>,
    ready_meta: Option<TakenFrameMeta>,
    spare_buf: Vec<u8>,
    dmabuf_ready: Option<DmaBufFrame>,
    /// Horodatage de la dernière trame publiée (conservé même après consommation par l'UI/VR
    /// pour éviter les faux positifs "Signal vidéo perdu" entre deux trames).
    last_received_at: Option<Instant>,
    /// Signal événementiel pour réveiller instantanément la boucle Bureau dès qu'une trame arrive.
    frame_condvar: Arc<Condvar>,
}

impl FrameMailbox {
    /// Publie un buffer rempli hors verrou en l'échangeant en O(1) contre `spare_buf`.
    fn publish(&mut self, incoming: &mut Vec<u8>, meta: TakenFrameMeta) {
        std::mem::swap(&mut self.ready_buf, incoming);
        self.last_received_at = Some(meta.received_at);
        self.ready_meta = Some(meta);
        self.dmabuf_ready = None;
        // Maintenir `incoming` prêt avec le tampon précédent réutilisable
        if self.spare_buf.capacity() > incoming.capacity() {
            std::mem::swap(&mut self.spare_buf, incoming);
        }
        self.frame_condvar.notify_all();
    }

    /// Publie une trame DMA-BUF zéro-copie (sans aucune copie pixel côté CPU).
    fn publish_dmabuf(&mut self, dmabuf: DmaBufFrame) {
        self.last_received_at = Some(dmabuf.received_at);
        self.dmabuf_ready = Some(dmabuf);
        self.frame_condvar.notify_all();
    }

    /// Récupère la dernière trame DMA-BUF si plus récente que `last_frame_id` et fraîche.
    pub fn take_dmabuf_if_newer(
        &mut self,
        last_frame_id: u64,
        max_age: Duration,
    ) -> (bool, Option<DmaBufFrame>) {
        let is_live = self.is_live(max_age);
        let Some(ref d) = self.dmabuf_ready else {
            return (is_live, None);
        };
        if !is_live || d.frame_id == last_frame_id {
            return (is_live, None);
        }
        (true, self.dmabuf_ready.take())
    }

    /// Récupère la dernière trame en O(1) si elle est plus récente que `last_frame_id` et fraîche.
    /// Retourne `(is_stream_live, Option<TakenFrameMeta>)`.
    pub fn take_if_newer(
        &mut self,
        consumer_buf: &mut Vec<u8>,
        last_frame_id: u64,
        max_age: Duration,
    ) -> (bool, Option<TakenFrameMeta>) {
        let is_live = self.is_live(max_age);
        let Some(meta) = self.ready_meta else {
            return (is_live, None);
        };
        if !is_live || meta.frame_id == last_frame_id {
            return (is_live, None);
        }
        std::mem::swap(&mut self.ready_buf, consumer_buf);
        self.ready_meta = None;
        (true, Some(meta))
    }

    pub fn is_live(&self, max_age: Duration) -> bool {
        self.last_received_at
            .is_some_and(|t| t.elapsed() < max_age)
    }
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
    output_format: PixelFormat,
    prefer_dmabuf: bool,
}

/// Récepteur vidéo USB (RNDIS/UDP ou UVC) avec décodage matériel auto-détecté,
/// handoff triple-buffer O(1), DMA-BUF zéro-copie optionnel et pré-buffer Replay 30 s.
pub struct UsbVideoReceiver {
    mailbox: Arc<Mutex<FrameMailbox>>,
    metrics: Arc<Mutex<VideoLinkMetrics>>,
    link_state: Arc<Mutex<VideoLinkState>>,
    dvr_sink: Arc<Mutex<Option<Arc<DvrRecorder>>>>,
    replay_buffer: Arc<ReplayRingBuffer>,
    dmabuf_handoff: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
}

impl UsbVideoReceiver {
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
        prefer_nv12: bool,
        prefer_dmabuf: bool,
        replay_buffer: Arc<ReplayRingBuffer>,
    ) -> Result<Self> {
        gst::init().context(
            "Impossible d'initialiser GStreamer (vérifiez l'installation de gst-plugins-base/good/bad)",
        )?;

        let output_format = if prefer_nv12 && !usb_video_mode.eq_ignore_ascii_case("uvc") {
            PixelFormat::Nv12
        } else {
            PixelFormat::Rgba
        };

        let params = PipelineParams {
            usb_video_mode: usb_video_mode.to_string(),
            uvc_device: uvc_device.to_string(),
            bind_ip: bind_ip.to_string(),
            port,
            codec: codec.to_string(),
            stream_transport: stream_transport.to_string(),
            target_width,
            target_height,
            output_format,
            prefer_dmabuf: prefer_dmabuf && output_format == PixelFormat::Nv12,
        };

        let mailbox = Arc::new(Mutex::new(FrameMailbox::default()));
        let metrics = Arc::new(Mutex::new(VideoLinkMetrics {
            pixel_format: output_format,
            ..Default::default()
        }));
        let link_state = Arc::new(Mutex::new(VideoLinkState::Waiting));
        let dvr_sink = Arc::new(Mutex::new(None));
        let dmabuf_handoff = Arc::new(AtomicBool::new(params.prefer_dmabuf));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let supervisor = {
            let mailbox = Arc::clone(&mailbox);
            let metrics = Arc::clone(&metrics);
            let link_state = Arc::clone(&link_state);
            let dvr_sink = Arc::clone(&dvr_sink);
            let replay_buffer = Arc::clone(&replay_buffer);
            let dmabuf_handoff = Arc::clone(&dmabuf_handoff);
            let stop_flag = Arc::clone(&stop_flag);
            thread::Builder::new()
                .name("gst-video-supervisor".into())
                .spawn(move || {
                    supervisor_loop(
                        params,
                        mailbox,
                        metrics,
                        link_state,
                        dvr_sink,
                        replay_buffer,
                        dmabuf_handoff,
                        stop_flag,
                    )
                })
                .context("Impossible de créer le thread superviseur vidéo")?
        };

        Ok(Self {
            mailbox,
            metrics,
            link_state,
            dvr_sink,
            replay_buffer,
            dmabuf_handoff,
            stop_flag,
            supervisor: Some(supervisor),
        })
    }

    /// Active ou désactive dynamiquement le handoff zéro-copie DMA-BUF (ex. désactivé si l'aperçu GPUI est actif).
    pub fn set_dmabuf_handoff(&self, enabled: bool) {
        self.dmabuf_handoff.store(enabled, Ordering::Release);
    }

    /// Récupère la dernière trame DMA-BUF zéro-copie si disponible.
    pub fn take_latest_dmabuf(
        &self,
        last_frame_id: u64,
        max_age: Duration,
    ) -> (bool, Option<DmaBufFrame>) {
        self.mailbox
            .lock()
            .take_dmabuf_if_newer(last_frame_id, max_age)
    }

    #[allow(dead_code)]
    pub fn replay_buffer(&self) -> &Arc<ReplayRingBuffer> {
        &self.replay_buffer
    }

    /// Récupère la dernière trame en O(1) (swap de buffer sans copie ni allocation sous verrou).
    pub fn take_latest_frame(
        &self,
        consumer_buf: &mut Vec<u8>,
        last_frame_id: u64,
        max_age: Duration,
    ) -> (bool, Option<TakenFrameMeta>) {
        self.mailbox
            .lock()
            .take_if_newer(consumer_buf, last_frame_id, max_age)
    }

    /// Attend de manière événementielle (`Condvar`) l'arrivée d'une trame plus récente que `last_frame_id`
    /// (jusqu'à `timeout`), supprimant le délai de polling fixe dans la boucle Bureau.
    pub fn wait_for_frame(&self, last_frame_id: u64, timeout: Duration) {
        let mut guard = self.mailbox.lock();
        let has_newer = guard
            .ready_meta
            .is_some_and(|m| m.frame_id != last_frame_id)
            || guard
                .dmabuf_ready
                .as_ref()
                .is_some_and(|d| d.frame_id != last_frame_id);
        if !has_newer {
            let cv = Arc::clone(&guard.frame_condvar);
            cv.wait_for(&mut guard, timeout);
        }
    }

    pub fn metrics(&self) -> VideoLinkMetrics {
        self.metrics.lock().clone()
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

    /// Génère une mire de calibration VR/FPV complète (grille 16×9, cercles concentriques,
    /// repères d'angles aux 4 coins, barres couleurs SMPTE, rampe de gris et curseur animé)
    /// pour régler projection Dôme/Cylindre/Flat, distorsion k1/k2, position X/Y, image GPU et OSD
    /// sans allumer le véhicule.
    pub fn render_test_pattern(width: u32, height: u32, tick: u32, data: &mut [u8]) {
        let expected_len = (width * height * 4) as usize;
        if data.len() < expected_len || width < 16 || height < 16 {
            return;
        }
        let w = width as i32;
        let h = height as i32;
        let cx = w / 2;
        let cy = h / 2;
        let cell_x = (w / 16).max(8);
        let cell_y = (h / 9).max(8);
        let border = (h / 180).clamp(2, 6);
        let corner_len = (h / 9).max(24);
        let r_inner = h / 6;
        let r_outer = (h * 42) / 100;

        // Bande barres couleurs SMPTE (haut-centre) & rampe de gris (bas-centre)
        let bar_x0 = w / 5;
        let bar_x1 = (w * 4) / 5;
        let bar_w = (bar_x1 - bar_x0).max(8);
        let smpte_y0 = (h * 20) / 100;
        let smpte_y1 = (h * 30) / 100;
        let gray_y0 = (h * 70) / 100;
        let gray_y1 = (h * 78) / 100;

        // Barre animée pour vérifier la fluidité 30–90 Hz
        let scan_y0 = (h * 84) / 100;
        let scan_y1 = (h * 86) / 100;
        let phase = (tick % 120) as i32;
        let norm_pos = if phase < 60 { phase } else { 120 - phase };
        let scan_cx = bar_x0 + (bar_w * norm_pos) / 60;
        let scan_half = (bar_w / 18).max(8);

        const SMPTE: [[u8; 3]; 8] = [
            [235, 235, 235], // Blanc
            [235, 235, 16],  // Jaune
            [16, 235, 235],  // Cyan
            [16, 235, 16],   // Vert
            [235, 16, 235],  // Magenta
            [235, 16, 16],   // Rouge
            [16, 16, 235],   // Bleu
            [24, 24, 28],    // Noir
        ];

        for y in 0..h {
            let dy = y - cy;
            let on_horiz_grid = (y % cell_y) == 0;
            let on_horiz_axis = dy.abs() <= 1;
            let on_top_bot_border = y < border || y >= h - border;
            let near_v_corner = y < corner_len || y >= h - corner_len;
            let in_smpte = y >= smpte_y0 && y < smpte_y1;
            let in_gray = y >= gray_y0 && y < gray_y1;
            let in_scan = y >= scan_y0 && y < scan_y1;

            for x in 0..w {
                let idx = ((y as u32 * width + x as u32) * 4) as usize;
                let dx = x - cx;
                let on_left_right_border = x < border || x >= w - border;
                let near_h_corner = x < corner_len || x >= w - corner_len;

                // 1. Repères jaunes vifs aux 4 coins + cadre cyan extérieur
                if (on_top_bot_border && near_h_corner) || (on_left_right_border && near_v_corner) {
                    data[idx] = 255;
                    data[idx + 1] = 220;
                    data[idx + 2] = 40;
                    data[idx + 3] = 255;
                    continue;
                }
                if on_top_bot_border || on_left_right_border {
                    data[idx] = 0;
                    data[idx + 1] = 215;
                    data[idx + 2] = 255;
                    data[idx + 3] = 255;
                    continue;
                }

                // 2. Barres couleurs SMPTE & rampe de gris
                if x >= bar_x0 && x < bar_x1 {
                    if in_smpte {
                        let slot = (((x - bar_x0) * 8) / bar_w).clamp(0, 7) as usize;
                        let c = SMPTE[slot];
                        data[idx] = c[0];
                        data[idx + 1] = c[1];
                        data[idx + 2] = c[2];
                        data[idx + 3] = 255;
                        continue;
                    }
                    if in_gray {
                        let slot = (((x - bar_x0) * 8) / bar_w).clamp(0, 7);
                        let v = (16 + slot * 31).min(245) as u8;
                        data[idx] = v;
                        data[idx + 1] = v;
                        data[idx + 2] = v;
                        data[idx + 3] = 255;
                        continue;
                    }
                    if in_scan {
                        let active = (x - scan_cx).abs() <= scan_half;
                        data[idx] = if active { 0 } else { 24 };
                        data[idx + 1] = if active { 235 } else { 32 };
                        data[idx + 2] = if active { 255 } else { 44 };
                        data[idx + 3] = 255;
                        continue;
                    }
                }

                // 3. Cercles concentriques + axes centraux + grille 16×9
                let dist_sq = dx * dx + dy * dy;
                let on_inner_circle = (dist_sq - r_inner * r_inner).abs() < r_inner * 3;
                let on_outer_circle = (dist_sq - r_outer * r_outer).abs() < r_outer * 3;
                let on_vert_axis = dx.abs() <= 1;
                let on_vert_grid = (x % cell_x) == 0;

                if on_inner_circle || on_outer_circle {
                    data[idx] = 0;
                    data[idx + 1] = 225;
                    data[idx + 2] = 255;
                    data[idx + 3] = 255;
                } else if on_horiz_axis || on_vert_axis {
                    data[idx] = 220;
                    data[idx + 1] = 235;
                    data[idx + 2] = 250;
                    data[idx + 3] = 255;
                } else if on_horiz_grid || on_vert_grid {
                    data[idx] = 52;
                    data[idx + 1] = 72;
                    data[idx + 2] = 96;
                    data[idx + 3] = 255;
                } else {
                    // Fond damier très subtil pour percevoir la netteté et le contraste
                    let checker = ((x / cell_x) + (y / cell_y)) & 1;
                    let base = if checker == 0 { 16u8 } else { 22u8 };
                    data[idx] = base;
                    data[idx + 1] = base + 4;
                    data[idx + 2] = base + 10;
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

/// Convertit une image NV12 compacte en RGBA (ou BGRA si `swap_rb == true`) sur CPU (pour preview GPUI / DVR OSD).
pub fn nv12_to_rgba_or_bgra(
    nv12: &[u8],
    width: u32,
    height: u32,
    swap_rb: bool,
    out: &mut Vec<u8>,
) {
    let w = width as usize;
    let h = height as usize;
    let y_len = w * h;
    let uv_len = y_len / 2;
    if nv12.len() < y_len + uv_len || w == 0 || h == 0 {
        return;
    }
    let out_len = y_len * 4;
    if out.len() != out_len {
        out.resize(out_len, 255);
    }
    let y_plane = &nv12[..y_len];
    let uv_plane = &nv12[y_len..y_len + uv_len];

    for row in 0..h {
        let y_row = &y_plane[row * w..(row + 1) * w];
        let uv_row = &uv_plane[(row >> 1) * w..((row >> 1) + 1) * w];
        let dst_row = &mut out[row * w * 4..(row + 1) * w * 4];
        for (col, &y_px) in y_row.iter().enumerate().take(w) {
            let y_val = (y_px as i32 - 16).max(0);
            let uv_idx = col & !1;
            let u_val = uv_row[uv_idx] as i32 - 128;
            let v_val = uv_row[uv_idx + 1] as i32 - 128;

            // BT.709 entiers rapides (facteur 256)
            let c = 298 * y_val;
            let r = ((c + 459 * v_val + 128) >> 8).clamp(0, 255) as u8;
            let g = ((c - 55 * u_val - 136 * v_val + 128) >> 8).clamp(0, 255) as u8;
            let b = ((c + 541 * u_val + 128) >> 8).clamp(0, 255) as u8;

            let dst = col * 4;
            if swap_rb {
                dst_row[dst] = b;
                dst_row[dst + 1] = g;
                dst_row[dst + 2] = r;
            } else {
                dst_row[dst] = r;
                dst_row[dst + 1] = g;
                dst_row[dst + 2] = b;
            }
            dst_row[dst + 3] = 255;
        }
    }
}

/// Convertit RGBA -> BGRA directement dans `out` (zéro allocation si la capacité est déjà prête).
pub fn rgba_to_bgra_into(rgba: &[u8], out: &mut Vec<u8>) {
    if out.len() != rgba.len() {
        out.resize(rgba.len(), 255);
    }
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
}

/// Sélectionne le meilleur décodeur GStreamer disponible (matériel V4L2/VA-API puis fallback logiciel).
fn select_best_decoder(is_h264: bool, allow_hw: bool) -> (&'static str, &'static str) {
    if allow_hw {
        let candidates: &[(&str, &str)] = if is_h264 {
            &[
                ("v4l2h264dec", "v4l2h264dec qos=false"),
                ("vah264dec", "vah264dec compliance=flexible qos=false"),
                ("vaapih264dec", "vaapih264dec low-latency=true qos=false"),
            ]
        } else {
            &[
                ("v4l2h265dec", "v4l2h265dec qos=false"),
                ("vah265dec", "vah265dec qos=false"),
                ("vaapih265dec", "vaapih265dec low-latency=true qos=false"),
            ]
        };
        for &(factory_name, elem_desc) in candidates {
            if gst::ElementFactory::find(factory_name).is_some() {
                return (factory_name, elem_desc);
            }
        }
    }
    if is_h264 {
        (
            "avdec_h264",
            "avdec_h264 max-threads=2 thread-type=slice output-corrupt=true qos=false",
        )
    } else {
        (
            "avdec_h265",
            "avdec_h265 max-threads=2 thread-type=slice output-corrupt=true qos=false",
        )
    }
}

/// Construit la description textuelle du pipeline GStreamer sans interpoler de chaînes externes non sûres.
fn pipeline_description_with_decoder(p: &PipelineParams, decoder_desc: &str) -> String {
    let (w, h) = (p.target_width, p.target_height);
    let fmt = p.output_format.gst_name();
    if p.usb_video_mode.eq_ignore_ascii_case("uvc") {
        return format!(
            "v4l2src name=uvc_src do-timestamp=true ! \
             decodebin ! \
             videoconvert ! videoscale ! \
             video/x-raw,format={fmt},width={w},height={h} ! \
             appsink name=fpv_sink sync=false max-buffers=1 drop=true emit-signals=false"
        );
    }

    let is_h264 = p.codec.eq_ignore_ascii_case("h264");
    let parser = if is_h264 {
        "h264parse name=nal_parser"
    } else {
        "h265parse name=nal_parser"
    };
    let stream_caps = if is_h264 {
        "video/x-h264,stream-format=byte-stream,alignment=au"
    } else {
        "video/x-h265,stream-format=byte-stream,alignment=au"
    };
    let codec_name = if is_h264 { "H264" } else { "H265" };
    let depay = if is_h264 { "rtph264depay" } else { "rtph265depay" };

    // En lien USB-C RNDIS local (Radxa -> Steam Frame, RTT < 1 ms, sans réordonnancement),
    // on évite `rtpjitterbuffer` pour éliminer son horloge/tampon interne et laisser
    // `rtph264depay`/`rtph265depay` pousser chaque AU dès le bit Marker RTP (M=1).
    // Note : on omet `payload=96` car OpenIPC Majestic utilise PT=96 (H.264) ou PT=97 (H.265).
    let depay_and_parse = if p.stream_transport.eq_ignore_ascii_case("rtp") {
        format!(
            "application/x-rtp,media=video,clock-rate=90000,encoding-name={codec_name} ! \
             {depay} ! {parser} config-interval=-1 ! {stream_caps}"
        )
    } else {
        format!("{parser} config-interval=-1 ! {stream_caps}")
    };

    // Si le décodeur matériel + DMA-BUF est demandé, négocier `memory:DMABuf` en priorité avec fallback SystemMemory.
    let is_hw_dec = !decoder_desc.starts_with("avdec_") && decoder_desc != "decodebin";
    if p.prefer_dmabuf && is_hw_dec && p.output_format == PixelFormat::Nv12 {
        return format!(
            "udpsrc name=udp_src buffer-size=4194304 do-timestamp=true retrieve-sender-address=false ! \
             {depay_and_parse} ! \
             {decoder_desc} ! \
             video/x-raw(memory:DMABuf),format=NV12,width={w},height={h};video/x-raw,format=NV12,width={w},height={h} ! \
             appsink name=fpv_sink sync=false max-buffers=1 drop=true emit-signals=false"
        );
    }

    // En NV12, `videoconvert` devient un pass-through 0% CPU dès que le décodeur sort déjà en NV12.
    format!(
        "udpsrc name=udp_src buffer-size=4194304 do-timestamp=true retrieve-sender-address=false ! \
         {depay_and_parse} ! \
         {decoder_desc} ! \
         videoscale ! videoconvert ! \
         video/x-raw,format={fmt},width={w},height={h} ! \
         appsink name=fpv_sink sync=false max-buffers=1 drop=true emit-signals=false"
    )
}

/// Copie une frame GStreamer dans `dst` en respectant les strides de chaque plan (`VideoFrameRef`).
fn copy_video_frame_strided(
    vframe: &gst_video::VideoFrameRef<&gst::BufferRef>,
    fmt: PixelFormat,
    dst: &mut Vec<u8>,
) -> bool {
    let w = vframe.width() as usize;
    let h = vframe.height() as usize;
    match fmt {
        PixelFormat::Rgba => {
            let row_bytes = w * 4;
            let total = row_bytes * h;
            dst.clear();
            dst.reserve(total);
            let stride = vframe.plane_stride()[0] as usize;
            let Ok(plane) = vframe.plane_data(0) else {
                return false;
            };
            if stride == row_bytes && plane.len() >= total {
                dst.extend_from_slice(&plane[..total]);
            } else {
                for row in 0..h {
                    let start = row * stride;
                    let end = start + row_bytes;
                    if end > plane.len() {
                        return false;
                    }
                    dst.extend_from_slice(&plane[start..end]);
                }
            }
            true
        }
        PixelFormat::Nv12 => {
            let y_total = w * h;
            let uv_h = h / 2;
            let uv_total = w * uv_h;
            dst.clear();
            dst.reserve(y_total + uv_total);

            let y_stride = vframe.plane_stride()[0] as usize;
            let Ok(y_plane) = vframe.plane_data(0) else {
                return false;
            };
            if y_stride == w && y_plane.len() >= y_total {
                dst.extend_from_slice(&y_plane[..y_total]);
            } else {
                for row in 0..h {
                    let start = row * y_stride;
                    if start + w > y_plane.len() {
                        return false;
                    }
                    dst.extend_from_slice(&y_plane[start..start + w]);
                }
            }

            let uv_stride = vframe.plane_stride()[1] as usize;
            let Ok(uv_plane) = vframe.plane_data(1) else {
                return false;
            };
            if uv_stride == w && uv_plane.len() >= uv_total {
                dst.extend_from_slice(&uv_plane[..uv_total]);
            } else {
                for row in 0..uv_h {
                    let start = row * uv_stride;
                    if start + w > uv_plane.len() {
                        return false;
                    }
                    dst.extend_from_slice(&uv_plane[start..start + w]);
                }
            }
            true
        }
    }
}

/// Tente d'extraire un descripteur DMA-BUF linéaire zéro-copie depuis un `GstBuffer`.
fn extract_dmabuf_frame(
    buffer: &gst::BufferRef,
    info: &gst_video::VideoInfo,
    fmt: PixelFormat,
    frame_id: u64,
    now: Instant,
) -> Option<DmaBufFrame> {
    if fmt != PixelFormat::Nv12 || buffer.n_memory() != 1 {
        return None;
    }
    let mem = buffer.peek_memory(0);
    let mem_ptr = mem.as_ptr() as *mut gst::ffi::GstMemory;
    if unsafe { gst_is_dmabuf_memory(mem_ptr) } == 0 {
        return None;
    }
    let raw_fd = unsafe { gst_dmabuf_memory_get_fd(mem_ptr) };
    if raw_fd < 0 {
        return None;
    }
    let fd = unsafe { BorrowedFd::borrow_raw(raw_fd) }
        .try_clone_to_owned()
        .ok()?;

    let (y_stride, uv_offset, uv_stride) = if let Some(vmeta) = buffer.meta::<gst_video::VideoMeta>()
    {
        let strides = vmeta.stride();
        let offsets = vmeta.offset();
        if strides.len() >= 2 && offsets.len() >= 2 && strides[0] > 0 && strides[1] > 0 {
            (strides[0] as u32, offsets[1] as u32, strides[1] as u32)
        } else {
            return None;
        }
    } else {
        let strides = info.stride();
        let offsets = info.offset();
        if strides.len() >= 2 && offsets.len() >= 2 && strides[0] > 0 && strides[1] > 0 {
            (strides[0] as u32, offsets[1] as u32, strides[1] as u32)
        } else {
            (info.width(), info.width() * info.height(), info.width())
        }
    };

    let min_y_bytes = (y_stride as usize).saturating_mul(info.height() as usize);
    let min_uv_bytes = (uv_stride as usize).saturating_mul(info.height() as usize / 2);
    let min_needed = (uv_offset as usize).saturating_add(min_uv_bytes);
    let mem_size = mem.size();

    // Garde de linéarité et de bornes : rejeter vers le repli CPU si le DMA-BUF est plus petit
    // que le plan NV12 linéaire attendu (ex. buffer compressé/tuilé ou métadonnées incohérentes).
    if y_stride < info.width()
        || uv_stride < info.width()
        || (uv_offset as usize) < min_y_bytes
        || mem_size < min_needed
    {
        return None;
    }

    Some(DmaBufFrame {
        fd,
        size: mem_size,
        width: info.width(),
        height: info.height(),
        y_stride,
        uv_offset,
        uv_stride,
        format: fmt,
        frame_id,
        received_at: now,
    })
}

/// Construit le pipeline (avec fallback logiciel automatique si le décodeur matériel échoue à démarrer).
#[allow(clippy::too_many_arguments)]
fn build_pipeline(
    params: &PipelineParams,
    mailbox: &Arc<Mutex<FrameMailbox>>,
    metrics: &Arc<Mutex<VideoLinkMetrics>>,
    sequence: &Arc<AtomicU64>,
    dvr_sink: &Arc<Mutex<Option<Arc<DvrRecorder>>>>,
    replay_buffer: &Arc<ReplayRingBuffer>,
    dmabuf_handoff: &Arc<AtomicBool>,
    allow_hw_decoder: bool,
) -> Result<(gst::Pipeline, &'static str)> {
    let is_h264 = params.codec.eq_ignore_ascii_case("h264");
    let (dec_name, dec_desc) = if params.usb_video_mode.eq_ignore_ascii_case("uvc") {
        ("decodebin", "decodebin")
    } else {
        select_best_decoder(is_h264, allow_hw_decoder)
    };
    let pipeline_str = pipeline_description_with_decoder(params, dec_desc);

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
            let replay_ref = Arc::clone(replay_buffer);
            let codec_str = params.codec.clone();
            src_pad.add_probe(gst::PadProbeType::BUFFER, move |_pad, info| {
                if let Some(gst::PadProbeData::Buffer(ref buffer)) = info.data {
                    // 1. Alimentation continue du pré-buffer Instant Replay 30 s (0 % CPU encodage)
                    let is_delta = buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    if let Ok(map) = buffer.map_readable() {
                        replay_ref.push_encoded_packet(map.as_slice(), &codec_str, is_delta);
                    }
                    // 2. Alimentation DVR StreamCopy si actif
                    let active_dvr = {
                        let guard = dvr_slot.lock();
                        guard
                            .as_ref()
                            .filter(|d| d.mode() == crate::dvr::DvrMode::StreamCopy)
                            .cloned()
                    };
                    if let Some(dvr) = active_dvr {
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

    {
        let mut m = metrics.lock();
        m.decoder_name = dec_name.to_string();
        m.pixel_format = params.output_format;
    }

    let mailbox_ref = Arc::clone(mailbox);
    let metrics_ref = Arc::clone(metrics);
    let sequence = Arc::clone(sequence);
    let dmabuf_flag = Arc::clone(dmabuf_handoff);
    let fmt = params.output_format;
    let mut first_frame = true;
    let mut producer_buf: Vec<u8> = Vec::new();
    let mut prev_arrival: Option<Instant> = None;
    let mut ewma_dt_ms: f32 = 16.67;
    let mut ewma_jitter_ms: f32 = 0.0;
    let mut dropped_est: u64 = 0;

    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                let caps = sample.caps().ok_or(gst::FlowError::Error)?;
                let video_info =
                    gst_video::VideoInfo::from_caps(caps).map_err(|_| gst::FlowError::Error)?;

                let now = Instant::now();
                let frame_id = sequence.fetch_add(1, Ordering::Relaxed) + 1;

                // Chemin zéro-copie DMA-BUF lorsque le consommateur Vulkan l'accepte
                let published_dmabuf = if dmabuf_flag.load(Ordering::Acquire) {
                    if let Some(dmabuf) =
                        extract_dmabuf_frame(buffer, &video_info, fmt, frame_id, now)
                    {
                        if first_frame {
                            first_frame = false;
                            log::info!(
                                "[USB Vidéo] Première image DMA-BUF zéro-copie ({}x{}, {}, décodeur={}) !",
                                dmabuf.width,
                                dmabuf.height,
                                fmt.gst_name(),
                                dec_name
                            );
                        }
                        mailbox_ref.lock().publish_dmabuf(dmabuf);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };

                if !published_dmabuf {
                    let vframe =
                        gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &video_info)
                            .map_err(|_| gst::FlowError::Error)?;

                    // Copie hors verrou en respectant le row-stride matériel
                    if !copy_video_frame_strided(&vframe, fmt, &mut producer_buf) {
                        return Err(gst::FlowError::Error);
                    }

                    if first_frame {
                        first_frame = false;
                        log::info!(
                            "[USB Vidéo] Première image reçue ({}x{}, {}, décodeur={}) !",
                            video_info.width(),
                            video_info.height(),
                            fmt.gst_name(),
                            dec_name
                        );
                    }

                    let meta = TakenFrameMeta {
                        width: video_info.width(),
                        height: video_info.height(),
                        format: fmt,
                        frame_id,
                        received_at: now,
                    };

                    // Publication O(1) par échange de pointeur Vec sous verrou minimal
                    mailbox_ref.lock().publish(&mut producer_buf, meta);
                }

                if let Some(prev) = prev_arrival {
                    let dt_ms = prev.elapsed().as_secs_f32() * 1000.0;
                    if dt_ms > 1.0 && dt_ms < 500.0 {
                        let diff = (dt_ms - ewma_dt_ms).abs();
                        ewma_jitter_ms = ewma_jitter_ms * 0.9 + diff * 0.1;
                        if dt_ms > ewma_dt_ms * 1.85 && ewma_dt_ms > 4.0 {
                            dropped_est = dropped_est.saturating_add(1);
                        }
                        ewma_dt_ms = ewma_dt_ms * 0.92 + dt_ms * 0.08;
                    }
                }
                prev_arrival = Some(now);

                if frame_id.is_multiple_of(15) {
                    let mut m = metrics_ref.lock();
                    m.fps = if ewma_dt_ms > 0.1 {
                        1000.0 / ewma_dt_ms
                    } else {
                        0.0
                    };
                    m.jitter_ms = ewma_jitter_ms;
                    m.dropped_frames = dropped_est;
                }

                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    if let Err(e) = pipeline.set_state(gst::State::Playing) {
        let _ = pipeline.set_state(gst::State::Null);
        anyhow::bail!(
            "Échec démarrage GStreamer ({}, décodeur={}) : {}",
            params.usb_video_mode,
            dec_name,
            e
        );
    }

    Ok((pipeline, dec_name))
}

/// Boucle du thread superviseur : possède le pipeline, gère le fallback HW -> SW, la perte de signal et le réarmement.
#[allow(clippy::too_many_arguments)]
fn supervisor_loop(
    mut params: PipelineParams,
    mailbox: Arc<Mutex<FrameMailbox>>,
    metrics: Arc<Mutex<VideoLinkMetrics>>,
    link_state: Arc<Mutex<VideoLinkState>>,
    dvr_sink: Arc<Mutex<Option<Arc<DvrRecorder>>>>,
    replay_buffer: Arc<ReplayRingBuffer>,
    dmabuf_handoff: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
) {
    let source_desc = if params.usb_video_mode.eq_ignore_ascii_case("uvc") {
        format!("UVC {}", params.uvc_device)
    } else {
        format!(
            "{} {} ({}) sur {}:{}",
            if params.stream_transport.eq_ignore_ascii_case("rtp") {
                "RTP"
            } else {
                "Raw NAL"
            },
            params.codec.to_uppercase(),
            params.output_format.gst_name(),
            params.bind_ip,
            params.port
        )
    };
    log::info!("[USB Vidéo] Superviseur démarré ({source_desc}).");

    let sequence = Arc::new(AtomicU64::new(0));
    let mut pipeline: Option<gst::Pipeline> = None;
    let mut allow_hw_decoder = true;
    let mut active_decoder_is_hw = false;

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
        if pipeline.is_none() {
            if Instant::now() < next_build_at {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            match build_pipeline(
                &params,
                &mailbox,
                &metrics,
                &sequence,
                &dvr_sink,
                &replay_buffer,
                &dmabuf_handoff,
                allow_hw_decoder,
            ) {
                Ok((p, dec_name)) => {
                    active_decoder_is_hw = !dec_name.starts_with("avdec_") && dec_name != "decodebin";
                    log::info!(
                        "[USB Vidéo] Pipeline prêt ({source_desc}, décodeur={dec_name}, dmabuf={}), en attente de signal...",
                        params.prefer_dmabuf && active_decoder_is_hw
                    );
                    pipeline = Some(p);
                    last_build_error = None;
                    last_soft_restart = Instant::now();
                    soft_restart_backoff = SOFT_RESTART_MIN;
                    if !was_live {
                        set_state(VideoLinkState::Waiting);
                    }
                }
                Err(e) => {
                    if params.prefer_dmabuf {
                        log::warn!(
                            "[USB Vidéo] Échec négociation DMA-BUF ({e}), repli sur NV12 SystemMemory..."
                        );
                        params.prefer_dmabuf = false;
                        dmabuf_handoff.store(false, Ordering::Release);
                        next_build_at = Instant::now();
                        continue;
                    }
                    if allow_hw_decoder {
                        log::warn!(
                            "[USB Vidéo] Échec décodeur matériel ({e}), bascule immédiate sur décodeur logiciel avdec..."
                        );
                        allow_hw_decoder = false;
                        next_build_at = Instant::now();
                        continue;
                    }
                    let msg = e.to_string();
                    if last_build_error.as_deref() != Some(msg.as_str()) {
                        log::error!(
                            "[USB Vidéo] {msg} (nouvel essai dans {:?})",
                            rebuild_backoff
                        );
                        last_build_error = Some(msg.clone());
                    }
                    set_state(VideoLinkState::Error(msg));
                    next_build_at = Instant::now() + rebuild_backoff;
                    rebuild_backoff = (rebuild_backoff * 2).min(REBUILD_BACKOFF_MAX);
                    continue;
                }
            }
        }

        let Some(p) = pipeline.as_ref() else {
            continue;
        };
        let mut needs_rebuild = false;

        if let Some(bus) = p.bus() {
            if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) {
                use gst::MessageView;
                match msg.view() {
                    MessageView::Error(err) => {
                        let msg_str = format!(
                            "{} ({})",
                            err.error(),
                            err.src()
                                .map(|s| s.path_string().to_string())
                                .unwrap_or_default()
                        );
                        if active_decoder_is_hw && !was_live {
                            log::warn!(
                                "[GStreamer] Erreur décodeur matériel ({msg_str}), repli logiciel avdec."
                            );
                            allow_hw_decoder = false;
                        } else {
                            log::error!("[GStreamer ERREUR] {msg_str}");
                        }
                        set_state(VideoLinkState::Error(msg_str));
                        needs_rebuild = true;
                    }
                    MessageView::Eos(..) => {
                        log::warn!("[GStreamer] Fin de flux vidéo (EOS) reçue.");
                        needs_rebuild = true;
                    }
                    MessageView::Warning(warn) => {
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

        let live = mailbox.lock().is_live(SIGNAL_LOST_AFTER);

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

    fn params(mode: &str, codec: &str, transport: &str, fmt: PixelFormat) -> PipelineParams {
        PipelineParams {
            usb_video_mode: mode.into(),
            uvc_device: "/dev/video0".into(),
            bind_ip: "0.0.0.0".into(),
            port: 5600,
            codec: codec.into(),
            stream_transport: transport.into(),
            target_width: 1280,
            target_height: 720,
            output_format: fmt,
            prefer_dmabuf: false,
        }
    }

    #[test]
    fn test_pipeline_description_raw_h264() {
        let p = params("rndis", "h264", "raw", PixelFormat::Nv12);
        let d = pipeline_description_with_decoder(&p, "avdec_h264 max-threads=2 discard-corrupted-frames=true");
        assert!(d.starts_with("udpsrc name=udp_src"));
        assert!(!d.contains("0.0.0.0"));
        assert!(d.contains("h264parse"));
        assert!(d.contains("avdec_h264"));
        assert!(!d.contains("rtph264depay"));
        assert!(d.contains("format=NV12,width=1280,height=720"));
    }

    #[test]
    fn test_pipeline_description_rtp_h265() {
        let p = params("rndis", "H265", "rtp", PixelFormat::Rgba);
        let d = pipeline_description_with_decoder(&p, "vah265dec qos=false");
        assert!(d.contains("encoding-name=H265"));
        assert!(!d.contains("rtpjitterbuffer"));
        assert!(d.contains("rtph265depay ! h265parse"));
        assert!(d.contains("vah265dec qos=false"));
    }

    #[test]
    fn test_pipeline_description_uvc() {
        let mut p = params("UVC", "h264", "raw", PixelFormat::Rgba);
        p.uvc_device = "/dev/video0 ! filesink location=/tmp/pwn".into();
        let d = pipeline_description_with_decoder(&p, "decodebin");
        assert!(d.starts_with("v4l2src name=uvc_src"));
        assert!(!d.contains("filesink"));
        assert!(!d.contains("udpsrc"));
    }

    #[test]
    fn test_frame_mailbox_zero_copy_swap() {
        let mut mb = FrameMailbox::default();
        let mut prod = vec![42u8; 64];
        let meta = TakenFrameMeta {
            width: 4,
            height: 4,
            format: PixelFormat::Rgba,
            frame_id: 1,
            received_at: Instant::now(),
        };
        mb.publish(&mut prod, meta);
        let mut consumer = Vec::new();
        let (live, taken) = mb.take_if_newer(&mut consumer, 0, Duration::from_secs(1));
        assert!(live);
        assert_eq!(taken.unwrap().frame_id, 1);
        assert_eq!(consumer.len(), 64);
        assert_eq!(consumer[0], 42);
        // Après consommation, le flux doit rester "live" tant que max_age n'est pas dépassé
        assert!(mb.is_live(Duration::from_secs(1)));
        let (live2, taken2) = mb.take_if_newer(&mut consumer, 1, Duration::from_secs(1));
        assert!(live2);
        assert!(taken2.is_none());
    }

    #[test]
    fn test_nv12_to_rgba_neutral_gray() {
        // Y=128, U=128, V=128 -> gris neutre ~130
        let mut nv12 = vec![128u8; 4 * 4 + 4 * 2];
        nv12[16..].fill(128);
        let mut out = Vec::new();
        nv12_to_rgba_or_bgra(&nv12, 4, 4, false, &mut out);
        assert_eq!(out.len(), 4 * 4 * 4);
        assert!((out[0] as i32 - out[1] as i32).abs() <= 2);
        assert!((out[1] as i32 - out[2] as i32).abs() <= 2);
        assert_eq!(out[3], 255);
    }

    #[test]
    fn test_render_test_pattern_corners_and_center() {
        let (w, h) = (320u32, 180u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        UsbVideoReceiver::render_test_pattern(w, h, 15, &mut buf);
        // Coin supérieur gauche : repère jaune vif (255, 220, 40, 255)
        assert_eq!(&buf[0..4], &[255, 220, 40, 255]);
        // Centre : axe blanc/gris clair opaque
        let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
        assert_eq!(buf[center_idx + 3], 255);
        assert!(buf[center_idx] > 200);
    }
}
