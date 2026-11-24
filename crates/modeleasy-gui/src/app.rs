//! Estado de la aplicación y distribución de la ventana.

mod brush;
mod inspector;
mod timeline;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, Key, Modifiers, PointerButton, RichText, Sense, Ui};
use glam::{DMat4, Vec2, Vec3};
use modeleasy_core::Document;
use modeleasy_geom::{analyze, evaluate_reusing, EvaluatedScene, Mesh, MeshReport};

use crate::camera::{OrbitCamera, Preset};
use crate::document::SceneFile;
use crate::geometry::{edge_lines, highlight_lines, op_highlight, Grid, SceneGeometry, TriCache};
use crate::gizmo::{self, Gizmo, Handle, Projector};
use crate::viewport::{FrameParams, Viewport};
use crate::widgets;
use crate::worker::Latest;

const ERROR: Color32 = Color32::from_rgb(235, 90, 80);
const OK: Color32 = Color32::from_rgb(110, 200, 120);
const SELECTED: Color32 = Color32::from_rgb(255, 150, 40);

/// Cambios de la escena pedidos desde la interfaz que se aplican al final del
/// fotograma (después de que el inspector entregue los suyos).
enum Action {
    Add(String),
    /// Objeto con la op import de un asset (archivo y objeto de la escena).
    AddAsset(PathBuf, Option<String>),
    Duplicate(String),
    Delete(String),
    ApplyScale(String),
}

/// Objeto, índice de la op y revisión de la escena.
type HighlightKey = (String, usize, u64);

/// Aristas resaltadas de una op (o el error que impidió calcularlas).
type HighlightResult = (HighlightKey, Result<Vec<[Vec3; 2]>, String>);

/// Diagnóstico de cada malla evaluada.
pub(crate) type Reports = Vec<(Arc<Mesh>, Arc<MeshReport>)>;

/// Evaluar una revisión de la escena en segundo plano.
struct SceneJob {
    /// Distingue los archivos abiertos (un resultado tardío del anterior se ignora).
    generation: u64,
    revision: u64,
    doc: Document,
    /// Última evaluación correcta, para reutilizar mallas y diagnósticos.
    previous: Option<(Document, EvaluatedScene)>,
    reports: Reports,
    /// Nivel de detalle y colisiones que se dibujan.
    view: crate::geometry::ViewOptions,
    /// Animación y segundo que se ven (None: en reposo).
    pose: Option<(String, f64)>,
    /// Calcular los huesos para dibujarlos.
    bones: bool,
}

/// Lo que se pide ver además de la revisión: opciones, pose (con el tiempo en
/// bits) y si se dibujan los huesos.
type ViewKey = (crate::geometry::ViewOptions, Option<(String, u64)>, bool);

struct Evaluated {
    /// La escena en reposo (para reutilizar mallas e informes).
    scene: EvaluatedScene,
    /// La que se ve (en la pose pedida).
    posed: EvaluatedScene,
    bones: Vec<modeleasy_geom::anim::BoneLine>,
    geometry: SceneGeometry,
    reports: Reports,
    /// Luz de entorno preparada (o por qué no se pudo leer).
    light: Result<Option<modeleasy_geom::environment::SceneLight>, String>,
}

struct SceneResult {
    generation: u64,
    revision: u64,
    doc: Document,
    outcome: Result<Evaluated, String>,
}

fn evaluate_job(job: SceneJob, cache: &mut TriCache) -> SceneResult {
    let SceneJob {
        generation,
        revision,
        doc,
        previous,
        reports,
        view,
        pose,
        bones,
    } = job;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let previous = previous.as_ref().map(|(d, s)| (d, s));
        evaluate_reusing(&doc, previous).map(|scene| {
            let anim = pose.as_ref().and_then(|(name, _)| doc.animation(name));
            let time = pose.as_ref().map_or(0.0, |p| p.1);
            let posed = match anim {
                Some(a) => modeleasy_geom::anim::pose_scene(&doc, &scene, Some(a), time),
                None => scene.clone(),
            };
            let bones = if bones { modeleasy_geom::anim::bone_lines(&doc, &posed, anim, time) } else { Vec::new() };
            let geometry = SceneGeometry::build_cached(&doc, &posed, &scene, cache, view);
            let mut out: Reports = Vec::new();
            for o in &scene.objects {
                if out.iter().any(|(m, _)| Arc::ptr_eq(m, &o.mesh)) {
                    continue;
                }
                let report = reports
                    .iter()
                    .find(|(m, _)| Arc::ptr_eq(m, &o.mesh))
                    .map(|(_, r)| r.clone())
                    .unwrap_or_else(|| Arc::new(analyze(&o.mesh)));
                out.push((o.mesh.clone(), report));
            }
            Evaluated {
                scene,
                posed,
                bones,
                geometry,
                reports: out,
                light: modeleasy_geom::environment::scene_light(&doc),
            }
        })
    }))
    .unwrap_or_else(|panic| {
        *cache = TriCache::default();
        let msg = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        Err(format!("error interno al evaluar: {msg}"))
    });
    SceneResult {
        generation,
        revision,
        doc,
        outcome,
    }
}

struct HighlightJob {
    key: HighlightKey,
    doc: Document,
    object: usize,
    world: DMat4,
}

/// Un arrastre de gizmo: el objeto, lo que escribe, el gesto (clave de
/// deshacer) y el estado.
struct GizmoDrag {
    object: String,
    edit: timeline::GizmoEdit,
    gesture: String,
    drag: gizmo::Drag,
}

