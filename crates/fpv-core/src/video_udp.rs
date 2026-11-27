use anyhow::Result;
use parking_lot::Mutex;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const ANNEX_B_START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];
const SIGNAL_LOST_AFTER: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    H265,
}

impl VideoCodec {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("h265") || s.eq_ignore_ascii_case("hevc") {
            Self::H265
        } else {
            Self::H264
        }
    }

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::H264 => "video/avc",
            Self::H265 => "video/hevc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamTransport {
    Rtp,
    Raw,
}

impl StreamTransport {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("raw") || s.eq_ignore_ascii_case("annexb") {
            Self::Raw
        } else {
            Self::Rtp
        }
    }
}

/// Unité NAL ou Access Unit prête pour `MediaCodec` / `MediaMuxer` (format Annex-B `00 00 00 01 ...`).
#[derive(Debug, Clone)]
pub struct VideoNalUnit {
    pub data: Vec<u8>,
    pub pts_us: u64,
    pub is_keyframe: bool,
    pub is_codec_config: bool,
}

/// Métriques temps réel de la liaison vidéo UDP.
#[derive(Debug, Clone, Default)]
pub struct UdpVideoMetrics {
    pub fps: f32,
    pub jitter_ms: f32,
    pub bitrate_kbps: f32,
    pub received_packets: u64,
    pub dropped_packets: u64,
    pub signal_live: bool,
}

/// Détecte si un NAL (sans start code) est une image clé (IDR / IRAP) ou une config codec (VPS / SPS / PPS).
pub fn classify_nal(codec: VideoCodec, nal_header_byte: u8) -> (bool, bool) {
    match codec {
        VideoCodec::H264 => {
            let nal_type = nal_header_byte & 0x1F;
            let is_keyframe = nal_type == 5;
            let is_config = matches!(nal_type, 7 | 8);
            (is_keyframe, is_config)
        }
        VideoCodec::H265 => {
            let nal_type = (nal_header_byte >> 1) & 0x3F;
            let is_keyframe = matches!(nal_type, 19..=21);
            let is_config = matches!(nal_type, 32..=34);
            (is_keyframe, is_config)
        }
    }
}

/// Dépaqueteur RTP pur Rust (RFC 6184 H.264 / RFC 7798 H.265) sans dépendance GStreamer.
pub struct RtpDepacketizer {
    codec: VideoCodec,
    last_seq: Option<u16>,
    fu_buf: Vec<u8>,
    fu_active: bool,
    fu_keyframe: bool,
    fu_config: bool,
    pub dropped_packets: u64,
}

