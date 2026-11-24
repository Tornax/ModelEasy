//! La escena evaluada convertida en triángulos y aristas en coordenadas del
//! mundo, lista para subir a la GPU y para elegir objetos con el ratón.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{DMat3, DMat4, Vec3};
use modeleasy_core::{Color, Document, Op};
use modeleasy_geom::bevel::bevel_edges;
use modeleasy_geom::subdivide::crease_edges;
use modeleasy_geom::eval::{evaluate_in, mask_for};
use modeleasy_geom::mesh::edge_key;
use modeleasy_geom::trimesh::build_trimesh;
use modeleasy_geom::Mesh;
use modeleasy_geom::{EvaluatedScene, TriMesh};

use crate::viewport::LineVertex;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Color base en espacio lineal y opacidad.
    pub color: [f32; 4],
    pub emissive: [f32; 3],
    /// Metálico y rugosidad.
    pub pbr: [f32; 2],
    /// UV y 1 si la cara tiene UV propias (0: proyección de caja de 1 m).
    pub uv: [f32; 3],
    /// Capa de su textura en `SceneGeometry::textures` (-1: sin textura).
    pub layer: f32,
    /// Dirección de +u en el mundo y signo de la de +v (para el relieve).
    pub tangent: [f32; 4],
    /// UV con las que se leen las texturas (con el `uv_transform` del material).
    pub tex_uv: [f32; 2],
    /// Uso del alfa (0 opaco, 1 mezcla, 2 recorte) y umbral del recorte.
    pub alpha: [f32; 2],
}

impl Vertex {
    /// Va en la pasada de lo transparente.
    pub fn blends(&self) -> bool {
        self.alpha[0] == 1.0
    }
}

/// Lado de las texturas del visor (todas iguales: van en un array de capas).
pub const TEXTURE_SIZE: u32 = 512;

/// Textura de un material, horneada para el visor.
#[derive(Clone, Debug)]
pub struct TextureLayer {
    /// Identifica el contenido (material, color y textura) para no subirla otra vez.
    pub key: String,
    /// RGBA8 sRGB con el alfa y RGBA8 de normales (planas si no tiene relieve).
    pub color: Vec<u8>,
    pub normal: Vec<u8>,
    /// RGBA8 de oclusión, rugosidad y metálico (alfa 0: sin mapa).
    pub orm: Vec<u8>,
    /// RGBA8 sRGB del emisivo dividido por `emissive_scale` (alfa 0: sin mapa).
    pub emissive: Vec<u8>,
    pub emissive_scale: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shade {
    color: [f32; 4],
    emissive: [f32; 3],
    pbr: [f32; 2],
    /// Capa de su textura, o -1.
    layer: f32,
    alpha: [f32; 2],
    uv: Option<modeleasy_core::UvTransform>,
}

impl Shade {
    const DEFAULT: Shade = Shade {
        color: [0.52, 0.52, 0.52, 1.0],
        emissive: [0.0; 3],
        pbr: [0.0, 0.6],
        layer: -1.0,
        alpha: [0.0, 0.5],
        uv: None,
    };
}

/// Uso del alfa de un material para el shader.
fn alpha_of(m: &modeleasy_core::Material) -> [f32; 2] {
    use modeleasy_core::AlphaMode;
    // Lo que transmite luz se mezcla como lo transparente (el visor no refracta).
    let mode = match m.view_alpha() {
        AlphaMode::Opaque => 0.0,
        AlphaMode::Blend => 1.0,
        AlphaMode::Mask => 2.0,
    };
    [mode, m.alpha_cutoff]
}

/// Opacidad que se usa (lo opaco no la usa; la transmisión deja ver detrás).
fn opacity_of(m: &modeleasy_core::Material) -> f32 {
    m.view_opacity()
}

/// Horneado de un objeto: su malla original y los mapas.
type Baked<'a> = Option<(usize, &'a Arc<modeleasy_geom::bake::BakedMaps>)>;

fn resolve(doc: &Document, name: Option<&str>, layers: &mut Layers, baked: Baked) -> Shade {
    if let Some((src, maps)) = baked {
        // Una capa con el material y los mapas horneados (que ya llevan el color).
        let m = name.and_then(|n| doc.material(n));
        let layer = layers.baked_layer(doc, m, src, maps);
        return Shade {
            color: [1.0, 1.0, 1.0, m.map_or(1.0, opacity_of)],
            emissive: layers.emissive(layer, m.and_then(|m| m.emissive).map(Color::linear).unwrap_or([0.0; 3])),
            pbr: m.map_or([0.0, 0.6], |m| [m.metallic, m.roughness]),
            layer: layer as f32,
            alpha: m.map_or(Shade::DEFAULT.alpha, alpha_of),
            // Los mapas horneados están en las UV del objeto.
            uv: None,
        };
    }
    match name.and_then(|n| doc.material(n)) {
        Some(m) => {
            let layer = layers.layer_of(doc, m);
            let emissive = m.emissive.map(Color::linear).unwrap_or([0.0; 3]);
            Shade {
                color: {
                    // La textura ya lleva el color del material.
                    let [r, g, b] = if layer.is_some() { [1.0; 3] } else { m.color.linear() };
                    [r, g, b, opacity_of(m)]
                },
                emissive: layer.map_or(emissive, |l| layers.emissive(l, emissive)),
                pbr: [m.metallic, m.roughness],
                layer: layer.map_or(-1.0, |l| l as f32),
                alpha: alpha_of(m),
                uv: m.uv_transform,
            }
        }
        None => Shade::DEFAULT,
    }
}

/// Texturas que usa la escena, horneadas una vez por contenido.
struct Layers<'a> {
    cache: &'a mut HashMap<String, Arc<TextureLayer>>,
    used: Vec<Arc<TextureLayer>>,
}