pub struct ModelEasyApp {
    file: SceneFile,
    /// Última evaluación correcta (se sigue mostrando si la nueva falla) y la
    /// escena de la que salió.
    scene: Option<EvaluatedScene>,
    scene_doc: Option<Document>,
    eval_error: Option<String>,
    /// Archivo abierto y revisión encargadas a la evaluación, y última revisión
    /// evaluada (bien o mal).
    generation: u64,
    submitted: (u64, u64, ViewKey),
    done_revision: u64,
    scene_worker: Latest<SceneJob, SceneResult>,
    highlight_worker: Latest<HighlightJob, HighlightResult>,
    reports: Reports,
    geometry: SceneGeometry,
    grid: Grid,
    viewport: Option<Viewport>,
    lines_dirty: bool,
    camera: OrbitCamera,
    /// Encuadrar la escena en cuanto haya geometría y tamaño de vista.
    pending_frame: bool,
    last_aspect: f32,
    selected: Option<String>,
    /// Selección pedida durante el fotograma; se aplica al final, cuando el
    /// inspector ya ha entregado el texto que se estuviera escribiendo.
    pending_select: Option<Option<String>>,
    /// Hueso seleccionado del objeto seleccionado (para posarlo y ver sus claves).
    selected_bone: Option<String>,
    pending_bone: Option<Option<String>>,
    wireframe: bool,
    show_grid: bool,
    checker: bool,
    /// Nivel de detalle que muestra el visor (0 = la malla de cada objeto).
    lod_view: usize,
    /// El visor muestra las piezas de colisión.
    show_collision: bool,
    /// Máscara que se ve como mapa de calor en el objeto elegido.
    mask_view: Option<String>,
    status: String,
    action: Option<Action>,
    library: crate::library::Library,
    /// Op del objeto seleccionado bajo el ratón en el inspector.
    hover_op: Option<usize>,
    /// Aristas resaltadas de esa op (vacías mientras se calculan).
    highlight: Option<(HighlightKey, Vec<[Vec3; 2]>)>,
    gizmo_mode: Option<gizmo::Mode>,
    gizmo_hover: Option<Handle>,
    gizmo_drag: Option<GizmoDrag>,
    gestures: u64,
    /// El botón se pulsó sobre un asa del gizmo (ese clic no selecciona).
    press_on_gizmo: bool,
    screenshot: Option<crate::screenshot::Screenshot>,
    /// Ventana del render trazado.
    render: crate::render_window::RenderWindow,
    /// La escena que se ve (en la pose de la línea de tiempo).
    posed: Option<EvaluatedScene>,
    /// Huesos de esa pose, en el mundo.
    bone_lines: Vec<modeleasy_geom::anim::BoneLine>,
    /// Animación elegida en la línea de tiempo (None: reposo), segundo de
    /// reproducción y si avanza sola.
    anim: Option<String>,
    anim_time: f64,
    playing: bool,
    last_tick: Option<std::time::Instant>,
    show_bones: bool,
    /// Rombo de la línea de tiempo que se arrastra y el del menú contextual.
    key_drag: Option<timeline::KeyDrag>,
    key_menu: Option<timeline::KeyRef>,
    /// Nombre en edición de la animación (menú de la línea de tiempo).
    anim_rename: String,
    /// Pincel del visor: ajustes, trazo en curso y punto bajo el ratón (mundo, normal).
    brush: brush::BrushSettings,
    brush_stroke: Option<brush::Stroke>,
    brush_hover: Option<(glam::DVec3, Vec3)>,
    /// Diálogo «Abrir…» del sistema en curso.
    open_dialog: crate::open::OpenDialog,
}

