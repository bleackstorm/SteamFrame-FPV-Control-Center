mod controls_profiles;
mod helpers;
mod network_system;
mod updates;
mod video_vr;

use super::theme::*;
use super::{SettingsCategory, SteamFrameGpuiApp};
use gpui::{div, prelude::*, rgb, rgba, Context, IntoElement};

impl SteamFrameGpuiApp {
    fn render_settings_cat_tab(
        &self,
        id: &'static str,
        label: &'static str,
        cat: SettingsCategory,
        accent: u32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.settings_category == cat;
        div()
            .id(id)
            .px_3()
            .py_1p5()
            .rounded_md()
            .text_xs()
            .font_weight(if active {
                gpui::FontWeight::BOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .bg(if active {
                rgb(0x162b42)
            } else {
                rgba(0x00000000)
            })
            .border_1()
            .border_color(if active {
                rgb(accent)
            } else {
                rgba(0x00000000)
            })
            .text_color(if active {
                rgb(accent)
            } else {
                rgb(COLOR_TEXT_MUTED)
            })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings_category = cat;
                cx.notify();
            }))
            .child(label)
    }

    pub(super) fn render_settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cat = self.settings_category;
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .bg(rgb(COLOR_SURFACE_CARD))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .p_4()
            .gap_3()
            .overflow_hidden()
            // 1. Titre, sous-onglets thématiques & bouton Appliquer (fixes en haut)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                    .pb_3()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .items_center()
                            .gap_2()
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
                                            .child("Tous les réglages sont sauvegardés automatiquement. Naviguez par catégorie ci-dessous."),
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
                    // Barre de catégories thématiques
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                            .p_1()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .child(self.render_settings_cat_tab(
                                "settings_cat_vehicle",
                                "🏎️ Véhicule & Pilotage",
                                SettingsCategory::VehicleControls,
                                COLOR_GREEN,
                                cx,
                            ))
                            .child(self.render_settings_cat_tab(
                                "settings_cat_display",
                                "🥽 Vidéo, VR & OSD",
                                SettingsCategory::DisplayOsd,
                                COLOR_CYAN,
                                cx,
                            ))
                            .child(self.render_settings_cat_tab(
                                "settings_cat_network",
                                "📡 Réseau & Radio",
                                SettingsCategory::NetworkRadio,
                                COLOR_ORANGE,
                                cx,
                            ))
                            .child(self.render_settings_cat_tab(
                                "settings_cat_dvr",
                                "🎥 DVR & Système",
                                SettingsCategory::DvrSystem,
                                COLOR_RED,
                                cx,
                            ))
                            .child(self.render_settings_cat_tab(
                                "settings_cat_all",
                                "📋 Tout afficher",
                                SettingsCategory::All,
                                COLOR_TEXT_MAIN,
                                cx,
                            )),
                    ),
            )
            // 2. Contenu scrollable de la catégorie sélectionnée
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .id("settings_view_scroll")
                    .overflow_y_scroll()
                    .gap_4()
                    .pr_1()
                    .when(
                        matches!(cat, SettingsCategory::VehicleControls | SettingsCategory::All),
                        |el| {
                            el.child(self.render_profiles_battery_card(cx))
                                .child(self.render_controller_card(cx))
                        },
                    )
                    .when(
                        matches!(cat, SettingsCategory::DisplayOsd | SettingsCategory::All),
                        |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap_3()
                                    .child(self.render_projection_optical_card(cx))
                                    .child(self.render_gpu_image_enhance_card(cx))
                                    .child(self.render_telemetry_card(cx)),
                            )
                        },
                    )
                    .when(
                        matches!(cat, SettingsCategory::NetworkRadio | SettingsCategory::All),
                        |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap_3()
                                    .child(self.render_vrx_card(cx))
                                    .child(self.render_nomad_card(cx)),
                            )
                        },
                    )
                    .when(
                        matches!(cat, SettingsCategory::DvrSystem | SettingsCategory::All),
                        |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap_3()
                                    .child(self.render_dvr_card(cx))
                                    .child(self.render_updates_card(cx)),
                            )
                        },
                    ),
            )
    }
}
