//! Interfaz gráfica de ModelEasy: visor 3D de una escena que se recarga sola
//! cuando la cambian la CLI o el servidor MCP.
//!
//! Uso: `modeleasy-gui [escena.json]`.

mod app;
mod bsp;
mod camera;
mod document;
mod geometry;
mod gizmo;
mod library;
mod field_nodes;
mod op_editor;
mod render_window;
mod screenshot;
mod viewport;
mod widgets;
mod worker;

use eframe::egui;

fn main() -> eframe::Result {
    let path = std::env::args().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ModelEasy")
            .with_app_id("modeleasy")
            .with_inner_size(screenshot::window_size().unwrap_or([1360.0, 860.0]))
            .with_min_inner_size([720.0, 480.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "ModelEasy",
        options,
        Box::new(|cc| Ok(Box::new(app::ModelEasyApp::new(cc, path)))),
    )
}
