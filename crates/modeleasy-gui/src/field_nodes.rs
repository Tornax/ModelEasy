//! Los campos como nodos: una ventana que dibuja el árbol de un campo
//! (`modeleasy_core::field::Tree`) como un grafo, con la salida a la derecha y
//! cada entrada unida al nodo que la calcula. Los números van dentro de la
//! entrada que los usa. Cada cambio vuelve a escribir el texto del campo, que
//! es lo que se guarda en la escena.

use eframe::egui::{self, Color32, Id, Pos2, Rect, RichText, Stroke, Ui, Vec2};
use modeleasy_core::field::{Kind, Tree, FUNCTIONS, OPERATORS, VARIABLES};
use modeleasy_core::Field;

use crate::widgets::Ed;

const NODE_W: f32 = 168.0;
const HEADER_H: f32 = 22.0;
const ROW_H: f32 = 22.0;
const COL_GAP: f32 = 46.0;
const ROW_GAP: f32 = 14.0;
const MARGIN: f32 = 12.0;

/// Funciones por grupos, para los menús.
const GROUPS: &[(&str, &[&str])] = &[
    ("Ruido", &["noise", "fbm", "voronoi", "cell", "random"]),
    ("Rangos", &["mix", "smoothstep", "step", "clamp", "min", "max", "if"]),
    ("Vectores", &["vec", "length", "distance", "dot", "cross", "normalize"]),
    (
        "Matemáticas",
        &[
            "abs", "sign", "floor", "ceil", "round", "fract", "sqrt", "pow", "mod", "exp", "log", "sin", "cos", "tan", "asin",
            "acos", "atan", "atan2",
        ],
    ),
];

/// Qué es cada variable.
fn variable_doc(v: &str) -> &'static str {
    match v {
        "p" => "posición en los ejes del objeto",
        "n" => "normal",
        "uv" => "UV (z = 0)",
        "color" => "color por vértice",
        "rel" => "posición en la caja de la malla (0 a 1)",
        "bbox_min" => "esquina menor de la caja",
        "bbox_max" => "esquina mayor de la caja",
        "pi" => "3.14159…",
        _ => "",
    }
}

/// Un cambio pedido desde la ventana, sobre el nodo de `path`.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Pone otro nodo en su sitio.
    Replace(Vec<usize>, Tree),
    /// Lo mete como primera entrada de este (`Tree::Op` o `Tree::Call`).
    Wrap(Vec<usize>, Tree),
    /// Cambia la operación o la función conservando las entradas que caben.
    Rename(Vec<usize>, String),
    /// Lo quita dejando su primera entrada que no sea un número (o 0).
    Remove(Vec<usize>),
}

/// Aplica un cambio al árbol.
pub fn apply(tree: &mut Tree, action: Action) {
    match action {
        Action::Replace(path, new) => {
            if let Some(t) = tree.at_mut(&path) {
                *t = new;
            }
        }
        Action::Wrap(path, mut outer) => {
            if let Some(t) = tree.at_mut(&path) {
                let inner = std::mem::replace(t, Tree::Number(0.0));
                if let Some(first) = outer.children_mut().into_iter().next() {
                    *first = inner;
                }
                *t = outer;
            }
        }
        Action::Rename(path, name) => {
            if let Some(t) = tree.at_mut(&path) {
                let new = match t {
                    Tree::Op(_, a, b) if OPERATORS.contains(&name.as_str()) => Some(Tree::Op(name, a.clone(), b.clone())),
                    Tree::Call(_, args) => {
                        let mut fresh = Tree::call_template(&name);
                        if let Tree::Call(_, new_args) = &mut fresh {
                            for (n, old) in new_args.iter_mut().zip(args.iter()) {
                                *n = old.clone();
                            }
                        }
                        Some(fresh)
                    }
                    _ => None,
                };
                if let Some(n) = new {
                    *t = n;
                }
            }
        }
        Action::Remove(path) => {
            if let Some(t) = tree.at_mut(&path) {
                let keep = t.children().into_iter().find(|c| !matches!(c, Tree::Number(_))).cloned();
                let first = t.children().first().map(|c| (*c).clone());
                *t = keep.or(first).unwrap_or(Tree::Number(0.0));
            }
        }
    }
}

