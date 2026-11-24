use crate::config::AppConfig;
use crate::controller::{
    ControlSource, GearSpeedLimits, SteamControllerConfig, SteamControllerState,
    SteamControllerWorker,
};
use crate::dome_projection::{DomeWarpLut, ProjectionMode};
use crate::dvr::{DvrContainer, DvrMode, DvrRecorder};
use crate::g29_bridge::{G29BridgeReceiver, G29State};
use crate::nomad_elrs::{HeadPoseSample, NomadHeadTracker, NomadProtocol};
use crate::telemetry_osd::{
    OsdOverlay, TelemetryReceiver, TelemetryState, VrMenuRenderData, VR_MENU_ITEM_COUNT,
};
use crate::video_usb::{UsbVideoReceiver, VideoLinkState};
use crate::vulkan_xr::VulkanXrContext;
use anyhow::{Context, Result};
use glam::{EulerRot, Quat};
use openxr as xr;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubsystemStatus {
    Stopped,
    Disabled,
    Starting,
    Running(String),
    Warning(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct LiveOpticalParams {
    pub camera_fov_deg: f32,
    pub lens_k1: f32,
    pub lens_k2: f32,
    pub screen_distance_m: f32,
    pub screen_width_m: f32,
    pub projection_mode: ProjectionMode,
}

#[derive(Debug, Clone)]
pub struct DvrConfig {
    pub dir: String,
    pub container: DvrContainer,
    pub mode: DvrMode,
}

#[derive(Debug, Clone, Default)]
struct VrMenuState {
    open: bool,
    selected_idx: usize,
    feedback: Option<(&'static str, bool, Instant)>,
}

impl VrMenuState {
    fn set_feedback(&mut self, msg: &'static str, is_err: bool) {
        self.feedback = Some((msg, is_err, Instant::now() + Duration::from_millis(2000)));
    }

    fn active_feedback(&self) -> Option<(&'static str, bool)> {
        match self.feedback {
            Some((msg, is_err, until)) if Instant::now() < until => Some((msg, is_err)),
            _ => None,
        }
    }
}

pub struct RuntimeMonitor {
    pub usb_video_status: SubsystemStatus,
    pub openxr_status: SubsystemStatus,
    pub nomad_wifi_status: SubsystemStatus,
    pub telemetry_status: SubsystemStatus,
    pub g29_status: SubsystemStatus,
    pub controller_status: SubsystemStatus,
    pub active_control_source: ControlSource,
    pub dvr_status: SubsystemStatus,
    pub dvr_recording: bool,
    pub dvr_elapsed_secs: u64,
    pub dvr_file_size_bytes: u64,
    pub dvr_frames_recorded: u64,
    pub dvr_filename: String,
    pub dvr_file_path: String,
    pub video_fps: f32,
    pub video_frames_total: u64,
    pub latest_head_pose: HeadPoseSample,
    pub latest_telemetry: TelemetryState,
    pub latest_g29: G29State,
    pub latest_controller: SteamControllerState,
    pub preview_rgba: Arc<Vec<u8>>,
    pub preview_width: u32,
    pub preview_height: u32,
    pub preview_frame_seq: u64,
    pub manual_pan_deg: f32,
    pub manual_tilt_deg: f32,
    pub manual_roll_deg: f32,
}

impl Default for RuntimeMonitor {
    fn default() -> Self {
        Self {
            usb_video_status: SubsystemStatus::Stopped,
            openxr_status: SubsystemStatus::Stopped,
            nomad_wifi_status: SubsystemStatus::Stopped,
            telemetry_status: SubsystemStatus::Disabled,
            g29_status: SubsystemStatus::Disabled,
            controller_status: SubsystemStatus::Disabled,
            active_control_source: ControlSource::G29,
            dvr_status: SubsystemStatus::Stopped,
            dvr_recording: false,
            dvr_elapsed_secs: 0,
            dvr_file_size_bytes: 0,
            dvr_frames_recorded: 0,
            dvr_filename: String::new(),
            dvr_file_path: String::new(),
            video_fps: 0.0,
            video_frames_total: 0,
            latest_head_pose: HeadPoseSample::default(),
            latest_telemetry: TelemetryState::default(),
            latest_g29: G29State::default(),
            latest_controller: SteamControllerState::default(),
            preview_rgba: Arc::new(Vec::new()),
            preview_width: 0,
            preview_height: 0,
            preview_frame_seq: 0,
            manual_pan_deg: 0.0,
            manual_tilt_deg: 0.0,
            manual_roll_deg: 0.0,
        }
    }
}

/// Poignée légère et sans verrou permettant à l'interface graphique de piloter
/// les commandes temps réel (Tare, OSD, Head-Tracking, DVR, Optique) sans jamais bloquer sur
/// le Mutex de cycle de vie du moteur (`start` / `stop`).
#[derive(Clone)]
pub struct EngineControlHandle {
    recenter_flag: Arc<AtomicBool>,
    telemetry_enabled_flag: Arc<AtomicBool>,
    head_tracking_enabled_flag: Arc<AtomicBool>,
    control_source_flag: Arc<AtomicU8>,
    controller_vibration_pct: Arc<AtomicU8>,
    controller_rumble_test: Arc<AtomicBool>,
    gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
    monitor_ref: Arc<Mutex<RuntimeMonitor>>,
    optical_params: Arc<Mutex<LiveOpticalParams>>,
    dvr_toggle_cmd: Arc<Mutex<Option<bool>>>,
    dvr_config: Arc<Mutex<DvrConfig>>,
    dvr_recording_flag: Arc<AtomicBool>,
    head_trim_deg: Arc<Mutex<(f32, f32)>>,
    preview_active_flag: Arc<AtomicBool>,
    vr_menu_state: Arc<Mutex<VrMenuState>>,
}

impl EngineControlHandle {
    pub fn request_recenter(&self) {
        *self.head_trim_deg.lock() = (0.0, 0.0);
        self.recenter_flag.store(true, Ordering::Release);
    }

    pub fn set_telemetry_enabled(&self, enabled: bool) {
        let prev = self.telemetry_enabled_flag.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            log::info!(
                "[Action Utilisateur] Télémétrie & OSD basculés sur : {}",
                if enabled { "ON (Activé)" } else { "OFF (Désactivé)" }
            );
        }
    }

    pub fn toggle_telemetry(&self) -> bool {
        let prev = self.telemetry_enabled_flag.fetch_xor(true, Ordering::AcqRel);
        let now_on = !prev;
        log::info!(
            "[Action Volant] Télémétrie & OSD basculés sur : {}",
            if now_on { "ON" } else { "OFF" }
        );
        now_on
    }

    pub fn set_head_tracking_enabled(&self, enabled: bool) {
        let prev = self.head_tracking_enabled_flag.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            log::info!(
                "[Action Utilisateur] Suivi de Tête (RadioMaster Nomad) basculé sur : {}",
                if enabled { "ON (Activé)" } else { "OFF (Désactivé)" }
            );
        }
    }

    pub fn update_optical_params(&self, opt: LiveOpticalParams) {
        *self.optical_params.lock() = opt;
    }

    pub fn cycle_projection_mode(&self) -> &'static str {
        let mut opt = self.optical_params.lock();
        opt.projection_mode = match opt.projection_mode {
            ProjectionMode::Dome140 => ProjectionMode::Cylinder140,
            ProjectionMode::Cylinder140 => ProjectionMode::FlatQuad,
            ProjectionMode::FlatQuad => ProjectionMode::Dome140,
        };
        let lbl = opt.projection_mode.label();
        log::info!("[Action Volant] Mode de projection VR : {}", lbl);
        lbl
    }

    pub fn adjust_head_trim(&self, delta_pan_deg: f32, delta_tilt_deg: f32) {
        let mut trim = self.head_trim_deg.lock();
        trim.0 = (trim.0 + delta_pan_deg).clamp(-30.0, 30.0);
        trim.1 = (trim.1 + delta_tilt_deg).clamp(-30.0, 30.0);
    }

    pub fn update_dvr_config(&self, dir: String, container: DvrContainer, mode: DvrMode) {
        *self.dvr_config.lock() = DvrConfig { dir, container, mode };
    }

    pub fn start_dvr(&self) {
        *self.dvr_toggle_cmd.lock() = Some(true);
    }

    pub fn stop_dvr(&self) {
        *self.dvr_toggle_cmd.lock() = Some(false);
    }

    pub fn toggle_dvr(&self) -> bool {
        let is_rec = self.dvr_recording_flag.load(Ordering::Acquire);
        let next = !is_rec;
        *self.dvr_toggle_cmd.lock() = Some(next);
        next
    }

    pub fn active_control_source(&self) -> ControlSource {
        ControlSource::from_u8(self.control_source_flag.load(Ordering::Acquire))
    }

    /// Bascule la source de conduite (Volant G29 <-> Steam Controller).
    /// Refusé par sécurité tant que le véhicule est armé.
    pub fn set_control_source(&self, target: ControlSource) -> Result<(), String> {
        let current = self.active_control_source();
        if current == target {
            return Ok(());
        }
        // Verrou unique englobant vérification + bascule pour éviter toute race TOCTOU sur l'armement.
        let mut mon = self.monitor_ref.lock();
        let armed_now = match current {
            ControlSource::G29 => mon.latest_g29.is_live() && mon.latest_g29.armed,
            ControlSource::SteamController => mon.latest_controller.armed,
        };
        if armed_now {
            let msg = format!(
                "Bascule vers {} refusée : désarmez d'abord le véhicule !",
                target.label()
            );
            log::warn!("[Contrôleur] {}", msg);
            return Err(msg);
        }
        self.control_source_flag
            .store(target.as_u8(), Ordering::Release);
        mon.active_control_source = target;
        log::info!(
            "[Action Utilisateur] Source de conduite basculée sur : {}",
            target.label()
        );
        Ok(())
    }

    #[allow(dead_code)]
    pub fn controller_vibration_pct(&self) -> u8 {
        self.controller_vibration_pct.load(Ordering::Acquire).min(100)
    }

    /// Modifie à chaud l'intensité des vibrations haptiques du Steam Controller (0..=100%).
    pub fn set_controller_vibration_pct(&self, pct: u8) {
        let clamped = pct.min(100);
        let prev = self
            .controller_vibration_pct
            .swap(clamped, Ordering::AcqRel);
        if prev != clamped {
            self.monitor_ref.lock().latest_controller.vibration_pct = clamped;
            log::info!(
                "[Action Utilisateur] Vibrations Steam Controller réglées sur : {}%",
                clamped
            );
        }
    }

    /// Déclenche une impulsion de test gauche/droite (250 ms + 250 ms) sur le Steam Controller.
    pub fn trigger_controller_rumble_test(&self) {
        self.controller_rumble_test.store(true, Ordering::Release);
        log::info!("[Action Utilisateur] Test haptique Steam Controller déclenché.");
    }

    /// Met à jour à chaud les seuils/plafonds CRSF des vitesses (G29 + Steam Controller).
    pub fn set_gear_speed_limits(&self, limits: GearSpeedLimits) {
        let sanitized = limits.sanitized();
        let mut guard = self.gear_speed_limits.lock();
        if *guard != sanitized {
            *guard = sanitized;
            log::info!(
                "[Action Utilisateur] Vitesses CRSF réglées : AV_MIN={} | 1ère={} | 2ème={} | 3ème={} | AR_MIN={} | AR_MAX={}",
                sanitized.forward_min,
                sanitized.forward_max[0],
                sanitized.forward_max[1],
                sanitized.forward_max[2],
                sanitized.reverse_min,
                sanitized.reverse_max
            );
        }
    }

    /// Indique au moteur si l'aperçu vidéo GPUI (onglet Cockpit) consomme les frames.
    pub fn set_preview_active(&self, active: bool) {
        self.preview_active_flag.store(active, Ordering::Relaxed);
    }

    pub fn is_preview_active(&self) -> bool {
        self.preview_active_flag.load(Ordering::Relaxed)
    }

    pub fn is_vr_menu_open(&self) -> bool {
        self.vr_menu_state.lock().open
    }

    pub fn toggle_vr_menu(&self) -> bool {
        let mut st = self.vr_menu_state.lock();
        st.open = !st.open;
        if st.open {
            st.feedback = None;
        }
        let open = st.open;
        drop(st);
        log::info!(
            "[Menu VR] {}",
            if open { "Ouvert dans le casque" } else { "Fermé" }
        );
        open
    }

    pub fn close_vr_menu(&self) {
        let mut st = self.vr_menu_state.lock();
        if st.open {
            st.open = false;
            log::info!("[Menu VR] Fermé");
        }
    }

    pub fn vr_menu_move(&self, delta: isize) {
        let mut st = self.vr_menu_state.lock();
        if !st.open {
            return;
        }
        let count = VR_MENU_ITEM_COUNT as isize;
        let next = ((st.selected_idx as isize + delta).rem_euclid(count)) as usize;
        st.selected_idx = next;
    }

    pub fn vr_menu_activate(&self) {
        self.vr_menu_adjust(1);
    }

    pub fn vr_menu_adjust(&self, delta: i32) {
        let idx = {
            let st = self.vr_menu_state.lock();
            if !st.open {
                return;
            }
            st.selected_idx % VR_MENU_ITEM_COUNT
        };
        let step: i32 = if delta >= 0 { 1 } else { -1 };

        match idx {
            // 0: Source pilotage (G29 <-> Steam Controller)
            0 => {
                let target = match self.active_control_source() {
                    ControlSource::G29 => ControlSource::SteamController,
                    ControlSource::SteamController => ControlSource::G29,
                };
                match self.set_control_source(target) {
                    Ok(()) => self.vr_menu_state.lock().set_feedback("SOURCE CHANGEE", false),
                    Err(_) => self.vr_menu_state.lock().set_feedback("DESARMER D'ABORD!", true),
                }
            }
            // 1: Centrer Vue HT (Tare)
            1 => {
                self.request_recenter();
                self.vr_menu_state.lock().set_feedback("TARE HT OK", false);
            }
            // 2: Suivi Tête ON/OFF
            2 => {
                let next = !self.head_tracking_enabled_flag.load(Ordering::Acquire);
                self.set_head_tracking_enabled(next);
                self.vr_menu_state
                    .lock()
                    .set_feedback(if next { "SUIVI HT: ON" } else { "SUIVI HT: OFF" }, false);
            }
            // 3: OSD Télémétrie ON/OFF
            3 => {
                let next = self.toggle_telemetry();
                self.vr_menu_state
                    .lock()
                    .set_feedback(if next { "OSD: ON" } else { "OSD: OFF" }, false);
            }
            // 4: Mode Projection VR
            4 => {
                let mut opt = self.optical_params.lock();
                opt.projection_mode = match (opt.projection_mode, step > 0) {
                    (ProjectionMode::Dome140, true) | (ProjectionMode::FlatQuad, false) => {
                        ProjectionMode::Cylinder140
                    }
                    (ProjectionMode::Cylinder140, true) | (ProjectionMode::Dome140, false) => {
                        ProjectionMode::FlatQuad
                    }
                    _ => ProjectionMode::Dome140,
                };
                let lbl = opt.projection_mode.label();
                drop(opt);
                log::info!("[Menu VR] Mode de projection VR : {}", lbl);
                self.vr_menu_state.lock().set_feedback("PROJECTION MAJ", false);
            }
            // 5: Distance Écran Virtuel (0.8..=4.0 m)
            5 => {
                let mut opt = self.optical_params.lock();
                opt.screen_distance_m =
                    ((opt.screen_distance_m + step as f32 * 0.2) * 10.0).round() / 10.0;
                opt.screen_distance_m = opt.screen_distance_m.clamp(0.8, 4.0);
            }
            // 6: Correction optique k1 (-0.50..=0.50)
            6 => {
                let mut opt = self.optical_params.lock();
                opt.lens_k1 = ((opt.lens_k1 + step as f32 * 0.02) * 100.0).round() / 100.0;
                opt.lens_k1 = opt.lens_k1.clamp(-0.50, 0.50);
            }
            // 7: FOV Caméra (70..=180 deg)
            7 => {
                let mut opt = self.optical_params.lock();
                opt.camera_fov_deg = (opt.camera_fov_deg + step as f32 * 5.0).clamp(70.0, 180.0);
            }
            // 8: Enregistreur DVR
            8 => {
                let rec = self.toggle_dvr();
                self.vr_menu_state
                    .lock()
                    .set_feedback(if rec { "DVR DEMARRE" } else { "DVR ARRETE" }, false);
            }
            // 9: Plafond 3ème vitesse CRSF
            9 => {
                let mut limits = *self.gear_speed_limits.lock();
                limits.forward_max[2] =
                    limits.forward_max[2].saturating_add_signed((step * 10) as i16);
                self.set_gear_speed_limits(limits);
            }
            // 10: Vibrations Steam Controller (0..=100%)
            _ => {
                let cur = self.controller_vibration_pct.load(Ordering::Acquire) as i32;
                let next = (cur + step * 10).clamp(0, 100) as u8;
                self.set_controller_vibration_pct(next);
            }
        }
    }

    pub fn vr_menu_render_data(&self) -> Option<VrMenuRenderData> {
        let st = self.vr_menu_state.lock();
        if !st.open {
            return None;
        }
        let selected_idx = st.selected_idx;
        let feedback_msg = st.active_feedback();
        drop(st);

        let opt = self.optical_params.lock().clone();
        let limits = *self.gear_speed_limits.lock();
        Some(VrMenuRenderData {
            selected_idx,
            control_source: self.active_control_source(),
            head_tracking_on: self.head_tracking_enabled_flag.load(Ordering::Relaxed),
            telemetry_osd_on: self.telemetry_enabled_flag.load(Ordering::Relaxed),
            projection_label: opt.projection_mode.label(),
            screen_distance_m: opt.screen_distance_m,
            lens_k1: opt.lens_k1,
            camera_fov_deg: opt.camera_fov_deg,
            dvr_recording: self.dvr_recording_flag.load(Ordering::Relaxed),
            gear_3_max: limits.forward_max[2],
            vibration_pct: self.controller_vibration_pct.load(Ordering::Relaxed).min(100),
            feedback_msg,
        })
    }
}

