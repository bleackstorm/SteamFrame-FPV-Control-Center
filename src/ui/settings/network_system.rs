use super::super::theme::*;
use super::super::{SteamFrameGpuiApp, TargetEditField};
use gpui::{div, prelude::*, rgb, Context, IntoElement, KeyDownEvent};

impl SteamFrameGpuiApp {
    pub(super) fn render_vrx_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
self.render_settings_card(
                        "🔌 1. Récepteur VRX Sphere Link (Radxa Zero 3W)",
                        COLOR_CYAN,
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            // Mode d'acquisition
                            .child(self.render_setting_row(
                                "Mode Acquisition Vidéo",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_mode_rndis",
                                        "USB OTG (RNDIS)",
                                        self.cfg.usb_video_mode.eq_ignore_ascii_case("rndis"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.usb_video_mode = "rndis".into();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_mode_uvc",
                                        "Mini-HDMI (UVC)",
                                        self.cfg.usb_video_mode.eq_ignore_ascii_case("uvc"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.usb_video_mode = "uvc".into();
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Canal 5.8 GHz
                            .child(self.render_setting_row(
                                "Canal 5.8 GHz (RTL8812EU)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .child(self.render_channel_button(149, 5745, cx))
                                    .child(self.render_channel_button(153, 5765, cx))
                                    .child(self.render_channel_button(157, 5785, cx))
                                    .child(self.render_channel_button(161, 5805, cx)),
                            ))
                            // Codec & Transport
                            .child(self.render_setting_row(
                                "Codec Décodage",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_codec_h264",
                                        "H.264 (Faible Latence)",
                                        self.cfg.codec.eq_ignore_ascii_case("h264"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.codec = "h264".into();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_codec_h265",
                                        "H.265 (HEVC)",
                                        self.cfg.codec.eq_ignore_ascii_case("h265"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.codec = "h265".into();
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Actions matérielles
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .pt_2()
                                    .child(
                                        div()
                                            .id("btn_rndis_setup")
                                            .flex_1()
                                            .py_1p5()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .rounded_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.run_usb_rndis_setup();
                                            }))
                                            .child("⚡ Lancer setup_usb_rndis.sh"),
                                    )
                                    .child(
                                        div()
                                            .id("btn_ssh_setup")
                                            .flex_1()
                                            .py_1p5()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .rounded_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.configure_radxa_ssh();
                                            }))
                                            .child("🔧 Config Canal par SSH"),
                                    ),
                            )
                            // Puissance VTX à chaud (RunCam WiFiLink 2 via tunnel wfb-ng 10.5.0.10)
                            .child(self.render_setting_row(
                                "Puissance VTX (à chaud)",
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_1()
                                            .children(
                                                crate::engine::VTX_TX_POWER_PRESETS
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(i, &mode)| {
                                                        self.render_selectable_pill(
                                                            ("pill_vtx_pwr", i),
                                                            mode.short_label(),
                                                            self.vtx_tx_power == mode,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.apply_vtx_txpower_ssh(mode);
                                                                cx.notify();
                                                            }),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child({
                                        let fb = self.vtx_tx_power_feedback.lock().clone();
                                        let vtx_t = self.latest_g29.vrx.vtx_temp_c;
                                        let temp_info = if vtx_t >= 0.0 {
                                            format!("VTX {:.0}°C", vtx_t)
                                        } else {
                                            "VTX --°C".to_string()
                                        };
                                        let line = if fb.is_empty() {
                                            format!(
                                                "{} • Non persisté au reboot (sécurité bureau)",
                                                temp_info
                                            )
                                        } else {
                                            format!("{} • {}", temp_info, fb)
                                        };
                                        let col = if vtx_t >= 75.0 {
                                            COLOR_RED
                                        } else if vtx_t >= 65.0 {
                                            COLOR_ORANGE
                                        } else {
                                            COLOR_TEXT_MUTED
                                        };
                                        div().text_xs().text_color(rgb(col)).child(line)
                                    }),
                            )),
                    )
    }

    pub(super) fn render_nomad_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
self.render_settings_card(
                        "📡 2. Suivi de Tête & Radio (Nomad ELRS)",
                        COLOR_ORANGE,
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .when_some(self.target_focus_handle.as_ref(), |d, fh| {
                                d.track_focus(fh).on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                    this.handle_target_key_down(ev);
                                    cx.notify();
                                }))
                            })
                            // Protocole
                            .child(self.render_setting_row(
                                "Protocole Wi-Fi",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_proto_g29",
                                        "G29 Hub ($HT)",
                                        self.cfg.ht_protocol.eq_ignore_ascii_case("g29")
                                            || self.cfg.ht_protocol.eq_ignore_ascii_case("g29_bridge")
                                            || self.cfg.ht_protocol.eq_ignore_ascii_case("radxa"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.ht_protocol = "g29".into();
                                            this.mock_tracker = None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_proto_msp",
                                        "MSPv2 0x0383",
                                        self.cfg.ht_protocol.eq_ignore_ascii_case("msp"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.ht_protocol = "msp".into();
                                            this.mock_tracker = None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_proto_crsf",
                                        "CRSF 0x16",
                                        self.cfg.ht_protocol.eq_ignore_ascii_case("crsf"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.ht_protocol = "crsf".into();
                                            this.mock_tracker = None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_proto_mavlink",
                                        "MAVLink v1 (14555)",
                                        self.cfg.ht_protocol.eq_ignore_ascii_case("mavlink"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.ht_protocol = "mavlink".into();
                                            this.mock_tracker = None;
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Cible UDP éditable (clic pour taper IP/hostname ou port)
                            .child(self.render_setting_row(
                                "Cible Réseau (clic pour éditer)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id("input_nomad_ip")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(if self.target_edit_field == Some(TargetEditField::Ip) {
                                                rgb(COLOR_BORDER_ACTIVE)
                                            } else {
                                                rgb(COLOR_BORDER_SUBTLE)
                                            })
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MAIN))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if this.target_edit_field == Some(TargetEditField::Port) {
                                                    this.commit_port_buf();
                                                }
                                                this.target_edit_field = Some(TargetEditField::Ip);
                                                if let Some(fh) = &this.target_focus_handle {
                                                    window.focus(fh);
                                                }
                                                cx.notify();
                                            }))
                                            .child(if self.target_edit_field == Some(TargetEditField::Ip) {
                                                format!("{}|", self.cfg.nomad_ip)
                                            } else {
                                                self.cfg.nomad_ip.clone()
                                            }),
                                    )
                                    .child(div().text_xs().text_color(rgb(COLOR_TEXT_MUTED)).child(":"))
                                    .child(
                                        div()
                                            .id("input_nomad_port")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(if self.target_edit_field == Some(TargetEditField::Port) {
                                                rgb(COLOR_BORDER_ACTIVE)
                                            } else {
                                                rgb(COLOR_BORDER_SUBTLE)
                                            })
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MAIN))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.target_port_buf = this.cfg.nomad_port.to_string();
                                                this.target_edit_field = Some(TargetEditField::Port);
                                                if let Some(fh) = &this.target_focus_handle {
                                                    window.focus(fh);
                                                }
                                                cx.notify();
                                            }))
                                            .child(if self.target_edit_field == Some(TargetEditField::Port) {
                                                format!("{}|", self.target_port_buf)
                                            } else {
                                                self.cfg.nomad_port.to_string()
                                            }),
                                    ),
                            ))
                            // Presets réseau rapides
                            .child(self.render_setting_row(
                                "Presets Cible",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "preset_radxa_g29_unified",
                                        "Tout-en-un Radxa usb0 (192.168.1.1:14552)",
                                        self.cfg.nomad_ip == "192.168.1.1" && self.cfg.nomad_port == 14552,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_nomad_target("192.168.1.1", 14552, Some("g29"));
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "preset_ap_default",
                                        "AP Défaut (10.0.0.1:14550)",
                                        self.cfg.nomad_ip == "10.0.0.1" && self.cfg.nomad_port == 14550,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_nomad_target("10.0.0.1", 14550, Some("msp"));
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "preset_local_bp",
                                        "Backpack LAN (elrs_txbp.local:14555)",
                                        self.cfg.nomad_ip == "elrs_txbp.local" && self.cfg.nomad_port == 14555,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_nomad_target("elrs_txbp.local", 14555, Some("mavlink"));
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "preset_localhost",
                                        "Test Local (127.0.0.1:14550)",
                                        self.cfg.nomad_ip == "127.0.0.1" && self.cfg.nomad_port == 14550,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_nomad_target("127.0.0.1", 14550, None);
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Courses maximales
                            .child(self.render_setting_row(
                                "Débattements Max",
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MAIN))
                                    .child(format!(
                                        "Pan : {}° | Tilt : {}° | Roll : {}°",
                                        self.cfg.max_pan_deg, self.cfg.max_tilt_deg, self.cfg.max_roll_deg
                                    )),
                            ))
                            // Mock Manuel Pan/Tilt/Roll
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_2()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_DARK))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(COLOR_ORANGE))
                                            .child("🎛️ Mock Manuel (Envoi direct vers Nomad / Backpack)"),
                                    )
                                    .child(self.render_mock_axis_row(
                                        "pan",
                                        "Pan (Yaw)",
                                        self.mock_pan_deg,
                                        self.cfg.max_pan_deg,
                                        cx,
                                    ))
                                    .child(self.render_mock_axis_row(
                                        "tilt",
                                        "Tilt (Pitch)",
                                        self.mock_tilt_deg,
                                        self.cfg.max_tilt_deg,
                                        cx,
                                    ))
                                    .child(self.render_mock_axis_row(
                                        "roll",
                                        "Roll",
                                        self.mock_roll_deg,
                                        self.cfg.max_roll_deg,
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_2()
                                            .pt_1()
                                            .child(
                                                div()
                                                    .id("btn_send_mock_manual")
                                                    .flex_1()
                                                    .py_1p5()
                                                    .px_2()
                                                    .bg(rgb(COLOR_SURFACE_ELEVATED))
                                                    .border_1()
                                                    .border_color(rgb(COLOR_ORANGE))
                                                    .rounded_md()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.send_mock_manual();
                                                        cx.notify();
                                                    }))
                                                    .child("📤 Envoyer Mock Manuel"),
                                            )
                                            .child(self.render_selectable_pill(
                                                "pill_mock_continuous",
                                                if self.mock_continuous {
                                                    "🔄 Continu 50 Hz : ON"
                                                } else {
                                                    "🔄 Continu 50 Hz : OFF"
                                                },
                                                self.mock_continuous,
                                                cx.listener(|this, _, _, cx| {
                                                    if this.target_edit_field == Some(TargetEditField::Port) {
                                                        this.commit_port_buf();
                                                        this.target_edit_field = None;
                                                    }
                                                    this.mock_continuous = !this.mock_continuous;
                                                    this.mock_last_send = None;
                                                    if this.mock_continuous && this.cfg.head_tracking_enabled {
                                                        this.cfg.head_tracking_enabled = false;
                                                        this.controls.set_head_tracking_enabled(false);
                                                        log::info!("[Mock Manuel] Suivi de tête moteur désactivé automatiquement pour éviter une collision UDP.");
                                                    }
                                                    cx.notify();
                                                }),
                                            )),
                                    )
                                    .when(!self.mock_status_text.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(COLOR_GREEN))
                                                .child(self.mock_status_text.clone()),
                                        )
                                    }),
                            )
                            // Actions Nomad
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .pt_1()
                                    .child(
                                        div()
                                            .id("btn_test_packet_settings")
                                            .flex_1()
                                            .py_1p5()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .rounded_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.test_nomad_packet();
                                            }))
                                            .child("📡 Envoyer paquet neutre"),
                                    )
                                    .child(
                                        div()
                                            .id("btn_tare_settings")
                                            .flex_1()
                                            .py_1p5()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .rounded_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.controls.request_recenter();
                                                cx.notify();
                                            }))
                                            .child("🎯 Réinitialiser Zéro (Tare)"),
                                    ),
                            ),
                    )
    }
}
