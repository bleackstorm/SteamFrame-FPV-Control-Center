mod control_handle;
mod desktop_loop;
mod radxa_ssh;
mod types;
pub mod vr_menu;
#[cfg(feature = "vr")]
mod xr_session;
#[cfg(not(feature = "vr"))]
mod xr_session {
    use super::EngineWorkerRefs;
    use anyhow::{bail, Result};

    pub fn try_run_openxr_session(_ctx: &mut EngineWorkerRefs<'_>) -> Result<()> {
        bail!("Support OpenXR/VR désactivé à la compilation (feature `vr`)")
    }
}

pub use control_handle::EngineControlHandle;
#[cfg(feature = "gui")]
pub use radxa_ssh::{
    apply_radxa_wifi_channel_ssh, apply_vtx_txpower_ssh, VtxTxPowerMode, VTX_TX_POWER_PRESETS,
};
pub use types::{
    DvrConfig, EngineSharedState, LiveOpticalParams, RetrySlot, RuntimeMonitor, SubsystemStatus,
};
pub use vr_menu::VrMenuState;

use crate::audio_alerts::{AudioAlertEngine, AudioAlertKind};
use crate::config::AppConfig;
use crate::controller::{
    read_host_battery_cached, ControlSource, GearSpeedLimits, SteamControllerConfig,
    SteamControllerWorker,
};
use crate::dome_projection::{ProjectionMode, VrLockMode};
use crate::dvr::{DvrContainer, DvrMode, DvrRecorder, ReplayRingBuffer};
use crate::g29_bridge::{G29BridgeReceiver, G29State};
use crate::nomad_elrs::{HeadPoseSample, NomadHeadTracker, NomadProtocol};
use crate::telemetry_osd::{OsdExtraOptions, OsdOverlay, TelemetryReceiver, TelemetryState};
use crate::updater::UpdateManager;
use crate::video_usb::{rgba_to_bgra_into, UsbVideoReceiver, VideoLinkState};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct FpvEngineController {
    pub monitor: Arc<Mutex<RuntimeMonitor>>,
    shared: Arc<EngineSharedState>,
    worker_handle: Option<JoinHandle<()>>,
}

impl FpvEngineController {
    pub fn new(initial_telemetry_enabled: bool, initial_head_tracking_enabled: bool) -> Self {
        let opt = LiveOpticalParams {
            camera_fov_deg: 140.0,
            lens_k1: -0.14,
            lens_k2: 0.03,
            screen_distance_m: 1.6,
            screen_width_m: 3.2,
            screen_offset_x_deg: 0.0,
            screen_offset_y_deg: 0.0,
            vr_osd_scale: 0.78,
            osd_bg_opacity_pct: 0,
            projection_mode: ProjectionMode::Dome140,
            vr_lock_mode: VrLockMode::Head,
            vr_hud_smoothing: 0.35,
            brightness: 0.0,
            contrast: 1.0,
            gamma: 1.0,
            sharpness: 0.0,
            horizon_stabilization: false,
            stereo_sbs: false,
        };
        let dvr_cfg = DvrConfig {
            dir: "recordings".to_string(),
            container: DvrContainer::Mkv,
            mode: DvrMode::StreamCopy,
        };
        let monitor = Arc::new(Mutex::new(RuntimeMonitor::default()));
        let shared = Arc::new(EngineSharedState {
            monitor: Arc::clone(&monitor),
            optical_params: Arc::new(Mutex::new(opt)),
            dvr_toggle_cmd: Arc::new(Mutex::new(None)),
            dvr_config: Arc::new(Mutex::new(dvr_cfg)),
            dvr_recording_flag: Arc::new(AtomicBool::new(false)),
            head_trim_deg: Arc::new(Mutex::new((0.0, 0.0))),
            stop_flag: Arc::new(AtomicBool::new(false)),
            recenter_flag: Arc::new(AtomicBool::new(false)),
            telemetry_enabled_flag: Arc::new(AtomicBool::new(initial_telemetry_enabled)),
            head_tracking_enabled_flag: Arc::new(AtomicBool::new(initial_head_tracking_enabled)),
            control_source_flag: Arc::new(AtomicU8::new(ControlSource::G29.as_u8())),
            g29_armed_flag: Arc::new(AtomicBool::new(false)),
            controller_armed_flag: Arc::new(AtomicBool::new(false)),
            controller_vibration_pct: Arc::new(AtomicU8::new(100)),
            controller_invert_steering: Arc::new(AtomicBool::new(false)),
            controller_throttle_expo_pct: Arc::new(AtomicU8::new(0)),
            controller_crawl_mode: Arc::new(AtomicBool::new(false)),
            controller_rumble_test: Arc::new(AtomicBool::new(false)),
            gear_speed_limits: Arc::new(Mutex::new(GearSpeedLimits::default())),
            preview_active_flag: Arc::new(AtomicBool::new(true)),
            vr_passthrough_enabled: Arc::new(AtomicBool::new(false)),
            vr_passthrough_supported: Arc::new(AtomicBool::new(false)),
            test_pattern_enabled: Arc::new(AtomicBool::new(false)),
            live_test_stream: Arc::new(Mutex::new(None)),
            live_video_test_enabled: Arc::new(AtomicBool::new(false)),
            exit_requested_flag: Arc::new(AtomicBool::new(false)),
            relaunch_requested_flag: Arc::new(AtomicBool::new(false)),
            update_manager: UpdateManager::new(),
            vr_menu_state: Arc::new(Mutex::new(VrMenuState::default())),
            radxa_ssh_busy: Arc::new(AtomicBool::new(false)),
            persisted_cfg: Arc::new(Mutex::new(None)),
            config_revision: Arc::new(AtomicU64::new(0)),
            dvr_finalize_handles: Arc::new(Mutex::new(Vec::new())),
            replay_buffer: Arc::new(ReplayRingBuffer::default()),
            replay_save_requested: Arc::new(AtomicBool::new(false)),
            battery_params: Arc::new(Mutex::new((0, 3.5, 3.3))),
            audio_alerts: Arc::new(AudioAlertEngine::new(true, 70)),
            vr_playback_player: Arc::new(Mutex::new(None)),
            vr_playback_active: Arc::new(AtomicBool::new(false)),
        });

        Self {
            monitor,
            shared,
            worker_handle: None,
        }
    }