/// Capa del visor con los canales de una textura horneada: color sRGB (con
/// el alfa si el material lo usa), normales (planas si no tiene), ORM y
/// emisivo (alfa 0 si no tiene).
fn layer_from(key: String, img: &modeleasy_geom::texture::TextureImage, use_alpha: bool) -> TextureLayer {
    let px = (img.size * img.size) as usize;
    let rgba = |rgb: Vec<u8>, a: u8| -> Vec<u8> { rgb.chunks(3).flat_map(|c| [c[0], c[1], c[2], a]).collect() };
    let color = match img.color_rgba8().filter(|_| use_alpha) {
        Some(c) => c,
        None => rgba(img.color_rgb8(), 255),
    };
    let normal = img.normal_rgb8().unwrap_or_else(|| [128u8, 128, 255].repeat(px));
    let orm = match img.orm_rgb8() {
        Some(o) => rgba(o, 255),
        None => [255, 255, 255, 0].repeat(px),
    };
    let (emissive, emissive_scale) = match img.emissive_rgb8() {
        Some((e, scale)) => (rgba(e, 255), Some(scale)),
        None => ([0, 0, 0, 0].repeat(px), None),
    };
    TextureLayer { key, color, normal: rgba(normal, 255), orm, emissive, emissive_scale }
}

impl Layers<'_> {
    /// Capa de un material de un objeto horneado (el material por sus mapas).
    fn baked_layer(
        &mut self,
        doc: &Document,
        m: Option<&modeleasy_core::Material>,
        src: usize,
        maps: &Arc<modeleasy_geom::bake::BakedMaps>,
    ) -> usize {
        let images = m.and_then(|m| modeleasy_geom::texture::MaterialSource::of(doc, m).ok()).map(|s| s.id());
        let key = format!(
            "bake|{src}|{:p}|{}|{images:?}",
            Arc::as_ptr(maps),
            m.map_or(String::new(), |m| serde_json::to_string(m).unwrap_or_default())
        );
        if let Some(i) = self.used.iter().position(|l| l.key == key) {
            return i;
        }
        let layer = self
            .cache
            .entry(key.clone())
            .or_insert_with(|| {
                let base = m.filter(|m| m.has_images()).and_then(|m| {
                    let src = modeleasy_geom::texture::MaterialSource::of(doc, m).ok()?;
                    Some(modeleasy_geom::texture::bake_material(m, &src, TEXTURE_SIZE))
                });
                let color = m.map_or(Color::GRAY, |m| m.color).linear();
                let uvt = m.and_then(|m| m.uv_transform).unwrap_or_default();
                let img = maps.composite(base.as_ref(), color, |uv| uvt.apply(uv), TEXTURE_SIZE);
                let use_alpha = m.is_some_and(|m| m.alpha() != modeleasy_core::AlphaMode::Opaque);
                Arc::new(layer_from(key, &img, use_alpha))
            })
            .clone();
        self.used.push(layer);
        self.used.len() - 1
    }

    /// Capa de la textura del material, horneándola si hace falta.
    fn layer_of(&mut self, doc: &Document, m: &modeleasy_core::Material) -> Option<usize> {
        if !m.has_images() {
            return None;
        }
        // Una imagen que no carga se ve lisa (validate ya avisa si falta).
        let src = modeleasy_geom::texture::MaterialSource::of(doc, m).ok()?;
        // La clave lleva las imágenes: si cambian en disco, es otra. El nombre
        // no cuenta: dos materiales iguales comparten capa.
        let mut look = m.clone();
        look.name.clear();
        let key = format!("{}|{:?}", serde_json::to_string(&look).unwrap_or_default(), src.id());
        if let Some(i) = self.used.iter().position(|l| l.key == key) {
            return Some(i);
        }
        let layer = self
            .cache
            .entry(key.clone())
            .or_insert_with(|| {
                let img = modeleasy_geom::texture::bake_material(m, &src, TEXTURE_SIZE);
                Arc::new(layer_from(key, &img, m.alpha() != modeleasy_core::AlphaMode::Opaque))
            })
            .clone();
        self.used.push(layer);
        Some(self.used.len() - 1)
    }

    /// El emisivo de los vértices con la capa `layer`: con mapa emisivo, la
    /// escala por la que se multiplica la textura.
    fn emissive(&self, layer: usize, plain: [f32; 3]) -> [f32; 3] {
        self.used[layer].emissive_scale.map_or(plain, |s| [s; 3])
    }
}

/// Lo que ocupa un objeto dentro de los búferes.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectSpan {
    pub name: String,
    /// Rango en `SceneGeometry::indices` (de tres en tres).
    pub indices: Range<u32>,
    /// Rango en `SceneGeometry::edges`.
    pub edges: Range<u32>,
    pub lo: Vec3,
    pub hi: Vec3,
}

/// Triangulaciones ya hechas, por malla y ángulo de suavizado: mover un objeto
/// no vuelve a triangular nada.
#[derive(Default)]
pub struct TriCache {
    /// (puntero de la malla, ángulo) → la malla (para que siga viva) y su triangulación.
    entries: HashMap<TriKey, (Arc<Mesh>, Arc<TriMesh>)>,
    /// Tangentes MikkTSpace de cada triangulación (solo de las que se piden).
    tangents: HashMap<TriKey, Arc<Vec<[f32; 4]>>>,
    /// Texturas horneadas por contenido.
    textures: HashMap<String, Arc<TextureLayer>>,
    /// Pesos de cada LOD de una malla con huesos (por el puntero del LOD,
    /// que guarda vivas las dos mallas).
    lod_skins: HashMap<usize, LodSkin>,
}

/// Malla en reposo, su LOD y los pesos del LOD.
type LodSkin = (Arc<Mesh>, Arc<Mesh>, Arc<modeleasy_geom::skin::Skin>);

type TriKey = (usize, Option<u64>);

