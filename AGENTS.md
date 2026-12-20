# AGENTS.md — SteamFrame FPV Control Center

Instructions and architectural invariants for AI coding agents working on this repository.

## 1. Project Overview

**SteamFrame FPV** (`steamframe-fpv`) is a native Linux / SteamOS (ARM64 & x86_64) Rust FPV cockpit & OpenXR VR viewer designed for the Valve **Steam Frame** headset, paired with:
- **Radxa Zero 3W** VRX (`OpenIPC` / `RubyFPV`, USB-C RNDIS `192.168.1.1` or HDMI-UVC)
- **Waveshare RP2350** unified bridge (`firmware/g29_crsf/`) connecting a **Logitech G29** wheel + **RadioMaster Nomad ELRS** (CRSF 166.7 Hz) over a single UDP port (`14552`)
- **Steam Controller (Ibex / Puck / Bluetooth)** with native HIDRAW (`0x42`/`0x45`), evdev fallback, and 25 Hz haptics (`0x80`)
- **Android companion app** (`android/` + `crates/fpv-android-ffi/`) sharing core protocol logic via `crates/fpv-core/`

## 2. Repository Map

- `src/main.rs` — CLI entrypoint, GPUI desktop launch (`--vr` opt-in), `--vr-only` Gaming Mode, `--no-gui`
- `src/config.rs` — `AppConfig` (clap CLI + TOML persistence in `~/.config/steamframe-fpv/config.toml`) & `VehicleProfile` presets
- `src/video_usb.rs` — GStreamer video supervisor, hardware decoder probing, `FrameMailbox` triple-buffer, DMA-BUF handoff, standby & calibration test pattern (`render_test_pattern`)
- `src/vulkan_xr.rs` & `src/vulkan_warp.rs` — OpenXR `XR_KHR_vulkan_enable2`, double-buffered staging, WGSL→SPIR-V (`naga`) compute shader (NV12→RGBA, radial warp `k1`/`k2`, image enhance, horizon roll, 3D SBS), supersampled ≥1080p `osd_swapchain`, `ALPHA_BLEND` passthrough swapchain
- `src/engine/` — Core runtime:
  - `mod.rs` — Engine worker orchestration, G29/Steam Controller HUD & toast merging
  - `xr_session.rs` — OpenXR render loop, `SpatialAnchorState` (`Head`/`World`/`Smooth`), `LayerFramePose` (`with_screen_offset`), curved Cylinder OSD (`CompositionLayerCylinderKHR`) with Quad fallback, `XrVrMenuInputs`
  - `desktop_loop.rs` — Non-VR / fallback GPUI render loop
  - `control_handle.rs` — Thread-safe `EngineControlHandle` API + VR menu actions + live config persistence
  - `vr_menu.rs` — `VrMenuState` (pages, selection, profiles, Wi-Fi channel, VTX TX power)
  - `radxa_ssh.rs` — Async SSH actions toward Radxa VRX
- `src/controller/` — `SteamControllerWorker` (100 Hz `$RC` TX, 25 Hz haptics, sequential gearbox `R/N/1/2/3`, `hidraw_ibex.rs`, `evdev_reader.rs`, `battery.rs` sysfs/BlueZ/UPower + host battery)
- `src/telemetry_osd/` — Bitmap vector OSD (`osd.rs`: HUD, VR menu, standby bar, zero-allocation `StackStr`)
- `src/ui/` — GPUI desktop UI (`mod.rs`, `cockpit.rs`, `telemetry.rs`, `controller_monitor.rs`, `logs.rs`, `settings/`)
- `src/updater.rs` — GitHub Releases in-app updater (SHA-256 + ELF check + atomic `.bak` rollback)
- `crates/fpv-core/` — Platform-agnostic shared crate (`g29_bridge`, `nomad_elrs`, `telemetry`, `video_udp`, `control_source`)
- `crates/fpv-android-ffi/` — JNI/FFI bindings for `android/`
- `firmware/g29_crsf/` — Arduino/RP2350 C++ firmware (`g29_crsf.ino`, `g29_hid.h`, `crsf_protocol.h`, `cli_serial.h`, `config_state.h`)
- `scripts/` — Radxa relay (`radxa_g29_relay.py`), USB RNDIS/DHCP setup, deployment & OpenXR test scripts

