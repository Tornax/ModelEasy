//! Trazado de caminos (path tracing) en CPU para imágenes de presentación.
//!
//! Cada muestra sigue la luz desde la cámara rebotando en las superficies:
//! sombras, oclusión, luz rebotada entre objetos y reflejos con el mismo
//! modelo PBR que glTF (difuso de Lambert + GGX con Smith y Fresnel de
//! Schlick). Las luces son el entorno (con muestreo de importancia de su
//! imagen) y los materiales emisivos, combinadas con el muestreo del
//! material por importancia múltiple (heurística de la potencia). La
//! opacidad es cobertura, como en los motores: el rayo atraviesa con
//! probabilidad 1 - opacity, sin refracción.
//!
//! El suelo (y = 0, o lo más bajo de la escena) solo recoge sombras: su
//! color es el fondo multiplicado por la luz que le llega con los objetos
//! entre la luz que le llegaría sin ellos.
//!
//! Las muestras se reparten en dos mitades (pares e impares): su diferencia
//! estima la varianza de cada píxel, que guía al eliminador de ruido (un
//! filtro à-trous con bordes por normal, plano y luminancia sobre la luz
//! dividida por el albedo, como SVGF).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use glam::{DMat4, DQuat, DVec3};
use modeleasy_core::{AlphaMode, Document};
use modeleasy_geom::bvh::{Bvh, Hit};
use modeleasy_geom::environment::{self, SceneLight};

use crate::canvas::Canvas;
use crate::preview::{checker, srgb, tonemap, Camera, Prepared, Tri};

use std::f64::consts::{PI, TAU};

/// Ajustes del trazado.
#[derive(Clone, Debug, PartialEq)]
pub struct TraceOptions {
    /// Muestras por píxel (al menos 2).
    pub samples: u32,
    /// Rebotes de luz como mucho.
    pub bounces: u32,
    /// Quita el ruido al final.
    pub denoise: bool,
    /// Para antes con las muestras que lleve si se pasa de este tiempo (al
    /// menos hace una pasada).
    pub time_limit: Option<Duration>,
}

impl Default for TraceOptions {
    fn default() -> Self {
        TraceOptions { samples: 64, bounces: 6, denoise: true, time_limit: None }
    }
}

impl TraceOptions {
    /// Muestras de `draft`.
    pub const DRAFT: u32 = 16;
    /// Muestras de `final`.
    pub const FINAL: u32 = 128;

    /// La calidad por su nombre: `preview` (rasterizado, None), `draft` o `final`.
    pub fn quality(name: &str) -> Result<Option<TraceOptions>, String> {
        let samples = match name.trim().to_lowercase().as_str() {
            "preview" | "raster" | "rapida" | "rápida" => return Ok(None),
            "draft" | "borrador" => Self::DRAFT,
            "final" | "high" | "alta" => Self::FINAL,
            other => return Err(format!("calidad desconocida '{other}': preview, draft o final")),
        };
        Ok(Some(TraceOptions { samples, ..TraceOptions::default() }))
    }
}

/// Lo que se prepara una vez para trazar varias vistas de la misma escena.
pub(crate) struct TraceScene {
    bvh: Bvh,
    light: SceneLight,
    env: EnvSampler,
    emitters: Emitters,
    /// Altura del suelo que recoge sombras.
    ground_y: f64,
    /// Separación de los rayos que salen de una superficie.
    eps: f64,
    checker: bool,
}

impl TraceScene {
    pub(crate) fn new(doc: &Document, prep: &Prepared, checker: bool) -> TraceScene {
        let bvh = Bvh::from_triangles(&prep.tris.iter().map(|t| t.p).collect::<Vec<_>>());
        // Sin entorno, el estudio (sin verse de fondo).
        let light = prep.light.clone().unwrap_or_else(|| SceneLight {
            lighting: environment::lighting(doc, &modeleasy_core::Environment::default())
                .expect("un preajuste no lee archivos"),
            rotation: 0.0,
            intensity: 1.0,
            background: false,
        });
        let env = EnvSampler::new(&light);
        let emitters = Emitters::new(prep, checker);
        let size = if prep.tris.is_empty() { 1.0 } else { (prep.hi - prep.lo).length() + prep.hi.abs().max(prep.lo.abs()).max_element() };
        let ground_y = if prep.tris.is_empty() { 0.0 } else { prep.lo.y.min(0.0) };
        TraceScene { bvh, light, env, emitters, ground_y, eps: (size * 1e-7).max(1e-9), checker }
    }

    fn sky(&self, d: DVec3) -> DVec3 {
        rgb(self.light.sky(d.as_vec3()))
    }

    /// Cobertura del punto que encontró un rayo: la opacidad por el alfa de
    /// la textura (todo o nada con mask).
    fn opacity(&self, prep: &Prepared, hit: &Hit) -> f64 {
        let tri = &prep.tris[hit.tri as usize];
        if self.checker || tri.alpha.0 == AlphaMode::Opaque {
            return 1.0;
        }
        let mut a = tri.opacity.clamp(0.0, 1.0);
        if let Some(tex) = tri.texture.map(|k| &prep.textures[k]).filter(|t| t.alpha.is_some()) {
            a *= tex.sample_alpha(tri.tex_uv(uv_at(tri, hit.bary))).unwrap_or(1.0);
        }
        match tri.alpha.0 {
            AlphaMode::Mask => (a >= tri.alpha.1) as u8 as f64,
            _ => a as f64,
        }
    }

    /// El primer impacto que el rayo no atraviesa (la opacidad decide al azar).
    fn intersect(&self, prep: &Prepared, o: DVec3, d: DVec3, rng: &mut Rng) -> Option<Hit> {
        let mut start = o;
        let mut travelled = 0.0;
        for _ in 0..16 {
            let hit = self.bvh.closest(start, d, f64::INFINITY)?;
            let opacity = self.opacity(prep, &hit);
            if opacity >= 1.0 || rng.next() < opacity {
                return Some(Hit { t: travelled + hit.t, ..hit });
            }
            travelled += hit.t + self.eps;
            start = o + d * travelled;
        }
        None
    }

    /// La fracción de luz que pasa de `o` hacia `d` en `max` metros.
    fn transmittance(&self, prep: &Prepared, o: DVec3, d: DVec3, max: f64) -> f64 {
        let mut through = 1.0;
        let mut travelled = 0.0;
        for _ in 0..16 {
            let Some(hit) = self.bvh.closest(o + d * travelled, d, max - travelled) else { return through };
            through *= 1.0 - self.opacity(prep, &hit);
            if through < 1e-3 {
                return 0.0;
            }
            travelled += hit.t + self.eps;
            if travelled >= max {
                return through;
            }
        }
        0.0
    }

