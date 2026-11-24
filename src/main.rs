mod config;
mod controller;
mod dome_projection;
mod dvr;
mod engine;
mod g29_bridge;
mod gui_gpui;
mod logger;
mod nomad_elrs;
mod telemetry_osd;
mod video_usb;
mod vulkan_xr;

use anyhow::Result;
use clap::Parser;
use config::AppConfig;
use engine::FpvEngineController;
use logger::GuiLogger;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_termination_signal(_sig: std::ffi::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
}

fn install_signal_handlers() {
    extern "C" {
        fn signal(sig: std::ffi::c_int, handler: extern "C" fn(std::ffi::c_int)) -> usize;
    }
    const SIGINT: std::ffi::c_int = 2;
    const SIGTERM: std::ffi::c_int = 15;
    // SAFETY: `on_termination_signal` est async-signal-safe (uniquement un store atomique sur une statique).
    unsafe {
        signal(SIGINT, on_termination_signal);
        signal(SIGTERM, on_termination_signal);
    }
}

fn main() -> Result<()> {
    let cfg = AppConfig::parse();
    let log_buffer = GuiLogger::init(&cfg.log_file);

    log::info!(
        "=== Démarrage de SteamFrame FPV v{} (IHM : GPUI, Fichier journal : {}) ===",
        env!("CARGO_PKG_VERSION"),
        cfg.log_file
    );

    if cfg.no_gui {
        install_signal_handlers();
        log::info!("Mode ligne de commande (--no-gui) activé. Ctrl+C ou SIGTERM pour un arrêt sécurisé.");
        let mut engine = FpvEngineController::new(cfg.telemetry_enabled, cfg.head_tracking_enabled);
        engine.start(cfg);

        while !SHUTDOWN_REQUESTED.load(Ordering::Acquire) && engine.is_running() {
            std::thread::sleep(Duration::from_millis(100));
        }
        log::info!("[CLI] Signal d'arrêt reçu, fermeture sécurisée du moteur FPV...");
        engine.stop();
        return Ok(());
    }

    gui_gpui::run_gpui_app(cfg, log_buffer)
}