    pub fn control_handle(&self) -> EngineControlHandle {
        EngineControlHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn is_running(&self) -> bool {
        self.worker_handle
            .as_ref()
            .map(|h| !h.is_finished())
            .unwrap_or(false)
    }

    pub fn is_telemetry_enabled(&self) -> bool {
        self.shared.telemetry_enabled_flag.load(Ordering::Acquire)
    }

    pub fn is_head_tracking_enabled(&self) -> bool {
        self.shared
            .head_tracking_enabled_flag
            .load(Ordering::Acquire)
    }

    pub fn stop(&mut self) {
        self.shared.stop_flag.store(true, Ordering::Release);
        self.shared.vr_playback_active.store(false, Ordering::Release);
        *self.shared.vr_playback_player.lock() = None;
        self.shared.live_video_test_enabled.store(false, Ordering::Release);
        *self.shared.live_test_stream.lock() = None;
        if let Some(handle) = self.worker_handle.take() {
            log::info!("[Moteur FPV] Arrêt et jonction du thread worker...");
            let _ = handle.join();
        }
        self.shared
            .dvr_recording_flag
            .store(false, Ordering::Release);
        *self.shared.dvr_toggle_cmd.lock() = None;
        self.control_handle().join_dvr_finalizers();

        let mut mon = self.monitor.lock();
        mon.usb_video_status = SubsystemStatus::Stopped;
        mon.openxr_status = SubsystemStatus::Stopped;
        mon.nomad_wifi_status = if self.is_head_tracking_enabled() {
            SubsystemStatus::Stopped
        } else {
            SubsystemStatus::Disabled
        };
        mon.telemetry_status = if self.is_telemetry_enabled() {
            SubsystemStatus::Stopped
        } else {
            SubsystemStatus::Disabled
        };
        mon.video_fps = 0.0;
        mon.dvr_recording = false;
        mon.dvr_elapsed_secs = 0;
        mon.dvr_status = SubsystemStatus::Stopped;
        self.shared
            .vr_passthrough_enabled
            .store(false, Ordering::Release);
        self.shared
            .vr_passthrough_supported
            .store(false, Ordering::Release);
        mon.vr_passthrough_enabled = false;
        mon.vr_passthrough_supported = false;
    }

    pub fn start(&mut self, cfg: AppConfig) {
        self.stop();
        self.shared.stop_flag.store(false, Ordering::Relaxed);
        self.shared.recenter_flag.store(false, Ordering::Relaxed);
        self.shared
            .dvr_recording_flag
            .store(false, Ordering::Relaxed);
        *self.shared.dvr_toggle_cmd.lock() = None;
        *self.shared.head_trim_deg.lock() = (0.0, 0.0);
        self.shared
            .telemetry_enabled_flag
            .store(cfg.telemetry_enabled, Ordering::Relaxed);
        self.shared
            .head_tracking_enabled_flag
            .store(cfg.head_tracking_enabled, Ordering::Relaxed);
        let initial_src = ControlSource::from_str(&cfg.control_source);
        self.shared
            .control_source_flag
            .store(initial_src.as_u8(), Ordering::Relaxed);
        self.shared
            .controller_vibration_pct
            .store(cfg.controller_vibration.min(100), Ordering::Relaxed);
        self.shared
            .controller_invert_steering
            .store(cfg.controller_invert_steering, Ordering::Relaxed);
        self.shared
            .controller_throttle_expo_pct
            .store((cfg.controller_throttle_expo.clamp(0.0, 0.8) * 100.0).round() as u8, Ordering::Relaxed);
        self.shared
            .controller_crawl_mode
            .store(cfg.controller_crawl_mode, Ordering::Relaxed);
        self.shared
            .controller_rumble_test
            .store(false, Ordering::Relaxed);
        self.shared
            .vr_passthrough_enabled
            .store(cfg.vr_passthrough, Ordering::Relaxed);
        self.shared
            .vr_passthrough_supported
            .store(false, Ordering::Relaxed);
        *self.shared.battery_params.lock() = (
            cfg.battery_cells,
            cfg.battery_warn_cell_v,
            cfg.battery_crit_cell_v,
        );
        self.shared.audio_alerts.set_enabled(cfg.audio_alerts_enabled);
        self.shared.audio_alerts.set_volume_pct(cfg.audio_volume_pct);
        *self.shared.persisted_cfg.lock() = Some(cfg.clone());
        *self.shared.gear_speed_limits.lock() = GearSpeedLimits {
            forward_min: cfg.gaz_avant_min,
            forward_max: [cfg.gear_1_max, cfg.gear_2_max, cfg.gear_3_max],
            reverse_min: cfg.gaz_arriere_min,
            reverse_max: cfg.gear_reverse_max,
        }
        .sanitized();

        *self.shared.optical_params.lock() = LiveOpticalParams {
            camera_fov_deg: cfg.camera_fov_deg,
            lens_k1: cfg.lens_k1,
            lens_k2: cfg.lens_k2,
            screen_distance_m: cfg.screen_distance_m,
            screen_width_m: cfg.screen_width_m,
            screen_offset_x_deg: cfg.screen_offset_x_deg.clamp(-30.0, 30.0),
            screen_offset_y_deg: cfg.screen_offset_y_deg.clamp(-30.0, 30.0),
            vr_osd_scale: cfg.vr_osd_scale.clamp(0.55, 1.0),
            osd_bg_opacity_pct: cfg.osd_bg_opacity_pct.min(100),
            projection_mode: ProjectionMode::from_str(&cfg.projection_mode),
            vr_lock_mode: VrLockMode::from_str(&cfg.vr_lock_mode),
            vr_hud_smoothing: cfg.vr_hud_smoothing.clamp(0.0, 1.0),
            brightness: cfg.video_brightness,
            contrast: cfg.video_contrast,
            gamma: cfg.video_gamma,
            sharpness: cfg.video_sharpness,
            horizon_stabilization: cfg.horizon_stabilization,
            stereo_sbs: cfg.stereo_sbs,
        };
        self.shared.replay_buffer.clear();
        self.shared
            .replay_save_requested
            .store(false, Ordering::Relaxed);
        *self.shared.dvr_config.lock() = DvrConfig {
            dir: cfg.dvr_dir.clone(),
            container: DvrContainer::from_str(&cfg.dvr_format),
            mode: DvrMode::from_str(&cfg.dvr_mode),
        };
        {
            let mut menu = self.shared.vr_menu_state.lock();
            menu.wifi_channel = cfg.wifi_channel;
            menu.radxa_vrx_ip = cfg.radxa_vrx_ip.clone();
            menu.quit_confirm_until = None;
        }
        self.shared
            .exit_requested_flag
            .store(false, Ordering::Relaxed);

        {
            let mut mon = self.monitor.lock();
            mon.usb_video_status = SubsystemStatus::Starting;
            mon.openxr_status = if cfg.headless {
                SubsystemStatus::Disabled
            } else {
                SubsystemStatus::Starting
            };
            mon.nomad_wifi_status = if cfg.head_tracking_enabled {
                SubsystemStatus::Starting
            } else {
                SubsystemStatus::Disabled
            };
            mon.telemetry_status = if cfg.telemetry_enabled {
                SubsystemStatus::Starting
            } else {
                SubsystemStatus::Disabled
            };
            mon.g29_status = if cfg.g29_enabled {
                SubsystemStatus::Starting
            } else {
                SubsystemStatus::Disabled
            };
            mon.active_control_source = initial_src;
            mon.controller_status = SubsystemStatus::Starting;
        }

        let shared_clone = Arc::clone(&self.shared);
        let control = self.control_handle();

        match thread::Builder::new()
            .name("fpv-engine-worker".into())
            .spawn(move || run_engine_worker(cfg, shared_clone, control))
        {
            Ok(handle) => {
                self.worker_handle = Some(handle);
            }
            Err(e) => {
                log::error!("[Moteur FPV] Impossible de créer fpv-engine-worker : {}", e);
                self.monitor.lock().openxr_status = SubsystemStatus::Error(e.to_string());
            }
        }
    }
}

impl Drop for FpvEngineController {
    fn drop(&mut self) {
        self.stop();
    }
}


pub struct EngineWorkerRefs<'a> {
    pub cfg: &'a AppConfig,
    pub shared: &'a Arc<EngineSharedState>,
    pub control: &'a EngineControlHandle,
    pub active_dvr: &'a mut Option<Arc<DvrRecorder>>,
    pub video_rx_opt: Option<&'a UsbVideoReceiver>,
    pub telem_rx_opt: &'a mut RetrySlot<TelemetryReceiver>,
    pub shared_telem_state: &'a Arc<Mutex<TelemetryState>>,
    pub head_tracker_opt: &'a mut RetrySlot<NomadHeadTracker>,
    pub g29_rx_opt: Option<&'a G29BridgeReceiver>,
    pub ctrl_worker_opt: Option<&'a SteamControllerWorker>,
    pub preview_bgra_scratch: &'a mut Vec<u8>,
}