impl ModelEasyApp {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let viewport = cc.wgpu_render_state.as_ref().map(Viewport::new);
        let ctx = Some(cc.egui_ctx.clone());
        let mut cache = TriCache::default();
        let scene_worker = Latest::spawn("evaluar escena", ctx.clone(), move |job| {
            evaluate_job(job, &mut cache)
        });
        let highlight_worker = Latest::spawn("resaltado", ctx, |job: HighlightJob| {
            let edges = op_highlight(&job.doc, job.object, job.key.1, job.world);
            (job.key, edges)
        });
        let mut app = ModelEasyApp {
            file: SceneFile::empty(),
            scene: None,
            scene_doc: None,
            eval_error: None,
            generation: 0,
            submitted: (0, 0, (crate::geometry::ViewOptions::default(), None, false)),
            done_revision: 0,
            scene_worker,
            highlight_worker,
            reports: Vec::new(),
            geometry: SceneGeometry::default(),
            grid: Grid::for_bbox(None),
            viewport,
            lines_dirty: true,
            camera: OrbitCamera::default(),
            pending_frame: true,
            last_aspect: 1.5,
            selected: None,
            pending_select: None,
            selected_bone: None,
            pending_bone: None,
            wireframe: true,
            show_grid: true,
            checker: false,
            lod_view: 0,
            show_collision: false,
            mask_view: None,
            status: String::new(),
            action: None,
            library: Default::default(),
            hover_op: None,
            highlight: None,
            gizmo_mode: Some(gizmo::Mode::Move),
            gizmo_hover: None,
            gizmo_drag: None,
            gestures: 0,
            press_on_gizmo: false,
            screenshot: crate::screenshot::Screenshot::from_env(),
            render: Default::default(),
            posed: None,
            bone_lines: Vec::new(),
            anim: None,
            anim_time: 0.0,
            playing: false,
            last_tick: None,
            show_bones: true,
            key_drag: None,
            key_menu: None,
            anim_rename: String::new(),
            brush: brush::BrushSettings::default(),
            brush_stroke: None,
            brush_hover: None,
            open_dialog: Default::default(),
        };
        if let Some(path) = path {
            app.open(path);
            // «objeto/hueso» selecciona un hueso.
            if let Some(sel) = crate::screenshot::selection() {
                match sel.split_once('/') {
                    Some((o, b)) => {
                        app.selected = Some(o.to_string());
                        app.selected_bone = Some(b.to_string());
                    }
                    None => app.selected = Some(sel),
                }
            }
            if let Some(samples) = crate::screenshot::render() {
                app.render.open = true;
                app.render.start_pending = true;
                app.render.set_samples(samples);
                if let Some(a) = crate::screenshot::aspect() {
                    app.render.set_aspect(&a);
                }
            }
            app.checker = crate::screenshot::checker();
            app.lod_view = crate::screenshot::lod();
            app.show_collision = crate::screenshot::collision();
            app.mask_view = crate::screenshot::mask();
            if let Some((name, t)) = crate::screenshot::animation() {
                app.anim = Some(name);
                app.anim_time = t;
            }
            if let Some(b) = crate::screenshot::bones() {
                app.show_bones = b;
            }
            if let Some(mode) = crate::screenshot::gizmo_mode() {
                app.gizmo_mode = mode;
            }
            if let Some(mode) = crate::screenshot::brush() {
                app.brush.active = true;
                let (mode, mask) = mode.split_once(':').unwrap_or((&mode, ""));
                app.brush.mask = mask.to_string();
                app.brush.mode = match mode {
                    "weights" => brush::Mode::Weights,
                    "cage" => brush::Mode::Cage,
                    "mask" => brush::Mode::Mask,
                    _ => brush::Mode::Sculpt,
                };
            }
        } else {
            app.status = "Abre una escena con «Abrir…» (Ctrl+O) o arrastra un .json a la ventana".into();
        }
        app
    }

    fn open(&mut self, path: PathBuf) {
        if let Some(e) = self.file.flush() {
            self.status = format!("No se pudo guardar: {e}");
        }
        self.file = SceneFile::open(path.clone());
        self.scene = None;
        self.posed = None;
        self.bone_lines.clear();
        self.anim = None;
        self.anim_time = 0.0;
        self.playing = false;
        self.scene_doc = None;
        self.eval_error = None;
        self.generation += 1;
        self.done_revision = 0;
        self.reports.clear();
        self.selected = None;
        self.pending_select = None;
        self.selected_bone = None;
        self.pending_bone = None;
        self.gizmo_drag = None;
        self.key_drag = None;
        self.key_menu = None;
        self.pending_frame = true;
        self.status = match &self.file.load_error {
            Some(e) => e.clone(),
            None => {
                crate::open::remember(&path);
                format!("Abierto {}", path.display())
            }
        };
    }

    /// Encarga la evaluación de la escena si cambió y recoge lo terminado.
    fn sync_scene(&mut self, frame: &eframe::Frame) {
        let view = crate::geometry::ViewOptions {
            lod: self.lod_view,
            collision: self.show_collision,
            heat: self.heat_view(),
        };
        // La animación elegida puede haber desaparecido de la escena.
        if self.anim.as_ref().is_some_and(|a| self.file.doc.as_ref().is_none_or(|d| d.animation(a).is_none())) {
            self.anim = None;
            self.playing = false;
        }
        let pose = self.anim.clone().map(|a| (a, self.anim_time));
        let bones = self.show_bones && self.file.doc.as_ref().is_some_and(|d| d.objects.iter().any(|o| o.skeleton.is_some()));
        let key: ViewKey = (view.clone(), pose.clone().map(|(a, t)| (a, t.to_bits())), bones);
        let wanted = (self.generation, self.file.revision, key);
        if self.submitted != wanted {
            self.submitted = wanted;
            if let Some(doc) = &self.file.doc {
                self.scene_worker.submit(SceneJob {
                    generation: self.generation,
                    revision: self.file.revision,
                    doc: doc.clone(),
                    previous: self.scene_doc.clone().zip(self.scene.clone()),
                    reports: self.reports.clone(),
                    view,
                    pose,
                    bones,
                });
            }
        }
        for result in self.scene_worker.results() {
            if result.generation != self.generation {
                continue;
            }
            self.done_revision = self.done_revision.max(result.revision);
            match result.outcome {
                Ok(ev) => {
                    self.geometry = ev.geometry;
                    self.scene = Some(ev.scene);
                    self.posed = Some(ev.posed);
                    self.bone_lines = ev.bones;
                    self.reports = ev.reports;
                    self.eval_error = None;
                    self.grid = Grid::for_bbox(self.geometry.bbox());
                    self.lines_dirty = true;
                    if let (Some(rs), Some(vp)) = (frame.wgpu_render_state(), &mut self.viewport) {
                        vp.set_mesh(
                            rs,
                            &self.geometry.vertices,
                            &self.geometry.opaque,
                            &self.geometry.transparent,
                            self.geometry.transparent_bsp.clone(),
                        );
                        vp.set_textures(rs, &self.geometry.textures);
                        vp.set_environment(rs, ev.light.as_ref().ok().and_then(Option::as_ref));
                    }
                    if let Err(e) = &ev.light {
                        self.status = format!("{e} (se usa la luz de siempre)");
                    }
                    let doc = self.file.doc.as_ref();
                    if let Some(name) = &self.selected {
                        if doc.is_none_or(|d| d.object(name).is_none()) {
                            self.selected = None;
                        }
                    }
                    self.scene_doc = Some(result.doc);
                    self.file.mark_valid(result.revision);
                }
                // Un error de una revisión ya superada no se muestra.
                Err(e) if result.revision == self.file.revision => self.eval_error = Some(e),
                Err(_) => {}
            }
        }
    }

    /// Hay una revisión de la escena sin evaluar todavía.
    fn evaluating(&self) -> bool {
        self.file.doc.is_some() && self.done_revision < self.file.revision
    }

    /// Diagnóstico ya calculado de una malla.
    pub(crate) fn report_for(&self, mesh: &Arc<Mesh>) -> Option<Arc<MeshReport>> {
        self.reports
            .iter()
            .find(|(m, _)| Arc::ptr_eq(m, mesh))
            .map(|(_, r)| r.clone())
    }

    /// Pide seleccionar un objeto; se aplica al final del fotograma.
    fn select(&mut self, name: Option<String>) {
        self.pending_select = Some(name);
        self.pending_bone = Some(None);
    }

    /// Selecciona un hueso (y su objeto).
    fn select_bone(&mut self, object: String, bone: Option<String>) {
        self.pending_select = Some(Some(object));
        self.pending_bone = Some(bone);
    }

    fn apply_selection(&mut self, ctx: &egui::Context) {
        let Some(name) = self.pending_select.take() else {
            return;
        };
        let bone = self.pending_bone.take().unwrap_or(None);
        if self.selected == name {
            if self.selected_bone != bone {
                self.selected_bone = bone;
                self.gizmo_drag = None;
            }
            return;
        }
        if ctx.egui_wants_keyboard_input() {
            // Hay un texto a medio escribir en el inspector: se suelta el foco y
            // se espera un fotograma para que se aplique al objeto de ahora.
            ctx.memory_mut(|m| m.stop_text_input());
            self.pending_select = Some(name);
            self.pending_bone = Some(bone);
            ctx.request_repaint();
            return;
        }
        self.selected = name;
        self.selected_bone = bone;
        self.lines_dirty = true;
        self.gizmo_drag = None;
    }

    fn undo(&mut self) {
        self.status = if self.file.undo() {
            "Deshecho".into()
        } else {
            "Nada que deshacer".into()
        };
    }

    fn redo(&mut self) {
        self.status = if self.file.redo() {
            "Rehecho".into()
        } else {
            "Nada que rehacer".into()
        };
    }

    fn run_action(&mut self) {
        let (Some(action), Some(doc)) = (self.action.take(), self.file.doc.as_ref()) else {
            return;
        };
        let mut next = doc.clone();
        let result = match action {
            Action::Add(primitive) => inspector::new_object(&next, &primitive).map(|o| {
                let name = o.name.clone();
                next.objects.push(o);
                (Some(name.clone()), format!("Añadido «{name}»"))
            }),
            Action::AddAsset(file, object) => {
                let base = next.base_dir.clone().unwrap_or_else(|| PathBuf::from("."));
                let path = modeleasy_geom::import::relative_path(&file, &base);
                let stem = object.clone().unwrap_or_else(|| {
                    file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                });
                let stem: String = stem.split_whitespace().collect::<Vec<_>>().join("_");
                let name = next.unique_object_name(if stem.is_empty() { "asset" } else { &stem });
                let mut o = modeleasy_core::Object::new(name.clone());
                o.ops.push(modeleasy_core::Op::Import {
                    path: path.clone(),
                    object,
                    merge: true,
                    quads: 0.0,
                    scale: 1.0,
                    materials: Default::default(),
                    on_conflict: Default::default(),
                    morphs: Default::default(),
                    center: [0.0; 3],
                    rotation: [0.0; 3],
                    tag: None,
                });
                next.objects.push(o);
                Ok((Some(name.clone()), format!("Añadido «{name}» de {path}")))
            }
            Action::Duplicate(name) => match next.object_index(&name) {
                Some(i) => {
                    let mut copy = next.objects[i].clone();
                    copy.name = next.unique_object_name(&name);
                    let new = copy.name.clone();
                    next.objects.insert(i + 1, copy);
                    Ok((Some(new.clone()), format!("Duplicado como «{new}»")))
                }
                None => Err(format!("no existe '{name}'")),
            },
            Action::Delete(name) => next
                .remove_object(&name, true)
                .map(|gone| (None, format!("Borrado: {}", gone.join(", ")))),
            Action::ApplyScale(name) => next.apply_scale(&name).map(|msg| (Some(name), msg)),
        };
        match result {
            Ok((select, msg)) => {
                self.file.apply(|d| *d = next);
                self.select(select);
                self.status = msg;
            }
            Err(e) => self.status = e,
        }
    }

    fn frame_all(&mut self) {
        if let Some((lo, hi)) = self.geometry.bbox() {
            self.camera.frame(lo, hi, self.last_aspect);
        }
    }

    fn frame_selection(&mut self) {
        let span = self
            .selected
            .as_deref()
            .and_then(|n| self.geometry.object(n));
        match span {
            Some(o) => {
                let (lo, hi) = (o.lo, o.hi);
                self.camera.frame(lo, hi, self.last_aspect);
            }
            None => self.frame_all(),
        }
    }

    fn set_preset(&mut self, preset: Preset) {
        self.camera.set_preset(preset);
        self.frame_selection();
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = |key: Key, mods: Modifiers| ctx.input_mut(|i| i.consume_key(mods, key));
        let none = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        if pressed(Key::F, none) || pressed(Key::Period, none) {
            self.frame_selection();
        }
        if pressed(Key::Home, none) {
            self.frame_all();
        }
        if pressed(Key::O, ctrl) {
            self.open_dialog(ctx);
        }
        for (key, front, back) in [
            (Key::Num1, Preset::Front, Preset::Back),
            (Key::Num3, Preset::Right, Preset::Left),
            (Key::Num7, Preset::Top, Preset::Bottom),
        ] {
            if pressed(key, ctrl) {
                self.set_preset(back);
            } else if pressed(key, none) {
                self.set_preset(front);
            }
        }
        if pressed(Key::Num0, none) {
            self.set_preset(Preset::Perspective);
        }
        if pressed(Key::Num5, none) {
            self.camera.ortho = !self.camera.ortho;
        }
        if pressed(Key::Z, none) {
            self.wireframe = !self.wireframe;
            self.lines_dirty = true;
        }
        if pressed(Key::U, none) {
            self.checker = !self.checker;
        }
        if pressed(Key::Space, none) {
            let anim = self.anim.as_deref().and_then(|a| self.file.doc.as_ref()?.animation(a));
            if let Some((d, looping)) = anim.map(|a| (a.duration(), a.looping)) {
                self.toggle_play(d, looping);
            }
        }
        if pressed(Key::I, Modifiers::ALT) {
            self.delete_key();
        } else if pressed(Key::I, none) {
            self.insert_key();
        }
        if pressed(Key::G, none) {
            self.show_grid = !self.show_grid;
            self.lines_dirty = true;
        }
        if pressed(Key::Escape, none) {
            self.select(None);
        }
        for (key, mode) in [
            (Key::Q, None),
            (Key::W, Some(gizmo::Mode::Move)),
            (Key::E, Some(gizmo::Mode::Rotate)),
            (Key::R, Some(gizmo::Mode::Scale)),
        ] {
            if pressed(key, none) {
                self.gizmo_mode = mode;
                self.gizmo_drag = None;
            }
        }
        let shift_ctrl = Modifiers::CTRL | Modifiers::SHIFT;
        if pressed(Key::Z, shift_ctrl) || pressed(Key::Y, ctrl) {
            self.redo();
        } else if pressed(Key::Z, ctrl) {
            self.undo();
        }
        if let Some(name) = self.selected.clone() {
            if self.selected_bone.is_some() && pressed(Key::Delete, none) {
                // Con un hueso seleccionado, Supr no borra el objeto entero.
                self.status = "Supr con un hueso no borra nada: Alt+I borra su clave; los huesos se editan en el inspector".into();
            } else if pressed(Key::Delete, none) {
                self.action = Some(Action::Delete(name));
            } else if pressed(Key::D, ctrl) {
                self.action = Some(Action::Duplicate(name));
            }
        }
    }

    /// Encarga el resaltado si cambió la op bajo el ratón o la escena, y recoge
    /// el calculado.
    fn update_highlight(&mut self) {
        for (key, edges) in self.highlight_worker.results() {
            if let Some((current, shown)) = &mut self.highlight {
                if *current == key {
                    // Si la op falla no se resalta nada (el error ya se muestra).
                    *shown = edges.unwrap_or_default();
                    self.lines_dirty = true;
                }
            }
        }
        let key = self
            .selected
            .clone()
            .zip(self.hover_op.or_else(crate::screenshot::hovered_op))
            .map(|(name, i)| (name, i, self.file.revision));
        if self.highlight.as_ref().map(|(k, _)| k) == key.as_ref() {
            return;
        }
        self.lines_dirty = true;
        self.highlight = None;
        let Some(key) = key else {
            return;
        };
        let doc = self.file.doc.as_ref();
        let object = doc.and_then(|d| d.object_index(&key.0));
        let world = self.scene.as_ref().and_then(|s| s.get(&key.0)).map(|e| e.world);
        // Sin escena evaluada todavía se vuelve a intentar en el siguiente fotograma.
        if let (Some(doc), Some(object), Some(world)) = (doc, object, world) {
            self.highlight_worker.submit(HighlightJob {
                key: key.clone(),
                doc: doc.clone(),
                object,
                world,
            });
            self.highlight = Some((key, Vec::new()));
        }
    }

    fn rebuild_lines(&mut self, frame: &eframe::Frame) {
        if !self.lines_dirty {
            return;
        }
        let mut cage = Vec::new();
        self.cage_lines(&mut cage);
        let (Some(rs), Some(vp)) = (frame.wgpu_render_state(), &mut self.viewport) else {
            return;
        };
        self.lines_dirty = false;
        let mut lines = Vec::new();
        if self.show_grid {
            self.grid.lines(&mut lines);
        }
        edge_lines(
            &self.geometry,
            self.selected.as_deref(),
            self.wireframe,
            &mut lines,
        );
        vp.set_lines(rs, &lines);
        let mut overlay = Vec::new();
        if let Some((_, edges)) = &self.highlight {
            highlight_lines(edges, &mut overlay);
        }
        overlay.extend(cage);
        vp.set_overlay(rs, &overlay);
    }

    // ---- Paneles ---------------------------------------------------------------

    /// Pide una escena con el diálogo del sistema, en la carpeta de la actual.
    fn open_dialog(&mut self, ctx: &egui::Context) {
        let dir = self.file.path.as_deref().and_then(|p| p.parent()).map(PathBuf::from);
        self.open_dialog.start(ctx, dir);
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.open_dialog.busy(), egui::Button::new("Abrir…"))
                .on_hover_text("Abrir una escena .json (Ctrl+O)")
                .clicked()
            {
                self.open_dialog(&ui.ctx().clone());
            }
            let mut name = RichText::new(self.file.file_name()).strong();
            if self.file.is_dirty() {
                name = RichText::new(format!("{} •", self.file.file_name())).strong();
            }
            ui.label(name).on_hover_text(if self.file.is_dirty() {
                "Hay cambios sin guardar (se guardan solos cuando la escena es válida)"
            } else {
                "Guardado"
            });
            if widgets::icon(ui, self.file.can_undo(), "↶", "Deshacer (Ctrl+Z)") {
                self.undo();
            }
            if widgets::icon(ui, self.file.can_redo(), "↷", "Rehacer (Ctrl+Mayús+Z)") {
                self.redo();
            }
            ui.separator();
            if ui
                .button("Encuadrar")
                .on_hover_text("F: selección · Inicio: todo")
                .clicked()
            {
                self.frame_selection();
            }
            for (label, preset, key) in [
                ("Frente", Preset::Front, "1"),
                ("Derecha", Preset::Right, "3"),
                ("Arriba", Preset::Top, "7"),
                ("Perspectiva", Preset::Perspective, "0"),
            ] {
                if ui
                    .button(label)
                    .on_hover_text(format!("Tecla {key}"))
                    .clicked()
                {
                    self.set_preset(preset);
                }
            }
            ui.separator();
            if ui
                .selectable_label(self.gizmo_mode.is_none(), "Seleccionar")
                .on_hover_text("Q: sin gizmo")
                .clicked()
            {
                self.gizmo_mode = None;
            }
            for mode in [gizmo::Mode::Move, gizmo::Mode::Rotate, gizmo::Mode::Scale] {
                let (label, key) = mode.label();
                if ui
                    .selectable_label(self.gizmo_mode == Some(mode), label)
                    .on_hover_text(format!(
                        "{key}: arrastra un eje, un plano o el centro; con Ctrl se ajusta a la rejilla"
                    ))
                    .clicked()
                {
                    self.gizmo_mode = Some(mode);
                }
            }
            ui.separator();
            if ui
                .selectable_label(self.render.open, "Render")
                .on_hover_text("Imagen trazada de la vista: sombras, reflejos y luz rebotada")
                .clicked()
            {
                self.render.open = !self.render.open;
            }
            ui.checkbox(&mut self.camera.ortho, "Ortográfica")
                .on_hover_text("Tecla 5");
            if ui
                .checkbox(&mut self.wireframe, "Alambre")
                .on_hover_text("Tecla Z")
                .changed()
                | ui.checkbox(&mut self.show_grid, "Rejilla")
                    .on_hover_text("Tecla G")
                    .changed()
            {
                self.lines_dirty = true;
            }
            ui.checkbox(&mut self.checker, "Cuadros UV")
                .on_hover_text("Tecla U: textura de prueba según las UV (rojiza = cara sin UV)");
            // Con objetos con lod, qué nivel se ve.
            let levels = self.file.doc.as_ref().map_or(0, |d| {
                d.objects.iter().filter_map(|o| o.lod.as_ref()).map(|l| l.levels().len()).max().unwrap_or(0)
            });
            if self.file.doc.as_ref().is_some_and(|d| d.objects.iter().any(|o| o.collision.is_some())) {
                ui.checkbox(&mut self.show_collision, "Colisión")
                    .on_hover_text("Las piezas de colisión de los objetos con collision, en verde translúcido");
            }
            // Las máscaras del objeto elegido, como mapa de calor.
            let masks = self
                .selected
                .as_deref()
                .and_then(|n| self.scene.as_ref()?.get(n))
                .map_or_else(Vec::new, |o| o.mesh.mask_names.clone());
            if !masks.is_empty() {
                ui.separator();
                egui::ComboBox::from_id_salt("ver-mascara")
                    .selected_text(match &self.mask_view {
                        Some(m) if masks.contains(m) => format!("Máscara {m}"),
                        _ => "Sin máscara".into(),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.mask_view, None, "Sin máscara");
                        for m in &masks {
                            ui.selectable_value(&mut self.mask_view, Some(m.clone()), m);
                        }
                    })
                    .response
                    .on_hover_text("Ver una máscara del objeto elegido: azul 0 · verde · amarillo · rojo 1");
            }
            if levels > 0 {
                ui.separator();
                self.lod_view = self.lod_view.min(levels);
                egui::ComboBox::from_id_salt("lod")
                    .selected_text(format!("LOD {}", self.lod_view))
                    .show_ui(ui, |ui| {
                        for k in 0..=levels {
                            ui.selectable_value(&mut self.lod_view, k, format!("LOD {k}"));
                        }
                    })
                    .response
                    .on_hover_text("Nivel de detalle que se ve en los objetos con lod (0 = su malla)");
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tris = self.geometry.indices.len() / 3;
            ui.weak(format!(
                "{} objetos · {tris} triángulos",
                self.geometry.objects.len()
            ));
            if self.evaluating() {
                ui.add(egui::Spinner::new().size(12.0));
                ui.weak("Calculando…");
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (text, color) = match (&self.file.load_error, &self.eval_error) {
                    (Some(e), _) => (format!("No se pudo leer: {}", first_line(e)), ERROR),
                    (None, Some(e)) => (first_line(e).to_string(), ERROR),
                    _ => (self.status.clone(), ui.visuals().text_color()),
                };
                ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
            });
        });
    }

    fn outliner(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("Escena");
            if self.file.doc.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button(RichText::new("+").monospace(), |ui| {
                        ui.weak("Objeto nuevo con…");
                        for info in crate::op_editor::catalog().iter().filter(|i| i.primitive) {
                            if ui.button(&info.name).on_hover_text(&info.doc).clicked() {
                                self.action = Some(Action::Add(info.name.clone()));
                                ui.close();
                            }
                        }
                        ui.separator();
                        self.library_menu(ui);
                    })
                    .response
                    .on_hover_text("Añadir un objeto");
                });
            }
        });
        let Some(doc) = self.file.doc.clone() else {
            ui.weak("Sin escena");
            return;
        };
        ui.weak(&doc.name);
        ui.add_space(4.0);
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let roots: Vec<usize> = (0..doc.objects.len())
                    .filter(|&i| {
                        doc.objects[i]
                            .parent
                            .as_deref()
                            .is_none_or(|p| doc.object(p).is_none())
                    })
                    .collect();
                for i in roots {
                    self.outliner_node(ui, &doc, i, 0, &mut clicked);
                }
            });
        if let Some(name) = clicked {
            self.select(Some(name));
        }
    }

    /// Submenú con los assets de la biblioteca (op import).
    fn library_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Biblioteca", |ui| {
            let groups = self.library.groups(self.file.path.as_deref());
            if groups.is_empty() {
                ui.weak("Sin assets: escenas .json o modelos en la carpeta de la escena o en MODELEASY_LIBRARY");
                return;
            }
            let mut chosen = None;
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for g in groups {
                    ui.weak(&g.title);
                    for e in &g.entries {
                        if ui.button(&e.label).on_hover_text(e.file.display().to_string()).clicked() {
                            chosen = Some((e.file.clone(), e.object.clone()));
                        }
                    }
                }
            });
            if let Some((file, object)) = chosen {
                self.action = Some(Action::AddAsset(file, object));
                ui.close();
            }
        })
        .response
        .on_hover_text("Objeto con la op import de otra escena o de un modelo (sigue sus cambios)");
    }

    fn outliner_node(
        &mut self,
        ui: &mut Ui,
        doc: &Document,
        index: usize,
        depth: usize,
        clicked: &mut Option<String>,
    ) {
        let obj = &doc.objects[index];
        // Protección ante ciclos en un archivo inválido.
        if depth > 32 {
            return;
        }
        let children: Vec<usize> = (0..doc.objects.len())
            .filter(|&i| doc.objects[i].parent.as_deref() == Some(obj.name.as_str()))
            .collect();
        let selected = self.selected.as_deref() == Some(obj.name.as_str());
        let mut text = RichText::new(&obj.name);
        if !obj.visible {
            text = text.weak().italics();
        }
        let mut action = None;
        let mut row = |ui: &mut Ui, clicked: &mut Option<String>| {
            let r = ui.selectable_label(selected, text.clone());
            if let Some(src) = &obj.instance_of {
                ui.label(RichText::new(format!("◫ {src}")).weak().monospace())
                    .on_hover_text("Instancia: usa su malla");
            }
            if r.clicked() {
                *clicked = Some(obj.name.clone());
            }
            r.context_menu(|ui| {
                if ui.button("Duplicar").clicked() {
                    action = Some(Action::Duplicate(obj.name.clone()));
                }
                if ui.button("Borrar (con sus hijos)").clicked() {
                    action = Some(Action::Delete(obj.name.clone()));
                }
            });
        };
        if children.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                row(ui, clicked);
            });
        } else {
            let id = ui.make_persistent_id(("outliner", &obj.name));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                .show_header(ui, |ui| row(ui, clicked))
                .body(|ui| {
                    for c in children {
                        self.outliner_node(ui, doc, c, depth + 1, clicked);
                    }
                });
        }
        if action.is_some() {
            self.action = action;
        }
    }

    // ---- Visor -------------------------------------------------------------------

    fn viewport_ui(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        self.last_aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        if self.pending_frame && self.scene.is_some() && rect.height() > 1.0 {
            self.pending_frame = false;
            self.frame_all();
            let shot = crate::screenshot::camera();
            if let Some(c) = shot.and_then(|n| self.file.doc.as_ref()?.camera(&n).cloned()) {
                self.camera.look_through(&c);
            }
        }

        let radius = self.geometry.bbox().map_or(1.0, |(lo, hi)| {
            (hi - lo).length() * 0.5 + lo.abs().max(hi.abs()).length()
        });
        let brushing = self.brush_input(ui, &response, rect, radius);
        let gizmo_active = brushing || (self.brush_target().is_none() && self.gizmo_input(ui, &response, rect, radius));

        // Cámara: botón izquierdo gira, derecho/central (o Mayús+izquierdo) desplaza, rueda acerca.
        let shift = ui.input(|i| i.modifiers.shift);
        let delta = response.drag_delta();
        if gizmo_active {
            // El arrastre es del gizmo.
        } else if response.dragged_by(PointerButton::Primary) && !shift {
            self.camera.orbit(Vec2::new(delta.x, delta.y) * 0.4);
        } else if response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
            || (response.dragged_by(PointerButton::Primary) && shift)
        {
            self.camera.pan(Vec2::new(delta.x, delta.y), rect.height());
        }
        if response.hovered() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            if scroll != 0.0 {
                self.camera.zoom((-scroll * 0.0025).exp());
            }
            if zoom != 1.0 {
                self.camera.zoom(1.0 / zoom);
            }
        }
        if response.double_clicked() && !self.press_on_gizmo {
            self.frame_selection();
        } else if response.clicked() && !self.press_on_gizmo {
            if let Some(pos) = response.interact_pointer_pos() {
                let ndc = Vec2::new(
                    (pos.x - rect.left()) / rect.width() * 2.0 - 1.0,
                    1.0 - (pos.y - rect.top()) / rect.height() * 2.0,
                );
                if let Some((object, bone)) = self.pick_bone(rect, radius, pos) {
                    self.select_bone(object, Some(bone));
                } else {
                    let (origin, dir) = self.camera.ray(ndc, self.last_aspect);
                    let hit = self.geometry.pick(origin, dir).map(|(n, _)| n.to_string());
                    self.select(hit);
                }
            }
        }

        self.update_highlight();
        self.rebuild_lines(frame);
        let painter = ui.painter_at(rect);
        match (frame.wgpu_render_state(), &mut self.viewport) {
            (Some(rs), Some(vp)) => {
                let ppp = ui.ctx().pixels_per_point();
                let size = [
                    (rect.width() * ppp).round().max(1.0) as u32,
                    (rect.height() * ppp).round().max(1.0) as u32,
                ];
                let texture = vp.render(
                    rs,
                    &FrameParams {
                        size,
                        camera: &self.camera,
                        scene_radius: radius,
                        grid: (self.grid.center.0, self.grid.center.1, self.grid.radius),
                        checker: self.checker,
                    },
                );
                painter.image(
                    texture,
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            _ => {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "No hay GPU disponible (wgpu)",
                    egui::FontId::proportional(16.0),
                    ERROR,
                );
            }
        }

        self.paint_bones(ui, rect, radius);
        if self.brush_target().is_none() {
            self.paint_gizmo(ui, rect, radius);
        }
        self.paint_brush(ui, rect, radius);
        self.overlays(ui, rect);
    }

    /// Asas del gizmo bajo el ratón y arrastres. Devuelve si el gizmo se queda
    /// con el arrastre (la cámara no se mueve).
    fn gizmo_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        rect: egui::Rect,
        radius: f32,
    ) -> bool {
        let (pressed, released, press_origin, ctrl) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.press_origin(),
                i.modifiers.command,
            )
        });
        let proj = Projector::new(&self.camera, rect, radius);
        let target = self.gizmo_mode.zip(self.gizmo_target());
        let gizmo = target
            .as_ref()
            .map(|(mode, t)| (*mode, Gizmo::new(*mode, t.world, t.pivot, &proj)));
        let pick = |pos: Option<egui::Pos2>| -> Option<Handle> {
            let (mode, g) = gizmo.as_ref()?;
            let pos = pos.filter(|p| rect.contains(*p))?;
            g.pick(*mode, &proj, pos)
        };

        if pressed {
            self.press_on_gizmo = pick(press_origin).is_some();
        }
        if self.gizmo_drag.is_none() {
            self.gizmo_hover = if response.hovered() {
                pick(response.hover_pos())
            } else {
                None
            };
        }
        if response.drag_started_by(PointerButton::Primary) && self.press_on_gizmo {
            if let (Some((mode, t)), Some((_, g)), Some(handle), Some(at)) =
                (target, gizmo, pick(press_origin), press_origin)
            {
                if let Some(drag) = gizmo::Drag::begin(mode, handle, g, t.trs, t.parent, t.pivot, &proj, at) {
                    self.gestures += 1;
                    self.gizmo_drag = Some(GizmoDrag {
                        object: t.object,
                        edit: t.edit,
                        gesture: format!("gizmo#{}", self.gestures),
                        drag,
                    });
                }
            }
        }
        let Some(active) = &self.gizmo_drag else {
            if released {
                self.press_on_gizmo = false;
            }
            return self.press_on_gizmo && response.dragged();
        };
        self.gizmo_hover = Some(active.drag.handle);
        if let Some(pointer) = response.interact_pointer_pos().or(response.hover_pos()) {
            let snap = ctrl.then_some(self.grid.step as f64);
            let new = active.drag.update(&proj, pointer, snap);
            let (name, gesture, edit) = (active.object.clone(), active.gesture.clone(), active.edit.clone());
            let (mode, start) = (active.drag.mode, active.drag.start());
            self.file.edit_gesture(&gesture, |d| edit.write(d, &name, mode, start, new));
        }
        if response.drag_stopped() || released || !ui.input(|i| i.pointer.primary_down()) {
            self.gizmo_drag = None;
            self.press_on_gizmo = false;
        }
        true
    }

    /// Los huesos de la pose, por encima de todo: rombos de la cabeza a la cola.
    fn paint_bones(&self, ui: &Ui, rect: egui::Rect, radius: f32) {
        if self.bone_lines.is_empty() || !self.show_bones {
            return;
        }
        let proj = Projector::new(&self.camera, rect, radius);
        let painter = ui.painter_at(rect);
        let is_active = |b: &modeleasy_geom::anim::BoneLine| {
            self.selected.as_deref() == Some(b.object.as_str()) && self.selected_bone.as_deref() == Some(b.bone.as_str())
        };
        // El hueso seleccionado, el último (por encima de los demás).
        let order = self.bone_lines.iter().filter(|b| !is_active(b)).chain(self.bone_lines.iter().filter(|b| is_active(b)));
        for b in order {
            let (Some(h), Some(t)) = (proj.to_screen(b.head), proj.to_screen(b.tail)) else { continue };
            let d = t - h;
            let len = d.length();
            let w = (len * 0.12).clamp(2.0, 9.0);
            let dir = if len > 1e-3 { d / len } else { egui::vec2(1.0, 0.0) };
            let base = h + d * 0.2;
            let side = egui::vec2(-dir.y, dir.x) * w;
            let selected = self.selected.as_deref() == Some(b.object.as_str());
            let active = is_active(b);
            let color = match (b.deform, selected) {
                _ if active => Color32::from_rgb(255, 250, 225),
                (true, true) => Color32::from_rgb(255, 210, 60),
                (true, false) => Color32::from_rgb(230, 170, 30),
                (false, _) => Color32::from_rgb(40, 190, 255),
            };
            let shape = vec![h, base + side, t, base - side];
            painter.add(egui::Shape::convex_polygon(
                shape.clone(),
                color.gamma_multiply(if active { 0.5 } else { 0.25 }),
                egui::Stroke::new(if active { 2.5 } else { 1.5 }, color),
            ));
            painter.circle(h, (w * 0.5).max(2.5), color, egui::Stroke::new(1.0, Color32::from_black_alpha(160)));
        }
    }

    fn toggle_play(&mut self, duration: f64, looping: bool) {
        self.playing = !self.playing;
        self.last_tick = None;
        // Al final de una que no se repite, vuelve a empezar.
        if self.playing && !looping && self.anim_time >= duration {
            self.anim_time = 0.0;
        }
    }

    /// Avanza la reproducción con el tiempo real que pasó desde el fotograma anterior.
    fn tick_animation(&mut self, ctx: &egui::Context) {
        if !self.playing {
            self.last_tick = None;
            return;
        }
        let Some((d, looping)) = self
            .anim
            .as_deref()
            .and_then(|a| self.file.doc.as_ref()?.animation(a))
            .map(|a| (a.duration(), a.looping))
        else {
            self.playing = false;
            return;
        };
        let now = std::time::Instant::now();
        if let Some(last) = self.last_tick {
            self.anim_time += now.duration_since(last).as_secs_f64();
        }
        self.last_tick = Some(now);
        if looping && d > 0.0 {
            self.anim_time = self.anim_time.rem_euclid(d);
        } else if self.anim_time >= d {
            self.anim_time = d;
            self.playing = false;
        }
        ctx.request_repaint();
    }

    fn paint_gizmo(&self, ui: &Ui, rect: egui::Rect, radius: f32) {
        let (Some(mode), Some(t)) = (self.gizmo_mode, self.gizmo_target()) else {
            return;
        };
        let proj = Projector::new(&self.camera, rect, radius);
        let g = Gizmo::new(mode, t.world, t.pivot, &proj);
        g.paint(mode, &proj, &ui.painter_at(rect), self.gizmo_hover);
    }

    fn overlays(&self, ui: &Ui, rect: egui::Rect) {
        let painter = ui.painter_at(rect);
        let font = egui::FontId::proportional(13.0);
        let view_name = if self.camera.ortho {
            "Ortográfica"
        } else {
            "Perspectiva"
        };
        let mut label = view_name.to_string();
        if let Some(name) = &self.selected {
            label.push_str(&format!(" · {name}"));
        }
        painter.text(
            rect.left_top() + egui::vec2(10.0, 8.0),
            egui::Align2::LEFT_TOP,
            label,
            font.clone(),
            Color32::from_gray(200),
        );

        if self.file.doc.is_none() && self.file.load_error.is_none() {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Abre una escena con «Abrir…» (Ctrl+O)\no arrastra aquí un archivo .json",
                egui::FontId::proportional(18.0),
                Color32::from_gray(170),
            );
        }
        if let Some(e) = self.eval_error.as_ref().or(self.file.load_error.as_ref()) {
            let saved = if self.file.is_dirty() {
                "no se ha guardado; se muestra la última versión válida"
            } else {
                "se muestra la última versión válida"
            };
            let text = format!("{e}\n({saved})");
            let galley = painter.layout(text, font.clone(), ERROR, rect.width() - 40.0);
            let pos = egui::pos2(rect.left() + 10.0, rect.top() + 30.0);
            let bg = egui::Rect::from_min_size(pos, galley.size()).expand(6.0);
            painter.rect_filled(bg, 4.0, Color32::from_black_alpha(200));
            painter.galley(pos, galley, ERROR);
        }

        // Ejes de orientación abajo a la izquierda.
        let center = rect.left_bottom() + egui::vec2(42.0, -42.0);
        let view = self.camera.view();
        let mut axes: Vec<(Vec3, Color32, &str)> = vec![
            (Vec3::X, Color32::from_rgb(230, 70, 70), "X"),
            (Vec3::Y, Color32::from_rgb(110, 200, 80), "Y"),
            (Vec3::Z, Color32::from_rgb(80, 140, 240), "Z"),
        ];
        // Primero los que se alejan, para que los cercanos queden encima.
        axes.sort_by(|a, b| {
            let za = view.transform_vector3(a.0).z;
            let zb = view.transform_vector3(b.0).z;
            za.total_cmp(&zb)
        });
        painter.circle_filled(center, 34.0, Color32::from_black_alpha(70));
        for (axis, color, name) in axes {
            let v = view.transform_vector3(axis);
            let tip = center + egui::vec2(v.x, -v.y) * 26.0;
            painter.line_segment([center, tip], egui::Stroke::new(2.0, color));
            painter.circle_filled(tip, 7.0, color);
            painter.text(
                tip,
                egui::Align2::CENTER_CENTER,
                name,
                egui::FontId::proportional(10.0),
                Color32::BLACK,
            );
        }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