pub struct FpvEngineController {
    pub monitor: Arc<Mutex<RuntimeMonitor>>,
    optical_params: Arc<Mutex<LiveOpticalParams>>,
    dvr_toggle_cmd: Arc<Mutex<Option<bool>>>,
    dvr_config: Arc<Mutex<DvrConfig>>,
    dvr_recording_flag: Arc<AtomicBool>,
    head_trim_deg: Arc<Mutex<(f32, f32)>>,
    stop_flag: Arc<AtomicBool>,
    recenter_flag: Arc<AtomicBool>,
    telemetry_enabled_flag: Arc<AtomicBool>,
    head_tracking_enabled_flag: Arc<AtomicBool>,
    control_source_flag: Arc<AtomicU8>,
    controller_vibration_pct: Arc<AtomicU8>,
    controller_rumble_test: Arc<AtomicBool>,
    gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
    preview_active_flag: Arc<AtomicBool>,
    vr_menu_state: Arc<Mutex<VrMenuState>>,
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
            projection_mode: ProjectionMode::Dome140,
        };
        let dvr_cfg = DvrConfig {
            dir: "recordings".to_string(),
            container: DvrContainer::Mkv,
            mode: DvrMode::StreamCopy,
        };

        Self {
            monitor: Arc::new(Mutex::new(RuntimeMonitor::default())),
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
            controller_vibration_pct: Arc::new(AtomicU8::new(100)),
            controller_rumble_test: Arc::new(AtomicBool::new(false)),
            gear_speed_limits: Arc::new(Mutex::new(GearSpeedLimits::default())),
            preview_active_flag: Arc::new(AtomicBool::new(true)),
            vr_menu_state: Arc::new(Mutex::new(VrMenuState::default())),
            worker_handle: None,
        }
    }

    pub fn control_handle(&self) -> EngineControlHandle {
        EngineControlHandle {
            recenter_flag: Arc::clone(&self.recenter_flag),
            telemetry_enabled_flag: Arc::clone(&self.telemetry_enabled_flag),
            head_tracking_enabled_flag: Arc::clone(&self.head_tracking_enabled_flag),
            control_source_flag: Arc::clone(&self.control_source_flag),
            controller_vibration_pct: Arc::clone(&self.controller_vibration_pct),
            controller_rumble_test: Arc::clone(&self.controller_rumble_test),
            gear_speed_limits: Arc::clone(&self.gear_speed_limits),
            monitor_ref: Arc::clone(&self.monitor),
            optical_params: Arc::clone(&self.optical_params),
            dvr_toggle_cmd: Arc::clone(&self.dvr_toggle_cmd),
            dvr_config: Arc::clone(&self.dvr_config),
            dvr_recording_flag: Arc::clone(&self.dvr_recording_flag),
            head_trim_deg: Arc::clone(&self.head_trim_deg),
            preview_active_flag: Arc::clone(&self.preview_active_flag),
            vr_menu_state: Arc::clone(&self.vr_menu_state),
        }
    }

    pub fn is_running(&self) -> bool {
        self.worker_handle
            .as_ref()
            .map(|h| !h.is_finished())
            .unwrap_or(false)
    }

    pub fn is_telemetry_enabled(&self) -> bool {
        self.telemetry_enabled_flag.load(Ordering::Acquire)
    }

    pub fn is_head_tracking_enabled(&self) -> bool {
        self.head_tracking_enabled_flag.load(Ordering::Acquire)
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.worker_handle.take() {
            log::info!("[Moteur FPV] Arrêt et jonction du thread worker...");
            let _ = handle.join();
        }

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
    }

    pub fn start(&mut self, cfg: AppConfig) {
        self.stop();
        self.stop_flag.store(false, Ordering::Relaxed);
        self.recenter_flag.store(false, Ordering::Relaxed);
        self.telemetry_enabled_flag
            .store(cfg.telemetry_enabled, Ordering::Relaxed);
        self.head_tracking_enabled_flag
            .store(cfg.head_tracking_enabled, Ordering::Relaxed);
        let initial_src = ControlSource::from_str(&cfg.control_source);
        self.control_source_flag
            .store(initial_src.as_u8(), Ordering::Relaxed);
        self.controller_vibration_pct
            .store(cfg.controller_vibration.min(100), Ordering::Relaxed);
        self.controller_rumble_test.store(false, Ordering::Relaxed);
        *self.gear_speed_limits.lock() = GearSpeedLimits {
            forward_min: cfg.gaz_avant_min,
            forward_max: [cfg.gear_1_max, cfg.gear_2_max, cfg.gear_3_max],
            reverse_min: cfg.gaz_arriere_min,
            reverse_max: cfg.gear_reverse_max,
        }
        .sanitized();

        *self.optical_params.lock() = LiveOpticalParams {
            camera_fov_deg: cfg.camera_fov_deg,
            lens_k1: cfg.lens_k1,
            lens_k2: cfg.lens_k2,
            screen_distance_m: cfg.screen_distance_m,
            screen_width_m: cfg.screen_width_m,
            projection_mode: ProjectionMode::from_str(&cfg.projection_mode),
        };
        *self.dvr_config.lock() = DvrConfig {
            dir: cfg.dvr_dir.clone(),
            container: DvrContainer::from_str(&cfg.dvr_format),
            mode: DvrMode::from_str(&cfg.dvr_mode),
        };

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

        let control_for_g29 = self.control_handle();
        let control_for_ctrl = self.control_handle();
        let control_for_loop = self.control_handle();
        let monitor_clone = Arc::clone(&self.monitor);
        let optical_clone = Arc::clone(&self.optical_params);
        let dvr_cmd_clone = Arc::clone(&self.dvr_toggle_cmd);
        let dvr_cfg_clone = Arc::clone(&self.dvr_config);
        let dvr_rec_flag_clone = Arc::clone(&self.dvr_recording_flag);
        let head_trim_clone = Arc::clone(&self.head_trim_deg);
        let stop_clone = Arc::clone(&self.stop_flag);
        let recenter_clone = Arc::clone(&self.recenter_flag);
        let telem_flag_clone = Arc::clone(&self.telemetry_enabled_flag);
        let ht_flag_clone = Arc::clone(&self.head_tracking_enabled_flag);
        let control_source_clone = Arc::clone(&self.control_source_flag);
        let controller_vib_clone = Arc::clone(&self.controller_vibration_pct);
        let controller_test_clone = Arc::clone(&self.controller_rumble_test);
        let gear_limits_clone = Arc::clone(&self.gear_speed_limits);

        let handle = thread::Builder::new()
            .name("fpv-engine-worker".into())
            .spawn(move || {
                run_engine_worker(
                    cfg,
                    monitor_clone,
                    optical_clone,
                    dvr_cmd_clone,
                    dvr_cfg_clone,
                    dvr_rec_flag_clone,
                    head_trim_clone,
                    control_for_g29,
                    control_for_ctrl,
                    control_for_loop,
                    stop_clone,
                    recenter_clone,
                    telem_flag_clone,
                    ht_flag_clone,
                    control_source_clone,
                    controller_vib_clone,
                    controller_test_clone,
                    gear_limits_clone,
                );
            })
            .expect("Impossible de créer le thread fpv-engine-worker");

        self.worker_handle = Some(handle);
    }
}

