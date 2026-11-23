//! Formas clave (shape keys): variantes de la malla de un objeto con la misma
//! topología que se mezclan con pesos: expresiones, músculos que se hinchan,
//! una tapa que se abre. En el `.glb` son morph targets con pesos animables.
//!
//! Una forma se describe como el resto del modelo, con ops: `params` cambia
//! campos de las ops del objeto (la altura de un cilindro, la distancia de un
//! extrude) y `ops` añade ediciones al final (un `translate` con `falloff`).
//! Lo que se guarda de ella es cuánto se mueve cada vértice respecto a la
//! malla base, así que la forma tiene que conservar los vértices y las caras.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Op;

/// Cambio de los campos de una op del objeto.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamChange {
    /// Índice de la op en la lista del objeto.
    pub op: usize,
    /// Campos nuevos, escritos como en la op (`{"distance": 0.3}`).
    pub set: Map<String, Value>,
}

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShapeKey {
    pub name: String,
    /// Peso en reposo: 0 = la malla base, 1 = la forma entera (la escena se
    /// ve con él; las animaciones lo cambian).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub weight: f64,
    /// Cambios en las ops del objeto.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamChange>,
    /// Ediciones que se aplican después de las ops del objeto.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
    /// Lo esculpido a mano (pincel de la interfaz), después de `ops`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sculpt: Option<crate::Sculpt>,
}

impl ShapeKey {
    pub fn new(name: impl Into<String>) -> ShapeKey {
        ShapeKey { name: name.into(), weight: 0.0, params: Vec::new(), ops: Vec::new(), sculpt: None }
    }

    /// Las ops del objeto con los cambios de `params` y las de la forma al final.
    pub fn apply_to(&self, base: &[Op]) -> Result<Vec<Op>, String> {
        let mut out = base.to_vec();
        for c in &self.params {
            let Some(op) = out.get(c.op) else {
                return Err(format!("params: no existe la op {} (el objeto tiene {})", c.op, base.len()));
            };
            let mut value = serde_json::to_value(op).map_err(|e| e.to_string())?;
            let fields = value.as_object_mut().expect("una op es un objeto JSON");
            for (k, v) in &c.set {
                fields.insert(k.clone(), v.clone());
            }
            out[c.op] = serde_json::from_value(value)
                .map_err(|e| format!("params: op {} ({}): {e}", c.op, base[c.op].name()))?;
        }
        out.extend(self.ops.iter().cloned());
        Ok(out)
    }

    /// Comprobaciones que no necesitan evaluar la malla.
    pub fn validate(&self, base: &[Op]) -> Result<(), String> {
        if !self.weight.is_finite() {
            return Err("weight no finito".into());
        }
        for c in &self.params {
            if c.set.is_empty() {
                return Err(format!("params: op {}: set está vacío", c.op));
            }
            if c.set.contains_key("op") {
                return Err(format!("params: op {}: set no puede cambiar el tipo de op", c.op));
            }
        }
        if let Some(s) = &self.sculpt {
            s.validate().map_err(|e| format!("sculpt: {e}"))?;
        }
        for (i, op) in self.ops.iter().enumerate() {
            op.validate().map_err(|e| format!("op {i} ({}): {e}", op.name()))?;
        }
        let ops = self.apply_to(base)?;
        // Las referencias a otros objetos deciden el orden de evaluación de la
        // escena: una forma no puede añadir otras.
        let refs = |list: &[Op]| -> Vec<String> {
            let mut r: Vec<String> = list.iter().flat_map(Op::object_refs).map(str::to_string).collect();
            r.sort();
            r.dedup();
            r
        };
        if refs(&ops) != refs(base) {
            return Err("no puede usar otros objetos que no usen ya las ops del objeto".into());
        }
        Ok(())
    }
}

/// Mueve los índices de op de los `params` de unas formas clave tras cambiar
/// la lista de ops: `splice(at..at + removed, inserted)`. Una op sustituida
/// (borrada y otra puesta en su sitio) conserva sus cambios; los de una op
/// borrada sin sustituta se quitan y se devuelven sus nombres.
pub fn splice_params(keys: &mut [ShapeKey], at: usize, removed: usize, inserted: usize) -> Vec<String> {
    let mut lost = Vec::new();
    for k in keys {
        let before = k.params.len();
        k.params.retain_mut(|c| {
            if c.op < at {
                true
            } else if c.op >= at + removed {
                c.op = c.op + inserted - removed;
                true
            } else {
                c.op - at < inserted
            }
        });
        if k.params.len() != before {
            lost.push(k.name.clone());
        }
    }
    lost
}

