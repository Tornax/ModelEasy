//! Iluminación de entorno (HDRI): un mapa equirectangular de radiancia, ya
//! sea un cielo procedural (`preset`) o una imagen `.hdr`, preparado para
//! sombrear en tiempo real sin rayos:
//! - difuso: irradiancia en armónicos esféricos de orden 2 (9 coeficientes);
//! - reflejos: el mapa prefiltrado con el lóbulo GGX para varias rugosidades
//!   (aproximación «split sum», como en los motores).
//!
//! Convención: dirección `d` (Y arriba) ↔ `u = 0.5 + atan2(x, -z) / 2π`,
//! `v = acos(y) / π` (v = 0 arriba); el centro de la imagen mira hacia -Z.
//! El brillo se normaliza: la cara más iluminada de un objeto blanco mate
//! recibe 1 (con `intensity` 1), así que cualquier .hdr se ve bien expuesto.
//!
//! La luz dominante (el sol de un cielo, el foco principal de un estudio) se
//! separa del resto como una luz direccional (`Sun`) para hacer sombras con
//! ella: `SceneLight::shade_split` da sus partes por separado.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use glam::Vec3;
use modeleasy_core::{Document, EnvPreset, Environment};

/// Mapa equirectangular de radiancia lineal.
#[derive(Clone, Debug)]
pub struct EnvMap {
    pub width: usize,
    pub height: usize,
    pub data: Vec<[f32; 3]>,
}

pub fn dir_to_uv(d: Vec3) -> [f32; 2] {
    let u = 0.5 + d.x.atan2(-d.z) / TAU;
    let v = d.y.clamp(-1.0, 1.0).acos() / PI;
    [u, v]
}

pub fn uv_to_dir(u: f32, v: f32) -> Vec3 {
    let (phi, theta) = ((u - 0.5) * TAU, v * PI);
    Vec3::new(theta.sin() * phi.sin(), theta.cos(), -theta.sin() * phi.cos())
}

impl EnvMap {
    pub fn from_fn(width: usize, height: usize, f: impl Fn(Vec3) -> [f32; 3]) -> EnvMap {
        let mut data = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                data.push(f(uv_to_dir((x as f32 + 0.5) / width as f32, (y as f32 + 0.5) / height as f32)));
            }
        }
        EnvMap { width, height, data }
    }

    /// Muestra bilineal (u da la vuelta, v se recorta).
    pub fn sample(&self, d: Vec3) -> [f32; 3] {
        let [u, v] = dir_to_uv(d);
        let x = u * self.width as f32 - 0.5;
        let y = (v * self.height as f32 - 0.5).clamp(0.0, self.height as f32 - 1.0);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let w = self.width as i64;
        let xi = |k: i64| ((x0 as i64 + k).rem_euclid(w)) as usize;
        let yi = |k: usize| (y0 as usize + k).min(self.height - 1);
        let at = |xx: usize, yy: usize| self.data[yy * self.width + xx];
        let (a, b, c, e) = (at(xi(0), yi(0)), at(xi(1), yi(0)), at(xi(0), yi(1)), at(xi(1), yi(1)));
        [0, 1, 2].map(|k| {
            let top = a[k] + (b[k] - a[k]) * fx;
            let bottom = c[k] + (e[k] - c[k]) * fx;
            top + (bottom - top) * fy
        })
    }

    /// La mitad de ancho y alto (media de 2×2).
    pub fn half(&self) -> EnvMap {
        let (w, h) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let mut data = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let mut s = [0.0; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = self.data
                        [(2 * y + dy).min(self.height - 1) * self.width + (2 * x + dx).min(self.width - 1)];
                    for k in 0..3 {
                        s[k] += p[k] * 0.25;
                    }
                }
                data.push(s);
            }
        }
        EnvMap { width: w, height: h, data }
    }

    fn scaled(mut self, k: f32) -> EnvMap {
        for p in &mut self.data {
            for c in p.iter_mut() {
                *c *= k;
            }
        }
        self
    }
}

/// Lee una imagen OpenEXR (.exr): la primera capa con canales R, G y B (de
/// 16 o 32 bits, con cualquier compresión), de arriba abajo.
pub fn decode_exr(bytes: &[u8]) -> Result<EnvMap, String> {
    use exr::prelude::*;
    let image = read()
        .no_deep_data()
        .largest_resolution_level()
        .rgb_channels(
            |size, _| EnvMap {
                width: size.width(),
                height: size.height(),
                data: vec![[0.0; 3]; size.area()],
            },
            |map: &mut EnvMap, pos, (r, g, b): (f32, f32, f32)| {
                let i = pos.y() * map.width + pos.x();
                // Sin negativos ni NaN (algunos programas los dejan en los bordes).
                map.data[i] = [r, g, b].map(|c| if c.is_finite() { c.max(0.0) } else { 0.0 });
            },
        )
        .first_valid_layer()
        .all_attributes()
        .non_parallel()
        .from_buffered(std::io::Cursor::new(bytes))
        .map_err(|e| format!("no se pudo leer el .exr: {e}"))?;
    let map = image.layer_data.channel_data.pixels;
    if map.width == 0 || map.height == 0 || map.width * map.height > 64 << 20 {
        return Err("tamaño .exr inválido".into());
    }
    Ok(map)
}

/// Lee un entorno .hdr o .exr según su extensión.
pub fn decode_env_image(path: &std::path::Path, bytes: &[u8]) -> Result<EnvMap, String> {
    let exr = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exr"));
    if exr {
        decode_exr(bytes)
    } else {
        decode_hdr(bytes)
    }
}