    /// El punto de la superficie que encontró un rayo `d`.
    fn surface(&self, prep: &Prepared, hit: &Hit, d: DVec3) -> Surface {
        let tri = &prep.tris[hit.tri as usize];
        let b = hit.bary;
        let p = tri.p[0] * b[0] + tri.p[1] * b[1] + tri.p[2] * b[2];
        // Las dos caras se sombrean igual: las normales miran al rayo.
        let mut ng = tri.face_n;
        if ng == DVec3::ZERO {
            ng = -d;
        } else if ng.dot(d) > 0.0 {
            ng = -ng;
        }
        let mut ns = (tri.n[0] * b[0] + tri.n[1] * b[1] + tri.n[2] * b[2]).normalize_or_zero();
        if ns == DVec3::ZERO {
            ns = ng;
        } else if ns.dot(ng) < 0.0 {
            ns = -ns;
        }
        let (b0, b1, b2) = (b[0] as f32, b[1] as f32, b[2] as f32);
        let uv = uv_at(tri, b);
        let tuv = tri.tex_uv(uv);
        let texture = tri.texture.filter(|_| !self.checker).map(|k| &prep.textures[k]);
        if let (Some(frame), Some(tex)) = (tri.tangent, texture) {
            if let Some(m) = tex.sample_normal(tuv) {
                let t = frame[0].0 * b[0] + frame[1].0 * b[1] + frame[2].0 * b[2];
                let t = (t - ns * ns.dot(t)).normalize_or_zero();
                if t != DVec3::ZERO {
                    let bt = ns.cross(t) * frame[0].1;
                    let mapped = (t * m[0] as f64 + bt * m[1] as f64 + ns * m[2] as f64).normalize_or_zero();
                    if mapped != DVec3::ZERO {
                        ns = mapped;
                    }
                }
            }
        }
        // La normal de sombreado no puede dar la espalda a la cámara.
        let wo = -d;
        let facing = ns.dot(wo);
        if facing < 1e-3 {
            ns = (ns + wo * (1e-3 - facing)).normalize();
        }
        let albedo = if self.checker {
            checker(uv, tri.has_uv)
        } else {
            let mut c = texture.map_or(tri.color, |t| t.sample(tuv));
            if let Some(vc) = tri.vcolor {
                for k in 0..3 {
                    c[k] *= vc[0][k] * b0 + vc[1][k] * b1 + vc[2][k] * b2;
                }
            }
            c
        };
        // El trazado calcula su propia oclusión: del mapa ORM solo usa rugosidad y metálico.
        let (metallic, rough) = match texture.and_then(|t| t.sample_orm(tuv)) {
            _ if self.checker => (0.0, 0.8),
            Some(o) => (o[2] as f64, o[1] as f64),
            None => (tri.pbr[0] as f64, tri.pbr[1] as f64),
        };
        let emissive = texture.and_then(|t| t.sample_emissive(tuv)).unwrap_or(tri.emissive);
        let rough = rough.clamp(0.04, 1.0);
        Surface {
            p,
            ng,
            ns,
            albedo: rgb(albedo).clamp(DVec3::ZERO, DVec3::ONE),
            metallic: metallic.clamp(0.0, 1.0),
            alpha: rough * rough,
            emissive: rgb(emissive),
        }
    }

    /// Luz directa del entorno y de los emisivos en `s` hacia `wo`.
    fn direct(&self, prep: &Prepared, s: &Surface, wo: DVec3, rng: &mut Rng) -> DVec3 {
        let mut out = DVec3::ZERO;
        let (wi, pdf) = self.env.sample(rng);
        if pdf > 0.0 && wi.dot(s.ng) > 0.0 {
            let (f, pdf_bsdf) = s.eval(wo, wi);
            if f != DVec3::ZERO {
                let through = self.transmittance(prep, s.offset(wi, self.eps), wi, f64::INFINITY);
                if through > 0.0 {
                    out += f * self.sky(wi) * (through * power_heuristic(pdf, pdf_bsdf) / pdf);
                }
            }
        }
        if let Some(e) = self.emitters.sample(prep, s.p, rng) {
            if e.wi.dot(s.ng) > 0.0 {
                let (f, pdf_bsdf) = s.eval(wo, e.wi);
                if f != DVec3::ZERO {
                    let max = e.dist * (1.0 - 1e-6) - 2.0 * self.eps;
                    let through = self.transmittance(prep, s.offset(e.wi, self.eps), e.wi, max);
                    if through > 0.0 {
                        out += f * e.radiance * (through * power_heuristic(e.pdf, pdf_bsdf) / e.pdf);
                    }
                }
            }
        }
        out
    }

    /// Luz que sale de `s` hacia `wo` (sin su emisión propia).
    fn path(&self, prep: &Prepared, mut s: Surface, mut wo: DVec3, bounces: u32, rng: &mut Rng) -> DVec3 {
        let mut out = DVec3::ZERO;
        let mut beta = DVec3::ONE;
        for depth in 0..bounces.max(1) {
            let direct = beta * self.direct(prep, &s, wo, rng);
            out += if depth == 0 { direct } else { clamp_firefly(direct) };
            if depth + 1 >= bounces {
                break;
            }
            let Some((wi, weight, pdf)) = s.sample(wo, rng) else { break };
            beta *= weight;
            if depth >= 2 {
                // Ruleta rusa: los caminos que apenas aportan terminan.
                let q = beta.max_element().min(0.95);
                if rng.next() >= q {
                    break;
                }
                beta /= q;
            }
            let o = s.offset(wi, self.eps);
            match self.intersect(prep, o, wi, rng) {
                None => {
                    let light = beta * self.sky(wi) * power_heuristic(pdf, self.env.pdf(wi));
                    out += if depth == 0 { light } else { clamp_firefly(light) };
                    break;
                }
                Some(hit) => {
                    let next = self.surface(prep, &hit, wi);
                    if next.emissive != DVec3::ZERO {
                        let cos = next.ng.dot(-wi).abs();
                        let light_pdf = self.emitters.pdf(hit.tri, hit.t, cos);
                        let light = beta * next.emissive * power_heuristic(pdf, light_pdf);
                        out += if depth == 0 { light } else { clamp_firefly(light) };
                    }
                    s = next;
                    wo = -wi;
                }
            }
            if beta == DVec3::ZERO {
                break;
            }
        }
        out
    }