impl Drop for FpvEngineController {
    fn drop(&mut self) {
        self.stop();
    }
}

struct RetrySlot<T> {
    inner: Option<T>,
    last_fail: Option<Instant>,
}

impl<T> RetrySlot<T> {
    const RETRY_COOLDOWN: Duration = Duration::from_secs(3);

    fn new() -> Self {
        Self {
            inner: None,
            last_fail: None,
        }
    }

    fn should_retry(&self) -> bool {
        self.last_fail
            .map_or(true, |t| t.elapsed() >= Self::RETRY_COOLDOWN)
    }

    fn clear(&mut self) {
        self.inner = None;
        self.last_fail = None;
    }
}

fn sync_telemetry_receiver(
    cfg: &AppConfig,
    telem_enabled: bool,
    telem_slot: &mut RetrySlot<TelemetryReceiver>,
    shared_telem_state: &Arc<Mutex<TelemetryState>>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    if telem_enabled && telem_slot.inner.is_none() {
        if !telem_slot.should_retry() {
            return;
        }
        let mut allowed_peers = Vec::new();
        if let Ok(ip) = cfg.radxa_vrx_ip.trim().parse::<std::net::IpAddr>() {
            allowed_peers.push(ip);
        }
        if let Ok(ip) = cfg.nomad_ip.trim().parse::<std::net::IpAddr>() {
            if !allowed_peers.contains(&ip) {
                allowed_peers.push(ip);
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
                    "ON - UDP {}:{}",
                    cfg.usb_bind_ip, cfg.telemetry_udp_port
                ));
                telem_slot.inner = Some(rx);
                telem_slot.last_fail = None;
            }
            Err(e) => {
                telem_slot.last_fail = Some(Instant::now());
                log::error!(
                    "[Télémétrie OSD] Échec d'activation sur le port {} : {}",
                    cfg.telemetry_udp_port,
                    e
                );
                monitor.lock().telemetry_status = SubsystemStatus::Error(format!("{}", e));
            }
        }
    } else if !telem_enabled && (telem_slot.inner.is_some() || telem_slot.last_fail.is_some()) {
        telem_slot.clear();
        monitor.lock().telemetry_status = SubsystemStatus::Disabled;
    }
}

