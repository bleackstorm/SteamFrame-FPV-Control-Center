pub mod desktop_loop;
pub mod radxa_ssh;
pub mod vr_menu;
pub mod xr_session;

use crate::config::{AppConfig, VehicleProfile};
use crate::controller::{
    ControlSource, GearSpeedLimits, SteamControllerConfig, SteamControllerState,
    SteamControllerWorker,
};
use crate::dome_projection::ProjectionMode;
use crate::dvr::{DvrContainer, DvrMode, DvrRecorder};
use crate::engine::radxa_ssh::spawn_apply_radxa_channel;
use crate::engine::vr_menu::VrMenuState;
use crate::g29_bridge::{G29BridgeReceiver, G29State};
use crate::nomad_elrs::{HeadPoseSample, NomadHeadTracker, NomadProtocol};
use crate::telemetry_osd::{
    OsdExtraOptions, OsdOverlay, TelemetryReceiver, TelemetryState, VrMenuPage, VrMenuRenderData,
};
use crate::video_usb::{rgba_to_bgra_into, UsbVideoReceiver, VideoLinkState};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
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
    pub video_jitter_ms: f32,
    pub video_dropped_frames: u64,
    pub video_decoder_name: String,
    pub video_frames_total: u64,
    pub latest_head_pose: HeadPoseSample,
    pub latest_telemetry: TelemetryState,
    pub latest_g29: G29State,
    pub latest_controller: SteamControllerState,
    /// Tampon BGRA prêt pour GPUI (évite le double-clone + swizzle RGBA->BGRA sur le thread UI).
    pub preview_bgra: Arc<Vec<u8>>,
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
            video_jitter_ms: 0.0,
            video_dropped_frames: 0,
            video_decoder_name: "auto".to_string(),
            video_frames_total: 0,
            latest_head_pose: HeadPoseSample::default(),
            latest_telemetry: TelemetryState::default(),
            latest_g29: G29State::default(),
            latest_controller: SteamControllerState::default(),
            preview_bgra: Arc::new(Vec::new()),
            preview_width: 0,
            preview_height: 0,
            preview_frame_seq: 0,
            manual_pan_deg: 0.0,
            manual_tilt_deg: 0.0,
            manual_roll_deg: 0.0,
        }
    }
}

/// État partagé centralisé du moteur FPV (supprime le passage de 20 `Arc` individuels).
pub struct EngineSharedState {
    pub monitor: Arc<Mutex<RuntimeMonitor>>,
    pub optical_params: Arc<Mutex<LiveOpticalParams>>,
    pub dvr_toggle_cmd: Arc<Mutex<Option<bool>>>,
    pub dvr_config: Arc<Mutex<DvrConfig>>,
    pub dvr_recording_flag: Arc<AtomicBool>,
    pub head_trim_deg: Arc<Mutex<(f32, f32)>>,
    pub stop_flag: Arc<AtomicBool>,
    pub recenter_flag: Arc<AtomicBool>,
    pub telemetry_enabled_flag: Arc<AtomicBool>,
    pub head_tracking_enabled_flag: Arc<AtomicBool>,
    pub control_source_flag: Arc<AtomicU8>,
    pub controller_vibration_pct: Arc<AtomicU8>,
    pub controller_invert_steering: Arc<AtomicBool>,
    pub controller_rumble_test: Arc<AtomicBool>,
    pub gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
    pub preview_active_flag: Arc<AtomicBool>,
    pub exit_requested_flag: Arc<AtomicBool>,
    pub vr_menu_state: Arc<Mutex<VrMenuState>>,
    pub radxa_ssh_busy: Arc<AtomicBool>,
    pub persisted_cfg: Arc<Mutex<Option<AppConfig>>>,
    pub config_revision: Arc<AtomicU64>,
    pub dvr_finalize_handles: Arc<Mutex<Vec<JoinHandle<()>>>>,
    /// Paramètres batterie live : `(cells, warn_cell_v, crit_cell_v)`
    pub battery_params: Arc<Mutex<(u8, f32, f32)>>,
}

/// Poignée légère (`Arc::clone` unique) permettant à l'UI, au G29, au Steam Controller et à OpenXR
/// de piloter le moteur temps réel sans jamais bloquer sur `start()` / `stop()`.
#[derive(Clone)]
pub struct EngineControlHandle {
    shared: Arc<EngineSharedState>,
}

