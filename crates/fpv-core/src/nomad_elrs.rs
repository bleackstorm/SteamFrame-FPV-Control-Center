use anyhow::{anyhow, Result};
use glam::{EulerRot, Quat};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// Opcode MSPv2 officiel ExpressLRS Backpack pour le Head Tracking (Pan, Tilt, Roll)
pub const MSP_ELRS_BACKPACK_SET_PTR: u16 = 0x0383;

/// Bornes CRSF standard (11 bits : 172 = 988µs, 992 = 1500µs, 1811 = 2012µs)
pub const CRSF_CHANNEL_MIN: u16 = 172;
pub const CRSF_CHANNEL_MID: u16 = 992;
pub const CRSF_CHANNEL_MAX: u16 = 1811;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NomadProtocol {
    /// MSPv2 ELRS_BACKPACK_SET_PTR (0x0383) — mode AP Head-Tracking classique
    Msp,
    /// CRSF RC_CHANNELS_PACKED (0x16)
    Crsf,
    /// MAVLink v1 RC_CHANNELS_OVERRIDE (msgid 70) — compatible UDP Backpack /mavlink (port 14555)
    Mavlink,
    /// Pont unifié G29 / Radxa Zero 3W ($HT,<pan>,<tilt>,<roll>) — 100% filaire via usb0:14552
    G29Bridge,
}