fn sync_head_tracker(
    cfg: &AppConfig,
    ht_enabled: bool,
    ht_slot: &mut RetrySlot<NomadHeadTracker>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    if ht_enabled && ht_slot.inner.is_none() {
        if !ht_slot.should_retry() {
            return;
        }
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
                    "ON - Cible {}:{} ({})",
                    cfg.nomad_ip,
                    cfg.nomad_port,
                    protocol.label()
                ));
                ht_slot.inner = Some(ht);
                ht_slot.last_fail = None;
            }
            Err(e) => {
                ht_slot.last_fail = Some(Instant::now());
                log::error!("[Wi-Fi Nomad] Erreur initialisation RadioMaster Nomad : {}", e);
                monitor.lock().nomad_wifi_status = SubsystemStatus::Error(format!("{}", e));
            }
        }
    } else if !ht_enabled && (ht_slot.inner.is_some() || ht_slot.last_fail.is_some()) {
        ht_slot.clear();
        monitor.lock().nomad_wifi_status = SubsystemStatus::Disabled;
    }
}

fn sync_video_status(
    cfg: &AppConfig,
    video_rx_opt: Option<&UsbVideoReceiver>,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    let status_desc = if cfg.usb_video_mode.eq_ignore_ascii_case("uvc") {
        format!("Mini-HDMI UVC ({})", cfg.uvc_device)
    } else {
        format!(
            "USB OTG RNDIS {}:{} ({}/{})",
            cfg.usb_bind_ip,
            cfg.video_udp_port,
            cfg.codec.to_uppercase(),
            cfg.stream_transport.to_uppercase()
        )
    };

    let next_status = match video_rx_opt.map(|rx| rx.link_state()) {
        Some(VideoLinkState::Live) => SubsystemStatus::Running(status_desc),
        Some(VideoLinkState::Waiting) => {
            SubsystemStatus::Warning(format!("En attente flux ({})", status_desc))
        }
        Some(VideoLinkState::Lost) => {
            SubsystemStatus::Warning(format!("Signal perdu ({})", status_desc))
        }
        Some(VideoLinkState::Error(e)) => SubsystemStatus::Error(e),
        None => SubsystemStatus::Error("Pipeline vidéo non initialisé".to_string()),
    };

    let mut mon = monitor.lock();
    if mon.usb_video_status != next_status {
        mon.usb_video_status = next_status;
    }
}

