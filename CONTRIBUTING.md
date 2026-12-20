# Contributing to SteamFrame FPV

Thank you for your interest in contributing to **SteamFrame FPV Control Center**!
Whether you are fixing a bug, adding support for a new gamepad/VRX/headset, improving portability, or adding a vehicle profile, contributions are welcome.

## 1. Quick Development Setup (No Hardware Required)

You do **not** need a Steam Frame, Radxa Zero 3W, RP2350, or Logitech G29 to develop and test the app:

```bash
git clone https://github.com/bleackstorm/SteamFrame-FPV-Control-Center.git
cd SteamFrame-FPV-Control-Center
cargo test --workspace
cargo run --release
```

Inside the Desktop UI, click **`🧪 Mire`** in the top bar to enable the built-in calibration test pattern, and **`📋 Menu VR`** to test the VR Quick Menu and OSD overlay without any live camera or telemetry stream.

For OpenXR testing without a physical headset, see `./scripts/test_openxr_pipeline.sh` (uses simulated Monado).

## 2. Before Opening a Pull Request

Please run the full workspace verification suite (same checks enforced by `.github/workflows/ci.yml`):

```bash
cargo test --workspace
cargo check --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
```

If you modified shell or Python scripts in `scripts/`, also check syntax:
```bash
bash -n scripts/*.sh
python3 -m py_compile scripts/*.py
```

## 3. Architecture & Safety Invariants

Before editing driving controls, OpenXR layers, or the RP2350 firmware, please read [AGENTS.md](AGENTS.md) — it documents the repository layout and critical safety invariants (arming/throttle interlocks, lock ordering, dual G29 + Gamepad VR menu navigation, OpenXR OSD geometry, and release versioning).

## 4. Commit & PR Conventions

- Use **Conventional Commits** (`feat(...)`, `fix(...)`, `perf(...)`, `refactor(...)`, `docs(...)`).
- Keep PRs focused on a single feature or bug fix.
- Add or update unit tests for any new logic or bug fix.
- User-facing UI strings and logs in the existing codebase are in **French** (i18n/English UI support is welcome as a dedicated contribution!).
