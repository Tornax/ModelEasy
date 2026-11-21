//! Cámara orbital: gira alrededor de un punto, se desplaza y se acerca.

use glam::camera::rh::{proj::directx, view::look_at_mat4};
use glam::{Mat4, Vec2, Vec3};

const MAX_PITCH: f32 = 89.5;

#[derive(Clone, Debug, PartialEq)]
pub struct OrbitCamera {
    pub target: Vec3,
    /// Grados alrededor de Y; 0 = mirando desde +Z (el frente).
    pub yaw: f32,
    /// Grados sobre el horizonte.
    pub pitch: f32,
    pub distance: f32,
    /// Campo de visión vertical en grados.
    pub fov_y: f32,
    pub ortho: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        OrbitCamera {
            target: Vec3::new(0.0, 0.5, 0.0),
            yaw: 35.0,
            pitch: 22.0,
            distance: 4.0,
            fov_y: 40.0,
            ortho: false,
        }
    }
}

/// Vistas predefinidas (como las del teclado numérico de Blender).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Front,
    Back,
    Right,
    Left,
    Top,
    Bottom,
    Perspective,
}

impl OrbitCamera {
    /// Dirección del objetivo hacia la cámara.
    pub fn backward(&self) -> Vec3 {
        let (y, p) = (self.yaw.to_radians(), self.pitch.to_radians());
        Vec3::new(p.cos() * y.sin(), p.sin(), p.cos() * y.cos())
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.backward() * self.distance
    }