fn handle_dvr_lifecycle(
    dvr_cmd: &Arc<Mutex<Option<bool>>>,
    dvr_cfg: &Arc<Mutex<DvrConfig>>,
    active_dvr: &mut Option<Arc<DvrRecorder>>,
    video_rx: Option<&UsbVideoReceiver>,
    cfg: &AppConfig,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
) {
    let cmd = { dvr_cmd.lock().take() };
    if let Some(start) = cmd {
        if start && active_dvr.is_none() {
            let (dir, container, mode) = {
                let conf = dvr_cfg.lock();
                (conf.dir.clone(), conf.container, conf.mode)
            };

            let start_res = match mode {
                DvrMode::StreamCopy if cfg.usb_video_mode.eq_ignore_ascii_case("rndis") => {
                    DvrRecorder::start_stream_copy(&dir, container, &cfg.codec)
                }
                _ => DvrRecorder::start_composited_osd(
                    &dir,
                    container,
                    cfg.video_width,
                    cfg.video_height,
                ),
            };

            match start_res {
                Ok(recorder) => {
                    log::info!("[DVR] Enregistrement démarré : {:?}", recorder.file_path());
                    if let Some(rx) = video_rx {
                        if recorder.mode() == DvrMode::StreamCopy {
                            rx.set_dvr_sink(Some(Arc::clone(&recorder)));
                        }
                    }
                    let mut mon = monitor.lock();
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
                    *active_dvr = Some(recorder);
                }
                Err(e) => {
                    log::error!("[DVR] Échec démarrage enregistrement : {}", e);
                    monitor.lock().dvr_status = SubsystemStatus::Error(format!("Erreur DVR : {}", e));
                }
            }
        } else if !start && active_dvr.is_some() {
            if let Some(recorder) = active_dvr.take() {
                if let Some(rx) = video_rx {
                    rx.set_dvr_sink(None);
                }
                {
                    let mut mon = monitor.lock();
                    mon.dvr_recording = false;
                    mon.dvr_status = SubsystemStatus::Stopped;
                }
                // Détacher la finalisation EOS (jusqu'à 1.5s) pour ne jamais figer la boucle OpenXR VR.
                let _ = thread::Builder::new()
                    .name("dvr-finalize".into())
                    .spawn(move || {
                        recorder.stop();
                        log::info!(
                            "[DVR] Enregistrement finalisé avec succès : {:?}",
                            recorder.file_path()
                        );
                    });
            }
        }
    }

    if let Some(ref dvr) = *active_dvr {
        let mut mon = monitor.lock();
        mon.dvr_recording = true;
        mon.dvr_elapsed_secs = dvr.elapsed_secs();
        mon.dvr_file_size_bytes = dvr.bytes_written();
        mon.dvr_frames_recorded = dvr.frames_recorded();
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
        ctrl_state.to_hud_g29_state(g29_snapshot.is_live() && g29_snapshot.failsafe)
    } else {
        g29_snapshot.clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn run_engine_worker(
    cfg: AppConfig,
    monitor: Arc<Mutex<RuntimeMonitor>>,
    optical_params: Arc<Mutex<LiveOpticalParams>>,
    dvr_cmd: Arc<Mutex<Option<bool>>>,
    dvr_cfg: Arc<Mutex<DvrConfig>>,
    dvr_rec_flag: Arc<AtomicBool>,
    head_trim_deg: Arc<Mutex<(f32, f32)>>,
    control_for_g29: EngineControlHandle,
    control_for_ctrl: EngineControlHandle,
    control_for_loop: EngineControlHandle,
    stop_flag: Arc<AtomicBool>,
    recenter_flag: Arc<AtomicBool>,
    telem_enabled_flag: Arc<AtomicBool>,
    ht_enabled_flag: Arc<AtomicBool>,
    control_source_flag: Arc<AtomicU8>,
    controller_vibration_pct: Arc<AtomicU8>,
    controller_rumble_test: Arc<AtomicBool>,
    gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
) {
    let mut active_dvr: Option<Arc<DvrRecorder>> = None;
    log::info!(
        "[Moteur FPV] Initialisation (VRX Radxa Zero 3W + 8812EU, Canal {}, Profil {}, Mode USB={})...",
        cfg.wifi_channel,
        cfg.vrx_video_profile,
        cfg.usb_video_mode
    );

    // 1. Démarrage Vidéo USB (Mode OTG/RNDIS ou Mode Mini-HDMI UVC) avec superviseur autonome
    let video_rx_opt = match UsbVideoReceiver::start(
        &cfg.usb_video_mode,
        &cfg.uvc_device,
        &cfg.usb_bind_ip,
        cfg.video_udp_port,
        &cfg.codec,
        &cfg.stream_transport,
        cfg.video_width,
        cfg.video_height,
    ) {
        Ok(rx) => {
            sync_video_status(&cfg, Some(&rx), &monitor);
            Some(rx)
        }
        Err(e) => {
            log::error!("[Moteur FPV] Erreur initialisation USB Vidéo : {}", e);
            monitor.lock().usb_video_status = SubsystemStatus::Error(format!("{}", e));
            None
        }
    };

    // 2. Démarrage optionnel Télémétrie OSD (partagée avec le pont unifié G29/CRSF)
    let shared_telem_state = Arc::new(Mutex::new(TelemetryState::default()));
    let mut telem_rx_opt = RetrySlot::new();
    sync_telemetry_receiver(
        &cfg,
        telem_enabled_flag.load(Ordering::Relaxed),
        &mut telem_rx_opt,
        &shared_telem_state,
        &monitor,
    );

    // 3. Démarrage optionnel Émetteur Head-Tracking (G29 Hub / RadioMaster Nomad)
    let mut head_tracker_opt = RetrySlot::new();
    sync_head_tracker(
        &cfg,
        ht_enabled_flag.load(Ordering::Relaxed),
        &mut head_tracker_opt,
        &monitor,
    );

    // 3b. Démarrage optionnel Passerelle Unifiée UDP G29 + Télémétrie CRSF
    let g29_rx_opt = if cfg.g29_enabled {
        let allowed_g29_peers: Vec<std::net::IpAddr> = cfg
            .radxa_vrx_ip
            .trim()
            .parse::<std::net::IpAddr>()
            .into_iter()
            .collect();
        match G29BridgeReceiver::start(
            &cfg.usb_bind_ip,
            cfg.g29_udp_port,
            control_for_g29,
            Some(Arc::clone(&shared_telem_state)),
            allowed_g29_peers,
        ) {
            Ok(rx) => {
                sync_g29_status(&cfg, Some(&rx), &monitor);
                Some(rx)
            }
            Err(e) => {
                log::error!("[G29 Bridge] Erreur écoute UDP : {}", e);
                monitor.lock().g29_status = SubsystemStatus::Error(format!("{}", e));
                None
            }
        }
    } else {
        monitor.lock().g29_status = SubsystemStatus::Disabled;
        None
    };

    // 3c. Démarrage du gestionnaire Steam Controller (HIDRAW Ibex / evdev -> $SRC / $RC + haptique 0x80)
    let ctrl_cfg = SteamControllerConfig {
        device_override: if cfg.controller_device.trim().is_empty() {
            None
        } else {
            Some(cfg.controller_device.clone())
        },
        steering_deadzone: cfg.controller_deadzone,
        steering_expo: cfg.controller_expo,
        trigger_deadzone: 0.05,
        invert_steering: cfg.controller_invert_steering,
    };
    let ctrl_worker_opt = match SteamControllerWorker::start(
        &cfg.nomad_ip,
        cfg.nomad_port,
        ctrl_cfg,
        Arc::clone(&control_source_flag),
        Arc::clone(&controller_vibration_pct),
        Arc::clone(&controller_rumble_test),
        Arc::clone(&gear_speed_limits),
        control_for_ctrl,
        g29_rx_opt.as_ref().map(|rx| rx.state()),
        Some(Arc::clone(&shared_telem_state)),
    ) {
        Ok(worker) => Some(worker),
        Err(e) => {
            log::error!("[Steam Controller] Erreur démarrage worker : {}", e);
            monitor.lock().controller_status = SubsystemStatus::Error(format!("{}", e));
            None
        }
    };

    // 4. Tentative d'initialisation OpenXR sur le Steam Frame (sauf si mode VR désactivé / headless)
    let fallback_needed = if cfg.headless {
        log::info!("[OpenXR] Mode VR désactivé (Mode Bureau léger actif).");
        monitor.lock().openxr_status = SubsystemStatus::Disabled;
        true
    } else {
        let xr_res = try_run_openxr_session(
            &cfg,
            &monitor,
            &optical_params,
            &dvr_cmd,
            &dvr_cfg,
            &dvr_rec_flag,
            &head_trim_deg,
            &mut active_dvr,
            &control_for_loop,
            &stop_flag,
            &recenter_flag,
            &telem_enabled_flag,
            &ht_enabled_flag,
            &control_source_flag,
            video_rx_opt.as_ref(),
            &mut telem_rx_opt,
            &shared_telem_state,
            &mut head_tracker_opt,
            g29_rx_opt.as_ref(),
            ctrl_worker_opt.as_ref(),
        );

        if !stop_flag.load(Ordering::Acquire) {
            match xr_res {
                Err(xr_err) => {
                    log::warn!(
                        "[OpenXR] Session VR indisponible ({}). Bascule automatique en mode Monitoring Bureau / Simulation.",
                        xr_err
                    );
                    monitor.lock().openxr_status =
                        SubsystemStatus::Warning(format!("Mode Bureau (OpenXR inactif : {})", xr_err));
                }
                Ok(()) => {
                    log::warn!(
                        "[OpenXR] Session VR terminée par le runtime. Bascule automatique en mode Monitoring Bureau / Simulation."
                    );
                    monitor.lock().openxr_status =
                        SubsystemStatus::Warning("Mode Bureau (Session OpenXR terminée)".to_string());
                }
            }
            true
        } else {
            false
        }
    };

    if fallback_needed && !stop_flag.load(Ordering::Acquire) {
        run_desktop_fallback_loop(
            &cfg,
            &monitor,
            &optical_params,
            &dvr_cmd,
            &dvr_cfg,
            &dvr_rec_flag,
            &head_trim_deg,
            &mut active_dvr,
            &control_for_loop,
            &stop_flag,
            &recenter_flag,
            &telem_enabled_flag,
            &ht_enabled_flag,
            &control_source_flag,
            video_rx_opt.as_ref(),
            &mut telem_rx_opt,
            &shared_telem_state,
            &mut head_tracker_opt,
            g29_rx_opt.as_ref(),
            ctrl_worker_opt.as_ref(),
        );
    }

    if let Some(dvr) = active_dvr.take() {
        if let Some(ref rx) = video_rx_opt {
            rx.set_dvr_sink(None);
        }
        let _ = dvr.stop();
    }

    log::info!("[Moteur FPV] Tous les sous-systèmes ont été arrêtés.");
}

#[allow(clippy::too_many_arguments)]
fn compose_and_publish_frame<'a>(
    cfg: &AppConfig,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
    control: &EngineControlHandle,
    active_dvr: &Option<Arc<DvrRecorder>>,
    video_rx_opt: Option<&UsbVideoReceiver>,
    telem_rx_opt: &RetrySlot<TelemetryReceiver>,
    shared_telem_state: &Arc<Mutex<TelemetryState>>,
    g29_rx_opt: Option<&G29BridgeReceiver>,
    ctrl_worker_opt: Option<&SteamControllerWorker>,
    control_source_flag: &Arc<AtomicU8>,
    dvr_rec_flag: &Arc<AtomicBool>,
    telem_on: bool,
    active_proj_label: &'static str,
    current_pose: HeadPoseSample,
    has_new_raw_frame: bool,
    has_video_stream: bool,
    last_frame_id: u64,
    fps_counter: &mut u32,
    fps_timer: &mut Instant,
    last_preview_push: &mut Instant,
    warped_rgba: &'a [u8],
    composited_rgba: &'a mut Vec<u8>,
) -> &'a [u8] {
    dvr_rec_flag.store(active_dvr.is_some(), Ordering::Release);
    let g29_snapshot = sync_g29_status(cfg, g29_rx_opt, monitor);
    let hud_ctrl_snapshot = sync_controller_status(
        control_source_flag,
        ctrl_worker_opt,
        &g29_snapshot,
        monitor,
    );

    let mut telem_snapshot = telem_rx_opt
        .inner
        .as_ref()
        .map(|t| t.state().lock().clone())
        .unwrap_or_default();
    if telem_snapshot.packets_received == 0 {
        let g29_telem = shared_telem_state.lock();
        if g29_telem.packets_received > 0 {
            telem_snapshot = g29_telem.clone();
        }
    }

    let (dvr_rec, dvr_secs) = {
        let mon = monitor.lock();
        (mon.dvr_recording, mon.dvr_elapsed_secs)
    };

    let vr_menu_data = control.vr_menu_render_data();
    let frame_slice: &[u8] = if telem_on || vr_menu_data.is_some() {
        // Copier la trame vidéo dé-distordue propre avant incrustation OSD/Menu VR : zéro bavure à 90/120 Hz.
        composited_rgba.copy_from_slice(warped_rgba);
        if telem_on {
            OsdOverlay::render(
                composited_rgba,
                cfg.video_width,
                cfg.video_height,
                &telem_snapshot,
                &hud_ctrl_snapshot,
                current_pose.pan_deg,
                current_pose.tilt_deg,
                current_pose.roll_deg,
                cfg.max_pan_deg,
                cfg.max_tilt_deg,
                active_proj_label,
                dvr_rec,
                dvr_secs,
            );
        }
        if let Some(ref menu) = vr_menu_data {
            OsdOverlay::render_vr_menu(composited_rgba, cfg.video_width, cfg.video_height, menu);
        }
        composited_rgba.as_slice()
    } else {
        warped_rgba
    };

    if let Some(ref dvr) = *active_dvr {
        if dvr.mode() == DvrMode::CompositedOsd && has_new_raw_frame {
            dvr.push_slice(frame_slice);
        }
    }

    let push_preview = control.is_preview_active()
        && (has_new_raw_frame
            || vr_menu_data.is_some()
            || last_preview_push.elapsed() >= Duration::from_millis(33));

    if push_preview || fps_timer.elapsed() >= Duration::from_secs(1) {
        sync_video_status(cfg, video_rx_opt, monitor);
        let preview_arc = if push_preview {
            *last_preview_push = Instant::now();
            Some(Arc::new(frame_slice.to_vec()))
        } else {
            None
        };
        let mut mon = monitor.lock();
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
                cfg.nomad_ip, cfg.nomad_port, current_pose.packets_sent
            ));
        } else if current_pose.send_errors > 0 {
            mon.nomad_wifi_status = SubsystemStatus::Error(format!(
                "Erreur d'envoi UDP vers {}:{} ({} échecs)",
                cfg.nomad_ip, cfg.nomad_port, current_pose.send_errors
            ));
        }
        mon.video_frames_total = last_frame_id;
        mon.latest_head_pose = current_pose;
        mon.latest_telemetry = telem_snapshot;
        if let Some(arc) = preview_arc {
            mon.preview_width = cfg.video_width;
            mon.preview_height = cfg.video_height;
            mon.preview_rgba = arc;
            mon.preview_frame_seq = mon.preview_frame_seq.wrapping_add(1);
        }
    }

    frame_slice
}

