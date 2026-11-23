//! Horneado a textura: las caras del objeto se rasterizan en su espacio UV y,
//! en cada píxel, se busca a lo largo de la normal la superficie de alto
//! detalle (`bake.from`) para copiar su normal, su oclusión ambiental y su
//! color. Sin `from`, se hornea el propio objeto (oclusión y color).
//!
//! Los mapas no se guardan en la escena: se calculan cuando hacen falta
//! (exportar, vistas previas, interfaz) y se recuerdan por su contenido.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use glam::{DMat3, DVec3};
use modeleasy_core::{Bake, BakeMap, Color, Document};

use crate::bvh::{hemisphere, Bvh};
use crate::eval::{EvaluatedObject, EvaluatedScene};
use crate::mesh::Mesh;
use crate::texture::TextureImage;
use crate::trimesh::{build_trimesh, tangents};

/// Estado de un píxel del horneado.
pub const EMPTY: u8 = 0;
/// Dentro de una cara y con impacto en la superficie de `from`.
pub const HIT: u8 = 1;
/// Dentro de una cara pero sin superficie de `from` a menos de `distance`.
pub const MISS: u8 = 2;
/// Fuera de las caras, rellenado con los vecinos (para que los mipmaps no
/// mezclen el fondo en las costuras).
pub const PADDING: u8 = 3;

/// Mapas horneados de un objeto. La fila 0 es la de arriba (v = 1).
#[derive(Clone, Debug)]
pub struct BakedMaps {
    pub size: u32,
    /// Normal en espacio tangente (x hacia +u, y hacia +v).
    pub normal: Option<Vec<[f32; 3]>>,
    /// Oclusión: 1 = al aire, 0 = tapado del todo.
    pub ao: Option<Vec<f32>>,
    /// Color lineal.
    pub color: Option<Vec<[f32; 3]>>,
    /// EMPTY, HIT, MISS o PADDING por píxel.
    pub state: Vec<u8>,
    /// Distancia y alcance de la oclusión usados (m).
    pub distance: f64,
    pub ao_distance: f64,
    pub seconds: f64,
}

impl BakedMaps {
    /// Fracción del cuadrado UV que ocupan las caras.
    pub fn coverage(&self) -> f64 {
        let inside = self.state.iter().filter(|s| **s == HIT || **s == MISS).count();
        inside as f64 / self.state.len().max(1) as f64
    }

    /// De los píxeles de las caras, la fracción que no encontró la superficie.
    pub fn misses(&self) -> f64 {
        let miss = self.state.iter().filter(|s| **s == MISS).count();
        let inside = self.state.iter().filter(|s| **s == HIT || **s == MISS).count();
        miss as f64 / inside.max(1) as f64
    }

    pub fn maps(&self) -> Vec<BakeMap> {
        let mut out = Vec::new();
        if self.normal.is_some() {
            out.push(BakeMap::Normal);
        }
        if self.ao.is_some() {
            out.push(BakeMap::Ao);
        }
        if self.color.is_some() {
            out.push(BakeMap::Color);
        }
        out
    }

    /// Una línea para los informes.
    pub fn summary(&self) -> String {
        let names: Vec<&str> = self.maps().iter().map(|m| m.name()).collect();
        let mut s = format!(
            "horneado {} ({} px): caras en el {:.0} % de la textura",
            names.join("+"),
            self.size,
            self.coverage() * 100.0
        );
        let miss = self.misses();
        if self.normal.is_some() || miss > 0.0 {
            if miss > 0.0005 {
                s += &format!(
                    "; {:.1} % sin superficie de from a menos de {} m (sube distance o acerca los objetos)",
                    miss * 100.0,
                    crate::report::fmt_num(self.distance)
                );
            } else {
                s += "; todo con superficie de from";
            }
        }
        s
    }

