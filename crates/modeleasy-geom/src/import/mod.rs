//! Importa mallas de otros programas (glTF, OBJ, STL) y objetos de otras
//! escenas .json (la biblioteca de assets, `scene`) como malla editable.
//!
//! Cada formato se lee a polígonos con sus atributos por esquina; `Builder`
//! suelda los vértices que caen en la misma posición exacta (los formatos de
//! intercambio los repiten en cada costura de UV o de normales), junta los
//! triángulos coplanarios en polígonos y deduce de las normales del archivo
//! el ángulo de suavizado. Los archivos leídos se guardan en una caché por
//! fecha y tamaño (de la escena y de lo que ella importa), así que reevaluar
//! la escena no los vuelve a leer. Los huesos y las animaciones del archivo
//! no se copian a la escena tal cual: se derivan de la op cada vez (`sync`).

mod gltf_file;
mod obj;
mod rig;
mod scene;
mod scene_rig;
mod stl;
mod sync;

pub use rig::{FileAnimation, FileCamera, FileChannel, FileJoint, FileRig};

pub use scene::{assets_of, catalog, entries, part, Asset, EXTENSIONS};
pub use sync::{clip_problems, clips_of, imported_bones, refresh};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use glam::{DMat4, DVec2, DVec3};
use modeleasy_core::{AlphaMode, Color, Document, MapTransforms, Material, OnConflict, Op, Pattern, Texture, UvTransform};

use crate::attrs::{AttrField, Corner};
use crate::boolean::boundary_loops;
use crate::mesh::{edge_key, Face, Mesh, Shading};

/// Identifica una versión de un archivo en disco.
pub type Stamp = (SystemTime, u64);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Imagen de una textura de un material del archivo.
#[derive(Clone, Debug, PartialEq)]
pub enum FileImage {
    /// Ruta relativa a la carpeta del archivo importado (o absoluta).
    Path(PathBuf),
    /// Imagen dentro del archivo (.glb o URI data:); `ext` es png o jpg.
    Bytes { data: Arc<Vec<u8>>, ext: &'static str },
}

/// Un material tal como lo describe el archivo.
#[derive(Clone, Debug, PartialEq)]
pub struct FileMaterial {
    /// Nombre con el que lo nombran las caras (`Mesh::material_names`).
    pub key: String,
    /// Color base en lineal.
    pub color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub opacity: f32,
    /// Transmisión (KHR_materials_transmission) e índice de refracción.
    pub transmission: f32,
    pub ior: f32,
    /// Transmite sin volumen (pared fina).
    pub thin: bool,
    /// Color de absorción en lineal y distancia (KHR_materials_volume).
    pub attenuation: Option<([f32; 3], f32)>,
    /// Emisión en lineal.
    pub emissive: Option<[f32; 3]>,
    pub image: Option<FileImage>,
    /// Mapas glTF: normales, metal/rugosidad (G, B), oclusión (R) y emisión.
    pub normal: Option<FileImage>,
    pub metal_rough: Option<FileImage>,
    pub occlusion: Option<FileImage>,
    pub emissive_map: Option<FileImage>,
    /// Modo de alfa si no basta el automático (mask, o blend con opacity 1).
    pub alpha_mode: Option<AlphaMode>,
    pub alpha_cutoff: f32,
    pub uv_transform: Option<UvTransform>,
    /// Escala del mapa de normales y fuerza de la oclusión.
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    /// Los mapas que no siguen `uv_transform`.
    pub map_transforms: MapTransforms,
    /// Material completo de una escena .json (sus rutas, relativas a ella).
    pub scene: Option<Material>,
}

impl FileMaterial {
    pub(crate) fn plain(key: String) -> FileMaterial {
        FileMaterial {
            key,
            color: Color::GRAY.linear(),
            metallic: 0.0,
            roughness: 0.6,
            opacity: 1.0,
            transmission: 0.0,
            ior: 1.5,
            thin: false,
            attenuation: None,
            emissive: None,
            image: None,
            normal: None,
            metal_rough: None,
            occlusion: None,
            emissive_map: None,
            alpha_mode: None,
            alpha_cutoff: 0.5,
            uv_transform: None,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            map_transforms: MapTransforms::default(),
            scene: None,
        }
    }
}

/// Lo leído de un archivo: la malla (etiquetada con el nombre de cada pieza y
/// con los materiales del archivo), sus materiales y lo que no se importa.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    pub mesh: Mesh,
    pub materials: Vec<FileMaterial>,
    /// Partes del archivo que no se importan (animaciones, mapas…).
    pub notes: Vec<String>,
    /// Nombres de las piezas (cada una es una etiqueta de sus caras; las de
    /// una escena .json traen además las etiquetas de sus ops).
    pub pieces: Vec<String>,
    /// Esqueleto con los pesos de los vértices de `mesh` y sus animaciones.
    pub rig: Option<FileRig>,
    pub cameras: Vec<FileCamera>,
    /// Formas clave (morph targets): `mesh` es la base, con todos los pesos a 0.
    pub morphs: Vec<FileMorph>,
    /// Animaciones de los pesos de `morphs` (las del mismo nombre que una de
    /// `rig` son la misma animación).
    pub morph_animations: Vec<FileMorphAnimation>,
}

/// Una forma clave (morph target) del archivo.
#[derive(Clone, Debug)]
pub struct FileMorph {
    pub name: String,
    /// Peso por defecto en el archivo.
    pub weight: f64,
    /// Desplazamiento de cada vértice de `Imported::mesh`.
    pub deltas: Vec<DVec3>,
}

/// Claves del peso de una forma (las cúbicas ya muestreadas).
#[derive(Clone, Debug)]
pub struct FileMorphChannel {
    /// Índice en `Imported::morphs`.
    pub morph: usize,
    pub step: bool,
    pub times: Vec<f64>,
    pub values: Vec<f64>,
}

#[derive(Clone, Debug)]
pub struct FileMorphAnimation {
    pub name: String,
    pub looping: bool,
    pub channels: Vec<FileMorphChannel>,
}

impl Imported {
    /// Nombres de las piezas (etiquetas).
    pub fn parts(&self) -> &[String] {
        &self.pieces
    }
}

/// Escena de ModelEasy (un asset de la biblioteca), no un modelo de otro programa.
pub fn is_scene(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

/// Ruta de un archivo que nombra la escena.
pub fn resolve(base_dir: Option<&Path>, path: &str) -> PathBuf {
    let p = Path::new(path);
    match base_dir {
        Some(dir) if p.is_relative() => dir.join(p),
        _ => p.to_path_buf(),
    }
}

/// Cómo se juntan los triángulos de un modelo de otro programa: `merge` junta
/// los coplanarios vecinos en polígonos y `quads` (> 0) empareja los que quedan
/// en cuadriláteros si sus caras forman como mucho ese ángulo (grados).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub merge: bool,
    pub quads: f64,
}

impl Default for Shape {
    fn default() -> Self {
        Shape { merge: true, quads: 0.0 }
    }
}

