use super::super::theme::*;
use super::super::{ActiveTab, SteamFrameGpuiApp};
use crate::updater::{UpdateStatus, CURRENT_VERSION, GITHUB_REPO};
use gpui::{div, prelude::*, px, rgb, AnyElement, Context, IntoElement};

impl SteamFrameGpuiApp {
    /// Pastille discrète dans le header quand une mise à jour est disponible ou prête à redémarrer.
    pub(crate) fn render_header_update_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match &self.update_snapshot.status {
            UpdateStatus::Available(info) => {
                let accent = if info.prerelease { COLOR_ORANGE } else { COLOR_GREEN };
                let label = if info.prerelease {
                    format!("⬆️ {} (bêta)", info.tag_name)
                } else {
                    format!("⬆️ {}", info.tag_name)
                };
                Some(
                    div()
                        .id("header_update_pill")
                        .px_2()
                        .py_0p5()
                        .bg(rgb(0x132738))
                        .border_1()
                        .border_color(rgb(accent))
                        .rounded_md()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(accent))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = ActiveTab::Settings;
                            this.settings_category = super::super::SettingsCategory::DvrSystem;
                            cx.notify();
                        }))
                        .child(label)
                        .into_any_element(),
                )
            }
            UpdateStatus::Installed { .. } => Some(
                div()
                    .id("header_update_restart_pill")
                    .px_2()
                    .py_0p5()
                    .bg(rgb(COLOR_GREEN))
                    .rounded_md()
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(0x000000))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.relaunch_after_update();
                        cx.notify();
                    }))
                    .child("🔄 Redémarrer (MÀJ)")
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    /// Bandeau discret et refermable sous le header lorsqu'une mise à jour est détectée.
    pub(crate) fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.update_notice_dismissed || self.active_tab == ActiveTab::Settings {
            return None;
        }
        let UpdateStatus::Available(info) = &self.update_snapshot.status else {
            return None;
        };
        let accent = if info.prerelease { COLOR_ORANGE } else { COLOR_GREEN };
        let info_for_install = info.clone();
        let label = if info.prerelease {
            format!(
                "✨ Pré-version {} disponible (actuelle v{}) — installation directe sans recompilation.",
                info.tag_name, CURRENT_VERSION
            )
        } else {
            format!(
                "✨ Mise à jour {} disponible (actuelle v{}) — installation directe sans recompilation.",
                info.tag_name, CURRENT_VERSION
            )
        };
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1p5()
                .bg(rgb(0x132738))
                .border_1()
                .border_color(rgb(accent))
                .rounded_lg()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(COLOR_TEXT_MAIN))
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("banner_update_install_now")
                                .px_2p5()
                                .py_0p5()
                                .bg(rgb(accent))
                                .text_color(rgb(0x000000))
                                .rounded_md()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_tab = ActiveTab::Settings;
                                    this.settings_category = super::super::SettingsCategory::DvrSystem;
                                    this.update_manager
                                        .download_and_install_async(info_for_install.clone());
                                    cx.notify();
                                }))
                                .child("⬇️ Mettre à jour"),
                        )
                        .child(
                            div()
                                .id("banner_update_details")
                                .px_2()
                                .py_0p5()
                                .bg(rgb(COLOR_SURFACE_ELEVATED))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .rounded_md()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MAIN))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.active_tab = ActiveTab::Settings;
                                    this.settings_category = super::super::SettingsCategory::DvrSystem;
                                    cx.notify();
                                }))
                                .child("Détails"),
                        )
                        .child(
                            div()
                                .id("banner_update_dismiss")
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_notice_dismissed = true;
                                    cx.notify();
                                }))
                                .child("✕"),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_updates_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = &self.update_snapshot;
        let is_busy = matches!(
            snap.status,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing { .. }
        );

        let status_block = match &snap.status {
            UpdateStatus::Idle => div()
                .text_xs()
                .text_color(rgb(COLOR_TEXT_MUTED))
                .child("Prêt — cliquez sur « Vérifier » pour consulter GitHub Releases.")
                .into_any_element(),

            UpdateStatus::Checking => div()
                .text_xs()
                .text_color(rgb(COLOR_CYAN))
                .child("⏳ Vérification des releases GitHub en cours...")
                .into_any_element(),

            UpdateStatus::UpToDate { checked_at, .. } => div()
                .text_xs()
                .text_color(rgb(COLOR_GREEN))
                .child(format!(
                    "✅ Application à jour (v{} • vérifié à {})",
                    CURRENT_VERSION, checked_at
                ))
                .into_any_element(),

            UpdateStatus::Available(info) => {
                let info_for_install = info.clone();
                let size_mb = info.asset_size as f64 / (1024.0 * 1024.0);
                let excerpt = if info.body.is_empty() {
                    "Aucune note de version fournie.".to_string()
                } else {
                    let lines: Vec<&str> = info.body.lines().take(5).collect();
                    let joined = lines.join("\n");
                    if info.body.lines().count() > 5 {
                        format!("{}\n…", joined)
                    } else {
                        joined
                    }
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2p5()
                    .bg(rgb(0x132738))
                    .border_1()
                    .border_color(rgb(if info.prerelease { COLOR_ORANGE } else { COLOR_GREEN }))
                    .rounded_lg()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(if info.prerelease {
                                                COLOR_ORANGE
                                            } else {
                                                COLOR_GREEN
                                            }))
                                            .child(format!("🚀 {} disponible", info.tag_name)),
                                    )
                                    .when(info.prerelease, |el| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(COLOR_ORANGE))
                                                .text_color(rgb(0x000000))
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .child("PRÉ-VERSION"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child(format!("{:.1} Mo • {}", size_mb, info.asset_name)),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(COLOR_TEXT_MAIN))
                            .child(excerpt),
                    )
                    .child(
                        div()
                            .id("btn_install_update")
                            .px_3()
                            .py_1p5()
                            .bg(rgb(COLOR_GREEN))
                            .text_color(rgb(0x000000))
                            .rounded_md()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update_manager
                                    .download_and_install_async(info_for_install.clone());
                                cx.notify();
                            }))
                            .child(format!(
                                "⬇️ Télécharger & Installer {} (sans recompilation)",
                                info.tag_name
                            )),
                    )
                    .into_any_element()
            }

            UpdateStatus::Downloading {
                info,
                downloaded_bytes,
                total_bytes,
            } => {
                let pct = if *total_bytes > 0 {
                    ((*downloaded_bytes as f64 / *total_bytes as f64) * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                let dl_mb = *downloaded_bytes as f64 / (1024.0 * 1024.0);
                let tot_mb = *total_bytes as f64 / (1024.0 * 1024.0);
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(COLOR_CYAN))
                            .child(format!(
                                "⬇️ Téléchargement de {} : {:.1} / {:.1} Mo ({:.0}%)",
                                info.tag_name, dl_mb, tot_mb, pct
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.0))
                            .bg(rgb(COLOR_BG_DARK))
                            .rounded_sm()
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative((pct / 100.0) as f32))
                                    .bg(rgb(COLOR_CYAN)),
                            ),
                    )
                    .into_any_element()
            }

            UpdateStatus::Installing { info, stage } => div()
                .text_xs()
                .text_color(rgb(COLOR_CYAN))
                .child(format!("⚙️ Installation de {} : {}", info.tag_name, stage))
                .into_any_element(),

            UpdateStatus::Installed { version, .. } => div()
                .flex()
                .flex_col()
                .gap_2()
                .p_2p5()
                .bg(rgb(0x132b1f))
                .border_1()
                .border_color(rgb(COLOR_GREEN))
                .rounded_lg()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgb(COLOR_GREEN))
                        .child(format!(
                            "✅ {} installée ! Redémarrez pour appliquer la nouvelle version.",
                            version
                        )),
                )
                .child(
                    div()
                        .id("btn_relaunch_updated_app")
                        .px_3()
                        .py_1p5()
                        .bg(rgb(COLOR_GREEN))
                        .text_color(rgb(0x000000))
                        .rounded_md()
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.relaunch_after_update();
                            cx.notify();
                        }))
                        .child("🔄 Redémarrer l'application maintenant"),
                )
                .into_any_element(),

            UpdateStatus::Error(err) => div()
                .text_xs()
                .text_color(rgb(COLOR_RED))
                .child(format!("⚠️ {}", err))
                .into_any_element(),
        };

        self.render_settings_card(
            "🔄 8. Mises à jour (Sans recompilation)",
            COLOR_GREEN,
            div()
                .flex()
                .flex_col()
                .gap_3()
                // Informations version & architecture
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(COLOR_TEXT_MAIN))
                                .child(format!(
                                    "Version actuelle : v{} • Architecture : linux-{}",
                                    CURRENT_VERSION, snap.arch
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .child(format!(
                                    "Source : github.com/{} • Binaire : {}",
                                    GITHUB_REPO, snap.current_exe_display
                                )),
                        ),
                )
                // Vérification discrète au démarrage
                .child(self.render_setting_row(
                    "Vérification au démarrage",
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(self.render_selectable_pill(
                            "pill_update_auto_on",
                            "Activée (discrète)",
                            self.cfg.auto_check_updates,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.auto_check_updates = true;
                                this.controls.save_full_config(&this.cfg);
                                cx.notify();
                            }),
                        ))
                        .child(self.render_selectable_pill(
                            "pill_update_auto_off",
                            "Manuelle uniquement",
                            !self.cfg.auto_check_updates,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.auto_check_updates = false;
                                this.controls.save_full_config(&this.cfg);
                                cx.notify();
                            }),
                        )),
                ))
                // Canal de mise à jour
                .child(self.render_setting_row(
                    "Canal de versions",
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(self.render_selectable_pill(
                            "pill_update_channel_stable",
                            "Stable (v*)",
                            !self.cfg.update_include_prereleases,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.update_include_prereleases = false;
                                this.controls.save_full_config(&this.cfg);
                                cx.notify();
                            }),
                        ))
                        .child(self.render_selectable_pill(
                            "pill_update_channel_beta",
                            "Stable + Bêta (Pre-releases)",
                            self.cfg.update_include_prereleases,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.update_include_prereleases = true;
                                this.controls.save_full_config(&this.cfg);
                                cx.notify();
                            }),
                        )),
                ))
                // Statut dynamique
                .child(status_block)
                // Boutons d'action
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .pt_1()
                        .child(
                            div()
                                .id("btn_check_updates_now")
                                .flex_1()
                                .py_1p5()
                                .px_3()
                                .bg(rgb(COLOR_SURFACE_CARD))
                                .border_1()
                                .border_color(rgb(if is_busy {
                                    COLOR_BORDER_SUBTLE
                                } else {
                                    COLOR_CYAN
                                }))
                                .rounded_md()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(if is_busy {
                                    COLOR_TEXT_MUTED
                                } else {
                                    COLOR_CYAN
                                }))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_notice_dismissed = false;
                                    this.update_manager.check_async(
                                        this.cfg.update_include_prereleases,
                                        None,
                                        false,
                                    );
                                    cx.notify();
                                }))
                                .child("🔍 Vérifier maintenant"),
                        )
                        .when(snap.backup_available && !is_busy, |el| {
                            el.child(
                                div()
                                    .id("btn_rollback_update")
                                    .py_1p5()
                                    .px_3()
                                    .bg(rgb(COLOR_SURFACE_CARD))
                                    .border_1()
                                    .border_color(rgb(COLOR_ORANGE))
                                    .rounded_md()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_ORANGE))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.update_manager.rollback_async();
                                        cx.notify();
                                    }))
                                    .child("↩️ Restaurer .bak"),
                            )
                        }),
                ),
        )
    }
}
