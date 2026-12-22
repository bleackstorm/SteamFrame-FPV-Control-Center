use crate::dome_projection::{DomeWarpLut, ProjectionMode, VrLockMode};
use crate::dvr::DvrMode;
use crate::engine::{
    compose_osd_and_publish, handle_dvr_lifecycle, sync_head_tracker, sync_telemetry_receiver,
    EngineControlHandle, EngineWorkerRefs, SubsystemStatus,
};
use crate::nomad_elrs::HeadPoseSample;
use crate::telemetry_osd::{OsdExtraOptions, OsdOverlay};
use crate::video_usb::{nv12_to_rgba_or_bgra, DmaBufFrame, PixelFormat, UsbVideoReceiver};
use crate::vulkan_warp::GpuImageEnhanceParams;
use crate::vulkan_xr::{VulkanXrContext, PASSTHROUGH_SWAPCHAIN_SIZE};
use anyhow::{Context, Result};
use glam::{EulerRot, Quat, Vec3};
use openxr as xr;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

/// Gestionnaire d'entrées OpenXR natives (contrôleurs VR Steam Frame / Touch / Index)
/// permettant d'ouvrir et naviguer dans le Menu Minimaliste VR sans volant ni manette externe.
pub struct XrVrMenuInputs {
    action_set: xr::ActionSet,
    menu_toggle: xr::Action<bool>,
    menu_select: xr::Action<bool>,
    menu_back: xr::Action<bool>,
    menu_tab_prev: xr::Action<bool>,
    menu_tab_next: xr::Action<bool>,
    menu_nav: xr::Action<xr::Vector2f>,
    last_nav_step: Option<Instant>,
}

impl XrVrMenuInputs {
    pub fn create_and_attach(
        instance: &xr::Instance,
        session: &xr::Session<xr::Vulkan>,
    ) -> Option<Self> {
        let action_set = instance
            .create_action_set("vr_menu", "SteamFrame VR Menu", 0)
            .ok()?;
        let menu_toggle = action_set
            .create_action::<bool>("menu_toggle", "Ouvrir/Fermer Menu VR", &[])
            .ok()?;
        let menu_select = action_set
            .create_action::<bool>("menu_select", "Valider Menu VR", &[])
            .ok()?;
        let menu_back = action_set
            .create_action::<bool>("menu_back", "Retour Menu VR", &[])
            .ok()?;
        let menu_tab_prev = action_set
            .create_action::<bool>("menu_tab_prev", "Onglet Précédent Menu VR", &[])
            .ok()?;
        let menu_tab_next = action_set
            .create_action::<bool>("menu_tab_next", "Onglet Suivant Menu VR", &[])
            .ok()?;
        let menu_nav = action_set
            .create_action::<xr::Vector2f>("menu_nav", "Navigation Menu VR", &[])
            .ok()?;

        if let Ok(profile) = instance.string_to_path("/interaction_profiles/oculus/touch_controller")
        {
            if let (
                Ok(p_menu),
                Ok(p_y),
                Ok(p_a),
                Ok(p_b),
                Ok(p_x),
                Ok(p_lstick),
                Ok(p_rstick),
            ) = (
                instance.string_to_path("/user/hand/left/input/menu/click"),
                instance.string_to_path("/user/hand/left/input/y/click"),
                instance.string_to_path("/user/hand/right/input/a/click"),
                instance.string_to_path("/user/hand/right/input/b/click"),
                instance.string_to_path("/user/hand/left/input/x/click"),
                instance.string_to_path("/user/hand/left/input/thumbstick"),
                instance.string_to_path("/user/hand/right/input/thumbstick"),
            ) {
                let _ = instance.suggest_interaction_profile_bindings(
                    profile,
                    &[
                        xr::Binding::new(&menu_toggle, p_menu),
                        xr::Binding::new(&menu_toggle, p_y),
                        xr::Binding::new(&menu_select, p_a),
                        xr::Binding::new(&menu_back, p_b),
                        xr::Binding::new(&menu_tab_next, p_x),
                        xr::Binding::new(&menu_nav, p_lstick),
                        xr::Binding::new(&menu_nav, p_rstick),
                    ],
                );
            }
        }
        if let Ok(profile) = instance.string_to_path("/interaction_profiles/valve/index_controller")
        {
            if let (
                Ok(p_lb),
                Ok(p_ra),
                Ok(p_rb),
                Ok(p_ltrig),
                Ok(p_rtrig),
                Ok(p_lstick),
                Ok(p_rstick),
            ) = (
                instance.string_to_path("/user/hand/left/input/b/click"),
                instance.string_to_path("/user/hand/right/input/a/click"),
                instance.string_to_path("/user/hand/right/input/b/click"),
                instance.string_to_path("/user/hand/left/input/trigger/click"),
                instance.string_to_path("/user/hand/right/input/trigger/click"),
                instance.string_to_path("/user/hand/left/input/thumbstick"),
                instance.string_to_path("/user/hand/right/input/thumbstick"),
            ) {
                let _ = instance.suggest_interaction_profile_bindings(
                    profile,
                    &[
                        xr::Binding::new(&menu_toggle, p_lb),
                        xr::Binding::new(&menu_select, p_ra),
                        xr::Binding::new(&menu_back, p_rb),
                        xr::Binding::new(&menu_tab_prev, p_ltrig),
                        xr::Binding::new(&menu_tab_next, p_rtrig),
                        xr::Binding::new(&menu_nav, p_lstick),
                        xr::Binding::new(&menu_nav, p_rstick),
                    ],
                );
            }
        }
        if let Ok(profile) = instance.string_to_path("/interaction_profiles/khr/simple_controller") {
            if let (Ok(p_menu), Ok(p_sel), Ok(p_back)) = (
                instance.string_to_path("/user/hand/left/input/menu/click"),
                instance.string_to_path("/user/hand/right/input/select/click"),
                instance.string_to_path("/user/hand/left/input/select/click"),
            ) {
                let _ = instance.suggest_interaction_profile_bindings(
                    profile,
                    &[
                        xr::Binding::new(&menu_toggle, p_menu),
                        xr::Binding::new(&menu_select, p_sel),
                        xr::Binding::new(&menu_back, p_back),
                    ],
                );
            }
        }

        if let Err(e) = session.attach_action_sets(&[&action_set]) {
            log::warn!(
                "[OpenXR] Impossible d'attacher les actions contrôleurs VR : {}",
                e
            );
            return None;
        }
        log::info!("[OpenXR] Contrôleurs VR natifs activés pour le Menu Minimaliste VR.");
        Some(Self {
            action_set,
            menu_toggle,
            menu_select,
            menu_back,
            menu_tab_prev,
            menu_tab_next,
            menu_nav,
            last_nav_step: None,
        })
    }

    pub fn poll(&mut self, session: &xr::Session<xr::Vulkan>, control: &EngineControlHandle) {
        if session
            .sync_actions(&[xr::ActiveActionSet::new(&self.action_set)])
            .is_err()
        {
            return;
        }
        if let Ok(st) = self.menu_toggle.state(session, xr::Path::NULL) {
            if st.is_active && st.changed_since_last_sync && st.current_state {
                control.toggle_vr_menu();
                return;
            }
        }
        if !control.is_vr_menu_open() {
            return;
        }
        if let Ok(st) = self.menu_tab_prev.state(session, xr::Path::NULL) {
            if st.is_active && st.changed_since_last_sync && st.current_state {
                control.vr_menu_cycle_page(-1);
                return;
            }
        }
        if let Ok(st) = self.menu_tab_next.state(session, xr::Path::NULL) {
            if st.is_active && st.changed_since_last_sync && st.current_state {
                control.vr_menu_cycle_page(1);
                return;
            }
        }
        if let Ok(st) = self.menu_back.state(session, xr::Path::NULL) {
            if st.is_active && st.changed_since_last_sync && st.current_state {
                control.vr_menu_back();
                return;
            }
        }
        if let Ok(st) = self.menu_select.state(session, xr::Path::NULL) {
            if st.is_active && st.changed_since_last_sync && st.current_state {
                control.vr_menu_activate();
                return;
            }
        }
        if let Ok(st) = self.menu_nav.state(session, xr::Path::NULL) {
            if st.is_active
                && self
                    .last_nav_step
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(200))
            {
                let x = st.current_state.x;
                let y = st.current_state.y;
                if y > 0.55 {
                    control.vr_menu_move(-1);
                    self.last_nav_step = Some(Instant::now());
                } else if y < -0.55 {
                    control.vr_menu_move(1);
                    self.last_nav_step = Some(Instant::now());
                } else if x < -0.55 {
                    control.vr_menu_adjust(-1);
                    self.last_nav_step = Some(Instant::now());
                } else if x > 0.55 {
                    control.vr_menu_adjust(1);
                    self.last_nav_step = Some(Instant::now());
                }
            }
        }
    }
}

