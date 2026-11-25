use crate::controller::ControlSource;
use crate::g29_bridge::G29State;
use anyhow::Result;
use parking_lot::Mutex;
use std::fmt::Write as FmtWrite;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Tampon de formatage rapide sur la pile pour éliminer toute allocation sur le tas dans l'OSD
struct StackStr<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackStr<N> {
    #[inline]
    fn new() -> Self {
        Self { buf: [0u8; N], len: 0 }
    }

    #[inline]
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> std::fmt::Write for StackStr<N> {
    #[inline]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let avail = N.saturating_sub(self.len);
        let mut to_copy = s.len().min(avail);
        while to_copy > 0 && !s.is_char_boundary(to_copy) {
            to_copy -= 1;
        }
        self.buf[self.len..self.len + to_copy].copy_from_slice(&s.as_bytes()[..to_copy]);
        self.len += to_copy;
        Ok(())
    }
}

/// État télémétrique temps réel fusionnant MAVLink (OpenIPC / FC) et CRSF (ELRS Nomad)
#[derive(Debug, Clone)]
pub struct TelemetryState {
    pub battery_voltage_v: f32,
    pub battery_current_a: f32,
    pub battery_remaining_pct: i8,
    /// Nombre de cellules LiPo auto-détecté (2..=6) dès réception d'une tension valide >= 6.0 V
    pub battery_cells_detected: u8,
    pub drone_roll_rad: f32,
    pub drone_pitch_rad: f32,
    pub drone_heading_deg: f32,
    pub altitude_m: f32,
    pub groundspeed_ms: f32,
    pub climb_ms: f32,
    pub throttle_pct: u16,
    pub link_quality_pct: u8,
    pub rssi_dbm: i8,
    /// Données GPS CRSF (0x02) & Mode de vol CRSF (0x21)
    pub gps_lat_deg: f64,
    pub gps_lon_deg: f64,
    pub gps_sats: u8,
    pub gps_alt_m: f32,
    pub gps_fix_valid: bool,
    pub flight_mode: String,
    pub packets_received: u64,
    pub last_update: Option<Instant>,
    /// Rugosité terrain dérivée de l'attitude Pitch/Roll (0..255) pour le retour haptique
    pub terrain_roughness: u8,
    pub prev_pitch_rad: Option<f32>,
    pub prev_roll_rad: Option<f32>,
    pub last_attitude_update: Option<Instant>,
}

impl Default for TelemetryState {
    fn default() -> Self {
        Self {
            battery_voltage_v: 0.0,
            battery_current_a: 0.0,
            battery_remaining_pct: -1,
            battery_cells_detected: 0,
            drone_roll_rad: 0.0,
            drone_pitch_rad: 0.0,
            drone_heading_deg: 0.0,
            altitude_m: 0.0,
            groundspeed_ms: 0.0,
            climb_ms: 0.0,
            throttle_pct: 0,
            link_quality_pct: 0,
            rssi_dbm: -127,
            gps_lat_deg: 0.0,
            gps_lon_deg: 0.0,
            gps_sats: 0,
            gps_alt_m: 0.0,
            gps_fix_valid: false,
            flight_mode: String::new(),
            packets_received: 0,
            last_update: None,
            terrain_roughness: 0,
            prev_pitch_rad: None,
            prev_roll_rad: None,
            last_attitude_update: None,
        }
    }
}

impl TelemetryState {
    /// Indique si la télémétrie a reçu au moins une trame valide au cours des 2,5 dernières secondes.
    pub fn is_live(&self) -> bool {
        self.packets_received > 0
            && self
                .last_update
                .is_some_and(|t| t.elapsed() <= Duration::from_millis(2500))
    }

    /// Auto-détecte le nombre de cellules LiPo (2S..6S) sur la tension initiale du pack.
    pub fn update_battery_voltage(&mut self, voltage_v: f32) {
        if !voltage_v.is_finite() || voltage_v < 0.0 {
            return;
        }
        self.battery_voltage_v = voltage_v;
        if self.battery_cells_detected == 0 && (6.0..=26.5).contains(&voltage_v) {
            let est = (voltage_v / 4.35).ceil().clamp(2.0, 6.0) as u8;
            self.battery_cells_detected = est;
        }
    }

    /// Nombre de cellules effectif (config manuelle prioritaire si >= 2, sinon auto-détecté).
    pub fn effective_cells(&self, configured_cells: u8) -> u8 {
        if (2..=6).contains(&configured_cells) {
            configured_cells
        } else if (2..=6).contains(&self.battery_cells_detected) {
            self.battery_cells_detected
        } else if self.battery_voltage_v >= 6.0 && self.battery_voltage_v <= 26.5 {
            (self.battery_voltage_v / 4.35).ceil().clamp(2.0, 6.0) as u8
        } else {
            0
        }
    }

    pub fn cell_voltage_v(&self, configured_cells: u8) -> Option<f32> {
        let cells = self.effective_cells(configured_cells);
        if cells >= 2 && self.battery_voltage_v > 0.5 {
            Some(self.battery_voltage_v / cells as f32)
        } else {
            None
        }
    }

    pub fn is_battery_critical(&self, configured_cells: u8, crit_cell_v: f32) -> bool {
        self.is_live()
            && self
                .cell_voltage_v(configured_cells)
                .is_some_and(|cv| cv < crit_cell_v)
    }

    pub fn is_link_critical(&self) -> bool {
        self.is_live() && self.link_quality_pct < 50
    }

    /// Calcule la rugosité du terrain (0..255) à partir de la dérivée Pitch/Roll,
    /// alignée sur l'algorithme du firmware RP2350 (seuil mort 0.006 rad ≈ 0.35°, saturation 0.045 rad).
    pub fn update_attitude_roughness(&mut self, pitch_rad: f32, roll_rad: f32) {
        const DEADBAND_RAD: f32 = 0.006;
        const SATURATION_RAD: f32 = 0.045;

        let now = Instant::now();
        if let (Some(prev_p), Some(prev_r)) = (self.prev_pitch_rad, self.prev_roll_rad) {
            let delta = (pitch_rad - prev_p).abs() + (roll_rad - prev_r).abs();
            let instant = if delta <= DEADBAND_RAD {
                0u8
            } else {
                let norm = ((delta - DEADBAND_RAD) / (SATURATION_RAD - DEADBAND_RAD)).clamp(0.0, 1.0);
                (norm * 255.0).round() as u8
            };
            // Attaque instantanée sur choc, décroissance douce entre trames
            self.terrain_roughness = if instant >= self.terrain_roughness {
                instant
            } else {
                ((self.terrain_roughness as u16 * 3 + instant as u16) / 4) as u8
            };
        } else {
            self.terrain_roughness = 0;
        }
        self.prev_pitch_rad = Some(pitch_rad);
        self.prev_roll_rad = Some(roll_rad);
        self.last_attitude_update = Some(now);
    }

    /// Retourne la rugosité terrain active avec décroissance linéaire entre 200 ms et 500 ms sans nouvelle attitude.
    pub fn effective_terrain_roughness(&self) -> u8 {
        if self.terrain_roughness == 0 {
            return 0;
        }
        let Some(last) = self.last_attitude_update else {
            return 0;
        };
        let elapsed_ms = Instant::now().saturating_duration_since(last).as_millis() as u64;
        if elapsed_ms <= 200 {
            self.terrain_roughness
        } else if elapsed_ms >= 500 {
            0
        } else {
            ((self.terrain_roughness as u64 * (500 - elapsed_ms)) / 300) as u8
        }
    }
}

