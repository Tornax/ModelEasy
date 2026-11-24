//! Captura de pantalla automática para revisar la interfaz sin interacción:
//! `MODELEASY_SCREENSHOT=captura.png modeleasy-gui escena.json` guarda una
//! captura tras unos fotogramas y cierra la ventana. `MODELEASY_SCREENSHOT_SIZE`
//! fija el tamaño de la ventana, `MODELEASY_SCREENSHOT_SELECT` selecciona un objeto
//! (o un hueso: `objeto/hueso`) y `MODELEASY_SCREENSHOT_OP` resalta y despliega una de sus ops. `MODELEASY_SCREENSHOT_GIZMO`
//! elige el gizmo (move, rotate, scale o none), `MODELEASY_SCREENSHOT_LOD` el nivel
//! de detalle, `MODELEASY_SCREENSHOT_COLLISION=1` muestra las colisiones y `MODELEASY_SCREENSHOT_CHECKER=1`
//! activa los cuadros UV, `MODELEASY_SCREENSHOT_CAMERA` mira por una cámara guardada y
//! `MODELEASY_SCREENSHOT_RENDER=16` traza la vista en la ventana Render con esas muestras
//! (`MODELEASY_SCREENSHOT_ASPECT=16:9` elige la proporción),
//! `MODELEASY_SCREENSHOT_ANIM=andar@0.25` pone esa pose y `MODELEASY_SCREENSHOT_BONES=0`
//! oculta los huesos. `MODELEASY_SCREENSHOT_BRUSH=sculpt|weights|cage|mask:nombre` abre con el
//! pincel activo en ese modo (pesos: el del hueso elegido con `objeto/hueso`) y
//! `MODELEASY_SCREENSHOT_MASK=nombre` muestra esa máscara del objeto elegido.
//! `MODELEASY_SCREENSHOT_NODES=1` abre los nodos de los campos que se ven (con
//! `MODELEASY_SCREENSHOT_OP`, los de esa op).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use eframe::egui::{self, ColorImage};

const FRAMES_BEFORE_CAPTURE: u32 = 30;

/// Tamaño de ventana para la captura (`MODELEASY_SCREENSHOT_SIZE=1000x700`), para
/// revisar la interfaz en ventanas pequeñas.
pub fn window_size() -> Option<[f32; 2]> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    let size = std::env::var("MODELEASY_SCREENSHOT_SIZE").ok()?;
    let (w, h) = size.split_once('x')?;
    Some([w.parse().ok()?, h.parse().ok()?])
}

/// Objeto seleccionado al abrir, para capturar el inspector.
pub fn selection() -> Option<String> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_SELECT").ok()
}

/// Op del objeto seleccionado que se resalta, como si tuviera el ratón encima
/// (`MODELEASY_SCREENSHOT_OP=2`).
pub fn hovered_op() -> Option<usize> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_OP").ok()?.parse().ok()
}

/// Gizmo con el que se abre (`MODELEASY_SCREENSHOT_GIZMO=move|rotate|scale|none`).
pub fn gizmo_mode() -> Option<Option<crate::gizmo::Mode>> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    use crate::gizmo::Mode;
    match std::env::var("MODELEASY_SCREENSHOT_GIZMO").ok()?.as_str() {
        "move" => Some(Some(Mode::Move)),
        "rotate" => Some(Some(Mode::Rotate)),
        "scale" => Some(Some(Mode::Scale)),
        _ => Some(None),
    }
}

/// Abre la ventana Render y traza la vista con esas muestras
/// (`MODELEASY_SCREENSHOT_RENDER=16`); la captura espera a que termine.
pub fn render() -> Option<u32> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_RENDER").ok()?.parse().ok()
}

/// Proporción de la ventana Render (`MODELEASY_SCREENSHOT_ASPECT=16:9`).
pub fn aspect() -> Option<String> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_ASPECT").ok()
}