/// Lee una imagen Radiance (.hdr, RGBE, con o sin RLE).
pub fn decode_hdr(bytes: &[u8]) -> Result<EnvMap, String> {
    let mut pos = 0;
    let mut line = || -> Option<String> {
        let start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let text = String::from_utf8_lossy(&bytes[start..pos]).trim_end().to_string();
        pos += 1;
        (start < bytes.len()).then_some(text)
    };
    let magic = line().ok_or("archivo vacío")?;
    if !magic.starts_with("#?") {
        return Err("no es una imagen Radiance .hdr (falta #?RADIANCE)".into());
    }
    loop {
        let l = line().ok_or("cabecera .hdr sin terminar")?;
        if l.is_empty() {
            break;
        }
        if let Some(f) = l.strip_prefix("FORMAT=") {
            if f != "32-bit_rle_rgbe" {
                return Err(format!("formato .hdr no soportado: {f} (solo RGBE)"));
            }
        }
    }
    let res = line().ok_or("falta la resolución")?;
    let parts: Vec<&str> = res.split_whitespace().collect();
    let (height, width) = match parts.as_slice() {
        ["-Y", h, "+X", w] => (h.parse::<usize>().ok(), w.parse::<usize>().ok()),
        _ => return Err(format!("orientación .hdr no soportada: {res} (solo -Y alto +X ancho)")),
    };
    let (height, width) = height
        .zip(width)
        .filter(|(h, w)| *h > 0 && *w > 0 && h * w <= 64 << 20)
        .ok_or("tamaño .hdr inválido")?;
    let mut rgbe = vec![[0u8; 4]; width * height];
    let next = |pos: &mut usize| -> Result<u8, String> {
        let b = *bytes.get(*pos).ok_or("datos .hdr cortados")?;
        *pos += 1;
        Ok(b)
    };
    for y in 0..height {
        let row = &mut rgbe[y * width..(y + 1) * width];
        let rle = (8..0x8000).contains(&width)
            && bytes
                .get(pos..pos + 4)
                .is_some_and(|h| h[0] == 2 && h[1] == 2 && ((h[2] as usize) << 8 | h[3] as usize) == width);
        if rle {
            pos += 4;
            for ch in 0..4 {
                let mut x = 0;
                while x < width {
                    let count = next(&mut pos)? as usize;
                    if count > 128 {
                        let value = next(&mut pos)?;
                        let n = count - 128;
                        if x + n > width {
                            return Err("RLE .hdr fuera de la fila".into());
                        }
                        for p in &mut row[x..x + n] {
                            p[ch] = value;
                        }
                        x += n;
                    } else {
                        if count == 0 || x + count > width {
                            return Err("RLE .hdr inválido".into());
                        }
                        for p in &mut row[x..x + count] {
                            p[ch] = next(&mut pos)?;
                        }
                        x += count;
                    }
                }
            }
        } else {
            for p in row.iter_mut() {
                for c in p.iter_mut() {
                    *c = next(&mut pos)?;
                }
            }
        }
    }
    let data = rgbe
        .iter()
        .map(|p| {
            if p[3] == 0 {
                [0.0; 3]
            } else {
                let f = 2f32.powi(p[3] as i32 - 136);
                [p[0] as f32 * f, p[1] as f32 * f, p[2] as f32 * f]
            }
        })
        .collect();
    Ok(EnvMap { width, height, data })
}

/// Dirección por acimut (0 = +Z, hacia donde mira el frente; 90 = +X) y elevación, en grados.
fn dir(az: f32, el: f32) -> Vec3 {
    let (az, el) = (az.to_radians(), el.to_radians());
    Vec3::new(el.cos() * az.sin(), el.sin(), el.cos() * az.cos())
}

/// 1 dentro de `radius` grados de `center`, 0 fuera, con borde suave de `soft` grados.
fn spot(d: Vec3, center: Vec3, radius: f32, soft: f32) -> f32 {
    let angle = d.dot(center).clamp(-1.0, 1.0).acos().to_degrees();
    1.0 - ((angle - radius) / soft.max(1e-3)).clamp(0.0, 1.0)
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t)
}

fn add(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + b[i] * k)
}

