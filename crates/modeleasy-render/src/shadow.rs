//! Sombras y oclusión de las vistas rápidas con entorno:
//! - la luz dominante del cielo (`environment::Sun`) proyecta sombras con un
//!   mapa de profundidad visto desde ella y PCSS: el filtro crece con la
//!   distancia al bloqueador y el tamaño de la luz (penumbra);
//! - oclusión ambiente en el espacio de la pantalla (SSAO) a partir de la
//!   profundidad de la vista, suelo incluido.

use glam::{DMat4, DVec3};
use modeleasy_core::AlphaMode;
use modeleasy_geom::texture::TextureImage;

use crate::preview::{look_to, Camera, Tri};

/// Lado del mapa de sombras en píxeles.
const SIZE: usize = 2048;

/// Disco de Poisson de 16 puntos (radio 1), para buscar y filtrar.
const POISSON: [[f64; 2]; 16] = [
    [-0.942, -0.399],
    [0.946, -0.769],
    [-0.094, -0.929],
    [0.345, 0.294],
    [-0.916, 0.458],
    [-0.815, -0.879],
    [-0.383, 0.277],
    [0.975, 0.756],
    [0.443, -0.975],
    [0.537, -0.474],
    [-0.265, -0.419],
    [0.792, 0.191],
    [-0.242, 0.997],
    [-0.814, 0.914],
    [0.200, 0.786],
    [0.144, 0.141],
];

/// Giro (en radianes) que cambia de píxel a píxel sin patrones visibles
/// («interleaved gradient noise»): reparte el ruido del filtro.
fn noise_angle(x: u32, y: u32) -> f64 {
    let v = (52.982_918 * (0.067_110_56 * x as f64 + 0.005_837_15 * y as f64).fract()).fract();
    v * std::f64::consts::TAU
}

/// Profundidades de la escena vistas desde la luz.
pub(crate) struct ShadowMap {
    view: DMat4,
    /// Esquina (x, y) del mapa en el espacio de la luz.
    origin: [f64; 2],
    /// Metros por píxel.
    texel: f64,
    /// Distancia a la luz de lo más cercano de cada píxel (INFINITY = nada).
    depth: Vec<f32>,
    /// Lo más cercano a la luz de toda la escena.
    nearest: f64,
    /// Tangente del radio angular de la luz.
    spread: f64,
}

impl ShadowMap {
    /// Proyecta lo que hace sombra (lo que no se mezcla; lo recortado según
    /// su alfa) desde la dirección `to_light`. None si no hay nada.
    pub(crate) fn build(tris: &[Tri], textures: &[TextureImage], to_light: DVec3, radius: f64) -> Option<ShadowMap> {
        let casters: Vec<&Tri> = tris.iter().filter(|t| !t.blends()).collect();
        if casters.is_empty() {
            return None;
        }
        let forward = -to_light.normalize();
        let up = if forward.y.abs() > 0.99 { DVec3::Z } else { DVec3::Y };
        let view = look_to(DVec3::ZERO, forward, up);
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for t in &casters {
            for p in t.p {
                let q = view.transform_point3(p);
                lo = lo.min(q);
                hi = hi.max(q);
            }
        }
        let extent = (hi.x - lo.x).max(hi.y - lo.y).max(1e-6) * 1.02;
        let texel = extent / SIZE as f64;
        let origin = [(lo.x + hi.x - extent) / 2.0, (lo.y + hi.y - extent) / 2.0];
        let mut map = ShadowMap {
            view,
            origin,
            texel,
            depth: vec![f32::INFINITY; SIZE * SIZE],
            nearest: -hi.z,
            spread: radius.tan(),
        };
        for t in casters {
            map.draw(t, textures);
        }
        Some(map)
    }

    /// (x, y) en píxeles del mapa y distancia a la luz.
    fn project(&self, p: DVec3) -> [f64; 3] {
        let q = self.view.transform_point3(p);
        [(q.x - self.origin[0]) / self.texel, (q.y - self.origin[1]) / self.texel, -q.z]
    }