    /// Luz que llega al suelo en `p` con los objetos (sombra) y sin ellos.
    fn ground_light(&self, prep: &Prepared, p: DVec3, rng: &mut Rng) -> (DVec3, DVec3) {
        let o = p + DVec3::Y * self.eps;
        let (mut shadowed, mut open) = (DVec3::ZERO, DVec3::ZERO);
        // Direcciones del entorno y del coseno, con sus pesos. Solo cuestan
        // rayos de sombra: varias por muestra quitan casi todo el ruido.
        let k = GROUND_RAYS as f64;
        for _ in 0..GROUND_RAYS {
            let (wi, pdf) = self.env.sample(rng);
            if pdf > 0.0 && wi.y > 0.0 {
                let c = self.sky(wi) * (wi.y * power_heuristic(pdf, wi.y / PI) / (pdf * k));
                open += c;
                shadowed += c * self.transmittance(prep, o, wi, f64::INFINITY);
            }
            let wi = cosine_sample(DVec3::Y, rng);
            let pdf = wi.y / PI;
            if pdf > 1e-12 {
                let c = self.sky(wi) * (wi.y * power_heuristic(pdf, self.env.pdf(wi)) / (pdf * k));
                open += c;
                shadowed += c * self.transmittance(prep, o, wi, f64::INFINITY);
            }
        }
        // Los emisivos iluminan el suelo (más luz que sin ellos).
        if let Some(e) = self.emitters.sample(prep, p, rng) {
            if e.wi.y > 0.0 {
                let max = e.dist * (1.0 - 1e-6) - 2.0 * self.eps;
                shadowed += e.radiance * (e.wi.y / e.pdf * self.transmittance(prep, o, e.wi, max));
            }
        }
        (shadowed, open)
    }
}

/// Punto de una superficie con su material.
struct Surface {
    p: DVec3,
    /// Normal geométrica, del lado del rayo que llegó.
    ng: DVec3,
    /// Normal de sombreado (interpolada y con el mapa de normales).
    ns: DVec3,
    albedo: DVec3,
    metallic: f64,
    /// Rugosidad al cuadrado (α de GGX).
    alpha: f64,
    emissive: DVec3,
}

impl Surface {
    fn offset(&self, dir: DVec3, eps: f64) -> DVec3 {
        let side = if dir.dot(self.ng) >= 0.0 { 1.0 } else { -1.0 };
        self.p + self.ng * (eps * side)
    }

    fn f0(&self) -> DVec3 {
        DVec3::splat(0.04).lerp(self.albedo, self.metallic)
    }

    /// Probabilidad de muestrear el reflejo (y no el difuso) mirando desde `wo`.
    fn specular_chance(&self, nv: f64) -> f64 {
        let f0 = self.f0();
        let fs = luma(f0 + (DVec3::ONE - f0) * (1.0 - nv).powi(5));
        let fd = luma(self.albedo) * (1.0 - self.metallic);
        if fd <= 1e-6 {
            1.0
        } else {
            (fs / (fs + fd)).clamp(0.1, 0.9)
        }
    }

    /// BSDF por el coseno y la densidad con la que `sample` elige `wi`.
    fn eval(&self, wo: DVec3, wi: DVec3) -> (DVec3, f64) {
        let n = self.ns;
        let (nl, nv) = (n.dot(wi), n.dot(wo));
        if nl <= 0.0 || nv <= 0.0 || wi.dot(self.ng) <= 0.0 {
            return (DVec3::ZERO, 0.0);
        }
        let h = (wo + wi).normalize();
        let (nh, vh) = (n.dot(h).max(0.0), wo.dot(h).max(0.0));
        let a2 = self.alpha * self.alpha;
        let d = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2));
        let g1 = |x: f64| 2.0 * x / (x + (a2 + (1.0 - a2) * x * x).sqrt());
        let schlick = (1.0 - vh).powi(5);
        let f0 = self.f0();
        let fresnel = f0 + (DVec3::ONE - f0) * schlick;
        let spec = fresnel * (d * g1(nv) * g1(nl) / (4.0 * nv * nl));
        let kd = (1.0 - self.metallic) * (1.0 - (0.04 + 0.96 * schlick));
        let diff = self.albedo * (kd / PI);
        let ps = self.specular_chance(nv);
        let pdf = ps * d * g1(nv) / (4.0 * nv) + (1.0 - ps) * nl / PI;
        ((spec + diff) * nl, pdf)
    }

    /// Una dirección de salida según el material: (wi, f·cos/pdf, pdf).
    fn sample(&self, wo: DVec3, rng: &mut Rng) -> Option<(DVec3, DVec3, f64)> {
        let n = self.ns;
        let nv = n.dot(wo);
        if nv <= 0.0 {
            return None;
        }
        let wi = if rng.next() < self.specular_chance(nv) {
            let (t, b) = basis(n);
            let local = DVec3::new(wo.dot(t), wo.dot(b), nv);
            let h = sample_vndf(local, self.alpha, rng.next(), rng.next());
            let h = t * h.x + b * h.y + n * h.z;
            2.0 * wo.dot(h) * h - wo
        } else {
            cosine_sample(n, rng)
        };
        let (f, pdf) = self.eval(wo, wi);
        if pdf <= 1e-12 || f == DVec3::ZERO {
            return None;
        }
        Some((wi, f / pdf, pdf))
    }
}

/// Microfaceta visible de GGX (Heitz 2018) para `v` en el espacio local (z = normal).
fn sample_vndf(v: DVec3, alpha: f64, u1: f64, u2: f64) -> DVec3 {
    let vh = DVec3::new(alpha * v.x, alpha * v.y, v.z).normalize();
    let len2 = vh.x * vh.x + vh.y * vh.y;
    let t1 = if len2 > 0.0 { DVec3::new(-vh.y, vh.x, 0.0) / len2.sqrt() } else { DVec3::X };
    let t2 = vh.cross(t1);
    let r = u1.sqrt();
    let phi = TAU * u2;
    let p1 = r * phi.cos();
    let s = 0.5 * (1.0 + vh.z);
    let p2 = (1.0 - s) * (1.0 - p1 * p1).max(0.0).sqrt() + s * r * phi.sin();
    let nh = t1 * p1 + t2 * p2 + vh * (1.0 - p1 * p1 - p2 * p2).max(0.0).sqrt();
    DVec3::new(alpha * nh.x, alpha * nh.y, nh.z.max(0.0)).normalize()
}

/// Dos vectores perpendiculares a `n` (Duff et al. 2017).
fn basis(n: DVec3) -> (DVec3, DVec3) {
    let sign = 1f64.copysign(n.z);
    let a = -1.0 / (sign + n.z);
    let b = n.x * n.y * a;
    (DVec3::new(1.0 + sign * n.x * n.x * a, sign * b, -sign * n.x), DVec3::new(b, sign + n.y * n.y * a, -n.y))
}

fn cosine_sample(n: DVec3, rng: &mut Rng) -> DVec3 {
    let (t, b) = basis(n);
    let r = rng.next().sqrt();
    let phi = TAU * rng.next();
    (t * (r * phi.cos()) + b * (r * phi.sin()) + n * (1.0 - r * r).max(0.0).sqrt()).normalize()
}

fn power_heuristic(a: f64, b: f64) -> f64 {
    let (a2, b2) = (a * a, b * b);
    if a2 + b2 <= 0.0 {
        0.0
    } else {
        a2 / (a2 + b2)
    }
}

fn luma(c: DVec3) -> f64 {
    0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z
}

/// Rayos de cada clase (entorno y coseno) por muestra que cae en el suelo.
const GROUND_RAYS: usize = 4;

/// Luz rebotada como mucho así de brillante (quita puntos sueltos muy claros).
const FIREFLY: f64 = 4.0;

