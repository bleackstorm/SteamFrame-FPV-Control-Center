mod controls_profiles;
mod helpers;
mod network_system;
mod updates;
mod video_vr;

use super::theme::*;
use super::SteamFrameGpuiApp;
use gpui::{div, prelude::*, rgb, Context, IntoElement};

impl SteamFrameGpuiApp {
    pub(super) fn render_settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .id("settings_view_scroll")
            .overflow_y_scroll()
            .bg(rgb(COLOR_SURFACE_CARD))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .p_4()
            .gap_4()
            // Titre & En-tête
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                    .pb_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(COLOR_CYAN))
                                    .child("⚙️ Paramètres et Réglages FPV"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child("Profils véhicules, batterie LiPo, VRX, Wi-Fi Nomad, projection VR et OSD (auto-sauvegardés)."),
                            ),
                    )
                    .child(
                        div()
                            .id("btn_apply_settings")
                            .px_4()
                            .py_1p5()
                            .bg(rgb(COLOR_GREEN))
                            .text_color(rgb(0x000000))
                            .rounded_md()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.restart_engine_async("[Réglages] Application et redémarrage asynchrone du moteur FPV...");
                                cx.notify();
                            }))
                            .child("🔄 Appliquer & Redémarrer"),
                    ),
            )
            .child(self.render_profiles_battery_card(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .child(self.render_vrx_card(cx))
                    .child(self.render_nomad_card(cx))
                    .child(self.render_controller_card(cx))
                    .child(self.render_projection_optical_card(cx))
                    .child(self.render_gpu_image_enhance_card(cx))
                    .child(self.render_telemetry_card(cx))
                    .child(self.render_dvr_card(cx))
                    .child(self.render_updates_card(cx)),
            )
    }
}