/// Clave de la caché: el archivo, en una escena el objeto y la forma de juntar caras.
type Key = (PathBuf, Option<String>, (bool, u64));
type Cache = Mutex<HashMap<Key, (Stamp, Arc<Imported>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Lo que se consulta a menudo de una escena .json sin evaluarla.
#[derive(Clone, Default)]
struct SceneInfo {
    /// Archivos que importa directamente (rutas resueltas).
    imports: Vec<PathBuf>,
    /// Objetos que ofrece como assets (`assets_of`).
    assets: Vec<String>,
    /// Archivos de los plugins que usa (`plugin::scene_files`).
    plugins: Vec<PathBuf>,
}

/// Datos de una escena .json, guardados por versión para no leerla en cada
/// consulta (la interfaz pregunta en cada fotograma).
fn scene_info(path: &Path) -> SceneInfo {
    type Infos = Mutex<HashMap<PathBuf, (Stamp, SceneInfo)>>;
    static INFOS: OnceLock<Infos> = OnceLock::new();
    let Some(st) = stamp(path) else {
        return SceneInfo::default();
    };
    let infos = INFOS.get_or_init(Default::default);
    if let Some((s, info)) = infos.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        if *s == st {
            return info.clone();
        }
    }
    let info = Document::load(path)
        .map(|d| SceneInfo {
            imports: direct_imports(&d),
            assets: assets_of(&d).into_iter().map(|i| d.objects[i].name.clone()).collect(),
            plugins: crate::plugin::scene_files(&d),
        })
        .unwrap_or_default();
    let mut c = infos.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 64 {
        c.clear();
    }
    c.insert(path.to_path_buf(), (st, info.clone()));
    info
}

/// Objetos que ofrece una escena .json como assets (vacío si no es una escena).
pub fn scene_assets(path: &Path) -> Vec<String> {
    if is_scene(path) {
        scene_info(path).assets
    } else {
        Vec::new()
    }
}

/// El archivo y todo lo que importa, también a través de otras escenas, y los
/// archivos de los plugins que usan (sin repetir, aunque se importen en ciclo).
fn with_dependencies(path: &Path) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        if !seen.insert(p.clone()) {
            continue;
        }
        if is_scene(&p) {
            let info = scene_info(&p);
            stack.extend(info.imports);
            // Los plugins no son escenas: no se leen como tales.
            out.extend(info.plugins.into_iter().filter(|f| seen.insert(f.clone())));
        }
        out.push(p);
    }
    out
}

/// Versión de un archivo importado: la suya y, en una escena .json, también
/// la de todo lo que ella importa (cambiar un asset anidado la cambia).
pub fn file_stamp(path: &Path) -> Option<Stamp> {
    let own = stamp(path)?;
    if !is_scene(path) {
        return Some(own);
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut newest = own.0;
    for p in with_dependencies(path) {
        let s = stamp(&p);
        p.hash(&mut h);
        s.hash(&mut h);
        if let Some((t, _)) = s {
            newest = newest.max(t);
        }
    }
    Some((newest, h.finish()))
}

/// Lee un archivo (o lo da de la caché si no ha cambiado).
pub fn load(path: &Path) -> Result<Arc<Imported>, String> {
    load_part(path, None)
}

/// Lee un archivo; de una escena .json, el objeto `object` con sus hijos
/// (sin él, toda la escena visible).
pub fn load_part(path: &Path, object: Option<&str>) -> Result<Arc<Imported>, String> {
    load_shaped(path, object, Shape::default())
}

/// Como `load_part`, juntando los triángulos según `shape` (las escenas .json
/// llegan siempre como son).
pub fn load_shaped(path: &Path, object: Option<&str>, shape: Shape) -> Result<Arc<Imported>, String> {
    if !(shape.quads.is_finite() && (0.0..=180.0).contains(&shape.quads)) {
        return Err("quads debe estar entre 0 y 180 grados".into());
    }
    let shape = if is_scene(path) { Shape::default() } else { shape };
    let st = file_stamp(path).ok_or_else(|| format!("no se encuentra {}", path.display()))?;
    let key: Key = (path.to_path_buf(), object.map(str::to_string), (shape.merge, shape.quads.to_bits()));
    if let Some(data) = cached(&key, st) {
        return Ok(data);
    }
    let data = Arc::new(read(path, object, shape).map_err(|e| format!("{}: {e}", path.display()))?);
    remember(key, st, data.clone());
    Ok(data)
}

/// Lo leído antes, si el archivo (y lo que importa) no ha cambiado.
fn cached(key: &Key, st: Stamp) -> Option<Arc<Imported>> {
    let c = cache().lock().unwrap_or_else(|e| e.into_inner());
    c.get(key).filter(|(s, _)| *s == st).map(|(_, data)| data.clone())
}

fn remember(key: Key, st: Stamp, data: Arc<Imported>) {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 32 {
        c.clear();
    }
    c.insert(key, (st, data));
}

fn read(path: &Path, object: Option<&str>, shape: Shape) -> Result<Imported, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if object.is_some() && ext != "json" {
        return Err("object solo vale con una escena .json".into());
    }
    let mut out = match ext.as_str() {
        "json" => scene::read(path, object)?,
        "glb" | "gltf" => gltf_file::read(path)?,
        "obj" => obj::read(path)?,
        "stl" => stl::read(path)?,
        _ => return Err("formato no admitido: usa .glb, .gltf, .obj, .stl o una escena .json".into()),
    };
    if ext != "json" {
        let weights = out.rig.as_ref().map(|r| r.weights.as_slice());
        shape_faces(&mut out.mesh, shape, weights, &out.morphs);
    }
    if out.mesh.is_empty() {
        return Err("no tiene caras".into());
    }
    if out.pieces.is_empty() {
        out.pieces = out.mesh.tag_names.clone();
    }
    out.notes.sort();
    out.notes.dedup();
    Ok(out)
}

/// La malla de la op import: el archivo con sus formas clave según `morphs`,
/// escalado y con los materiales del archivo cambiados por los de la escena
/// según `materials` (las caras de los que no están se quedan sin material:
/// usan el del objeto).
#[allow(clippy::too_many_arguments)]
pub fn import_mesh(
    path: &str,
    object: Option<&str>,
    shape: Shape,
    scale: f64,
    materials: &BTreeMap<String, String>,
    morphs: &BTreeMap<String, f64>,
    base_dir: Option<&Path>,
) -> Result<Mesh, String> {
    if path.trim().is_empty() {
        return Err("path está vacía".into());
    }
    if !(scale.is_finite() && scale > 0.0) {
        return Err("scale debe ser mayor que 0".into());
    }
    let data = load_shaped(&resolve(base_dir, path), object, shape)?;
    let mut mesh = data.mesh.clone();
    apply_morphs(&mut mesh, &data, morphs)?;
    if scale != 1.0 {
        for p in &mut mesh.positions {
            *p *= scale;
        }
    }
    let mut names: Vec<String> = Vec::new();
    let map: Vec<Option<u16>> = mesh
        .material_names
        .iter()
        .map(|key| {
            let scene = materials.get(key)?;
            let i = names.iter().position(|n| n == scene).unwrap_or_else(|| {
                names.push(scene.clone());
                names.len() - 1
            });
            Some(i as u16)
        })
        .collect();
    for f in &mut mesh.faces {
        f.material = f.material.and_then(|m| map[m as usize]);
    }
    mesh.material_names = names;
    Ok(mesh)
}