fn clamp_firefly(c: DVec3) -> DVec3 {
    let l = luma(c);
    if l > FIREFLY {
        c * (FIREFLY / l)
    } else {
        c
    }
}

fn rgb(c: [f32; 3]) -> DVec3 {
    DVec3::new(c[0] as f64, c[1] as f64, c[2] as f64)
}

/// Números aleatorios (splitmix64): deterministas por píxel y muestra.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        let mut r = Rng(seed);
        r.next_u64();
        r
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// En [0, 1).
    fn next(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

// ---------- Luces ----------

/// Muestreo de importancia de la imagen del entorno (brillo por ángulo sólido).
struct EnvSampler {
    width: usize,
    height: usize,
    /// Distribución acumulada de las filas (height + 1 valores, de 0 a 1).
    rows: Vec<f64>,
    /// Distribución acumulada dentro de cada fila (width + 1 por fila).
    cols: Vec<f64>,
    /// Probabilidad de cada píxel.
    prob: Vec<f64>,
    /// Del mundo a la imagen y al revés (el giro del entorno).
    to_map: DQuat,
    from_map: DQuat,
}

impl EnvSampler {
    fn new(light: &SceneLight) -> EnvSampler {
        let map = &light.lighting.background;
        let (w, h) = (map.width, map.height);
        let mean = map.data.iter().map(|c| luma(rgb(*c))).sum::<f64>() / map.data.len().max(1) as f64;
        // Un poco de todo para que ninguna dirección con luz quede sin probabilidad.
        let floor = mean * 0.02 + 1e-9;
        let mut weight = vec![0.0; w * h];
        for y in 0..h {
            let sin = (PI * (y as f64 + 0.5) / h as f64).sin();
            for x in 0..w {
                weight[y * w + x] = (luma(rgb(map.data[y * w + x])).max(0.0) + floor) * sin;
            }
        }
        let total: f64 = weight.iter().sum();
        let prob: Vec<f64> = weight.iter().map(|x| x / total).collect();
        let mut rows = vec![0.0; h + 1];
        let mut cols = vec![0.0; (w + 1) * h];
        for y in 0..h {
            let row = &prob[y * w..(y + 1) * w];
            let sum: f64 = row.iter().sum();
            rows[y + 1] = rows[y] + sum;
            let c = &mut cols[y * (w + 1)..(y + 1) * (w + 1)];
            for x in 0..w {
                c[x + 1] = c[x] + row[x] / sum.max(1e-300);
            }
        }
        let rot = light.rotation as f64;
        EnvSampler {
            width: w,
            height: h,
            rows,
            cols,
            prob,
            to_map: DQuat::from_rotation_y(-rot),
            from_map: DQuat::from_rotation_y(rot),
        }
    }

    /// Una dirección del mundo y su densidad por ángulo sólido.
    fn sample(&self, rng: &mut Rng) -> (DVec3, f64) {
        let y = find(&self.rows, rng.next() * self.rows[self.height]);
        let row = &self.cols[y * (self.width + 1)..(y + 1) * (self.width + 1)];
        let x = find(row, rng.next() * row[self.width]);
        let u = (x as f64 + rng.next()) / self.width as f64;
        let v = (y as f64 + rng.next()) / self.height as f64;
        let d = uv_to_dir(u, v);
        let sin = (v * PI).sin();
        if sin <= 1e-9 {
            return (d, 0.0);
        }
        let pdf = self.prob[y * self.width + x] * (self.width * self.height) as f64 / (2.0 * PI * PI * sin);
        (self.from_map * d, pdf)
    }

    fn pdf(&self, d: DVec3) -> f64 {
        let (u, v) = dir_to_uv(self.to_map * d);
        let sin = (v * PI).sin();
        if sin <= 1e-9 {
            return 0.0;
        }
        let x = ((u * self.width as f64) as usize).min(self.width - 1);
        let y = ((v * self.height as f64) as usize).min(self.height - 1);
        self.prob[y * self.width + x] * (self.width * self.height) as f64 / (2.0 * PI * PI * sin)
    }
}

/// El índice i con cdf[i] <= x < cdf[i + 1].
fn find(cdf: &[f64], x: f64) -> usize {
    let n = cdf.len() - 1;
    cdf.partition_point(|c| *c <= x).saturating_sub(1).min(n - 1)
}

/// La convención de `environment` en doble precisión.
fn dir_to_uv(d: DVec3) -> (f64, f64) {
    let u = 0.5 + d.x.atan2(-d.z) / TAU;
    (u.rem_euclid(1.0), d.y.clamp(-1.0, 1.0).acos() / PI)
}

fn uv_to_dir(u: f64, v: f64) -> DVec3 {
    let (phi, theta) = ((u - 0.5) * TAU, v * PI);
    DVec3::new(theta.sin() * phi.sin(), theta.cos(), -theta.sin() * phi.cos())
}

/// Las UV de un punto de un triángulo por sus baricéntricas.
fn uv_at(tri: &Tri, b: [f64; 3]) -> [f32; 2] {
    let (b0, b1, b2) = (b[0] as f32, b[1] as f32, b[2] as f32);
    [0, 1].map(|k| tri.uv[0][k] * b0 + tri.uv[1][k] * b1 + tri.uv[2][k] * b2)
}

/// Los triángulos emisivos, elegidos según su potencia (área × brillo).
struct Emitters {
    tris: Vec<u32>,
    cdf: Vec<f64>,
    /// Probabilidad entre el área de cada triángulo (0 si no emite).
    density: Vec<f64>,
}

struct LightSample {
    wi: DVec3,
    dist: f64,
    radiance: DVec3,
    /// Por ángulo sólido.
    pdf: f64,
}

impl Emitters {
    fn new(prep: &Prepared, checker: bool) -> Emitters {
        let mut tris = Vec::new();
        let mut power = Vec::new();
        if !checker {
            // Con mapa emisivo, la potencia es la de su media.
            let means: Vec<Option<DVec3>> = prep
                .textures
                .iter()
                .map(|t| {
                    let e = t.emissive.as_ref()?;
                    Some(e.iter().fold(DVec3::ZERO, |a, c| a + rgb(*c)) / e.len().max(1) as f64)
                })
                .collect();
            for (i, t) in prep.tris.iter().enumerate() {
                let area = (t.p[1] - t.p[0]).cross(t.p[2] - t.p[0]).length() * 0.5;
                let l = luma(t.texture.and_then(|k| means[k]).unwrap_or(rgb(t.emissive)));
                if l > 0.0 && area > 0.0 {
                    tris.push(i as u32);
                    power.push(l * area);
                }
            }
        }
        let total: f64 = power.iter().sum();
        let mut cdf = vec![0.0];
        let mut density = if tris.is_empty() { Vec::new() } else { vec![0.0; prep.tris.len()] };
        for (k, &i) in tris.iter().enumerate() {
            cdf.push(cdf[k] + power[k] / total);
            let t = &prep.tris[i as usize];
            let area = (t.p[1] - t.p[0]).cross(t.p[2] - t.p[0]).length() * 0.5;
            density[i as usize] = power[k] / total / area;
        }
        Emitters { tris, cdf, density }
    }

    /// Un punto de un emisivo visto desde `p`.
    fn sample(&self, prep: &Prepared, p: DVec3, rng: &mut Rng) -> Option<LightSample> {
        if self.tris.is_empty() {
            return None;
        }
        let i = self.tris[find(&self.cdf, rng.next())];
        let t = &prep.tris[i as usize];
        let (r1, r2) = (rng.next().sqrt(), rng.next());
        let bary = [1.0 - r1, r1 * (1.0 - r2), r1 * r2];
        let q = t.p[0] * bary[0] + t.p[1] * bary[1] + t.p[2] * bary[2];
        let n = (t.p[1] - t.p[0]).cross(t.p[2] - t.p[0]).normalize_or_zero();
        let d = q - p;
        let dist = d.length();
        if dist <= 1e-12 {
            return None;
        }
        let wi = d / dist;
        let cos = n.dot(wi).abs();
        if cos < 1e-6 {
            return None;
        }
        let radiance = t
            .texture
            .and_then(|k| prep.textures[k].sample_emissive(t.tex_uv(uv_at(t, bary))))
            .unwrap_or(t.emissive);
        Some(LightSample { wi, dist, radiance: rgb(radiance), pdf: self.density[i as usize] * dist * dist / cos })
    }

    /// Densidad con la que `sample` habría elegido el punto que encontró un rayo.
    fn pdf(&self, tri: u32, dist: f64, cos: f64) -> f64 {
        match self.density.get(tri as usize) {
            Some(&d) if d > 0.0 && cos > 1e-6 => d * dist * dist / cos,
            _ => 0.0,
        }
    }
}

// ---------- Imagen ----------

/// Lo acumulado en una mitad de las muestras de un píxel.
#[derive(Clone, Copy, Default)]
struct Half {
    n: u32,
    /// Luz de los objetos (sin su emisión) y del fondo.
    radiance: DVec3,
    emission: DVec3,
    albedo: DVec3,
    /// Fondo de las muestras que cayeron en el suelo y su luz con y sin sombra.
    ground: DVec3,
    shadowed: DVec3,
    open: DVec3,
}

impl Half {
    fn add(self, o: Half) -> Half {
        Half {
            n: self.n + o.n,
            radiance: self.radiance + o.radiance,
            emission: self.emission + o.emission,
            albedo: self.albedo + o.albedo,
            ground: self.ground + o.ground,
            shadowed: self.shadowed + o.shadowed,
            open: self.open + o.open,
        }
    }

    /// Color medio sin la emisión.
    fn color(&self) -> DVec3 {
        let ratio = DVec3::select(self.open.cmpgt(DVec3::splat(1e-12)), self.shadowed / self.open, DVec3::ONE);
        (self.radiance + self.ground * ratio.clamp(DVec3::ZERO, DVec3::splat(8.0))) / self.n.max(1) as f64
    }

    fn albedo(&self) -> DVec3 {
        (self.albedo / self.n.max(1) as f64).max(DVec3::splat(0.01))
    }
}

#[derive(Clone, Copy, Default)]
struct Pixel {
    half: [Half; 2],
    guide: GuideSum,
}

/// Peso de las muestras que encontraron algo (objeto o suelo) y sus guías.
#[derive(Clone, Copy, Default)]
struct GuideSum {
    hits: f64,
    normal: DVec3,
    pos: DVec3,
    /// Lado de un píxel en metros a esa distancia.
    footprint: f64,
}

impl GuideSum {
    fn add(&mut self, weight: f64, normal: DVec3, pos: DVec3, footprint: f64) {
        self.hits += weight;
        self.normal += normal * weight;
        self.pos += pos * weight;
        self.footprint += footprint * weight;
    }
}

/// Generador de los rayos de la cámara.
struct Rays {
    inv: DMat4,
    cam: Camera,
    perspective: bool,
    width: u32,
    height: u32,
    sky_background: bool,
}

impl Rays {
    fn ray(&self, x: f64, y: f64) -> (DVec3, DVec3) {
        let (sx, sy) = ((x - self.cam.half[0]) / self.cam.scale, (self.cam.half[1] - y) / self.cam.scale);
        if self.perspective {
            let o = self.inv.transform_point3(DVec3::ZERO);
            (o, self.inv.transform_vector3(DVec3::new(sx, sy, -1.0)).normalize())
        } else {
            let o = self.inv.transform_point3(DVec3::new(self.cam.center.x + sx, self.cam.center.y + sy, 0.0));
            (o, self.inv.transform_vector3(-DVec3::Z).normalize())
        }
    }

    fn footprint(&self, t: f64) -> f64 {
        if self.perspective {
            t / self.cam.scale
        } else {
            1.0 / self.cam.scale
        }
    }
}

/// Resultado de trazar una vista.
pub(crate) struct Traced {
    pub(crate) canvas: Canvas,
    pub(crate) samples: u32,
    pub(crate) seconds: f64,
    pub(crate) denoised: bool,
    /// Paró antes de tiempo por `time_limit`.
    pub(crate) timed_out: bool,
}

impl Traced {
    pub(crate) fn summary(&self, opts: &TraceOptions) -> String {
        let samples = if self.samples < opts.samples.max(2) {
            let why = if self.timed_out { " (límite de tiempo)" } else { "" };
            format!("{} de {} muestras{why}", self.samples, opts.samples.max(2))
        } else {
            format!("{} muestras", self.samples)
        };
        let denoise = if self.denoised { ", sin ruido" } else { "" };
        format!("trazado: {samples}, {} rebotes, {:.1} s{denoise}", opts.bounces, self.seconds)
    }
}

/// Reparte las filas de `out` entre los hilos.
fn par_rows<T: Send>(out: &mut [T], width: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(32);
    let rows = Mutex::new(out.chunks_mut(width).enumerate());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let next = rows.lock().unwrap_or_else(|e| e.into_inner()).next();
                let Some((y, row)) = next else { break };
                f(y, row);
            });
        }
    });
}