pub fn try_run_openxr_session(ctx: &mut EngineWorkerRefs<'_>) -> Result<()> {
    let entry = unsafe {
        xr::Entry::load().context(
            "libopenxr_loader.so introuvable sur ce système (normal sur PC sans SteamVR)",
        )?
    };
    let available_extensions = entry
        .enumerate_extensions()
        .context("Impossible d'énumérer les extensions OpenXR")?;

    let mut enabled_extensions = xr::ExtensionSet::default();
    let use_vulkan = !ctx.cfg.headless && available_extensions.khr_vulkan_enable2;

    if use_vulkan {
        enabled_extensions.khr_vulkan_enable2 = true;
        if available_extensions.khr_composition_layer_equirect2 {
            enabled_extensions.khr_composition_layer_equirect2 = true;
        }
        if available_extensions.khr_composition_layer_cylinder {
            enabled_extensions.khr_composition_layer_cylinder = true;
        }
        if available_extensions.fb_passthrough {
            enabled_extensions.fb_passthrough = true;
        }
    } else if available_extensions.mnd_headless {
        enabled_extensions.mnd_headless = true;
    } else {
        anyhow::bail!("Runtime OpenXR sans support Vulkan ni Headless");
    }

    let instance = entry
        .create_instance(
            &xr::ApplicationInfo {
                application_name: "SteamFrameFPV",
                application_version: 1,
                engine_name: "SteamFrameNative",
                engine_version: 1,
                api_version: xr::Version::new(1, 0, 0),
            },
            &enabled_extensions,
            &[],
        )
        .context("Échec xrCreateInstance (SteamVR ou Monado n'est pas lancé)")?;

    let system = instance
        .system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)
        .context("Aucun casque VR détecté par le runtime OpenXR")?;

    let props = instance.system_properties(system)?;
    log::info!(
        "[OpenXR] Casque connecté : {} (Vendor ID: {})",
        props.system_name,
        props.vendor_id
    );

    let blend_modes = instance
        .enumerate_environment_blend_modes(system, xr::ViewConfigurationType::PRIMARY_STEREO)
        .unwrap_or_else(|_| vec![xr::EnvironmentBlendMode::OPAQUE]);
    let passthrough_blend_mode = if blend_modes.contains(&xr::EnvironmentBlendMode::ALPHA_BLEND) {
        Some(xr::EnvironmentBlendMode::ALPHA_BLEND)
    } else if blend_modes.contains(&xr::EnvironmentBlendMode::ADDITIVE) {
        Some(xr::EnvironmentBlendMode::ADDITIVE)
    } else {
        None
    };

    if !use_vulkan {
        anyhow::bail!("Mode Headless sélectionné");
    }

    let mut vk_xr =
        VulkanXrContext::new(&instance, system, ctx.cfg.video_width, ctx.cfg.video_height)?;
    let use_gpu_warp = vk_xr.has_gpu_warp();
    let use_osd_layer = vk_xr.has_osd_layer();

    let requested_proj = ProjectionMode::from_str(&ctx.cfg.projection_mode);
    let initial_proj = resolve_projection(requested_proj, &enabled_extensions);

    ctx.shared.monitor.lock().openxr_status = SubsystemStatus::Running(format!(
        "{} ({}, GPU Warp: {}, Couche OSD: {})",
        props.system_name,
        initial_proj.label(),
        if use_gpu_warp { "ON" } else { "CPU" },
        if use_osd_layer { "Quad" } else { "CPU" }
    ));

    let frame_bytes = (ctx.cfg.video_width * ctx.cfg.video_height * 4) as usize;
    let mut dome_lut = DomeWarpLut::new(
        ctx.cfg.video_width,
        ctx.cfg.video_height,
        ctx.cfg.camera_fov_deg,
        if use_gpu_warp { 0.0 } else { ctx.cfg.lens_k1 },
        if use_gpu_warp { 0.0 } else { ctx.cfg.lens_k2 },
    );
    let mut raw_frame_buf: Vec<u8> = Vec::with_capacity(frame_bytes);
    let mut raw_frame_format = PixelFormat::Rgba;
    let mut cpu_rgba_buf: Vec<u8> = vec![0u8; frame_bytes];
    let mut warped_rgba: Vec<u8> = vec![0u8; frame_bytes];
    let mut composited_rgba: Vec<u8> = vec![0u8; frame_bytes];
    let osd_w = vk_xr.osd_width;
    let osd_h = vk_xr.osd_height;
    let mut osd_layer_rgba: Vec<u8> = vec![0u8; (osd_w * osd_h * 4) as usize];
    let mut last_preview_push: Option<Instant> = None;
    let mut last_osd_upload: Option<Instant> = None;
    let mut last_uploaded_opt: (f32, f32, f32, GpuImageEnhanceParams) = (
        f32::NAN,
        f32::NAN,
        f32::NAN,
        GpuImageEnhanceParams::default(),
    );
    let mut dmabuf_rejected = false;

    let session = vk_xr
        .session
        .as_ref()
        .context("Session OpenXR non initialisée")?;
    let mut passthrough_backend = init_passthrough_backend(
        session,
        passthrough_blend_mode,
        enabled_extensions.fb_passthrough,
    );
    let passthrough_supported = passthrough_backend.is_supported();
    ctx.shared
        .vr_passthrough_supported
        .store(passthrough_supported, Ordering::Release);
    ctx.shared.monitor.lock().vr_passthrough_supported = passthrough_supported;
    log::info!(
        "[OpenXR] Modes de fusion : {:?} — Passthrough VR : {}",
        blend_modes,
        passthrough_backend.label()
    );
    let mut last_passthrough_active = false;
    let mut xr_inputs = XrVrMenuInputs::create_and_attach(&instance, session);
    let local_space =
        session.create_reference_space(xr::ReferenceSpaceType::LOCAL, xr::Posef::IDENTITY)?;
    let view_space =
        session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;

    let aspect = ctx.cfg.video_width as f32 / ctx.cfg.video_height as f32;

    let mut event_storage = xr::EventDataBuffer::new();
    let mut session_running = false;
    let mut exiting = false;
    let mut exit_deadline: Option<Instant> = None;
    let mut first_pose = true;
    let mut standby_tick: u32 = 0;
    let mut last_standby_draw: Option<Instant> = None;
    let mut fps_counter: u32 = 0;
    let mut fps_timer = Instant::now();
    let mut last_frame_id: u64 = 0;
    let mut last_playback_seq: u64 = 0;
    let mut last_proj_label = initial_proj.label();
    let mut spatial_anchor = SpatialAnchorState::default();
    let mut last_spatial_tick: Option<Instant> = None;

    let loop_res: Result<()> = (|| {
        'xr_loop: while (!ctx.shared.stop_flag.load(Ordering::Relaxed)
            && !ctx.control.is_exit_requested())
            || session_running
        {
            let cur_opt = ctx.shared.optical_params.lock().clone();
            let active_proj = resolve_projection(cur_opt.projection_mode, &enabled_extensions);
            if active_proj.label() != last_proj_label {
                last_proj_label = active_proj.label();
                ctx.shared.monitor.lock().openxr_status = SubsystemStatus::Running(format!(
                    "{} ({}, GPU Warp: {})",
                    props.system_name,
                    last_proj_label,
                    if use_gpu_warp { "ON" } else { "CPU" }
                ));
            }

            if !use_gpu_warp
                && !dome_lut.matches_params(
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                    cur_opt.camera_fov_deg,
                    cur_opt.lens_k1,
                    cur_opt.lens_k2,
                )
            {
                dome_lut = DomeWarpLut::new(
                    ctx.cfg.video_width,
                    ctx.cfg.video_height,
                    cur_opt.camera_fov_deg,
                    cur_opt.lens_k1,
                    cur_opt.lens_k2,
                );
            }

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
            let had_ht = ctx.head_tracker_opt.inner.is_some();
            sync_head_tracker(ctx.cfg, ht_on, ctx.head_tracker_opt, &ctx.shared.monitor);
            if !had_ht && ctx.head_tracker_opt.inner.is_some() {
                first_pose = true;
            }

            if (ctx.shared.stop_flag.load(Ordering::Relaxed) || ctx.control.is_exit_requested())
                && !exiting
            {
                exiting = true;
                exit_deadline = Some(Instant::now() + Duration::from_millis(1500));
                log::info!("[OpenXR] Arrêt demandé, notification du runtime (request_exit)...");
                if let Some(ref s) = vk_xr.session {
                    match s.request_exit() {
                        Ok(()) => {}
                        Err(xr::sys::Result::ERROR_SESSION_NOT_RUNNING) => {
                            session_running = false;
                            break 'xr_loop;
                        }
                        Err(e) => {
                            log::warn!("[OpenXR] Erreur lors de request_exit : {}", e);
                            break 'xr_loop;
                        }
                    }
                } else {
                    break 'xr_loop;
                }
            }

            if exiting {
                if let Some(deadline) = exit_deadline {
                    if Instant::now() > deadline {
                        log::warn!(
                            "[OpenXR] Timeout attente transition STOPPING, fin de session forcée."
                        );
                        if session_running {
                            if let Some(ref s) = vk_xr.session {
                                let _ = s.end();
                            }
                            session_running = false;
                        }
                        break 'xr_loop;
                    }
                }
            }

            while let Some(event) = instance.poll_event(&mut event_storage)? {
                use xr::Event::*;
                match event {
                    SessionStateChanged(e) => {
                        log::info!("[OpenXR] Changement d'état session : {:?}", e.state());
                        match e.state() {
                            xr::SessionState::READY => {
                                if !exiting {
                                    if let Some(ref s) = vk_xr.session {
                                        s.begin(xr::ViewConfigurationType::PRIMARY_STEREO)?;
                                        session_running = true;
                                    }
                                }
                            }
                            xr::SessionState::STOPPING => {
                                log::info!("[OpenXR] État STOPPING reçu, appel de session.end()...");
                                if let Some(ref s) = vk_xr.session {
                                    let _ = s.end();
                                }
                                session_running = false;
                                if exiting {
                                    break 'xr_loop;
                                }
                            }
                            xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                                session_running = false;
                                break 'xr_loop;
                            }
                            _ => {}
                        }
                    }
                    ReferenceSpaceChangePending(_) => {
                        first_pose = true;
                    }
                    InstanceLossPending(_) => {
                        session_running = false;
                        break 'xr_loop;
                    }
                    _ => {}
                }
            }

            if !session_running {
                if exiting {
                    break 'xr_loop;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }

            if exiting {
                let xr_frame_state = vk_xr
                    .frame_wait
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("FrameWaiter absent"))?
                    .wait()?;
                let frame_stream = vk_xr
                    .frame_stream
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("FrameStream absent"))?;
                frame_stream.begin()?;
                frame_stream.end(
                    xr_frame_state.predicted_display_time,
                    xr::EnvironmentBlendMode::OPAQUE,
                    &[],
                )?;
                continue;
            }

            if let (Some(ref mut inputs), Some(s)) =
                (xr_inputs.as_mut(), vk_xr.session.as_ref())
            {
                inputs.poll(s, ctx.control);
            }

            let xr_frame_state = vk_xr
                .frame_wait
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("FrameWaiter absent"))?
                .wait()?;
            let frame_stream = vk_xr
                .frame_stream
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("FrameStream absent"))?;
            frame_stream.begin()?;

            let location =
                match view_space.locate(&local_space, xr_frame_state.predicted_display_time) {
                    Ok(loc) => loc,
                    Err(e) => {
                        let _ = frame_stream.end(
                            xr_frame_state.predicted_display_time,
                            xr::EnvironmentBlendMode::OPAQUE,
                            &[],
                        );
                        return Err(e.into());
                    }
                };
            let mut current_pose = HeadPoseSample::default();
            let now_spatial = Instant::now();
            let spatial_dt = last_spatial_tick
                .map(|t| now_spatial.saturating_duration_since(t).as_secs_f32())
                .unwrap_or(1.0 / 90.0);
            last_spatial_tick = Some(now_spatial);

            let orientation_valid = location
                .location_flags
                .contains(xr::SpaceLocationFlags::ORIENTATION_VALID);
            let position_valid = location
                .location_flags
                .contains(xr::SpaceLocationFlags::POSITION_VALID);

            let recenter_now = ctx.shared.recenter_flag.swap(false, Ordering::AcqRel);
            let head_pose_local = if orientation_valid {
                let q = location.pose.orientation;
                let quat = safe_normalize_quat(
                    Quat::from_xyzw(q.x, q.y, q.z, q.w),
                    Quat::IDENTITY,
                );
                let pos = if position_valid {
                    let candidate = Vec3::new(
                        location.pose.position.x,
                        location.pose.position.y,
                        location.pose.position.z,
                    );
                    if candidate.is_finite() {
                        candidate
                    } else {
                        Vec3::ZERO
                    }
                } else {
                    Vec3::ZERO
                };

                if let Some(ref mut ht) = ctx.head_tracker_opt.inner {
                    if first_pose || recenter_now {
                        ht.recenter(quat);
                        first_pose = false;
                    }
                    let (trim_pan, trim_tilt) = *ctx.shared.head_trim_deg.lock();
                    let trim_q = Quat::from_euler(
                        EulerRot::YXZ,
                        (-trim_pan).to_radians(),
                        trim_tilt.to_radians(),
                        0.0,
                    );
                    if let Ok(sample) = ht.send_pose(quat * trim_q) {
                        current_pose = sample;
                    }
                }
                Some((quat, pos))
            } else {
                None
            };

            let layer_pose = spatial_anchor
                .update(
                    cur_opt.vr_lock_mode,
                    cur_opt.vr_hud_smoothing,
                    head_pose_local,
                    recenter_now,
                    spatial_dt,
                )
                .with_screen_offset(cur_opt.screen_offset_x_deg, cur_opt.screen_offset_y_deg);

            if !xr_frame_state.should_render {
                frame_stream.end(
                    xr_frame_state.predicted_display_time,
                    xr::EnvironmentBlendMode::OPAQUE,
                    &[],
                )?;
                continue;
            }

            // 1. Acquisition vidéo O(1) (DMA-BUF zéro-copie prioritaire si actif, sinon swap Vec O(1))
            let dvr_needs_rgba = ctx
                .active_dvr
                .as_ref()
                .is_some_and(|d| d.mode() == DvrMode::CompositedOsd);
            let preview_active = ctx.control.is_preview_active();
            let preview_due = preview_active
                && last_preview_push.is_none_or(|t| t.elapsed() >= Duration::from_millis(33));

            let want_dmabuf = ctx.cfg.zero_copy_dmabuf
                && vk_xr.supports_dmabuf()
                && !dmabuf_rejected
                && !dvr_needs_rgba
                && !preview_active;

            let vr_playback_active = ctx.control.is_vr_playback_active();
            let test_pattern_active = ctx.control.is_test_pattern_enabled();
            let mut has_new_raw_frame = false;
            let mut has_video_stream = false;
            let mut taken_dmabuf: Option<DmaBufFrame> = None;
            let mut frame_received_at: Option<Instant> = None;

            if vr_playback_active {
                has_video_stream = true;
                if let Some(seq) = ctx
                    .control
                    .poll_vr_playback_frame(&mut raw_frame_buf, last_playback_seq)
                {
                    last_playback_seq = seq;
                    raw_frame_format = PixelFormat::Rgba;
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
                    raw_frame_format = PixelFormat::Rgba;
                    frame_received_at = Some(Instant::now());
                    fps_counter += 1;
                    has_new_raw_frame = true;
                }
            } else if let Some(rx) = ctx.video_rx_opt {
                rx.set_dmabuf_handoff(want_dmabuf);
                if want_dmabuf {
                    let (live_d, dmabuf_opt) =
                        rx.take_latest_dmabuf(last_frame_id, Duration::from_millis(1000));
                    if live_d {
                        has_video_stream = true;
                    }
                    if let Some(d) = dmabuf_opt {
                        if d.width == ctx.cfg.video_width && d.height == ctx.cfg.video_height {
                            last_frame_id = d.frame_id;
                            raw_frame_format = d.format;
                            frame_received_at = Some(d.received_at);
                            fps_counter += 1;
                            has_new_raw_frame = true;
                            taken_dmabuf = Some(d);
                        }
                    }
                }
                if taken_dmabuf.is_none() {
                    let (live, taken) = rx.take_latest_frame(
                        &mut raw_frame_buf,
                        last_frame_id,
                        Duration::from_millis(1000),
                    );
                    if live {
                        has_video_stream = true;
                    }
                    if let Some(meta) = taken {
                        if meta.width == ctx.cfg.video_width && meta.height == ctx.cfg.video_height
                        {
                            last_frame_id = meta.frame_id;
                            raw_frame_format = meta.format;
                            frame_received_at = Some(meta.received_at);
                            fps_counter += 1;
                            has_new_raw_frame = true;
                        }
                    }
                }
            }

            // Mire standby animée à ~20 Hz seulement (pas à 120 Hz)
            let mut standby_updated = false;
            if !has_video_stream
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
                standby_updated = true;
            }

            // Convertir en RGBA sur CPU uniquement si nécessaire (repli sans GPU warp, DVR OSD ou preview GPUI)
            if has_video_stream
                && taken_dmabuf.is_none()
                && (!use_gpu_warp || dvr_needs_rgba || preview_due)
                && has_new_raw_frame
            {
                match raw_frame_format {
                    PixelFormat::Nv12 => {
                        nv12_to_rgba_or_bgra(
                            &raw_frame_buf,
                            ctx.cfg.video_width,
                            ctx.cfg.video_height,
                            false,
                            &mut cpu_rgba_buf,
                        );
                        if !use_gpu_warp {
                            dome_lut.apply(&cpu_rgba_buf, &mut warped_rgba);
                        } else {
                            warped_rgba.copy_from_slice(&cpu_rgba_buf);
                        }
                    }
                    PixelFormat::Rgba => {
                        if !use_gpu_warp {
                            dome_lut.apply(&raw_frame_buf, &mut warped_rgba);
                        } else if raw_frame_buf.len() == warped_rgba.len() {
                            warped_rgba.copy_from_slice(&raw_frame_buf);
                        }
                    }
                }
            }

            // 2. Mise à jour monitoring, DVR OSD, preview BGRA GPUI & rendu OSD/Menu
            let vr_menu_data = ctx.control.vr_menu_render_data();
            let vr_playback_hud = ctx.control.vr_playback_hud_data();
            let want_passthrough = ctx.shared.vr_passthrough_enabled.load(Ordering::Acquire);
            let passthrough_active = want_passthrough && passthrough_backend.is_supported();
            if passthrough_active != last_passthrough_active {
                passthrough_backend.set_active(passthrough_active);
                last_passthrough_active = passthrough_active;
                // Forcer le rafraîchissement immédiat de la couche OSD lors de la bascule Passthrough
                last_osd_upload = None;
            }
            let show_standby_bar = vr_menu_data.is_none()
                && vr_playback_hud.is_none()
                && (!has_video_stream || passthrough_active);
            let want_osd_overlay = telem_on
                || vr_menu_data.is_some()
                || vr_playback_hud.is_some()
                || show_standby_bar
                || passthrough_active;

            let (telem_snapshot, hud_ctrl_snapshot, dvr_rec, dvr_secs, extra_osd) =
                compose_osd_and_publish(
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
                    !use_osd_layer || dvr_needs_rgba || preview_due,
                );

            let horizon_roll_rad = if cur_opt.horizon_stabilization && telem_snapshot.is_live() {
                -telem_snapshot.drone_roll_rad.clamp(-0.75, 0.75)
            } else {
                0.0
            };
            let enhance = GpuImageEnhanceParams {
                brightness: cur_opt.brightness,
                contrast: cur_opt.contrast,
                gamma: cur_opt.gamma,
                sharpness: cur_opt.sharpness,
                horizon_roll_rad,
                stereo_sbs: cur_opt.stereo_sbs,
            };

            let mut video_dirty =
                has_new_raw_frame || standby_updated || !vk_xr.has_uploaded_video;
            let opt_tuple = (cur_opt.lens_k1, cur_opt.lens_k2, cur_opt.camera_fov_deg, enhance);
            if opt_tuple != last_uploaded_opt {
                last_uploaded_opt = opt_tuple;
                video_dirty = true;
            }

            // 3. Upload Swapchain Vidéo (DMA-BUF zéro-copie si disponible, sinon Staging double-bufférisé)
            if video_dirty {
                let upload_res = if let Some(ref dmabuf) = taken_dmabuf {
                    match vk_xr.upload_video_dmabuf(
                        dmabuf,
                        cur_opt.lens_k1,
                        cur_opt.lens_k2,
                        cur_opt.camera_fov_deg,
                        enhance,
                    ) {
                        Ok(()) => {
                            ctx.shared.monitor.lock().dmabuf_active = true;
                            Ok(())
                        }
                        Err(e) => {
                            log::warn!(
                                "[VulkanXr] Import DMA-BUF refusé par le pilote ({}), bascule transparente sur staging CPU/GPU.",
                                e
                            );
                            dmabuf_rejected = true;
                            ctx.shared.monitor.lock().dmabuf_active = false;
                            if let Some(rx) = ctx.video_rx_opt {
                                rx.set_dmabuf_handoff(false);
                            }
                            Ok(())
                        }
                    }
                } else if has_video_stream && use_gpu_warp {
                    vk_xr.upload_video_frame(
                        &raw_frame_buf,
                        raw_frame_format == PixelFormat::Nv12,
                        cur_opt.lens_k1,
                        cur_opt.lens_k2,
                        cur_opt.camera_fov_deg,
                        enhance,
                    )
                } else if use_osd_layer {
                    // Couche OSD séparée : la couche vidéo reçoit la trame propre sans aucune copie OSD
                    vk_xr.upload_video_frame(
                        &warped_rgba,
                        false,
                        0.0,
                        0.0,
                        cur_opt.camera_fov_deg,
                        GpuImageEnhanceParams::default(),
                    )
                } else {
                    let src = if want_osd_overlay {
                        composited_rgba.as_slice()
                    } else {
                        warped_rgba.as_slice()
                    };
                    vk_xr.upload_video_frame(
                        src,
                        false,
                        0.0,
                        0.0,
                        cur_opt.camera_fov_deg,
                        GpuImageEnhanceParams::default(),
                    )
                };
                if let Err(upload_err) = upload_res {
                    if let Some(fs) = vk_xr.frame_stream.as_mut() {
                        let _ = fs.end(
                            xr_frame_state.predicted_display_time,
                            xr::EnvironmentBlendMode::OPAQUE,
                            &[],
                        );
                    }
                    return Err(upload_err);
                }
            }

            // 4. Upload Couche OpenXR OSD / Menu VR dédiée (15–20 Hz max, fond transparent alpha)
            let osd_layer_active = use_osd_layer && want_osd_overlay;
            if osd_layer_active {
                let osd_due = !vk_xr.has_uploaded_osd
                    || standby_updated
                    || vr_menu_data.is_some()
                    || vr_playback_hud.is_some()
                    || last_osd_upload.is_none_or(|t| t.elapsed() >= Duration::from_millis(50));
                if osd_due {
                    last_osd_upload = Some(Instant::now());
                    osd_layer_rgba.fill(0);
                    if let Some(ref pb_hud) = vr_playback_hud {
                        OsdOverlay::render_vr_playback_bar(
                            &mut osd_layer_rgba,
                            osd_w,
                            osd_h,
                            pb_hud,
                        );
                    } else {
                        if telem_on {
                            OsdOverlay::render(
                                &mut osd_layer_rgba,
                                osd_w,
                                osd_h,
                                &telem_snapshot,
                                &hud_ctrl_snapshot,
                                current_pose.pan_deg,
                                current_pose.tilt_deg,
                                current_pose.roll_deg,
                                ctx.cfg.max_pan_deg,
                                ctx.cfg.max_tilt_deg,
                                active_proj.label(),
                                dvr_rec,
                                dvr_secs,
                                &extra_osd,
                            );
                        }
                        if let Some(ref menu) = vr_menu_data {
                            OsdOverlay::render_vr_menu(
                                &mut osd_layer_rgba,
                                osd_w,
                                osd_h,
                                menu,
                            );
                        } else if show_standby_bar {
                            OsdOverlay::render_vr_standby_bar(
                                &mut osd_layer_rgba,
                                osd_w,
                                osd_h,
                                has_video_stream,
                                ctx.control.active_control_source(),
                                dvr_rec,
                                passthrough_active,
                                extra_osd.sc_battery,
                                extra_osd.host_battery,
                            );
                        }
                    }
                    if let Err(osd_err) = vk_xr.upload_osd_rgba(&osd_layer_rgba) {
                        log::warn!("[OpenXR] Erreur upload couche OSD dédiée : {}", osd_err);
                    }
                }
            }

            // 4b. En mode Passthrough ALPHA_BLEND, préparer la swapchain Projection transparente 64x64
            let passthrough_views = if passthrough_active
                && matches!(passthrough_backend, PassthroughBackend::BlendMode(_))
            {
                if let Err(e) = vk_xr.ensure_passthrough_cleared() {
                    log::warn!("[OpenXR] Impossible d'effacer la swapchain Passthrough : {}", e);
                }
                vk_xr
                    .session
                    .as_ref()
                    .and_then(|s| {
                        s.locate_views(
                            xr::ViewConfigurationType::PRIMARY_STEREO,
                            xr_frame_state.predicted_display_time,
                            &local_space,
                        )
                        .ok()
                    })
                    .and_then(|(_, views)| {
                        if views.len() >= 2 {
                            Some([views[0], views[1]])
                        } else {
                            None
                        }
                    })
            } else {
                None
            };

            // 5. Soumission des couches OpenXR (Layer 0 = Vidéo, Layer 1 optionnelle = OSD Quad net)
            let swapchain_ref = vk_xr
                .swapchain
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Swapchain absent"))?;
            let image_rect = xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di {
                    width: ctx.cfg.video_width as i32,
                    height: ctx.cfg.video_height as i32,
                },
            };
            let sub_image = xr::SwapchainSubImage::new()
                .swapchain(swapchain_ref)
                .image_array_index(0)
                .image_rect(image_rect);

            let safe_distance_m = if cur_opt.screen_distance_m.is_finite() {
                cur_opt.screen_distance_m.clamp(0.4, 10.0)
            } else {
                1.6
            };
            let safe_width_m = if cur_opt.screen_width_m.is_finite() {
                cur_opt.screen_width_m.clamp(0.4, 10.0)
            } else {
                3.2
            };
            let horizontal_fov_rad = if cur_opt.camera_fov_deg.is_finite() {
                cur_opt.camera_fov_deg.clamp(40.0, 180.0)
            } else {
                140.0
            }
            .to_radians();
            let max_vert_rad = std::f32::consts::FRAC_PI_2 - 0.01;
            let half_vert_fov_rad = ((horizontal_fov_rad / aspect) * 0.5).clamp(0.1, max_vert_rad);
            let screen_height_m = safe_width_m / aspect;
            let layer_space = if layer_pose.use_local_space {
                &local_space
            } else {
                &view_space
            };
            let video_center_pose = layer_pose.center_pose();

            // Préparer l'éventuelle couche 1 OSD/Menu transparente (supersamplée >= 1080p,
            // courbée en Cylindre face au regard si supporté, sinon Quad sécurisé, redimensionnée
            // dans le sweet spot des lentilles via `vr_osd_scale`).
            let osd_image_rect = xr::Rect2Di {
                offset: xr::Offset2Di { x: 0, y: 0 },
                extent: xr::Extent2Di {
                    width: osd_w as i32,
                    height: osd_h as i32,
                },
            };
            let osd_aspect = osd_w as f32 / osd_h.max(1) as f32;
            let osd_scale = cur_opt.vr_osd_scale.clamp(0.55, 1.0);
            let osd_layer_holder = if osd_layer_active && vk_xr.has_uploaded_osd {
                vk_xr.osd_swapchain.as_ref().map(|osd_sc| {
                    let osd_sub = xr::SwapchainSubImage::new()
                        .swapchain(osd_sc)
                        .image_array_index(0)
                        .image_rect(osd_image_rect);
                    let osd_flags = xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA
                        | xr::CompositionLayerFlags::UNPREMULTIPLIED_ALPHA;
                    if enabled_extensions.khr_composition_layer_cylinder {
                        let (hud_radius, hud_angle_rad) =
                            compute_osd_cylinder_geometry(safe_distance_m, osd_scale);
                        OsdXrLayer::Cylinder(
                            xr::CompositionLayerCylinderKHR::new()
                                .layer_flags(osd_flags)
                                .space(layer_space)
                                .eye_visibility(xr::EyeVisibility::BOTH)
                                .sub_image(osd_sub)
                                .pose(video_center_pose)
                                .radius(hud_radius)
                                .central_angle(hud_angle_rad)
                                .aspect_ratio(osd_aspect),
                        )
                    } else {
                        let (hud_dist, hud_w, hud_h) = compute_osd_quad_geometry(
                            safe_distance_m,
                            osd_aspect,
                            active_proj,
                            osd_scale,
                        );
                        OsdXrLayer::Quad(
                            xr::CompositionLayerQuad::new()
                                .layer_flags(osd_flags)
                                .space(layer_space)
                                .eye_visibility(xr::EyeVisibility::BOTH)
                                .sub_image(osd_sub)
                                .pose(layer_pose.quad_pose(hud_dist))
                                .size(xr::Extent2Df {
                                    width: hud_w,
                                    height: hud_h,
                                }),
                        )
                    }
                })
            } else {
                None
            };
            let osd_quad_opt: Option<&xr::CompositionLayerBase<'_, xr::Vulkan>> =
                osd_layer_holder.as_ref().map(OsdXrLayer::as_base);

            let frame_stream = vk_xr
                .frame_stream
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("FrameStream absent"))?;

            if passthrough_active {
                match &passthrough_backend {
                    PassthroughBackend::BlendMode(bm) => {
                        if let (Some(pt_sc), Some(views)) = (
                            vk_xr.passthrough_swapchain.as_ref(),
                            passthrough_views.as_ref(),
                        ) {
                            let pt_rect = xr::Rect2Di {
                                offset: xr::Offset2Di { x: 0, y: 0 },
                                extent: xr::Extent2Di {
                                    width: PASSTHROUGH_SWAPCHAIN_SIZE as i32,
                                    height: PASSTHROUGH_SWAPCHAIN_SIZE as i32,
                                },
                            };
                            let pt_sub_l = xr::SwapchainSubImage::new()
                                .swapchain(pt_sc)
                                .image_array_index(0)
                                .image_rect(pt_rect);
                            let pt_sub_r = xr::SwapchainSubImage::new()
                                .swapchain(pt_sc)
                                .image_array_index(0)
                                .image_rect(pt_rect);
                            let proj_views = [
                                xr::CompositionLayerProjectionView::new()
                                    .pose(views[0].pose)
                                    .fov(views[0].fov)
                                    .sub_image(pt_sub_l),
                                xr::CompositionLayerProjectionView::new()
                                    .pose(views[1].pose)
                                    .fov(views[1].fov)
                                    .sub_image(pt_sub_r),
                            ];
                            let proj_layer = xr::CompositionLayerProjection::new()
                                .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA)
                                .space(&local_space)
                                .views(&proj_views);
                            if let Some(osd_q) = osd_quad_opt {
                                frame_stream.end(
                                    xr_frame_state.predicted_display_time,
                                    *bm,
                                    &[&proj_layer, osd_q],
                                )?;
                            } else {
                                frame_stream.end(
                                    xr_frame_state.predicted_display_time,
                                    *bm,
                                    &[&proj_layer],
                                )?;
                            }
                        } else if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                *bm,
                                &[osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                *bm,
                                &[],
                            )?;
                        }
                    }
                    PassthroughBackend::FbPassthrough { layer, .. } => {
                        let raw_pt = xr::sys::CompositionLayerPassthroughFB {
                            ty: xr::sys::StructureType::COMPOSITION_LAYER_PASSTHROUGH_FB,
                            next: std::ptr::null(),
                            flags: xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA,
                            space: xr::sys::Space::NULL,
                            layer_handle: *layer.inner(),
                        };
                        // SAFETY: CompositionLayerBase<Vulkan> est #[repr(transparent)] autour de
                        // CompositionLayerBaseHeader et CompositionLayerPassthroughFB commence par
                        // (ty, next, flags) conformément à la spécification OpenXR.
                        let pt_base: &xr::CompositionLayerBase<'_, xr::Vulkan> = unsafe {
                            &*(&raw_pt as *const xr::sys::CompositionLayerPassthroughFB
                                as *const xr::CompositionLayerBase<'_, xr::Vulkan>)
                        };
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[pt_base, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[pt_base],
                            )?;
                        }
                    }
                    PassthroughBackend::Unsupported => {}
                }
            } else if cur_opt.stereo_sbs && ctx.cfg.video_width >= 2 {
                // Mode Caméra 3D Stéréo Side-by-Side : œil gauche (moitié G) + œil droit (moitié D)
                let half_w = (ctx.cfg.video_width / 2) as i32;
                let left_rect = xr::Rect2Di {
                    offset: xr::Offset2Di { x: 0, y: 0 },
                    extent: xr::Extent2Di {
                        width: half_w,
                        height: ctx.cfg.video_height as i32,
                    },
                };
                let right_rect = xr::Rect2Di {
                    offset: xr::Offset2Di { x: half_w, y: 0 },
                    extent: xr::Extent2Di {
                        width: ctx.cfg.video_width as i32 - half_w,
                        height: ctx.cfg.video_height as i32,
                    },
                };
                let sub_left = xr::SwapchainSubImage::new()
                    .swapchain(swapchain_ref)
                    .image_array_index(0)
                    .image_rect(left_rect);
                let sub_right = xr::SwapchainSubImage::new()
                    .swapchain(swapchain_ref)
                    .image_array_index(0)
                    .image_rect(right_rect);
                let sbs_aspect = (half_w as f32 / ctx.cfg.video_height.max(1) as f32).max(0.5);
                let sbs_half_vert =
                    ((horizontal_fov_rad / sbs_aspect) * 0.5).clamp(0.1, max_vert_rad);
                let sbs_screen_h = safe_width_m / sbs_aspect;

                match active_proj {
                    ProjectionMode::Dome140 => {
                        let left_layer = xr::CompositionLayerEquirect2KHR::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::LEFT)
                            .sub_image(sub_left)
                            .pose(video_center_pose)
                            .radius(safe_distance_m)
                            .central_horizontal_angle(horizontal_fov_rad)
                            .upper_vertical_angle(sbs_half_vert)
                            .lower_vertical_angle(-sbs_half_vert);
                        let right_layer = xr::CompositionLayerEquirect2KHR::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::RIGHT)
                            .sub_image(sub_right)
                            .pose(video_center_pose)
                            .radius(safe_distance_m)
                            .central_horizontal_angle(horizontal_fov_rad)
                            .upper_vertical_angle(sbs_half_vert)
                            .lower_vertical_angle(-sbs_half_vert);
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&left_layer, &right_layer, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&left_layer, &right_layer],
                            )?;
                        }
                    }
                    ProjectionMode::Cylinder140 => {
                        let left_layer = xr::CompositionLayerCylinderKHR::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::LEFT)
                            .sub_image(sub_left)
                            .pose(video_center_pose)
                            .radius(safe_distance_m)
                            .central_angle(horizontal_fov_rad)
                            .aspect_ratio(sbs_aspect);
                        let right_layer = xr::CompositionLayerCylinderKHR::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::RIGHT)
                            .sub_image(sub_right)
                            .pose(video_center_pose)
                            .radius(safe_distance_m)
                            .central_angle(horizontal_fov_rad)
                            .aspect_ratio(sbs_aspect);
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&left_layer, &right_layer, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&left_layer, &right_layer],
                            )?;
                        }
                    }
                    ProjectionMode::FlatQuad => {
                        let pose = layer_pose.quad_pose(safe_distance_m);
                        let sz = xr::Extent2Df {
                            width: safe_width_m,
                            height: sbs_screen_h,
                        };
                        let left_layer = xr::CompositionLayerQuad::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::LEFT)
                            .sub_image(sub_left)
                            .pose(pose)
                            .size(sz);
                        let right_layer = xr::CompositionLayerQuad::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::RIGHT)
                            .sub_image(sub_right)
                            .pose(pose)
                            .size(sz);
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&left_layer, &right_layer, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&left_layer, &right_layer],
                            )?;
                        }
                    }
                }
            } else {
                match active_proj {
                    ProjectionMode::Dome140 => {
                        let video_layer = xr::CompositionLayerEquirect2KHR::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::BOTH)
                            .sub_image(sub_image)
                            .pose(video_center_pose)
                            .radius(safe_distance_m)
                            .central_horizontal_angle(horizontal_fov_rad)
                            .upper_vertical_angle(half_vert_fov_rad)
                            .lower_vertical_angle(-half_vert_fov_rad);
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&video_layer, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&video_layer],
                            )?;
                        }
                    }
                    ProjectionMode::Cylinder140 => {
                        let video_layer = xr::CompositionLayerCylinderKHR::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::BOTH)
                            .sub_image(sub_image)
                            .pose(video_center_pose)
                            .radius(safe_distance_m)
                            .central_angle(horizontal_fov_rad)
                            .aspect_ratio(aspect);
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&video_layer, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&video_layer],
                            )?;
                        }
                    }
                    ProjectionMode::FlatQuad => {
                        let video_layer = xr::CompositionLayerQuad::new()
                            .space(layer_space)
                            .eye_visibility(xr::EyeVisibility::BOTH)
                            .sub_image(sub_image)
                            .pose(layer_pose.quad_pose(safe_distance_m))
                            .size(xr::Extent2Df {
                                width: safe_width_m,
                                height: screen_height_m,
                            });
                        if let Some(osd_q) = osd_quad_opt {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&video_layer, osd_q],
                            )?;
                        } else {
                            frame_stream.end(
                                xr_frame_state.predicted_display_time,
                                xr::EnvironmentBlendMode::OPAQUE,
                                &[&video_layer],
                            )?;
                        }
                    }
                }
            }
        }
        Ok(())
    })();

    if session_running {
        log::warn!(
            "[OpenXR] Sortie de boucle avec session encore active, appel de session.end()..."
        );
        if let Some(ref s) = vk_xr.session {
            let _ = s.end();
        }
    }

    drop(passthrough_backend);
    drop(xr_inputs);
    drop(view_space);
    drop(local_space);
    drop(vk_xr);

    ctx.shared
        .vr_passthrough_supported
        .store(false, Ordering::Release);
    ctx.shared.monitor.lock().vr_passthrough_supported = false;

    loop_res
}