/// Mueve los vértices de `mesh` (la del archivo) con los pesos `morphs`.
fn apply_morphs(mesh: &mut Mesh, data: &Imported, morphs: &BTreeMap<String, f64>) -> Result<(), String> {
    for (name, &w) in morphs {
        let Some(m) = data.morphs.iter().find(|m| &m.name == name) else {
            let names: Vec<&str> = data.morphs.iter().map(|m| m.name.as_str()).collect();
            return Err(if names.is_empty() {
                format!("morphs: el archivo no tiene formas clave ('{name}')")
            } else {
                format!("morphs: el archivo no tiene la forma clave '{name}'; tiene: {}", names.join(", "))
            });
        };
        if !w.is_finite() {
            return Err(format!("morphs: el peso de '{name}' no es finito"));
        }
        if w != 0.0 {
            for (p, d) in mesh.positions.iter_mut().zip(&m.deltas) {
                *p += *d * w;
            }
        }
    }
    Ok(())
}

/// Ruta de `target` para escribirla en una escena de la carpeta `base`:
/// relativa (con `..` si hace falta) cuando comparten raíz, si no absoluta.
pub fn relative_path(target: &Path, base: &Path) -> String {
    let abs = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (t, b) = (abs(target), abs(base));
    let (tc, bc): (Vec<_>, Vec<_>) = (t.components().collect(), b.components().collect());
    let common = tc.iter().zip(&bc).take_while(|(x, y)| x == y).count();
    // Solo la raíz en común (o ni eso): mejor la ruta absoluta.
    if common <= 1 {
        return slash(&t);
    }
    let mut rel = PathBuf::new();
    for _ in common..bc.len() {
        rel.push("..");
    }
    for c in &tc[common..] {
        rel.push(c);
    }
    slash(&rel)
}

/// Nombre de pieza o material utilizable como etiqueta.
pub(crate) fn clean_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join("_")
}

fn file_safe(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect()
}

/// Ruta con barras normales (la escena es portable).
fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Completa las ops import que no estaban en ningún objeto de `before` (todas
/// sin él): crea en la escena los materiales del archivo que falten (copiando
/// las texturas que van dentro del archivo a `<archivo>_texturas/`, junto a
/// él) y los enlaza en `materials`.
/// Un material que se llama como uno de la escena lo usa si es igual (o con
/// `on_conflict: reuse`); si no, se crea con sufijo (`roble_2`). Devuelve una
/// nota por op completada. Un archivo que no se puede leer se deja como está:
/// el error saldrá al evaluar.
pub fn adopt(doc: &mut Document, before: Option<&Document>) -> Vec<String> {
    let mut notes = Vec::new();
    let existed = |op: &Op| before.is_some_and(|b| b.objects.iter().any(|o| o.ops.contains(op)));
    for i in 0..doc.objects.len() {
        for k in 0..doc.objects[i].ops.len() {
            let op = &doc.objects[i].ops[k];
            let Op::Import { path, object, materials, on_conflict, scale, center, rotation, .. } = op else {
                continue;
            };
            let place = placement(*scale, *center, *rotation);
            if existed(op) {
                continue;
            }
            let Ok(data) = load_part(&doc.asset_path(path), object.as_deref()) else {
                continue;
            };
            let label = match object {
                Some(o) => format!("{path}#{o}"),
                None => path.clone(),
            };
            let (path, mut materials, on_conflict) = (path.clone(), materials.clone(), *on_conflict);
            let (mut added, mut reused, mut renamed) = (Vec::new(), Vec::new(), Vec::new());
            for key in &data.mesh.material_names {
                if materials.contains_key(key) {
                    continue;
                }
                let Some(fm) = data.materials.iter().find(|m| &m.key == key) else {
                    continue;
                };
                let base = match clean_name(key) {
                    n if n.is_empty() => "importado".to_string(),
                    n => n,
                };
                let mut name = base.clone();
                for n in 2.. {
                    let Some(existing) = doc.material(&name) else {
                        let (m, writes) = scene_material(doc, &path, &name, fm);
                        notes.extend(writes.iter().filter_map(TextureWrite::run));
                        doc.materials.push(m);
                        if name == base {
                            added.push(name.clone());
                        } else {
                            renamed.push(format!("{base} → {name}"));
                        }
                        break;
                    };
                    if on_conflict == OnConflict::Reuse || same_material(doc, existing, &path, fm) {
                        if name == base {
                            reused.push(name.clone());
                        } else {
                            renamed.push(format!("{base} → {name}"));
                        }
                        break;
                    }
                    name = format!("{base}_{n}");
                }
                materials.insert(key.clone(), name);
            }
            let mut text = format!("import {label}: {} piezas", data.parts().len());
            if !added.is_empty() {
                text += &format!("; materiales nuevos: {}", added.join(", "));
            }
            if !renamed.is_empty() {
                text +=
                    &format!("; distintos de los de la escena con el mismo nombre: {}", renamed.join(", "));
            }
            if !reused.is_empty() {
                let how = match on_conflict {
                    OnConflict::Rename => "iguales a los de la escena",
                    OnConflict::Reuse => "usa los de la escena con el mismo nombre",
                };
                text += &format!("; {how}: {}", reused.join(", "));
            }
            let o = &mut doc.objects[i];
            if let Op::Import { materials: m, .. } = &mut o.ops[k] {
                *m = materials;
            }
            let mut animations = Vec::new();
            if let Some(rig) = &data.rig {
                text += &adopt_clips(doc, i, rig, &mut animations);
            }
            if !data.morphs.is_empty() {
                text += &adopt_morphs(doc, i, k, &data, &animations);
            }
            text += &adopt_cameras(doc, i, &data, place);
            for n in &data.notes {
                text += &format!("; {n}");
            }
            notes.push(text);
        }
    }
    refresh(doc, before);
    notes
}

/// Matriz con la que la op import coloca el archivo: su escala y después
/// `center` y `rotation` (como `import_mesh` y `eval::place`).
fn placement(scale: f64, center: [f64; 3], rotation: [f64; 3]) -> DMat4 {
    modeleasy_core::trs_matrix(center, rotation, [1.0; 3]) * DMat4::from_scale(DVec3::splat(scale))
}

/// Primer nombre libre: `base`, `base_2`, `base_3`…
fn free_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut name = base.to_string();
    for k in 2.. {
        if !taken(&name) {
            break;
        }
        name = format!("{base}_{k}");
    }
    name
}

/// Las animaciones del esqueleto del archivo (y de sus piezas animadas): una
/// animación de la escena por cada una, con una pista `clip` del objeto `i`
/// (en `names`, el nombre en el archivo y en la escena). Los huesos los pone
/// `refresh`. Devuelve lo que añadir a la nota.
fn adopt_clips(doc: &mut Document, i: usize, rig: &FileRig, names: &mut Vec<(String, String)>) -> String {
    if rig.joints.len() > modeleasy_core::rig::MAX_BONES {
        return format!(
            "; el esqueleto tiene {} huesos (más de {}): no se importa",
            rig.joints.len(),
            modeleasy_core::rig::MAX_BONES
        );
    }
    let object = doc.objects[i].name.clone();
    let mut text = match &doc.objects[i].skeleton {
        Some(_) => format!("; {} huesos del archivo junto a los del objeto", rig.joints.len()),
        None => format!("; esqueleto de {} huesos (weights imported)", rig.joints.len()),
    };
    let mut added = Vec::new();
    for fa in &rig.animations {
        let mut a = modeleasy_core::Animation::new(free_name(&fa.name, |n| doc.animation(n).is_some()));
        a.looping = fa.looping;
        let mut track = modeleasy_core::Track::new(object.clone(), None);
        track.clip = Some(fa.name.clone());
        a.tracks.push(track);
        names.push((fa.name.clone(), a.name.clone()));
        let end = fa.channels.iter().filter_map(|c| c.times.last()).fold(0.0f64, |m, t| m.max(*t));
        added.push(format!(
            "{} ({} s{})",
            a.name,
            crate::report::fmt_num((end * 1e3).round() / 1e3),
            if a.looping { ", bucle" } else { "" }
        ));
        doc.animations.push(a);
    }
    if !added.is_empty() {
        text += &format!("; animaciones (clip): {}", added.join(", "));
    }
    text
}

