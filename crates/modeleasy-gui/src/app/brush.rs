//! Pincel del visor: esculpir (la malla o una forma clave), pintar máscaras
//! y pesos y retocar la jaula de `bake` arrastrando sobre el objeto seleccionado. Las
//! sesiones y los cálculos son los de `modeleasy_geom::brush`; aquí solo se
//! convierte el ratón en toques y se escribe el resultado en la escena (un
//! paso de deshacer por trazo).

use eframe::egui::{self, Color32, Id, Ui};
use glam::{DMat4, DVec3};
use modeleasy_core::{Document, Op};
use modeleasy_geom::brush::{self as gb, Brush, CageTool, MaskTool, PaintTool, SculptTool};
use modeleasy_geom::EvaluatedScene;

use super::{ModelEasyApp, ERROR};
use crate::geometry::Heat;
use crate::gizmo::Projector;
use crate::widgets::{row, Ed};

/// Qué edita el pincel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Sculpt,
    Mask,
    Weights,
    Cage,
}

/// Herramienta de máscaras (Ctrl invierte añadir).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MaskChoice {
    #[default]
    Add,
    Smooth,
    Erase,
}

/// Herramienta de esculpir (Ctrl invierte hinchar).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SculptChoice {
    #[default]
    Inflate,
    Smooth,
    Grab,
    Erase,
}

pub(crate) struct BrushSettings {
    pub active: bool,
    pub mode: Mode,
    pub sculpt: SculptChoice,
    pub mask_tool: MaskChoice,
    /// Máscara que se pinta (se crea si no existe).
    pub mask: String,
    /// Añadir (Ctrl: quitar) o borrar lo pintado.
    pub paint_erase: bool,
    /// Separar (Ctrl: acercar) o borrar los retoques.
    pub cage_erase: bool,
    /// Radio en metros del mundo.
    pub radius: f64,
    pub strength: f64,
    /// Forma clave que se esculpe (None: la malla).
    pub shape_key: Option<String>,
}

impl Default for BrushSettings {
    fn default() -> Self {
        BrushSettings {
            active: false,
            mode: Mode::Sculpt,
            sculpt: SculptChoice::Inflate,
            mask_tool: MaskChoice::Add,
            mask: String::new(),
            paint_erase: false,
            cage_erase: false,
            radius: 0.1,
            strength: 0.5,
            shape_key: None,
        }
    }
}

enum Session {
    Sculpt(gb::SculptSession),
    Mask(gb::MaskSession),
    Paint(gb::PaintSession, usize),
    Cage(gb::CageSession),
}

/// Un trazo en curso.
pub(crate) struct Stroke {
    object: String,
    shape_key: Option<String>,
    mask: String,
    gesture: String,
    session: Session,
    world: DMat4,
    /// Último toque (en el objeto), para espaciarlos.
    last: Option<DVec3>,
    /// Arrastrar: punto de partida en el objeto y en el mundo.
    grab: Option<(DVec3, DVec3)>,
}

/// Escala media de una matriz (para pasar el radio al espacio del objeto).
fn mean_scale(m: &DMat4) -> f64 {
    m.determinant().abs().cbrt().max(1e-12)
}

impl ModelEasyApp {
    /// El pincel pinta ahora en el visor (y sobre qué objeto).
    pub(super) fn brush_target(&self) -> Option<&str> {
        self.brush.active.then_some(())?;
        self.selected.as_deref()
    }

    /// El mapa de calor del visor: el hueso o la máscara que pinta el pincel
    /// o, sin él, la máscara elegida en la vista.
    pub(super) fn heat_view(&self) -> Option<(usize, Heat)> {
        let doc = self.file.doc.as_ref()?;
        if let Some(name) = self.brush_target() {
            let i = doc.object_index(name)?;
            return match self.brush.mode {
                Mode::Weights => {
                    let sk = doc.skeleton_of(i)?;
                    Some((i, Heat::Bone(sk.bone_index(self.selected_bone.as_deref()?)?)))
                }
                Mode::Mask if !self.brush.mask.trim().is_empty() => Some((i, Heat::Mask(self.brush.mask.clone()))),
                _ => None,
            };
        }
        // La de la vista, solo en el objeto elegido si la tiene.
        let mask = self.mask_view.clone()?;
        let name = self.selected.as_deref()?;
        self.scene.as_ref()?.get(name)?.mesh.find_mask(&mask)?;
        Some((doc.object_index(name)?, Heat::Mask(mask)))
    }