enum PassthroughBackend {
    BlendMode(xr::EnvironmentBlendMode),
    FbPassthrough {
        _passthrough: xr::Passthrough,
        layer: xr::PassthroughLayer,
        resumed: bool,
    },
    Unsupported,
}

impl PassthroughBackend {
    fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::BlendMode(xr::EnvironmentBlendMode::ALPHA_BLEND) => "ALPHA_BLEND",
            Self::BlendMode(xr::EnvironmentBlendMode::ADDITIVE) => "ADDITIVE",
            Self::BlendMode(_) => "BLEND",
            Self::FbPassthrough { .. } => "XR_FB_passthrough",
            Self::Unsupported => "Non supporté",
        }
    }

    fn set_active(&mut self, active: bool) {
        if let Self::FbPassthrough { layer, resumed, .. } = self {
            if active && !*resumed {
                if let Err(e) = layer.resume() {
                    log::warn!("[OpenXR] Échec resume couche XR_FB_passthrough : {}", e);
                } else {
                    *resumed = true;
                }
            } else if !active && *resumed {
                if let Err(e) = layer.pause() {
                    log::warn!("[OpenXR] Échec pause couche XR_FB_passthrough : {}", e);
                } else {
                    *resumed = false;
                }
            }
        }
    }
}

fn init_passthrough_backend(
    session: &xr::Session<xr::Vulkan>,
    blend_mode: Option<xr::EnvironmentBlendMode>,
    has_fb_passthrough: bool,
) -> PassthroughBackend {
    if let Some(bm) = blend_mode {
        return PassthroughBackend::BlendMode(bm);
    }
    if has_fb_passthrough {
        // IS_RUNNING_AT_CREATION contourne le bug de openxr 0.19.0 où Passthrough::start() appelle pause()
        match session.create_passthrough(xr::PassthroughFlagsFB::IS_RUNNING_AT_CREATION) {
            Ok(pt) => {
                match session.create_passthrough_layer(
                    &pt,
                    xr::PassthroughFlagsFB::EMPTY,
                    xr::PassthroughLayerPurposeFB::RECONSTRUCTION,
                ) {
                    Ok(layer) => {
                        return PassthroughBackend::FbPassthrough {
                            _passthrough: pt,
                            layer,
                            resumed: false,
                        };
                    }
                    Err(e) => {
                        log::warn!("[OpenXR] Impossible de créer la couche XR_FB_passthrough : {}", e);
                    }
                }
            }
            Err(e) => {
                log::warn!("[OpenXR] Impossible d'initialiser XR_FB_passthrough : {}", e);
            }
        }
    }
    PassthroughBackend::Unsupported
}

