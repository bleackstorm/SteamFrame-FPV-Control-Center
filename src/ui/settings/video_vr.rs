use super::super::theme::*;
use super::super::SteamFrameGpuiApp;
use crate::dvr::{DvrContainer, DvrMode};
use gpui::{div, prelude::*, rgb, Context, IntoElement};

impl SteamFrameGpuiApp {
    pub(super) fn render_projection_optical_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
self.render_settings_card(
                        "🥽 3. Projection VR & Correction Optique 140°",
                        COLOR_CYAN,
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            // Activation / Désactivation du mode VR OpenXR
                            .child(self.render_setting_row(
                                "Affichage Casque VR (OpenXR)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_vr_on",
                                        "🥽 Activé (Casque VR)",
                                        !self.cfg.headless,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_vr_enabled(true);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_vr_off",
                                        "🖥️ Désactivé (Mode Bureau léger)",
                                        self.cfg.headless,
                                        cx.listener(|this, _, _, cx| {
                                            this.set_vr_enabled(false);
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Passthrough VR (voir l'environnement réel dans le casque)
                            .child(self.render_setting_row(
                                "Passthrough Casque VR (Environnement réel)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_passthrough_off",
                                        "🕶️ Désactivé (Vue FPV)",
                                        !self.vr_passthrough_enabled,
                                        cx.listener(|this, _, _, cx| {
                                            this.controls.set_vr_passthrough(false);
                                            this.vr_passthrough_enabled = false;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_passthrough_on",
                                        "👁️ Activé (Voir l'environnement)",
                                        self.vr_passthrough_enabled,
                                        cx.listener(|this, _, _, cx| {
                                            this.vr_passthrough_enabled =
                                                this.controls.set_vr_passthrough(true);
                                            cx.notify();
                                        }),
                                    ))
                                    .when(!self.vr_passthrough_supported, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(COLOR_TEXT_MUTED))
                                                .child("(Non annoncé par le runtime OpenXR actif)"),
                                        )
                                    }),
                            ))
                            // Mode de projection
                            .child(self.render_setting_row(
                                "Mode de Projection VR",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_proj_dome",
                                        "Dôme 140° (Equirect2)",
                                        self.cfg.projection_mode.eq_ignore_ascii_case("dome"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.projection_mode = "dome".into();
                                            this.sync_optical_params();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_proj_cyl",
                                        "Cylindre 140°",
                                        self.cfg.projection_mode.eq_ignore_ascii_case("cylinder"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.projection_mode = "cylinder".into();
                                            this.sync_optical_params();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_proj_flat",
                                        "Quad Plat",
                                        self.cfg.projection_mode.eq_ignore_ascii_case("flat"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.projection_mode = "flat".into();
                                            this.sync_optical_params();
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Mode d'ancrage spatial VR (Head / World / Smooth)
                            .child(self.render_setting_row(
                                "Ancrage Spatial VR (Vidéo + OSD)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_lock_head",
                                        "Head (VIEW)",
                                        !self.cfg.vr_lock_mode.eq_ignore_ascii_case("world")
                                            && !self.cfg.vr_lock_mode.eq_ignore_ascii_case("smooth"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.vr_lock_mode = "head".into();
                                            this.sync_optical_params();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_lock_world",
                                        "World (LOCAL Yaw)",
                                        self.cfg.vr_lock_mode.eq_ignore_ascii_case("world"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.vr_lock_mode = "world".into();
                                            this.sync_optical_params();
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_lock_smooth",
                                        "Smooth (SLERP)",
                                        self.cfg.vr_lock_mode.eq_ignore_ascii_case("smooth"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.vr_lock_mode = "smooth".into();
                                            this.sync_optical_params();
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Champ de vision, Lentille k1/k2 et Distance virtuelle (réglables à chaud en VR)
                            .child(self.render_setting_row(
                                "Optique & Écran VR (Réglage à chaud)",
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_2p5()
                                    .rounded_md()
                                    .bg(rgb(COLOR_BG_DARK))
                                    .border_1()
                                    .border_color(rgb(COLOR_BORDER_SUBTLE))
                                    .child(self.render_optical_stepper_row(
                                        "opt_fov",
                                        "FOV Caméra",
                                        format!("{:.0}°", self.cfg.camera_fov_deg),
                                        |cfg, step| {
                                            cfg.camera_fov_deg =
                                                (cfg.camera_fov_deg + step * 5.0).clamp(70.0, 180.0);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_k1",
                                        "Distorsion k1",
                                        format!("{:+.2}", self.cfg.lens_k1),
                                        |cfg, step| {
                                            cfg.lens_k1 = (((cfg.lens_k1 + step * 0.02) * 100.0)
                                                .round()
                                                / 100.0)
                                                .clamp(-0.50, 0.50);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_k2",
                                        "Distorsion k2",
                                        format!("{:+.2}", self.cfg.lens_k2),
                                        |cfg, step| {
                                            cfg.lens_k2 = (((cfg.lens_k2 + step * 0.01) * 100.0)
                                                .round()
                                                / 100.0)
                                                .clamp(-0.25, 0.25);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_dist",
                                        "Distance Écran",
                                        format!("{:.1} m", self.cfg.screen_distance_m),
                                        |cfg, step| {
                                            cfg.screen_distance_m = (((cfg.screen_distance_m
                                                + step * 0.2)
                                                * 10.0)
                                                .round()
                                                / 10.0)
                                                .clamp(0.8, 4.0);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_smooth",
                                        "Amorti Smooth",
                                        format!(
                                            "{:.0}%",
                                            self.cfg.vr_hud_smoothing.clamp(0.0, 1.0) * 100.0
                                        ),
                                        |cfg, step| {
                                            cfg.vr_hud_smoothing = (((cfg.vr_hud_smoothing
                                                + step * 0.05)
                                                * 100.0)
                                                .round()
                                                / 100.0)
                                                .clamp(0.0, 1.0);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_offset_y",
                                        "Position Y (Haut/Bas)",
                                        {
                                            let y = self.cfg.screen_offset_y_deg.round() as i32;
                                            if y > 0 {
                                                format!("+{}° Haut", y)
                                            } else if y < 0 {
                                                format!("{}° Bas", y)
                                            } else {
                                                "0° Centre".to_string()
                                            }
                                        },
                                        |cfg, step| {
                                            cfg.screen_offset_y_deg = (cfg.screen_offset_y_deg
                                                + step)
                                                .round()
                                                .clamp(-30.0, 30.0);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_offset_x",
                                        "Position X (G/D)",
                                        {
                                            let x = self.cfg.screen_offset_x_deg.round() as i32;
                                            if x > 0 {
                                                format!("+{}° Droite", x)
                                            } else if x < 0 {
                                                format!("{}° Gauche", x)
                                            } else {
                                                "0° Centre".to_string()
                                            }
                                        },
                                        |cfg, step| {
                                            cfg.screen_offset_x_deg = (cfg.screen_offset_x_deg
                                                + step)
                                                .round()
                                                .clamp(-30.0, 30.0);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_osd_scale",
                                        "Taille OSD VR",
                                        format!(
                                            "{:.0}%",
                                            self.cfg.vr_osd_scale.clamp(0.55, 1.0) * 100.0
                                        ),
                                        |cfg, step| {
                                            cfg.vr_osd_scale = (((cfg.vr_osd_scale
                                                + step * 0.05)
                                                * 100.0)
                                                .round()
                                                / 100.0)
                                                .clamp(0.55, 1.0);
                                        },
                                        cx,
                                    ))
                                    .child(self.render_optical_stepper_row(
                                        "opt_osd_bg_opacity",
                                        "Opacité Fond OSD",
                                        if self.cfg.osd_bg_opacity_pct == 0 {
                                            "OFF".to_string()
                                        } else {
                                            format!("{}%", self.cfg.osd_bg_opacity_pct.min(100))
                                        },
                                        |cfg, step| {
                                            let next = (cfg.osd_bg_opacity_pct as i32
                                                + (step as i32) * 10)
                                                .clamp(0, 100);
                                            cfg.osd_bg_opacity_pct = next as u8;
                                        },
                                        cx,
                                    )),
                            )),
                    )
    }

    pub(super) fn render_gpu_image_enhance_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_settings_card(
            "✨ 3b. Image GPU, Horizon CRSF, 3D SBS & DMA-BUF",
            COLOR_ORANGE,
            div()
                .flex()
                .flex_col()
                .gap_2p5()
                .child(self.render_optical_stepper_row(
                    "gpu_bright",
                    "Luminosité",
                    format!("{:+.2}", self.cfg.video_brightness),
                    |c, d| c.video_brightness = (c.video_brightness + d * 0.05).clamp(-0.5, 0.5),
                    cx,
                ))
                .child(self.render_optical_stepper_row(
                    "gpu_contrast",
                    "Contraste",
                    format!("{:.2}x", self.cfg.video_contrast),
                    |c, d| c.video_contrast = (c.video_contrast + d * 0.1).clamp(0.5, 2.0),
                    cx,
                ))
                .child(self.render_optical_stepper_row(
                    "gpu_gamma",
                    "Gamma",
                    format!("{:.2}", self.cfg.video_gamma),
                    |c, d| c.video_gamma = (c.video_gamma + d * 0.1).clamp(0.5, 2.2),
                    cx,
                ))
                .child(self.render_optical_stepper_row(
                    "gpu_sharp",
                    "Netteté CAS",
                    format!("{:.0}%", self.cfg.video_sharpness * 100.0),
                    |c, d| c.video_sharpness = (c.video_sharpness + d * 0.1).clamp(0.0, 1.0),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(self.render_selectable_pill(
                            "pill_horizon_stab",
                            if self.cfg.horizon_stabilization {
                                "🧭 Horizon CRSF : ON"
                            } else {
                                "🧭 Horizon CRSF : OFF"
                            },
                            self.cfg.horizon_stabilization,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.horizon_stabilization = !this.cfg.horizon_stabilization;
                                this.controls.set_image_enhance(
                                    this.cfg.video_brightness,
                                    this.cfg.video_contrast,
                                    this.cfg.video_gamma,
                                    this.cfg.video_sharpness,
                                    this.cfg.horizon_stabilization,
                                    this.cfg.stereo_sbs,
                                );
                                cx.notify();
                            }),
                        ))
                        .child(self.render_selectable_pill(
                            "pill_stereo_sbs",
                            if self.cfg.stereo_sbs {
                                "🥽 3D Stéréo SBS : ON"
                            } else {
                                "🥽 3D Stéréo SBS : OFF"
                            },
                            self.cfg.stereo_sbs,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.stereo_sbs = !this.cfg.stereo_sbs;
                                this.controls.set_image_enhance(
                                    this.cfg.video_brightness,
                                    this.cfg.video_contrast,
                                    this.cfg.video_gamma,
                                    this.cfg.video_sharpness,
                                    this.cfg.horizon_stabilization,
                                    this.cfg.stereo_sbs,
                                );
                                cx.notify();
                            }),
                        ))
                        .child(self.render_selectable_pill(
                            "pill_dmabuf",
                            if self.cfg.zero_copy_dmabuf {
                                "⚡ DMA-BUF Zéro-Copie : ON"
                            } else {
                                "⚡ DMA-BUF Zéro-Copie : OFF"
                            },
                            self.cfg.zero_copy_dmabuf,
                            cx.listener(|this, _, _, cx| {
                                this.cfg.zero_copy_dmabuf = !this.cfg.zero_copy_dmabuf;
                                this.restart_engine_async("Bascule DMA-BUF zéro-copie");
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .id("btn_reset_gpu_enhance")
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(COLOR_SURFACE_CARD))
                        .border_1()
                        .border_color(rgb(COLOR_BORDER_SUBTLE))
                        .text_xs()
                        .text_color(rgb(COLOR_TEXT_MUTED))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cfg.video_brightness = 0.0;
                            this.cfg.video_contrast = 1.0;
                            this.cfg.video_gamma = 1.0;
                            this.cfg.video_sharpness = 0.0;
                            this.cfg.horizon_stabilization = false;
                            this.cfg.stereo_sbs = false;
                            this.controls
                                .set_image_enhance(0.0, 1.0, 1.0, 0.0, false, false);
                            cx.notify();
                        }))
                        .child("↺ Réinitialiser réglages image GPU"),
                ),
        )
    }

    pub(super) fn render_telemetry_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
self.render_settings_card(
                        "📊 4. Télémétrie OSD & MAVLink",
                        COLOR_GREEN,
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(self.render_setting_row(
                                "État Télémétrie & OSD",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_telem_on",
                                        "Activé (ON)",
                                        self.cfg.telemetry_enabled,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.telemetry_enabled = true;
                                            this.controls.set_telemetry_enabled(true);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_telem_off",
                                        "Désactivé (OFF)",
                                        !self.cfg.telemetry_enabled,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.telemetry_enabled = false;
                                            this.controls.set_telemetry_enabled(false);
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            .child(self.render_setting_row(
                                "Port UDP Écoute MAVLink",
                                div()
                                    .text_xs()
                                    .text_color(rgb(COLOR_TEXT_MAIN))
                                    .child(format!("0.0.0.0:{}", self.cfg.telemetry_udp_port)),
                            ))
                            .child(self.render_setting_row(
                                "Alertes Audio Casque (Batterie / LQ / Armement / DVR)",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_audio_on",
                                        "🔊 Activées",
                                        self.cfg.audio_alerts_enabled,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.audio_alerts_enabled = true;
                                            this.controls.set_audio_alerts_enabled(true);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_audio_off",
                                        "🔇 Muet",
                                        !self.cfg.audio_alerts_enabled,
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.audio_alerts_enabled = false;
                                            this.controls.set_audio_alerts_enabled(false);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .id("btn_audio_vol_down")
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(COLOR_TEXT_MAIN))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let next = this.cfg.audio_volume_pct.saturating_sub(10);
                                                this.cfg.audio_volume_pct = next;
                                                this.controls.set_audio_volume_pct(next);
                                                cx.notify();
                                            }))
                                            .child("-10%"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(COLOR_CYAN))
                                            .child(format!("{}%", self.cfg.audio_volume_pct)),
                                    )
                                    .child(
                                        div()
                                            .id("btn_audio_vol_up")
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                                            .border_1()
                                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(COLOR_TEXT_MAIN))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let next = (this.cfg.audio_volume_pct + 10).min(100);
                                                this.cfg.audio_volume_pct = next;
                                                this.controls.set_audio_volume_pct(next);
                                                cx.notify();
                                            }))
                                            .child("+10%"),
                                    )
                                    .child(
                                        div()
                                            .id("btn_audio_test_beep")
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .bg(rgb(COLOR_CYAN))
                                            .text_color(rgb(0x000000))
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, _cx| {
                                                this.controls.trigger_audio_test_beep();
                                            }))
                                            .child("🔔 Tester Bip"),
                                    ),
                            )),
                    )
    }

    pub(super) fn render_dvr_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
self.render_settings_card(
                        "🎥 5. Enregistreur Vidéo DVR",
                        COLOR_RED,
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            // Format de conteneur
                            .child(self.render_setting_row(
                                "Format Conteneur",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_dvr_mkv",
                                        "MKV (Résistant)",
                                        self.cfg.dvr_format.eq_ignore_ascii_case("mkv"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.dvr_format = "mkv".into();
                                            this.controls.update_dvr_config(
                                                this.cfg.dvr_dir.clone(),
                                                DvrContainer::Mkv,
                                                DvrMode::from_str(&this.cfg.dvr_mode),
                                            );
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_dvr_mp4",
                                        "MP4 (Standard)",
                                        self.cfg.dvr_format.eq_ignore_ascii_case("mp4"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.dvr_format = "mp4".into();
                                            this.controls.update_dvr_config(
                                                this.cfg.dvr_dir.clone(),
                                                DvrContainer::Mp4,
                                                DvrMode::from_str(&this.cfg.dvr_mode),
                                            );
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Mode d'enregistrement
                            .child(self.render_setting_row(
                                "Mode Enregistrement",
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_dvr_copy",
                                        "Direct 0% CPU",
                                        self.cfg.dvr_mode.eq_ignore_ascii_case("copy"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.dvr_mode = "copy".into();
                                            this.controls.update_dvr_config(
                                                this.cfg.dvr_dir.clone(),
                                                DvrContainer::from_str(&this.cfg.dvr_format),
                                                DvrMode::StreamCopy,
                                            );
                                            cx.notify();
                                        }),
                                    ))
                                    .child(self.render_selectable_pill(
                                        "pill_dvr_osd",
                                        "Avec OSD incrusté",
                                        self.cfg.dvr_mode.eq_ignore_ascii_case("composited") || self.cfg.dvr_mode.eq_ignore_ascii_case("osd"),
                                        cx.listener(|this, _, _, cx| {
                                            this.cfg.dvr_mode = "composited".into();
                                            this.controls.update_dvr_config(
                                                this.cfg.dvr_dir.clone(),
                                                DvrContainer::from_str(&this.cfg.dvr_format),
                                                DvrMode::CompositedOsd,
                                            );
                                            cx.notify();
                                        }),
                                    )),
                            ))
                            // Statut & Action
                            .child(self.render_setting_row(
                                "Statut DVR",
                                div()
                                    .text_xs()
                                    .text_color(if self.dvr_recording { rgb(COLOR_RED) } else { rgb(COLOR_TEXT_MUTED) })
                                    .child(if self.dvr_recording {
                                        let mins = self.dvr_elapsed_secs / 60;
                                        let secs = self.dvr_elapsed_secs % 60;
                                        let mb = self.dvr_file_size_bytes as f64 / (1024.0 * 1024.0);
                                        format!("● ACTIF : {:02}:{:02} ({} frames, {:.1} Mo)", mins, secs, self.dvr_frames_recorded, mb)
                                    } else {
                                        "Inactif (Prêt à enregistrer)".to_string()
                                    }),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .pt_1()
                                    .child(
                                        div()
                                            .id("btn_toggle_dvr_card")
                                            .flex_1()
                                            .px_2()
                                            .py_1p5()
                                            .bg(if self.dvr_recording { rgb(COLOR_RED) } else { rgb(COLOR_SURFACE_CARD) })
                                            .border_1()
                                            .border_color(if self.dvr_recording { rgb(COLOR_RED) } else { rgb(COLOR_BORDER_SUBTLE) })
                                            .rounded_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(if self.dvr_recording { rgb(0xffffff) } else { rgb(COLOR_TEXT_MAIN) })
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
                                                "🔴 Démarrer DVR"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("btn_open_recordings_from_dvr_card")
                                            .px_3()
                                            .py_1p5()
                                            .bg(rgb(0x132738))
                                            .border_1()
                                            .border_color(rgb(COLOR_CYAN))
                                            .rounded_md()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(COLOR_CYAN))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.active_tab = crate::ui::ActiveTab::Recordings;
                                                this.refresh_recordings();
                                                cx.notify();
                                            }))
                                            .child("🎬 Enregistrements"),
                                    ),
                            )
                            // Simulateur de flux vidéo live (test sans voiture)
                            .child(self.render_setting_row(
                                "Test Vidéo Live (Loopback)",
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(self.render_selectable_pill(
                                        "pill_live_video_test_dvr",
                                        if self.controls.is_live_video_test_enabled() {
                                            "📡 Flux Test ACTIF (Arrêter)"
                                        } else {
                                            "📡 Simuler Flux Live"
                                        },
                                        self.controls.is_live_video_test_enabled(),
                                        cx.listener(|this, _, _, cx| {
                                            let _ = this.controls.toggle_live_video_test();
                                            cx.notify();
                                        }),
                                    )),
                            )),
                    )
    }
}
