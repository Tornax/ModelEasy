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
//! La transmisión (`transmission`, como KHR_materials_transmission) es una
//! BSDF dieléctrica: reflejo con el Fresnel exacto del `ior` y, debajo,
//! refracción por microfacetas GGX (Walter 2007) teñida por el color; dentro
//! del volumen la luz se absorbe según `attenuation_color` (Beer-Lambert).
//! La pared fina (`thickness` 0) deja pasar la luz recta, como la cobertura
//! pero teñida, así que también la cruzan los rayos de sombra. Sin
//! cáusticas, las sombras del vidrio con volumen se aproximan igual: los
//! rayos de sombra de las superficies rugosas (y del suelo) lo cruzan rectos,
//! teñidos y absorbidos, y los caminos que desde ellas llegan a la luz
//! refractando se descartan. Los cruces del vidrio no cuentan como rebotes.
//!
//! El suelo (y = 0, o lo más bajo de la escena) recoge sombras: su color es
//! el fondo multiplicado por la luz que le llega con los objetos entre la que
//! le llegaría sin ellos, más la que rebota en ellos. Para los rebotes es un
//! plano difuso que tapa lo que hay por debajo del horizonte: su albedo hace
//! que, lejos de los objetos, se vea como el cielo en esa dirección.
//!
//! El eliminador de ruido es un filtro à-trous sobre la luz dividida por el
//! albedo, como SVGF: con bordes por normal, plano y luminancia (según la
//! varianza de cada píxel, de los momentos de sus muestras) y por la
//! visibilidad de la luz dominante del entorno (un rayo de sombra por
//! muestra), que guarda los bordes de las sombras con pocas muestras. En el
//! vidrio y los espejos pulidos el albedo es el de lo que se ve a través.
//! El muestreo del entorno cubre su interpolación bilineal (sin puntos
//! sueltos muy claros junto al sol).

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
    /// Altura del suelo que recoge sombras (-∞ sin suelo).
    ground_y: f64,
    /// Irradiancia del cielo en el suelo sin nada que la tape.
    ground_open: DVec3,
    /// Separación de los rayos que salen de una superficie.
    eps: f64,
    checker: bool,
    /// La luz dominante del entorno: guía al eliminador de ruido por su sombra.
    sun: Option<SunGuide>,
}

