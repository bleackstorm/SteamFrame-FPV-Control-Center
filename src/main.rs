mod config;
mod controller;
mod dome_projection;
mod dvr;
mod engine;
mod g29_bridge;
mod gui;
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
use gui::SteamFrameGuiApp;
use logger::GuiLogger;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn main() -> Result<()> {
    let cfg = AppConfig::parse();
    let log_buffer = GuiLogger::init(&cfg.log_file);

    log::info!(
        "=== Démarrage de SteamFrame FPV v{} (Moteur IHM : {}, Fichier journal : {}) ===",
        env!("CARGO_PKG_VERSION"),
        cfg.gui_engine,
        cfg.log_file
    );

    if cfg.no_gui {
        log::info!("Mode ligne de commande (--no-gui) activé.");
        let mut engine = FpvEngineController::new(cfg.telemetry_enabled, cfg.head_tracking_enabled);
        engine.start(cfg);

        let running = Arc::new(AtomicBool::new(true));
        while running.load(Ordering::Relaxed) && engine.is_running() {
            std::thread::sleep(Duration::from_millis(200));
        }
        return Ok(());
    }

    if cfg.gui_engine.eq_ignore_ascii_case("gpui") {
        log::info!("Démarrage de l'interface moderne GPU-accélérée (GPUI)...");
        return gui_gpui::run_gpui_app(cfg, log_buffer);
    }

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(format!(
                "SteamFrame FPV v{} - Eachine Sphere Link & RadioMaster Nomad",
                env!("CARGO_PKG_VERSION")
            ))
            .with_inner_size([1220.0, 820.0])
            .with_min_inner_size([920.0, 620.0]),
        ..Default::default()
    };

    eframe::run_native(
        "SteamFrame FPV",
        native_options,
        Box::new(move |cc| Ok(Box::new(SteamFrameGuiApp::new(cc, cfg, log_buffer)))),
    )
    .map_err(|e| anyhow::anyhow!("Erreur interface graphique eframe : {}", e))?;

    Ok(())
}
