use super::theme::*;
use super::SteamFrameGpuiApp;
use gpui::{div, img, prelude::*, rgb, rgba, Context, IntoElement};

impl SteamFrameGpuiApp {
    pub(super) fn render_cockpit_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .relative()
            .bg(rgb(0x030508))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .overflow_hidden()
            .items_center()
            .justify_center()
            // 2.1 Flux Vidéo (cadrage proportionnel intégral sans rognage)
            .child(if let Some(ref img_src) = self.current_render_image {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size_full()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        img(img_src.clone())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Contain),
                    )
            } else {
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(COLOR_CYAN))
                            .child("🥽 En attente du flux Eachine Sphere Link..."),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child("Réception active sur UDP 0.0.0.0:5600 (H.264 Raw direct)"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap_2()
                            .pt_2()
                            .child(
                                div()
                                    .px_3()
                                    .py_1p5()
                                    .bg(rgb(COLOR_SURFACE_CARD))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .rounded_lg()
                                    .text_xs()
                                    .child("1. Branchez le câble USB-C OTG ou Mini-HDMI"),
                            )
                            .child(
                                div()
                                    .px_3()
                                    .py_1p5()
                                    .bg(rgb(COLOR_SURFACE_CARD))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .rounded_lg()
                                    .text_xs()
                                    .child("2. Vérifiez le canal 5.8 GHz (Canal 161)"),
                            ),
                    )
            })
            // 2.2 Overlay Supérieur Gauche (FPS & Trames)
            .child(
                div()
                    .absolute()
                    .top_3()
                    .left_3()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(if self.video_fps > 0.1 {
                                rgb(COLOR_GREEN)
                            } else {
                                rgb(COLOR_ORANGE)
                            })
                            .rounded_md()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(if self.video_fps > 0.1 {
                                rgb(COLOR_GREEN)
                            } else {
                                rgb(COLOR_ORANGE)
                            })
                            .child(if self.video_fps > 0.1 {
                                format!("{:.1} FPS", self.video_fps)
                            } else {
                                "⚠️ RECHERCHE SIGNAL".to_string()
                            }),
                    )
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .rounded_md()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child(format!(
                                "{} trames • PC {:.1} ms (moteur {:.1} ms)",
                                self.video_frames_total,
                                self.video_pc_latency_ms,
                                self.video_engine_latency_ms
                            )),
                    ),
            )
            // 2.3 Overlay Supérieur Droit (VR & Format)
            .child(
                div()
                    .absolute()
                    .top_3()
                    .right_3()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .rounded_md()
                            .text_xs()
                            .text_color(rgb(COLOR_CYAN))
                            .child(format!(
                                "{} • {}",
                                self.cfg.vrx_video_profile,
                                self.cfg.projection_mode.to_uppercase()
                            )),
                    )
                    .child(
                        div()
                            .id("btn_instant_replay")
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(if self.replay_buffered_bytes > 0 {
                                rgb(COLOR_ORANGE)
                            } else {
                                rgb(COLOR_BORDER_SUBTLE)
                            })
                            .rounded_md()
                            .text_xs()
                            .text_color(if self.replay_buffered_bytes > 0 {
                                rgb(COLOR_ORANGE)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.controls.request_instant_replay();
                                cx.notify();
                            }))
                            .child(if self.replay_buffered_bytes > 0 {
                                format!(
                                    "⏮ Replay 30s ({:.1} Mo)",
                                    self.replay_buffered_bytes as f64 / (1024.0 * 1024.0)
                                )
                            } else {
                                "⏮ Replay 30s".to_string()
                            }),
                    )
                    .child(
                        div()
                            .id("btn_toggle_g2g")
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(if self.glass_to_glass_test {
                                rgb(COLOR_CYAN)
                            } else {
                                rgb(COLOR_BORDER_SUBTLE)
                            })
                            .rounded_md()
                            .text_xs()
                            .text_color(if self.glass_to_glass_test {
                                rgb(COLOR_CYAN)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.glass_to_glass_test = !this.glass_to_glass_test;
                                if this.glass_to_glass_test {
                                    this.glass_to_glass_t0 = std::time::Instant::now();
                                }
                                cx.notify();
                            }))
                            .child("⏱️ Chrono G2G"),
                    )
                    .child(
                        div()
                            .id("btn_toggle_passthrough")
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(if self.vr_passthrough_enabled {
                                rgb(COLOR_CYAN)
                            } else {
                                rgb(COLOR_BORDER_SUBTLE)
                            })
                            .rounded_md()
                            .text_xs()
                            .text_color(if self.vr_passthrough_enabled {
                                rgb(COLOR_CYAN)
                            } else {
                                rgb(COLOR_TEXT_MUTED)
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.controls.toggle_vr_passthrough();
                                this.vr_passthrough_enabled =
                                    this.controls.is_vr_passthrough_enabled();
                                cx.notify();
                            }))
                            .child(if self.vr_passthrough_enabled {
                                "👁️ Passthrough ON"
                            } else if self.vr_passthrough_supported {
                                "🕶️ Passthrough OFF"
                            } else {
                                "🕶️ Passthrough N/A"
                            }),
                    )
                    .child(
                        div()
                            .id("btn_toggle_hud")
                            .px_2p5()
                            .py_1()
                            .bg(rgba(0x0a101abb))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .rounded_md()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_hud_overlay = !this.show_hud_overlay;
                                cx.notify();
                            }))
                            .child(if self.show_hud_overlay {
                                "👁️ HUD ON"
                            } else {
                                "👁️ HUD OFF"
                            }),
                    ),
            )
            // 2.3b Chrono haute précision pour mesure Glass-to-Glass (filmer l'écran avec la caméra FPV)
            .when(self.glass_to_glass_test, |el| {
                let elapsed_ms = self.glass_to_glass_t0.elapsed().as_millis();
                let secs = elapsed_ms / 1000;
                let ms = elapsed_ms % 1000;
                el.child(
                    div()
                        .absolute()
                        .top_12()
                        .left_3()
                        .px_4()
                        .py_2()
                        .bg(rgb(0x000000))
                        .border_2()
                        .border_color(rgb(COLOR_CYAN))
                        .rounded_lg()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(rgb(COLOR_CYAN))
                                .child("⏱️ TEST GLASS-TO-GLASS (pointer la caméra FPV ici)"),
                        )
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child(format!("{:04}.{:03} s", secs, ms)),
                        ),
                )
            })
            // 2.4 Bandeau Flottant Inférieur (HUD Télémetrie & Suivi Tête discret)
            .child(if self.show_hud_overlay {
                div()
                    .absolute()
                    .bottom_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_1p5()
                    .bg(rgba(0x090e18ee))
                    .border_1()
                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                    .rounded_full()
                    .text_xs()
                    .child(
                        div()
                            .text_color(rgb(COLOR_GREEN))
                            .child(format!("🔋 {:.1} V", self.latest_telem.battery_voltage_v)),
                    )
                    .child(
                        div()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child("•"),
                    )
                    .child(
                        div()
                            .text_color(rgb(COLOR_CYAN))
                            .child(format!("📶 LQ {}%", self.latest_telem.link_quality_pct)),
                    )
                    .child(
                        div()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child("•"),
                    )
                    .child(
                        div()
                            .text_color(rgb(COLOR_TEXT_MAIN))
                            .child(format!(
                                "🚀 {:.0} km/h • ⛰️ {:.0} m",
                                self.latest_telem.groundspeed_ms * 3.6,
                                self.latest_telem.altitude_m
                            )),
                    )
                    .child(
                        div()
                            .text_color(rgb(COLOR_TEXT_MUTED))
                            .child("•"),
                    )
                    .child(
                        div()
                            .text_color(rgb(COLOR_ORANGE))
                            .child(format!(
                                "🎯 P:{:+.0}° T:{:+.0}° R:{:+.0}°",
                                self.latest_pose.pan_deg,
                                self.latest_pose.tilt_deg,
                                self.latest_pose.roll_deg
                            )),
                    )
                    .when_some(self.host_battery, |el, (pct, charging)| {
                        let col = if pct < 15 {
                            COLOR_RED
                        } else if pct < 30 {
                            COLOR_ORANGE
                        } else {
                            COLOR_GREEN
                        };
                        let icon = if charging { "⚡" } else { "🔋" };
                        el.child(div().text_color(rgb(COLOR_TEXT_MUTED)).child("•"))
                            .child(
                                div()
                                    .text_color(rgb(col))
                                    .child(format!("🥽{} {}%", icon, pct)),
                            )
                    })
                    .when_some(
                        if self.latest_controller.connected {
                            self.latest_controller.battery_pct
                        } else {
                            None
                        },
                        |el, pct| {
                            let col = if pct < 15 {
                                COLOR_RED
                            } else if pct < 30 {
                                COLOR_ORANGE
                            } else {
                                COLOR_GREEN
                            };
                            let icon = if self.latest_controller.battery_charging {
                                "⚡"
                            } else {
                                "🔋"
                            };
                            el.child(div().text_color(rgb(COLOR_TEXT_MUTED)).child("•"))
                                .child(
                                    div()
                                        .text_color(rgb(col))
                                        .child(format!("🎮{} {}%", icon, pct)),
                                )
                        },
                    )
                    .into_any_element()
            } else {
                div().into_any_element()
            })
    }

    // -------------------------------------------------------------------------
    // 3. Vue Réglages (Menus Déroulants & Paramètres Configurables)
    // -------------------------------------------------------------------------
}
