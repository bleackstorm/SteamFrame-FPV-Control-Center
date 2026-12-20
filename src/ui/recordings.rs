use super::theme::*;
use super::SteamFrameGpuiApp;
use crate::dvr::{
    delete_recording, format_file_size, rename_recording, scan_recordings, sort_recordings,
    RecordingEntry, RecordingFilter, RecordingKind, RecordingSortOrder,
};
use gpui::{div, prelude::*, rgb, Context, IntoElement, KeyDownEvent};
use std::path::Path;
use std::process::Command;

impl SteamFrameGpuiApp {
    /// Recharge la liste des enregistrements depuis `self.cfg.dvr_dir`.
    pub(super) fn refresh_recordings(&mut self) {
        let active_name = if self.dvr_recording && !self.dvr_filename.is_empty() {
            Some(self.dvr_filename.as_str())
        } else {
            None
        };
        match scan_recordings(&self.cfg.dvr_dir, active_name) {
            Ok(mut list) => {
                sort_recordings(&mut list, self.recordings_sort);
                self.recordings_list = list;
                // Nettoyer une confirmation ou un renommage devenu obsolète
                if let Some(ref target) = self.recording_delete_confirm {
                    if !self.recordings_list.iter().any(|e| &e.path == target) {
                        self.recording_delete_confirm = None;
                    }
                }
                if let Some(ref target) = self.recording_rename_target {
                    if !self.recordings_list.iter().any(|e| &e.path == target) {
                        self.recording_rename_target = None;
                        self.recording_rename_buf.clear();
                    }
                }
            }
            Err(e) => {
                self.recordings_feedback = Some((format!("Erreur lecture dossier : {}", e), true));
            }
        }
    }

    fn open_in_system_app(&mut self, target: &Path, label: &str) {
        match Command::new("xdg-open").arg(target).spawn() {
            Ok(_) => {
                self.recordings_feedback = Some((format!("Ouverture : {}", label), false));
            }
            Err(e) => {
                self.recordings_feedback = Some((
                    format!("Impossible d'ouvrir '{}' (xdg-open : {})", label, e),
                    true,
                ));
            }
        }
    }

