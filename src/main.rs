#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod config;
mod controller;
mod engine;
mod gui;
mod power;
mod protocol;
mod sysmon;
mod tray;

use crate::config::{load_config_from, resolve_config_path};
use crate::controller::LedMatrixController;
use crate::engine::AnimationEngine;
use crate::gui::LedMatrixApp;
use crate::power::PowerMonitor;
use crate::tray::create_glowing_icon_rgba;
use crossbeam_channel::unbounded;
use std::sync::{Arc, Mutex};

fn main() -> eframe::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimized" || a == "--tray");

    // 1. Load configuration (compatible with matrix_config.json)
    let config_path = resolve_config_path();
    let initial_config = load_config_from(&config_path);
    log::info!(
        "Loaded config from {} (mode={:?}, brightness={})",
        config_path.display(),
        initial_config.mode,
        initial_config.brightness
    );
    let config = Arc::new(Mutex::new(initial_config));

    // 2. Initialize serial controller + alert channel
    let (alert_tx, alert_rx) = unbounded();
    let controller = Arc::new(LedMatrixController::new(
        Arc::clone(&config),
        config_path.clone(),
    ));
    controller.set_alert_sender(alert_tx);

    // 3. Start Windows Power (Modern Standby / Sleep / Hibernate) & USB COM monitor
    let (_power_monitor, power_rx) = PowerMonitor::start();

    // 4. Start Animation & Auto-Recovery Engine
    let engine = AnimationEngine::new(Arc::clone(&controller), Arc::clone(&config), config_path);
    engine.start(power_rx, alert_rx);

    // 5. Launch native dark-mode GUI + System Tray
    let (icon_rgba, icon_w, icon_h) = create_glowing_icon_rgba();
    let window_icon = egui::IconData {
        rgba: icon_rgba,
        width: icon_w,
        height: icon_h,
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Framework 16 LED Matrix Controller")
            .with_inner_size([1050.0, 680.0])
            .with_min_inner_size([920.0, 600.0])
            .with_icon(Arc::new(window_icon)),
        ..Default::default()
    };

    let engine_for_app = Arc::clone(&engine);
    let result = eframe::run_native(
        "Framework 16 LED Matrix Controller",
        native_options,
        Box::new(move |cc| Ok(Box::new(LedMatrixApp::new(cc, engine_for_app, start_minimized)))),
    );

    // Ensure graceful cleanup even if eframe exits abnormally
    engine.stop();
    result
}