/// La luz dominante vista por el eliminador de ruido.
#[derive(Clone, Copy)]
struct SunGuide {
    dir: DVec3,
    /// Radio angular (radianes).
    radius: f64,
    /// Su parte de la luz que llega a un suelo despejado (0 a 1).
    share: f64,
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
        let ground_open = open_irradiance(&light);
        let sun = light.sun().map(|sun| {
            let dir = sun.dir.as_dvec3().normalize();
            // Irradiancia del sol en el suelo: color · π · cos (`color` es irradiancia / π).
            let direct = luma(rgb(sun.color)) * PI * dir.y.max(0.0);
            SunGuide { dir, radius: sun.radius as f64, share: (direct / luma(ground_open).max(1e-12)).clamp(0.0, 1.0) }
        });
        TraceScene { bvh, light, env, emitters, ground_y, ground_open, eps: (size * 1e-7).max(1e-9), checker, sun }
    }

    /// Distancia al suelo del rayo que sale de `o` hacia `d`, si baja hacia él
    /// (lo que sale justo por debajo, de una cara apoyada, lo toca en el acto).
    fn ground_t(&self, o: DVec3, d: DVec3) -> Option<f64> {
        (self.ground_y.is_finite() && d.y < -1e-12 && o.y > self.ground_y - 4.0 * self.eps)
            .then(|| ((self.ground_y - o.y) / d.y).max(0.0))
    }

    /// Albedo del suelo que, sin nada encima, devuelve `color` (como mucho 1).
    fn ground_albedo(&self, color: DVec3) -> DVec3 {
        if luma(self.ground_open) <= 1e-12 {
            return DVec3::splat(0.5);
        }
        let a = color * PI / self.ground_open.max(DVec3::splat(1e-12));
        a.clamp(DVec3::ZERO, DVec3::ONE)
    }

    /// El suelo donde lo encuentra un rayo `d`: un plano difuso del color del
    /// cielo que había en esa dirección.
    fn ground_surface(&self, p: DVec3, d: DVec3) -> Surface {
        Surface {
            p: DVec3::new(p.x, self.ground_y, p.z),
            ng: DVec3::Y,
            ns: DVec3::Y,
            albedo: self.ground_albedo(self.sky(d)),
            metallic: 0.0,
            alpha: 1.0,
            emissive: DVec3::ZERO,
            transmission: 0.0,
            eta: 1.0,
            thin: false,
            absorption: DVec3::ZERO,
            entering: true,
            lambert: true,
            ior: 1.0,
            medium: 0,
        }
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

    /// La luz que pasa recta por el punto que encontró un rayo `d`: lo que no
    /// cubre y, en lo que transmite con pared fina (o en todo lo que
    /// transmite con `volume`), la parte refractada sin doblar y teñida.
    fn pass(&self, prep: &Prepared, hit: &Hit, d: DVec3, volume: bool) -> DVec3 {
        self.pass_with(prep, hit, d, volume, None)
    }

    /// Como `pass`, con `eta` el índice relativo de la frontera (el del
    /// material contra el aire si no se da).
    fn pass_with(&self, prep: &Prepared, hit: &Hit, d: DVec3, volume: bool, eta: Option<f64>) -> DVec3 {
        let tri = &prep.tris[hit.tri as usize];
        let glass = tri.glass.filter(|g| !self.checker && (g.thin || volume));
        if glass.is_none() && (self.checker || tri.alpha.0 == AlphaMode::Opaque) {
            return DVec3::ZERO;
        }
        let a = self.opacity(prep, hit);
        let mut pass = DVec3::splat(1.0 - a);
        if let Some(g) = glass {
            let s = self.surface(prep, hit, d);
            let f = fresnel_exact(s.ng.dot(-d).abs(), eta.unwrap_or(tri.ior as f64));
            pass += s.albedo * (a * (1.0 - s.metallic) * g.transmission as f64 * (1.0 - f));
        }
        pass
    }

    /// El primer impacto que el rayo no atraviesa (lo que pasa recto decide
    /// al azar), o el suelo, y el factor por el que se multiplica la luz del camino.
    fn intersect(&self, prep: &Prepared, o: DVec3, d: DVec3, rng: &mut Rng) -> (Option<Found>, DVec3) {
        let mut start = o;
        let mut travelled = 0.0;
        let mut weight = DVec3::ONE;
        let ground = self.ground_t(o, d);
        for _ in 0..16 {
            let max = ground.map_or(f64::INFINITY, |t| t - travelled);
            let Some(hit) = self.bvh.closest(start, d, max) else { return (ground.map(Found::Ground), weight) };
            let pass = self.pass(prep, &hit, d, false);
            let q = luma(pass).clamp(0.0, 1.0);
            if q <= 0.0 || rng.next() >= q {
                // Lo que no pasa es la superficie según su cobertura.
                let hit_weight = self.opacity(prep, &hit) / (1.0 - q);
                return (Some(Found::Tri(Hit { t: travelled + hit.t, ..hit })), weight * hit_weight);
            }
            weight *= pass / q;
            travelled += hit.t + self.eps;
            start = o + d * travelled;
        }
        (None, DVec3::ZERO)
    }

    /// La luz que pasa de `o` hacia `d` en `max` metros y si ha cruzado
    /// vidrio con volumen. Con `volume`, ese vidrio la deja pasar recta (con
    /// su absorción por dentro, empezando en los volúmenes `media`); si no, la tapa.
    fn transmittance(&self, prep: &Prepared, o: DVec3, d: DVec3, max: f64, volume: bool) -> (DVec3, bool) {
        self.transmittance_in(prep, o, d, max, volume, &Media::default())
    }

    fn transmittance_in(&self, prep: &Prepared, o: DVec3, d: DVec3, max: f64, volume: bool, media: &Media) -> (DVec3, bool) {
        let mut through = DVec3::ONE;
        let mut travelled = 0.0;
        let mut crossed = false;
        let mut media = media.clone();
        for _ in 0..16 {
            let Some(hit) = self.bvh.closest(o + d * travelled, d, max - travelled) else {
                let rest = if max.is_finite() { max - travelled } else { 0.0 };
                return (through * (-media.absorption() * rest.max(0.0)).exp(), crossed);
            };
            let at = travelled + hit.t;
            through *= (-media.absorption() * hit.t).exp();
            let tri = &prep.tris[hit.tri as usize];
            match tri.glass.filter(|g| volume && !g.thin && !self.checker) {
                Some(_) => {
                    crossed = true;
                    let s = self.surface(prep, &hit, d);
                    // La cara de un volumen que no manda no es una frontera.
                    if let Some(eta) = media.interface(&s) {
                        through *= self.pass_with(prep, &hit, d, volume, Some(eta));
                    }
                    media.cross(&s);
                }
                None => through *= self.pass(prep, &hit, d, volume),
            }
            if through.max_element() < 1e-3 {
                return (DVec3::ZERO, crossed);
            }
            travelled = at + self.eps;
            if travelled >= max {
                return (through, crossed);
            }
        }
        (DVec3::ZERO, crossed)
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
        let glass = tri.glass.filter(|_| !self.checker);
        // Las normales miran hacia fuera: el rayo entra si llega por delante.
        let entering = tri.face_n == DVec3::ZERO || tri.face_n.dot(d) < 0.0;
        let ior = (tri.ior as f64).max(1.0);
        let thin = glass.is_some_and(|g| g.thin);
        Surface {
            p,
            ng,
            ns,
            albedo: rgb(albedo).clamp(DVec3::ZERO, DVec3::ONE),
            metallic: metallic.clamp(0.0, 1.0),
            alpha: rough * rough,
            emissive: rgb(emissive),
            transmission: glass.map_or(0.0, |g| g.transmission as f64),
            eta: if entering || glass.is_none() || thin { ior } else { 1.0 / ior },
            thin,
            absorption: glass.map_or(DVec3::ZERO, |g| rgb(g.absorption)),
            entering,
            lambert: false,
            ior,
            medium: glass.map_or(0, |g| g.medium),
        }
    }

    /// Luz directa del entorno y de los emisivos en `s` hacia `wo`. En las
    /// superficies rugosas los rayos de sombra cruzan el vidrio rectos (la
    /// luz que el camino encontraría refractando se descarta en `path`).
    fn direct(&self, prep: &Prepared, s: &Surface, wo: DVec3, media: &Media, rng: &mut Rng) -> DVec3 {
        let mut out = DVec3::ZERO;
        let volume = s.rough();
        // Lo que llega cruzando vidrio solo lo encuentra la luz directa.
        let weight = |crossed: bool, light: f64, bsdf: f64| if crossed { 1.0 } else { power_heuristic(light, bsdf) };
        let (wi, pdf) = self.env.sample(rng);
        // El suelo tapa el cielo de debajo del horizonte.
        if pdf > 0.0 && wi.dot(s.ng) > 0.0 && self.ground_t(s.offset(wi, self.eps), wi).is_none() {
            let (f, pdf_bsdf) = s.eval(wo, wi);
            if f != DVec3::ZERO {
                let (through, crossed) =
                    self.transmittance_in(prep, s.offset(wi, self.eps), wi, f64::INFINITY, volume, media);
                if through != DVec3::ZERO {
                    out += f * self.sky(wi) * through * (weight(crossed, pdf, pdf_bsdf) / pdf);
                }
            }
        }
        if let Some(e) = self.emitters.sample(prep, s.p, rng) {
            if e.wi.dot(s.ng) > 0.0 {
                let (f, pdf_bsdf) = s.eval(wo, e.wi);
                if f != DVec3::ZERO {
                    let max = e.dist * (1.0 - 1e-6) - 2.0 * self.eps;
                    let (through, crossed) = self.transmittance_in(prep, s.offset(e.wi, self.eps), e.wi, max, volume, media);
                    if through != DVec3::ZERO {
                        out += f * e.radiance * through * (weight(crossed, e.pdf, pdf_bsdf) / e.pdf);
                    }
                }
            }
        }
        out
    }

    /// Luz que sale de `s` hacia `wo` (sin su emisión propia). `from_rough`:
    /// el camino llega a `s` desde una superficie rugosa cuya luz directa ya
    /// contó lo que cruza el vidrio.
    fn path(&self, prep: &Prepared, mut s: Surface, mut wo: DVec3, bounces: u32, from_rough: bool, rng: &mut Rng) -> DVec3 {
        let mut out = DVec3::ZERO;
        let mut beta = DVec3::ONE;
        // Hasta el primer rebote difuso o rugoso no se recorta la luz (el sol
        // visto a través de un vidrio o en un espejo es así de brillante).
        let mut sharp = true;
        // Los volúmenes de vidrio en los que está el camino.
        let mut media = Media::default();
        if let Some(eta) = media.interface(&s) {
            s.eta = eta;
        }
        // El último rebote fuera del vidrio fue rugoso (su luz a través del
        // vidrio la dan los rayos de sombra) y el camino ha refractado desde él.
        let (mut from_rough, mut caustic) = (from_rough, false);
        // Los cruces del vidrio no cuentan como rebotes (tienen su propio tope).
        let mut depth = 0;
        for step in 0..bounces.max(1) + GLASS_STEPS {
            let direct = beta * self.direct(prep, &s, wo, &media, rng);
            out += if sharp { direct } else { clamp_firefly(direct) };
            if depth + 1 >= bounces || step + 1 >= bounces.max(1) + GLASS_STEPS {
                break;
            }
            let Some(next) = s.sample(wo, rng) else { break };
            let wi = next.wi;
            beta *= next.weight;
            if step >= 2 {
                // Ruleta rusa: los caminos que apenas aportan terminan.
                let q = beta.max_element().min(0.95);
                if rng.next() >= q {
                    break;
                }
                beta /= q;
            }
            if s.volume_glass() {
                caustic |= from_rough && next.lobe == Lobe::Refraction;
            } else {
                depth += 1;
                from_rough = s.rough() && (next.lobe == Lobe::Diffuse || s.alpha >= ROUGH_ALPHA);
                caustic = false;
            }
            if next.lobe == Lobe::Refraction {
                media.cross(&s);
            }
            // Lo que solo llega refractando no lo encuentra la luz directa, y
            // lo que llega refractando desde un rebote rugoso ya lo contó ella.
            let mis = |light_pdf: f64| match next.lobe {
                _ if caustic => 0.0,
                Lobe::Refraction => 1.0,
                _ => power_heuristic(next.pdf, light_pdf),
            };
            let clamp = |c: DVec3, sharp: bool| if sharp { c } else { clamp_firefly(c) };
            // Las caras de los volúmenes que no mandan se atraviesan sin más.
            let mut o = s.offset(wi, self.eps);
            let mut found = None;
            for _ in 0..8 {
                let (hit, factor) = self.intersect(prep, o, wi, rng);
                beta *= factor;
                let Some(hit) = hit else { break };
                let t = match &hit {
                    Found::Tri(h) => h.t,
                    Found::Ground(t) => *t,
                };
                let absorption = media.absorption();
                if absorption != DVec3::ZERO {
                    beta *= (-absorption * t).exp();
                }
                let surface = match hit {
                    Found::Ground(t) => self.ground_surface(o + wi * t, wi),
                    Found::Tri(hit) => {
                        let mut surface = self.surface(prep, &hit, wi);
                        match media.interface(&surface) {
                            Some(eta) => surface.eta = eta,
                            None => {
                                media.cross(&surface);
                                o = surface.offset(wi, self.eps);
                                continue;
                            }
                        }
                        if surface.emissive != DVec3::ZERO {
                            let cos = surface.ng.dot(-wi).abs();
                            let light_pdf = self.emitters.pdf(hit.tri, hit.t, cos);
                            let light = beta * surface.emissive * mis(light_pdf);
                            out += clamp(light, sharp);
                        }
                        surface
                    }
                };
                found = Some(surface);
                break;
            }
            let Some(surface) = found else {
                let light = beta * self.sky(wi) * mis(self.env.pdf(wi));
                out += clamp(light, sharp);
                break;
            };
            sharp &= next.lobe == Lobe::Refraction || (next.lobe == Lobe::Specular && s.alpha < ROUGH_ALPHA);
            s = surface;
            wo = -wi;
            if beta == DVec3::ZERO {
                break;
            }
        }
        out
    }

    /// Albedo de un vidrio o un espejo pulidos para el filtro: el de lo que
    /// se ve a través (siguiendo la refracción o el reflejo hasta la primera
    /// superficie rugosa) con el tinte del camino, y blanco en lo que refleja
    /// la primera cara. Así la luz entre el albedo es lisa y el filtro no
    /// emborrona lo de detrás. None si no es pulido o el camino sale al cielo.
    fn albedo_through(&self, prep: &Prepared, first: &Surface, d: DVec3) -> Option<DVec3> {
        let polished = |s: &Surface| {
            let mirror = s.metallic >= 0.99 && s.alpha < ROUGH_ALPHA;
            let glass = s.volume_glass() && s.transmission >= 0.99 && s.metallic <= 0.01 && s.alpha < ROUGH_ALPHA;
            (mirror || glass).then_some(mirror)
        };
        let reflected = if polished(first)? { 0.0 } else { fresnel_exact(first.ns.dot(-d).abs(), first.eta) };
        let (mut s, mut d) = (first.clone(), d);
        let (mut tint, mut medium) = (DVec3::ONE, DVec3::ZERO);
        for _ in 0..8 {
            let Some(mirror) = polished(&s) else {
                return Some(DVec3::splat(reflected) + s.albedo * tint * (1.0 - reflected));
            };
            let wo = -d;
            let refracted = if mirror { None } else { refract(wo, s.ns, s.eta).filter(|wi| wi.dot(s.ng) < 0.0) };
            let wi = match refracted {
                Some(wi) => {
                    tint *= s.albedo;
                    medium = if s.entering { s.absorption } else { DVec3::ZERO };
                    wi
                }
                None => {
                    if mirror {
                        tint *= s.albedo;
                    }
                    Some((s.ns * (2.0 * wo.dot(s.ns)) - wo).normalize()).filter(|wi| wi.dot(s.ng) > 0.0)?
                }
            };
            let o = s.offset(wi, self.eps);
            let ground = self.ground_t(o, wi);
            let hit = self.bvh.closest(o, wi, ground.unwrap_or(f64::INFINITY));
            let t = hit.as_ref().map(|h| h.t).or(ground)?;
            tint *= (-medium * t).exp();
            s = match hit {
                Some(h) => self.surface(prep, &h, wi),
                None => self.ground_surface(o + wi * t, wi),
            };
            d = wi;
        }
        None
    }

    /// Si el punto `p` (normal geométrica `ng`, del lado de la cámara) ve la
    /// luz dominante, por un rayo a un punto de su disco: guía del filtro.
    fn sun_visibility(&self, prep: &Prepared, p: DVec3, ng: DVec3, rng: &mut Rng) -> f64 {
        let Some(sun) = self.sun else { return 0.0 };
        let (a, b) = basis(sun.dir);
        let (r, phi) = (sun.radius * rng.next().sqrt(), TAU * rng.next());
        let d = (sun.dir + (a * phi.cos() + b * phi.sin()) * r.tan()).normalize();
        if d.dot(ng) <= 0.0 {
            return 0.0;
        }
        let o = p + ng * self.eps;
        if self.ground_t(o, d).is_some() {
            return 0.0;
        }
        luma(self.transmittance(prep, o, d, f64::INFINITY, true).0).clamp(0.0, 1.0)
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
                shadowed += c * self.transmittance(prep, o, wi, f64::INFINITY, true).0;
            }
            let wi = cosine_sample(DVec3::Y, rng);
            let pdf = wi.y / PI;
            if pdf > 1e-12 {
                let c = self.sky(wi) * (wi.y * power_heuristic(pdf, self.env.pdf(wi)) / (pdf * k));
                open += c;
                shadowed += c * self.transmittance(prep, o, wi, f64::INFINITY, true).0;
            }
        }
        // Los emisivos iluminan el suelo (más luz que sin ellos).
        if let Some(e) = self.emitters.sample(prep, p, rng) {
            if e.wi.y > 0.0 {
                let max = e.dist * (1.0 - 1e-6) - 2.0 * self.eps;
                shadowed += e.radiance * self.transmittance(prep, o, e.wi, max, true).0 * (e.wi.y / e.pdf);
            }
        }
        (shadowed, open)
    }

    /// Irradiancia que llega al suelo en `p` rebotada en los objetos (con un
    /// rayo; sin la emisión, que ya cuenta `ground_light`).
    fn ground_bounce(&self, prep: &Prepared, p: DVec3, bounces: u32, rng: &mut Rng) -> DVec3 {
        let wi = cosine_sample(DVec3::Y, rng);
        let (hit, factor) = self.intersect(prep, p + DVec3::Y * self.eps, wi, rng);
        let Some(Found::Tri(hit)) = hit else { return DVec3::ZERO };
        let s = self.surface(prep, &hit, wi);
        // Con muestreo por el coseno, E = L·cos/pdf = L·π.
        clamp_firefly(self.path(prep, s, -wi, bounces, true, rng) * factor) * PI
    }
}