/// El cielo procedural de un preajuste (512×256).
pub fn preset_map(preset: EnvPreset) -> EnvMap {
    EnvMap::from_fn(512, 256, |d| match preset {
        EnvPreset::Studio => {
            let wall = mix3([0.05, 0.05, 0.05], [0.16, 0.16, 0.17], (d.y * 2.0 + 0.5).clamp(0.0, 1.0));
            let mut c = add(wall, [1.0, 1.0, 1.0], 0.08 * d.y.max(0.0));
            c = add(c, [1.0, 0.97, 0.92], 9.0 * spot(d, dir(40.0, 35.0), 14.0, 6.0));
            c = add(c, [0.9, 0.95, 1.0], 2.5 * spot(d, dir(-65.0, 15.0), 18.0, 8.0));
            c = add(c, [1.0, 1.0, 1.0], 7.0 * spot(d, dir(165.0, 40.0), 10.0, 5.0));
            add(c, [1.0, 1.0, 1.0], 2.0 * spot(d, Vec3::Y, 20.0, 10.0))
        }
        EnvPreset::Sky => {
            let sky = mix3([0.62, 0.74, 0.92], [0.16, 0.32, 0.78], d.y.max(0.0).powf(0.6));
            let ground = mix3([0.3, 0.27, 0.22], [0.12, 0.11, 0.09], (-d.y).clamp(0.0, 1.0).sqrt());
            let mut c = if d.y >= 0.0 { sky } else { mix3(ground, sky, (1.0 + d.y * 40.0).clamp(0.0, 1.0)) };
            let sun = dir(35.0, 50.0);
            let a = d.dot(sun).clamp(-1.0, 1.0).acos();
            c = add(c, [1.0, 0.96, 0.9], 2.0 * (-a / 0.12).exp());
            add(c, [1.0, 0.95, 0.88], 900.0 * spot(d, sun, 1.2, 0.4))
        }
        EnvPreset::Sunset => {
            let up = d.y.max(0.0);
            let sky = mix3(
                mix3([1.0, 0.52, 0.24], [0.85, 0.45, 0.4], (up * 5.0).min(1.0)),
                [0.1, 0.13, 0.32],
                up.powf(0.5),
            );
            let ground = [0.06, 0.05, 0.05];
            let mut c = if d.y >= 0.0 { sky } else { mix3(ground, sky, (1.0 + d.y * 30.0).clamp(0.0, 1.0)) };
            let sun = dir(-70.0, 5.0);
            let a = d.dot(sun).clamp(-1.0, 1.0).acos();
            c = add(c, [1.0, 0.5, 0.2], 3.0 * (-a / 0.25).exp());
            add(c, [1.0, 0.6, 0.3], 500.0 * spot(d, sun, 1.5, 0.5))
        }
        EnvPreset::Overcast => {
            let sky = mix3([0.62, 0.64, 0.66], [1.0, 1.0, 1.0], d.y.max(0.0).powf(0.7));
            let ground = [0.16, 0.16, 0.15];
            if d.y >= 0.0 {
                sky
            } else {
                mix3(ground, sky, (1.0 + d.y * 20.0).clamp(0.0, 1.0))
            }
        }
    })
}

/// Coeficientes de la base de armónicos esféricos (orden 2) en `d`.
fn sh_basis(d: Vec3) -> [f32; 9] {
    let (x, y, z) = (d.x, d.y, d.z);
    [
        0.282095,
        0.488603 * y,
        0.488603 * z,
        0.488603 * x,
        1.092548 * x * y,
        1.092548 * y * z,
        0.315392 * (3.0 * z * z - 1.0),
        1.092548 * x * z,
        0.546274 * (x * x - y * y),
    ]
}

/// Ancho, alto y niveles de rugosidad de los reflejos prefiltrados.
pub const SPEC_W: usize = 256;
pub const SPEC_H: usize = 128;
pub const SPEC_LEVELS: usize = 6;

/// Un entorno preparado para sombrear.
#[derive(Debug)]
pub struct Lighting {
    /// Difuso ya convolucionado con el coseno: `diffuse(n) = Σ sh[i]·Yᵢ(n)`
    /// (lo que se multiplica por el albedo).
    pub sh: [[f32; 3]; 9],
    /// Reflejos para la rugosidad k / (SPEC_LEVELS - 1), de SPEC_W × SPEC_H.
    pub specular: Vec<EnvMap>,
    /// El entorno para el fondo (como mucho 1024 de ancho).
    pub background: EnvMap,
    /// La luz dominante, si la hay (en las direcciones del mapa).
    pub sun: Option<Sun>,
    /// El difuso sin la luz dominante (igual que `sh` si no la hay).
    pub sh_sky: [[f32; 3]; 9],
}

/// La luz dominante de un entorno: lo que sobresale del resto del cielo
/// alrededor de su punto más brillante, como una luz direccional.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    /// Dirección hacia la luz.
    pub dir: Vec3,
    /// Lo que da a una cara que la mira de frente, en las unidades del
    /// difuso (se multiplica por el albedo y el coseno): su irradiancia / π.
    pub color: [f32; 3],
    /// Radio angular en radianes (el del disco con su ángulo sólido).
    pub radius: f32,
}

impl Sun {
    /// De dónde viene: acimut (0 = +Z, 90 = +X, como `rotation`), altura y tamaño.
    pub fn summary(&self) -> String {
        let d = self.dir.normalize_or_zero();
        let azimuth = d.x.atan2(d.z).to_degrees().rem_euclid(360.0);
        let height = d.y.clamp(-1.0, 1.0).asin().to_degrees();
        format!(
            "luz dominante desde acimut {azimuth:.0}° (0 = +Z, 90 = +X) y {height:.0}° de altura, de {:.1}° de radio",
            self.radius.to_degrees()
        )
    }
}

