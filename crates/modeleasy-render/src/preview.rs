//! Rasterizado de las vistas previas.

use glam::{DMat3, DMat4, DVec3, Vec3};
use modeleasy_core::{AlphaMode, Camera as SavedCamera, Color, Document};
use modeleasy_geom::trimesh::build_trimesh;
use modeleasy_geom::{EvaluatedScene, Mesh};

use crate::canvas::Canvas;
use crate::shadow::{ground_hit, ssao, ShadowMap};
use crate::text::draw_label;
use crate::trace::{TraceOptions, TraceScene};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Front,
    Back,
    Right,
    Left,
    Top,
    Bottom,
    Perspective,
    /// El mapa UV: las caras en el cuadrado [0, 1] de la textura.
    Uv,
    /// Los mapas horneados (bake) de los objetos, con lo que no encontró
    /// superficie en rojo.
    Bake,
    /// Una cámara guardada de la escena (índice en `Document::cameras`).
    Camera(usize),
    /// Fotograma `frame` de `frames` de una vuelta de 360° alrededor de la
    /// escena (o del objetivo de una cámara guardada, desde ella).
    Turn { frame: u16, frames: u16, camera: Option<usize> },
}

/// Fotogramas de `turntable` en las vistas previas.
pub const TURNTABLE_FRAMES: u16 = 8;

impl View {
    pub const ALL: [View; 7] = [
        View::Front,
        View::Back,
        View::Right,
        View::Left,
        View::Top,
        View::Bottom,
        View::Perspective,
    ];