impl EngineControlHandle {
    fn persist_live_config(&self) {
        let maybe_snapshot = {
            let mut guard = self.shared.persisted_cfg.lock();
            if let Some(ref mut cfg) = *guard {
                let opt = self.shared.optical_params.lock().clone();
                let limits = *self.shared.gear_speed_limits.lock();
                let wifi_ch = self.shared.vr_menu_state.lock().wifi_channel;
                let (bat_cells, bat_warn, bat_crit) = *self.shared.battery_params.lock();
                cfg.telemetry_enabled = self.shared.telemetry_enabled_flag.load(Ordering::Acquire);
                cfg.head_tracking_enabled =
                    self.shared.head_tracking_enabled_flag.load(Ordering::Acquire);
                cfg.control_source = match self.active_control_source() {
                    ControlSource::G29 => "g29".to_string(),
                    ControlSource::SteamController => "steam".to_string(),
                };
                cfg.controller_vibration = self
                    .shared
                    .controller_vibration_pct
                    .load(Ordering::Acquire)
                    .min(100);
                cfg.controller_invert_steering = self
                    .shared
                    .controller_invert_steering
                    .load(Ordering::Acquire);
                cfg.gaz_avant_min = limits.forward_min;
                cfg.gear_1_max = limits.forward_max[0];
                cfg.gear_2_max = limits.forward_max[1];
                cfg.gear_3_max = limits.forward_max[2];
                cfg.gaz_arriere_min = limits.reverse_min;
                cfg.gear_reverse_max = limits.reverse_max;
                cfg.projection_mode = match opt.projection_mode {
                    ProjectionMode::Dome140 => "dome".to_string(),
                    ProjectionMode::Cylinder140 => "cylinder".to_string(),
                    ProjectionMode::FlatQuad => "flat".to_string(),
                };
                cfg.camera_fov_deg = opt.camera_fov_deg;
                cfg.lens_k1 = opt.lens_k1;
                cfg.lens_k2 = opt.lens_k2;
                cfg.screen_distance_m = opt.screen_distance_m;
                cfg.screen_width_m = opt.screen_width_m;
                cfg.wifi_channel = wifi_ch;
                cfg.battery_cells = bat_cells;
                cfg.battery_warn_cell_v = bat_warn;
                cfg.battery_crit_cell_v = bat_crit;
                Some(cfg.clone())
            } else {
                None
            }
        };
        self.shared.config_revision.fetch_add(1, Ordering::Release);
        if let Some(cfg) = maybe_snapshot {
            cfg.patch_saved_fields();
        }
    }

    pub fn config_revision(&self) -> u64 {
        self.shared.config_revision.load(Ordering::Acquire)
    }

    pub fn snapshot_live_config(&self) -> Option<AppConfig> {
        self.shared.persisted_cfg.lock().clone()
    }

    pub fn save_full_config(&self, cfg: &AppConfig) {
        *self.shared.persisted_cfg.lock() = Some(cfg.clone());
        *self.shared.battery_params.lock() = (
            cfg.battery_cells,
            cfg.battery_warn_cell_v,
            cfg.battery_crit_cell_v,
        );
        self.shared.config_revision.fetch_add(1, Ordering::Release);
        cfg.patch_saved_fields();
    }

    /// Applique un profil véhicule à chaud (refusé si le véhicule est armé).
    pub fn apply_vehicle_profile(&self, profile: &VehicleProfile) -> Result<(), String> {
        if self.is_vehicle_armed_now() {
            return Err("Changement de profil refusé : désarmez d'abord le véhicule !".to_string());
        }
        let target_src = ControlSource::from_str(&profile.control_source);
        self.set_control_source(target_src)?;
        self.set_invert_steering(profile.controller_invert_steering);
        self.set_gear_speed_limits(GearSpeedLimits {
            forward_min: profile.gaz_avant_min,
            forward_max: [profile.gear_1_max, profile.gear_2_max, profile.gear_3_max],
            reverse_min: profile.gaz_arriere_min,
            reverse_max: profile.gear_reverse_max,
        });
        {
            let mut opt = self.shared.optical_params.lock();
            opt.projection_mode = ProjectionMode::from_str(&profile.projection_mode);
            opt.camera_fov_deg = profile.camera_fov_deg;
            opt.lens_k1 = profile.lens_k1;
            opt.screen_distance_m = profile.screen_distance_m;
        }
        {
            let mut bat = self.shared.battery_params.lock();
            bat.0 = profile.battery_cells;
        }
        {
            let mut guard = self.shared.persisted_cfg.lock();
            if let Some(ref mut cfg) = *guard {
                profile.apply_to(cfg);
            }
        }
        self.persist_live_config();
        log::info!("[Profil Véhicule] Profil '{}' appliqué.", profile.name);
        Ok(())
    }