/// Si un nodo se dibuja como caja (los números van dentro de la entrada).
fn is_box(t: &Tree) -> bool {
    !matches!(t, Tree::Number(_))
}

fn title(t: &Tree) -> String {
    match t {
        Tree::Number(_) => "número".into(),
        Tree::Var(_) => "variable".into(),
        Tree::Mask(_) => "máscara".into(),
        Tree::Neg(_) => "−x".into(),
        Tree::Op(op, ..) => format!("a {op} b"),
        Tree::Call(f, _) => f.clone(),
        Tree::Component(_, axis) => format!("componente .{}", ["x", "y", "z"][(*axis).min(2)]),
    }
}

/// Lo que se ve de un nodo en la entrada que lo usa.
fn short(t: &Tree) -> String {
    match t {
        Tree::Var(v) => v.clone(),
        Tree::Mask(m) => format!("mask {m}"),
        _ => title(t),
    }
}

/// Alto de la caja de un nodo: la cabecera (con lo que es: variable,
/// función…), una fila por entrada y la del valor de un número suelto (solo
/// es caja como raíz).
fn height(t: &Tree) -> f32 {
    let value = matches!(t, Tree::Number(_));
    HEADER_H + if value { ROW_H } else { 0.0 } + t.children().len() as f32 * ROW_H + 6.0
}

/// Dónde va cada caja: la raíz a la derecha y cada entrada una columna más a
/// la izquierda; cada subárbol ocupa su propia franja de alto.
struct Layout {
    /// (camino, rectángulo) de cada caja, en orden previo.
    boxes: Vec<(Vec<usize>, Rect)>,
    size: Vec2,
}

fn span(t: &Tree) -> f32 {
    let kids: Vec<&Tree> = t.children().into_iter().filter(|c| is_box(c)).collect();
    let below = kids.iter().map(|c| span(c)).sum::<f32>() + ROW_GAP * kids.len().saturating_sub(1) as f32;
    height(t).max(below)
}

fn depth(t: &Tree) -> usize {
    1 + t.children().into_iter().filter(|c| is_box(c)).map(depth).max().unwrap_or(0)
}

fn layout(tree: &Tree) -> Layout {
    let columns = depth(tree);
    let mut boxes = Vec::new();
    fn place(t: &Tree, path: Vec<usize>, column: usize, columns: usize, top: f32, out: &mut Vec<(Vec<usize>, Rect)>) {
        let total = span(t);
        let x = MARGIN + (columns - 1 - column) as f32 * (NODE_W + COL_GAP);
        let y = top + (total - height(t)) / 2.0;
        out.push((path.clone(), Rect::from_min_size(Pos2::new(x, y), Vec2::new(NODE_W, height(t)))));
        let kids: Vec<(usize, &Tree)> = t.children().into_iter().enumerate().filter(|(_, c)| is_box(c)).collect();
        let below = kids.iter().map(|(_, c)| span(c)).sum::<f32>() + ROW_GAP * kids.len().saturating_sub(1) as f32;
        let mut y = top + (total - below).max(0.0) / 2.0;
        for (i, c) in kids {
            let mut p = path.clone();
            p.push(i);
            place(c, p, column + 1, columns, y, out);
            y += span(c) + ROW_GAP;
        }
    }
    place(tree, Vec::new(), 0, columns, MARGIN, &mut boxes);
    let size = Vec2::new(MARGIN * 2.0 + columns as f32 * NODE_W + (columns - 1) as f32 * COL_GAP, span(tree) + MARGIN * 2.0);
    Layout { boxes, size }
}