fn resolve_projection(
    requested: ProjectionMode,
    ext: &xr::ExtensionSet,
) -> ProjectionMode {
    match requested {
        ProjectionMode::Dome140 if ext.khr_composition_layer_equirect2 => ProjectionMode::Dome140,
        ProjectionMode::Dome140 if ext.khr_composition_layer_cylinder => {
            ProjectionMode::Cylinder140
        }
        ProjectionMode::Cylinder140 if ext.khr_composition_layer_cylinder => {
            ProjectionMode::Cylinder140
        }
        _ => ProjectionMode::FlatQuad,
    }
}

#[allow(dead_code)]
fn _unused_check(_: OsdExtraOptions) {}

/// Normalise un quaternion en protégeant contre les quaternions nuls ou non-finis (`NaN`/`Inf`).
#[inline]
fn safe_normalize_quat(q: Quat, fallback: Quat) -> Quat {
    if q.is_finite() && q.length_squared() > 1e-8 {
        q.normalize()
    } else {
        fallback
    }
}

/// Extrait uniquement la rotation horizontale (Yaw autour de +Y, pitch=0, roll=0)
/// pour maintenir l'horizon parfaitement de niveau en mode World-Locked (`LOCAL`).
pub(crate) fn yaw_only_quat(q: Quat) -> Quat {
    let fwd = q * Vec3::NEG_Z;
    let horiz = Vec3::new(fwd.x, 0.0, fwd.z);
    if horiz.length_squared() > 1e-6 {
        let yaw = (-horiz.x).atan2(-horiz.z);
        Quat::from_rotation_y(yaw)
    } else {
        Quat::IDENTITY
    }
}