/// Lo que encuentra un rayo.
enum Found {
    Tri(Hit),
    /// El suelo a esa distancia.
    Ground(f64),
}

/// Irradiancia del cielo en un plano horizontal que mira arriba, sumada por
/// los píxeles del mapa (el giro alrededor de Y no la cambia).
fn open_irradiance(light: &SceneLight) -> DVec3 {
    let map = &light.lighting.background;
    let (w, h) = (map.width, map.height);
    let mut sum = DVec3::ZERO;
    for y in 0..h {
        let theta = PI * (y as f64 + 0.5) / h as f64;
        let cos = theta.cos();
        if cos <= 0.0 {
            break;
        }
        let row = map.data[y * w..(y + 1) * w].iter().fold(DVec3::ZERO, |a, c| a + rgb(*c));
        sum += row * (cos * theta.sin());
    }
    sum * (2.0 * PI * PI / (w * h).max(1) as f64) * light.intensity as f64
}

/// Punto de una superficie con su material.
#[derive(Clone)]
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
    /// Parte del dieléctrico que transmite.
    transmission: f64,
    /// Índice del otro lado entre el de este (el del rayo que llegó).
    eta: f64,
    /// Pared fina: lo transmitido pasa recto (lo lleva `pass`, no la BSDF).
    thin: bool,
    /// Absorción por metro del volumen que hay detrás.
    absorption: DVec3,
    /// El rayo llegó por fuera.
    entering: bool,
    /// Difuso sin reflejo (el suelo).
    lambert: bool,
    /// Índice de refracción del material y su volumen (`Glass::medium`, 0 sin él).
    ior: f64,
    medium: u32,
}

/// Un volumen de vidrio en el que está un camino.
#[derive(Clone, Copy, Debug)]
struct Medium {
    id: u32,
    ior: f64,
    absorption: DVec3,
}

/// Los volúmenes de vidrio en los que está un camino, en el orden en que
/// entró en ellos: manda el último (el agua dentro de un vaso; donde dos se
/// solapan, el de dentro). Las caras de los demás se atraviesan sin más.
#[derive(Clone, Debug, Default)]
struct Media(Vec<Medium>);

impl Media {
    /// Índice del medio que manda (aire: 1).
    fn ior(&self) -> f64 {
        self.0.last().map_or(1.0, |m| m.ior)
    }

    /// Absorción por metro del medio que manda.
    fn absorption(&self) -> DVec3 {
        self.0.last().map_or(DVec3::ZERO, |m| m.absorption)
    }

    /// Lo que es para el camino la cara de vidrio `s`: None si no es una
    /// frontera (sale de un volumen que no manda) y, si lo es, el índice del
    /// otro lado entre el de este.
    fn interface(&self, s: &Surface) -> Option<f64> {
        if !s.volume_glass() {
            return Some(s.eta);
        }
        if s.entering {
            return Some(s.ior / self.ior());
        }
        match self.0.iter().rposition(|m| m.id == s.medium) {
            Some(i) if i + 1 < self.0.len() => None,
            Some(i) => Some(if i == 0 { 1.0 } else { self.0[i - 1].ior } / s.ior),
            // Sale de un volumen en el que no constaba que estuviera (el
            // camino empezó dentro): hacia el medio que manda.
            None => Some(self.ior() / s.ior),
        }
    }

