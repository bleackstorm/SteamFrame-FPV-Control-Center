use crate::engine::EngineControlHandle;
use crate::g29_bridge::G29State;
use crate::nomad_elrs::{CRSF_CHANNEL_MAX, CRSF_CHANNEL_MID, CRSF_CHANNEL_MIN};
use crate::telemetry_osd::TelemetryState;
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

// =========================================================================
// CONSTANTES EVDEV LINUX (identiques sur x86_64 et aarch64)
// =========================================================================
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;

const ABS_X: u16 = 0x00;
const ABS_Z: u16 = 0x02;
const ABS_RZ: u16 = 0x05;
const ABS_HAT2X: u16 = 0x14; // 20 : Gâchette droite (R2) sur hid-steam (Steam Controller / Deck)
const ABS_HAT2Y: u16 = 0x15; // 21 : Gâchette gauche (L2) sur hid-steam (Steam Controller / Deck)

const BTN_SOUTH: u16 = 304; // A
const BTN_EAST: u16 = 305; // B
const BTN_NORTH: u16 = 307; // Y
const BTN_WEST: u16 = 308; // X
const BTN_TL: u16 = 310; // LB (Rétrograder)
const BTN_TR: u16 = 311; // RB (Monter un rapport)
const BTN_SELECT: u16 = 314; // View / Back
const BTN_START: u16 = 315; // Menu / Start (Armement / Désarmement)
const BTN_MODE: u16 = 316; // Bouton Steam
const BTN_THUMBR: u16 = 318; // R3
const BTN_DPAD_UP: u16 = 544;
const BTN_DPAD_DOWN: u16 = 545;
const BTN_DPAD_LEFT: u16 = 546;
const BTN_DPAD_RIGHT: u16 = 547;
const BTN_GRIPL: u16 = 548; // Palette arrière gauche L4 (Rétrograder)
const BTN_GRIPR: u16 = 549; // Palette arrière droite R4 (Monter un rapport)
const BTN_GRIPL2: u16 = 550; // Palette arrière basse gauche L5 (Embrayage)

const INPUT_PROP_ACCELEROMETER: usize = 6;
const VALVE_VENDOR_ID: u16 = 0x28de;
const O_NONBLOCK_FLAG: i32 = 0x800; // O_NONBLOCK sur Linux x86_64 et aarch64

// Plages de gaz progressives identiques au firmware RP2350 (g29_crsf.ino)
const GAZ_AVANT_MIN: u16 = 1065;
const GAZ_AVANT_MAX_PAR_VITESSE: [u16; 3] = [
    1100, // 1ère vitesse (Manœuvre)
    1150, // 2ème vitesse (Normale)
    1220, // 3ème vitesse (Rapide)
];
const GAZ_ARRIERE_MIN: u16 = 905;
const GAZ_ARRIERE_MAX: u16 = 800;

/// Bornes CRSF configurables de la boîte séquentielle (marche avant 1/2/3 et marche arrière R).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GearSpeedLimits {
    pub forward_min: u16,
    pub forward_max: [u16; 3],
    pub reverse_min: u16,
    pub reverse_max: u16,
}

impl Default for GearSpeedLimits {
    fn default() -> Self {
        Self {
            forward_min: GAZ_AVANT_MIN,
            forward_max: GAZ_AVANT_MAX_PAR_VITESSE,
            reverse_min: GAZ_ARRIERE_MIN,
            reverse_max: GAZ_ARRIERE_MAX,
        }
    }
}

impl GearSpeedLimits {
    /// Contraint chaque valeur dans les bornes CRSF valides et cohérentes.
    pub fn sanitized(self) -> Self {
        let forward_min = self.forward_min.clamp(CRSF_CHANNEL_MID, CRSF_CHANNEL_MAX);
        let forward_max = [
            self.forward_max[0].clamp(forward_min, CRSF_CHANNEL_MAX),
            self.forward_max[1].clamp(forward_min, CRSF_CHANNEL_MAX),
            self.forward_max[2].clamp(forward_min, CRSF_CHANNEL_MAX),
        ];
        let reverse_min = self.reverse_min.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MID);
        let reverse_max = self.reverse_max.clamp(CRSF_CHANNEL_MIN, reverse_min);
        Self {
            forward_min,
            forward_max,
            reverse_min,
            reverse_max,
        }
    }
}

const TOAST_DURATION_MS: u64 = 1500;
const RC_SEND_INTERVAL_MS: u64 = 10; // 100 Hz vers RP2350
const HAPTICS_INTERVAL_MS: u64 = 40; // 25 Hz (identique au G29)
const SRC_RESYNC_INTERVAL_MS: u64 = 500;
const GEARS_RESYNC_INTERVAL_MS: u64 = 2000;
const DEVICE_RESCAN_INTERVAL_MS: u64 = 1000;
const IBEX_HIDRAW_TIMEOUT_MS: u64 = 300;
const IBEX_STALE_RC_STOP_MS: u64 = 120;
const CONSECUTIVE_SEND_ERR_DISARM: u32 = 10;
const IBEX_REPORT_ID: u8 = 0x42;
const IBEX_REPORT_LEN: usize = 54;
const IBEX_RUMBLE_REPORT_ID: u8 = 0x80;

