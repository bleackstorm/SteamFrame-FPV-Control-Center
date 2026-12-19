mod audio_alerts;
mod config;
mod controller;
mod dome_projection;
mod dvr;
mod engine;
mod g29_bridge;
mod logger;
mod nomad_elrs;
mod telemetry_osd;
mod ui;
mod updater;
mod video_usb;
mod vulkan_warp;
mod vulkan_xr;

use anyhow::Result;
use config::AppConfig;
use engine::FpvEngineController;
use logger::GuiLogger;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn is_shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::Acquire)
}

pub fn request_shutdown() {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
}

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
    install_signal_handlers();
    let mut cfg = AppConfig::parse_with_saved();
    if cfg.gst_latency_trace {
        if std::env::var_os("GST_TRACERS").is_none() {
            std::env::set_var("GST_TRACERS", "latency(flags=pipeline+element)");
        }
        if std::env::var_os("GST_DEBUG").is_none() {
            std::env::set_var("GST_DEBUG", "GST_TRACER:7");
        }
    }
    let log_buffer = GuiLogger::init(&cfg.log_file);

    let mode_label = if cfg.vr_only {
        "VR-Only Natif (Mode Gaming OpenXR)"
    } else if cfg.no_gui {
        "CLI (--no-gui)"
    } else {
        "GPUI"
    };
    log::info!(
        "=== Démarrage de SteamFrame FPV v{} (Mode : {}, Fichier journal : {}) ===",
        env!("CARGO_PKG_VERSION"),
        mode_label,
        cfg.log_file
    );

    if cfg.no_gui || cfg.vr_only {
        if cfg.vr_only {
            cfg.headless = false;
            log::info!("Mode VR natif direct (--vr-only) activé : session OpenXR plein casque sans fenêtre 2D.");
        } else {
            log::info!("Mode ligne de commande (--no-gui) activé. Ctrl+C ou SIGTERM pour un arrêt sécurisé.");
        }
        let mut engine = FpvEngineController::new(cfg.telemetry_enabled, cfg.head_tracking_enabled);
        let control = engine.control_handle();
        control.set_preview_active(false);
        if cfg.vr_only && cfg.auto_check_updates {
            control.update_manager().check_async(
                cfg.update_include_prereleases,
                Some(Duration::from_secs(2)),
                true,
            );
        }
        engine.start(cfg);

        while !is_shutdown_requested()
            && !control.is_exit_requested()
            && engine.is_running()
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        let relaunch = control.is_relaunch_requested();
        log::info!("[FPV] Arrêt demandé, fermeture sécurisée du moteur FPV...");
        engine.stop();
        GuiLogger::flush_blocking();
        if relaunch {
            log::info!("[Updater] Relance de la nouvelle version installée depuis le Menu VR...");
            if let Err(e) = updater::spawn_relaunch_process() {
                log::error!("[Updater] Impossible de relancer automatiquement : {:#}", e);
            }
        }
        return Ok(());
    }

    // En mode Bureau (GPUI, sans --vr-only), le mode VR OpenXR est désactivé par défaut
    // sauf demande explicite via --vr. Il reste activable à chaud depuis l'interface.
    if !cfg.vr {
        cfg.headless = true;
        log::info!("Mode Bureau GPUI : mode VR OpenXR désactivé par défaut (activable à chaud dans l'IHM ou via --vr / --vr-only).");
    } else {
        cfg.headless = false;
    }

    let res = ui::run_gpui_app(cfg, log_buffer);
    GuiLogger::flush_blocking();
    res
}
