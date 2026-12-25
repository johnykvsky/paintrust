// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod fonts;
mod icons;
mod recovery;
mod store;
mod system_theme;
mod theme;

use std::path::PathBuf;

/// Title bar, taskbar and dock icon.
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon-256.png");

fn main() -> eframe::Result {
    // `paintrust picture.png` opens that picture.
    let initial_file = std::env::args_os().nth(1).map(PathBuf::from);

    let store = store::Store::open_default();
    let mut size = [1360.0, 860.0];
    let mut maximized = false;
    if let Some(window) = &store.saved.window {
        size = [0, 1].map(|i| {
            let (saved, low) = (window.size.get(i), app::MIN_WINDOW.get(i));
            let low = low.copied().unwrap_or_default();
            saved.copied().unwrap_or(low).clamp(low, 16_000.0)
        });
        maximized = window.maximized;
    }

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title(app::NAME_AND_VERSION)
        .with_app_id("paintrust")
        .with_inner_size(size)
        .with_maximized(maximized)
        .with_min_inner_size(app::MIN_WINDOW)
        .with_drag_and_drop(true);
    // A bad icon must never stop the app from starting.
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON_PNG) {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        app::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::PaintApp::new(cc, store, initial_file)))),
    )
}
