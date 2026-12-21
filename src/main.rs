#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod app;
mod auth;
mod bedrock_store;
mod cf;
mod cinnabar;
mod config;
mod discord_rpc;
mod horizon;
mod horizon_store;
mod instances;
mod mc;
mod modpacks;
mod mods;
mod net;
mod perf;
mod porter;
mod rust_common;
mod theme;
mod ui;
mod ui_settings;
mod updater;

use app::PyreApp;
use std::sync::Arc;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Pyre")
            .with_inner_size([1280.0, 680.0])
            .with_min_inner_size([980.0, 600.0])
            .with_icon(Arc::new(theme::icon_data()))
            .with_app_id("pyre"),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Pyre",
        options,
        Box::new(|cc| Ok(Box::new(PyreApp::new(cc)))),
    )
}
