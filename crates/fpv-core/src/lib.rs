//! Cœur Rust multiplateforme (Linux / SteamOS / Android) de SteamFrame FPV.
//!
//! Ne dépend d'aucune bibliothèque graphique ou système Linux (`gpui`, `gstreamer`,
//! `openxr`, `ash`, `hidraw`) afin de se compiler directement en `aarch64-linux-android`.

pub mod control_source;
pub mod g29_bridge;
pub mod nomad_elrs;
pub mod telemetry;
pub mod video_udp;

pub use control_source::ControlSource;
pub use g29_bridge::{FpvControlTarget, G29BridgeReceiver, G29ButtonEvent, G29State};
pub use nomad_elrs::{
    NomadHeadTracker, NomadProtocol, CRSF_CHANNEL_MAX, CRSF_CHANNEL_MID, CRSF_CHANNEL_MIN,
    MSP_ELRS_BACKPACK_SET_PTR,
};
pub use telemetry::{TelemetryReceiver, TelemetryState};
pub use video_udp::{
    RtpDepacketizer, StreamTransport, UdpVideoMetrics, UdpVideoReceiver, VideoCodec, VideoNalUnit,
};