/// Da al objeto `i` una forma clave por cada forma del archivo de su op
/// import `k` (que cambia `morphs` de la op) y añade las animaciones de sus
/// pesos: a la del mismo nombre que trajo el esqueleto (`rig_names`) o como
/// animaciones nuevas. Las formas que ya tienen una forma clave del objeto
/// (la op se vuelve a completar al cambiarla) no se repiten.
fn adopt_morphs(
    doc: &mut Document,
    i: usize,
    k: usize,
    data: &Imported,
    rig_names: &[(String, String)],
) -> String {
    let Op::Import { morphs: base, .. } = &doc.objects[i].ops[k] else {
        return String::new();
    };
    let base = base.clone();
    let o = &mut doc.objects[i];
    if o.instance_of.is_some() {
        return String::new();
    }
    let round4 = |x: f64| (x * 1e4).round() / 1e4;
    // Nombre de la forma clave nueva de cada forma del archivo.
    let mut created: Vec<Option<String>> = vec![None; data.morphs.len()];
    for (mi, m) in data.morphs.iter().enumerate() {
        let has = o.shape_keys.iter().any(|sk| {
            sk.params.iter().any(|c| {
                c.op == k
                    && c.set
                        .get("morphs")
                        .and_then(|v| v.get(&m.name))
                        .and_then(serde_json::Value::as_f64)
                        .is_some_and(|w| w != 0.0)
            })
        });
        if has {
            continue;
        }
        let name = free_name(&m.name, |n| o.shape_keys.iter().any(|s| s.name == n));
        let mut morphs = base.clone();
        morphs.insert(m.name.clone(), 1.0);
        let mut set = serde_json::Map::new();
        set.insert("morphs".into(), serde_json::to_value(&morphs).expect("pesos"));
        let mut key = modeleasy_core::ShapeKey::new(name.clone());
        key.weight = round4(m.weight);
        key.params.push(modeleasy_core::ParamChange { op: k, set });
        o.shape_keys.push(key);
        created[mi] = Some(name);
    }
    let count = created.iter().flatten().count();
    if count == 0 {
        return String::new();
    }
    let object = o.name.clone();
    let mut text = format!("; {count} formas clave");
    let mut added = Vec::new();
    for fa in &data.morph_animations {
        let chans: Vec<&FileMorphChannel> =
            fa.channels.iter().filter(|c| created[c.morph].is_some()).collect();
        if chans.is_empty() {
            continue;
        }
        let all_step = chans.iter().all(|c| c.step);
        let mut shapes = BTreeMap::new();
        for c in &chans {
            let mut keys: Vec<(f64, f64)> = Vec::with_capacity(c.times.len());
            for (&t, &v) in c.times.iter().zip(&c.values) {
                let t = (t * 1e6).round() / 1e6;
                if keys.last().is_some_and(|k| k.0 >= t) {
                    continue;
                }
                // A saltos dentro de una pista lineal: mantiene el valor hasta
                // justo antes de la clave siguiente (como los huesos).
                if c.step && !all_step {
                    if let Some(&(lt, lv)) = keys.last() {
                        if t - lt > 2e-4 {
                            keys.push((((t - 1e-4) * 1e6).round() / 1e6, lv));
                        }
                    }
                }
                keys.push((t, round4(v)));
            }
            if !keys.is_empty() {
                shapes.insert(created[c.morph].clone().expect("creada"), keys);
            }
        }
        if shapes.is_empty() {
            continue;
        }
        let interpolation =
            if all_step { modeleasy_core::Interp::Step } else { modeleasy_core::Interp::Linear };
        let existing = rig_names
            .iter()
            .find(|(f, _)| *f == fa.name)
            .and_then(|(_, n)| doc.animations.iter().position(|a| &a.name == n));
        let a = match existing {
            Some(a) => a,
            None => {
                let mut anim =
                    modeleasy_core::Animation::new(free_name(&fa.name, |n| doc.animation(n).is_some()));
                anim.looping = fa.looping;
                doc.animations.push(anim);
                doc.animations.len() - 1
            }
        };
        let anim = &mut doc.animations[a];
        // Una sola pista del objeto por animación (la que ya hubiera manda).
        let track = match anim.tracks.iter().position(|t| t.object == object && t.bone.is_none()) {
            Some(t) => &mut anim.tracks[t],
            None => {
                let mut t = modeleasy_core::Track::new(object.clone(), None);
                t.interpolation = interpolation;
                anim.tracks.push(t);
                anim.tracks.last_mut().expect("recién añadida")
            }
        };
        track.shapes.extend(shapes);
        if existing.is_none() {
            let anim = &doc.animations[a];
            added.push(format!(
                "{} ({} s{})",
                anim.name,
                crate::report::fmt_num(anim.duration()),
                if anim.looping { ", bucle" } else { "" }
            ));
        }
    }
    if !added.is_empty() {
        text += &format!("; animaciones de formas: {}", added.join(", "));
    }
    text
}

/// Añade a la escena las cámaras del archivo (las que aún no estén por su
/// nombre), colocadas con el objeto `i`: miran al centro del modelo si lo
/// tienen delante.
fn adopt_cameras(doc: &mut Document, i: usize, data: &Imported, place: DMat4) -> String {
    let world = doc.world_matrix(i).0 * place;
    let center = data.mesh.bbox().map_or(DVec3::ZERO, |(lo, hi)| (lo + hi) * 0.5);
    let center = world.transform_point3(center);
    let mut added = Vec::new();
    for c in &data.cameras {
        let base = if modeleasy_core::VIEW_NAMES.contains(&c.name.as_str()) {
            format!("{}_cam", c.name)
        } else {
            c.name.clone()
        };
        if doc.camera(&base).is_some() {
            continue;
        }
        let m = world * c.world;
        let position = m.w_axis.truncate();
        let forward = m.transform_vector3(-DVec3::Z).normalize_or_zero();
        if forward == DVec3::ZERO || !position.is_finite() {
            continue;
        }
        let d = (center - position).dot(forward);
        let d = if d > 1e-3 { d } else { 1.0 };
        let r = |v: DVec3| v.to_array().map(|x| (x * 1e6).round() / 1e6);
        let mut camera = modeleasy_core::Camera::new(base, r(position), r(position + forward * d));
        camera.fov = (c.fov * 1e3).round() / 1e3;
        camera.fov = camera.fov.clamp(1.0, 170.0);
        camera.aspect = c
            .aspect
            .filter(|a| a.is_finite())
            .map_or(1.0, |a| ((a * 1e4).round() / 1e4).clamp(0.25, 4.0));
        added.push(camera.name.clone());
        doc.cameras.push(camera);
    }
    if added.is_empty() {
        String::new()
    } else {
        format!("; cámaras: {}", added.join(", "))
    }
}

