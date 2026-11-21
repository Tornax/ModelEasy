//! Gizmos para mover, girar y escalar el objeto seleccionado en el visor.
//!
//! Se dibujan con el pintor de egui encima de la imagen del visor, a tamaño
//! constante en pantalla, en el centro de la malla del objeto (el pivote):
//! girar y escalar lo dejan quieto ajustando la posición. Mover y girar usan
//! los ejes del mundo; escalar, los del objeto (la escala es local). El
//! resultado es la transformación local del objeto tal como se guarda en el JSON.

use eframe::egui::{self, Color32, Pos2, Shape, Stroke};
use glam::{DMat4, DQuat, DVec3, Mat4, Vec2};
use modeleasy_core::{euler_quat, quat_to_euler};

use crate::camera::OrbitCamera;

/// Longitud de los ejes en píxeles.
const SIZE_PX: f64 = 95.0;
/// Distancia en píxeles para agarrar un asa.
const GRAB_PX: f32 = 8.0;
const ROTATE_SNAP_DEG: f64 = 15.0;
const SCALE_SNAP: f64 = 0.1;
const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(232, 70, 70),
    Color32::from_rgb(120, 205, 80),
    Color32::from_rgb(80, 140, 245),
];
const ACTIVE: Color32 = Color32::from_rgb(255, 214, 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Move,
    Rotate,
    Scale,
}

impl Mode {
    pub fn label(self) -> (&'static str, &'static str) {
        match self {
            Mode::Move => ("Mover", "W"),
            Mode::Rotate => ("Girar", "E"),
            Mode::Scale => ("Escalar", "R"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// Un eje: mover o escalar en esa dirección.
    Axis(usize),
    /// El plano perpendicular a un eje (mover en los otros dos).
    Plane(usize),
    /// Centro: mover en el plano de la vista o escalar por igual.
    Center,
    /// Anillo de giro alrededor de un eje.
    Ring(usize),
}

/// Transformación local de un objeto, como en el JSON.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trs {
    pub position: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
}

/// Pasa de coordenadas del mundo a la pantalla y al revés.
pub struct Projector<'a> {
    camera: &'a OrbitCamera,
    rect: egui::Rect,
    view_proj: Mat4,
    aspect: f32,
}

impl<'a> Projector<'a> {
    pub fn new(camera: &'a OrbitCamera, rect: egui::Rect, scene_radius: f32) -> Self {
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        Projector {
            camera,
            rect,
            view_proj: camera.proj(aspect, scene_radius) * camera.view(),
            aspect,
        }
    }

    /// Punto de la pantalla; None si queda detrás de la cámara.
    pub fn to_screen(&self, p: DVec3) -> Option<Pos2> {
        let clip = self.view_proj * p.as_vec3().extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Pos2::new(
            self.rect.left() + (ndc.x + 1.0) * 0.5 * self.rect.width(),
            self.rect.top() + (1.0 - ndc.y) * 0.5 * self.rect.height(),
        ))
    }

    /// Rayo (origen, dirección) del ratón.
    pub fn ray(&self, pos: Pos2) -> (DVec3, DVec3) {
        let ndc = Vec2::new(
            (pos.x - self.rect.left()) / self.rect.width() * 2.0 - 1.0,
            1.0 - (pos.y - self.rect.top()) / self.rect.height() * 2.0,
        );
        let (o, d) = self.camera.ray(ndc, self.aspect);
        (o.as_dvec3(), d.as_dvec3())
    }

    /// Metros por píxel a la profundidad de `p`.
    pub fn world_per_pixel(&self, p: DVec3) -> f64 {
        let half_fov = (self.camera.fov_y as f64).to_radians() * 0.5;
        let depth = if self.camera.ortho {
            self.camera.distance as f64
        } else {
            (p - self.camera.eye().as_dvec3())
                .dot(-self.camera.backward().as_dvec3())
                .max(1e-4)
        };
        2.0 * depth * half_fov.tan() / self.rect.height().max(1.0) as f64
    }