/// Récepteur UDP non-bloquant décodant les trames MAVLink v1/v2 (OpenIPC) et CRSF (ELRS)
pub struct TelemetryReceiver {
    state: Arc<Mutex<TelemetryState>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl TelemetryReceiver {
    #[allow(dead_code)]
    pub fn start(bind_ip: &str, port: u16) -> Result<Self> {
        Self::start_with_state(
            bind_ip,
            port,
            Arc::new(Mutex::new(TelemetryState::default())),
            Vec::new(),
        )
    }

    pub fn start_with_state(
        bind_ip: &str,
        port: u16,
        state: Arc<Mutex<TelemetryState>>,
        allowed_peers: Vec<std::net::IpAddr>,
    ) -> Result<Self> {
        let addr = format!("{}:{}", bind_ip, port);
        let socket = UdpSocket::bind(&addr).map_err(|e| {
            log::error!(
                "[Télémétrie OSD] Impossible d'écouter sur UDP {} (port déjà utilisé ou IP invalide) : {}",
                addr,
                e
            );
            e
        })?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        log::info!(
            "[Télémétrie OSD] Récepteur MAVLink / CRSF en écoute sur UDP {} (pairs autorisés: {:?})",
            addr,
            allowed_peers
        );

        let state_clone = Arc::clone(&state);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let worker = thread::Builder::new()
            .name("telemetry-udp-rx".into())
            .spawn(move || {
                let mut buf = [0u8; 1024];
                let mut last_reject_log: Option<Instant> = None;
                while !stop_clone.load(Ordering::Acquire) {
                    if let Ok((len, src)) = socket.recv_from(&mut buf) {
                        if !src.ip().is_loopback()
                            && !allowed_peers.is_empty()
                            && !allowed_peers.contains(&src.ip())
                        {
                            if last_reject_log
                                .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
                            {
                                log::warn!(
                                    "[Télémétrie OSD] Paquet UDP rejeté depuis IP non autorisée : {}",
                                    src
                                );
                                last_reject_log = Some(Instant::now());
                            }
                            continue;
                        }
                        Self::parse_datagram(&buf[..len], &state_clone);
                    }
                }
                log::info!("[Télémétrie OSD] Thread d'écoute UDP arrêté.");
            })?;

        Ok(Self {
            state,
            stop_flag,
            worker: Some(worker),
        })
    }

    pub fn state(&self) -> Arc<Mutex<TelemetryState>> {
        Arc::clone(&self.state)
    }

    fn mavlink_crc_extra(msg_id: u32) -> Option<u8> {
        match msg_id {
            0 => Some(50),
            1 => Some(124),
            30 => Some(39),
            74 => Some(20),
            109 => Some(185),
            _ => None,
        }
    }

    pub fn parse_datagram(data: &[u8], state: &Arc<Mutex<TelemetryState>>) {
        let mut i = 0;
        while i < data.len() {
            match data[i] {
                0xFE if i + 8 <= data.len() => {
                    let payload_len = data[i + 1] as usize;
                    let total_len = 6 + payload_len + 2;
                    if i + total_len <= data.len() {
                        let msg_id = data[i + 5] as u32;
                        if let Some(extra) = Self::mavlink_crc_extra(msg_id) {
                            let crc_calc = crate::nomad_elrs::NomadHeadTracker::mavlink_crc16(
                                &data[i + 1..i + 6 + payload_len],
                                extra,
                            );
                            let crc_pkt = u16::from_le_bytes([
                                data[i + 6 + payload_len],
                                data[i + 7 + payload_len],
                            ]);
                            if crc_calc == crc_pkt {
                                let payload = &data[i + 6..i + 6 + payload_len];
                                Self::handle_mavlink_payload(msg_id, payload, state);
                                i += total_len;
                                continue;
                            }
                        } else if i + total_len == data.len()
                            || matches!(data[i + total_len], 0xFE | 0xFD | 0xC8 | 0xEA | 0xEE)
                        {
                            // Sauter la trame MAVLink v1 non gérée sans scanner son payload pour des faux positifs CRSF
                            i += total_len;
                            continue;
                        }
                    }
                }
                0xFD if i + 12 <= data.len() => {
                    let payload_len = data[i + 1] as usize;
                    let incompat_flags = data[i + 2];
                    let sig_len = if (incompat_flags & 0x01) != 0 { 13 } else { 0 };
                    let total_len = 10 + payload_len + 2 + sig_len;
                    if i + total_len <= data.len() {
                        let msg_id = (data[i + 7] as u32)
                            | ((data[i + 8] as u32) << 8)
                            | ((data[i + 9] as u32) << 16);
                        if let Some(extra) = Self::mavlink_crc_extra(msg_id) {
                            let crc_calc = crate::nomad_elrs::NomadHeadTracker::mavlink_crc16(
                                &data[i + 1..i + 10 + payload_len],
                                extra,
                            );
                            let crc_pkt = u16::from_le_bytes([
                                data[i + 10 + payload_len],
                                data[i + 11 + payload_len],
                            ]);
                            if crc_calc == crc_pkt {
                                let payload = &data[i + 10..i + 10 + payload_len];
                                Self::handle_mavlink_payload(msg_id, payload, state);
                                i += total_len;
                                continue;
                            }
                        } else if i + total_len == data.len()
                            || matches!(data[i + total_len], 0xFE | 0xFD | 0xC8 | 0xEA | 0xEE)
                        {
                            // Sauter la trame MAVLink v2 non gérée sans scanner son payload pour des faux positifs CRSF
                            i += total_len;
                            continue;
                        }
                    }
                }
                0xC8 | 0xEA | 0xEE if i + 4 <= data.len() => {
                    let frame_len = data[i + 1] as usize;
                    if (2..=62).contains(&frame_len) && i + 2 + frame_len <= data.len() {
                        let crc_idx = i + 2 + frame_len - 1;
                        let expected_crc = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(
                            &data[i + 2..crc_idx],
                        );
                        if data[crc_idx] == expected_crc {
                            let frame_type = data[i + 2];
                            let payload = &data[i + 3..crc_idx];
                            Self::handle_crsf_payload(frame_type, payload, state);
                            i += 2 + frame_len;
                            continue;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn handle_mavlink_payload(msg_id: u32, payload: &[u8], state: &Arc<Mutex<TelemetryState>>) {
        // MAVLink v2 tronque les octets nuls de fin : zero-padding dans un buffer fixe avant décodage.
        let mut padded = [0u8; 255];
        let copy_len = payload.len().min(padded.len());
        padded[..copy_len].copy_from_slice(&payload[..copy_len]);

        let mut st = state.lock();
        st.packets_received = st.packets_received.wrapping_add(1);
        st.last_update = Some(Instant::now());

        match msg_id {
            1 => {
                let voltage_mv = u16::from_le_bytes([padded[14], padded[15]]);
                let current_ca = i16::from_le_bytes([padded[16], padded[17]]);
                let remaining = padded[30] as i8;
                if voltage_mv != u16::MAX {
                    st.update_battery_voltage(voltage_mv as f32 / 1000.0);
                }
                if current_ca != -1 {
                    st.battery_current_a = current_ca as f32 / 100.0;
                }
                st.battery_remaining_pct = remaining;
            }
            30 => {
                let roll = f32::from_le_bytes([padded[4], padded[5], padded[6], padded[7]]);
                let pitch = f32::from_le_bytes([padded[8], padded[9], padded[10], padded[11]]);
                let yaw_rad = f32::from_le_bytes([padded[12], padded[13], padded[14], padded[15]]);
                if roll.is_finite() && pitch.is_finite() {
                    let safe_roll = roll.clamp(-std::f32::consts::PI, std::f32::consts::PI);
                    let safe_pitch = pitch.clamp(-std::f32::consts::PI, std::f32::consts::PI);
                    st.drone_roll_rad = safe_roll;
                    st.drone_pitch_rad = safe_pitch;
                    st.update_attitude_roughness(safe_pitch, safe_roll);
                }
                if yaw_rad.is_finite() {
                    st.drone_heading_deg = yaw_rad.to_degrees().rem_euclid(360.0);
                }
            }
            74 => {
                let gs = f32::from_le_bytes([padded[4], padded[5], padded[6], padded[7]]);
                let alt = f32::from_le_bytes([padded[8], padded[9], padded[10], padded[11]]);
                let climb = f32::from_le_bytes([padded[12], padded[13], padded[14], padded[15]]);
                let heading = i16::from_le_bytes([padded[16], padded[17]]);
                st.throttle_pct = u16::from_le_bytes([padded[18], padded[19]]);
                if gs.is_finite() {
                    st.groundspeed_ms = gs;
                }
                if alt.is_finite() {
                    st.altitude_m = alt;
                }
                if climb.is_finite() {
                    st.climb_ms = climb;
                }
                if (0..=360).contains(&heading) {
                    st.drone_heading_deg = heading as f32;
                }
            }
            109 => {
                // MAVLink RADIO_STATUS: 255 = valeur inconnue
                let rssi = padded[4];
                if rssi != u8::MAX {
                    st.link_quality_pct = rssi.min(100);
                }
                let remrssi = padded[5];
                if remrssi != u8::MAX {
                    // Échelle SiK/MAVLink standard (0..254 -> approx dBm) ou magnitude négative
                    st.rssi_dbm = if remrssi == 0 {
                        -127
                    } else {
                        -((remrssi / 2).min(127) as i8)
                    };
                }
            }
            _ => {}
        }
    }

    fn handle_crsf_payload(frame_type: u8, payload: &[u8], state: &Arc<Mutex<TelemetryState>>) {
        let mut st = state.lock();
        st.packets_received = st.packets_received.wrapping_add(1);
        st.last_update = Some(Instant::now());

        match frame_type {
            0x02 if payload.len() >= 15 => {
                // CRSF GPS : lat/lon (i32 * 1e-7), groundspeed (u16 * 0.1 km/h), heading (u16 * 0.01 deg),
                // altitude (u16 - 1000 m), satellites (u8)
                let lat_raw = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let lon_raw = i32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let gs_10kmh = u16::from_be_bytes([payload[8], payload[9]]);
                let hdg_100 = u16::from_be_bytes([payload[10], payload[11]]);
                let alt_off = u16::from_be_bytes([payload[12], payload[13]]);
                let sats = payload[14];

                st.gps_lat_deg = lat_raw as f64 / 1e7;
                st.gps_lon_deg = lon_raw as f64 / 1e7;
                st.gps_sats = sats;
                st.gps_alt_m = alt_off as f32 - 1000.0;
                st.gps_fix_valid = sats >= 4 && (lat_raw != 0 || lon_raw != 0);
                st.groundspeed_ms = (gs_10kmh as f32 * 0.1) / 3.6;
                st.altitude_m = st.gps_alt_m;
                if hdg_100 <= 36000 {
                    st.drone_heading_deg = hdg_100 as f32 / 100.0;
                }
            }
            0x08 if payload.len() >= 8 => {
                let mv_div_100 = u16::from_be_bytes([payload[0], payload[1]]);
                let ma_div_100 = u16::from_be_bytes([payload[2], payload[3]]);
                st.update_battery_voltage(mv_div_100 as f32 / 10.0);
                st.battery_current_a = ma_div_100 as f32 / 10.0;
                st.battery_remaining_pct = payload[7] as i8;
            }
            0x14 if payload.len() >= 10 => {
                // CRSF LINK_STATISTICS : payload[0]=RSSI1 (u8 magnitude), payload[1]=RSSI2,
                // payload[2]=LQ (0..100), payload[4]=active_antenna (0 ou 1).
                // Évite le panic overflow `i8::MIN.abs()` lorsque RSSI == 128 dBm (0x80).
                let active_ant = payload[4];
                let raw_rssi = if active_ant == 1 && payload[1] > 0 {
                    payload[1]
                } else {
                    payload[0]
                };
                st.rssi_dbm = -(raw_rssi.min(127) as i8);
                st.link_quality_pct = payload[2].min(100);
            }
            0x1E if payload.len() >= 6 => {
                let pitch_10000 = i16::from_be_bytes([payload[0], payload[1]]);
                let roll_10000 = i16::from_be_bytes([payload[2], payload[3]]);
                let yaw_10000 = i16::from_be_bytes([payload[4], payload[5]]);
                st.drone_pitch_rad = pitch_10000 as f32 / 10000.0;
                st.drone_roll_rad = roll_10000 as f32 / 10000.0;
                st.drone_heading_deg = (yaw_10000 as f32 / 10000.0).to_degrees().rem_euclid(360.0);
                let pitch = st.drone_pitch_rad;
                let roll = st.drone_roll_rad;
                st.update_attitude_roughness(pitch, roll);
            }
            0x21 if !payload.is_empty() => {
                // CRSF FLIGHT_MODE : chaîne ASCII terminée par '\0'
                let end = payload.iter().position(|&b| b == 0).unwrap_or(payload.len());
                if let Ok(mode_str) = std::str::from_utf8(&payload[..end]) {
                    let trimmed = mode_str.trim();
                    if !trimmed.is_empty() && trimmed.len() <= 24 {
                        st.flight_mode = trimmed.to_string();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Drop for TelemetryReceiver {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Pages du Menu Minimaliste VR intégré à l'OSD OpenXR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VrMenuPage {
    #[default]
    Main,
    Advanced,
}

impl VrMenuPage {
    pub const fn item_count(self) -> usize {
        match self {
            Self::Main => VR_MENU_MAIN_COUNT,
            Self::Advanced => VR_MENU_ADV_COUNT,
        }
    }
}

/// Nombre d'entrées dans le menu principal minimaliste VR (actions essentielles).
pub const VR_MENU_MAIN_COUNT: usize = 8;
/// Nombre d'entrées dans le sous-menu Avancé VR.
pub const VR_MENU_ADV_COUNT: usize = 7;

/// Données d'affichage zéro-allocation (`Copy`) pour le Menu Minimaliste VR dans le casque.
#[derive(Debug, Clone, Copy)]
pub struct VrMenuRenderData {
    pub page: VrMenuPage,
    pub selected_idx: usize,
    pub control_source: ControlSource,
    pub head_tracking_on: bool,
    pub telemetry_osd_on: bool,
    pub projection_label: &'static str,
    pub screen_distance_m: f32,
    pub lens_k1: f32,
    pub camera_fov_deg: f32,
    pub dvr_recording: bool,
    pub gear_3_max: u16,
    pub vibration_pct: u8,
    pub wifi_channel: u16,
    pub quit_confirm_pending: bool,
    pub feedback_msg: Option<(&'static str, bool)>,
}

/// Options d'affichage avancées pour le moteur OSD (cellules LiPo, stats vidéo, GPS/Mode).
#[derive(Debug, Clone, Copy)]
pub struct OsdExtraOptions {
    pub battery_cells: u8,
    pub battery_warn_cell_v: f32,
    pub battery_crit_cell_v: f32,
    pub show_video_stats: bool,
    pub show_gps: bool,
    pub video_fps: f32,
    pub video_jitter_ms: f32,
    pub video_dropped: u64,
}

impl Default for OsdExtraOptions {
    fn default() -> Self {
        Self {
            battery_cells: 0,
            battery_warn_cell_v: 3.5,
            battery_crit_cell_v: 3.3,
            show_video_stats: true,
            show_gps: true,
            video_fps: 0.0,
            video_jitter_ms: 0.0,
            video_dropped: 0,
        }
    }
}

/// Moteur d'incrustation graphique OSD (HUD vectoriel + police bitmap 5x7 avec contour)
pub struct OsdOverlay;

impl OsdOverlay {
    fn draw_heading_ribbon(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        heading_deg: f32,
        y: i32,
        scale: u32,
    ) {
        let cx = width as i32 / 2;
        let norm_hdg = if heading_deg.is_finite() {
            heading_deg.rem_euclid(360.0)
        } else {
            0.0
        };
        let card_label = match norm_hdg.round() as i32 {
            338..=360 | 0..=22 => "N",
            23..=67 => "NE",
            68..=112 => "E",
            113..=157 => "SE",
            158..=202 => "S",
            203..=247 => "SW",
            248..=292 => "W",
            293..=337 => "NW",
            _ => "N",
        };
        let mut hdg_buf = StackStr::<32>::new();
        let _ = write!(hdg_buf, "{:03}° {}", norm_hdg.round() as i32, card_label);
        let char_count = hdg_buf.as_str().chars().count() as i32;
        let hx = cx - ((char_count * 6 * scale as i32) / 2);
        Self::draw_text(rgba, width, height, hx, y, hdg_buf.as_str(), scale, [210, 230, 255, 240]);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        telem: &TelemetryState,
        g29: &G29State,
        head_pan_deg: f32,
        head_tilt_deg: f32,
        head_roll_deg: f32,
        max_pan_deg: f32,
        max_tilt_deg: f32,
        projection_label: &str,
        dvr_recording: bool,
        dvr_elapsed_secs: u64,
        extra: &OsdExtraOptions,
    ) {
        let scale = (height / 360).max(2);

        // Indicateur d'enregistrement DVR en direct
        if dvr_recording {
            let mins = dvr_elapsed_secs / 60;
            let secs = dvr_elapsed_secs % 60;
            let mut rec_buf = StackStr::<32>::new();
            let _ = write!(rec_buf, "* REC {:02}:{:02}", mins, secs);
            Self::draw_text(rgba, width, height, 32, 12, rec_buf.as_str(), scale, [255, 45, 45, 255]);
        }

        // État de la connexion télémétrie (Attente / Perte) OU Ruban de Cap en haut-centre (sans superposition)
        let top_center_y = 10;
        let top_center_bottom = top_center_y + (7 * scale as i32);
        if telem.packets_received == 0 {
            let wait_text = "WAIT TELEM";
            let wx = (width as i32 / 2) - ((wait_text.chars().count() as i32 * 6 * scale as i32) / 2);
            Self::draw_text(
                rgba,
                width,
                height,
                wx,
                top_center_y,
                wait_text,
                scale,
                [255, 210, 50, 255],
            );
        } else if !telem.is_live() {
            let lost_text = "! TELEM LOST !";
            let lx = (width as i32 / 2) - ((lost_text.chars().count() as i32 * 6 * scale as i32) / 2);
            Self::draw_text(
                rgba,
                width,
                height,
                lx,
                top_center_y,
                lost_text,
                scale,
                [255, 60, 60, 255],
            );
        } else {
            Self::draw_heading_ribbon(
                rgba,
                width,
                height,
                telem.drone_heading_deg,
                top_center_y,
                scale,
            );
        }

        let cell_v_opt = telem.cell_voltage_v(extra.battery_cells);
        let eff_cells = telem.effective_cells(extra.battery_cells);
        let bat_color = if let Some(cv) = cell_v_opt {
            if cv < extra.battery_crit_cell_v {
                [255, 65, 65, 255]
            } else if cv < extra.battery_warn_cell_v {
                [255, 200, 45, 255]
            } else {
                [90, 255, 130, 255]
            }
        } else {
            [170, 190, 210, 255]
        };

        let mut bat_buf = StackStr::<64>::new();
        if let Some(cv) = cell_v_opt {
            if telem.battery_remaining_pct >= 0 {
                let _ = write!(
                    bat_buf,
                    "BAT {:4.1}V ({}S {:3.2}V/C) {:4.1}A {:3}%",
                    telem.battery_voltage_v,
                    eff_cells,
                    cv,
                    telem.battery_current_a,
                    telem.battery_remaining_pct
                );
            } else {
                let _ = write!(
                    bat_buf,
                    "BAT {:4.1}V ({}S {:3.2}V/C) {:4.1}A",
                    telem.battery_voltage_v, eff_cells, cv, telem.battery_current_a
                );
            }
        } else if telem.battery_remaining_pct >= 0 {
            let _ = write!(
                bat_buf,
                "BAT {:4.1}V  {:4.1}A  {:3}%",
                telem.battery_voltage_v, telem.battery_current_a, telem.battery_remaining_pct
            );
        } else {
            let _ = write!(
                bat_buf,
                "BAT {:4.1}V  {:4.1}A",
                telem.battery_voltage_v, telem.battery_current_a
            );
        }
        Self::draw_text(rgba, width, height, 32, 28, bat_buf.as_str(), scale, bat_color);

        // Ligne GPS / Mode de vol CRSF (si activée et disponible)
        if extra.show_gps && (!telem.flight_mode.is_empty() || telem.gps_sats > 0) {
            let mut gps_buf = StackStr::<64>::new();
            if !telem.flight_mode.is_empty() && telem.gps_sats > 0 {
                let _ = write!(gps_buf, "MODE {}  SAT {}", telem.flight_mode, telem.gps_sats);
            } else if !telem.flight_mode.is_empty() {
                let _ = write!(gps_buf, "MODE {}", telem.flight_mode);
            } else {
                let _ = write!(gps_buf, "GPS SAT {}", telem.gps_sats);
            }
            let gps_y = 28 + (9 * scale as i32);
            Self::draw_text(rgba, width, height, 32, gps_y, gps_buf.as_str(), scale, [190, 225, 255, 245]);
        }

        let lq_color = if !telem.is_live() || telem.link_quality_pct < 50 {
            [255, 65, 65, 255]
        } else if telem.link_quality_pct < 70 {
            [255, 180, 40, 255]
        } else {
            [100, 225, 255, 255]
        };
        let mut link_buf = StackStr::<48>::new();
        let _ = write!(link_buf, "LQ {:3}%  RSSI {:3}DBM", telem.link_quality_pct, telem.rssi_dbm);
        let right_x = width.saturating_sub((link_buf.as_str().chars().count() as u32) * 6 * scale + 32) as i32;
        Self::draw_text(rgba, width, height, right_x, 28, link_buf.as_str(), scale, lq_color);

        // Ligne compacte de métriques lien vidéo (FPS / Jitter / Drops)
        if extra.show_video_stats && extra.video_fps > 0.5 {
            let mut vid_buf = StackStr::<48>::new();
            let _ = write!(
                vid_buf,
                "VID {:2.0}FPS  JIT {:3.1}MS  DRP {}",
                extra.video_fps, extra.video_jitter_ms, extra.video_dropped
            );
            let vx = width.saturating_sub((vid_buf.as_str().chars().count() as u32) * 6 * scale + 32) as i32;
            let vy = 28 + (9 * scale as i32);
            let vid_col = if extra.video_jitter_ms > 8.0 {
                [255, 190, 60, 245]
            } else {
                [150, 220, 200, 240]
            };
            Self::draw_text(rgba, width, height, vx, vy, vid_buf.as_str(), scale, vid_col);
        }

        let radar_top = top_center_bottom + 6;
        let radar_bottom = Self::draw_gimbal_radar(
            rgba,
            width,
            height,
            head_pan_deg,
            head_tilt_deg,
            max_pan_deg,
            max_tilt_deg,
            radar_top,
            scale,
        );
        let mut ht_buf = StackStr::<64>::new();
        let _ = write!(
            ht_buf,
            "HT PAN {:+4.0}  TILT {:+4.0}  ROLL {:+4.0}",
            head_pan_deg, head_tilt_deg, head_roll_deg
        );
        let ht_x = (width as i32 / 2) - ((ht_buf.as_str().chars().count() as i32 * 6 * scale as i32) / 2);
        Self::draw_text(
            rgba,
            width,
            height,
            ht_x,
            radar_bottom + 6,
            ht_buf.as_str(),
            scale,
            [230, 240, 255, 255],
        );

        Self::draw_artificial_horizon(
            rgba,
            width,
            height,
            telem.drone_roll_rad,
            telem.drone_pitch_rad,
        );

        let bottom_y = height.saturating_sub(28 + 8 * scale) as i32;
        let spd_kmh = telem.groundspeed_ms * 3.6;
        let mut left_bottom_buf = StackStr::<48>::new();
        let _ = write!(left_bottom_buf, "SPD {:4.1}KM/H   THR {:3}%", spd_kmh, telem.throttle_pct);
        Self::draw_text(
            rgba,
            width,
            height,
            32,
            bottom_y,
            left_bottom_buf.as_str(),
            scale,
            [240, 240, 240, 255],
        );

        let mut right_bottom_buf = StackStr::<64>::new();
        let _ = write!(
            right_bottom_buf,
            "ALT {:5.1}M  VSI {:+4.1}M/S  [{}]",
            telem.altitude_m, telem.climb_ms, projection_label
        );
        let rb_x = width.saturating_sub((right_bottom_buf.as_str().len() as u32) * 6 * scale + 32) as i32;
        Self::draw_text(
            rgba,
            width,
            height,
            rb_x,
            bottom_y,
            right_bottom_buf.as_str(),
            scale,
            [240, 240, 240, 255],
        );

        Self::draw_g29_hud(rgba, width, height, g29, scale, bottom_y);
    }

    /// Mini-barre discrète affichée dans le casque au démarrage ou en l'absence de signal VRX.
    pub fn render_vr_standby_bar(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        has_video_stream: bool,
        control_source: ControlSource,
        dvr_recording: bool,
    ) {
        let scale = (height / 360).max(1);
        let s = scale as i32;
        let char_w = 6 * s;

        let mut bar_buf = StackStr::<64>::new();
        let vrx_lbl = if has_video_stream { "VRX OK" } else { "VRX ATTENTE" };
        let src_lbl = match control_source {
            ControlSource::G29 => "G29",
            ControlSource::SteamController => "STEAM",
        };
        let dvr_lbl = if dvr_recording { " | REC" } else { "" };
        let _ = write!(
            bar_buf,
            "{} | CTRL: {}{} | MENU: OPT/VIEW/MENU",
            vrx_lbl, src_lbl, dvr_lbl
        );

        let text = bar_buf.as_str();
        let text_w = text.chars().count() as i32 * char_w;
        let pad_x = 10 * s;
        let bar_w = (text_w + pad_x * 2).min(width as i32 - 16);
        let bar_h = 15 * s;
        let bx = (width as i32 - bar_w) / 2;
        let by = (height as i32) - bar_h - 14 * s;

        Self::darken_rect(rgba, width, height, bx, by, bar_w, bar_h, [8, 14, 24]);
        Self::draw_rect_outline(
            rgba,
            width,
            height,
            bx,
            by,
            bar_w,
            bar_h,
            if has_video_stream {
                [0, 220, 255, 255]
            } else {
                [255, 180, 40, 255]
            },
        );
        let tx = bx + (bar_w - text_w) / 2;
        Self::draw_text(
            rgba,
            width,
            height,
            tx.max(bx + 4),
            by + 4 * s,
            text,
            scale,
            [225, 240, 255, 255],
        );
    }

    /// Dessine le Menu Minimaliste VR superposé (navigable au Volant G29, Steam Controller et Contrôleurs OpenXR).
    pub fn render_vr_menu(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        menu: &VrMenuRenderData,
    ) {
        let scale = (height / 360).max(1);
        let s = scale as i32;
        let char_w = 6 * s;
        let row_h = 12 * s;
        let item_count = menu.page.item_count();

        let panel_w = (304 * s).min(width as i32 - 16).max(180);
        let header_h = 18 * s;
        let footer_h = 20 * s;
        let panel_h = (header_h + (item_count as i32 * row_h) + footer_h)
            .min(height as i32 - 12);

        let px0 = (width as i32 - panel_w) / 2;
        let py0 = (height as i32 - panel_h) / 2;

        // 1. Fond assombri translucide haute lisibilité (assombrissement 75% + teinte cockpit bleu nuit)
        Self::darken_rect(rgba, width, height, px0, py0, panel_w, panel_h, [6, 10, 18]);

        // Bandeau titre supérieur
        Self::fill_rect(
            rgba,
            width,
            height,
            px0 + 1,
            py0 + 1,
            panel_w - 2,
            header_h - 2,
            [12, 28, 46, 255],
        );

        // Double bordure cyan lumineuse
        Self::draw_rect_outline(
            rgba,
            width,
            height,
            px0,
            py0,
            panel_w,
            panel_h,
            [0, 229, 255, 255],
        );
        Self::draw_rect_outline(
            rgba,
            width,
            height,
            px0 + 2,
            py0 + 2,
            panel_w - 4,
            panel_h - 4,
            [25, 75, 110, 255],
        );

        let title = match menu.page {
            VrMenuPage::Main => "[ STEAMFRAME VR MENU ]",
            VrMenuPage::Advanced => "[ MENU VR : AVANCE ]",
        };
        let title_x = px0 + (panel_w - (title.len() as i32 * char_w)) / 2;
        Self::draw_text(
            rgba,
            width,
            height,
            title_x.max(px0 + 6),
            py0 + 5 * s,
            title,
            scale,
            [0, 235, 255, 255],
        );

        let selected = menu.selected_idx % item_count;

        for idx in 0..item_count {
            let ry = py0 + header_h + (idx as i32 * row_h);
            if ry + row_h > py0 + panel_h - footer_h + 2 {
                break;
            }
            let is_sel = idx == selected;
            if is_sel {
                let is_quit_row = menu.page == VrMenuPage::Main && idx == 7;
                let row_bg = if is_quit_row && menu.quit_confirm_pending {
                    [120, 24, 24, 255]
                } else {
                    [20, 58, 86, 255]
                };
                Self::fill_rect(
                    rgba,
                    width,
                    height,
                    px0 + 4,
                    ry,
                    panel_w - 8,
                    row_h - 1,
                    row_bg,
                );
            }

            let mut label_buf = StackStr::<32>::new();
            let mut val_buf = StackStr::<32>::new();
            let prefix = if is_sel { "> " } else { "  " };

            let val_color = match (menu.page, idx) {
                // --- PAGE PRINCIPALE MINIMALISTE (8 entrées) ---
                (VrMenuPage::Main, 0) => {
                    let _ = write!(label_buf, "{}SOURCE PILOTAGE", prefix);
                    let src_lbl = match menu.control_source {
                        ControlSource::G29 => "< G29 VOLANT >",
                        ControlSource::SteamController => "< STEAM CTRL >",
                    };
                    let _ = write!(val_buf, "{}", src_lbl);
                    [255, 190, 60, 255]
                }
                (VrMenuPage::Main, 1) => {
                    let _ = write!(label_buf, "{}CENTRER VUE HT", prefix);
                    let _ = write!(val_buf, "[ TARE ]");
                    [0, 235, 255, 255]
                }
                (VrMenuPage::Main, 2) => {
                    let _ = write!(label_buf, "{}PROJECTION VR", prefix);
                    let _ = write!(val_buf, "< {} >", menu.projection_label);
                    [100, 225, 255, 255]
                }
                (VrMenuPage::Main, 3) => {
                    let _ = write!(label_buf, "{}DISTANCE ECRAN", prefix);
                    let _ = write!(val_buf, "< {:.1} M >", menu.screen_distance_m);
                    [235, 240, 250, 255]
                }
                (VrMenuPage::Main, 4) => {
                    let _ = write!(label_buf, "{}OSD TELEMETRIE", prefix);
                    let _ = write!(
                        val_buf,
                        "{}",
                        if menu.telemetry_osd_on { "< ON >" } else { "< OFF >" }
                    );
                    if menu.telemetry_osd_on {
                        [90, 255, 130, 255]
                    } else {
                        [160, 175, 195, 255]
                    }
                }
                (VrMenuPage::Main, 5) => {
                    let _ = write!(label_buf, "{}ENREGISTREUR DVR", prefix);
                    let _ = write!(
                        val_buf,
                        "{}",
                        if menu.dvr_recording { "< REC >" } else { "< STOP >" }
                    );
                    if menu.dvr_recording {
                        [255, 70, 70, 255]
                    } else {
                        [180, 190, 205, 255]
                    }
                }
                (VrMenuPage::Main, 6) => {
                    let _ = write!(label_buf, "{}REGLAGES AVANCES", prefix);
                    let _ = write!(val_buf, "[ OUVRIR > ]");
                    [160, 215, 255, 255]
                }
                (VrMenuPage::Main, _) => {
                    let _ = write!(label_buf, "{}QUITTER L'APP", prefix);
                    if menu.quit_confirm_pending {
                        let _ = write!(val_buf, "[ CONFIRMER ! ]");
                        [255, 80, 80, 255]
                    } else {
                        let _ = write!(val_buf, "[ FERMER ]");
                        [255, 130, 120, 255]
                    }
                }
                // --- SOUS-MENU AVANCÉ (7 entrées) ---
                (VrMenuPage::Advanced, 0) => {
                    let _ = write!(label_buf, "{}< RETOUR MENU", prefix);
                    let _ = write!(val_buf, "[ B / RETOUR ]");
                    [0, 235, 255, 255]
                }
                (VrMenuPage::Advanced, 1) => {
                    let _ = write!(label_buf, "{}SUIVI TETE (HT)", prefix);
                    let _ = write!(
                        val_buf,
                        "{}",
                        if menu.head_tracking_on { "< ON >" } else { "< OFF >" }
                    );
                    if menu.head_tracking_on {
                        [90, 255, 130, 255]
                    } else {
                        [160, 175, 195, 255]
                    }
                }
                (VrMenuPage::Advanced, 2) => {
                    let _ = write!(label_buf, "{}CORRECTION K1", prefix);
                    let _ = write!(val_buf, "< {:+.2} >", menu.lens_k1);
                    [235, 240, 250, 255]
                }
                (VrMenuPage::Advanced, 3) => {
                    let _ = write!(label_buf, "{}FOV CAMERA", prefix);
                    let _ = write!(val_buf, "< {:.0}° >", menu.camera_fov_deg);
                    [235, 240, 250, 255]
                }
                (VrMenuPage::Advanced, 4) => {
                    let _ = write!(label_buf, "{}PLAFOND 3E VIT.", prefix);
                    let _ = write!(val_buf, "< {} >", menu.gear_3_max);
                    [255, 190, 60, 255]
                }
                (VrMenuPage::Advanced, 5) => {
                    let _ = write!(label_buf, "{}VIBRATIONS SC", prefix);
                    let _ = write!(val_buf, "< {}% >", menu.vibration_pct);
                    [100, 225, 255, 255]
                }
                (VrMenuPage::Advanced, _) => {
                    let _ = write!(label_buf, "{}CANAL RADXA 5.8G", prefix);
                    let _ = write!(val_buf, "< CH {} >", menu.wifi_channel);
                    [255, 190, 60, 255]
                }
            };

            let lbl_color = if is_sel {
                [255, 255, 255, 255]
            } else {
                [195, 210, 228, 255]
            };
            let text_y = ry + 3 * s;
            Self::draw_text(
                rgba,
                width,
                height,
                px0 + 8 * s,
                text_y,
                label_buf.as_str(),
                scale,
                lbl_color,
            );

            let vx = (px0 + panel_w - 8 * s) - (val_buf.as_str().chars().count() as i32 * char_w);
            Self::draw_text(
                rgba,
                width,
                height,
                vx.max(px0 + panel_w / 2),
                text_y,
                val_buf.as_str(),
                scale,
                val_color,
            );
        }

        // Pied du menu : message de retour (erreur d'armement / confirmation) ou aide touches
        let footer_y = py0 + panel_h - footer_h + 6 * s;
        if let Some((msg, is_err)) = menu.feedback_msg {
            let color = if is_err {
                [255, 75, 75, 255]
            } else {
                [90, 255, 130, 255]
            };
            let fx = px0 + (panel_w - (msg.chars().count() as i32 * char_w)) / 2;
            Self::draw_text(
                rgba,
                width,
                height,
                fx.max(px0 + 6),
                footer_y,
                msg,
                scale,
                color,
            );
        } else {
            let help = match menu.page {
                VrMenuPage::Main => "STICK/DPAD:CHOIX  A/G/D:REGLER  B:FERMER",
                VrMenuPage::Advanced => "G/D:CHANGER  A:APPLIQUER  B:RETOUR MENU",
            };
            let hx = px0 + (panel_w - (help.len() as i32 * char_w)) / 2;
            Self::draw_text(
                rgba,
                width,
                height,
                hx.max(px0 + 6),
                footer_y,
                help,
                scale,
                [150, 180, 210, 255],
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn darken_rect(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        tint: [u8; 3],
    ) {
        let x0 = x.clamp(0, width as i32) as u32;
        let y0 = y.clamp(0, height as i32) as u32;
        let x1 = (x + w).clamp(0, width as i32) as u32;
        let y1 = (y + h).clamp(0, height as i32) as u32;
        for row in y0..y1 {
            let row_start = (row * width + x0) as usize * 4;
            let row_end = (row * width + x1) as usize * 4;
            if row_end <= rgba.len() {
                for px in rgba[row_start..row_end].as_chunks_mut::<4>().0 {
                    if px[3] == 0 {
                        // Sur couche OpenXR transparente dédiée : fond verre fumé semi-transparent
                        px[0] = tint[0];
                        px[1] = tint[1];
                        px[2] = tint[2];
                        px[3] = 215;
                    } else {
                        px[0] = (px[0] >> 2).saturating_add(tint[0]);
                        px[1] = (px[1] >> 2).saturating_add(tint[1]);
                        px[2] = (px[2] >> 2).saturating_add(tint[2]);
                        px[3] = 255;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_rect(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: [u8; 4],
    ) {
        let x0 = x.clamp(0, width as i32) as u32;
        let y0 = y.clamp(0, height as i32) as u32;
        let x1 = (x + w).clamp(0, width as i32) as u32;
        let y1 = (y + h).clamp(0, height as i32) as u32;
        for row in y0..y1 {
            let row_start = (row * width + x0) as usize * 4;
            let row_end = (row * width + x1) as usize * 4;
            if row_end <= rgba.len() {
                for px in rgba[row_start..row_end].as_chunks_mut::<4>().0 {
                    px.copy_from_slice(&color);
                }
            }
        }
    }

    fn draw_g29_hud(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        g29: &G29State,
        scale: u32,
        bottom_y: i32,
    ) {
        if let Some(toast) = g29.active_toast() {
            let mut toast_buf = StackStr::<32>::new();
            let _ = write!(toast_buf, "[ {} ]", toast);
            let tx = (width as i32 / 2) - ((toast_buf.as_str().len() as i32 * 6 * scale as i32) / 2);
            let ty = 48 + 46 * scale as i32 / 2;
            Self::draw_text(rgba, width, height, tx, ty, toast_buf.as_str(), scale, [255, 230, 80, 255]);
        }

        if g29.packets_received == 0 && !g29.connected {
            return;
        }

        let gear_y = bottom_y - (12 * scale as i32);
        let gear_color = match g29.gear {
            -1 => [255, 70, 70, 255],   // R : Rouge
            0 => [255, 165, 40, 255],   // N : Orange
            1 => [80, 240, 255, 255],   // 1 : Cyan
            2 => [90, 255, 120, 255],   // 2 : Vert
            3 => [200, 110, 255, 255],  // 3 : Violet
            _ => [220, 220, 220, 255],
        };

        let mut gear_buf = StackStr::<12>::new();
        let _ = write!(gear_buf, "[{}]", g29.gear_label());
        Self::draw_text(rgba, width, height, 32, gear_y, gear_buf.as_str(), scale, gear_color);

        let is_steam = g29.remote_source == ControlSource::SteamController;
        let (arm_lbl, arm_color) = if !g29.is_live() || g29.failsafe {
            (
                if is_steam { "SC FAIL" } else { "G29 FAIL" },
                [255, 65, 65, 255],
            )
        } else if g29.armed {
            (
                if is_steam { "SC ARMED" } else { "ARMED" },
                [90, 255, 120, 255],
            )
        } else {
            (
                if is_steam { "SC SAFE" } else { "SAFE" },
                [255, 180, 50, 255],
            )
        };
        let arm_x = 32 + (4 * 6 * scale as i32);
        Self::draw_text(rgba, width, height, arm_x, gear_y, arm_lbl, scale, arm_color);

        let mut pedal_buf = StackStr::<32>::new();
        let _ = write!(pedal_buf, "GAZ {:3}%  FRN {:3}%", g29.throttle_pct, g29.brake_pct);
        let pedal_x = arm_x + ((arm_lbl.len() as i32 + 2) * 6 * scale as i32);
        Self::draw_text(rgba, width, height, pedal_x, gear_y, pedal_buf.as_str(), scale, [230, 235, 245, 255]);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_gimbal_radar(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        pan_deg: f32,
        tilt_deg: f32,
        max_pan: f32,
        max_tilt: f32,
        top_y: i32,
        scale: u32,
    ) -> i32 {
        let box_w = (44 * scale) as i32;
        let box_h = (24 * scale) as i32;
        let cx = width as i32 / 2;
        let cy = top_y + box_h / 2;

        Self::draw_rect_outline(
            rgba,
            width,
            height,
            cx - box_w / 2,
            cy - box_h / 2,
            box_w,
            box_h,
            [160, 190, 220, 220],
        );

        Self::draw_line(
            rgba,
            width,
            height,
            cx - 4,
            cy,
            cx + 4,
            cy,
            [100, 120, 140, 200],
        );
        Self::draw_line(
            rgba,
            width,
            height,
            cx,
            cy - 4,
            cx,
            cy + 4,
            [100, 120, 140, 200],
        );

        let norm_x = (pan_deg / max_pan.max(1.0)).clamp(-1.0, 1.0);
        let norm_y = (-tilt_deg / max_tilt.max(1.0)).clamp(-1.0, 1.0);
        let dot_x = cx + (norm_x * (box_w as f32 * 0.44)) as i32;
        let dot_y = cy + (norm_y * (box_h as f32 * 0.42)) as i32;

        let r = (2 * scale as i32).max(3);
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    Self::put_pixel(rgba, width, height, dot_x + dx, dot_y + dy, [0, 255, 180, 255]);
                }
            }
        }
        top_y + box_h
    }

    fn draw_artificial_horizon(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        roll_rad: f32,
        pitch_rad: f32,
    ) {
        if !roll_rad.is_finite() || !pitch_rad.is_finite() {
            return;
        }
        let cx = width as i32 / 2;
        let cy = height as i32 / 2;
        let max_offset = height as i32;
        let pitch_offset = ((pitch_rad.to_degrees() * (height as f32 / 70.0)) as i32)
            .clamp(-max_offset, max_offset);

        let cos_r = (-roll_rad).cos();
        let sin_r = (-roll_rad).sin();
        let half_span = (width as f32 * 0.14) as i32;
        let gap = (width as f32 * 0.03) as i32;

        for &(r0, r1) in &[(-half_span, -gap), (gap, half_span)] {
            let x0 = cx + (r0 as f32 * cos_r) as i32;
            let y0 = cy + pitch_offset + (r0 as f32 * sin_r) as i32;
            let x1 = cx + (r1 as f32 * cos_r) as i32;
            let y1 = cy + pitch_offset + (r1 as f32 * sin_r) as i32;
            Self::draw_line(rgba, width, height, x0, y0, x1, y1, [0, 255, 160, 220]);
            Self::draw_line(rgba, width, height, x0, y0 + 1, x1, y1 + 1, [0, 80, 50, 200]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_rect_outline(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: [u8; 4],
    ) {
        Self::draw_line(rgba, width, height, x, y, x + w, y, color);
        Self::draw_line(rgba, width, height, x, y + h, x + w, y + h, color);
        Self::draw_line(rgba, width, height, x, y, x, y + h, color);
        Self::draw_line(rgba, width, height, x + w, y, x + w, y + h, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_line(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        mut x0: i32,
        mut y0: i32,
        x1: i32,
        y1: i32,
        color: [u8; 4],
    ) {
        let w = width as i32;
        let h = height as i32;
        // Rejet rapide hors-cadre (évite toute boucle longue sur coordonnées extrêmes)
        if (x0 < 0 && x1 < 0) || (x0 >= w && x1 >= w) || (y0 < 0 && y1 < 0) || (y0 >= h && y1 >= h)
        {
            return;
        }
        let dx = x1.saturating_sub(x0).saturating_abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -y1.saturating_sub(y0).saturating_abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx.saturating_add(dy);
        let max_steps = (w + h).saturating_mul(2).max(16) as u32;

        for _ in 0..max_steps {
            Self::put_pixel(rgba, width, height, x0, y0, color);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = err.saturating_mul(2);
            if e2 >= dy {
                err = err.saturating_add(dy);
                x0 = x0.saturating_add(sx);
            }
            if e2 <= dx {
                err = err.saturating_add(dx);
                y0 = y0.saturating_add(sy);
            }
        }
    }

    #[inline]
    fn put_pixel(rgba: &mut [u8], width: u32, height: u32, x: i32, y: i32, color: [u8; 4]) {
        if x >= 0 && y >= 0 && (x as u32) < width && (y as u32) < height {
            let idx = ((y as u32 * width + x as u32) * 4) as usize;
            if idx + 3 < rgba.len() {
                rgba[idx] = color[0];
                rgba[idx + 1] = color[1];
                rgba[idx + 2] = color[2];
                rgba[idx + 3] = color[3];
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        rgba: &mut [u8],
        width: u32,
        height: u32,
        x: i32,
        y: i32,
        text: &str,
        scale: u32,
        color: [u8; 4],
    ) {
        let s = scale.max(1) as i32;
        for (i, ch) in text.chars().enumerate() {
            let glyph = Self::glyph_5x7(ch);
            let gx = x + (i as i32) * 6 * s;
            for (row_idx, &row_bits) in glyph.iter().enumerate() {
                for col_idx in 0..5 {
                    if (row_bits & (1 << (4 - col_idx))) != 0 {
                        let px = gx + col_idx * s;
                        let py = y + (row_idx as i32) * s;
                        for sy in 0..s {
                            for sx in 0..s {
                                Self::put_pixel(
                                    rgba,
                                    width,
                                    height,
                                    px + sx + 2,
                                    py + sy + 2,
                                    [0, 0, 0, 220],
                                );
                                Self::put_pixel(rgba, width, height, px + sx, py + sy, color);
                            }
                        }
                    }
                }
            }
        }
    }

    fn glyph_5x7(c: char) -> [u8; 7] {
        match c.to_ascii_uppercase() {
            '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
            '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
            '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
            '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
            '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
            '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
            '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
            '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
            '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
            'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
            'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
            'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
            'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
            'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
            'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
            'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            'J' => [0b00001, 0b00001, 0b00001, 0b00001, 0b10001, 0b10001, 0b01110],
            'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
            'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
            'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
            'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
            'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
            'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
            'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
            'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
            'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
            'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
            'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
            'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
            'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
            'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
            'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
            'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
            '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
            ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
            '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
            '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
            '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
            '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
            '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
            ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
            '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
            ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
            '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
            ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b01000],
            '*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
            '°' => [0b01100, 0b10010, 0b10010, 0b01100, 0b00000, 0b00000, 0b00000],
            '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
            '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
            '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
            '\'' => [0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
            '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],

            _ => [0b00000; 7],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stack_str_utf8_boundary_truncation() {
        let mut s = StackStr::<3>::new();
        let _ = write!(s, "12°");
        assert_eq!(s.as_str(), "12");

        let mut s4 = StackStr::<4>::new();
        let _ = write!(s4, "12°");
        assert_eq!(s4.as_str(), "12°");
    }

    #[test]
    fn test_render_vr_menu_bounds_and_output() {
        let mut rgba = vec![100u8; 1280 * 720 * 4];
        let mut menu = VrMenuRenderData {
            page: VrMenuPage::Main,
            selected_idx: 0,
            control_source: ControlSource::SteamController,
            head_tracking_on: true,
            telemetry_osd_on: true,
            projection_label: "DOME 140",
            screen_distance_m: 1.6,
            lens_k1: -0.14,
            camera_fov_deg: 140.0,
            dvr_recording: false,
            gear_3_max: 1220,
            vibration_pct: 100,
            wifi_channel: 161,
            quit_confirm_pending: false,
            feedback_msg: Some(("TARE HT OK", false)),
        };
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);
        let center_idx = ((720 / 2) * 1280 + (1280 / 2)) * 4;
        assert_ne!(&rgba[center_idx..center_idx + 3], &[100, 100, 100]);

        menu.page = VrMenuPage::Advanced;
        menu.selected_idx = 6;
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);
        OsdOverlay::render_vr_standby_bar(
            &mut rgba,
            1280,
            720,
            false,
            ControlSource::G29,
            false,
        );
    }

    #[test]
    fn test_parse_datagram_crsf_crc_validation() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));

        // Trame CRSF Battery Sensor (0x08) : 16.8V (168 = 0x00A8), 12.5A (125 = 0x007D), remaining = 75%
        let mut frame = [0u8; 12];
        frame[0] = 0xC8;
        frame[1] = 10; // type(1) + payload(8) + crc(1)
        frame[2] = 0x08;
        frame[3..5].copy_from_slice(&168u16.to_be_bytes());
        frame[5..7].copy_from_slice(&125u16.to_be_bytes());
        frame[10] = 75;
        frame[11] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&frame[2..11]);

        // Trame au CRC corrompu : doit être ignorée
        let mut bad_frame = frame;
        bad_frame[11] ^= 0xFF;
        TelemetryReceiver::parse_datagram(&bad_frame, &state);
        assert_eq!(state.lock().packets_received, 0);

        // Trame valide : doit être acceptée et décodée
        TelemetryReceiver::parse_datagram(&frame, &state);
        let st = state.lock();
        assert_eq!(st.packets_received, 1);
        assert!((st.battery_voltage_v - 16.8).abs() < 0.01);
        assert!((st.battery_current_a - 12.5).abs() < 0.01);
        assert_eq!(st.battery_remaining_pct, 75);
    }

    #[test]
    fn test_crsf_attitude_terrain_roughness() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));

        let make_att_frame = |pitch_10000: i16, roll_10000: i16| -> [u8; 10] {
            let mut f = [0u8; 10];
            f[0] = 0xEA;
            f[1] = 8; // type(1) + payload(6) + crc(1)
            f[2] = 0x1E;
            f[3..5].copy_from_slice(&pitch_10000.to_be_bytes());
            f[5..7].copy_from_slice(&roll_10000.to_be_bytes());
            f[7..9].copy_from_slice(&0i16.to_be_bytes());
            f[9] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&f[2..9]);
            f
        };

        // Première trame : initialise la référence -> rugosité 0
        TelemetryReceiver::parse_datagram(&make_att_frame(0, 0), &state);
        assert_eq!(state.lock().effective_terrain_roughness(), 0);

        // Micro-bruit sous le seuil de 60 (0.006 rad) -> filtré à 0
        TelemetryReceiver::parse_datagram(&make_att_frame(20, 20), &state);
        assert_eq!(state.lock().effective_terrain_roughness(), 0);

        // Grosse secousse (> 450 -> saturation à 255)
        TelemetryReceiver::parse_datagram(&make_att_frame(300, 300), &state);
        assert_eq!(state.lock().effective_terrain_roughness(), 255);
    }

    #[test]
    fn test_crsf_link_stats_rssi_128_no_overflow_and_defaults() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));
        {
            let st = state.lock();
            assert!(!st.is_live());
            assert_eq!(st.link_quality_pct, 0);
            assert_eq!(st.rssi_dbm, -127);
        }

        // Trame CRSF LINK_STATISTICS (0x14) avec RSSI1 = 128 (0x80, i8::MIN!) et LQ = 98
        let mut frame = [0u8; 14];
        frame[0] = 0xC8;
        frame[1] = 12; // type(1) + payload(10) + crc(1)
        frame[2] = 0x14;
        frame[3] = 0x80; // 128 dBm
        frame[4] = 95;
        frame[5] = 98; // LQ
        frame[7] = 0; // active antenna = 0
        frame[13] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&frame[2..13]);

        TelemetryReceiver::parse_datagram(&frame, &state);
        let st = state.lock();
        assert!(st.is_live());
        assert_eq!(st.rssi_dbm, -127);
        assert_eq!(st.link_quality_pct, 98);
    }

    #[test]
    fn test_mavlink_v2_zero_truncated_sys_status() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));
        // MAVLink v2 SYS_STATUS (msgid 1) tronqué à 18 octets (battery_remaining = 0 tronqué)
        let mut payload = [0u8; 18];
        payload[14..16].copy_from_slice(&15200u16.to_le_bytes()); // 15.2 V
        payload[16..18].copy_from_slice(&450i16.to_le_bytes()); // 4.5 A

        let mut pkt = vec![
            0xFD,
            payload.len() as u8,
            0, // incompat_flags
            0, // compat_flags
            1, // seq
            1, // sysid
            1, // compid
            1, // msgid = 1 (SYS_STATUS)
            0,
            0,
        ];
        pkt.extend_from_slice(&payload);
        let crc = crate::nomad_elrs::NomadHeadTracker::mavlink_crc16(&pkt[1..], 124);
        pkt.extend_from_slice(&crc.to_le_bytes());

        TelemetryReceiver::parse_datagram(&pkt, &state);
        let st = state.lock();
        assert_eq!(st.packets_received, 1);
        assert!((st.battery_voltage_v - 15.2).abs() < 0.01);
        assert!((st.battery_current_a - 4.5).abs() < 0.01);
        assert_eq!(st.battery_remaining_pct, 0);
        // Auto-détection 4S sur 15.2 V (3.80 V/cell)
        assert_eq!(st.effective_cells(0), 4);
        assert!((st.cell_voltage_v(0).unwrap() - 3.8).abs() < 0.01);
    }

    #[test]
    fn test_crsf_gps_and_flight_mode_and_lipo_autodetect() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));

        // CRSF GPS (0x02) : lat=48.8566, lon=2.3522, speed=36.0 km/h (360), hdg=90.0° (9000), alt=1150 (150m), sats=11
        let mut gps = [0u8; 19];
        gps[0] = 0xC8;
        gps[1] = 17; // type(1) + payload(15) + crc(1)
        gps[2] = 0x02;
        gps[3..7].copy_from_slice(&488_566_000i32.to_be_bytes());
        gps[7..11].copy_from_slice(&23_522_000i32.to_be_bytes());
        gps[11..13].copy_from_slice(&360u16.to_be_bytes());
        gps[13..15].copy_from_slice(&9000u16.to_be_bytes());
        gps[15..17].copy_from_slice(&1150u16.to_be_bytes());
        gps[17] = 11;
        gps[18] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&gps[2..18]);
        TelemetryReceiver::parse_datagram(&gps, &state);

        // CRSF FLIGHT_MODE (0x21) : "ACRO\0"
        let mut fm = [0u8; 9];
        fm[0] = 0xC8;
        fm[1] = 7; // type(1) + payload(5) + crc(1)
        fm[2] = 0x21;
        fm[3..8].copy_from_slice(b"ACRO\0");
        fm[8] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&fm[2..8]);
        TelemetryReceiver::parse_datagram(&fm, &state);

        let mut st = state.lock();
        assert!(st.gps_fix_valid);
        assert_eq!(st.gps_sats, 11);
        assert!((st.gps_lat_deg - 48.8566).abs() < 1e-4);
        assert!((st.groundspeed_ms - 10.0).abs() < 0.05);
        assert!((st.altitude_m - 150.0).abs() < 0.1);
        assert_eq!(st.flight_mode, "ACRO");

        // LiPo 3S critique (9.6 V -> 3.20 V/cell < 3.30)
        st.battery_cells_detected = 0;
        st.update_battery_voltage(12.2);
        assert_eq!(st.effective_cells(0), 3);
        st.update_battery_voltage(9.6);
        assert!(st.is_battery_critical(0, 3.3));
    }
}
