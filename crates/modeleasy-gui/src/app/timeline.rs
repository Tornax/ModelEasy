//! Línea de tiempo y edición de claves: elegir, crear y renombrar
//! animaciones, ver las claves como rombos (arrastrarlos las mueve), insertar
//! y borrar claves, y el gizmo sobre la pose (objetos con pista y huesos).

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Ui};
use glam::{DMat4, DQuat, DVec3};
use modeleasy_core::{Animation, Channel, Constraint, Document, Interp, RotationMode, Track};
use modeleasy_geom::anim;

use super::ModelEasyApp;
use crate::gizmo::{self, Mode, Projector, Trs};

const ROW_H: f32 = 18.0;
const RULER_H: f32 = 16.0;
const LABEL_W: f32 = 150.0;
const MAX_ROWS: usize = 6;
/// Paso de la línea de tiempo (con Mayús, el fino).
const SNAP: f64 = 0.05;
const FINE_SNAP: f64 = 0.01;
/// Una clave a menos de esto del cursor es «la de ahora» (se cambia en vez de
/// poner otra al lado).
const NEAR_KEY: f64 = 0.025;
const KEY_COLOR: Color32 = Color32::from_rgb(200, 200, 205);
const KEY_NOW: Color32 = Color32::from_rgb(255, 205, 60);
const PLAYHEAD: Color32 = Color32::from_rgb(90, 170, 255);

/// Qué escribe el gizmo al arrastrar.
#[derive(Clone, Debug, PartialEq)]
pub enum GizmoEdit {
    /// La transformación del objeto (en reposo).
    Rest,
    /// Claves del objeto en la animación, en el instante `time`.
    ObjectKeys { anim: String, time: f64 },
    /// Claves de un hueso; `frame` son los ejes de sus claves (la posición
    /// de la clave es `frame · trs.position`).
    BoneKeys { anim: String, time: f64, bone: String, frame: DQuat },
}

impl GizmoEdit {
    /// Escribe la transformación `new` del arrastre (que empezó en `start`):
    /// en reposo, los tres campos; con claves, la del canal del gizmo y la
    /// posición si cambió (girar o escalar un objeto alrededor de su pivote).
    pub fn write(&self, d: &mut Document, object: &str, mode: Mode, start: Trs, new: Trs) {
        let (anim, time, bone, frame) = match self {
            GizmoEdit::Rest => {
                if let Some(o) = d.objects.iter_mut().find(|o| o.name == object) {
                    o.position = new.position;
                    o.rotation = new.rotation;
                    o.scale = new.scale;
                }
                return;
            }
            GizmoEdit::ObjectKeys { anim, time } => (anim, *time, None, DQuat::IDENTITY),
            GizmoEdit::BoneKeys { anim, time, bone, frame } => (anim, *time, Some(bone.as_str()), *frame),
        };
        let Some(a) = d.animations.iter_mut().find(|a| a.name == *anim) else { return };
        let track = a.track_mut(object, bone);
        let position = (frame * DVec3::from(new.position)).to_array().map(gizmo::tidy);
        match mode {
            Mode::Move => track.set_key(Channel::Position, time, position),
            Mode::Rotate => track.set_key(Channel::Rotation, time, new.rotation),
            Mode::Scale => track.set_key(Channel::Scale, time, new.scale),
        }
        if mode != Mode::Move && new.position != start.position {
            track.set_key(Channel::Position, time, position);
        }
    }
}

/// Lo que mueve el gizmo: objeto, qué escribe, transformación de partida,
/// matrices del mundo y del padre, y pivote (en el espacio de la malla).
pub struct GizmoTarget {
    pub object: String,
    pub edit: GizmoEdit,
    pub trs: Trs,
    pub world: DMat4,
    pub parent: DMat4,
    pub pivot: DVec3,
}

/// Una clave (o, sin `time`, una pista) de la línea de tiempo.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyRef {
    pub object: String,
    pub bone: Option<String>,
    pub time: Option<f64>,
}

/// Arrastre de un rombo: la pista, dónde estaba y dónde está ahora, la x del
/// puntero al empezar y el gesto de deshacer.
pub struct KeyDrag {
    object: String,
    bone: Option<String>,
    origin: f64,
    time: f64,
    start_x: f32,
    gesture: String,
}

/// Una fila de la línea de tiempo: un objeto o uno de sus huesos.
/// Nombre de la fila de una pista: «robot» o «robot · clip andar».
fn track_label(t: &Track) -> String {
    match &t.clip {
        Some(c) => format!("{} · clip {c}", t.target()),
        None => t.target(),
    }
}

struct Row {
    object: String,
    bone: Option<String>,
    label: String,
    times: Vec<f64>,
    has_track: bool,
}

/// Instante de una clave al editar en `t`: el de la clave que ya hay cerca o
/// `t` redondeado a centésimas.
pub fn key_time(track: Option<&Track>, t: f64) -> f64 {
    let near = track.and_then(|tr| {
        tr.key_times().into_iter().filter(|k| (k - t).abs() < NEAR_KEY).min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
    });
    near.unwrap_or_else(|| (t.max(0.0) * 100.0).round() / 100.0)
}

/// Segundos que abarca la línea de tiempo: la animación y un margen para
/// poner claves después de la última.
fn view_end(duration: f64) -> f64 {
    ((duration.max(1.0) + 0.5) * 2.0).ceil() / 2.0
}

fn snap(t: f64, fine: bool) -> f64 {
    let step = if fine { FINE_SNAP } else { SNAP };
    ((t / step).round() * step * 100.0).round() / 100.0
}