    fn draw(&mut self, tri: &Tri, textures: &[TextureImage]) {
        let [a, b, c] = tri.p.map(|p| self.project(p));
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-12 {
            return;
        }
        let mask = (tri.alpha.0 == AlphaMode::Mask).then(|| tri.texture.map(|k| &textures[k])).flatten();
        let n = SIZE as f64;
        let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
        let x1 = a[0].max(b[0]).max(c[0]).ceil().min(n - 1.0) as usize;
        let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
        let y1 = a[1].max(b[1]).max(c[1]).ceil().min(n - 1.0) as usize;
        if a[0].max(b[0]).max(c[0]) < 0.0 || a[1].max(b[1]).max(c[1]) < 0.0 {
            return;
        }
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let d = (w0 * a[2] + w1 * b[2] + w2 * c[2]) as f32;
                let i = y * SIZE + x;
                if d >= self.depth[i] {
                    continue;
                }
                if let Some(tex) = mask {
                    let (w0, w1, w2) = (w0 as f32, w1 as f32, w2 as f32);
                    let uv = [0, 1].map(|k| tri.uv[0][k] * w0 + tri.uv[1][k] * w1 + tri.uv[2][k] * w2);
                    let alpha = tri.opacity * tex.sample_alpha(tri.tex_uv(uv)).unwrap_or(1.0);
                    if alpha < tri.alpha.1 {
                        continue;
                    }
                }
                self.depth[i] = d;
            }
        }
    }

    fn at(&self, x: f64, y: f64) -> f32 {
        let n = SIZE as f64;
        if !(0.0..n).contains(&x) || !(0.0..n).contains(&y) {
            return f32::INFINITY;
        }
        self.depth[y as usize * SIZE + x as usize]
    }

    /// Cuánto se ve la luz desde `p` (0 a 1), con `n` la normal de la cara
    /// hacia el lado que se ve; `pixel` gira el filtro de un píxel a otro.
    pub(crate) fn visibility(&self, p: DVec3, n: DVec3, pixel: (u32, u32)) -> f32 {
        // La tercera fila de la vista es -adelante: hacia la luz.
        let to_light = DVec3::new(self.view.x_axis.z, self.view.y_axis.z, self.view.z_axis.z);
        let nl = n.dot(to_light);
        if nl <= 0.0 {
            return 0.0;
        }
        // Se aparta de la cara por su normal (sin acné en las caras inclinadas).
        let [x, y, z] = self.project(p + n * (self.texel * 1.5));
        let slope = ((1.0 - nl * nl).max(0.0).sqrt() / nl).min(4.0);
        let angle = noise_angle(pixel.0, pixel.1);
        let (s, c) = angle.sin_cos();
        let rotated = |k: usize, r: f64| {
            let [u, v] = POISSON[k];
            (x + (u * c - v * s) * r, y + (u * s + v * c) * r)
        };
        // Búsqueda de bloqueadores en lo que podría tapar la luz.
        let search = (self.spread * (z - self.nearest) / self.texel).clamp(1.5, 48.0);
        let bias = |r: f64| self.texel * (1.0 + slope * (1.0 + r));
        let (mut sum, mut count) = (0.0, 0);
        for k in 0..POISSON.len() {
            let (sx, sy) = rotated(k, search);
            let d = self.at(sx, sy) as f64;
            if d < z - bias(search) {
                sum += d;
                count += 1;
            }
        }
        if count == 0 {
            return 1.0;
        }
        let blocker = sum / count as f64;
        // Penumbra: lo que abarca la luz vista desde el bloqueador.
        let radius = ((z - blocker) * self.spread / self.texel).clamp(1.0, 48.0);
        let lit = (0..POISSON.len())
            .filter(|&k| {
                let (sx, sy) = rotated(k, radius);
                (self.at(sx, sy) as f64) >= z - bias(radius)
            })
            .count();
        lit as f32 / POISSON.len() as f32
    }
}

impl Camera {
    /// Rayo del centro del píxel (x, y) en el mundo: origen y dirección.
    pub(crate) fn ray(&self, x: f64, y: f64) -> (DVec3, DVec3) {
        let inv = self.view.inverse();
        if self.ortho {
            let o = DVec3::new(
                (x - self.half[0]) / self.scale + self.center.x,
                self.center.y - (y - self.half[1]) / self.scale,
                0.0,
            );
            (inv.transform_point3(o), inv.transform_vector3(-DVec3::Z))
        } else {
            let d = DVec3::new((x - self.half[0]) / self.scale, -(y - self.half[1]) / self.scale, -1.0);
            (inv.transform_point3(DVec3::ZERO), inv.transform_vector3(d).normalize())
        }
    }

