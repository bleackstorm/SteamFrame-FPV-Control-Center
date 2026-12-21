use crate::config::VehicleProfile;
use crate::dvr::{scan_recordings, RecordingEntry};
use crate::engine::radxa_ssh::{VtxTxPowerMode, VTX_TX_POWER_PRESETS};
use crate::telemetry_osd::{VrMenuPage, VR_MENU_REC_HEADER_COUNT, VR_MENU_REC_SLOTS};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const RADXA_WIFI_CHANNELS: &[u16] = &[36, 40, 44, 48, 149, 153, 157, 161, 165];

#[derive(Debug, Clone)]
pub struct VrMenuState {
    pub open: bool,
    pub page: VrMenuPage,
    pub selected_idx: usize,
    pub profiles: Vec<VehicleProfile>,
    pub profile_idx: usize,
    pub wifi_channel: u16,
    pub vtx_tx_power: VtxTxPowerMode,
    pub radxa_vrx_ip: String,
    pub quit_confirm_until: Option<Instant>,
    pub feedback: Option<(String, bool, Instant)>,
    pub recordings: Vec<RecordingEntry>,
    pub rec_scroll: usize,
    pub rec_delete_mode: bool,
    pub rec_delete_confirm: Option<(PathBuf, Instant)>,
}

impl Default for VrMenuState {
    fn default() -> Self {
        Self {
            open: false,
            page: VrMenuPage::Main,
            selected_idx: 0,
            profiles: VehicleProfile::builtin_presets(),
            profile_idx: 0,
            wifi_channel: 161,
            vtx_tx_power: VtxTxPowerMode::default(),
            radxa_vrx_ip: "192.168.1.1".to_string(),
            quit_confirm_until: None,
            feedback: None,
            recordings: Vec::new(),
            rec_scroll: 0,
            rec_delete_mode: false,
            rec_delete_confirm: None,
        }
    }
}

impl VrMenuState {
    pub fn set_feedback(&mut self, msg: impl Into<String>, is_err: bool) {
        self.feedback = Some((msg.into(), is_err, Instant::now() + Duration::from_millis(2000)));
    }

    pub fn active_feedback(&self) -> Option<(&str, bool)> {
        match &self.feedback {
            Some((msg, is_err, until)) if Instant::now() < *until => Some((msg.as_str(), *is_err)),
            _ => None,
        }
    }