    /// Bytes RGB del mapa de normales (glTF/OpenGL: verde = +v).
    pub fn normal_rgb8(&self) -> Option<Vec<u8>> {
        self.normal.as_ref().map(|n| {
            n.iter()
                .flat_map(|v| v.map(|x| ((x * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8))
                .collect()
        })
    }

    /// Bytes RGB de la oclusión (gris; glTF la lee del canal rojo).
    pub fn ao_rgb8(&self) -> Option<Vec<u8>> {
        self.ao
            .as_ref()
            .map(|a| a.iter().flat_map(|x| [(x.clamp(0.0, 1.0) * 255.0).round() as u8; 3]).collect())
    }

    /// Bytes RGB sRGB del color.
    pub fn color_rgb8(&self) -> Option<Vec<u8>> {
        self.color.as_ref().map(|c| {
            c.iter()
                .flat_map(|c| Color::from_linear(*c).0.map(|x| (x * 255.0).round() as u8))
                .collect()
        })
    }

    /// Textura para dibujar el objeto de lado `size`: el color horneado (o el
    /// de la textura del material, o `color` lineal) por la oclusión, el
    /// mapa de normales horneado (o el del material) y los demás canales del
    /// material. `uv` lleva las UV del objeto a las del material.
    pub fn composite(
        &self,
        base: Option<&TextureImage>,
        color: [f32; 3],
        uv: impl Fn([f32; 2]) -> [f32; 2],
        size: u32,
    ) -> TextureImage {
        let n = size as usize;
        let baked_color = self.color.as_ref().map(|c| resample3(c, self.size, size));
        let ao = self.ao.as_ref().map(|a| resample1(a, self.size, size));
        let mut out = TextureImage::plain(size, color);
        out.has_color = true;
        let at =
            |i: usize| uv([((i % n) as f32 + 0.5) / size as f32, 1.0 - ((i / n) as f32 + 0.5) / size as f32]);
        for i in 0..n * n {
            let mut c = match (&baked_color, base) {
                (Some(b), _) => b[i],
                (None, Some(tex)) => tex.sample(at(i)),
                (None, None) => color,
            };
            if let Some(ao) = &ao {
                c = c.map(|x| x * ao[i]);
            }
            out.color[i] = c;
        }
        out.normal = match (&self.normal, base) {
            (Some(nm), _) => Some(resample3(nm, self.size, size).into_iter().map(normalize3).collect()),
            (None, Some(tex)) if tex.normal.is_some() => Some(
                (0..n * n)
                    .map(|i| normalize3(tex.sample_normal(at(i)).unwrap_or([0.0, 0.0, 1.0])))
                    .collect(),
            ),
            _ => None,
        };
        if let Some(tex) = base {
            if tex.alpha.is_some() {
                out.alpha = Some((0..n * n).map(|i| tex.sample_alpha(at(i)).unwrap_or(1.0)).collect());
            }
            if tex.orm.is_some() {
                out.orm = Some((0..n * n).map(|i| tex.sample_orm(at(i)).unwrap_or([1.0; 3])).collect());
            }
            if tex.emissive.is_some() {
                out.emissive =
                    Some((0..n * n).map(|i| tex.sample_emissive(at(i)).unwrap_or([0.0; 3])).collect());
            }
        }
        out
    }
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-12 {
        v.map(|x| x / l)
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Cambia el lado de una imagen: media de bloques al reducir, vecino al ampliar.
fn resample<T: Copy + Default>(data: &[T], from: u32, to: u32, mix: impl Fn(&[T]) -> T) -> Vec<T> {
    if from == to {
        return data.to_vec();
    }
    let (f, t) = (from as usize, to as usize);
    if to < from {
        let k = f / t;
        let mut block = Vec::with_capacity(k * k);
        (0..t * t)
            .map(|i| {
                let (x, y) = (i % t * k, i / t * k);
                block.clear();
                for j in 0..k {
                    block.extend_from_slice(&data[(y + j) * f + x..(y + j) * f + x + k]);
                }
                mix(&block)
            })
            .collect()
    } else {
        (0..t * t).map(|i| data[(i / t * f / t) * f + (i % t * f / t)]).collect()
    }
}

fn resample3(data: &[[f32; 3]], from: u32, to: u32) -> Vec<[f32; 3]> {
    resample(data, from, to, |b| {
        let mut s = [0.0f32; 3];
        for v in b {
            for k in 0..3 {
                s[k] += v[k];
            }
        }
        s.map(|x| x / b.len() as f32)
    })
}

fn resample1(data: &[f32], from: u32, to: u32) -> Vec<f32> {
    resample(data, from, to, |b| b.iter().sum::<f32>() / b.len() as f32)
}

/// Comprobaciones baratas que se hacen al evaluar la escena: así una edición
/// que deja un horneado imposible se rechaza sin hornear nada.
pub fn check(
    doc: &Document,
    scene_meshes: &dyn Fn(usize) -> Option<Arc<Mesh>>,
    index: usize,
) -> Result<(), String> {
    let o = &doc.objects[index];
    let Some(bake) = o.baking() else {
        return Ok(());
    };
    let what = if o.bake.is_some() { "bake" } else { "ao con texture" };
    let mesh = scene_meshes(index).ok_or("sin malla")?;
    if mesh.is_empty() {
        return Err(format!("{what}: el objeto no tiene malla"));
    }
    let missing = mesh.faces.iter().filter(|f| f.uvs().is_none()).count();
    if missing > 0 {
        return Err(format!(
            "{what} necesita UV en todas las caras ({missing} de {} sin UV): termina las ops con {{op: uv, mode: unwrap}}",
            mesh.faces.len()
        ));
    }
    if let Some(ao) = &bake.ao_texture {
        crate::select::select_required(&mesh, &ao.select).map_err(|e| format!("ao con texture: {e}"))?;
    }
    let source_mesh = |name: &str| -> Result<Arc<Mesh>, String> {
        let j = doc.object_index(name).ok_or_else(|| format!("bake: no existe '{name}'"))?;
        let src = doc.objects[j].instance_of.as_deref().and_then(|s| doc.object_index(s)).unwrap_or(j);
        scene_meshes(src)
            .filter(|m| !m.is_empty())
            .ok_or_else(|| format!("bake: '{name}' no tiene malla"))
    };
    let mut sources = Vec::new();
    for name in &bake.from {
        sources.push((name, source_mesh(name)?));
    }
    if let Some(name) = bake.cage_object() {
        let cage = source_mesh(name)?;
        if !same_topology(&mesh, &cage) {
            return Err(format!(
                "bake: la jaula '{name}' no tiene la misma topología que este objeto ({} vértices y {} caras; \
                 este, {} y {}): hazla con las mismas ops (o como instancia) y muévela o escálala",
                cage.positions.len(),
                cage.faces.len(),
                mesh.positions.len(),
                mesh.faces.len()
            ));
        }
    }
    for g in &bake.match_groups {
        if !mesh.faces.iter().any(|f| has_tag(&mesh, f, g)) {
            return Err(format!(
                "bake: match: ninguna cara de este objeto tiene la etiqueta '{g}' (ponla con la op tag)"
            ));
        }
        if !sources.iter().any(|(name, m)| *name == g || m.faces.iter().any(|f| has_tag(m, f, g))) {
            return Err(format!("bake: match: '{g}' no es un objeto de from ni una etiqueta de sus caras"));
        }
    }
    Ok(())
}

/// Mismos vértices y caras (lo que pide una jaula).
fn same_topology(a: &Mesh, b: &Mesh) -> bool {
    a.positions.len() == b.positions.len()
        && a.faces.len() == b.faces.len()
        && a.faces.iter().zip(&b.faces).all(|(x, y)| x.verts == y.verts && x.holes == y.holes)
}

fn has_tag(mesh: &Mesh, face: &crate::mesh::Face, tag: &str) -> bool {
    face.tags.iter().any(|t| mesh.tag_names.get(*t as usize).is_some_and(|n| n == tag))
}

/// Grupo de `match` de una cara: 1 + el primero de la lista que es el nombre
/// del objeto o una de sus etiquetas; 0 si ninguno.
fn match_group(groups: &[String], mesh: &Mesh, face: &crate::mesh::Face, object: Option<&str>) -> u32 {
    groups
        .iter()
        .position(|g| object == Some(g.as_str()) || has_tag(mesh, face, g))
        .map_or(0, |i| i as u32 + 1)
}

/// Color de una superficie de origen: el del material (o su textura horneada).
struct Shade {
    color: [f32; 3],
    texture: Option<Arc<TextureImage>>,
    uv: modeleasy_core::UvTransform,
}

/// Triángulos en el mundo con lo que hace falta para copiar su superficie.
#[derive(Default)]
struct Surface {
    tris: Vec<[DVec3; 3]>,
    normals: Vec<[DVec3; 3]>,
    uvs: Vec<[[f32; 2]; 3]>,
    colors: Vec<[[f32; 3]; 3]>,
    shade: Vec<u32>,
    shades: Vec<Shade>,
    /// Grupo de `match` de cada triángulo (0 = ninguno).
    group: Vec<u32>,
}

impl Surface {
    fn add(
        &mut self,
        doc: &Document,
        obj: &EvaluatedObject,
        with_color: bool,
        groups: &[String],
        textures: &mut HashMap<String, Option<Arc<TextureImage>>>,
    ) {
        let tm = build_trimesh(&obj.mesh, obj.smooth_angle);
        let world = obj.world;
        let normal_m = DMat3::from_mat4(world).inverse().transpose();
        let pos: Vec<DVec3> = tm
            .positions
            .iter()
            .map(|p| world.transform_point3(glam::Vec3::from(*p).as_dvec3()))
            .collect();
        let nrm: Vec<DVec3> = tm
            .normals
            .iter()
            .map(|n| (normal_m * glam::Vec3::from(*n).as_dvec3()).normalize_or_zero())
            .collect();
        // Un sombreado por material de la malla (y el del objeto para las caras sin él).
        let first = self.shades.len() as u32;
        let mut shade_of = |name: Option<&str>| -> Shade {
            let m = name.and_then(|n| doc.material(n));
            let texture = match m {
                Some(m) if with_color && m.has_images() => textures
                    .entry(m.name.clone())
                    .or_insert_with(|| crate::texture::bake(doc, m).ok().flatten().map(Arc::new))
                    .clone(),
                _ => None,
            };
            Shade {
                color: m.map_or(Color::GRAY, |m| m.color).linear(),
                texture,
                uv: m.and_then(|m| m.uv_transform).unwrap_or_default(),
            }
        };
        self.shades.push(shade_of(obj.material.as_deref()));
        for name in &obj.mesh.material_names {
            self.shades.push(shade_of(Some(name)));
        }
        // Mismo orden que la triangulación: el horneado del propio objeto usa
        // los índices de triángulo y los pesos de la malla baja.
        for (t, idx) in tm.indices.iter().enumerate() {
            self.tris.push(idx.map(|i| pos[i as usize]));
            self.normals.push(idx.map(|i| nrm[i as usize]));
            self.uvs.push(idx.map(|i| tm.uvs[i as usize]));
            self.colors
                .push(idx.map(|i| tm.colors.get(i as usize).map_or([1.0; 3], |c| [c[0], c[1], c[2]])));
            self.shade.push(first + tm.tri_material[t].map_or(0, |m| m as u32 + 1));
            let face = &obj.mesh.faces[tm.tri_face[t] as usize];
            self.group.push(match_group(groups, &obj.mesh, face, Some(&obj.name)));
        }
    }

    fn normal_at(&self, t: usize, b: [f64; 3]) -> DVec3 {
        let n = self.normals[t];
        let s = (n[0] * b[0] + n[1] * b[1] + n[2] * b[2]).normalize_or_zero();
        if s == DVec3::ZERO {
            self.geometric_normal(t)
        } else {
            s
        }
    }

    fn geometric_normal(&self, t: usize) -> DVec3 {
        let p = self.tris[t];
        (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()
    }

    fn color_at(&self, t: usize, b: [f64; 3]) -> [f32; 3] {
        let shade = &self.shades[self.shade[t] as usize];
        let (b0, b1, b2) = (b[0] as f32, b[1] as f32, b[2] as f32);
        let mut c = match &shade.texture {
            Some(tex) => {
                let uv = self.uvs[t];
                tex.sample(shade.uv.apply([0, 1].map(|k| uv[0][k] * b0 + uv[1][k] * b1 + uv[2][k] * b2)))
            }
            None => shade.color,
        };
        let vc = self.colors[t];
        for k in 0..3 {
            c[k] *= vc[0][k] * b0 + vc[1][k] * b1 + vc[2][k] * b2;
        }
        c
    }
}

/// Lo que determina el resultado de un horneado, para recordarlo.
fn fingerprint(doc: &Document, scene: &EvaluatedScene, index: usize, bake: &Bake, size: u32) -> u64 {
    let mut h = DefaultHasher::new();
    serde_json::to_string(bake).unwrap_or_default().hash(&mut h);
    size.hash(&mut h);
    let object = |o: &EvaluatedObject, h: &mut DefaultHasher| {
        hash_mesh(&o.mesh, h);
        o.world.to_cols_array().map(f64::to_bits).hash(h);
        o.smooth_angle.map(f64::to_bits).hash(h);
        o.material.hash(h);
    };
    if let Some(o) = scene.objects.iter().find(|o| o.index == index) {
        object(o, &mut h);
    }
    for name in bake.from.iter().map(String::as_str).chain(bake.cage_object()) {
        if let Some(o) = scene.get(name) {
            object(o, &mut h);
        }
    }
    // Los grupos dependen de las etiquetas.
    let tags = |o: &EvaluatedObject, h: &mut DefaultHasher| {
        o.mesh.tag_names.hash(h);
        for f in &o.mesh.faces {
            f.tags.hash(h);
        }
    };
    if !bake.match_groups.is_empty() {
        for o in scene.objects.iter().filter(|o| o.index == index || bake.from.contains(&o.name)) {
            tags(o, &mut h);
        }
    }
    if let Some(ao) = &bake.ao_texture {
        ao.strength.to_bits().hash(&mut h);
        serde_json::to_string(&ao.select).unwrap_or_default().hash(&mut h);
        for name in &ao.objects {
            if let Some(o) = scene.get(name) {
                object(o, &mut h);
            }
        }
        // La selección depende de las etiquetas.
        if let Some(o) = scene.objects.iter().find(|o| o.index == index) {
            tags(o, &mut h);
        }
    }
    if bake.has(BakeMap::Color) {
        serde_json::to_string(&doc.materials).unwrap_or_default().hash(&mut h);
        doc.base_dir.hash(&mut h);
        // La versión de las imágenes de las texturas (pueden cambiar en disco).
        for name in doc.materials.iter().flat_map(|m| m.images()) {
            crate::import::stamp(&doc.asset_path(name)).hash(&mut h);
        }
    }
    h.finish()
}

pub(crate) fn hash_mesh(m: &Mesh, h: &mut DefaultHasher) {
    m.positions.len().hash(h);
    for p in &m.positions {
        p.to_array().map(f64::to_bits).hash(h);
    }
    for f in &m.faces {
        f.verts.hash(h);
        f.holes.hash(h);
        f.material.hash(h);
        for uv in &f.uv {
            uv.to_array().map(f64::to_bits).hash(h);
        }
        for c in &f.color {
            c.map(f32::to_bits).hash(h);
        }
    }
    m.material_names.hash(h);
}

type Cache = Mutex<Vec<(u64, Arc<BakedMaps>)>>;

fn cache() -> &'static Cache {
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Horneados que se recuerdan (cada uno ocupa decenas de MB a 1024 px).
const CACHE_ENTRIES: usize = 6;

/// Mapas de los objetos con bake, por índice del objeto (las instancias usan
/// los de su original: `EvaluatedObject::mesh_source`). `max_size` limita el
/// lado (las vistas previas no necesitan más).
pub fn bake_scene(
    doc: &Document,
    scene: &EvaluatedScene,
    max_size: Option<u32>,
) -> Result<HashMap<usize, Arc<BakedMaps>>, String> {
    let mut out = HashMap::new();
    for (i, o) in doc.objects.iter().enumerate() {
        if o.instance_of.is_none() && o.baking().is_some() {
            let maps = bake_object(doc, scene, i, max_size)
                .map_err(|e| format!("objeto '{}': bake: {e}", o.name))?;
            out.insert(i, maps);
        }
    }
    Ok(out)
}

/// Hornea un objeto (o devuelve el horneado recordado si nada ha cambiado).
pub fn bake_object(
    doc: &Document,
    scene: &EvaluatedScene,
    index: usize,
    max_size: Option<u32>,
) -> Result<Arc<BakedMaps>, String> {
    let bake = doc.objects[index].baking().ok_or("el objeto no tiene bake")?;
    let bake = &bake;
    let size = max_size.map_or(bake.size(), |m| bake.size().min(m.max(16)));
    let key = fingerprint(doc, scene, index, bake, size);
    {
        let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, maps)) = cache.iter().find(|(k, _)| *k == key) {
            return Ok(maps.clone());
        }
    }
    // A tamaño completo (exportaciones), también en disco entre ejecuciones.
    let dir = if max_size.is_none() { disk::dir() } else { None };
    let maps = match dir.as_deref().and_then(|d| disk::load(d, key)) {
        Some(maps) => Arc::new(maps),
        None => {
            let maps = Arc::new(compute(doc, scene, index, bake, size)?);
            if let Some(d) = &dir {
                disk::store(d, key, &maps);
            }
            maps
        }
    };
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(k, _)| *k != key);
    cache.push((key, maps.clone()));
    if cache.len() > CACHE_ENTRIES {
        cache.remove(0);
    }
    Ok(maps)
}

/// Caché de horneados en disco: un archivo por huella en
/// `$XDG_CACHE_HOME/modeleasy/bake` (o `~/.cache/…`; `MODELEASY_BAKE_CACHE`
/// la cambia de sitio y `off` la desactiva). Se quedan los más recientes.
mod disk {
    use super::BakedMaps;
    use std::path::{Path, PathBuf};

    const MAGIC: &[u8; 8] = b"MEBAKE01";
    /// Archivos que se conservan (cada uno pesa ~30 MB a 1024 px).
    const FILES: usize = 8;

    pub fn dir() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        match std::env::var_os("MODELEASY_BAKE_CACHE") {
            Some(v) if v == "off" => None,
            Some(v) if !v.is_empty() => Some(PathBuf::from(v)),
            _ => {
                let base = std::env::var_os("XDG_CACHE_HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
                Some(base.join("modeleasy").join("bake"))
            }
        }
    }

    fn file(dir: &Path, key: u64) -> PathBuf {
        dir.join(format!("{key:016x}.bin"))
    }

    pub fn load(dir: &Path, key: u64) -> Option<BakedMaps> {
        let path = file(dir, key);
        let maps = decode(&std::fs::read(&path).ok()?)?;
        // Que cuente como reciente al limpiar.
        let _ = std::fs::File::options()
            .append(true)
            .open(&path)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        Some(maps)
    }

    /// Guarda sin fallar: si no se puede escribir, simplemente no hay caché.
    pub fn store(dir: &Path, key: u64, maps: &BakedMaps) {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let tmp = dir.join(format!("{key:016x}.tmp{}", std::process::id()));
        if std::fs::write(&tmp, encode(maps)).is_err() || std::fs::rename(&tmp, file(dir, key)).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "bin"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        files.sort();
        for (_, old) in files.iter().rev().skip(FILES) {
            let _ = std::fs::remove_file(old);
        }
    }

    pub fn encode(m: &BakedMaps) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(m.size.to_le_bytes());
        for x in [m.distance, m.ao_distance, m.seconds] {
            out.extend(x.to_le_bytes());
        }
        out.push(m.normal.is_some() as u8 | (m.ao.is_some() as u8) << 1 | (m.color.is_some() as u8) << 2);
        out.extend(&m.state);
        let floats = m
            .normal
            .iter()
            .flatten()
            .flatten()
            .chain(m.ao.iter().flatten())
            .chain(m.color.iter().flatten().flatten());
        for x in floats {
            out.extend(x.to_le_bytes());
        }
        out
    }

    pub fn decode(b: &[u8]) -> Option<BakedMaps> {
        let rest = b.strip_prefix(MAGIC)?;
        let (head, rest) = rest.split_at_checked(4 + 24 + 1)?;
        let size = u32::from_le_bytes(head[0..4].try_into().ok()?);
        let f64_at = |i: usize| -> Option<f64> {
            Some(f64::from_le_bytes(head[4 + 8 * i..12 + 8 * i].try_into().ok()?))
        };
        let flags = head[28];
        let n = size as usize * size as usize;
        let (state, mut rest) = rest.split_at_checked(n)?;
        let mut floats = |count: usize| -> Option<Vec<f32>> {
            let (raw, tail) = rest.split_at_checked(count * 4)?;
            rest = tail;
            Some(raw.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
        };
        let triples = |v: Vec<f32>| v.as_chunks::<3>().0.to_vec();
        let normal = if flags & 1 != 0 { Some(triples(floats(n * 3)?)) } else { None };
        let ao = if flags & 2 != 0 { Some(floats(n)?) } else { None };
        let color = if flags & 4 != 0 { Some(triples(floats(n * 3)?)) } else { None };
        if !rest.is_empty() {
            return None;
        }
        Some(BakedMaps {
            size,
            normal,
            ao,
            color,
            state: state.to_vec(),
            distance: f64_at(0)?,
            ao_distance: f64_at(1)?,
            seconds: f64_at(2)?,
        })
    }
}

/// Informe del horneado de un objeto (o del de su original si es una
/// instancia), con avisos sobre sus UV; None si no tiene bake.
pub fn report(doc: &Document, scene: &EvaluatedScene, index: usize) -> Option<Result<String, String>> {
    let source = scene.objects.iter().find(|o| o.index == index)?.mesh_source;
    doc.objects[source].baking()?;
    Some(bake_object(doc, scene, source, None).map(|maps| {
        let mut s = format!("{} en {:.2} s", maps.summary(), maps.seconds);
        let mesh = &scene.objects.iter().find(|o| o.index == source).expect("evaluado").mesh;
        if let Some(st) = crate::uv::uv_stats(mesh) {
            if !st.in_unit {
                s += "\n  ! hay UV fuera de [0, 1]: esa parte no se hornea (usa uv con mode unwrap)";
            } else if st.overlap > 0.005 {
                s += &format!(
                    "\n  ! el {:.0} % de la UV se solapa: esas caras comparten píxeles (usa uv con mode unwrap)",
                    st.overlap * 100.0
                );
            }
        }
        s
    }))
}

fn hash01(i: usize) -> f64 {
    let mut h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 31;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 29;
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Resultado de un píxel.
#[derive(Clone, Copy, Default)]
struct Texel {
    state: u8,
    normal: [f32; 3],
    ao: f32,
    color: [f32; 3],
}

/// Muestras por lado de cada píxel horneado (antialiasing).
const SUB: usize = 2;

fn compute(
    doc: &Document,
    scene: &EvaluatedScene,
    index: usize,
    bake: &Bake,
    size: u32,
) -> Result<BakedMaps, String> {
    let start = std::time::Instant::now();
    let low = scene.objects.iter().find(|o| o.index == index).ok_or("objeto sin evaluar")?;
    if low.mesh.is_empty() {
        return Err("el objeto no tiene malla".into());
    }
    if low.mesh.faces.iter().any(|f| f.uvs().is_none()) {
        return Err("necesita UV en todas las caras (op uv con mode unwrap)".into());
    }
    let (want_normal, want_ao, want_color) =
        (bake.has(BakeMap::Normal), bake.has(BakeMap::Ao), bake.has(BakeMap::Color));

    // La malla baja en el mundo, con sus normales y tangentes por vértice.
    let tm = build_trimesh(&low.mesh, low.smooth_angle);
    let tan = tangents(&tm);
    let world = low.world;
    let mirrored = world.determinant() < 0.0;
    let tng: Vec<(DVec3, f64)> = tan
        .iter()
        .map(|t| {
            let v = world.transform_vector3(DVec3::new(t[0] as f64, t[1] as f64, t[2] as f64));
            (v.normalize_or_zero(), if mirrored { -t[3] as f64 } else { t[3] as f64 })
        })
        .collect();

    // Superficies: la de origen (from o el propio objeto) y la propia, para
    // el color de los píxeles sin impacto.
    let mut textures = HashMap::new();
    let groups = &bake.match_groups;
    let mut own = Surface::default();
    own.add(doc, low, want_color, groups, &mut textures);
    let mut sources = Surface::default();
    for name in &bake.from {
        let o = scene.get(name).ok_or_else(|| format!("no existe '{name}'"))?;
        sources.add(doc, o, want_color, groups, &mut textures);
    }
    let self_bake = bake.from.is_empty();
    let src = if self_bake { &own } else { &sources };
    if src.tris.is_empty() {
        return Err("la superficie de origen está vacía".into());
    }
    // Lo que añade una op ao con texture: otros objetos que tapan, su fuerza
    // y sus caras (las demás quedan a 1).
    let strength = bake.ao_texture.as_ref().map_or(1.0, |a| a.strength) as f32;
    let ao_faces = match &bake.ao_texture {
        Some(a) => Some(crate::select::select_required(&low.mesh, &a.select)?),
        None => None,
    };
    let mut extra = Surface::default();
    if let Some(a) = bake.ao_texture.as_ref().filter(|_| want_ao) {
        for name in &a.objects {
            let o = scene.get(name).ok_or_else(|| format!("no existe '{name}'"))?;
            extra.add(doc, o, false, &[], &mut textures);
        }
    }
    // Un árbol por grupo de match (sin match, uno con todo): la superficie
    // de origen que ve cada triángulo bajo y lo que le tapa.
    let group_count = if self_bake { 1 } else { groups.len() + 1 };
    let low_group: Vec<u32> = if self_bake { vec![0; tm.indices.len()] } else { own.group.clone() };
    let targets: Vec<Target> = (0..group_count as u32)
        .map(|g| Target::new(src, (group_count > 1).then_some(g), &extra.tris))
        .collect();

    let bbox = |s: &Surface| {
        s.tris
            .iter()
            .flatten()
            .fold((DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)), |(lo, hi), p| {
                (lo.min(*p), hi.max(*p))
            })
    };
    let (lo, hi) = bbox(&own);
    let diag = (hi - lo).length().max(1e-9);
    let distance = if bake.distance > 0.0 { bake.distance } else { diag * 0.05 };
    let ao_distance = if bake.ao_distance > 0.0 {
        bake.ao_distance
    } else {
        let (lo, hi) = bbox(src);
        (hi - lo).length().max(1e-9) * 0.25
    };
    let eps = diag * 1e-5;
    let rays = Rays::new(scene, low, &tm, bake, distance, eps)?;

    // Antialiasing: cada píxel junta SUB × SUB muestras. `owner` dice qué
    // triángulo cubre cada muestra (su centro dentro del triángulo en UV).
    let n = size as usize;
    let ns = n * SUB;
    let mut owner = vec![u32::MAX; ns * ns];
    let uv_px = |i: u32| -> [f64; 2] {
        let uv = tm.uvs[i as usize];
        [uv[0] as f64 * ns as f64, (1.0 - uv[1] as f64) * ns as f64]
    };
    for (t, idx) in tm.indices.iter().enumerate() {
        let [a, b, c] = idx.map(uv_px);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = (a[0].min(b[0]).min(c[0]).floor().max(0.0)) as usize;
        let x1 = (a[0].max(b[0]).max(c[0]).ceil().min(ns as f64)) as usize;
        let y0 = (a[1].min(b[1]).min(c[1]).floor().max(0.0)) as usize;
        let y1 = (a[1].max(b[1]).max(c[1]).ceil().min(ns as f64)) as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let w = barycentric([x as f64 + 0.5, y as f64 + 0.5], a, b, c, area);
                if w.iter().all(|w| *w >= -1e-7) {
                    owner[y * ns + x] = t as u32;
                }
            }
        }
    }