extern "C" {
    fn ioctl(fd: std::ffi::c_int, request: std::ffi::c_ulong, ...) -> std::ffi::c_int;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LinuxInputEvent {
    tv_sec: std::ffi::c_long,
    tv_usec: std::ffi::c_long,
    ev_type: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct LinuxInputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

fn eviocgabs(abs_code: u16) -> std::ffi::c_ulong {
    // _IOR('E', 0x40 + abs_code, struct input_absinfo) = 0x8018_4540 + abs_code
    (0x8018_4540u64 + abs_code as u64) as std::ffi::c_ulong
}

// =========================================================================
// TYPES PUBLICS : SOURCE DE CONTRÔLE & ÉTAT STEAM CONTROLLER
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ControlSource {
    #[default]
    G29 = 0,
    SteamController = 1,
}

impl ControlSource {
    pub fn from_str(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        if lower == "steam"
            || lower == "steam_controller"
            || lower == "steam-controller"
            || lower == "controller"
            || lower == "gamepad"
            || lower == "ext"
        {
            Self::SteamController
        } else {
            Self::G29
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::SteamController,
            _ => Self::G29,
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::G29 => "g29",
            Self::SteamController => "steam",
        }
    }

    pub fn wire_tag(self) -> &'static str {
        match self {
            Self::G29 => "G29",
            Self::SteamController => "EXT",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::G29 => "Volant G29",
            Self::SteamController => "Steam Controller",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SteamControllerConfig {
    pub device_override: Option<String>,
    pub steering_deadzone: f32,
    pub steering_expo: f32,
    pub trigger_deadzone: f32,
    #[allow(dead_code)]
    pub invert_steering: bool,
}

impl Default for SteamControllerConfig {
    fn default() -> Self {
        Self {
            device_override: None,
            steering_deadzone: 0.08,
            steering_expo: 0.25,
            trigger_deadzone: 0.05,
            invert_steering: false,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SteamControllerState {
    pub connected: bool,
    pub device_name: String,
    pub device_path: String,
    pub armed: bool,
    pub gear: i8,
    pub steering_norm: f32,
    pub throttle_pct: u8,
    pub brake_pct: u8,
    pub clutch_pct: u8,
    pub steer_crsf: u16,
    pub throttle_crsf: u16,
    pub brake_crsf: u16,
    pub clutch_crsf: u16,
    pub vibration_pct: u8,
    pub rumble_left_pct: u8,
    pub rumble_right_pct: u8,
    pub packets_sent: u64,
    pub send_errors: u64,
    pub last_button: String,
    pub last_button_at: Option<Instant>,
    pub toast_text: String,
    pub toast_until: Option<Instant>,
}

impl Default for SteamControllerState {
    fn default() -> Self {
        Self {
            connected: false,
            device_name: String::new(),
            device_path: String::new(),
            armed: false,
            gear: 0,
            steering_norm: 0.0,
            throttle_pct: 0,
            brake_pct: 0,
            clutch_pct: 0,
            steer_crsf: CRSF_CHANNEL_MID,
            throttle_crsf: CRSF_CHANNEL_MID,
            brake_crsf: CRSF_CHANNEL_MID,
            clutch_crsf: CRSF_CHANNEL_MID,
            vibration_pct: 100,
            rumble_left_pct: 0,
            rumble_right_pct: 0,
            packets_sent: 0,
            send_errors: 0,
            last_button: String::new(),
            last_button_at: None,
            toast_text: String::new(),
            toast_until: None,
        }
    }
}

impl SteamControllerState {
    pub fn gear_label(&self) -> &'static str {
        match self.gear {
            -1 => "R",
            0 => "N",
            1 => "1",
            2 => "2",
            3 => "3",
            _ => "?",
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_text = msg.into();
        self.toast_until = Some(Instant::now() + Duration::from_millis(TOAST_DURATION_MS));
    }

    #[allow(dead_code)]
    pub fn active_toast(&self) -> Option<&str> {
        match self.toast_until {
            Some(until) if Instant::now() < until && !self.toast_text.is_empty() => {
                Some(&self.toast_text)
            }
            _ => None,
        }
    }

    /// Construit un état compatible OSD pour afficher le HUD Steam Controller sans allocation supplémentaire.
    pub fn to_hud_g29_state(&self, hub_failsafe: bool) -> G29State {
        G29State {
            connected: self.connected,
            failsafe: !self.connected || hub_failsafe,
            armed: self.armed,
            gear: self.gear,
            steering_pct: (self.steering_norm * 100.0).round().clamp(-100.0, 100.0) as i8,
            throttle_pct: self.throttle_pct,
            brake_pct: self.brake_pct,
            clutch_pct: self.clutch_pct,
            steer_crsf: self.steer_crsf,
            throttle_crsf: self.throttle_crsf,
            brake_crsf: self.brake_crsf,
            clutch_crsf: self.clutch_crsf,
            ffb_raw: 0,
            ffb_pct: 0,
            vib_pct: self.rumble_left_pct.max(self.rumble_right_pct),
            remote_source: ControlSource::SteamController,
            packets_received: self.packets_sent.max(u64::from(self.connected)),
            last_packet: if self.connected {
                Some(Instant::now())
            } else {
                None
            },
            last_button: self.last_button.clone(),
            last_button_at: self.last_button_at,
            toast_text: self.toast_text.clone(),
            toast_until: self.toast_until,
        }
    }
}

pub fn key_code_label(key: u16) -> String {
    match key {
        BTN_START => "Menu / Start (ARM)".to_string(),
        BTN_SELECT => "View / Select (DVR)".to_string(),
        BTN_MODE => "Steam (Tare HT)".to_string(),
        BTN_SOUTH => "A (Tare HT)".to_string(),
        BTN_EAST => "B (DVR)".to_string(),
        BTN_NORTH => "Y (OSD)".to_string(),
        BTN_WEST => "X (Proj VR)".to_string(),
        BTN_TR => "RB (Rapport +)".to_string(),
        BTN_TL => "LB (Rapport -)".to_string(),
        BTN_GRIPR => "R4 Grip (Rapport +)".to_string(),
        BTN_GRIPL => "L4 Grip (Rapport -)".to_string(),
        BTN_GRIPL2 => "L5 Grip (Embrayage)".to_string(),
        BTN_THUMBR => "R3 (Tare HT)".to_string(),
        BTN_DPAD_UP => "D-Pad Haut (Tilt +1)".to_string(),
        BTN_DPAD_DOWN => "D-Pad Bas (Tilt -1)".to_string(),
        BTN_DPAD_LEFT => "D-Pad Gauche (Pan -1)".to_string(),
        BTN_DPAD_RIGHT => "D-Pad Droite (Pan +1)".to_string(),
        other => format!("KEY_{}", other),
    }
}

// =========================================================================
// LOGIQUE DE CALCUL DES CANAUX CRSF & BOÎTE SÉQUENTIELLE
// =========================================================================

/// Applique la zone morte, l'expo cubique (identique G29) et convertit en CRSF 11-bit (172..1811).
pub fn steering_to_crsf(raw_norm: f32, deadzone: f32, expo: f32, invert: bool) -> u16 {
    if !raw_norm.is_finite() {
        return CRSF_CHANNEL_MID;
    }
    let clamped = raw_norm.clamp(-1.0, 1.0);
    let dz = if deadzone.is_finite() {
        deadzone.clamp(0.0, 0.45)
    } else {
        0.0
    };
    let abs_v = clamped.abs();
    let scaled = if abs_v <= dz {
        0.0
    } else {
        let mag = ((abs_v - dz) / (1.0 - dz)).clamp(0.0, 1.0);
        mag.copysign(clamped)
    };

    let e = if expo.is_finite() {
        expo.clamp(0.0, 0.8)
    } else {
        0.0
    };
    let curved = scaled * (1.0 - e + e * (scaled * scaled));
    let directed = if invert { -curved } else { curved };

    let crsf = if directed >= 0.0 {
        CRSF_CHANNEL_MID as f32 - directed * (CRSF_CHANNEL_MID - CRSF_CHANNEL_MIN) as f32
    } else {
        CRSF_CHANNEL_MID as f32 - directed * (CRSF_CHANNEL_MAX - CRSF_CHANNEL_MID) as f32
    };
    if !crsf.is_finite() {
        return CRSF_CHANNEL_MID;
    }
    (crsf.round() as u16).clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX)
}

/// Normalise une gâchette [0.0..1.0] avec zone morte et calcule le canal gaz CRSF selon la boîte séquentielle.
pub fn throttle_to_crsf(
    throttle_norm: f32,
    deadzone: f32,
    armed: bool,
    gear: i8,
    limits: GearSpeedLimits,
) -> (u8, u16) {
    if !throttle_norm.is_finite() {
        return (0, CRSF_CHANNEL_MID);
    }
    let dz = if deadzone.is_finite() {
        deadzone.clamp(0.0, 0.45)
    } else {
        0.0
    };
    let clamped = throttle_norm.clamp(0.0, 1.0);
    let active = if clamped <= dz {
        0.0
    } else {
        ((clamped - dz) / (1.0 - dz)).clamp(0.0, 1.0)
    };
    let pct = (active * 100.0).round() as u8;

    if !armed || active <= 0.0 || gear == 0 {
        return (pct, CRSF_CHANNEL_MID);
    }

    let s = limits.sanitized();
    let crsf = if gear == -1 {
        let span = s.reverse_min as f32 - s.reverse_max as f32;
        (s.reverse_min as f32 - active * span).round() as u16
    } else if (1..=3).contains(&gear) {
        let max_v = s.forward_max[(gear - 1) as usize];
        let span = max_v as f32 - s.forward_min as f32;
        (s.forward_min as f32 + active * span).round() as u16
    } else {
        CRSF_CHANNEL_MID
    };

    (pct, crsf.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX))
}

/// Normalise la gâchette frein [0.0..1.0] et convertit en CRSF (992..1811).
pub fn brake_to_crsf(brake_norm: f32, deadzone: f32) -> (u8, u16) {
    if !brake_norm.is_finite() {
        return (0, CRSF_CHANNEL_MID);
    }
    let dz = if deadzone.is_finite() {
        deadzone.clamp(0.0, 0.45)
    } else {
        0.0
    };
    let clamped = brake_norm.clamp(0.0, 1.0);
    let active = if clamped <= dz {
        0.0
    } else {
        ((clamped - dz) / (1.0 - dz)).clamp(0.0, 1.0)
    };
    let pct = (active * 100.0).round() as u8;
    let crsf = if active <= 0.0 {
        CRSF_CHANNEL_MID
    } else {
        let span = (CRSF_CHANNEL_MAX - CRSF_CHANNEL_MID) as f32;
        (CRSF_CHANNEL_MID as f32 + active * span).round() as u16
    };
    (pct, crsf.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX))
}

pub fn encode_src_command(source: ControlSource) -> String {
    crate::nomad_elrs::NomadHeadTracker::append_nmea_crc8(&format!("$SRC,{}", source.wire_tag()))
}

pub fn encode_gears_command(limits: GearSpeedLimits) -> String {
    let s = limits.sanitized();
    crate::nomad_elrs::NomadHeadTracker::append_nmea_crc8(&format!(
        "$GEARS,{},{},{},{},{},{}",
        s.forward_min,
        s.forward_max[0],
        s.forward_max[1],
        s.forward_max[2],
        s.reverse_min,
        s.reverse_max,
    ))
}

pub fn encode_rc_frame(
    steer: u16,
    accel: u16,
    brake: u16,
    clutch: u16,
    armed: bool,
    gear: i8,
) -> String {
    crate::nomad_elrs::NomadHeadTracker::append_nmea_crc8(&format!(
        "$RC,{},{},{},{},{},{}",
        steer.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX),
        accel.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX),
        brake.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX),
        clutch.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX),
        if armed { 1 } else { 0 },
        gear.clamp(-1, 3),
    ))
}

// =========================================================================
// DÉCOUVERTE & LECTURE EVDEV LINUX (SANS DÉPENDANCE EXTERNE)
// =========================================================================

#[derive(Debug, Clone)]
struct DetectedEvdevDevice {
    path: String,
    name: String,
    vendor: u16,
    product: u16,
    has_hat2_triggers: bool,
    priority: u8,
}

fn sysfs_bitmap_has_bit(text: &str, bit: usize) -> bool {
    let bits_per_word = usize::BITS as usize;
    let word_idx = bit / bits_per_word;
    let bit_in_word = bit % bits_per_word;
    let words: Vec<&str> = text.split_whitespace().collect();
    if word_idx >= words.len() {
        return false;
    }
    let rev_idx = words.len() - 1 - word_idx;
    usize::from_str_radix(words[rev_idx], 16)
        .map(|w| ((w >> bit_in_word) & 1) != 0)
        .unwrap_or(false)
}

fn inspect_sysfs_event_node(event_name: &str) -> Option<DetectedEvdevDevice> {
    let sys_dev = format!("/sys/class/input/{}/device", event_name);
    let name = fs::read_to_string(format!("{}/name", sys_dev))
        .ok()?
        .trim()
        .to_string();
    let key_caps = fs::read_to_string(format!("{}/capabilities/key", sys_dev)).unwrap_or_default();
    let abs_caps = fs::read_to_string(format!("{}/capabilities/abs", sys_dev)).unwrap_or_default();
    let prop_caps = fs::read_to_string(format!("{}/properties", sys_dev)).unwrap_or_default();

    // Exclure les périphériques purement IMU / accéléromètres ("Steam Controller Motion Sensors")
    if sysfs_bitmap_has_bit(&prop_caps, INPUT_PROP_ACCELEROMETER)
        || name.to_ascii_lowercase().contains("motion sensor")
    {
        return None;
    }

    // Exiger un vrai gamepad (BTN_SOUTH + ABS_X)
    let has_btn_south = sysfs_bitmap_has_bit(&key_caps, BTN_SOUTH as usize);
    let has_abs_x = sysfs_bitmap_has_bit(&abs_caps, ABS_X as usize);
    if !has_btn_south || !has_abs_x {
        return None;
    }

    let vendor = fs::read_to_string(format!("{}/id/vendor", sys_dev))
        .ok()
        .and_then(|s| u16::from_str_radix(s.trim(), 16).ok())
        .unwrap_or(0);
    let product = fs::read_to_string(format!("{}/id/product", sys_dev))
        .ok()
        .and_then(|s| u16::from_str_radix(s.trim(), 16).ok())
        .unwrap_or(0);

    let has_hat2_triggers = sysfs_bitmap_has_bit(&abs_caps, ABS_HAT2X as usize)
        && sysfs_bitmap_has_bit(&abs_caps, ABS_HAT2Y as usize);

    let lower = name.to_ascii_lowercase();
    let priority = if vendor == VALVE_VENDOR_ID && lower.contains("steam controller") {
        3
    } else if vendor == VALVE_VENDOR_ID {
        2
    } else {
        1
    };

    Some(DetectedEvdevDevice {
        path: format!("/dev/input/{}", event_name),
        name,
        vendor,
        product,
        has_hat2_triggers,
        priority,
    })
}

fn find_steam_controller_device(override_path: Option<&str>) -> Option<DetectedEvdevDevice> {
    if let Some(path) = override_path {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if let Some(file_name) = std::path::Path::new(trimmed)
                .file_name()
                .and_then(|s| s.to_str())
            {
                if let Some(info) = inspect_sysfs_event_node(file_name) {
                    return Some(info);
                }
            }
            // Fallback direct si le chemin est fourni explicitement
            if std::path::Path::new(trimmed).exists() {
                return Some(DetectedEvdevDevice {
                    path: trimmed.to_string(),
                    name: format!("Contrôleur ({})", trimmed),
                    vendor: 0,
                    product: 0,
                    has_hat2_triggers: true,
                    priority: 3,
                });
            }
            return None;
        }
    }

    let entries = fs::read_dir("/sys/class/input").ok()?;
    let mut best: Option<DetectedEvdevDevice> = None;

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if !name_str.starts_with("event") {
            continue;
        }
        let Some(candidate) = inspect_sysfs_event_node(name_str) else {
            continue;
        };
        // Vérifier que le nœud est réellement ouvrable en lecture
        if OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK_FLAG)
            .open(&candidate.path)
            .is_err()
        {
            continue;
        }

        let replace = match &best {
            None => true,
            Some(prev) => candidate.priority > prev.priority,
        };
        if replace {
            best = Some(candidate);
        }
    }

    best
}

struct AxisRange {
    min: i32,
    max: i32,
    current: i32,
}

impl AxisRange {
    fn centered(min: i32, max: i32, val: i32) -> Self {
        Self {
            min,
            max,
            current: val,
        }
    }

    fn normalized_signed(&self) -> f32 {
        let span = self.max as f64 - self.min as f64;
        if span <= 0.0 {
            return 0.0;
        }
        let mid = (self.max as f64 + self.min as f64) * 0.5;
        (((self.current as f64 - mid) / (span * 0.5)) as f32).clamp(-1.0, 1.0)
    }