    /// Cruza la cara de vidrio `s`: entra en su volumen o sale de él.
    fn cross(&mut self, s: &Surface) {
        if !s.volume_glass() {
            return;
        }
        if s.entering {
            if self.0.len() < 8 {
                self.0.push(Medium { id: s.medium, ior: s.ior, absorption: s.absorption });
            }
        } else if let Some(i) = self.0.iter().rposition(|m| m.id == s.medium) {
            self.0.remove(i);
        }
    }
}

/// Parte de la BSDF de la que sale una dirección.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Lobe {
    Diffuse,
    Specular,
    Refraction,
}

/// Una dirección elegida por la BSDF.
struct BsdfSample {
    wi: DVec3,
    /// f·cos/pdf.
    weight: DVec3,
    /// Densidad (la de las partes que también evalúa `eval`).
    pdf: f64,
    lobe: Lobe,
}

/// Reflectancia de Fresnel de un dieléctrico con `cos` el del ángulo de
/// llegada y `eta` el índice del otro lado entre el de este (1 si no hay refracción).
fn fresnel_exact(cos: f64, eta: f64) -> f64 {
    let cos = cos.clamp(0.0, 1.0);
    let sin2_t = (1.0 - cos * cos) / (eta * eta);
    if sin2_t >= 1.0 {
        return 1.0;
    }
    let cos_t = (1.0 - sin2_t).sqrt();
    let rs = (cos - eta * cos_t) / (cos + eta * cos_t);
    let rp = (eta * cos - cos_t) / (eta * cos + cos_t);
    0.5 * (rs * rs + rp * rp)
}

/// `wo` refractado por la microfaceta `h` (del lado de `wo`) hacia un medio
/// de índice relativo `eta`; None si se refleja entero.
fn refract(wo: DVec3, h: DVec3, eta: f64) -> Option<DVec3> {
    let cos = wo.dot(h);
    let sin2_t = (1.0 - cos * cos) / (eta * eta);
    if sin2_t >= 1.0 {
        return None;
    }
    let cos_t = (1.0 - sin2_t).sqrt();
    Some((-wo / eta + h * (cos / eta - cos_t)).normalize())
}

/// Por debajo de esta α (rugosidad 0.1) un reflejo es nítido.
const ROUGH_ALPHA: f64 = 0.01;

/// Cruces de vidrio de más que puede dar un camino.
const GLASS_STEPS: u32 = 24;

impl Surface {
    /// Vidrio que refracta (con volumen).
    fn volume_glass(&self) -> bool {
        self.transmission > 0.0 && !self.thin
    }

    /// Tiene una parte rugosa (difusa o reflejo borroso) y no es vidrio: su
    /// luz directa cruza el vidrio en línea recta.
    fn rough(&self) -> bool {
        !self.volume_glass() && (self.alpha >= ROUGH_ALPHA || (1.0 - self.metallic) * (1.0 - self.transmission) > 0.0)
    }

    fn offset(&self, dir: DVec3, eps: f64) -> DVec3 {
        let side = if dir.dot(self.ng) >= 0.0 { 1.0 } else { -1.0 };
        self.p + self.ng * (eps * side)
    }

    /// Reflectancia del dieléctrico: Fresnel exacto si transmite (con la
    /// reflexión total por dentro) y, si no, Schlick con el F0 del `ior`.
    fn fresnel_dielectric(&self, cos: f64) -> f64 {
        if self.lambert {
            0.0
        } else if self.transmission > 0.0 {
            fresnel_exact(cos, self.eta)
        } else {
            let f0 = ((self.eta - 1.0) / (self.eta + 1.0)).powi(2);
            f0 + (1.0 - f0) * (1.0 - cos).max(0.0).powi(5)
        }
    }

    /// Fresnel del material: el del dieléctrico mezclado con el del metal.
    fn fresnel(&self, cos: f64) -> (DVec3, f64) {
        let fd = self.fresnel_dielectric(cos);
        let metal = self.albedo + (DVec3::ONE - self.albedo) * (1.0 - cos).max(0.0).powi(5);
        (DVec3::splat(fd).lerp(metal, self.metallic), fd)
    }

    /// Probabilidad de muestrear el reflejo, el difuso y la refracción
    /// mirando desde `wo`.
    fn lobes(&self, nv: f64) -> (f64, f64, f64) {
        let (f, fd) = self.fresnel(nv);
        let base = luma(self.albedo) * (1.0 - self.metallic) * (1.0 - fd);
        let ws = luma(f);
        let wd = base * (1.0 - self.transmission);
        let wt = if self.thin { 0.0 } else { base * self.transmission };
        let total = ws + wd + wt;
        if total <= 1e-9 {
            return (1.0, 0.0, 0.0);
        }
        // Algo para cada parte que aporta: ninguna se queda sin muestras.
        let parts = [ws, wd, wt].iter().filter(|w| **w > 1e-6).count() as f64;
        let p = |w: f64| if w > 1e-6 { 0.8 * w / total + 0.2 / parts } else { 0.0 };
        (p(ws), p(wd), p(wt))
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
        let (fresnel, fd) = self.fresnel(vh);
        let spec = fresnel * (d * g1(nv) * g1(nl) / (4.0 * nv * nl));
        let kd = (1.0 - self.metallic) * (1.0 - self.transmission) * (1.0 - fd);
        let diff = self.albedo * (kd / PI);
        let (ps, pd, _) = self.lobes(nv);
        let pdf = ps * d * g1(nv) / (4.0 * nv) + pd * nl / PI;
        ((spec + diff) * nl, pdf)
    }

    /// Una dirección de salida según el material.
    fn sample(&self, wo: DVec3, rng: &mut Rng) -> Option<BsdfSample> {
        let n = self.ns;
        let nv = n.dot(wo);
        if nv <= 0.0 {
            return None;
        }
        let (ps, _, pt) = self.lobes(nv);
        let u = rng.next();
        let microfacet = |rng: &mut Rng| {
            let (t, b) = basis(n);
            let local = DVec3::new(wo.dot(t), wo.dot(b), nv);
            let h = sample_vndf(local, self.alpha, rng.next(), rng.next());
            t * h.x + b * h.y + n * h.z
        };
        if u < pt {
            // Refracción por una microfaceta visible: f·cos/pdf = (1 - F)·G1(wi).
            let h = microfacet(rng);
            let vh = wo.dot(h);
            if vh <= 0.0 {
                return None;
            }
            let wi = refract(wo, h, self.eta)?;
            let nl = -wi.dot(n);
            if nl <= 0.0 || wi.dot(self.ng) >= 0.0 {
                return None;
            }
            let a2 = self.alpha * self.alpha;
            let g1 = 2.0 * nl / (nl + (a2 + (1.0 - a2) * nl * nl).sqrt());
            let t = (1.0 - self.metallic) * self.transmission * (1.0 - fresnel_exact(vh, self.eta));
            let weight = self.albedo * (t * g1 / pt);
            return (weight != DVec3::ZERO).then_some(BsdfSample { wi, weight, pdf: 0.0, lobe: Lobe::Refraction });
        }
        let (wi, lobe) = if u < pt + ps {
            let h = microfacet(rng);
            (2.0 * wo.dot(h) * h - wo, Lobe::Specular)
        } else {
            (cosine_sample(n, rng), Lobe::Diffuse)
        };
        let (f, pdf) = self.eval(wo, wi);
        if pdf <= 1e-12 || f == DVec3::ZERO {
            return None;
        }
        Some(BsdfSample { wi, weight: f / pdf, pdf, lobe })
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
        // El cielo se lee con interpolación bilineal: dentro de un píxel llega
        // el brillo de sus vecinos. Con el máximo de los 3×3 la densidad nunca
        // se queda corta junto al sol (si no, salen puntos sueltos muy claros).
        let lumas: Vec<f64> = map.data.iter().map(|c| luma(rgb(*c)).max(0.0)).collect();
        let mut weight = vec![0.0; w * h];
        for y in 0..h {
            let sin = (PI * (y as f64 + 0.5) / h as f64).sin();
            for x in 0..w {
                let mut peak = 0.0f64;
                for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                    for dx in [w - 1, 0, 1] {
                        peak = peak.max(lumas[yy * w + (x + dx) % w]);
                    }
                }
                weight[y * w + x] = (peak + floor) * sin;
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

/// Lo acumulado en las muestras de un píxel.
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
    /// Luz que el suelo devuelve de la que rebota en los objetos.
    bounce: DVec3,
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
            bounce: self.bounce + o.bounce,
        }
    }