/// Los pesos del archivo de las ops import del objeto `index` (para
/// `weights: imported`), con su malla colocada como la deja la op.
pub fn source_weights(doc: &Document, index: usize) -> Option<crate::skin::SourceWeights> {
    let mut out: Option<crate::skin::SourceWeights> = None;
    for op in &doc.objects[index].ops {
        let Op::Import { path, object, merge, quads, scale, morphs, center, rotation, .. } = op else {
            continue;
        };
        let shape = Shape { merge: *merge, quads: *quads };
        let Ok(data) = load_shaped(&doc.asset_path(path), object.as_deref(), shape) else {
            continue;
        };
        let Some(rig) = &data.rig else { continue };
        // Las mismas cuentas que import_mesh y eval::place: las posiciones coinciden.
        let mut mesh = data.mesh.clone();
        if apply_morphs(&mut mesh, &data, morphs).is_err() {
            continue;
        }
        if *scale != 1.0 {
            for p in &mut mesh.positions {
                *p *= *scale;
            }
        }
        mesh.transform(modeleasy_core::trs_matrix(*center, *rotation, [1.0; 3]));
        let src = crate::skin::SourceWeights {
            mesh,
            bones: rig.joints.iter().map(|j| j.name.clone()).collect(),
            weights: rig.weights.clone(),
        };
        match &mut out {
            Some(o) => o.append(&src),
            None => out = Some(src),
        }
    }
    out
}

/// Si `existing` es el material que crearía `fm` con su nombre (y su textura
/// en disco, la misma imagen). Se comparan tal como se guardan (los colores,
/// en hexadecimal).
fn same_material(doc: &Document, existing: &Material, path: &str, fm: &FileMaterial) -> bool {
    let (m, writes) = scene_material(doc, path, &existing.name, fm);
    serde_json::to_value(&m).ok() == serde_json::to_value(existing).ok()
        && writes.iter().all(TextureWrite::done)
}

/// Imagen de un material que hay que escribir junto al archivo importado.
struct TextureWrite {
    full: PathBuf,
    data: Arc<Vec<u8>>,
}

impl TextureWrite {
    /// Si el archivo ya tiene esos bytes.
    fn done(&self) -> bool {
        std::fs::read(&self.full).is_ok_and(|old| old == **self.data)
    }

    /// Escribe la imagen (si hace falta); un fallo vuelve como nota.
    fn run(&self) -> Option<String> {
        let written = self.done()
            || self.full.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
                && std::fs::write(&self.full, &**self.data).is_ok();
        (!written).then(|| format!("no se pudo escribir {}", self.full.display()))
    }
}

/// Material de la escena para uno del archivo importado desde `path`, y las
/// imágenes que hay que escribir para él (sin escribirlas).
fn scene_material(
    doc: &Document,
    path: &str,
    name: &str,
    fm: &FileMaterial,
) -> (Material, Vec<TextureWrite>) {
    let folder = Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default();
    if let Some(m) = &fm.scene {
        // El de otra escena llega entero; sus imágenes eran relativas a ella.
        let mut m = m.clone();
        m.name = name.to_string();
        for image in m.images_mut() {
            if Path::new(image.as_str()).is_relative() {
                *image = slash(&folder.join(image.as_str()));
            }
        }
        return (m, Vec::new());
    }
    let mut m = Material::new(name, Color::from_linear(fm.color));
    m.metallic = fm.metallic.clamp(0.0, 1.0);
    m.roughness = fm.roughness.clamp(0.0, 1.0);
    m.opacity = fm.opacity.clamp(0.0, 1.0);
    m.transmission = fm.transmission.clamp(0.0, 1.0);
    m.ior = fm.ior.clamp(1.0, 4.0);
    if m.transmission > 0.0 {
        m.thickness = fm.thin.then_some(0.0);
        if let Some((color, distance)) = fm.attenuation {
            m.attenuation_color = Some(Color::from_linear(color));
            m.attenuation_distance = Some(distance);
        }
    }
    m.emissive = fm.emissive.filter(|e| e.iter().any(|x| *x > 0.0)).map(Color::from_linear);
    m.alpha_mode = fm.alpha_mode;
    m.alpha_cutoff = fm.alpha_cutoff.clamp(0.0, 1.0);
    m.uv_transform = fm.uv_transform.filter(|t| !t.is_identity());
    m.normal_scale = if fm.normal_scale.is_finite() { fm.normal_scale } else { 1.0 };
    m.occlusion_strength = fm.occlusion_strength.clamp(0.0, 1.0);
    for (name, t) in fm.map_transforms.iter() {
        if t != m.uv_transform.unwrap_or_default() {
            *m.map_transforms.slot(name).expect("nombre de mapa") = Some(t);
        }
    }
    let mut writes: Vec<TextureWrite> = Vec::new();
    // Las imágenes de dentro del archivo se escriben junto a él, una vez cada
    // una (la oclusión y el metal/rugosidad suelen compartir imagen).
    let mut written: Vec<(*const Vec<u8>, String)> = Vec::new();
    let mut place = |image: &Option<FileImage>, suffix: &str| -> Option<String> {
        match image.as_ref()? {
            FileImage::Path(p) if p.is_absolute() => Some(slash(p)),
            FileImage::Path(p) => Some(slash(&folder.join(p))),
            FileImage::Bytes { data, ext } => {
                if let Some((_, rel)) = written.iter().find(|(ptr, _)| *ptr == Arc::as_ptr(data)) {
                    return Some(rel.clone());
                }
                let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("modelo");
                let file = format!("{}{suffix}.{ext}", file_safe(name));
                let rel = slash(&folder.join(format!("{}_texturas", file_safe(stem))).join(file));
                writes.push(TextureWrite { full: doc.asset_path(&rel), data: data.clone() });
                written.push((Arc::as_ptr(data), rel.clone()));
                Some(rel)
            }
        }
    };
    if let Some(image) = place(&fm.image, "") {
        m.texture = Some(Texture {
            pattern: Pattern::Image,
            image: Some(image),
            color2: Color([1.0; 3]),
            repeat: 0,
            bump: 0.0,
            variation: 0.0,
            size: 0,
            seed: 0,
        });
    }
    m.normal_map = place(&fm.normal, "_normal");
    m.metal_rough_map = place(&fm.metal_rough, "_mr");
    m.occlusion_map = place(&fm.occlusion, "_ao");
    m.emissive_map = place(&fm.emissive_map, "_emisivo");
    let present = [m.normal_map.is_some(), m.metal_rough_map.is_some(), m.occlusion_map.is_some(), m.emissive_map.is_some()];
    for (name, there) in MapTransforms::NAMES.into_iter().zip(present) {
        if !there {
            *m.map_transforms.slot(name).expect("nombre de mapa") = None;
        }
    }
    (m, writes)
}

/// Rutas (resueltas) de los archivos que importan las ops de la escena.
fn direct_imports(doc: &Document) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = doc
        .objects
        .iter()
        .flat_map(|o| &o.ops)
        .filter_map(|op| match op {
            Op::Import { path, .. } => Some(doc.asset_path(path)),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Rutas (resueltas) de los archivos que importa la escena, también los que
/// importan las escenas .json que ella importa: los que hay que vigilar.
pub fn scene_files(doc: &Document) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = direct_imports(doc).iter().flat_map(|p| with_dependencies(p)).collect();
    out.sort();
    out.dedup();
    out
}

// ---------------------------------------------------------------------------
// Construcción de la malla.

/// Una esquina de un polígono leído.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Vertex {
    pub p: DVec3,
    pub uv: Option<DVec2>,
    pub color: Option<[f32; 4]>,
    pub normal: Option<DVec3>,
    /// Huesos y pesos (todos 0: ninguno).
    pub joints: [u16; crate::skin::INFLUENCES],
    pub weights: [f32; crate::skin::INFLUENCES],
}