/// Paso entre las marcas de la regla para que queden a `min_px` o más.
fn tick_step(end: f64, width: f32, min_px: f32) -> f64 {
    [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0]
        .into_iter()
        .find(|s| (s / end) as f32 * width >= min_px)
        .unwrap_or(60.0)
}

fn diamond(painter: &egui::Painter, c: Pos2, r: f32, fill: Color32) {
    let pts = vec![c + egui::vec2(0.0, -r), c + egui::vec2(r, 0.0), c + egui::vec2(0.0, r), c + egui::vec2(-r, 0.0)];
    painter.add(egui::Shape::convex_polygon(pts, fill, Stroke::new(1.0, Color32::from_black_alpha(180))));
}

/// Nombre libre para una animación nueva: «accion», «accion2»…
fn free_name(doc: &Document, base: &str) -> String {
    let mut name = base.to_string();
    let mut n = 2;
    while doc.animation(&name).is_some() {
        name = format!("{base}{n}");
        n += 1;
    }
    name
}

impl ModelEasyApp {
    fn current_animation(&self) -> Option<&Animation> {
        self.anim.as_deref().and_then(|a| self.file.doc.as_ref()?.animation(a))
    }

    /// Cambia la animación que se ve (al principio y parada).
    fn choose_animation(&mut self, name: Option<String>) {
        self.anim_rename = name.clone().unwrap_or_default();
        self.anim = name;
        self.anim_time = 0.0;
        self.playing = false;
        self.last_tick = None;
        self.key_drag = None;
        self.key_menu = None;
    }

    /// El hueso seleccionado, si existe en el esqueleto del objeto seleccionado.
    fn valid_bone(&self) -> Option<String> {
        let doc = self.file.doc.as_ref()?;
        let index = doc.object_index(self.selected.as_deref()?)?;
        let bone = self.selected_bone.as_deref()?;
        doc.skeleton_of(index)?.bone(bone).map(|b| b.name.clone())
    }

    /// Lo que mueve el gizmo. Sin animación, el objeto en reposo; en una
    /// animación, las claves del objeto si tiene pista (si no, su reposo) o
    /// las del hueso seleccionado. En un hueso de una cadena IK activa, las de
    /// su objetivo; en uno que gira del todo otra restricción, nada.
    pub(super) fn gizmo_target(&self) -> Option<GizmoTarget> {
        let doc = self.file.doc.as_ref()?;
        let name = self.selected.as_deref()?;
        let index = doc.object_index(name)?;
        let o = &doc.objects[index];
        let anim = self.current_animation();
        let t = anim.map_or(0.0, |a| a.local_time(self.anim_time));
        if let Some(selected) = self.valid_bone() {
            let a = anim?;
            let sk = doc.skeleton_of(index)?;
            let bone = match driver(sk, a, name, &selected, t) {
                Some(Driver::Ik(target)) => target,
                Some(Driver::Other(_)) => return None,
                None => selected,
            };
            let b = sk.bone_index(&bone)?;
            let pose = anim::ScenePose::new(doc, Some(a), t);
            let globals = pose.globals[index].as_ref()?;
            let up = sk.parents()[b];
            let head = DVec3::from(sk.bones[b].head);
            let rest = up.map_or(head, |p| head - DVec3::from(sk.bones[p].head));
            let frame = sk.bones[b].key_frame();
            let world = pose.worlds[index];
            let parent = world
                * up.map_or(DMat4::IDENTITY, |p| globals[p])
                * DMat4::from_translation(rest)
                * DMat4::from_quat(frame);
            let sample = |c: Channel| a.sample(name, Some(&bone), c, t).unwrap_or(c.rest());
            let trs = Trs {
                position: (frame.inverse() * DVec3::from(sample(Channel::Position))).to_array().map(gizmo::tidy),
                rotation: sample(Channel::Rotation),
                scale: sample(Channel::Scale),
            };
            let time = key_time(a.track(name, Some(&bone)), self.anim_time);
            return Some(GizmoTarget {
                object: name.to_string(),
                edit: GizmoEdit::BoneKeys { anim: a.name.clone(), time, bone, frame },
                trs,
                world: parent * modeleasy_core::trs_matrix(trs.position, trs.rotation, trs.scale),
                parent,
                pivot: DVec3::ZERO,
            });
        }
        let rest = Trs { position: o.position, rotation: o.rotation, scale: o.scale };
        let (parent, trs, edit) = match anim {
            Some(a) => {
                let parent = anim::posed_parents(doc, Some(a), t)[index];
                match a.track(name, None) {
                    Some(track) => {
                        let [position, rotation, scale] = anim::object_trs(doc, index, Some(a), t);
                        let time = key_time(Some(track), self.anim_time);
                        (parent, Trs { position, rotation, scale }, GizmoEdit::ObjectKeys { anim: a.name.clone(), time })
                    }
                    None => (parent, rest, GizmoEdit::Rest),
                }
            }
            None => (doc.parent_matrix(name), rest, GizmoEdit::Rest),
        };
        let evaluated = self.scene.as_ref().and_then(|s| s.get(name));
        let pivot = match evaluated.and_then(|e| Some((e, doc.objects.get(e.mesh_source)?.pivot?))) {
            Some((e, p)) => modeleasy_geom::engine::pivot_point(&e.mesh, &p),
            None => evaluated.and_then(|e| e.mesh.bbox()).map_or(DVec3::ZERO, |(lo, hi)| (lo + hi) * 0.5),
        };
        let world = parent * modeleasy_core::trs_matrix(trs.position, trs.rotation, trs.scale);
        Some(GizmoTarget { object: name.to_string(), edit, trs, world, parent, pivot })
    }