fn fmt_num(x: f64) -> String {
    let s = format!("{x:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

impl ModelEasyApp {
    /// La ventana del render trazado (desde la cámara del visor).
    fn render_window(&mut self, ctx: &egui::Context) {
        let folder = self.file.path.as_deref().map(Document::folder_of);
        let stem = self
            .file
            .path
            .as_deref()
            .and_then(|p| p.file_stem())
            .map_or_else(|| "escena".to_string(), |s| s.to_string_lossy().into_owned());
        let (doc, scene, camera) = (&self.scene_doc, &self.posed, &self.camera);
        let begin = |w: &mut crate::render_window::RenderWindow| {
            if let (Some(d), Some(s)) = (doc, scene) {
                w.start(ctx, d.clone(), s.clone(), camera.to_saved("vista"));
            }
        };
        if self.render.start_pending && doc.is_some() && scene.is_some() && !self.evaluating() && !self.pending_frame {
            self.render.start_pending = false;
            begin(&mut self.render);
        }
        self.render.show(ctx, folder.as_deref(), &stem, begin);
    }
}

impl eframe::App for ModelEasyApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(path) =
            ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()))
        {
            self.open(path);
        }
        match self.open_dialog.poll() {
            Some(Some(path)) => self.open(path),
            Some(None) => self.status = "No se abrió ninguna escena".into(),
            None => {}
        }
        if let Some(msg) = self.file.poll() {
            self.status = msg;
        }
        // Guardar no cambia la escena, así que el aviso no espera a otra entrada.
        if self.file.is_dirty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.tick_animation(&ctx);
        self.sync_scene(frame);
        self.shortcuts(&ctx);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
            "ModelEasy — {}",
            self.file.file_name()
        )));

        egui::Panel::top("toolbar")
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(6))
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ui, |ui| self.status_bar(ui));
        if self.file.doc.is_some() {
            egui::Panel::bottom("timeline")
                .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 4)))
                .show(ui, |ui| self.timeline(ui));
        }
        egui::Panel::left("outliner")
            .resizable(true)
            .default_size(200.0)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(8))
            .show(ui, |ui| self.outliner(ui));
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(320.0)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(8))
            .show(ui, |ui| self.inspector(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.viewport_ui(ui, frame));
        self.run_action();
        self.apply_selection(&ctx);
        self.render_window(&ctx);

        let ready = !self.evaluating() && !self.render.busy() && !self.render.start_pending;
        if let Some(shot) = &mut self.screenshot {
            shot.tick(&ctx, ready);
            ctx.request_repaint();
        } else {
            // Sigue consultando el archivo aunque no haya interacción.
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }

    fn on_exit(&mut self) {
        if let Some(e) = self.file.flush() {
            eprintln!("No se pudo guardar: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluation_poses_the_view_but_keeps_the_rest_scene() {
        let doc = Document::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/personaje.json")).unwrap();
        let mut cache = TriCache::default();
        let job = |pose: Option<(String, f64)>, previous: Option<(Document, EvaluatedScene)>| SceneJob {
            generation: 1,
            revision: 1,
            doc: doc.clone(),
            previous,
            reports: Vec::new(),
            view: crate::geometry::ViewOptions::default(),
            pose,
            bones: true,
        };
        let rest = evaluate_job(job(None, None), &mut cache).outcome.unwrap();
        let posed = evaluate_job(job(Some(("saludar".into(), 0.8)), Some((doc.clone(), rest.scene.clone()))), &mut cache)
            .outcome
            .unwrap();
        // La escena en reposo se reutiliza tal cual; la que se ve tiene el brazo arriba.
        let mesh = |s: &EvaluatedScene| s.get("personaje").unwrap().mesh.clone();
        assert!(Arc::ptr_eq(&mesh(&rest.scene), &mesh(&posed.scene)));
        assert!(!Arc::ptr_eq(&mesh(&posed.scene), &mesh(&posed.posed)));
        let top = |g: &SceneGeometry| g.bbox().unwrap().1.y;
        assert!(top(&posed.geometry) > top(&rest.geometry) + 0.1, "{} {}", top(&posed.geometry), top(&rest.geometry));
        assert_eq!(posed.bones.len(), 14);
        let hand = posed.bones.iter().find(|b| b.bone == "antebrazo.R").unwrap();
        assert!(hand.tail.y > 1.9, "{:?}", hand);
    }
}