enum OsdXrLayer<'a> {
    Cylinder(xr::CompositionLayerCylinderKHR<'a, xr::Vulkan>),
    Quad(xr::CompositionLayerQuad<'a, xr::Vulkan>),
}

impl<'a> OsdXrLayer<'a> {
    fn as_base(&self) -> &xr::CompositionLayerBase<'a, xr::Vulkan> {
        match self {
            Self::Cylinder(c) => c,
            Self::Quad(q) => q,
        }
    }
}

/// Calcule `(hud_radius_m, central_angle_rad)` pour une couche OSD courbée en Cylindre :
/// - Les bords gauche/droite restent perpendiculaires au regard et à distance focale constante
///   (supprime le flou oblique des bords sur un quad plat).
/// - `osd_scale` (`0.55..=1.0`, défaut `0.78`) ajuste le champ angulaire (34°..62° ; ~48° par défaut
///   dans le sweet spot optique des lentilles VR).
/// - Le rayon `0.85 * safe_distance_m` garantit que l'OSD reste strictement devant la vidéo
///   en Dôme 140°, Cylindre 140° et Écran Plat.
pub(crate) fn compute_osd_cylinder_geometry(safe_distance_m: f32, osd_scale: f32) -> (f32, f32) {
    let safe_r = if safe_distance_m.is_finite() {
        safe_distance_m.clamp(0.4, 10.0)
    } else {
        1.6
    };
    let s = if osd_scale.is_finite() {
        osd_scale.clamp(0.55, 1.0)
    } else {
        0.78
    };
    let hud_radius = (safe_r * 0.85).clamp(0.30, 3.0);
    let central_angle_rad = (62.0_f32 * s).to_radians();
    (hud_radius, central_angle_rad)
}