impl RtpDepacketizer {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            last_seq: None,
            fu_buf: Vec::with_capacity(64 * 1024),
            fu_active: false,
            fu_keyframe: false,
            fu_config: false,
            dropped_packets: 0,
        }
    }

    /// Traite un paquet UDP RTP brut et appelle `emit` pour chaque unité NAL complète (Annex-B).
    pub fn push_rtp_packet<F>(&mut self, packet: &[u8], pts_us: u64, mut emit: F)
    where
        F: FnMut(VideoNalUnit),
    {
        // En-tête RTP minimal : 12 octets
        if packet.len() < 12 {
            return;
        }
        let v = packet[0] >> 6;
        if v != 2 {
            return;
        }
        let has_padding = (packet[0] & 0x20) != 0;
        let has_extension = (packet[0] & 0x10) != 0;
        let csrc_count = (packet[0] & 0x0F) as usize;
        let seq = u16::from_be_bytes([packet[2], packet[3]]);

        if let Some(prev) = self.last_seq {
            let expected = prev.wrapping_add(1);
            if seq != expected {
                let gap = seq.wrapping_sub(expected) as u64;
                if gap < 1000 {
                    self.dropped_packets = self.dropped_packets.saturating_add(gap);
                }
                // Fragmentation en cours invalidée par une perte de paquet
                self.fu_active = false;
                self.fu_buf.clear();
            }
        }
        self.last_seq = Some(seq);

        let mut offset = 12 + csrc_count * 4;
        if offset > packet.len() {
            return;
        }
        if has_extension {
            if offset + 4 > packet.len() {
                return;
            }
            let ext_words = u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]) as usize;
            offset += 4 + ext_words * 4;
            if offset > packet.len() {
                return;
            }
        }
        let end = if has_padding {
            let pad = packet[packet.len() - 1] as usize;
            if pad == 0 || offset + pad > packet.len() {
                return;
            }
            packet.len() - pad
        } else {
            packet.len()
        };
        let payload = &packet[offset..end];
        if payload.is_empty() {
            return;
        }

        match self.codec {
            VideoCodec::H264 => self.handle_h264_payload(payload, pts_us, &mut emit),
            VideoCodec::H265 => self.handle_h265_payload(payload, pts_us, &mut emit),
        }
    }

    fn handle_h264_payload<F>(&mut self, payload: &[u8], pts_us: u64, emit: &mut F)
    where
        F: FnMut(VideoNalUnit),
    {
        let nal_type = payload[0] & 0x1F;
        match nal_type {
            1..=23 => {
                self.fu_active = false;
                self.fu_buf.clear();
                let (is_keyframe, is_codec_config) = classify_nal(VideoCodec::H264, payload[0]);
                let mut data = Vec::with_capacity(4 + payload.len());
                data.extend_from_slice(&ANNEX_B_START_CODE);
                data.extend_from_slice(payload);
                emit(VideoNalUnit {
                    data,
                    pts_us,
                    is_keyframe,
                    is_codec_config,
                });
            }
            24 => {
                // STAP-A : plusieurs NAL préfixés par leur longueur sur 16 bits
                self.fu_active = false;
                self.fu_buf.clear();
                let mut idx = 1usize;
                while idx + 2 <= payload.len() {
                    let nalu_len = u16::from_be_bytes([payload[idx], payload[idx + 1]]) as usize;
                    idx += 2;
                    if nalu_len == 0 || idx + nalu_len > payload.len() {
                        break;
                    }
                    let nalu = &payload[idx..idx + nalu_len];
                    let (is_keyframe, is_codec_config) = classify_nal(VideoCodec::H264, nalu[0]);
                    let mut data = Vec::with_capacity(4 + nalu.len());
                    data.extend_from_slice(&ANNEX_B_START_CODE);
                    data.extend_from_slice(nalu);
                    emit(VideoNalUnit {
                        data,
                        pts_us,
                        is_keyframe,
                        is_codec_config,
                    });
                    idx += nalu_len;
                }
            }
            28 => {
                // FU-A : NAL fragmenté sur plusieurs paquets RTP
                if payload.len() < 2 {
                    return;
                }
                let fu_indicator = payload[0];
                let fu_header = payload[1];
                let start_bit = (fu_header & 0x80) != 0;
                let end_bit = (fu_header & 0x40) != 0;
                let orig_nal_hdr = (fu_indicator & 0xE0) | (fu_header & 0x1F);

                if start_bit {
                    self.fu_buf.clear();
                    self.fu_buf.extend_from_slice(&ANNEX_B_START_CODE);
                    self.fu_buf.push(orig_nal_hdr);
                    self.fu_buf.extend_from_slice(&payload[2..]);
                    let (is_key, is_cfg) = classify_nal(VideoCodec::H264, orig_nal_hdr);
                    self.fu_keyframe = is_key;
                    self.fu_config = is_cfg;
                    self.fu_active = true;
                } else if self.fu_active {
                    self.fu_buf.extend_from_slice(&payload[2..]);
                }

                if end_bit && self.fu_active {
                    self.fu_active = false;
                    let data = std::mem::take(&mut self.fu_buf);
                    emit(VideoNalUnit {
                        data,
                        pts_us,
                        is_keyframe: self.fu_keyframe,
                        is_codec_config: self.fu_config,
                    });
                }
            }
            _ => {}
        }
    }

    fn handle_h265_payload<F>(&mut self, payload: &[u8], pts_us: u64, emit: &mut F)
    where
        F: FnMut(VideoNalUnit),
    {
        if payload.len() < 2 {
            return;
        }
        let nal_type = (payload[0] >> 1) & 0x3F;
        match nal_type {
            0..=47 => {
                self.fu_active = false;
                self.fu_buf.clear();
                let (is_keyframe, is_codec_config) = classify_nal(VideoCodec::H265, payload[0]);
                let mut data = Vec::with_capacity(4 + payload.len());
                data.extend_from_slice(&ANNEX_B_START_CODE);
                data.extend_from_slice(payload);
                emit(VideoNalUnit {
                    data,
                    pts_us,
                    is_keyframe,
                    is_codec_config,
                });
            }
            48 => {
                // AP (Aggregation Packet)
                self.fu_active = false;
                self.fu_buf.clear();
                let mut idx = 2usize;
                while idx + 2 <= payload.len() {
                    let nalu_len = u16::from_be_bytes([payload[idx], payload[idx + 1]]) as usize;
                    idx += 2;
                    if nalu_len == 0 || idx + nalu_len > payload.len() {
                        break;
                    }
                    let nalu = &payload[idx..idx + nalu_len];
                    let (is_keyframe, is_codec_config) = classify_nal(VideoCodec::H265, nalu[0]);
                    let mut data = Vec::with_capacity(4 + nalu.len());
                    data.extend_from_slice(&ANNEX_B_START_CODE);
                    data.extend_from_slice(nalu);
                    emit(VideoNalUnit {
                        data,
                        pts_us,
                        is_keyframe,
                        is_codec_config,
                    });
                    idx += nalu_len;
                }
            }
            49 => {
                // FU (Fragmentation Unit)
                if payload.len() < 3 {
                    return;
                }
                let fu_header = payload[2];
                let start_bit = (fu_header & 0x80) != 0;
                let end_bit = (fu_header & 0x40) != 0;
                let orig_type = fu_header & 0x3F;
                let orig_hdr0 = (payload[0] & 0x81) | (orig_type << 1);
                let orig_hdr1 = payload[1];

                if start_bit {
                    self.fu_buf.clear();
                    self.fu_buf.extend_from_slice(&ANNEX_B_START_CODE);
                    self.fu_buf.push(orig_hdr0);
                    self.fu_buf.push(orig_hdr1);
                    self.fu_buf.extend_from_slice(&payload[3..]);
                    let (is_key, is_cfg) = classify_nal(VideoCodec::H265, orig_hdr0);
                    self.fu_keyframe = is_key;
                    self.fu_config = is_cfg;
                    self.fu_active = true;
                } else if self.fu_active {
                    self.fu_buf.extend_from_slice(&payload[3..]);
                }

                if end_bit && self.fu_active {
                    self.fu_active = false;
                    let data = std::mem::take(&mut self.fu_buf);
                    emit(VideoNalUnit {
                        data,
                        pts_us,
                        is_keyframe: self.fu_keyframe,
                        is_codec_config: self.fu_config,
                    });
                }
            }
            _ => {}
        }
    }
}

