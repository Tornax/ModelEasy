//! Formas clave evaluadas: cuánto se mueve cada vértice de la malla base en
//! cada forma, y la mezcla con unos pesos (lo que hace un motor con los morph
//! targets del glTF).

use std::sync::Arc;

use glam::DVec3;
use modeleasy_core::{Op, ShapeKey};

use crate::eval::{evaluate_ops_with, Context};
use crate::mesh::Mesh;

#[derive(Clone, Debug)]
pub struct Shapes {
    pub names: Vec<String>,
    /// Pesos en reposo (los de la escena).
    pub weights: Vec<f64>,
    /// Desplazamiento de cada vértice de `basis` en cada forma (entera).
    pub deltas: Vec<Vec<DVec3>>,
    /// La malla sin formas (pesos 0).
    pub basis: Arc<Mesh>,
}

impl Shapes {
    /// La malla base con estos pesos (uno por forma).
    pub fn morph(&self, weights: &[f64]) -> Mesh {
        let mut out = (*self.basis).clone();
        for (d, &w) in self.deltas.iter().zip(weights) {
            if w != 0.0 {
                for (p, d) in out.positions.iter_mut().zip(d) {
                    *p += *d * w;
                }
            }
        }
        out
    }

    /// La malla con los pesos en reposo (la base si todos son 0).
    pub fn rest(&self) -> Arc<Mesh> {
        if self.weights.iter().all(|w| *w == 0.0) {
            self.basis.clone()
        } else {
            Arc::new(self.morph(&self.weights))
        }
    }

    /// Lo más que se mueve un vértice en cada forma.
    pub fn reach(&self) -> Vec<f64> {
        self.deltas.iter().map(|d| d.iter().map(|v| v.length()).fold(0.0, f64::max)).collect()
    }
}

/// Las mismas caras con los mismos vértices.
fn same_topology(a: &Mesh, b: &Mesh) -> bool {
    a.positions.len() == b.positions.len()
        && a.faces.len() == b.faces.len()
        && a.faces.iter().zip(&b.faces).all(|(f, g)| f.verts == g.verts && f.holes == g.holes)
}

/// Evalúa las formas clave de un objeto cuyas `ops` dan la malla `basis`
/// (con el mismo contexto: herramientas y carpeta).
pub fn compute(keys: &[ShapeKey], ops: &[Op], basis: Arc<Mesh>, ctx: Context) -> Result<Shapes, String> {
    let mut deltas = Vec::with_capacity(keys.len());
    for k in keys {
        let who = format!("forma clave '{}'", k.name);
        let shaped = if k.params.is_empty() {
            // Solo ops al final: se parte de la malla ya hecha.
            let mut m = (*basis).clone();
            for (i, op) in k.ops.iter().enumerate() {
                crate::eval::apply_op_with(&mut m, op, ctx)
                    .map_err(|e| format!("{who}: op {i} ({}): {e}", op.name()))?;
            }
            m
        } else {
            let list = k.apply_to(ops).map_err(|e| format!("{who}: {e}"))?;
            evaluate_ops_with(&list, ctx).map_err(|e| format!("{who}: {e}"))?
        };
        let shaped = match &k.sculpt {
            Some(sc) => {
                let mut m = shaped;
                crate::surface::sculpt(&mut m, &sc.surface, &sc.offsets);
                m
            }
            None => shaped,
        };
        if !same_topology(&basis, &shaped) {
            return Err(format!(
                "{who}: cambia la topología ({} vértices y {} caras frente a {} y {}): solo puede mover \
                 vértices (translate, rotate o scale con falloff, smooth; parámetros que no cambien el número de caras)",
                shaped.positions.len(),
                shaped.faces.len(),
                basis.positions.len(),
                basis.faces.len()
            ));
        }
        deltas.push(shaped.positions.iter().zip(&basis.positions).map(|(a, b)| *a - *b).collect());
    }
    Ok(Shapes {
        names: keys.iter().map(|k| k.name.clone()).collect(),
        weights: keys.iter().map(|k| k.weight).collect(),
        deltas,
        basis,
    })
}

/// Las mismas formas con otros pesos en reposo (sin volver a evaluarlas).
pub fn with_weights(shapes: &Shapes, keys: &[ShapeKey]) -> Shapes {
    Shapes { weights: keys.iter().map(|k| k.weight).collect(), ..shapes.clone() }
}