pub fn sync_telemetry_receiver(
    cfg: &AppConfig,
    enabled: bool,
    telem_rx_opt: &mut RetrySlot<TelemetryReceiver>,
    shared_telem_state: &Arc<Mutex<TelemetryState>>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    if !enabled {
        if telem_rx_opt.inner.is_some() {
            telem_rx_opt.clear();
        }
        let mut mon = monitor.lock();
        if mon.telemetry_status != SubsystemStatus::Disabled {
            mon.telemetry_status = SubsystemStatus::Disabled;
        }
        return;
    }

    if telem_rx_opt.ready_to_try() {
        let mut allowed_peers = Vec::new();
        for ip_str in [&cfg.radxa_vrx_ip, &cfg.nomad_ip] {
            if let Ok(ip) = ip_str.trim().parse::<std::net::IpAddr>() {
                if !allowed_peers.contains(&ip) {
                    allowed_peers.push(ip);
                }
            }
        }
        match TelemetryReceiver::start_with_state(
            &cfg.usb_bind_ip,
            cfg.telemetry_udp_port,
            Arc::clone(shared_telem_state),
            allowed_peers,
        ) {
            Ok(rx) => {
                monitor.lock().telemetry_status = SubsystemStatus::Running(format!(
                    "ON - UDP :{} (+CRSF G29)",
                    cfg.telemetry_udp_port
                ));
                telem_rx_opt.inner = Some(rx);
            }
            Err(e) => {
                log::warn!(
                    "[Télémétrie OSD] Impossible d'écouter sur :{} : {}",
                    cfg.telemetry_udp_port,
                    e
                );
                monitor.lock().telemetry_status = SubsystemStatus::Warning(e.to_string());
                telem_rx_opt.record_failure();
            }
        }
    }
}

pub fn sync_head_tracker(
    cfg: &AppConfig,
    enabled: bool,
    head_tracker_opt: &mut RetrySlot<NomadHeadTracker>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    if !enabled {
        if head_tracker_opt.inner.is_some() {
            head_tracker_opt.clear();
        }
        let mut mon = monitor.lock();
        if mon.nomad_wifi_status != SubsystemStatus::Disabled {
            mon.nomad_wifi_status = SubsystemStatus::Disabled;
        }
        return;
    }

    if head_tracker_opt.ready_to_try() {
        let protocol = NomadProtocol::from_str(&cfg.ht_protocol);
        match NomadHeadTracker::new(
            &cfg.nomad_ip,
            cfg.nomad_port,
            cfg.max_pan_deg,
            cfg.max_tilt_deg,
            cfg.max_roll_deg,
            protocol,
        ) {
            Ok(ht) => {
                monitor.lock().nomad_wifi_status = SubsystemStatus::Running(format!(
                    "ON - {}:{} ({})",
                    cfg.nomad_ip,
                    cfg.nomad_port,
                    protocol.label()
                ));
                head_tracker_opt.inner = Some(ht);
            }
            Err(e) => {
                log::error!("[Wi-Fi Nomad] Échec initialisation émetteur : {}", e);
                monitor.lock().nomad_wifi_status = SubsystemStatus::Error(e.to_string());
                head_tracker_opt.record_failure();
            }
        }
    }
}