/// Réassemble un flux brut Annex-B découpé en morceaux UDP arbitraires (ex. RubyFPV `video_usb: 1 5600 1024`)
/// en unités NAL complètes avec détection fiable de `is_keyframe` et `is_codec_config` (VPS/SPS/PPS).
pub struct AnnexBFramer {
    codec: VideoCodec,
    buf: Vec<u8>,
}

impl AnnexBFramer {
    const MAX_BUF_BYTES: usize = 512 * 1024;

    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            buf: Vec::with_capacity(64 * 1024),
        }
    }

    fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
        let mut i = from;
        while i + 3 <= data.len() {
            if data[i] == 0 && data[i + 1] == 0 {
                if data[i + 2] == 1 {
                    return Some((i, 3));
                }
                if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                    return Some((i, 4));
                }
            }
            i += 1;
        }
        None
    }

    pub fn push_chunk<F>(&mut self, chunk: &[u8], pts_us: u64, mut emit: F)
    where
        F: FnMut(VideoNalUnit),
    {
        if self.buf.len() + chunk.len() > Self::MAX_BUF_BYTES {
            self.buf.clear();
        }
        self.buf.extend_from_slice(chunk);

        let Some((first_pos, first_sc_len)) = Self::find_start_code(&self.buf, 0) else {
            // Garde au maximum les 3 derniers octets au cas où un start code chevauche deux paquets
            if self.buf.len() > 3 {
                let keep = self.buf.len() - 3;
                self.buf.drain(..keep);
            }
            return;
        };
        if first_pos > 0 {
            self.buf.drain(..first_pos);
        }

        let mut cur_sc_len = first_sc_len;
        while let Some((next_pos, next_sc_len)) = Self::find_start_code(&self.buf, cur_sc_len) {
            let nal_bytes = self.buf[..next_pos].to_vec();
            let nal_hdr = nal_bytes.get(cur_sc_len).copied().unwrap_or(0);
            let (is_keyframe, is_codec_config) = classify_nal(self.codec, nal_hdr);
            emit(VideoNalUnit {
                data: nal_bytes,
                pts_us,
                is_keyframe,
                is_codec_config,
            });
            self.buf.drain(..next_pos);
            cur_sc_len = next_sc_len;
        }
    }

    /// Émet immédiatement le dernier NAL en attente (ex. paquet de fin de burst `< 1024` octets
    /// sous RubyFPV ou silence UDP >= 2 ms) afin d'éliminer 1 frame entière (+16,7 ms à 60 fps)
    /// de latence d'attente du start code suivant.
    pub fn flush_pending<F>(&mut self, pts_us: u64, mut emit: F) -> bool
    where
        F: FnMut(VideoNalUnit),
    {
        let Some((pos, sc_len)) = Self::find_start_code(&self.buf, 0) else {
            return false;
        };
        if pos > 0 {
            self.buf.drain(..pos);
        }
        if self.buf.len() <= sc_len {
            return false;
        }
        let nal_hdr = self.buf[sc_len];
        let (is_keyframe, is_codec_config) = classify_nal(self.codec, nal_hdr);
        let data = std::mem::take(&mut self.buf);
        emit(VideoNalUnit {
            data,
            pts_us,
            is_keyframe,
            is_codec_config,
        });
        true
    }
}