fn kind_color(k: Result<Kind, String>) -> Color32 {
    match k {
        Ok(Kind::Number) => Color32::from_gray(170),
        Ok(Kind::Vector) => Color32::from_rgb(150, 120, 230),
        Err(_) => Color32::from_rgb(230, 80, 70),
    }
}

/// Opciones para poner otro nodo en una entrada (o en lugar de un nodo).
fn replace_menu(ui: &mut Ui, masks: &[String], current: &Tree) -> Option<Tree> {
    let mut out = None;
    if !matches!(current, Tree::Number(_)) && ui.button("Número").clicked() {
        out = Some(Tree::Number(0.0));
    }
    ui.menu_button("Variable", |ui| {
        for v in VARIABLES {
            if ui.button(*v).on_hover_text(variable_doc(v)).clicked() {
                out = Some(Tree::Var(v.to_string()));
            }
        }
        ui.separator();
        for (v, axis) in [("p", 0), ("p", 1), ("p", 2), ("n", 1)] {
            let label = format!("{v}.{}", ["x", "y", "z"][axis]);
            if ui.button(label).clicked() {
                out = Some(Tree::Component(Box::new(Tree::Var(v.into())), axis));
            }
        }
    });
    ui.menu_button("Máscara", |ui| {
        if masks.is_empty() {
            ui.weak("El objeto aún no tiene máscaras");
        }
        for m in masks {
            if ui.button(m).clicked() {
                out = Some(Tree::Mask(m.clone()));
            }
        }
        if ui.button("otra…").on_hover_text("Escribe su nombre en el nodo").clicked() {
            out = Some(Tree::Mask(String::new()));
        }
    });
    ui.menu_button("Operación", |ui| {
        for op in OPERATORS {
            if ui.button(format!("a {op} b")).clicked() {
                out = Some(Tree::Op(op.to_string(), Box::new(Tree::Number(0.0)), Box::new(Tree::Number(1.0))));
            }
        }
        if ui.button("−x (signo)").clicked() {
            out = Some(Tree::Neg(Box::new(Tree::Var("p".into()))));
        }
        if ui.button("componente .x .y .z").clicked() {
            out = Some(Tree::Component(Box::new(Tree::Var("p".into())), 1));
        }
    });
    for (group, names) in GROUPS {
        ui.menu_button(*group, |ui| {
            for f in *names {
                if ui.button(*f).on_hover_text(signature(f)).clicked() {
                    out = Some(Tree::call_template(f));
                }
            }
        });
    }
    if out.is_some() {
        ui.close();
    }
    out
}

/// Menú para envolver un nodo en una operación o una función (él pasa a ser su primera entrada).
fn wrap_menu(ui: &mut Ui) -> Option<Tree> {
    let mut out = None;
    ui.menu_button("Operación", |ui| {
        for op in OPERATORS {
            if ui.button(format!("x {op} b")).clicked() {
                out = Some(Tree::Op(op.to_string(), Box::new(Tree::Number(0.0)), Box::new(Tree::Number(1.0))));
            }
        }
        if ui.button("−x (signo)").clicked() {
            out = Some(Tree::Neg(Box::new(Tree::Number(0.0))));
        }
        if ui.button("componente .x .y .z").clicked() {
            out = Some(Tree::Component(Box::new(Tree::Number(0.0)), 1));
        }
    });
    for (group, names) in GROUPS {
        ui.menu_button(*group, |ui| {
            for f in *names {
                if ui.button(*f).on_hover_text(signature(f)).clicked() {
                    out = Some(Tree::call_template(f));
                }
            }
        });
    }
    if out.is_some() {
        ui.close();
    }
    out
}

fn signature(f: &str) -> String {
    FUNCTIONS.iter().find(|(n, _)| *n == f).map_or(f.to_string(), |(n, a)| format!("{n}({a})"))
}