/// Parejas de caras que el archivo dibuja suaves o vivas (por sus normales).
#[derive(Clone, Copy, Debug)]
pub(crate) struct AngleStats {
    has_normals: bool,
    smooth_max: f64,
    hard_min: f64,
    smooth: usize,
    hard: usize,
}

impl Default for AngleStats {
    fn default() -> Self {
        AngleStats { has_normals: false, smooth_max: 0.0, hard_min: 180.0, smooth: 0, hard: 0 }
    }
}

impl AngleStats {
    /// Ángulo de suavizado que reproduce las normales: entre la pareja suave
    /// más doblada y la viva menos doblada; si se solapan, gana lo suave.
    pub fn suggest(&self) -> Option<f64> {
        if !self.has_normals || self.smooth == 0 {
            return None;
        }
        let angle = if self.hard > 0 && self.hard_min > self.smooth_max + 2.0 {
            ((self.smooth_max + self.hard_min) / 2.0).round()
        } else {
            self.smooth_max.ceil() + 1.0
        };
        Some(angle.clamp(1.0, 180.0))
    }
}

/// Junta los polígonos de una pieza soldando las posiciones repetidas.
#[derive(Clone, Default)]
pub(crate) struct Builder {
    mesh: Mesh,
    normals: Vec<Option<Vec<DVec3>>>,
    /// Posición (y huella de sus desplazamientos en las formas) → vértice.
    index: HashMap<([u64; 3], u64), u32>,
    /// Huesos y pesos de cada vértice (el primero que cae en la posición).
    skin: Vec<Vec<(u16, f32)>>,
    /// Desplazamiento de cada vértice en cada forma clave de la pieza (vacío: ninguna).
    morph: Vec<Vec<DVec3>>,
}

/// Una pieza terminada por `Builder`: la malla, sus aristas y, por vértice,
/// sus huesos y pesos y sus desplazamientos en las formas clave.
pub(crate) struct Built {
    pub mesh: Mesh,
    pub skin: Vec<Vec<(u16, f32)>>,
    pub morph: Vec<Vec<DVec3>>,
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    /// El vértice de esta esquina: se suelda con los de la misma posición que
    /// se mueven igual en todas las formas (dos labios que se tocan, no).
    fn vertex(&mut self, c: &Vertex, morph: &[DVec3]) -> u32 {
        // -0.0 y 0.0 son la misma posición.
        let bits = |p: DVec3| [p.x + 0.0, p.y + 0.0, p.z + 0.0].map(f64::to_bits);
        let p = c.p;
        let moves = if morph.iter().all(|d| *d == DVec3::ZERO) {
            0
        } else {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for d in morph {
                bits(*d).hash(&mut h);
            }
            h.finish() | 1
        };
        *self.index.entry((bits(p), moves)).or_insert_with(|| {
            self.mesh.positions.push(p);
            self.skin
                .push((0..c.weights.len()).filter(|&k| c.weights[k] > 0.0).map(|k| (c.joints[k], c.weights[k])).collect());
            self.morph.push(morph.to_vec());
            (self.mesh.positions.len() - 1) as u32
        })
    }

    /// Añade un polígono (en sentido antihorario visto desde fuera).
    pub fn polygon(&mut self, corners: &[Vertex], material: Option<&str>, part: &str) {
        self.polygon_morphed(corners, &[], material, part);
    }

    /// Como `polygon`, con el desplazamiento de cada esquina en cada forma
    /// clave (`morph[esquina][forma]`; vacío: ninguna).
    pub fn polygon_morphed(
        &mut self,
        corners: &[Vertex],
        morph: &[Vec<DVec3>],
        material: Option<&str>,
        part: &str,
    ) {
        if corners.len() < 3 || corners.iter().any(|c| !c.p.is_finite()) {
            return;
        }
        let verts: Vec<u32> = corners
            .iter()
            .enumerate()
            .map(|(i, c)| self.vertex(c, morph.get(i).map_or(&[][..], Vec::as_slice)))
            .collect();
        let mut face = Face::new(verts);
        face.uv = corners.iter().map(|c| c.uv).collect::<Option<Vec<_>>>().unwrap_or_default();
        face.color = corners.iter().map(|c| c.color).collect::<Option<Vec<_>>>().unwrap_or_default();
        let mut normals = corners.iter().map(|c| c.normal).collect::<Option<Vec<_>>>();
        // Quita vértices repetidos seguidos llevando las normales con ellos.
        let n = face.verts.len();
        let keep: Vec<usize> = (0..n).filter(|&i| face.verts[i] != face.verts[(i + 1) % n]).collect();
        if keep.len() < 3 {
            return;
        }
        if keep.len() != n {
            let c: Vec<Corner> = keep.iter().map(|&i| face.corner(i)).collect();
            let v = keep.iter().map(|&i| face.verts[i]).collect();
            face.set_corners(v, &c);
            normals = normals.map(|ns| keep.iter().map(|&i| ns[i]).collect());
        }
        let tag = self.mesh.tag_id(part);
        face.add_tag(tag);
        face.material = material.map(|m| self.mesh.material_id(m));
        self.mesh.faces.push(face);
        self.normals.push(normals);
    }

    /// La pieza terminada (con `transform` aplicada) y sus aristas.
    pub fn finish(self, transform: DMat4) -> Mesh {
        self.finish_all(transform).mesh
    }

    /// Como `finish`, con los huesos, pesos y desplazamientos de cada vértice
    /// (estos, girados y escalados con `transform`).
    pub fn finish_all(mut self, transform: DMat4) -> Built {
        // Las caras de área nula no dan normal ni se ven.
        let keep: Vec<bool> = (0..self.mesh.faces.len()).map(|f| self.mesh.face_area(f) > 1e-18).collect();
        let mut k = keep.iter();
        self.mesh.faces.retain(|_| *k.next().unwrap());
        let mut k = keep.iter();
        self.normals.retain(|_| *k.next().unwrap());
        // El sombreado se decide ya colocado: con escala no uniforme cambian
        // los ángulos entre caras (y las normales van con la inversa traspuesta).
        for p in &mut self.mesh.positions {
            *p = transform.transform_point3(*p);
        }
        let linear = glam::DMat3::from_mat4(transform);
        if linear != glam::DMat3::IDENTITY && linear.determinant().abs() > 1e-300 {
            let normal_matrix = linear.inverse().transpose();
            for n in self.normals.iter_mut().flatten().flatten() {
                *n = normal_matrix * *n;
            }
        }
        file_shading(&mut self.mesh, &self.normals);
        // Los pesos siguen a los vértices que quedan (en el mismo orden).
        let mut used = vec![false; self.mesh.positions.len()];
        for f in &self.mesh.faces {
            for &v in &f.verts {
                used[v as usize] = true;
            }
        }
        let skin: Vec<Vec<(u16, f32)>> =
            self.skin.into_iter().zip(&used).filter(|e| *e.1).map(|e| e.0).collect();
        let morph: Vec<Vec<DVec3>> = self
            .morph
            .into_iter()
            .zip(&used)
            .filter(|e| *e.1)
            .map(|e| e.0.iter().map(|d| transform.transform_vector3(*d)).collect())
            .collect();
        self.mesh.remove_unused_vertices();
        // En espejo, las caras se dan la vuelta (como `Mesh::transform`).
        if transform.determinant() < 0.0 {
            for f in &mut self.mesh.faces {
                f.reverse();
            }
        }
        Built { mesh: self.mesh, skin, morph }
    }
}