    // Las direcciones de oclusión se reparten entre las muestras de cada
    // píxel: el antialiasing no multiplica los rayos de AO.
    let dirs = hemisphere(bake.samples() as usize);
    let subsets: Vec<Vec<DVec3>> = (0..SUB * SUB)
        .map(|k| {
            if dirs.len() < SUB * SUB {
                dirs.clone()
            } else {
                dirs.iter().skip(k).step_by(SUB * SUB).copied().collect()
            }
        })
        .collect();
    // Una muestra: `i` en la rejilla de muestras, `k` su lugar dentro del píxel.
    let shade_sample = |i: usize, k: usize| -> Option<Texel> {
        let t = owner[i];
        if t == u32::MAX {
            return None;
        }
        let dirs = &subsets[k];
        let idx = tm.indices[t as usize];
        let w = barycentric(
            [(i % ns) as f64 + 0.5, (i / ns) as f64 + 0.5],
            uv_px(idx[0]),
            uv_px(idx[1]),
            uv_px(idx[2]),
            {
                let [a, b, c] = idx.map(uv_px);
                (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
            },
        );
        let nn = (0..3).map(|k| rays.nrm[idx[k] as usize] * w[k]).sum::<DVec3>().normalize_or_zero();
        let target = &targets[low_group[t as usize] as usize];
        // En la superficie propia, el triángulo del píxel tiene el mismo índice.
        let own_hit = (t as usize, w);
        let found = if self_bake {
            Some(own_hit)
        } else {
            // Desde fuera (la jaula) hacia dentro: la primera superficie que
            // encuentra es la que se ve, aunque haya piezas que se atraviesan
            // (pernos, aros).
            let (origin, dir, reach) = rays.ray(idx, w);
            target.closest(origin, dir, reach)
        };
        let mut out = Texel {
            state: if found.is_some() { HIT } else { MISS },
            normal: [0.0, 0.0, 1.0],
            ao: 1.0,
            color: [1.0; 3],
        };
        if want_color {
            out.color = match found {
                Some((st, b)) => src.color_at(st, b),
                None => own.color_at(own_hit.0, own_hit.1),
            };
        }
        let Some((st, b)) = found else {
            return Some(out);
        };
        let hn = src.normal_at(st, b);
        if want_normal {
            let tw: DVec3 = (0..3).map(|k| tng[idx[k] as usize].0 * w[k]).sum();
            let sign = tng[idx[0] as usize].1;
            let tt = (tw - nn * nn.dot(tw)).normalize_or_zero();
            if tt != DVec3::ZERO && nn != DVec3::ZERO {
                let bb = nn.cross(tt) * sign;
                let v = DVec3::new(hn.dot(tt), hn.dot(bb), hn.dot(nn)).normalize_or_zero();
                if v != DVec3::ZERO {
                    out.normal = v.as_vec3().to_array();
                }
            }
        }
        if want_ao && ao_faces.as_ref().is_none_or(|m| m[tm.tri_face[t as usize] as usize]) {
            let q: DVec3 = (0..3).map(|k| src.tris[st][k] * b[k]).sum();
            let mut gn = src.geometric_normal(st);
            if gn.dot(hn) < 0.0 {
                gn = -gn;
            }
            let origin = q + gn * eps;
            let (s1, s2) = hn.any_orthonormal_pair();
            // Cada píxel gira las direcciones al azar: ruido fino en vez de bandas.
            let (sin, cos) = (hash01(i * SUB * SUB + k) * std::f64::consts::TAU).sin_cos();
            let hits = dirs
                .iter()
                .filter(|d| {
                    let (x, y) = (d.x * cos - d.y * sin, d.x * sin + d.y * cos);
                    let mut dir = s1 * x + s2 * y + hn * d.z;
                    let below = dir.dot(gn);
                    if below < 0.0 {
                        dir -= gn * (2.0 * below);
                    }
                    target.ao().occluded(origin, dir, ao_distance, None)
                })
                .count();
            out.ao = 1.0 - strength * hits as f32 / dirs.len() as f32;
        }
        Some(out)
    };
    // El píxel: la media de las muestras que caen en alguna cara.
    let shade_texel = |i: usize| -> Texel {
        let (x, y) = (i % n, i / n);
        let mut acc = Texel::default();
        let (mut count, mut hits) = (0.0f32, 0.0f32);
        for k in 0..SUB * SUB {
            let (sx, sy) = (x * SUB + k % SUB, y * SUB + k / SUB);
            let Some(t) = shade_sample(sy * ns + sx, k) else {
                continue;
            };
            count += 1.0;
            if t.state == HIT {
                hits += 1.0;
                for c in 0..3 {
                    acc.normal[c] += t.normal[c];
                }
                acc.ao += t.ao;
            }
            for c in 0..3 {
                acc.color[c] += t.color[c];
            }
        }
        if count == 0.0 {
            return Texel::default();
        }
        if hits == 0.0 {
            return Texel {
                state: MISS,
                normal: [0.0, 0.0, 1.0],
                ao: 1.0,
                color: acc.color.map(|c| c / count),
            };
        }
        Texel {
            state: HIT,
            normal: normalize3(acc.normal),
            ao: acc.ao / hits,
            color: acc.color.map(|c| c / count),
        }
    };

    let mut texels = vec![Texel::default(); n * n];
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(32);
    let rows_per = n.div_ceil(threads * 4).max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let chunks: Vec<Mutex<&mut [Texel]>> = texels.chunks_mut(rows_per * n).map(Mutex::new).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(chunk) = chunks.get(c) else { break };
                let mut chunk = chunk.lock().unwrap_or_else(|e| e.into_inner());
                let base = c * rows_per * n;
                for (k, texel) in chunk.iter_mut().enumerate() {
                    *texel = shade_texel(base + k);
                }
            });
        }
    });
    drop(chunks);

    dilate(&mut texels, n, (n / 64).max(2));
    Ok(BakedMaps {
        size,
        normal: want_normal.then(|| texels.iter().map(|t| t.normal).collect()),
        ao: want_ao.then(|| texels.iter().map(|t| t.ao).collect()),
        color: want_color.then(|| texels.iter().map(|t| t.color).collect()),
        state: texels.iter().map(|t| t.state).collect(),
        distance,
        ao_distance,
        seconds: start.elapsed().as_secs_f64(),
    })
}

