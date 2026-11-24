//! La escena abierta: ediciones con deshacer/rehacer, guardado automático y
//! recarga cuando otro programa (la CLI o el servidor MCP) modifica el archivo.
//!
//! Como en el servidor MCP, solo se escribe en disco una escena que evalúa bien:
//! un valor inválido a medio teclear se queda en memoria y se muestra el error.
//!
//! Se consulta la fecha y el tamaño del archivo cada poco en vez de usar
//! avisos del sistema: el MCP guarda con archivo temporal + renombrado, y un
//! vigilante sobre la ruta perdería el archivo nuevo tras el primer renombrado.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use modeleasy_core::Document;

const DISK_POLL: Duration = Duration::from_millis(250);
const UNDO_LIMIT: usize = 200;
/// Ediciones con la misma clave más seguidas que esto forman un solo paso de
/// deshacer (arrastrar un valor, por ejemplo).
const COALESCE: Duration = Duration::from_millis(700);
/// Se espera a que pare el arrastre para no escribir 60 veces por segundo.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(400);

/// Identifica una versión del archivo en disco.
type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub struct SceneFile {
    pub path: Option<PathBuf>,
    pub doc: Option<Document>,
    /// Último problema al leer el archivo (la escena anterior sigue visible).
    pub load_error: Option<String>,
    disk: Option<Stamp>,
    last_poll: Instant,
    /// Aumenta con cada cambio de `doc`.
    pub revision: u64,
    undo: Vec<Document>,
    redo: Vec<Document>,
    last_edit: Option<(String, Instant)>,
    /// `doc` tiene cambios que aún no están en disco.
    dirty: bool,
    /// Última revisión de `doc` que evaluó bien (la única que se puede guardar).
    valid_revision: Option<u64>,
    /// Archivos que importa la escena y su versión la última vez que se miró.
    imports: Vec<(PathBuf, Option<Stamp>)>,
}

impl SceneFile {
    pub fn empty() -> SceneFile {
        SceneFile {
            path: None,
            doc: None,
            load_error: None,
            disk: None,
            last_poll: Instant::now(),
            revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            dirty: false,
            valid_revision: None,
            imports: Vec::new(),
        }
    }

    pub fn open(path: PathBuf) -> SceneFile {
        let mut file = SceneFile::empty();
        file.disk = stamp(&path);
        match Document::load(&path) {
            Ok(mut doc) => {
                modeleasy_geom::import::refresh(&mut doc, None);
                file.doc = Some(doc);
            }
            Err(e) => file.load_error = Some(format!("{}: {e}", path.display())),
        }
        file.path = Some(path);
        file.revision = 1;
        file
    }

    pub fn file_name(&self) -> String {
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sin archivo".into())
    }

    /// Aplica un cambio guardando un paso de deshacer. Los cambios seguidos con
    /// la misma `key` se agrupan en un solo paso.
    pub fn edit(&mut self, key: &str, change: impl FnOnce(&mut Document)) {
        let coalesce = matches!(&self.last_edit, Some((k, t)) if !k.is_empty() && k == key && t.elapsed() < COALESCE);
        self.change(key, coalesce, change);
    }

    /// Paso de un gesto continuo (arrastrar un gizmo): todos los cambios con la
    /// misma `key` seguida forman un solo paso de deshacer, aunque el gesto se
    /// pare a medio camino. La clave debe ser única para cada gesto.
    pub fn edit_gesture(&mut self, key: &str, change: impl FnOnce(&mut Document)) {
        let coalesce = matches!(&self.last_edit, Some((k, _)) if !k.is_empty() && k == key);
        self.change(key, coalesce, change);
    }

    fn change(&mut self, key: &str, coalesce: bool, change: impl FnOnce(&mut Document)) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let before = doc.clone();
        change(doc);
        if *doc == before {
            return;
        }
        // Una op import nueva trae los materiales del archivo.
        modeleasy_geom::import::adopt(doc, Some(&before));
        if !coalesce {
            self.undo.push(before);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.last_edit = Some((key.to_string(), Instant::now()));
        self.changed();
    }

    /// Cambio puntual (añadir, borrar…): siempre es un paso de deshacer propio.
    pub fn apply(&mut self, change: impl FnOnce(&mut Document)) {
        self.last_edit = None;
        self.edit("", change);
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.dirty = true;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let (Some(previous), Some(doc)) = (self.undo.pop(), self.doc.as_mut()) else {
            return false;
        };
        self.redo.push(std::mem::replace(doc, previous));
        self.last_edit = None;
        self.changed();
        true
    }

    pub fn redo(&mut self) -> bool {
        let (Some(next), Some(doc)) = (self.redo.pop(), self.doc.as_mut()) else {
            return false;
        };
        self.undo.push(std::mem::replace(doc, next));
        self.last_edit = None;
        self.changed();
        true
    }