    /// Dirección hacia la cámara desde `p`.
    fn toward_eye(&self, p: DVec3) -> DVec3 {
        if self.camera.ortho {
            self.camera.backward().as_dvec3()
        } else {
            (self.camera.eye().as_dvec3() - p).normalize_or_zero()
        }
    }
}

/// Posición y ejes del gizmo en un fotograma.
#[derive(Clone, Copy, Debug)]
pub struct Gizmo {
    pub origin: DVec3,
    /// Ejes unitarios: los del mundo o, al escalar, los del objeto.
    pub axes: [DVec3; 3],
    /// Longitud de los ejes en metros.
    pub size: f64,
}

fn other_axes(i: usize) -> (usize, usize) {
    ((i + 1) % 3, (i + 2) % 3)
}

pub(crate) fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t).distance(p)
}

fn inside_convex(p: Pos2, poly: &[Pos2]) -> bool {
    let n = poly.len();
    let mut sign = 0.0f32;
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let c = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if c.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

impl Gizmo {
    /// `pivot`: centro del gizmo en coordenadas de la malla.
    pub fn new(mode: Mode, world: DMat4, pivot: DVec3, proj: &Projector) -> Gizmo {
        let origin = world.transform_point3(pivot);
        let axes = match mode {
            Mode::Scale => [world.x_axis, world.y_axis, world.z_axis]
                .map(|a| a.truncate().normalize_or_zero()),
            _ => [DVec3::X, DVec3::Y, DVec3::Z],
        };
        let axes = if axes.contains(&DVec3::ZERO) {
            [DVec3::X, DVec3::Y, DVec3::Z]
        } else {
            axes
        };
        Gizmo {
            origin,
            axes,
            size: SIZE_PX * proj.world_per_pixel(origin),
        }
    }

    fn plane_quad(&self, i: usize) -> [DVec3; 4] {
        let (j, k) = other_axes(i);
        let (u, v) = (self.axes[j] * self.size, self.axes[k] * self.size);
        let (a, b) = (0.25, 0.45);
        [
            self.origin + u * a + v * a,
            self.origin + u * b + v * a,
            self.origin + u * b + v * b,
            self.origin + u * a + v * b,
        ]
    }

    fn ring(&self, i: usize) -> Vec<DVec3> {
        let (j, k) = other_axes(i);
        let r = self.size * 0.9;
        (0..=64)
            .map(|s| {
                let t = s as f64 / 64.0 * std::f64::consts::TAU;
                self.origin + (self.axes[j] * t.cos() + self.axes[k] * t.sin()) * r
            })
            .collect()
    }

    /// Asa bajo el puntero, si la hay.
    pub fn pick(&self, mode: Mode, proj: &Projector, pointer: Pos2) -> Option<Handle> {
        let center = proj.to_screen(self.origin)?;
        if mode != Mode::Rotate && center.distance(pointer) < GRAB_PX + 3.0 {
            return Some(Handle::Center);
        }
        let mut best: Option<(f32, Handle)> = None;
        let mut consider = |d: f32, h: Handle| {
            if d < GRAB_PX && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, h));
            }
        };
        match mode {
            Mode::Move | Mode::Scale => {
                for i in 0..3 {
                    let a = proj.to_screen(self.origin + self.axes[i] * self.size * 0.15);
                    let b = proj.to_screen(self.origin + self.axes[i] * self.size * 1.08);
                    if let (Some(a), Some(b)) = (a, b) {
                        consider(segment_distance(pointer, a, b), Handle::Axis(i));
                    }
                }
                if mode == Mode::Move && best.is_none() {
                    for i in 0..3 {
                        let quad: Option<Vec<Pos2>> =
                            self.plane_quad(i).iter().map(|p| proj.to_screen(*p)).collect();
                        if quad.is_some_and(|q| inside_convex(pointer, &q)) {
                            return Some(Handle::Plane(i));
                        }
                    }
                }
            }
            Mode::Rotate => {
                for i in 0..3 {
                    let pts: Option<Vec<Pos2>> =
                        self.ring(i).iter().map(|p| proj.to_screen(*p)).collect();
                    if let Some(pts) = pts {
                        let d = pts
                            .windows(2)
                            .map(|w| segment_distance(pointer, w[0], w[1]))
                            .fold(f32::INFINITY, f32::min);
                        consider(d, Handle::Ring(i));
                    }
                }
            }
        }
        best.map(|(_, h)| h)
    }

    pub fn paint(
        &self,
        mode: Mode,
        proj: &Projector,
        painter: &egui::Painter,
        hovered: Option<Handle>,
    ) {
        let Some(center) = proj.to_screen(self.origin) else {
            return;
        };
        let color = |h: Handle, base: Color32| if hovered == Some(h) { ACTIVE } else { base };
        match mode {
            Mode::Move | Mode::Scale => {
                if mode == Mode::Move {
                    for (i, base) in AXIS_COLORS.iter().enumerate() {
                        let quad: Option<Vec<Pos2>> =
                            self.plane_quad(i).iter().map(|p| proj.to_screen(*p)).collect();
                        if let Some(q) = quad {
                            let c = color(Handle::Plane(i), *base);
                            painter.add(Shape::convex_polygon(
                                q,
                                c.gamma_multiply(0.35),
                                Stroke::new(1.0, c),
                            ));
                        }
                    }
                }
                // Primero los ejes que se alejan, para que los cercanos queden encima.
                let mut order = [0, 1, 2];
                let toward = proj.toward_eye(self.origin);
                order.sort_by(|&a, &b| self.axes[a].dot(toward).total_cmp(&self.axes[b].dot(toward)));
                for i in order {
                    let c = color(Handle::Axis(i), AXIS_COLORS[i]);
                    let from = proj.to_screen(self.origin + self.axes[i] * self.size * 0.15);
                    let to = proj.to_screen(self.origin + self.axes[i] * self.size);
                    let (Some(from), Some(to)) = (from, to) else {
                        continue;
                    };
                    painter.line_segment([from, to], Stroke::new(2.5, c));
                    let dir = (to - from).normalized();
                    if mode == Mode::Move {
                        let tip = to + dir * 14.0;
                        let side = egui::vec2(-dir.y, dir.x) * 5.5;
                        painter.add(Shape::convex_polygon(
                            vec![tip, to + side, to - side],
                            c,
                            Stroke::NONE,
                        ));
                    } else {
                        painter.rect_filled(
                            egui::Rect::from_center_size(to + dir * 4.0, egui::vec2(9.0, 9.0)),
                            1.0,
                            c,
                        );
                    }
                }
                let c = color(Handle::Center, Color32::from_gray(235));
                if mode == Mode::Move {
                    painter.circle_stroke(center, GRAB_PX + 1.0, Stroke::new(2.0, c));
                } else {
                    painter.rect_stroke(
                        egui::Rect::from_center_size(center, egui::vec2(16.0, 16.0)),
                        1.0,
                        Stroke::new(2.0, c),
                        egui::StrokeKind::Middle,
                    );
                }
            }
            Mode::Rotate => {
                let toward = proj.toward_eye(self.origin);
                for (i, base) in AXIS_COLORS.iter().enumerate() {
                    let c = color(Handle::Ring(i), *base);
                    let pts = self.ring(i);
                    for w in pts.windows(2) {
                        let (Some(a), Some(b)) = (proj.to_screen(w[0]), proj.to_screen(w[1]))
                        else {
                            continue;
                        };
                        // La mitad de atrás del anillo, más tenue.
                        let front = ((w[0] + w[1]) * 0.5 - self.origin).dot(toward) >= 0.0;
                        let stroke = if front {
                            Stroke::new(2.5, c)
                        } else {
                            Stroke::new(1.5, c.gamma_multiply(0.35))
                        };
                        painter.line_segment([a, b], stroke);
                    }
                }
                painter.circle_filled(center, 3.0, Color32::from_gray(235));
            }
        }
    }
}