    /// Clave de profundidad (la del lienzo) a una distancia `depth` delante de la cámara.
    pub(crate) fn depth_key(&self, depth: f64) -> f32 {
        if self.ortho {
            depth as f32
        } else {
            (-1.0 / depth) as f32
        }
    }

    /// Píxel de un punto en coordenadas de la vista; None si queda detrás.
    fn project_view(&self, v: DVec3) -> Option<[f64; 2]> {
        if self.ortho {
            return Some([self.half[0] + (v.x - self.center.x) * self.scale, self.half[1] - (v.y - self.center.y) * self.scale]);
        }
        let depth = -v.z;
        (depth >= self.near).then(|| [self.half[0] + v.x / depth * self.scale, self.half[1] - v.y / depth * self.scale])
    }

    /// Punto de la vista (x, y, profundidad) del píxel con esa clave.
    fn unproject(&self, x: f64, y: f64, key: f32) -> DVec3 {
        if self.ortho {
            let depth = key as f64;
            DVec3::new((x - self.half[0]) / self.scale + self.center.x, self.center.y - (y - self.half[1]) / self.scale, -depth)
        } else {
            let depth = -1.0 / key as f64;
            DVec3::new((x - self.half[0]) / self.scale * depth, -(y - self.half[1]) / self.scale * depth, -depth)
        }
    }
}

/// El suelo que recoge sombras (y = `ground_y`) en el píxel: su punto y su
/// distancia por el rayo, si el rayo baja hacia él.
pub(crate) fn ground_hit(cam: &Camera, ground_y: f64, x: f64, y: f64) -> Option<(DVec3, f64)> {
    let (o, d) = cam.ray(x, y);
    if d.y > -1e-6 || o.y <= ground_y {
        return None;
    }
    let t = (ground_y - o.y) / d.y;
    let p = o + d * t;
    // Profundidad delante de la cámara (en perspectiva, a lo largo de su eje).
    let depth = -cam.view.transform_point3(p).z;
    (depth > cam.near).then_some((p, depth))
}

/// Oclusión ambiente de cada píxel del lienzo (1 = nada la tapa), a partir
/// de su profundidad: puntos repartidos por la semiesfera de radio `radius`
/// (metros) alrededor de la normal que sale de la profundidad, comparados
/// con lo que se ve en su píxel.
pub(crate) fn ssao(depth: &[f32], width: u32, height: u32, cam: &Camera, radius: f64) -> Vec<f32> {
    let (w, h) = (width as usize, height as usize);
    let point = |x: usize, y: usize| -> Option<DVec3> {
        let key = depth[y * w + x];
        key.is_finite().then(|| cam.unproject(x as f64 + 0.5, y as f64 + 0.5, key))
    };
    let mut out = vec![1.0f32; w * h];
    crate::trace::par_rows(&mut out, w, |y, row| {
        for (x, ao) in row.iter_mut().enumerate() {
            let Some(p) = point(x, y) else { continue };
            // La normal con los vecinos más parecidos en cada eje (no cruza siluetas).
            let pick = |a: Option<DVec3>, b: Option<DVec3>, sign: f64| -> Option<DVec3> {
                match (a, b) {
                    (Some(a), Some(b)) => Some(if (a - p).z.abs() < (b - p).z.abs() { (a - p) * sign } else { (p - b) * sign }),
                    (Some(a), None) => Some((a - p) * sign),
                    (None, Some(b)) => Some((p - b) * sign),
                    _ => None,
                }
            };
            let right = pick((x + 1 < w).then(|| point(x + 1, y)).flatten(), x.checked_sub(1).and_then(|x| point(x, y)), 1.0);
            let down = pick((y + 1 < h).then(|| point(x, y + 1)).flatten(), y.checked_sub(1).and_then(|y| point(x, y)), 1.0);
            let (Some(dx), Some(dy)) = (right, down) else { continue };
            let mut n = dy.cross(dx).normalize_or_zero();
            if n == DVec3::ZERO {
                continue;
            }
            // Hacia la cámara.
            let to_eye = if cam.ortho { DVec3::Z } else { -p.normalize_or_zero() };
            if n.dot(to_eye) < 0.0 {
                n = -n;
            }
            let (t, b) = {
                let a = if n.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
                let t = a.cross(n).normalize();
                (t, n.cross(t))
            };
            let angle = noise_angle(x as u32, y as u32);
            let (s, c) = angle.sin_cos();
            let mut occluded = 0.0;
            const SAMPLES: usize = 12;
            for (k, &[u, v]) in POISSON.iter().take(SAMPLES).enumerate() {
                // Puntos por la semiesfera, más cerca del centro los primeros.
                let (u, v) = (u * c - v * s, u * s + v * c);
                let len = (u * u + v * v).sqrt().min(1.0);
                let up = (1.0 - len * len).max(0.0).sqrt();
                let scale = 0.2 + 0.8 * ((k as f64 + 0.5) / SAMPLES as f64).powi(2);
                let q = p + (t * u * 0.9 + b * v * 0.9 + n * (up * 0.9 + 0.1)) * (radius * scale);
                let Some(pix) = cam.project_view(q) else { continue };
                let (sx, sy) = (pix[0].floor(), pix[1].floor());
                if sx < 0.0 || sy < 0.0 || sx >= w as f64 || sy >= h as f64 {
                    continue;
                }
                let Some(seen) = point(sx as usize, sy as usize) else { continue };
                // Lo que se ve en ese píxel está delante del punto: lo tapa,
                // si no está mucho más cerca (otra pieza por delante).
                let gap = seen.z - q.z;
                if gap > radius * 0.02 {
                    occluded += (radius / gap).min(1.0);
                }
            }
            *ao = (1.0 - occluded / SAMPLES as f64).clamp(0.0, 1.0) as f32;
        }
    });
    blur(&out, depth, w, h)
}