    pub(super) fn commit_recording_rename(&mut self) {
        let Some(target_path) = self.recording_rename_target.clone() else {
            return;
        };
        let Some(entry) = self
            .recordings_list
            .iter()
            .find(|e| e.path == target_path)
            .cloned()
        else {
            self.recording_rename_target = None;
            self.recording_rename_buf.clear();
            return;
        };

        let new_stem = self.recording_rename_buf.trim().to_string();
        match rename_recording(&entry, &new_stem) {
            Ok(new_path) => {
                let new_name = new_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&new_stem)
                    .to_string();
                log::info!(
                    "[DVR] Enregistrement renommé : '{}' -> '{}'",
                    entry.filename,
                    new_name
                );
                self.recording_rename_target = None;
                self.recording_rename_buf.clear();
                self.recordings_feedback = Some((format!("Renommé en '{}'", new_name), false));
                self.refresh_recordings();
            }
            Err(e) => {
                self.recordings_feedback = Some((format!("Renommage impossible : {}", e), true));
            }
        }
    }

    pub(super) fn handle_recording_rename_key_down(&mut self, ev: &KeyDownEvent) {
        if self.recording_rename_target.is_none() {
            return;
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.recording_rename_target = None;
                self.recording_rename_buf.clear();
            }
            "enter" => {
                self.commit_recording_rename();
            }
            "backspace" => {
                self.recording_rename_buf.pop();
            }
            _ => {
                if let Some(ch_str) = &ev.keystroke.key_char {
                    for ch in ch_str.chars() {
                        if self.recording_rename_buf.len() < 120
                            && !matches!(
                                ch,
                                '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                            )
                            && !ch.is_control()
                        {
                            self.recording_rename_buf.push(ch);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn render_recordings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let total_count = self.recordings_list.len();
        let total_bytes: u64 = self
            .recordings_list
            .iter()
            .map(RecordingEntry::total_size_bytes)
            .sum();

        let filtered: Vec<RecordingEntry> = self
            .recordings_list
            .iter()
            .filter(|e| e.matches_filter(self.recordings_filter))
            .cloned()
            .collect();

        let filtered_count = filtered.len();
        let dvr_count = self
            .recordings_list
            .iter()
            .filter(|e| e.kind == RecordingKind::Dvr)
            .count();
        let replay_count = self
            .recordings_list
            .iter()
            .filter(|e| e.kind == RecordingKind::Replay)
            .count();
        let gpx_count = self
            .recordings_list
            .iter()
            .filter(|e| e.gpx_path.is_some())
            .count();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(COLOR_SURFACE_CARD))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .p_4()
            .gap_3()
            .overflow_hidden()
            .when_some(self.recording_focus_handle.as_ref(), |d, fh| {
                d.track_focus(fh).on_key_down(cx.listener(
                    |this, ev: &KeyDownEvent, _, cx| {
                        this.handle_recording_rename_key_down(ev);
                        cx.notify();
                    },
                ))
            })
            // 1. Barre d'outils principale
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                    .pb_3()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(COLOR_CYAN))
                                    .child("🎬 Gestionnaire d'Enregistrements DVR"),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .bg(rgb(COLOR_SURFACE_ELEVATED))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .rounded_md()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MAIN))
                                    .child(format!(
                                        "{} fichier{}  •  {}",
                                        total_count,
                                        if total_count > 1 { "s" } else { "" },
                                        format_file_size(total_bytes)
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child(format!("📁 {}", self.cfg.dvr_dir)),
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
                                    .id("btn_rec_refresh")
                                    .px_3()
                                    .py_1()
                                    .bg(rgb(COLOR_SURFACE_ELEVATED))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .rounded_md()
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_recordings();
                                        this.recordings_feedback =
                                            Some(("Liste actualisée".to_string(), false));
                                        cx.notify();
                                    }))
                                    .child("🔄 Actualiser"),
                            )
                            .child(
                                div()
                                    .id("btn_rec_open_dir")
                                    .px_3()
                                    .py_1()
                                    .bg(rgb(COLOR_SURFACE_ELEVATED))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .rounded_md()
                                    .text_xs()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let dir = Path::new(&this.cfg.dvr_dir).to_path_buf();
                                        if !dir.exists() {
                                            if let Err(e) = std::fs::create_dir_all(&dir) {
                                                this.recordings_feedback = Some((
                                                    format!("Impossible de créer le dossier : {}", e),
                                                    true,
                                                ));
                                                cx.notify();
                                                return;
                                            }
                                        }
                                        let label = this.cfg.dvr_dir.clone();
                                        this.open_in_system_app(&dir, &label);
                                        cx.notify();
                                    }))
                                    .child("📂 Ouvrir dossier"),
                            )
                            .child(
                                div()
                                    .id("btn_rec_instant_replay")
                                    .px_3()
                                    .py_1()
                                    .bg(rgb(COLOR_SURFACE_ELEVATED))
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
                                        this.recordings_feedback = Some((
                                            "Export Instant Replay (30s) lancé...".to_string(),
                                            false,
                                        ));
                                        cx.notify();
                                    }))
                                    .child("⏪ Replay 30s"),
                            )
                            .child(
                                div()
                                    .id("btn_rec_toggle_dvr")
                                    .px_3()
                                    .py_1()
                                    .bg(if self.dvr_recording {
                                        rgb(COLOR_RED)
                                    } else {
                                        rgb(COLOR_SURFACE_ELEVATED)
                                    })
                                    .border_1()
                                    .border_color(if self.dvr_recording {
                                        rgb(COLOR_RED)
                                    } else {
                                        rgb(COLOR_BORDER_SUBTLE)
                                    })
                                    .rounded_md()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(if self.dvr_recording {
                                        rgb(0xffffff)
                                    } else {
                                        rgb(COLOR_TEXT_MAIN)
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.dvr_recording {
                                            this.controls.stop_dvr();
                                        } else {
                                            this.controls.start_dvr();
                                        }
                                        cx.notify();
                                    }))
                                    .child(if self.dvr_recording {
                                        "⏹ Arrêter DVR"
                                    } else {
                                        "🔴 Enregistrer"
                                    }),
                            ),
                    ),
            )
            // 2. Barre de filtres et de tri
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
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(self.render_rec_filter_pill(
                                "rec_filter_all",
                                &format!("Tous ({})", total_count),
                                RecordingFilter::All,
                                COLOR_CYAN,
                                cx,
                            ))
                            .child(self.render_rec_filter_pill(
                                "rec_filter_dvr",
                                &format!("🎥 DVR ({})", dvr_count),
                                RecordingFilter::DvrOnly,
                                COLOR_CYAN,
                                cx,
                            ))
                            .child(self.render_rec_filter_pill(
                                "rec_filter_replay",
                                &format!("⏪ Replays ({})", replay_count),
                                RecordingFilter::ReplayOnly,
                                COLOR_ORANGE,
                                cx,
                            ))
                            .child(self.render_rec_filter_pill(
                                "rec_filter_gpx",
                                &format!("📍 Avec GPX ({})", gpx_count),
                                RecordingFilter::WithGpx,
                                COLOR_GREEN,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child("Tri :"),
                            )
                            .child(self.render_rec_sort_pill(
                                "rec_sort_newest",
                                "Récents",
                                RecordingSortOrder::NewestFirst,
                                cx,
                            ))
                            .child(self.render_rec_sort_pill(
                                "rec_sort_oldest",
                                "Anciens",
                                RecordingSortOrder::OldestFirst,
                                cx,
                            ))
                            .child(self.render_rec_sort_pill(
                                "rec_sort_largest",
                                "Taille",
                                RecordingSortOrder::LargestFirst,
                                cx,
                            ))
                            .child(self.render_rec_sort_pill(
                                "rec_sort_name",
                                "Nom",
                                RecordingSortOrder::NameAsc,
                                cx,
                            )),
                    ),
            )
            // 3. Bannière de retour d'action (si présente)
            .when_some(self.recordings_feedback.as_ref(), |el, (msg, is_err)| {
                let border_col = if *is_err { COLOR_RED } else { COLOR_GREEN };
                let bg_col = if *is_err { 0x261216 } else { 0x10241d };
                el.child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .px_3()
                        .py_1p5()
                        .bg(rgb(bg_col))
                        .border_1()
                        .border_color(rgb(border_col))
                        .rounded_md()
                        .text_xs()
                        .child(
                            div()
                                .text_color(rgb(if *is_err { COLOR_RED } else { COLOR_GREEN }))
                                .child(msg.clone()),
                        )
                        .child(
                            div()
                                .id("btn_rec_dismiss_feedback")
                                .px_1p5()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.recordings_feedback = None;
                                    cx.notify();
                                }))
                                .child("✕"),
                        ),
                )
            })
            // 4. Liste scrollable des enregistrements
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .id("recordings_scroll_list")
                    .overflow_y_scroll()
                    .gap_2()
                    .pr_1()
                    .when(filtered_count == 0, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .py_8()
                                .gap_2()
                                .bg(rgb(COLOR_SURFACE_ELEVATED))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .rounded_lg()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(COLOR_TEXT_MAIN))
                                        .child(if total_count == 0 {
                                            "Aucun enregistrement DVR trouvé"
                                        } else {
                                            "Aucun enregistrement ne correspond à ce filtre"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_MUTED))
                                        .child(if total_count == 0 {
                                            format!(
                                                "Les vidéos enregistrées dans '{}' (.mkv / .mp4 + .srt / .gpx) apparaîtront ici.",
                                                self.cfg.dvr_dir
                                            )
                                        } else {
                                            "Sélectionnez 'Tous' pour afficher l'ensemble de vos enregistrements.".to_string()
                                        }),
                                ),
                        )
                    })
                    .children(
                        filtered
                            .into_iter()
                            .enumerate()
                            .map(|(idx, entry)| self.render_recording_row(idx, entry, cx)),
                    ),
            )
    }

    fn render_rec_filter_pill(
        &self,
        id: &'static str,
        label: &str,
        filter: RecordingFilter,
        active_color: u32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.recordings_filter == filter;
        div()
            .id(id)
            .px_2p5()
            .py_1()
            .bg(if active {
                rgb(0x1a2638)
            } else {
                rgb(COLOR_SURFACE_ELEVATED)
            })
            .border_1()
            .border_color(if active {
                rgb(active_color)
            } else {
                rgb(COLOR_BORDER_SUBTLE)
            })
            .rounded_md()
            .text_xs()
            .text_color(if active {
                rgb(active_color)
            } else {
                rgb(COLOR_TEXT_MUTED)
            })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.recordings_filter = filter;
                cx.notify();
            }))
            .child(label.to_string())
    }

    fn render_rec_sort_pill(
        &self,
        id: &'static str,
        label: &str,
        order: RecordingSortOrder,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.recordings_sort == order;
        div()
            .id(id)
            .px_2()
            .py_1()
            .bg(if active {
                rgb(0x1a2638)
            } else {
                rgb(COLOR_SURFACE_ELEVATED)
            })
            .border_1()
            .border_color(if active {
                rgb(COLOR_CYAN)
            } else {
                rgb(COLOR_BORDER_SUBTLE)
            })
            .rounded_md()
            .text_xs()
            .text_color(if active {
                rgb(COLOR_CYAN)
            } else {
                rgb(COLOR_TEXT_MUTED)
            })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.recordings_sort = order;
                sort_recordings(&mut this.recordings_list, order);
                cx.notify();
            }))
            .child(label.to_string())
    }

    fn render_recording_row(
        &self,
        idx: usize,
        entry: RecordingEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_renaming = self.recording_rename_target.as_ref() == Some(&entry.path);
        let is_confirming_delete = self.recording_delete_confirm.as_ref() == Some(&entry.path);

        let (kind_label, kind_color) = if entry.is_active {
            ("● REC", COLOR_RED)
        } else {
            match entry.kind {
                RecordingKind::Dvr => ("🎥 DVR", COLOR_CYAN),
                RecordingKind::Replay => ("⏪ REPLAY", COLOR_ORANGE),
                RecordingKind::Other => ("🎞️ VID", COLOR_TEXT_MUTED),
            }
        };

        let total_size = entry.total_size_bytes();
        let size_text = if total_size > entry.size_bytes {
            format!(
                "{} (+ compagnons : {})",
                format_file_size(entry.size_bytes),
                format_file_size(total_size - entry.size_bytes)
            )
        } else {
            format_file_size(entry.size_bytes)
        };

        let entry_for_open = entry.clone();
        let entry_for_rename = entry.clone();
        let entry_for_del_ask = entry.clone();
        let entry_for_del_confirm = entry.clone();

        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap_3()
            .px_3()
            .py_2p5()
            .bg(rgb(COLOR_SURFACE_ELEVATED))
            .border_1()
            .border_color(if entry.is_active {
                rgb(COLOR_RED)
            } else if is_renaming {
                rgb(COLOR_CYAN)
            } else if is_confirming_delete {
                rgb(COLOR_ORANGE)
            } else {
                rgb(COLOR_BORDER_SUBTLE)
            })
            .rounded_lg()
            // Gauche : badge type + infos fichier / champ de renommage
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .bg(rgb(COLOR_SURFACE_CARD))
                            .border_1()
                            .border_color(rgb(kind_color))
                            .rounded_md()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(kind_color))
                            .child(kind_label),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(if is_renaming {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .bg(rgb(COLOR_SURFACE_CARD))
                                            .border_1()
                                            .border_color(rgb(COLOR_CYAN))
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MAIN))
                                            .child(format!(
                                                "{}|.{}",
                                                self.recording_rename_buf,
                                                entry.extension.to_ascii_lowercase()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(("btn_rec_rename_ok", idx))
                                            .px_2()
                                            .py_0p5()
                                            .bg(rgb(0x10241d))
                                            .border_1()
                                            .border_color(rgb(COLOR_GREEN))
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(rgb(COLOR_GREEN))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.commit_recording_rename();
                                                cx.notify();
                                            }))
                                            .child("✓ Valider"),
                                    )
                                    .child(
                                        div()
                                            .id(("btn_rec_rename_cancel", idx))
                                            .px_2()
                                            .py_0p5()
                                            .bg(rgb(COLOR_SURFACE_CARD))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .rounded_md()
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.recording_rename_target = None;
                                                this.recording_rename_buf.clear();
                                                cx.notify();
                                            }))
                                            .child("✕ Annuler"),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(COLOR_TEXT_MAIN))
                                            .child(entry.filename.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .bg(rgb(COLOR_SURFACE_CARD))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .rounded_sm()
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .child(entry.extension.clone()),
                                    )
                                    .when(entry.srt_path.is_some(), |el| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .bg(rgb(0x102030))
                                                .border_1()
                                                .border_color(rgb(COLOR_CYAN))
                                                .rounded_sm()
                                                .text_xs()
                                                .text_color(rgb(COLOR_CYAN))
                                                .child("SRT"),
                                        )
                                    })
                                    .when(entry.gpx_path.is_some(), |el| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .bg(rgb(0x10241d))
                                                .border_1()
                                                .border_color(rgb(COLOR_GREEN))
                                                .rounded_sm()
                                                .text_xs()
                                                .text_color(rgb(COLOR_GREEN))
                                                .child("GPX"),
                                        )
                                    })
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MUTED))
                                    .child(format!(
                                        "🕒 {}  •  💾 {}",
                                        entry.modified_display, size_text
                                    )),
                            ),
                    ),
            )
            // Droite : boutons d'action
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("btn_rec_play", idx))
                            .px_2p5()
                            .py_1()
                            .bg(rgb(0x132738))
                            .border_1()
                            .border_color(rgb(COLOR_CYAN))
                            .rounded_md()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(COLOR_CYAN))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_in_system_app(
                                    &entry_for_open.path,
                                    &entry_for_open.filename,
                                );
                                cx.notify();
                            }))
                            .child("▶ Lire"),
                    )
                    .when(!entry.is_active && !is_renaming, |el| {
                        el.child(
                            div()
                                .id(("btn_rec_rename", idx))
                                .px_2p5()
                                .py_1()
                                .bg(rgb(COLOR_SURFACE_CARD))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .rounded_md()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MAIN))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.recording_delete_confirm = None;
                                    this.recording_rename_target =
                                        Some(entry_for_rename.path.clone());
                                    this.recording_rename_buf = entry_for_rename.stem.clone();
                                    if let Some(fh) = &this.recording_focus_handle {
                                        window.focus(fh);
                                    }
                                    cx.notify();
                                }))
                                .child("✏️ Renommer"),
                        )
                    })
                    .when(!entry.is_active && is_confirming_delete, |el| {
                        el.child(
                            div()
                                .id(("btn_rec_del_confirm", idx))
                                .px_2p5()
                                .py_1()
                                .bg(rgb(COLOR_RED))
                                .border_1()
                                .border_color(rgb(COLOR_RED))
                                .rounded_md()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    match delete_recording(&entry_for_del_confirm) {
                                        Ok(n) => {
                                            log::info!(
                                                "[DVR] Enregistrement supprimé : '{}' ({} fichier(s))",
                                                entry_for_del_confirm.filename,
                                                n
                                            );
                                            this.recording_delete_confirm = None;
                                            this.recordings_feedback = Some((
                                                format!(
                                                    "Supprimé : '{}' ({} fichier{})",
                                                    entry_for_del_confirm.filename,
                                                    n,
                                                    if n > 1 { "s" } else { "" }
                                                ),
                                                false,
                                            ));
                                            this.refresh_recordings();
                                        }
                                        Err(e) => {
                                            this.recording_delete_confirm = None;
                                            this.recordings_feedback = Some((
                                                format!("Suppression impossible : {}", e),
                                                true,
                                            ));
                                        }
                                    }
                                    cx.notify();
                                }))
                                .child("⚠️ Confirmer"),
                        )
                        .child(
                            div()
                                .id(("btn_rec_del_cancel", idx))
                                .px_2()
                                .py_1()
                                .bg(rgb(COLOR_SURFACE_CARD))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .rounded_md()
                                .text_xs()
                                .text_color(rgb(COLOR_TEXT_MUTED))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.recording_delete_confirm = None;
                                    cx.notify();
                                }))
                                .child("Annuler"),
                        )
                    })
                    .when(!entry.is_active && !is_confirming_delete, |el| {
                        el.child(
                            div()
                                .id(("btn_rec_del_ask", idx))
                                .px_2p5()
                                .py_1()
                                .bg(rgb(COLOR_SURFACE_CARD))
                                .border_1()
                                .border_color(rgb(COLOR_BORDER_SUBTLE))
                                .rounded_md()
                                .text_xs()
                                .text_color(rgb(COLOR_RED))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.recording_rename_target = None;
                                    this.recording_rename_buf.clear();
                                    this.recording_delete_confirm =
                                        Some(entry_for_del_ask.path.clone());
                                    cx.notify();
                                }))
                                .child("🗑️ Supprimer"),
                        )
                    }),
            )
    }
}