/// Récepteur vidéo UDP pur Rust (port `5600` par défaut) destiné au décodeur matériel Android (`MediaCodec`).
pub struct UdpVideoReceiver {
    metrics: Arc<Mutex<UdpVideoMetrics>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl UdpVideoReceiver {
    pub fn start<F>(
        bind_ip: &str,
        port: u16,
        codec: VideoCodec,
        transport: StreamTransport,
        mut on_nal: F,
    ) -> Result<Self>
    where
        F: FnMut(VideoNalUnit) + Send + 'static,
    {
        let addr = format!("{}:{}", bind_ip, port);
        let socket = UdpSocket::bind(&addr)?;
        // En mode Raw Annex-B (RubyFPV), un timeout de 2 ms permet de flusher immédiatement
        // la dernière trame dès la fin d'un burst UDP sans attendre le start code suivant.
        let read_timeout = match transport {
            StreamTransport::Raw => Duration::from_millis(2),
            StreamTransport::Rtp => Duration::from_millis(50),
        };
        socket.set_read_timeout(Some(read_timeout))?;
        log::info!(
            "[UDP Video] En écoute sur {} ({:?}, {:?})",
            addr,
            codec,
            transport
        );

        let metrics = Arc::new(Mutex::new(UdpVideoMetrics::default()));
        let metrics_clone = Arc::clone(&metrics);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let worker = thread::Builder::new()
            .name("fpv-udp-video".into())
            .spawn(move || {
                let mut buf = [0u8; 65536];
                let mut depacketizer = RtpDepacketizer::new(codec);
                let mut annex_b_framer = AnnexBFramer::new(codec);
                let start_time = Instant::now();
                let mut last_packet_at: Option<Instant> = None;
                let mut last_frame_at: Option<Instant> = None;
                let mut fps_window_start = Instant::now();
                let mut fps_frames: u32 = 0;
                let mut bytes_in_window: u64 = 0;
                let mut jitter_ms_ewma: f32 = 0.0;
                let mut expected_interval_ms: f32 = 16.67;

                while !stop_clone.load(Ordering::Acquire) {
                    match socket.recv(&mut buf) {
                        Ok(len) if len > 0 => {
                            let now = Instant::now();
                            last_packet_at = Some(now);
                            bytes_in_window = bytes_in_window.saturating_add(len as u64);
                            let pts_us = start_time.elapsed().as_micros() as u64;

                            let mut emit_and_track = |nal: VideoNalUnit| {
                                if !nal.is_codec_config {
                                    fps_frames = fps_frames.saturating_add(1);
                                    if let Some(prev_f) = last_frame_at {
                                        let dt_ms = now.duration_since(prev_f).as_secs_f32() * 1000.0;
                                        if dt_ms > 1.0 && dt_ms < 250.0 {
                                            expected_interval_ms =
                                                expected_interval_ms * 0.9 + dt_ms * 0.1;
                                            let diff = (dt_ms - expected_interval_ms).abs();
                                            jitter_ms_ewma = jitter_ms_ewma * 0.85 + diff * 0.15;
                                        }
                                    }
                                    last_frame_at = Some(now);
                                }
                                on_nal(nal);
                            };

                            match transport {
                                StreamTransport::Rtp => {
                                    depacketizer.push_rtp_packet(
                                        &buf[..len],
                                        pts_us,
                                        &mut emit_and_track,
                                    );
                                }
                                StreamTransport::Raw => {
                                    annex_b_framer.push_chunk(
                                        &buf[..len],
                                        pts_us,
                                        &mut emit_and_track,
                                    );
                                    // RubyFPV découpe en paquets de 1024 octets (`video_usb: 1 5600 1024`) :
                                    // un paquet plus court marque la fin immédiate de la trame.
                                    if len < 1024 {
                                        annex_b_framer.flush_pending(pts_us, &mut emit_and_track);
                                    }
                                }
                            }

                            let mut m = metrics_clone.lock();
                            m.received_packets = m.received_packets.saturating_add(1);
                            m.dropped_packets = depacketizer.dropped_packets;
                            m.signal_live = true;
                        }
                        _ => {
                            if transport == StreamTransport::Raw {
                                let now = Instant::now();
                                let pts_us = start_time.elapsed().as_micros() as u64;
                                annex_b_framer.flush_pending(pts_us, |nal| {
                                    if !nal.is_codec_config {
                                        fps_frames = fps_frames.saturating_add(1);
                                        if let Some(prev_f) = last_frame_at {
                                            let dt_ms =
                                                now.duration_since(prev_f).as_secs_f32() * 1000.0;
                                            if dt_ms > 1.0 && dt_ms < 250.0 {
                                                expected_interval_ms =
                                                    expected_interval_ms * 0.9 + dt_ms * 0.1;
                                                let diff = (dt_ms - expected_interval_ms).abs();
                                                jitter_ms_ewma =
                                                    jitter_ms_ewma * 0.85 + diff * 0.15;
                                            }
                                        }
                                        last_frame_at = Some(now);
                                    }
                                    on_nal(nal);
                                });
                            }
                        }
                    }

                    let win_elapsed = fps_window_start.elapsed();
                    if win_elapsed >= Duration::from_millis(500) {
                        let secs = win_elapsed.as_secs_f32().max(0.001);
                        let live = last_packet_at
                            .map(|t| t.elapsed() < SIGNAL_LOST_AFTER)
                            .unwrap_or(false);
                        let mut m = metrics_clone.lock();
                        m.fps = if live { fps_frames as f32 / secs } else { 0.0 };
                        m.bitrate_kbps = if live {
                            (bytes_in_window as f32 * 8.0) / (secs * 1000.0)
                        } else {
                            0.0
                        };
                        m.jitter_ms = if live { jitter_ms_ewma } else { 0.0 };
                        m.signal_live = live;
                        fps_frames = 0;
                        bytes_in_window = 0;
                        fps_window_start = Instant::now();
                    }
                }
            })?;

        Ok(Self {
            metrics,
            stop_flag,
            worker: Some(worker),
        })
    }

    pub fn metrics(&self) -> Arc<Mutex<UdpVideoMetrics>> {
        Arc::clone(&self.metrics)
    }
}

impl Drop for UdpVideoReceiver {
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

