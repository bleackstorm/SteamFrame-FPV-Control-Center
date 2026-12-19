use super::theme::*;
use super::SteamFrameGpuiApp;
use crate::controller::ControlSource;
use crate::engine::SubsystemStatus;
use crate::g29_bridge::G29BridgeReceiver;
use gpui::{div, prelude::*, px, rgb, rgba, ClipboardItem, Context, IntoElement};
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl SteamFrameGpuiApp {
    pub(super) fn render_telemetry_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let telem_live = self.latest_telem.is_live();
        let eff_cells = self.latest_telem.effective_cells(self.cfg.battery_cells);
        let cell_v_opt = self.latest_telem.cell_voltage_v(self.cfg.battery_cells);
        let (bat_val, bat_sub, bat_color) = if !telem_live {
            (
                "HORS LIGNE".to_string(),
                "En attente télémétrie...".to_string(),
                COLOR_TEXT_MUTED,
            )
        } else if let Some(cv) = cell_v_opt {
            let col = if cv < self.cfg.battery_crit_cell_v {
                COLOR_RED
            } else if cv < self.cfg.battery_warn_cell_v {
                COLOR_ORANGE
            } else {
                COLOR_GREEN
            };
            (
                format!("{:.2} V ({}S)", self.latest_telem.battery_voltage_v, eff_cells),
                format!("{:.2} V/cell • {:.1} A", cv, self.latest_telem.battery_current_a),
                col,
            )
        } else {
            (
                format!("{:.2} V", self.latest_telem.battery_voltage_v),
                format!("{:.1} A débit", self.latest_telem.battery_current_a),
                COLOR_GREEN,
            )
        };

        let (lq_val, lq_sub, lq_color) = if !telem_live {
            (
                "HORS LIGNE".to_string(),
                "Aucun paquet CRSF/MAVLink".to_string(),
                COLOR_TEXT_MUTED,
            )
        } else {
            let col = if self.latest_telem.link_quality_pct < 50 {
                COLOR_RED
            } else if self.latest_telem.link_quality_pct < 70 {
                COLOR_ORANGE
            } else {
                COLOR_CYAN
            };
            (
                format!("{} %", self.latest_telem.link_quality_pct),
                format!("{} dBm (RSSI)", self.latest_telem.rssi_dbm),
                col,
            )
        };

        let nomad_status_str = match &self.nomad_status {
            SubsystemStatus::Running(s) => s.clone(),
            SubsystemStatus::Warning(s) => format!("Alerte : {}", s),
            SubsystemStatus::Error(s) => format!("Erreur : {}", s),
            SubsystemStatus::Disabled => "Désactivé".to_string(),
            SubsystemStatus::Starting => "Démarrage...".to_string(),
            SubsystemStatus::Stopped => "Arrêté".to_string(),
        };

        let gps_summary = if self.latest_telem.gps_fix_valid {
            let home_suffix = self
                .latest_telem
                .home_vector()
                .map(|(dist_m, rel_deg)| {
                    if dist_m >= 1000.0 {
                        format!(" • HOME {:.2}km ({:+.0}°)", dist_m / 1000.0, rel_deg)
                    } else {
                        format!(" • HOME {:.0}m ({:+.0}°)", dist_m, rel_deg)
                    }
                })
                .unwrap_or_default();
            format!(
                "{} sats ({:.4}, {:.4}){}",
                self.latest_telem.gps_sats,
                self.latest_telem.gps_lat_deg,
                self.latest_telem.gps_lon_deg,
                home_suffix
            )
        } else if self.latest_telem.gps_sats > 0 {
            format!("{} sats (pas de fix)", self.latest_telem.gps_sats)
        } else {
            "Aucun fix GPS".to_string()
        };

        let ping_text = self.ping_result_text.lock().clone();
        let last_gps_info = self.latest_telem.last_valid_gps.map(|(lat, lon, alt, sats)| {
            let from_home = self
                .latest_telem
                .last_known_gps_from_home()
                .map(|(dist_m, brg)| format!(" • Depuis Home : {:.0} m (cap {:.0}°)", dist_m, brg))
                .unwrap_or_default();
            let maps_url = self
                .latest_telem
                .last_known_gps_maps_url()
                .unwrap_or_default();
            (
                format!(
                    "{:.6}, {:.6} ({} sats, alt {:.0} m){}",
                    lat, lon, sats, alt, from_home
                ),
                maps_url,
            )
        });
        let attitude_str = if telem_live {
            format!(
                "Pitch {:+.1}° • Roll {:+.1}°",
                self.latest_telem.drone_pitch_rad.to_degrees(),
                self.latest_telem.drone_roll_rad.to_degrees()
            )
        } else {
            "Hors ligne".to_string()
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .id("telemetry_view_scroll")
            .overflow_y_scroll()
            .bg(rgb(COLOR_SURFACE_CARD))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .p_4()
            .gap_4()
            // Bandeau supérieur des données batterie, signal, vidéo et GPS
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(self.render_stat_box("🔋 BATTERIE VÉHICULE", &bat_val, &bat_sub, bat_color))
                    .child(self.render_stat_box("📶 QUALITÉ DU LIEN", &lq_val, &lq_sub, lq_color))
                    .child(self.render_stat_box(
                        "🎥 LIEN VIDÉO",
                        &format!("{:.1} FPS", self.video_fps),
                        &format!(
                            "Jitter {:.1} ms • PC {:.1} ms (mot. {:.1} ms) • Drop {}",
                            self.video_jitter_ms,
                            self.video_pc_latency_ms,
                            self.video_engine_latency_ms,
                            self.video_dropped_frames
                        ),
                        if self.video_fps > 1.0 { COLOR_CYAN } else { COLOR_TEXT_MUTED },
                    ))
                    .child(self.render_stat_box(
                        "🚀 VITESSE & MODE",
                        &format!("{:.1} km/h", self.latest_telem.groundspeed_ms * 3.6),
                        &format!(
                            "Gaz {}%{}",
                            self.latest_telem.throttle_pct,
                            if self.latest_telem.flight_mode.is_empty() {
                                String::new()
                            } else {
                                format!(" • {}", self.latest_telem.flight_mode)
                            }
                        ),
                        COLOR_ORANGE,
                    ))
                    .child(self.render_stat_box(
                        "🛰️ ALTITUDE & GPS",
                        &format!("{:.1} m • {:.0}°", self.latest_telem.altitude_m, self.latest_telem.drone_heading_deg),
                        &gps_summary,
                        COLOR_CYAN,
                    ))
                    .child(if self.active_control_source == ControlSource::SteamController {
                        self.render_stat_box(
                            "🎮 STEAM CONTROLLER",
                            &if !self.latest_controller.connected {
                                "NON DÉTECTÉ".to_string()
                            } else {
                                format!(
                                    "[{}] {}",
                                    self.latest_controller.gear_label(),
                                    if self.latest_controller.armed {
                                        "ARMED"
                                    } else {
                                        "SAFE"
                                    }
                                )
                            },
                            &{
                                let bat_prefix = match self.latest_controller.battery_pct {
                                    Some(pct) if self.latest_controller.connected => {
                                        let icon = if self.latest_controller.battery_charging {
                                            "⚡"
                                        } else {
                                            "🔋"
                                        };
                                        format!("{} {}% • ", icon, pct)
                                    }
                                    _ => String::new(),
                                };
                                format!(
                                    "{}Gaz {}% | Frn {}% | Dir {:+.0}%",
                                    bat_prefix,
                                    self.latest_controller.throttle_pct,
                                    self.latest_controller.brake_pct,
                                    self.latest_controller.steering_norm * 100.0
                                )
                            },
                            if !self.latest_controller.connected {
                                COLOR_TEXT_MUTED
                            } else if self.latest_controller.armed {
                                COLOR_GREEN
                            } else {
                                COLOR_ORANGE
                            },
                        )
                    } else {
                        self.render_stat_box(
                            "🏎️ VOLANT G29",
                            &if !self.latest_g29.is_live() {
                                "HORS LIGNE".to_string()
                            } else {
                                format!(
                                    "[{}] {}",
                                    self.latest_g29.gear_label(),
                                    if self.latest_g29.armed { "ARMED" } else { "SAFE" }
                                )
                            },
                            &format!(
                                "Gaz {}% | Frn {}% | FFB {}%",
                                self.latest_g29.throttle_pct,
                                self.latest_g29.brake_pct,
                                self.latest_g29.ffb_pct
                            ),
                            if !self.latest_g29.is_live() {
                                COLOR_TEXT_MUTED
                            } else if self.latest_g29.armed {
                                COLOR_GREEN
                            } else {
                                COLOR_ORANGE
                            },
                        )
                    })
                    .child({
                        let vrx = &self.latest_g29.vrx;
                        let (vrx_val, vrx_sub, vrx_col) = if !vrx.is_live() {
                            (
                                "HORS LIGNE".to_string(),
                                "En attente $VRX Radxa...".to_string(),
                                COLOR_TEXT_MUTED,
                            )
                        } else {
                            let temp_txt = match (vrx.temp_c >= 0.0, vrx.vtx_temp_c >= 0.0) {
                                (true, true) => {
                                    format!("VRX {:.0}°C / VTX {:.0}°C", vrx.temp_c, vrx.vtx_temp_c)
                                }
                                (true, false) => format!("{:.1}°C", vrx.temp_c),
                                (false, true) => format!("VTX {:.0}°C", vrx.vtx_temp_c),
                                (false, false) => "N/A".to_string(),
                            };
                            let col = if vrx.is_overheating()
                                || vrx.is_vtx_overheating()
                                || vrx.fec_lost > 0
                            {
                                COLOR_RED
                            } else if vrx.temp_c >= 65.0 || vrx.vtx_temp_c >= 65.0 {
                                COLOR_ORANGE
                            } else {
                                COLOR_CYAN
                            };
                            (
                                format!("{} • {}/{} dBm", temp_txt, vrx.rssi_a_dbm, vrx.rssi_b_dbm),
                                format!(
                                    "FEC R:{} L:{} • {:.1} Mbps",
                                    vrx.fec_recovered,
                                    vrx.fec_lost,
                                    vrx.bitrate_kbps as f32 / 1000.0
                                ),
                                col,
                            )
                        };
                        self.render_stat_box("📡 VRX RADXA / WFB", &vrx_val, &vrx_sub, vrx_col)
                    }),
            )
            // Double Panneau : Suivi de Tête & Radio
            .child(
                div()
                    .flex()
                    .gap_4()
                    // Panneau Jauges Suivi de Tête
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .bg(rgb(COLOR_SURFACE_ELEVATED))
                            .border_1()
                            .border_color(rgb(COLOR_BORDER_SUBTLE))
                            .rounded_xl()
                            .p_4()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::BOLD)
                                            .text_color(rgb(COLOR_ORANGE))
                                            .child("🎯 Canaux CRSF Suivi de Tête (172..1811)"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(COLOR_TEXT_MUTED))
                                            .child(format!(
                                                "Paquets: {} | Erreurs: {}",
                                                self.latest_pose.packets_sent,
                                                self.latest_pose.send_errors
                                            )),
                                    ),
                            )
                            .child(self.render_crsf_gauge(
                                "PAN (Lacet / Direction)",
                                self.latest_pose.pan_deg,
                                self.latest_pose.pan_crsf,
                                self.cfg.max_pan_deg,
                            ))
                            .child(self.render_crsf_gauge(
                                "TILT (Tangage / Élévation)",
                                self.latest_pose.tilt_deg,
                                self.latest_pose.tilt_crsf,
                                self.cfg.max_tilt_deg,
                            ))
                            .child(self.render_crsf_gauge(
                                "ROLL (Roulis / Inclinaison)",
                                self.latest_pose.roll_deg,
                                self.latest_pose.roll_crsf,
                                self.cfg.max_roll_deg,
                            )),
                    )
                    // Panneau État Liaison Nomad
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w(px(340.0))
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
                                    .text_color(rgb(COLOR_CYAN))
                                    .child("📡 État RadioMaster Nomad"),
                            )
                            .child(self.render_stat_row("Statut Réseau :", &nomad_status_str))
                            .child(self.render_stat_row("Cible UDP :", &format!("{}:{}", self.cfg.nomad_ip, self.cfg.nomad_port)))
                            .child(self.render_stat_row("Protocole :", &self.cfg.ht_protocol.to_uppercase()))
                            .child(self.render_stat_row(
                                "Décodeur Vidéo :",
                                &if self.dmabuf_active {
                                    format!("{} (DMA-BUF)", self.video_decoder_name)
                                } else {
                                    self.video_decoder_name.clone()
                                },
                            ))
                            .child(self.render_stat_row(
                                "Replay 30s RAM :",
                                &if !self.replay_status_text.is_empty() {
                                    self.replay_status_text.clone()
                                } else {
                                    format!("{:.1} Mo", self.replay_buffered_bytes as f64 / (1024.0 * 1024.0))
                                },
                            ))
                            .child(self.render_stat_row("Inclinomètre :", &attitude_str))
                            .child(self.render_stat_row("Dernière émission :", if self.latest_pose.last_send_ok { "Succès (OK)" } else { "En attente" }))
                            .child(self.render_stat_row("Ping Radxa/RP2350 :", &ping_text))
                            .child(
                                div()
                                    .id("btn_ping_radxa")
                                    .mt_1()
                                    .px_3()
                                    .py_1p5()
                                    .rounded_md()
                                    .bg(rgba(0x00e5ff1a))
                                    .border_1()
                                    .border_color(rgb(COLOR_CYAN))
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(COLOR_CYAN))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.ping_busy.swap(true, Ordering::AcqRel) {
                                            return;
                                        }
                                        *this.ping_result_text.lock() = "Ping en cours...".to_string();
                                        let target_ip = this.cfg.radxa_vrx_ip.clone();
                                        let target_port = this.cfg.g29_udp_port;
                                        let res_slot = Arc::clone(&this.ping_result_text);
                                        let busy = Arc::clone(&this.ping_busy);
                                        std::thread::spawn(move || {
                                            let msg = match G29BridgeReceiver::ping_radxa_relay(
                                                &target_ip,
                                                target_port,
                                            ) {
                                                Ok((rtt_ms, uart_ok)) => format!(
                                                    "RTT {:.1} ms • RP2350 {}",
                                                    rtt_ms,
                                                    if uart_ok { "UART OK" } else { "UART ABSENT" }
                                                ),
                                                Err(e) => format!("Injoignable ({})", e),
                                            };
                                            *res_slot.lock() = msg;
                                            busy.store(false, Ordering::Release);
                                        });
                                        cx.notify();
                                    }))
                                    .child("🏓 Tester Ping Radxa / RP2350"),
                            ),
                    ),
            )
            // Panneau Mode « Véhicule Perdu » (Dernier GPS valide figé + copie lien Google Maps)
            .when_some(last_gps_info, |el, (coords_line, maps_url)| {
                let is_lost = !telem_live;
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .bg(if is_lost { rgb(0x2a1215) } else { rgb(COLOR_SURFACE_ELEVATED) })
                        .border_1()
                        .border_color(if is_lost { rgb(COLOR_RED) } else { rgb(COLOR_BORDER_SUBTLE) })
                        .rounded_xl()
                        .p_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(if is_lost { rgb(COLOR_RED) } else { rgb(COLOR_GREEN) })
                                        .child(if is_lost {
                                            "🆘 MODE VÉHICULE PERDU — DERNIER GPS CONNU"
                                        } else {
                                            "📍 Dernière Position GPS Valide (Sauvegarde Véhicule Perdu)"
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(COLOR_TEXT_MAIN))
                                        .child(coords_line),
                                )
                                .when(!self.gps_copy_feedback.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(COLOR_CYAN))
                                            .child(self.gps_copy_feedback.clone()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id("btn_copy_gps_maps")
                                .px_3()
                                .py_1p5()
                                .rounded_md()
                                .bg(rgba(0x10b98122))
                                .border_1()
                                .border_color(rgb(COLOR_GREEN))
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(COLOR_GREEN))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(maps_url.clone()));
                                    this.gps_copy_feedback =
                                        format!("Lien copié dans le presse-papiers : {}", maps_url);
                                    cx.notify();
                                }))
                                .child("📋 Copier Google Maps"),
                        ),
                )
            })
    }

    fn render_stat_box(&self, title: &str, value: &str, sub: &str, color: u32) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(200.0))
            .bg(rgb(COLOR_SURFACE_ELEVATED))
            .border_1()
            .border_color(rgb(COLOR_BORDER_SUBTLE))
            .rounded_xl()
            .p_3()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(color))
                    .child(value.to_string()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .child(sub.to_string()),
            )
    }

    fn render_stat_row(&self, label: &str, val: &str) -> impl IntoElement {
        div()
            .flex()
            .justify_between()
            .text_xs()
            .child(
                div()
                    .text_color(rgb(COLOR_TEXT_MUTED))
                    .child(label.to_string()),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(COLOR_TEXT_MAIN))
                    .child(val.to_string()),
            )
    }

    // -------------------------------------------------------------------------
    // 5. Vue Console de Logs Complète
    // -------------------------------------------------------------------------
}
