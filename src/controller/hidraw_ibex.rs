use super::evdev_reader::{find_steam_controller_device, AxisRange, OpenEvdevGamepad};
use super::haptics::encode_ibex_rumble_report;
use super::types::*;
use anyhow::{anyhow, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::thread;
use std::time::{Duration, Instant};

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
    (2, 0x40, BTN_START),  // Menu / Start (Menu VR)
    (2, 0x80, BTN_GRIPR),  // R4 Grip (Rapport +)
    // Byte 3
    (3, 0x02, BTN_TR),         // RB (Rapport +)
    (3, 0x04, BTN_DPAD_DOWN),  // D-Pad Bas
    (3, 0x08, BTN_DPAD_RIGHT), // D-Pad Droite
    (3, 0x10, BTN_DPAD_LEFT),  // D-Pad Gauche
    (3, 0x20, BTN_DPAD_UP),    // D-Pad Haut
    (3, 0x40, BTN_SELECT),     // View / Select (ARM)
    // Byte 4
    (4, 0x01, BTN_MODE),  // Steam (Tare HT)
    (4, 0x02, BTN_GRIPL), // L4 Grip (Rapport -)
    (4, 0x08, BTN_TL),    // LB (Rapport -)
];

pub(super) struct IbexParsedReport {
    pub(super) steer_raw: i32,    // -32767..=32767
    pub(super) stick_y_raw: i32,  // -32767..=32767 (+ = haut)
    pub(super) throttle_raw: i32, // 0..=32767
    pub(super) brake_raw: i32,    // 0..=32767
    pub(super) clutch_pressed: bool,
    pub(super) btn_bytes: [u8; 4], // report[2..6]
}

pub(super) fn parse_ibex_hidraw_report(data: &[u8]) -> Option<IbexParsedReport> {
    let valid_usb_puck = data.len() >= IBEX_REPORT_LEN && data[0] == IBEX_REPORT_ID;
    let valid_bluetooth = data.len() >= IBEX_BT_REPORT_LEN && data[0] == IBEX_BT_REPORT_ID;
    if !valid_usb_puck && !valid_bluetooth {
        return None;
    }
    let brake_raw = i16::from_le_bytes([data[6], data[7]]).max(0) as i32;
    let throttle_raw = i16::from_le_bytes([data[8], data[9]]).max(0) as i32;
    let steer_raw = (i16::from_le_bytes([data[10], data[11]]) as i32).max(-32767);
    let stick_y_raw = (i16::from_le_bytes([data[12], data[13]]) as i32).max(-32767);
    let btn_bytes = [data[2], data[3], data[4], data[5]];
    let clutch_pressed = (data[4] & 0x04) != 0; // BTN_GRIPL2 (L5)

    Some(IbexParsedReport {
        steer_raw,
        stick_y_raw,
        throttle_raw,
        brake_raw,
        clutch_pressed,
        btn_bytes,
    })
}

pub(super) struct OpenIbexHidraw {
    file: File,
    writable: bool,
    name: String,
    path: String,
    vendor: u16,
    product: u16,
    steer_axis: AxisRange,
    stick_y_axis: AxisRange,
    throttle_axis: AxisRange,
    brake_axis: AxisRange,
    clutch_pressed: bool,
    prev_btn_bytes: [u8; 4],
    last_report_at: Instant,
}

impl OpenIbexHidraw {
    pub(super) fn is_ibex_pid(pid: u16) -> bool {
        matches!(pid, 0x1302..=0x1305)
    }

