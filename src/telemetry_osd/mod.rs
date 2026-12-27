pub use fpv_core::osd::{
    OsdExtraOptions, OsdOverlay, StackStr, VrMenuPage, VrMenuRecordingItem, VrMenuRenderData,
    VrPlaybackHudData, VR_MENU_REC_HEADER_COUNT, VR_MENU_REC_SLOTS,
};
pub use fpv_core::telemetry::{TelemetryReceiver, TelemetryState};


#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::ControlSource;
    use parking_lot::Mutex;
    use std::fmt::Write as FmtWrite;
    use std::sync::Arc;

    #[test]
    fn test_stack_str_utf8_boundary_truncation() {
        let mut s = StackStr::<3>::new();
        let _ = write!(s, "12°");
        assert_eq!(s.as_str(), "12");

        let mut s4 = StackStr::<4>::new();
        let _ = write!(s4, "12°");
        assert_eq!(s4.as_str(), "12°");
    }

    #[test]
    fn test_render_vr_menu_bounds_and_output() {
        let mut rgba = vec![100u8; 1280 * 720 * 4];
        let mut menu = VrMenuRenderData {
            page: VrMenuPage::Main,
            selected_idx: 0,
            app_version: "0.4.1",
            update_label: StackStr::from_truncated("[ v0.4.1 A JOUR ]"),
            update_state_kind: 2,
            profile_name: StackStr::from_truncated("Buggy 4S"),
            control_source: ControlSource::SteamController,
            head_tracking_on: true,
            telemetry_osd_on: true,
            projection_label: "DOME 140",
            vr_lock_label: "WORLD",
            vr_hud_smoothing_pct: 35,
            screen_distance_m: 1.6,
            screen_offset_x_deg: 0.0,
            screen_offset_y_deg: 4.0,
            vr_osd_scale_pct: 78,
            osd_bg_opacity_pct: 40,
            test_pattern_on: false,
            live_video_test_on: false,
            lens_k1: -0.14,
            camera_fov_deg: 140.0,
            dvr_recording: false,
            passthrough_on: false,
            passthrough_supported: true,
            gear_3_max: 1220,
            vibration_pct: 100,
            audio_alerts_on: true,
            audio_volume_pct: 70,
            wifi_channel: 161,
            vtx_tx_power_label: "15 (APP)",
            quit_confirm_pending: false,
            feedback_msg: Some((StackStr::from_truncated("TARE HT OK"), false)),
            rec_total_count: 1,
            rec_total_size: StackStr::from_truncated("12.4 Mo"),
            rec_scroll: 0,
            rec_visible_count: 1,
            rec_delete_mode: false,
            rec_items: [VrMenuRecordingItem::default(); VR_MENU_REC_SLOTS],
        };
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);
        let center_idx = ((720 / 2) * 1280 + (1280 / 2)) * 4;
        assert_ne!(&rgba[center_idx..center_idx + 3], &[100, 100, 100]);

        menu.page = VrMenuPage::Display;
        menu.selected_idx = 6;
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);

        menu.page = VrMenuPage::Driving;
        menu.selected_idx = 3;
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);

        menu.page = VrMenuPage::System;
        menu.selected_idx = 1;
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);

        menu.page = VrMenuPage::Recordings;
        menu.selected_idx = 4;
        menu.rec_items[0] = VrMenuRecordingItem {
            label: StackStr::from_truncated("fpv_20261220_1000"),
            meta: StackStr::from_truncated("12.4Mo SRT"),
            is_active: false,
            is_replay: false,
            delete_confirm: false,
        };
        OsdOverlay::render_vr_menu(&mut rgba, 1280, 720, &menu);
        OsdOverlay::render_vr_standby_bar(
            &mut rgba,
            1280,
            720,
            false,
            ControlSource::G29,
            false,
            false,
            None,
            Some((77, true)),
        );
        OsdOverlay::render_vr_standby_bar(
            &mut rgba,
            1280,
            720,
            true,
            ControlSource::SteamController,
            false,
            true,
            Some((84, false)),
            Some((77, false)),
        );
        let pb_hud = VrPlaybackHudData {
            filename: StackStr::from_truncated("fpv_20261221_210000.mkv"),
            subtitle: StackStr::from_truncated("BAT 15.2V | LQ 99% | G2 | 28 km/h"),
            pos_secs: 25,
            dur_secs: 120,
            paused: false,
            eos: false,
        };
        OsdOverlay::render_vr_playback_bar(&mut rgba, 1280, 720, &pb_hud);
    }

    #[test]
    fn test_osd_translucent_background_opacity() {
        let telem = TelemetryState::default();
        let g29 = crate::g29_bridge::G29State::default();
        let mut transparent_bg_off = vec![0u8; 640 * 360 * 4];
        let mut transparent_bg_on = vec![0u8; 640 * 360 * 4];

        let mut extra = OsdExtraOptions {
            osd_bg_opacity_pct: 0,
            ..Default::default()
        };
        OsdOverlay::render(
            &mut transparent_bg_off,
            640,
            360,
            &telem,
            &g29,
            0.0,
            0.0,
            0.0,
            90.0,
            45.0,
            "DOME",
            false,
            0,
            &extra,
        );

        extra.osd_bg_opacity_pct = 50;
        OsdOverlay::render(
            &mut transparent_bg_on,
            640,
            360,
            &telem,
            &g29,
            0.0,
            0.0,
            0.0,
            90.0,
            45.0,
            "DOME",
            false,
            0,
            &extra,
        );

        // Pixel dans la marge du fond derrière "BAT ..." (x=28, y=26) :
        // transparent quand bg=0% et semi-transparent (~127) quand bg=50%.
        let px_idx = (26 * 640 + 28) * 4;
        assert_eq!(transparent_bg_off[px_idx + 3], 0);
        assert!((120..=135).contains(&transparent_bg_on[px_idx + 3]));
    }

    #[test]
    fn test_parse_datagram_crsf_crc_validation() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));

        // Trame CRSF Battery Sensor (0x08) : 16.8V (168 = 0x00A8), 12.5A (125 = 0x007D), remaining = 75%
        let mut frame = [0u8; 12];
        frame[0] = 0xC8;
        frame[1] = 10; // type(1) + payload(8) + crc(1)
        frame[2] = 0x08;
        frame[3..5].copy_from_slice(&168u16.to_be_bytes());
        frame[5..7].copy_from_slice(&125u16.to_be_bytes());
        frame[10] = 75;
        frame[11] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&frame[2..11]);

        // Trame au CRC corrompu : doit être ignorée
        let mut bad_frame = frame;
        bad_frame[11] ^= 0xFF;
        TelemetryReceiver::parse_datagram(&bad_frame, &state);
        assert_eq!(state.lock().packets_received, 0);

        // Trame valide : doit être acceptée et décodée
        TelemetryReceiver::parse_datagram(&frame, &state);
        let st = state.lock();
        assert_eq!(st.packets_received, 1);
        assert!((st.battery_voltage_v - 16.8).abs() < 0.01);
        assert!((st.battery_current_a - 12.5).abs() < 0.01);
        assert_eq!(st.battery_remaining_pct, 75);
    }

    #[test]
    fn test_crsf_attitude_terrain_roughness() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));

        let make_att_frame = |pitch_10000: i16, roll_10000: i16| -> [u8; 10] {
            let mut f = [0u8; 10];
            f[0] = 0xEA;
            f[1] = 8; // type(1) + payload(6) + crc(1)
            f[2] = 0x1E;
            f[3..5].copy_from_slice(&pitch_10000.to_be_bytes());
            f[5..7].copy_from_slice(&roll_10000.to_be_bytes());
            f[7..9].copy_from_slice(&0i16.to_be_bytes());
            f[9] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&f[2..9]);
            f
        };

        // Première trame : initialise la référence -> rugosité 0
        TelemetryReceiver::parse_datagram(&make_att_frame(0, 0), &state);
        assert_eq!(state.lock().effective_terrain_roughness(), 0);

        // Micro-bruit sous le seuil de 60 (0.006 rad) -> filtré à 0
        TelemetryReceiver::parse_datagram(&make_att_frame(20, 20), &state);
        assert_eq!(state.lock().effective_terrain_roughness(), 0);

        // Grosse secousse (> 450 -> saturation à 255)
        TelemetryReceiver::parse_datagram(&make_att_frame(300, 300), &state);
        assert_eq!(state.lock().effective_terrain_roughness(), 255);
    }

    #[test]
    fn test_crsf_link_stats_rssi_128_no_overflow_and_defaults() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));
        {
            let st = state.lock();
            assert!(!st.is_live());
            assert_eq!(st.link_quality_pct, 0);
            assert_eq!(st.rssi_dbm, -127);
        }

        // Trame CRSF LINK_STATISTICS (0x14) avec RSSI1 = 128 (0x80, i8::MIN!) et LQ = 98
        let mut frame = [0u8; 14];
        frame[0] = 0xC8;
        frame[1] = 12; // type(1) + payload(10) + crc(1)
        frame[2] = 0x14;
        frame[3] = 0x80; // 128 dBm
        frame[4] = 95;
        frame[5] = 98; // LQ
        frame[7] = 0; // active antenna = 0
        frame[13] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&frame[2..13]);

        TelemetryReceiver::parse_datagram(&frame, &state);
        let st = state.lock();
        assert!(st.is_live());
        assert_eq!(st.rssi_dbm, -127);
        assert_eq!(st.link_quality_pct, 98);
    }

    #[test]
    fn test_mavlink_v2_zero_truncated_sys_status() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));
        // MAVLink v2 SYS_STATUS (msgid 1) tronqué à 18 octets (battery_remaining = 0 tronqué)
        let mut payload = [0u8; 18];
        payload[14..16].copy_from_slice(&15200u16.to_le_bytes()); // 15.2 V
        payload[16..18].copy_from_slice(&450i16.to_le_bytes()); // 4.5 A

        let mut pkt = vec![
            0xFD,
            payload.len() as u8,
            0, // incompat_flags
            0, // compat_flags
            1, // seq
            1, // sysid
            1, // compid
            1, // msgid = 1 (SYS_STATUS)
            0,
            0,
        ];
        pkt.extend_from_slice(&payload);
        let crc = crate::nomad_elrs::NomadHeadTracker::mavlink_crc16(&pkt[1..], 124);
        pkt.extend_from_slice(&crc.to_le_bytes());

        TelemetryReceiver::parse_datagram(&pkt, &state);
        let st = state.lock();
        assert_eq!(st.packets_received, 1);
        assert!((st.battery_voltage_v - 15.2).abs() < 0.01);
        assert!((st.battery_current_a - 4.5).abs() < 0.01);
        assert_eq!(st.battery_remaining_pct, 0);
        // Auto-détection 4S sur 15.2 V (3.80 V/cell)
        assert_eq!(st.effective_cells(0), 4);
        assert!((st.cell_voltage_v(0).unwrap() - 3.8).abs() < 0.01);
    }

    #[test]
    fn test_crsf_gps_and_flight_mode_and_lipo_autodetect() {
        let state = Arc::new(Mutex::new(TelemetryState::default()));

        // CRSF GPS (0x02) : lat=48.8566, lon=2.3522, speed=36.0 km/h (360), hdg=90.0° (9000), alt=1150 (150m), sats=11
        let mut gps = [0u8; 19];
        gps[0] = 0xC8;
        gps[1] = 17; // type(1) + payload(15) + crc(1)
        gps[2] = 0x02;
        gps[3..7].copy_from_slice(&488_566_000i32.to_be_bytes());
        gps[7..11].copy_from_slice(&23_522_000i32.to_be_bytes());
        gps[11..13].copy_from_slice(&360u16.to_be_bytes());
        gps[13..15].copy_from_slice(&9000u16.to_be_bytes());
        gps[15..17].copy_from_slice(&1150u16.to_be_bytes());
        gps[17] = 11;
        gps[18] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&gps[2..18]);
        TelemetryReceiver::parse_datagram(&gps, &state);

        // CRSF FLIGHT_MODE (0x21) : "ACRO\0"
        let mut fm = [0u8; 9];
        fm[0] = 0xC8;
        fm[1] = 7; // type(1) + payload(5) + crc(1)
        fm[2] = 0x21;
        fm[3..8].copy_from_slice(b"ACRO\0");
        fm[8] = crate::nomad_elrs::NomadHeadTracker::crc8_dvb_s2(&fm[2..8]);
        TelemetryReceiver::parse_datagram(&fm, &state);

        let mut st = state.lock();
        assert!(st.gps_fix_valid);
        assert_eq!(st.gps_sats, 11);
        assert!((st.gps_lat_deg - 48.8566).abs() < 1e-4);
        assert!((st.groundspeed_ms - 10.0).abs() < 0.05);
        assert!((st.altitude_m - 150.0).abs() < 0.1);
        assert_eq!(st.flight_mode, "ACRO");

        // LiPo 3S critique (9.6 V -> 3.20 V/cell < 3.30)
        st.battery_cells_detected = 0;
        st.update_battery_voltage(12.2);
        assert_eq!(st.effective_cells(0), 3);
        st.update_battery_voltage(9.6);
        assert!(st.is_battery_critical(0, 3.3));
    }

    #[test]
    fn test_gps_home_lock_haversine_bearing_and_srt_caption() {
        let mut st = TelemetryState {
            packets_received: 1,
            last_update: Some(std::time::Instant::now()),
            link_quality_pct: 98,
            rssi_dbm: -58,
            gps_lat_deg: 48.8566,
            gps_lon_deg: 2.3522,
            gps_sats: 10,
            gps_fix_valid: true,
            ..Default::default()
        };
        st.update_battery_voltage(15.6);

        // Ne verrouille pas tant que désarmé
        st.maybe_lock_home(false);
        assert!(st.home_lat_deg.is_none());

        // Verrouille au premier armement avec fix >= 6 sats
        st.maybe_lock_home(true);
        assert_eq!(st.home_lat_deg, Some(48.8566));

        // Déplacement d'environ 111m vers le Sud -> Home doit être au Nord (cap ~0°)
        st.gps_lat_deg = 48.8556;
        st.drone_heading_deg = 90.0; // Cap Est -> Home est à gauche (-90°)
        let (dist_m, rel_deg) = st.home_vector().expect("home_vector valide");
        assert!((dist_m - 111.2).abs() < 3.0, "dist_m={dist_m}");
        assert!((rel_deg - (-90.0)).abs() < 2.0, "rel_deg={rel_deg}");

        let cap = st.format_dvr_srt_caption(0, "G2", 60.0, 1.2);
        assert!(cap.contains("BAT 15.6V (4S 3.90V/c)"));
        assert!(cap.contains("LQ 98%"));
        assert!(cap.contains("HOME "));
        assert!(cap.contains("VID 60fps"));
    }
}