    pub fn view(&self) -> Mat4 {
        look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    /// Mitad de la altura visible a la distancia del objetivo.
    fn half_height(&self) -> f32 {
        self.distance * (self.fov_y.to_radians() * 0.5).tan()
    }

    fn clip_planes(&self, scene_radius: f32) -> (f32, f32) {
        let far = self.distance + scene_radius.max(1.0) * 4.0 + 100.0;
        if self.ortho {
            // La cámara ortográfica se aleja por detrás para no cortar la escena.
            (-far, far)
        } else {
            ((self.distance * 0.005).max(1e-4), far)
        }
    }

    /// Proyección con profundidad de 0 (cerca) a 1 (lejos), como espera wgpu.
    pub fn proj(&self, aspect: f32, scene_radius: f32) -> Mat4 {
        let (near, far) = self.clip_planes(scene_radius);
        if self.ortho {
            let h = self.half_height();
            directx::orthographic(-h * aspect, h * aspect, -h, h, near, far)
        } else {
            directx::perspective(self.fov_y.to_radians(), aspect, near, far)
        }
    }

    /// Gira la cámara; `delta` en grados.
    pub fn orbit(&mut self, delta: Vec2) {
        self.yaw = (self.yaw - delta.x).rem_euclid(360.0);
        self.pitch = (self.pitch + delta.y).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Desplaza el objetivo; `delta` en píxeles de una vista de `height` píxeles.
    pub fn pan(&mut self, delta: Vec2, height: f32) {
        let per_pixel = 2.0 * self.half_height() / height.max(1.0);
        let view = self.view();
        let right = view.row(0).truncate();
        let up = view.row(1).truncate();
        self.target += (-right * delta.x + up * delta.y) * per_pixel;
    }

    /// Acerca (factor < 1) o aleja (factor > 1).
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(1e-3, 1e5);
    }

    /// Encuadra una caja dejando un pequeño margen.
    pub fn frame(&mut self, lo: Vec3, hi: Vec3, aspect: f32) {
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(0.05);
        let half_v = self.fov_y.to_radians() * 0.5;
        let half_h = (half_v.tan() * aspect).atan();
        let half_fov = half_v.min(half_h);
        self.target = center;
        self.distance = radius * 1.15 / half_fov.sin();
    }

    pub fn set_preset(&mut self, preset: Preset) {
        let (yaw, pitch, ortho) = match preset {
            Preset::Front => (0.0, 0.0, true),
            Preset::Back => (180.0, 0.0, true),
            Preset::Right => (90.0, 0.0, true),
            Preset::Left => (270.0, 0.0, true),
            Preset::Top => (0.0, MAX_PITCH, true),
            Preset::Bottom => (0.0, -MAX_PITCH, true),
            Preset::Perspective => (35.0, 22.0, false),
        };
        self.yaw = yaw;
        self.pitch = pitch;
        self.ortho = ortho;
    }

    /// Mira por una cámara guardada (en perspectiva).
    pub fn look_through(&mut self, c: &modeleasy_core::Camera) {
        let target = glam::DVec3::from_array(c.target);
        let back = glam::DVec3::from_array(c.position) - target;
        let b = back.normalize_or_zero();
        self.target = target.as_vec3();
        self.distance = (back.length() as f32).max(1e-3);
        self.pitch = (b.y.clamp(-1.0, 1.0).asin().to_degrees() as f32).clamp(-MAX_PITCH, MAX_PITCH);
        if b.x.abs() + b.z.abs() > 1e-9 {
            self.yaw = (b.x.atan2(b.z).to_degrees() as f32).rem_euclid(360.0);
        }
        self.fov_y = c.fov as f32;
        self.ortho = false;
    }

    /// La vista actual como cámara guardada.
    pub fn to_saved(&self, name: &str) -> modeleasy_core::Camera {
        let round = |v: Vec3| v.as_dvec3().to_array().map(|x| (x * 1000.0).round() / 1000.0);
        let mut c = modeleasy_core::Camera::new(name, round(self.eye()), round(self.target));
        c.fov = (self.fov_y as f64).round();
        c
    }

    /// Rayo (origen, dirección) que pasa por un punto de la vista; `ndc` de -1 a 1 con Y arriba.
    pub fn ray(&self, ndc: Vec2, aspect: f32) -> (Vec3, Vec3) {
        let inv = (self.proj(aspect, 0.0) * self.view()).inverse();
        let near = inv.project_point3(ndc.extend(0.0));
        let far = inv.project_point3(ndc.extend(1.0));
        (near, (far - near).normalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_looks_from_front_right_above() {
        let c = OrbitCamera::default();
        let e = c.eye() - c.target;
        assert!(e.x > 0.0 && e.y > 0.0 && e.z > 0.0, "{e}");
        assert!((e.length() - c.distance).abs() < 1e-4);
    }

    #[test]
    fn framed_box_fits_in_view() {
        for ortho in [false, true] {
            for aspect in [0.5, 1.0, 2.0] {
                let mut c = OrbitCamera {
                    ortho,
                    ..OrbitCamera::default()
                };
                let (lo, hi) = (Vec3::new(-1.0, 0.0, -0.5), Vec3::new(3.0, 2.0, 0.5));
                c.frame(lo, hi, aspect);
                let m = c.proj(aspect, 4.0) * c.view();
                for i in 0..8 {
                    let p = Vec3::new(
                        if i & 1 == 0 { lo.x } else { hi.x },
                        if i & 2 == 0 { lo.y } else { hi.y },
                        if i & 4 == 0 { lo.z } else { hi.z },
                    );
                    let q = m.project_point3(p);
                    assert!(
                        q.x.abs() <= 1.0 && q.y.abs() <= 1.0,
                        "{ortho} {aspect} {p} -> {q}"
                    );
                    assert!((0.0..=1.0).contains(&q.z), "{ortho} {p} -> {q}");
                }
            }
        }
    }

    #[test]
    fn center_ray_hits_target() {
        for ortho in [false, true] {
            let c = OrbitCamera {
                ortho,
                ..OrbitCamera::default()
            };
            let (o, d) = c.ray(Vec2::ZERO, 1.5);
            let closest = o + d * (c.target - o).dot(d);
            assert!((closest - c.target).length() < 1e-3, "{ortho}: {closest}");
            assert!(d.dot(-c.backward()) > 0.999);
        }
    }

    #[test]
    fn presets_and_orbit_limits() {
        let mut c = OrbitCamera::default();
        c.set_preset(Preset::Right);
        assert!((c.backward() - Vec3::X).length() < 1e-5);
        c.orbit(Vec2::new(0.0, 500.0));
        assert_eq!(c.pitch, MAX_PITCH);
        // Arriba del todo la vista sigue siendo válida.
        assert!(c.view().is_finite());
    }

    #[test]
    fn pan_moves_target_in_view_plane() {
        let mut c = OrbitCamera::default();
        c.set_preset(Preset::Front);
        let before = c.target;
        c.pan(Vec2::new(-100.0, 0.0), 500.0);
        let moved = c.target - before;
        assert!(
            moved.x > 0.0 && moved.y.abs() < 1e-5 && moved.z.abs() < 1e-5,
            "{moved}"
        );
    }

    #[test]
    fn saved_cameras_round_trip() {
        let mut c = OrbitCamera { yaw: 210.0, pitch: -15.0, distance: 6.5, fov_y: 30.0, ..OrbitCamera::default() };
        let saved = c.to_saved("vista");
        assert_eq!(saved.fov, 30.0);
        let mut other = OrbitCamera { ortho: true, ..OrbitCamera::default() };
        other.look_through(&saved);
        assert!(!other.ortho);
        assert!((other.eye() - c.eye()).length() < 2e-3, "{} {}", other.eye(), c.eye());
        assert!((other.yaw - c.yaw).abs() < 0.05 && (other.pitch - c.pitch).abs() < 0.05);
        c.target = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(c.to_saved("x").target, [1.0, 2.0, 3.0]);
    }
}