/// Como `splice_params` para dos ops que se intercambian.
pub fn swap_params(keys: &mut [ShapeKey], a: usize, b: usize) {
    for c in keys.iter_mut().flat_map(|k| &mut k.params) {
        if c.op == a {
            c.op = b;
        } else if c.op == b {
            c.op = a;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops() -> Vec<Op> {
        serde_json::from_str(r#"[{"op": "cube"}, {"op": "extrude", "distance": 0.2, "select": "top"}]"#).unwrap()
    }

    #[test]
    fn params_change_fields_of_the_op() {
        let k: ShapeKey = serde_json::from_str(
            r#"{"name": "alto", "params": [{"op": 1, "set": {"distance": 0.5}}],
                "ops": [{"op": "translate", "offset": [0, 1, 0], "select": "top"}]}"#,
        )
        .unwrap();
        k.validate(&ops()).unwrap();
        let out = k.apply_to(&ops()).unwrap();
        assert_eq!(out.len(), 3);
        assert!(matches!(&out[1], Op::Extrude { distance, .. } if *distance == 0.5));
        let bad = |json: &str| {
            let k: ShapeKey = serde_json::from_str(json).unwrap();
            k.validate(&ops()).unwrap_err()
        };
        assert!(bad(r#"{"name": "x", "params": [{"op": 5, "set": {"distance": 1}}]}"#).contains("op 5"));
        assert!(bad(r#"{"name": "x", "params": [{"op": 1, "set": {"distancia": 1}}]}"#).contains("distancia"));
        assert!(bad(r#"{"name": "x", "params": [{"op": 1, "set": {"op": "inset"}}]}"#).contains("tipo"));
        assert!(bad(r#"{"name": "x", "ops": [{"op": "boolean", "operation": "union", "object": "otro"}]}"#)
            .contains("otros objetos"));
    }

    #[test]
    fn splicing_ops_moves_the_params() {
        let k = |op| ShapeKey {
            params: vec![ParamChange { op, set: serde_json::from_str(r#"{"distance": 1}"#).unwrap() }],
            ..ShapeKey::new(format!("k{op}"))
        };
        let mut keys = vec![k(0), k(2), k(3), k(5)];
        // Borra 2 y 3 e inserta una: la 2 queda (sustituida), la 3 se pierde.
        let lost = splice_params(&mut keys, 2, 2, 1);
        assert_eq!(lost, ["k3"]);
        let ops: Vec<usize> = keys.iter().flat_map(|k| k.params.iter().map(|c| c.op)).collect();
        assert_eq!(ops, [0, 2, 4]);
        swap_params(&mut keys, 0, 2);
        let ops: Vec<usize> = keys.iter().flat_map(|k| k.params.iter().map(|c| c.op)).collect();
        assert_eq!(ops, [2, 0, 4]);
    }

    #[test]
    fn tracks_name_existing_shape_keys_and_follow_renames() {
        let mut doc = crate::Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "a", "ops": [{"op": "cube"}], "shape_keys": [{"name": "k", "ops": [{"op": "translate", "offset": [0, 1, 0], "select": "top"}]}]},
                {"name": "b", "instance_of": "a"}],
             "animations": [{"name": "m", "tracks": [
                {"object": "a", "shapes": {"k": [[0, 0], [1, 1]]}},
                {"object": "b", "shapes": {"k": [[0, 1]]}}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        assert!((doc.animations[0].shape_weight("a", "k", 0.5).unwrap() - 0.5).abs() < 1e-12);
        doc.rename_shape_key("a", "k", "subir").unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        assert!(doc.animations[0].tracks.iter().all(|t| t.shapes.contains_key("subir")));
        let mut bad = doc.clone();
        bad.animations[0].tracks[0].shapes.insert("nada".into(), vec![(0.0, 1.0)]);
        assert!(bad.validate().iter().any(|p| p.contains("no tiene la forma clave 'nada'")), "{:?}", bad.validate());
        let mut bad = doc.clone();
        bad.objects[1].shape_keys.push(ShapeKey::new("propia"));
        assert!(bad.validate().iter().any(|p| p.contains("no en una instancia")));
        let mut bad = doc.clone();
        bad.animations[0].tracks[0].shapes.insert("subir".into(), vec![(1.0, 0.0), (0.5, 1.0)]);
        assert!(bad.validate().iter().any(|p| p.contains("en aumento")));
    }
}
