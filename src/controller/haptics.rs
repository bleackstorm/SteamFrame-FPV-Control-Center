use super::types::IBEX_RUMBLE_REPORT_ID;
use std::time::Instant;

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
    pub(super) origin: Instant,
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