    /// Color medio sin la emisión.
    fn color(&self) -> DVec3 {
        let ratio = DVec3::select(self.open.cmpgt(DVec3::splat(1e-12)), self.shadowed / self.open, DVec3::ONE);
        (self.radiance + self.ground * ratio.clamp(DVec3::ZERO, DVec3::splat(8.0)) + self.bounce) / self.n.max(1) as f64
    }

    fn albedo(&self) -> DVec3 {
        (self.albedo / self.n.max(1) as f64).max(DVec3::splat(0.01))
    }
}

#[derive(Clone, Copy, Default)]
struct Pixel {
    sum: Half,
    guide: GuideSum,
    /// Suma de la luminancia de cada muestra (luz entre albedo) y de su cuadrado.
    moments: [f64; 2],
}

/// Peso de las muestras que encontraron algo (objeto o suelo) y sus guías.
#[derive(Clone, Copy, Default)]
struct GuideSum {
    hits: f64,
    normal: DVec3,
    pos: DVec3,
    /// Lado de un píxel en metros a esa distancia.
    footprint: f64,
    /// Visibilidad de la luz dominante.
    sun: f64,
}

impl GuideSum {
    fn add(&mut self, weight: f64, normal: DVec3, pos: DVec3, footprint: f64, sun: f64) {
        self.hits += weight;
        self.normal += normal * weight;
        self.pos += pos * weight;
        self.footprint += footprint * weight;
        self.sun += sun * weight;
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
pub(crate) fn par_rows<T: Send>(out: &mut [T], width: usize, f: impl Fn(usize, &mut [T]) + Sync) {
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
    let sun_share = scene.sun.map_or(0.0, |s| s.share);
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
                let canvas = finish(&pixels, &rays, opts.denoise && done >= 4, sun_share);
                stopped = !cb(&canvas, done);
            }
        }
        timed_out = out_of_time && done < target;
        stopped |= out_of_time;
    }
    let denoised = opts.denoise && done >= 4;
    let canvas = finish(&pixels, &rays, denoised, sun_share);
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
    let mut one = Half { n: 1, ..Half::default() };
    trace_sample(scene, prep, rays, bounces, x, y, s, &mut one, &mut px.guide);
    let l = luma(one.color() / one.albedo());
    if l.is_finite() {
        px.moments[0] += l;
        px.moments[1] += l * l;
    }
    px.sum = px.sum.add(one);
}