/// Modo del pincel con que se abre (`MODELEASY_SCREENSHOT_BRUSH=weights`).
pub fn brush() -> Option<String> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_BRUSH").ok()
}

/// Máscara que se ve al abrir (`MODELEASY_SCREENSHOT_MASK=viento`).
pub fn mask() -> Option<String> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_MASK").ok()
}

/// Abre los nodos de los campos que se ven (`MODELEASY_SCREENSHOT_NODES=1`).
pub fn nodes() -> bool {
    std::env::var_os("MODELEASY_SCREENSHOT").is_some()
        && std::env::var("MODELEASY_SCREENSHOT_NODES").is_ok_and(|v| v == "1")
}

/// Cuadros UV al abrir (`MODELEASY_SCREENSHOT_CHECKER=1`).
pub fn checker() -> bool {
    std::env::var_os("MODELEASY_SCREENSHOT").is_some()
        && std::env::var("MODELEASY_SCREENSHOT_CHECKER").is_ok_and(|v| v == "1")
}

/// Nivel de detalle del visor (`MODELEASY_SCREENSHOT_LOD=2`).
pub fn lod() -> usize {
    std::env::var_os("MODELEASY_SCREENSHOT")
        .and_then(|_| std::env::var("MODELEASY_SCREENSHOT_LOD").ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Pose al abrir (`MODELEASY_SCREENSHOT_ANIM=andar@0.25`: animación y segundo).
pub fn animation() -> Option<(String, f64)> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    let v = std::env::var("MODELEASY_SCREENSHOT_ANIM").ok()?;
    let (name, t) = v.split_once('@').unwrap_or((&v, "0"));
    Some((name.to_string(), t.parse().ok()?))
}

/// Huesos en el visor (`MODELEASY_SCREENSHOT_BONES=0` los oculta).
pub fn bones() -> Option<bool> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    Some(std::env::var("MODELEASY_SCREENSHOT_BONES").ok()? != "0")
}

/// Cámara guardada por la que mirar al abrir (`MODELEASY_SCREENSHOT_CAMERA=vista`).
pub fn camera() -> Option<String> {
    std::env::var_os("MODELEASY_SCREENSHOT")?;
    std::env::var("MODELEASY_SCREENSHOT_CAMERA").ok()
}

/// Colisiones en el visor (`MODELEASY_SCREENSHOT_COLLISION=1`).
pub fn collision() -> bool {
    std::env::var_os("MODELEASY_SCREENSHOT").is_some()
        && std::env::var("MODELEASY_SCREENSHOT_COLLISION").is_ok_and(|v| v == "1")
}

pub struct Screenshot {
    path: PathBuf,
    frames: u32,
    requested: bool,
    done: Arc<AtomicBool>,
}

impl Screenshot {
    pub fn from_env() -> Option<Self> {
        let path = std::env::var_os("MODELEASY_SCREENSHOT")?;
        Some(Self {
            path: PathBuf::from(path),
            frames: 0,
            requested: false,
            done: Arc::new(AtomicBool::new(false)),
        })
    }

    /// `ready`: la escena ya está evaluada (los fotogramas antes no cuentan).
    pub fn tick(&mut self, ctx: &egui::Context, ready: bool) {
        if ready {
            self.frames += 1;
        }
        if self.done.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !self.requested && self.frames >= FRAMES_BEFORE_CAPTURE {
            self.requested = true;
            let path = self.path.clone();
            let done = self.done.clone();
            let ctx2 = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                egui::ScreenshotCallback::new(move |image| {
                    if let Err(e) = save_png(&path, &image) {
                        eprintln!("captura: {e}");
                    }
                    done.store(true, Ordering::Release);
                    ctx2.request_repaint();
                }),
            ));
        }
    }
}

fn save_png(path: &PathBuf, image: &ColorImage) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let [w, h] = image.size;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    let data: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    writer.write_image_data(&data).map_err(|e| e.to_string())
}