    pub fn refresh_profiles(&mut self, active_name: &str) {
        let all = VehicleProfile::list_all();
        if !all.is_empty() {
            self.profiles = all;
        }
        if !active_name.is_empty() {
            if let Some(pos) = self
                .profiles
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(active_name))
            {
                self.profile_idx = pos;
                return;
            }
        }
        if self.profile_idx >= self.profiles.len() {
            self.profile_idx = 0;
        }
    }

    pub fn selected_profile(&self) -> Option<&VehicleProfile> {
        self.profiles.get(self.profile_idx)
    }

    pub fn selected_profile_name(&self) -> &str {
        self.selected_profile()
            .map(|p| p.name.as_str())
            .unwrap_or("DEFAUT")
    }

    pub fn cycle_profile(&mut self, step: i32) {
        if self.profiles.is_empty() {
            return;
        }
        let len = self.profiles.len() as isize;
        self.profile_idx = (self.profile_idx as isize + step as isize).rem_euclid(len) as usize;
        self.set_feedback("A/CROIX POUR APPLIQUER", false);
    }

    pub fn quit_confirm_pending(&self) -> bool {
        self.quit_confirm_until
            .map(|u| Instant::now() < u)
            .unwrap_or(false)
    }

    pub fn rec_delete_confirm_pending(&self, path: &Path) -> bool {
        self.rec_delete_confirm
            .as_ref()
            .map(|(p, until)| p == path && Instant::now() < *until)
            .unwrap_or(false)
    }

    pub fn refresh_recordings(&mut self, dir: &str, active_filename: Option<&str>) {
        if let Ok(list) = scan_recordings(dir, active_filename) {
            self.recordings = list;
        }
        let max_items = VR_MENU_REC_HEADER_COUNT + self.recordings.len();
        if self.page == VrMenuPage::Recordings && self.selected_idx >= max_items {
            self.selected_idx = max_items.saturating_sub(1);
        }
        self.sync_rec_scroll();
    }

    pub fn current_item_count(&self) -> usize {
        match self.page {
            VrMenuPage::Recordings => VR_MENU_REC_HEADER_COUNT + self.recordings.len(),
            _ => self.page.item_count(),
        }
    }

    pub fn sync_rec_scroll(&mut self) {
        if self.recordings.len() <= VR_MENU_REC_SLOTS {
            self.rec_scroll = 0;
            return;
        }
        let max_scroll = self.recordings.len() - VR_MENU_REC_SLOTS;
        self.rec_scroll = self.rec_scroll.min(max_scroll);
        if self.selected_idx >= VR_MENU_REC_HEADER_COUNT {
            let rec_idx = self.selected_idx - VR_MENU_REC_HEADER_COUNT;
            if rec_idx < self.rec_scroll {
                self.rec_scroll = rec_idx;
            } else if rec_idx >= self.rec_scroll + VR_MENU_REC_SLOTS {
                self.rec_scroll = (rec_idx + 1 - VR_MENU_REC_SLOTS).min(max_scroll);
            }
        }
    }

    pub fn visual_selected_idx(&self) -> usize {
        match self.page {
            VrMenuPage::Recordings => {
                if self.selected_idx < VR_MENU_REC_HEADER_COUNT {
                    self.selected_idx
                } else {
                    let rec_idx = self.selected_idx - VR_MENU_REC_HEADER_COUNT;
                    VR_MENU_REC_HEADER_COUNT + rec_idx.saturating_sub(self.rec_scroll)
                }
            }
            _ => self.selected_idx % self.page.item_count(),
        }
    }

    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
        self.page = VrMenuPage::Main;
        self.selected_idx = 0;
        self.quit_confirm_until = None;
        self.rec_delete_mode = false;
        self.rec_delete_confirm = None;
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
        self.rec_delete_mode = false;
        self.rec_delete_confirm = None;
        match self.page {
            VrMenuPage::Display => {
                self.page = VrMenuPage::Main;
                self.selected_idx = 4;
                self.feedback = None;
                true
            }
            VrMenuPage::Driving => {
                self.page = VrMenuPage::Main;
                self.selected_idx = 5;
                self.feedback = None;
                true
            }
            VrMenuPage::Recordings => {
                self.page = VrMenuPage::Main;
                self.selected_idx = 6;
                self.feedback = None;
                true
            }
            VrMenuPage::System => {
                self.page = VrMenuPage::Main;
                self.selected_idx = 7;
                self.feedback = None;
                true
            }
            VrMenuPage::Main => {
                self.open = false;
                false
            }
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if !self.open {
            return;
        }
        self.quit_confirm_until = None;
        self.rec_delete_mode = false;
        self.rec_delete_confirm = None;
        let count = self.current_item_count().max(1) as isize;
        self.selected_idx = (self.selected_idx as isize + delta).rem_euclid(count) as usize;
        if self.page == VrMenuPage::Recordings {
            self.sync_rec_scroll();
        }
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

    pub fn cycle_vtx_tx_power(&mut self, step: i32) {
        let cur_pos = VTX_TX_POWER_PRESETS
            .iter()
            .position(|&m| m == self.vtx_tx_power)
            .unwrap_or(2);
        let next_pos = (cur_pos as isize + step as isize)
            .rem_euclid(VTX_TX_POWER_PRESETS.len() as isize) as usize;
        self.vtx_tx_power = VTX_TX_POWER_PRESETS[next_pos];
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

        // Sous-menu Affichage -> Retour revient sur Main(4) sans fermer
        st.page = VrMenuPage::Display;
        st.selected_idx = 2;
        assert!(st.back());
        assert!(st.open);
        assert_eq!(st.page, VrMenuPage::Main);
        assert_eq!(st.selected_idx, 4);

        // Sous-menu Pilotage -> Retour revient sur Main(5) sans fermer
        st.page = VrMenuPage::Driving;
        st.selected_idx = 3;
        assert!(st.back());
        assert!(st.open);
        assert_eq!(st.page, VrMenuPage::Main);
        assert_eq!(st.selected_idx, 5);

        // Sous-menu Enregistrements -> Retour revient sur Main(6) sans fermer
        st.page = VrMenuPage::Recordings;
        st.selected_idx = 1;
        assert!(st.back());
        assert!(st.open);
        assert_eq!(st.page, VrMenuPage::Main);
        assert_eq!(st.selected_idx, 6);

        // Sous-menu Système -> Retour revient sur Main(7) sans fermer
        st.page = VrMenuPage::System;
        st.selected_idx = 1;
        assert!(st.back());
        assert!(st.open);
        assert_eq!(st.page, VrMenuPage::Main);
        assert_eq!(st.selected_idx, 7);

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

    #[test]
    fn test_vr_menu_profile_cycle_and_refresh() {
        let mut st = VrMenuState::default();
        assert!(!st.profiles.is_empty());
        let count = st.profiles.len();
        let first = st.selected_profile_name().to_string();
        st.cycle_profile(1);
        assert_eq!(st.profile_idx, 1 % count);
        assert!(st.active_feedback().is_some());
        st.cycle_profile(-1);
        assert_eq!(st.selected_profile_name(), first);

        st.refresh_profiles("Buggy 4S");
        assert_eq!(st.selected_profile_name(), "Buggy 4S");
    }
}