    /// Sección del inspector: modo, herramienta, radio y fuerza.
    pub(super) fn brush_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize) {
        let name = doc.objects[index].name.clone();
        let source = doc.objects[index].instance_of.as_deref().and_then(|s| doc.object_index(s)).unwrap_or(index);
        let id = Id::unique(("pincel", &name));
        let report = self.scene.as_ref().and_then(|s| modeleasy_geom::report::edits_report(doc, s, &name));
        let size = self
            .scene
            .as_ref()
            .and_then(|s| s.get(&name))
            .and_then(|o| o.mesh.bbox().map(|(lo, hi)| (hi - lo).length() * mean_scale(&o.world)))
            .unwrap_or(1.0)
            .max(0.01);
        ui.add_space(6.0);
        let title = if self.brush.active { "Pincel (activo)" } else { "Pincel" };
        egui::CollapsingHeader::new(title).id_salt(id).default_open(self.brush.active).show(ui, |ui| {
            let before = (self.brush.active, self.brush.mode);
            ui.checkbox(&mut self.brush.active, "Pintar en el visor")
                .on_hover_text("Arrastra sobre el objeto. Alt + arrastrar gira la cámara; Ctrl invierte la herramienta");
            let o = &doc.objects[source];
            let has_skeleton = o.skeleton.is_some();
            let cage_ok = o.bake.as_ref().is_some_and(|b| !b.from.is_empty() && b.cage_object().is_none());
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.brush.mode, Mode::Sculpt, "Esculpir");
                ui.selectable_value(&mut self.brush.mode, Mode::Mask, "Máscara");
                ui.add_enabled_ui(has_skeleton, |ui| ui.selectable_value(&mut self.brush.mode, Mode::Weights, "Pesos"))
                    .response
                    .on_disabled_hover_text("Necesita un esqueleto");
                ui.add_enabled_ui(cage_ok, |ui| ui.selectable_value(&mut self.brush.mode, Mode::Cage, "Jaula"))
                    .response
                    .on_disabled_hover_text("Necesita bake con from (y una jaula que no sea un objeto)");
            });
            if (self.brush.mode == Mode::Weights && !has_skeleton) || (self.brush.mode == Mode::Cage && !cage_ok) {
                self.brush.mode = Mode::Sculpt;
            }
            match self.brush.mode {
                Mode::Sculpt => {
                    let keys: Vec<String> = o.shape_keys.iter().map(|k| k.name.clone()).collect();
                    if self.brush.shape_key.as_ref().is_some_and(|k| !keys.contains(k)) {
                        self.brush.shape_key = None;
                    }
                    row(ui, "Sobre", "La malla (una op sculpt al final de las ops) o una forma clave", |ui| {
                        let text = self.brush.shape_key.clone().unwrap_or_else(|| "la malla".into());
                        egui::ComboBox::from_id_salt(id.with("forma")).selected_text(text).show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.brush.shape_key, None, "la malla");
                            for k in &keys {
                                ui.selectable_value(&mut self.brush.shape_key, Some(k.clone()), format!("forma {k}"));
                            }
                        });
                    });
                    if let Some(k) = &self.brush.shape_key {
                        if o.shape_key(k).is_some_and(|k| k.weight != 1.0) {
                            ui.weak("Pon su peso a 1 para ver entera la forma mientras la esculpes");
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.brush.sculpt, SculptChoice::Inflate, "Hinchar")
                            .on_hover_text("Ctrl: hundir");
                        ui.selectable_value(&mut self.brush.sculpt, SculptChoice::Smooth, "Suavizar");
                        ui.selectable_value(&mut self.brush.sculpt, SculptChoice::Grab, "Arrastrar");
                        ui.selectable_value(&mut self.brush.sculpt, SculptChoice::Erase, "Borrar");
                    });
                }
                Mode::Mask => {
                    let masks = self.scene.as_ref().and_then(|s| s.get(&name)).map_or_else(Vec::new, |o| o.mesh.mask_names.clone());
                    if self.brush.mask.trim().is_empty() {
                        self.brush.mask = masks.first().cloned().unwrap_or_else(|| "pintada".into());
                    }
                    row(ui, "Máscara", "La que se pinta (op mask con paint al final de las ops); un nombre nuevo la crea", |ui| {
                        let before = self.brush.mask.clone();
                        ui.add(egui::TextEdit::singleline(&mut self.brush.mask).desired_width(90.0));
                        if !masks.is_empty() {
                            egui::ComboBox::from_id_salt(id.with("mascara")).selected_text("").width(24.0).show_ui(ui, |ui| {
                                for m in &masks {
                                    ui.selectable_value(&mut self.brush.mask, m.clone(), m);
                                }
                            });
                        }
                        if before != self.brush.mask {
                            self.lines_dirty = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.brush.mask_tool, MaskChoice::Add, "Añadir").on_hover_text("Ctrl: quitar");
                        ui.selectable_value(&mut self.brush.mask_tool, MaskChoice::Smooth, "Suavizar");
                        ui.selectable_value(&mut self.brush.mask_tool, MaskChoice::Erase, "Borrar")
                            .on_hover_text("Vuelve a lo que había sin pintar");
                    });
                    ui.weak("Azul 0 · verde · amarillo · rojo 1");
                }
                Mode::Weights => {
                    let bones: Vec<String> =
                        o.skeleton.iter().flat_map(|sk| sk.bones.iter().filter(|b| b.deform).map(|b| b.name.clone())).collect();
                    row(ui, "Hueso", "El hueso que se pinta (también se elige en el visor)", |ui| {
                        let text = self.selected_bone.clone().unwrap_or_else(|| "elige uno".into());
                        egui::ComboBox::from_id_salt(id.with("hueso")).selected_text(text).show_ui(ui, |ui| {
                            for b in &bones {
                                if ui.selectable_label(self.selected_bone.as_ref() == Some(b), b).clicked() {
                                    self.select_bone(name.clone(), Some(b.clone()));
                                }
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.brush.paint_erase, false, "Añadir").on_hover_text("Ctrl: quitar");
                        ui.selectable_value(&mut self.brush.paint_erase, true, "Borrar")
                            .on_hover_text("Vuelve a los pesos calculados");
                    });
                    ui.weak("Azul 0 · verde · amarillo · rojo 1");
                }
                Mode::Cage => {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.brush.cage_erase, false, "Separar").on_hover_text("Ctrl: acercar");
                        ui.selectable_value(&mut self.brush.cage_erase, true, "Borrar")
                            .on_hover_text("Vuelve a la distancia de bake");
                    });
                    ui.weak("La jaula se dibuja en amarillo");
                }
            }
            row(ui, "Radio", "Metros", |ui| {
                ui.add(egui::Slider::new(&mut self.brush.radius, (size * 0.002)..=size * 0.5).logarithmic(true).suffix(" m"))
            });
            row(ui, "Fuerza", "De cada toque", |ui| ui.add(egui::Slider::new(&mut self.brush.strength, 0.02..=1.0)));
            // Quitar lo pintado del modo elegido (un paso de deshacer).
            let o = &mut doc.objects[source];
            let clear = match self.brush.mode {
                Mode::Sculpt => match &self.brush.shape_key {
                    Some(k) => o.shape_keys.iter().any(|x| x.name == *k && x.sculpt.is_some()),
                    None => matches!(o.ops.last(), Some(Op::Sculpt { .. })),
                },
                Mode::Mask => gb::painted_mask_op(&o.ops, &self.brush.mask).is_some(),
                Mode::Weights => o.skeleton.as_ref().is_some_and(|sk| sk.paint.is_some()),
                Mode::Cage => o.bake.as_ref().is_some_and(|b| b.cage_offsets.is_some()),
            };
            if clear && ui.button("Quitar lo pintado").on_hover_text("De este modo; Ctrl+Z lo recupera").clicked() {
                match self.brush.mode {
                    Mode::Sculpt => match &self.brush.shape_key {
                        Some(k) => o.shape_keys.iter_mut().filter(|x| x.name == *k).for_each(|x| x.sculpt = None),
                        None => {
                            o.ops.pop();
                        }
                    },
                    Mode::Mask => {
                        if let Some(k) = gb::painted_mask_op(&o.ops, &self.brush.mask) {
                            o.ops.remove(k);
                        }
                    }
                    Mode::Weights => o.skeleton.iter_mut().for_each(|sk| sk.paint = None),
                    Mode::Cage => o.bake.iter_mut().for_each(|b| b.cage_offsets = None),
                }
                ed.discrete();
            }
            if let Some(r) = &report {
                if r.contains('!') {
                    ui.colored_label(ERROR, r);
                } else {
                    ui.weak(r);
                }
            }
            if before != (self.brush.active, self.brush.mode) {
                self.lines_dirty = true;
            }
        });
    }

    /// Toques del pincel con el ratón. Devuelve si se queda con el arrastre
    /// (la cámara no gira).
    pub(super) fn brush_input(&mut self, ui: &Ui, response: &egui::Response, rect: egui::Rect, radius: f32) -> bool {
        self.brush_hover = None;
        let Some(name) = self.brush_target().map(str::to_string) else {
            self.brush_stroke = None;
            return false;
        };
        let (pressed, down, alt, ctrl, pointer) = ui.input(|i| {
            (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.alt, i.modifiers.command, i.pointer.hover_pos())
        });
        let camera = self.camera.clone();
        let proj = Projector::new(&camera, rect, radius);
        let hit = pointer.filter(|p| rect.contains(*p) && response.hovered() || self.brush_stroke.is_some()).and_then(|p| {
            let (o, d) = proj.ray(p);
            let (t, n) = self.geometry.pick_on(&name, o.as_vec3(), d.as_vec3())?;
            Some((o + d * t as f64, n))
        });
        if let Some((p, n)) = hit {
            self.brush_hover = Some((p, n));
        }
        if self.brush_stroke.is_none() {
            if !pressed || alt || hit.is_none() {
                return false;
            }
            if self.anim.is_some() {
                self.status = "El pincel trabaja en reposo: elige «reposo» en la línea de tiempo".into();
                return false;
            }
            match self.start_stroke(&name) {
                Ok(s) => self.brush_stroke = Some(s),
                Err(e) => {
                    self.status = e;
                    return false;
                }
            }
        }
        if !down {
            self.brush_stroke = None;
            return true;
        }
        let Some(pointer) = pointer else { return true };
        self.dab(&proj, pointer, hit.map(|h| h.0), ctrl);
        true
    }

    fn start_stroke(&mut self, name: &str) -> Result<Stroke, String> {
        let doc = self.file.doc.as_ref().ok_or("sin escena")?;
        let scene: &EvaluatedScene = self.scene.as_ref().ok_or("la escena aún no está evaluada")?;
        let world = scene.get(name).ok_or("el objeto no está evaluado")?.world;
        let key = (self.brush.mode == Mode::Sculpt).then(|| self.brush.shape_key.clone()).flatten();
        let mut session = match self.brush.mode {
            Mode::Sculpt => {
                let (input, current) = gb::sculpt_start(doc, name, key.as_deref())?;
                Session::Sculpt(gb::SculptSession::new(input, current.as_ref()))
            }
            Mode::Weights => {
                let s = gb::paint_start(doc, scene, name)?;
                let bone = self.selected_bone.as_deref().ok_or("Elige el hueso que se pinta")?;
                let b = s.bones.iter().position(|x| x == bone).ok_or_else(|| format!("'{bone}' no deforma"))?;
                Session::Paint(s, b)
            }
            Mode::Cage => Session::Cage(gb::cage_start(doc, scene, name)?),
            Mode::Mask => Session::Mask(gb::mask_start(doc, name, self.brush.mask.trim())?),
        };
        if let Session::Sculpt(s) = &mut session {
            s.begin_grab();
        }
        self.gestures += 1;
        Ok(Stroke {
            object: name.to_string(),
            shape_key: key,
            mask: self.brush.mask.trim().to_string(),
            gesture: format!("pincel#{}", self.gestures),
            session,
            world,
            last: None,
            grab: None,
        })
    }

    /// Un paso del trazo con el ratón en `pointer` (y `hit`, el punto del objeto bajo él).
    fn dab(&mut self, proj: &Projector, pointer: egui::Pos2, hit: Option<DVec3>, ctrl: bool) {
        let settings = &self.brush;
        let Some(stroke) = &mut self.brush_stroke else { return };
        let inv = stroke.world.inverse();
        let r = settings.radius / mean_scale(&stroke.world);
        let grab = settings.mode == Mode::Sculpt && settings.sculpt == SculptChoice::Grab;
        if grab {
            // Arrastrar: lo de debajo del primer punto sigue al ratón en el plano de la vista.
            let (start, start_world) = match stroke.grab {
                Some(g) => g,
                None => {
                    let Some(h) = hit else { return };
                    stroke.grab = Some((inv.transform_point3(h), h));
                    (inv.transform_point3(h), h)
                }
            };
            let (o, d) = proj.ray(pointer);
            let n = (proj.ray(proj.to_screen(start_world).unwrap_or(pointer)).1).normalize_or_zero();
            let denom = d.dot(n);
            if denom.abs() < 1e-9 {
                return;
            }
            let at = o + d * ((start_world - o).dot(n) / denom);
            let delta = inv.transform_vector3(at - start_world);
            if let Session::Sculpt(s) = &mut stroke.session {
                s.grab(&Brush { center: start, radius: r, strength: settings.strength }, delta);
            }
        } else {
            let Some(h) = hit else { return };
            let local = inv.transform_point3(h);
            if stroke.last.is_some_and(|l| (l - local).length() < r * 0.25) {
                return;
            }
            stroke.last = Some(local);
            let b = Brush { center: local, radius: r, strength: settings.strength };
            match &mut stroke.session {
                Session::Sculpt(s) => s.stroke(
                    &b,
                    match settings.sculpt {
                        SculptChoice::Inflate if ctrl => SculptTool::Deflate,
                        SculptChoice::Inflate | SculptChoice::Grab => SculptTool::Inflate,
                        SculptChoice::Smooth => SculptTool::Smooth,
                        SculptChoice::Erase => SculptTool::Erase,
                    },
                ),
                Session::Mask(s) => s.stroke(
                    &b,
                    match (settings.mask_tool, ctrl) {
                        (MaskChoice::Add, true) => MaskTool::Subtract,
                        (MaskChoice::Add, false) => MaskTool::Add,
                        (MaskChoice::Smooth, _) => MaskTool::Smooth,
                        (MaskChoice::Erase, _) => MaskTool::Erase,
                    },
                ),
                Session::Paint(s, bone) => {
                    let tool = match (settings.paint_erase, ctrl) {
                        (true, _) => PaintTool::Erase,
                        (false, true) => PaintTool::Subtract,
                        (false, false) => PaintTool::Add,
                    };
                    s.stroke(&b, *bone, tool)
                }
                Session::Cage(s) => s.stroke(
                    &b,
                    match (settings.cage_erase, ctrl) {
                        (true, _) => CageTool::Erase,
                        (false, true) => CageTool::Pull,
                        (false, false) => CageTool::Push,
                    },
                ),
            }
        }
        let (object, key, gesture) = (stroke.object.clone(), stroke.shape_key.clone(), stroke.gesture.clone());
        let result = match &stroke.session {
            Session::Sculpt(s) => {
                let r = s.result();
                self.file.edit_gesture(&gesture, |d| {
                    let _ = gb::sculpt_store(d, &object, key.as_deref(), r);
                });
                return;
            }
            Session::Mask(s) => {
                let (r, mask) = (s.result(), stroke.mask.clone());
                self.file.edit_gesture(&gesture, |d| {
                    let _ = gb::mask_store(d, &object, &mask, r);
                });
                return;
            }
            Session::Paint(s, _) => Err(s.result()),
            Session::Cage(s) => Ok(s.result()),
        };
        self.file.edit_gesture(&gesture, |d| {
            let _ = match result {
                Err(p) => gb::paint_store(d, &object, p),
                Ok(c) => gb::cage_store(d, &object, c),
            };
        });
    }

    /// El círculo del pincel bajo el ratón.
    pub(super) fn paint_brush(&self, ui: &Ui, rect: egui::Rect, radius: f32) {
        let Some((p, n)) = self.brush_hover else { return };
        let proj = Projector::new(&self.camera, rect, radius);
        let painter = ui.painter_at(rect);
        // Un anillo sobre la superficie, en el plano de su normal.
        let n = n.as_dvec3().normalize_or_zero();
        let u = n.any_orthonormal_vector();
        let v = n.cross(u);
        let pts: Vec<egui::Pos2> = (0..=48)
            .filter_map(|k| {
                let a = k as f64 / 48.0 * std::f64::consts::TAU;
                proj.to_screen(p + (u * a.cos() + v * a.sin()) * self.brush.radius)
            })
            .collect();
        let color = if self.brush_stroke.is_some() { Color32::from_rgb(255, 170, 60) } else { Color32::from_gray(230) };
        painter.add(egui::Shape::line(pts, egui::Stroke::new(1.5, color)));
        if let Some(c) = proj.to_screen(p) {
            painter.circle_filled(c, 2.0, color);
        }
    }

    /// Aristas de la jaula de `bake` del objeto seleccionado (pincel de la jaula).
    pub(super) fn cage_lines(&self, out: &mut Vec<crate::viewport::LineVertex>) {
        let Some(name) = self.brush_target().filter(|_| self.brush.mode == Mode::Cage) else { return };
        let (Some(doc), Some(scene)) = (self.file.doc.as_ref(), self.scene.as_ref()) else { return };
        let Some(i) = doc.object_index(name) else { return };
        let Some(cage) = modeleasy_geom::bake::cage_preview(doc, scene, i) else { return };
        let Some(o) = scene.get(name) else { return };
        let mut seen = std::collections::HashSet::new();
        for f in &o.mesh.faces {
            for (a, b) in f.edges() {
                if seen.insert(modeleasy_geom::mesh::edge_key(a, b)) {
                    for v in [a, b] {
                        out.push(crate::viewport::LineVertex {
                            pos: cage[v as usize].as_vec3().to_array(),
                            color: [0.9, 0.75, 0.1, 0.8],
                            fade: 0.0,
                        });
                    }
                }
            }
        }
    }
}