/// Punto de la recta `o + a·t` más cercano al rayo; devuelve t.
fn axis_param(o: DVec3, a: DVec3, ray_o: DVec3, ray_d: DVec3) -> Option<f64> {
    let b = a.dot(ray_d);
    let denom = 1.0 - b * b;
    if denom < 1e-4 {
        return None;
    }
    let w = o - ray_o;
    Some((b * ray_d.dot(w) - a.dot(w)) / denom)
}

fn plane_hit(o: DVec3, n: DVec3, ray_o: DVec3, ray_d: DVec3) -> Option<DVec3> {
    let den = ray_d.dot(n);
    if den.abs() < 1e-6 {
        return None;
    }
    let s = (o - ray_o).dot(n) / den;
    (s > 0.0).then(|| ray_o + ray_d * s)
}

fn snap(x: f64, step: f64) -> f64 {
    (x / step).round() * step
}

/// Limpia el ruido de coma flotante (como los campos del inspector).
pub(crate) fn tidy(x: f64) -> f64 {
    let r = (x * 1e6).round() / 1e6;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// De las dos ternas de Euler equivalentes (y de sus vueltas de 360°), la más
/// cercana a `near`, para que los números no salten al girar.
fn closest_euler(e: [f64; 3], near: [f64; 3]) -> [f64; 3] {
    let wrap = |x: f64, target: f64| x + ((target - x) / 360.0).round() * 360.0;
    let alt = [e[0] + 180.0, 180.0 - e[1], e[2] + 180.0];
    let fit = |c: [f64; 3]| -> ([f64; 3], f64) {
        let v = [0, 1, 2].map(|i| wrap(c[i], near[i]));
        let d = (0..3).map(|i| (v[i] - near[i]).abs()).sum();
        (v, d)
    };
    let (a, da) = fit(e);
    let (b, db) = fit(alt);
    if db + 1e-9 < da {
        b
    } else {
        a
    }
}

/// Un arrastre en curso.
#[derive(Clone, Debug)]
pub struct Drag {
    pub mode: Mode,
    pub handle: Handle,
    start: Trs,
    /// Matriz de los padres (mundo ← espacio del padre).
    parent: DMat4,
    /// Pivote en coordenadas de la malla (queda quieto al girar y escalar).
    pivot: DVec3,
    gizmo: Gizmo,
    start_pointer: Pos2,
    /// Parámetro sobre el eje o punto del plano al empezar.
    start_param: f64,
    start_hit: DVec3,
}

impl Drag {
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        mode: Mode,
        handle: Handle,
        gizmo: Gizmo,
        start: Trs,
        parent: DMat4,
        pivot: DVec3,
        proj: &Projector,
        pointer: Pos2,
    ) -> Option<Drag> {
        let (ro, rd) = proj.ray(pointer);
        let mut drag = Drag {
            mode,
            handle,
            start,
            parent,
            pivot,
            gizmo,
            start_pointer: pointer,
            start_param: 0.0,
            start_hit: gizmo.origin,
        };
        match handle {
            Handle::Axis(i) => {
                drag.start_param = axis_param(gizmo.origin, gizmo.axes[i], ro, rd)?;
                if mode == Mode::Scale && drag.start_param.abs() < gizmo.size * 0.05 {
                    return None;
                }
            }
            Handle::Plane(i) => drag.start_hit = plane_hit(gizmo.origin, gizmo.axes[i], ro, rd)?,
            Handle::Center if mode == Mode::Move => {
                drag.start_hit = plane_hit(gizmo.origin, proj.toward_eye(gizmo.origin), ro, rd)?
            }
            Handle::Center => {}
            Handle::Ring(i) => {
                drag.start_hit = plane_hit(gizmo.origin, gizmo.axes[i], ro, rd)
                    .unwrap_or(gizmo.origin)
            }
        }
        Some(drag)
    }

    /// Transformación local al empezar el arrastre.
    pub fn start(&self) -> Trs {
        self.start
    }

    /// Transformación local con el puntero en `pointer`. `snap` es el paso de
    /// la rejilla si se ajusta (Ctrl).
    pub fn update(&self, proj: &Projector, pointer: Pos2, snap_step: Option<f64>) -> Trs {
        let (ro, rd) = proj.ray(pointer);
        let g = &self.gizmo;
        let mut out = self.start;
        match (self.mode, self.handle) {
            (Mode::Move, handle) => {
                let (moved, snapped): (Option<DVec3>, Vec<usize>) = match handle {
                    Handle::Axis(i) => (
                        axis_param(g.origin, g.axes[i], ro, rd)
                            .map(|t| g.origin + g.axes[i] * (t - self.start_param)),
                        vec![i],
                    ),
                    Handle::Plane(i) => {
                        let (j, k) = other_axes(i);
                        (
                            plane_hit(g.origin, g.axes[i], ro, rd)
                                .map(|h| g.origin + h - self.start_hit),
                            vec![j, k],
                        )
                    }
                    _ => (
                        plane_hit(g.origin, proj.toward_eye(g.origin), ro, rd)
                            .map(|h| g.origin + h - self.start_hit),
                        vec![0, 1, 2],
                    ),
                };
                if let Some(moved) = moved {
                    // Se mueve el origen del objeto lo mismo que el pivote; la
                    // rejilla ajusta el origen (suele estar en el suelo).
                    let mut target = self.parent.transform_point3(DVec3::from(self.start.position)) + moved - g.origin;
                    if let Some(step) = snap_step {
                        for i in snapped {
                            target[i] = snap(target[i], step);
                        }
                    }
                    let local = self.parent.inverse().transform_point3(target);
                    out.position = local.to_array().map(tidy);
                }
            }
            (Mode::Rotate, Handle::Ring(i)) => {
                let axis = g.axes[i];
                let mut angle = match plane_hit(g.origin, axis, ro, rd) {
                    Some(hit) if proj.toward_eye(g.origin).dot(axis).abs() > 0.08 => {
                        let (v0, v1) = (self.start_hit - g.origin, hit - g.origin);
                        v0.cross(v1).dot(axis).atan2(v0.dot(v1))
                    }
                    // Anillo de canto: el giro sigue al movimiento horizontal.
                    _ => ((pointer.x - self.start_pointer.x) as f64 * 0.5).to_radians(),
                };
                if snap_step.is_some() {
                    angle = snap(angle.to_degrees(), ROTATE_SNAP_DEG).to_radians();
                }
                let (_, q_parent, _) = self.parent.to_scale_rotation_translation();
                let q_start = euler_quat(self.start.rotation);
                let q = q_parent.inverse() * DQuat::from_axis_angle(axis, angle) * q_parent * q_start;
                out.rotation = closest_euler(quat_to_euler(q), self.start.rotation).map(tidy);
                out.position = self.keep_pivot(euler_quat(out.rotation), out.scale);
            }
            (Mode::Scale, Handle::Axis(i)) => {
                if let Some(t) = axis_param(g.origin, g.axes[i], ro, rd) {
                    let mut factor = t / self.start_param;
                    if snap_step.is_some() {
                        factor = snap(factor, SCALE_SNAP);
                    }
                    out.scale[i] = safe_scale(self.start.scale[i] * factor);
                    out.position = self.keep_pivot(euler_quat(out.rotation), out.scale);
                }
            }
            (Mode::Scale, _) => {
                if let Some(center) = proj.to_screen(g.origin) {
                    let d0 = self.start_pointer.distance(center).max(1.0);
                    let mut factor = (pointer.distance(center) / d0) as f64;
                    if snap_step.is_some() {
                        factor = snap(factor, SCALE_SNAP);
                    }
                    out.scale = self.start.scale.map(|s| safe_scale(s * factor));
                    out.position = self.keep_pivot(euler_quat(out.rotation), out.scale);
                }
            }
            _ => {}
        }
        out
    }

    /// Posición con la que el pivote queda donde estaba al empezar con el
    /// nuevo giro y la nueva escala (local = T·R·S).
    fn keep_pivot(&self, rotation: DQuat, scale: [f64; 3]) -> [f64; 3] {
        let at = |q: DQuat, s: [f64; 3]| q * (self.pivot * DVec3::from(s));
        let start = at(euler_quat(self.start.rotation), self.start.scale);
        (DVec3::from(self.start.position) + start - at(rotation, scale)).to_array().map(tidy)
    }
}

