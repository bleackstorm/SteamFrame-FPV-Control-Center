use super::super::theme::*;
use super::super::SteamFrameGpuiApp;
use crate::config::VehicleProfile;
use crate::controller::ControlSource;
use gpui::{div, prelude::*, rgb, rgba, Context, IntoElement, SharedString};

impl SteamFrameGpuiApp {
    pub(super) fn render_profiles_battery_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let profiles = &self.cached_profiles;
self.render_settings_card(
                "🚗 Profils Véhicules & Batterie LiPo",
                COLOR_GREEN,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .children(profiles.iter().enumerate().map(|(idx, prof)| {
                                let is_active = self.cfg.active_profile.eq_ignore_ascii_case(&prof.name);
                                let label = format!("{} (V3:{})", prof.name, prof.gear_3_max);
                                let prof_clone = prof.clone();
                                self.render_selectable_pill(
                                    SharedString::from(format!("pill_profile_{}", idx)),
                                    &label,
                                    is_active,
                                    cx.listener(move |this, _, _, cx| {
                                        match this.controls.apply_vehicle_profile(&prof_clone) {
                                            Ok(()) => {
                                                prof_clone.apply_to(&mut this.cfg);
                                                this.profile_feedback = format!("Profil '{}' appliqué.", prof_clone.name);
                                            }
                                            Err(err) => {
                                                this.profile_feedback = err;
                                            }
                                        }
                                        cx.notify();
                                    }),
                                )
                            }))
                            .child(
                                div()
                                    .id("btn_save_custom_profile")
                                    .px_2p5()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgba(0x10b98122))
                                    .border_1()
                                    .border_color(rgb(COLOR_GREEN))
                                    .text_xs()
                                    .text_color(rgb(COLOR_GREEN))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let name = if this.cfg.active_profile.trim().is_empty() {
                                            "Custom".to_string()
                                        } else {
                                            this.cfg.active_profile.clone()
                                        };
                                        let p = VehicleProfile::from_config(name.clone(), &this.cfg);
                                        match p.save_to_disk() {
                                            Ok(path) => {
                                                this.cfg.active_profile = name;
                                                this.controls.save_full_config(&this.cfg);
                                                this.cached_profiles = VehicleProfile::list_all();
                                                this.profile_feedback = format!(
                                                    "Profil sauvegardé : {:?}",
                                                    path.file_name().unwrap_or_default()
                                                );
                                            }
                                            Err(e) => {
                                                this.profile_feedback = format!("Erreur sauvegarde : {}", e);
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child("💾 Sauvegarder profil"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child("Cellules LiPo :"),
                            )
                            .children(
                                [
                                    (0u8, "Auto 2S-6S"),
                                    (2, "2S"),
                                    (3, "3S"),
                                    (4, "4S"),
                                    (5, "5S"),
                                    (6, "6S"),
                                ]
                                .into_iter()
                                .map(|(cells, lbl)| {
                                    self.render_selectable_pill(
                                        SharedString::from(format!("pill_lipo_{}s", cells)),
                                        lbl,
                                        self.cfg.battery_cells == cells,
                                        cx.listener(move |this, _, _, cx| {
                                            this.cfg.battery_cells = cells;
                                            this.controls.set_battery_cells(cells);
                                            cx.notify();
                                        }),
                                    )
                                }),
                            ),
                    )
                    .when(!self.profile_feedback.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(rgb(COLOR_CYAN))
                                .child(self.profile_feedback.clone()),
                        )
                    }),
            )
    }

    pub(super) fn render_controller_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