/// Calcule `(hud_dist, hud_w, hud_h)` de la couche OSD Quad (repli si Cylindre indisponible) afin que :
/// - en `Dome140` / `Cylinder140`, les 4 coins du quad OSD restent **strictement à l'intérieur**
///   du rayon `safe_distance_m` de la sphère / du cylindre tout en respectant `osd_scale`.
/// - en `FlatQuad`, le quad OSD reste strictement devant le plan vidéo.
pub(crate) fn compute_osd_quad_geometry(
    safe_distance_m: f32,
    aspect: f32,
    proj: ProjectionMode,
    osd_scale: f32,
) -> (f32, f32, f32) {
    let safe_aspect = if aspect.is_finite() && aspect > 0.2 {
        aspect
    } else {
        16.0 / 9.0
    };
    let safe_r = if safe_distance_m.is_finite() {
        safe_distance_m.clamp(0.4, 10.0)
    } else {
        1.6
    };
    let s = if osd_scale.is_finite() {
        osd_scale.clamp(0.55, 1.0)
    } else {
        0.78
    };
    match proj {
        ProjectionMode::Dome140 | ProjectionMode::Cylinder140 => {
            let hud_w_ratio = 1.20_f32 * s;
            let half_w = hud_w_ratio * 0.5;
            let half_h = half_w / safe_aspect;
            let corner_factor = (1.0 + half_w * half_w + half_h * half_h).sqrt();
            let hud_dist = ((safe_r * 0.90) / corner_factor).clamp(0.25, 3.0);
            let hud_w = hud_dist * hud_w_ratio;
            let hud_h = hud_w / safe_aspect;
            (hud_dist, hud_w, hud_h)
        }
        ProjectionMode::FlatQuad => {
            let hud_dist = (safe_r * 0.85).clamp(0.25, 3.0);
            let hud_w = hud_dist * (1.30 * s);
            let hud_h = hud_w / safe_aspect;
            (hud_dist, hud_w, hud_h)
        }
    }
}

