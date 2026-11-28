#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use app::VideorApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1250.0, 820.0])
            .with_min_inner_size([1000.0, 680.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Videor",
        options,
        Box::new(|_context| Ok(Box::<VideorApp>::default())),
    )
}