    /// Hueso dibujado bajo el puntero (a pocos píxeles de su eje), si los hay.
    pub(super) fn pick_bone(&self, rect: Rect, radius: f32, pos: Pos2) -> Option<(String, String)> {
        if !self.show_bones {
            return None;
        }
        let proj = Projector::new(&self.camera, rect, radius);
        self.bone_lines
            .iter()
            .filter_map(|b| {
                let d = gizmo::segment_distance(pos, proj.to_screen(b.head)?, proj.to_screen(b.tail)?);
                (d < 7.0).then_some((d, b))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, b)| (b.object.clone(), b.bone.clone()))
    }

    /// Clave (tecla I) del objeto o hueso seleccionado en el instante del
    /// cursor, con los valores que tiene ahí. Lleva los canales que ya tienen
    /// claves o se apartan del reposo; si no hay ninguno, la posición, el giro
    /// y la escala de un objeto o el giro de un hueso.
    pub(super) fn insert_key(&mut self) {
        let Some(doc) = &self.file.doc else { return };
        let Some(a) = self.current_animation() else {
            self.status = "Para poner claves, elige una animación o crea una (+ en la línea de tiempo)".into();
            return;
        };
        let Some((object, index)) = self.selected.clone().and_then(|n| Some((n.clone(), doc.object_index(&n)?))) else {
            self.status = "Selecciona un objeto o un hueso para ponerle una clave".into();
            return;
        };
        let bone = self.valid_bone();
        let t = a.local_time(self.anim_time);
        let track = a.track(&object, bone.as_deref());
        let (values, rest) = match &bone {
            Some(b) => (Channel::ALL.map(|c| a.sample(&object, Some(b), c, t).unwrap_or(c.rest())), Channel::ALL.map(Channel::rest)),
            None => {
                let o = &doc.objects[index];
                (anim::object_trs(doc, index, Some(a), t), [o.position, o.rotation, o.scale])
            }
        };
        let differs = |x: [f64; 3], y: [f64; 3]| (0..3).any(|k| (x[k] - y[k]).abs() > 1e-9);
        let mut channels: Vec<usize> = (0..3)
            .filter(|&k| track.is_some_and(|tr| !tr.keys(Channel::ALL[k]).is_empty()) || differs(values[k], rest[k]))
            .collect();
        if channels.is_empty() {
            channels = if bone.is_some() { vec![1] } else { vec![0, 1, 2] };
        }
        let shapes: Vec<(String, f64)> = track
            .map(|tr| tr.shapes.keys().filter_map(|s| Some((s.clone(), a.shape_weight(&object, s, t)?))).collect())
            .unwrap_or_default();
        let weights: Vec<(String, f64)> = track
            .map(|tr| tr.constraints.keys().filter_map(|c| Some((c.clone(), a.constraint_weight(&object, c, t)?))).collect())
            .unwrap_or_default();
        let time = key_time(track, self.anim_time);
        let name = a.name.clone();
        let what: Vec<&str> = channels.iter().map(|&k| Channel::ALL[k].name()).collect();
        self.status = format!(
            "Clave en {time:.2} s de {}: {}",
            KeyRef { object: object.clone(), bone: bone.clone(), time: None }.label(),
            what.join(", ")
        );
        self.file.apply(|d| {
            let Some(a) = d.animations.iter_mut().find(|a| a.name == name) else { return };
            let tr = a.track_mut(&object, bone.as_deref());
            for k in channels {
                tr.set_key(Channel::ALL[k], time, values[k]);
            }
            for (s, w) in shapes {
                tr.set_shape_key(&s, time, w);
            }
            for (c, w) in weights {
                tr.set_constraint_key(&c, time, w);
            }
        });
    }

    /// Borra (Alt+I) las claves del objeto o hueso seleccionado en el cursor.
    pub(super) fn delete_key(&mut self) {
        let Some(a) = self.current_animation() else { return };
        let Some(object) = self.selected.clone() else { return };
        let bone = self.valid_bone();
        let target = KeyRef { object, bone, time: None };
        let Some(time) = a
            .track(&target.object, target.bone.as_deref())
            .map(|tr| key_time(Some(tr), self.anim_time))
            .filter(|k| (k - self.anim_time).abs() < NEAR_KEY)
        else {
            self.status = format!("{} no tiene claves en {:.2} s", target.label(), self.anim_time);
            return;
        };
        self.status = format!("Clave de {} en {time:.2} s borrada", target.label());
        self.remove_keys(KeyRef { time: Some(time), ..target });
    }

    fn remove_keys(&mut self, key: KeyRef) {
        let (Some(name), Some(time)) = (self.anim.clone(), key.time) else { return };
        self.file.apply(|d| {
            if let Some(a) = d.animations.iter_mut().find(|a| a.name == name) {
                a.track_mut(&key.object, key.bone.as_deref()).remove_keys_at(time);
                a.drop_empty_tracks();
            }
        });
    }

    /// Cambia la pista de `key` (interpolación, modo de giro o borrarla).
    fn edit_track(&mut self, key: &KeyRef, change: impl FnOnce(&mut Animation, usize)) {
        let Some(name) = self.anim.clone() else { return };
        self.file.apply(|d| {
            let Some(a) = d.animations.iter_mut().find(|a| a.name == name) else { return };
            if let Some(i) = a.tracks.iter().position(|t| t.object == key.object && t.bone == key.bone) {
                change(a, i);
            }
        });
    }