fn sync_video_status(
    cfg: &AppConfig,
    video_rx_opt: Option<&UsbVideoReceiver>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    let Some(rx) = video_rx_opt else {
        return;
    };
    let mode_label = if cfg.usb_video_mode.eq_ignore_ascii_case("uvc") {
        format!("UVC {}", cfg.uvc_device)
    } else {
        format!("UDP :{} ({})", cfg.video_udp_port, cfg.codec.to_uppercase())
    };
    let vmetrics = rx.metrics();
    let next_status = match rx.link_state() {
        VideoLinkState::Waiting => SubsystemStatus::Running(format!(
            "En attente de signal ({mode_label}, {})",
            vmetrics.decoder_name
        )),
        VideoLinkState::Live => SubsystemStatus::Running(format!(
            "Signal actif ({mode_label}, {})",
            vmetrics.decoder_name
        )),
        VideoLinkState::Lost => {
            SubsystemStatus::Warning(format!("Signal perdu — reconnexion ({mode_label})"))
        }
        VideoLinkState::Error(msg) => SubsystemStatus::Error(msg),
    };
    let mut mon = monitor.lock();
    if mon.usb_video_status != next_status {
        mon.usb_video_status = next_status;
    }
    mon.video_jitter_ms = vmetrics.jitter_ms;
    mon.video_dropped_frames = vmetrics.dropped_frames;
    mon.video_decoder_name = vmetrics.decoder_name;
}

pub fn handle_dvr_lifecycle(ctx: &mut EngineWorkerRefs<'_>) {
    if let Some(ref dvr) = *ctx.active_dvr {
        if !dvr.is_recording() {
            if let Some(recorder) = ctx.active_dvr.take() {
                if let Some(rx) = ctx.video_rx_opt {
                    rx.set_dvr_sink(None);
                }
                ctx.shared
                    .dvr_recording_flag
                    .store(false, Ordering::Release);
                let mut mon = ctx.shared.monitor.lock();
                mon.dvr_recording = false;
                mon.dvr_status =
                    SubsystemStatus::Error("DVR interrompu (erreur disque/flux)".to_string());
                if let Ok(h) = thread::Builder::new()
                    .name("dvr-finalize".into())
                    .spawn(move || recorder.stop())
                {
                    ctx.control.track_dvr_finalizer(h);
                }
            }
        }
    }

    let cmd = { ctx.shared.dvr_toggle_cmd.lock().take() };
    if let Some(start) = cmd {
        if start && ctx.active_dvr.is_none() {
            let (dir, container, mode) = {
                let conf = ctx.shared.dvr_config.lock();
                (conf.dir.clone(), conf.container, conf.mode)
            };

            let start_res = match mode {
                DvrMode::StreamCopy if ctx.cfg.usb_video_mode.eq_ignore_ascii_case("rndis") => {
                    DvrRecorder::start_stream_copy(&dir, container, &ctx.cfg.codec)
                }
                _ => DvrRecorder::start_composited_osd(
                    &dir,
                    container,
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                ),
            };

            match start_res {
                Ok(recorder) => {
                    log::info!("[DVR] Enregistrement démarré : {:?}", recorder.file_path());
                    if let Some(rx) = ctx.video_rx_opt {
                        if recorder.mode() == DvrMode::StreamCopy {
                            rx.set_dvr_sink(Some(Arc::clone(&recorder)));
                        }
                    }
                    ctx.shared.dvr_recording_flag.store(true, Ordering::Release);
                    ctx.shared.audio_alerts.trigger(AudioAlertKind::DvrStart);
                    let mut mon = ctx.shared.monitor.lock();
                    mon.dvr_recording = true;
                    mon.dvr_file_path = recorder.file_path().to_string_lossy().to_string();
                    mon.dvr_filename = recorder
                        .file_path()
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    mon.dvr_status = SubsystemStatus::Running(format!(
                        "REC ({:?}) -> {}",
                        recorder.mode(),
                        mon.dvr_filename
                    ));
                    *ctx.active_dvr = Some(recorder);
                }
                Err(e) => {
                    ctx.shared
                        .dvr_recording_flag
                        .store(false, Ordering::Release);
                    log::error!("[DVR] Échec démarrage enregistrement : {}", e);
                    ctx.shared.monitor.lock().dvr_status =
                        SubsystemStatus::Error(format!("Erreur DVR : {}", e));
                }
            }
        } else if !start && ctx.active_dvr.is_some() {
            if let Some(recorder) = ctx.active_dvr.take() {
                if let Some(rx) = ctx.video_rx_opt {
                    rx.set_dvr_sink(None);
                }
                ctx.shared
                    .dvr_recording_flag
                    .store(false, Ordering::Release);
                ctx.shared.audio_alerts.trigger(AudioAlertKind::DvrStop);
                {
                    let mut mon = ctx.shared.monitor.lock();
                    mon.dvr_recording = false;
                    mon.dvr_status = SubsystemStatus::Stopped;
                }
                if let Ok(h) = thread::Builder::new()
                    .name("dvr-finalize".into())
                    .spawn(move || {
                        recorder.stop();
                        log::info!(
                            "[DVR] Enregistrement finalisé avec succès : {:?}",
                            recorder.file_path()
                        );
                    })
                {
                    ctx.control.track_dvr_finalizer(h);
                }
            }
        }
    }

    if let Some(ref dvr) = *ctx.active_dvr {
        let mut mon = ctx.shared.monitor.lock();
        mon.dvr_recording = true;
        mon.dvr_elapsed_secs = dvr.elapsed_secs();
        mon.dvr_file_size_bytes = dvr.bytes_written();
        mon.dvr_frames_recorded = dvr.frames_recorded();
    }

    // Export asynchrone Instant Replay 30 s (Blackbox RAM -> .mkv/.mp4 + .srt)
    if ctx
        .shared
        .replay_save_requested
        .swap(false, Ordering::AcqRel)
    {
        let (dir, container) = {
            let conf = ctx.shared.dvr_config.lock();
            (conf.dir.clone(), conf.container)
        };
        let codec = ctx.cfg.codec.clone();
        let replay_buf = Arc::clone(&ctx.shared.replay_buffer);
        let monitor = Arc::clone(&ctx.shared.monitor);
        let audio = Arc::clone(&ctx.shared.audio_alerts);
        monitor.lock().replay_status_text = "Export Replay 30s en cours...".to_string();
        if let Ok(h) = thread::Builder::new()
            .name("dvr-instant-replay".into())
            .spawn(move || match replay_buf.save_instant_replay(&dir, container, &codec) {
                Ok((path, pkts, dur_s)) => {
                    let fname = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    monitor.lock().replay_status_text =
                        format!("Replay OK : {} ({:.1}s, {} pkts)", fname, dur_s, pkts);
                    audio.trigger(AudioAlertKind::ReplaySaved);
                }
                Err(e) => {
                    log::warn!("[Replay] Impossible d'exporter l'Instant Replay : {}", e);
                    monitor.lock().replay_status_text = format!("Replay : {}", e);
                }
            })
        {
            ctx.control.track_dvr_finalizer(h);
        }
    }
}