/// Desenfoque de 5×5 que no mezcla píxeles de profundidades muy distintas.
fn blur(ao: &[f32], depth: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = ao.to_vec();
    crate::trace::par_rows(&mut out, w, |y, row| {
        for (x, o) in row.iter_mut().enumerate() {
            let d0 = depth[y * w + x];
            if !d0.is_finite() {
                continue;
            }
            let (mut sum, mut weight) = (0.0f32, 0.0f32);
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let (sx, sy) = (x as i32 + dx, y as i32 + dy);
                    if sx < 0 || sy < 0 || sx >= w as i32 || sy >= h as i32 {
                        continue;
                    }
                    let i = sy as usize * w + sx as usize;
                    let d = depth[i];
                    if !d.is_finite() || (d - d0).abs() > d0.abs() * 0.02 + 1e-6 {
                        continue;
                    }
                    sum += ao[i];
                    weight += 1.0;
                }
            }
            if weight > 0.0 {
                *o = sum / weight;
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::{prepare, render_each, PreviewOptions, View};
    use modeleasy_core::Document;

    fn scene(json: &str) -> (Document, modeleasy_geom::EvaluatedScene) {
        let doc = Document::from_json(json).unwrap();
        let scene = modeleasy_geom::evaluate(&doc).unwrap();
        (doc, scene)
    }

    const CUBE_AND_BALL: &str = r#"{"name": "t", "environment": {"preset": "sky", "rotation": 30},
        "objects": [{"name": "caja", "ops": [{"op": "cube", "center": [0, 0.5, 0]}]},
                    {"name": "bola", "ops": [{"op": "sphere", "radius": 0.3, "center": [2, 0.3, 0]}]}]}"#;

    #[test]
    fn the_sun_casts_shadows_without_acne() {
        let (doc, scene) = scene(CUBE_AND_BALL);
        let prep = prepare(&doc, &scene, &PreviewOptions::default());
        let sun = prep.light.as_ref().unwrap().sun().unwrap();
        let l = sun.dir.as_dvec3();
        let map = ShadowMap::build(&prep.tris, &prep.textures, l, sun.radius as f64).unwrap();
        // La sombra del centro de la caja en el suelo, y el punto opuesto.
        let shadow = DVec3::new(0.0, 0.5, 0.0) - l * (0.5 / l.y);
        assert!(map.visibility(shadow, DVec3::Y, (3, 5)) < 0.05);
        assert!(map.visibility(DVec3::new(0.0, 0.0, 1.5), DVec3::Y, (3, 5)) > 0.95);
        // Lejos de todo, al sol.
        assert_eq!(map.visibility(DVec3::new(0.0, 0.0, 5.0), DVec3::Y, (0, 0)), 1.0);
        // Las caras que miran a la luz la ven entera (sin acné), hasta cerca de sus bordes.
        let mut checked = 0;
        for (k, tri) in prep.tris.iter().enumerate() {
            if tri.face_n.dot(l) < 0.2 {
                continue;
            }
            for w in [[0.6, 0.2, 0.2], [0.2, 0.6, 0.2], [0.2, 0.2, 0.6], [1.0 / 3.0; 3]] {
                let p = tri.p[0] * w[0] + tri.p[1] * w[1] + tri.p[2] * w[2];
                let v = map.visibility(p, tri.face_n, (k as u32, 7));
                assert!(v > 0.95, "triángulo {k} en {p}: {v}");
                checked += 1;
            }
        }
        assert!(checked > 20);
    }

    #[test]
    fn the_ground_catches_the_shadow_in_the_views() {
        let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        // Una caja en el centro y dos bolitas en esquinas opuestas que fijan
        // el encuadre: la vista de arriba abarca ±2.05 m (por 1.12).
        let objects = r#""objects": [{"name": "caja", "ops": [{"op": "cube", "center": [0, 0.5, 0]},
            {"op": "sphere", "radius": 0.05, "center": [2, 0.05, 2]},
            {"op": "sphere", "radius": 0.05, "center": [-2, 0.05, -2]}]}]"#;
        let opts = PreviewOptions {
            views: vec![View::Top],
            size: 128,
            wireframe: false,
            grid: false,
            labels: false,
            ..PreviewOptions::default()
        };
        // Brillo medio de 3×3 píxeles alrededor de un punto del suelo.
        let patch = |img: &crate::Canvas, p: DVec3| {
            let scale = 64.0 / (2.05 * 1.12);
            let (x, y) = ((64.0 + p.x * scale) as i32, (64.0 + p.z * scale) as i32);
            let px: Vec<f32> = (-1..=1)
                .flat_map(|dy| (-1..=1).map(move |dx| ((y + dy) * img.width as i32 + x + dx) as usize))
                .map(|i| luma(img.pixels[i]))
                .collect();
            px.iter().sum::<f32>() / 9.0
        };
        let json = format!(r#"{{"name": "t", "environment": {{"preset": "sky", "rotation": 30}}, {objects}}}"#);
        let (doc, ev) = scene(&json);
        let l = modeleasy_geom::environment::scene_light(&doc).unwrap().unwrap().sun().unwrap().dir.as_dvec3();
        let img = render_each(&doc, &ev, &opts).remove(0).0;
        // La sombra del centro de la caja frente a un punto al otro lado, a la misma distancia.
        let shadow = DVec3::new(0.0, 0.5, 0.0) - l * (0.5 / l.y) * 2.0;
        let lit = DVec3::new(-shadow.x, 0.0, -shadow.z);
        let (dark, bright) = (patch(&img, shadow), patch(&img, lit));
        assert!(dark < bright * 0.8, "{dark} {bright}");
        // Sin entorno, nada cambia.
        let (doc, ev) = scene(&format!(r#"{{"name": "t", {objects}}}"#));
        let img = render_each(&doc, &ev, &opts).remove(0).0;
        let (a, b) = (patch(&img, shadow), patch(&img, lit));
        assert!((a - b).abs() < 0.02, "{a} {b}");
    }

    #[test]
    fn ssao_darkens_the_floor_beside_a_block() {
        // Suelo a 10 m de una cámara ortográfica que mira hacia abajo, con un
        // bloque de 1 m de alto en el centro (x de 24 a 40).
        let (w, h) = (64u32, 16u32);
        let cam = Camera {
            view: look_to(DVec3::ZERO, -DVec3::Z, DVec3::Y),
            ortho: true,
            scale: 8.0,
            center: DVec3::ZERO,
            half: [w as f64 / 2.0, h as f64 / 2.0],
            near: 0.0,
        };
        let depth: Vec<f32> =
            (0..w * h).map(|i| if (24..40).contains(&(i % w)) { 9.0 } else { 10.0 }).collect();
        let ao = ssao(&depth, w, h, &cam, 1.0);
        let at = |x: u32| ao[(8 * w + x) as usize];
        assert!(at(22) < 0.85, "junto al bloque: {}", at(22));
        assert!(at(2) > 0.97, "lejos: {}", at(2));
        assert!(at(32) > 0.97, "encima del bloque: {}", at(32));
    }
}