    pub(super) fn parse_hid_id(uevent: &str) -> Option<(u16, u16, String)> {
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

    pub(super) fn probe_single(
        path: &str,
        name: String,
        vendor: u16,
        product: u16,
        max_attempts: usize,
    ) -> Option<Self> {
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
        let attempts = max_attempts.max(1);
        // Sonde brève : USB/Puck diffuse 0x42 (54 o), Bluetooth diffuse 0x45 (46 o)
        for attempt in 0..attempts {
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
                        stick_y_axis: AxisRange::centered(-32767, 32767, parsed.stick_y_raw),
                            throttle_axis: AxisRange::centered(0, 32767, parsed.throttle_raw),
                            brake_axis: AxisRange::centered(0, 32767, parsed.brake_raw),
                            clutch_pressed: parsed.clutch_pressed,
                            prev_btn_bytes: parsed.btn_bytes,
                            last_report_at: Instant::now(),
                        });
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if attempt + 1 < attempts {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                Err(_) => return None,
            }
        }
        None
    }

    pub(super) fn set_rumble(&mut self, left: u16, right: u16) {
        if !self.writable {
            return;
        }
        let report = encode_ibex_rumble_report(left, right);
        let _ = self.file.write(&report);
    }

    pub(super) fn find_and_open(override_path: Option<&str>) -> Option<Self> {
        Self::find_and_open_with_attempts(override_path, 15)
    }

    /// Sonde rapide (≤ 10 ms) utilisée lors des rescans périodiques de promotion à chaud
    /// `evdev -> HIDRAW Ibex` afin de ne pas bloquer la boucle worker si un nœud BT est en veille.
    pub(super) fn find_and_open_fast(override_path: Option<&str>) -> Option<Self> {
        Self::find_and_open_with_attempts(override_path, 2)
    }

    fn find_and_open_with_attempts(
        override_path: Option<&str>,
        max_attempts: usize,
    ) -> Option<Self> {
        if let Some(path) = override_path {
            let trimmed = path.trim();
            if trimmed.contains("hidraw") {
                return Self::probe_single(
                    trimmed,
                    format!("Steam Controller ({})", trimmed),
                    VALVE_VENDOR_ID,
                    0x1304,
                    max_attempts,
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
            if let Some(opened) = Self::probe_single(&dev_path, hid_name, vid, pid, max_attempts) {
                return Some(opened);
            }
        }
        None
    }

    pub(super) fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
        let mut buf = [0u8; 64];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => return Err(anyhow!("EOF hidraw (manette déconnectée)")),
                Ok(n) => {
                    if let Some(parsed) = parse_ibex_hidraw_report(&buf[..n]) {
                        self.last_report_at = Instant::now();
                        self.steer_axis.current = parsed.steer_raw;
                        self.stick_y_axis.current = parsed.stick_y_raw;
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
                "Timeout HIDRAW ({} ms sans trame 0x42/0x45 — manette en veille ou éteinte)",
                IBEX_HIDRAW_TIMEOUT_MS
            ));
        }
        Ok(())
    }
}

pub(super) enum OpenGamepad {
    IbexHidraw(OpenIbexHidraw),
    Evdev(OpenEvdevGamepad),
}

impl OpenGamepad {
    pub(super) fn open_best(override_path: Option<&str>) -> Option<Self> {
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

    pub(super) fn open_ibex_only(override_path: Option<&str>) -> Option<Self> {
        OpenIbexHidraw::find_and_open_fast(override_path).map(Self::IbexHidraw)
    }

    pub(super) fn is_evdev(&self) -> bool {
        matches!(self, Self::Evdev(_))
    }

    pub(super) fn name(&self) -> &str {
        match self {
            Self::IbexHidraw(h) => &h.name,
            Self::Evdev(e) => &e.info.name,
        }
    }

    pub(super) fn path(&self) -> &str {
        match self {
            Self::IbexHidraw(h) => &h.path,
            Self::Evdev(e) => &e.info.path,
        }
    }

    pub(super) fn summary_log(&self) -> String {
        match self {
            Self::IbexHidraw(h) => format!(
                "'{}' sur {} (VID={:04X}, PID={:04X}, mode=HIDRAW Ibex 0x42/0x45 natif, haptique={})",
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

    pub(super) fn set_rumble(&mut self, left: u16, right: u16) {
        if let Self::IbexHidraw(h) = self {
            h.set_rumble(left, right);
        }
    }

    pub(super) fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
        match self {
            Self::IbexHidraw(h) => h.poll_events(out_pressed_keys),
            Self::Evdev(e) => e.poll_events(out_pressed_keys),
        }
    }

    pub(super) fn steer_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.steer_axis.normalized_signed(),
            Self::Evdev(e) => e.steer_axis.normalized_signed(),
        }
    }

    /// Axe vertical du stick gauche normalisé (`+1.0` = haut, `-1.0` = bas).
    pub(super) fn stick_y_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.stick_y_axis.normalized_signed(),
            // Sur Linux evdev, ABS_Y est négatif vers le haut -> on inverse pour +1.0 = haut.
            Self::Evdev(e) => -e.stick_y_axis.normalized_signed(),
        }
    }

    pub(super) fn throttle_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.throttle_axis.normalized_unsigned(),
            Self::Evdev(e) => e.throttle_axis.normalized_unsigned(),
        }
    }

    pub(super) fn brake_norm(&self) -> f32 {
        match self {
            Self::IbexHidraw(h) => h.brake_axis.normalized_unsigned(),
            Self::Evdev(e) => e.brake_axis.normalized_unsigned(),
        }
    }

    pub(super) fn clutch_pressed(&self) -> bool {
        match self {
            Self::IbexHidraw(h) => h.clutch_pressed,
            Self::Evdev(e) => e.clutch_pressed,
        }
    }

    pub(super) fn is_input_stale(&self) -> bool {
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