fn sync_g29_status(
    cfg: &AppConfig,
    g29_rx_opt: Option<&G29BridgeReceiver>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) -> G29State {
    if !cfg.g29_enabled {
        return G29State::default();
    }
    let Some(rx) = g29_rx_opt else {
        return G29State::default();
    };
    let st = rx.state().lock().clone();
    let status = if st.is_live() {
        SubsystemStatus::Running(format!(
            "Hub :{} ({}, {})",
            cfg.g29_udp_port,
            st.gear_label(),
            if st.armed { "ARMED" } else { "SAFE" }
        ))
    } else if st.packets_received > 0 {
        SubsystemStatus::Warning(format!("Signal G29 perdu (UDP :{})", cfg.g29_udp_port))
    } else {
        SubsystemStatus::Warning(format!("En attente G29 (UDP :{})", cfg.g29_udp_port))
    };
    let mut mon = monitor.lock();
    mon.g29_status = status;
    mon.latest_g29 = st.clone();
    st
}

fn sync_controller_status(
    control_source_flag: &Arc<AtomicU8>,
    ctrl_worker_opt: Option<&SteamControllerWorker>,
    g29_snapshot: &G29State,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) -> G29State {
    let active_src = ControlSource::from_u8(control_source_flag.load(Ordering::Acquire));
    let ctrl_state = ctrl_worker_opt
        .map(|w| w.state().lock().clone())
        .unwrap_or_default();

    let status = match active_src {
        ControlSource::SteamController => {
            if ctrl_state.connected {
                SubsystemStatus::Running(format!(
                    "{} ([{}], {})",
                    ctrl_state.device_name,
                    ctrl_state.gear_label(),
                    if ctrl_state.armed { "ARMED" } else { "SAFE" }
                ))
            } else {
                SubsystemStatus::Warning("Steam Controller non détecté".to_string())
            }
        }
        ControlSource::G29 => {
            if ctrl_state.connected {
                SubsystemStatus::Stopped
            } else {
                SubsystemStatus::Disabled
            }
        }
    };

    {
        let mut mon = monitor.lock();
        mon.active_control_source = active_src;
        mon.controller_status = status;
        mon.latest_controller = ctrl_state.clone();
    }

    if active_src == ControlSource::SteamController {
        let hub_failsafe = !g29_snapshot.is_live() || g29_snapshot.failsafe;
        let mut h = ctrl_state.to_hud_g29_state(hub_failsafe);
        h.vrx = g29_snapshot.vrx;
        merge_fresher_toast(&mut h, &g29_snapshot.toast_text, g29_snapshot.toast_until);
        h
    } else {
        let mut h = g29_snapshot.clone();
        merge_fresher_toast(&mut h, &ctrl_state.toast_text, ctrl_state.toast_until);
        h
    }
}

fn merge_fresher_toast(target: &mut G29State, other_text: &str, other_until: Option<Instant>) {
    let now = Instant::now();
    let Some(other_u) = other_until else {
        return;
    };
    if other_u <= now || other_text.is_empty() {
        return;
    }
    let target_is_fresher = target
        .toast_until
        .is_some_and(|u| u > now && !target.toast_text.is_empty() && u >= other_u);
    if !target_is_fresher {
        target.toast_text = other_text.to_string();
        target.toast_until = Some(other_u);
    }
}