/// El sombreado que reproduce las normales del archivo: las caras unidas por
/// aristas con la misma normal a los dos lados forman un grupo de suavizado
/// (entre grupos, la arista es viva) y todas las de la pieza llevan el ángulo
/// que separa, dentro de cada grupo, las parejas de caras de un mismo vértice
/// que comparten normal allí de las que no (`trimesh::corner_normals`
/// compara cada cara con todas las del vértice, no solo con las vecinas por
/// una arista). Las caras sin normales se quedan con el `smooth_angle` del objeto.
fn file_shading(mesh: &mut Mesh, normals: &[Option<Vec<DVec3>>]) {
    if normals.iter().all(Option::is_none) {
        return;
    }
    let n = mesh.faces.len();
    let corner_normal = |f: usize, v: u32| -> Option<DVec3> {
        let i = mesh.faces[f].verts.iter().position(|&x| x == v)?;
        Some(normals[f].as_ref()?[i].normalize_or_zero())
    };
    let same = |f: usize, g: usize, v: u32| -> Option<bool> {
        let (x, y) = (corner_normal(f, v)?, corner_normal(g, v)?);
        Some(x.dot(y) > 0.9998)
    };
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for ((a, b), faces) in mesh.edge_faces() {
        let [f, g] = faces[..] else { continue };
        if same(f, g, a) == Some(true) && same(f, g, b) == Some(true) {
            let (rf, rg) = (root(&mut parent, f), root(&mut parent, g));
            parent[rf] = rg;
        }
    }
    let roots: Vec<usize> = (0..n).map(|f| root(&mut parent, f)).collect();
    // Parejas de caras del mismo grupo alrededor de cada vértice.
    let face_n: Vec<DVec3> = (0..n).map(|f| mesh.face_normal(f)).collect();
    let mut incident: Vec<Vec<usize>> = vec![Vec::new(); mesh.positions.len()];
    for (f, face) in mesh.faces.iter().enumerate() {
        for &v in &face.verts {
            incident[v as usize].push(f);
        }
    }
    let mut stats = AngleStats { has_normals: true, ..AngleStats::default() };
    for (v, around) in incident.iter().enumerate() {
        for (k, &f) in around.iter().enumerate() {
            for &g in &around[k + 1..] {
                if roots[f] != roots[g] {
                    continue;
                }
                let angle = face_n[f].dot(face_n[g]).clamp(-1.0, 1.0).acos().to_degrees();
                if angle < 1.0 {
                    continue;
                }
                match same(f, g, v as u32) {
                    Some(true) => {
                        stats.smooth += 1;
                        stats.smooth_max = stats.smooth_max.max(angle);
                    }
                    Some(false) => {
                        stats.hard += 1;
                        stats.hard_min = stats.hard_min.min(angle);
                    }
                    None => {}
                }
            }
        }
    }
    let angle = stats.suggest().unwrap_or(0.0) as f32;
    let mut group: HashMap<usize, u32> = HashMap::new();
    for f in 0..n {
        if normals[f].is_none() {
            continue;
        }
        let next = group.len() as u32 + 1;
        let g = *group.entry(roots[f]).or_insert(next);
        mesh.faces[f].shading = Shading { angle: Some(angle), group: g };
    }
}

fn same_corner(a: Corner, b: Corner) -> bool {
    let uv = match (a.uv, b.uv) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs().max_element() < 1e-6,
        _ => false,
    };
    let color = match (a.color, b.color) {
        (None, None) => true,
        (Some(x), Some(y)) => (0..4).all(|k| (x[k] - y[k]).abs() < 1e-4),
        _ => false,
    };
    uv && color
}

fn corner_at(face: &Face, v: u32) -> Corner {
    let i = face.verts.iter().position(|&x| x == v).expect("vértice de la cara");
    face.corner(i)
}

/// Junta los triángulos del archivo según `shape` (ver `Shape`). Con pesos de
/// huesos por vértice o formas clave, solo hace polígonos de más de cuatro
/// lados donde todos los vértices se mueven juntos: uno que cruzara una
/// articulación se doblaría al posar.
fn shape_faces(mesh: &mut Mesh, shape: Shape, weights: Option<&[Vec<(u16, f32)>]>, morphs: &[FileMorph]) {
    if shape.merge {
        merge_coplanar(mesh, weights, morphs);
    }
    if shape.quads > 0.0 {
        let tris: Vec<usize> = (0..mesh.faces.len()).filter(|&f| mesh.faces[f].verts.len() == 3).collect();
        let mut out: Vec<Face> = mesh.faces.iter().filter(|f| f.verts.len() != 3).cloned().collect();
        out.extend(pair_quads(mesh, &tris, shape.quads));
        mesh.faces = out;
    }
}

/// Junta los triángulos coplanarios vecinos (mismo material, etiquetas y
/// atributos continuos): una región sin vértices interiores cuyos atributos
/// son afines pasa a ser un polígono; si no, se juntan por parejas en
/// cuadriláteros convexos. Los polígonos del archivo se quedan como están.
fn merge_coplanar(mesh: &mut Mesh, weights: Option<&[Vec<(u16, f32)>]>, morphs: &[FileMorph]) {
    // Si los vértices de la región se mueven igual con los huesos y las formas.
    let rigid = |cluster: &[usize]| -> bool {
        let first = mesh.faces[cluster[0]].verts[0] as usize;
        let verts = || cluster.iter().flat_map(|&t| mesh.faces[t].verts.iter().map(|&v| v as usize));
        let delta = |m: &FileMorph, v: usize| m.deltas.get(v).copied().unwrap_or_default();
        if morphs.iter().any(|m| verts().any(|v| delta(m, v).distance(delta(m, first)) > 1e-9)) {
            return false;
        }
        let Some(w) = weights else { return true };
        let of = |v: u32| w.get(v as usize).map_or(&[][..], Vec::as_slice);
        let first = of(mesh.faces[cluster[0]].verts[0]);
        let same = |x: &[(u16, f32)]| {
            let weight = |l: &[(u16, f32)], j: u16| l.iter().filter(|e| e.0 == j).map(|e| e.1).sum::<f32>();
            x.iter().chain(first).all(|&(j, _)| (weight(x, j) - weight(first, j)).abs() < 1e-3)
        };
        cluster.iter().all(|&t| mesh.faces[t].verts.iter().all(|&v| same(of(v))))
    };
    let n = mesh.faces.len();
    let is_tri: Vec<bool> = mesh.faces.iter().map(|f| f.verts.len() == 3).collect();
    let normal: Vec<DVec3> = (0..n).map(|f| mesh.face_normal(f)).collect();
    let edges = mesh.edge_faces();
    let cos_tol = 0.5f64.to_radians().cos();
    let mut done = vec![false; n];
    let mut out: Vec<Face> = Vec::with_capacity(n);
    for seed in 0..n {
        if done[seed] {
            continue;
        }
        done[seed] = true;
        if !is_tri[seed] {
            out.push(mesh.faces[seed].clone());
            continue;
        }
        let s = &mesh.faces[seed];
        let mut cluster = vec![seed];
        let mut k = 0;
        while k < cluster.len() {
            let t = cluster[k];
            k += 1;
            for (a, b) in mesh.faces[t].edges() {
                let [f, g] = edges[&edge_key(a, b)][..] else {
                    continue;
                };
                let u = if f == t { g } else { f };
                let face = &mesh.faces[u];
                if done[u]
                    || !is_tri[u]
                    || face.material != s.material
                    || face.tags != s.tags
                    || face.shading != s.shading
                    || normal[u].dot(normal[seed]) < cos_tol
                    || !face.edges().any(|e| e == (b, a))
                    || !same_corner(corner_at(&mesh.faces[t], a), corner_at(face, a))
                    || !same_corner(corner_at(&mesh.faces[t], b), corner_at(face, b))
                {
                    continue;
                }
                done[u] = true;
                cluster.push(u);
            }
        }
        if cluster.len() == 1 {
            out.push(s.clone());
            continue;
        }
        match rigid(&cluster).then(|| region_polygon(mesh, &cluster)).flatten() {
            Some(face) => out.push(face),
            None => out.extend(pair_quads(mesh, &cluster, 0.5)),
        }
    }
    mesh.faces = out;
}