    fn normalized_unsigned(&self) -> f32 {
        let span = self.max as f64 - self.min as f64;
        if span <= 0.0 {
            return 0.0;
        }
        (((self.current as f64 - self.min as f64) / span) as f32).clamp(0.0, 1.0)
    }
}

struct OpenEvdevGamepad {
    file: File,
    info: DetectedEvdevDevice,
    throttle_code: u16,
    brake_code: u16,
    steer_axis: AxisRange,
    throttle_axis: AxisRange,
    brake_axis: AxisRange,
    clutch_pressed: bool,
}

impl OpenEvdevGamepad {
    fn open(info: DetectedEvdevDevice) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK_FLAG)
            .open(&info.path)?;

        let steer_info = Self::query_abs(&file, ABS_X).unwrap_or(LinuxInputAbsInfo {
            value: 0,
            minimum: -32767,
            maximum: 32767,
            ..Default::default()
        });

        let (throttle_code, brake_code) = if info.has_hat2_triggers {
            (ABS_HAT2X, ABS_HAT2Y)
        } else {
            (ABS_RZ, ABS_Z)
        };

        let throttle_info = Self::query_abs(&file, throttle_code).unwrap_or(LinuxInputAbsInfo {
            value: 0,
            minimum: 0,
            maximum: 32767,
            ..Default::default()
        });
        let brake_info = Self::query_abs(&file, brake_code).unwrap_or(LinuxInputAbsInfo {
            value: 0,
            minimum: 0,
            maximum: 32767,
            ..Default::default()
        });

        // Sécurité evdev : certaines manettes exposent les gâchettes en plage signée (-32767..32767)
        // avec `absinfo.value == 0` avant le premier appui, ce qui donnerait 50% de gaz/frein au repos.
        let initial_throttle_val = if throttle_info.minimum < 0 && throttle_info.value == 0 {
            throttle_info.minimum
        } else {
            throttle_info.value
        };
        let initial_brake_val = if brake_info.minimum < 0 && brake_info.value == 0 {
            brake_info.minimum
        } else {
            brake_info.value
        };

        Ok(Self {
            file,
            info,
            throttle_code,
            brake_code,
            steer_axis: AxisRange::centered(
                steer_info.minimum,
                steer_info.maximum,
                steer_info.value,
            ),
            throttle_axis: AxisRange::centered(
                throttle_info.minimum,
                throttle_info.maximum,
                initial_throttle_val,
            ),
            brake_axis: AxisRange::centered(
                brake_info.minimum,
                brake_info.maximum,
                initial_brake_val,
            ),
            clutch_pressed: false,
        })
    }

    fn query_abs(file: &File, code: u16) -> Option<LinuxInputAbsInfo> {
        let mut info = LinuxInputAbsInfo::default();
        // SAFETY: `file` est un fd evdev valide ouvert, `eviocgabs(code)` encode `struct input_absinfo` (24 octets)
        // et `info` est un `LinuxInputAbsInfo` #[repr(C)] de même taille passé par pointeur mutable valide.
        let ret = unsafe {
            ioctl(
                file.as_raw_fd(),
                eviocgabs(code),
                &mut info as *mut LinuxInputAbsInfo,
            )
        };
        if ret >= 0 && info.maximum > info.minimum {
            Some(info)
        } else {
            None
        }
    }

    /// Lit tous les événements en attente de manière non-bloquante.
    /// Retourne `Err` si le périphérique a été débranché / éteint.
    fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
        const EV_SIZE: usize = std::mem::size_of::<LinuxInputEvent>();
        let mut buf = [0u8; EV_SIZE * 64];

        loop {
            match self.file.read(&mut buf) {
                Ok(0) => return Err(anyhow!("EOF evdev (manette déconnectée)")),
                Ok(n) => {
                    let count = n / EV_SIZE;
                    for i in 0..count {
                        // SAFETY: `i < n / EV_SIZE` garantit que `i * EV_SIZE + EV_SIZE <= n <= buf.len()`.
                        let ev = unsafe {
                            std::ptr::read_unaligned(
                                buf.as_ptr().add(i * EV_SIZE) as *const LinuxInputEvent
                            )
                        };
                        match ev.ev_type {
                            EV_ABS => {
                                if ev.code == ABS_X {
                                    self.steer_axis.current = ev.value;
                                } else if ev.code == self.throttle_code {
                                    self.throttle_axis.current = ev.value;
                                } else if ev.code == self.brake_code {
                                    self.brake_axis.current = ev.value;
                                }
                            }
                            EV_KEY => {
                                if ev.code == BTN_GRIPL2 {
                                    self.clutch_pressed = ev.value != 0;
                                } else if ev.value == 1 {
                                    out_pressed_keys.push(ev.code);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(anyhow!("Erreur lecture evdev : {}", e)),
            }
        }
        Ok(())
    }
}

// =========================================================================
// LECTEUR NATIF HIDRAW STEAM CONTROLLER 2 (IBEX / PUCK 28DE:1302..1305)
// Contourne automatiquement le Lizard Mode (mode souris/bureau) de hid-steam
// sans nécessiter d'appui long sur Menu ni que Steam soit lancé.
// =========================================================================

const IBEX_BUTTON_MAP: &[(usize, u8, u16)] = &[
    // Byte 2
    (2, 0x01, BTN_SOUTH),  // A (Tare HT)
    (2, 0x02, BTN_EAST),   // B (DVR)
    (2, 0x04, BTN_NORTH),  // Y (OSD)
    (2, 0x08, BTN_WEST),   // X (Proj VR)
    (2, 0x20, BTN_THUMBR), // R3 (Tare HT)
    (2, 0x40, BTN_START),  // Menu / Start (ARM)
    (2, 0x80, BTN_GRIPR),  // R4 Grip (Rapport +)
    // Byte 3
    (3, 0x02, BTN_TR),         // RB (Rapport +)
    (3, 0x04, BTN_DPAD_DOWN),  // D-Pad Bas
    (3, 0x08, BTN_DPAD_RIGHT), // D-Pad Droite
    (3, 0x10, BTN_DPAD_LEFT),  // D-Pad Gauche
    (3, 0x20, BTN_DPAD_UP),    // D-Pad Haut
    (3, 0x40, BTN_SELECT),     // View / Select (DVR)
    // Byte 4
    (4, 0x01, BTN_MODE),  // Steam (Tare HT)
    (4, 0x02, BTN_GRIPL), // L4 Grip (Rapport -)
    (4, 0x08, BTN_TL),    // LB (Rapport -)
];

struct IbexParsedReport {
    steer_raw: i32,    // -32767..=32767
    throttle_raw: i32, // 0..=32767
    brake_raw: i32,    // 0..=32767
    clutch_pressed: bool,
    btn_bytes: [u8; 4], // report[2..6]
}

fn parse_ibex_hidraw_report(data: &[u8]) -> Option<IbexParsedReport> {
    if data.len() < IBEX_REPORT_LEN || data[0] != IBEX_REPORT_ID {
        return None;
    }
    let brake_raw = i16::from_le_bytes([data[6], data[7]]).max(0) as i32;
    let throttle_raw = i16::from_le_bytes([data[8], data[9]]).max(0) as i32;
    let steer_raw = (i16::from_le_bytes([data[10], data[11]]) as i32).max(-32767);
    let btn_bytes = [data[2], data[3], data[4], data[5]];
    let clutch_pressed = (data[4] & 0x04) != 0; // BTN_GRIPL2 (L5)

    Some(IbexParsedReport {
        steer_raw,
        throttle_raw,
        brake_raw,
        clutch_pressed,
        btn_bytes,
    })
}

// =========================================================================
// MOTEUR HAPTIQUE STEAM CONTROLLER 2 (IBEX OUTPUT REPORT 0x80, 25 Hz)
// Reproduit les retours du volant G29 : armement, passage de rapports,
// freinage ABS (> 70%), grondement moteur, grain de roulement & rugosité terrain.
// =========================================================================

/// Encode le rapport HID Output 0x80 (10 octets) natif du Steam Controller 2 (Ibex / Puck).
/// Format vérifié dans `hid-steam.ko` (`steam_haptic_rumble_cb`) et le descripteur `/dev/hidraw*` :
/// `[0x80, 0x00, 0x00, 0x00, left_strong_lo, left_strong_hi, 0x02, right_weak_lo, right_weak_hi, 0x00]`.
pub fn encode_ibex_rumble_report(left: u16, right: u16) -> [u8; 10] {
    let [s_lo, s_hi] = left.to_le_bytes();
    let [w_lo, w_hi] = right.to_le_bytes();
    [
        IBEX_RUMBLE_REPORT_ID,
        0x00,
        0x00,
        0x00,
        s_lo,
        s_hi,
        0x02,
        w_lo,
        w_hi,
        0x00,
    ]
}

#[inline]
fn scale_rumble_u16(norm: f32) -> u16 {
    (norm.clamp(0.0, 1.0) * u16::MAX as f32).round() as u16
}

/// Synthétiseur haptique temps réel cadencé à 25 Hz (40 ms).
#[derive(Debug, Clone)]
pub struct SteamHapticsSynthesizer {
    origin: Instant,
    test_started_at: Option<Instant>,
    arm_started_at: Option<Instant>,
    disarm_started_at: Option<Instant>,
    shift_started_at: Option<Instant>,
    shift_dir: i8, // +1 montée (droite), -1 rétrogradage (gauche)
}

impl Default for SteamHapticsSynthesizer {
    fn default() -> Self {
        Self::new()
    }
}

impl SteamHapticsSynthesizer {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            test_started_at: None,
            arm_started_at: None,
            disarm_started_at: None,
            shift_started_at: None,
            shift_dir: 0,
        }
    }

    pub fn reset(&mut self) {
        self.test_started_at = None;
        self.arm_started_at = None;
        self.disarm_started_at = None;
        self.shift_started_at = None;
        self.shift_dir = 0;
    }

    pub fn trigger_test_at(&mut self, now: Instant) {
        self.test_started_at = Some(now);
    }

    pub fn trigger_test(&mut self) {
        self.trigger_test_at(Instant::now());
    }

    pub fn on_arm_at(&mut self, now: Instant) {
        self.disarm_started_at = None;
        self.arm_started_at = Some(now);
    }

    pub fn on_arm(&mut self) {
        self.on_arm_at(Instant::now());
    }

    pub fn on_disarm_at(&mut self, now: Instant) {
        self.arm_started_at = None;
        self.shift_started_at = None;
        self.disarm_started_at = Some(now);
    }

    pub fn on_disarm(&mut self) {
        self.on_disarm_at(Instant::now());
    }

    pub fn on_shift_at(&mut self, dir: i8, now: Instant) {
        if dir != 0 {
            self.shift_dir = dir.signum();
            self.shift_started_at = Some(now);
        }
    }

    pub fn on_shift(&mut self, dir: i8) {
        self.on_shift_at(dir, Instant::now());
    }

    /// Calcule les consignes `(left_strong, right_weak)` dans `0..=65535` selon l'ordre de priorité :
    /// 1. Test manuel UI (250 ms gauche puis 250 ms droite, fonctionne même désarmé)
    /// 2. Animation Armement (double pulse 2×70 ms) / Désarmement (pulse grave 120 ms)
    /// 3. Garde silence (inactif, déconnecté, désarmé, vibration 0% ou rapport <= 0)
    /// 4. À-coup passage de rapport (70 ms : droite en montée, gauche en rétrogradage)
    /// 5. Freinage violent ABS (`brake_pct > 70%`, pulsation ~12 Hz sur les deux moteurs)
    /// 6. Double couche conduite (rapports 1..3) : gauche = moteur + chocs terrain, droite = roulement + terrain
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        &mut self,
        now: Instant,
        active_is_steam: bool,
        connected: bool,
        armed: bool,
        gear: i8,
        throttle_pct: u8,
        brake_pct: u8,
        terrain_roughness: u8,
        vibration_pct: u8,
    ) -> (u16, u16) {
        if !connected {
            self.reset();
            return (0, 0);
        }

        // 1. Test manuel UI (fonctionne même désarmé / hors RP2350)
        if let Some(started) = self.test_started_at {
            let ms = now.saturating_duration_since(started).as_millis() as u64;
            let test_gain = if vibration_pct == 0 {
                0.40
            } else {
                (vibration_pct.min(100) as f32) / 100.0
            };
            if ms < 250 {
                return (scale_rumble_u16(0.75 * test_gain), 0);
            } else if ms < 500 {
                return (0, scale_rumble_u16(0.75 * test_gain));
            } else {
                self.test_started_at = None;
            }
        }

        let gain = (vibration_pct.min(100) as f32) / 100.0;
        if !active_is_steam || vibration_pct == 0 {
            self.arm_started_at = None;
            self.disarm_started_at = None;
            self.shift_started_at = None;
            return (0, 0);
        }

        // 2. Animations tactiles Armement / Désarmement
        if let Some(started) = self.arm_started_at {
            let ms = now.saturating_duration_since(started).as_millis() as u64;
            if ms < 70 || (130..200).contains(&ms) {
                let amp = scale_rumble_u16(0.75 * gain);
                return (amp, amp);
            } else if ms < 130 {
                return (0, 0);
            } else {
                self.arm_started_at = None;
            }
        }

        if let Some(started) = self.disarm_started_at {
            let ms = now.saturating_duration_since(started).as_millis() as u64;
            if ms < 120 {
                return (scale_rumble_u16(0.65 * gain), 0);
            } else {
                self.disarm_started_at = None;
            }
        }

        // 3. Silence garanti hors conduite avant armée
        if !armed || gear <= 0 {
            self.shift_started_at = None;
            return (0, 0);
        }

        // 4. À-coup passage de rapport (70 ms)
        if let Some(started) = self.shift_started_at {
            let ms = now.saturating_duration_since(started).as_millis() as u64;
            if ms < 70 {
                let kick = scale_rumble_u16(0.85 * gain);
                return if self.shift_dir > 0 {
                    (0, kick)
                } else {
                    (kick, 0)
                };
            } else {
                self.shift_started_at = None;
            }
        }

        // 5. Freinage violent ABS (> 70%) : pulsation ~12.5 Hz (40 ms crête / 40 ms creux)
        if brake_pct > 70 {
            let abs_norm = ((brake_pct.min(100) - 70) as f32 / 30.0).clamp(0.0, 1.0);
            let crest = (now.saturating_duration_since(self.origin).as_millis() / 40).is_multiple_of(2);
            if crest {
                let left = scale_rumble_u16((0.35 + 0.55 * abs_norm) * gain);
                let right = scale_rumble_u16((0.45 + 0.50 * abs_norm) * gain);
                return (left, right);
            } else {
                let left = scale_rumble_u16(0.10 * abs_norm * gain);
                let right = scale_rumble_u16(0.12 * abs_norm * gain);
                return (left, right);
            }
        }

        // 6. Double couche conduite (rapports 1, 2, 3)
        let throttle_norm = (throttle_pct.min(100) as f32) / 100.0;
        let rough_norm = (terrain_roughness as f32) / 255.0;
        let gear_factor = match gear {
            1 => 0.35,
            2 => 0.65,
            3 => 1.0,
            _ => 0.0,
        };

        let engine_left = if throttle_pct > 0 {
            0.14 + 0.46 * throttle_norm
        } else {
            0.0
        };
        let terrain_left = 0.55 * rough_norm;
        let left_norm = (engine_left + terrain_left).clamp(0.0, 1.0);

        let rolling_right = if throttle_pct > 0 {
            (0.10 + 0.35 * throttle_norm) * gear_factor
        } else {
            0.0
        };
        let terrain_right = 0.65 * rough_norm;
        let right_norm = (rolling_right + terrain_right).clamp(0.0, 1.0);

        (
            scale_rumble_u16(left_norm * gain),
            scale_rumble_u16(right_norm * gain),
        )
    }

    /// Superpose une alerte haptique distincte en cas de batterie critique (double-battement grave 1 Hz)
    /// ou de liaison radio LQ < 50% (impulsion rapide droite).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_telemetry_alert(
        &self,
        base: (u16, u16),
        now: Instant,
        active_is_steam: bool,
        connected: bool,
        armed: bool,
        battery_crit: bool,
        link_crit: bool,
        vibration_pct: u8,
    ) -> (u16, u16) {
        if !active_is_steam || !connected || !armed || vibration_pct == 0 {
            return base;
        }
        let scale = vibration_pct.min(100) as f32 / 100.0;
        let phase_ms = now.saturating_duration_since(self.origin).as_millis() as u64 % 1000;
        let (mut left, mut right) = base;
        if battery_crit && (phase_ms < 90 || (160..250).contains(&phase_ms)) {
            let alert_l = (46000.0 * scale) as u16;
            left = left.max(alert_l);
        }
        if link_crit && (phase_ms % 250 < 60) {
            let alert_r = (42000.0 * scale) as u16;
            right = right.max(alert_r);
        }
        (left, right)
    }
}