/// Evalúa unos armónicos esféricos de orden 2 en `n` (sin negativos).
fn sh_eval(sh: &[[f32; 3]; 9], n: Vec3) -> [f32; 3] {
    let y = sh_basis(n);
    let mut c = [0.0f32; 3];
    for i in 0..9 {
        for k in 0..3 {
            c[k] += sh[i][k] * y[i];
        }
    }
    c.map(|x| x.max(0.0))
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Banda de cada coeficiente en la convolución con el coseno (π, 2π/3, π/4) y /π.
const COSINE_BAND: [f32; 9] = [1.0, 2.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 0.25, 0.25, 0.25, 0.25, 0.25];

/// Busca la luz dominante de un mapa: los píxeles a menos de 30° del más
/// brillante que pasan de un umbral (una décima del pico y cuatro veces la
/// media). Se queda con lo que pasa del umbral (el resto sigue en el cielo);
/// None si el pico no destaca o si da menos de una cuarta parte de la luz
/// que recibe una cara que lo mira.
fn find_sun(map: &EnvMap, sh: &[[f32; 3]; 9]) -> Option<Sun> {
    let (w, h) = (map.width, map.height);
    let solid = |y: usize| ((y as f32 + 0.5) / h as f32 * PI).sin() * (PI / h as f32) * (TAU / w as f32);
    let mut total = 0.0f32;
    let mut peak = (0.0f32, 0usize);
    for y in 0..h {
        let s = solid(y);
        for x in 0..w {
            let l = luma(map.data[y * w + x]);
            total += l * s;
            if l > peak.0 {
                peak = (l, y * w + x);
            }
        }
    }
    let mean = total / (4.0 * PI);
    if peak.0 <= 8.0 * mean {
        return None;
    }
    let threshold = (peak.0 * 0.1).max(4.0 * mean);
    let pixel_dir = |i: usize| uv_to_dir(((i % w) as f32 + 0.5) / w as f32, ((i / w) as f32 + 0.5) / h as f32);
    let center = pixel_dir(peak.1);
    let cos_max = 30f32.to_radians().cos();
    let (mut energy, mut weighted, mut omega) = ([0.0f32; 3], Vec3::ZERO, 0.0f32);
    for (i, c) in map.data.iter().enumerate() {
        let l = luma(*c);
        if l <= threshold {
            continue;
        }
        let d = pixel_dir(i);
        if d.dot(center) < cos_max {
            continue;
        }
        let s = solid(i / w);
        let k = (1.0 - threshold / l) * s;
        for j in 0..3 {
            energy[j] += c[j] * k;
        }
        weighted += d * (l * k);
        omega += s;
    }
    let dir = weighted.normalize_or_zero();
    let color = energy.map(|e| e / PI);
    if dir == Vec3::ZERO || luma(color) < 0.25 * luma(sh_eval(sh, dir)) {
        return None;
    }
    Some(Sun { dir, color, radius: (1.0 - omega / TAU).clamp(-1.0, 1.0).acos() })
}

impl Lighting {
    fn diffuse_raw(&self, n: Vec3) -> [f32; 3] {
        sh_eval(&self.sh, n)
    }

    fn specular_raw(&self, r: Vec3, rough: f32) -> [f32; 3] {
        let t = rough.clamp(0.0, 1.0) * (SPEC_LEVELS - 1) as f32;
        let i = (t.floor() as usize).min(SPEC_LEVELS - 2);
        let f = t - i as f32;
        mix3(self.specular[i].sample(r), self.specular[i + 1].sample(r), f)
    }
}

/// El entorno de una escena con su giro e intensidad.
#[derive(Clone, Debug)]
pub struct SceneLight {
    pub lighting: Arc<Lighting>,
    /// Radianes alrededor de Y.
    pub rotation: f32,
    pub intensity: f32,
    pub background: bool,
}

impl SceneLight {
    /// Dirección del mundo → dirección en el mapa (el entorno girado `rotation`).
    pub fn to_map(&self, d: Vec3) -> Vec3 {
        glam::Quat::from_rotation_y(-self.rotation) * d
    }

    /// Luz difusa que recibe una superficie con normal `n` (se multiplica por el albedo).
    pub fn diffuse(&self, n: Vec3) -> [f32; 3] {
        self.lighting.diffuse_raw(self.to_map(n)).map(|x| x * self.intensity)
    }

    /// Reflejo en la dirección `r` para esa rugosidad.
    pub fn specular(&self, r: Vec3, rough: f32) -> [f32; 3] {
        self.lighting.specular_raw(self.to_map(r), rough).map(|x| x * self.intensity)
    }

    /// El cielo en la dirección `d` (para el fondo).
    pub fn sky(&self, d: Vec3) -> [f32; 3] {
        self.lighting.background.sample(self.to_map(d)).map(|x| x * self.intensity)
    }

    /// La luz dominante en el mundo (girada con el entorno y con su intensidad).
    pub fn sun(&self) -> Option<Sun> {
        self.lighting.sun.map(|s| Sun {
            dir: glam::Quat::from_rotation_y(self.rotation) * s.dir,
            color: s.color.map(|c| c * self.intensity),
            radius: s.radius,
        })
    }

    /// Luz difusa del cielo sin la luz dominante.
    pub fn diffuse_sky(&self, n: Vec3) -> [f32; 3] {
        sh_eval(&self.lighting.sh_sky, self.to_map(n)).map(|x| x * self.intensity)
    }

    /// Como `shade`, por partes para poder añadir sombra y oclusión
    /// (`Shading::combine`); sin ellas da casi lo mismo (el difuso de la luz
    /// dominante es el coseno exacto en vez del suavizado de los armónicos).
    pub fn shade_split(&self, n: Vec3, v: Vec3, albedo: [f32; 3], metallic: f32, rough: f32) -> Shading {
        let Some(sun) = self.sun() else {
            let diff = self.diffuse(n);
            return Shading {
                ambient: [0, 1, 2].map(|k| albedo[k] * (1.0 - metallic) * diff[k]),
                specular: self.specular_part(n, v, albedo, metallic, rough),
                sun_specular: 0.0,
                sun: [0.0; 3],
            };
        };
        let sky = self.diffuse_sky(n);
        let specular = self.specular_part(n, v, albedo, metallic, rough);
        let l = sun.dir;
        let nl = n.dot(l).max(0.0);
        // Qué parte del reflejo del entorno es la luz dominante: su GGX
        // directo frente a todo el reflejo.
        let direct = ggx_specular(n, v, l, albedo, metallic, rough).map(|x| x * nl * PI);
        let total = luma(specular);
        let sun_specular = if total > 1e-6 {
            (luma([0, 1, 2].map(|k| direct[k] * sun.color[k])) / total).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Shading {
            ambient: [0, 1, 2].map(|k| albedo[k] * (1.0 - metallic) * sky[k]),
            specular,
            sun_specular,
            sun: [0, 1, 2].map(|k| albedo[k] * (1.0 - metallic) * sun.color[k] * nl),
        }
    }

    fn specular_part(&self, n: Vec3, v: Vec3, albedo: [f32; 3], metallic: f32, rough: f32) -> [f32; 3] {
        let nv = n.dot(v).max(1e-4);
        let r = (2.0 * n.dot(v) * n - v).normalize_or_zero();
        let (a, b) = env_brdf(rough, nv);
        let spec = self.specular(r, rough);
        [0, 1, 2].map(|k| {
            let f0 = 0.04 + (albedo[k] - 0.04) * metallic;
            spec[k] * (f0 * a + b)
        })
    }

    /// Sombreado PBR completo (difuso + reflejo con la aproximación de Karis
    /// del término de BRDF): `n` normal y `v` hacia la cámara, en el mundo.
    pub fn shade(&self, n: Vec3, v: Vec3, albedo: [f32; 3], metallic: f32, rough: f32) -> [f32; 3] {
        let nv = n.dot(v).max(1e-4);
        let r = (2.0 * n.dot(v) * n - v).normalize_or_zero();
        let (a, b) = env_brdf(rough, nv);
        let diff = self.diffuse(n);
        let spec = self.specular(r, rough);
        [0, 1, 2].map(|k| {
            let f0 = 0.04 + (albedo[k] - 0.04) * metallic;
            albedo[k] * (1.0 - metallic) * diff[k] + spec[k] * (f0 * a + b)
        })
    }
}

/// Las partes del sombreado con entorno (`SceneLight::shade_split`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shading {
    /// Difuso del cielo sin la luz dominante (lo tapa la oclusión ambiente).
    pub ambient: [f32; 3],
    /// Reflejo del entorno, luz dominante incluida.
    pub specular: [f32; 3],
    /// Parte del reflejo que viene de la luz dominante (0 a 1).
    pub sun_specular: f32,
    /// Difuso de la luz dominante (lo tapa su sombra).
    pub sun: [f32; 3],
}

impl Shading {
    /// El color con la oclusión ambiente `ao`, la luz dominante visible en
    /// `shadow` (0 a 1) y la oclusión del mapa del material, que como en glTF
    /// solo tapa la luz indirecta.
    pub fn combine(&self, ao: f32, shadow: f32, occlusion: f32) -> [f32; 3] {
        let w = self.sun_specular;
        let spec = w * shadow + (1.0 - w) * occlusion * (0.5 + 0.5 * ao);
        [0, 1, 2].map(|k| self.ambient[k] * ao * occlusion + self.specular[k] * spec + self.sun[k] * shadow)
    }
}

/// Reflejo GGX de una luz direccional (sin el coseno), como el del visor.
fn ggx_specular(n: Vec3, v: Vec3, l: Vec3, albedo: [f32; 3], metallic: f32, rough: f32) -> [f32; 3] {
    let h = (v + l).normalize_or_zero();
    let nl = n.dot(l).max(0.0);
    let nv = n.dot(v).max(1e-4);
    let nh = n.dot(h).max(0.0);
    let vh = v.dot(h).max(0.0);
    let a = (rough * rough).max(0.002);
    let a2 = a * a;
    let d = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2));
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let vis = 1.0 / ((nv * (1.0 - k) + k) * (nl * (1.0 - k) + k));
    [0, 1, 2].map(|c| {
        let f0 = 0.04 + (albedo[c] - 0.04) * metallic;
        let f = f0 + (1.0 - f0) * (1.0 - vh).powi(5);
        d * vis * f / 4.0
    })
}

