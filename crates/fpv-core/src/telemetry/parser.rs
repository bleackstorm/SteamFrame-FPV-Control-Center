use super::state::TelemetryState;
use anyhow::Result;
use parking_lot::Mutex;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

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
                // MAVLink RADIO_STATUS: 0 ou 255 = valeur inconnue / non renseignée (évite d'écraser le LQ CRSF ELRS par 0 %)
                let rssi = padded[4];
                if rssi > 0 && rssi != u8::MAX {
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
                if st.gps_fix_valid {
                    st.last_valid_gps = Some((st.gps_lat_deg, st.gps_lon_deg, st.gps_alt_m, sats));
                    st.last_valid_gps_at = Some(Instant::now());
                }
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