    /// Filas de la línea de tiempo: con un objeto seleccionado, él y sus
    /// huesos con claves (y el hueso seleccionado); si no, todas las pistas.
    fn timeline_rows(&self, a: &Animation) -> Vec<Row> {
        let row = |object: &str, bone: Option<&str>, label: String| {
            let track = a.track(object, bone);
            Row {
                object: object.to_string(),
                bone: bone.map(str::to_string),
                label,
                times: track.map(Track::key_times).unwrap_or_default(),
                has_track: track.is_some(),
            }
        };
        let doc = self.file.doc.as_ref();
        let selected = self.selected.as_deref().and_then(|n| Some((n, doc?.object_index(n)?)));
        let Some((name, index)) = selected else {
            return a.tracks.iter().map(|t| row(&t.object, t.bone.as_deref(), track_label(t))).collect();
        };
        let own = a.tracks.iter().find(|t| t.object == name && t.bone.is_none());
        let mut rows = vec![row(name, None, own.map_or_else(|| name.to_string(), track_label))];
        let picked = self.valid_bone();
        if let Some(sk) = doc.and_then(|d| d.skeleton_of(index)) {
            for i in sk.order() {
                let b = &sk.bones[i].name;
                if a.track(name, Some(b)).is_some() || picked.as_ref() == Some(b) {
                    rows.push(row(name, Some(b), format!("  {b}")));
                }
            }
        }
        rows
    }

