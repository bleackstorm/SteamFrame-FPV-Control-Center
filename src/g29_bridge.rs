pub use fpv_core::g29_bridge::*;

impl FpvControlTarget for crate::engine::EngineControlHandle {
    fn active_control_source(&self) -> crate::controller::ControlSource {
        self.active_control_source()
    }
    fn is_vr_menu_open(&self) -> bool {
        self.is_vr_menu_open()
    }
    fn toggle_vr_menu(&self) -> bool {
        self.toggle_vr_menu()
    }
    fn close_vr_menu(&self) -> bool {
        self.close_vr_menu()
    }
    fn vr_menu_move(&self, delta: i32) {
        self.vr_menu_move(delta as isize);
    }
    fn vr_menu_adjust(&self, delta: i32) {
        self.vr_menu_adjust(delta);
    }
    fn vr_menu_activate(&self) {
        self.vr_menu_activate();
    }
    fn request_recenter(&self) {
        self.request_recenter();
    }
    fn toggle_dvr(&self) -> bool {
        self.toggle_dvr()
    }
    fn toggle_telemetry(&self) -> bool {
        self.toggle_telemetry()
    }
    fn cycle_projection_mode(&self) -> &'static str {
        self.cycle_projection_mode()
    }
    fn adjust_head_trim(&self, pan_delta_deg: f32, tilt_delta_deg: f32) {
        self.adjust_head_trim(pan_delta_deg, tilt_delta_deg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    #[test]
    fn test_vr_menu_g29_navigation() {
        let engine = crate::engine::FpvEngineController::new(true, true);
        let ctrl = engine.control_handle();
        let state = Arc::new(Mutex::new(G29State::default()));

        assert!(!ctrl.is_vr_menu_open());
        G29BridgeReceiver::process_line("$G29_EVT,BTN=OPTIONS", &state, Some(&ctrl), None);
        assert!(ctrl.is_vr_menu_open());

        // Index 0 : PROFIL VEHICULE -> flèche droite parcourt, Cross applique
        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_RIGHT", &state, Some(&ctrl), None);
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CROSS", &state, Some(&ctrl), None);

        // Descendre 3 fois (0 -> 3 : PROJECTION VR) puis flèche droite (DOME 140 -> CYL 140)
        for _ in 0..3 {
            G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        }
        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_RIGHT", &state, Some(&ctrl), None);
        let data = ctrl.vr_menu_render_data().unwrap();
        assert_eq!(data.page, crate::telemetry_osd::VrMenuPage::Main);
        assert_eq!(data.selected_idx, 3);
        assert_eq!(data.projection_label, "CYL 140");
        assert_eq!(data.app_version, env!("CARGO_PKG_VERSION"));
        assert!(data.update_label.as_str().contains(env!("CARGO_PKG_VERSION")));

        // Descendre 4 fois (3 -> 7 : ENREGISTREMENTS) -> ouvrir sous-page Enregistrements -> revenir avec Circle
        for _ in 0..4 {
            G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        }
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CROSS", &state, Some(&ctrl), None);
        assert_eq!(
            ctrl.vr_menu_render_data().unwrap().page,
            crate::telemetry_osd::VrMenuPage::Recordings
        );
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CIRCLE", &state, Some(&ctrl), None);
        assert_eq!(
            ctrl.vr_menu_render_data().unwrap().page,
            crate::telemetry_osd::VrMenuPage::Main
        );
        assert_eq!(ctrl.vr_menu_render_data().unwrap().selected_idx, 7);

        // Descendre 2 fois (7 -> 9 : REGLAGES AVANCES), tester Ancrage VR (HEAD -> WORLD), puis revenir au menu principal avec Circle
        for _ in 0..2 {
            G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        }
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CROSS", &state, Some(&ctrl), None);
        assert_eq!(
            ctrl.vr_menu_render_data().unwrap().page,
            crate::telemetry_osd::VrMenuPage::Advanced
        );
        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_RIGHT", &state, Some(&ctrl), None);
        assert_eq!(ctrl.vr_menu_render_data().unwrap().vr_lock_label, "WORLD");
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CIRCLE", &state, Some(&ctrl), None);
        assert!(ctrl.is_vr_menu_open());
        assert_eq!(
            ctrl.vr_menu_render_data().unwrap().page,
            crate::telemetry_osd::VrMenuPage::Main
        );

        // Double confirmation sur Quitter l'App (index 11, après MISE A JOUR à index 10)
        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CROSS", &state, Some(&ctrl), None);
        assert!(!ctrl.is_exit_requested());
        assert!(ctrl.vr_menu_render_data().unwrap().quit_confirm_pending);
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CROSS", &state, Some(&ctrl), None);
        assert!(ctrl.is_exit_requested());
        assert!(!ctrl.is_vr_menu_open());
    }

    #[test]
    fn test_vr_menu_g29_navigation_while_steam_controller_is_active() {
        let engine = crate::engine::FpvEngineController::new(true, true);
        let ctrl = engine.control_handle();
        ctrl.set_control_source(crate::controller::ControlSource::SteamController)
            .unwrap();
        let state = Arc::new(Mutex::new(G29State::default()));

        // Hors menu, un raccourci cockpit G29 (ex. TRIANGLE = OSD) est ignoré quand le Steam Controller est actif
        G29BridgeReceiver::process_line("$G29_EVT,BTN=TRIANGLE", &state, Some(&ctrl), None);
        assert_eq!(state.lock().active_toast(), None);

        // En revanche, le G29 peut ouvrir et naviguer dans le Menu VR en parallèle
        G29BridgeReceiver::process_line("$G29_EVT,BTN=OPTIONS", &state, Some(&ctrl), None);
        assert!(ctrl.is_vr_menu_open());

        G29BridgeReceiver::process_line("$G29_EVT,BTN=DPAD_DOWN", &state, Some(&ctrl), None);
        assert_eq!(ctrl.vr_menu_render_data().unwrap().selected_idx, 1);

        // Bascule vers G29 depuis le Menu VR (index 1 : SOURCE CONTROLE)
        G29BridgeReceiver::process_line("$G29_EVT,BTN=CROSS", &state, Some(&ctrl), None);
        assert_eq!(
            ctrl.active_control_source(),
            crate::controller::ControlSource::G29
        );

        G29BridgeReceiver::process_line("$G29_EVT,BTN=CIRCLE", &state, Some(&ctrl), None);
        assert!(!ctrl.is_vr_menu_open());
    }
}
