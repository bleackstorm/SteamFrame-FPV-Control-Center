//! Trait d'abstraction matériel pour les contrôleurs / manettes (`GamepadBackend`).
//!
//! Permet d'isoler les backends Linux (`hidraw` Ibex natif + `evdev`) du cœur temps réel
//! `SteamControllerWorker` et facilite l'ajout futur d'un backend Windows/macOS (`gilrs`/`hidapi`)
//! ou d'un `MockGamepad` pour les tests.

#[cfg(target_os = "linux")]
use super::hidraw_ibex::OpenGamepad;
use anyhow::Result;

pub(super) trait GamepadBackend: Send {
    fn is_evdev(&self) -> bool;
    fn name(&self) -> &str;
    fn path(&self) -> &str;
    fn summary_log(&self) -> String;
    fn set_rumble(&mut self, left: u16, right: u16);
    fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()>;
    fn steer_norm(&self) -> f32;
    fn stick_y_norm(&self) -> f32;
    fn throttle_norm(&self) -> f32;
    fn brake_norm(&self) -> f32;
    fn clutch_pressed(&self) -> bool;
    fn is_input_stale(&self) -> bool;
}

#[cfg(target_os = "linux")]
impl GamepadBackend for OpenGamepad {
    fn is_evdev(&self) -> bool {
        OpenGamepad::is_evdev(self)
    }

    fn name(&self) -> &str {
        OpenGamepad::name(self)
    }

    fn path(&self) -> &str {
        OpenGamepad::path(self)
    }

    fn summary_log(&self) -> String {
        OpenGamepad::summary_log(self)
    }

    fn set_rumble(&mut self, left: u16, right: u16) {
        OpenGamepad::set_rumble(self, left, right)
    }

    fn poll_events(&mut self, out_pressed_keys: &mut Vec<u16>) -> Result<()> {
        OpenGamepad::poll_events(self, out_pressed_keys)
    }

    fn steer_norm(&self) -> f32 {
        OpenGamepad::steer_norm(self)
    }

    fn stick_y_norm(&self) -> f32 {
        OpenGamepad::stick_y_norm(self)
    }

    fn throttle_norm(&self) -> f32 {
        OpenGamepad::throttle_norm(self)
    }

    fn brake_norm(&self) -> f32 {
        OpenGamepad::brake_norm(self)
    }

    fn clutch_pressed(&self) -> bool {
        OpenGamepad::clutch_pressed(self)
    }

    fn is_input_stale(&self) -> bool {
        OpenGamepad::is_input_stale(self)
    }
}

/// Ouvre le meilleur contrôleur disponible sur l'OS courant.
pub(super) fn open_best_backend(override_path: Option<&str>) -> Option<Box<dyn GamepadBackend>> {
    #[cfg(target_os = "linux")]
    {
        OpenGamepad::open_best(override_path).map(|gp| Box::new(gp) as Box<dyn GamepadBackend>)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = override_path;
        None
    }
}

/// Tente une promotion à chaud vers le backend natif HIDRAW Ibex (Linux uniquement).
pub(super) fn open_ibex_backend(override_path: Option<&str>) -> Option<Box<dyn GamepadBackend>> {
    #[cfg(target_os = "linux")]
    {
        OpenGamepad::open_ibex_only(override_path).map(|gp| Box::new(gp) as Box<dyn GamepadBackend>)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = override_path;
        None
    }
}