/// Término de BRDF integrado (escala y sesgo de F0), aproximación de Karis.
pub fn env_brdf(rough: f32, nv: f32) -> (f32, f32) {
    let c0 = [-1.0, -0.0275, -0.572, 0.022];
    let c1 = [1.0, 0.0425, 1.04, -0.04];
    let r: [f32; 4] = [0, 1, 2, 3].map(|i| rough * c0[i] + c1[i]);
    let a004 = (r[0] * r[0]).min((-9.28 * nv).exp2()) * r[0] + r[1];
    (-1.04 * a004 + r[2], 1.04 * a004 + r[3])
}

/// Prepara un mapa: normaliza su brillo, proyecta el difuso y prefiltra los reflejos.
pub fn prepare(mut map: EnvMap) -> Lighting {
    while map.width > 1024 {
        map = map.half();
    }
    // Pirámide de la imagen para filtrar sin ruido.
    let mut mips = vec![map];
    while mips.last().unwrap().width > 8 {
        let next = mips.last().unwrap().half();
        mips.push(next);
    }
    // Armónicos esféricos de la radiancia, sobre un nivel de unos 128 de ancho.
    let src = mips.iter().find(|m| m.width <= 128).unwrap_or(mips.last().unwrap());
    let mut sh = [[0.0f32; 3]; 9];
    let (dtheta, dphi) = (PI / src.height as f32, TAU / src.width as f32);
    for y in 0..src.height {
        let v = (y as f32 + 0.5) / src.height as f32;
        let weight = (v * PI).sin() * dtheta * dphi;
        for x in 0..src.width {
            let d = uv_to_dir((x as f32 + 0.5) / src.width as f32, v);
            let c = src.data[y * src.width + x];
            for (i, b) in sh_basis(d).iter().enumerate() {
                for k in 0..3 {
                    sh[i][k] += c[k] * b * weight;
                }
            }
        }
    }
    // Convolución con el coseno: radiancia difusa.
    for (i, b) in COSINE_BAND.iter().enumerate() {
        for k in 0..3 {
            sh[i][k] *= b;
        }
    }
    // La luz dominante, buscada en el mapa grande, y el cielo sin ella: su
    // energía (π·color) como una delta en su dirección.
    let mut sun = find_sun(&mips[0], &sh);
    let mut sh_sky = sh;
    if let Some(s) = &sun {
        for (i, y) in sh_basis(s.dir).iter().enumerate() {
            for k in 0..3 {
                sh_sky[i][k] -= PI * s.color[k] * y * COSINE_BAND[i];
            }
        }
    }
    // Normaliza: la cara más iluminada de un blanco mate recibe 1.
    let brightest = (0..64)
        .map(|i| {
            // Direcciones repartidas por la esfera (espiral de Fibonacci).
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / 64.0;
            let r = (1.0 - y * y).sqrt();
            let a = i as f32 * 2.399_963;
            luma(sh_eval(&sh, Vec3::new(r * a.cos(), y, r * a.sin())))
        })
        .fold(0.0f32, f32::max);
    let scale = if brightest > 1e-6 { 1.0 / brightest } else { 1.0 };
    for c in sh.iter_mut().chain(sh_sky.iter_mut()).flatten() {
        *c *= scale;
    }
    if let Some(s) = &mut sun {
        s.color = s.color.map(|c| c * scale);
    }
    let mips: Vec<EnvMap> = mips.into_iter().map(|m| m.scaled(scale)).collect();
    let specular = prefilter(&mips);
    Lighting { sh, specular, background: mips[0].clone(), sun, sh_sky }
}