/// Botón «Nodos» junto al texto de un campo: abre (o cierra) su ventana.
pub fn button(ui: &mut Ui, id: Id) {
    let key = id.with("nodos-abierta");
    let mut open = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or_else(crate::screenshot::nodes);
    if ui.selectable_label(open, "Nodos").on_hover_text("Editar el campo como un grafo de nodos").clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(key, open));
    }
}

/// La ventana de nodos del campo, si está abierta. `masks` son las del
/// objeto, para los menús.
pub fn window(ui: &mut Ui, ed: &mut Ed, id: Id, value: &mut Field, title: &str, masks: &[String]) {
    let key = id.with("nodos-abierta");
    let mut open = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or_else(crate::screenshot::nodes);
    if !open {
        return;
    }
    let mut action = None;
    let mut drag = None;
    // Del tamaño del grafo, hasta un máximo (luego se desplaza).
    let size = Tree::parse(value.source()).map_or(Vec2::new(420.0, 160.0), |t| layout(&t).size);
    egui::Window::new(format!("Nodos: {title}"))
        .id(id.with("nodos-ventana"))
        .open(&mut open)
        .default_size([(size.x + 24.0).clamp(320.0, 1000.0), (size.y + 100.0).clamp(160.0, 680.0)])
        .resizable(true)
        .show(ui.ctx(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(value.source()).monospace().weak());
            });
            match Tree::parse(value.source()) {
                Err(e) => {
                    let color = ui.visuals().error_fg_color;
                    ui.colored_label(color, format!("El texto no se entiende: {e}. Corrígelo en el inspector."));
                }
                Ok(tree) => {
                    if let Err(e) = tree.kind(None) {
                        let color = ui.visuals().error_fg_color;
                        ui.add(egui::Label::new(RichText::new(e).color(color).small()).wrap());
                    }
                    ui.separator();
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        let root;
                        (action, drag, root) = graph(ui, id, &tree, masks);
                        // Al abrir, con la salida a la vista.
                        let shown = id.with("nodos-vista");
                        if !ui.data(|d| d.get_temp::<bool>(shown)).unwrap_or(false) {
                            ui.scroll_to_rect(root, Some(egui::Align::Max));
                            ui.data_mut(|d| d.insert_temp(shown, true));
                        }
                    });
                }
            }
        });
    if let Some(a) = action {
        if let Ok(mut tree) = Tree::parse(value.source()) {
            apply(&mut tree, a);
            *value = Field(tree.to_source());
            match drag {
                Some(path) => ed.drag(&format!("nodos{path:?}")),
                None => ed.discrete(),
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(key, open));
    if !open {
        ui.data_mut(|d| d.remove::<bool>(id.with("nodos-vista")));
    }
}

/// Dibuja el grafo; devuelve el cambio pedido (y, si es un arrastre, el
/// nodo) y dónde quedó la raíz.
fn graph(ui: &mut Ui, id: Id, tree: &Tree, masks: &[String]) -> (Option<Action>, Option<Vec<usize>>, Rect) {
    let lay = layout(tree);
    let (canvas, _) = ui.allocate_exact_size(lay.size, egui::Sense::hover());
    let origin = canvas.min.to_vec2();
    let rect_of = |path: &[usize]| lay.boxes.iter().find(|(p, _)| p == path).map(|(_, r)| r.translate(origin));
    let painter = ui.painter_at(canvas.expand(4.0));
    let visuals = ui.visuals().clone();
    let mut action = None;
    let mut drag = None;
    for (path, _) in &lay.boxes {
        let Some(rect) = rect_of(path) else { continue };
        let Some(node) = tree.at(path) else { continue };
        let kind = node.kind(None);
        let failing = kind.is_err() && node.children().iter().all(|c| c.kind(None).is_ok());
        // Caja y cabecera.
        painter.rect_filled(rect, 6.0, visuals.extreme_bg_color);
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), HEADER_H));
        let header_color = if failing { Color32::from_rgb(120, 40, 36) } else { visuals.widgets.inactive.bg_fill };
        painter.rect_filled(header, egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, header_color);
        painter.rect_stroke(rect, 6.0, Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color), egui::StrokeKind::Inside);
        // Salida (a la derecha de la cabecera), con el color de su tipo.
        let out_pos = Pos2::new(rect.right(), rect.top() + HEADER_H / 2.0);
        painter.circle_filled(out_pos, 4.5, kind_color(kind.clone()));
        let node_id = id.with(("nodo", path.clone()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(header.shrink2(Vec2::new(6.0, 1.0))).id_salt(node_id.with("cab")), |ui| {
            ui.horizontal_centered(|ui| {
                if matches!(node, Tree::Number(_) | Tree::Neg(_)) {
                    ui.add(egui::Label::new(RichText::new(title(node)).strong()).truncate().selectable(false));
                } else if let Some(a) = selector(ui, node_id, path, node, masks) {
                    action = Some(a);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let (true, Err(e)) = (failing, &kind) {
                        ui.colored_label(Color32::from_rgb(255, 150, 140), "!").on_hover_text(e);
                    }
                    ui.menu_button("…", |ui| {
                        ui.menu_button("Cambiar por", |ui| {
                            if let Some(t) = replace_menu(ui, masks, node) {
                                action = Some(Action::Replace(path.clone(), t));
                            }
                        });
                        ui.menu_button("Envolver en", |ui| {
                            if let Some(t) = wrap_menu(ui) {
                                action = Some(Action::Wrap(path.clone(), t));
                            }
                        });
                        if ui.button("Quitar").on_hover_text("Deja en su sitio su primera entrada").clicked() {
                            action = Some(Action::Remove(path.clone()));
                            ui.close();
                        }
                    });
                });
            });
        });
        let mut y = rect.top() + HEADER_H + 2.0;
        let row = |y: f32| Rect::from_min_size(Pos2::new(rect.left() + 10.0, y), Vec2::new(rect.width() - 16.0, ROW_H));
        // Entradas: un número que se arrastra o el nodo que llega por un cable.
        let names = node.input_names();
        for (i, child) in node.children().into_iter().enumerate() {
            let mut child_path = path.clone();
            child_path.push(i);
            let socket = Pos2::new(rect.left(), y + ROW_H / 2.0);
            painter.circle_filled(socket, 4.0, kind_color(child.kind(None)));
            if let Some(from) = rect_of(&child_path) {
                let start = Pos2::new(from.right(), from.top() + HEADER_H / 2.0);
                let dx = ((socket.x - start.x) * 0.5).max(20.0);
                let wire = egui::epaint::CubicBezierShape::from_points_stroke(
                    [start, start + Vec2::new(dx, 0.0), socket - Vec2::new(dx, 0.0), socket],
                    false,
                    Color32::TRANSPARENT,
                    Stroke::new(1.6, kind_color(child.kind(None)).gamma_multiply(0.85)),
                );
                painter.add(wire);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(row(y)).id_salt(node_id.with(("entrada", i))), |ui| {
                ui.horizontal_centered(|ui| {
                    let name = names.get(i).cloned().unwrap_or_default();
                    ui.add_sized([46.0, ROW_H - 4.0], egui::Label::new(RichText::new(name).weak().small()).truncate());
                    match child {
                        Tree::Number(x) => {
                            let mut v = *x;
                            let speed = (v.abs() * 0.01).max(0.001);
                            let r = ui.add_sized([62.0, ROW_H - 4.0], egui::DragValue::new(&mut v).speed(speed).max_decimals(4));
                            if r.changed() {
                                let v = (v * 1e6).round() / 1e6;
                                action = Some(Action::Replace(child_path.clone(), Tree::Number(v)));
                                drag = Some(child_path.clone());
                            }
                        }
                        other => {
                            ui.add_sized([62.0, ROW_H - 4.0], egui::Label::new(RichText::new(short(other)).weak().italics()).truncate());
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.menu_button("…", |ui| {
                            if let Some(t) = replace_menu(ui, masks, child) {
                                action = Some(Action::Replace(child_path.clone(), t));
                            }
                            if !matches!(child, Tree::Number(_)) {
                                ui.separator();
                                if ui.button("Desconectar (número)").clicked() {
                                    action = Some(Action::Replace(child_path.clone(), Tree::Number(0.0)));
                                    ui.close();
                                }
                            }
                        })
                        .response
                        .on_hover_text("Poner otro nodo en esta entrada");
                    });
                });
            });
            y += ROW_H;
        }
        // Un número suelto como raíz: el campo constante.
        if let Tree::Number(x) = node {
            let mut v = *x;
            let speed = (v.abs() * 0.01).max(0.001);
            ui.scope_builder(egui::UiBuilder::new().max_rect(row(y)).id_salt(node_id.with("numero")), |ui| {
                if ui.add(egui::DragValue::new(&mut v).speed(speed).max_decimals(4)).changed() {
                    action = Some(Action::Replace(path.clone(), Tree::Number((v * 1e6).round() / 1e6)));
                    drag = Some(path.clone());
                }
            });
        }
    }
    let drag = drag.filter(|_| matches!(action, Some(Action::Replace(_, Tree::Number(_)))));
    (action, drag, rect_of(&[]).unwrap_or(canvas))
}