struct OpenIbexHidraw {
    file: File,
    writable: bool,
    name: String,
    path: String,
    vendor: u16,
    product: u16,
    steer_axis: AxisRange,
    throttle_axis: AxisRange,
    brake_axis: AxisRange,
    clutch_pressed: bool,
    prev_btn_bytes: [u8; 4],
    last_report_at: Instant,
}

impl OpenIbexHidraw {
    fn is_ibex_pid(pid: u16) -> bool {
        matches!(pid, 0x1302..=0x1305)
    }

    fn parse_hid_id(uevent: &str) -> Option<(u16, u16, String)> {
        let mut vid = None;
        let mut pid = None;
        let mut name = String::new();
        for line in uevent.lines() {
            if let Some(rest) = line.strip_prefix("HID_ID=") {
                let parts: Vec<&str> = rest.split(':').collect();
                if parts.len() == 3 {
                    vid = u16::from_str_radix(parts[1].trim(), 16).ok();
                    pid = u16::from_str_radix(parts[2].trim(), 16).ok();
                }
            } else if let Some(rest) = line.strip_prefix("HID_NAME=") {
                name = rest.trim().to_string();
            }
        }
        Some((vid?, pid?, name))
    }

    fn probe_single(path: &str, name: String, vendor: u16, product: u16) -> Option<Self> {
        let (mut file, writable) = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NONBLOCK_FLAG)
            .open(path)
        {
            Ok(f) => (f, true),
            Err(_) => {
                let f = OpenOptions::new()
                    .read(true)
                    .custom_flags(O_NONBLOCK_FLAG)
                    .open(path)
                    .ok()?;
                (f, false)
            }
        };

        let mut buf = [0u8; 64];
        // Sonde brève (jusqu'à 45 ms) : seule l'interface active du Puck diffuse les trames 0x42 (54 o)
        for attempt in 0..5 {
            match file.read(&mut buf) {
                Ok(n) => {
                    if let Some(parsed) = parse_ibex_hidraw_report(&buf[..n]) {
                        return Some(Self {
                            file,
                            writable,
                            name: if name.is_empty() {
                                "Steam Controller (HIDRAW)".to_string()
                            } else {
                                name
                            },
                            path: path.to_string(),
                            vendor,
                            product,
                            steer_axis: AxisRange::centered(-32767, 32767, parsed.steer_raw),
                            throttle_axis: AxisRange::centered(0, 32767, parsed.throttle_raw),
                            brake_axis: AxisRange::centered(0, 32767, parsed.brake_raw),
                            clutch_pressed: parsed.clutch_pressed,
                            prev_btn_bytes: parsed.btn_bytes,
                            last_report_at: Instant::now(),
                        });
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if attempt < 4 {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                Err(_) => return None,
            }
        }
        None
    }

    fn set_rumble(&mut self, left: u16, right: u16) {
        if !self.writable {
            return;
        }
        let report = encode_ibex_rumble_report(left, right);
        let _ = self.file.write(&report);
    }

    fn find_and_open(override_path: Option<&str>) -> Option<Self> {
        if let Some(path) = override_path {
            let trimmed = path.trim();
            if trimmed.contains("hidraw") {
                return Self::probe_single(
                    trimmed,
                    format!("Steam Controller ({})", trimmed),
                    VALVE_VENDOR_ID,
                    0x1304,
                );
            }
            if !trimmed.is_empty() {
                return None;
            }
        }

        let entries = fs::read_dir("/sys/class/hidraw").ok()?;
        let mut candidates: Vec<(u32, String, String, u16, u16)> = Vec::new();

        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            let Some(num_str) = name_str.strip_prefix("hidraw") else {
                continue;
            };
            let idx = num_str.parse::<u32>().unwrap_or(u32::MAX);
            let uevent_path = format!("/sys/class/hidraw/{}/device/uevent", name_str);
            let Ok(uevent) = fs::read_to_string(&uevent_path) else {
                continue;
            };
            let Some((vid, pid, hid_name)) = Self::parse_hid_id(&uevent) else {
                continue;
            };
            if vid == VALVE_VENDOR_ID && Self::is_ibex_pid(pid) {
                candidates.push((idx, format!("/dev/{}", name_str), hid_name, vid, pid));
            }
        }

        // Trier par numéro (hidraw9 / input2 en premier)
        candidates.sort_by_key(|c| c.0);

        for (_, dev_path, hid_name, vid, pid) in candidates {
            if let Some(opened) = Self::probe_single(&dev_path, hid_name, vid, pid) {
                return Some(opened);
            }
        }
        None
    }

    fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
        let mut buf = [0u8; 64];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => return Err(anyhow!("EOF hidraw (manette déconnectée)")),
                Ok(n) => {
                    if let Some(parsed) = parse_ibex_hidraw_report(&buf[..n]) {
                        self.last_report_at = Instant::now();
                        self.steer_axis.current = parsed.steer_raw;
                        self.throttle_axis.current = parsed.throttle_raw;
                        self.brake_axis.current = parsed.brake_raw;
                        self.clutch_pressed = parsed.clutch_pressed;

                        for &(byte_idx, mask, btn_code) in IBEX_BUTTON_MAP {
                            let arr_idx = byte_idx - 2;
                            let now_down = (parsed.btn_bytes[arr_idx] & mask) != 0;
                            let prev_down = (self.prev_btn_bytes[arr_idx] & mask) != 0;
                            if now_down && !prev_down {
                                out_pressed_keys.push(btn_code);
                            }
                        }
                        self.prev_btn_bytes = parsed.btn_bytes;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(anyhow!("Erreur lecture hidraw : {}", e)),
            }
        }

        if self.last_report_at.elapsed() > Duration::from_millis(IBEX_HIDRAW_TIMEOUT_MS) {
            return Err(anyhow!(
                "Timeout HIDRAW ({} ms sans trame 0x42 — manette en veille ou éteinte)",
                IBEX_HIDRAW_TIMEOUT_MS
            ));
        }
        Ok(())
    }
}