/// Recibe la imagen tras cada pasada con las muestras que lleva; devuelve si seguir.
pub(crate) type ProgressFn<'a> = &'a mut dyn FnMut(&Canvas, u32) -> bool;

/// Traza una vista de `width` × `height` píxeles. `progress` recibe la imagen
/// tras cada pasada con las muestras que lleva y devuelve si seguir.
pub(crate) fn render(
    scene: &TraceScene,
    prep: &Prepared,
    cam: &Camera,
    perspective: bool,
    (width, height): (u32, u32),
    opts: &TraceOptions,
    mut progress: Option<ProgressFn>,
) -> Traced {
    let start = Instant::now();
    let rays = Rays {
        inv: cam.view.inverse(),
        cam: *cam,
        perspective,
        width,
        height,
        sky_background: perspective && scene.light.background,
    };
    let n = (width * height) as usize;
    let mut pixels = vec![Pixel::default(); n];
    let target = opts.samples.max(2);
    let mut done = 0u32;
    let mut stopped = false;
    let mut timed_out = false;
    while done < target && !stopped {
        // Pasadas cada vez más largas (de 2 a 8 muestras).
        let pass = done.clamp(2, 8).min(target - done);
        let first = done;
        par_rows(&mut pixels, width as usize, |y, row| {
            for (x, px) in row.iter_mut().enumerate() {
                for s in first..first + pass {
                    sample_pixel(scene, prep, &rays, opts.bounces, x as u32, y as u32, s, px);
                }
            }
        });
        done += pass;
        let out_of_time = opts.time_limit.is_some_and(|l| start.elapsed() >= l);
        if let Some(cb) = progress.as_mut() {
            if done < target && !out_of_time {
                let canvas = finish(&pixels, &rays, opts.denoise && done >= 4);
                stopped = !cb(&canvas, done);
            }
        }
        timed_out = out_of_time && done < target;
        stopped |= out_of_time;
    }
    let denoised = opts.denoise && done >= 4;
    let canvas = finish(&pixels, &rays, denoised);
    if let Some(cb) = progress.as_mut() {
        cb(&canvas, done);
    }
    Traced { canvas, samples: done, seconds: start.elapsed().as_secs_f64(), denoised, timed_out }
}