/// Una escala nula aplastaría el objeto (y no se podría deshacer arrastrando).
fn safe_scale(s: f64) -> f64 {
    let s = tidy(s);
    if s.abs() < 1e-3 {
        1e-3_f64.copysign(if s == 0.0 { 1.0 } else { s })
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Preset;

    fn setup(preset: Preset) -> (OrbitCamera, egui::Rect) {
        let mut cam = OrbitCamera::default();
        cam.set_preset(preset);
        cam.target = glam::Vec3::ZERO;
        cam.distance = 10.0;
        (cam, egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)))
    }

    const START: Trs = Trs {
        position: [0.0; 3],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };

    #[test]
    fn drag_x_axis_from_the_front_moves_along_x() {
        let (cam, rect) = setup(Preset::Front);
        let proj = Projector::new(&cam, rect, 1.0);
        let g = Gizmo::new(Mode::Move, DMat4::IDENTITY, DVec3::ZERO, &proj);
        let tip = proj.to_screen(g.origin + DVec3::X * g.size * 0.8).unwrap();
        assert_eq!(g.pick(Mode::Move, &proj, tip), Some(Handle::Axis(0)));
        let drag = Drag::begin(Mode::Move, Handle::Axis(0), g, START, DMat4::IDENTITY, DVec3::ZERO, &proj, tip)
            .unwrap();
        // 100 píxeles a la derecha.
        let moved = drag.update(&proj, tip + egui::vec2(100.0, 30.0), None);
        let expected = 100.0 * proj.world_per_pixel(DVec3::ZERO);
        assert!((moved.position[0] - expected).abs() < 1e-3, "{moved:?}");
        assert_eq!(moved.position[1], 0.0);
        // Con ajuste, a la rejilla.
        let snapped = drag.update(&proj, tip + egui::vec2(100.0, 0.0), Some(0.5));
        assert_eq!(snapped.position[0], snap(expected, 0.5));
    }

    #[test]
    fn move_is_relative_to_the_parent() {
        let (cam, rect) = setup(Preset::Front);
        let proj = Projector::new(&cam, rect, 1.0);
        // Padre desplazado y escalado ×2: un metro en el mundo es medio en local.
        let parent = DMat4::from_scale_rotation_translation(
            DVec3::splat(2.0),
            DQuat::IDENTITY,
            DVec3::new(1.0, 0.0, 0.0),
        );
        let world = parent * DMat4::IDENTITY;
        let g = Gizmo::new(Mode::Move, world, DVec3::ZERO, &proj);
        let p0 = proj.to_screen(g.origin + DVec3::Y * g.size * 0.8).unwrap();
        let drag = Drag::begin(Mode::Move, Handle::Axis(1), g, START, parent, DVec3::ZERO, &proj, p0).unwrap();
        let wpp = proj.world_per_pixel(g.origin);
        let out = drag.update(&proj, p0 + egui::vec2(0.0, -(1.0 / wpp) as f32), None);
        assert!((out.position[1] - 0.5).abs() < 1e-3, "{out:?}");
        assert!(out.position[0].abs() < 1e-9);
    }

    #[test]
    fn ring_rotates_about_world_axis() {
        let (cam, rect) = setup(Preset::Top);
        let proj = Projector::new(&cam, rect, 1.0);
        let g = Gizmo::new(Mode::Rotate, DMat4::IDENTITY, DVec3::ZERO, &proj);
        // Desde arriba, el anillo de Y es un círculo: de +X a -Z son 90° alrededor de Y.
        let r = g.size * 0.9;
        let a = proj.to_screen(DVec3::X * r).unwrap();
        assert_eq!(g.pick(Mode::Rotate, &proj, a), Some(Handle::Ring(1)));
        let drag = Drag::begin(Mode::Rotate, Handle::Ring(1), g, START, DMat4::IDENTITY, DVec3::ZERO, &proj, a)
            .unwrap();
        let b = proj.to_screen(-DVec3::Z * r).unwrap();
        let out = drag.update(&proj, b, None);
        assert!((out.rotation[1] - 90.0).abs() < 1.0, "{out:?}");
        let snapped = drag.update(&proj, b + egui::vec2(3.0, 0.0), Some(1.0));
        assert_eq!(snapped.rotation[1] % 15.0, 0.0, "{snapped:?}");
    }

    #[test]
    fn scale_axis_and_uniform() {
        let (cam, rect) = setup(Preset::Front);
        let proj = Projector::new(&cam, rect, 1.0);
        let g = Gizmo::new(Mode::Scale, DMat4::IDENTITY, DVec3::ZERO, &proj);
        let p0 = proj.to_screen(g.origin + DVec3::X * g.size).unwrap();
        let drag = Drag::begin(Mode::Scale, Handle::Axis(0), g, START, DMat4::IDENTITY, DVec3::ZERO, &proj, p0)
            .unwrap();
        let p1 = proj.to_screen(g.origin + DVec3::X * g.size * 2.0).unwrap();
        let out = drag.update(&proj, p1, None);
        assert!((out.scale[0] - 2.0).abs() < 1e-3 && out.scale[1] == 1.0, "{out:?}");

        let c = proj.to_screen(g.origin).unwrap();
        let p0 = c + egui::vec2(40.0, 0.0);
        let drag = Drag::begin(Mode::Scale, Handle::Center, g, START, DMat4::IDENTITY, DVec3::ZERO, &proj, p0)
            .unwrap();
        let out = drag.update(&proj, c + egui::vec2(20.0, 0.0), None);
        assert!(out.scale.iter().all(|s| (s - 0.5).abs() < 1e-6), "{out:?}");
    }

    #[test]
    fn euler_stays_close_to_start() {
        let e = closest_euler([-170.0, 0.0, 0.0], [175.0, 0.0, 0.0]);
        assert!((e[0] - 190.0).abs() < 1e-9, "{e:?}");
    }

    #[test]
    fn rotate_and_scale_keep_the_pivot_still() {
        let (cam, rect) = setup(Preset::Top);
        let proj = Projector::new(&cam, rect, 1.0);
        // Malla con el centro en (1, 0, 0): el gizmo está ahí.
        let pivot = DVec3::X;
        let g = Gizmo::new(Mode::Rotate, DMat4::IDENTITY, pivot, &proj);
        assert!((g.origin - pivot).length() < 1e-12);
        let r = g.size * 0.9;
        let a = proj.to_screen(pivot + DVec3::X * r).unwrap();
        let drag = Drag::begin(Mode::Rotate, Handle::Ring(1), g, START, DMat4::IDENTITY, pivot, &proj, a).unwrap();
        let out = drag.update(&proj, proj.to_screen(pivot - DVec3::Z * r).unwrap(), Some(1.0));
        assert!((out.rotation[1] - 90.0).abs() < 1e-6, "{out:?}");
        // El pivote sigue en (1, 0, 0) en el mundo.
        let m = DMat4::from_scale_rotation_translation(
            DVec3::from(out.scale),
            euler_quat(out.rotation),
            DVec3::from(out.position),
        );
        assert!((m.transform_point3(pivot) - pivot).length() < 1e-6, "{out:?}");

        let g = Gizmo::new(Mode::Scale, DMat4::IDENTITY, pivot, &proj);
        let c = proj.to_screen(g.origin).unwrap();
        let drag = Drag::begin(Mode::Scale, Handle::Center, g, START, DMat4::IDENTITY, pivot, &proj, c + egui::vec2(40.0, 0.0))
            .unwrap();
        let out = drag.update(&proj, c + egui::vec2(80.0, 0.0), None);
        assert!((out.scale[0] - 2.0).abs() < 1e-6 && (out.position[0] + 1.0).abs() < 1e-6, "{out:?}");
    }
}
