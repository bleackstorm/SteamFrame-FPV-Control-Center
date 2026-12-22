use crate::control_source::ControlSource;
use crate::nomad_elrs::{CRSF_CHANNEL_MAX, CRSF_CHANNEL_MID, CRSF_CHANNEL_MIN};

// Plages de gaz progressives identiques au firmware RP2350 (g29_crsf.ino) — WLToys 144010
pub const GAZ_AVANT_MIN: u16 = 1105;
pub const GAZ_AVANT_MAX_PAR_VITESSE: [u16; 3] = [
    1160, // 1ère vitesse (Manœuvre)
    1250, // 2ème vitesse (Normale)
    1400, // 3ème vitesse (Rapide)
];
pub const GAZ_ARRIERE_MIN: u16 = 875;
pub const GAZ_ARRIERE_MAX: u16 = 750;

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

/// Normalise une gâchette [0.0..1.0] avec zone morte, courbe expo cubique [0.0..0.8] et multiplicateur
/// de vitesse (ex. 0.5 en mode Précision/Rampant), puis calcule le canal gaz CRSF selon la boîte séquentielle.
pub fn throttle_to_crsf_curved(
    throttle_norm: f32,
    deadzone: f32,
    expo: f32,
    speed_scale: f32,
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
    let e = if expo.is_finite() {
        expo.clamp(0.0, 0.8)
    } else {
        0.0
    };
    let scale = if speed_scale.is_finite() {
        speed_scale.clamp(0.25, 1.0)
    } else {
        1.0
    };
    let curved = (active * (1.0 - e + e * active * active) * scale).clamp(0.0, 1.0);
    let pct = (curved * 100.0).round() as u8;

    if !armed || curved <= 0.0 || gear == 0 {
        return (pct, CRSF_CHANNEL_MID);
    }

    let s = limits.sanitized();
    let crsf = if gear == -1 {
        let span = s.reverse_min as f32 - s.reverse_max as f32;
        (s.reverse_min as f32 - curved * span).round() as u16
    } else if (1..=3).contains(&gear) {
        let max_v = s.forward_max[(gear - 1) as usize];
        let span = max_v as f32 - s.forward_min as f32;
        (s.forward_min as f32 + curved * span).round() as u16
    } else {
        CRSF_CHANNEL_MID
    };

    (pct, crsf.clamp(CRSF_CHANNEL_MIN, CRSF_CHANNEL_MAX))
}

/// Normalise une gâchette [0.0..1.0] avec zone morte et calcule le canal gaz CRSF selon la boîte séquentielle.
pub fn throttle_to_crsf(
    throttle_norm: f32,
    deadzone: f32,
    armed: bool,
    gear: i8,
    limits: GearSpeedLimits,
) -> (u8, u16) {
    throttle_to_crsf_curved(throttle_norm, deadzone, 0.0, 1.0, armed, gear, limits)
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

pub fn encode_menu_command(open: bool) -> String {
    crate::nomad_elrs::NomadHeadTracker::append_nmea_crc8(if open { "$MENU,1" } else { "$MENU,0" })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_expo_and_crawl_mode_soften_curve() {
        let limits = GearSpeedLimits::default();
        let (pct_lin, crsf_lin) = throttle_to_crsf_curved(0.5, 0.0, 0.0, 1.0, true, 3, limits);
        let (pct_expo, crsf_expo) = throttle_to_crsf_curved(0.5, 0.0, 0.5, 1.0, true, 3, limits);
        let (pct_crawl, crsf_crawl) = throttle_to_crsf_curved(1.0, 0.0, 0.0, 0.5, true, 3, limits);

        assert_eq!(pct_lin, 50);
        // Avec expo 0.5 à mi-course : 0.5 * (0.5 + 0.5 * 0.25) = 0.3125 -> 31 %
        assert_eq!(pct_expo, 31);
        assert!(crsf_expo < crsf_lin);
        // Mode Précision (50 %) plein gaz -> moitié de la course
        assert_eq!(pct_crawl, 50);
        assert_eq!(crsf_crawl, crsf_lin);
    }
}