self.render_settings_card(
                        "🎮 2b. Contrôleur de Conduite (Volant G29 / Manette)",
                        COLOR_GREEN,
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(self.render_setting_row(
                                "Source Active (bascule à chaud)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_ctrl_g29",
                                        "🏎️ Volant Logitech G29",
                                        self.active_control_source == ControlSource::G29,
                                        cx.listener(|this, _, _, cx| {
                                            this.switch_control_source(ControlSource::G29);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_ctrl_steam",
                                        "🎮 Manette / Steam Controller (Boîte séq.)",
                                        self.active_control_source == ControlSource::SteamController,
                                        cx.listener(|this, _, _, cx| {
                                            this.switch_control_source(
                                                ControlSource::SteamController,
                                            );
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            .when(!self.control_switch_error.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(0x2a1215))
                                        .border_1()
                                        .border_color(rgb(COLOR_RED))
                                        .text_xs()
                                        .text_color(rgb(COLOR_RED))
                                        .child(format!("⚠️ {}", self.control_switch_error)),
                                )
                            })
                            .child(self.render_setting_row(
                                "État Manette / Steam Controller",
                                div()
                                    .text_xs()
                                    .text_color(if self.latest_controller.connected {
                                        rgb(COLOR_GREEN)
                                    } else {
                                        rgb(COLOR_TEXT_MUTED)
                                    })
                                    .child(if self.latest_controller.connected {
                                        let bat_suffix = match self.latest_controller.battery_pct {
                                            Some(pct) => {
                                                let icon =
                                                    if self.latest_controller.battery_charging {
                                                        "⚡"
                                                    } else {
                                                        "🔋"
                                                    };
                                                format!(" • {} {}%", icon, pct)
                                            }
                                            None => String::new(),
                                        };
                                        format!(
                                            "● {} ({}) — [{}] {} • Gaz {}% • Frn {}% • Dir {:+.0}%{}",
                                            self.latest_controller.device_name,
                                            self.latest_controller.device_path,
                                            self.latest_controller.gear_label(),
                                            if self.latest_controller.armed {
                                                "ARMED"
                                            } else {
                                                "SAFE"
                                            },
                                            self.latest_controller.throttle_pct,
                                            self.latest_controller.brake_pct,
                                            self.latest_controller.steering_norm * 100.0,
                                            bat_suffix
                                        )
                                    } else {
                                        "○ Non détecté (branchez le dongle ou allumez la manette)"
                                            .to_string()
                                    }),
                            ))
                            .child(self.render_setting_row(
                                "Sens Direction Manette",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_sc_steer_normal",
                                        "Normal (identique G29)",
                                        !self.cfg.controller_invert_steering,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.controller_invert_steering = false;
                                            this.controls.set_invert_steering(false);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_sc_steer_inv",
                                        "Inversée",
                                        self.cfg.controller_invert_steering,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.controller_invert_steering = true;
                                            this.controls.set_invert_steering(true);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .child(format!(
                                                "(Expo {:.2} • Deadzone {:.2})",
                                                self.cfg.controller_expo,
                                                self.cfg.controller_deadzone
                                            )),
                                    ),
                            ))
                            .child(self.render_setting_row(
                                "Expo Gaz & Mode Précision (Crawler)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .children(
                                        [
                                            (0.0f32, "Linéaire (0.0)"),
                                            (0.25, "Doux (0.25)"),
                                            (0.50, "Crawler (0.50)"),
                                            (0.70, "Ultra-fin (0.70)"),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, (val, lbl))| {
                                            let active = (self.cfg.controller_throttle_expo - val).abs() < 0.05;
                                            self.render_selectable_pill(
                                                SharedString::from(format!("pill_throt_expo_{}", i)),
                                                lbl,
                                                active,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.cfg.controller_throttle_expo = val;
                                                    this.controls.set_throttle_expo(val);
                                                    cx.notify();
                                                }),
                                            )
                                        }),
                                    )
                                    .child(self.render_selectable_pill(
                                        "pill_crawl_mode",
                                        if self.cfg.controller_crawl_mode {
                                            "🐢 Précision 50% : ON"
                                        } else {
                                            "🐢 Précision 50% : OFF"
                                        },
                                        self.cfg.controller_crawl_mode,
                                        cx.listener(|this, _, _, cx| {
                                            let next = !this.cfg.controller_crawl_mode;
                                            this.cfg.controller_crawl_mode = next;
                                            this.controls.set_crawl_mode(next);
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            .child(self.render_setting_row(
                                "Vibrations Haptiques SC (25 Hz)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_sc_vib_0",
                                        "OFF",
                                        self.cfg.controller_vibration == 0,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.controller_vibration = 0;
                                            this.controls.set_controller_vibration_pct(0);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .id("btn_sc_vib_dec")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let next = this.cfg.controller_vibration.saturating_sub(10);
                                                this.cfg.controller_vibration = next;
                                                this.controls.set_controller_vibration_pct(next);
                                                cx.notify();
                                            }))
                                            .child("−10%"),
                                    )
                                    .child(
                                        div()
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_BG_DARK))
                                            .border_1()
                                            .border_color(if self.cfg.controller_vibration > 0 {
                                                rgb(COLOR_CYAN)
                                            } else {
                                                rgb(COLOR_BORDER_SUBTLE)
                                            })
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(if self.cfg.controller_vibration > 0 {
                                                rgb(COLOR_CYAN)
                                            } else {
                                                rgb(COLOR_TEXT_MUTED)
                                            })
                                            .child(if self.cfg.controller_vibration == 0 {
                                                "0% (OFF)".to_string()
                                            } else {
                                                format!("{}%", self.cfg.controller_vibration)
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("btn_sc_vib_inc")
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let next = (this.cfg.controller_vibration + 10).min(100);
                                                this.cfg.controller_vibration = next;
                                                this.controls.set_controller_vibration_pct(next);
                                                cx.notify();
                                            }))
                                            .child("+10%"),
                                    )
                                    .child(self.render_selectable_pill(
                                        "pill_sc_vib_50",
                                        "50%",
                                        self.cfg.controller_vibration == 50,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.controller_vibration = 50;
                                            this.controls.set_controller_vibration_pct(50);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_sc_vib_100",
                                        "100%",
                                        self.cfg.controller_vibration == 100,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.controller_vibration = 100;
                                            this.controls.set_controller_vibration_pct(100);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .id("btn_sc_vib_test")
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_ORANGE))
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(COLOR_ORANGE))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.controls.trigger_controller_rumble_test();
                                                cx.notify();
                                            }))
                                            .child("📳 Tester Vibrations"),
                                    ),
                            ))
                            .child(self.render_setting_row(
                                "Réglage des Vitesses CRSF (G29 + Steam Controller)",
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_2p5()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_DARK))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .child(self.render_gear_stepper_row(
                                        "av_min",
                                        "Seuil Gaz Avant (Min)",
                                        self.cfg.gaz_avant_min,
                                        COLOR_TEXT_MAIN,
                                        |cfg, d| cfg.gaz_avant_min = cfg.gaz_avant_min.saturating_add_signed(d),
                                        cx,
                                    ))
                                    .child(self.render_gear_stepper_row(
                                        "g1",
                                        "1ère Vitesse (Manœuvre)",
                                        self.cfg.gear_1_max,
                                        COLOR_CYAN,
                                        |cfg, d| cfg.gear_1_max = cfg.gear_1_max.saturating_add_signed(d),
                                        cx,
                                    ))
                                    .child(self.render_gear_stepper_row(
                                        "g2",
                                        "2ème Vitesse (Normale)",
                                        self.cfg.gear_2_max,
                                        COLOR_GREEN,
                                        |cfg, d| cfg.gear_2_max = cfg.gear_2_max.saturating_add_signed(d),
                                        cx,
                                    ))
                                    .child(self.render_gear_stepper_row(
                                        "g3",
                                        "3ème Vitesse (Rapide)",
                                        self.cfg.gear_3_max,
                                        COLOR_ORANGE,
                                        |cfg, d| cfg.gear_3_max = cfg.gear_3_max.saturating_add_signed(d),
                                        cx,
                                    ))
                                    .child(self.render_gear_stepper_row(
                                        "ar_min",
                                        "Seuil Gaz Arrière (Min)",
                                        self.cfg.gaz_arriere_min,
                                        COLOR_TEXT_MAIN,
                                        |cfg, d| cfg.gaz_arriere_min = cfg.gaz_arriere_min.saturating_add_signed(d),
                                        cx,
                                    ))
                                    .child(self.render_gear_stepper_row(
                                        "ar_max",
                                        "Plafond Marche Arrière (R)",
                                        self.cfg.gear_reverse_max,
                                        COLOR_RED,
                                        |cfg, d| cfg.gear_reverse_max = cfg.gear_reverse_max.saturating_add_signed(d),
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .justify_end()
                                            .pt_1()
                                            .child(
                                                div()
                                                    .id("btn_gears_reset_default")
                                                    .px_2p5()
                                                    .py_1()
                                                    .rounded_md()
                                                    .bg(rgb(COLOR_SURFACE_ELEVATED))
                                                    .border_1()
                                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgb(COLOR_TEXT_MAIN))
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.reset_gear_speed_limits();
                                                        cx.notify();
                                                    }))
                                                    .child("↺ Valeurs par défaut (1105 / 1160-1250-1400 / 875-750)"),
                                            ),
                                    ),
                            ))
                            .child(self.render_controller_monitor(cx))
                            .child(
                                div()
                                    .p_2()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_DARK))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child("Stick G : Direction | R2 : Gaz | L2 : Frein | RB/LB ou R4/L4 : Boîte R-N-1-2-3 | Menu : Armer (au N) | A : Tare | B : DVR | Y : OSD | X : Proj VR | D-Pad : Trim"),
                            ),
                    )
    }
}
