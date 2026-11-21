//! Niveles de detalle (LOD): la malla del objeto simplificada a varias
//! fracciones de sus triángulos. No se guardan en la escena: se calculan al
//! exportar, en las vistas previas y en la interfaz, y se recuerdan por su
//! contenido.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use modeleasy_core::{Document, Lod};

use crate::eval::EvaluatedScene;
use crate::mesh::Mesh;
use crate::report::fmt_num;

/// Un nivel (LOD1 en adelante).
#[derive(Clone, Debug)]
pub struct LodLevel {
    /// Fracción pedida.
    pub ratio: f64,
    pub mesh: Arc<Mesh>,
    pub triangles: usize,
    /// Desviación estimada respecto a la malla original, en metros.
    pub error: f64,
}

type Cache = Mutex<Vec<(u64, Arc<Vec<LodLevel>>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

const CACHE_ENTRIES: usize = 32;

/// Los niveles de una malla (simplificados desde la original, no en cadena:
/// cada uno con el menor error posible para su número de triángulos).
pub fn lod_levels(mesh: &Mesh, lod: &Lod) -> Arc<Vec<LodLevel>> {
    let levels = lod.levels();
    let mut h = DefaultHasher::new();
    crate::bake::hash_mesh(mesh, &mut h);
    levels.iter().map(|r| r.to_bits()).collect::<Vec<_>>().hash(&mut h);
    let key = h.finish();
    {
        let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, l)) = cache.iter().find(|(k, _)| *k == key) {
            return l.clone();
        }
    }
    let total = mesh.triangle_count();
    let out: Vec<LodLevel> = std::thread::scope(|s| {
        let jobs: Vec<_> = levels
            .iter()
            .map(|&ratio| {
                s.spawn(move || {
                    let target = ((total as f64) * ratio).round() as usize;
                    let r = crate::simplify::simplify(mesh, None, target, f64::INFINITY);
                    LodLevel { ratio, triangles: r.triangles, error: r.error, mesh: Arc::new(r.mesh) }
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().expect("simplificación")).collect()
    });
    let out = Arc::new(out);
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.push((key, out.clone()));
    if cache.len() > CACHE_ENTRIES {
        cache.remove(0);
    }
    out
}

/// Los niveles del objeto `index` (los de su original si es una instancia).
pub fn object_levels(doc: &Document, scene: &EvaluatedScene, index: usize) -> Option<Arc<Vec<LodLevel>>> {
    let o = scene.objects.iter().find(|o| o.index == index)?;
    let lod = doc.objects[o.mesh_source].lod.as_ref()?;
    (!o.mesh.is_empty()).then(|| lod_levels(&o.mesh, lod))
}

/// La malla del objeto en el nivel `level` (0 = la suya; si no tiene tantos,
/// el último).
pub fn mesh_at(doc: &Document, scene: &EvaluatedScene, index: usize, level: usize) -> Option<Arc<Mesh>> {
    let o = scene.objects.iter().find(|o| o.index == index)?;
    if level == 0 {
        return Some(o.mesh.clone());
    }
    match object_levels(doc, scene, index) {
        Some(levels) if !levels.is_empty() => Some(levels[(level - 1).min(levels.len() - 1)].mesh.clone()),
        _ => Some(o.mesh.clone()),
    }
}

/// Informe de LOD y presupuesto del objeto; None si no tiene lod.
pub fn report(doc: &Document, scene: &EvaluatedScene, index: usize) -> Option<String> {
    let o = scene.objects.iter().find(|o| o.index == index)?;
    let lod = doc.objects[o.mesh_source].lod.as_ref()?;
    let total = o.mesh.triangle_count();
    let mut s = format!("LOD0 {total} tris");
    if lod.budget > 0 {
        if total > lod.budget as usize {
            s += &format!(
                " (! se pasa del presupuesto de {} en {}: añade una op simplify o baja segments)",
                lod.budget,
                total - lod.budget as usize
            );
        } else {
            s += &format!(" (presupuesto {})", lod.budget);
        }
    }
    if let Some(levels) = object_levels(doc, scene, index) {
        for (k, l) in levels.iter().enumerate() {
            s += &format!(" · LOD{} {} tris (~{} m)", k + 1, l.triangles, fmt_num(l.error));
            let wanted = ((total as f64) * l.ratio).round() as usize;
            if l.triangles > wanted + wanted / 10 + 2 {
                s += " (! no baja más sin romper bordes o costuras)";
            }
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_shrink_and_are_remembered() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
            {"name": "e", "lod": {"levels": [0.5, 0.1], "budget": 1000},
             "ops": [{"op": "sphere", "segments": 32, "rings": 16}, {"op": "uv", "mode": "unwrap"}]},
            {"name": "f", "instance_of": "e", "position": [2, 0, 0]}]}"#,
        )
        .unwrap();
        let scene = crate::evaluate(&doc).unwrap();
        let levels = object_levels(&doc, &scene, 0).unwrap();
        let total = scene.objects[0].mesh.triangle_count();
        assert_eq!(levels.len(), 2);
        assert!(levels[0].triangles <= total / 2 + 2 && levels[1].triangles <= total / 10 + 2);
        assert!(levels[0].error < levels[1].error);
        for l in levels.iter() {
            assert!(l.mesh.faces.iter().all(|f| f.uvs().is_some()));
            assert!(crate::analyze(&l.mesh).issues().is_empty());
        }
        // La instancia usa los mismos (recordados).
        assert!(Arc::ptr_eq(&levels, &object_levels(&doc, &scene, 1).unwrap()));
        let r = report(&doc, &scene, 0).unwrap();
        assert!(r.starts_with(&format!("LOD0 {total} tris (presupuesto 1000) · LOD1")), "{r}");
        assert!(mesh_at(&doc, &scene, 0, 9).unwrap().triangle_count() == levels[1].triangles);

        let mut tight = doc.clone();
        tight.objects[0].lod.as_mut().unwrap().budget = 100;
        assert!(report(&tight, &scene, 0).unwrap().contains("se pasa del presupuesto"));
        let mut bad = doc.clone();
        bad.objects[0].lod.as_mut().unwrap().levels = vec![0.2, 0.5];
        assert!(bad.validate().iter().any(|p| p.contains("lod")));
    }
}
