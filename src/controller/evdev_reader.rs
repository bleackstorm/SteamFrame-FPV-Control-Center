use super::types::*;
use anyhow::{anyhow, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;

#[derive(Debug, Clone)]
pub(super) struct DetectedEvdevDevice {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) vendor: u16,
    pub(super) product: u16,
    pub(super) has_hat2_triggers: bool,
    pub(super) priority: u8,
}

pub(super) fn sysfs_bitmap_has_bit(text: &str, bit: usize) -> bool {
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

pub(super) fn inspect_sysfs_event_node(event_name: &str) -> Option<DetectedEvdevDevice> {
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
    // Le pad virtuel Steam Input (28DE:11FF "Microsoft X-Box 360 pad") reste présent même manette
    // éteinte : on le place en priorité 0 pour qu'une vraie manette physique passe toujours devant.
    let priority = if vendor == VALVE_VENDOR_ID && product == 0x11ff {
        0
    } else if vendor == VALVE_VENDOR_ID && lower.contains("steam controller") {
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

pub(super) fn find_steam_controller_device(override_path: Option<&str>) -> Option<DetectedEvdevDevice> {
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

pub(super) struct AxisRange {
    min: i32,
    max: i32,
    pub(super) current: i32,
}

impl AxisRange {
    pub(super) fn centered(min: i32, max: i32, val: i32) -> Self {
        Self {
            min,
            max,
            current: val,
        }
    }

    pub(super) fn normalized_signed(&self) -> f32 {
        let span = self.max as f64 - self.min as f64;
        if span <= 0.0 {
            return 0.0;
        }
        let mid = (self.max as f64 + self.min as f64) * 0.5;
        (((self.current as f64 - mid) / (span * 0.5)) as f32).clamp(-1.0, 1.0)
    }

    pub(super) fn normalized_unsigned(&self) -> f32 {
        let span = self.max as f64 - self.min as f64;
        if span <= 0.0 {
            return 0.0;
        }
        (((self.current as f64 - self.min as f64) / span) as f32).clamp(0.0, 1.0)
    }
}

pub(super) struct OpenEvdevGamepad {
    file: File,
    pub(super) info: DetectedEvdevDevice,
    throttle_code: u16,
    brake_code: u16,
    pub(super) steer_axis: AxisRange,
    pub(super) stick_y_axis: AxisRange,
    pub(super) throttle_axis: AxisRange,
    pub(super) brake_axis: AxisRange,
    pub(super) clutch_pressed: bool,
    hat0_x: i32,
    hat0_y: i32,
}

impl OpenEvdevGamepad {
    pub(super) fn open(info: DetectedEvdevDevice) -> Result<Self> {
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
        let stick_y_info = Self::query_abs(&file, ABS_Y).unwrap_or(LinuxInputAbsInfo {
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
            stick_y_axis: AxisRange::centered(
                stick_y_info.minimum,
                stick_y_info.maximum,
                stick_y_info.value,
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
            hat0_x: 0,
            hat0_y: 0,
        })
    }

    pub(super) fn query_abs(file: &File, code: u16) -> Option<LinuxInputAbsInfo> {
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
    pub(super) fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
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
                                } else if ev.code == ABS_Y {
                                    self.stick_y_axis.current = ev.value;
                                } else if ev.code == self.throttle_code {
                                    self.throttle_axis.current = ev.value;
                                } else if ev.code == self.brake_code {
                                    self.brake_axis.current = ev.value;
                                } else if ev.code == ABS_HAT0X {
                                    if ev.value < 0 && self.hat0_x >= 0 {
                                        out_pressed_keys.push(BTN_DPAD_LEFT);
                                    } else if ev.value > 0 && self.hat0_x <= 0 {
                                        out_pressed_keys.push(BTN_DPAD_RIGHT);
                                    }
                                    self.hat0_x = ev.value;
                                } else if ev.code == ABS_HAT0Y {
                                    if ev.value < 0 && self.hat0_y >= 0 {
                                        out_pressed_keys.push(BTN_DPAD_UP);
                                    } else if ev.value > 0 && self.hat0_y <= 0 {
                                        out_pressed_keys.push(BTN_DPAD_DOWN);
                                    }
                                    self.hat0_y = ev.value;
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

