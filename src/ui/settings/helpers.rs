use super::super::theme::*;
use super::super::SteamFrameGpuiApp;
use crate::config::AppConfig;
use crate::controller::GearSpeedLimits;
use crate::dome_projection::{ProjectionMode, VrLockMode};
use crate::engine::LiveOpticalParams;
use crate::nomad_elrs::NomadHeadTracker;
use gpui::{div, prelude::*, px, rgb, App, Context, ElementId, IntoElement, Window};

impl SteamFrameGpuiApp {
    pub(super) fn render_settings_card(&self, title: &str, accent_color: u32, content: impl IntoElement) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .min_w(px(300.0))
            .flex_1()
            .overflow_hidden()
            .bg(rgb(COLOR_SURFACE_ELEVATED))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(accent_color))
                    .child(title.to_string()),
            )
            .child(content)
    }

    pub(super) fn render_mock_axis_row(
        &self,
        axis: &'static str,
        label: &str,
        value_deg: f32,
        max_deg: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let crsf = NomadHeadTracker::deg_to_crsf(value_deg, max_deg);
        let pwm = NomadHeadTracker::crsf_to_pwm_us(crsf);
        let step_btn = |suffix: &'static str, text: &'static str, delta: f32, reset: bool| {
            let id = match (axis, suffix) {
                ("pan", "m10") => "mock_pan_m10",
                ("pan", "m1") => "mock_pan_m1",
                ("pan", "0") => "mock_pan_0",
                ("pan", "p1") => "mock_pan_p1",
                ("pan", "p10") => "mock_pan_p10",
                ("tilt", "m10") => "mock_tilt_m10",
                ("tilt", "m1") => "mock_tilt_m1",
                ("tilt", "0") => "mock_tilt_0",
                ("tilt", "p1") => "mock_tilt_p1",
                ("tilt", "p10") => "mock_tilt_p10",
                ("roll", "m10") => "mock_roll_m10",
                ("roll", "m1") => "mock_roll_m1",
                ("roll", "0") => "mock_roll_0",
                ("roll", "p1") => "mock_roll_p1",
                _ => "mock_roll_p10",
            };
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .bg(rgb(COLOR_SURFACE_ELEVATED))
                .border_1()
                .border_color(rgb(COLOR_BORDER_SUBTLE))
                .rounded_md()
                .text_xs()
                .text_color(rgb(COLOR_TEXT_MAIN))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (target, max_val) = match axis {
                        "pan" => (&mut this.mock_pan_deg, this.cfg.max_pan_deg),
                        "tilt" => (&mut this.mock_tilt_deg, this.cfg.max_tilt_deg),
                        _ => (&mut this.mock_roll_deg, this.cfg.max_roll_deg),
                    };
                    if reset {
                        *target = 0.0;
                    } else {
                        *target = (*target + delta).clamp(-max_val, max_val);
                    }
                    cx.notify();
                }))
                .child(text)
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(COLOR_TEXT_MAIN))
                    .child(format!(
                        "{} : {:+.0}° (CRSF {} / {}µs)",
                        label, value_deg, crsf, pwm
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(step_btn("m10", "-10°", -10.0, false))
                    .child(step_btn("m1", "-1°", -1.0, false))
                    .child(step_btn("0", "0°", 0.0, true))
                    .child(step_btn("p1", "+1°", 1.0, false))
                    .child(step_btn("p10", "+10°", 10.0, false)),
            )
    }

    pub(super) fn apply_gear_speed_limits(&mut self) {
        let sanitized = GearSpeedLimits {
            forward_min: self.cfg.gaz_avant_min,
            forward_max: [
                self.cfg.gear_1_max,
                self.cfg.gear_2_max,
                self.cfg.gear_3_max,
            ],
            reverse_min: self.cfg.gaz_arriere_min,
            reverse_max: self.cfg.gear_reverse_max,
        }
        .sanitized();
        self.cfg.gaz_avant_min = sanitized.forward_min;
        self.cfg.gear_1_max = sanitized.forward_max[0];
        self.cfg.gear_2_max = sanitized.forward_max[1];
        self.cfg.gear_3_max = sanitized.forward_max[2];
        self.cfg.gaz_arriere_min = sanitized.reverse_min;
        self.cfg.gear_reverse_max = sanitized.reverse_max;
        self.controls.set_gear_speed_limits(sanitized);
    }

    pub(super) fn reset_gear_speed_limits(&mut self) {
        let def = GearSpeedLimits::default();
        self.cfg.gaz_avant_min = def.forward_min;
        self.cfg.gear_1_max = def.forward_max[0];
        self.cfg.gear_2_max = def.forward_max[1];
        self.cfg.gear_3_max = def.forward_max[2];
        self.cfg.gaz_arriere_min = def.reverse_min;
        self.cfg.gear_reverse_max = def.reverse_max;
        self.controls.set_gear_speed_limits(def);
    }

    pub(super) fn sync_optical_params(&self) {
        self.controls.update_optical_params(LiveOpticalParams {
            projection_mode: ProjectionMode::from_str(&self.cfg.projection_mode),
            vr_lock_mode: VrLockMode::from_str(&self.cfg.vr_lock_mode),
            vr_hud_smoothing: self.cfg.vr_hud_smoothing.clamp(0.0, 1.0),
            camera_fov_deg: self.cfg.camera_fov_deg,
            lens_k1: self.cfg.lens_k1,
            lens_k2: self.cfg.lens_k2,
            screen_distance_m: self.cfg.screen_distance_m,
            screen_width_m: self.cfg.screen_width_m,
            screen_offset_x_deg: self.cfg.screen_offset_x_deg.clamp(-30.0, 30.0),
            screen_offset_y_deg: self.cfg.screen_offset_y_deg.clamp(-30.0, 30.0),
            vr_osd_scale: self.cfg.vr_osd_scale.clamp(0.55, 1.0),
            osd_bg_opacity_pct: self.cfg.osd_bg_opacity_pct.min(100),
            brightness: self.cfg.video_brightness,
            contrast: self.cfg.video_contrast,
            gamma: self.cfg.video_gamma,
            sharpness: self.cfg.video_sharpness,
            horizon_stabilization: self.cfg.horizon_stabilization,
            stereo_sbs: self.cfg.stereo_sbs,
        });
    }

    pub(super) fn render_optical_stepper_row(
        &self,
        id_prefix: &'static str,
        label: &'static str,
        value_text: String,
        mutator: fn(&mut AppConfig, f32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let step_btn = |suffix: &'static str, txt: &'static str, step: f32| {
            let btn_id = gpui::SharedString::from(format!("btn_opt_{}_{}", id_prefix, suffix));
            div()
                .id(btn_id)
                .px_2p5()
                .py_1()
                .rounded_md()
                .bg(rgb(COLOR_SURFACE_ELEVATED))
                .border_1()
                .border_color(rgb(COLOR_BORDER_SUBTLE))
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    mutator(&mut this.cfg, step);
                    this.sync_optical_params();
                    cx.notify();
                }))
                .child(txt)
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(COLOR_TEXT_MAIN))
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(step_btn("m2", "−−", -2.0))
                    .child(step_btn("m1", "−", -1.0))
                    .child(
                        div()
                            .w(px(64.0))
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(COLOR_SURFACE_CARD))
                            .border_1()
                            .border_color(rgb(COLOR_CYAN))
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(COLOR_CYAN))
                            .flex()
                            .justify_center()
                            .child(value_text),
                    )
                    .child(step_btn("p1", "+", 1.0))
                    .child(step_btn("p2", "++", 2.0)),
            )
    }

    pub(super) fn render_gear_stepper_row(
        &self,
        id_prefix: &'static str,
        label: &'static str,
        value: u16,
        accent_color: u32,
        mutator: fn(&mut AppConfig, i16),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let step_btn = |suffix: &'static str, txt: &'static str, delta: i16| {
            let btn_id = gpui::SharedString::from(format!("btn_gear_{}_{}", id_prefix, suffix));
            div()
                .id(btn_id)
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(rgb(COLOR_SURFACE_ELEVATED))
                .border_1()
                .border_color(rgb(COLOR_BORDER_SUBTLE))
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    mutator(&mut this.cfg, delta);
                    this.apply_gear_speed_limits();
                    cx.notify();
                }))
                .child(txt)
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(COLOR_TEXT_MAIN))
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(step_btn("m10", "−10", -10))
                    .child(step_btn("m5", "−5", -5))
                    .child(
                        div()
                            .w(px(56.0))
                            .py_0p5()
                            .rounded_md()
                            .bg(rgb(COLOR_SURFACE_CARD))
                            .border_1()
                            .border_color(rgb(accent_color))
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(accent_color))
                            .flex()
                            .justify_center()
                            .child(format!("{}", value)),
                    )
                    .child(step_btn("p5", "+5", 5))
                    .child(step_btn("p10", "+10", 10)),
            )
    }

    pub(super) fn render_setting_row(&self, label: &str, control: impl IntoElement) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .child(label.to_string()),
            )
            .child(control)
    }

    pub(in super::super) fn render_selectable_pill(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        is_selected: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id.into())
            .px_3()
            .py_1()
            .bg(if is_selected {
                rgb(0x132738)
            } else {
                rgb(COLOR_SURFACE_CARD)
            })
            .border_1()
            .border_color(if is_selected {
                rgb(COLOR_CYAN)
            } else {
                rgb(COLOR_BORDER_SUBTLE)
            })
            .rounded_md()
            .text_xs()
            .font_weight(if is_selected {
                gpui::FontWeight::BOLD
            } else {
                gpui::FontWeight::NORMAL
            })
            .text_color(if is_selected {
                rgb(COLOR_CYAN)
            } else {
                rgb(COLOR_TEXT_MUTED)
            })
            .cursor_pointer()
            .on_click(on_click)
            .child(label.to_string())
    }

    pub(super) fn render_channel_button(&self, ch: u16, freq_mhz: u32, cx: &mut Context<Self>) -> impl IntoElement {
        let is_selected = self.cfg.wifi_channel == ch;
        let btn_id = match ch {
            149 => "btn_ch_149",
            153 => "btn_ch_153",
            157 => "btn_ch_157",
            _ => "btn_ch_161",
        };
        div()
            .id(btn_id)
            .flex_1()
            .px_2()
            .py_1()
            .bg(if is_selected {
                rgb(0x28190d)
            } else {
                rgb(COLOR_SURFACE_CARD)
            })
            .border_1()
            .border_color(if is_selected {
                rgb(COLOR_ORANGE)
            } else {
                rgb(COLOR_BORDER_SUBTLE)
            })
            .rounded_md()
            .text_xs()
            .text_center()
            .font_weight(if is_selected {
                gpui::FontWeight::BOLD
            } else {
                gpui::FontWeight::NORMAL
            })
            .text_color(if is_selected {
                rgb(COLOR_ORANGE)
            } else {
                rgb(COLOR_TEXT_MUTED)
            })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.cfg.wifi_channel = ch;
                cx.notify();
            }))
            .child(format!("CH {} ({}MHz)", ch, freq_mhz))
    }

}
