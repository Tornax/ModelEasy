//! Controles del inspector. Cada uno edita un valor de la escena y anota en
//! `Ed` qué clase de cambio fue: los arrastres llevan una clave (para agrupar el
//! paso de deshacer) y el resto son cambios puntuales.

use eframe::egui::{self, Color32, DragValue, Id, RichText, TextEdit, Ui};

/// Ancho de la columna de nombres.
const LABEL_WIDTH: f32 = 86.0;
const NUM_WIDTH: f32 = 54.0;

/// Lo que ha cambiado en este fotograma.
#[derive(Default)]
pub struct Ed {
    /// Prefijo de las claves de arrastre (objeto, op…).
    pub scope: String,
    key: Option<String>,
    discrete: bool,
    /// Mensaje para la barra de estado.
    pub status: Option<String>,
}

/// Cómo guardar el paso de deshacer.
#[derive(Debug, PartialEq)]
pub enum Commit {
    /// Agrupable con los siguientes cambios de la misma clave.
    Drag(String),
    /// Paso propio.
    Discrete,
}

impl Ed {
    pub fn drag(&mut self, field: &str) {
        self.key = Some(format!("{}/{field}", self.scope));
    }

    pub fn discrete(&mut self) {
        self.discrete = true;
    }

    pub fn commit(&self) -> Option<Commit> {
        if self.discrete {
            Some(Commit::Discrete)
        } else {
            self.key.clone().map(Commit::Drag)
        }
    }

    /// Ejecuta `f` con otro prefijo de claves.
    pub fn scoped<R>(&mut self, scope: &str, f: impl FnOnce(&mut Ed) -> R) -> R {
        let inner = format!("{}/{scope}", self.scope);
        let old = std::mem::replace(&mut self.scope, inner);
        let r = f(self);
        self.scope = old;
        r
    }
}

/// Fila «nombre: controles». `hover` explica el campo (y su nombre en el JSON).
pub fn row<R>(ui: &mut Ui, label: &str, hover: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(LABEL_WIDTH, ui.spacing().interact_size.y),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().weak_text_color(),
        );
        if !hover.is_empty() {
            response.on_hover_text(hover);
        }
        add(ui)
    })
    .inner
}

/// Quita el ruido de coma flotante que dejan los arrastres (0.30000000000000004).
fn tidy(x: f64) -> f64 {
    let r = (x * 1e6).round() / 1e6;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn drag_value(ui: &mut Ui, ed: &mut Ed, field: &str, value: &mut f64, speed: f64) -> bool {
    let r = ui.add_sized(
        [NUM_WIDTH, ui.spacing().interact_size.y],
        DragValue::new(value).speed(speed).max_decimals(4),
    );
    if r.changed() {
        *value = tidy(*value);
        ed.drag(field);
    }
    r.changed()
}

pub fn number(ui: &mut Ui, ed: &mut Ed, field: &str, value: &mut f64, speed: f64) {
    drag_value(ui, ed, field, value, speed);
}

pub fn number_in(
    ui: &mut Ui,
    ed: &mut Ed,
    field: &str,
    value: &mut f64,
    speed: f64,
    range: std::ops::RangeInclusive<f64>,
) {
    if drag_value(ui, ed, field, value, speed) {
        *value = value.clamp(*range.start(), *range.end());
    }
}

pub fn number_f32(ui: &mut Ui, ed: &mut Ed, field: &str, value: &mut f32) {
    let r = ui.add(egui::Slider::new(value, 0.0..=1.0).max_decimals(3));
    if r.changed() {
        *value = (*value * 1000.0).round() / 1000.0;
        ed.drag(field);
    }
}

/// Un número f32 que se arrastra dentro de `range`.
pub fn number_f32_in(ui: &mut Ui, ed: &mut Ed, field: &str, value: &mut f32, speed: f64, range: std::ops::RangeInclusive<f64>) {
    let mut v = *value as f64;
    if drag_value(ui, ed, field, &mut v, speed) {
        *value = v.clamp(*range.start(), *range.end()) as f32;
    }
}

pub fn integer(ui: &mut Ui, ed: &mut Ed, field: &str, value: &mut u32, min: u32) {
    let r = ui.add_sized(
        [NUM_WIDTH, ui.spacing().interact_size.y],
        DragValue::new(value).speed(0.05).range(min..=4096),
    );
    if r.changed() {
        ed.drag(field);
    }
}

/// Un número entero grande (triángulos), que se arrastra en proporción.
pub fn count(ui: &mut Ui, ed: &mut Ed, field: &str, value: &mut u32, min: u32) {
    let speed = (*value as f64 * 0.01).max(1.0);
    let r = ui.add_sized(
        [NUM_WIDTH, ui.spacing().interact_size.y],
        DragValue::new(value).speed(speed).range(min..=u32::MAX),
    );
    if r.changed() {
        ed.drag(field);
    }
}

pub fn numbers<const N: usize>(
    ui: &mut Ui,
    ed: &mut Ed,
    field: &str,
    v: &mut [f64; N],
    speed: f64,
) {
    for x in v.iter_mut() {
        drag_value(ui, ed, field, x, speed);
    }
}

pub fn integers<const N: usize>(ui: &mut Ui, ed: &mut Ed, field: &str, v: &mut [u32; N], min: u32) {
    for x in v.iter_mut() {
        integer(ui, ed, field, x, min);
    }
}

/// Casilla que activa un valor opcional; activado, muestra `edit`.
pub fn optional<T: Clone>(
    ui: &mut Ui,
    ed: &mut Ed,
    value: &mut Option<T>,
    default: T,
    edit: impl FnOnce(&mut Ui, &mut Ed, &mut T),
) {
    let mut on = value.is_some();
    if ui.checkbox(&mut on, "").changed() {
        *value = on.then(|| default.clone());
        ed.discrete();
    }
    if let Some(v) = value {
        edit(ui, ed, v);
    }
}

pub fn flag(ui: &mut Ui, ed: &mut Ed, value: &mut bool, text: &str) {
    if ui.checkbox(value, text).changed() {
        ed.discrete();
    }
}

/// Texto que se aplica al pulsar Intro o salir del campo, no con cada letra
/// (un nombre a medio escribir rompería las referencias).
///
/// Lo escrito se guarda en la memoria de egui mientras el campo tiene el foco;
/// en cuanto deja de tenerlo (aunque lo haya perdido sin dibujarse, como al
/// cambiar de objeto) se aplica la próxima vez que se dibuje.
pub fn text(ui: &mut Ui, ed: &mut Ed, id: Id, value: &mut String, hint: &str) -> bool {
    let edit_id = id.with("texto");
    let stored = ui.data(|d| d.get_temp::<String>(id));
    let mut buffer = stored.clone().unwrap_or_else(|| value.clone());
    let r = ui.add(
        TextEdit::singleline(&mut buffer)
            .id(edit_id)
            .hint_text(hint)
            .desired_width(ui.available_width().min(180.0)),
    );
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, buffer));
        return false;
    }
    if stored.is_some() || r.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
        let buffer = buffer.trim().to_string();
        if buffer != *value {
            *value = buffer;
            ed.discrete();
            return true;
        }
    }
    false
}