/// La superficie de origen que ve un grupo de `match` (o toda, sin grupos):
/// su árbol, el índice de cada triángulo suyo en la superficie de origen y
/// el árbol de la oclusión si otros objetos también tapan.
struct Target {
    bvh: Bvh,
    map: Option<Vec<usize>>,
    ao: Option<Bvh>,
}

impl Target {
    fn new(src: &Surface, group: Option<u32>, extra: &[[DVec3; 3]]) -> Target {
        let map: Option<Vec<usize>> =
            group.map(|g| (0..src.tris.len()).filter(|&t| src.group[t] == g).collect());
        let tris: Vec<[DVec3; 3]> = match &map {
            Some(m) => m.iter().map(|&t| src.tris[t]).collect(),
            None => src.tris.clone(),
        };
        let ao = (!extra.is_empty()).then(|| Bvh::from_triangles(&[tris.as_slice(), extra].concat()));
        Target { bvh: Bvh::from_triangles(&tris), map, ao }
    }

    /// Triángulo de la superficie de origen y coordenadas del primer impacto.
    fn closest(&self, origin: DVec3, dir: DVec3, reach: f64) -> Option<(usize, [f64; 3])> {
        let h = self.bvh.closest(origin, dir, reach)?;
        Some((self.map.as_ref().map_or(h.tri as usize, |m| m[h.tri as usize]), h.bary))
    }