    /// Una vista por su nombre: las fijas, el de una cámara guardada,
    /// `turntable` (8 fotogramas alrededor de la escena) o `turntable:<cámara>`.
    pub fn parse_in(name: &str, doc: &Document) -> Result<Vec<View>, String> {
        let name = name.trim();
        let camera = |n: &str| {
            doc.cameras.iter().position(|c| c.name == n).ok_or_else(|| {
                let names: Vec<&str> = doc.cameras.iter().map(|c| c.name.as_str()).collect();
                if names.is_empty() {
                    format!("no existe la cámara '{n}' (la escena no tiene cámaras)")
                } else {
                    format!("no existe la cámara '{n}'; cámaras: {}", names.join(", "))
                }
            })
        };
        let turn = |camera: Option<usize>| {
            (0..TURNTABLE_FRAMES).map(|frame| View::Turn { frame, frames: TURNTABLE_FRAMES, camera }).collect()
        };
        if let Some(i) = doc.cameras.iter().position(|c| c.name == name) {
            return Ok(vec![View::Camera(i)]);
        }
        match name.split_once(':') {
            Some(("turntable" | "vuelta", c)) => return Ok(turn(Some(camera(c.trim())?))),
            None if matches!(name, "turntable" | "vuelta") => return Ok(turn(None)),
            _ => {}
        }
        match View::parse(name) {
            Ok(v) => Ok(vec![v]),
            Err(e) if doc.cameras.is_empty() => Err(e),
            Err(e) => Err(format!("{e} o una cámara ({})", doc.cameras.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// Vistas que proyectan en ortográfica (comparten escala).
    fn is_ortho(self) -> bool {
        !matches!(self, View::Perspective | View::Uv | View::Bake | View::Camera(_) | View::Turn { .. })
    }

    pub fn parse(name: &str) -> Result<View, String> {
        Ok(match name.trim().to_lowercase().as_str() {
            "front" | "frente" => View::Front,
            "back" | "detras" | "detrás" => View::Back,
            "right" | "derecha" => View::Right,
            "left" | "izquierda" => View::Left,
            "top" | "arriba" => View::Top,
            "bottom" | "abajo" => View::Bottom,
            "perspective" | "perspectiva" | "persp" => View::Perspective,
            "uv" => View::Uv,
            "bake" => View::Bake,
            other => {
                return Err(format!(
                    "vista desconocida '{other}': front, back, right, left, top, bottom, perspective, uv, bake, turntable"
                ))
            }
        })
    }

    /// Nombre de la vista (el de la cámara si lo es).
    pub fn title(self, doc: &Document) -> String {
        match self {
            View::Camera(i) => doc.cameras.get(i).map_or("cámara".into(), |c| c.name.clone()),
            View::Turn { frame, frames, camera } => {
                let deg = frame as u32 * 360 / frames.max(1) as u32;
                match camera.and_then(|i| doc.cameras.get(i)) {
                    Some(c) => format!("turntable:{} {deg}°", c.name),
                    None => format!("turntable {deg}°"),
                }
            }
            v => v.name().to_string(),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            View::Front => "front",
            View::Back => "back",
            View::Right => "right",
            View::Left => "left",
            View::Top => "top",
            View::Bottom => "bottom",
            View::Perspective => "perspective",
            View::Uv => "uv",
            View::Bake => "bake",
            View::Camera(_) => "camera",
            View::Turn { .. } => "turntable",
        }
    }

    /// Título y ejes de pantalla (derecha, arriba).
    fn label(self) -> (&'static str, &'static str) {
        match self {
            View::Front => ("FRENTE", "X→ Y↑"),
            View::Back => ("DETRÁS", "-X→ Y↑"),
            View::Right => ("DERECHA", "-Z→ Y↑"),
            View::Left => ("IZQUIERDA", "Z→ Y↑"),
            View::Top => ("ARRIBA", "X→ -Z↑"),
            View::Bottom => ("ABAJO", "X→ Z↑"),
            View::Perspective | View::Uv | View::Bake | View::Camera(_) | View::Turn { .. } => ("PERSPECTIVA", ""),
        }
    }

    /// Dirección en la que mira la cámara y su vector arriba.
    fn basis(self) -> (DVec3, DVec3) {
        match self {
            View::Front => (-DVec3::Z, DVec3::Y),
            View::Back => (DVec3::Z, DVec3::Y),
            View::Right => (-DVec3::X, DVec3::Y),
            View::Left => (DVec3::X, DVec3::Y),
            View::Top => (-DVec3::Y, -DVec3::Z),
            View::Bottom => (DVec3::Y, DVec3::Z),
            View::Perspective | View::Uv | View::Bake | View::Camera(_) | View::Turn { .. } => {
                (-DVec3::new(1.0, 0.8, 1.5).normalize(), DVec3::Y)
            }
        }
    }
}

/// La cámara de la vista perspectiva: encuadra la caja desde delante, a la
/// derecha y arriba.
pub fn default_camera(lo: DVec3, hi: DVec3) -> SavedCamera {
    let center = (lo + hi) * 0.5;
    let radius = ((hi - lo).length() * 0.5).max(1e-3);
    let fov = 32.0f64;
    let dist = radius / (fov.to_radians() / 2.0).sin() * 1.05;
    let (forward, _) = View::Perspective.basis();
    SavedCamera { fov, ..SavedCamera::new("perspective", (center - forward * dist).to_array(), center.to_array()) }
}

/// La cámara de una vista en perspectiva (None en las ortográficas, uv y bake).
fn perspective_camera(view: View, doc: &Document, lo: DVec3, hi: DVec3) -> Option<SavedCamera> {
    match view {
        View::Perspective => Some(default_camera(lo, hi)),
        View::Camera(i) => doc.cameras.get(i).cloned(),
        View::Turn { frame, frames, camera } => {
            let base = camera.and_then(|i| doc.cameras.get(i).cloned()).unwrap_or_else(|| default_camera(lo, hi));
            let target = DVec3::from_array(base.target);
            let angle = std::f64::consts::TAU * frame as f64 / frames.max(1) as f64;
            let offset = glam::DQuat::from_rotation_y(angle) * (DVec3::from_array(base.position) - target);
            Some(SavedCamera { position: (target + offset).to_array(), ..base })
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct PreviewOptions {
    pub views: Vec<View>,
    /// Lado de cada vista en píxeles.
    pub size: u32,
    pub wireframe: bool,
    pub grid: bool,
    /// Solo estos objetos (por nombre); None = todos los visibles.
    pub objects: Option<Vec<String>>,
    /// Caras a resaltar: objeto y máscara sobre su malla.
    pub highlight: Option<(String, Vec<bool>)>,
    /// Textura de cuadros según las UV en vez del color del material.
    pub checker: bool,
    /// Nivel de detalle que se dibuja en los objetos con lod (0 = su malla).
    pub lod: usize,
    /// Dibuja las piezas de colisión en verde translúcido.
    pub collision: bool,
    /// Título y leyenda en cada vista.
    pub labels: bool,
    /// Trazado de caminos (sombras, reflejos y luz rebotada) en vez del
    /// rasterizado; sin alambre ni rejilla. No afecta a las vistas uv y bake.
    pub trace: Option<TraceOptions>,
    /// Pose: animación (por su nombre) y segundo de reproducción.
    pub pose: Option<(String, f64)>,
    /// Dibuja los huesos de los esqueletos encima de todo.
    pub bones: bool,
    /// Mapa de calor por vértice (pesos de un hueso, de 0 a 1) en vez del
    /// color de estos objetos.
    pub weights: Vec<(String, Vec<f32>)>,
    /// Encuadre fijo (caja del mundo) en vez del de lo que se ve: para que
    /// varios fotogramas compartan escala.
    pub bounds: Option<(DVec3, DVec3)>,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        PreviewOptions {
            views: vec![View::Front, View::Right, View::Top, View::Perspective],
            size: 400,
            wireframe: true,
            grid: true,
            objects: None,
            highlight: None,
            checker: false,
            lod: 0,
            collision: false,
            labels: true,
            trace: None,
            pose: None,
            bones: false,
            bounds: None,
            weights: Vec::new(),
        }
    }
}

pub(crate) fn srgb(c: [f32; 3]) -> [f32; 3] {
    c.map(|x| x.powf(2.2))
}

/// Curva de tono «Khronos PBR Neutral», la misma que el visor.
pub(crate) fn tonemap(c: [f32; 3]) -> [f32; 3] {
    let (start, desaturation) = (0.76f32, 0.15f32);
    let x = c[0].min(c[1]).min(c[2]);
    let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    let c = c.map(|v| v - offset);
    let peak = c[0].max(c[1]).max(c[2]);
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    let c = c.map(|v| v * new_peak / peak);
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    c.map(|v| v + (new_peak - v) * g)
}

const BACKFACE: [f32; 3] = [0.85, 0.08, 0.6];
const HIGHLIGHT: [f32; 3] = [1.0, 0.42, 0.02];
const WIRE: [f32; 3] = [0.02, 0.02, 0.03];
const COLLISION: [f32; 3] = [0.1, 0.75, 0.25];
const BONE: [f32; 3] = [1.0, 0.72, 0.05];
const BONE_CONTROL: [f32; 3] = [0.1, 0.75, 1.0];

/// Un triángulo listo para proyectar, en coordenadas del mundo.
pub(crate) struct Tri {
    pub(crate) p: [DVec3; 3],
    pub(crate) n: [DVec3; 3],
    /// Normal geométrica (para saber si se ve de frente).
    pub(crate) face_n: DVec3,
    pub(crate) color: [f32; 3],
    pub(crate) emissive: [f32; 3],
    pub(crate) opacity: f32,
    /// Color por vértice (multiplica al del material).
    pub(crate) vcolor: Option<[[f32; 3]; 3]>,
    pub(crate) uv: [[f32; 2]; 3],
    /// La cara tiene UV propias (si no, proyección de caja de 1 m).
    pub(crate) has_uv: bool,
    /// Textura del material (índice en `Prepared::textures`).
    pub(crate) texture: Option<usize>,
    /// Tangente MikkTSpace de cada vértice en el mundo (dirección de +u) y
    /// signo de la de +v, para el mapa de normales.
    pub(crate) tangent: Option<[(DVec3, f64); 3]>,
    /// Metálico y rugosidad (para la luz de entorno).
    pub(crate) pbr: [f32; 2],
    /// Uso del alfa y su umbral (mask).
    pub(crate) alpha: (AlphaMode, f32),
    /// Transformación de las UV del material, para leer sus texturas.
    pub(crate) uvt: Option<modeleasy_core::UvTransform>,
    /// Índice de refracción (el reflejo de frente de los dieléctricos).
    pub(crate) ior: f32,
    /// Luz que lo atraviesa, si transmite.
    pub(crate) glass: Option<Glass>,
}

/// Un material que transmite luz: el trazado la refracta y las vistas
/// rápidas lo mezclan como lo transparente.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Glass {
    pub(crate) transmission: f32,
    /// Pared fina: la luz pasa sin doblarse.
    pub(crate) thin: bool,
    /// Absorción por metro de cada canal dentro del volumen.
    pub(crate) absorption: [f32; 3],
    /// El volumen (objeto y material) al que pertenece la cara: el trazado
    /// sabe así en cuál entra y de cuál sale (vidrio anidado).
    pub(crate) medium: u32,
}

impl Tri {
    /// Las UV con las que se leen las texturas.
    pub(crate) fn tex_uv(&self, uv: [f32; 2]) -> [f32; 2] {
        self.uvt.map_or(uv, |t| t.apply(uv))
    }

    /// Se mezcla con lo de detrás.
    pub(crate) fn blends(&self) -> bool {
        self.alpha.0 == AlphaMode::Blend || self.glass.is_some()
    }
}

/// Lado de los mapas horneados en las vistas previas.
const BAKE_SIZE: u32 = 512;

/// Triángulos y aristas de las caras con UV de un objeto, para la vista uv.
pub(crate) struct UvLayer {
    name: String,
    tris: Vec<[[f32; 2]; 3]>,
    edges: Vec<[[f32; 2]; 2]>,
}

pub(crate) struct Prepared {
    pub(crate) tris: Vec<Tri>,
    pub(crate) textures: Vec<modeleasy_geom::texture::TextureImage>,
    pub(crate) edges: Vec<[DVec3; 2]>,
    pub(crate) uv_layers: Vec<UvLayer>,
    /// Horneados de los objetos que se ven (uno por malla original).
    pub(crate) bakes: Vec<(String, std::sync::Arc<modeleasy_geom::bake::BakedMaps>)>,
    pub(crate) lo: DVec3,
    pub(crate) hi: DVec3,
    /// Luz de entorno de la escena (environment).
    pub(crate) light: Option<modeleasy_geom::environment::SceneLight>,
    /// Huesos que se dibujan (con `bones`).
    pub(crate) bones: Vec<modeleasy_geom::anim::BoneLine>,
}

pub(crate) fn prepare(doc: &Document, scene: &EvaluatedScene, opts: &PreviewOptions) -> Prepared {
    let mut out = Prepared {
        tris: Vec::new(),
        textures: Vec::new(),
        edges: Vec::new(),
        uv_layers: Vec::new(),
        bakes: Vec::new(),
        lo: DVec3::splat(f64::INFINITY),
        hi: DVec3::splat(f64::NEG_INFINITY),
        // Un entorno que no se puede leer deja la luz de siempre (evaluate ya lo avisa).
        light: modeleasy_geom::environment::scene_light(doc).ok().flatten(),
        bones: Vec::new(),
    };
    // Cada textura se hornea una vez (a 256 px como mucho: basta para una
    // vista); en los objetos horneados, una por material con sus mapas.
    let mut texture_of: std::collections::HashMap<(String, Option<usize>), Option<usize>> = Default::default();
    let mut texture_index = |name: Option<&str>,
                             bake: Option<(usize, &modeleasy_geom::bake::BakedMaps)>,
                             textures: &mut Vec<_>|
     -> Option<usize> {
        let m = name.and_then(|n| doc.material(n));
        let key = (m.map_or(String::new(), |m| m.name.clone()), bake.map(|b| b.0));
        *texture_of.entry(key).or_insert_with(|| {
            // Una imagen que no carga se ve lisa (validate ya avisa si falta).
            let base = m.filter(|m| m.has_images()).and_then(|m| {
                let src = modeleasy_geom::texture::MaterialSource::of(doc, m).ok()?;
                let size = src.size(m).min(256);
                Some(modeleasy_geom::texture::bake_material(m, &src, size))
            });
            let img = match bake {
                Some((_, maps)) => {
                    let color = m.map_or(Color::GRAY, |m| m.color).linear();
                    let uvt = m.and_then(|m| m.uv_transform).unwrap_or_default();
                    maps.composite(base.as_ref(), color, |uv| uvt.apply(uv), maps.size.min(BAKE_SIZE))
                }
                None => base?,
            };
            textures.push(img);
            Some(textures.len() - 1)
        })
    };
    for (object_number, obj) in scene.objects.iter().enumerate() {
        let wanted = match &opts.objects {
            Some(list) => list.contains(&obj.name),
            None => obj.visible,
        };
        if !wanted || obj.mesh.is_empty() {
            continue;
        }
        let lod_mesh = (opts.lod > 0)
            .then(|| modeleasy_geom::lod::mesh_at(doc, scene, obj.index, opts.lod))
            .flatten()
            .filter(|m| !std::sync::Arc::ptr_eq(m, &obj.mesh));
        let mesh: &Mesh = lod_mesh.as_deref().unwrap_or(&obj.mesh);
        let tm = build_trimesh(mesh, obj.smooth_angle);
        // Los horneados que fallen se ven sin mapas (evaluate ya los comprueba).
        let baked = doc.objects[obj.mesh_source]
            .baking()
            .and_then(|_| modeleasy_geom::bake::bake_object(doc, scene, obj.mesh_source, Some(BAKE_SIZE)).ok());
        let bake = baked.as_deref().map(|m| (obj.mesh_source, m));
        if let Some(maps) = &baked {
            let name = &doc.objects[obj.mesh_source].name;
            if !out.bakes.iter().any(|(n, _)| n == name) {
                out.bakes.push((name.clone(), maps.clone()));
            }
        }
        let world = obj.world;
        let normal_m = DMat3::from_mat4(world).inverse().transpose();
        let flip = world.determinant() < 0.0;
        let resolve = |name: Option<&str>| -> ([f32; 3], [f32; 3], f32) {
            match name.and_then(|n| doc.material(n)) {
                Some(m) => (
                    m.color.linear(),
                    m.emissive.map(Color::linear).unwrap_or([0.0; 3]),
                    // Lo opaco no usa la opacidad.
                    if m.alpha() == AlphaMode::Opaque { 1.0 } else { m.opacity.clamp(0.0, 1.0) },
                ),
                None => (Color::GRAY.linear(), [0.0; 3], 1.0),
            }
        };
        // El alfa y las UV de las texturas de cada material (las del objeto
        // horneado ya están en sus UV).
        let look_of = |name: Option<&str>| -> ((AlphaMode, f32), Option<modeleasy_core::UvTransform>) {
            match name.and_then(|n| doc.material(n)) {
                Some(m) => ((m.alpha(), m.alpha_cutoff), m.uv_transform.filter(|_| bake.is_none())),
                None => ((AlphaMode::Opaque, 0.5), None),
            }
        };
        let default_look = look_of(obj.material.as_deref());
        let face_look: Vec<_> = mesh.material_names.iter().map(|n| look_of(Some(n))).collect();
        let default = resolve(obj.material.as_deref());
        let pbr_of = |name: Option<&str>| -> [f32; 2] {
            name.and_then(|n| doc.material(n)).map_or([0.0, 0.6], |m| [m.metallic, m.roughness])
        };
        let default_pbr = pbr_of(obj.material.as_deref());
        let face_pbr: Vec<[f32; 2]> = mesh.material_names.iter().map(|n| pbr_of(Some(n))).collect();
        let optics_of = |name: Option<&str>| -> (f32, Option<Glass>) {
            match name.and_then(|n| doc.material(n)) {
                Some(m) => (
                    m.ior,
                    (m.transmission > 0.0).then(|| Glass {
                        transmission: m.transmission.clamp(0.0, 1.0),
                        thin: m.thin(),
                        absorption: m.absorption().unwrap_or([0.0; 3]),
                        medium: 0,
                    }),
                ),
                None => (1.5, None),
            }
        };
        let default_optics = optics_of(obj.material.as_deref());
        let face_optics: Vec<(f32, Option<Glass>)> = mesh.material_names.iter().map(|n| optics_of(Some(n))).collect();
        let face_materials: Vec<([f32; 3], [f32; 3], f32)> = mesh
            .material_names
            .iter()
            .map(|n| resolve(Some(n)))
            .collect();
        let highlight = opts
            .highlight
            .as_ref()
            .filter(|(name, _)| *name == obj.name && lod_mesh.is_none())
            .map(|(_, mask)| mask);
        let heat = opts
            .weights
            .iter()
            .find(|(name, w)| *name == obj.name && lod_mesh.is_none() && w.len() == mesh.positions.len())
            .map(|(_, w)| w);
        let default_texture = texture_index(obj.material.as_deref(), bake, &mut out.textures);
        let face_textures: Vec<Option<usize>> = mesh
            .material_names
            .iter()
            .map(|n| texture_index(Some(n), bake, &mut out.textures))
            .collect();
        let tangents = modeleasy_geom::trimesh::tangents(&tm);
        let mirrored = world.determinant() < 0.0;
        let tng: Vec<(DVec3, f64)> = tangents
            .iter()
            .map(|t| {
                let v = world.transform_vector3(DVec3::new(t[0] as f64, t[1] as f64, t[2] as f64));
                (v.normalize_or_zero(), if mirrored { -t[3] as f64 } else { t[3] as f64 })
            })
            .collect();
        // Con el color horneado, el color por vértice ya está en la textura.
        let vertex_colors = baked.as_ref().is_none_or(|m| m.color.is_none());

        let pos: Vec<DVec3> = tm
            .positions
            .iter()
            .map(|p| world.transform_point3(Vec3::from(*p).as_dvec3()))
            .collect();
        for p in &pos {
            out.lo = out.lo.min(*p);
            out.hi = out.hi.max(*p);
        }
        let nrm: Vec<DVec3> = tm
            .normals
            .iter()
            .map(|n| (normal_m * Vec3::from(*n).as_dvec3()).normalize_or_zero())
            .collect();
        for (t, idx) in tm.indices.iter().enumerate() {
            let p = idx.map(|i| pos[i as usize]);
            let mut face_n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
            if flip {
                face_n = -face_n;
            }
            let (mut color, emissive, mut opacity) = match tm.tri_material[t] {
                Some(m) => face_materials[m as usize],
                None => default,
            };
            let mut vcolor = (!tm.colors.is_empty() && vertex_colors).then(|| {
                idx.map(|i| {
                    let c = tm.colors[i as usize];
                    [c[0], c[1], c[2]]
                })
            });
            let mut texture = match tm.tri_material[t] {
                Some(m) => face_textures[m as usize],
                None => default_texture,
            };
            let (mut alpha, uvt) = match tm.tri_material[t] {
                Some(m) => face_look[m as usize],
                None => default_look,
            };
            let (ior, mut glass) = match tm.tri_material[t] {
                Some(m) => face_optics[m as usize],
                None => default_optics,
            };
            if let Some(g) = &mut glass {
                let material = tm.tri_material[t].map_or(0, |m| m as u32 + 1);
                g.medium = ((object_number as u32) << 16) | material;
            }
            if let Some(w) = heat {
                color = [1.0; 3];
                vcolor = Some(idx.map(|i| modeleasy_geom::skin::heat_color(w[tm.source[i as usize] as usize])));
                opacity = 1.0;
                texture = None;
                alpha.0 = AlphaMode::Opaque;
                glass = None;
            }
            if let Some(mask) = highlight {
                if mask.get(tm.tri_face[t] as usize).copied().unwrap_or(false) {
                    color = HIGHLIGHT;
                    vcolor = None;
                    opacity = 1.0;
                    texture = None;
                    alpha.0 = AlphaMode::Opaque;
                    glass = None;
                }
            }
            let uv = idx.map(|i| tm.uvs[i as usize]);
            let has_normal_map = texture.is_some_and(|k| out.textures[k].normal.is_some());
            out.tris.push(Tri {
                p,
                n: idx.map(|i| nrm[i as usize]),
                face_n,
                color,
                emissive,
                opacity,
                vcolor,
                uv,
                has_uv: mesh.faces[tm.tri_face[t] as usize].uvs().is_some(),
                texture,
                tangent: has_normal_map.then(|| idx.map(|i| tng[i as usize])),
                pbr: tm.tri_material[t].map_or(default_pbr, |m| face_pbr[m as usize]),
                alpha,
                uvt,
                ior,
                glass,
            });
        }
        if mesh.has_uv() {
            let mut layer = UvLayer { name: obj.name.clone(), tris: Vec::new(), edges: Vec::new() };
            for (t, idx) in tm.indices.iter().enumerate() {
                if mesh.faces[tm.tri_face[t] as usize].uvs().is_some() {
                    layer.tris.push(idx.map(|i| tm.uvs[i as usize]));
                }
            }
            for f in mesh.faces.iter() {
                if let Some(uv) = f.uvs() {
                    for (i, j) in f.corner_edges() {
                        layer.edges.push([uv[i].as_vec2().to_array(), uv[j].as_vec2().to_array()]);
                    }
                }
            }
            out.uv_layers.push(layer);
        }
        // La misma malla instanciada no repite su mapa UV.
        if out.uv_layers.len() >= 2 {
            let n = out.uv_layers.len();
            if out.uv_layers[n - 1].edges == out.uv_layers[n - 2].edges {
                out.uv_layers.pop();
            }
        }
        if opts.collision {
            if let Some(shapes) = modeleasy_geom::collision::object_shapes(doc, scene, obj.index) {
                for part in &shapes.parts {
                    // Un 1 % más grande desde su centro para que no se mezcle
                    // con la superficie, que suele coincidir.
                    let center = part.bbox().map_or(DVec3::ZERO, |(lo, hi)| (lo + hi) * 0.5);
                    let grow = |p: DVec3| world.transform_point3(center + (p - center) * 1.01);
                    let ctm = build_trimesh(part, None);
                    let pos: Vec<DVec3> = ctm.positions.iter().map(|p| grow(Vec3::from(*p).as_dvec3())).collect();
                    for idx in &ctm.indices {
                        let p = idx.map(|i| pos[i as usize]);
                        let mut n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                        if flip {
                            n = -n;
                        }
                        out.tris.push(Tri {
                            p,
                            n: [n; 3],
                            face_n: n,
                            color: COLLISION,
                            emissive: [0.0; 3],
                            opacity: 0.4,
                            vcolor: None,
                            uv: [[0.0; 2]; 3],
                            has_uv: true,
                            texture: None,
                            tangent: None,
                            pbr: [0.0, 1.0],
                            alpha: (AlphaMode::Blend, 0.5),
                            uvt: None,
                            ior: 1.5,
                            glass: None,
                        });
                    }
                    for f in &part.faces {
                        for (a, b) in f.edges() {
                            if a < b || !part.faces.iter().any(|g| g.edges().any(|e| e == (b, a))) {
                                out.edges.push([grow(part.positions[a as usize]), grow(part.positions[b as usize])]);
                            }
                        }
                    }
                }
            }
        }
        if opts.wireframe {
            let mut seen = std::collections::HashSet::new();
            for f in &mesh.faces {
                for (a, b) in f.edges() {
                    if seen.insert(modeleasy_geom::mesh::edge_key(a, b)) {
                        out.edges.push([
                            world.transform_point3(mesh.positions[a as usize]),
                            world.transform_point3(mesh.positions[b as usize]),
                        ]);
                    }
                }
            }
        }
    }
    if opts.bones {
        let anim = opts.pose.as_ref().and_then(|(n, _)| doc.animation(n));
        let time = opts.pose.as_ref().map_or(0.0, |p| p.1);
        out.bones = modeleasy_geom::anim::bone_lines(doc, scene, anim, time)
            .into_iter()
            .filter(|b| opts.objects.as_ref().is_none_or(|list| list.contains(&b.object)))
            .collect();
        if !out.tris.is_empty() {
            for b in &out.bones {
                out.lo = out.lo.min(b.head).min(b.tail);
                out.hi = out.hi.max(b.head).max(b.tail);
            }
        }
    }
    if let Some((lo, hi)) = opts.bounds {
        out.lo = lo;
        out.hi = hi;
    }
    out
}

/// Cámara de una vista: proyecta puntos del mundo a píxeles.
#[derive(Clone, Copy)]
pub(crate) struct Camera {
    pub(crate) view: DMat4,
    pub(crate) ortho: bool,
    /// Ortográfica: píxeles por metro. Perspectiva: distancia focal en píxeles.
    pub(crate) scale: f64,
    /// Centro de la escena en coordenadas de vista (solo ortográfica).
    pub(crate) center: DVec3,
    /// Mitad del ancho y del alto de la imagen en píxeles.
    pub(crate) half: [f64; 2],
    pub(crate) near: f64,
}

impl Camera {
    /// (x, y, clave de profundidad: menor = más cerca); None si queda detrás.
    fn project(&self, p: DVec3) -> Option<[f64; 3]> {
        let v = self.view.transform_point3(p);
        let depth = -v.z;
        if self.ortho {
            Some([
                self.half[0] + (v.x - self.center.x) * self.scale,
                self.half[1] - (v.y - self.center.y) * self.scale,
                depth,
            ])
        } else {
            if depth < self.near {
                return None;
            }
            Some([
                self.half[0] + v.x / depth * self.scale,
                self.half[1] - v.y / depth * self.scale,
                -1.0 / depth,
            ])
        }
    }

    fn view_dir(&self, n: DVec3) -> DVec3 {
        self.view.transform_vector3(n)
    }
}

/// Matriz de vista de mano derecha: la cámara en `eye` mira hacia `dir`.
pub(crate) fn look_to(eye: DVec3, dir: DVec3, up: DVec3) -> DMat4 {
    let f = dir.normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    DMat4::from_cols(
        glam::DVec4::new(s.x, u.x, -f.x, 0.0),
        glam::DVec4::new(s.y, u.y, -f.y, 0.0),
        glam::DVec4::new(s.z, u.z, -f.z, 0.0),
        glam::DVec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

fn nice_step(span: f64) -> f64 {
    let raw = (span / 8.0).max(1e-6);
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let nice = if norm < 1.5 {
        1.0
    } else if norm < 3.5 {
        2.0
    } else if norm < 7.5 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

fn fmt_m(x: f64) -> String {
    let s = format!("{x:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} m")
}

/// Textura de prueba: cuadros de 1/8 de la UV teñidos según (u, v) para ver
/// la dirección y los reflejos; rojiza en las caras sin UV propias.
pub(crate) fn checker(uv: [f32; 2], has_uv: bool) -> [f32; 3] {
    let (u, v) = (uv[0] * 8.0, uv[1] * 8.0);
    let odd = (u.floor() + v.floor()).rem_euclid(2.0) >= 1.0;
    let level = if odd { 0.9 } else { 0.32 };
    let tint = if has_uv {
        [0.45 + 0.55 * (uv[0].rem_euclid(1.0)), 0.45 + 0.55 * (uv[1].rem_euclid(1.0)), 0.8]
    } else {
        [1.0, 0.25, 0.2]
    };
    srgb(tint.map(|t| t * level))
}

/// Fragmento transparente: píxel, profundidad (clave z), color y opacidad.
type Fragment = (u32, f32, [f32; 3], f32);

/// La luz de una vista: el entorno, si lo hay, con la sombra de su luz
/// dominante y la oclusión ambiente de cada píxel del lienzo.
#[derive(Clone, Copy)]
struct Lights<'a> {
    env: Option<&'a modeleasy_geom::environment::SceneLight>,
    shadow: Option<&'a ShadowMap>,
    ao: Option<&'a [f32]>,
    /// Profundidad de lo opaco que se ve (de `rasterize_depth`): lo opaco
    /// que queda detrás ni se sombrea.
    visible: Option<&'a [f32]>,
}

/// Pesos baricéntricos del píxel (x+½, y+½) en el triángulo de pantalla
/// `a b c` (con su área), corregidos en perspectiva; None si queda fuera.
fn coverage(cam: &Camera, [a, b, c]: [[f64; 3]; 3], area: f64, x: i32, y: i32) -> Option<([f64; 3], [f64; 3])> {
    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
    let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
    let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
    let w2 = 1.0 - w0 - w1;
    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
        return None;
    }
    // En perspectiva los pesos de pantalla no son los del triángulo: se
    // corrigen con 1/profundidad (que es lo que guarda la clave z).
    let p = if cam.ortho {
        [w0, w1, w2]
    } else {
        let (q0, q1, q2) = (-w0 * a[2], -w1 * b[2], -w2 * c[2]);
        let sum = q0 + q1 + q2;
        if sum > 0.0 {
            [q0 / sum, q1 / sum, q2 / sum]
        } else {
            [w0, w1, w2]
        }
    };
    Some(([w0, w1, w2], p))
}

/// Solo la profundidad de lo opaco (lo recortado, según su alfa): la base de
/// la oclusión ambiente.
fn rasterize_depth(canvas: &mut Canvas, cam: &Camera, tri: &Tri, textures: &[modeleasy_geom::texture::TextureImage]) {
    let Some(a) = cam.project(tri.p[0]) else { return };
    let Some(b) = cam.project(tri.p[1]) else { return };
    let Some(c) = cam.project(tri.p[2]) else { return };
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-12 {
        return;
    }
    let mask = (tri.alpha.0 == AlphaMode::Mask).then(|| tri.texture.map(|k| &textures[k])).flatten();
    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as i32;
    let max_x = a[0].max(b[0]).max(c[0]).ceil().min(canvas.width as f64 - 1.0) as i32;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as i32;
    let max_y = a[1].max(b[1]).max(c[1]).ceil().min(canvas.height as f64 - 1.0) as i32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let Some((w, p)) = coverage(cam, [a, b, c], area, x, y) else { continue };
            let z = (w[0] * a[2] + w[1] * b[2] + w[2] * c[2]) as f32;
            let i = (y as u32 * canvas.width + x as u32) as usize;
            if z >= canvas.depth[i] {
                continue;
            }
            if let Some(tex) = mask {
                let p = p.map(|v| v as f32);
                let uv = [0, 1].map(|k| tri.uv[0][k] * p[0] + tri.uv[1][k] * p[1] + tri.uv[2][k] * p[2]);
                if tri.opacity * tex.sample_alpha(tri.tex_uv(uv)).unwrap_or(1.0) < tri.alpha.1 {
                    continue;
                }
            }
            canvas.depth[i] = z;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize(
    canvas: &mut Canvas,
    glass: &mut Vec<Fragment>,
    cam: &Camera,
    tri: &Tri,
    eye_dir: impl Fn(DVec3) -> DVec3,
    checker_mode: bool,
    textures: &[modeleasy_geom::texture::TextureImage],
    lights: Lights,
) {
    let Some(a) = cam.project(tri.p[0]) else { return };
    let Some(b) = cam.project(tri.p[1]) else { return };
    let Some(c) = cam.project(tri.p[2]) else { return };
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-12 {
        return;
    }
    let centroid = (tri.p[0] + tri.p[1] + tri.p[2]) / 3.0;
    let front = tri.face_n.dot(eye_dir(centroid)) > 0.0;
    let transparent = tri.blends() && !checker_mode;
    let normals = tri.n.map(|n| {
        let v = cam.view_dir(n);
        if front {
            v
        } else {
            -v
        }
    });
    let texture = tri.texture.filter(|_| !checker_mode).map(|k| &textures[k]);
    let frame = tri.tangent.filter(|_| texture.is_some()).map(|t| t.map(|(v, w)| (cam.view_dir(v), w)));
    let env = lights.env;
    // La normal de la cara hacia el lado que se ve, para apartarse de ella al buscar la sombra.
    let shadow_n = if front { tri.face_n } else { -tri.face_n };
    let view_to_world = DMat3::from_mat4(cam.view).transpose();
    let key = DVec3::new(-0.35, 0.55, 0.75).normalize();
    let fill = DVec3::new(0.6, -0.1, 0.45).normalize();

    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as i32;
    let max_x = a[0].max(b[0]).max(c[0]).ceil().min(canvas.width as f64 - 1.0) as i32;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as i32;
    let max_y = a[1].max(b[1]).max(c[1]).ceil().min(canvas.height as f64 - 1.0) as i32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let Some(([w0, w1, w2], [p0, p1, p2])) = coverage(cam, [a, b, c], area, x, y) else { continue };
            let mut z = (w0 * a[2] + w1 * b[2] + w2 * c[2]) as f32;
            if !front {
                // Ante caras coplanarias opuestas gana la que mira a la cámara: el
                // magenta queda para normales invertidas de verdad.
                z += z.abs() * 1e-4 + 1e-7;
            }
            let i = (y as u32 * canvas.width + x as u32) as usize;
            if z >= canvas.depth[i] {
                continue;
            }
            // Lo que queda detrás de lo que se ve no se sombrea (con margen
            // para el empujón de las caras traseras).
            if let Some(v) = lights.visible.filter(|_| !transparent) {
                if z > v[i] + v[i].abs() * 3e-4 + 3e-7 {
                    continue;
                }
            }
            let mut n = (normals[0] * p0 + normals[1] * p1 + normals[2] * p2).normalize_or_zero();
            let (p0, p1, p2) = (p0 as f32, p1 as f32, p2 as f32);
            let uv = [0, 1].map(|k| tri.uv[0][k] * p0 + tri.uv[1][k] * p1 + tri.uv[2][k] * p2);
            let tuv = tri.tex_uv(uv);
            let mut alpha = tri.opacity;
            if tri.alpha.0 != AlphaMode::Opaque {
                alpha *= texture.and_then(|t| t.sample_alpha(tuv)).unwrap_or(1.0);
            }
            if tri.alpha.0 == AlphaMode::Mask && !checker_mode && alpha < tri.alpha.1 {
                continue;
            }
            // Lo que transmite se ve como transparente (sin doblar lo de
            // detrás), como en `Material::view_opacity`.
            if let Some(g) = tri.glass {
                alpha *= 1.0 - 0.8 * g.transmission;
            }
            // Lo transparente se mezcla sin tapar lo que quede detrás.
            if !transparent {
                canvas.depth[i] = z;
            }
            if let (Some(frame), Some(tex)) = (frame, texture) {
                if let Some(m) = tex.sample_normal(tuv) {
                    // Como en los motores: la tangente interpolada, perpendicular a
                    // la normal, y la de +v con su signo.
                    let t = frame[0].0 * p0 as f64 + frame[1].0 * p1 as f64 + frame[2].0 * p2 as f64;
                    let t = (t - n * n.dot(t)).normalize_or_zero();
                    if t != DVec3::ZERO {
                        let b = n.cross(t) * frame[0].1;
                        n = (t * m[0] as f64 + b * m[1] as f64 + n * m[2] as f64).normalize_or_zero();
                    }
                }
            }
            let light = 0.2 + 0.7 * n.dot(key).max(0.0) + 0.2 * n.dot(fill).max(0.0);
            let mut base = if checker_mode {
                checker(uv, tri.has_uv)
            } else {
                let mut c = match texture {
                    // La textura ya lleva el color del material.
                    Some(tex) => tex.sample(tuv),
                    None => tri.color,
                };
                if let Some(vc) = tri.vcolor {
                    for k in 0..3 {
                        c[k] *= vc[0][k] * p0 + vc[1][k] * p1 + vc[2][k] * p2;
                    }
                }
                c
            };
            // Lo transparente enseña su cara de dentro; en lo opaco, magenta.
            if !front && !transparent {
                for k in 0..3 {
                    base[k] = base[k] * 0.25 + BACKFACE[k] * 0.75;
                }
            }
            // Oclusión, rugosidad y metálico, y emisivo, de los mapas.
            let orm = texture.and_then(|t| t.sample_orm(tuv));
            let emissive = texture.and_then(|t| t.sample_emissive(tuv)).unwrap_or(tri.emissive);
            let occlusion = orm.map_or(1.0, |o| o[0]);
            let mut color = [0.0f32; 3];
            match env {
                // Con entorno: PBR en el mundo (normal y vista) y curva de tono.
                Some(env) if front || transparent => {
                    let world_n = (view_to_world * n).as_vec3();
                    let at = tri.p[0] * p0 as f64 + tri.p[1] * p1 as f64 + tri.p[2] * p2 as f64;
                    let v = eye_dir(at).as_vec3();
                    let (metallic, rough) = match orm {
                        _ if checker_mode => (0.0, 0.8),
                        Some(o) => (o[2], o[1].max(0.04)),
                        None => (tri.pbr[0], tri.pbr[1].max(0.04)),
                    };
                    let parts = env.shade_split(world_n, v, base, metallic, rough);
                    let shadow = match lights.shadow {
                        Some(map) if parts.sun != [0.0; 3] || parts.sun_specular > 0.0 => {
                            map.visibility(at, shadow_n, (x as u32, y as u32))
                        }
                        _ => 1.0,
                    };
                    // Lo transparente no tapa nada en la profundidad: no lleva oclusión.
                    let ao = match lights.ao {
                        Some(ao) if !transparent => ao[i],
                        _ => 1.0,
                    };
                    let lit = parts.combine(ao, shadow, occlusion);
                    color = tonemap([0, 1, 2].map(|k| lit[k] + emissive[k]));
                }
                _ => {
                    // La oclusión oscurece la parte de luz ambiente.
                    let light = light as f32 - 0.2 * (1.0 - occlusion);
                    for k in 0..3 {
                        color[k] = base[k] * light + emissive[k];
                    }
                }
            }
            // Lo transparente se guarda y se mezcla al final, píxel a píxel.
            if transparent {
                glass.push((i as u32, z, color, alpha));
            } else {
                canvas.pixels[i] = color;
            }
        }
    }
}

/// Un hueso visto a través de todo: rombo de la cabeza a la cola (ancho cerca
/// de la cabeza, que es donde gira) con borde oscuro y un punto en la cabeza.
fn draw_bone(canvas: &mut Canvas, cam: &Camera, head: DVec3, tail: DVec3, color: [f32; 3]) {
    let (Some(h), Some(t)) = (cam.project(head), cam.project(tail)) else {
        return;
    };
    let (h, t) = ([h[0] as f32, h[1] as f32], [t[0] as f32, t[1] as f32]);
    let d = [t[0] - h[0], t[1] - h[1]];
    let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
    let w = (len * 0.12).clamp(3.0, 14.0);
    let (ux, uy) = if len > 1e-3 { (d[0] / len, d[1] / len) } else { (1.0, 0.0) };
    let base = [h[0] + d[0] * 0.2, h[1] + d[1] * 0.2];
    let side = |s: f32| [base[0] - uy * w * s, base[1] + ux * w * s];
    let outline = [h, side(1.0), t, side(-1.0)];
    let dark = [0.02, 0.02, 0.03];
    for k in 0..4 {
        let (a, b) = (outline[k], outline[(k + 1) % 4]);
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            canvas.line([a[0] + dx * 1.5, a[1] + dy * 1.5], [b[0] + dx * 1.5, b[1] + dy * 1.5], dark, 0.6);
        }
    }
    for k in 0..4 {
        let (a, b) = (outline[k], outline[(k + 1) % 4]);
        for off in [-0.5f32, 0.5] {
            canvas.line([a[0] + off, a[1]], [b[0] + off, b[1]], color, 1.0);
            canvas.line([a[0], a[1] + off], [b[0], b[1] + off], color, 1.0);
        }
    }
    let r = (w * 0.45).max(2.0) as i32;
    canvas.fill_rect(h[0] as i32 - r - 1, h[1] as i32 - r - 1, 2 * r + 2, 2 * r + 2, dark, 0.7);
    canvas.fill_rect(h[0] as i32 - r, h[1] as i32 - r, 2 * r, 2 * r, color, 1.0);
}

/// Línea 3D con prueba de profundidad; grosor de 2 píxeles (1 tras reducir).
fn line3d(canvas: &mut Canvas, cam: &Camera, a: DVec3, b: DVec3, color: [f32; 3], alpha: f32) {
    let (Some(pa), Some(pb)) = (cam.project(a), cam.project(b)) else {
        return;
    };
    let len = ((pb[0] - pa[0]).powi(2) + (pb[1] - pa[1]).powi(2)).sqrt();
    let steps = (len.ceil() as i32).clamp(1, 20_000);
    let mut last = (i32::MIN, i32::MIN);
    for s in 0..=steps {
        let t = s as f64 / steps as f64;
        let x = (pa[0] + (pb[0] - pa[0]) * t).floor() as i32;
        let y = (pa[1] + (pb[1] - pa[1]) * t).floor() as i32;
        if (x, y) == last {
            continue;
        }
        last = (x, y);
        let z = (pa[2] + (pb[2] - pa[2]) * t) as f32;
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if let Some(i) = canvas.index(x + dx, y + dy) {
                let zb = canvas.depth[i];
                if z <= zb + zb.abs() * 2e-3 + 1e-6 {
                    canvas.blend(x + dx, y + dy, color, alpha);
                }
            }
        }
    }
}

fn background(canvas: &mut Canvas) {
    let top = srgb([0.36, 0.38, 0.42]);
    let bottom = srgb([0.22, 0.23, 0.26]);
    for y in 0..canvas.height {
        let t = y as f32 / canvas.height.max(1) as f32;
        let c = [0, 1, 2].map(|k| top[k] + (bottom[k] - top[k]) * t);
        for x in 0..canvas.width {
            canvas.pixels[(y * canvas.width + x) as usize] = c;
        }
    }
}

fn axis_color(axis: usize) -> [f32; 3] {
    srgb(match axis {
        0 => [0.85, 0.3, 0.3],
        1 => [0.4, 0.8, 0.35],
        _ => [0.35, 0.55, 0.95],
    })
}

/// La cámara de una vista sobre un lienzo de `width` × `height` píxeles.
pub(crate) struct ViewCamera {
    pub(crate) cam: Camera,
    /// La cámara en perspectiva (None en las ortográficas).
    pub(crate) perspective: Option<SavedCamera>,
    pub(crate) forward: DVec3,
    pub(crate) up: DVec3,
}

pub(crate) fn view_camera(
    view: View,
    doc: &Document,
    prep: &Prepared,
    (width, height): (u32, u32),
    ortho_half_extent: f64,
) -> ViewCamera {
    let perspective = perspective_camera(view, doc, prep.lo, prep.hi);
    let (forward, up) = match &perspective {
        Some(c) => (c.forward(), c.up()),
        None => view.basis(),
    };
    let cam = camera_for(perspective.as_ref(), forward, up, prep, (width, height), ortho_half_extent);
    ViewCamera { cam, perspective, forward, up }
}

fn camera_for(
    perspective: Option<&SavedCamera>,
    forward: DVec3,
    up: DVec3,
    prep: &Prepared,
    (width, height): (u32, u32),
    ortho_half_extent: f64,
) -> Camera {
    let center = (prep.lo + prep.hi) * 0.5;
    let radius = ((prep.hi - prep.lo).length() * 0.5).max(1e-3);
    let half = [width as f64 / 2.0, height as f64 / 2.0];
    if let Some(c) = perspective {
        let fov = c.fov.to_radians();
        let eye = DVec3::from_array(c.position);
        // Plano cercano: una fracción de la distancia a lo más cercano de la escena.
        let nearest = (eye.clamp(prep.lo, prep.hi) - eye).length().max(radius * 0.01);
        Camera {
            view: look_to(eye, forward, up),
            ortho: false,
            // El fov es el vertical.
            scale: half[1] / (fov / 2.0).tan(),
            center: DVec3::ZERO,
            half,
            near: nearest * 0.05,
        }
    } else {
        let eye = center - forward * radius * 3.0;
        let view_m = look_to(eye, forward, up);
        Camera {
            center: view_m.transform_point3(center),
            view: view_m,
            ortho: true,
            scale: half[0].min(half[1]) / ortho_half_extent,
            half,
            near: 0.0,
        }
    }
}

/// Traza la escena vista desde `camera` en una imagen cuyo lado mayor mide
/// `size` (la otra según su `aspect`; solo los objetos visibles). `progress` recibe la imagen tras cada pasada
/// con las muestras que lleva y devuelve si seguir. Devuelve la imagen y su resumen.
pub fn trace_camera(
    doc: &Document,
    scene: &EvaluatedScene,
    camera: &SavedCamera,
    size: u32,
    trace: &TraceOptions,
    progress: &mut dyn FnMut(&Canvas, u32) -> bool,
) -> (Canvas, String) {
    let size = size.clamp(16, 4096);
    let opts = PreviewOptions { wireframe: false, ..PreviewOptions::default() };
    let mut prep = prepare(doc, scene, &opts);
    if prep.tris.is_empty() {
        (prep.lo, prep.hi) = (DVec3::ZERO, DVec3::ZERO);
    }
    let traced = TraceScene::new(doc, &prep, false);
    let dims = camera.image_size(size);
    let cam = camera_for(Some(camera), camera.forward(), camera.up(), &prep, dims, 1.0);
    let result = crate::trace::render(&traced, &prep, &cam, true, dims, trace, Some(progress));
    let summary = result.summary(trace);
    (result.canvas, summary)
}

/// Una vista trazada (path tracing) con su título y leyenda.
#[allow(clippy::too_many_arguments)]
fn render_traced(
    view: View,
    doc: &Document,
    prep: &Prepared,
    scene: &TraceScene,
    cam: &Camera,
    perspective: Option<&SavedCamera>,
    settings: &TraceOptions,
    labels: bool,
    title: &str,
) -> (Canvas, String) {
    // El lienzo trazado no se reduce: mismo encuadre a la mitad de resolución.
    let dims = (cam.half[0] as u32, cam.half[1] as u32);
    let cam = Camera { scale: cam.scale / 2.0, half: cam.half.map(|h| h / 2.0), center: cam.center, ..*cam };
    let traced = crate::trace::render(scene, prep, &cam, perspective.is_some(), dims, settings, None);
    let summary = traced.summary(settings);
    let mut out = traced.canvas;
    if labels {
        draw_label(&mut out, &format!("{title}  {summary}"), 8.0, 6.0, 13.0);
    }
    let legend = match perspective {
        Some(c) if !matches!(view, View::Perspective) => format!(
            "desde [{:.2}, {:.2}, {:.2}] hacia [{:.2}, {:.2}, {:.2}], fov {}°; {summary}",
            c.position[0], c.position[1], c.position[2], c.target[0], c.target[1], c.target[2], c.fov
        ),
        _ => summary,
    };
    (out, format!("{}: {legend}", view.title(doc)))
}

/// Dibuja una vista y devuelve su texto de leyenda.
fn render_view(
    view: View,
    doc: &Document,
    prep: &Prepared,
    opts: &PreviewOptions,
    ortho_half_extent: f64,
    traced: Option<&TraceScene>,
    shadow: Option<&ShadowMap>,
) -> (Canvas, String) {
    if view == View::Uv {
        return render_uv(prep, opts);
    }
    if view == View::Bake {
        return render_bake(prep, opts);
    }
    // Las cámaras guardadas con aspect dan imágenes no cuadradas.
    let (w, h) = perspective_camera(view, doc, prep.lo, prep.hi).map_or((opts.size, opts.size), |c| c.image_size(opts.size));
    let (ws, hs) = (w * 2, h * 2);
    let mut canvas = Canvas::new(ws, hs, [0.0; 3]);
    background(&mut canvas);
    let (fixed_title, axes) = view.label();
    let mut title = match view {
        View::Camera(_) | View::Turn { .. } => view.title(doc).to_uppercase(),
        _ => fixed_title.to_string(),
    };
    if let Some((_, t)) = &opts.pose {
        title.push_str(&format!(" t={}s", fmt_time(*t)));
    }
    if prep.tris.is_empty() {
        let mut out = canvas.downsample2();
        if opts.labels {
            draw_label(&mut out, &format!("{title}: nada que mostrar"), 8.0, 6.0, 13.0);
        }
        return (out, format!("{}: vacía", view.title(doc)));
    }
    let center = (prep.lo + prep.hi) * 0.5;
    let ViewCamera { cam, perspective, forward, up } = view_camera(view, doc, prep, (ws, hs), ortho_half_extent);
    let half = cam.half;
    if let (Some(settings), Some(scene)) = (&opts.trace, traced) {
        return render_traced(view, doc, prep, scene, &cam, perspective.as_ref(), settings, opts.labels, &title);
    }

    // El cielo del entorno de fondo, en las vistas en perspectiva.
    if let (Some(env), Some(c)) = (prep.light.as_ref().filter(|l| l.background), &perspective) {
        let to_world = DMat3::from_mat4(cam.view).transpose();
        let f = half[1] / (c.fov.to_radians() / 2.0).tan();
        for y in 0..hs {
            for x in 0..ws {
                let d = DVec3::new(x as f64 + 0.5 - half[0], half[1] - (y as f64 + 0.5), -f).normalize();
                let sky = env.sky((to_world * d).as_vec3());
                canvas.pixels[(y * ws + x) as usize] = tonemap(sky);
            }
        }
    }

    // Rejilla de fondo en las vistas ortográficas.
    let mut legend = String::new();
    if perspective.is_none() {
        let step = nice_step(ortho_half_extent * 2.0);
        legend = format!("rejilla {}", fmt_m(step));
        if opts.grid {
            // Ejes de mundo que se ven como derecha y arriba en pantalla.
            let right = forward.cross(up);
            let axes_idx = [right, up].map(|v| {
                (0..3)
                    .max_by(|&i, &j| v[i].abs().total_cmp(&v[j].abs()))
                    .unwrap()
            });
            let world_center = center;
            for (dir_i, &axis) in axes_idx.iter().enumerate() {
                let c = world_center[axis];
                let k0 = ((c - ortho_half_extent) / step).floor() as i64;
                let k1 = ((c + ortho_half_extent) / step).ceil() as i64;
                for k in k0..=k1 {
                    let value = k as f64 * step;
                    let mut p = world_center;
                    p[axis] = value;
                    let s = cam.project(p).unwrap();
                    let is_zero = k == 0;
                    let other = axes_idx[1 - dir_i];
                    let color = if is_zero {
                        axis_color(other)
                    } else {
                        srgb([0.45, 0.47, 0.52])
                    };
                    let alpha = if is_zero { 0.9 } else { 0.35 };
                    if dir_i == 0 {
                        // Línea vertical: valor fijo en el eje de la derecha.
                        canvas.line([s[0] as f32, 0.0], [s[0] as f32, hs as f32], color, alpha);
                        canvas.line([s[0] as f32 + 1.0, 0.0], [s[0] as f32 + 1.0, hs as f32], color, alpha);
                    } else {
                        canvas.line([0.0, s[1] as f32], [ws as f32, s[1] as f32], color, alpha);
                        canvas.line([0.0, s[1] as f32 + 1.0], [ws as f32, s[1] as f32 + 1.0], color, alpha);
                    }
                }
            }
        }
    }

    let eye_pos = cam.view.inverse().transform_point3(DVec3::ZERO);
    let eye_fn = |p: DVec3| -> DVec3 {
        if cam.ortho {
            -forward
        } else {
            (eye_pos - p).normalize_or_zero()
        }
    };
    let transparent = |t: &Tri| t.blends() && !opts.checker;
    // Con entorno, oclusión ambiente a partir de la profundidad de lo opaco
    // y del suelo que recoge sombras.
    let ground_y = prep.lo.y.min(0.0);
    let mut visible = None;
    let ao = prep.light.as_ref().map(|_| {
        for tri in prep.tris.iter().filter(|t| !transparent(t)) {
            rasterize_depth(&mut canvas, &cam, tri, &prep.textures);
        }
        visible = Some(canvas.depth.clone());
        for y in 0..hs {
            for x in 0..ws {
                let i = (y * ws + x) as usize;
                if canvas.depth[i].is_infinite() {
                    if let Some((_, depth)) = ground_hit(&cam, ground_y, x as f64 + 0.5, y as f64 + 0.5) {
                        canvas.depth[i] = cam.depth_key(depth);
                    }
                }
            }
        }
        let ao = ssao(&canvas.depth, ws, hs, &cam, (prep.hi - prep.lo).length().max(1e-3) * 0.05);
        canvas.depth.fill(f32::INFINITY);
        ao
    });
    let lights = Lights { env: prep.light.as_ref(), shadow, ao: ao.as_deref(), visible: visible.as_deref() };
    // Primero lo opaco; después lo transparente, cuyos fragmentos se
    // ordenan en cada píxel de atrás adelante (exacto aunque se crucen).
    let mut glass: Vec<Fragment> = Vec::new();
    for tri in prep.tris.iter().filter(|t| !transparent(t)) {
        rasterize(&mut canvas, &mut glass, &cam, tri, eye_fn, opts.checker, &prep.textures, lights);
    }
    if let (Some(env), Some(ao)) = (&prep.light, &ao) {
        catch_shadows(&mut canvas, &cam, env, shadow, ao, ground_y);
    }
    for tri in prep.tris.iter().filter(|t| transparent(t)) {
        rasterize(&mut canvas, &mut glass, &cam, tri, eye_fn, opts.checker, &prep.textures, lights);
    }
    // La clave z crece hacia el fondo: dentro de cada píxel, de mayor a menor.
    glass.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    for &(i, z, color, alpha) in &glass {
        let i = i as usize;
        // Lo opaco dibujado después (nada) o delante ya lo descartó la prueba de profundidad.
        if z < canvas.depth[i] {
            let dst = canvas.pixels[i];
            canvas.pixels[i] = [0, 1, 2].map(|k| dst[k] + (color[k] - dst[k]) * alpha);
        }
    }

    // Suelo en perspectiva (y = 0), oculto por el modelo.
    if perspective.is_some() && opts.grid {
        let extent = (prep.hi - prep.lo).max_element().max(1e-3) * 0.75;
        let step = nice_step(extent * 2.0);
        legend = format!("suelo y=0, rejilla {}", fmt_m(step));
        let n = (extent / step).ceil() as i64;
        let (cx, cz) = ((center.x / step).round() * step, (center.z / step).round() * step);
        let span = n as f64 * step;
        for k in -n..=n {
            let v = k as f64 * step;
            let (x, z) = (cx + v, cz + v);
            let cx_line = (x.abs() < step * 1e-6).then(|| axis_color(2));
            let cz_line = (z.abs() < step * 1e-6).then(|| axis_color(0));
            line3d(
                &mut canvas,
                &cam,
                DVec3::new(x, 0.0, cz - span),
                DVec3::new(x, 0.0, cz + span),
                cx_line.unwrap_or(srgb([0.55, 0.57, 0.62])),
                if cx_line.is_some() { 0.85 } else { 0.3 },
            );
            line3d(
                &mut canvas,
                &cam,
                DVec3::new(cx - span, 0.0, z),
                DVec3::new(cx + span, 0.0, z),
                cz_line.unwrap_or(srgb([0.55, 0.57, 0.62])),
                if cz_line.is_some() { 0.85 } else { 0.3 },
            );
        }
    }

    if opts.wireframe {
        for e in &prep.edges {
            line3d(&mut canvas, &cam, e[0], e[1], WIRE, 0.55);
        }
    }
    for b in &prep.bones {
        draw_bone(&mut canvas, &cam, b.head, b.tail, if b.deform { BONE } else { BONE_CONTROL });
    }

    let mut out = canvas.downsample2();
    let axes = if perspective.is_some() { "" } else { axes };
    let text = if axes.is_empty() {
        format!("{title}  {legend}")
    } else {
        format!("{title}  {axes}  {legend}")
    };
    if opts.labels {
        draw_label(&mut out, &text, 8.0, 6.0, 13.0);
    }
    let legend = match &perspective {
        Some(c) if !matches!(view, View::Perspective) => format!(
            "desde [{:.2}, {:.2}, {:.2}] hacia [{:.2}, {:.2}, {:.2}], fov {}°; {legend}",
            c.position[0], c.position[1], c.position[2], c.target[0], c.target[1], c.target[2], c.fov
        ),
        _ => legend,
    };
    (out, format!("{}{}: {legend}", view.title(doc), time_suffix(opts)))
}

/// El suelo que recoge sombras: oscurece el fondo donde el rayo de cada
/// píxel vacío llega al suelo según la luz que le quitan los objetos (la
/// sombra de la luz dominante y la oclusión del cielo), como en el trazado.
fn catch_shadows(
    canvas: &mut Canvas,
    cam: &Camera,
    env: &modeleasy_geom::environment::SceneLight,
    shadow: Option<&ShadowMap>,
    ao: &[f32],
    ground_y: f64,
) {
    let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let sky = luma(env.diffuse_sky(glam::Vec3::Y));
    let sun = env.sun().map_or(0.0, |s| luma(s.color) * s.dir.y.max(0.0));
    if sky + sun <= 1e-6 {
        return;
    }
    let width = canvas.width as usize;
    let depth = &canvas.depth;
    crate::trace::par_rows(&mut canvas.pixels, width, |y, row| {
        for (x, pixel) in row.iter_mut().enumerate() {
            let i = y * width + x;
            if depth[i].is_finite() {
                continue;
            }
            let Some((p, _)) = ground_hit(cam, ground_y, x as f64 + 0.5, y as f64 + 0.5) else { continue };
            let lit = match shadow {
                Some(map) if sun > 0.0 => map.visibility(p, DVec3::Y, (x as u32, y as u32)),
                _ => 1.0,
            };
            let ratio = (sky * ao[i] + sun * lit) / (sky + sun);
            *pixel = pixel.map(|c| c * ratio);
        }
    });
}

/// Segundos con hasta 3 decimales, sin ceros de más.
fn fmt_time(t: f64) -> String {
    let s = format!("{t:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// « t=0.25s» si la vista es de una pose.
fn time_suffix(opts: &PreviewOptions) -> String {
    opts.pose.as_ref().map_or(String::new(), |(_, t)| format!(" t={}s", fmt_time(*t)))
}

/// Colores de las capas de la vista uv (uno por objeto).
const LAYER_COLORS: [[f32; 3]; 6] = [
    [0.35, 0.65, 0.95],
    [0.45, 0.85, 0.45],
    [0.95, 0.75, 0.3],
    [0.75, 0.5, 0.95],
    [0.3, 0.85, 0.8],
    [0.95, 0.55, 0.7],
];

/// El mapa UV: el cuadrado [0, 1] (v hacia arriba) con las caras de cada
/// objeto; en rojo lo que se solapa dentro de un mismo objeto.
fn render_uv(prep: &Prepared, opts: &PreviewOptions) -> (Canvas, String) {
    let ss = opts.size * 2;
    let mut canvas = Canvas::new(ss, ss, srgb([0.16, 0.17, 0.19]));
    if prep.uv_layers.is_empty() {
        let mut out = canvas.downsample2();
        draw_label(&mut out, "UV: ningún objeto tiene UV (usa la op uv)", 8.0, 6.0, 13.0);
        return (out, "uv: ningún objeto tiene UV".into());
    }
    // Encuadre: [0, 1] y lo que se salga.
    let (mut lo, mut hi) = ([0.0f32; 2], [1.0f32; 2]);
    for layer in &prep.uv_layers {
        for t in &layer.tris {
            for p in t {
                for k in 0..2 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]) * 1.08;
    let mid = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
    let scale = ss as f32 / span;
    let to_px = |p: [f32; 2]| -> [f32; 2] {
        [
            ss as f32 * 0.5 + (p[0] - mid[0]) * scale,
            ss as f32 * 0.5 - (p[1] - mid[1]) * scale,
        ]
    };
    // El cuadrado de la textura, más claro y con rejilla de 1/8.
    let (q0, q1) = (to_px([0.0, 1.0]), to_px([1.0, 0.0]));
    canvas.fill_rect(q0[0] as i32, q0[1] as i32, (q1[0] - q0[0]) as i32, (q1[1] - q0[1]) as i32, srgb([0.3, 0.31, 0.34]), 1.0);
    for k in 0..=8 {
        let t = k as f32 / 8.0;
        let alpha = if k == 0 || k == 8 { 0.9 } else { 0.25 };
        let c = srgb([0.6, 0.62, 0.68]);
        canvas.line(to_px([t, 0.0]), to_px([t, 1.0]), c, alpha);
        canvas.line(to_px([0.0, t]), to_px([1.0, t]), c, alpha);
    }
    let n = (ss * ss) as usize;
    let mut overlap_px = 0usize;
    let mut covered_px = 0usize;
    for (li, layer) in prep.uv_layers.iter().enumerate() {
        let color = srgb(LAYER_COLORS[li % LAYER_COLORS.len()]);
        let mut cover = vec![0u8; n];
        for t in &layer.tris {
            let [a, b, c] = t.map(to_px);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if area.abs() < 1e-9 {
                continue;
            }
            let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.0) as i32;
            let x1 = a[0].max(b[0]).max(c[0]).ceil().min(ss as f32 - 1.0) as i32;
            let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.0) as i32;
            let y1 = a[1].max(b[1]).max(c[1]).ceil().min(ss as f32 - 1.0) as i32;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                    let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                    if w0 > 0.0 && w1 > 0.0 && w0 + w1 < 1.0 {
                        let i = (y as u32 * ss + x as u32) as usize;
                        cover[i] = cover[i].saturating_add(1);
                    }
                }
            }
        }
        for (i, c) in cover.iter().enumerate() {
            if *c == 0 {
                continue;
            }
            covered_px += 1;
            let fill = if *c > 1 {
                overlap_px += 1;
                srgb([0.95, 0.15, 0.1])
            } else {
                color
            };
            let p = &mut canvas.pixels[i];
            for k in 0..3 {
                p[k] += (fill[k] - p[k]) * if *c > 1 { 0.9 } else { 0.45 };
            }
        }
        for e in &layer.edges {
            canvas.line(to_px(e[0]), to_px(e[1]), color, 0.95);
        }
    }
    let mut out = canvas.downsample2();
    let names: Vec<&str> = prep.uv_layers.iter().map(|l| l.name.as_str()).collect();
    let mut legend = format!("mapa UV de {}", names.join(", "));
    if overlap_px > 0 {
        legend += &format!(
            "; rojo = solapes ({:.0}% de lo ocupado)",
            overlap_px as f64 * 100.0 / covered_px.max(1) as f64
        );
    }
    draw_label(&mut out, &format!("UV  u→ v↑  {legend}"), 8.0, 6.0, 13.0);
    (out, format!("uv: {legend}"))
}

/// Los mapas horneados: una fila por objeto y una columna por mapa, con los
/// píxeles sin superficie de `from` en rojo.
fn render_bake(prep: &Prepared, opts: &PreviewOptions) -> (Canvas, String) {
    let size = opts.size;
    let mut canvas = Canvas::new(size, size, srgb([0.16, 0.17, 0.19]));
    if prep.bakes.is_empty() {
        draw_label(&mut canvas, "BAKE: ningún objeto tiene bake", 8.0, 6.0, 13.0);
        return (canvas, "bake: ningún objeto tiene bake".into());
    }
    let rows = prep.bakes.len() as u32;
    let cols = prep.bakes.iter().map(|(_, m)| m.maps().len()).max().unwrap_or(1).max(1) as u32;
    let top = 26;
    let cell = ((size - 8) / cols).min((size - top - 4) / rows).max(8);
    let mut legend = Vec::new();
    let miss = srgb([0.95, 0.12, 0.1]);
    let empty = srgb([0.1, 0.1, 0.11]);
    for (r, (name, maps)) in prep.bakes.iter().enumerate() {
        let n = maps.size as usize;
        for (c, map) in maps.maps().into_iter().enumerate() {
            let (x0, y0) = (4 + c as u32 * cell, top + r as u32 * cell);
            let inner = cell - 4;
            for y in 0..inner {
                for x in 0..inner {
                    let i = (y as usize * n / inner as usize) * n + x as usize * n / inner as usize;
                    let color = match maps.state[i] {
                        modeleasy_geom::bake::EMPTY => empty,
                        modeleasy_geom::bake::MISS => miss,
                        _ => match map {
                            modeleasy_core::BakeMap::Normal => {
                                let v = maps.normal.as_ref().unwrap()[i];
                                srgb(v.map(|x| (x * 0.5 + 0.5).clamp(0.0, 1.0)))
                            }
                            modeleasy_core::BakeMap::Ao => [maps.ao.as_ref().unwrap()[i]; 3],
                            modeleasy_core::BakeMap::Color => maps.color.as_ref().unwrap()[i],
                        },
                    };
                    canvas.pixels[((y0 + y) * size + x0 + x) as usize] = color;
                }
            }
            draw_label(&mut canvas, &format!("{name}: {}", map.name()), x0 as f32 + 4.0, y0 as f32 + 4.0, 12.0);
        }
        legend.push(format!("{name}: {}", maps.summary()));
    }
    draw_label(&mut canvas, "BAKE  u→ v↑  rojo = sin superficie de from", 8.0, 6.0, 13.0);
    (canvas, format!("bake: {}", legend.join("; ")))
}

/// Dibuja las vistas pedidas en una cuadrícula. Devuelve la imagen y una línea
/// de leyenda por vista.
pub fn render_preview(
    doc: &Document,
    scene: &EvaluatedScene,
    opts: &PreviewOptions,
) -> (Canvas, Vec<String>) {
    let opts = PreviewOptions { size: opts.size.min(1024), ..opts.clone() };
    render_sheet(doc, render_each(doc, scene, &opts))
}

/// Junta imágenes en una cuadrícula (celdas del tamaño de la mayor, cada
/// imagen centrada en la suya), con sus leyendas.
pub fn render_sheet(doc: &Document, images: Vec<(Canvas, String)>) -> (Canvas, Vec<String>) {
    let cw = images.iter().map(|(img, _)| img.width).max().unwrap_or(64);
    let ch = images.iter().map(|(img, _)| img.height).max().unwrap_or(64);
    let n = images.len().max(1) as u32;
    // Columnas para que la hoja quede lo más cuadrada posible.
    let cols = (1..=n)
        .min_by_key(|&c| {
            let (w, h) = (c * cw, n.div_ceil(c) * ch);
            (w.max(h) as u64 * 1000 / w.min(h).max(1) as u64, std::cmp::Reverse(c))
        })
        .unwrap_or(1);
    let rows = n.div_ceil(cols);
    let gap = 2;
    let mut sheet = Canvas::new(
        cols * cw + (cols - 1) * gap,
        rows * ch + (rows - 1) * gap,
        srgb([0.08, 0.08, 0.09]),
    );
    let mut legends = Vec::new();
    for (i, (img, legend)) in images.into_iter().enumerate() {
        let (c, r) = (i as u32 % cols, i as u32 / cols);
        sheet.paste(&img, c * (cw + gap) + (cw - img.width) / 2, r * (ch + gap) + (ch - img.height) / 2);
        legends.push(legend);
    }
    if let Err(e) = modeleasy_geom::environment::scene_light(doc) {
        legends.push(format!("! {e} (se usa la luz de siempre)"));
    }
    (sheet, legends)
}

/// Fotogramas de una animación: cada vista pedida en cada tiempo (segundos de
/// reproducción), todos con el mismo encuadre para que se puedan comparar.
pub fn render_frames(
    doc: &Document,
    scene: &EvaluatedScene,
    opts: &PreviewOptions,
    animation: &str,
    times: &[f64],
) -> Vec<(Canvas, String)> {
    let anim = doc.animation(animation);
    let mut bounds: Option<(DVec3, DVec3)> = None;
    for &t in times {
        let posed = modeleasy_geom::anim::pose_scene(doc, scene, anim, t);
        for o in &posed.objects {
            let wanted = match &opts.objects {
                Some(list) => list.contains(&o.name),
                None => o.visible,
            };
            if !wanted {
                continue;
            }
            for f in &o.mesh.faces {
                for v in f.all_verts() {
                    let p = o.world.transform_point3(o.mesh.positions[v as usize]);
                    bounds = Some(bounds.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))));
                }
            }
        }
    }
    times
        .iter()
        .flat_map(|&t| {
            let o = PreviewOptions { pose: Some((animation.to_string(), t)), bounds, ..opts.clone() };
            render_each(doc, scene, &o)
        })
        .collect()
}