impl TriCache {
    fn get(&mut self, mesh: &Arc<Mesh>, smooth: Option<f64>) -> Arc<TriMesh> {
        let key = (Arc::as_ptr(mesh) as usize, smooth.map(f64::to_bits));
        self.entries
            .entry(key)
            .or_insert_with(|| (mesh.clone(), Arc::new(build_trimesh(mesh, smooth))))
            .1
            .clone()
    }

    fn tangents(&mut self, mesh: &Arc<Mesh>, smooth: Option<f64>, tm: &TriMesh) -> Arc<Vec<[f32; 4]>> {
        let key = (Arc::as_ptr(mesh) as usize, smooth.map(f64::to_bits));
        self.tangents.entry(key).or_insert_with(|| Arc::new(modeleasy_geom::trimesh::tangents(tm))).clone()
    }

    /// Los pesos de `skin` (de la malla `rest`) llevados a su LOD `lod`.
    fn lod_skin(&mut self, rest: &Arc<Mesh>, skin: &modeleasy_geom::skin::Skin, lod: &Arc<Mesh>) -> Arc<modeleasy_geom::skin::Skin> {
        let key = Arc::as_ptr(lod) as usize;
        if let Some((r, _, s)) = self.lod_skins.get(&key) {
            if Arc::ptr_eq(r, rest) {
                return s.clone();
            }
        }
        if self.lod_skins.len() > 64 {
            self.lod_skins.clear();
        }
        let s = Arc::new(modeleasy_geom::skin::transfer(rest, skin, lod));
        self.lod_skins.insert(key, (rest.clone(), lod.clone(), s.clone()));
        s
    }

    /// Olvida las mallas que ya no están en la escena.
    fn keep_only(&mut self, scene: &EvaluatedScene) {
        self.entries.retain(|_, (mesh, _)| {
            scene.objects.iter().any(|o| Arc::ptr_eq(&o.mesh, mesh))
        });
        let entries = &self.entries;
        self.tangents.retain(|k, _| entries.contains_key(k));
    }
}

/// Qué se dibuja además de las mallas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewOptions {
    /// Nivel de detalle de los objetos con lod (0 = su malla).
    pub lod: usize,
    /// Las piezas de colisión, en verde translúcido.
    pub collision: bool,
    /// Mapa de calor en vez de los colores de un objeto (su índice): los
    /// pesos de un hueso o una máscara. Para los pinceles y la vista de máscaras.
    pub heat: Option<(usize, Heat)>,
}

/// Qué muestra el mapa de calor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heat {
    /// Los pesos del hueso (índice en el esqueleto).
    Bone(usize),
    /// La máscara con ese nombre.
    Mask(String),
}

