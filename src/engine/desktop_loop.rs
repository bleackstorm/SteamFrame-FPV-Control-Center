use crate::dome_projection::DomeWarpLut;
use crate::engine::{
    compose_osd_and_publish, handle_dvr_lifecycle, sync_head_tracker, sync_telemetry_receiver,
    EngineWorkerRefs,
};
use crate::nomad_elrs::HeadPoseSample;
use crate::telemetry_osd::OsdOverlay;
use crate::video_usb::{nv12_to_rgba_or_bgra, PixelFormat, UsbVideoReceiver};
use glam::{EulerRot, Quat};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

pub fn run_desktop_fallback_loop(ctx: &mut EngineWorkerRefs<'_>) {
    let mut dome_lut = DomeWarpLut::new(
        ctx.cfg.video_width,
        ctx.cfg.video_height,
        ctx.cfg.camera_fov_deg,
        ctx.cfg.lens_k1,
        ctx.cfg.lens_k2,
    );
    let frame_bytes = (ctx.cfg.video_width * ctx.cfg.video_height * 4) as usize;
    let mut raw_frame_buf: Vec<u8> = Vec::with_capacity(frame_bytes);
    let mut cpu_rgba_buf: Vec<u8> = vec![0u8; frame_bytes];
    let mut warped_rgba = vec![0u8; frame_bytes];
    let mut composited_rgba = vec![0u8; frame_bytes];
    let mut last_preview_push: Option<Instant> = None;
    let mut standby_tick: u32 = 0;
    let mut last_standby_draw: Option<Instant> = None;
    let mut last_frame_id: u64 = 0;
    let mut last_playback_seq: u64 = 0;
    let mut fps_counter: u32 = 0;
    let mut fps_timer = Instant::now();

    while !ctx.shared.stop_flag.load(Ordering::Relaxed) && !ctx.control.is_exit_requested() {
        let loop_start = Instant::now();

        let cur_opt = ctx.shared.optical_params.lock().clone();
        if !dome_lut.matches_params(
            ctx.cfg.video_width,
            ctx.cfg.video_height,
            cur_opt.camera_fov_deg,
            cur_opt.lens_k1,
            cur_opt.lens_k2,
        ) {
            dome_lut = DomeWarpLut::new(
                ctx.cfg.video_width,
                ctx.cfg.video_height,
                cur_opt.camera_fov_deg,
                cur_opt.lens_k1,
                cur_opt.lens_k2,
            );
        }
        let active_proj = cur_opt.projection_mode;

        handle_dvr_lifecycle(ctx);

        let telem_on = ctx.shared.telemetry_enabled_flag.load(Ordering::Relaxed);
        sync_telemetry_receiver(
            ctx.cfg,
            telem_on,
            ctx.telem_rx_opt,
            ctx.shared_telem_state,
            &ctx.shared.monitor,
        );

        let ht_on = ctx.shared.head_tracking_enabled_flag.load(Ordering::Relaxed);
        sync_head_tracker(ctx.cfg, ht_on, ctx.head_tracker_opt, &ctx.shared.monitor);

        let (manual_pan, manual_tilt, manual_roll) = {
            let mut mon = ctx.shared.monitor.lock();
            if ctx.shared.recenter_flag.swap(false, Ordering::Relaxed) {
                mon.manual_pan_deg = 0.0;
                mon.manual_tilt_deg = 0.0;
                mon.manual_roll_deg = 0.0;
                if let Some(ref mut ht) = ctx.head_tracker_opt.inner {
                    ht.recenter(Quat::IDENTITY);
                }
            }
            (mon.manual_pan_deg, mon.manual_tilt_deg, mon.manual_roll_deg)
        };

        let mut current_pose = HeadPoseSample::default();
        if let Some(ref mut ht) = ctx.head_tracker_opt.inner {
            let (trim_pan, trim_tilt) = *ctx.shared.head_trim_deg.lock();
            let sim_quat = Quat::from_euler(
                EulerRot::YXZ,
                (-(manual_pan + trim_pan)).to_radians(),
                (manual_tilt + trim_tilt).to_radians(),
                (-manual_roll).to_radians(),
            );
            if let Ok(sample) = ht.send_pose(sim_quat) {
                current_pose = sample;
            }
        }

        let vr_playback_active = ctx.control.is_vr_playback_active();
        let test_pattern_active = ctx.control.is_test_pattern_enabled();
        let mut has_new_raw_frame = false;
        let mut has_video_stream = false;
        let mut frame_fmt = PixelFormat::Rgba;
        let mut frame_received_at: Option<Instant> = None;

        if vr_playback_active {
            has_video_stream = true;
            if let Some(seq) = ctx
                .control
                .poll_vr_playback_frame(&mut raw_frame_buf, last_playback_seq)
            {
                last_playback_seq = seq;
                frame_fmt = PixelFormat::Rgba;
                frame_received_at = Some(Instant::now());
                fps_counter += 1;
                has_new_raw_frame = true;
            }
        } else if test_pattern_active {
            has_video_stream = true;
            let test_due = raw_frame_buf.len() != frame_bytes
                || last_standby_draw.is_none_or(|t| t.elapsed() >= Duration::from_millis(33));
            if test_due {
                last_standby_draw = Some(Instant::now());
                standby_tick = standby_tick.wrapping_add(1);
                if raw_frame_buf.len() != frame_bytes {
                    raw_frame_buf.resize(frame_bytes, 255);
                }
                UsbVideoReceiver::render_test_pattern(
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                    standby_tick,
                    &mut raw_frame_buf,
                );
                frame_fmt = PixelFormat::Rgba;
                frame_received_at = Some(Instant::now());
                fps_counter += 1;
                has_new_raw_frame = true;
            }
        } else if let Some(rx) = ctx.video_rx_opt {
            let (live, taken) = rx.take_latest_frame(
                &mut raw_frame_buf,
                last_frame_id,
                Duration::from_millis(1000),
            );
            has_video_stream = live;
            if let Some(meta) = taken {
                if meta.width == ctx.cfg.video_width && meta.height == ctx.cfg.video_height {
                    last_frame_id = meta.frame_id;
                    frame_fmt = meta.format;
                    frame_received_at = Some(meta.received_at);
                    fps_counter += 1;
                    has_new_raw_frame = true;
                }
            }
        }

        if has_new_raw_frame {
            match frame_fmt {
                PixelFormat::Nv12 => {
                    nv12_to_rgba_or_bgra(
                        &raw_frame_buf,
                        ctx.cfg.video_width,
                        ctx.cfg.video_height,
                        false,
                        &mut cpu_rgba_buf,
                    );
                    dome_lut.apply(&cpu_rgba_buf, &mut warped_rgba);
                }
                PixelFormat::Rgba => {
                    dome_lut.apply(&raw_frame_buf, &mut warped_rgba);
                }
            }
        } else if !has_video_stream
            && last_standby_draw.is_none_or(|t| t.elapsed() >= Duration::from_millis(50))
        {
            last_standby_draw = Some(Instant::now());
            standby_tick = standby_tick.wrapping_add(1);
            UsbVideoReceiver::render_standby_pattern(
                ctx.cfg.video_width,
                ctx.cfg.video_height,
                standby_tick,
                &mut warped_rgba,
            );
            let standby_msg = if ctx.cfg.usb_video_mode.eq_ignore_ascii_case("uvc") {
                "SIGNAL UVC PERDU - VERIFIER CAPTURE HDMI..."
            } else {
                "SIGNAL VRX PERDU - RECHERCHE FLUX UDP..."
            };
            OsdOverlay::draw_text(
                &mut warped_rgba,
                ctx.cfg.video_width,
                ctx.cfg.video_height,
                (ctx.cfg.video_width as i32 / 2) - 220,
                (ctx.cfg.video_height as i32 / 2) + 70,
                standby_msg,
                (ctx.cfg.video_height / 360).max(2),
                [255, 180, 40, 255],
            );
        }

        let _ = compose_osd_and_publish(
            ctx,
            telem_on,
            active_proj.label(),
            current_pose,
            has_new_raw_frame,
            has_video_stream,
            last_frame_id,
            frame_received_at,
            &mut fps_counter,
            &mut fps_timer,
            &mut last_preview_push,
            &warped_rgba,
            &mut composited_rgba,
            true,
        );

        let elapsed = loop_start.elapsed();
        let target_dt = Duration::from_millis(8);
        if elapsed < target_dt {
            let remaining = target_dt - elapsed;
            if let Some(rx) = ctx.video_rx_opt {
                rx.wait_for_frame(last_frame_id, remaining);
            } else {
                thread::sleep(remaining);
            }
        }
    }
}