/// Pose d'ancrage calculée pour soumettre les couches OpenXR (Vidéo + OSD / Menu VR).
#[derive(Debug, Clone, Copy)]
pub(crate) struct LayerFramePose {
    pub use_local_space: bool,
    pub orientation: Quat,
    pub position: Vec3,
}

impl LayerFramePose {
    pub const VIEW_IDENTITY: Self = Self {
        use_local_space: false,
        orientation: Quat::IDENTITY,
        position: Vec3::ZERO,
    };

    /// Applique un décalage angulaire local (X = gauche/droite, Y = bas/haut, en degrés)
    /// autour du centre de vue afin de repositionner l'écran VR (Dôme, Cylindre, Quad et OSD)
    /// tout en conservant l'écran face au regard.
    pub fn with_screen_offset(mut self, offset_x_deg: f32, offset_y_deg: f32) -> Self {
        let ox = if offset_x_deg.is_finite() {
            offset_x_deg.clamp(-30.0, 30.0)
        } else {
            0.0
        };
        let oy = if offset_y_deg.is_finite() {
            offset_y_deg.clamp(-30.0, 30.0)
        } else {
            0.0
        };
        if ox.abs() > 1e-4 || oy.abs() > 1e-4 {
            let offset_rot =
                Quat::from_euler(EulerRot::YXZ, -ox.to_radians(), oy.to_radians(), 0.0);
            self.orientation =
                safe_normalize_quat(self.orientation * offset_rot, self.orientation);
        }
        self
    }

    /// Pose du centre de la sphère / du cylindre dans l'espace cible.
    pub fn center_pose(self) -> xr::Posef {
        xr::Posef {
            orientation: xr::Quaternionf {
                x: self.orientation.x,
                y: self.orientation.y,
                z: self.orientation.z,
                w: self.orientation.w,
            },
            position: xr::Vector3f {
                x: self.position.x,
                y: self.position.y,
                z: self.position.z,
            },
        }
    }

    /// Pose d'un Quad placé à `distance_m` devant l'origine de ce repère (axe `-Z` local).
    pub fn quad_pose(self, distance_m: f32) -> xr::Posef {
        let p = self.position + self.orientation * Vec3::new(0.0, 0.0, -distance_m);
        xr::Posef {
            orientation: xr::Quaternionf {
                x: self.orientation.x,
                y: self.orientation.y,
                z: self.orientation.z,
                w: self.orientation.w,
            },
            position: xr::Vector3f {
                x: p.x,
                y: p.y,
                z: p.z,
            },
        }
    }
}

