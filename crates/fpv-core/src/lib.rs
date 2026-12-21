//! Cœur Rust multiplateforme (Linux / SteamOS / Android) de SteamFrame FPV.
//!
//! Ne dépend d'aucune bibliothèque graphique ou système Linux (`gpui`, `gstreamer`,
//! `openxr`, `ash`, `hidraw`) afin de se compiler directement en `aarch64-linux-android`.

pub mod control_source;
pub mod dome_projection;
pub mod g29_bridge;
pub mod gearbox;
pub mod haptics;
pub mod nomad_elrs;
pub mod osd;
pub mod telemetry;
pub mod video_patterns;
pub mod video_udp;

pub use control_source::ControlSource;
pub use dome_projection::{DomeWarpLut, ProjectionMode, VrLockMode};
pub use g29_bridge::{FpvControlTarget, G29BridgeReceiver, G29ButtonEvent, G29State};
pub use gearbox::{
    brake_to_crsf, encode_gears_command, encode_rc_frame, encode_src_command, steering_to_crsf,
    throttle_to_crsf, throttle_to_crsf_curved, GearSpeedLimits, GAZ_ARRIERE_MAX, GAZ_ARRIERE_MIN,
    GAZ_AVANT_MAX_PAR_VITESSE, GAZ_AVANT_MIN,
};
pub use haptics::{encode_ibex_rumble_report, SteamHapticsSynthesizer, IBEX_RUMBLE_REPORT_ID};
pub use nomad_elrs::{
    NomadHeadTracker, NomadProtocol, CRSF_CHANNEL_MAX, CRSF_CHANNEL_MID, CRSF_CHANNEL_MIN,
    MSP_ELRS_BACKPACK_SET_PTR,
};
pub use osd::{OsdExtraOptions, OsdOverlay, StackStr, VrMenuPage, VrMenuRenderData};
pub use telemetry::{TelemetryReceiver, TelemetryState};
pub use video_udp::{
    RtpDepacketizer, StreamTransport, UdpVideoMetrics, UdpVideoReceiver, VideoCodec, VideoNalUnit,
};