enum OpenGamepad {
    IbexHidraw(OpenIbexHidraw),
    Evdev(OpenEvdevGamepad),
}

impl OpenGamepad {
    fn open_best(override_path: Option<&str>) -> Option<Self> {
        if let Some(ibex) = OpenIbexHidraw::find_and_open(override_path) {
            return Some(Self::IbexHidraw(ibex));
        }
        if let Some(dev_info) = find_steam_controller_device(override_path) {
            match OpenEvdevGamepad::open(dev_info) {
                Ok(ev) => return Some(Self::Evdev(ev)),
                Err(e) => {
                    log::warn!("[Steam Controller] Impossible d'ouvrir evdev : {}", e);
                }
            }
        }
        None
    }

    fn name(&self) -> &str {
        match self {
            Self::IbexHidraw(h) => &h.name,
            Self::Evdev(e) => &e.info.name,
        }
    }

    fn path(&self) -> &str {
        match self {
            Self::IbexHidraw(h) => &h.path,
            Self::Evdev(e) => &e.info.path,
        }
    }

    fn summary_log(&self) -> String {
        match self {
            Self::IbexHidraw(h) => format!(
                "'{}' sur {} (VID={:04X}, PID={:04X}, mode=HIDRAW Ibex 0x42 natif, haptique={})",
                h.name,
                h.path,
                h.vendor,
                h.product,
                if h.writable { "ON (0x80)" } else { "RO" }
            ),
            Self::Evdev(e) => format!(
                "'{}' sur {} (VID={:04X}, PID={:04X}, mode=evdev {})",
                e.info.name,
                e.info.path,
                e.info.vendor,
                e.info.product,
                if e.info.has_hat2_triggers {
                    "hid-steam HAT2X/Y"
                } else {
                    "standard RZ/Z"
                }
            ),
        }
    }

    fn set_rumble(&mut self, left: u16, right: u16) {
        if let Self::IbexHidraw(h) = self {
            h.set_rumble(left, right);
        }
    }

    fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
        match self {
            Self::IbexHidraw(h) => h.poll_events(out_pressed_keys),
            Self::Evdev(e) => e.poll_events(out_pressed_keys),
        }
    }

    fn steer_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.steer_axis.normalized_signed(),
            Self::Evdev(e) => e.steer_axis.normalized_signed(),
        }
    }

    fn throttle_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.throttle_axis.normalized_unsigned(),
            Self::Evdev(e) => e.throttle_axis.normalized_unsigned(),
        }
    }

    fn brake_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.brake_axis.normalized_unsigned(),
            Self::Evdev(e) => e.brake_axis.normalized_unsigned(),
        }
    }

    fn clutch_pressed(&self) -> bool {
        match self {
            Self::IbexHidraw(h) => h.clutch_pressed,
            Self::Evdev(e) => e.clutch_pressed,
        }
    }

    fn is_input_stale(&self) -> bool {
        match self {
            Self::IbexHidraw(h) => {
                h.last_report_at.elapsed() > Duration::from_millis(IBEX_STALE_RC_STOP_MS)
            }
            Self::Evdev(_) => false,
        }
    }
}

// =========================================================================
// WORKER TEMPS RÉEL STEAM CONTROLLER -> UDP :14552 -> RADXA -> RP2350
// =========================================================================

pub struct SteamControllerWorker {
    state: Arc<Mutex<SteamControllerState>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl SteamControllerWorker {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        target_ip: &str,
        target_port: u16,
        cfg: SteamControllerConfig,
        active_source: Arc<AtomicU8>,
        vibration_pct: Arc<AtomicU8>,
        rumble_test_flag: Arc<AtomicBool>,
        gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
        control: EngineControlHandle,
        g29_state_opt: Option<Arc<Mutex<G29State>>>,
        telemetry_state_opt: Option<Arc<Mutex<TelemetryState>>>,
    ) -> Result<Self> {
        let trimmed_ip = target_ip.trim();
        let host_port = format!("{}:{}", trimmed_ip, target_port);
        let target: SocketAddr = if let Ok(ip) = trimmed_ip.parse::<std::net::IpAddr>() {
            SocketAddr::new(ip, target_port)
        } else {
            let addrs: Vec<SocketAddr> = host_port.to_socket_addrs()?.collect();
            addrs
                .iter()
                .copied()
                .find(|a| a.is_ipv4())
                .or_else(|| addrs.into_iter().next())
                .ok_or_else(|| anyhow!("Impossible de résoudre la cible contrôleur {}", host_port))?
        };
        let bind_addr = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let socket = UdpSocket::bind(bind_addr)?;
        socket.set_nonblocking(true)?;

        let initial_state = SteamControllerState {
            vibration_pct: vibration_pct.load(Ordering::Acquire).min(100),
            ..Default::default()
        };
        let state = Arc::new(Mutex::new(initial_state));
        let state_clone = Arc::clone(&state);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let worker = thread::Builder::new()
            .name("steam-ctrl-worker".into())
            .spawn(move || {
                Self::run_loop(
                    socket,
                    target,
                    cfg,
                    active_source,
                    vibration_pct,
                    rumble_test_flag,
                    gear_speed_limits,
                    control,
                    g29_state_opt,
                    telemetry_state_opt,
                    state_clone,
                    stop_clone,
                );
            })?;

        Ok(Self {
            state,
            stop_flag,
            worker: Some(worker),
        })
    }

    pub fn state(&self) -> Arc<Mutex<SteamControllerState>> {
        Arc::clone(&self.state)
    }

    fn send_safe_disarm_burst(socket: &UdpSocket, target: SocketAddr, count: usize) {
        let safe_frame = encode_rc_frame(
            CRSF_CHANNEL_MID,
            CRSF_CHANNEL_MID,
            CRSF_CHANNEL_MID,
            CRSF_CHANNEL_MID,
            false,
            0,
        );
        for i in 0..count {
            for attempt in 0..3 {
                match socket.send_to(safe_frame.as_bytes(), target) {
                    Ok(_) => break,
                    Err(e) if e.kind() == ErrorKind::WouldBlock && attempt < 2 => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => {
                        if i == 0 {
                            log::warn!(
                                "[Steam Controller] Échec envoi trame désarmement vers {} : {}",
                                target,
                                e
                            );
                        }
                        break;
                    }
                }
            }
            if i + 1 < count {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_loop(
        socket: UdpSocket,
        target: SocketAddr,
        cfg: SteamControllerConfig,
        active_source: Arc<AtomicU8>,
        vibration_pct: Arc<AtomicU8>,
        rumble_test_flag: Arc<AtomicBool>,
        gear_speed_limits: Arc<Mutex<GearSpeedLimits>>,
        control: EngineControlHandle,
        g29_state_opt: Option<Arc<Mutex<G29State>>>,
        telemetry_state_opt: Option<Arc<Mutex<TelemetryState>>>,
        state: Arc<Mutex<SteamControllerState>>,
        stop_flag: Arc<AtomicBool>,
    ) {
        let mut gamepad: Option<OpenGamepad> = None;
        let mut last_scan: Option<Instant> = None;
        let mut last_src_sync: Option<Instant> = None;
        let mut last_source = ControlSource::from_u8(active_source.load(Ordering::Acquire));
        let mut pressed_keys: Vec<u16> = Vec::with_capacity(16);
        let mut haptics = SteamHapticsSynthesizer::new();
        let mut last_haptics_tick: Option<Instant> = None;
        let mut rumble_is_zero = true;
        let mut consecutive_send_errors: u32 = 0;

        // Garde RAII garantissant l'envoi d'une trame neutre désarmée même en cas de panic! du worker.
        struct DisarmOnDrop<'a> {
            socket: &'a UdpSocket,
            target: SocketAddr,
            active_source: &'a AtomicU8,
        }
        impl Drop for DisarmOnDrop<'_> {
            fn drop(&mut self) {
                if ControlSource::from_u8(self.active_source.load(Ordering::Acquire))
                    == ControlSource::SteamController
                {
                    SteamControllerWorker::send_safe_disarm_burst(self.socket, self.target, 2);
                }
            }
        }
        let _disarm_guard = DisarmOnDrop {
            socket: &socket,
            target,
            active_source: &active_source,
        };

        // Synchronisation initiale de la source souhaitée et des vitesses auprès de la RP2350
        let init_cmd = encode_src_command(last_source);
        let _ = socket.send_to(init_cmd.as_bytes(), target);
        let mut last_sent_gears = gear_speed_limits.lock().sanitized();
        let init_gears_cmd = encode_gears_command(last_sent_gears);
        let _ = socket.send_to(init_gears_cmd.as_bytes(), target);
        let mut last_gears_sync = Some(Instant::now());

        while !stop_flag.load(Ordering::Acquire) {
            let loop_start = Instant::now();
            let desired_source = ControlSource::from_u8(active_source.load(Ordering::Acquire));
            let current_gears = gear_speed_limits.lock().sanitized();
            let is_local_armed = state.lock().armed;
            let gears_due = last_gears_sync
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(GEARS_RESYNC_INTERVAL_MS));
            if current_gears != last_sent_gears || (!is_local_armed && gears_due) {
                let changed = current_gears != last_sent_gears;
                last_sent_gears = current_gears;
                last_gears_sync = Some(Instant::now());
                let gears_cmd = encode_gears_command(current_gears);
                let _ = socket.send_to(gears_cmd.as_bytes(), target);
                if changed {
                    log::info!(
                        "[Contrôleur] Vitesses CRSF synchronisées vers {} : {}",
                        target,
                        gears_cmd.trim()
                    );
                }
            }
            let mut haptics_force_tick = false;

            // 1. Changement de source actif (G29 <-> Steam Controller)
            if desired_source != last_source {
                if last_source == ControlSource::SteamController {
                    // Garantir un neutre désarmé avant de rendre la main au G29
                    Self::send_safe_disarm_burst(&socket, target, 2);
                }
                last_source = desired_source;
                haptics.reset();
                if let Some(ref mut gp) = gamepad {
                    gp.set_rumble(0, 0);
                }
                rumble_is_zero = true;
                {
                    let mut st = state.lock();
                    st.armed = false;
                    st.gear = 0;
                    st.steering_norm = 0.0;
                    st.throttle_pct = 0;
                    st.brake_pct = 0;
                    st.clutch_pct = 0;
                    st.steer_crsf = CRSF_CHANNEL_MID;
                    st.throttle_crsf = CRSF_CHANNEL_MID;
                    st.brake_crsf = CRSF_CHANNEL_MID;
                    st.clutch_crsf = CRSF_CHANNEL_MID;
                    st.rumble_left_pct = 0;
                    st.rumble_right_pct = 0;
                    st.set_toast(format!("CTRL: {}", desired_source.label()));
                }
                let cmd = encode_src_command(desired_source);
                let _ = socket.send_to(cmd.as_bytes(), target);
                last_src_sync = Some(Instant::now());
                log::info!(
                    "[Contrôleur] Bascule source envoyée vers {} : {}",
                    target,
                    cmd.trim()
                );
            } else if last_src_sync
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(SRC_RESYNC_INTERVAL_MS))
            {
                // Resynchroniser si la RP2350 (après reboot ou paquet UDP perdu) n'est pas sur la source attendue
                let needs_resync = if let Some(ref g29_st) = g29_state_opt {
                    let g = g29_st.lock();
                    (!g.is_live() && desired_source == ControlSource::SteamController)
                        || (g.is_live() && !g.armed && g.remote_source != desired_source)
                } else {
                    desired_source == ControlSource::SteamController
                };
                if needs_resync {
                    let cmd = encode_src_command(desired_source);
                    let _ = socket.send_to(cmd.as_bytes(), target);
                }
                last_src_sync = Some(Instant::now());
            }

            // 2. Découverte / reconnexion à chaud du Steam Controller (HIDRAW Ibex natif ou evdev)
            if gamepad.is_none()
                && last_scan
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(DEVICE_RESCAN_INTERVAL_MS))
            {
                last_scan = Some(Instant::now());
                if let Some(opened) = OpenGamepad::open_best(cfg.device_override.as_deref()) {
                    log::info!("[Steam Controller] Connecté : {}", opened.summary_log());
                    let mut st = state.lock();
                    st.connected = true;
                    st.device_name = opened.name().to_string();
                    st.device_path = opened.path().to_string();
                    st.armed = false;
                    st.gear = 0;
                    st.rumble_left_pct = 0;
                    st.rumble_right_pct = 0;
                    gamepad = Some(opened);
                    rumble_is_zero = true;
                }
            }