/// Texto opcional: vacío = sin valor.
pub fn opt_text(ui: &mut Ui, ed: &mut Ed, id: Id, value: &mut Option<String>, hint: &str) {
    let mut s = value.clone().unwrap_or_default();
    if text(ui, ed, id, &mut s, hint) {
        *value = (!s.is_empty()).then_some(s);
    }
}

/// Campo (expresión por punto, op_doc fields): se aplica como `text` y,
/// debajo, dice en rojo lo que no se entiende.
/// Campo (op_doc fields) como texto, con el botón que abre sus nodos.
/// `title` lo nombra en la ventana y `masks` son las del objeto.
pub fn field(ui: &mut Ui, ed: &mut Ed, id: Id, value: &mut modeleasy_core::Field, hint: &str, title: &str, masks: &[String]) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            text(ui, ed, id, &mut value.0, hint);
            crate::field_nodes::button(ui, id);
        });
        field_error(ui, Some(&*value));
    });
    crate::field_nodes::window(ui, ed, id, value, title, masks);
}

/// Campo opcional: vacío = sin campo.
pub fn opt_field(
    ui: &mut Ui,
    ed: &mut Ed,
    id: Id,
    value: &mut Option<modeleasy_core::Field>,
    hint: &str,
    title: &str,
    masks: &[String],
) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            let mut s = value.as_ref().map(|f| f.0.clone()).unwrap_or_default();
            if text(ui, ed, id, &mut s, hint) {
                *value = (!s.is_empty()).then_some(modeleasy_core::Field(s));
            }
            if value.is_some() {
                crate::field_nodes::button(ui, id);
            }
        });
        field_error(ui, value.as_ref());
    });
    if let Some(v) = value {
        crate::field_nodes::window(ui, ed, id, v, title, masks);
    }
}

fn field_error(ui: &mut Ui, value: Option<&modeleasy_core::Field>) {
    if let Some(Err(e)) = value.map(modeleasy_core::Field::check) {
        let color = ui.visuals().error_fg_color;
        ui.add(egui::Label::new(RichText::new(e).color(color).small()).wrap());
    }
}

/// Lista de textos separados por comas (etiquetas).
pub fn text_list(ui: &mut Ui, ed: &mut Ed, id: Id, value: &mut Vec<String>, hint: &str) {
    let mut s = value.join(", ");
    if text(ui, ed, id, &mut s, hint) {
        *value = s
            .split(',')
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
    }
}