/// Las formas llevadas a `to`, una versión simplificada (LOD) de `from`, la
/// malla con los pesos en reposo: cada vértice se mueve como el punto de
/// `from` del que sale (como los pesos de los huesos, `skin::transfer`).
pub fn transfer(shapes: &Shapes, from: &Mesh, to: &Mesh) -> Shapes {
    let sources = crate::skin::vertex_sources(from, to);
    let deltas: Vec<Vec<DVec3>> = shapes
        .deltas
        .iter()
        .map(|d| {
            sources
                .iter()
                .map(|src| src.iter().map(|&(v, b)| d.get(v).copied().unwrap_or_default() * b).sum())
                .collect()
        })
        .collect();
    let mut basis = to.clone();
    for (d, &w) in deltas.iter().zip(&shapes.weights) {
        for (p, d) in basis.positions.iter_mut().zip(d) {
            *p -= *d * w;
        }
    }
    Shapes { names: shapes.names.clone(), weights: shapes.weights.clone(), deltas, basis: Arc::new(basis) }
}

/// ¿Iguales salvo los pesos? (entonces las formas evaluadas sirven).
pub fn same_but_weights(a: &[ShapeKey], b: &[ShapeKey]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| x.name == y.name && x.params == y.params && x.ops == y.ops && x.sculpt == y.sculpt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use modeleasy_core::Document;

    #[test]
    fn shape_keys_morph_the_mesh() {
        let mut doc = Document::from_json(
            r#"{"name": "x", "objects": [{"name": "caja", "ops": [
                {"op": "cube", "segments": [1, 4, 1]},
                {"op": "extrude", "distance": 0.2, "select": "top", "tag": "tapa"}],
             "shape_keys": [
                {"name": "alta", "params": [{"op": 1, "set": {"distance": 0.6}}]},
                {"name": "bulto", "ops": [{"op": "translate", "offset": [0, 0, 0.3], "select": "front", "falloff": 0.4}]}]}]}"#,
        )
        .unwrap();
        let scene = crate::evaluate(&doc).unwrap();
        // La forma con params rehace desde la op 1: la malla antes de ella queda en la caché.
        let ctx = crate::eval::Context::alone();
        let before = crate::eval::ops_key(&doc.objects[0].ops[..1], ctx).unwrap();
        assert!(crate::cache::get(before).is_some());
        let o = scene.get("caja").unwrap();
        let shapes = o.shapes.as_ref().unwrap();
        assert!(Arc::ptr_eq(&o.mesh, &shapes.basis), "con pesos 0 se ve la base");
        let reach = shapes.reach();
        assert!((reach[0] - 0.4).abs() < 1e-9, "{reach:?}");
        assert!((reach[1] - 0.3).abs() < 1e-9, "{reach:?}");
        // El extrude más largo: 0.4 m más de alto y el volumen que toca.
        let tall = shapes.morph(&[1.0, 0.0]);
        let (lo, hi) = tall.bbox().unwrap();
        assert!((hi.y - lo.y - 1.6).abs() < 1e-9);
        assert!((analyze(&tall).volume.unwrap() - 1.6).abs() < 1e-9);
        // El bulto: el frente avanza 0.3 y las caras de los lados, en parte.
        let bump = shapes.morph(&[0.0, 1.0]);
        let moved: Vec<f64> = shapes.deltas[1].iter().map(|d| d.z).filter(|z| *z > 1e-9).collect();
        assert!(moved.iter().any(|z| *z < 0.3 - 1e-6), "la caída mueve vértices a medias: {moved:?}");
        assert!(analyze(&bump).issues().is_empty());
        // Peso en reposo: la escena se ve con él y cambiarlo no rehace las formas.
        let old = doc.clone();
        doc.objects[0].shape_keys[0].weight = 0.5;
        let again = crate::eval::evaluate_reusing(&doc, Some((&old, &scene))).unwrap();
        let o2 = again.get("caja").unwrap();
        let s2 = o2.shapes.as_ref().unwrap();
        assert!(Arc::ptr_eq(&s2.basis, &shapes.basis));
        assert!((o2.mesh.bbox().unwrap().1.y - (hi.y - 0.2)).abs() < 1e-9);
        // Una forma que cambia la topología se rechaza.
        doc.objects[0].shape_keys[0].params[0].set = serde_json::from_str(r#"{"select": "front"}"#).unwrap();
        let err = crate::evaluate(&doc).unwrap_err();
        assert!(err.contains("topología"), "{err}");
    }
}
