# SteamFrame FPV (`steamframe-fpv` v0.4.10)

> 🇬🇧 **English** | 🇫🇷 **[Français](README.md)**

Native **Linux / SteamOS (ARM64 & x86_64)** FPV cockpit & **OpenXR VR** viewer written in **Rust**, designed for the **Steam Frame** headset (and any Linux **OpenXR** headset running SteamVR or Monado), featuring:

- **OpenIPC / RubyFPV VRX (Radxa Zero 3W)** over **USB-C OTG RNDIS** (`192.168.1.1`) or **any HDMI-to-USB-C UVC capture card** (Walksnail, HDZero, DJI, analog VRX).
- **100% Wired All-in-One Ground Station + USB-C PD**: **Waveshare RP2350 ([firmware/g29_crsf](firmware/g29_crsf/README.md))** bridging a **Logitech G29** wheel (`CH1..CH5`), **Head-Tracking (`CH6..CH8` via `$HT`)**, **166.7 Hz CRSF** output to a **RadioMaster Nomad ELRS**, and telemetry (`$G29`, `$G29_EVT`, `$CRSF`) over a single UDP port (`14552`).
- **Steam Controller (Ibex / Puck / Bluetooth) & Any Linux `evdev` Gamepad**: Native Linux **HIDRAW `0x42`/`0x45`** + `evdev` fallback (Xbox, DualSense, 8BitDo…), sequential gearbox (`R/N/1/2/3`), 25 Hz haptics (`0x80`), and simultaneous dual **G29 + Gamepad** VR menu navigation.

> **Modular & works without the full hardware stack:** every subsystem is optional. You can use `steamframe-fpv` with just an **HDMI-UVC capture card**, any **OpenXR headset**, any **Linux `evdev` gamepad**, or try it directly on a Linux desktop with the built-in **`🧪 Mire` calibration test pattern** — no vehicle or VRX required.

---

## Key Features (v0.4.6)

- **Resilient Video Pipeline & Hardware Decode (`src/video_usb.rs`)**: Dedicated GStreamer supervisor with automatic hardware decoder probing (`v4l2h264dec` / `vah264dec` / `vaapih264dec`, H.265 equivalents, `avdec_*` software fallback), O(1) triple-buffer `FrameMailbox`, optional **zero-copy DMA-BUF** (`--zero-copy-dmabuf`), auto-reconnect, live link metrics (`FPS`, `Jitter`, `Drops`), and a built-in **calibration test pattern (`render_test_pattern`)**.
- **OpenXR + Vulkan GPU Compute (`src/vulkan_xr.rs`, `src/vulkan_warp.rs`, `src/engine/xr_session.rs`)**:
  - Native `XR_KHR_vulkan_enable2` with async double-buffered staging and a **WGSL → SPIR-V (`naga`) Vulkan Compute Shader** handling in one pass: **BT.709 NV12→RGBA/BGRA**, radial lens undistortion (`k1`, `k2`, FOV), real-time **image enhancement** (brightness, contrast, gamma, CAS-lite sharpness), **CRSF 2D horizon stabilization**, and **3D Stereo Side-by-Side (`--stereo-sbs`)**.
  - **Dual OpenXR Layers**: Layer 0 video (**Dome 140°** `Equirect2`, **Cylinder 140°** `Cylinder`, **Flat Screen** `Quad`) + Layer 1 dedicated **OSD / VR Menu** (**supersampled ≥ 1080p**, **curved Cylinder** `CompositionLayerCylinderKHR` facing the viewer with Quad fallback, adjustable `--vr-osd-scale` inside the lens sweet spot) + live **VR screen X/Y offset** (`--screen-offset-x-deg` / `--screen-offset-y-deg`) + live **OpenXR Passthrough (`ALPHA_BLEND`)**.
  - Live **VR Mode ON / OFF** toggle and automatic fallback to **Desktop Mode** when no OpenXR runtime is running.
- **Head-Tracking & Unified G29 / ELRS Bridge (`src/nomad_elrs.rs`, `src/g29_bridge.rs`)**:
  - Supports **`g29`** (`$HT` over UDP `14552`), **`msp`** (`MSPv2 SET_PTR 0x0383`), **`crsf`** (`0x16`), and **`mavlink`** (`RC_CHANNELS_OVERRIDE`).
  - Simultaneous VR Quick Menu navigation from **G29** (`Options`/`L3`, D-Pad, Cross, Circle), **Steam Controller / Gamepad** (`Menu`/`Start`, D-Pad/Left Stick, A, B), and **native OpenXR VR controllers**, while keeping the driving source selector (`G29` ↔ `Gamepad`) strictly enforced for safety.