    /// Línea de tiempo: animación, reproducir, claves y segundo que se ve.
    pub(super) fn timeline(&mut self, ui: &mut Ui) {
        let Some(doc) = &self.file.doc else { return };
        let names: Vec<String> = doc.animations.iter().map(|a| a.name.clone()).collect();
        let skeletons = doc.objects.iter().any(|o| o.skeleton.is_some());
        let anim = self.current_animation().cloned();
        if !ui.input(|i| i.pointer.primary_down()) {
            self.key_drag = None;
        }
        ui.horizontal(|ui| {
            ui.label("Animación");
            let mut chosen = self.anim.clone();
            egui::ComboBox::from_id_salt("animacion")
                .selected_text(chosen.clone().unwrap_or_else(|| "Reposo".into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut chosen, None, "Reposo");
                    for n in &names {
                        ui.selectable_value(&mut chosen, Some(n.clone()), n);
                    }
                });
            if chosen != self.anim {
                self.playing = chosen.is_some();
                let playing = self.playing;
                self.choose_animation(chosen);
                self.playing = playing;
            }
            if ui.button("+").on_hover_text("Animación nueva (vacía): pon sus claves con I o con el gizmo").clicked() {
                self.new_animation();
            }
            if let Some(a) = &anim {
                self.animation_menu(ui, a);
                let (d, looping) = (a.duration(), a.looping);
                let label = if self.playing { "Parar" } else { "Reproducir" };
                if ui.add_enabled(d > 0.0, egui::Button::new(label)).on_hover_text("Espacio").clicked() {
                    self.toggle_play(d, looping);
                }
                if ui.button("Inicio").on_hover_text("Vuelve al segundo 0").clicked() {
                    self.anim_time = 0.0;
                }
                let t = if self.playing { a.local_time(self.anim_time) } else { self.anim_time };
                ui.monospace(format!("{:.2} / {:.2} s{}", t, d, if looping { " (bucle)" } else { "" }));
                ui.separator();
                let can = self.selected.is_some();
                if ui
                    .add_enabled(can, egui::Button::new("Clave"))
                    .on_hover_text(
                        "I: clave del objeto o hueso seleccionado en este instante (los canales con claves o \
                         fuera del reposo). Con pista, el gizmo también pone claves",
                    )
                    .clicked()
                {
                    self.insert_key();
                }
                if ui.add_enabled(can, egui::Button::new("Borrar clave")).on_hover_text("Alt+I").clicked() {
                    self.delete_key();
                }
                self.shape_weights(ui, a);
                self.constraint_weights(ui, a);
            }
            if skeletons {
                ui.separator();
                ui.checkbox(&mut self.show_bones, "Huesos")
                    .on_hover_text("Dibuja los huesos (clic en uno para posarlo con el gizmo)");
            }
            if let Some(hint) = self.timeline_hint(anim.as_ref()) {
                ui.weak(hint);
            }
        });
        if let Some(a) = &anim {
            self.key_strip(ui, a);
        }
    }

    /// Qué hace el gizmo ahora, si no es lo evidente.
    fn timeline_hint(&self, anim: Option<&Animation>) -> Option<String> {
        let doc = self.file.doc.as_ref()?;
        let name = self.selected.as_deref()?;
        let index = doc.object_index(name)?;
        match (anim, self.valid_bone()) {
            (None, Some(_)) => Some("Elige una animación para posar el hueso".into()),
            (Some(a), Some(b)) => {
                let sk = doc.skeleton_of(index)?;
                let t = a.local_time(self.anim_time);
                match driver(sk, a, name, &b, t)? {
                    Driver::Ik(target) => Some(format!("'{b}' lo mueve la IK: el gizmo mueve su objetivo '{target}'")),
                    Driver::Other(kind) => Some(format!("'{b}' lo gira {kind}: baja su peso para posarlo")),
                }
            }
            (Some(a), None) if a.track(name, None).is_none() => {
                Some("Sin claves: el gizmo cambia el reposo (I pone la primera)".into())
            }
            _ => None,
        }
    }

    fn new_animation(&mut self) {
        let Some(doc) = &self.file.doc else { return };
        let name = free_name(doc, "accion");
        let a = Animation::new(&name);
        self.file.apply(|d| d.animations.push(a));
        self.status = format!("Animación '{name}': pon claves con I o moviendo con el gizmo");
        self.choose_animation(Some(name));
    }

    /// Menú «…» de la animación: bucle, nombre, duplicar y borrar.
    fn animation_menu(&mut self, ui: &mut Ui, a: &Animation) {
        ui.menu_button("…", |ui| {
            let mut looping = a.looping;
            if ui
                .checkbox(&mut looping, "Bucle")
                .on_hover_text("Se repite sin fin (pon la misma clave al principio y al final)")
                .changed()
            {
                let name = a.name.clone();
                self.file.apply(|d| {
                    if let Some(x) = d.animations.iter_mut().find(|x| x.name == name) {
                        x.looping = looping;
                    }
                });
            }
            ui.separator();
            if self.anim_rename.is_empty() {
                self.anim_rename = a.name.clone();
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.anim_rename).desired_width(120.0));
                let new = self.anim_rename.trim().to_string();
                let taken = self.file.doc.as_ref().is_some_and(|d| d.animation(&new).is_some());
                if ui.add_enabled(!new.is_empty() && !taken, egui::Button::new("Renombrar")).clicked() {
                    let old = a.name.clone();
                    self.file.apply(|d| {
                        if let Some(x) = d.animations.iter_mut().find(|x| x.name == old) {
                            x.name = new.clone();
                        }
                    });
                    self.anim = Some(new);
                    ui.close();
                }
            });
            if ui.button("Duplicar").clicked() {
                if let Some(doc) = &self.file.doc {
                    let mut copy = a.clone();
                    copy.name = free_name(doc, &a.name);
                    let name = copy.name.clone();
                    self.file.apply(|d| d.animations.push(copy));
                    self.choose_animation(Some(name));
                }
                ui.close();
            }
            if ui.button(RichText::new("Borrar animación").color(super::ERROR)).clicked() {
                let name = a.name.clone();
                self.file.apply(|d| d.animations.retain(|x| x.name != name));
                self.status = format!("Animación '{name}' borrada (Ctrl+Z la recupera)");
                self.choose_animation(None);
                ui.close();
            }
        });
    }

    /// Pesos de las formas clave del objeto seleccionado en este instante;
    /// cambiarlos pone su clave.
    fn shape_weights(&mut self, ui: &mut Ui, a: &Animation) {
        let Some(doc) = &self.file.doc else { return };
        let Some((name, index)) = self.selected.clone().and_then(|n| Some((n.clone(), doc.object_index(&n)?))) else {
            return;
        };
        if self.selected_bone.is_some() {
            return;
        }
        let shapes: Vec<(String, f64)> = doc.shape_keys_of(index).iter().map(|k| (k.name.clone(), k.weight)).collect();
        if shapes.is_empty() {
            return;
        }
        ui.separator();
        let t = a.local_time(self.anim_time);
        let time = key_time(a.track(&name, None), self.anim_time);
        for (shape, rest) in shapes {
            let mut w = a.shape_weight(&name, &shape, t).unwrap_or(rest);
            ui.label(&shape);
            let r = ui
                .add(egui::DragValue::new(&mut w).range(0.0..=1.0).speed(0.01).max_decimals(3))
                .on_hover_text("Peso de la forma en este instante (cambiarlo pone una clave)");
            if r.changed() {
                let (anim, shape, object) = (a.name.clone(), shape.clone(), name.clone());
                self.file.edit(&format!("forma#{object}#{shape}#{time}"), |d| {
                    if let Some(a) = d.animations.iter_mut().find(|x| x.name == anim) {
                        a.track_mut(&object, None).set_shape_key(&shape, time, w);
                    }
                });
            }
        }
    }

    /// Pesos de las restricciones del esqueleto del objeto seleccionado (las
    /// del hueso seleccionado, si hay uno) en este instante; cambiarlos pone
    /// su clave (0 apaga la restricción).
    fn constraint_weights(&mut self, ui: &mut Ui, a: &Animation) {
        let Some(doc) = &self.file.doc else { return };
        let Some((name, index)) = self.selected.clone().and_then(|n| Some((n.clone(), doc.object_index(&n)?))) else {
            return;
        };
        let Some(sk) = doc.skeleton_of(index) else { return };
        let bone = self.valid_bone().and_then(|b| sk.bone_index(&b));
        let list: Vec<(String, f64)> = match bone {
            Some(b) => sk.constraints_on(b).map(|c| (c.id().to_string(), c.weight())).collect(),
            None => sk.constraints.iter().map(|c| (c.id().to_string(), c.weight())).collect(),
        };
        if list.is_empty() {
            return;
        }
        ui.separator();
        let t = a.local_time(self.anim_time);
        let time = key_time(a.track(&name, None), self.anim_time);
        for (id, rest) in list {
            let mut w = a.constraint_weight(&name, &id, t).unwrap_or(rest);
            ui.label(&id);
            let r = ui
                .add(egui::DragValue::new(&mut w).range(0.0..=1.0).speed(0.01).max_decimals(3))
                .on_hover_text("Peso de la restricción en este instante (cambiarlo pone una clave; 0 la apaga)");
            if r.changed() {
                let (anim, object) = (a.name.clone(), name.clone());
                self.file.edit(&format!("restriccion#{object}#{id}#{time}"), |d| {
                    if let Some(a) = d.animations.iter_mut().find(|x| x.name == anim) {
                        a.track_mut(&object, None).set_constraint_key(&id, time, w);
                    }
                });
            }
        }
    }

    /// Regla, cursor y una fila de rombos por pista.
    fn key_strip(&mut self, ui: &mut Ui, a: &Animation) {
        let end = view_end(a.duration());
        let fine = ui.input(|i| i.modifiers.shift);
        let (ruler, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), RULER_H), Sense::click_and_drag());
        let (x0, x1) = (ruler.left() + LABEL_W, ruler.right() - 24.0);
        let to_x = move |t: f64| x0 + (t / end) as f32 * (x1 - x0);
        let to_t = move |x: f32| ((x - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64 * end;
        let shown = if self.playing { a.local_time(self.anim_time) } else { self.anim_time };

        // Regla: marcas con su segundo; arrastrar en ella mueve el cursor.
        let painter = ui.painter_at(ruler);
        let step = tick_step(end, x1 - x0, 46.0);
        let mut k = 0.0;
        while k <= end + 1e-9 {
            let x = to_x(k);
            painter.line_segment([egui::pos2(x, ruler.bottom() - 5.0), egui::pos2(x, ruler.bottom())], Stroke::new(1.0, Color32::GRAY));
            painter.text(egui::pos2(x + 2.0, ruler.top()), egui::Align2::LEFT_TOP, format!("{k}"), egui::FontId::monospace(10.0), Color32::GRAY);
            k = ((k + step) * 1000.0).round() / 1000.0;
        }
        if a.duration() > 0.0 {
            let xd = to_x(a.duration());
            painter.line_segment([egui::pos2(xd, ruler.top()), egui::pos2(xd, ruler.bottom())], Stroke::new(1.0, Color32::from_gray(140)));
        }
        let head = to_x(shown.clamp(0.0, end));
        painter.add(egui::Shape::convex_polygon(
            vec![egui::pos2(head - 5.0, ruler.top() + 4.0), egui::pos2(head + 5.0, ruler.top() + 4.0), egui::pos2(head, ruler.bottom())],
            PLAYHEAD,
            Stroke::NONE,
        ));
        if response.is_pointer_button_down_on() {
            if let Some(p) = response.interact_pointer_pos().filter(|p| p.x >= x0 - 4.0) {
                self.anim_time = snap(to_t(p.x), fine);
                self.playing = false;
            }
        }

        let rows = self.timeline_rows(a);
        if rows.is_empty() {
            ui.weak("Sin claves: selecciona un objeto o un hueso y pulsa I (o muévelo con el gizmo)");
            return;
        }
        let height = rows.len().min(MAX_ROWS) as f32 * ROW_H;
        egui::ScrollArea::vertical().min_scrolled_height(height).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (r, row) in rows.iter().enumerate() {
                self.key_row(ui, r, row, (x0, x1, end), shown, fine, &to_x, &to_t);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn key_row(
        &mut self,
        ui: &mut Ui,
        r: usize,
        row: &Row,
        (x0, x1, _end): (f32, f32, f64),
        shown: f64,
        fine: bool,
        to_x: &dyn Fn(f64) -> f32,
        to_t: &dyn Fn(f32) -> f64,
    ) {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let active = self.selected.as_deref() == Some(row.object.as_str()) && self.valid_bone() == row.bone;
        let bg = if active {
            Color32::from_rgba_unmultiplied(255, 150, 40, 40)
        } else if r.is_multiple_of(2) {
            Color32::from_white_alpha(6)
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, 0.0, bg);
        let label_color = if active { super::SELECTED } else if row.has_track { Color32::LIGHT_GRAY } else { Color32::GRAY };
        painter.with_clip_rect(Rect::from_min_max(rect.min, egui::pos2(x0 - 6.0, rect.max.y))).text(
            egui::pos2(rect.left() + 4.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            &row.label,
            egui::FontId::proportional(12.0),
            label_color,
        );
        painter.line_segment([egui::pos2(x0, rect.center().y), egui::pos2(x1, rect.center().y)], Stroke::new(1.0, Color32::from_white_alpha(18)));
        let head = to_x(shown);
        painter.line_segment([egui::pos2(head, rect.top()), egui::pos2(head, rect.bottom())], Stroke::new(1.0, PLAYHEAD));
        for &k in &row.times {
            let now = (k - shown).abs() < NEAR_KEY / 2.0;
            let r = if active { 5.5 } else { 4.5 };
            diamond(&painter, egui::pos2(to_x(k), rect.center().y), r, if now { KEY_NOW } else { KEY_COLOR });
        }

        let target = |time| KeyRef { object: row.object.clone(), bone: row.bone.clone(), time };
        let at = |p: Pos2| row.times.iter().copied().filter(|k| (to_x(*k) - p.x).abs() < 6.0).min_by(|a, b| (to_x(*a) - p.x).abs().total_cmp(&(to_x(*b) - p.x).abs()));
        let press = response.interact_pointer_pos();
        if response.secondary_clicked() {
            self.key_menu = Some(target(press.and_then(at)));
        }
        if row.has_track {
            response.context_menu(|ui| self.key_menu_ui(ui));
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            if let Some((k, p)) = press.and_then(|p| Some((at(p)?, p))) {
                self.gestures += 1;
                self.key_drag = Some(KeyDrag {
                    object: row.object.clone(),
                    bone: row.bone.clone(),
                    origin: k,
                    time: k,
                    start_x: p.x,
                    gesture: format!("claves#{}", self.gestures),
                });
                self.select_bone(row.object.clone(), row.bone.clone());
                self.anim_time = k;
                self.playing = false;
            }
        }
        let dragging = self.key_drag.as_ref().filter(|d| d.object == row.object && d.bone == row.bone);
        if let (Some(d), true) = (dragging, response.dragged()) {
            // Se desplaza lo que se movió el puntero (en pasos): una clave fuera
            // de la rejilla no salta a ella al empezar.
            if let Some(p) = response.interact_pointer_pos() {
                let to = d.origin + snap(to_t(p.x) - to_t(d.start_x), fine);
                self.drag_key(((to * 1e4).round() / 1e4).max(0.0), &row.times);
            }
            return;
        }
        let dragging = dragging.is_some();
        if response.clicked() {
            let Some(p) = press else { return };
            if p.x < x0 {
                self.select_bone(row.object.clone(), row.bone.clone());
            } else {
                self.anim_time = at(p).unwrap_or_else(|| snap(to_t(p.x), fine));
                self.playing = false;
                if at(p).is_some() {
                    self.select_bone(row.object.clone(), row.bone.clone());
                }
            }
        } else if !dragging && response.dragged_by(egui::PointerButton::Primary) {
            // Arrastrar fuera de los rombos mueve el cursor.
            if let Some(p) = response.interact_pointer_pos().filter(|p| p.x >= x0) {
                self.anim_time = snap(to_t(p.x), fine);
                self.playing = false;
            }
        }
    }

    /// Lleva las claves del rombo arrastrado a `to` (sin pisar otra clave).
    fn drag_key(&mut self, to: f64, times: &[f64]) {
        let (Some(drag), Some(name)) = (&mut self.key_drag, self.anim.clone()) else { return };
        let from = drag.time;
        let taken = times.iter().any(|k| (k - to).abs() < modeleasy_core::KEY_EPS && (k - from).abs() >= modeleasy_core::KEY_EPS);
        if (to - from).abs() < modeleasy_core::KEY_EPS || taken {
            return;
        }
        drag.time = to;
        let (object, bone, gesture) = (drag.object.clone(), drag.bone.clone(), drag.gesture.clone());
        self.file.edit_gesture(&gesture, |d| {
            if let Some(a) = d.animations.iter_mut().find(|a| a.name == name) {
                a.track_mut(&object, bone.as_deref()).move_keys(from, to);
            }
        });
        self.anim_time = to;
    }

    /// Menú contextual de un rombo o de una fila: borrar la clave y opciones de la pista.
    fn key_menu_ui(&mut self, ui: &mut Ui) {
        let Some(key) = self.key_menu.clone() else { return };
        let Some(track) = self.current_animation().and_then(|a| a.track(&key.object, key.bone.as_deref())).cloned() else {
            return;
        };
        ui.label(RichText::new(key.label()).strong());
        if let Some(t) = key.time {
            if ui.button(format!("Borrar clave de {t:.2} s")).clicked() {
                self.remove_keys(key.clone());
                ui.close();
            }
        }
        ui.separator();
        for (interp, label) in [(Interp::Linear, "Lineal"), (Interp::Smooth, "Suave"), (Interp::Step, "Escalón")] {
            if ui.radio(track.interpolation == interp, label).clicked() {
                self.edit_track(&key, |a, i| a.tracks[i].interpolation = interp);
                ui.close();
            }
        }
        let mut quat = track.rotation_mode == RotationMode::Quat;
        if ui
            .checkbox(&mut quat, "Giro por el camino corto")
            .on_hover_text("rotation_mode: quat (slerp entre orientaciones; sin vueltas de más)")
            .changed()
        {
            let mode = if quat { RotationMode::Quat } else { RotationMode::Euler };
            self.edit_track(&key, |a, i| a.tracks[i].rotation_mode = mode);
            ui.close();
        }
        ui.separator();
        if ui.button(RichText::new("Borrar pista").color(super::ERROR)).clicked() {
            self.edit_track(&key, |a, i| {
                a.tracks.remove(i);
            });
            ui.close();
        }
    }
}

impl KeyRef {
    /// «personaje» o «personaje/brazo.L».
    fn label(&self) -> String {
        match &self.bone {
            Some(b) => format!("{}/{b}", self.object),
            None => self.object.clone(),
        }
    }
}

/// Quién gira un hueso en la pose, si no son sus claves.
enum Driver {
    /// Una cadena IK con peso: el gizmo mueve este objetivo.
    Ik(String),
    /// Otra restricción con peso 1 (su tipo).
    Other(&'static str),
}

/// La restricción que manda en el hueso `bone` del objeto en el instante `t`
/// (la última de la pila con peso).
fn driver(sk: &modeleasy_core::Skeleton, a: &Animation, object: &str, bone: &str, t: f64) -> Option<Driver> {
    let b = sk.bone_index(bone)?;
    let weight = |c: &Constraint| a.constraint_weight(object, c.id(), t).unwrap_or(c.weight());
    sk.constraints_on(b).filter(|c| weight(c) > 0.0).last().and_then(|c| match c {
        Constraint::Ik(ik) => Some(Driver::Ik(ik.target.clone())),
        _ if weight(c) >= 1.0 => Some(Driver::Other(match c {
            Constraint::LookAt(_) => "un look_at",
            _ => "un copy_rotation",
        })),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(name: &str) -> Document {
        Document::load(format!("{}/../../examples/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn key_times_snap_to_nearby_keys() {
        let mut t = Track::new("a", None);
        t.set_key(Channel::Position, 0.333, [0.0; 3]);
        assert_eq!(key_time(Some(&t), 0.35), 0.333);
        assert_eq!(key_time(Some(&t), 0.4), 0.4);
        assert_eq!(key_time(None, 1.23456), 1.23);
        assert_eq!(snap(0.512, false), 0.5);
        assert_eq!(snap(0.512, true), 0.51);
        assert_eq!(view_end(0.0), 1.5);
        assert_eq!(view_end(2.2), 3.0);
    }

    /// Girar un hueso con el gizmo escribe la clave que reproduce ese giro:
    /// la matriz del mundo del gizmo tras escribir es la del hueso posado.
    #[test]
    fn bone_gizmo_writes_keys_that_reproduce_the_pose() {
        let mut d = doc("muneca.json");
        let (object, index) = d.objects.iter().enumerate().find(|(_, o)| o.skeleton.is_some()).map(|(i, o)| (o.name.clone(), i)).unwrap();
        let sk = d.objects[index].skeleton.clone().unwrap();
        // Un hueso con roll (sus claves van en sus ejes) que no esté en una cadena IK.
        let b = (0..sk.bones.len())
            .filter(|&b| !sk.constrained_bones().contains(&b))
            .max_by_key(|&b| sk.bones[b].roll.is_some_and(|r| r != 0.0) as u8)
            .unwrap();
        let bone = sk.bones[b].name.clone();
        let frame = sk.bones[b].key_frame();
        d.animations.push(Animation::new("prueba"));
        let edit = GizmoEdit::BoneKeys { anim: "prueba".into(), time: 0.5, bone: bone.clone(), frame };
        let start = Trs { position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] };
        let new = Trs { position: [0.0, 0.02, 0.0], rotation: [10.0, 20.0, 30.0], scale: [1.0; 3] };
        edit.write(&mut d, &object, Mode::Rotate, start, new);
        edit.write(&mut d, &object, Mode::Move, start, new);
        let a = d.animation("prueba").unwrap();
        let tr = a.track(&object, Some(&bone)).unwrap();
        assert_eq!(tr.rotation, vec![(0.5, [10.0, 20.0, 30.0])]);
        assert!(d.validate().is_empty(), "{:?}", d.validate());
        // El hueso posado = padre del gizmo · trs (lo que dibuja el gizmo).
        let globals = anim::bone_globals(&sk, Some(a), &object, 0.5);
        let up = sk.parents()[b];
        let head = DVec3::from(sk.bones[b].head);
        let rest = up.map_or(head, |p| head - DVec3::from(sk.bones[p].head));
        let parent = up.map_or(DMat4::IDENTITY, |p| globals[p]) * DMat4::from_translation(rest) * DMat4::from_quat(frame);
        let gizmo = parent * modeleasy_core::trs_matrix(new.position, new.rotation, new.scale);
        // La matriz del hueso lleva además los ejes del hueso deshechos (frame⁻¹).
        let bone_m = globals[b] * DMat4::from_quat(frame);
        assert!(gizmo.abs_diff_eq(bone_m, 1e-6), "{gizmo:?}\n{bone_m:?}");
    }

    /// En una cadena IK activa el gizmo mueve su objetivo; con el peso
    /// animado a 0, el propio hueso. Una mirada con peso parcial deja posarlo.
    #[test]
    fn ik_bones_hand_the_gizmo_to_their_target_while_active() {
        let mut d = doc("agacharse.json");
        let sk = d.objects[0].skeleton.clone().unwrap();
        let a = d.animation("agacharse").unwrap().clone();
        assert!(matches!(driver(&sk, &a, "personaje", "pierna.L", 0.5), Some(Driver::Ik(t)) if t == "pie_ik.L"));
        assert!(matches!(driver(&sk, &a, "personaje", "muslo.R", 0.5), Some(Driver::Ik(t)) if t == "pie_ik.R"));
        assert!(driver(&sk, &a, "personaje", "brazo.L", 0.5).is_none());
        // La cabeza mira a la pelota con peso 0.8: se puede posar encima.
        assert!(driver(&sk, &a, "personaje", "cabeza", 0.5).is_none());
        let a = d.animations.iter_mut().find(|a| a.name == "agacharse").unwrap();
        let tr = a.track_mut("personaje", None);
        tr.set_constraint_key("pierna.L", 0.0, 1.0);
        tr.set_constraint_key("pierna.L", 1.0, 0.0);
        assert!(d.validate().is_empty(), "{:?}", d.validate());
        let a = d.animation("agacharse").unwrap();
        assert!(driver(&sk, a, "personaje", "pierna.L", 1.0).is_none());
        assert!(matches!(driver(&sk, a, "personaje", "pierna.L", 0.5), Some(Driver::Ik(_))));
        // Renombrar el hueso lleva el peso animado con él (la IK se llama como su hueso).
        d.rename_bone("personaje", "pierna.L", "espinilla.L").unwrap();
        let tr = d.animation("agacharse").unwrap().track("personaje", None).unwrap();
        assert!(tr.constraints.contains_key("espinilla.L"));
        assert!(d.validate().is_empty(), "{:?}", d.validate());
    }

    #[test]
    fn object_gizmo_keys_the_dragged_channel() {
        let mut d = doc("casa.json");
        let object = d.objects[0].name.clone();
        d.animations.push(Animation::new("abrir"));
        let start = Trs { position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] };
        let edit = GizmoEdit::ObjectKeys { anim: "abrir".into(), time: 1.0 };
        // Girar alrededor del pivote también mueve el origen: dos canales.
        let new = Trs { position: [0.5, 0.0, 0.0], rotation: [0.0, 90.0, 0.0], scale: [1.0; 3] };
        edit.write(&mut d, &object, Mode::Rotate, start, new);
        let tr = d.animation("abrir").unwrap().track(&object, None).unwrap();
        assert_eq!(tr.rotation, vec![(1.0, [0.0, 90.0, 0.0])]);
        assert_eq!(tr.position, vec![(1.0, [0.5, 0.0, 0.0])]);
        assert!(tr.scale.is_empty());
    }
}