fn tri_of(mesh: &Mesh, t: usize) -> [u32; 3] {
    let v = &mesh.faces[t].verts;
    [v[0], v[1], v[2]]
}

/// La región como un solo polígono (con agujeros si los tiene), si todos sus
/// vértices están en su borde (lazos simples) y los atributos de sus esquinas
/// son afines en el plano.
fn region_polygon(mesh: &Mesh, cluster: &[usize]) -> Option<Face> {
    let tri = |t: usize| tri_of(mesh, t);
    let tris: Vec<[u32; 3]> = cluster.iter().map(|&t| tri(t)).collect();
    let normal = crate::boolean::tris_normal(&tris, &mesh.positions);
    let (lp, holes) = boundary_loops(&tris, &mesh.positions, normal)?;
    let mut all: Vec<u32> = tris.iter().flatten().copied().collect();
    all.sort_unstable();
    all.dedup();
    if all.len() != lp.len() + holes.iter().map(Vec::len).sum::<usize>() {
        return None;
    }
    let first = &mesh.faces[cluster[0]];
    let corners: Vec<Corner> = lp
        .iter()
        .chain(holes.iter().flatten())
        .map(|&v| {
            let t = cluster.iter().find(|&&t| tri(t).contains(&v)).expect("vértice de la región");
            corner_at(&mesh.faces[*t], v)
        })
        .collect();
    let mut face = first.derived(Vec::new(), &[]);
    face.set_loops(lp.clone(), holes, &corners);
    if face.uvs().is_some() || face.colors().is_some() {
        let points: Vec<DVec3> = lp.iter().map(|&v| mesh.positions[v as usize]).collect();
        let field = AttrField::fit(&points, &face)?;
        for &t in cluster {
            let f = &mesh.faces[t];
            for (i, &v) in f.verts.iter().enumerate() {
                let want = f.corner(i);
                let got = field.eval(mesh.positions[v as usize]);
                let uv_ok = match (want.uv, got.uv) {
                    (Some(x), Some(y)) => (x - y).abs().max_element() < 1e-4,
                    (None, None) => true,
                    _ => false,
                };
                let color_ok = match (want.color, got.color) {
                    (Some(x), Some(y)) => (0..4).all(|k| (x[k] - y[k]).abs() < 2e-3),
                    (None, None) => true,
                    _ => false,
                };
                if !(uv_ok && color_ok) {
                    return None;
                }
            }
        }
    }
    Some(face)
}

/// Junta triángulos vecinos compatibles (mismo material, etiquetas y atributos
/// continuos en la arista, caras a `max_angle` grados como mucho) por parejas
/// en cuadriláteros convexos, primero los más parecidos a un rectángulo. Los
/// que no encuentran pareja se quedan igual.
fn pair_quads(mesh: &Mesh, cluster: &[usize], max_angle: f64) -> Vec<Face> {
    let cos_tol = max_angle.to_radians().cos();
    let inside: HashMap<usize, usize> = cluster.iter().enumerate().map(|(i, &t)| (t, i)).collect();
    let mut owner: HashMap<(u32, u32), usize> = HashMap::new();
    for &t in cluster {
        for e in mesh.faces[t].edges() {
            owner.insert(e, t);
        }
    }
    let mut candidates: Vec<(f64, usize, usize, Vec<u32>)> = Vec::new();
    for &t in cluster {
        let v = tri_of(mesh, t);
        for i in 0..3 {
            let (a, b, c) = (v[i], v[(i + 1) % 3], v[(i + 2) % 3]);
            let Some(&u) = owner.get(&(b, a)) else {
                continue;
            };
            if u <= t || !inside.contains_key(&u) {
                continue;
            }
            let (ft, fu) = (&mesh.faces[t], &mesh.faces[u]);
            let (nt, nu) = (mesh.face_normal(t), mesh.face_normal(u));
            if ft.material != fu.material
                || ft.tags != fu.tags
                || nt.dot(nu) < cos_tol
                || !same_corner(corner_at(ft, a), corner_at(fu, a))
                || !same_corner(corner_at(ft, b), corner_at(fu, b))
            {
                continue;
            }
            let normal = (nt + nu).normalize_or_zero();
            let Some(&d) = tri_of(mesh, u).iter().find(|&&x| x != a && x != b) else {
                continue;
            };
            let quad = vec![a, d, b, c];
            let pts: Vec<DVec3> = quad.iter().map(|&x| mesh.positions[x as usize]).collect();
            let mut score = 0.0;
            let mut convex = true;
            for k in 0..4 {
                let (p, q, r) = (pts[(k + 3) % 4], pts[k], pts[(k + 1) % 4]);
                let (e1, e2) = (q - p, r - q);
                if e1.cross(e2).dot(normal) <= 1e-9 * e1.length() * e2.length() {
                    convex = false;
                    break;
                }
                score += ((p - q).angle_between(r - q).to_degrees() - 90.0).abs();
            }
            if convex {
                candidates.push((score, t, u, quad));
            }
        }
    }
    candidates.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut used: HashMap<usize, bool> = HashMap::new();
    let mut out = Vec::new();
    for (_, t, u, quad) in candidates {
        if used.contains_key(&t) || used.contains_key(&u) {
            continue;
        }
        used.insert(t, true);
        used.insert(u, true);
        let (ft, fu) = (&mesh.faces[t], &mesh.faces[u]);
        let corners: Vec<Corner> = [quad[0], quad[1], quad[2], quad[3]]
            .iter()
            .map(|&v| if ft.verts.contains(&v) { corner_at(ft, v) } else { corner_at(fu, v) })
            .collect();
        out.push(ft.derived(quad, &corners));
    }
    for &t in cluster {
        if !used.contains_key(&t) {
            out.push(mesh.faces[t].clone());
        }
    }
    out
}

/// Junta las piezas de un archivo en una malla y su ángulo de suavizado.
/// Junta las piezas sin que compartan grupos de suavizado.
pub(crate) fn assemble(parts: Vec<Mesh>) -> Mesh {
    let mut mesh = Mesh::new();
    for mut m in parts {
        m.shift_groups(&mesh);
        mesh.append(&m);
    }
    mesh
}

#[cfg(test)]
mod tests;