/// Muestra trilineal de la pirámide en el nivel (fraccionario) `level`.
fn sample_mips(mips: &[EnvMap], d: Vec3, level: f32) -> [f32; 3] {
    let level = level.clamp(0.0, (mips.len() - 1) as f32);
    let i = (level.floor() as usize).min(mips.len() - 1);
    let j = (i + 1).min(mips.len() - 1);
    mix3(mips[i].sample(d), mips[j].sample(d), level - i as f32)
}

/// Fila prefiltrada: nivel, fila y píxeles.
type FilteredRow = (usize, usize, Vec<[f32; 3]>);

/// Reflejos prefiltrados con GGX por muestreo de importancia filtrado (cada
/// muestra lee el nivel de la pirámide de su ángulo sólido).
fn prefilter(mips: &[EnvMap]) -> Vec<EnvMap> {
    const SAMPLES: usize = 64;
    let base_texel = 4.0 * PI / (mips[0].width * mips[0].height) as f32;
    // Nivel de la pirámide con la resolución de la salida.
    let sharp = (mips[0].width as f32 / SPEC_W as f32).log2().max(0.0);
    let levels: Vec<usize> = (0..SPEC_LEVELS).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
    let rows: Vec<(usize, usize)> = levels.iter().flat_map(|&l| (0..SPEC_H).map(move |y| (l, y))).collect();
    let rows = &rows;
    // Filas repartidas en turno (las de rugosidad 0 cuestan mucho menos).
    let results: Vec<Vec<FilteredRow>> = std::thread::scope(|s| {
        let jobs: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    rows.iter()
                        .skip(t)
                        .step_by(threads)
                        .map(|&(level, y)| {
                            let rough = level as f32 / (SPEC_LEVELS - 1) as f32;
                            let row = (0..SPEC_W)
                                .map(|x| {
                                    let n = uv_to_dir(
                                        (x as f32 + 0.5) / SPEC_W as f32,
                                        (y as f32 + 0.5) / SPEC_H as f32,
                                    );
                                    if level == 0 {
                                        return sample_mips(mips, n, sharp);
                                    }
                                    filtered(mips, n, rough, SAMPLES, base_texel, sharp)
                                })
                                .collect();
                            (level, y, row)
                        })
                        .collect()
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().expect("prefiltrado")).collect()
    });
    let mut out: Vec<EnvMap> = (0..SPEC_LEVELS)
        .map(|_| EnvMap { width: SPEC_W, height: SPEC_H, data: vec![[0.0; 3]; SPEC_W * SPEC_H] })
        .collect();
    for (level, y, row) in results.into_iter().flatten() {
        out[level].data[y * SPEC_W..(y + 1) * SPEC_W].copy_from_slice(&row);
    }
    out
}

fn filtered(mips: &[EnvMap], n: Vec3, rough: f32, samples: usize, base_texel: f32, sharp: f32) -> [f32; 3] {
    let a = (rough * rough).max(1e-3);
    let up = if n.y.abs() < 0.999 { Vec3::Y } else { Vec3::X };
    let tx = up.cross(n).normalize();
    let ty = n.cross(tx);
    let mut sum = [0.0f32; 3];
    let mut weight = 0.0;
    for i in 0..samples {
        // Hammersley.
        let e1 = (i as f32 + 0.5) / samples as f32;
        let e2 = (i as u32).reverse_bits() as f32 / 4_294_967_296.0;
        let phi = TAU * e2;
        let cos_t = ((1.0 - e1) / (1.0 + (a * a - 1.0) * e1)).sqrt();
        let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
        let h = (tx * (sin_t * phi.cos()) + ty * (sin_t * phi.sin()) + n * cos_t).normalize();
        let l = 2.0 * n.dot(h) * h - n;
        let nl = n.dot(l);
        if nl <= 0.0 {
            continue;
        }
        let nh = cos_t;
        let d = a * a / (PI * (nh * nh * (a * a - 1.0) + 1.0).powi(2));
        let pdf = d / 4.0;
        let solid = 1.0 / (samples as f32 * pdf + 1e-6);
        let level = (0.5 * (solid / base_texel).log2() + 1.0).max(sharp);
        let c = sample_mips(mips, l, level);
        for k in 0..3 {
            sum[k] += c[k] * nl;
        }
        weight += nl;
    }
    sum.map(|x| x / weight.max(1e-6))
}