/// Lo que es un nodo, en su cabecera: qué variable, máscara, operación, función o componente.
fn selector(ui: &mut Ui, id: Id, path: &[usize], node: &Tree, masks: &[String]) -> Option<Action> {
    let mut out = None;
    match node {
        Tree::Var(v) => {
            egui::ComboBox::from_id_salt(id.with("var")).selected_text(v.as_str()).width(104.0).show_ui(ui, |ui| {
                for name in VARIABLES {
                    if ui.selectable_label(v == name, *name).on_hover_text(variable_doc(name)).clicked() && v != name {
                        out = Some(Action::Replace(path.to_vec(), Tree::Var(name.to_string())));
                    }
                }
            });
        }
        Tree::Mask(m) => {
            let mut text = m.clone();
            let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(76.0).hint_text("nombre"));
            if r.changed() {
                out = Some(Action::Replace(path.to_vec(), Tree::Mask(text)));
            }
            if !masks.is_empty() {
                egui::ComboBox::from_id_salt(id.with("mascara")).selected_text("").width(20.0).show_ui(ui, |ui| {
                    for name in masks {
                        if ui.selectable_label(m == name, name).clicked() {
                            out = Some(Action::Replace(path.to_vec(), Tree::Mask(name.clone())));
                        }
                    }
                });
            }
        }
        Tree::Op(op, ..) => {
            egui::ComboBox::from_id_salt(id.with("op")).selected_text(format!("a {op} b")).width(104.0).show_ui(ui, |ui| {
                for o in OPERATORS {
                    if ui.selectable_label(op == o, format!("a {o} b")).clicked() && op != o {
                        out = Some(Action::Rename(path.to_vec(), o.to_string()));
                    }
                }
            });
        }
        Tree::Call(f, _) => {
            egui::ComboBox::from_id_salt(id.with("fun")).selected_text(f.as_str()).width(104.0).show_ui(ui, |ui| {
                for (group, names) in GROUPS {
                    ui.weak(*group);
                    for name in *names {
                        if ui.selectable_label(f == name, signature(name)).clicked() && f != name {
                            out = Some(Action::Rename(path.to_vec(), name.to_string()));
                        }
                    }
                }
            });
        }
        Tree::Component(x, axis) => {
            ui.label(RichText::new("componente").strong());
            for (k, label) in ["x", "y", "z"].iter().enumerate() {
                if ui.selectable_label(*axis == k, *label).clicked() && *axis != k {
                    out = Some(Action::Replace(path.to_vec(), Tree::Component(x.clone(), k)));
                }
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edited(src: &str, action: Action) -> String {
        let mut t = Tree::parse(src).unwrap();
        apply(&mut t, action);
        t.to_source()
    }

    #[test]
    fn actions_rewrite_the_field_text() {
        assert_eq!(edited("0.05 * fbm(p * 4)", Action::Replace(vec![0], Tree::Number(0.1))), "0.1 * fbm(p * 4)");
        assert_eq!(edited("noise(p)", Action::Wrap(vec![], Tree::call_template("smoothstep"))), "smoothstep(noise(p), 1, 0.5)");
        assert_eq!(edited("noise(p * 4)", Action::Rename(vec![], "fbm".into())), "fbm(p * 4, 4)");
        assert_eq!(edited("mix(0, 1, n.y)", Action::Rename(vec![], "min".into())), "min(0, 1)");
        assert_eq!(edited("1 + n.y", Action::Rename(vec![], "*".into())), "1 * n.y");
        assert_eq!(edited("1 + n.y * 2", Action::Remove(vec![1])), "1 + n.y");
        assert_eq!(edited("abs(0.5)", Action::Remove(vec![])), "0.5");
        assert_eq!(edited("(1 + 2) * 3", Action::Replace(vec![0, 1], Tree::Var("pi".into()))), "(1 + pi) * 3");
    }

    #[test]
    fn every_function_is_in_the_menus() {
        for (f, _) in FUNCTIONS.iter().filter(|(f, _)| *f != "mask") {
            assert!(GROUPS.iter().any(|(_, names)| names.contains(f)), "falta {f} en GROUPS");
        }
    }

    #[test]
    fn layout_keeps_boxes_apart_and_inputs_to_the_left() {
        for src in [
            "mix(0.2, 1, smoothstep(0.6, 0.9, n.y))",
            "0.05 * fbm(p * 4, 5) * mask('musgo') + if(random(p) < 0.3, noise(p * 2), voronoi(p))",
            "abs(abs(abs(noise(p))))",
            "0.5",
        ] {
            let t = Tree::parse(src).unwrap();
            let lay = layout(&t);
            for (i, (pa, a)) in lay.boxes.iter().enumerate() {
                assert!(a.min.x >= 0.0 && a.min.y >= 0.0 && a.max.x <= lay.size.x && a.max.y <= lay.size.y, "{src} {pa:?}");
                for (pb, b) in &lay.boxes[i + 1..] {
                    assert!(!a.intersects(*b), "{src}: {pa:?} {pb:?}");
                }
                if let Some((parent, r)) = lay.boxes.iter().find(|(p, _)| pa.len() == p.len() + 1 && pa.starts_with(p)) {
                    assert!(a.max.x < r.min.x, "{src}: {pa:?} no está a la izquierda de {parent:?}");
                }
            }
        }
    }

    #[test]
    fn window_draws_every_example_field() {
        let ctx = egui::Context::default();
        let fields = [
            "mix(0.2, 1, smoothstep(0.6, 0.9, n.y))",
            "0.05 * fbm(p * 4, 5) * mask(\"musgo\")",
            "-p.x + vec(1, 2, 3).y",
            "noise(1)",
            "1 +",
            "0.5",
        ];
        for src in fields {
            let id = Id::unique(src);
            let mut value = Field::new(src);
            for _ in 0..2 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.data_mut(|d| d.insert_temp(id.with("nodos-abierta"), true));
                    let mut ed = Ed::default();
                    window(ui, &mut ed, id, &mut value, "by", &["musgo".into()]);
                    assert!(ed.commit().is_none());
                });
                output.textures_delta.clear();
            }
            assert_eq!(value.source(), src);
        }
    }
}
