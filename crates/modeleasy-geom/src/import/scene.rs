//! Objetos de otra escena .json: la biblioteca de assets.
//!
//! La escena se evalúa entera (con sus propios imports, relativos a su
//! carpeta) y del objeto pedido se toman su malla y las de sus hijos
//! visibles, en el espacio local del objeto; sin objeto, todo lo visible en
//! el espacio del mundo. Cada objeto es una pieza (etiqueta con su nombre),
//! las caras sin material reciben el de su objeto y los materiales llegan
//! completos (con sus texturas procedurales).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::DMat4;
use modeleasy_core::Document;

use super::{
    cached, clean_name, file_stamp, is_scene, load, remember, scene_assets, FileMaterial, Imported, Stamp,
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

/// Carga y evalúa una escena para importarla (cortando los ciclos de import).
fn evaluated(path: &Path) -> Result<(Document, EvaluatedScene), String> {
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if OPEN.with(|o| o.borrow().contains(&key)) {
        return Err("se importa a sí misma (ciclo de ops import entre escenas)".into());
    }
    if OPEN.with(|o| o.borrow().len()) >= 16 {
        return Err("más de 16 escenas importadas unas dentro de otras".into());
    }
    OPEN.with(|o| o.borrow_mut().push(key));
    let _open = Opened;
    let doc = Document::load(path)?;
    let scene = crate::eval::evaluate(&doc)?;
    Ok((doc, scene))
}

pub(crate) fn read(path: &Path, object: Option<&str>) -> Result<Imported, String> {
    let (doc, scene) = evaluated(path)?;
    part(&doc, &scene, object)
}

/// El objeto `object` de la escena (con sus hijos visibles) en su espacio
/// local, o toda la escena visible si es None.
pub fn part(doc: &Document, scene: &EvaluatedScene, object: Option<&str>) -> Result<Imported, String> {
    let (base, included): (DMat4, Vec<usize>) = match object {
        Some(name) => {
            let r = doc.object_index(name).ok_or_else(|| {
                let roots: Vec<&str> =
                    assets_of(doc).into_iter().map(|i| doc.objects[i].name.as_str()).collect();
                format!("no existe el objeto '{name}'; objetos: {}", roots.join(", "))
            })?;
            let inc = (0..doc.objects.len()).filter(|&i| i == r || visible_under(doc, i, r)).collect();
            (scene.objects[r].world.inverse(), inc)
        }
        None => (DMat4::IDENTITY, scene.objects.iter().filter(|o| o.visible).map(|o| o.index).collect()),
    };
    let mut mesh = Mesh::new();
    let mut pieces = Vec::new();
    let mut notes = Vec::new();
    for &i in &included {
        let e = &scene.objects[i];
        let mut m = (*e.mesh).clone();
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
        for f in &mut m.faces {
            f.add_tag(tag);
        }
        m.transform(base * e.world);
        mesh.append(&m);
        pieces.push(piece);
        let src = &doc.objects[e.mesh_source];
        if src.skeleton.is_some() {
            notes.push("sin esqueleto (malla en reposo)".to_string());
        }
        if src.bake.is_some() || src.lod.is_some() || src.collision.is_some() {
            notes.push("sin bake, lod ni collision (van en el objeto que importa)".to_string());
        }
    }
    if !doc.animations.is_empty() {
        notes.push("sin animaciones".to_string());
    }
    let materials = mesh
        .material_names
        .iter()
        .map(|n| FileMaterial { scene: doc.material(n).cloned(), ..FileMaterial::plain(n.clone()) })
        .collect();
    // Un solo ángulo para todo: el del primero que tenga (el objeto pedido va antes que sus hijos).
    let smooth_angle = included.iter().find_map(|&i| scene.objects[i].smooth_angle);
    if included
        .iter()
        .any(|&i| scene.objects[i].smooth_angle.is_some_and(|a| Some(a) != smooth_angle))
    {
        notes.push("sus objetos tienen distinto smooth_angle: se usa uno".to_string());
    }
    if mesh.is_empty() {
        return Err("no tiene caras visibles".into());
    }
    notes.sort();
    notes.dedup();
    Ok(Imported { mesh, materials, smooth_angle, notes, pieces, ..Imported::default() })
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
/// ocultas y las de texturas).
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

/// Una escena leída de disco, con su versión y su evaluación (o el error).
type LoadedScene = (PathBuf, Option<Stamp>, Result<(Document, EvaluatedScene), String>);

/// Los assets de una carpeta (`entries`) leídos: medidas, piezas, materiales.
/// Cada escena se evalúa una vez para todos sus objetos.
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
            scene = Some((file.clone(), st, evaluated(&file)));
        }
        let (_, st, evaluated) = scene.as_ref().expect("escena evaluada");
        let data = match evaluated {
            Ok((d, s)) => {
                part(d, s, Some(&name)).map(Arc::new).map_err(|e| format!("{}: {e}", file.display()))
            }
            Err(e) => Err(format!("{}: {e}", file.display())),
        };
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
            if depth < 6 && !name.ends_with("_texturas") {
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
