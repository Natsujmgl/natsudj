mod analysis;
mod audio;
mod config;
mod external;
mod library;
mod midi;
mod ui;

use eframe::egui;

use crate::ui::app::DjApp;

fn main() {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([540.0, 420.0])
            .with_clamp_size_to_monitor_size(true)
            .with_title("NatsuDJ"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "NatsuDJ",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(DjApp::new()))
        }),
    ) {
        eprintln!("No se pudo abrir NatsuDJ: {err}");
    }
}