/// Cada vista pedida por separado (para los fotogramas de una vuelta), con su leyenda.
pub fn render_each(doc: &Document, scene: &EvaluatedScene, opts: &PreviewOptions) -> Vec<(Canvas, String)> {
    let size = opts.size.clamp(64, 2048);
    let opts = PreviewOptions {
        size,
        ..opts.clone()
    };
    let views = if opts.views.is_empty() {
        PreviewOptions::default().views
    } else {
        opts.views.clone()
    };
    let posed;
    let scene = match &opts.pose {
        Some((name, time)) => {
            posed = modeleasy_geom::anim::pose_scene(doc, scene, doc.animation(name), *time);
            &posed
        }
        None => scene,
    };
    let prep = prepare(doc, scene, &opts);

    // Todas las vistas ortográficas a la misma escala, como en un plano técnico.
    let mut ortho_half = 1e-3f64;
    if !prep.tris.is_empty() {
        let center = (prep.lo + prep.hi) * 0.5;
        for v in &views {
            if !v.is_ortho() {
                continue;
            }
            let (forward, up) = v.basis();
            let right = forward.cross(up);
            for corner in 0..8 {
                let p = DVec3::new(
                    if corner & 1 == 0 { prep.lo.x } else { prep.hi.x },
                    if corner & 2 == 0 { prep.lo.y } else { prep.hi.y },
                    if corner & 4 == 0 { prep.lo.z } else { prep.hi.z },
                ) - center;
                ortho_half = ortho_half.max(p.dot(right).abs()).max(p.dot(up).abs());
            }
        }
        ortho_half *= 1.12;
    }

    let traced = opts.trace.as_ref().map(|_| TraceScene::new(doc, &prep, opts.checker));
    // La sombra de la luz dominante del entorno, la misma en todas las vistas.
    let shadow = match (&prep.light, &opts.trace) {
        (Some(env), None) => env
            .sun()
            .and_then(|s| ShadowMap::build(&prep.tris, &prep.textures, s.dir.as_dvec3(), s.radius as f64)),
        _ => None,
    };
    views
        .iter()
        .map(|v| render_view(*v, doc, &prep, &opts, ortho_half, traced.as_ref(), shadow.as_ref()))
        .collect()
}