    pub fn battery_alert_params(&self) -> (u8, f32) {
        let (cells, _, crit) = *self.shared.battery_params.lock();
        (cells, crit)
    }

    pub fn set_battery_cells(&self, cells: u8) {
        self.shared.battery_params.lock().0 = cells.min(6);
        self.persist_live_config();
    }

    pub fn track_dvr_finalizer(&self, handle: JoinHandle<()>) {
        let mut guard = self.shared.dvr_finalize_handles.lock();
        guard.retain(|h| !h.is_finished());
        guard.push(handle);
    }

    pub fn join_dvr_finalizers(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.shared.dvr_finalize_handles.lock();
            std::mem::take(&mut *guard)
        };
        for h in handles {
            let _ = h.join();
        }
    }

    pub fn invert_steering(&self) -> bool {
        self.shared
            .controller_invert_steering
            .load(Ordering::Acquire)
    }

    pub fn set_invert_steering(&self, invert: bool) {
        let prev = self
            .shared
            .controller_invert_steering
            .swap(invert, Ordering::AcqRel);
        if prev != invert {
            log::info!(
                "[Action Utilisateur] Inversion direction Steam Controller : {}",
                if invert { "Inversée" } else { "Normale" }
            );
            self.persist_live_config();
        }
    }

    pub fn request_recenter(&self) {
        *self.shared.head_trim_deg.lock() = (0.0, 0.0);
        self.shared.recenter_flag.store(true, Ordering::Release);
    }

    pub fn set_telemetry_enabled(&self, enabled: bool) {
        let prev = self
            .shared
            .telemetry_enabled_flag
            .swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            log::info!(
                "[Action Utilisateur] Télémétrie & OSD basculés sur : {}",
                if enabled { "ON (Activé)" } else { "OFF (Désactivé)" }
            );
            self.persist_live_config();
        }
    }

    pub fn toggle_telemetry(&self) -> bool {
        let prev = self
            .shared
            .telemetry_enabled_flag
            .fetch_xor(true, Ordering::AcqRel);
        let now_on = !prev;
        log::info!(
            "[Action Volant] Télémétrie & OSD basculés sur : {}",
            if now_on { "ON" } else { "OFF" }
        );
        self.persist_live_config();
        now_on
    }

    pub fn set_head_tracking_enabled(&self, enabled: bool) {
        let prev = self
            .shared
            .head_tracking_enabled_flag
            .swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            if enabled {
                self.shared.recenter_flag.store(true, Ordering::Release);
            }
            log::info!(
                "[Action Utilisateur] Suivi de Tête (RadioMaster Nomad) basculé sur : {}",
                if enabled { "ON (Activé)" } else { "OFF (Désactivé)" }
            );
            self.persist_live_config();
        }
    }

    pub fn update_optical_params(&self, opt: LiveOpticalParams) {
        *self.shared.optical_params.lock() = opt;
        self.persist_live_config();
    }

    pub fn cycle_projection_mode(&self) -> &'static str {
        let mut opt = self.shared.optical_params.lock();
        opt.projection_mode = match opt.projection_mode {
            ProjectionMode::Dome140 => ProjectionMode::Cylinder140,
            ProjectionMode::Cylinder140 => ProjectionMode::FlatQuad,
            ProjectionMode::FlatQuad => ProjectionMode::Dome140,
        };
        let lbl = opt.projection_mode.label();
        drop(opt);
        log::info!("[Action Volant] Mode de projection VR : {}", lbl);
        self.persist_live_config();
        lbl
    }

    pub fn adjust_head_trim(&self, delta_pan_deg: f32, delta_tilt_deg: f32) {
        let mut trim = self.shared.head_trim_deg.lock();
        trim.0 = (trim.0 + delta_pan_deg).clamp(-30.0, 30.0);
        trim.1 = (trim.1 + delta_tilt_deg).clamp(-30.0, 30.0);
    }

    pub fn update_dvr_config(&self, dir: String, container: DvrContainer, mode: DvrMode) {
        *self.shared.dvr_config.lock() = DvrConfig {
            dir,
            container,
            mode,
        };
    }

    pub fn start_dvr(&self) {
        *self.shared.dvr_toggle_cmd.lock() = Some(true);
    }

    pub fn stop_dvr(&self) {
        *self.shared.dvr_toggle_cmd.lock() = Some(false);
    }

    pub fn toggle_dvr(&self) -> bool {
        let is_rec = self.shared.dvr_recording_flag.load(Ordering::Acquire);
        let next = !is_rec;
        *self.shared.dvr_toggle_cmd.lock() = Some(next);
        next
    }

    pub fn active_control_source(&self) -> ControlSource {
        ControlSource::from_u8(self.shared.control_source_flag.load(Ordering::Acquire))
    }

    pub fn set_control_source(&self, target: ControlSource) -> Result<(), String> {
        let current = self.active_control_source();
        if current == target {
            return Ok(());
        }
        let mut mon = self.shared.monitor.lock();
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
        self.shared
            .control_source_flag
            .store(target.as_u8(), Ordering::Release);
        mon.active_control_source = target;
        drop(mon);
        log::info!(
            "[Action Utilisateur] Source de conduite basculée sur : {}",
            target.label()
        );
        self.persist_live_config();
        Ok(())
    }

    #[allow(dead_code)]
    pub fn controller_vibration_pct(&self) -> u8 {
        self.shared
            .controller_vibration_pct
            .load(Ordering::Acquire)
            .min(100)
    }

    pub fn set_controller_vibration_pct(&self, pct: u8) {
        let clamped = pct.min(100);
        let prev = self
            .shared
            .controller_vibration_pct
            .swap(clamped, Ordering::AcqRel);
        if prev != clamped {
            self.shared.monitor.lock().latest_controller.vibration_pct = clamped;
            log::info!(
                "[Action Utilisateur] Vibrations Steam Controller réglées sur : {}%",
                clamped
            );
            self.persist_live_config();
        }
    }

    pub fn trigger_controller_rumble_test(&self) {
        self.shared
            .controller_rumble_test
            .store(true, Ordering::Release);
        log::info!("[Action Utilisateur] Test haptique Steam Controller déclenché.");
    }

    pub fn set_gear_speed_limits(&self, limits: GearSpeedLimits) {
        let sanitized = limits.sanitized();
        let changed = {
            let mut guard = self.shared.gear_speed_limits.lock();
            if *guard != sanitized {
                *guard = sanitized;
                true
            } else {
                false
            }
        };
        if changed {
            log::info!(
                "[Action Utilisateur] Vitesses CRSF réglées : AV_MIN={} | 1ère={} | 2ème={} | 3ème={} | AR_MIN={} | AR_MAX={}",
                sanitized.forward_min,
                sanitized.forward_max[0],
                sanitized.forward_max[1],
                sanitized.forward_max[2],
                sanitized.reverse_min,
                sanitized.reverse_max
            );
            self.persist_live_config();
        }
    }

    pub fn set_preview_active(&self, active: bool) {
        self.shared
            .preview_active_flag
            .store(active, Ordering::Relaxed);
    }

    pub fn is_preview_active(&self) -> bool {
        self.shared.preview_active_flag.load(Ordering::Relaxed)
    }

    pub fn is_exit_requested(&self) -> bool {
        self.shared.exit_requested_flag.load(Ordering::Acquire)
    }

    pub fn request_exit(&self) {
        self.shared
            .exit_requested_flag
            .store(true, Ordering::Release);
        log::info!("[Menu VR] Demande de fermeture propre de l'application.");
    }

    pub fn is_vr_menu_open(&self) -> bool {
        self.shared.vr_menu_state.lock().open
    }

    pub fn toggle_vr_menu(&self) -> bool {
        let open = self.shared.vr_menu_state.lock().toggle();
        log::info!(
            "[Menu VR] {}",
            if open { "Ouvert dans le casque" } else { "Fermé" }
        );
        open
    }

    pub fn vr_menu_back(&self) -> bool {
        let still_open = self.shared.vr_menu_state.lock().back();
        if !still_open {
            log::info!("[Menu VR] Fermé");
        }
        still_open
    }

    /// Retourne `true` si le menu a été fermé, `false` s'il est simplement revenu du sous-menu Avancé.
    pub fn close_vr_menu(&self) -> bool {
        !self.vr_menu_back()
    }

    pub fn vr_menu_move(&self, delta: isize) {
        self.shared.vr_menu_state.lock().move_selection(delta);
    }

    pub fn vr_menu_activate(&self) {
        self.vr_menu_action(1, true);
    }

    pub fn vr_menu_adjust(&self, delta: i32) {
        self.vr_menu_action(delta, false);
    }

    fn is_vehicle_armed_now(&self) -> bool {
        let current = self.active_control_source();
        let mon = self.shared.monitor.lock();
        match current {
            ControlSource::G29 => mon.latest_g29.is_live() && mon.latest_g29.armed,
            ControlSource::SteamController => mon.latest_controller.armed,
        }
    }

    fn vr_menu_action(&self, delta: i32, is_activate: bool) {
        let (page, idx) = {
            let st = self.shared.vr_menu_state.lock();
            if !st.open {
                return;
            }
            (st.page, st.selected_idx % st.page.item_count())
        };
        let step: i32 = if delta >= 0 { 1 } else { -1 };

        match (page, idx) {
            (VrMenuPage::Main, 0) => {
                let target = match self.active_control_source() {
                    ControlSource::G29 => ControlSource::SteamController,
                    ControlSource::SteamController => ControlSource::G29,
                };
                match self.set_control_source(target) {
                    Ok(()) => self
                        .shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("SOURCE CHANGEE", false),
                    Err(_) => self
                        .shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("DESARMER D'ABORD!", true),
                }
            }
            (VrMenuPage::Main, 1) => {
                if !is_activate {
                    return;
                }
                self.request_recenter();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("TARE HT OK", false);
            }
            (VrMenuPage::Main, 2) => {
                let mut opt = self.shared.optical_params.lock();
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
                self.persist_live_config();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("PROJECTION MAJ", false);
            }
            (VrMenuPage::Main, 3) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.screen_distance_m =
                        ((opt.screen_distance_m + step as f32 * 0.2) * 10.0).round() / 10.0;
                    opt.screen_distance_m = opt.screen_distance_m.clamp(0.8, 4.0);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Main, 4) => {
                let next = self.toggle_telemetry();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(if next { "OSD: ON" } else { "OSD: OFF" }, false);
            }
            (VrMenuPage::Main, 5) => {
                if !is_activate {
                    return;
                }
                let rec = self.toggle_dvr();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(if rec { "DVR DEMARRE" } else { "DVR ARRETE" }, false);
            }
            (VrMenuPage::Main, 6) => {
                if !is_activate {
                    return;
                }
                let mut st = self.shared.vr_menu_state.lock();
                st.page = VrMenuPage::Advanced;
                st.selected_idx = 0;
                st.quit_confirm_until = None;
                st.feedback = None;
            }
            (VrMenuPage::Main, _) => {
                if !is_activate {
                    return;
                }
                if self.is_vehicle_armed_now() {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("DESARMER D'ABORD!", true);
                    return;
                }
                let confirmed = {
                    let mut st = self.shared.vr_menu_state.lock();
                    if st.quit_confirm_pending() {
                        st.open = false;
                        st.quit_confirm_until = None;
                        true
                    } else {
                        st.quit_confirm_until = Some(Instant::now() + Duration::from_secs(3));
                        st.set_feedback("REAPPUYER POUR QUITTER", true);
                        false
                    }
                };
                if confirmed {
                    self.request_exit();
                }
            }
            (VrMenuPage::Advanced, 0) => {
                if !is_activate {
                    return;
                }
                let mut st = self.shared.vr_menu_state.lock();
                st.page = VrMenuPage::Main;
                st.selected_idx = 6;
                st.feedback = None;
            }
            (VrMenuPage::Advanced, 1) => {
                let next = !self.shared.head_tracking_enabled_flag.load(Ordering::Acquire);
                self.set_head_tracking_enabled(next);
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(if next { "SUIVI HT: ON" } else { "SUIVI HT: OFF" }, false);
            }
            (VrMenuPage::Advanced, 2) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.lens_k1 = ((opt.lens_k1 + step as f32 * 0.02) * 100.0).round() / 100.0;
                    opt.lens_k1 = opt.lens_k1.clamp(-0.50, 0.50);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Advanced, 3) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.camera_fov_deg =
                        (opt.camera_fov_deg + step as f32 * 5.0).clamp(70.0, 180.0);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Advanced, 4) => {
                let mut limits = *self.shared.gear_speed_limits.lock();
                limits.forward_max[2] =
                    limits.forward_max[2].saturating_add_signed((step * 10) as i16);
                self.set_gear_speed_limits(limits);
            }
            (VrMenuPage::Advanced, 5) => {
                let cur = self.shared.controller_vibration_pct.load(Ordering::Acquire) as i32;
                let next = (cur + step * 10).clamp(0, 100) as u8;
                self.set_controller_vibration_pct(next);
            }
            (VrMenuPage::Advanced, _) => {
                if is_activate {
                    let (ch, ip_str) = {
                        let st = self.shared.vr_menu_state.lock();
                        (st.wifi_channel, st.radxa_vrx_ip.clone())
                    };
                    self.persist_live_config();
                    spawn_apply_radxa_channel(
                        ch,
                        ip_str,
                        Arc::clone(&self.shared.vr_menu_state),
                        Arc::clone(&self.shared.radxa_ssh_busy),
                    );
                } else {
                    self.shared.vr_menu_state.lock().cycle_wifi_channel(step);
                    self.persist_live_config();
                }
            }
        }
    }

    pub fn vr_menu_render_data(&self) -> Option<VrMenuRenderData> {
        let st = self.shared.vr_menu_state.lock();
        if !st.open {
            return None;
        }
        let page = st.page;
        let selected_idx = st.selected_idx % page.item_count();
        let wifi_channel = st.wifi_channel;
        let quit_confirm_pending = st.quit_confirm_pending();
        let feedback_msg = st.active_feedback();
        drop(st);

        let opt = self.shared.optical_params.lock().clone();
        let limits = *self.shared.gear_speed_limits.lock();
        Some(VrMenuRenderData {
            page,
            selected_idx,
            control_source: self.active_control_source(),
            head_tracking_on: self
                .shared
                .head_tracking_enabled_flag
                .load(Ordering::Relaxed),
            telemetry_osd_on: self.shared.telemetry_enabled_flag.load(Ordering::Relaxed),
            projection_label: opt.projection_mode.label(),
            screen_distance_m: opt.screen_distance_m,
            lens_k1: opt.lens_k1,
            camera_fov_deg: opt.camera_fov_deg,
            dvr_recording: self.shared.dvr_recording_flag.load(Ordering::Relaxed),
            gear_3_max: limits.forward_max[2],
            vibration_pct: self
                .shared
                .controller_vibration_pct
                .load(Ordering::Relaxed)
                .min(100),
            wifi_channel,
            quit_confirm_pending,
            feedback_msg,
        })
    }
}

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
            projection_mode: ProjectionMode::Dome140,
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
            controller_vibration_pct: Arc::new(AtomicU8::new(100)),
            controller_invert_steering: Arc::new(AtomicBool::new(false)),
            controller_rumble_test: Arc::new(AtomicBool::new(false)),
            gear_speed_limits: Arc::new(Mutex::new(GearSpeedLimits::default())),
            preview_active_flag: Arc::new(AtomicBool::new(true)),
            exit_requested_flag: Arc::new(AtomicBool::new(false)),
            vr_menu_state: Arc::new(Mutex::new(VrMenuState::default())),
            radxa_ssh_busy: Arc::new(AtomicBool::new(false)),
            persisted_cfg: Arc::new(Mutex::new(None)),
            config_revision: Arc::new(AtomicU64::new(0)),
            dvr_finalize_handles: Arc::new(Mutex::new(Vec::new())),
            battery_params: Arc::new(Mutex::new((0, 3.5, 3.3))),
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
            .controller_rumble_test
            .store(false, Ordering::Relaxed);
        *self.shared.battery_params.lock() = (
            cfg.battery_cells,
            cfg.battery_warn_cell_v,
            cfg.battery_crit_cell_v,
        );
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
            projection_mode: ProjectionMode::from_str(&cfg.projection_mode),
        };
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