/// Triángulos (en verde translúcido) de las piezas de colisión de los objetos
/// visibles, un 1 % más grandes para que no se mezclen con la superficie.
fn collision_triangles(
    doc: &Document,
    scene: &EvaluatedScene,
    rest: &EvaluatedScene,
    vertices: &mut Vec<Vertex>,
) -> Vec<u32> {
    let mut out = Vec::new();
    for obj in scene.objects.iter().filter(|o| o.visible) {
        // Las piezas salen de la malla en reposo; la posición, de la pose.
        let Some(shapes) = modeleasy_geom::collision::object_shapes(doc, rest, obj.index) else { continue };
        let mirrored = obj.world.determinant() < 0.0;
        for part in &shapes.parts {
            let center = part.bbox().map_or(glam::DVec3::ZERO, |(lo, hi)| (lo + hi) * 0.5);
            let tm = build_trimesh(part, None);
            for idx in &tm.indices {
                let p = idx.map(|i| {
                    let local = Vec3::from(tm.positions[i as usize]).as_dvec3();
                    obj.world.transform_point3(center + (local - center) * 1.01).as_vec3()
                });
                let mut n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                if mirrored {
                    n = -n;
                }
                let first = vertices.len() as u32;
                for q in p {
                    vertices.push(Vertex {
                        pos: q.to_array(),
                        normal: n.to_array(),
                        color: [0.12, 0.75, 0.28, 0.35],
                        emissive: [0.0; 3],
                        pbr: [0.0, 0.9],
                        uv: [0.0; 3],
                        layer: -1.0,
                        tangent: [1.0, 0.0, 0.0, 1.0],
                        tex_uv: [0.0; 2],
                        alpha: [1.0, 0.5],
                    });
                }
                if mirrored {
                    out.extend([first, first + 2, first + 1]);
                } else {
                    out.extend([first, first + 1, first + 2]);
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct SceneGeometry {
    pub vertices: Vec<Vertex>,
    /// Todos los triángulos, por objetos (para elegir con el ratón).
    pub indices: Vec<u32>,
    /// Los mismos, separados en opacos y transparentes para dibujarlos.
    pub opaque: Vec<u32>,
    pub transparent: Vec<u32>,
    /// Árbol para ordenar `transparent` según la cámara (None: por centros).
    pub transparent_bsp: Option<Arc<crate::bsp::Bsp>>,
    /// Aristas de los polígonos (no de la triangulación).
    pub edges: Vec<[Vec3; 2]>,
    pub objects: Vec<ObjectSpan>,
    /// Texturas de los materiales, en el orden de sus capas.
    pub textures: Vec<Arc<TextureLayer>>,
    /// Resumen (o error) del horneado de cada objeto con bake, por índice
    /// del objeto original, a la resolución del visor.
    pub bake_notes: HashMap<usize, Result<String, String>>,
    /// Informe de LOD (triángulos de cada nivel y presupuesto) por índice del
    /// objeto original.
    pub lod_notes: HashMap<usize, String>,
    /// Resumen de la colisión, por índice del objeto original.
    pub collision_notes: HashMap<usize, String>,
}

impl SceneGeometry {
    /// Triangula los objetos visibles. Las instancias reutilizan la triangulación.
    #[cfg(test)]
    pub fn build(doc: &Document, scene: &EvaluatedScene) -> SceneGeometry {
        SceneGeometry::build_cached(doc, scene, scene, &mut TriCache::default(), ViewOptions::default())
    }

    /// `scene` es lo que se dibuja (quizá en una pose) y `rest`, la escena en
    /// reposo de la que salen los informes, horneados, LOD y colisiones (no
    /// cambian con la pose y así no se recalculan en cada fotograma).
    pub fn build_cached(
        doc: &Document,
        scene: &EvaluatedScene,
        rest: &EvaluatedScene,
        cache: &mut TriCache,
        view: ViewOptions,
    ) -> SceneGeometry {
        let lod = view.lod;
        let mut out = SceneGeometry::default();
        let mut texture_cache = std::mem::take(&mut cache.textures);
        let mut layers = Layers { cache: &mut texture_cache, used: Vec::new() };
        for obj in &scene.objects {
            if !obj.visible || obj.mesh.is_empty() {
                continue;
            }
            // Informe de LOD y presupuesto (calcula y recuerda los niveles).
            if let Some(r) = modeleasy_geom::lod::report(doc, rest, obj.index) {
                out.lod_notes.insert(obj.mesh_source, r);
            }
            if let Some(r) = modeleasy_geom::collision::report(doc, rest, obj.index) {
                out.collision_notes.insert(obj.mesh_source, r);
            }
            // Una malla deformada por sus huesos lleva el LOD a la misma pose.
            let rest_obj = rest.objects.get(obj.index);
            let level = (lod > 0).then(|| modeleasy_geom::lod::mesh_at(doc, rest, obj.index, lod)).flatten();
            let mesh = match (level, rest_obj) {
                (Some(m), Some(r)) if Arc::ptr_eq(&m, &r.mesh) => obj.mesh.clone(),
                // Con los pesos llevados al LOD, como lo hará el motor.
                (Some(m), Some(r)) => match (&r.skin, &obj.skinning) {
                    (Some(skin), Some(mats)) => {
                        let lod_skin = cache.lod_skin(&r.mesh, skin, &m);
                        Arc::new(modeleasy_geom::skin::deform(&m, &lod_skin, mats))
                    }
                    _ => m,
                },
                (Some(m), None) => m,
                (None, _) => obj.mesh.clone(),
            };
            let tm = cache.get(&mesh, obj.smooth_angle);
            // Los horneados se calculan aquí (en el hilo de la evaluación) al
            // lado de las texturas del visor; uno que falle se ve sin mapas y
            // el inspector muestra el error.
            let maps = doc.objects[obj.mesh_source].baking().and_then(|_| {
                let result = modeleasy_geom::bake::bake_object(doc, rest, obj.mesh_source, Some(TEXTURE_SIZE));
                let note = match &result {
                    Ok(m) => Ok(format!("{} en {:.2} s", m.summary(), m.seconds)),
                    Err(e) => Err(e.clone()),
                };
                out.bake_notes.insert(obj.mesh_source, note);
                result.ok()
            });
            let baked = maps.as_ref().map(|m| (obj.mesh_source, m));
            // Pesos del hueso elegido (en la malla sin LOD) o la máscara (azul
            // si aún no la tiene), en vez de los colores.
            let heat = match &view.heat {
                Some((o, Heat::Bone(b))) if *o == obj.index && Arc::ptr_eq(&mesh, &obj.mesh) => (|| {
                    let sk = doc.objects[obj.mesh_source].skeleton.as_ref()?;
                    let skin = rest_obj?.skin.as_ref()?;
                    modeleasy_geom::skin::bone_weights(sk, skin, &sk.bones.get(*b)?.name)
                })(),
                Some((o, Heat::Mask(name))) if *o == obj.index => Some(
                    mesh.find_mask(name)
                        .map_or_else(|| vec![0.0; mesh.positions.len()], |c| mesh.vertex_mask(c).into_iter().map(|x| x as f32).collect()),
                ),
                _ => None,
            }
            .filter(|w| w.len() == mesh.positions.len());
            let default = resolve(doc, obj.material.as_deref(), &mut layers, baked);
            let face_shades: Vec<Shade> = obj
                .mesh
                .material_names
                .iter()
                .map(|n| resolve(doc, Some(n), &mut layers, baked))
                .collect();
            // Con el color horneado, el color por vértice ya está en la textura.
            let vertex_colors = maps.as_ref().is_none_or(|m| m.color.is_none());
            let tangents = cache.tangents(&mesh, obj.smooth_angle, &tm);
            let world = obj.world;
            let normal_m = DMat3::from_mat4(world).inverse().transpose();
            let mut lo = Vec3::splat(f32::INFINITY);
            let mut hi = Vec3::splat(f32::NEG_INFINITY);
            // build_trimesh comparte vértices entre caras coplanares aunque
            // tengan distinto material; aquí se separan para que el color no se mezcle.
            let mut remap: HashMap<(u32, Option<u16>), u32> = HashMap::new();
            let mut tris: Vec<[u32; 3]> = Vec::with_capacity(tm.indices.len());
            for (t, idx) in tm.indices.iter().enumerate() {
                let material = tm.tri_material[t];
                tris.push(idx.map(|i| {
                    *remap.entry((i, material)).or_insert_with(|| {
                        let p = tm.positions[i as usize];
                        let wp = world.transform_point3(Vec3::from(p).as_dvec3()).as_vec3();
                        lo = lo.min(wp);
                        hi = hi.max(wp);
                        let n = normal_m * Vec3::from(tm.normals[i as usize]).as_dvec3();
                        let s = material.map_or(default, |m| face_shades[m as usize]);
                        let mut color = s.color;
                        if let Some(c) = tm.colors.get(i as usize).filter(|_| vertex_colors) {
                            for k in 0..3 {
                                color[k] *= c[k];
                            }
                        }
                        let (mut emissive, mut layer, mut alpha) = (s.emissive, s.layer, s.alpha);
                        if let Some(w) = &heat {
                            let c = modeleasy_geom::skin::heat_color(w[tm.source[i as usize] as usize]);
                            color = [c[0], c[1], c[2], 1.0];
                            (emissive, layer, alpha) = ([0.0; 3], -1.0, [0.0, 0.5]);
                        }
                        let [u, v] = tm.uvs[i as usize];
                        let tex_uv = s.uv.map_or([u, v], |t| t.apply([u, v]));
                        let own_uv = mesh.faces[tm.tri_face[t] as usize].uvs().is_some();
                        let tw = tangents[i as usize];
                        let tangent = world.transform_vector3(glam::DVec3::new(tw[0] as f64, tw[1] as f64, tw[2] as f64));
                        out.vertices.push(Vertex {
                            pos: wp.to_array(),
                            normal: n.normalize_or_zero().as_vec3().to_array(),
                            color,
                            emissive,
                            pbr: s.pbr,
                            uv: [u, v, own_uv as u8 as f32],
                            layer,
                            tangent: {
                                let t = tangent.normalize_or_zero().as_vec3();
                                // Un espejo en la transformación invierte la dirección de +v.
                                let w = if world.determinant() < 0.0 { -tw[3] } else { tw[3] };
                                [t.x, t.y, t.z, w]
                            },
                            tex_uv,
                            alpha,
                        });
                        (out.vertices.len() - 1) as u32
                    })
                }));
            }
            // Una escala negativa invierte el sentido de giro: se corrige para
            // que la GPU siga distinguiendo caras delanteras y traseras.
            let mirrored = world.determinant() < 0.0;
            let first_index = out.indices.len() as u32;
            for [a, b, c] in tris {
                if mirrored {
                    out.indices.extend([a, c, b]);
                } else {
                    out.indices.extend([a, b, c]);
                }
            }

            let first_edge = out.edges.len() as u32;
            let mut seen = std::collections::HashSet::new();
            for f in &mesh.faces {
                for (a, b) in f.edges() {
                    if seen.insert(edge_key(a, b)) {
                        let pa = world.transform_point3(mesh.positions[a as usize]);
                        let pb = world.transform_point3(mesh.positions[b as usize]);
                        out.edges.push([pa.as_vec3(), pb.as_vec3()]);
                    }
                }
            }
            out.objects.push(ObjectSpan {
                name: obj.name.clone(),
                indices: first_index..out.indices.len() as u32,
                edges: first_edge..out.edges.len() as u32,
                lo,
                hi,
            });
        }
        let collision = if view.collision { collision_triangles(doc, scene, rest, &mut out.vertices) } else { Vec::new() };
        cache.keep_only(scene);
        out.textures = layers.used;
        // Solo se guardan las texturas en uso: cambiar un color no acumula imágenes.
        texture_cache.retain(|k, _| out.textures.iter().any(|l| &l.key == k));
        cache.textures = texture_cache;
        for tri in out.indices.chunks(3) {
            let list = if out.vertices[tri[0] as usize].blends() {
                &mut out.transparent
            } else {
                &mut out.opaque
            };
            list.extend_from_slice(tri);
        }
        // Las colisiones se ven pero no se eligen con el ratón (no van en `indices`).
        out.transparent.extend(collision);
        // Los transparentes que se cruzan se parten (vértices nuevos al final).
        out.transparent_bsp = crate::bsp::Bsp::build(&mut out.vertices, &out.transparent).map(Arc::new);
        if let Some(bsp) = &out.transparent_bsp {
            out.transparent = bsp.tris.iter().flatten().copied().collect();
        }
        out
    }

    pub fn bbox(&self) -> Option<(Vec3, Vec3)> {
        self.objects.iter().fold(None, |acc, o| match acc {
            None => Some((o.lo, o.hi)),
            Some((lo, hi)) => Some((lo.min(o.lo), hi.max(o.hi))),
        })
    }

    pub fn object(&self, name: &str) -> Option<&ObjectSpan> {
        self.objects.iter().find(|o| o.name == name)
    }

    /// Dónde corta el rayo al objeto `name`: distancia y normal del triángulo.
    pub fn pick_on(&self, name: &str, origin: Vec3, dir: Vec3) -> Option<(f32, Vec3)> {
        let o = self.object(name)?;
        if !ray_hits_box(origin, dir, o.lo, o.hi) {
            return None;
        }
        let mut best: Option<(f32, Vec3)> = None;
        for tri in self.indices[o.indices.start as usize..o.indices.end as usize].chunks(3) {
            let p = [0, 1, 2].map(|k| Vec3::from(self.vertices[tri[k] as usize].pos));
            if let Some(t) = ray_triangle(origin, dir, p) {
                if best.is_none_or(|(b, _)| t < b) {
                    best = Some((t, (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()));
                }
            }
        }
        best
    }

    /// Objeto más cercano que corta el rayo, con la distancia.
    pub fn pick(&self, origin: Vec3, dir: Vec3) -> Option<(&str, f32)> {
        let mut best: Option<(&str, f32)> = None;
        for o in &self.objects {
            if !ray_hits_box(origin, dir, o.lo, o.hi) {
                continue;
            }
            for tri in self.indices[o.indices.start as usize..o.indices.end as usize].chunks(3) {
                let p = [0, 1, 2].map(|k| Vec3::from(self.vertices[tri[k] as usize].pos));
                if let Some(t) = ray_triangle(origin, dir, p) {
                    if best.is_none_or(|(_, b)| t < b) {
                        best = Some((&o.name, t));
                    }
                }
            }
        }
        best
    }
}

/// Rejilla del suelo (y = 0) adaptada al tamaño de la escena.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub center: (f32, f32),
    pub radius: f32,
    /// Separación entre líneas finas; cada 10 hay una gruesa.
    pub step: f32,
}

/// 1, 2 o 5 por una potencia de 10, el más cercano por encima de `x`.
pub fn nice_step(x: f32) -> f32 {
    let x = x.max(1e-4);
    let p = 10f32.powf(x.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * p)
        .find(|s| *s >= x * 0.999)
        .unwrap_or(10.0 * p)
}

impl Grid {
    pub fn for_bbox(bbox: Option<(Vec3, Vec3)>) -> Grid {
        let (lo, hi) = bbox.unwrap_or((Vec3::splat(-1.0), Vec3::splat(1.0)));
        let size = (hi - lo).max_element().max(0.2);
        let step = nice_step(size / 8.0);
        let major = step * 10.0;
        let c = (lo + hi) * 0.5;
        let snap = |x: f32| (x / major).round() * major;
        Grid {
            center: (snap(c.x), snap(c.z)),
            radius: (size * 3.0).max(step * 30.0),
            step,
        }
    }

    pub fn lines(&self, out: &mut Vec<LineVertex>) {
        const MINOR: [f32; 4] = [0.5, 0.52, 0.56, 0.10];
        const MAJOR: [f32; 4] = [0.6, 0.62, 0.66, 0.24];
        const X_AXIS: [f32; 4] = [0.75, 0.10, 0.10, 0.85];
        const Z_AXIS: [f32; 4] = [0.10, 0.28, 0.85, 0.85];
        let n = (self.radius / self.step).ceil() as i32;
        let (cx, cz) = self.center;
        let r = n as f32 * self.step;
        let line = |out: &mut Vec<LineVertex>, a: Vec3, b: Vec3, color: [f32; 4]| {
            out.push(LineVertex {
                pos: a.to_array(),
                color,
                fade: 1.0,
            });
            out.push(LineVertex {
                pos: b.to_array(),
                color,
                fade: 1.0,
            });
        };
        // Los centros están en múltiplos de 10 pasos: k = 0 cae sobre una línea gruesa.
        let major_k = |c: f32, k: i32| ((c / self.step).round() as i32 + k).rem_euclid(10) == 0;
        for k in -n..=n {
            let x = cx + k as f32 * self.step;
            let z = cz + k as f32 * self.step;
            // Línea paralela a Z en x; en x = 0 va el eje Z.
            let on_axis = x.abs() < self.step * 0.01;
            let color = if on_axis {
                Z_AXIS
            } else if major_k(cx, k) {
                MAJOR
            } else {
                MINOR
            };
            line(
                out,
                Vec3::new(x, 0.0, cz - r),
                Vec3::new(x, 0.0, cz + r),
                color,
            );
            let on_axis = z.abs() < self.step * 0.01;
            let color = if on_axis {
                X_AXIS
            } else if major_k(cz, k) {
                MAJOR
            } else {
                MINOR
            };
            line(
                out,
                Vec3::new(cx - r, 0.0, z),
                Vec3::new(cx + r, 0.0, z),
                color,
            );
        }
    }
}

const WIRE: [f32; 4] = [0.0, 0.0, 0.0, 0.55];
const SELECTED_WIRE: [f32; 4] = [1.0, 0.36, 0.03, 1.0];

/// Aristas de los polígonos: todas en negro si `wire_all` y las del seleccionado en naranja.
pub fn edge_lines(
    geo: &SceneGeometry,
    selected: Option<&str>,
    wire_all: bool,
    out: &mut Vec<LineVertex>,
) {
    for o in &geo.objects {
        let is_selected = selected == Some(o.name.as_str());
        if !(wire_all || is_selected) {
            continue;
        }
        let color = if is_selected { SELECTED_WIRE } else { WIRE };
        for e in &geo.edges[o.edges.start as usize..o.edges.end as usize] {
            for p in e {
                out.push(LineVertex {
                    pos: p.to_array(),
                    color,
                    fade: 0.0,
                });
            }
        }
    }
}

const HIGHLIGHT: [f32; 4] = [0.05, 0.8, 1.0, 1.0];

/// Caras a las que afecta la op `index` de un objeto, en coordenadas del mundo:
/// su selección sobre la malla tal como está en ese punto de la lista, o las
/// caras que añade si es una primitiva. Para bevel y los pliegues de subdivide,
/// las aristas afectadas. Las ops que tocan toda la malla sin selección
/// (subdivide sin pliegues, bisect…) no resaltan nada.
pub fn op_highlight(
    doc: &Document,
    object: usize,
    index: usize,
    world: DMat4,
) -> Result<Vec<[Vec3; 2]>, String> {
    let Some(op) = doc.objects.get(object).and_then(|o| o.ops.get(index)) else {
        return Ok(Vec::new());
    };
    // Op que usa otros objetos (boolean, ao): sus aristas, donde están.
    let tools: Vec<usize> = op.object_refs().iter().filter_map(|n| doc.object_index(n)).collect();
    if !tools.is_empty() {
        let mut edges = Vec::new();
        for tool in tools {
            let mesh = evaluate_in(doc, tool, None)?;
            let (tool_world, _) = doc.world_matrix(tool);
            let mut seen = std::collections::HashSet::new();
            for f in &mesh.faces {
                for (a, b) in f.edges() {
                    if seen.insert(edge_key(a, b)) {
                        edges.push([a, b].map(|v| tool_world.transform_point3(mesh.positions[v as usize]).as_vec3()));
                    }
                }
            }
        }
        return Ok(edges);
    }
    let before = evaluate_in(doc, object, Some(index))?;
    // Bisel y pliegues: las aristas que toca la op.
    let edge_set = match op {
        Op::Bevel { angle, select, .. } => {
            let mask = (!select.is_all()).then(|| mask_for(&before, select));
            let angle = if mask.is_none() { Some(angle.unwrap_or(30.0)) } else { *angle };
            Some(bevel_edges(&before, mask.as_deref(), angle))
        }
        Op::Subdivide { crease, crease_angle, .. } if crease.is_some() || crease_angle.is_some() => {
            let mask = crease.as_ref().map(|c| mask_for(&before, c));
            Some(
                crease_edges(&before, mask.as_deref(), *crease_angle, 1.0)
                    .into_keys()
                    .collect(),
            )
        }
        _ => None,
    };
    if let Some(set) = edge_set {
        let mut list: Vec<(u32, u32)> = set.into_iter().collect();
        list.sort_unstable();
        return Ok(list
            .into_iter()
            .map(|(a, b)| {
                [a, b].map(|v| world.transform_point3(before.positions[v as usize]).as_vec3())
            })
            .collect());
    }
    let (mesh, faces): (Mesh, Vec<usize>) = match op.selections().first() {
        Some(sel) => {
            let mask = mask_for(&before, sel);
            let faces = (0..before.faces.len()).filter(|&f| mask[f]).collect();
            (before, faces)
        }
        None if crate::op_editor::info(op.name()).is_some_and(|i| i.primitive) => {
            let after = evaluate_in(doc, object, Some(index + 1))?;
            let faces = (before.faces.len()..after.faces.len()).collect();
            (after, faces)
        }
        None => return Ok(Vec::new()),
    };
    let mut seen = std::collections::HashSet::new();
    let mut edges = Vec::new();
    for f in faces {
        for (a, b) in mesh.faces[f].edges() {
            if seen.insert(edge_key(a, b)) {
                let pa = world.transform_point3(mesh.positions[a as usize]);
                let pb = world.transform_point3(mesh.positions[b as usize]);
                edges.push([pa.as_vec3(), pb.as_vec3()]);
            }
        }
    }
    Ok(edges)
}

pub fn highlight_lines(edges: &[[Vec3; 2]], out: &mut Vec<LineVertex>) {
    for e in edges {
        for p in e {
            out.push(LineVertex {
                pos: p.to_array(),
                color: HIGHLIGHT,
                fade: 0.0,
            });
        }
    }
}

fn ray_hits_box(origin: Vec3, dir: Vec3, lo: Vec3, hi: Vec3) -> bool {
    let pad = (hi - lo).max_element() * 1e-3 + 1e-6;
    let inv = dir.recip();
    let t1 = (lo - pad - origin) * inv;
    let t2 = (hi + pad - origin) * inv;
    let near = t1.min(t2).max_element();
    let far = t1.max(t2).min_element();
    far >= near.max(0.0)
}

/// Möller–Trumbore por las dos caras.
fn ray_triangle(origin: Vec3, dir: Vec3, p: [Vec3; 3]) -> Option<f32> {
    let e1 = p[1] - p[0];
    let e2 = p[2] - p[0];
    let h = dir.cross(e2);
    let det = e1.dot(h);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - p[0];
    let u = s.dot(h) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use modeleasy_geom::evaluate;

    fn scene(json: &str) -> (Document, SceneGeometry) {
        let doc = Document::from_json(json).unwrap();
        let ev = evaluate(&doc).unwrap();
        let geo = SceneGeometry::build(&doc, &ev);
        (doc, geo)
    }

    #[test]
    fn highlights_selection_at_that_point_and_added_faces() {
        let doc = Document::from_json(
            r#"{"name": "t", "objects": [{"name": "a", "ops": [
                {"op": "cube"},
                {"op": "extrude", "distance": 1, "select": "top"},
                {"op": "cube", "center": [3, 0, 0]},
                {"op": "subdivide", "smooth": false}]}]}"#,
        )
        .unwrap();
        let shift = DMat4::from_translation(glam::DVec3::new(0.0, 10.0, 0.0));
        // La cara de arriba del primer cubo: un cuadrado, 4 aristas a y = 10.5.
        let top = op_highlight(&doc, 0, 1, shift).unwrap();
        assert_eq!(top.len(), 4);
        assert!(
            top.iter().flatten().all(|p| (p.y - 10.5).abs() < 1e-5),
            "{top:?}"
        );
        // El segundo cubo añade 12 aristas, todas con x > 2.
        let added = op_highlight(&doc, 0, 2, DMat4::IDENTITY).unwrap();
        assert_eq!(added.len(), 12);
        assert!(added.iter().flatten().all(|p| p.x > 2.0));
        assert!(op_highlight(&doc, 0, 3, DMat4::IDENTITY).unwrap().is_empty());
        let doc = Document::from_json(
            r#"{"name": "t", "objects": [{"name": "a", "ops": [
                {"op": "cube"}, {"op": "bevel", "amount": 0.1, "select": "top"},
                {"op": "subdivide", "crease_angle": 30}]}]}"#,
        )
        .unwrap();
        assert_eq!(op_highlight(&doc, 0, 1, DMat4::IDENTITY).unwrap().len(), 4);
        assert!(op_highlight(&doc, 0, 2, DMat4::IDENTITY).unwrap().len() > 12);
        assert!(op_highlight(&doc, 0, 9, DMat4::IDENTITY).unwrap().is_empty());
    }

    const TWO_CUBES: &str = r##"{
        "name": "t",
        "materials": [{"name": "rojo", "color": "#ff0000", "metallic": 1, "roughness": 0.2}],
        "objects": [
            {"name": "a", "material": "rojo", "ops": [{"op": "cube", "center": [0, 0.5, 0]}]},
            {"name": "b", "instance_of": "a", "position": [3, 0, 0], "scale": [-1, 1, 1]},
            {"name": "oculto", "visible": false, "ops": [{"op": "cube"}]}
        ]
    }"##;

    #[test]
    fn builds_world_triangles_edges_and_materials() {
        let (_, geo) = scene(TWO_CUBES);
        assert_eq!(geo.objects.len(), 2, "los invisibles no se dibujan");
        let a = geo.object("a").unwrap();
        assert_eq!(a.indices.len(), 36);
        assert_eq!(a.edges.len(), 12);
        let b = geo.object("b").unwrap();
        assert!(
            (b.lo - Vec3::new(2.5, 0.0, -0.5)).length() < 1e-5,
            "{}",
            b.lo
        );
        let (lo, hi) = geo.bbox().unwrap();
        assert!((lo.x + 0.5).abs() < 1e-5 && (hi.x - 3.5).abs() < 1e-5);
        let v = geo.vertices[0];
        assert!((v.color[0] - 1.0).abs() < 1e-5 && v.color[1] == 0.0 && v.color[3] == 1.0);
        assert_eq!(geo.opaque.len(), geo.indices.len());
        assert_eq!(v.pbr, [1.0, 0.2]);
    }

    #[test]
    fn triangles_face_outwards_even_when_mirrored() {
        let (_, geo) = scene(TWO_CUBES);
        for o in &geo.objects {
            let center = (o.lo + o.hi) * 0.5;
            for tri in geo.indices[o.indices.start as usize..o.indices.end as usize].chunks(3) {
                let p = [0, 1, 2].map(|k| Vec3::from(geo.vertices[tri[k] as usize].pos));
                let n = (p[1] - p[0]).cross(p[2] - p[0]);
                assert!(
                    n.dot(p[0] - center) > 0.0,
                    "{}: triángulo hacia dentro",
                    o.name
                );
            }
        }
    }

    #[test]
    fn picking_finds_nearest_object() {
        let (_, geo) = scene(TWO_CUBES);
        let (name, t) = geo.pick(Vec3::new(3.0, 0.5, 10.0), -Vec3::Z).unwrap();
        assert_eq!(name, "b");
        assert!((t - 9.5).abs() < 1e-4);
        // De lado atraviesa los dos y se queda con el más cercano.
        assert_eq!(
            geo.pick(Vec3::new(-10.0, 0.5, 0.0), Vec3::X).unwrap().0,
            "a"
        );
        assert!(geo.pick(Vec3::new(0.0, 5.0, 10.0), -Vec3::Z).is_none());
        // Sobre un objeto concreto (el pincel): aunque otro tape, con la normal.
        let (t, n) = geo.pick_on("b", Vec3::new(-10.0, 0.5, 0.0), Vec3::X).unwrap();
        assert!((t - 12.5).abs() < 1e-4 && (n + Vec3::X).length() < 1e-5, "{t} {n}");
        assert!(geo.pick_on("a", Vec3::new(3.0, 0.5, 10.0), -Vec3::Z).is_none());
    }

    #[test]
    fn grid_adapts_to_scene_and_keeps_axes() {
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(1.0), 1.0);
        assert_eq!(nice_step(0.011), 0.02);
        let g = Grid::for_bbox(Some((Vec3::new(-0.5, 0.0, -0.4), Vec3::new(0.5, 0.9, 0.4))));
        assert_eq!(g.step, 0.2);
        assert_eq!(g.center, (0.0, 0.0));
        let mut lines = Vec::new();
        g.lines(&mut lines);
        let red = lines
            .iter()
            .filter(|v| v.color[0] > 0.7 && v.color[2] < 0.2)
            .count();
        let blue = lines
            .iter()
            .filter(|v| v.color[2] > 0.8 && v.color[0] < 0.2)
            .count();
        assert_eq!((red, blue), (2, 2), "un eje X y un eje Z");
        assert!(lines.iter().all(|v| v.pos[1] == 0.0));
    }

    #[test]
    fn wire_only_selected_when_wireframe_off() {
        let (_, geo) = scene(TWO_CUBES);
        let mut lines = Vec::new();
        edge_lines(&geo, Some("b"), false, &mut lines);
        assert_eq!(lines.len(), 24);
        lines.clear();
        edge_lines(&geo, None, true, &mut lines);
        assert_eq!(lines.len(), 48);
    }

    #[test]
    fn material_borders_do_not_share_vertices() {
        let (_, geo) = scene(
            r##"{"name": "t",
                "materials": [{"name": "rojo", "color": "#ff0000"}, {"name": "azul", "color": "#0000ff"}],
                "objects": [{"name": "a", "material": "rojo", "ops": [
                    {"op": "cube", "segments": [2, 1, 1]},
                    {"op": "material", "name": "azul", "select": {"tags": ["front"], "max": [0, null, null]}}
                ]}]}"##,
        );
        let mut blue = 0;
        for tri in geo.indices.chunks(3) {
            let c: Vec<[f32; 4]> = tri
                .iter()
                .map(|&i| geo.vertices[i as usize].color)
                .collect();
            assert!(
                c[0] == c[1] && c[1] == c[2],
                "triángulo con colores mezclados: {c:?}"
            );
            blue += (c[0][2] > 0.9) as usize;
        }
        assert_eq!(blue, 2, "solo la mitad izquierda del frente es azul");
    }

    #[test]
    fn bake_notes_report_each_baked_object_once() {
        let (_, geo) = scene(
            r#"{"name": "x", "objects": [
            {"name": "a", "bake": {"size": 64, "samples": 4},
             "ops": [{"op": "cube"}, {"op": "uv", "mode": "unwrap"}]},
            {"name": "b", "instance_of": "a", "position": [3, 0, 0]},
            {"name": "c", "ops": [{"op": "cube"}]}]}"#,
        );
        assert_eq!(geo.bake_notes.len(), 1);
        let note = geo.bake_notes[&0].as_ref().unwrap();
        assert!(note.starts_with("horneado ao (64 px)"), "{note}");
    }
}