            // 3. Lecture non-bloquante des événements evdev / hidraw
            pressed_keys.clear();
            let mut disconnected = false;
            if let Some(ref mut gp) = gamepad {
                if let Err(e) = gp.poll_events(&mut pressed_keys) {
                    log::warn!("[Steam Controller] Liaison perdue ({}) : désarmement immédiat.", e);
                    disconnected = true;
                }
            }
            if disconnected {
                if let Some(ref mut gp) = gamepad {
                    gp.set_rumble(0, 0);
                }
                gamepad = None;
                haptics.reset();
                rumble_is_zero = true;

                // Sécurité critique (< 5 ms) : envoyer immédiatement 3 trames désarmées avant même
                // l'expiration du watchdog 400 ms sur la RP2350.
                if desired_source == ControlSource::SteamController {
                    Self::send_safe_disarm_burst(&socket, target, 3);
                }

                let mut st = state.lock();
                st.connected = false;
                st.armed = false;
                st.gear = 0;
                st.steering_norm = 0.0;
                st.throttle_pct = 0;
                st.brake_pct = 0;
                st.clutch_pct = 0;
                st.steer_crsf = CRSF_CHANNEL_MID;
                st.throttle_crsf = CRSF_CHANNEL_MID;
                st.brake_crsf = CRSF_CHANNEL_MID;
                st.clutch_crsf = CRSF_CHANNEL_MID;
                st.rumble_left_pct = 0;
                st.rumble_right_pct = 0;
                st.set_toast("SC DECONNECTE");
            }

            // 4. Traitement axes, boîte séquentielle, boutons cockpit & émission $RC à 100 Hz
            if let Some(ref gp) = gamepad {
                let menu_open = control.is_vr_menu_open();
                let steer_norm = gp.steer_norm();
                // Sécurité : couper l'accélérateur lorsque le Menu Rapide VR est ouvert
                let throttle_norm = if menu_open { 0.0 } else { gp.throttle_norm() };
                let brake_norm = gp.brake_norm();
                let clutch_pressed = gp.clutch_pressed();

                let invert_steering = control.invert_steering();
                let steer_crsf = steering_to_crsf(
                    steer_norm,
                    cfg.steering_deadzone,
                    cfg.steering_expo,
                    invert_steering,
                );
                let (brake_pct, brake_crsf) = brake_to_crsf(brake_norm, cfg.trigger_deadzone);
                let clutch_pct = if clutch_pressed { 100 } else { 0 };
                let clutch_crsf = if clutch_pressed {
                    CRSF_CHANNEL_MAX
                } else {
                    CRSF_CHANNEL_MID
                };

                if desired_source == ControlSource::SteamController {
                    // Mode actif : armement, boîte séquentielle, raccourcis cockpit et émission $RC 100 Hz
                    let mut deferred_actions: Vec<DeferredControlAction> = Vec::new();
                    let (armed, gear, throttle_crsf) = {
                        let mut st = state.lock();
                        let (pre_throt_pct, _) = throttle_to_crsf(
                            throttle_norm,
                            cfg.trigger_deadzone,
                            st.armed,
                            st.gear,
                            current_gears,
                        );
                        let gas_released = pre_throt_pct == 0;
                        let mut just_armed = false;

                        for &key in &pressed_keys {
                            st.last_button = key_code_label(key);
                            st.last_button_at = Some(Instant::now());
                            let (trig_hap, action) = Self::handle_key_press_locked(
                                key,
                                gas_released,
                                menu_open,
                                &mut just_armed,
                                &mut st,
                                &mut haptics,
                            );
                            if trig_hap {
                                haptics_force_tick = true;
                            }
                            if let Some(act) = action {
                                deferred_actions.push(act);
                            }
                        }
                        if clutch_pressed && st.clutch_pct == 0 {
                            st.last_button = key_code_label(BTN_GRIPL2);
                            st.last_button_at = Some(Instant::now());
                        }

                        let (throt_pct, throt_crsf) = throttle_to_crsf(
                            throttle_norm,
                            cfg.trigger_deadzone,
                            st.armed,
                            st.gear,
                            current_gears,
                        );
                        st.steering_norm = steer_norm;
                        st.throttle_pct = throt_pct;
                        st.brake_pct = brake_pct;
                        st.clutch_pct = clutch_pct;
                        st.steer_crsf = steer_crsf;
                        st.throttle_crsf = throt_crsf;
                        st.brake_crsf = brake_crsf;
                        st.clutch_crsf = clutch_crsf;

                        (st.armed, st.gear, throt_crsf)
                    };

                    // Exécuter les actions EngineControlHandle HORS du verrou `state.lock()` (pas de lock imbriqué)
                    for act in deferred_actions {
                        if let Some(toast) = Self::execute_control_action(act, &control) {
                            state.lock().set_toast(toast);
                        }
                    }

                    // Sécurité watchdog RP2350 : si aucun rapport HID frais depuis >120 ms, ne plus envoyer $RC
                    if !gp.is_input_stale() {
                        let frame = encode_rc_frame(
                            steer_crsf,
                            throttle_crsf,
                            brake_crsf,
                            clutch_crsf,
                            armed,
                            gear,
                        );
                        match socket.send_to(frame.as_bytes(), target) {
                            Ok(_) => {
                                consecutive_send_errors = 0;
                                let mut st = state.lock();
                                st.packets_sent = st.packets_sent.wrapping_add(1);
                            }
                            Err(e) => {
                                consecutive_send_errors = consecutive_send_errors.saturating_add(1);
                                let mut st = state.lock();
                                st.send_errors = st.send_errors.wrapping_add(1);
                                if consecutive_send_errors == CONSECUTIVE_SEND_ERR_DISARM {
                                    if st.armed {
                                        st.armed = false;
                                        st.gear = 0;
                                        st.throttle_crsf = CRSF_CHANNEL_MID;
                                        haptics.on_disarm();
                                        haptics_force_tick = true;
                                    }
                                    st.set_toast("HUB OFFLINE / FAILSAFE");
                                    log::warn!(
                                        "[Steam Controller] Erreurs UDP persistantes vers {} ({}) : désarmement local !",
                                        target,
                                        e
                                    );
                                }
                            }
                        }
                    }
                } else {
                    // Mode veille (G29 actif) : mise à jour lecture seule pour le moniteur des Réglages
                    // sans armer, sans déclencher les actions cockpit et sans envoyer de trame $RC.
                    let (throt_pct, _) = throttle_to_crsf(
                        throttle_norm,
                        cfg.trigger_deadzone,
                        false,
                        0,
                        current_gears,
                    );
                    let mut st = state.lock();
                    if let Some(&last_key) = pressed_keys.last() {
                        st.last_button = key_code_label(last_key);
                        st.last_button_at = Some(Instant::now());
                    } else if clutch_pressed && st.clutch_pct == 0 {
                        st.last_button = key_code_label(BTN_GRIPL2);
                        st.last_button_at = Some(Instant::now());
                    }
                    st.steering_norm = steer_norm;
                    st.throttle_pct = throt_pct;
                    st.brake_pct = brake_pct;
                    st.clutch_pct = clutch_pct;
                    st.steer_crsf = steer_crsf;
                    st.throttle_crsf = CRSF_CHANNEL_MID;
                    st.brake_crsf = brake_crsf;
                    st.clutch_crsf = clutch_crsf;
                }
            }

