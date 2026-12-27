use super::radxa_ssh::{spawn_apply_radxa_channel, spawn_apply_vtx_txpower};
use super::types::{DvrConfig, EngineSharedState, LiveOpticalParams};
use crate::audio_alerts::AudioAlertKind;
use crate::config::{AppConfig, VehicleProfile};
use crate::controller::{ControlSource, GearSpeedLimits};
use crate::dome_projection::{ProjectionMode, VrLockMode};
use crate::dvr::{
    delete_recording, format_file_size, DvrContainer, DvrMode, RecordingKind, VrDvrPlayer,
};
use crate::telemetry_osd::{
    StackStr, VrMenuPage, VrMenuRecordingItem, VrMenuRenderData, VrPlaybackHudData,
    VR_MENU_REC_HEADER_COUNT, VR_MENU_REC_SLOTS,
};
use crate::updater::{UpdateManager, UpdateStatus, CURRENT_VERSION};
use std::fmt::Write as FmtWrite;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Poignée légère (`Arc::clone` unique) permettant à l'UI, au G29, au Steam Controller et à OpenXR
/// de piloter le moteur temps réel sans jamais bloquer sur `start()` / `stop()`.
#[derive(Clone)]
pub struct EngineControlHandle {
    pub(super) shared: Arc<EngineSharedState>,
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
                cfg.controller_throttle_expo =
                    (self.shared.controller_throttle_expo_pct.load(Ordering::Acquire).min(80) as f32)
                        / 100.0;
                cfg.controller_crawl_mode = self
                    .shared
                    .controller_crawl_mode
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
                cfg.vr_lock_mode = opt.vr_lock_mode.as_config_str().to_string();
                cfg.vr_hud_smoothing = opt.vr_hud_smoothing.clamp(0.0, 1.0);
                cfg.camera_fov_deg = opt.camera_fov_deg;
                cfg.lens_k1 = opt.lens_k1;
                cfg.lens_k2 = opt.lens_k2;
                cfg.screen_distance_m = opt.screen_distance_m;
                cfg.screen_width_m = opt.screen_width_m;
                cfg.screen_offset_x_deg = opt.screen_offset_x_deg.clamp(-30.0, 30.0);
                cfg.screen_offset_y_deg = opt.screen_offset_y_deg.clamp(-30.0, 30.0);
                cfg.vr_osd_scale = opt.vr_osd_scale.clamp(0.55, 1.0);
                cfg.osd_bg_opacity_pct = opt.osd_bg_opacity_pct.min(100);
                cfg.video_brightness = opt.brightness;
                cfg.video_contrast = opt.contrast;
                cfg.video_gamma = opt.gamma;
                cfg.video_sharpness = opt.sharpness;
                cfg.horizon_stabilization = opt.horizon_stabilization;
                cfg.stereo_sbs = opt.stereo_sbs;
                cfg.wifi_channel = wifi_ch;
                cfg.battery_cells = bat_cells;
                cfg.battery_warn_cell_v = bat_warn;
                cfg.battery_crit_cell_v = bat_crit;
                cfg.audio_alerts_enabled = self.shared.audio_alerts.is_enabled();
                cfg.audio_volume_pct = self.shared.audio_alerts.volume_pct();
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
            opt.vr_lock_mode = VrLockMode::from_str(&profile.vr_lock_mode);
            if profile.camera_fov_deg.is_finite() {
                opt.camera_fov_deg = profile.camera_fov_deg.clamp(60.0, 180.0);
            }
            if profile.lens_k1.is_finite() {
                opt.lens_k1 = profile.lens_k1.clamp(-0.50, 0.25);
            }
            if profile.screen_distance_m.is_finite() {
                opt.screen_distance_m = profile.screen_distance_m.clamp(0.5, 5.0);
            }
        }
        {
            let mut bat = self.shared.battery_params.lock();
            bat.0 = profile.battery_cells.min(6);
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

    pub fn throttle_expo(&self) -> f32 {
        (self
            .shared
            .controller_throttle_expo_pct
            .load(Ordering::Acquire)
            .min(80) as f32)
            / 100.0
    }

    pub fn set_throttle_expo(&self, expo: f32) {
        let pct = (expo.clamp(0.0, 0.8) * 100.0).round() as u8;
        let prev = self
            .shared
            .controller_throttle_expo_pct
            .swap(pct, Ordering::AcqRel);
        if prev != pct {
            log::info!(
                "[Action Utilisateur] Expo gaz Steam Controller : {:.2}",
                pct as f32 / 100.0
            );
            self.persist_live_config();
        }
    }

    pub fn crawl_mode(&self) -> bool {
        self.shared.controller_crawl_mode.load(Ordering::Acquire)
    }

    pub fn set_crawl_mode(&self, enabled: bool) {
        let prev = self
            .shared
            .controller_crawl_mode
            .swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            log::info!(
                "[Action Utilisateur] Mode Précision / Rampant (50%) : {}",
                if enabled { "ACTIF" } else { "DÉSACTIVÉ" }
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

    pub fn set_controller_armed(&self, armed: bool) {
        self.shared
            .controller_armed_flag
            .store(armed, Ordering::Release);
    }

    pub fn set_control_source(&self, target: ControlSource) -> Result<(), String> {
        let current = self.active_control_source();
        if current == target {
            return Ok(());
        }
        let mut mon = self.shared.monitor.lock();
        let armed_now = match current {
            ControlSource::G29 => {
                self.shared.g29_armed_flag.load(Ordering::Acquire)
                    || (mon.latest_g29.is_live() && mon.latest_g29.armed)
            }
            ControlSource::SteamController => {
                self.shared.controller_armed_flag.load(Ordering::Acquire)
                    || mon.latest_controller.armed
            }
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

    pub fn is_vr_passthrough_enabled(&self) -> bool {
        self.shared.vr_passthrough_enabled.load(Ordering::Acquire)
    }

    pub fn is_vr_passthrough_supported(&self) -> bool {
        self.shared.vr_passthrough_supported.load(Ordering::Acquire)
    }

    pub fn set_vr_passthrough(&self, enabled: bool) -> bool {
        if enabled && !self.is_vr_passthrough_supported() {
            log::warn!(
                "[OpenXR] Passthrough VR demandé mais non supporté par le casque/runtime actif."
            );
            return false;
        }
        let prev = self
            .shared
            .vr_passthrough_enabled
            .swap(enabled, Ordering::AcqRel);
        self.shared.monitor.lock().vr_passthrough_enabled = enabled;
        if prev != enabled {
            log::info!(
                "[Action Utilisateur] Passthrough VR basculé sur : {}",
                if enabled { "ON (Environnement)" } else { "OFF (FPV)" }
            );
        }
        enabled
    }

    pub fn toggle_vr_passthrough(&self) -> Result<bool, &'static str> {
        let cur = self.is_vr_passthrough_enabled();
        let next = !cur;
        if next && !self.is_vr_passthrough_supported() {
            log::warn!(
                "[OpenXR] Passthrough VR demandé mais non supporté par le casque/runtime actif."
            );
            return Err("PASSTHROUGH NON SUPPORTE");
        }
        self.set_vr_passthrough(next);
        Ok(next)
    }

    pub fn update_manager(&self) -> UpdateManager {
        self.shared.update_manager.clone()
    }

    pub fn is_exit_requested(&self) -> bool {
        self.shared.exit_requested_flag.load(Ordering::Acquire)
    }

    pub fn is_relaunch_requested(&self) -> bool {
        self.shared.relaunch_requested_flag.load(Ordering::Acquire)
    }

    pub fn request_exit(&self) {
        self.shared
            .exit_requested_flag
            .store(true, Ordering::Release);
        log::info!("[Menu VR] Demande de fermeture propre de l'application.");
    }

    pub fn request_relaunch(&self) {
        self.shared
            .relaunch_requested_flag
            .store(true, Ordering::Release);
        self.shared
            .exit_requested_flag
            .store(true, Ordering::Release);
        log::info!("[Menu VR] Demande de redémarrage propre après mise à jour.");
    }

    pub fn is_vr_playback_active(&self) -> bool {
        self.shared.vr_playback_active.load(Ordering::Acquire)
    }

    pub fn start_vr_playback(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let (target_w, target_h) = self
            .shared
            .persisted_cfg
            .lock()
            .as_ref()
            .map(|c| (c.video_width, c.video_height))
            .unwrap_or((1280, 720));
        let player = VrDvrPlayer::open(path, target_w, target_h)?;
        *self.shared.vr_playback_player.lock() = Some(player);
        self.shared.vr_playback_active.store(true, Ordering::Release);
        Ok(())
    }

    pub fn stop_vr_playback(&self) {
        if self
            .shared
            .vr_playback_active
            .swap(false, Ordering::AcqRel)
        {
            *self.shared.vr_playback_player.lock() = None;
            log::info!("[Lecture VR] Arrêt de la lecture DVR, retour au flux live.");
        }
    }

    pub fn poll_vr_playback_frame(&self, dst: &mut Vec<u8>, last_seq: u64) -> Option<u64> {
        if !self.is_vr_playback_active() {
            return None;
        }
        let mut guard = self.shared.vr_playback_player.lock();
        let player = guard.as_mut()?;
        player.poll_bus();
        player.copy_frame_if_newer(dst, last_seq)
    }

    pub fn vr_playback_hud_data(&self) -> Option<VrPlaybackHudData> {
        if !self.is_vr_playback_active() {
            return None;
        }
        let guard = self.shared.vr_playback_player.lock();
        let player = guard.as_ref()?;
        let (pos, dur) = player.position_and_duration_secs();
        let subtitle = player
            .active_subtitle(pos)
            .map(StackStr::<80>::from_truncated)
            .unwrap_or_default();
        Some(VrPlaybackHudData {
            filename: StackStr::<32>::from_truncated(player.filename()),
            subtitle,
            pos_secs: pos.max(0.0) as u32,
            dur_secs: dur.max(0.0) as u32,
            paused: player.is_paused(),
            eos: player.is_eos(),
        })
    }

    pub fn is_vr_menu_open(&self) -> bool {
        self.shared.vr_menu_state.lock().open || self.is_vr_playback_active()
    }

    pub fn is_test_pattern_enabled(&self) -> bool {
        self.shared.test_pattern_enabled.load(Ordering::Acquire)
    }

    pub fn set_test_pattern_enabled(&self, enabled: bool) {
        self.shared
            .test_pattern_enabled
            .store(enabled, Ordering::Release);
        log::info!(
            "[Affichage] Mire de test {}",
            if enabled { "ACTIVÉE" } else { "DÉSACTIVÉE" }
        );
    }

    pub fn toggle_test_pattern(&self) -> bool {
        let next = !self.is_test_pattern_enabled();
        self.set_test_pattern_enabled(next);
        next
    }

    pub fn is_live_video_test_enabled(&self) -> bool {
        self.shared.live_video_test_enabled.load(Ordering::Acquire)
    }

    pub fn set_live_video_test_enabled(&self, enabled: bool) -> Result<bool, String> {
        if !enabled {
            self.shared
                .live_video_test_enabled
                .store(false, Ordering::Release);
            *self.shared.live_test_stream.lock() = None;
            return Ok(false);
        }

        let (usb_video_mode, bind_ip, port, codec, transport, width, height) = self
            .shared
            .persisted_cfg
            .lock()
            .as_ref()
            .map(|c| {
                (
                    c.usb_video_mode.clone(),
                    c.usb_bind_ip.clone(),
                    c.video_udp_port,
                    c.codec.clone(),
                    c.stream_transport.clone(),
                    c.video_width,
                    c.video_height,
                )
            })
            .unwrap_or_else(|| {
                (
                    "rndis".to_string(),
                    "0.0.0.0".to_string(),
                    5600,
                    "h265".to_string(),
                    "rtp".to_string(),
                    1280,
                    720,
                )
            });

        if usb_video_mode.eq_ignore_ascii_case("uvc") {
            let msg = "Mode UVC actif : passez en mode RNDIS/UDP pour le test vidéo live".to_string();
            log::warn!("[Test Vidéo Live] {}", msg);
            return Err(msg);
        }

        // Désactiver la mire statique si elle était active afin d'afficher directement le flux décodé.
        if self.is_test_pattern_enabled() {
            self.set_test_pattern_enabled(false);
        }

        let stream = crate::video_usb::LiveTestStream::start(
            &bind_ip,
            port,
            &codec,
            &transport,
            width,
            height,
        )
        .map_err(|e| {
            let msg = format!("{:#}", e);
            log::error!("[Test Vidéo Live] Échec de démarrage : {}", msg);
            msg
        })?;

        log::info!("[Test Vidéo Live] Actif ({})", stream.summary());
        *self.shared.live_test_stream.lock() = Some(stream);
        self.shared
            .live_video_test_enabled
            .store(true, Ordering::Release);
        Ok(true)
    }

    pub fn toggle_live_video_test(&self) -> Result<bool, String> {
        let next = !self.is_live_video_test_enabled();
        self.set_live_video_test_enabled(next)
    }

    fn current_dvr_dir_and_active(&self) -> (String, Option<String>) {
        let dir = self.shared.dvr_config.lock().dir.clone();
        let active = if self.shared.dvr_recording_flag.load(Ordering::Relaxed) {
            let name = self.shared.monitor.lock().dvr_filename.clone();
            (!name.is_empty()).then_some(name)
        } else {
            None
        };
        (dir, active)
    }

    pub fn toggle_vr_menu(&self) -> bool {
        if self.is_vr_playback_active() {
            self.stop_vr_playback();
            self.shared.vr_menu_state.lock().open = false;
            log::info!("[Menu VR] Lecture arrêtée et menu fermé");
            return false;
        }
        let active_name = self
            .shared
            .persisted_cfg
            .lock()
            .as_ref()
            .map(|c| c.active_profile.clone())
            .unwrap_or_default();
        let (dvr_dir, active_dvr) = self.current_dvr_dir_and_active();
        let open = {
            let mut st = self.shared.vr_menu_state.lock();
            let is_open = st.toggle();
            if is_open {
                st.refresh_profiles(&active_name);
                st.refresh_recordings(&dvr_dir, active_dvr.as_deref());
            }
            is_open
        };
        log::info!(
            "[Menu VR] {}",
            if open { "Ouvert dans le casque" } else { "Fermé" }
        );
        open
    }

    pub fn vr_menu_back(&self) -> bool {
        if self.is_vr_playback_active() {
            self.stop_vr_playback();
            let mut st = self.shared.vr_menu_state.lock();
            st.open = true;
            st.page = VrMenuPage::Recordings;
            st.rec_delete_mode = false;
            st.rec_delete_confirm = None;
            st.set_feedback("LECTURE ARRETEE", false);
            return true;
        }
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
        if self.is_vr_playback_active() {
            return;
        }
        self.shared.vr_menu_state.lock().move_selection(delta);
    }

    pub fn vr_menu_cycle_page(&self, delta: isize) {
        if self.is_vr_playback_active() {
            return;
        }
        let next_page = self.shared.vr_menu_state.lock().cycle_page(delta);
        if next_page == Some(VrMenuPage::Recordings) {
            let (dvr_dir, active_dvr) = self.current_dvr_dir_and_active();
            self.shared
                .vr_menu_state
                .lock()
                .refresh_recordings(&dvr_dir, active_dvr.as_deref());
        }
    }

    pub fn vr_menu_activate(&self) {
        if self.is_vr_playback_active() {
            if let Some(ref mut player) = *self.shared.vr_playback_player.lock() {
                player.toggle_play_pause();
            }
            return;
        }
        self.vr_menu_action(1, true);
    }

    pub fn vr_menu_adjust(&self, delta: i32) {
        if self.is_vr_playback_active() {
            if let Some(ref mut player) = *self.shared.vr_playback_player.lock() {
                player.seek_relative_secs(if delta >= 0 { 10.0 } else { -10.0 });
            }
            return;
        }
        self.vr_menu_action(delta, false);
    }

    fn is_vehicle_armed_now(&self) -> bool {
        let current = self.active_control_source();
        let mon = self.shared.monitor.lock();
        match current {
            ControlSource::G29 => {
                self.shared.g29_armed_flag.load(Ordering::Acquire)
                    || (mon.latest_g29.is_live() && mon.latest_g29.armed)
            }
            ControlSource::SteamController => {
                self.shared.controller_armed_flag.load(Ordering::Acquire)
                    || mon.latest_controller.armed
            }
        }
    }

    fn vr_menu_handle_quit(&self) {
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

    fn vr_menu_handle_update(&self) {
        let include_pre = self
            .shared
            .persisted_cfg
            .lock()
            .as_ref()
            .map(|c| c.update_include_prereleases)
            .unwrap_or(false);
        let status = self.shared.update_manager.snapshot().status;
        match status {
            UpdateStatus::Idle | UpdateStatus::UpToDate { .. } | UpdateStatus::Error(_) => {
                self.shared
                    .update_manager
                    .check_async(include_pre, None, false);
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("RECHERCHE MAJ...", false);
            }
            UpdateStatus::Checking
            | UpdateStatus::Downloading { .. }
            | UpdateStatus::Installing { .. } => {
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("MAJ EN COURS...", false);
            }
            UpdateStatus::Available(info) => {
                if self.is_vehicle_armed_now() {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("DESARMER D'ABORD!", true);
                    return;
                }
                let tag = info.tag_name.clone();
                self.shared.update_manager.download_and_install_async(info);
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(format!("INSTALL {}...", tag), false);
            }
            UpdateStatus::Installed { .. } => {
                if self.is_vehicle_armed_now() {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("DESARMER D'ABORD!", true);
                    return;
                }
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("REDEMARRAGE...", false);
                self.request_relaunch();
            }
        }
    }

    fn vr_menu_action(&self, delta: i32, is_activate: bool) {
        let (page, idx) = {
            let st = self.shared.vr_menu_state.lock();
            if !st.open {
                return;
            }
            (st.page, st.selected_idx % st.current_item_count().max(1))
        };
        let step: i32 = if delta >= 0 { 1 } else { -1 };

        match (page, idx) {
            // --- ONGLET MENU RAPIDE (6 entrées) ---
            (VrMenuPage::Main, 0) => match self.toggle_vr_passthrough() {
                Ok(on) => self.shared.vr_menu_state.lock().set_feedback(
                    if on {
                        "PASSTHROUGH : ON"
                    } else {
                        "PASSTHROUGH : OFF"
                    },
                    false,
                ),
                Err(msg) => self.shared.vr_menu_state.lock().set_feedback(msg, true),
            },
            (VrMenuPage::Main, 1) => {
                if is_activate {
                    let selected = self
                        .shared
                        .vr_menu_state
                        .lock()
                        .selected_profile()
                        .cloned();
                    if let Some(profile) = selected {
                        match self.apply_vehicle_profile(&profile) {
                            Ok(()) => {
                                let toast = format!(
                                    "PROFIL : {}",
                                    profile
                                        .name
                                        .chars()
                                        .take(24)
                                        .map(|c| c.to_ascii_uppercase())
                                        .collect::<String>()
                                );
                                self.shared
                                    .vr_menu_state
                                    .lock()
                                    .set_feedback(toast, false);
                            }
                            Err(_) => {
                                self.trigger_controller_rumble_test();
                                self.shared
                                    .vr_menu_state
                                    .lock()
                                    .set_feedback("DESARMER AVANT PROFIL", true);
                            }
                        }
                    }
                } else {
                    self.shared.vr_menu_state.lock().cycle_profile(step);
                }
            }
            (VrMenuPage::Main, 2) => {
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
                    Err(_) => {
                        self.trigger_controller_rumble_test();
                        self.shared
                            .vr_menu_state
                            .lock()
                            .set_feedback("DESARMER D'ABORD!", true);
                    }
                }
            }
            (VrMenuPage::Main, 3) => {
                if !is_activate {
                    return;
                }
                self.request_recenter();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("TARE HT OK", false);
            }
            (VrMenuPage::Main, 4) => {
                if !is_activate {
                    return;
                }
                let rec = self.toggle_dvr();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(if rec { "DVR DEMARRE" } else { "DVR ARRETE" }, false);
            }
            (VrMenuPage::Main, _) => {
                if !is_activate {
                    return;
                }
                self.vr_menu_handle_quit();
            }
            // --- ONGLET AFFICHAGE & OSD (9 entrées) ---
            (VrMenuPage::Display, 0) => {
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
            (VrMenuPage::Display, 1) => {
                let next_mode = {
                    let mut opt = self.shared.optical_params.lock();
                    opt.vr_lock_mode = opt.vr_lock_mode.cycle(step);
                    opt.vr_lock_mode
                };
                log::info!("[Menu VR] Ancrage spatial VR : {}", next_mode.label());
                self.persist_live_config();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(format!("ANCRAGE : {}", next_mode.label()), false);
            }
            (VrMenuPage::Display, 2) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.screen_distance_m =
                        ((opt.screen_distance_m + step as f32 * 0.2) * 10.0).round() / 10.0;
                    opt.screen_distance_m = opt.screen_distance_m.clamp(0.8, 4.0);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Display, 3) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.vr_hud_smoothing =
                        ((opt.vr_hud_smoothing + step as f32 * 0.05) * 100.0).round() / 100.0;
                    opt.vr_hud_smoothing = opt.vr_hud_smoothing.clamp(0.0, 1.0);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Display, 4) => {
                let next_y = {
                    let mut opt = self.shared.optical_params.lock();
                    opt.screen_offset_y_deg = if is_activate {
                        0.0
                    } else {
                        (opt.screen_offset_y_deg + step as f32)
                            .round()
                            .clamp(-30.0, 30.0)
                    };
                    opt.screen_offset_y_deg
                };
                self.persist_live_config();
                if is_activate {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("POS Y : 0° (CENTRE)", false);
                } else {
                    log::debug!("[Menu VR] Décalage vertical écran VR : {:+.0}°", next_y);
                }
            }
            (VrMenuPage::Display, 5) => {
                let next_x = {
                    let mut opt = self.shared.optical_params.lock();
                    opt.screen_offset_x_deg = if is_activate {
                        0.0
                    } else {
                        (opt.screen_offset_x_deg + step as f32)
                            .round()
                            .clamp(-30.0, 30.0)
                    };
                    opt.screen_offset_x_deg
                };
                self.persist_live_config();
                if is_activate {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("POS X : 0° (CENTRE)", false);
                } else {
                    log::debug!("[Menu VR] Décalage horizontal écran VR : {:+.0}°", next_x);
                }
            }
            (VrMenuPage::Display, 6) => {
                let next = self.toggle_telemetry();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(if next { "OSD: ON" } else { "OSD: OFF" }, false);
            }
            (VrMenuPage::Display, 7) => {
                let next_scale = {
                    let mut opt = self.shared.optical_params.lock();
                    opt.vr_osd_scale = if is_activate {
                        0.78
                    } else {
                        (((opt.vr_osd_scale + step as f32 * 0.05) * 100.0).round() / 100.0)
                            .clamp(0.55, 1.0)
                    };
                    opt.vr_osd_scale
                };
                self.persist_live_config();
                if is_activate {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("TAILLE OSD : 78%", false);
                } else {
                    log::debug!(
                        "[Menu VR] Taille OSD VR : {:.0}%",
                        next_scale * 100.0
                    );
                }
            }
            (VrMenuPage::Display, _) => {
                let next_op = {
                    let mut opt = self.shared.optical_params.lock();
                    opt.osd_bg_opacity_pct = if is_activate {
                        if opt.osd_bg_opacity_pct == 0 { 40 } else { 0 }
                    } else {
                        ((opt.osd_bg_opacity_pct as i32 + step * 10).clamp(0, 100)) as u8
                    };
                    opt.osd_bg_opacity_pct
                };
                self.persist_live_config();
                let msg = if next_op == 0 {
                    "FOND OSD : OFF".to_string()
                } else {
                    format!("FOND OSD : {}%", next_op)
                };
                self.shared.vr_menu_state.lock().set_feedback(msg, false);
            }
            // --- ONGLET PILOTAGE, OPTIQUE & RADIO (8 entrées) ---
            (VrMenuPage::Driving, 0) => {
                let next = !self.shared.head_tracking_enabled_flag.load(Ordering::Acquire);
                self.set_head_tracking_enabled(next);
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback(if next { "SUIVI HT: ON" } else { "SUIVI HT: OFF" }, false);
            }
            (VrMenuPage::Driving, 1) => {
                let mut limits = *self.shared.gear_speed_limits.lock();
                limits.forward_max[2] =
                    limits.forward_max[2].saturating_add_signed((step * 10) as i16);
                self.set_gear_speed_limits(limits);
            }
            (VrMenuPage::Driving, 2) => {
                let cur = self.shared.controller_vibration_pct.load(Ordering::Acquire) as i32;
                let next = (cur + step * 10).clamp(0, 100) as u8;
                self.set_controller_vibration_pct(next);
            }
            (VrMenuPage::Driving, 3) => {
                if is_activate {
                    let next = !self.shared.audio_alerts.is_enabled();
                    if next && self.shared.audio_alerts.volume_pct() == 0 {
                        self.shared.audio_alerts.set_volume_pct(70);
                    }
                    self.set_audio_alerts_enabled(next);
                    if next {
                        self.trigger_audio_test_beep();
                    }
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback(if next { "AUDIO : ON" } else { "AUDIO : OFF" }, false);
                } else {
                    let cur = self.shared.audio_alerts.volume_pct() as i32;
                    let next = (cur + step * 10).clamp(0, 100) as u8;
                    self.shared.audio_alerts.set_enabled(next > 0);
                    self.set_audio_volume_pct(next);
                }
            }
            (VrMenuPage::Driving, 4) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.lens_k1 = ((opt.lens_k1 + step as f32 * 0.02) * 100.0).round() / 100.0;
                    opt.lens_k1 = opt.lens_k1.clamp(-0.50, 0.50);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Driving, 5) => {
                {
                    let mut opt = self.shared.optical_params.lock();
                    opt.camera_fov_deg =
                        (opt.camera_fov_deg + step as f32 * 5.0).clamp(70.0, 180.0);
                }
                self.persist_live_config();
            }
            (VrMenuPage::Driving, 6) => {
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
            (VrMenuPage::Driving, _) => {
                if is_activate {
                    let (mode, ip_str) = {
                        let st = self.shared.vr_menu_state.lock();
                        (st.vtx_tx_power, st.radxa_vrx_ip.clone())
                    };
                    spawn_apply_vtx_txpower(
                        mode,
                        ip_str,
                        Arc::clone(&self.shared.vr_menu_state),
                        Arc::clone(&self.shared.radxa_ssh_busy),
                    );
                } else {
                    self.shared.vr_menu_state.lock().cycle_vtx_tx_power(step);
                }
            }
            // --- ONGLET ENREGISTREMENTS DVR ---
            (VrMenuPage::Recordings, 0) => {
                let rec = self.toggle_dvr();
                let (dvr_dir, active_dvr) = self.current_dvr_dir_and_active();
                let mut st = self.shared.vr_menu_state.lock();
                st.refresh_recordings(&dvr_dir, active_dvr.as_deref());
                st.set_feedback(if rec { "DVR DEMARRE" } else { "DVR ARRETE" }, false);
            }
            (VrMenuPage::Recordings, 1) => {
                if !is_activate {
                    return;
                }
                self.request_instant_replay();
                self.shared
                    .vr_menu_state
                    .lock()
                    .set_feedback("REPLAY 30S LANCE...", false);
            }
            (VrMenuPage::Recordings, 2) => {
                if !is_activate {
                    return;
                }
                let (dvr_dir, active_dvr) = self.current_dvr_dir_and_active();
                let mut st = self.shared.vr_menu_state.lock();
                st.refresh_recordings(&dvr_dir, active_dvr.as_deref());
                let count = st.recordings.len();
                st.set_feedback(format!("{} FICHIER(S)", count), false);
            }
            (VrMenuPage::Recordings, row_idx) => {
                if row_idx < VR_MENU_REC_HEADER_COUNT {
                    return;
                }
                let rec_idx = row_idx - VR_MENU_REC_HEADER_COUNT;
                // Gauche / Droite : basculer entre LIRE et SUPPR sur le fichier sélectionné
                if !is_activate {
                    let mut st = self.shared.vr_menu_state.lock();
                    if st.recordings.get(rec_idx).is_some() {
                        st.rec_delete_mode = !st.rec_delete_mode;
                        st.rec_delete_confirm = None;
                    }
                    return;
                }

                let (entry, delete_mode) = {
                    let st = self.shared.vr_menu_state.lock();
                    let Some(entry) = st.recordings.get(rec_idx).cloned() else {
                        return;
                    };
                    (entry, st.rec_delete_mode)
                };

                if !delete_mode {
                    // Mode LIRE : lancer la lecture directement dans le casque VR
                    if self.is_vehicle_armed_now() {
                        self.shared
                            .vr_menu_state
                            .lock()
                            .set_feedback("DESARMER D'ABORD!", true);
                        return;
                    }
                    match self.start_vr_playback(&entry.path) {
                        Ok(()) => {
                            let mut st = self.shared.vr_menu_state.lock();
                            st.open = false;
                            st.feedback = None;
                        }
                        Err(e) => {
                            log::warn!("[Lecture VR] Échec ouverture {:?} : {}", entry.path, e);
                            self.shared
                                .vr_menu_state
                                .lock()
                                .set_feedback("ECHEC LECTURE DVR!", true);
                        }
                    }
                    return;
                }

                // Mode SUPPR : double confirmation sécurisée
                let maybe_delete = {
                    let mut st = self.shared.vr_menu_state.lock();
                    if entry.is_active {
                        st.set_feedback("ENREGISTREMENT ACTIF!", true);
                        None
                    } else if st.rec_delete_confirm_pending(&entry.path) {
                        st.rec_delete_confirm = None;
                        st.rec_delete_mode = false;
                        Some(entry)
                    } else {
                        st.rec_delete_confirm =
                            Some((entry.path.clone(), Instant::now() + Duration::from_secs(3)));
                        st.set_feedback("REAPPUYER A POUR SUPPR.", true);
                        None
                    }
                };
                if let Some(entry) = maybe_delete {
                    let res = delete_recording(&entry);
                    let (dvr_dir, active_dvr) = self.current_dvr_dir_and_active();
                    let mut st = self.shared.vr_menu_state.lock();
                    match res {
                        Ok(n) => {
                            log::info!(
                                "[Menu VR] Enregistrement supprimé : '{}' ({} fichier(s))",
                                entry.filename,
                                n
                            );
                            st.refresh_recordings(&dvr_dir, active_dvr.as_deref());
                            st.set_feedback("FICHIER SUPPRIME", false);
                        }
                        Err(_) => {
                            st.set_feedback("ECHEC SUPPRESSION!", true);
                        }
                    }
                }
            }
            // --- ONGLET SYSTEME & CALIBRATION (4 entrées) ---
            (VrMenuPage::System, 0) => {
                let next = self.toggle_test_pattern();
                self.shared.vr_menu_state.lock().set_feedback(
                    if next { "MIRE TEST : ON" } else { "MIRE TEST : OFF" },
                    false,
                );
            }
            (VrMenuPage::System, 1) => match self.toggle_live_video_test() {
                Ok(true) => {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("TEST LIVE : ON", false);
                }
                Ok(false) => {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("TEST LIVE : OFF", false);
                }
                Err(_) => {
                    self.shared
                        .vr_menu_state
                        .lock()
                        .set_feedback("ECHEC TEST LIVE!", true);
                }
            },
            (VrMenuPage::System, 2) => {
                if !is_activate {
                    return;
                }
                self.vr_menu_handle_update();
            }
            (VrMenuPage::System, _) => {
                if !is_activate {
                    return;
                }
                self.vr_menu_handle_quit();
            }
        }
    }

    pub fn vr_menu_render_data(&self) -> Option<VrMenuRenderData> {
        if self.is_vr_playback_active() {
            return None;
        }
        let st = self.shared.vr_menu_state.lock();
        if !st.open {
            return None;
        }
        let page = st.page;
        let selected_idx = st.visual_selected_idx();
        let profile_name = StackStr::<32>::from_truncated(st.selected_profile_name());
        let wifi_channel = st.wifi_channel;
        let vtx_tx_power_label = st.vtx_tx_power.label();
        let quit_confirm_pending = st.quit_confirm_pending();
        let feedback_msg = st
            .active_feedback()
            .map(|(msg, is_err)| (StackStr::<48>::from_truncated(msg), is_err));

        let rec_total_count = st.recordings.len().min(u16::MAX as usize) as u16;
        let total_rec_bytes: u64 = st.recordings.iter().map(|e| e.size_bytes).sum();
        let rec_total_size =
            StackStr::<16>::from_truncated(&format_file_size(total_rec_bytes).to_ascii_uppercase());
        let rec_scroll = st.rec_scroll.min(u16::MAX as usize) as u16;
        let rec_delete_mode = st.rec_delete_mode;
        let mut rec_items = [VrMenuRecordingItem::default(); VR_MENU_REC_SLOTS];
        let mut rec_visible_count = 0u8;
        if page == VrMenuPage::Recordings {
            for (slot, entry) in st
                .recordings
                .iter()
                .skip(st.rec_scroll)
                .take(VR_MENU_REC_SLOTS)
                .enumerate()
            {
                let mut lbl = StackStr::<24>::new();
                let tag = if entry.is_active {
                    "REC "
                } else if entry.kind == RecordingKind::Replay {
                    "RPL "
                } else {
                    ""
                };
                let _ = write!(lbl, "{}", tag);
                for c in entry.stem.chars().take(20 - tag.len()) {
                    let _ = write!(lbl, "{}", c.to_ascii_uppercase());
                }

                let mut meta = StackStr::<20>::new();
                let sz = format_file_size(entry.size_bytes).to_ascii_uppercase();
                let _ = write!(meta, "{}", sz);
                if entry.srt_path.is_some() {
                    let _ = write!(meta, " SRT");
                }
                if entry.gpx_path.is_some() {
                    let _ = write!(meta, " GPX");
                }

                rec_items[slot] = VrMenuRecordingItem {
                    label: lbl,
                    meta,
                    is_active: entry.is_active,
                    is_replay: entry.kind == RecordingKind::Replay,
                    delete_confirm: st.rec_delete_confirm_pending(&entry.path),
                };
                rec_visible_count += 1;
            }
        }
        drop(st);

        let opt = self.shared.optical_params.lock().clone();
        let limits = *self.shared.gear_speed_limits.lock();
        let (update_label, update_state_kind) = match self.shared.update_manager.status_clone() {
            UpdateStatus::Idle => {
                use std::fmt::Write;
                let mut s = StackStr::<24>::new();
                let _ = write!(s, "[ v{} VERIF. ]", CURRENT_VERSION);
                (s, 0u8)
            }
            UpdateStatus::Checking => (StackStr::<24>::from_truncated("[ RECHERCHE... ]"), 1u8),
            UpdateStatus::UpToDate { .. } => {
                use std::fmt::Write;
                let mut s = StackStr::<24>::new();
                let _ = write!(s, "[ v{} A JOUR ]", CURRENT_VERSION);
                (s, 2u8)
            }
            UpdateStatus::Available(info) => {
                use std::fmt::Write;
                let mut s = StackStr::<24>::new();
                let _ = write!(s, "[ MAJ -> {} ]", info.tag_name);
                (s, 3u8)
            }
            UpdateStatus::Downloading {
                downloaded_bytes,
                total_bytes,
                ..
            } => {
                use std::fmt::Write;
                let pct = downloaded_bytes
                    .saturating_mul(100)
                    .checked_div(total_bytes)
                    .unwrap_or(0)
                    .min(100);
                let mut s = StackStr::<24>::new();
                let _ = write!(s, "[ DL {}% ... ]", pct);
                (s, 1u8)
            }
            UpdateStatus::Installing { .. } => {
                (StackStr::<24>::from_truncated("[ INSTALL... ]"), 1u8)
            }
            UpdateStatus::Installed { .. } => {
                (StackStr::<24>::from_truncated("[ REDEMARRER ! ]"), 3u8)
            }
            UpdateStatus::Error(_) => (StackStr::<24>::from_truncated("[ ERREUR REESS. ]"), 4u8),
        };
        Some(VrMenuRenderData {
            page,
            selected_idx,
            app_version: CURRENT_VERSION,
            update_label,
            update_state_kind,
            profile_name,
            control_source: self.active_control_source(),
            head_tracking_on: self
                .shared
                .head_tracking_enabled_flag
                .load(Ordering::Relaxed),
            telemetry_osd_on: self.shared.telemetry_enabled_flag.load(Ordering::Relaxed),
            projection_label: opt.projection_mode.label(),
            vr_lock_label: opt.vr_lock_mode.label(),
            vr_hud_smoothing_pct: (opt.vr_hud_smoothing.clamp(0.0, 1.0) * 100.0).round() as u8,
            screen_distance_m: opt.screen_distance_m,
            screen_offset_x_deg: opt.screen_offset_x_deg,
            screen_offset_y_deg: opt.screen_offset_y_deg,
            vr_osd_scale_pct: (opt.vr_osd_scale.clamp(0.55, 1.0) * 100.0).round() as u8,
            osd_bg_opacity_pct: opt.osd_bg_opacity_pct.min(100),
            test_pattern_on: self.is_test_pattern_enabled(),
            live_video_test_on: self.is_live_video_test_enabled(),
            lens_k1: opt.lens_k1,
            camera_fov_deg: opt.camera_fov_deg,
            dvr_recording: self.shared.dvr_recording_flag.load(Ordering::Relaxed),
            passthrough_on: self.is_vr_passthrough_enabled(),
            passthrough_supported: self.is_vr_passthrough_supported(),
            gear_3_max: limits.forward_max[2],
            vibration_pct: self
                .shared
                .controller_vibration_pct
                .load(Ordering::Relaxed)
                .min(100),
            audio_alerts_on: self.shared.audio_alerts.is_enabled(),
            audio_volume_pct: self.shared.audio_alerts.volume_pct(),
            wifi_channel,
            vtx_tx_power_label,
            quit_confirm_pending,
            feedback_msg,
            rec_total_count,
            rec_total_size,
            rec_scroll,
            rec_visible_count,
            rec_delete_mode,
            rec_items,
        })
    }

    /// Met à jour à chaud les réglages d'amélioration image du Compute Shader GPU.
    pub fn set_image_enhance(
        &self,
        brightness: f32,
        contrast: f32,
        gamma: f32,
        sharpness: f32,
        horizon_stabilization: bool,
        stereo_sbs: bool,
    ) {
        {
            let mut opt = self.shared.optical_params.lock();
            opt.brightness = brightness.clamp(-0.5, 0.5);
            opt.contrast = contrast.clamp(0.5, 2.0);
            opt.gamma = gamma.clamp(0.5, 2.2);
            opt.sharpness = sharpness.clamp(0.0, 1.0);
            opt.horizon_stabilization = horizon_stabilization;
            opt.stereo_sbs = stereo_sbs;
        }
        self.persist_live_config();
    }

    /// Demande la sauvegarde asynchrone du pré-buffer Instant Replay 30 s (`.mkv`/`.mp4` + `.srt`).
    pub fn request_instant_replay(&self) {
        self.shared
            .replay_save_requested
            .store(true, Ordering::Release);
    }

    pub fn set_audio_alerts_enabled(&self, enabled: bool) {
        self.shared.audio_alerts.set_enabled(enabled);
        self.persist_live_config();
    }

    pub fn set_audio_volume_pct(&self, pct: u8) {
        self.shared.audio_alerts.set_volume_pct(pct.min(100));
        self.persist_live_config();
    }

    pub fn trigger_audio_test_beep(&self) {
        self.shared.audio_alerts.trigger(AudioAlertKind::TestBeep);
    }
}