    fn make_rtp(seq: u16, payload: &[u8]) -> Vec<u8> {
        let mut pkt = vec![
            0x80, 0x60, // V=2, PT=96
            (seq >> 8) as u8,
            (seq & 0xFF) as u8,
            0, 0, 0, 1, // Timestamp
            0x12, 0x34, 0x56, 0x78, // SSRC
        ];
        pkt.extend_from_slice(payload);
        pkt
    }

    #[test]
    fn test_h264_single_nal_and_sps() {
        let mut dep = RtpDepacketizer::new(VideoCodec::H264);
        let mut out = Vec::new();
        // SPS (NAL type 7)
        let pkt = make_rtp(1, &[0x67, 0x42, 0x00, 0x1E]);
        dep.push_rtp_packet(&pkt, 1000, |n| out.push(n));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_codec_config);
        assert!(!out[0].is_keyframe);
        assert_eq!(&out[0].data[..4], &ANNEX_B_START_CODE);
        assert_eq!(&out[0].data[4..], &[0x67, 0x42, 0x00, 0x1E]);
    }

    #[test]
    fn test_h264_fua_reassembly_idr() {
        let mut dep = RtpDepacketizer::new(VideoCodec::H264);
        let mut out = Vec::new();
        // FU-A start (IDR type 5, NRI=3 -> orig_hdr = 0x65)
        let p1 = make_rtp(10, &[0x7C, 0x85, 0xAA, 0xBB]);
        let p2 = make_rtp(11, &[0x7C, 0x45, 0xCC, 0xDD]);
        dep.push_rtp_packet(&p1, 2000, |n| out.push(n));
        assert!(out.is_empty());
        dep.push_rtp_packet(&p2, 2000, |n| out.push(n));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_keyframe);
        assert_eq!(out[0].data, vec![0, 0, 0, 1, 0x65, 0xAA, 0xBB, 0xCC, 0xDD]);
    }

    #[test]
    fn test_h264_fua_drop_on_seq_gap() {
        let mut dep = RtpDepacketizer::new(VideoCodec::H264);
        let mut out = Vec::new();
        let p1 = make_rtp(10, &[0x7C, 0x85, 0xAA]);
        // Seq 11 manquant -> Seq 12 ne doit pas émettre un NAL corrompu
        let p3 = make_rtp(12, &[0x7C, 0x45, 0xCC]);
        dep.push_rtp_packet(&p1, 2000, |n| out.push(n));
        dep.push_rtp_packet(&p3, 2000, |n| out.push(n));
        assert!(out.is_empty());
        assert_eq!(dep.dropped_packets, 1);
    }

    #[test]
    fn test_h265_fu_reassembly_idr() {
        let mut dep = RtpDepacketizer::new(VideoCodec::H265);
        let mut out = Vec::new();
        // FU header (type 49 -> 49<<1 = 0x62), orig_type = 19 (IDR_W_RADL -> 19<<1 = 0x26)
        let p1 = make_rtp(1, &[0x62, 0x01, 0x80 | 19, 0x11, 0x22]);
        let p2 = make_rtp(2, &[0x62, 0x01, 0x40 | 19, 0x33, 0x44]);
        dep.push_rtp_packet(&p1, 3000, |n| out.push(n));
        dep.push_rtp_packet(&p2, 3000, |n| out.push(n));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_keyframe);
        assert_eq!(out[0].data, vec![0, 0, 0, 1, 0x26, 0x01, 0x11, 0x22, 0x33, 0x44]);
    }

    #[test]
    fn test_annex_b_framer_reassembles_chunked_ruby_stream() {
        let mut framer = AnnexBFramer::new(VideoCodec::H264);
        let mut out = Vec::new();
        // Flux brut coupé en deux morceaux au milieu d'un SPS et d'un IDR
        let chunk1 = [0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00];
        let chunk2 = [0x1E, 0x00, 0x00, 0x00, 0x01, 0x65, 0xAA, 0xBB, 0x00, 0x00, 0x00, 0x01, 0x41];
        framer.push_chunk(&chunk1, 1000, |n| out.push(n));
        assert!(out.is_empty());
        framer.push_chunk(&chunk2, 2000, |n| out.push(n));
        assert_eq!(out.len(), 2);
        assert!(out[0].is_codec_config);
        assert_eq!(out[0].data, vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E]);
        assert!(out[1].is_keyframe);
        assert_eq!(out[1].data, vec![0, 0, 0, 1, 0x65, 0xAA, 0xBB]);
        // Le dernier NAL (P-frame 0x41) est émis immédiatement via flush_pending
        assert!(framer.flush_pending(2000, |n| out.push(n)));
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].data, vec![0, 0, 0, 1, 0x41]);
        assert!(!framer.flush_pending(2000, |n| out.push(n)));
    }
}