            // 5. Moteur Haptique temps réel à 25 Hz (40 ms) + réactivité immédiate sur événements
            if rumble_test_flag.swap(false, Ordering::AcqRel) {
                haptics.trigger_test();
                haptics_force_tick = true;
            }
            let vib_pct = vibration_pct.load(Ordering::Acquire).min(100);
            if haptics_force_tick
                || last_haptics_tick
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(HAPTICS_INTERVAL_MS))
            {
                let now_tick = Instant::now();
                last_haptics_tick = Some(now_tick);
                let (roughness, bat_crit, link_crit) = telemetry_state_opt
                    .as_ref()
                    .map(|t| {
                        let st = t.lock();
                        let (cells, crit_v) = control.battery_alert_params();
                        (
                            st.effective_terrain_roughness(),
                            st.is_battery_critical(cells, crit_v),
                            st.is_link_critical(),
                        )
                    })
                    .unwrap_or((0, false, false));
                let (connected, armed, gear, throt_pct, brk_pct) = {
                    let st = state.lock();
                    (
                        st.connected,
                        st.armed,
                        st.gear,
                        st.throttle_pct,
                        st.brake_pct,
                    )
                };
                let base_rumble = haptics.compute(
                    now_tick,
                    desired_source == ControlSource::SteamController,
                    connected,
                    armed,
                    gear,
                    throt_pct,
                    brk_pct,
                    roughness,
                    vib_pct,
                );
                let (left, right) = haptics.apply_telemetry_alert(
                    base_rumble,
                    now_tick,
                    desired_source == ControlSource::SteamController,
                    connected,
                    armed,
                    bat_crit,
                    link_crit,
                    vib_pct,
                );
                if let Some(ref mut gp) = gamepad {
                    if left > 0 || right > 0 {
                        gp.set_rumble(left, right);
                        rumble_is_zero = false;
                    } else if !rumble_is_zero {
                        gp.set_rumble(0, 0);
                        rumble_is_zero = true;
                    }
                }
                let mut st = state.lock();
                st.vibration_pct = vib_pct;
                st.rumble_left_pct = ((left as u32 * 100 + 32767) / 65535) as u8;
                st.rumble_right_pct = ((right as u32 * 100 + 32767) / 65535) as u8;
            }

            let elapsed = loop_start.elapsed();
            let interval = Duration::from_millis(RC_SEND_INTERVAL_MS);
            if elapsed < interval {
                thread::sleep(interval - elapsed);
            }
        }

        // Arrêt garanti des moteurs haptiques à la fermeture
        if let Some(ref mut gp) = gamepad {
            gp.set_rumble(0, 0);
        }

        // À l'arrêt propre, envoyer un état désarmé si le Steam Controller était actif
        if ControlSource::from_u8(active_source.load(Ordering::Acquire))
            == ControlSource::SteamController
        {
            Self::send_safe_disarm_burst(&socket, target, 2);
        }
        log::info!("[Steam Controller] Thread contrôleur arrêté.");
    }

    /// Retourne `(trigger_haptics, Option<DeferredControlAction>)`.
    fn handle_key_press_locked(
        key: u16,
        gas_released: bool,
        menu_open: bool,
        just_armed: &mut bool,
        st: &mut SteamControllerState,
        haptics: &mut SteamHapticsSynthesizer,
    ) -> (bool, Option<DeferredControlAction>) {
        match key {
            // Armement / Désarmement (Start / Menu) — désarmement toujours autorisé, armement bloqué si menu VR ouvert
            BTN_START => {
                if st.armed {
                    st.armed = false;
                    st.set_toast("DESARME");
                    haptics.on_disarm();
                    log::info!("[Steam Controller] Véhicule DÉSARMÉ (Menu/Start).");
                    return (true, None);
                } else if menu_open {
                    st.set_toast("FERMER MENU VR");
                } else if st.gear == 0 && gas_released {
                    st.armed = true;
                    *just_armed = true;
                    st.set_toast("ARME (SC)");
                    haptics.on_arm();
                    log::info!("[Steam Controller] Véhicule ARMÉ (Menu/Start).");
                    return (true, None);
                } else {
                    st.set_toast("ARM REFUSE (N+GAZ 0)");
                    log::warn!(
                        "[Steam Controller] Armement refusé : passer au point mort (N) et relâcher la gâchette R2 !"
                    );
                }
            }
            // Boîte séquentielle : Monter un rapport (RB ou Palette arrière droite R4)
            // Bloque N -> 1 sous gaz (st.gear == 0 && !gas_released), autorise toujours R -> N,
            // et interdit le changement de rapport pendant l'ouverture du menu VR ou dans le même tick que l'armement.
            BTN_TR | BTN_GRIPR if !menu_open && !*just_armed => {
                if st.gear < 3 && !(st.gear == 0 && !gas_released) {
                    st.gear += 1;
                    let lbl = st.gear_label();
                    st.set_toast(format!("RAPPORT {}", lbl));
                    if st.armed {
                        haptics.on_shift(1);
                        return (true, None);
                    }
                } else if st.gear == 0 && !gas_released {
                    st.set_toast("RELACHER GAZ (N->1)");
                }
            }
            // Boîte séquentielle : Rétrograder (LB ou Palette arrière gauche L4)
            // Bloque N -> R sous gaz (st.gear == 0 && !gas_released), autorise toujours 1 -> N.
            BTN_TL | BTN_GRIPL if !menu_open && !*just_armed => {
                if st.gear > -1 && !(st.gear == 0 && !gas_released) {
                    st.gear -= 1;
                    let lbl = st.gear_label();
                    st.set_toast(format!("RAPPORT {}", lbl));
                    if st.armed {
                        haptics.on_shift(-1);
                        return (true, None);
                    }
                } else if st.gear == 0 && !gas_released {
                    st.set_toast("RELACHER GAZ (N->R)");
                }
            }
            // Actions Cockpit & Menu Rapide VR (exécutées hors du verrou `state.lock()`)
            BTN_SELECT => return (false, Some(DeferredControlAction::ToggleVrMenu)),
            BTN_SOUTH if menu_open => return (false, Some(DeferredControlAction::VrMenuActivate)),
            BTN_EAST if menu_open => return (false, Some(DeferredControlAction::VrMenuClose)),
            BTN_DPAD_UP if menu_open => return (false, Some(DeferredControlAction::VrMenuMove(-1))),
            BTN_DPAD_DOWN if menu_open => {
                return (false, Some(DeferredControlAction::VrMenuMove(1)))
            }
            BTN_DPAD_LEFT if menu_open => {
                return (false, Some(DeferredControlAction::VrMenuAdjust(-1)))
            }
            BTN_DPAD_RIGHT if menu_open => {
                return (false, Some(DeferredControlAction::VrMenuAdjust(1)))
            }
            BTN_SOUTH | BTN_THUMBR | BTN_MODE => {
                return (false, Some(DeferredControlAction::Recenter))
            }
            BTN_EAST => return (false, Some(DeferredControlAction::ToggleDvr)),
            BTN_NORTH => return (false, Some(DeferredControlAction::ToggleTelemetry)),
            BTN_WEST => return (false, Some(DeferredControlAction::CycleProjection)),
            BTN_DPAD_UP => return (false, Some(DeferredControlAction::Trim(0.0, 1.0, "TILT +1"))),
            BTN_DPAD_DOWN => {
                return (false, Some(DeferredControlAction::Trim(0.0, -1.0, "TILT -1")))
            }
            BTN_DPAD_LEFT => {
                return (false, Some(DeferredControlAction::Trim(-1.0, 0.0, "PAN -1")))
            }
            BTN_DPAD_RIGHT => {
                return (false, Some(DeferredControlAction::Trim(1.0, 0.0, "PAN +1")))
            }
            _ => {}
        }
        (false, None)
    }

    fn execute_control_action(
        action: DeferredControlAction,
        control: &EngineControlHandle,
    ) -> Option<String> {
        match action {
            DeferredControlAction::ToggleVrMenu => {
                let open = control.toggle_vr_menu();
                Some(if open { "MENU VR ON" } else { "MENU VR OFF" }.to_string())
            }
            DeferredControlAction::VrMenuActivate => {
                control.vr_menu_activate();
                None
            }
            DeferredControlAction::VrMenuClose => {
                let closed = control.close_vr_menu();
                Some(if closed { "MENU VR OFF" } else { "RETOUR MENU" }.to_string())
            }
            DeferredControlAction::VrMenuMove(delta) => {
                control.vr_menu_move(delta as isize);
                None
            }
            DeferredControlAction::VrMenuAdjust(delta) => {
                control.vr_menu_adjust(delta);
                None
            }
            DeferredControlAction::Recenter => {
                control.request_recenter();
                Some("TARE HT OK".to_string())
            }
            DeferredControlAction::ToggleDvr => {
                let now_rec = control.toggle_dvr();
                Some(if now_rec { "DVR REC" } else { "DVR STOP" }.to_string())
            }
            DeferredControlAction::ToggleTelemetry => {
                let now_on = control.toggle_telemetry();
                Some(if now_on { "OSD ON" } else { "OSD OFF" }.to_string())
            }
            DeferredControlAction::CycleProjection => {
                let mode_lbl = control.cycle_projection_mode();
                Some(format!("PROJ: {}", mode_lbl))
            }
            DeferredControlAction::Trim(pan, tilt, label) => {
                control.adjust_head_trim(pan, tilt);
                Some(label.to_string())
            }
        }
    }
}

enum DeferredControlAction {
    ToggleVrMenu,
    VrMenuActivate,
    VrMenuClose,
    VrMenuMove(i32),
    VrMenuAdjust(i32),
    Recenter,
    ToggleDvr,
    ToggleTelemetry,
    CycleProjection,
    Trim(f32, f32, &'static str),
}

impl Drop for SteamControllerWorker {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_control_source_parsing() {
        assert_eq!(ControlSource::from_str("g29"), ControlSource::G29);
        assert_eq!(ControlSource::from_str("wheel"), ControlSource::G29);
        assert_eq!(
            ControlSource::from_str("steam"),
            ControlSource::SteamController
        );
        assert_eq!(
            ControlSource::from_str("EXT"),
            ControlSource::SteamController
        );
        assert_eq!(ControlSource::G29.wire_tag(), "G29");
        assert_eq!(ControlSource::SteamController.wire_tag(), "EXT");
    }

    #[test]
    fn test_sysfs_bitmap_has_bit_steam_controller() {
        // Capacités réelles d'un Wireless Steam Controller (28de:1304)
        let key_caps = "ff00000000 0 0 0 7fdb004600000000 0 0 0 0";
        let abs_caps = "3f001b";
        assert!(sysfs_bitmap_has_bit(key_caps, BTN_SOUTH as usize));
        assert!(sysfs_bitmap_has_bit(key_caps, BTN_START as usize));
        assert!(sysfs_bitmap_has_bit(key_caps, BTN_GRIPR as usize));
        assert!(sysfs_bitmap_has_bit(abs_caps, ABS_X as usize));
        assert!(sysfs_bitmap_has_bit(abs_caps, ABS_HAT2X as usize));
        assert!(sysfs_bitmap_has_bit(abs_caps, ABS_HAT2Y as usize));
        assert!(!sysfs_bitmap_has_bit("40", 0));
        assert!(sysfs_bitmap_has_bit("40", INPUT_PROP_ACCELEROMETER));
    }

    #[test]
    fn test_steering_curve_and_polarity() {
        // Neutre dans la zone morte
        assert_eq!(steering_to_crsf(0.05, 0.08, 0.25, false), CRSF_CHANNEL_MID);
        // À droite (+1.0) -> descend vers MIN (172), identique au G29
        assert_eq!(steering_to_crsf(1.0, 0.08, 0.25, false), CRSF_CHANNEL_MIN);
        // À gauche (-1.0) -> monte vers MAX (1811), identique au G29
        assert_eq!(steering_to_crsf(-1.0, 0.08, 0.25, false), CRSF_CHANNEL_MAX);
        // Inversion
        assert_eq!(steering_to_crsf(1.0, 0.08, 0.25, true), CRSF_CHANNEL_MAX);
    }