/// Synchronise télémétrie/G29/contrôleur, incruste OSD sur CPU uniquement si `render_cpu_osd == true`,
/// pousse le DVR `CompositedOsd` et publie la preview BGRA directe (sans double-clone UI).
#[allow(clippy::too_many_arguments)]
pub fn compose_osd_and_publish(
    ctx: &mut EngineWorkerRefs<'_>,
    telem_on: bool,
    active_proj_label: &'static str,
    current_pose: HeadPoseSample,
    has_new_raw_frame: bool,
    has_video_stream: bool,
    last_frame_id: u64,
    frame_received_at: Option<Instant>,
    fps_counter: &mut u32,
    fps_timer: &mut Instant,
    last_preview_push: &mut Option<Instant>,
    warped_rgba: &[u8],
    composited_rgba: &mut Vec<u8>,
    render_cpu_osd: bool,
) -> (TelemetryState, G29State, bool, u64, OsdExtraOptions) {
    ctx.shared
        .dvr_recording_flag
        .store(ctx.active_dvr.is_some(), Ordering::Release);
    let g29_snapshot = sync_g29_status(ctx.cfg, ctx.g29_rx_opt, &ctx.shared.monitor);
    ctx.shared.g29_armed_flag.store(
        g29_snapshot.is_live() && g29_snapshot.armed,
        Ordering::Release,
    );
    let hud_ctrl_snapshot = sync_controller_status(
        &ctx.shared.control_source_flag,
        ctx.ctrl_worker_opt,
        &g29_snapshot,
        &ctx.shared.monitor,
    );

    let mut telem_snapshot = ctx
        .telem_rx_opt
        .inner
        .as_ref()
        .map(|t| {
            let state_arc = t.state();
            let mut st = state_arc.lock();
            st.maybe_lock_home(hud_ctrl_snapshot.armed);
            st.clone()
        })
        .unwrap_or_default();
    if telem_snapshot.packets_received == 0 {
        let mut g29_telem = ctx.shared_telem_state.lock();
        if g29_telem.packets_received > 0 {
            g29_telem.maybe_lock_home(hud_ctrl_snapshot.armed);
            telem_snapshot = g29_telem.clone();
        }
    }

    let host_battery = read_host_battery_cached();
    let (dvr_rec, dvr_secs, cur_fps, cur_jitter, cur_dropped, sc_battery) = {
        let mut mon = ctx.shared.monitor.lock();
        mon.host_battery = host_battery;
        let sc_bat = if mon.latest_controller.connected {
            mon.latest_controller
                .battery_pct
                .map(|pct| (pct, mon.latest_controller.battery_charging))
        } else {
            None
        };
        (
            mon.dvr_recording,
            mon.dvr_elapsed_secs,
            mon.video_fps,
            mon.video_jitter_ms,
            mon.video_dropped_frames,
            sc_bat,
        )
    };
    let (bat_cells, bat_warn, bat_crit) = *ctx.shared.battery_params.lock();
    ctx.shared.audio_alerts.evaluate_live_alerts(
        hud_ctrl_snapshot.armed,
        telem_snapshot.is_live(),
        telem_snapshot.cell_voltage_v(bat_cells),
        bat_warn,
        bat_crit,
        if telem_snapshot.is_live() {
            Some(telem_snapshot.link_quality_pct)
        } else {
            None
        },
    );
    let osd_bg_opacity_pct = ctx.shared.optical_params.lock().osd_bg_opacity_pct.min(100);
    let extra_osd = OsdExtraOptions {
        battery_cells: bat_cells,
        battery_warn_cell_v: bat_warn,
        battery_crit_cell_v: bat_crit,
        show_video_stats: ctx.cfg.osd_show_video_stats,
        show_gps: ctx.cfg.osd_show_gps,
        video_fps: cur_fps,
        video_jitter_ms: cur_jitter,
        video_dropped: cur_dropped,
        sc_battery,
        host_battery,
        osd_bg_opacity_pct,
    };

    // Alimentation sous-titres télémétrie .srt (DVR actif + pré-buffer Replay 30 s, throttlé ~1 Hz)
    if ctx.active_dvr.is_some() || ctx.shared.replay_buffer.buffered_bytes() > 0 {
        let gear_lbl = hud_ctrl_snapshot.gear_label();
        let caption =
            telem_snapshot.format_dvr_srt_caption(bat_cells, gear_lbl, cur_fps, cur_jitter);
        if !caption.is_empty() {
            if let Some(ref dvr) = *ctx.active_dvr {
                dvr.push_telemetry_caption(&caption);
                if telem_snapshot.gps_fix_valid {
                    dvr.push_gps_point(
                        telem_snapshot.gps_lat_deg,
                        telem_snapshot.gps_lon_deg,
                        telem_snapshot.gps_alt_m,
                    );
                }
            }
            ctx.shared.replay_buffer.push_caption(caption);
        }
    }

    let vr_menu_data = ctx.control.vr_menu_render_data();
    let vr_playback_hud = ctx.control.vr_playback_hud_data();
    let show_standby_bar =
        vr_menu_data.is_none() && vr_playback_hud.is_none() && !has_video_stream;

    let frame_slice: &[u8] = if render_cpu_osd
        && (telem_on || vr_menu_data.is_some() || vr_playback_hud.is_some() || show_standby_bar)
    {
        composited_rgba.copy_from_slice(warped_rgba);
        if let Some(ref pb_hud) = vr_playback_hud {
            OsdOverlay::render_vr_playback_bar(
                composited_rgba,
                ctx.cfg.video_width,
                ctx.cfg.video_height,
                pb_hud,
            );
        } else {
            if telem_on {
                OsdOverlay::render(
                    composited_rgba,
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                    &telem_snapshot,
                    &hud_ctrl_snapshot,
                    current_pose.pan_deg,
                    current_pose.tilt_deg,
                    current_pose.roll_deg,
                    ctx.cfg.max_pan_deg,
                    ctx.cfg.max_tilt_deg,
                    active_proj_label,
                    dvr_rec,
                    dvr_secs,
                    &extra_osd,
                );
            }
            if let Some(ref menu) = vr_menu_data {
                OsdOverlay::render_vr_menu(
                    composited_rgba,
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                    menu,
                );
            } else if show_standby_bar {
                OsdOverlay::render_vr_standby_bar(
                    composited_rgba,
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                    has_video_stream,
                    ctx.control.active_control_source(),
                    dvr_rec,
                    ctx.control.is_vr_passthrough_enabled(),
                    extra_osd.sc_battery,
                    extra_osd.host_battery,
                );
            }
        }
        composited_rgba.as_slice()
    } else {
        warped_rgba
    };

    if let Some(ref dvr) = *ctx.active_dvr {
        if dvr.mode() == DvrMode::CompositedOsd && has_new_raw_frame {
            dvr.push_slice(frame_slice);
        }
    }

    // En mode Bureau (sans OpenXR), pousser chaque nouvelle trame immédiatement (<= 4 ms)
    // pour éliminer le bridage artificiel à 30 Hz (33 ms). En VR OpenXR, garder 33 ms pour
    // ne pas voler de bande passante GPU au casque.
    let preview_min_interval = if render_cpu_osd {
        Duration::from_millis(4)
    } else {
        Duration::from_millis(33)
    };
    let push_preview = ctx.control.is_preview_active()
        && (has_new_raw_frame || !has_video_stream)
        && last_preview_push.is_none_or(|t| t.elapsed() >= preview_min_interval);

    if push_preview || fps_timer.elapsed() >= Duration::from_secs(1) || frame_received_at.is_some() {
        if push_preview || fps_timer.elapsed() >= Duration::from_secs(1) {
            sync_video_status(ctx.cfg, ctx.video_rx_opt, &ctx.shared.monitor);
        }
        let preview_buf = if push_preview {
            *last_preview_push = Some(Instant::now());
            // Conversion directe RGBA -> BGRA sur le worker (zéro swizzle/clone sur le thread UI GPUI)
            rgba_to_bgra_into(frame_slice, ctx.preview_bgra_scratch);
            Some(ctx.preview_bgra_scratch.clone())
        } else {
            None
        };
        let mut mon = ctx.shared.monitor.lock();
        if let Some(recv_at) = frame_received_at {
            let eng_ms = recv_at.elapsed().as_secs_f32() * 1000.0;
            mon.video_engine_latency_ms = if mon.video_engine_latency_ms <= 0.01 {
                eng_ms
            } else {
                mon.video_engine_latency_ms * 0.8 + eng_ms * 0.2
            };
        }
        if fps_timer.elapsed() >= Duration::from_secs(1) {
            if has_video_stream {
                mon.video_fps = *fps_counter as f32 / fps_timer.elapsed().as_secs_f32();
            } else {
                mon.video_fps = 0.0;
            }
            *fps_counter = 0;
            *fps_timer = Instant::now();
        }
        if current_pose.last_send_ok {
            mon.nomad_wifi_status = SubsystemStatus::Running(format!(
                "ON - Cible {}:{} ({} paquets)",
                ctx.cfg.nomad_ip, ctx.cfg.nomad_port, current_pose.packets_sent
            ));
        } else if current_pose.send_errors > 0 {
            mon.nomad_wifi_status = SubsystemStatus::Error(format!(
                "Erreur d'envoi UDP vers {}:{} ({} échecs)",
                ctx.cfg.nomad_ip, ctx.cfg.nomad_port, current_pose.send_errors
            ));
        }
        mon.video_frames_total = last_frame_id;
        mon.replay_buffered_bytes = ctx.shared.replay_buffer.buffered_bytes();
        mon.latest_head_pose = current_pose;
        mon.latest_telemetry = telem_snapshot.clone();
        if let Some(buf) = preview_buf {
            mon.preview_width = ctx.cfg.video_width;
            mon.preview_height = ctx.cfg.video_height;
            mon.preview_bgra = Some(buf);
            mon.preview_received_at = frame_received_at;
            mon.preview_frame_seq = mon.preview_frame_seq.wrapping_add(1);
        }
    }

    (telem_snapshot, hud_ctrl_snapshot, dvr_rec, dvr_secs, extra_osd)
}

