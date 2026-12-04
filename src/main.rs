#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio_preview;
mod export;
mod media;
mod preview;
mod state;
mod ui;

use app::VideorApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([2560.0, 1440.0])
            .with_min_inner_size([1280.0, 720.0])
            .with_maximized(true),
        ..Default::default()
    };
    eframe::run_native(
        "Videor",
        options,
        Box::new(|_context| Ok(Box::<VideorApp>::default())),
    )
}