## 3. Critical Safety & Architectural Invariants

1. **Vehicle Arming & Throttle Safety**:
   - Never allow arming while the VR menu is open (`menu_open == true`) or while gear ≠ `0` (Neutral) or throttle > 0.
   - Always cut throttle to `0.0` when `menu_open == true` in `SteamControllerWorker`.
   - Always allow **disarming** (`BTN_SELECT` / G29 `R2`) regardless of menu state, and send a safe disarm burst (`send_safe_disarm_burst`) on disconnect, source switch, or worker drop.
   - Never allow switching `ControlSource` (`G29` ↔ `SteamController`) while the active source is armed.
2. **Dual G29 + Steam Controller VR Menu Navigation**:
   - Both G29 and Steam Controller MUST be able to open and navigate the VR menu simultaneously, regardless of which `ControlSource` is selected for driving.
   - The **inactive** controller must ONLY process VR menu actions (`ToggleVrMenu`, `VrMenuMove`, `VrMenuAdjust`, `VrMenuActivate`, `VrMenuClose`) — never arm, shift gears, send `$RC`, or trigger non-menu cockpit shortcuts (DVR, OSD, Trim, Tare, Projection).
   - In `firmware/g29_crsf/g29_hid.h`, `$G29_EVT` rising-edge detection must run **before** the `if (sourceActive != SRC_G29) return;` guard so G29 menu buttons still emit events when `SRC=EXT`.
3. **Lock Ordering & Real-Time Loops**:
   - Never call `EngineControlHandle` methods while holding `SteamControllerState` or `G29State` mutexes (collect `DeferredControlAction`s and execute them after dropping the lock).
   - Keep `OsdOverlay::render` / `render_vr_menu` allocation-free on the hot path (`StackStr`, no `format!` in per-frame rendering).
4. **OpenXR Layer Geometry**:
   - Video layers (`Dome140`, `Cylinder140`, `FlatQuad`) and the OSD layer all derive from `layer_pose` (after `.with_screen_offset(offset_x_deg, offset_y_deg)`).
   - The OSD layer must stay **strictly inside** the Dome sphere and Cylinder radius (`safe_distance_m`) at all valid distances (`0.4..=10.0 m`) and scales (`0.55..=1.00`), including corners and stereo IPD margin.
   - `osd_swapchain` is supersampled (`>= 1080p`) and uses `CompositionLayerCylinderKHR` when supported (falling back to `CompositionLayerQuad`).
5. **Test Pattern (`Mire de Test`)**:
   - `test_pattern_enabled` is runtime-only (`AtomicBool`, default `false`, NOT persisted to `config.toml`) so the app never boots into a test pattern on the field.

## 4. Verification Commands

Always run these before committing:

```bash
cargo test --workspace
cargo check --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
```

If touching `scripts/*.py` or `scripts/*.sh`, also check syntax (`python3 -m py_compile` / `bash -n`).

## 5. Release Procedure

Releases are triggered automatically by pushing a `vX.Y.Z` tag (`.github/workflows/release.yml` builds Linux x86_64, Steam Frame ARM64, RP2350 `.uf2`, and Android APK with `--locked`).

When bumping a release version, update **all 5 version locations** + `Cargo.lock`:
1. `Cargo.toml` (`version`)
2. `crates/fpv-core/Cargo.toml` (`version`)
3. `crates/fpv-android-ffi/Cargo.toml` (`version`)
4. `android/app/build.gradle.kts` (`versionCode` + `versionName`)
5. `README.md` (title header `vX.Y.Z`)
6. Run `cargo test --workspace && cargo check --workspace --locked && cargo clippy --workspace --all-targets -- -D warnings` (updates `Cargo.lock`)
7. Commit, create annotated tag `git tag -a vX.Y.Z -m "Release vX.Y.Z"`, and push `git push origin main vX.Y.Z`.

## 6. Conventions & Git Hygiene

- User-facing UI strings, logs, and comments are in **French**.
- Use Conventional Commits (`feat(...)`, `fix(...)`, `perf(...)`, `refactor(...)`, `docs(...)`).
- Do **not** stage untracked local hardware WIP directories (e.g. `hardware/power_station_v2_*`, `hardware/power_station_v3_*`) unless explicitly requested by the user.