- **Telemetry, Auto-LiPo, GPS Home & Vector OSD (`src/telemetry_osd/`)**:
  - Unified CRSF & MAVLink v1/v2 decoding with CRC validation, **auto-LiPo cell detection (`2S`–`6S`)**, **GPS Home Lock** on first arming with directional arrow & distance, plus **Steam Controller (sysfs / BlueZ / UPower)** and **headset/host battery** in the OSD.
- **DVR, `.srt` Subtitles & 30 s Instant Replay (`src/dvr.rs`)**:
  - **`mkv`** / **`mp4`** recording in **`copy`** (0% CPU) or **`composited`** mode with synchronized `.srt` telemetry subtitles, plus a **30 s RAM ring buffer** (`⏮ Replay 30s`).
- **Vehicle Profiles & In-App Updater (`src/config.rs`, `src/updater.rs`)**:
  - Built-in presets (**WLToys 144010 2S**, **Crawler 3S**, **Buggy 4S**, **FPV Wing**) persisted in `~/.config/steamframe-fpv/`, plus GitHub Releases in-app updater with SHA-256 verification and 1-click `.bak` rollback.

---

## Quick Install & Build

### 1. Prebuilt Releases (No Compilation Required)
Download the archive matching your system from [GitHub Releases](https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases) (`linux-aarch64` for Steam Frame or `linux-x86_64` for Linux PC), extract it, and run:
```bash
./install.sh     # installs Desktop + VR shortcuts (optional: ./install.sh --udev)
./launch.sh      # Desktop GPUI mode (click "🧪 Mire" to test with zero hardware)
./launch_vr.sh   # Direct OpenXR VR mode (--vr-only, ideal for SteamOS Gaming Mode)
```

### 2. Build from Source
Ubuntu / Debian dependencies:
```bash
sudo apt update && sudo apt install -y \
  build-essential pkg-config \
  libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev v4l-utils
```
Build & run:
```bash
cargo build --release
./launch.sh
```

---

## Main CLI Options (`./target/release/steamframe-fpv --help`)

| Option | Default | Description |
| --- | --- | --- |
| `--vr-only` | `false` | Direct native OpenXR VR mode without 2D GPUI window (SteamOS Gaming Mode) |
| `--vr` | `false` | Enable OpenXR at startup in Desktop GPUI mode |
| `--vr-passthrough` | `false` | Start OpenXR session in Passthrough (`ALPHA_BLEND`) mode |
| `--no-gui` / `--headless` | `false` | Run engine without GUI / without OpenXR |
| `--usb-video-mode` | `rndis` | Video input: `rndis` (UDP) or `uvc` (V4L2 HDMI capture) |
| `--uvc-device` | `/dev/video0` | V4L2 device path in `uvc` mode |
| `--video-udp-port` / `--codec` / `--stream-transport` | `5600` / `h264` / `raw` | UDP video port, codec (`h264`, `h265`), transport (`raw`, `rtp`) |
| `--projection-mode` | `dome` | VR projection: `dome`, `cylinder`, `flat` |
| `--screen-offset-x-deg` / `--screen-offset-y-deg` | `0.0` / `0.0` | Angular VR screen offset (`-30°..+30°`, X = L/R, Y = Down/Up) |
| `--vr-osd-scale` | `0.78` | Angular VR OSD layer scale (`0.55..1.00`, inside lens sweet spot) |
| `--camera-fov-deg` / `--lens-k1` / `--lens-k2` | `140.0` / `-0.14` / `0.03` | Optical undistortion parameters |
| `--control-source` | `g29` | Active driving source: `g29` or `steam` (Steam Controller / Linux gamepad) |
| `--ht-protocol` | `g29` | Head-tracking protocol: `g29`, `msp`, `crsf`, `mavlink` |
| `--dvr-dir` / `--dvr-format` / `--dvr-mode` | `recordings` / `mkv` / `copy` | DVR directory, container (`mkv`, `mp4`), mode (`copy`, `composited`) |
| `--horizon-stabilization` / `--stereo-sbs` / `--zero-copy-dmabuf` | `false` | CRSF horizon roll stabilization, 3D SBS, zero-copy DMA-BUF |

---

## Testing & CI

```bash
cargo test --workspace
cargo check --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Contributing & License

Contributions (vehicle profiles, new gamepads/VRX backends, portability improvements, bug fixes) are very welcome!
Please see [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md) for guidelines, safety invariants, and verification commands.

Licensed under **GNU General Public License v3.0 (GPL-3.0)** — see [LICENSE](LICENSE).