    fn ao(&self) -> &Bvh {
        self.ao.as_ref().unwrap_or(&self.bvh)
    }
}

/// De dónde salen los rayos que buscan la superficie de origen.
struct Rays {
    /// Posición y normal (suave) de cada vértice de la triangulación, en el mundo.
    pos: Vec<DVec3>,
    nrm: Vec<DVec3>,
    /// La jaula en cada vértice de la triangulación (None: a `distance` por
    /// la normal interpolada).
    cage: Option<Vec<DVec3>>,
    distance: f64,
    eps: f64,
}

impl Rays {
    fn new(
        scene: &EvaluatedScene,
        low: &EvaluatedObject,
        tm: &crate::trimesh::TriMesh,
        bake: &Bake,
        distance: f64,
        eps: f64,
    ) -> Result<Rays, String> {
        let world = low.world;
        let normal_m = DMat3::from_mat4(world).inverse().transpose();
        let pos: Vec<DVec3> = tm
            .positions
            .iter()
            .map(|p| world.transform_point3(glam::Vec3::from(*p).as_dvec3()))
            .collect();
        let nrm: Vec<DVec3> = tm
            .normals
            .iter()
            .map(|n| (normal_m * glam::Vec3::from(*n).as_dvec3()).normalize_or_zero())
            .collect();
        // Lo retocado a mano: distancia de cada vértice de la triangulación.
        let extra = bake.cage_offsets.as_ref().map(|c| {
            let per_vertex = crate::surface::cage_offsets(&low.mesh, Some(c));
            tm.source.iter().map(|&v| per_vertex[v as usize]).collect::<Vec<f64>>()
        });
        let reach = |i: usize| (distance + extra.as_ref().map_or(0.0, |e| e[i])).max(distance * 0.02).max(eps * 4.0);
        let cage = match bake.cage_object() {
            _ if bake.cage.is_empty() => extra.as_ref().map(|_| {
                (0..pos.len()).map(|i| pos[i] + nrm[i] * reach(i)).collect()
            }),
            Some(name) => {
                let c = scene.get(name).ok_or_else(|| format!("no existe la jaula '{name}'"))?;
                if !same_topology(&low.mesh, &c.mesh) {
                    return Err(format!("la jaula '{name}' no tiene la misma topología"));
                }
                Some(
                    tm.source
                        .iter()
                        .map(|&v| c.world.transform_point3(c.mesh.positions[v as usize]))
                        .collect(),
                )
            }
            None => {
                // Inflada por la normal media de cada vértice: las caras que
                // comparten un vértice comparten su punto de la jaula.
                let avg = averaged_normals(&low.mesh);
                Some(
                    tm.source
                        .iter()
                        .enumerate()
                        .map(|(i, &v)| {
                            let n = normal_m * avg[v as usize];
                            pos[i] + n.normalize_or_zero() * (avg[v as usize].length() * reach(i))
                        })
                        .collect(),
                )
            }
        };
        Ok(Rays { pos, nrm, cage, distance, eps })
    }

    /// Origen, dirección y alcance del rayo del punto `w` del triángulo `idx`.
    fn ray(&self, idx: [u32; 3], w: [f64; 3]) -> (DVec3, DVec3, f64) {
        let at = |v: &[DVec3]| -> DVec3 { (0..3).map(|k| v[idx[k] as usize] * w[k]).sum() };
        let p = at(&self.pos);
        if let Some(cage) = &self.cage {
            let c = at(cage);
            let d = p - c;
            let len = d.length();
            if len > self.eps {
                // De la jaula a la superficie y `distance` más allá.
                return (c, d / len, len + self.distance);
            }
        }
        let n = at(&self.nrm).normalize_or_zero();
        (p + n * self.distance, -n, self.distance * 2.0)
    }
}

/// La jaula de `bake` del objeto `index` para dibujarla: un punto por
/// vértice de su malla, en el mundo (sin `cage` vacío, por la normal media del
/// vértice: la de verdad se parte en las aristas duras). None si no hornea
/// desde otros objetos o la jaula es un objeto.
pub fn cage_preview(doc: &Document, scene: &EvaluatedScene, index: usize) -> Option<Vec<DVec3>> {
    let o = scene.objects.iter().find(|o| o.index == index)?;
    let bake = doc.objects[o.mesh_source].bake.as_ref().filter(|b| !b.from.is_empty() && b.cage_object().is_none())?;
    let world: Vec<DVec3> = o.mesh.positions.iter().map(|p| o.world.transform_point3(*p)).collect();
    let lo = world.iter().copied().fold(DVec3::splat(f64::INFINITY), DVec3::min);
    let hi = world.iter().copied().fold(DVec3::splat(f64::NEG_INFINITY), DVec3::max);
    let diag = (hi - lo).length().max(1e-9);
    let distance = if bake.distance > 0.0 { bake.distance } else { diag * 0.05 };
    let extra = crate::surface::cage_offsets(&o.mesh, bake.cage_offsets.as_ref());
    let dirs = if bake.cage == Bake::SMOOTH_CAGE { averaged_normals(&o.mesh) } else { crate::surface::vertex_normals(&o.mesh) };
    let normal_m = DMat3::from_mat4(o.world).inverse().transpose();
    Some(
        world
            .iter()
            .enumerate()
            .map(|(v, p)| {
                let reach = (distance + extra[v]).max(distance * 0.02);
                *p + (normal_m * dirs[v]).normalize_or_zero() * dirs[v].length() * reach
            })
            .collect(),
    )
}

/// Desplazamiento de cada vértice de la malla para la jaula `smooth`: la
/// media de las normales de sus caras (por el ángulo de cada esquina, sin
/// cortes en las aristas duras), alargada para que ninguna de esas caras
/// quede a menos de 1 (en la esquina de un cubo, √3; como mucho 4).
fn averaged_normals(mesh: &Mesh) -> Vec<DVec3> {
    let mut acc = vec![DVec3::ZERO; mesh.positions.len()];
    let normals: Vec<DVec3> = mesh
        .faces
        .iter()
        .enumerate()
        .map(|(fi, f)| {
            let n = mesh.face_normal(fi);
            for (v, angle) in f.all_verts().zip(crate::trimesh::corner_angles(mesh, fi)) {
                acc[v as usize] += n * angle;
            }
            n
        })
        .collect();
    let avg: Vec<DVec3> = acc.into_iter().map(DVec3::normalize_or_zero).collect();
    let mut closest = vec![1.0f64; avg.len()];
    for (f, n) in mesh.faces.iter().zip(&normals) {
        for v in f.all_verts() {
            closest[v as usize] = closest[v as usize].min(avg[v as usize].dot(*n));
        }
    }
    avg.iter().zip(closest).map(|(a, c)| *a / c.max(0.25)).collect()
}

