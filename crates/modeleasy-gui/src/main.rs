//! Interfaz gráfica de ModelEasy: visor 3D de una escena que se recarga sola
//! cuando la cambian la CLI o el servidor MCP.
//!
//! Uso: `modeleasy-gui [escena.json]`. Sin argumento reabre la última escena.

mod app;
mod bsp;
mod camera;
mod document;
mod geometry;
mod gizmo;
mod library;
mod field_nodes;
mod op_editor;
mod open;
mod render_window;
mod screenshot;
mod viewport;
mod widgets;
mod worker;

use eframe::egui;

/// Icono de la ventana (en Wayland, GNOME lo toma del lanzador `modeleasy.desktop`
/// que instala `scripts/install.sh`).
fn window_icon() -> egui::IconData {
    let decoder = png::Decoder::new(std::io::Cursor::new(
        &include_bytes!("../../../assets/icons/modeleasy-256.png")[..],
    ));
    let decoded = decoder.read_info().ok().and_then(|mut reader| {
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        buf.truncate(info.buffer_size());
        Some((buf, info.width, info.height))
    });
    match decoded {
        Some((rgba, width, height)) => egui::IconData { rgba, width, height },
        None => egui::IconData::default(),
    }
}

fn main() -> eframe::Result {
    let path = std::env::args().nth(1).map(std::path::PathBuf::from).or_else(open::last_scene);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ModelEasy")
            .with_app_id("modeleasy")
            .with_icon(window_icon())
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
