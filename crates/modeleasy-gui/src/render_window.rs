//! Ventana «Render»: traza (path tracing) la vista actual en un hilo aparte y
//! va mostrando la imagen tras cada pasada; se puede parar y guardar en PNG.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions, Ui};
use modeleasy_core::{Camera, Document};
use modeleasy_geom::EvaluatedScene;
use modeleasy_render::{Canvas, TraceOptions};

/// Lo que el hilo de trazado deja para la interfaz.
#[derive(Default)]
struct Progress {
    /// Última imagen y muestras que lleva (fresh = aún no está en la textura).
    image: Option<(Canvas, u32)>,
    fresh: bool,
    /// Resumen al terminar.
    summary: Option<String>,
}

struct Job {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Proporciones de la imagen: nombre y ancho entre alto.
const ASPECTS: [(&str, f64); 5] = [("1:1", 1.0), ("4:3", 4.0 / 3.0), ("3:2", 1.5), ("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0)];

pub struct RenderWindow {
    pub open: bool,
    /// Muestras por píxel.
    samples: u32,
    /// Lado mayor de la imagen en píxeles.
    size: u32,
    /// Ancho entre alto (índice en `ASPECTS`).
    aspect: usize,
    job: Option<Job>,
    texture: Option<TextureHandle>,
    /// La última imagen completa o parcial (para guardarla).
    last: Option<Canvas>,
    samples_done: u32,
    status: String,
    /// Renderizar en cuanto haya escena (captura de pantalla).
    pub start_pending: bool,
}

impl Default for RenderWindow {
    fn default() -> Self {
        RenderWindow {
            open: false,
            samples: TraceOptions::DRAFT,
            size: 512,
            aspect: 0,
            job: None,
            texture: None,
            last: None,
            samples_done: 0,
            status: String::new(),
            start_pending: false,
        }
    }
}

impl RenderWindow {
    pub fn set_samples(&mut self, samples: u32) {
        self.samples = samples.clamp(2, 65_536);
    }

    /// Elige la proporción por su nombre ("16:9"); las desconocidas se ignoran.
    pub fn set_aspect(&mut self, name: &str) {
        if let Some(i) = ASPECTS.iter().position(|(n, _)| *n == name) {
            self.aspect = i;
        }
    }

    /// Trazando ahora.
    pub fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.thread.as_ref().is_some_and(|t| !t.is_finished()))
    }

    /// Empieza a trazar la escena desde `camera` (para lo que se estuviera haciendo).
    pub fn start(&mut self, ctx: &egui::Context, doc: Document, scene: EvaluatedScene, mut camera: Camera) {
        self.job = None;
        camera.aspect = ASPECTS[self.aspect.min(ASPECTS.len() - 1)].1;
        let progress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, ctx2) = (progress.clone(), cancel.clone(), ctx.clone());
        let (size, samples) = (self.size, self.samples);
        let thread = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                let opts = TraceOptions { samples, ..TraceOptions::default() };
                let mut report = |img: &Canvas, done: u32| {
                    let mut g = p.lock().unwrap_or_else(|e| e.into_inner());
                    g.image = Some((img.clone(), done));
                    g.fresh = true;
                    drop(g);
                    ctx2.request_repaint();
                    !c.load(Ordering::Relaxed)
                };
                let (_, summary) = modeleasy_render::trace_camera(&doc, &scene, &camera, size, &opts, &mut report);
                let stopped = c.load(Ordering::Relaxed);
                let mut g = p.lock().unwrap_or_else(|e| e.into_inner());
                g.summary = Some(if stopped { format!("parado; {summary}") } else { summary });
                drop(g);
                ctx2.request_repaint();
            })
            .ok();
        self.status = if thread.is_some() { "Trazando…".into() } else { "No se pudo lanzar el hilo".into() };
        self.samples_done = 0;
        self.job = Some(Job { progress, cancel, thread });
    }

    /// Recoge la última imagen del hilo.
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let mut g = job.progress.lock().unwrap_or_else(|e| e.into_inner());
        if g.fresh {
            g.fresh = false;
            if let Some((img, done)) = &g.image {
                let pixels: Vec<egui::Color32> = img
                    .pixels
                    .iter()
                    .map(|p| {
                        let [r, g, b] = p.map(|c| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8);
                        egui::Color32::from_rgb(r, g, b)
                    })
                    .collect();
                let image = ColorImage::new([img.width as usize, img.height as usize], pixels);
                match &mut self.texture {
                    Some(t) => t.set(image, TextureOptions::LINEAR),
                    None => self.texture = Some(ctx.load_texture("render", image, TextureOptions::LINEAR)),
                }
                self.samples_done = *done;
                self.last = Some(img.clone());
                if g.summary.is_none() {
                    self.status = format!("Trazando… {} de {} muestras", done, self.samples);
                }
            }
        }
        if let Some(s) = g.summary.take() {
            self.status = s;
        }
    }

    /// Contenido de la ventana. `start` se llama si el usuario pide trazar.
    pub fn show(&mut self, ctx: &egui::Context, folder: Option<&Path>, stem: &str, mut start: impl FnMut(&mut RenderWindow)) {
        if !self.open {
            if self.job.is_some() && !self.busy() {
                self.poll(ctx);
            }
            return;
        }
        self.poll(ctx);
        let mut open = self.open;
        egui::Window::new("Render")
            .open(&mut open)
            .default_size([540.0, 600.0])
            .resizable(true)
            .show(ctx, |ui| self.contents(ui, folder, stem, &mut start));
        self.open = open;
        if !open {
            // Cerrar para el trazado.
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    fn contents(&mut self, ui: &mut Ui, folder: Option<&Path>, stem: &str, start: &mut impl FnMut(&mut RenderWindow)) {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("calidad")
                .selected_text(quality_name(self.samples))
                .show_ui(ui, |ui| {
                    for n in [TraceOptions::DRAFT, 64, TraceOptions::FINAL, 512] {
                        ui.selectable_value(&mut self.samples, n, quality_name(n));
                    }
                })
                .response
                .on_hover_text("Muestras por píxel: más, menos ruido (y más tiempo)");
            let mut cam = Camera::new("", [0.0, 0.0, 1.0], [0.0; 3]);
            cam.aspect = ASPECTS[self.aspect.min(ASPECTS.len() - 1)].1;
            let dims = |n: u32| {
                let (w, h) = cam.image_size(n);
                format!("{w}×{h}")
            };
            egui::ComboBox::from_id_salt("tamano")
                .selected_text(dims(self.size))
                .show_ui(ui, |ui| {
                    for n in [256, 512, 1024, 2048] {
                        ui.selectable_value(&mut self.size, n, dims(n));
                    }
                });
            egui::ComboBox::from_id_salt("proporcion")
                .selected_text(ASPECTS[self.aspect.min(ASPECTS.len() - 1)].0)
                .show_ui(ui, |ui| {
                    for (i, (name, _)) in ASPECTS.iter().enumerate() {
                        ui.selectable_value(&mut self.aspect, i, *name);
                    }
                })
                .response
                .on_hover_text("Ancho:alto de la imagen (el campo de visión del visor es el vertical)");
            if self.busy() {
                if ui.button("Parar").clicked() {
                    if let Some(job) = &self.job {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                }
            } else if ui
                .button("Renderizar la vista")
                .on_hover_text("Traza la luz desde la cámara del visor: sombras, reflejos, luz rebotada y el entorno")
                .clicked()
            {
                start(self);
            }
            let can_save = self.last.is_some() && !self.busy();
            if ui.add_enabled(can_save, egui::Button::new("Guardar PNG")).clicked() {
                if let Some(img) = &self.last {
                    self.status = match save(img, folder, stem) {
                        Ok(path) => format!("Guardado {}", path.display()),
                        Err(e) => format!("No se pudo guardar: {e}"),
                    };
                }
            }
        });
        ui.weak(&self.status);
        if self.busy() {
            let fraction = self.samples_done as f32 / self.samples.max(1) as f32;
            ui.add(egui::ProgressBar::new(fraction).desired_height(6.0));
        }
        if let Some(t) = &self.texture {
            let [w, h] = t.size().map(|x| x.max(1) as f32);
            let scale = (ui.available_width() / w).min(ui.available_height() / h).max(64.0 / w.max(h));
            ui.add(egui::Image::new((t.id(), egui::vec2(w * scale, h * scale))));
        } else {
            ui.weak("Encuadra en el visor y pulsa «Renderizar la vista». Usa el entorno de la escena (o el estudio).");
        }
    }
}

fn quality_name(samples: u32) -> String {
    match samples {
        TraceOptions::DRAFT => format!("Borrador ({samples} muestras)"),
        TraceOptions::FINAL => format!("Final ({samples} muestras)"),
        n => format!("{n} muestras"),
    }
}

/// Guarda la imagen junto a la escena como `<escena>-render.png` (o -2, -3…).
fn save(img: &Canvas, folder: Option<&Path>, stem: &str) -> Result<PathBuf, String> {
    let dir = folder.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let mut path = dir.join(format!("{stem}-render.png"));
    let mut k = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-render-{k}.png"));
        k += 1;
    }
    std::fs::write(&path, modeleasy_render::encode_png(img)).map_err(|e| e.to_string())?;
    Ok(path)
}
