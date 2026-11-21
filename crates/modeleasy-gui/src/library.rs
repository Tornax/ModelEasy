//! Biblioteca de assets del menú «+»: objetos de otras escenas .json y
//! modelos de la carpeta de la escena y de `MODELEASY_LIBRARY`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Cada cuánto se vuelven a mirar las carpetas.
const REFRESH: Duration = Duration::from_secs(3);

pub struct Entry {
    pub file: PathBuf,
    pub object: Option<String>,
    /// Texto del menú: «objeto · archivo» o el archivo.
    pub label: String,
}

/// Grupo de assets de una carpeta.
pub struct Group {
    pub title: String,
    pub entries: Vec<Entry>,
}

#[derive(Default)]
pub struct Library {
    checked: Option<(Instant, Option<PathBuf>)>,
    groups: Vec<Group>,
}

impl Library {
    /// Los assets que se pueden añadir a la escena `scene` (sin ella misma).
    pub fn groups(&mut self, scene: Option<&Path>) -> &[Group] {
        let fresh = self
            .checked
            .as_ref()
            .is_some_and(|(t, s)| t.elapsed() < REFRESH && s.as_deref() == scene);
        if !fresh {
            self.groups = scan(scene);
            self.checked = Some((Instant::now(), scene.map(Path::to_path_buf)));
        }
        &self.groups
    }
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn scan(scene: Option<&Path>) -> Vec<Group> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(s) = scene {
        dirs.push(canonical(&modeleasy_core::Document::folder_of(s)));
    }
    if let Some(lib) = std::env::var_os("MODELEASY_LIBRARY") {
        let lib = canonical(Path::new(&lib));
        if !dirs.iter().any(|d| lib.starts_with(d)) {
            dirs.push(lib);
        }
    }
    let me = scene.map(canonical);
    dirs.iter()
        .filter_map(|dir| {
            let entries: Vec<Entry> = modeleasy_geom::import::entries(dir)
                .ok()?
                .into_iter()
                .filter(|(f, _)| me.as_ref() != Some(&canonical(f)))
                .map(|(file, object)| {
                    let rel = file.strip_prefix(dir).unwrap_or(&file).to_string_lossy().into_owned();
                    let label = match &object {
                        Some(o) => format!("{o} · {rel}"),
                        None => rel,
                    };
                    Entry { file, object, label }
                })
                .collect();
            (!entries.is_empty()).then(|| Group {
                title: dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned()),
                entries,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_folder_of_the_scene_without_itself() {
        let dir = std::env::temp_dir().join(format!("modeleasy-gui-biblioteca-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        let scene = |name: &str, objects: &str| {
            std::fs::write(dir.join(name), format!(r#"{{"name": "x", "objects": [{objects}]}}"#)).unwrap();
        };
        scene("salon.json", r#"{"name": "suelo", "ops": [{"op": "cube"}]}"#);
        scene("lib/muebles.json", r#"{"name": "silla", "ops": [{"op": "cube"}]}, {"name": "mesa", "ops": [{"op": "cube"}]}"#);
        std::fs::write(dir.join("lib/roca.stl"), "solid r\nendsolid r\n").unwrap();
        let mut lib = Library::default();
        let groups = lib.groups(Some(&dir.join("salon.json")));
        assert_eq!(groups.len(), 1);
        let labels: Vec<&str> = groups[0].entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["silla · lib/muebles.json", "mesa · lib/muebles.json", "lib/roca.stl"]);
        // Sin escena abierta no hay carpeta (salvo MODELEASY_LIBRARY).
        if std::env::var_os("MODELEASY_LIBRARY").is_none() {
            assert!(lib.groups(None).is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
