//! Objetos de otra escena .json: la biblioteca de assets.
//!
//! Del objeto pedido se toman su malla y las de sus hijos visibles, en el
//! espacio local del objeto; sin objeto, todo lo visible en el espacio del
//! mundo. Solo se evalúan esas mallas y las que usan (con sus propios
//! imports, relativos a su carpeta): un error en otro objeto no las impide. Cada objeto es una pieza (etiqueta con su nombre),
//! las caras sin material reciben el de su objeto y los materiales llegan
//! completos (con sus texturas procedurales). Las formas clave llegan como
//! las de un glTF: la malla base, sus desplazamientos y las pistas `shapes`
//! de las animaciones; los esqueletos, los hijos animados y los objetos
//! pegados a huesos, como un esqueleto del archivo (`scene_rig`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::{DMat4, DVec3};
use modeleasy_core::{Document, Interp};

use super::{
    cached, clean_name, file_stamp, is_scene, load, remember, scene_assets, FileMaterial, FileMorph,
    FileMorphAnimation, FileMorphChannel, Imported, Stamp,
};
use crate::eval::EvaluatedScene;
use crate::mesh::Mesh;

thread_local! {
    /// Escenas que se están leyendo en este hilo (para cortar los ciclos).
    static OPEN: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Quita la escena de `OPEN` al terminar, también si algo entra en pánico.
struct Opened;

impl Drop for Opened {
    fn drop(&mut self) {
        OPEN.with(|o| o.borrow_mut().pop());
    }
}

/// Hace `f` con la escena `path` abierta, cortando los ciclos de import.
fn opened<T>(path: &Path, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if OPEN.with(|o| o.borrow().contains(&key)) {
        return Err("se importa a sí misma (ciclo de ops import entre escenas)".into());
    }
    if OPEN.with(|o| o.borrow().len()) >= 16 {
        return Err("más de 16 escenas importadas unas dentro de otras".into());
    }
    OPEN.with(|o| o.borrow_mut().push(key));
    let _open = Opened;
    f()
}

/// Lee una escena con lo que derivan sus import (huesos y clips) al día.
fn load_scene(path: &Path) -> Result<Document, String> {
    let mut doc = Document::load(path)?;
    opened(path, || {
        super::refresh(&mut doc, None);
        Ok(())
    })?;
    Ok(doc)
}

/// Evalúa para importarlo el objeto `object` de la escena `doc`, leída de
/// `path` (con sus hijos visibles; None = todo lo visible).
fn evaluated(path: &Path, doc: &Document, object: Option<&str>) -> Result<EvaluatedScene, String> {
    opened(path, || crate::eval::evaluate_meshes(doc, &included(doc, object)?))
}

pub(crate) fn read(path: &Path, object: Option<&str>) -> Result<Imported, String> {
    let doc = load_scene(path)?;
    let scene = evaluated(path, &doc, object)?;
    opened(path, || part(&doc, &scene, object))
}

/// Los objetos que trae importar `object` (él, el primero, y sus hijos
/// visibles; None = todo lo visible).
fn included(doc: &Document, object: Option<&str>) -> Result<Vec<usize>, String> {
    let all = 0..doc.objects.len();
    let Some(name) = object else {
        return Ok(all.filter(|&i| doc.world_matrix(i).1).collect());
    };
    let r = doc.object_index(name).ok_or_else(|| {
        let roots: Vec<&str> = assets_of(doc).into_iter().map(|i| doc.objects[i].name.as_str()).collect();
        format!("no existe el objeto '{name}'; objetos: {}", roots.join(", "))
    })?;
    // El pedido, el primero.
    Ok(std::iter::once(r).chain(all.filter(|&i| visible_under(doc, i, r))).collect())
}

/// El objeto `object` de la escena (con sus hijos visibles) en su espacio
/// local, o toda la escena visible si es None. `scene` tiene que llevar esos
/// objetos (`evaluate_meshes` con `included`).
pub fn part(doc: &Document, scene: &EvaluatedScene, object: Option<&str>) -> Result<Imported, String> {
    let included = included(doc, object)?;
    let evaluated: Vec<&crate::eval::EvaluatedObject> = included
        .iter()
        .map(|&i| scene.at(i).ok_or_else(|| format!("el objeto '{}' no está evaluado", doc.objects[i].name)))
        .collect::<Result<_, _>>()?;
    let base = match object {
        Some(_) => evaluated[0].world.inverse(),
        None => DMat4::IDENTITY,
    };
    let mut mesh = Mesh::new();
    let mut pieces = Vec::new();
    let mut notes = Vec::new();
    let mut offsets = Vec::new();
    // Formas clave: las del mismo nombre en varios objetos son una sola.
    let mut morphs: Vec<FileMorph> = Vec::new();
    for e in &evaluated {
        // La malla sin formas: los pesos en reposo pasan a las formas clave del que importa.
        let mut m = (**e.basis()).clone();
        if let Some(mat) = &e.material {
            let id = m.material_id(mat);
            for f in m.faces.iter_mut().filter(|f| f.material.is_none()) {
                f.material = Some(id);
            }
        }
        let piece = match clean_name(&e.name) {
            n if n.is_empty() => "pieza".to_string(),
            n => n,
        };
        let tag = m.tag_id(&piece);
        // El sombreado de cada objeto va en sus caras (con su smooth_angle).
        for f in &mut m.faces {
            f.add_tag(tag);
            f.shading.angle = Some(f.shading.angle_or(e.smooth_angle) as f32);
        }
        let to_import = base * e.world;
        m.transform(to_import);
        m.shift_groups(&mesh);
        let offset = mesh.positions.len();
        offsets.push(offset);
        mesh.append(&m);
        if let Some(shapes) = &e.shapes {
            for (k, name) in shapes.names.iter().enumerate() {
                let id = morphs.iter().position(|f| &f.name == name).unwrap_or_else(|| {
                    morphs.push(FileMorph { name: name.clone(), weight: shapes.weights[k], deltas: Vec::new() });
                    morphs.len() - 1
                });
                if morphs[id].weight != shapes.weights[k] {
                    notes.push(format!("la forma '{name}' pesa distinto en sus objetos: se usa un peso"));
                }
                let deltas = &mut morphs[id].deltas;
                deltas.resize(offset, DVec3::ZERO);
                deltas.extend(shapes.deltas[k].iter().map(|d| to_import.transform_vector3(*d)));
            }
        }
        pieces.push(piece);
        let src = &doc.objects[e.mesh_source];
        if src.bake.is_some() || src.lod.is_some() || src.collision.is_some() {
            notes.push("sin bake, lod ni collision (van en el objeto que importa)".to_string());
        }
    }
    for m in &mut morphs {
        m.deltas.resize(mesh.positions.len(), DVec3::ZERO);
    }
    let names: Vec<&str> = evaluated.iter().map(|e| e.name.as_str()).collect();
    let morph_animations = shape_animations(doc, &names, &morphs, &mut notes);
    let root = object.map(|_| included[0]);
    let rig = super::scene_rig::scene_rig(doc, &included, &evaluated, &offsets, root, &mut notes)?;
    let materials = mesh
        .material_names
        .iter()
        .map(|n| FileMaterial { scene: doc.material(n).cloned(), ..FileMaterial::plain(n.clone()) })
        .collect();
    if mesh.is_empty() {
        return Err("no tiene caras visibles".into());
    }
    notes.sort();
    notes.dedup();
    Ok(Imported { mesh, materials, notes, pieces, morphs, morph_animations, rig, ..Imported::default() })
}

/// Las pistas `shapes` de los objetos `names` en cada animación de la
/// escena, como canales de las formas `morphs` (las suaves, muestreadas a 30
/// fps). Si dos objetos animan una forma del mismo nombre, manda el primero.
fn shape_animations(
    doc: &Document,
    names: &[&str],
    morphs: &[FileMorph],
    notes: &mut Vec<String>,
) -> Vec<FileMorphAnimation> {
    let mut out = Vec::new();
    for a in &doc.animations {
        let mut channels: Vec<FileMorphChannel> = Vec::new();
        for name in names {
            let Some(track) = a.track(name, None) else {
                continue;
            };
            for (shape, keys) in track.shapes.iter().filter(|(_, k)| !k.is_empty()) {
                let Some(morph) = morphs.iter().position(|m| &m.name == shape) else {
                    continue;
                };
                if channels.iter().any(|c| c.morph == morph) {
                    notes.push(format!("varios objetos animan la forma '{shape}' en '{}': se usa una", a.name));
                    continue;
                }
                let (times, values) = match track.interpolation {
                    Interp::Smooth => {
                        let end = keys.last().map_or(0.0, |k| k.0);
                        let n = (end * 30.0).ceil().max(1.0) as usize;
                        let times: Vec<f64> = (0..=n).map(|s| end * s as f64 / n as f64).collect();
                        let values = times
                            .iter()
                            .map(|&t| track.shape_weight(shape, t, a.looping).unwrap_or(0.0))
                            .collect();
                        (times, values)
                    }
                    _ => keys.iter().copied().unzip(),
                };
                channels.push(FileMorphChannel {
                    morph,
                    step: track.interpolation == Interp::Step,
                    times,
                    values,
                });
            }
        }
        if !channels.is_empty() {
            out.push(FileMorphAnimation { name: a.name.clone(), looping: a.looping, channels });
        }
    }
    out
}

/// Hijo (o nieto…) visible de `root`: él y los que hay entre los dos lo son.
fn visible_under(doc: &Document, mut i: usize, root: usize) -> bool {
    loop {
        if !doc.objects[i].visible {
            return false;
        }
        match doc.objects[i].parent.as_deref().and_then(|p| doc.object_index(p)) {
            Some(p) if p == root => return true,
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// Objetos de una escena que se ofrecen como assets: los de la raíz visibles.
pub fn assets_of(doc: &Document) -> Vec<usize> {
    (0..doc.objects.len())
        .filter(|&i| doc.objects[i].parent.is_none() && doc.objects[i].visible)
        .collect()
}

/// Un asset de la biblioteca: un archivo y, si es una escena, uno de sus objetos.
#[derive(Clone, Debug)]
pub struct Asset {
    pub file: PathBuf,
    pub object: Option<String>,
    pub data: Result<Arc<Imported>, String>,
}

impl Asset {
    /// Contiene `filter` (sin mayúsculas) en el archivo, el objeto o una
    /// etiqueta de su malla (piezas y etiquetas de sus ops); vacío = todos.
    pub fn matches(&self, filter: &str) -> bool {
        let f = filter.trim().to_lowercase();
        f.is_empty()
            || self.file.to_string_lossy().to_lowercase().contains(&f)
            || self.object.as_deref().is_some_and(|o| o.to_lowercase().contains(&f))
            || self
                .data
                .as_ref()
                .is_ok_and(|d| d.mesh.tag_names.iter().any(|t| t.to_lowercase().contains(&f)))
    }

    /// Nombre corto: el objeto o el nombre del archivo.
    pub fn label(&self) -> String {
        self.object.clone().unwrap_or_else(|| {
            self.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        })
    }
}

/// Extensiones que la op import sabe leer.
pub const EXTENSIONS: [&str; 5] = ["json", "glb", "gltf", "obj", "stl"];

/// Los assets de una carpeta sin leerlos (barato): cada objeto de la raíz de
/// las escenas .json y cada modelo, en sus subcarpetas también (salvo las
/// ocultas, las de texturas y las de plugins).
pub fn entries(dir: &Path) -> Result<Vec<(PathBuf, Option<String>)>, String> {
    if !dir.is_dir() {
        return Err(format!("no existe la carpeta {}", dir.display()));
    }
    let mut files = Vec::new();
    collect(dir, &mut files, 0);
    files.sort();
    let mut out = Vec::new();
    for file in files {
        if is_scene(&file) {
            // Un .json que no es una escena (o sin objetos) no da assets.
            out.extend(scene_assets(&file).into_iter().map(|n| (file.clone(), Some(n))));
        } else {
            out.push((file, None));
        }
    }
    Ok(out)
}

/// Una escena leída de disco, con su versión (o el error al leerla).
type LoadedScene = (PathBuf, Option<Stamp>, Result<Document, String>);

/// Los assets de una carpeta (`entries`) leídos: medidas, piezas, materiales.
/// Cada escena se lee una vez para todos sus objetos y de cada uno se evalúa
/// solo lo que necesita (con la caché, lo que comparten se hace una vez).
pub fn catalog(dir: &Path) -> Result<Vec<Asset>, String> {
    let mut out: Vec<Asset> = Vec::new();
    let mut scene: Option<LoadedScene> = None;
    for (file, object) in entries(dir)? {
        let Some(name) = object else {
            let data = load(&file);
            out.push(Asset { file, object: None, data });
            continue;
        };
        let st = file_stamp(&file);
        let key = (file.clone(), Some(name.clone()), (true, 0f64.to_bits()));
        if let Some(data) = st.and_then(|st| cached(&key, st)) {
            out.push(Asset { file, object: Some(name), data: Ok(data) });
            continue;
        }
        if scene.as_ref().is_none_or(|(f, _, _)| *f != file) {
            scene = Some((file.clone(), st, load_scene(&file)));
        }
        let (_, st, doc) = scene.as_ref().expect("escena leída");
        let data = doc
            .as_ref()
            .map_err(String::clone)
            .and_then(|d| {
                let scene = evaluated(&file, d, Some(&name))?;
                opened(&file, || part(d, &scene, Some(&name)))
            })
            .map(Arc::new)
            .map_err(|e| format!("{}: {e}", file.display()));
        if let (Ok(data), Some(st)) = (&data, st) {
            remember(key, *st, data.clone());
        }
        out.push(Asset { file, object: Some(name), data });
    }
    Ok(out)
}

/// Como mucho, cuántos archivos se miran.
const MAX_FILES: usize = 500;

fn collect(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if out.len() >= MAX_FILES {
            return;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            // Las carpetas plugins tienen manifiestos (op plugin), no escenas.
            if depth < 6 && !name.ends_with("_texturas") && name != "plugins" {
                collect(&p, out, depth + 1);
            }
        } else {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if EXTENSIONS.contains(&ext.as_str()) {
                out.push(p);
            }
        }
    }
}