    #[test]
    fn test_sequential_gearbox_throttle_and_brake() {
        let def = GearSpeedLimits::default();
        // Désarmé : toujours au neutre
        assert_eq!(throttle_to_crsf(1.0, 0.05, false, 2, def), (100, CRSF_CHANNEL_MID));
        // Point mort N : toujours au neutre
        assert_eq!(throttle_to_crsf(1.0, 0.05, true, 0, def), (100, CRSF_CHANNEL_MID));
        // 1ère vitesse plein gaz -> 1100
        assert_eq!(throttle_to_crsf(1.0, 0.05, true, 1, def), (100, 1100));
        // 3ème vitesse plein gaz -> 1220
        assert_eq!(throttle_to_crsf(1.0, 0.05, true, 3, def), (100, 1220));
        // Marche arrière plein gaz -> 800
        assert_eq!(throttle_to_crsf(1.0, 0.05, true, -1, def), (100, 800));
        // Valeurs personnalisées
        let custom = GearSpeedLimits {
            forward_min: 1080,
            forward_max: [1140, 1250, 1400],
            reverse_min: 890,
            reverse_max: 720,
        };
        assert_eq!(throttle_to_crsf(1.0, 0.05, true, 2, custom), (100, 1250));
        assert_eq!(throttle_to_crsf(1.0, 0.05, true, -1, custom), (100, 720));
        // Frein plein -> 1811
        assert_eq!(brake_to_crsf(1.0, 0.05), (100, CRSF_CHANNEL_MAX));
        assert_eq!(brake_to_crsf(0.02, 0.05), (0, CRSF_CHANNEL_MID));
    }

    #[test]
    fn test_encode_rc_and_src_frames() {
        let check_crc = |frame: String, expected_body: &str| {
            assert!(frame.ends_with('\n'));
            let (body, hex_crc) = frame.trim_end_matches('\n').split_once('*').unwrap();
            assert_eq!(body, expected_body);
            let expected = format!(
                "{:02X}",
                crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(body.as_bytes())
            );
            assert_eq!(hex_crc, expected);
        };
        check_crc(encode_src_command(ControlSource::G29), "$SRC,G29");
        check_crc(encode_src_command(ControlSource::SteamController), "$SRC,EXT");
        check_crc(
            encode_rc_frame(992, 1150, 992, 992, true, 2),
            "$RC,992,1150,992,992,1,2",
        );
        check_crc(
            encode_gears_command(GearSpeedLimits::default()),
            "$GEARS,1065,1100,1150,1220,905,800",
        );
    }

    #[test]
    fn test_parse_ibex_hidraw_report() {
        let mut raw = [0u8; IBEX_REPORT_LEN];
        raw[0] = IBEX_REPORT_ID;
        raw[2] = 0x41; // A (0x01) + Menu/Start (0x40)
        raw[3] = 0x02; // RB
        raw[4] = 0x04; // L5 clutch
        // Brake (L2) at 6..8 = 16384
        raw[6..8].copy_from_slice(&16384i16.to_le_bytes());
        // Throttle (R2) at 8..10 = 32767
        raw[8..10].copy_from_slice(&32767i16.to_le_bytes());
        // Left stick X at 10..12 = -16384
        raw[10..12].copy_from_slice(&(-16384i16).to_le_bytes());

        let parsed = parse_ibex_hidraw_report(&raw).expect("rapport 0x42 valide");
        assert_eq!(parsed.brake_raw, 16384);
        assert_eq!(parsed.throttle_raw, 32767);
        assert_eq!(parsed.steer_raw, -16384);
        assert!(parsed.clutch_pressed);
        assert_eq!(parsed.btn_bytes, [0x41, 0x02, 0x04, 0x00]);
    }

    #[test]
    fn test_encode_ibex_rumble_report() {
        let rep = encode_ibex_rumble_report(0x1234, 0xABCD);
        assert_eq!(
            rep,
            [0x80, 0x00, 0x00, 0x00, 0x34, 0x12, 0x02, 0xCD, 0xAB, 0x00]
        );
        let zero = encode_ibex_rumble_report(0, 0);
        assert_eq!(
            zero,
            [0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn test_haptics_synthesizer_priorities() {
        let mut h = SteamHapticsSynthesizer::new();
        let t0 = h.origin;

        // 1. Silence garanti si désarmé, point mort (N), ou 0%
        assert_eq!(h.compute(t0, true, true, false, 1, 80, 0, 200, 80), (0, 0));
        assert_eq!(h.compute(t0, true, true, true, 0, 80, 0, 200, 80), (0, 0));
        assert_eq!(h.compute(t0, true, true, true, 2, 80, 0, 200, 0), (0, 0));
        assert_eq!(h.compute(t0, false, true, true, 2, 80, 0, 200, 80), (0, 0));

        // 2. Test manuel UI : 250 ms gauche puis 250 ms droite, même désarmé
        h.trigger_test_at(t0);
        let (tl1, tr1) = h.compute(
            t0 + Duration::from_millis(50),
            false,
            true,
            false,
            0,
            0,
            0,
            0,
            60,
        );
        assert!(tl1 > 0 && tr1 == 0);
        let (tl2, tr2) = h.compute(
            t0 + Duration::from_millis(300),
            false,
            true,
            false,
            0,
            0,
            0,
            0,
            60,
        );
        assert!(tl2 == 0 && tr2 > 0);
        // Fin du test après 500 ms -> silence
        assert_eq!(
            h.compute(
                t0 + Duration::from_millis(520),
                false,
                true,
                false,
                0,
                0,
                0,
                0,
                60,
            ),
            (0, 0)
        );

        // 3. Montée de rapport : coup sec moteur droit uniquement (70 ms)
        let t_shift = t0 + Duration::from_secs(1);
        h.on_shift_at(1, t_shift);
        let (sl, sr) = h.compute(
            t_shift + Duration::from_millis(20),
            true,
            true,
            true,
            2,
            50,
            0,
            0,
            80,
        );
        assert_eq!(sl, 0);
        assert!(sr > 0);

        // 4. Rétrogradage : coup sec moteur gauche uniquement (70 ms)
        let t_down = t_shift + Duration::from_millis(100);
        h.on_shift_at(-1, t_down);
        let (dl, dr) = h.compute(
            t_down + Duration::from_millis(20),
            true,
            true,
            true,
            1,
            50,
            0,
            0,
            80,
        );
        assert!(dl > 0);
        assert_eq!(dr, 0);

        // 5. Freinage violent ABS (> 70%) : pulsation crête > creux sur les deux moteurs
        let t_abs_crest = t0 + Duration::from_millis(2000); // 2000 / 40 = 50 (pair -> crête)
        let t_abs_trough = t0 + Duration::from_millis(2040); // 2040 / 40 = 51 (impair -> creux)
        let (al1, ar1) = h.compute(t_abs_crest, true, true, true, 2, 0, 95, 0, 80);
        let (al2, ar2) = h.compute(t_abs_trough, true, true, true, 2, 0, 95, 0, 80);
        assert!(al1 > al2 && ar1 > ar2 && al1 > 0 && ar1 > 0);

        // 6. Double couche conduite : moteur gauche + grain de roulement droit croissant avec le rapport
        let t_drv = t0 + Duration::from_secs(3);
        let (g1_l, g1_r) = h.compute(t_drv, true, true, true, 1, 60, 0, 0, 80);
        let (g3_l, g3_r) = h.compute(t_drv, true, true, true, 3, 60, 0, 0, 80);
        assert!(g1_l > 0 && g1_r > 0);
        assert_eq!(g1_l, g3_l);
        assert!(g3_r > g1_r);

        // 7. Contribution rugosité terrain sur les deux moteurs (même gaz à 0)
        let (t_l, t_r) = h.compute(t_drv, true, true, true, 1, 0, 0, 220, 80);
        assert!(t_l > 0 && t_r > 0);

        // 8. Alertes haptiques télémétrie (batterie critique sur moteur gauche + LQ critique sur droit)
        let (bl, br) = h.apply_telemetry_alert(
            (0, 0),
            t0 + Duration::from_millis(40),
            true,
            true,
            true,
            true,
            false,
            100,
        );
        assert!(bl > 40000 && br == 0);
        let (ll, lr) = h.apply_telemetry_alert(
            (0, 0),
            t0 + Duration::from_millis(30),
            true,
            true,
            true,
            false,
            true,
            100,
        );
        assert!(ll == 0 && lr > 35000);
        // Désarmé -> jamais d'alerte haptique
        assert_eq!(
            h.apply_telemetry_alert((0, 0), t0 + Duration::from_millis(40), true, true, false, true, true, 100),
            (0, 0)
        );
    }

    #[test]
    fn test_nan_and_infinite_inputs_fail_safe_to_neutral() {
        let def = GearSpeedLimits::default();
        assert_eq!(
            steering_to_crsf(f32::NAN, 0.08, 0.25, false),
            CRSF_CHANNEL_MID
        );
        assert_eq!(
            steering_to_crsf(f32::INFINITY, 0.08, 0.25, false),
            CRSF_CHANNEL_MID
        );
        assert_eq!(
            throttle_to_crsf(f32::NAN, 0.05, true, 3, def),
            (0, CRSF_CHANNEL_MID)
        );
        assert_eq!(brake_to_crsf(f32::NAN, 0.05), (0, CRSF_CHANNEL_MID));
    }

    #[test]
    fn test_axis_range_full_i32_bounds_no_overflow() {
        let axis = AxisRange::centered(i32::MIN, i32::MAX, 0);
        assert!(axis.normalized_signed().abs() < 1e-4);
        assert!((axis.normalized_unsigned() - 0.5).abs() < 1e-4);
    }

    #[test]
    fn test_gear_interlocks_and_vr_menu_safety() {
        let mut st = SteamControllerState::default();
        let mut haptics = SteamHapticsSynthesizer::new();
        let mut just_armed = false;

        // N -> 1 sous gaz : BLOQUÉ
        st.gear = 0;
        SteamControllerWorker::handle_key_press_locked(
            BTN_TR,
            false,
            false,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert_eq!(st.gear, 0);

        // R -> N sous gaz : AUTORISÉ (toujours pouvoir revenir au neutre)
        st.gear = -1;
        SteamControllerWorker::handle_key_press_locked(
            BTN_TR,
            false,
            false,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert_eq!(st.gear, 0);

        // N -> R sous gaz : BLOQUÉ
        SteamControllerWorker::handle_key_press_locked(
            BTN_TL,
            false,
            false,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert_eq!(st.gear, 0);

        // Armement + montée de rapport dans le même tick : rapport bloqué
        SteamControllerWorker::handle_key_press_locked(
            BTN_START,
            true,
            false,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert!(st.armed && just_armed);
        SteamControllerWorker::handle_key_press_locked(
            BTN_TR,
            true,
            false,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert_eq!(st.gear, 0);

        // Menu VR ouvert : désarmement toujours autorisé, ré-armement bloqué
        SteamControllerWorker::handle_key_press_locked(
            BTN_START,
            true,
            true,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert!(!st.armed);
        SteamControllerWorker::handle_key_press_locked(
            BTN_START,
            true,
            true,
            &mut just_armed,
            &mut st,
            &mut haptics,
        );
        assert!(!st.armed);
    }
}