#[allow(clippy::too_many_arguments)]
fn try_run_openxr_session(
    cfg: &AppConfig,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
    optical_params: &Arc<Mutex<LiveOpticalParams>>,
    dvr_cmd: &Arc<Mutex<Option<bool>>>,
    dvr_cfg: &Arc<Mutex<DvrConfig>>,
    dvr_rec_flag: &Arc<AtomicBool>,
    head_trim_deg: &Arc<Mutex<(f32, f32)>>,
    active_dvr: &mut Option<Arc<DvrRecorder>>,
    control: &EngineControlHandle,
    stop_flag: &Arc<AtomicBool>,
    recenter_flag: &Arc<AtomicBool>,
    telem_enabled_flag: &Arc<AtomicBool>,
    ht_enabled_flag: &Arc<AtomicBool>,
    control_source_flag: &Arc<AtomicU8>,
    video_rx_opt: Option<&UsbVideoReceiver>,
    telem_rx_opt: &mut RetrySlot<TelemetryReceiver>,
    shared_telem_state: &Arc<Mutex<TelemetryState>>,
    head_tracker_opt: &mut RetrySlot<NomadHeadTracker>,
    g29_rx_opt: Option<&G29BridgeReceiver>,
    ctrl_worker_opt: Option<&SteamControllerWorker>,
) -> Result<()> {
    let entry = unsafe {
        xr::Entry::load().context("libopenxr_loader.so introuvable sur ce système (normal sur PC sans SteamVR)")?
    };
    let available_extensions = entry
        .enumerate_extensions()
        .context("Impossible d'énumérer les extensions OpenXR")?;

    let mut enabled_extensions = xr::ExtensionSet::default();
    let use_vulkan = !cfg.headless && available_extensions.khr_vulkan_enable2;

    if use_vulkan {
        enabled_extensions.khr_vulkan_enable2 = true;
        if available_extensions.khr_composition_layer_equirect2 {
            enabled_extensions.khr_composition_layer_equirect2 = true;
        }
        if available_extensions.khr_composition_layer_cylinder {
            enabled_extensions.khr_composition_layer_cylinder = true;
        }
    } else if available_extensions.mnd_headless {
        enabled_extensions.mnd_headless = true;
    } else {
        anyhow::bail!("Runtime OpenXR sans support Vulkan ni Headless");
    }

    let instance = entry
        .create_instance(
            &xr::ApplicationInfo {
                application_name: "SteamFrameFPV",
                application_version: 1,
                engine_name: "SteamFrameNative",
                engine_version: 1,
                api_version: xr::Version::new(1, 0, 0),
            },
            &enabled_extensions,
            &[],
        )
        .context("Échec xrCreateInstance (SteamVR ou Monado n'est pas lancé)")?;

    let system = instance
        .system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)
        .context("Aucun casque VR détecté par le runtime OpenXR")?;

    let props = instance.system_properties(system)?;
    log::info!(
        "[OpenXR] Casque connecté : {} (Vendor ID: {})",
        props.system_name,
        props.vendor_id
    );

    if !use_vulkan {
        anyhow::bail!("Mode Headless sélectionné");
    }

    let mut vk_xr = VulkanXrContext::new(&instance, system, cfg.video_width, cfg.video_height)?;

    let requested_proj = ProjectionMode::from_str(&cfg.projection_mode);
    let active_proj = match requested_proj {
        ProjectionMode::Dome140 if enabled_extensions.khr_composition_layer_equirect2 => {
            ProjectionMode::Dome140
        }
        ProjectionMode::Dome140 if enabled_extensions.khr_composition_layer_cylinder => {
            ProjectionMode::Cylinder140
        }
        ProjectionMode::Cylinder140 if enabled_extensions.khr_composition_layer_cylinder => {
            ProjectionMode::Cylinder140
        }
        _ => ProjectionMode::FlatQuad,
    };

    monitor.lock().openxr_status = SubsystemStatus::Running(format!(
        "{} ({})",
        props.system_name,
        active_proj.label()
    ));

    let mut dome_lut = DomeWarpLut::new(
        cfg.video_width,
        cfg.video_height,
        cfg.camera_fov_deg,
        cfg.lens_k1,
        cfg.lens_k2,
    );
    let mut raw_frame_buf: Vec<u8> =
        Vec::with_capacity((cfg.video_width * cfg.video_height * 4) as usize);
    let mut warped_rgba = vec![0u8; (cfg.video_width * cfg.video_height * 4) as usize];
    let mut composited_rgba = vec![0u8; (cfg.video_width * cfg.video_height * 4) as usize];
    let mut last_preview_push = Instant::now() - Duration::from_secs(1);

    let session = vk_xr
        .session
        .as_ref()
        .context("Session OpenXR non initialisée")?;
    let local_space = session
        .create_reference_space(xr::ReferenceSpaceType::LOCAL, xr::Posef::IDENTITY)?;
    let view_space = session
        .create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;

    let aspect = cfg.video_width as f32 / cfg.video_height as f32;

    let mut event_storage = xr::EventDataBuffer::new();
    let mut session_running = false;
    let mut exiting = false;
    let mut exit_deadline: Option<Instant> = None;
    let mut first_pose = true;
    let mut standby_tick: u32 = 0;
    let mut fps_counter: u32 = 0;
    let mut fps_timer = Instant::now();
    let mut last_frame_id: u64 = 0;

    let loop_res: Result<()> = (|| {
        while !stop_flag.load(Ordering::Relaxed) || session_running {
            let cur_opt = optical_params.lock().clone();
            if !dome_lut.matches_params(
                cfg.video_width,
                cfg.video_height,
                cur_opt.camera_fov_deg,
                cur_opt.lens_k1,
                cur_opt.lens_k2,
            ) {
                dome_lut = DomeWarpLut::new(
                    cfg.video_width,
                    cfg.video_height,
                    cur_opt.camera_fov_deg,
                    cur_opt.lens_k1,
                    cur_opt.lens_k2,
                );
            }

            let active_proj = match cur_opt.projection_mode {
                ProjectionMode::Dome140 if enabled_extensions.khr_composition_layer_equirect2 => {
                    ProjectionMode::Dome140
                }
                ProjectionMode::Dome140 if enabled_extensions.khr_composition_layer_cylinder => {
                    ProjectionMode::Cylinder140
                }
                ProjectionMode::Cylinder140 if enabled_extensions.khr_composition_layer_cylinder => {
                    ProjectionMode::Cylinder140
                }
                _ => ProjectionMode::FlatQuad,
            };

            handle_dvr_lifecycle(
                dvr_cmd,
                dvr_cfg,
                active_dvr,
                video_rx_opt,
                cfg,
                monitor,
            );

            let telem_on = telem_enabled_flag.load(Ordering::Relaxed);
            sync_telemetry_receiver(cfg, telem_on, telem_rx_opt, shared_telem_state, monitor);

            let ht_on = ht_enabled_flag.load(Ordering::Relaxed);
            sync_head_tracker(cfg, ht_on, head_tracker_opt, monitor);

            // Si l'arrêt de l'application est demandé et que la session tourne encore, notifier proprement le runtime
            if stop_flag.load(Ordering::Relaxed) && !exiting {
                exiting = true;
                exit_deadline = Some(Instant::now() + Duration::from_millis(1500));
                log::info!("[OpenXR] Arrêt demandé, notification du runtime (request_exit)...");
                if let Some(ref s) = vk_xr.session {
                    match s.request_exit() {
                        Ok(()) => {}
                        Err(xr::sys::Result::ERROR_SESSION_NOT_RUNNING) => {
                            session_running = false;
                            break;
                        }
                        Err(e) => {
                            log::warn!("[OpenXR] Erreur lors de request_exit : {}", e);
                            break;
                        }
                    }
                } else {
                    break;
                }
            }

            // Si en cours de sortie et dépassement du délai de grâce
            if exiting {
                if let Some(deadline) = exit_deadline {
                    if Instant::now() > deadline {
                        log::warn!("[OpenXR] Timeout attente transition STOPPING, fin de session forcée.");
                        if session_running {
                            if let Some(ref s) = vk_xr.session {
                                let _ = s.end();
                            }
                            session_running = false;
                        }
                        break;
                    }
                }
            }

            while let Some(event) = instance.poll_event(&mut event_storage)? {
                use xr::Event::*;
                match event {
                    SessionStateChanged(e) => {
                        log::info!("[OpenXR] Changement d'état session : {:?}", e.state());
                        match e.state() {
                            xr::SessionState::READY => {
                                if !exiting {
                                    if let Some(ref s) = vk_xr.session {
                                        s.begin(xr::ViewConfigurationType::PRIMARY_STEREO)?;
                                        session_running = true;
                                    }
                                }
                            }
                            xr::SessionState::STOPPING => {
                                log::info!("[OpenXR] État STOPPING reçu, appel de session.end()...");
                                if let Some(ref s) = vk_xr.session {
                                    let _ = s.end();
                                }
                                session_running = false;
                                if exiting {
                                    break;
                                }
                            }
                            xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                                session_running = false;
                                break;
                            }
                            _ => {}
                        }
                    }
                    ReferenceSpaceChangePending(_) => {
                        first_pose = true;
                    }
                    InstanceLossPending(_) => {
                        session_running = false;
                        break;
                    }
                    _ => {}
                }
            }

            if !session_running || exiting {
                thread::sleep(Duration::from_millis(10));
                continue;
            }

            let xr_frame_state = vk_xr
                .frame_wait
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("FrameWaiter absent"))?
                .wait()?;
            let frame_stream = vk_xr
                .frame_stream
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("FrameStream absent"))?;
            frame_stream.begin()?;

            let location = view_space.locate(&local_space, xr_frame_state.predicted_display_time)?;
            let mut current_pose = HeadPoseSample::default();

            if location
                .location_flags
                .contains(xr::SpaceLocationFlags::ORIENTATION_VALID)
            {
                let q = location.pose.orientation;
                let quat = Quat::from_xyzw(q.x, q.y, q.z, q.w);

                if let Some(ref mut ht) = head_tracker_opt.inner {
                    if first_pose || recenter_flag.swap(false, Ordering::Relaxed) {
                        ht.recenter(quat);
                        first_pose = false;
                    }
                    let (trim_pan, trim_tilt) = *head_trim_deg.lock();
                    let trim_q = Quat::from_euler(
                        EulerRot::YXZ,
                        (-trim_pan).to_radians(),
                        trim_tilt.to_radians(),
                        0.0,
                    );
                    if let Ok(sample) = ht.send_pose(quat * trim_q) {
                        current_pose = sample;
                    }
                }
            }

            if !xr_frame_state.should_render {
                frame_stream.end(
                    xr_frame_state.predicted_display_time,
                    xr::EnvironmentBlendMode::OPAQUE,
                    &[],
                )?;
                continue;
            }

            let mut has_new_raw_frame = false;
            let mut has_video_stream = false;

            if let Some(rx) = video_rx_opt {
                let lock = rx.latest_frame();
                let guard = lock.lock();
                if let Some(ref vf) = *guard {
                    if vf.received_at.elapsed() < Duration::from_millis(600) {
                        has_video_stream = true;
                        if vf.frame_id != last_frame_id {
                            last_frame_id = vf.frame_id;
                            fps_counter += 1;
                            raw_frame_buf.clear();
                            raw_frame_buf.extend_from_slice(&vf.rgba_data);
                            has_new_raw_frame = true;
                        }
                    }
                }
            }

            if has_new_raw_frame {
                dome_lut.apply(&raw_frame_buf, &mut warped_rgba);
            } else if !has_video_stream {
                standby_tick = standby_tick.wrapping_add(1);
                UsbVideoReceiver::render_standby_pattern(
                    cfg.video_width,
                    cfg.video_height,
                    standby_tick,
                    &mut warped_rgba,
                );
                OsdOverlay::draw_text(
                    &mut warped_rgba,
                    cfg.video_width,
                    cfg.video_height,
                    (cfg.video_width as i32 / 2) - 230,
                    (cfg.video_height as i32 / 2) + 70,
                    "SIGNAL VRX PERDU - RECHERCHE FLUX UDP 5600...",
                    (cfg.video_height / 360).max(2),
                    [255, 180, 40, 255],
                );
            }

            let upload_slice = compose_and_publish_frame(
                cfg,
                monitor,
                control,
                active_dvr,
                video_rx_opt,
                telem_rx_opt,
                shared_telem_state,
                g29_rx_opt,
                ctrl_worker_opt,
                control_source_flag,
                dvr_rec_flag,
                telem_on,
                active_proj.label(),
                current_pose,
                has_new_raw_frame,
                has_video_stream,
                last_frame_id,
                &mut fps_counter,
                &mut fps_timer,
                &mut last_preview_push,
                &warped_rgba,
                &mut composited_rgba,
            );

            vk_xr.upload_rgba_to_swapchain(upload_slice)?;

            let swapchain_ref = vk_xr
                .swapchain
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Swapchain absent"))?;
            let sub_image = xr::SwapchainSubImage::new()
                .swapchain(swapchain_ref)
                .image_array_index(0)
                .image_rect(xr::Rect2Di {
                    offset: xr::Offset2Di { x: 0, y: 0 },
                    extent: xr::Extent2Di {
                        width: cfg.video_width as i32,
                        height: cfg.video_height as i32,
                    },
                });

            let horizontal_fov_rad = cur_opt.camera_fov_deg.to_radians();
            let half_vert_fov_rad = (horizontal_fov_rad / aspect) * 0.5;
            let screen_height_m = cur_opt.screen_width_m / aspect;

            let frame_stream = vk_xr
                .frame_stream
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("FrameStream absent"))?;
            match active_proj {
                ProjectionMode::Dome140 => {
                    let equirect_layer = xr::CompositionLayerEquirect2KHR::new()
                        .space(&view_space)
                        .eye_visibility(xr::EyeVisibility::BOTH)
                        .sub_image(sub_image)
                        .pose(xr::Posef::IDENTITY)
                        .radius(cur_opt.screen_distance_m)
                        .central_horizontal_angle(horizontal_fov_rad)
                        .upper_vertical_angle(half_vert_fov_rad)
                        .lower_vertical_angle(-half_vert_fov_rad);

                    frame_stream.end(
                        xr_frame_state.predicted_display_time,
                        xr::EnvironmentBlendMode::OPAQUE,
                        &[&equirect_layer],
                    )?;
                }
                ProjectionMode::Cylinder140 => {
                    let cylinder_layer = xr::CompositionLayerCylinderKHR::new()
                        .space(&view_space)
                        .eye_visibility(xr::EyeVisibility::BOTH)
                        .sub_image(sub_image)
                        .pose(xr::Posef::IDENTITY)
                        .radius(cur_opt.screen_distance_m)
                        .central_angle(horizontal_fov_rad)
                        .aspect_ratio(aspect);

                    frame_stream.end(
                        xr_frame_state.predicted_display_time,
                        xr::EnvironmentBlendMode::OPAQUE,
                        &[&cylinder_layer],
                    )?;
                }
                ProjectionMode::FlatQuad => {
                    let quad_pose = xr::Posef {
                        orientation: xr::Quaternionf::IDENTITY,
                        position: xr::Vector3f {
                            x: 0.0,
                            y: 0.0,
                            z: -cur_opt.screen_distance_m,
                        },
                    };

                    let quad_layer = xr::CompositionLayerQuad::new()
                        .space(&view_space)
                        .eye_visibility(xr::EyeVisibility::BOTH)
                        .sub_image(sub_image)
                        .pose(quad_pose)
                        .size(xr::Extent2Df {
                            width: cur_opt.screen_width_m,
                            height: screen_height_m,
                        });

                    frame_stream.end(
                        xr_frame_state.predicted_display_time,
                        xr::EnvironmentBlendMode::OPAQUE,
                        &[&quad_layer],
                    )?;
                }
            }
        }
        Ok(())
    })();

    if session_running {
        log::warn!("[OpenXR] Sortie de boucle avec session encore active, appel de session.end()...");
        if let Some(ref s) = vk_xr.session {
            let _ = s.end();
        }
    }

    // Libération stricte dans l'ordre hiérarchique : Espaces -> Swapchain/Session -> Vulkan
    drop(view_space);
    drop(local_space);
    drop(vk_xr);

    loop_res
}