/// État persistant d'ancrage spatial (`Head`, `World` Yaw-only, `Smooth` SLERP).
#[derive(Debug, Clone, Default)]
pub(crate) struct SpatialAnchorState {
    last_mode: Option<VrLockMode>,
    world_anchor: Option<(Quat, Vec3)>,
    smooth_pose: Option<(Quat, Vec3)>,
    pending_recenter: bool,
}

impl SpatialAnchorState {
    pub fn update(
        &mut self,
        mode: VrLockMode,
        smoothing: f32,
        head_pose_local: Option<(Quat, Vec3)>,
        recenter_now: bool,
        dt_secs: f32,
    ) -> LayerFramePose {
        let mode_changed = self.last_mode != Some(mode);
        self.last_mode = Some(mode);
        if recenter_now {
            self.pending_recenter = true;
        }

        match mode {
            VrLockMode::Head => {
                self.pending_recenter = false;
                LayerFramePose::VIEW_IDENTITY
            }
            VrLockMode::World => {
                if let Some((head_ori, head_pos)) = head_pose_local {
                    if mode_changed || self.pending_recenter || self.world_anchor.is_none() {
                        self.world_anchor = Some((yaw_only_quat(head_ori), head_pos));
                        self.pending_recenter = false;
                    }
                }
                if let Some((ori, pos)) = self.world_anchor {
                    LayerFramePose {
                        use_local_space: true,
                        orientation: ori,
                        position: pos,
                    }
                } else {
                    LayerFramePose::VIEW_IDENTITY
                }
            }
            VrLockMode::Smooth => {
                if let Some((head_ori, head_pos)) = head_pose_local {
                    let s = if smoothing.is_finite() {
                        smoothing.clamp(0.0, 1.0)
                    } else {
                        0.35
                    };
                    if mode_changed
                        || self.pending_recenter
                        || self.smooth_pose.is_none()
                        || s <= 0.001
                    {
                        self.smooth_pose = Some((head_ori, head_pos));
                        self.pending_recenter = false;
                    } else if let Some((cur_ori, cur_pos)) = self.smooth_pose {
                        let dt = if dt_secs.is_finite() {
                            dt_secs.clamp(0.001, 0.1)
                        } else {
                            1.0 / 90.0
                        };
                        let tau = 0.02 + s * s * 0.48;
                        let alpha = (1.0 - (-dt / tau).exp()).clamp(0.0, 1.0);
                        let next_ori =
                            safe_normalize_quat(cur_ori.slerp(head_ori, alpha), head_ori);
                        let next_pos = cur_pos.lerp(head_pos, alpha);
                        self.smooth_pose = Some((next_ori, next_pos));
                    }
                }
                if let Some((ori, pos)) = self.smooth_pose {
                    LayerFramePose {
                        use_local_space: true,
                        orientation: ori,
                        position: pos,
                    }
                } else {
                    LayerFramePose::VIEW_IDENTITY
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    #[test]
    fn test_yaw_only_quat_keeps_horizon_level() {
        // Tête tournée à 90° gauche + 25° vers le haut + 15° de roulis
        let tilted = Quat::from_euler(
            EulerRot::YXZ,
            FRAC_PI_2,
            25.0_f32.to_radians(),
            15.0_f32.to_radians(),
        );
        let yq = yaw_only_quat(tilted);
        let fwd = yq * Vec3::NEG_Z;
        let up = yq * Vec3::Y;
        assert!(fwd.y.abs() < 1e-4, "horizon doit rester horizontal: {:?}", fwd);
        assert!((fwd.x - (-1.0)).abs() < 1e-3, "yaw 90° gauche attendu: {:?}", fwd);
        assert!((up - Vec3::Y).length() < 1e-4, "vecteur haut inchangé: {:?}", up);
    }

    #[test]
    fn test_spatial_anchor_world_captures_on_enter_and_recenter() {
        let mut st = SpatialAnchorState::default();
        let head1 = (
            Quat::from_rotation_y(FRAC_PI_2),
            Vec3::new(0.1, 1.5, -0.2),
        );
        let p1 = st.update(VrLockMode::World, 0.35, Some(head1), false, 0.011);
        assert!(p1.use_local_space);
        assert!((p1.position - head1.1).length() < 1e-5);

        // Tourner la tête ne doit PAS bouger l'ancre en mode World
        let head2 = (Quat::IDENTITY, Vec3::new(0.5, 1.6, 0.0));
        let p2 = st.update(VrLockMode::World, 0.35, Some(head2), false, 0.011);
        assert!((p2.position - head1.1).length() < 1e-5);
        assert!((p2.orientation.dot(p1.orientation)).abs() > 0.9999);

        // Tare HT recentre immédiatement sur head2
        let p3 = st.update(VrLockMode::World, 0.35, Some(head2), true, 0.011);
        assert!((p3.position - head2.1).length() < 1e-5);
        assert!((p3.orientation * Vec3::NEG_Z - Vec3::NEG_Z).length() < 1e-4);
    }

    #[test]
    fn test_spatial_anchor_smooth_interpolates_gradually() {
        let mut st = SpatialAnchorState::default();
        let start = (Quat::IDENTITY, Vec3::ZERO);
        let target = (Quat::from_rotation_y(FRAC_PI_2), Vec3::new(1.0, 0.0, 0.0));

        let p0 = st.update(VrLockMode::Smooth, 0.6, Some(start), false, 0.011);
        assert!(p0.use_local_space);
        let p1 = st.update(VrLockMode::Smooth, 0.6, Some(target), false, 0.016);
        // Doit avoir avancé partiellement (ni figé, ni téléporté)
        assert!(p1.position.x > 0.01 && p1.position.x < 0.95);
        let fwd1 = p1.orientation * Vec3::NEG_Z;
        assert!(fwd1.x < -0.01 && fwd1.z < -0.01);
    }

    #[test]
    fn test_screen_offset_directions_up_down_left_right() {
        let base = LayerFramePose::VIEW_IDENTITY;
        let up = base.with_screen_offset(0.0, 10.0).quad_pose(2.0);
        assert!(up.position.y > 0.3 && up.position.x.abs() < 1e-4 && up.position.z < -1.9);

        let down = base.with_screen_offset(0.0, -10.0).quad_pose(2.0);
        assert!(down.position.y < -0.3 && down.position.x.abs() < 1e-4);

        let right = base.with_screen_offset(10.0, 0.0).quad_pose(2.0);
        assert!(right.position.x > 0.3 && right.position.y.abs() < 1e-4);

        let left = base.with_screen_offset(-10.0, 0.0).quad_pose(2.0);
        assert!(left.position.x < -0.3 && left.position.y.abs() < 1e-4);
    }

    #[test]
    fn test_osd_quad_stays_strictly_inside_dome_and_cylinder() {
        for proj in [ProjectionMode::Dome140, ProjectionMode::Cylinder140] {
            for &dist in &[0.8_f32, 1.2, 1.6, 2.4, 4.0] {
                for &aspect in &[4.0 / 3.0, 16.0 / 9.0] {
                    for &scale in &[0.55_f32, 0.78, 1.0] {
                        let (hud_dist, hud_w, hud_h) =
                            compute_osd_quad_geometry(dist, aspect, proj, scale);
                        let corner_radius = (hud_dist * hud_dist
                            + (hud_w * 0.5).powi(2)
                            + (hud_h * 0.5).powi(2))
                        .sqrt();
                        assert!(
                            corner_radius < dist * 0.92,
                            "OSD corner radius ({corner_radius:.3}m) must stay strictly inside {proj:?} radius ({dist:.3}m)"
                        );
                    }
                }
            }
        }
        let (flat_d, _, _) =
            compute_osd_quad_geometry(1.6, 16.0 / 9.0, ProjectionMode::FlatQuad, 0.78);
        assert!(flat_d < 1.6);

        // Vérifier que le cylindre OSD reste strictement dans la sphère Dôme (y compris à 100%)
        let (cyl_r, cyl_ang) = compute_osd_cylinder_geometry(1.6, 1.0);
        let half_h = (cyl_r * cyl_ang) / (2.0 * (16.0 / 9.0));
        let cyl_corner = (cyl_r * cyl_r + half_h * half_h).sqrt();
        assert!(cyl_corner < 1.6 * 0.92);
    }
}