    /// La interfaz avisa de que esta revisión evaluó bien y se puede guardar.
    pub fn mark_valid(&mut self, revision: u64) {
        self.valid_revision = Some(revision);
    }

    /// Hay cambios en memoria que no están en disco.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn can_save(&self) -> bool {
        self.dirty && self.valid_revision == Some(self.revision) && self.path.is_some()
    }

    fn save(&mut self) -> Result<(), String> {
        let (Some(path), Some(doc)) = (self.path.clone(), self.doc.as_ref()) else {
            return Err("no hay escena abierta".into());
        };
        doc.save(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.disk = stamp(&path);
        self.load_error = None;
        self.dirty = false;
        Ok(())
    }

    /// Guarda ya lo pendiente si es válido (al cerrar la ventana).
    pub fn flush(&mut self) -> Option<String> {
        if !self.can_save() {
            return None;
        }
        self.save().err()
    }

    /// Si cambió un archivo importado o un plugin, pide evaluar otra vez (la
    /// evaluación rehace solo las mallas que los usan).
    fn poll_imports(&mut self) -> Option<String> {
        let files: Vec<(PathBuf, Option<Stamp>)> = self
            .doc
            .as_ref()
            .map(|d| {
                let mut files = modeleasy_geom::import::scene_files(d);
                files.extend(modeleasy_geom::plugin::scene_files(d));
                files
                    .into_iter()
                    .map(|p| {
                        let s = stamp(&p);
                        (p, s)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let changed: Vec<String> = files
            .iter()
            .filter(|(p, s)| self.imports.iter().any(|(q, t)| q == p && t != s))
            .map(|(p, _)| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()))
            .collect();
        self.imports = files;
        if changed.is_empty() {
            return None;
        }
        // Los huesos y clips siguen al archivo.
        if let Some(doc) = self.doc.as_mut() {
            modeleasy_geom::import::refresh(doc, None);
        }
        self.revision += 1;
        Some(format!("Recargado: cambió {}", changed.join(", ")))
    }

    /// Guardado automático y recarga si el archivo cambió en disco. Devuelve un
    /// mensaje para la barra de estado.
    pub fn poll(&mut self) -> Option<String> {
        if self.can_save() {
            let idle = self
                .last_edit
                .as_ref()
                .is_none_or(|(_, t)| t.elapsed() >= AUTOSAVE_DELAY);
            if idle {
                return Some(match self.save() {
                    Ok(()) => "Guardado".into(),
                    Err(e) => format!("No se pudo guardar: {e}"),
                });
            }
        }

        if self.last_poll.elapsed() < DISK_POLL {
            return None;
        }
        self.last_poll = Instant::now();
        let imported = self.poll_imports();
        let path = self.path.clone()?;
        let current = stamp(&path);
        if current == self.disk {
            return imported;
        }
        self.disk = current;
        if current.is_none() {
            return Some(format!("{} ya no existe", path.display()));
        }
        match Document::load(&path) {
            Ok(mut doc) => {
                modeleasy_geom::import::refresh(&mut doc, None);
                let had_error = self.load_error.take().is_some();
                if self.doc.as_ref() == Some(&doc) {
                    self.dirty = false;
                    return had_error.then(|| {
                        self.revision += 1;
                        "Recargado: el archivo vuelve a ser válido".to_string()
                    });
                }
                // El cambio externo gana, pero también se puede deshacer.
                let lost_edits = std::mem::take(&mut self.dirty);
                if let Some(old) = self.doc.replace(doc) {
                    self.undo.push(old);
                    self.redo.clear();
                }
                self.last_edit = None;
                self.revision += 1;
                Some(if lost_edits {
                    "Recargado: el archivo cambió en disco (Ctrl+Z recupera tus cambios sin guardar)"
                        .into()
                } else {
                    "Recargado: el archivo cambió en disco".into()
                })
            }
            Err(e) => {
                // Si alguien lo escribe sin renombrado puede estar a medias: la
                // fecha volverá a cambiar al terminar y se reintentará.
                self.load_error = Some(format!("{}: {e}", path.display()));
                self.revision += 1;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("modeleasy-gui-{}-{name}.json", std::process::id()))
    }

    fn force_poll(file: &mut SceneFile) -> Option<String> {
        file.last_poll = Instant::now() - DISK_POLL;
        file.poll()
    }

    #[test]
    fn reloads_external_changes() {
        let path = temp_path("reload");
        Document::new("a").save(&path).unwrap();
        let mut file = SceneFile::open(path.clone());
        assert_eq!(file.doc.as_ref().unwrap().name, "a");
        let rev = file.revision;
        assert!(force_poll(&mut file).is_none());

        // El tamaño cambia aunque la fecha tenga poca resolución.
        Document::new("otra escena").save(&path).unwrap();
        assert!(force_poll(&mut file).is_some_and(|m| m.contains("Recargado")));
        assert_eq!(file.doc.as_ref().unwrap().name, "otra escena");
        assert!(file.revision > rev);

        // Un archivo roto deja la escena anterior y guarda el error.
        std::fs::write(&path, "{ roto").unwrap();
        assert!(force_poll(&mut file).is_none());
        assert!(file.load_error.is_some());
        assert_eq!(file.doc.as_ref().unwrap().name, "otra escena");

        Document::new("otra escena").save(&path).unwrap();
        assert!(force_poll(&mut file).is_some());
        assert!(file.load_error.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_reports_error() {
        let file = SceneFile::open(temp_path("no-existe"));
        assert!(file.doc.is_none());
        assert!(file.load_error.is_some());
    }
    fn age_last_edit(file: &mut SceneFile) {
        if let Some((_, t)) = &mut file.last_edit {
            *t = Instant::now() - COALESCE.max(AUTOSAVE_DELAY);
        }
    }

    #[test]
    fn coalesces_repeated_edits_but_not_applies() {
        let mut file = SceneFile::empty();
        file.doc = Some(Document::new("t"));
        for name in ["a", "ab", "abc"] {
            file.edit("nombre", |d| d.name = name.into());
        }
        file.apply(|d| {
            d.materials.push(modeleasy_core::Material::new(
                "m",
                modeleasy_core::Color::GRAY,
            ))
        });
        file.apply(|d| d.materials[0].roughness = 0.1);
        assert!(file.undo());
        assert_eq!(file.doc.as_ref().unwrap().materials[0].roughness, 0.6);
        assert!(file.undo());
        assert!(file.doc.as_ref().unwrap().materials.is_empty());
        assert_eq!(file.doc.as_ref().unwrap().name, "abc");
        assert!(file.undo());
        assert_eq!(file.doc.as_ref().unwrap().name, "t");
        assert!(!file.can_undo());
        assert!(file.redo());
        assert_eq!(file.doc.as_ref().unwrap().name, "abc");

        // Un gesto es un solo paso aunque pase tiempo entre cambios.
        for x in [1.0, 2.0, 3.0] {
            file.edit_gesture("gizmo#1", |d| d.objects.push(modeleasy_core::Object::new(format!("o{x}"))));
            age_last_edit(&mut file);
        }
        assert_eq!(file.doc.as_ref().unwrap().objects.len(), 3);
        assert!(file.undo());
        assert!(file.doc.as_ref().unwrap().objects.is_empty());
        assert!(file.redo());

        // Un cambio que no cambia nada no deja paso de deshacer.
        let rev = file.revision;
        file.edit("nombre", |d| d.name = "abc".into());
        assert_eq!(file.revision, rev);
    }

    #[test]
    fn saves_only_valid_revisions() {
        let path = temp_path("save");
        Document::new("a").save(&path).unwrap();
        let mut file = SceneFile::open(path.clone());
        file.mark_valid(file.revision);

        file.edit("nombre", |d| d.name = "b".into());
        age_last_edit(&mut file);
        // Aún no se sabe si la revisión nueva es válida: no se guarda.
        assert!(file.poll().is_none_or(|m| !m.contains("Guardado")));
        assert!(file.is_dirty());
        assert_eq!(Document::load(&path).unwrap().name, "a");

        file.mark_valid(file.revision);
        assert_eq!(file.poll().as_deref(), Some("Guardado"));
        assert!(!file.is_dirty());
        assert_eq!(Document::load(&path).unwrap().name, "b");
        // Su propio guardado no cuenta como cambio externo.
        assert!(force_poll(&mut file).is_none());

        // Deshacer también se guarda.
        assert!(file.undo());
        file.mark_valid(file.revision);
        assert_eq!(file.poll().as_deref(), Some("Guardado"));
        assert_eq!(Document::load(&path).unwrap().name, "a");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn external_change_is_an_undoable_step() {
        let path = temp_path("external");
        Document::new("original").save(&path).unwrap();
        let mut file = SceneFile::open(path.clone());
        // Un cambio inválido sin guardar no bloquea la recarga.
        file.edit("nombre", |d| d.name = "a medias".into());
        Document::new("desde el MCP").save(&path).unwrap();
        let msg = force_poll(&mut file).unwrap();
        assert!(msg.contains("Ctrl+Z"), "{msg}");
        assert_eq!(file.doc.as_ref().unwrap().name, "desde el MCP");
        assert!(!file.is_dirty());
        assert!(file.undo());
        assert_eq!(file.doc.as_ref().unwrap().name, "a medias");
        assert!(file.undo());
        assert_eq!(file.doc.as_ref().unwrap().name, "original");
        let _ = std::fs::remove_file(&path);
    }
}