type CacheKey = (String, u64, u128);

fn cache() -> &'static Mutex<HashMap<CacheKey, Arc<Lighting>>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, Arc<Lighting>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn file_stamp(path: &Path) -> (u64, u128) {
    std::fs::metadata(path)
        .map(|m| {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            (m.len(), t.map_or(0, |t| t.as_nanos()))
        })
        .unwrap_or((0, 0))
}

/// La iluminación preparada de un entorno (recordada por preajuste o por
/// archivo y fecha: cambiar el giro o la intensidad no la recalcula).
pub fn lighting(doc: &Document, env: &Environment) -> Result<Arc<Lighting>, String> {
    let key = match &env.image {
        Some(name) => {
            let path = doc.asset_path(name);
            let (len, time) = file_stamp(&path);
            (path.display().to_string(), len, time)
        }
        None => (format!("preset:{}", env.preset.name()), 0, 0),
    };
    if let Some(l) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(l.clone());
    }
    let map = match &env.image {
        Some(name) => {
            let path = doc.asset_path(name);
            let bytes = std::fs::read(&path).map_err(|e| format!("environment: {}: {e}", path.display()))?;
            decode_env_image(&path, &bytes).map_err(|e| format!("environment: {}: {e}", path.display()))?
        }
        None => preset_map(env.preset),
    };
    let l = Arc::new(prepare(map));
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.len() > 8 {
        c.clear();
    }
    c.insert(key, l.clone());
    Ok(l)
}