pub struct RetrySlot<T> {
    pub inner: Option<T>,
    last_fail: Option<Instant>,
}

impl<T> RetrySlot<T> {
    const RETRY_COOLDOWN: Duration = Duration::from_secs(3);

    pub fn new() -> Self {
        Self {
            inner: None,
            last_fail: None,
        }
    }

    pub fn clear(&mut self) {
        self.inner = None;
        self.last_fail = None;
    }

    pub fn ready_to_try(&self) -> bool {
        self.inner.is_none()
            && self
                .last_fail
                .map(|t| t.elapsed() >= Self::RETRY_COOLDOWN)
                .unwrap_or(true)
    }

    pub fn record_failure(&mut self) {
        self.last_fail = Some(Instant::now());
    }
}

/// Contexte emprunté unique passé aux boucles OpenXR et Bureau (remplace 20 paramètres).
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
        ctrl_state.to_hud_g29_state(hub_failsafe)
    } else {
        g29_snapshot.clone()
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
        .map(|t| t.state().lock().clone())
        .unwrap_or_default();
    if telem_snapshot.packets_received == 0 {
        let g29_telem = ctx.shared_telem_state.lock();
        if g29_telem.packets_received > 0 {
            telem_snapshot = g29_telem.clone();
        }
    }

    let (dvr_rec, dvr_secs, cur_fps, cur_jitter, cur_dropped) = {
        let mon = ctx.shared.monitor.lock();
        (
            mon.dvr_recording,
            mon.dvr_elapsed_secs,
            mon.video_fps,
            mon.video_jitter_ms,
            mon.video_dropped_frames,
        )
    };
    let (bat_cells, bat_warn, bat_crit) = *ctx.shared.battery_params.lock();
    let extra_osd = OsdExtraOptions {
        battery_cells: bat_cells,
        battery_warn_cell_v: bat_warn,
        battery_crit_cell_v: bat_crit,
        show_video_stats: ctx.cfg.osd_show_video_stats,
        show_gps: ctx.cfg.osd_show_gps,
        video_fps: cur_fps,
        video_jitter_ms: cur_jitter,
        video_dropped: cur_dropped,
    };

    let vr_menu_data = ctx.control.vr_menu_render_data();
    let show_standby_bar = vr_menu_data.is_none() && !has_video_stream;

    let frame_slice: &[u8] = if render_cpu_osd && (telem_on || vr_menu_data.is_some() || show_standby_bar)
    {
        composited_rgba.copy_from_slice(warped_rgba);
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
            );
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

    let push_preview = ctx.control.is_preview_active()
        && last_preview_push.is_none_or(|t| t.elapsed() >= Duration::from_millis(33));

    if push_preview || fps_timer.elapsed() >= Duration::from_secs(1) {
        sync_video_status(ctx.cfg, ctx.video_rx_opt, &ctx.shared.monitor);
        let preview_arc = if push_preview {
            *last_preview_push = Some(Instant::now());
            // Conversion directe RGBA -> BGRA sur le worker (zéro swizzle/clone sur le thread UI GPUI)
            rgba_to_bgra_into(frame_slice, ctx.preview_bgra_scratch);
            Some(Arc::new(ctx.preview_bgra_scratch.clone()))
        } else {
            None
        };
        let mut mon = ctx.shared.monitor.lock();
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
        mon.latest_head_pose = current_pose;
        mon.latest_telemetry = telem_snapshot.clone();
        if let Some(arc) = preview_arc {
            mon.preview_width = ctx.cfg.video_width;
            mon.preview_height = ctx.cfg.video_height;
            mon.preview_bgra = arc;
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