/// Desplegable de nombres. `none` añade una opción sin valor.
pub fn choose(
    ui: &mut Ui,
    ed: &mut Ed,
    id: Id,
    value: &mut Option<String>,
    options: &[String],
    none: Option<&str>,
) {
    let shown = match value {
        Some(v) if options.contains(v) => v.clone(),
        Some(v) => format!("{v} (no existe)"),
        None => none.unwrap_or("—").to_string(),
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(shown)
        .width(ui.available_width().min(180.0))
        .show_ui(ui, |ui| {
            if let Some(label) = none {
                if ui.selectable_label(value.is_none(), label).clicked() && value.is_some() {
                    *value = None;
                    ed.discrete();
                }
            }
            for o in options {
                let on = value.as_deref() == Some(o.as_str());
                if ui.selectable_label(on, o).clicked() && !on {
                    *value = Some(o.clone());
                    ed.discrete();
                }
            }
        });
}

/// Desplegable de una enumeración (`(valor, texto)`).
pub fn choose_enum<T: PartialEq + Copy>(
    ui: &mut Ui,
    ed: &mut Ed,
    id: Id,
    value: &mut T,
    options: &[(T, &str)],
) {
    let shown = options
        .iter()
        .find(|(v, _)| v == value)
        .map_or("?", |(_, t)| *t);
    egui::ComboBox::from_id_salt(id)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for (v, t) in options {
                if ui.selectable_label(v == value, *t).clicked() && v != value {
                    *value = *v;
                    ed.discrete();
                }
            }
        });
}

/// Lista de puntos (2D o 3D) con botones para añadir y quitar.
pub fn points<const N: usize>(
    ui: &mut Ui,
    ed: &mut Ed,
    field: &str,
    pts: &mut Vec<[f64; N]>,
    axes: [&str; N],
) {
    let mut remove = None;
    let mut insert = None;
    egui::Grid::new(("puntos", ed.scope.clone(), field))
        .num_columns(N + 2)
        .spacing([4.0, 2.0])
        .show(ui, |ui| {
            ui.weak("");
            for a in axes {
                ui.weak(a);
            }
            ui.end_row();
            for (i, p) in pts.iter_mut().enumerate() {
                ui.weak(format!("{i}"));
                for x in p.iter_mut() {
                    drag_value(ui, ed, field, x, 0.01);
                }
                ui.horizontal(|ui| {
                    if ui
                        .small_button("+")
                        .on_hover_text("Insertar un punto detrás")
                        .clicked()
                    {
                        insert = Some(i);
                    }
                    if ui
                        .small_button("−")
                        .on_hover_text("Quitar el punto")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                });
                ui.end_row();
            }
        });
    if let Some(i) = insert {
        let p = pts[i];
        let next = pts.get(i + 1).copied().unwrap_or(p.map(|x| x + 0.1));
        let mut mid = [0.0; N];
        for k in 0..N {
            mid[k] = tidy((p[k] + next[k]) / 2.0);
        }
        pts.insert(i + 1, mid);
        ed.discrete();
    }
    if let Some(i) = remove {
        pts.remove(i);
        ed.discrete();
    }
    if pts.is_empty() && ui.small_button("Añadir punto").clicked() {
        pts.push([0.0; N]);
        ed.discrete();
    }
}

/// Color sRGB de la escena con el selector de egui.
pub fn color(ui: &mut Ui, ed: &mut Ed, field: &str, c: &mut modeleasy_core::Color) {
    let mut srgb = c.0.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    if ui.color_edit_button_srgb(&mut srgb).changed() {
        *c = modeleasy_core::Color(srgb.map(|x| x as f32 / 255.0));
        ed.drag(field);
    }
}

pub fn swatch(ui: &mut Ui, c: modeleasy_core::Color) {
    let [r, g, b] = c.0.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 3.0, Color32::from_rgb(r, g, b));
}

/// Botón pequeño con icono y explicación. Los iconos van en la fuente
/// monoespaciada (Hack), que tiene flechas y formas que la proporcional no tiene.
pub fn icon(ui: &mut Ui, enabled: bool, glyph: &str, hover: &str) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(glyph).monospace()).small(),
    )
    .on_hover_text(hover)
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo escrito en un campo que pierde el foco sin volver a dibujarse con él
    /// (se seleccionó otro objeto) se aplica la siguiente vez que se dibuja.
    #[test]
    fn text_commits_after_losing_focus_elsewhere() {
        let ctx = egui::Context::default();
        let id = Id::unique("campo");
        let mut value = "viejo".to_string();
        let run = |ctx: &egui::Context, value: &mut String| -> Ed {
            let mut ed = Ed::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                text(ui, &mut ed, id, value, "");
            });
            output.textures_delta.clear();
            ed
        };
        run(&ctx, &mut value);
        // Escribiendo: el texto vive en la memoria y aún no se aplica.
        ctx.memory_mut(|m| m.request_focus(id.with("texto")));
        ctx.data_mut(|d| d.insert_temp(id, "nuevo".to_string()));
        let ed = run(&ctx, &mut value);
        assert_eq!(value, "viejo");
        assert!(ed.commit().is_none());
        // Se suelta el foco fuera del campo: se aplica al dibujarlo otra vez.
        ctx.memory_mut(|m| m.stop_text_input());
        let ed = run(&ctx, &mut value);
        assert_eq!(value, "nuevo");
        assert_eq!(ed.commit(), Some(Commit::Discrete));
        // Y no se repite.
        assert!(run(&ctx, &mut value).commit().is_none());
    }
}