/// Una muestra del píxel (x, y): lo que aporta en `sample` y las guías en `guide`.
#[allow(clippy::too_many_arguments)]
fn trace_sample(
    scene: &TraceScene,
    prep: &Prepared,
    rays: &Rays,
    bounces: u32,
    x: u32,
    y: u32,
    s: u32,
    sample: &mut Half,
    guide: &mut GuideSum,
) {
    let index = y as u64 * rays.width as u64 + x as u64;
    let mut rng = Rng::new(index.wrapping_mul(0x1_0000_01B3) ^ (s as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
    let (fx, fy) = (x as f64 + rng.next(), y as f64 + rng.next());
    let (o, d) = rays.ray(fx, fy);
    let bg = background(rays, scene, fy, d);
    // Las capas translúcidas que ve la cámara aportan según su cobertura (sin
    // sorteo: el filtro necesita guías estables) y lo que pasa recto sigue detrás.
    let mut weight = DVec3::ONE;
    let mut travelled = 0.0;
    for _ in 0..16 {
        let start = o + d * travelled;
        let hit = scene.bvh.closest(start, d, f64::INFINITY).map(|h| Hit { t: h.t + travelled, ..h });
        let ground = (o.y > scene.ground_y)
            .then(|| scene.ground_t(o, d))
            .flatten()
            .filter(|t| hit.is_none_or(|h| *t < h.t));
        if let Some(t) = ground {
            let p = o + d * t;
            let (shadowed, open) = scene.ground_light(prep, p, &mut rng);
            sample.ground += bg * weight;
            sample.shadowed += shadowed * weight;
            sample.open += open * weight;
            if bounces >= 2 {
                let e = scene.ground_bounce(prep, p, bounces - 1, &mut rng);
                if e.is_finite() {
                    sample.bounce += scene.ground_albedo(bg) * e * weight / PI;
                }
            }
            sample.albedo += bg * weight;
            let sun = scene.sun_visibility(prep, p, DVec3::Y, &mut rng);
            guide.add(luma(weight), DVec3::Y, p, rays.footprint(t), sun);
            return;
        }
        let Some(hit) = hit else { break };
        let w = weight * scene.opacity(prep, &hit);
        if w != DVec3::ZERO {
            let surface = scene.surface(prep, &hit, d);
            sample.emission += surface.emissive * w;
            sample.albedo += scene.albedo_through(prep, &surface, d).unwrap_or(surface.albedo) * w;
            let sun = scene.sun_visibility(prep, surface.p, surface.ng, &mut rng);
            guide.add(luma(w), surface.ns, surface.p, rays.footprint(hit.t), sun);
            let light = scene.path(prep, surface, -d, bounces, false, &mut rng);
            // Una muestra rota (NaN) no estropea el píxel.
            if light.is_finite() {
                sample.radiance += light * w;
            }
        }
        weight *= scene.pass(prep, &hit, d, false);
        if weight.max_element() < 1e-3 {
            return;
        }
        travelled = hit.t + scene.eps;
    }
    sample.radiance += bg * weight;
    sample.albedo += bg * weight;
}

/// La imagen final: color medio, sin ruido si se pide, con la curva de tono.
fn finish(pixels: &[Pixel], rays: &Rays, denoise: bool, sun_share: f64) -> Canvas {
    let mut canvas = Canvas::new(rays.width, rays.height, [0.0; 3]);
    let n = pixels.len();
    let mut color = vec![DVec3::ZERO; n];
    let mut albedo = vec![DVec3::ONE; n];
    let mut emission = vec![DVec3::ZERO; n];
    let mut variance = vec![0.0; n];
    let mut guide = vec![Guide::default(); n];
    for (i, px) in pixels.iter().enumerate() {
        let all = px.sum;
        albedo[i] = all.albedo();
        color[i] = all.color() / albedo[i];
        emission[i] = all.emission / all.n.max(1) as f64;
        let g = &px.guide;
        if g.hits > 1e-3 {
            // Varianza de la media por los momentos de las muestras.
            let k = all.n as f64;
            variance[i] = if all.n > 1 {
                let mean = px.moments[0] / k;
                (px.moments[1] / k - mean * mean).max(0.0) / (k - 1.0)
            } else {
                0.0
            };
            guide[i] = Guide {
                valid: true,
                normal: g.normal.normalize_or_zero(),
                pos: g.pos / g.hits,
                footprint: g.footprint / g.hits,
                sun: g.sun / g.hits,
            };
        }
    }
    if denoise {
        color = atrous(rays.width as usize, &color, &variance, &guide, sun_share);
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
    /// Visibilidad media de la luz dominante.
    sun: f64,
}

/// Pasadas del filtro (separación 1, 2, 4, 8 y 16 píxeles).
const ATROUS_PASSES: u32 = 5;
/// Cuántas desviaciones típicas de luminancia se mezclan.
const SIGMA_LUMA: f64 = 2.0;
/// Diferencia de visibilidad de la luz dominante que reduce el peso a 1/e
/// (cuando esa luz es toda la que llega).
const SIGMA_SUN: f64 = 0.1;
const KERNEL: [f64; 3] = [3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];

/// Suaviza `values` con sus vecinos de 3×3 de la misma superficie (con superficie y normal parecida).
fn blur3(width: usize, values: &[f64], guide: &[Guide]) -> Vec<f64> {
    let height = values.len() / width.max(1);
    let mut out = values.to_vec();
    par_rows(&mut out, width, |y, row| {
        for (x, out) in row.iter_mut().enumerate() {
            let g = &guide[y * width + x];
            if !g.valid {
                continue;
            }
            let (mut sum, mut weight) = (0.0, 0.0);
            for qy in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for qx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let q = qy * width + qx;
                    if guide[q].valid && g.normal.dot(guide[q].normal) >= 0.9 {
                        let w = KERNEL[qx.abs_diff(x)] * KERNEL[qy.abs_diff(y)];
                        sum += values[q] * w;
                        weight += w;
                    }
                }
            }
            *out = sum / weight;
        }
    });
    out
}

/// Filtro à-trous guiado (SVGF sin parte temporal) sobre la luz dividida
/// por el albedo. Solo mezcla píxeles con superficie. Además de normal,
/// plano y luminancia, separa lo que ve la luz dominante de lo que está a su
/// sombra (`sun_share`: su parte de la luz; 0 sin ella): con pocas muestras
/// la luminancia sola no distingue un borde de sombra del ruido.
fn atrous(width: usize, color: &[DVec3], variance: &[f64], guide: &[Guide], sun_share: f64) -> Vec<DVec3> {
    let height = color.len() / width.max(1);
    let sun_k = sun_share / SIGMA_SUN;
    // La varianza de un píxel suelto es muy ruidosa: se suaviza con sus vecinos.
    let var = blur3(width, variance, guide);
    let mut current: Vec<(DVec3, f64)> = color.iter().copied().zip(var).collect();
    for pass in 0..ATROUS_PASSES {
        let step = 1i64 << pass;
        let src = &current;
        // Las luminancias se comparan suavizadas: un píxel ruidoso no se
        // queda aislado (y extendido por las pasadas siguientes, en manchas).
        let lum = blur3(width, &src.iter().map(|(c, _)| luma(*c)).collect::<Vec<_>>(), guide);
        let mut next = current.clone();
        par_rows(&mut next, width, |y, row| {
            for (x, out) in row.iter_mut().enumerate() {
                let p = y * width + x;
                let g = &guide[p];
                if !g.valid {
                    continue;
                }
                let sigma = SIGMA_LUMA * src[p].1.max(0.0).sqrt() + 1e-4;
                let (mut sum, mut weight, mut var_sum) = (DVec3::ZERO, 0.0, 0.0);
                for dy in -2i64..=2 {
                    for dx in -2i64..=2 {
                        let (qx, qy) = (x as i64 + dx * step, y as i64 + dy * step);
                        if qx < 0 || qy < 0 || qx >= width as i64 || qy >= height as i64 {
                            continue;
                        }
                        let q = qy as usize * width + qx as usize;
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
                        let wl = (-(lum[p] - lum[q]).abs() / sigma).exp();
                        let wv = (-(g.sun - h.sun).abs() * sun_k).exp();
                        let w = k * wn * wz * wl * wv;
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
        radiance_with(doc, ev, light, samples, false)
    }

    fn radiance_with(
        doc: &Document,
        ev: &modeleasy_geom::EvaluatedScene,
        light: Option<SceneLight>,
        samples: u32,
        ground: bool,
    ) -> (Vec<Pixel>, Rays) {
        let opts = PreviewOptions { views: vec![View::Front], size: 32, ..PreviewOptions::default() };
        let mut prep = prepare(doc, ev, &opts);
        if let Some(l) = light {
            prep.light = Some(l);
        }
        let mut scene = TraceScene::new(doc, &prep, false);
        if !ground {
            scene.ground_y = f64::NEG_INFINITY;
        }
        let half = (prep.hi - prep.lo).max_element() * 0.6;
        let vc = crate::preview::view_camera(View::Front, doc, &prep, (32, 32), half).cam;
        // De fondo, el cielo: lo que pasa recto ve la misma luz que lo que refracta.
        let rays = Rays { inv: vc.view.inverse(), cam: vc, perspective: false, width: 32, height: 32, sky_background: true };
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
                let all = pixels[y * 32 + x].sum;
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

    fn ball(material: &str) -> (Document, modeleasy_geom::EvaluatedScene) {
        scene(&format!(
            r#"{{"name": "t", "materials": [{material}],
            "objects": [{{"name": "bola", "material": "m", "ops": [{{"op": "sphere", "radius": 1, "segments": 64, "rings": 32}}]}}]}}"#
        ))
    }

    #[test]
    fn glass_keeps_energy() {
        // El vidrio no absorbe: en un cielo uniforme devuelve ~1, con volumen
        // (refracta), con pared fina (pasa recto) y rugoso.
        for (material, lo, hi) in [
            (r##"{"name": "m", "color": "#ffffff", "roughness": 0, "transmission": 1}"##, 0.93, 1.03),
            (r##"{"name": "m", "color": "#ffffff", "roughness": 0, "transmission": 1, "thickness": 0}"##, 0.95, 1.03),
            (r##"{"name": "m", "color": "#ffffff", "roughness": 0.4, "transmission": 1, "ior": 1.33}"##, 0.88, 1.03),
        ] {
            let (doc, ev) = ball(material);
            let (pixels, _) = radiance(&doc, &ev, Some(uniform_light()), 64);
            let c = mean_center(&pixels);
            assert!((lo..hi).contains(&luma(c)), "{material}: {c}");
        }
    }

    #[test]
    fn a_glass_ball_turns_the_view_upside_down() {
        // Cielo blanco arriba y negro abajo: una bola de vidrio es una lente
        // que invierte, así que por su mitad de arriba se ve el negro de abajo.
        let light = SceneLight {
            lighting: Arc::new(prepare_env(EnvMap::from_fn(64, 32, |d| if d.y > 0.0 { [1.0; 3] } else { [0.0; 3] }))),
            rotation: 0.0,
            intensity: 1.0,
            background: false,
        };
        let (doc, ev) = ball(r##"{"name": "m", "color": "#ffffff", "roughness": 0, "transmission": 1}"##);
        let (pixels, _) = radiance(&doc, &ev, Some(light), 32);
        let (top, bottom) = (rows_mean(&pixels, 9..14), rows_mean(&pixels, 18..23));
        assert!(top < 0.25 && bottom > 0.6, "arriba {top}, abajo {bottom}");
    }

    #[test]
    fn colored_glass_absorbs_inside() {
        let clear = r##"{"name": "m", "color": "#ffffff", "roughness": 0, "transmission": 1}"##;
        let green = r##"{"name": "m", "color": "#ffffff", "roughness": 0, "transmission": 1,
            "attenuation_color": "#40c040", "attenuation_distance": 0.5}"##;
        let center = |material: &str| {
            let (doc, ev) = ball(material);
            mean_center(&radiance(&doc, &ev, Some(uniform_light()), 32).0)
        };
        let (c, g) = (center(clear), center(green));
        assert!((c.x - c.y).abs() < 0.05, "{c}");
        // Cruza ~2 m por el centro: 4 veces la distancia; el rojo que queda es el reflejo.
        assert!(g.y > g.x * 2.0 && g.y < c.y * 0.6, "{g}");
    }

    #[test]
    fn nested_media_follow_the_last_volume_entered() {
        let glass = Surface {
            p: DVec3::ZERO,
            ng: DVec3::Y,
            ns: DVec3::Y,
            albedo: DVec3::ONE,
            metallic: 0.0,
            alpha: 0.0,
            emissive: DVec3::ZERO,
            transmission: 1.0,
            eta: 1.5,
            thin: false,
            absorption: DVec3::ZERO,
            entering: true,
            lambert: false,
            ior: 1.5,
            medium: 1,
        };
        let water = Surface { ior: 1.33, medium: 2, absorption: DVec3::new(0.1, 0.0, 0.0), ..glass.clone() };
        let out = |s: &Surface| Surface { entering: false, ..s.clone() };
        let mut media = Media::default();
        // Entra en el vaso desde el aire y en el agua desde el vaso.
        assert_eq!(media.interface(&glass), Some(1.5));
        media.cross(&glass);
        assert!((media.interface(&water).unwrap() - 1.33 / 1.5).abs() < 1e-12);
        media.cross(&water);
        assert_eq!(media.absorption(), DVec3::new(0.1, 0.0, 0.0));
        // La pared del vaso que se solapa con el agua no es una frontera.
        assert_eq!(media.interface(&out(&glass)), None);
        media.cross(&out(&glass));
        // Y el agua sale al aire.
        assert!((media.interface(&out(&water)).unwrap() - 1.0 / 1.33).abs() < 1e-12);
        media.cross(&out(&water));
        assert!(media.0.is_empty());
    }

    #[test]
    fn a_volume_inside_another_with_its_ior_is_invisible() {
        // Una bola de vidrio con otra dentro (agua con el mismo ior): la
        // frontera de dentro no dobla la luz y se ve como la bola sola; con
        // otro ior (1.33), sí se nota.
        let stripes = || SceneLight {
            lighting: Arc::new(prepare_env(EnvMap::from_fn(64, 32, |d| {
                if (d.x * 6.0).sin() > 0.0 { [1.0; 3] } else { [0.05; 3] }
            }))),
            rotation: 0.0,
            intensity: 1.0,
            background: false,
        };
        let image = |inner: Option<f32>| {
            let (water, inner) = match inner {
                Some(ior) => (
                    format!(r##", {{"name": "a", "color": "#ffffff", "roughness": 0, "transmission": 1, "ior": {ior}}}"##),
                    r#", {"name": "agua", "material": "a", "ops": [{"op": "sphere", "radius": 0.6, "segments": 48, "rings": 24}]}"#,
                ),
                None => (String::new(), ""),
            };
            let (doc, ev) = scene(&format!(
                r##"{{"name": "t", "materials": [{{"name": "m", "color": "#ffffff", "roughness": 0, "transmission": 1}}{water}],
                "objects": [{{"name": "bola", "material": "m", "ops": [{{"op": "sphere", "radius": 1, "segments": 64, "rings": 32}}]}}{inner}]}}"##
            ));
            radiance(&doc, &ev, Some(stripes()), 64).0
        };
        let diff = |a: &[Pixel], b: &[Pixel]| {
            let n = a.len() as f64;
            a.iter().zip(b).map(|(p, q)| luma(p.sum.color() - q.sum.color()).abs()).sum::<f64>() / n
        };
        let alone = image(None);
        let same = image(Some(1.5));
        let water = image(Some(1.33));
        let (d_same, d_water) = (diff(&alone, &same), diff(&alone, &water));
        assert!(d_same < 0.4 * d_water, "mismo ior {d_same}, agua {d_water}");
    }

    #[test]
    fn glass_lets_light_through_to_the_ground() {
        let shade = |material: &str| {
            let (doc, ev) = scene(&format!(
                r#"{{"name": "t", "environment": {{"preset": "sky"}}, "materials": [{material}],
                "objects": [{{"name": "caja", "material": "m", "ops": [{{"op": "cube", "size": [1, 1, 1], "center": [0, 0.5, 0]}}]}}]}}"#
            ));
            let prep = prepare(&doc, &ev, &PreviewOptions::default());
            let scene = TraceScene::new(&doc, &prep, false);
            let mut rng = Rng::new(3);
            let (mut shadowed, mut open) = (DVec3::ZERO, DVec3::ZERO);
            for _ in 0..4000 {
                let (s, o) = scene.ground_light(&prep, DVec3::new(-0.7, 0.0, -0.85), &mut rng);
                shadowed += s;
                open += o;
            }
            shadowed / open
        };
        let opaque = shade(r##"{"name": "m", "color": "#ffffff"}"##);
        let glass = shade(r##"{"name": "m", "color": "#ffffff", "transmission": 1}"##);
        let blue = shade(r##"{"name": "m", "color": "#ffffff", "transmission": 1, "attenuation_color": "#3060ff", "attenuation_distance": 0.3}"##);
        assert!(luma(glass) > luma(opaque) + 0.25, "{glass} {opaque}");
        assert!(blue.z > blue.x * 1.5, "{blue}");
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
    fn the_filter_sees_the_suns_shadow() {
        let (doc, ev) = scene(
            r##"{"name": "t", "environment": {"preset": "sky"},
            "objects": [{"name": "caja", "ops": [{"op": "cube", "size": [1, 1, 1], "center": [0, 0.5, 0]}]}]}"##,
        );
        let prep = prepare(&doc, &ev, &PreviewOptions::default());
        let scene = TraceScene::new(&doc, &prep, false);
        let sun = scene.sun.unwrap();
        assert!(sun.share > 0.3 && sun.share <= 1.0, "{}", sun.share);
        // El punto del suelo cuyo rayo al sol pasa por el centro de la caja.
        let shade = DVec3::new(0.0, 0.5, 0.0) - sun.dir * (0.5 / sun.dir.y);
        let mut rng = Rng::new(5);
        let mut seen = |p: DVec3| (0..64).map(|_| scene.sun_visibility(&prep, p, DVec3::Y, &mut rng)).sum::<f64>() / 64.0;
        assert_eq!(seen(shade), 0.0);
        assert_eq!(seen(DVec3::new(3.0, 0.0, 3.0)), 1.0);

        // Un suelo con ruido: la mitad izquierda a la sombra (0.2) y la derecha
        // al sol (1). Con la guía del sol el borde queda; sin ella se emborrona.
        let (w, h) = (32, 8);
        let mut rng = Rng::new(9);
        let mut color = Vec::new();
        let mut guide = Vec::new();
        for i in 0..w * h {
            let lit = i % w >= w / 2;
            let base = if lit { 1.0 } else { 0.2 };
            color.push(DVec3::splat(base * (0.4 + 1.2 * rng.next())));
            let pos = DVec3::new((i % w) as f64 * 0.01, 0.0, (i / w) as f64 * 0.01);
            guide.push(Guide { valid: true, normal: DVec3::Y, pos, footprint: 0.01, sun: lit as u8 as f64 });
        }
        let variance = vec![0.12; w * h];
        let edge = |out: &[DVec3]| {
            let column = |x: usize| (0..h).map(|y| luma(out[y * w + x])).sum::<f64>() / h as f64;
            (column(w / 2 - 1), column(w / 2))
        };
        let (dark, bright) = edge(&atrous(w, &color, &variance, &guide, 1.0));
        assert!(dark < 0.3 && bright > 0.8, "{dark} {bright}");
        let (dark, bright) = edge(&atrous(w, &color, &variance, &guide, 0.0));
        assert!(dark > 0.3 || bright < 0.8, "{dark} {bright}");
    }

    #[test]
    fn behind_polished_glass_the_filter_takes_its_albedo() {
        // Una bola de vidrio delante de una pared roja: el albedo para el
        // filtro es el de la pared (más el reflejo de la primera cara).
        let (doc, ev) = scene(
            r##"{"name": "t", "materials": [
              {"name": "vidrio", "color": "#ffffff", "roughness": 0, "transmission": 1},
              {"name": "rojo", "color": "#ff0000"}],
            "objects": [
              {"name": "bola", "material": "vidrio", "ops": [{"op": "sphere", "radius": 0.5, "segments": 48, "rings": 24, "center": [0, 1, 0]}]},
              {"name": "pared", "material": "rojo", "ops": [{"op": "cube", "size": [4, 4, 0.1], "center": [0, 1, -2]}]}]}"##,
        );
        let prep = prepare(&doc, &ev, &PreviewOptions::default());
        let scene = TraceScene::new(&doc, &prep, false);
        let (o, d) = (DVec3::new(0.0, 1.0, 5.0), -DVec3::Z);
        let hit = scene.bvh.closest(o, d, f64::INFINITY).unwrap();
        let surface = scene.surface(&prep, &hit, d);
        let albedo = scene.albedo_through(&prep, &surface, d).unwrap();
        assert!(albedo.x > 0.95 && albedo.y < 0.1 && (albedo.y - albedo.z).abs() < 1e-9, "{albedo}");
        // Una superficie rugosa no se sigue.
        let hit = scene.bvh.closest(DVec3::new(1.5, 1.0, 5.0), d, f64::INFINITY).unwrap();
        assert!(scene.albedo_through(&prep, &scene.surface(&prep, &hit, d), d).is_none());
    }

    /// Luminancia media de las filas `ys` del centro de la vista.
    fn rows_mean(pixels: &[Pixel], ys: std::ops::Range<usize>) -> f64 {
        let mut sum = 0.0;
        let mut n = 0.0;
        for y in ys {
            for x in 13..19 {
                let all = pixels[y * 32 + x].sum;
                sum += luma(all.color());
                n += 1.0;
            }
        }
        sum / n
    }

    #[test]
    fn the_ground_hides_the_sky_below_the_horizon() {
        // Luz solo desde abajo: sin suelo la bola se ilumina por debajo; con
        // él, esa luz no llega (ni al suelo, que no ve nada por encima).
        let light = || SceneLight {
            lighting: Arc::new(prepare_env(EnvMap::from_fn(64, 32, |d| if d.y < 0.0 { [1.0; 3] } else { [0.0; 3] }))),
            rotation: 0.0,
            intensity: 1.0,
            background: false,
        };
        let (doc, ev) = scene(
            r##"{"name": "t", "materials": [{"name": "m", "color": "#e7e7e7", "roughness": 1}],
            "objects": [{"name": "bola", "material": "m", "ops": [{"op": "sphere", "radius": 1, "center": [0, 1.5, 0], "segments": 48, "rings": 24}]}]}"##,
        );
        let bottom = |ground| rows_mean(&radiance_with(&doc, &ev, Some(light()), 16, ground).0, 18..23);
        let (open, covered) = (bottom(false), bottom(true));
        assert!(open > 0.3 && covered < 0.02, "sin suelo {open}, con suelo {covered}");
    }

    #[test]
    fn far_away_the_ground_looks_like_the_sky() {
        // Un espejo pequeño y alto en un cielo uniforme: por debajo refleja
        // el suelo, que lejos de todo devuelve lo mismo que el cielo.
        let (doc, ev) = scene(
            r##"{"name": "t", "materials": [{"name": "m", "color": "#ffffff", "metallic": 1, "roughness": 0}],
            "objects": [{"name": "bola", "material": "m", "ops": [{"op": "sphere", "radius": 0.5, "center": [0, 20, 0], "segments": 48, "rings": 24}]}]}"##,
        );
        let (pixels, _) = radiance_with(&doc, &ev, Some(uniform_light()), 16, true);
        let (top, bottom) = (rows_mean(&pixels, 9..14), rows_mean(&pixels, 18..23));
        assert!((top - bottom).abs() < 0.05 * top, "arriba {top}, abajo {bottom}");
    }

    #[test]
    fn the_ground_takes_the_color_of_lit_objects() {
        let (doc, ev) = scene(
            r##"{"name": "t", "environment": {"preset": "sky"},
            "materials": [{"name": "rojo", "color": "#d02020", "roughness": 0.8}],
            "objects": [{"name": "pared", "material": "rojo", "ops": [{"op": "cube", "size": [0.2, 1.5, 2], "center": [0, 0.75, 0]}]}]}"##,
        );
        let prep = prepare(&doc, &ev, &PreviewOptions::default());
        let scene = TraceScene::new(&doc, &prep, false);
        let mut rng = Rng::new(5);
        let mut bounce = |p: DVec3| (0..4000).fold(DVec3::ZERO, |a, _| a + scene.ground_bounce(&prep, p, 4, &mut rng)) / 4000.0;
        // Junto a la cara de la pared que da el sol (+X), luz roja; lejos, casi nada.
        let (near, far) = (bounce(DVec3::new(0.25, 0.0, 0.0)), bounce(DVec3::new(6.0, 0.0, 6.0)));
        assert!(near.x > near.z * 3.0 && luma(near) > 0.02 * luma(scene.ground_open), "{near} {}", scene.ground_open);
        assert!(luma(far) < luma(near) * 0.05, "{far} {near}");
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

    /// Banco del eliminador de ruido: `draft` filtrado frente a una referencia
    /// de muchas muestras. `MODELEASY_BENCH=carpeta cargo test --release -p
    /// modeleasy-render denoise_bench -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn denoise_bench() {
        let Ok(dir) = std::env::var("MODELEASY_BENCH") else { return };
        let dir = std::path::PathBuf::from(dir);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let samples: u32 = std::env::var("MODELEASY_BENCH_SAMPLES").ok().and_then(|s| s.parse().ok()).unwrap_or(16);
        let mut salon: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("salon.json")).unwrap()).unwrap();
        salon["environment"] = serde_json::json!({"preset": "sky", "rotation": 120, "background": true});
        salon["cameras"] = serde_json::json!([{"name": "c", "position": [1.2, 1.3, 2.4], "target": [0, 0.5, 0], "fov": 40}]);
        let scenes = [
            ("salon", salon.to_string()),
            ("juego", std::fs::read_to_string(root.join("juego.json")).unwrap()),
            ("vidrio", std::fs::read_to_string(root.join("vidrio.json")).unwrap()),
        ];
        let (mut total_rmse, mut total_blotch) = (0.0, 0.0);
        for (name, json) in scenes {
            let mut doc = Document::from_json(&json).unwrap();
            doc.base_dir = Some(root.clone());
            let ev = modeleasy_geom::evaluate(&doc).unwrap();
            let cam = doc.cameras[0].clone();
            let size = 240;
            let reference_path = dir.join(format!("{name}_ref.bin"));
            let reference: Vec<[f32; 3]> = match std::fs::read(&reference_path) {
                Ok(bytes) => bytes.chunks(12).map(|c| std::array::from_fn(|k| f32::from_le_bytes(c[k * 4..k * 4 + 4].try_into().unwrap()))).collect(),
                Err(_) => {
                    let opts = TraceOptions { samples: 2048, denoise: false, ..TraceOptions::default() };
                    let img = crate::preview::trace_camera(&doc, &ev, &cam, size, &opts, &mut |_, _| true).0;
                    let bytes: Vec<u8> = img.pixels.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                    std::fs::write(&reference_path, bytes).unwrap();
                    img.pixels
                }
            };
            let start = Instant::now();
            let opts = TraceOptions { samples, ..TraceOptions::default() };
            let img = crate::preview::trace_camera(&doc, &ev, &cam, size, &opts, &mut |_, _| true).0;
            let seconds = start.elapsed().as_secs_f64();
            let (w, h) = (img.width as usize, img.height as usize);
            let g = |c: [f32; 3]| luma(rgb(c)).max(0.0).powf(1.0 / 2.2);
            let diff: Vec<f64> = img.pixels.iter().zip(&reference).map(|(a, b)| g(*a) - g(*b)).collect();
            let rmse = (diff.iter().map(|d| d * d).sum::<f64>() / diff.len() as f64).sqrt();
            // Error de baja frecuencia (manchas): la diferencia media en ventanas de 9×9.
            let r = 4i64;
            let mut blotch = 0.0;
            for y in 0..h as i64 {
                for x in 0..w as i64 {
                    let (mut s, mut n) = (0.0, 0.0);
                    for qy in (y - r).max(0)..=(y + r).min(h as i64 - 1) {
                        for qx in (x - r).max(0)..=(x + r).min(w as i64 - 1) {
                            s += diff[qy as usize * w + qx as usize];
                            n += 1.0;
                        }
                    }
                    blotch += (s / n).powi(2);
                }
            }
            let blotch = (blotch / diff.len() as f64).sqrt();
            total_rmse += rmse;
            total_blotch += blotch;
            println!("{name}: rmse {:.4}, manchas {:.4}, {seconds:.2} s", rmse, blotch);
            // Lado a lado y al doble: filtrada | referencia.
            let mut pair = Canvas::new(img.width * 4, img.height * 2, [0.0; 3]);
            for y in 0..h * 2 {
                for x in 0..w * 4 {
                    let src = if x < w * 2 { &img.pixels } else { &reference };
                    pair.pixels[y * w * 4 + x] = src[(y / 2) * w + (x % (w * 2)) / 2];
                }
            }
            std::fs::write(dir.join(format!("{name}_{samples}_pair.png")), crate::encode_png(&pair)).unwrap();
        }
        println!("total: rmse {total_rmse:.4}, manchas {total_blotch:.4}");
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
        // La densidad cubre el cielo interpolado: junto al sol ninguna
        // dirección tiene más luz que probabilidad (si no, puntos sueltos).
        let worst = (0..n)
            .map(|_| {
                let d = uv_to_dir(rng.next(), rng.next().acos() / PI);
                luma(rgb(light.sky(d.as_vec3()))) / env.pdf(d).max(1e-300)
            })
            .fold(0.0, f64::max);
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
        assert!(worst < exact * 10.0, "{worst} {exact}");
    }
}
