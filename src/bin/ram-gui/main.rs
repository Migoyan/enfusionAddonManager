//! `ram-gui`: the window version of the Reforger Addon Manager.
//!
//! It offers the same features as the `ram` command-line tool: compare the
//! source and target folders, tick the addons to update, and update them with
//! a backup of the previous versions. User-facing text is in French.

// Release builds run without the console window that Windows opens by default.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod worker;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Enfusion Addon Manager")
            .with_inner_size([1000.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Enfusion Addon Manager",
        options,
        Box::new(|_creation_context| Ok(Box::new(app::App::new()))),
    )
}