/// El entorno de la escena listo para sombrear (None si no tiene).
pub fn scene_light(doc: &Document) -> Result<Option<SceneLight>, String> {
    let Some(env) = &doc.environment else {
        return Ok(None);
    };
    Ok(Some(SceneLight {
        lighting: lighting(doc, env)?,
        rotation: (env.rotation as f32).to_radians(),
        intensity: env.intensity as f32,
        background: env.background,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_round_trip() {
        for d in [
            Vec3::X,
            -Vec3::Z,
            Vec3::new(0.3, 0.8, -0.52).normalize(),
            Vec3::new(-0.6, -0.2, 0.77).normalize(),
        ] {
            let [u, v] = dir_to_uv(d);
            assert!((uv_to_dir(u, v) - d).length() < 1e-5, "{d}");
        }
        assert!((dir_to_uv(-Vec3::Z)[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn uniform_sky_lights_evenly() {
        // Cielo constante: difuso igual en todas direcciones (normalizado a 1)
        // y reflejos iguales al cielo en cualquier rugosidad.
        let l = prepare(EnvMap::from_fn(128, 64, |_| [0.5, 0.5, 0.5]));
        for n in [Vec3::Y, -Vec3::Y, Vec3::X, Vec3::new(0.2, -0.5, 0.84).normalize()] {
            assert!((luma(l.diffuse_raw(n)) - 1.0).abs() < 0.02, "{n}: {:?}", l.diffuse_raw(n));
            for r in [0.0, 0.5, 1.0] {
                assert!((luma(l.specular_raw(n, r)) - 1.0).abs() < 0.03, "{n} {r}");
            }
        }
    }

    #[test]
    fn presets_light_from_their_sun() {
        let l = prepare(preset_map(EnvPreset::Sky));
        let sun = dir(35.0, 50.0);
        // Normalizado: el lado del sol a 1, el contrario mucho más oscuro.
        assert!((luma(l.diffuse_raw(sun)) - 1.0).abs() < 0.05);
        assert!(luma(l.diffuse_raw(-sun)) < 0.4);
        // El reflejo nítido del sol es muy brillante; con rugosidad 1, suave.
        assert!(luma(l.specular_raw(sun, 0.0)) > 20.0);
        assert!(luma(l.specular_raw(sun, 1.0)) < 5.0);
        let light =
            SceneLight { lighting: Arc::new(l), rotation: PI / 2.0, intensity: 2.0, background: true };
        // Girado 90°: el sol está donde antes estaba 90° menos.
        let turned = glam::Quat::from_rotation_y(PI / 2.0) * sun;
        assert!((luma(light.diffuse(turned)) - 2.0).abs() < 0.1);
        for p in EnvPreset::ALL {
            let l = prepare(preset_map(p));
            assert!(l.sh.iter().flatten().all(|x| x.is_finite()), "{p:?}");
        }
    }

    #[test]
    fn presets_find_their_dominant_light() {
        let near = |a: Vec3, b: Vec3, deg: f32| a.dot(b) > deg.to_radians().cos();
        let sky = prepare(preset_map(EnvPreset::Sky));
        let sun = sky.sun.expect("el cielo tiene sol");
        assert!(near(sun.dir, dir(35.0, 50.0), 1.0), "{sun:?}");
        assert!(sun.radius.to_degrees() < 3.0, "{sun:?}");
        // Buena parte de la luz de una cara que mira al sol viene de él.
        assert!(luma(sun.color) > 0.4 * luma(sh_eval(&sky.sh, sun.dir)), "{sun:?}");
        let studio = prepare(preset_map(EnvPreset::Studio)).sun.expect("el estudio tiene foco");
        assert!(near(studio.dir, dir(40.0, 35.0), 3.0), "{studio:?}");
        assert!(studio.radius.to_degrees() > 8.0, "foco grande, sombras suaves: {studio:?}");
        let sunset = prepare(preset_map(EnvPreset::Sunset)).sun.expect("el atardecer tiene sol");
        assert!(near(sunset.dir, dir(-70.0, 5.0), 1.5), "{sunset:?}");
        assert!(prepare(preset_map(EnvPreset::Overcast)).sun.is_none());

        // Sin sombra ni oclusión, por partes da casi lo mismo que entero, y
        // a la sombra se queda con el cielo.
        let light = SceneLight { lighting: Arc::new(sky), rotation: 0.7, intensity: 1.5, background: false };
        let world_sun = light.sun().unwrap().dir;
        assert!(near(world_sun, glam::Quat::from_rotation_y(0.7) * sun.dir, 0.2));
        for n in [world_sun, Vec3::Y, Vec3::X, -Vec3::Z, Vec3::new(0.3, -0.4, 0.86).normalize()] {
            let v = (n + Vec3::new(0.1, 0.5, 0.2)).normalize();
            let whole = light.shade(n, v, [0.8, 0.6, 0.4], 0.0, 0.5);
            let parts = light.shade_split(n, v, [0.8, 0.6, 0.4], 0.0, 0.5);
            let lit = parts.combine(1.0, 1.0, 1.0);
            assert!((luma(lit) - luma(whole)).abs() < 0.12 * luma(whole) + 0.03, "{n}: {lit:?} {whole:?}");
            let shadowed = parts.combine(1.0, 0.0, 1.0);
            assert!(luma(shadowed) <= luma(lit) + 1e-6);
        }
        let facing = light.shade_split(world_sun, world_sun, [1.0; 3], 0.0, 0.5);
        assert!(luma(facing.combine(1.0, 0.0, 1.0)) < 0.7 * luma(facing.combine(1.0, 1.0, 1.0)));
        // Un espejo que refleja el sol lo pierde a la sombra.
        let n = (world_sun + Vec3::Y).normalize();
        let mirror = light.shade_split(n, (2.0 * n.dot(world_sun) * n - world_sun).normalize(), [0.9; 3], 1.0, 0.05);
        assert!(mirror.sun_specular > 0.9, "{mirror:?}");
    }

    #[test]
    fn hdr_files_decode_with_and_without_rle() {
        let (w, h) = (16usize, 3usize);
        let pixel = |x: usize, y: usize| -> [u8; 4] { [(x * 10) as u8, (y * 50) as u8, 128, 129] };
        let mut flat = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 3 +X 16\n".to_vec();
        let mut rle = flat.clone();
        for y in 0..h {
            for x in 0..w {
                flat.extend_from_slice(&pixel(x, y));
            }
            rle.extend_from_slice(&[2, 2, 0, w as u8]);
            for ch in 0..4 {
                if ch == 3 {
                    // Una tirada: 16 veces 129.
                    rle.extend_from_slice(&[128 + 16, 129]);
                } else {
                    rle.push(w as u8);
                    rle.extend((0..w).map(|x| pixel(x, y)[ch]));
                }
            }
        }
        let a = decode_hdr(&flat).unwrap();
        let b = decode_hdr(&rle).unwrap();
        assert_eq!((a.width, a.height), (16, 3));
        assert_eq!(a.data, b.data);
        // 129 = exponente 1: valor = byte · 2^(1-8) / ... = byte/128.
        assert!((a.data[16 * 2 + 3][0] - 30.0 / 128.0).abs() < 1e-6);
        assert!(decode_hdr(b"P6\n").is_err());
        assert!(decode_hdr(&flat[..flat.len() - 5]).is_err());
    }

    /// Un .exr de `w`×`h` en memoria (16 bits, compresión ZIP como los de Poly Haven).
    fn exr_bytes(w: usize, h: usize, color: impl Fn(usize, usize) -> [f32; 3] + Sync) -> Vec<u8> {
        use exr::prelude::*;
        let channels = SpecificChannels::rgb(|Vec2(x, y)| {
            let [r, g, b] = color(x, y);
            (f16::from_f32(r), f16::from_f32(g), f16::from_f32(b))
        });
        let mut layer = Layer::new((w, h), LayerAttributes::default(), Encoding::SMALL_LOSSLESS, channels);
        layer.encoding.compression = Compression::ZIP16;
        let mut out = std::io::Cursor::new(Vec::new());
        Image::from_layer(layer).write().non_parallel().to_buffered(&mut out).unwrap();
        out.into_inner()
    }

    #[test]
    fn exr_files_decode_and_light_like_hdr() {
        // Arriba cálido y brillante, abajo oscuro: la luz que llega desde arriba es mayor.
        let bytes =
            exr_bytes(32, 16, |x, y| if y < 8 { [4.0, 3.0, 2.0 + x as f32 / 64.0] } else { [0.05; 3] });
        let map = decode_exr(&bytes).unwrap();
        assert_eq!((map.width, map.height), (32, 16));
        assert_eq!(map.data[0], [4.0, 3.0, 2.0]);
        assert!((map.data[31][2] - (2.0 + 31.0 / 64.0)).abs() < 2e-3, "{:?}", map.data[31]);
        assert!((map.data[32 * 15][0] - 0.05).abs() < 1e-3);
        let light = prepare(map);
        assert!(light.diffuse_raw(Vec3::Y)[0] > light.diffuse_raw(-Vec3::Y)[0] * 4.0);
        assert!(decode_exr(&bytes[..bytes.len() / 2]).is_err());
        assert!(decode_exr(b"#?RADIANCE\n").is_err());
        // Por la extensión del archivo.
        let path = std::path::Path::new("cielo.EXR");
        assert_eq!(decode_env_image(path, &bytes).unwrap().width, 32);
    }
}