/// Pesos de `p` respecto al triángulo (a, b, c) de área con signo `area`.
fn barycentric(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2], area: f64) -> [f64; 3] {
    let w0 = ((b[0] - p[0]) * (c[1] - p[1]) - (b[1] - p[1]) * (c[0] - p[0])) / area;
    let w1 = ((c[0] - p[0]) * (a[1] - p[1]) - (c[1] - p[1]) * (a[0] - p[0])) / area;
    [w0, w1, 1.0 - w0 - w1]
}

/// Extiende los píxeles de las caras `passes` píxeles hacia fuera con la
/// media de sus vecinos.
fn dilate(texels: &mut [Texel], n: usize, passes: usize) {
    for _ in 0..passes {
        let snapshot = texels.to_vec();
        let mut changed = false;
        for y in 0..n {
            for x in 0..n {
                let i = y * n + x;
                if snapshot[i].state != EMPTY {
                    continue;
                }
                let mut acc = Texel::default();
                let mut count = 0.0f32;
                for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= n as i64 || ny >= n as i64 {
                        continue;
                    }
                    let s = &snapshot[ny as usize * n + nx as usize];
                    if s.state == EMPTY {
                        continue;
                    }
                    for k in 0..3 {
                        acc.normal[k] += s.normal[k];
                        acc.color[k] += s.color[k];
                    }
                    acc.ao += s.ao;
                    count += 1.0;
                }
                if count > 0.0 {
                    texels[i] = Texel {
                        state: PADDING,
                        normal: normalize3(acc.normal.map(|v| v / count)),
                        ao: acc.ao / count,
                        color: acc.color.map(|v| v / count),
                    };
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(json: &str) -> (Document, EvaluatedScene) {
        let doc = Document::from_json(json).unwrap();
        let scene = crate::evaluate(&doc).unwrap();
        (doc, scene)
    }

    /// Un cubo bajo y, encima, el mismo cubo con las aristas redondeadas.
    const PAIR: &str = r#"{"name": "x", "objects": [
        {"name": "bajo", "smooth_angle": 180, "bake": {"from": ["alto"], "size": 128, "samples": 16},
         "ops": [{"op": "cube"}, {"op": "uv", "mode": "unwrap"}]},
        {"name": "alto", "visible": false, "smooth_angle": 40,
         "ops": [{"op": "cube"}, {"op": "bevel", "amount": 0.1, "segments": 4}]}]}"#;

    #[test]
    fn disk_cache_round_trips_and_keeps_the_newest() {
        let maps = BakedMaps {
            size: 2,
            normal: Some(vec![[0.0, 0.0, 1.0], [0.5, -0.25, 0.8], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]),
            ao: None,
            color: Some(vec![[0.1, 0.2, 0.3]; 4]),
            state: vec![HIT, MISS, PADDING, EMPTY],
            distance: 0.05,
            ao_distance: 0.0,
            seconds: 1.5,
        };
        let bytes = disk::encode(&maps);
        let back = disk::decode(&bytes).unwrap();
        assert_eq!(
            (back.normal, back.ao, back.color, back.state),
            (maps.normal.clone(), None, maps.color.clone(), maps.state.clone())
        );
        assert_eq!((back.size, back.distance, back.seconds), (2, 0.05, 1.5));
        assert!(disk::decode(&bytes[..bytes.len() - 1]).is_none());

        let dir = std::env::temp_dir().join(format!("modeleasy-bake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for key in 0..10u64 {
            disk::store(&dir, key, &maps);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(disk::load(&dir, 9).is_some());
        assert!(disk::load(&dir, 0).is_none(), "los más viejos se borran");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 8);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bakes_normals_of_the_high_surface() {
        let (doc, scene) = scene(PAIR);
        let maps = bake_object(&doc, &scene, 0, None).unwrap();
        assert_eq!(maps.size, 128);
        assert!(maps.misses() < 0.001, "{}", maps.summary());
        assert!(maps.coverage() > 0.4, "{}", maps.summary());
        let normal = maps.normal.as_ref().unwrap();
        let ao = maps.ao.as_ref().unwrap();
        // Con la malla baja suave (normales en diagonal en las esquinas), el
        // centro de cada cara del cubo alto es plano: el mapa dice que la
        // normal es la de la cara, apartándose de la interpolada; en conjunto,
        // las normales miran hacia fuera (z > 0) y unas cuantas se tuercen.
        let inside: Vec<usize> = (0..maps.state.len()).filter(|i| maps.state[*i] == HIT).collect();
        assert!(inside.iter().all(|&i| normal[i][2] > 0.2));
        let bent = inside.iter().filter(|&&i| normal[i][2] < 0.95).count();
        assert!(bent > inside.len() / 4, "{bent} de {}", inside.len());
        // Un cubo suelto no se tapa a sí mismo (salvo algún píxel en las
        // esquinas del bisel, que sobresalen un poco).
        let dark = inside.iter().filter(|&&i| ao[i] < 0.97).count();
        assert!(dark * 100 < inside.len(), "{dark} de {}", inside.len());
        // La misma escena se recuerda.
        let again = bake_object(&doc, &scene, 0, None).unwrap();
        assert!(Arc::ptr_eq(&maps, &again));
        // Con una distancia ridícula no encuentra las esquinas redondeadas.
        let short = PAIR.replace(r#""samples": 16"#, r#""samples": 16, "distance": 0.001"#);
        let (doc, scene) = self::scene(&short);
        let maps = bake_object(&doc, &scene, 0, None).unwrap();
        assert!(maps.misses() > 0.05, "{}", maps.summary());
        assert!(maps.summary().contains("sube distance"));
    }

    #[test]
    fn edges_are_antialiased() {
        // Un plano alto partido en diagonal en dos colores: los píxeles del
        // borde mezclan los dos (antialiasing), no saltan de uno a otro.
        let (doc, scene) = scene(
            r##"{"name": "x", "materials": [{"name": "rojo", "color": "#ff0000"}, {"name": "azul", "color": "#0000ff"}],
            "objects": [
            {"name": "bajo", "bake": {"from": ["alto"], "size": 64, "maps": ["color"]},
             "ops": [{"op": "plane"}, {"op": "uv", "mode": "unwrap"}]},
            {"name": "alto", "visible": false, "material": "rojo", "ops": [{"op": "plane"},
                {"op": "bisect", "origin": [0.05, 0, 0], "normal": [1, 0, 0.37]},
                {"op": "material", "name": "azul", "select": {"min": [0.1, null, null]}}]}]}"##,
        );
        let maps = bake_object(&doc, &scene, 0, None).unwrap();
        let color = maps.color.as_ref().unwrap();
        let hit: Vec<usize> = (0..color.len()).filter(|&i| maps.state[i] == HIT).collect();
        let mixed = hit.iter().filter(|&&i| color[i][0] > 0.1 && color[i][2] > 0.1).count();
        let pure = hit.iter().filter(|&&i| color[i][0] < 0.01 || color[i][2] < 0.01).count();
        assert!(mixed >= 30, "{mixed} mezclados de {}", hit.len());
        assert!(pure > hit.len() * 3 / 4, "{pure} de {}", hit.len());
    }

    #[test]
    fn flat_surfaces_bake_flat_normals() {
        // Bajo y alto iguales y planos: el mapa es (0, 0, 1) en todas partes.
        let (doc, scene) = scene(
            r#"{"name": "x", "objects": [
            {"name": "bajo", "bake": {"from": ["alto"], "size": 64, "maps": ["normal"]},
             "ops": [{"op": "cube", "size": [2, 1, 1]}, {"op": "uv", "mode": "unwrap"}]},
            {"name": "alto", "ops": [{"op": "cube", "size": [2, 1, 1], "segments": [4, 2, 2]}]}]}"#,
        );
        let maps = bake_object(&doc, &scene, 0, None).unwrap();
        let normal = maps.normal.as_ref().unwrap();
        for i in 0..normal.len() {
            if maps.state[i] == HIT {
                assert!(normal[i][2] > 0.999, "{:?}", normal[i]);
            }
        }
        assert!(maps.ao.is_none() && maps.color.is_none());
    }

    #[test]
    fn self_bake_darkens_corners_and_copies_color() {
        // Una L: el rincón interior se tapa; el color por vértice pasa a la textura.
        let (doc, scene) = scene(
            r##"{"name": "x", "objects": [
            {"name": "ele", "bake": {"maps": ["ao", "color"], "size": 128, "samples": 32},
             "ops": [{"op": "cube", "size": [2, 0.2, 1], "center": [0, 0.1, 0]},
                     {"op": "cube", "size": [0.2, 1, 1], "center": [-0.9, 0.7, 0]},
                     {"op": "boolean", "operation": "union"},
                     {"op": "paint", "color": "#ff0000"},
                     {"op": "uv", "mode": "unwrap"}]}]}"##,
        );
        let maps = bake_object(&doc, &scene, 0, None).unwrap();
        let ao = maps.ao.as_ref().unwrap();
        let color = maps.color.as_ref().unwrap();
        let inside: Vec<usize> = (0..maps.state.len()).filter(|i| maps.state[*i] == HIT).collect();
        let darkest = inside.iter().map(|&i| ao[i]).fold(1.0f32, f32::min);
        let open = inside.iter().filter(|&&i| ao[i] > 0.99).count();
        assert!(darkest < 0.7 && open > inside.len() / 3, "{darkest} {open}");
        // Rojo por el gris por defecto del material.
        let gray = Color::GRAY.linear();
        assert!(inside.iter().all(|&i| (color[i][0] - gray[0]).abs() < 1e-3 && color[i][1] < 1e-3));
        assert_eq!(maps.misses(), 0.0);
    }

    #[test]
    fn ao_op_with_texture_bakes_per_pixel() {
        // Un cubo sobre un suelo: con texture la op no pinta vértices, hornea
        // la oclusión; el suelo (objects) oscurece la base de los lados, y la
        // fuerza y la selección se respetan.
        let json = |strength: f64, select: &str| {
            format!(
                r#"{{"name": "x", "objects": [
                {{"name": "caja", "ops": [{{"op": "cube", "center": [0, 0.5, 0]}}, {{"op": "uv", "mode": "unwrap"}},
                  {{"op": "ao", "texture": true, "samples": 32, "strength": {strength}, "objects": ["suelo"]{select}}}]}},
                {{"name": "suelo", "ops": [{{"op": "plane", "size": [6, 6]}}]}}]}}"#
            )
        };
        let (doc, sc) = scene(&json(1.0, ""));
        let caja = sc.get("caja").unwrap();
        assert!(!caja.mesh.has_color(), "texture no pinta los vértices");
        let bake = doc.objects[0].baking().unwrap();
        assert_eq!((bake.maps(), bake.samples), (vec![BakeMap::Ao], 32));
        let maps = bake_object(&doc, &sc, 0, None).unwrap();
        let ao = maps.ao.as_ref().unwrap();
        let inside: Vec<usize> = (0..maps.state.len()).filter(|i| maps.state[*i] == HIT).collect();
        let darkest = inside.iter().map(|&i| ao[i]).fold(1.0f32, f32::min);
        assert!(darkest < 0.6, "{darkest}");
        // Sin el suelo, un cubo solo no se tapa a sí mismo.
        let (doc2, scene2) = scene(&json(1.0, "").replace(r#", "objects": ["suelo"]"#, ""));
        let alone = bake_object(&doc2, &scene2, 0, None).unwrap();
        // La oclusión más oscura de los píxeles de las caras.
        let lowest = |m: &BakedMaps| {
            m.ao.as_ref()
                .unwrap()
                .iter()
                .zip(&m.state)
                .filter(|(_, s)| **s == HIT)
                .map(|(a, _)| *a)
                .fold(1.0f32, f32::min)
        };
        assert!(lowest(&alone) > 0.999, "{}", lowest(&alone));
        // Fuerza 0.5: nada por debajo de 0.5; solo top: la textura queda casi en blanco.
        let (doc3, sc3) = scene(&json(0.5, ""));
        let half = bake_object(&doc3, &sc3, 0, None).unwrap();
        let expected = 1.0 - (1.0 - darkest) / 2.0;
        assert!((lowest(&half) - expected).abs() < 0.05, "{} {expected}", lowest(&half));
        let (doc4, sc4) = scene(&json(1.0, r#", "select": "top""#));
        let top = bake_object(&doc4, &sc4, 0, None).unwrap();
        assert!(lowest(&top) > 0.999, "{}", lowest(&top));
        // En el .glb va como un bake (lo comprueba glb.rs); en la escena, solo una.
        let mut two = doc.clone();
        let op = two.objects[0].ops[2].clone();
        two.objects[0].ops.push(op);
        assert!(crate::evaluate(&two).unwrap_err().contains("solo puede haber una op ao con texture"));
    }

    #[test]
    fn smooth_cage_shares_rays_across_hard_edges() {
        // Un cubo de aristas duras: sin jaula, cada cara lanza su rayo por su
        // normal y las tres caras de una esquina miran a sitios distintos (las
        // costuras del mapa); con smooth, todas salen del mismo punto de la
        // jaula, en la diagonal.
        let json = |cage: &str| {
            format!(
                r#"{{"name": "x", "objects": [
                {{"name": "bajo", "bake": {{"from": ["alto"], "size": 64{cage}}},
                 "ops": [{{"op": "cube"}}, {{"op": "uv", "mode": "unwrap"}}]}},
                {{"name": "alto", "visible": false, "ops": [{{"op": "cube", "size": [1.1, 1.1, 1.1]}}]}}]}}"#
            )
        };
        for (cage, shared) in [("", false), (r#", "cage": "smooth""#, true)] {
            let (doc, scene) = scene(&json(cage));
            let low = scene.get("bajo").unwrap();
            let tm = build_trimesh(&low.mesh, low.smooth_angle);
            let rays = Rays::new(&scene, low, &tm, doc.objects[0].bake.as_ref().unwrap(), 0.1, 1e-6).unwrap();
            let mut by_vertex: HashMap<u32, Vec<(DVec3, DVec3)>> = HashMap::new();
            for idx in &tm.indices {
                for k in 0..3 {
                    let mut w = [0.0; 3];
                    w[k] = 1.0;
                    let (origin, dir, reach) = rays.ray(*idx, w);
                    let len = if shared { 0.1 * 3f64.sqrt() } else { 0.1 };
                    assert!((reach - len - 0.1).abs() < 1e-9, "{reach}");
                    by_vertex.entry(tm.source[idx[k] as usize]).or_default().push((origin, dir));
                }
            }
            assert_eq!(by_vertex.len(), 8);
            for (v, list) in &by_vertex {
                let same =
                    list.iter().all(|r| r.0.distance(list[0].0) < 1e-9 && r.1.distance(list[0].1) < 1e-9);
                assert_eq!(same, shared, "{cage}");
                if shared {
                    let corner = low.mesh.positions[*v as usize];
                    assert!(list[0].1.distance(-corner.normalize()) < 1e-9, "{:?}", list[0].1);
                    // A 0.1 de las tres caras.
                    assert!(list[0].0.distance(corner + corner.signum() * 0.1) < 1e-9, "{:?}", list[0].0);
                }
            }
            // Y hornea sin perder superficie.
            let maps = bake_object(&doc, &scene, 0, None).unwrap();
            assert!(maps.misses() < 0.001, "{cage}: {}", maps.summary());
        }
        // Con el cubo redondeado, la jaula suave también lo encuentra todo.
        let (doc, scene) = scene(&PAIR.replace(r#""samples": 16"#, r#""samples": 16, "cage": "smooth""#));
        let maps = bake_object(&doc, &scene, 0, None).unwrap();
        assert!(maps.misses() < 0.001, "{}", maps.summary());
        let normal = maps.normal.as_ref().unwrap();
        assert!((0..normal.len()).filter(|&i| maps.state[i] == HIT).all(|i| normal[i][2] > 0.2));
    }

    #[test]
    fn cage_object_aims_the_rays() {
        // La jaula es una instancia del plano bajo subida 0.5 y movida 0.5 en
        // X: los rayos van en diagonal y el alto (rojo a la izquierda de x = 0,
        // azul a la derecha), a 0.25 de altura, se ve 0.25 a la derecha.
        let json = |extra: &str| {
            format!(
                r##"{{"name": "x", "materials": [{{"name": "rojo", "color": "#ff0000"}}, {{"name": "azul", "color": "#0000ff"}}],
                "objects": [
                {{"name": "bajo", "bake": {{"from": ["alto"], "size": 64, "maps": ["color"]{extra}}},
                 "ops": [{{"op": "plane", "size": [2, 2]}}, {{"op": "uv", "mode": "unwrap"}}]}},
                {{"name": "jaula", "instance_of": "bajo", "visible": false, "position": [0.5, 0.5, 0]}},
                {{"name": "alto", "visible": false, "material": "rojo", "position": [0, 0.25, 0],
                 "ops": [{{"op": "plane", "size": [2, 2]}}, {{"op": "bisect", "origin": [0, 0, 0], "normal": [1, 0, 0]}},
                         {{"op": "material", "name": "azul", "select": {{"min": [0, null, null]}}}}]}}]}}"##
            )
        };
        let blue = |maps: &BakedMaps| {
            let color = maps.color.as_ref().unwrap();
            let hit: Vec<usize> = (0..color.len()).filter(|&i| maps.state[i] == HIT).collect();
            hit.iter().filter(|&&i| color[i][2] > 0.5).count() as f64 / hit.len() as f64
        };
        let (doc, sc) = scene(&json(r#", "distance": 0.3"#));
        let straight = bake_object(&doc, &sc, 0, None).unwrap();
        assert!(straight.misses() < 0.001, "{}", straight.summary());
        assert!((blue(&straight) - 0.5).abs() < 0.03, "{}", blue(&straight));
        let (doc, sc) = scene(&json(r#", "cage": "jaula""#));
        let aimed = bake_object(&doc, &sc, 0, None).unwrap();
        // El último cuarto de metro (1/8 del plano) apunta fuera del alto.
        assert!((aimed.misses() - 0.125).abs() < 0.03, "{}", aimed.summary());
        assert!((blue(&aimed) - 1.0 / 1.75).abs() < 0.03, "{}", blue(&aimed));
        // Mover la jaula cambia el horneado (no sale de la caché).
        let mut moved = doc.clone();
        moved.objects[1].position = [0.0, 0.5, 0.0];
        let sc = crate::evaluate(&moved).unwrap();
        let back = bake_object(&moved, &sc, 0, None).unwrap();
        assert!(back.misses() < 0.001 && (blue(&back) - 0.5).abs() < 0.03, "{}", back.summary());
    }

    #[test]
    fn cage_offsets_reach_further_where_painted() {
        // El alto está 0.3 por encima y distance es 0.1: sin retoque no se
        // encuentra; con la jaula subida 0.3 en la mitad x > 0, allí sí.
        let json = r#"{"name": "x", "objects": [
            {"name": "bajo", "bake": {"from": ["alto"], "size": 64, "maps": ["normal"], "distance": 0.1},
             "ops": [{"op": "plane", "size": [2, 2], "segments": [8, 8]}, {"op": "uv", "mode": "unwrap"}]},
            {"name": "alto", "visible": false, "position": [0, 0.3, 0], "ops": [{"op": "plane", "size": [2, 2]}]}]}"#;
        let (mut doc, sc) = scene(json);
        assert!(bake_object(&doc, &sc, 0, None).unwrap().misses() > 0.99);
        let mesh = &sc.objects[0].mesh;
        let offsets: Vec<f64> = mesh.positions.iter().map(|p| if p.x > 0.01 { 0.3 } else { 0.0 }).collect();
        doc.objects[0].bake.as_mut().unwrap().cage_offsets = crate::surface::cage_from(mesh, &offsets);
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let sc = crate::evaluate(&doc).unwrap();
        let maps = bake_object(&doc, &sc, 0, None).unwrap();
        // La mitad, menos la franja de transición entre x = 0 y la primera columna.
        assert!(maps.misses() > 0.5 && maps.misses() < 0.6, "{}", maps.summary());
        let report = crate::report::edits_report(&doc, &sc, "bajo").unwrap();
        assert!(report.contains("jaula retocada") && !report.contains('!'), "{report}");
        // Con una jaula objeto no vale.
        doc.objects[0].bake.as_mut().unwrap().cage = "alto".into();
        assert!(doc.validate().iter().any(|e| e.contains("cage_offsets")), "{:?}", doc.validate());
    }

    #[test]
    fn match_keeps_pieces_apart() {
        // Dos cubos a 5 cm con distance 0.2: sin grupos, la cara de cada uno
        // que mira al otro encuentra antes la del vecino (normal al revés); con
        // match, cada cubo bajo solo ve su alto.
        let json = |extra: &str| {
            format!(
                r#"{{"name": "x", "objects": [
                {{"name": "bajo", "bake": {{"from": ["a", "b"], "size": 128, "maps": ["normal", "ao"], "samples": 8,
                  "distance": 0.2{extra}}},
                 "ops": [{{"op": "cube", "tag": "a"}}, {{"op": "cube", "center": [1.05, 0, 0], "tag": "b"}},
                         {{"op": "uv", "mode": "unwrap"}}]}},
                {{"name": "a", "visible": false, "ops": [{{"op": "cube"}}]}},
                {{"name": "b", "visible": false, "ops": [{{"op": "cube", "center": [1.05, 0, 0]}}]}}]}}"#
            )
        };
        let flipped = |maps: &BakedMaps| {
            let n = maps.normal.as_ref().unwrap();
            (0..n.len()).filter(|&i| maps.state[i] == HIT && n[i][2] < 0.9).count()
        };
        let darkest = |maps: &BakedMaps| {
            let ao = maps.ao.as_ref().unwrap();
            (0..ao.len()).filter(|&i| maps.state[i] == HIT).map(|i| ao[i]).fold(1.0f32, f32::min)
        };
        let (doc, sc) = scene(&json(""));
        let mixed = bake_object(&doc, &sc, 0, None).unwrap();
        assert!(flipped(&mixed) > 100, "{}", flipped(&mixed));
        let (doc, sc) = scene(&json(r#", "match": ["a", "b"]"#));
        let apart = bake_object(&doc, &sc, 0, None).unwrap();
        assert_eq!(flipped(&apart), 0);
        assert!(apart.misses() < 0.001, "{}", apart.summary());
        // La oclusión también va por grupos: el vecino no tapa.
        assert!(darkest(&mixed) < 0.5 && darkest(&apart) > 0.99, "{} {}", darkest(&mixed), darkest(&apart));
        // Por etiqueta en el alto: un solo objeto con las dos piezas etiquetadas.
        let one = r#"{"name": "x", "objects": [
            {"name": "bajo", "bake": {"from": ["alto"], "size": 128, "maps": ["normal"], "distance": 0.2, "match": ["a", "b"]},
             "ops": [{"op": "cube", "tag": "a"}, {"op": "cube", "center": [1.05, 0, 0], "tag": "b"},
                     {"op": "uv", "mode": "unwrap"}]},
            {"name": "alto", "visible": false,
             "ops": [{"op": "cube", "tag": "a"}, {"op": "cube", "center": [1.05, 0, 0], "tag": "b"}]}]}"#;
        let (doc, sc) = scene(one);
        assert_eq!(flipped(&bake_object(&doc, &sc, 0, None).unwrap()), 0);
    }

    #[test]
    fn cage_and_match_are_checked() {
        let base = r#"{"name": "x", "objects": [
            {"name": "bajo", "bake": {"from": ["alto"], "size": 64CAGE},
             "ops": [{"op": "cube", "tag": "pieza"}, {"op": "uv", "mode": "unwrap"}]},
            {"name": "jaula", "instance_of": "bajo", "visible": false, "scale": [1.1, 1.1, 1.1]},
            {"name": "bola", "ops": [{"op": "sphere"}]},
            {"name": "alto", "visible": false, "ops": [{"op": "cube"}]}]}"#;
        let err = |extra: &str| {
            crate::evaluate(&Document::from_json(&base.replace("CAGE", extra)).unwrap()).unwrap_err()
        };
        assert!(err(r#", "cage": "bola""#).contains("misma topología"));
        assert!(
            err(r#", "match": ["otra"]"#).contains("ninguna cara de este objeto tiene la etiqueta 'otra'")
        );
        assert!(err(r#", "match": ["pieza"]"#).contains("'pieza' no es un objeto de from"));
        let invalid =
            |extra: &str| Document::from_json(&base.replace("CAGE", extra)).unwrap().validate().join(" ");
        assert!(invalid(r#", "cage": "nada""#).contains("no existe 'nada'"));
        assert!(invalid(r#", "cage": "alto""#).contains("también en from"));
        // Etiqueta en las dos o nombre: vale; la jaula sigue a su objeto.
        let mut doc =
            Document::from_json(&base.replace("CAGE", r#", "cage": "jaula", "match": ["top"]"#)).unwrap();
        crate::evaluate(&doc).unwrap();
        doc.rename_object("jaula", "j2").unwrap();
        assert_eq!(doc.objects[0].bake.as_ref().unwrap().cage, "j2");
        assert!(doc.remove_object("j2", false).unwrap_err().contains("bajo"));
        let mut b = Bake::new(Vec::new());
        b.cage = "smooth".into();
        assert!(b.validate().unwrap_err().contains("necesitan from"));
    }

    #[test]
    fn check_requires_uvs() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [{"name": "a", "bake": {}, "ops": [{"op": "cube"}]}]}"#,
        )
        .unwrap();
        let err = crate::evaluate(&doc).unwrap_err();
        assert!(err.contains("unwrap"), "{err}");
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// `cargo test --release -p modeleasy-geom bench_rays -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_rays() {
        let doc =
            Document::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/horneado.json")).unwrap();
        let scene = crate::evaluate(&doc).unwrap();
        for name in ["caja_alta", "barril_alto"] {
            let o = scene.get(name).unwrap();
            let mut s = Surface::default();
            s.add(&doc, o, false, &[], &mut HashMap::new());
            let t0 = std::time::Instant::now();
            let bvh = Bvh::from_triangles(&s.tris);
            let build = t0.elapsed();
            let dirs = hemisphere(32);
            let t0 = std::time::Instant::now();
            let mut rays = 0usize;
            let mut hits = 0usize;
            for t in 0..s.tris.len() {
                let q = (s.tris[t][0] + s.tris[t][1] + s.tris[t][2]) / 3.0;
                let n = s.geometric_normal(t);
                let (a, b) = n.any_orthonormal_pair();
                for d in &dirs {
                    rays += 1;
                    hits += bvh.occluded(q + n * 1e-5, a * d.x + b * d.y + n * d.z, 0.3, None) as usize;
                }
            }
            let secs = t0.elapsed().as_secs_f64();
            eprintln!(
                "{name}: {} tris, árbol {:?}, {rays} rayos ({hits} tapados) en {secs:.3} s = {:.2} M/s",
                s.tris.len(),
                build,
                rays as f64 / secs / 1e6
            );
        }
    }
}