fn run_engine_worker(
    cfg: AppConfig,
    shared: Arc<EngineSharedState>,
    control: EngineControlHandle,
) {
    // 1. Démarrage acquisition vidéo USB (préfère NV12 en mode VR pour le shader GPU Vulkan!)
    let prefer_nv12 = !cfg.headless;
    let video_rx_opt = match UsbVideoReceiver::start(
        &cfg.usb_video_mode,
        &cfg.uvc_device,
        &cfg.usb_bind_ip,
        cfg.video_udp_port,
        &cfg.codec,
        &cfg.stream_transport,
        cfg.video_width,
        cfg.video_height,
        prefer_nv12,
        cfg.zero_copy_dmabuf && !cfg.headless,
        Arc::clone(&shared.replay_buffer),
    ) {
        Ok(rx) => {
            sync_video_status(&cfg, Some(&rx), &shared.monitor);
            Some(rx)
        }
        Err(e) => {
            log::error!("[USB Vidéo] Impossible d'initialiser GStreamer : {}", e);
            shared.monitor.lock().usb_video_status = SubsystemStatus::Error(e.to_string());
            None
        }
    };

    // 2. Télémétrie OSD & Passerelle G29/CRSF
    let shared_telem_state = Arc::new(Mutex::new(TelemetryState::default()));
    let mut telem_rx_opt = RetrySlot::new();
    let telem_enabled_init = shared.telemetry_enabled_flag.load(Ordering::Acquire);
    sync_telemetry_receiver(
        &cfg,
        telem_enabled_init,
        &mut telem_rx_opt,
        &shared_telem_state,
        &shared.monitor,
    );

    let g29_rx_opt = if cfg.g29_enabled {
        let mut allowed_peers = Vec::new();
        for ip_str in [&cfg.radxa_vrx_ip, &cfg.nomad_ip] {
            if let Ok(ip) = ip_str.trim().parse::<std::net::IpAddr>() {
                if !allowed_peers.contains(&ip) {
                    allowed_peers.push(ip);
                }
            }
        }
        match G29BridgeReceiver::start(
            &cfg.usb_bind_ip,
            cfg.g29_udp_port,
            control.clone(),
            Some(Arc::clone(&shared_telem_state)),
            allowed_peers,
        ) {
            Ok(rx) => {
                shared.monitor.lock().g29_status =
                    SubsystemStatus::Running(format!("Écoute UDP :{}", cfg.g29_udp_port));
                Some(rx)
            }
            Err(e) => {
                log::warn!(
                    "[G29 Bridge] Impossible d'écouter sur :{} : {}",
                    cfg.g29_udp_port,
                    e
                );
                shared.monitor.lock().g29_status = SubsystemStatus::Warning(e.to_string());
                None
            }
        }
    } else {
        shared.monitor.lock().g29_status = SubsystemStatus::Disabled;
        None
    };

    // 3. Worker Steam Controller
    let ctrl_cfg = SteamControllerConfig {
        device_override: if cfg.controller_device.trim().is_empty() {
            None
        } else {
            Some(cfg.controller_device.trim().to_string())
        },
        steering_deadzone: cfg.controller_deadzone,
        steering_expo: cfg.controller_expo,
        trigger_deadzone: 0.05,
        invert_steering: cfg.controller_invert_steering,
    };
    let ctrl_worker_opt = match SteamControllerWorker::start(
        &cfg.radxa_vrx_ip,
        cfg.g29_udp_port,
        ctrl_cfg,
        Arc::clone(&shared.control_source_flag),
        Arc::clone(&shared.controller_vibration_pct),
        Arc::clone(&shared.controller_rumble_test),
        Arc::clone(&shared.gear_speed_limits),
        control.clone(),
        g29_rx_opt.as_ref().map(|rx| rx.state()),
        Some(Arc::clone(&shared_telem_state)),
    ) {
        Ok(w) => Some(w),
        Err(e) => {
            log::warn!(
                "[Steam Controller] Impossible de démarrer le worker contrôleur : {}",
                e
            );
            shared.monitor.lock().controller_status = SubsystemStatus::Warning(e.to_string());
            None
        }
    };

    // 4. Head-Tracking
    let mut head_tracker_opt = RetrySlot::new();
    let ht_enabled_init = shared.head_tracking_enabled_flag.load(Ordering::Acquire);
    sync_head_tracker(&cfg, ht_enabled_init, &mut head_tracker_opt, &shared.monitor);

    let mut active_dvr: Option<Arc<DvrRecorder>> = None;
    let mut preview_bgra_scratch = Vec::new();

    // 5. Boucle OpenXR (ou retry en --vr-only / fallback Bureau)
    let fallback_needed = if cfg.headless {
        log::info!(
            "[Moteur FPV] Mode Headless / Bureau actif : OpenXR ignoré, affichage direct dans GPUI."
        );
        shared.monitor.lock().openxr_status = SubsystemStatus::Disabled;
        true
    } else if cfg.vr_only {
        let mut attempt: u32 = 0;
        while !shared.stop_flag.load(Ordering::Acquire) && !control.is_exit_requested() {
            attempt = attempt.saturating_add(1);
            let xr_res = {
                let mut refs = EngineWorkerRefs {
                    cfg: &cfg,
                    shared: &shared,
                    control: &control,
                    active_dvr: &mut active_dvr,
                    video_rx_opt: video_rx_opt.as_ref(),
                    telem_rx_opt: &mut telem_rx_opt,
                    shared_telem_state: &shared_telem_state,
                    head_tracker_opt: &mut head_tracker_opt,
                    g29_rx_opt: g29_rx_opt.as_ref(),
                    ctrl_worker_opt: ctrl_worker_opt.as_ref(),
                    preview_bgra_scratch: &mut preview_bgra_scratch,
                };
                xr_session::try_run_openxr_session(&mut refs)
            };
            if shared.stop_flag.load(Ordering::Acquire) || control.is_exit_requested() {
                break;
            }
            match xr_res {
                Ok(()) => {
                    log::info!(
                        "[OpenXR] Session VR terminée par le runtime en mode --vr-only, fermeture propre."
                    );
                    control.request_exit();
                    break;
                }
                Err(xr_err) => {
                    if attempt == 1 || attempt.is_multiple_of(5) {
                        log::warn!(
                            "[OpenXR] Mode --vr-only : en attente du runtime OpenXR (tentative #{}, {})...",
                            attempt,
                            xr_err
                        );
                    }
                    shared.monitor.lock().openxr_status =
                        SubsystemStatus::Warning(format!("Attente OpenXR : {}", xr_err));
                    for _ in 0..10 {
                        if shared.stop_flag.load(Ordering::Acquire) || control.is_exit_requested() {
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
        false
    } else {
        let xr_res = {
            let mut refs = EngineWorkerRefs {
                cfg: &cfg,
                shared: &shared,
                control: &control,
                active_dvr: &mut active_dvr,
                video_rx_opt: video_rx_opt.as_ref(),
                telem_rx_opt: &mut telem_rx_opt,
                shared_telem_state: &shared_telem_state,
                head_tracker_opt: &mut head_tracker_opt,
                g29_rx_opt: g29_rx_opt.as_ref(),
                ctrl_worker_opt: ctrl_worker_opt.as_ref(),
                preview_bgra_scratch: &mut preview_bgra_scratch,
            };
            xr_session::try_run_openxr_session(&mut refs)
        };

        if !shared.stop_flag.load(Ordering::Acquire) && !control.is_exit_requested() {
            match xr_res {
                Err(xr_err) => {
                    log::warn!(
                        "[OpenXR] Session VR indisponible ({}). Bascule automatique en mode Monitoring Bureau / Simulation.",
                        xr_err
                    );
                    shared.monitor.lock().openxr_status =
                        SubsystemStatus::Warning(format!("Mode Bureau (OpenXR inactif : {})", xr_err));
                }
                Ok(()) => {
                    log::warn!(
                        "[OpenXR] Session VR terminée par le runtime. Bascule automatique en mode Monitoring Bureau / Simulation."
                    );
                    shared.monitor.lock().openxr_status =
                        SubsystemStatus::Warning("Mode Bureau (Session OpenXR terminée)".to_string());
                }
            }
            true
        } else {
            false
        }
    };

    if fallback_needed && !shared.stop_flag.load(Ordering::Acquire) && !control.is_exit_requested()
    {
        let mut refs = EngineWorkerRefs {
            cfg: &cfg,
            shared: &shared,
            control: &control,
            active_dvr: &mut active_dvr,
            video_rx_opt: video_rx_opt.as_ref(),
            telem_rx_opt: &mut telem_rx_opt,
            shared_telem_state: &shared_telem_state,
            head_tracker_opt: &mut head_tracker_opt,
            g29_rx_opt: g29_rx_opt.as_ref(),
            ctrl_worker_opt: ctrl_worker_opt.as_ref(),
            preview_bgra_scratch: &mut preview_bgra_scratch,
        };
        desktop_loop::run_desktop_fallback_loop(&mut refs);
    }

    if let Some(dvr) = active_dvr.take() {
        if let Some(ref rx) = video_rx_opt {
            rx.set_dvr_sink(None);
        }
        dvr.stop();
    }
    control.join_dvr_finalizers();

    log::info!("[Moteur FPV] Tous les sous-systèmes ont été arrêtés.");
}
