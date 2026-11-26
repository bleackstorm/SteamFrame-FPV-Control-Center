use crate::telemetry_osd::VrMenuPage;
use std::time::{Duration, Instant};

pub const RADXA_WIFI_CHANNELS: &[u16] = &[36, 40, 44, 48, 149, 153, 157, 161, 165];

#[derive(Debug, Clone)]
pub struct VrMenuState {
    pub open: bool,
    pub page: VrMenuPage,
    pub selected_idx: usize,
    pub wifi_channel: u16,
    pub radxa_vrx_ip: String,
    pub quit_confirm_until: Option<Instant>,
    pub feedback: Option<(&'static str, bool, Instant)>,
}

impl Default for VrMenuState {
    fn default() -> Self {
        Self {
            open: false,
            page: VrMenuPage::Main,
            selected_idx: 0,
            wifi_channel: 161,
            radxa_vrx_ip: "192.168.1.1".to_string(),
            quit_confirm_until: None,
            feedback: None,
        }
    }
}

impl VrMenuState {
    pub fn set_feedback(&mut self, msg: &'static str, is_err: bool) {
        self.feedback = Some((msg, is_err, Instant::now() + Duration::from_millis(2000)));
    }

    pub fn active_feedback(&self) -> Option<(&'static str, bool)> {
        match self.feedback {
            Some((msg, is_err, until)) if Instant::now() < until => Some((msg, is_err)),
            _ => None,
        }
    }

    pub fn quit_confirm_pending(&self) -> bool {
        self.quit_confirm_until
            .map(|u| Instant::now() < u)
            .unwrap_or(false)
    }

    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
        self.page = VrMenuPage::Main;
        self.selected_idx = 0;
        self.quit_confirm_until = None;
        if self.open {
            self.feedback = None;
        }
        self.open
    }

    /// Retourne `true` si le menu reste ouvert, `false` s'il a été fermé.
    pub fn back(&mut self) -> bool {
        if !self.open {
            return false;
        }
        self.quit_confirm_until = None;
        if self.page == VrMenuPage::Advanced {
            self.page = VrMenuPage::Main;
            self.selected_idx = 6;
            self.feedback = None;
            true
        } else {
            self.open = false;
            false
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if !self.open {
            return;
        }
        self.quit_confirm_until = None;
        let count = self.page.item_count() as isize;
        self.selected_idx = (self.selected_idx as isize + delta).rem_euclid(count) as usize;
    }

    pub fn cycle_wifi_channel(&mut self, step: i32) {
        let cur_pos = RADXA_WIFI_CHANNELS
            .iter()
            .position(|&c| c == self.wifi_channel)
            .unwrap_or(RADXA_WIFI_CHANNELS.len() - 2);
        let next_pos = (cur_pos as isize + step as isize)
            .rem_euclid(RADXA_WIFI_CHANNELS.len() as isize) as usize;
        self.wifi_channel = RADXA_WIFI_CHANNELS[next_pos];
        self.set_feedback("A/CROIX POUR APPLIQUER", false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vr_menu_state_navigation_and_back() {
        let mut st = VrMenuState::default();
        assert!(!st.open);
        assert!(st.toggle());
        assert_eq!(st.selected_idx, 0);

        // Wrap-around vers le bas / le haut
        st.move_selection(-1);
        assert_eq!(st.selected_idx, VrMenuPage::Main.item_count() - 1);
        st.move_selection(1);
        assert_eq!(st.selected_idx, 0);

        // Sous-menu Avancé -> Retour revient sur Main(6) sans fermer
        st.page = VrMenuPage::Advanced;
        st.selected_idx = 2;
        assert!(st.back());
        assert!(st.open);
        assert_eq!(st.page, VrMenuPage::Main);
        assert_eq!(st.selected_idx, 6);

        // Second back ferme le menu
        assert!(!st.back());
        assert!(!st.open);
    }

    #[test]
    fn test_vr_menu_wifi_channel_cycle() {
        let mut st = VrMenuState::default();
        assert_eq!(st.wifi_channel, 161);
        st.cycle_wifi_channel(1);
        assert_eq!(st.wifi_channel, 165);
        st.cycle_wifi_channel(1);
        assert_eq!(st.wifi_channel, 36);
        st.cycle_wifi_channel(-1);
        assert_eq!(st.wifi_channel, 165);
    }
}