#[allow(clippy::too_many_arguments)]
fn run_desktop_fallback_loop(
    cfg: &AppConfig,
    monitor: &Arc<Mutex<RuntimeMonitor>>,
    optical_params: &Arc<Mutex<LiveOpticalParams>>,
    dvr_cmd: &Arc<Mutex<Option<bool>>>,
    dvr_cfg: &Arc<Mutex<DvrConfig>>,
    dvr_rec_flag: &Arc<AtomicBool>,
    head_trim_deg: &Arc<Mutex<(f32, f32)>>,
    active_dvr: &mut Option<Arc<DvrRecorder>>,
    control: &EngineControlHandle,
    stop_flag: &Arc<AtomicBool>,
    recenter_flag: &Arc<AtomicBool>,
    telem_enabled_flag: &Arc<AtomicBool>,
    ht_enabled_flag: &Arc<AtomicBool>,
    control_source_flag: &Arc<AtomicU8>,
    video_rx_opt: Option<&UsbVideoReceiver>,
    telem_rx_opt: &mut RetrySlot<TelemetryReceiver>,
    shared_telem_state: &Arc<Mutex<TelemetryState>>,
    head_tracker_opt: &mut RetrySlot<NomadHeadTracker>,
    g29_rx_opt: Option<&G29BridgeReceiver>,
    ctrl_worker_opt: Option<&SteamControllerWorker>,
) {
    let mut dome_lut = DomeWarpLut::new(
        cfg.video_width,
        cfg.video_height,
        cfg.camera_fov_deg,
        cfg.lens_k1,
        cfg.lens_k2,
    );
    let mut raw_frame_buf: Vec<u8> =
        Vec::with_capacity((cfg.video_width * cfg.video_height * 4) as usize);
    let mut warped_rgba = vec![0u8; (cfg.video_width * cfg.video_height * 4) as usize];
    let mut composited_rgba = vec![0u8; (cfg.video_width * cfg.video_height * 4) as usize];
    let mut last_preview_push = Instant::now() - Duration::from_secs(1);
    let mut standby_tick: u32 = 0;
    let mut last_frame_id: u64 = 0;
    let mut fps_counter: u32 = 0;
    let mut fps_timer = Instant::now();

    while !stop_flag.load(Ordering::Relaxed) {
        let loop_start = Instant::now();

        let cur_opt = optical_params.lock().clone();
        if !dome_lut.matches_params(
            cfg.video_width,
            cfg.video_height,
            cur_opt.camera_fov_deg,
            cur_opt.lens_k1,
            cur_opt.lens_k2,
        ) {
            dome_lut = DomeWarpLut::new(
                cfg.video_width,
                cfg.video_height,
                cur_opt.camera_fov_deg,
                cur_opt.lens_k1,
                cur_opt.lens_k2,
            );
        }
        let active_proj = cur_opt.projection_mode;

        handle_dvr_lifecycle(
            dvr_cmd,
            dvr_cfg,
            active_dvr,
            video_rx_opt,
            cfg,
            monitor,
        );

        let telem_on = telem_enabled_flag.load(Ordering::Relaxed);
        sync_telemetry_receiver(cfg, telem_on, telem_rx_opt, shared_telem_state, monitor);

        let ht_on = ht_enabled_flag.load(Ordering::Relaxed);
        sync_head_tracker(cfg, ht_on, head_tracker_opt, monitor);

        let (manual_pan, manual_tilt, manual_roll) = {
            let mut mon = monitor.lock();
            if recenter_flag.swap(false, Ordering::Relaxed) {
                mon.manual_pan_deg = 0.0;
                mon.manual_tilt_deg = 0.0;
                mon.manual_roll_deg = 0.0;
                if let Some(ref mut ht) = head_tracker_opt.inner {
                    ht.recenter(Quat::IDENTITY);
                }
            }
            (mon.manual_pan_deg, mon.manual_tilt_deg, mon.manual_roll_deg)
        };

        let mut current_pose = HeadPoseSample::default();
        if let Some(ref mut ht) = head_tracker_opt.inner {
            let (trim_pan, trim_tilt) = *head_trim_deg.lock();
            let sim_quat = Quat::from_euler(
                EulerRot::YXZ,
                (-(manual_pan + trim_pan)).to_radians(),
                (manual_tilt + trim_tilt).to_radians(),
                (-manual_roll).to_radians(),
            );
            if let Ok(sample) = ht.send_pose(sim_quat) {
                current_pose = sample;
            }
        }

        let mut has_new_raw_frame = false;
        let mut has_video_stream = false;

        if let Some(rx) = video_rx_opt {
            let lock = rx.latest_frame();
            let guard = lock.lock();
            if let Some(ref vf) = *guard {
                if vf.received_at.elapsed() < Duration::from_millis(600) {
                    has_video_stream = true;
                    if vf.frame_id != last_frame_id {
                        last_frame_id = vf.frame_id;
                        fps_counter += 1;
                        raw_frame_buf.clear();
                        raw_frame_buf.extend_from_slice(&vf.rgba_data);
                        has_new_raw_frame = true;
                    }
                }
            }
        }

        if has_new_raw_frame {
            dome_lut.apply(&raw_frame_buf, &mut warped_rgba);
        } else if !has_video_stream {
            standby_tick = standby_tick.wrapping_add(1);
            UsbVideoReceiver::render_standby_pattern(
                cfg.video_width,
                cfg.video_height,
                standby_tick,
                &mut warped_rgba,
            );
            OsdOverlay::draw_text(
                &mut warped_rgba,
                cfg.video_width,
                cfg.video_height,
                (cfg.video_width as i32 / 2) - 230,
                (cfg.video_height as i32 / 2) + 70,
                "SIGNAL VRX PERDU - RECHERCHE FLUX UDP 5600...",
                (cfg.video_height / 360).max(2),
                [255, 180, 40, 255],
            );
        }

        let _ = compose_and_publish_frame(
            cfg,
            monitor,
            control,
            active_dvr,
            video_rx_opt,
            telem_rx_opt,
            shared_telem_state,
            g29_rx_opt,
            ctrl_worker_opt,
            control_source_flag,
            dvr_rec_flag,
            telem_on,
            active_proj.label(),
            current_pose,
            has_new_raw_frame,
            has_video_stream,
            last_frame_id,
            &mut fps_counter,
            &mut fps_timer,
            &mut last_preview_push,
            &warped_rgba,
            &mut composited_rgba,
        );

        let elapsed = loop_start.elapsed();
        let target_dt = Duration::from_millis(16);
        if elapsed < target_dt {
            thread::sleep(target_dt - elapsed);
        }
    }
}
