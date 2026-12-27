use super::vr_menu::VrMenuState;
use crate::audio_alerts::AudioAlertEngine;
use crate::config::AppConfig;
use crate::controller::{ControlSource, GearSpeedLimits, SteamControllerState};
use crate::dome_projection::{ProjectionMode, VrLockMode};
use crate::dvr::{DvrContainer, DvrMode, ReplayRingBuffer, VrDvrPlayer};
use crate::g29_bridge::G29State;
use crate::nomad_elrs::HeadPoseSample;
use crate::telemetry_osd::TelemetryState;
use crate::updater::UpdateManager;
use crate::video_usb::LiveTestStream;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8};
use std::sync::Arc;
use std::thread::JoinHandle;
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
    pub screen_offset_x_deg: f32,
    pub screen_offset_y_deg: f32,
    pub vr_osd_scale: f32,
    pub osd_bg_opacity_pct: u8,
    pub projection_mode: ProjectionMode,
    pub vr_lock_mode: VrLockMode,
    pub vr_hud_smoothing: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub sharpness: f32,
    pub horizon_stabilization: bool,
    pub stereo_sbs: bool,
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
    pub replay_buffered_bytes: u64,
    pub replay_status_text: String,
    pub dmabuf_active: bool,
    pub vr_passthrough_enabled: bool,
    pub vr_passthrough_supported: bool,
    pub video_fps: f32,
    pub video_jitter_ms: f32,
    pub video_engine_latency_ms: f32,
    pub video_dropped_frames: u64,
    pub video_decoder_name: String,
    pub video_frames_total: u64,
    pub preview_received_at: Option<Instant>,
    pub latest_head_pose: HeadPoseSample,
    pub latest_telemetry: TelemetryState,
    pub latest_g29: G29State,
    pub latest_controller: SteamControllerState,
    /// Batterie interne du casque Steam Frame (ou PC hôte) : `(pourcentage 0..=100, en_charge)`
    pub host_battery: Option<(u8, bool)>,
    /// Tampon BGRA prêt pour GPUI (déplacé par `take()` : zéro swizzle et zéro clone sur le thread UI).
    pub preview_bgra: Option<Vec<u8>>,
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
            replay_buffered_bytes: 0,
            replay_status_text: String::new(),
            dmabuf_active: false,
            vr_passthrough_enabled: false,
            vr_passthrough_supported: false,
            video_fps: 0.0,
            video_jitter_ms: 0.0,
            video_engine_latency_ms: 0.0,
            video_dropped_frames: 0,
            video_decoder_name: "auto".to_string(),
            video_frames_total: 0,
            preview_received_at: None,
            latest_head_pose: HeadPoseSample::default(),
            latest_telemetry: TelemetryState::default(),
            latest_g29: G29State::default(),
            latest_controller: SteamControllerState::default(),
            host_battery: None,
            preview_bgra: None,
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
    /// Drapeaux d'armement autoritatifs mis à jour directement par les workers G29 et Steam Controller.
    pub g29_armed_flag: Arc<AtomicBool>,
    pub controller_armed_flag: Arc<AtomicBool>,
    pub controller_vibration_pct: Arc<AtomicU8>,
    pub controller_invert_steering: Arc<AtomicBool>,
    pub controller_throttle_expo_pct: Arc<AtomicU8>,
    pub controller_crawl_mode: Arc<AtomicBool>,
    pub controller_rumble_test: Arc<AtomicBool>,
    pub gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
    pub preview_active_flag: Arc<AtomicBool>,
    pub vr_passthrough_enabled: Arc<AtomicBool>,
    pub vr_passthrough_supported: Arc<AtomicBool>,
    pub test_pattern_enabled: Arc<AtomicBool>,
    /// Générateur GStreamer de flux vidéo live simulé (RTP/UDP loopback)
    pub live_test_stream: Arc<Mutex<Option<LiveTestStream>>>,
    pub live_video_test_enabled: Arc<AtomicBool>,
    pub exit_requested_flag: Arc<AtomicBool>,
    pub relaunch_requested_flag: Arc<AtomicBool>,
    pub update_manager: UpdateManager,
    pub vr_menu_state: Arc<Mutex<VrMenuState>>,
    pub radxa_ssh_busy: Arc<AtomicBool>,
    pub persisted_cfg: Arc<Mutex<Option<AppConfig>>>,
    pub config_revision: Arc<AtomicU64>,
    pub dvr_finalize_handles: Arc<Mutex<Vec<JoinHandle<()>>>>,
    /// Pré-buffer Instant Replay 30 s en RAM + déclencheur de sauvegarde
    pub replay_buffer: Arc<ReplayRingBuffer>,
    pub replay_save_requested: Arc<AtomicBool>,
    /// Paramètres batterie live : `(cells, warn_cell_v, crit_cell_v)`
    pub battery_params: Arc<Mutex<(u8, f32, f32)>>,
    /// Moteur d'alertes audio PCM non-bloquant (GStreamer `appsrc ! autoaudiosink`)
    pub audio_alerts: Arc<AudioAlertEngine>,
    /// Lecteur vidéo DVR actif dans le casque VR (remplace temporairement le flux live)
    pub vr_playback_player: Arc<Mutex<Option<VrDvrPlayer>>>,
    pub vr_playback_active: Arc<AtomicBool>,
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