/// Fondo claro de estudio de las vistas trazadas (sRGB, arriba y abajo):
/// más claro que el de la vista previa para que se vean las sombras.
pub(crate) const BACKDROP: [[f32; 3]; 2] = [[0.74, 0.75, 0.77], [0.56, 0.57, 0.6]];

/// El fondo de un píxel: el cielo (en perspectiva con `background`) o el degradado de estudio.
fn background(rays: &Rays, scene: &TraceScene, y: f64, d: DVec3) -> DVec3 {
    if rays.sky_background {
        return scene.sky(d);
    }
    let top = rgb(srgb(BACKDROP[0]));
    let bottom = rgb(srgb(BACKDROP[1]));
    top.lerp(bottom, (y / rays.height.max(1) as f64).clamp(0.0, 1.0))
}

#[allow(clippy::too_many_arguments)]
fn sample_pixel(scene: &TraceScene, prep: &Prepared, rays: &Rays, bounces: u32, x: u32, y: u32, s: u32, px: &mut Pixel) {
    let index = y as u64 * rays.width as u64 + x as u64;
    let mut rng = Rng::new(index.wrapping_mul(0x1_0000_01B3) ^ (s as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
    let (fx, fy) = (x as f64 + rng.next(), y as f64 + rng.next());
    let (o, d) = rays.ray(fx, fy);
    let bg = background(rays, scene, fy, d);
    let half = &mut px.half[(s % 2) as usize];
    half.n += 1;
    // Las capas translúcidas que ve la cámara aportan según su opacidad (sin
    // sorteo: el filtro necesita guías estables); el resto sigue detrás.
    let mut weight = 1.0;
    let mut travelled = 0.0;
    for _ in 0..16 {
        let start = o + d * travelled;
        let hit = scene.bvh.closest(start, d, f64::INFINITY).map(|h| Hit { t: h.t + travelled, ..h });
        let ground = (d.y < -1e-12 && o.y > scene.ground_y)
            .then(|| (scene.ground_y - o.y) / d.y)
            .filter(|t| hit.is_none_or(|h| *t < h.t));
        if let Some(t) = ground {
            let p = o + d * t;
            let (shadowed, open) = scene.ground_light(prep, p, &mut rng);
            half.ground += bg * weight;
            half.shadowed += shadowed * weight;
            half.open += open * weight;
            half.albedo += bg * weight;
            px.guide.add(weight, DVec3::Y, p, rays.footprint(t));
            return;
        }
        let Some(hit) = hit else { break };
        let opacity = scene.opacity(prep, &hit);
        let w = weight * opacity;
        if w > 0.0 {
            let surface = scene.surface(prep, &hit, d);
            half.emission += surface.emissive * w;
            half.albedo += surface.albedo * w;
            px.guide.add(w, surface.ns, surface.p, rays.footprint(hit.t));
            let light = scene.path(prep, surface, -d, bounces, &mut rng);
            // Una muestra rota (NaN) no estropea el píxel.
            if light.is_finite() {
                half.radiance += light * w;
            }
        }
        weight -= w;
        if weight < 1e-3 {
            return;
        }
        travelled = hit.t + scene.eps;
    }
    half.radiance += bg * weight;
    half.albedo += bg * weight;
}

/// La imagen final: color medio, sin ruido si se pide, con la curva de tono.
fn finish(pixels: &[Pixel], rays: &Rays, denoise: bool) -> Canvas {
    let mut canvas = Canvas::new(rays.width, rays.height, [0.0; 3]);
    let n = pixels.len();
    let mut color = vec![DVec3::ZERO; n];
    let mut albedo = vec![DVec3::ONE; n];
    let mut emission = vec![DVec3::ZERO; n];
    let mut variance = vec![0.0; n];
    let mut guide = vec![Guide::default(); n];
    for (i, px) in pixels.iter().enumerate() {
        let all = px.half[0].add(px.half[1]);
        albedo[i] = all.albedo();
        color[i] = all.color() / albedo[i];
        emission[i] = all.emission / all.n.max(1) as f64;
        let g = &px.guide;
        if g.hits > 1e-3 {
            let [a, b] = px.half.map(|h| luma(h.color() / h.albedo()));
            // Varianza de la media: (A - B)² / 4 con A y B las medias de cada mitad.
            variance[i] = if px.half[0].n > 0 && px.half[1].n > 0 { (a - b).powi(2) / 4.0 } else { 0.0 };
            guide[i] = Guide {
                valid: true,
                normal: g.normal.normalize_or_zero(),
                pos: g.pos / g.hits,
                footprint: g.footprint / g.hits,
            };
        }
    }
    if denoise {
        color = atrous(rays.width as usize, &color, &variance, &guide);
    }
    for i in 0..n {
        let c = color[i] * albedo[i] + emission[i];
        let c = if c.is_finite() { c.max(DVec3::ZERO) } else { DVec3::ZERO };
        canvas.pixels[i] = tonemap([c.x as f32, c.y as f32, c.z as f32]);
    }
    canvas
}

// ---------- Eliminador de ruido ----------

#[derive(Clone, Copy, Default)]
struct Guide {
    /// El píxel vio una superficie (no solo fondo).
    valid: bool,
    normal: DVec3,
    pos: DVec3,
    footprint: f64,
}

/// Pasadas del filtro (separación 1, 2, 4, 8 y 16 píxeles).
const ATROUS_PASSES: u32 = 5;
/// Cuántas desviaciones típicas de luminancia se mezclan.
const SIGMA_LUMA: f64 = 4.0;

/// Filtro à-trous guiado (SVGF sin parte temporal) sobre la luz dividida
/// por el albedo. Solo mezcla píxeles con superficie.
fn atrous(width: usize, color: &[DVec3], variance: &[f64], guide: &[Guide]) -> Vec<DVec3> {
    const KERNEL: [f64; 3] = [3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];
    let height = color.len() / width.max(1);
    let at = |x: usize, y: usize| y * width + x;
    // La varianza de un píxel suelto es muy ruidosa: se suaviza con sus vecinos.
    let mut var = vec![0.0; color.len()];
    par_rows(&mut var, width, |y, row| {
        for (x, out) in row.iter_mut().enumerate() {
            let (mut sum, mut weight) = (0.0, 0.0);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (qx, qy) = (x as i64 + dx, y as i64 + dy);
                    if qx < 0 || qy < 0 || qx >= width as i64 || qy >= height as i64 {
                        continue;
                    }
                    let q = at(qx as usize, qy as usize);
                    if !guide[q].valid {
                        continue;
                    }
                    let w = KERNEL[dx.unsigned_abs() as usize] * KERNEL[dy.unsigned_abs() as usize];
                    sum += variance[q] * w;
                    weight += w;
                }
            }
            *out = if weight > 0.0 { sum / weight } else { 0.0 };
        }
    });
    let mut current: Vec<(DVec3, f64)> = color.iter().copied().zip(var).collect();
    for pass in 0..ATROUS_PASSES {
        let step = 1i64 << pass;
        let src = &current;
        let mut next = current.clone();
        par_rows(&mut next, width, |y, row| {
            for (x, out) in row.iter_mut().enumerate() {
                let p = at(x, y);
                let g = &guide[p];
                if !g.valid {
                    continue;
                }
                let (cp, vp) = src[p];
                let lp = luma(cp);
                let sigma = SIGMA_LUMA * vp.max(0.0).sqrt() + 1e-4;
                let (mut sum, mut weight, mut var_sum) = (DVec3::ZERO, 0.0, 0.0);
                for dy in -2i64..=2 {
                    for dx in -2i64..=2 {
                        let (qx, qy) = (x as i64 + dx * step, y as i64 + dy * step);
                        if qx < 0 || qy < 0 || qx >= width as i64 || qy >= height as i64 {
                            continue;
                        }
                        let q = at(qx as usize, qy as usize);
                        let h = &guide[q];
                        if !h.valid {
                            continue;
                        }
                        let (cq, vq) = src[q];
                        let k = KERNEL[dx.unsigned_abs() as usize] * KERNEL[dy.unsigned_abs() as usize];
                        let wn = g.normal.dot(h.normal).max(0.0).powi(32);
                        // Distancia al plano del píxel, en píxeles de distancia.
                        let reach = g.footprint * ((dx * dx + dy * dy) as f64).sqrt().max(1.0) * step as f64;
                        let plane = g.normal.dot(h.pos - g.pos).abs();
                        let wz = (-plane / (reach + 1e-12)).exp();
                        let wl = (-(lp - luma(cq)).abs() / sigma).exp();
                        let w = k * wn * wz * wl;
                        sum += cq * w;
                        var_sum += vq * w * w;
                        weight += w;
                    }
                }
                if weight > 0.0 {
                    *out = (sum / weight, var_sum / (weight * weight));
                }
            }
        });
        current = next;
    }
    current.into_iter().map(|(c, _)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::{prepare, PreviewOptions, View};
    use modeleasy_geom::environment::{prepare as prepare_env, EnvMap};
    use std::sync::Arc;

    fn scene(json: &str) -> (Document, modeleasy_geom::EvaluatedScene) {
        let doc = Document::from_json(json).unwrap();
        let scene = modeleasy_geom::evaluate(&doc).unwrap();
        (doc, scene)
    }

    /// Radiancia lineal (sin curva de tono) media de una vista trazada de la
    /// escena con un entorno dado, en los píxeles que cumplan `keep`.
    fn uniform_light() -> SceneLight {
        SceneLight {
            lighting: Arc::new(prepare_env(EnvMap::from_fn(64, 32, |_| [0.5, 0.5, 0.5]))),
            rotation: 0.0,
            intensity: 1.0,
            background: false,
        }
    }

    /// Radiancia lineal de cada píxel de la vista frontal (sin suelo ni ruido quitado).
    fn radiance(doc: &Document, ev: &modeleasy_geom::EvaluatedScene, light: Option<SceneLight>, samples: u32) -> (Vec<Pixel>, Rays) {
        let opts = PreviewOptions { views: vec![View::Front], size: 32, ..PreviewOptions::default() };
        let mut prep = prepare(doc, ev, &opts);
        if let Some(l) = light {
            prep.light = Some(l);
        }
        let mut scene = TraceScene::new(doc, &prep, false);
        scene.ground_y = -1e9;
        let half = (prep.hi - prep.lo).max_element() * 0.6;
        let vc = crate::preview::view_camera(View::Front, doc, &prep, (32, 32), half).cam;
        let rays = Rays { inv: vc.view.inverse(), cam: vc, perspective: false, width: 32, height: 32, sky_background: false };
        let mut pixels = vec![Pixel::default(); 32 * 32];
        for (i, px) in pixels.iter_mut().enumerate() {
            for s in 0..samples {
                sample_pixel(&scene, &prep, &rays, 8, (i % 32) as u32, (i / 32) as u32, s, px);
            }
        }
        (pixels, rays)
    }

    fn mean_center(pixels: &[Pixel]) -> DVec3 {
        // Los 8×8 píxeles del centro (dentro del objeto).
        let mut sum = DVec3::ZERO;
        for y in 12..20 {
            for x in 12..20 {
                let all = pixels[y * 32 + x].half[0].add(pixels[y * 32 + x].half[1]);
                sum += all.color();
            }
        }
        sum / 64.0
    }

    #[test]
    fn white_furnace_keeps_energy() {
        // Una esfera convexa en un cielo uniforme (normalizado a 1): un mate
        // de albedo 0.8 devuelve ~0.8 y un metal blanco pulido, ~1.
        for (material, lo, hi) in [
            (r##"{"name": "m", "color": "#e7e7e7", "roughness": 1}"##, 0.74, 0.86),
            (r##"{"name": "m", "color": "#ffffff", "metallic": 1, "roughness": 0.3}"##, 0.93, 1.02),
        ] {
            let (doc, ev) = scene(&format!(
                r#"{{"name": "t", "materials": [{material}],
                "objects": [{{"name": "bola", "material": "m", "ops": [{{"op": "sphere", "radius": 1, "segments": 48, "rings": 24}}]}}]}}"#
            ));
            let (pixels, _) = radiance(&doc, &ev, Some(uniform_light()), 64);
            let c = mean_center(&pixels);
            assert!((lo..hi).contains(&luma(c)), "{material}: {c}");
        }
    }

    #[test]
    fn boxes_cast_shadows_on_the_ground() {
        let (doc, ev) = scene(
            r##"{"name": "t", "environment": {"preset": "sky"},
            "objects": [{"name": "caja", "ops": [{"op": "cube", "size": [1, 1, 1], "center": [0, 0.5, 0]}]}]}"##,
        );
        let prep = prepare(&doc, &ev, &PreviewOptions::default());
        let scene = TraceScene::new(&doc, &prep, false);
        assert_eq!(scene.ground_y, 0.0);
        let mut rng = Rng::new(3);
        let mut ratio = |p: DVec3| {
            let (mut shadowed, mut open) = (DVec3::ZERO, DVec3::ZERO);
            for _ in 0..4000 {
                let (s, o) = scene.ground_light(&prep, p, &mut rng);
                shadowed += s;
                open += o;
            }
            luma(shadowed) / luma(open)
        };
        // El sol viene de +X+Z, 50° sobre el horizonte: la sombra de la caja
        // cae hacia -X-Z; lejos no hay nada que tape.
        let (shade, far) = (ratio(DVec3::new(-0.7, 0.0, -0.85)), ratio(DVec3::new(3.0, 0.0, 3.0)));
        assert!(shade < 0.6, "{shade}");
        assert!(far > 0.95 && far <= 1.0 + 1e-9, "{far}");
    }

    #[test]
    fn traced_views_show_the_ground_and_say_how() {
        let (doc, ev) = scene(
            r##"{"name": "t", "objects": [{"name": "caja", "ops": [{"op": "cube", "size": [1, 1, 1], "center": [0, 0.5, 0]}]}],
            "cameras": [{"name": "suelo", "position": [20, 2, 20], "target": [20, 0, 15]}]}"##,
        );
        let opts = PreviewOptions {
            views: vec![View::Camera(0), View::Uv],
            size: 64,
            trace: Some(TraceOptions { samples: 6, ..TraceOptions::default() }),
            ..PreviewOptions::default()
        };
        let images = crate::preview::render_each(&doc, &ev, &opts);
        assert!(images[0].1.contains("trazado: 6 muestras, 6 rebotes"), "{}", images[0].1);
        assert!(images[0].1.contains("sin ruido"), "{}", images[0].1);
        // La vista uv no se traza.
        assert!(images[1].1.starts_with("uv:"), "{}", images[1].1);
        let img = &images[0].0;
        assert!(img.pixels.iter().all(|p| p.iter().all(|c| c.is_finite() && *c >= 0.0)));
        // Lejos de la caja el suelo es el fondo, sin sombra.
        let corner = luma(rgb(img.pixels[63 * 64 + 1]));
        let gray = rgb(srgb(BACKDROP[0])).lerp(rgb(srgb(BACKDROP[1])), 63.5 / 64.0);
        let expected = luma(rgb(tonemap(gray.as_vec3().to_array())));
        assert!((corner - expected).abs() < 0.03, "{corner} {expected}");
    }

    #[test]
    fn emissive_surfaces_light_the_scene() {
        // Un panel que brilla sobre un suelo, sin luz de entorno.
        let (doc, ev) = scene(
            r##"{"name": "t", "environment": {"intensity": 0.0001},
            "materials": [{"name": "luz", "color": "#000000", "emissive": "#ffffff"}],
            "objects": [
              {"name": "suelo", "ops": [{"op": "cube", "size": [4, 0.1, 4], "center": [0, -0.05, 0]}]},
              {"name": "panel", "material": "luz", "ops": [{"op": "cube", "size": [1, 0.02, 1], "center": [1, 0.6, 0]}]}]}"##,
        );
        let opts = PreviewOptions {
            views: vec![View::Top],
            size: 64,
            labels: false,
            trace: Some(TraceOptions { samples: 8, denoise: false, ..TraceOptions::default() }),
            ..PreviewOptions::default()
        };
        let img = &crate::preview::render_each(&doc, &ev, &opts)[0].0;
        let at = |x: u32, y: u32| luma(rgb(img.pixels[(y * 64 + x) as usize]));
        // Junto al panel (x ≈ 0.3) el suelo está más claro que lejos (x ≈ -1.5).
        let (near, far) = (at(36, 32), at(10, 32));
        assert!(near > far * 2.0 && near > 0.03, "{near} {far}");
    }

    #[test]
    fn denoising_brings_a_noisy_image_closer() {
        let (doc, ev) = scene(
            r##"{"name": "t", "environment": {"preset": "studio"},
            "objects": [{"name": "bola", "ops": [{"op": "sphere", "radius": 1, "center": [0, 1, 0]}]}]}"##,
        );
        let render = |samples, denoise| {
            let opts = PreviewOptions {
                views: vec![View::Perspective],
                size: 64,
                labels: false,
                trace: Some(TraceOptions { samples, denoise, ..TraceOptions::default() }),
                ..PreviewOptions::default()
            };
            crate::preview::render_each(&doc, &ev, &opts).remove(0).0
        };
        let reference = render(256, false);
        let error = |img: &Canvas| -> f64 {
            img.pixels
                .iter()
                .zip(&reference.pixels)
                .map(|(a, b)| (luma(rgb(*a)) - luma(rgb(*b))).powi(2))
                .sum::<f64>()
                / img.pixels.len() as f64
        };
        let (noisy, clean) = (error(&render(8, false)), error(&render(8, true)));
        assert!(clean < noisy * 0.6, "con filtro {clean}, sin filtro {noisy}");
        // Determinista: la misma imagen dos veces.
        assert_eq!(render(4, true).pixels, render(4, true).pixels);
    }

    #[test]
    fn env_sampling_matches_its_density() {
        let light = SceneLight {
            lighting: Arc::new(prepare_env(environment::preset_map(modeleasy_core::EnvPreset::Sky))),
            rotation: 0.7,
            intensity: 1.0,
            background: false,
        };
        let env = EnvSampler::new(&light);
        let mut rng = Rng::new(7);
        // ∫ L dω con las muestras de importancia = la suma por píxeles de la imagen.
        let mut estimate = 0.0;
        let mut mismatched = 0;
        let n = 50_000;
        for _ in 0..n {
            let (d, pdf) = env.sample(&mut rng);
            if (env.pdf(d) - pdf).abs() > pdf * 1e-6 {
                mismatched += 1;
            }
            estimate += luma(rgb(light.sky(d.as_vec3()))) / pdf;
        }
        assert!(mismatched < n / 200, "{mismatched}");
        let estimate = estimate / n as f64;
        let map = &light.lighting.background;
        let (w, h) = (map.width, map.height);
        let exact: f64 = (0..w * h)
            .map(|i| {
                let sin = (PI * ((i / w) as f64 + 0.5) / h as f64).sin();
                luma(rgb(map.data[i])) * sin * 2.0 * PI * PI / (w * h) as f64
            })
            .sum();
        assert!((estimate - exact).abs() < exact * 0.05, "{estimate} {exact}");
    }
}