impl NomadProtocol {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("g29")
            || s.eq_ignore_ascii_case("g29_bridge")
            || s.eq_ignore_ascii_case("radxa")
        {
            Self::G29Bridge
        } else if s.eq_ignore_ascii_case("crsf") {
            Self::Crsf
        } else if s.eq_ignore_ascii_case("mavlink") || s.eq_ignore_ascii_case("mav") {
            Self::Mavlink
        } else {
            Self::Msp
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Msp => "MSPv2 0x0383",
            Self::Crsf => "CRSF 0x16",
            Self::Mavlink => "MAVLink v1 (RC Override)",
            Self::G29Bridge => "G29 Hub ($HT)",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HeadPoseSample {
    pub pan_deg: f32,
    pub tilt_deg: f32,
    pub roll_deg: f32,
    pub pan_crsf: u16,
    pub tilt_crsf: u16,
    pub roll_crsf: u16,
    pub packets_sent: u64,
    pub send_errors: u64,
    pub last_send_ok: bool,
}

impl Default for HeadPoseSample {
    fn default() -> Self {
        Self {
            pan_deg: 0.0,
            tilt_deg: 0.0,
            roll_deg: 0.0,
            pan_crsf: CRSF_CHANNEL_MID,
            tilt_crsf: CRSF_CHANNEL_MID,
            roll_crsf: CRSF_CHANNEL_MID,
            packets_sent: 0,
            send_errors: 0,
            last_send_ok: false,
        }
    }
}

pub struct NomadHeadTracker {
    socket: UdpSocket,
    target: SocketAddr,
    zero_quat_inv: Quat,
    max_pan_deg: f32,
    max_tilt_deg: f32,
    max_roll_deg: f32,
    protocol: NomadProtocol,
    mav_seq: u8,
    last_mav_heartbeat: Option<Instant>,
    packets_sent: u64,
    send_errors: u64,
    last_error_log: Option<Instant>,
}

impl NomadHeadTracker {
    pub fn new(
        nomad_ip: &str,
        nomad_port: u16,
        max_pan_deg: f32,
        max_tilt_deg: f32,
        max_roll_deg: f32,
        protocol: NomadProtocol,
    ) -> Result<Self> {
        let trimmed_ip = nomad_ip.trim();
        let host_port = format!("{}:{}", trimmed_ip, nomad_port);
        let target = if let Ok(ip) = trimmed_ip.parse::<std::net::IpAddr>() {
            SocketAddr::new(ip, nomad_port)
        } else {
            let addrs: Vec<SocketAddr> = host_port
                .to_socket_addrs()
                .map_err(|e| {
                    log::error!(
                        "[Wi-Fi Nomad] Impossible de résoudre la cible ({}) : {}",
                        host_port,
                        e
                    );
                    e
                })?
                .collect();
            addrs
                .iter()
                .copied()
                .find(|a| a.is_ipv4())
                .or_else(|| addrs.into_iter().next())
                .ok_or_else(|| anyhow!("Aucune adresse IP résolue pour {}", host_port))?
        };

        let bind_addr = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let socket = UdpSocket::bind(bind_addr).map_err(|e| {
            log::error!(
                "[Wi-Fi Nomad] Impossible de créer le socket UDP sortant : {}",
                e
            );
            e
        })?;
        socket.set_nonblocking(true)?;

        log::info!(
            "[Wi-Fi Nomad] Émetteur prêt vers {} ({}) (Protocole: {})",
            host_port,
            target,
            protocol.label()
        );

        Ok(Self {
            socket,
            target,
            zero_quat_inv: Quat::IDENTITY,
            max_pan_deg,
            max_tilt_deg,
            max_roll_deg,
            protocol,
            mav_seq: 0,
            last_mav_heartbeat: None,
            packets_sent: 0,
            send_errors: 0,
            last_error_log: None,
        })
    }

    /// Réinitialise le centre du suivi de tête (Tare) sur la posture actuelle du casque
    pub fn recenter(&mut self, current_orientation: Quat) {
        let safe_q = if current_orientation.is_finite()
            && current_orientation.length_squared() > 1e-8
        {
            current_orientation.normalize()
        } else {
            Quat::IDENTITY
        };
        self.zero_quat_inv = safe_q.inverse();
        log::info!("[Head-Tracker] Centre (Tare) réinitialisé sur la position actuelle du casque.");
    }

    /// Calcule Pan/Tilt/Roll depuis le quaternion OpenXR et envoie la trame UDP au Nomad
    pub fn send_pose(&mut self, current_orientation: Quat) -> Result<HeadPoseSample> {
        let raw_rel = self.zero_quat_inv * current_orientation;
        let relative = if raw_rel.is_finite() && raw_rel.length_squared() > 1e-8 {
            raw_rel.normalize()
        } else {
            Quat::IDENTITY
        };

        let (yaw_rad, pitch_rad, roll_rad) = relative.to_euler(EulerRot::YXZ);

        let pan_deg = -yaw_rad.to_degrees();
        let tilt_deg = pitch_rad.to_degrees();
        let roll_deg = -roll_rad.to_degrees();

        self.send_manual_angles(pan_deg, tilt_deg, roll_deg)
    }

    /// Encode et envoie directement des angles Pan/Tilt/Roll (en degrés) vers la cible UDP
    pub fn send_manual_angles(
        &mut self,
        pan_deg: f32,
        tilt_deg: f32,
        roll_deg: f32,
    ) -> Result<HeadPoseSample> {
        let pan_crsf = Self::deg_to_crsf(pan_deg, self.max_pan_deg);
        let tilt_crsf = Self::deg_to_crsf(tilt_deg, self.max_tilt_deg);
        let roll_crsf = Self::deg_to_crsf(roll_deg, self.max_roll_deg);

        let send_res = match self.protocol {
            NomadProtocol::Crsf => {
                let packet = Self::encode_crsf_rc_channels(pan_crsf, tilt_crsf, roll_crsf);
                self.socket.send_to(&packet, self.target)
            }
            NomadProtocol::Msp => {
                let packet = Self::encode_mspv2_ptr(pan_crsf, tilt_crsf, roll_crsf);
                self.socket.send_to(&packet, self.target)
            }
            NomadProtocol::Mavlink => {
                if self
                    .last_mav_heartbeat
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
                {
                    let hb = Self::encode_mavlink_heartbeat(self.mav_seq);
                    self.mav_seq = self.mav_seq.wrapping_add(1);
                    let _ = self.socket.send_to(&hb, self.target);
                    self.last_mav_heartbeat = Some(Instant::now());
                }
                let packet = Self::encode_mavlink_rc_override(
                    pan_crsf,
                    tilt_crsf,
                    roll_crsf,
                    self.mav_seq,
                );
                self.mav_seq = self.mav_seq.wrapping_add(1);
                self.socket.send_to(&packet, self.target)
            }
            NomadProtocol::G29Bridge => {
                let msg = Self::encode_g29_ht(pan_crsf, tilt_crsf, roll_crsf);
                self.socket.send_to(msg.as_bytes(), self.target)
            }
        };

        let last_send_ok = match send_res {
            Ok(_) => {
                self.packets_sent = self.packets_sent.wrapping_add(1);
                true
            }
            Err(e) => {
                self.send_errors = self.send_errors.wrapping_add(1);
                let should_log = self
                    .last_error_log
                    .map(|t| t.elapsed() >= Duration::from_secs(3))
                    .unwrap_or(true);
                if should_log {
                    log::error!(
                        "[Wi-Fi Nomad] Échec d'envoi UDP vers {} : {} (Vérifiez la connexion Wi-Fi au Backpack du RadioMaster Nomad)",
                        self.target,
                        e
                    );
                    self.last_error_log = Some(Instant::now());
                }
                false
            }
        };

        Ok(HeadPoseSample {
            pan_deg,
            tilt_deg,
            roll_deg,
            pan_crsf,
            tilt_crsf,
            roll_crsf,
            packets_sent: self.packets_sent,
            send_errors: self.send_errors,
            last_send_ok,
        })
    }

    #[inline]
    pub fn deg_to_crsf(angle_deg: f32, max_deg: f32) -> u16 {
        if !angle_deg.is_finite() || !max_deg.is_finite() || max_deg <= 0.0 {
            return CRSF_CHANNEL_MID;
        }
        let norm = (angle_deg / max_deg).clamp(-1.0, 1.0);
        let crsf_val = if norm >= 0.0 {
            CRSF_CHANNEL_MID as f32 + norm * (CRSF_CHANNEL_MAX - CRSF_CHANNEL_MID) as f32
        } else {
            CRSF_CHANNEL_MID as f32 + norm * (CRSF_CHANNEL_MID - CRSF_CHANNEL_MIN) as f32
        };
        (crsf_val.round() as u16).clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX)
    }

    /// Ajoute un suffixe CRC-8 DVB-S2 (`*XX\n`) à une trame texte `$...` pour validation UART RP2350.
    pub fn append_nmea_crc8(payload: &str) -> String {
        let crc = Self::crc8_dvb_s2(payload.as_bytes());
        format!("{}*{:02X}\n", payload, crc)
    }

    pub fn encode_g29_ht(pan: u16, tilt: u16, roll: u16) -> String {
        Self::append_nmea_crc8(&format!("$HT,{},{},{}", pan, tilt, roll))
    }

    pub fn encode_mspv2_ptr(pan: u16, tilt: u16, roll: u16) -> [u8; 15] {
        let mut buf = [0u8; 15];
        buf[0] = b'$';
        buf[1] = b'X';
        buf[2] = b'<';
        buf[3] = 0x00;
        buf[4..6].copy_from_slice(&MSP_ELRS_BACKPACK_SET_PTR.to_le_bytes());
        buf[6..8].copy_from_slice(&6u16.to_le_bytes());
        buf[8..10].copy_from_slice(&pan.to_le_bytes());
        buf[10..12].copy_from_slice(&tilt.to_le_bytes());
        buf[12..14].copy_from_slice(&roll.to_le_bytes());
        buf[14] = Self::crc8_dvb_s2(&buf[3..14]);
        buf
    }

    pub fn encode_crsf_rc_channels(pan: u16, tilt: u16, roll: u16) -> [u8; 26] {
        let mut ch = [CRSF_CHANNEL_MID; 16];
        ch[0] = pan.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX);
        ch[1] = tilt.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX);
        ch[2] = roll.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX);

        let mut frame = [0u8; 26];
        frame[0] = 0xEE;
        frame[1] = 24;
        frame[2] = 0x16;

        let mut bit_buf: u32 = 0;
        let mut bits_in_buf: u8 = 0;
        let mut byte_idx = 3;

        for &val in &ch {
            bit_buf |= ((val & 0x07FF) as u32) << bits_in_buf;
            bits_in_buf += 11;
            while bits_in_buf >= 8 {
                frame[byte_idx] = (bit_buf & 0xFF) as u8;
                byte_idx += 1;
                bit_buf >>= 8;
                bits_in_buf -= 8;
            }
        }

        frame[25] = Self::crc8_dvb_s2(&frame[2..25]);
        frame
    }

    /// Convertit une valeur CRSF (172..1811, neutre 992) en microsecondes PWM (988..2012, neutre 1500)
    #[inline]
    pub fn crsf_to_pwm_us(crsf: u16) -> u16 {
        let clamped = crsf.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX) as f32;
        if clamped >= CRSF_CHANNEL_MID as f32 {
            let norm = (clamped - CRSF_CHANNEL_MID as f32) / (CRSF_CHANNEL_MAX - CRSF_CHANNEL_MID) as f32;
            (1500.0 + norm * 512.0).round() as u16
        } else {
            let norm = (clamped - CRSF_CHANNEL_MID as f32) / (CRSF_CHANNEL_MID - CRSF_CHANNEL_MIN) as f32;
            (1500.0 + norm * 512.0).round() as u16
        }
    }

    /// Encode une trame MAVLink v1 HEARTBEAT (msgid=0, crc_extra=50) pour s'identifier auprès du Backpack
    pub fn encode_mavlink_heartbeat(seq: u8) -> [u8; 17] {
        let mut payload = [0u8; 9];
        payload[4] = 6; // MAV_TYPE_GCS
        payload[5] = 8; // MAV_AUTOPILOT_INVALID
        payload[8] = 3; // mavlink_version
        Self::encode_mavlink_v1_frame::<9, 17>(0, seq, 50, &payload)
    }

    /// Encode une trame MAVLink v1 RC_CHANNELS_OVERRIDE (msgid=70, crc_extra=124) sur les canaux 1..3
    pub fn encode_mavlink_rc_override(pan: u16, tilt: u16, roll: u16, seq: u8) -> [u8; 26] {
        let mut payload = [0u8; 18];
        let ch1 = Self::crsf_to_pwm_us(pan);
        let ch2 = Self::crsf_to_pwm_us(tilt);
        let ch3 = Self::crsf_to_pwm_us(roll);
        let ignore = u16::MAX;
        payload[0..2].copy_from_slice(&ch1.to_le_bytes());
        payload[2..4].copy_from_slice(&ch2.to_le_bytes());
        payload[4..6].copy_from_slice(&ch3.to_le_bytes());
        payload[6..8].copy_from_slice(&ignore.to_le_bytes());
        payload[8..10].copy_from_slice(&ignore.to_le_bytes());
        payload[10..12].copy_from_slice(&ignore.to_le_bytes());
        payload[12..14].copy_from_slice(&ignore.to_le_bytes());
        payload[14..16].copy_from_slice(&ignore.to_le_bytes());
        payload[16] = 1; // target_system
        payload[17] = 1; // target_component
        Self::encode_mavlink_v1_frame::<18, 26>(70, seq, 124, &payload)
    }

    fn encode_mavlink_v1_frame<const P: usize, const T: usize>(
        msgid: u8,
        seq: u8,
        crc_extra: u8,
        payload: &[u8; P],
    ) -> [u8; T] {
        debug_assert_eq!(T, P + 8);
        let mut buf = [0u8; T];
        buf[0] = 0xFE;
        buf[1] = P as u8;
        buf[2] = seq;
        buf[3] = 255; // GCS system_id
        buf[4] = 190; // MAV_COMP_ID_MISSIONPLANNER / GCS
        buf[5] = msgid;
        buf[6..6 + P].copy_from_slice(payload);
        let crc = Self::mavlink_crc16(&buf[1..6 + P], crc_extra);
        buf[6 + P..8 + P].copy_from_slice(&crc.to_le_bytes());
        buf
    }

    #[inline]
    pub fn mavlink_crc16(data: &[u8], crc_extra: u8) -> u16 {
        let mut crc: u16 = 0xFFFF;
        for &b in data.iter().chain(std::iter::once(&crc_extra)) {
            let mut tmp = b ^ (crc & 0xFF) as u8;
            tmp ^= tmp << 4;
            crc = (crc >> 8)
                ^ ((tmp as u16) << 8)
                ^ ((tmp as u16) << 3)
                ^ ((tmp as u16) >> 4);
        }
        crc
    }

    #[inline]
    pub fn crc8_dvb_s2(data: &[u8]) -> u8 {
        const TABLE: [u8; 256] = {
            let mut table = [0u8; 256];
            let mut i = 0;
            while i < 256 {
                let mut curr = i as u8;
                let mut j = 0;
                while j < 8 {
                    if (curr & 0x80) != 0 {
                        curr = (curr << 1) ^ 0xD5;
                    } else {
                        curr <<= 1;
                    }
                    j += 1;
                }
                table[i] = curr;
                i += 1;
            }
            table
        };

        let mut crc: u8 = 0;
        for &byte in data {
            crc = TABLE[(crc ^ byte) as usize];
        }
        crc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deg_to_crsf_bounds() {
        assert_eq!(NomadHeadTracker::deg_to_crsf(0.0, 90.0), CRSF_CHANNEL_MID);
        assert_eq!(NomadHeadTracker::deg_to_crsf(90.0, 90.0), CRSF_CHANNEL_MAX);
        assert_eq!(NomadHeadTracker::deg_to_crsf(-90.0, 90.0), CRSF_CHANNEL_MIN);
        assert_eq!(NomadHeadTracker::deg_to_crsf(f32::NAN, 90.0), CRSF_CHANNEL_MID);
        assert_eq!(NomadHeadTracker::deg_to_crsf(45.0, f32::NAN), CRSF_CHANNEL_MID);
        assert_eq!(NomadHeadTracker::deg_to_crsf(45.0, 0.0), CRSF_CHANNEL_MID);
        assert_eq!(NomadHeadTracker::deg_to_crsf(45.0, -10.0), CRSF_CHANNEL_MID);
    }

    #[test]
    fn test_mspv2_ptr_packet_header() {
        let pkt = NomadHeadTracker::encode_mspv2_ptr(992, 992, 992);
        assert_eq!(&pkt[0..3], b"$X<");
        assert_eq!(u16::from_le_bytes([pkt[4], pkt[5]]), MSP_ELRS_BACKPACK_SET_PTR);
        assert_eq!(u16::from_le_bytes([pkt[6], pkt[7]]), 6);
        assert_eq!(pkt[14], NomadHeadTracker::crc8_dvb_s2(&pkt[3..14]));
    }

    #[test]
    fn test_crsf_rc_channels_packet() {
        let pkt = NomadHeadTracker::encode_crsf_rc_channels(992, 992, 992);
        assert_eq!(pkt[0], 0xEE); // Sync CRSF
        assert_eq!(pkt[1], 24);   // Payload len
        assert_eq!(pkt[2], 0x16); // Type RC_CHANNELS_PACKED
        assert_eq!(pkt[25], NomadHeadTracker::crc8_dvb_s2(&pkt[2..25]));
    }

    #[test]
    fn test_mavlink_rc_override_packet() {
        assert_eq!(NomadHeadTracker::crsf_to_pwm_us(992), 1500);
        let pkt = NomadHeadTracker::encode_mavlink_rc_override(992, 992, 992, 7);
        assert_eq!(pkt[0], 0xFE);
        assert_eq!(pkt[1], 18);
        assert_eq!(pkt[2], 7);
        assert_eq!(pkt[5], 70);
        assert_eq!(u16::from_le_bytes([pkt[6], pkt[7]]), 1500);
        assert_eq!(u16::from_le_bytes([pkt[8], pkt[9]]), 1500);
        assert_eq!(u16::from_le_bytes([pkt[10], pkt[11]]), 1500);
        let expected_crc = NomadHeadTracker::mavlink_crc16(&pkt[1..24], 124);
        assert_eq!(u16::from_le_bytes([pkt[24], pkt[25]]), expected_crc);
    }

    #[test]
    fn test_mavlink_heartbeat_packet() {
        let pkt = NomadHeadTracker::encode_mavlink_heartbeat(1);
        assert_eq!(pkt[0], 0xFE);
        assert_eq!(pkt[1], 9);
        assert_eq!(pkt[5], 0);
        let expected_crc = NomadHeadTracker::mavlink_crc16(&pkt[1..15], 50);
        assert_eq!(u16::from_le_bytes([pkt[15], pkt[16]]), expected_crc);
    }

    #[test]
    fn test_hostname_resolution_default_ip() {
        let ht = NomadHeadTracker::new("10.0.0.1", 14550, 90.0, 60.0, 45.0, NomadProtocol::Msp);
        assert!(ht.is_ok());
    }

    #[test]
    fn test_g29_bridge_ht_format() {
        assert_eq!(NomadProtocol::from_str("g29"), NomadProtocol::G29Bridge);
        let frame = NomadHeadTracker::encode_g29_ht(992, 1200, 800);
        let (body, hex_crc) = frame.trim_end_matches('\n').split_once('*').unwrap();
        assert_eq!(body, "$HT,992,1200,800");
        let expected = format!("{:02X}", NomadHeadTracker::crc8_dvb_s2(body.as_bytes()));
        assert_eq!(hex_crc, expected);
    }
}
