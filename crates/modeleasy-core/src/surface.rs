//! Ediciones a mano guardadas sobre la superficie: lo esculpido (`sculpt`),
//! las máscaras pintadas (`mask` con `paint`), los pesos pintados de un
//! esqueleto y la jaula retocada de un `bake`.
//!
//! No se guardan por índice de vértice (cambiaría con cualquier op que añada
//! o quite caras) sino como un trozo de la superficie que se editó (puntos y
//! triángulos, en el espacio del objeto) con valores en sus puntos. Al
//! evaluar, cada vértice de la malla de ese momento toma el valor del punto
//! más cercano de ese trozo (interpolado en su triángulo) si está a menos de
//! media arista y mira hacia el mismo lado; si no, la edición no le toca. Así
//! sobreviven a subdividir, reordenar ops o cambiar la malla en otro sitio, y
//! se pierden solo donde la superficie se movió.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Trozo de la superficie del objeto en el que se editó a mano.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SurfacePatch {
    /// Puntos [x, y, z] en el espacio del objeto (metros).
    pub points: Vec<[f32; 3]>,
    /// Triángulos (índices de `points`).
    pub triangles: Vec<[u32; 3]>,
}

impl SurfacePatch {
    pub fn is_empty(&self) -> bool {
        self.triangles.is_empty()
    }

    /// Comprueba índices y números; `values` es el número de valores que
    /// trae su dueño (uno por punto).
    pub fn validate(&self, values: usize) -> Result<(), String> {
        if values != self.points.len() {
            return Err(format!("hay {values} valores para {} puntos", self.points.len()));
        }
        if !self.points.iter().flatten().all(|x| x.is_finite()) {
            return Err("points: coordenadas no finitas".into());
        }
        let n = self.points.len() as u32;
        if let Some(t) = self.triangles.iter().find(|t| t.iter().any(|&i| i >= n)) {
            return Err(format!("triangles: {t:?} usa un punto que no existe (hay {n})"));
        }
        Ok(())
    }

    /// Escala los puntos (como `apply_scale`).
    pub fn scale(&mut self, s: [f64; 3]) {
        for p in &mut self.points {
            for k in 0..3 {
                p[k] = (p[k] as f64 * s[k]) as f32;
            }
        }
    }

    /// Resumen para listados: «812 puntos».
    pub fn summary(&self) -> String {
        format!("{} puntos", self.points.len())
    }
}

/// Lo esculpido a mano: cuánto se mueve cada punto del trozo (metros, en el
/// espacio del objeto). Va como op `sculpt` o en una forma clave.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sculpt {
    pub surface: SurfacePatch,
    /// Desplazamiento [dx, dy, dz] de cada punto.
    pub offsets: Vec<[f32; 3]>,
}

impl Sculpt {
    pub fn validate(&self) -> Result<(), String> {
        Sculpt::check(&self.surface, &self.offsets)
    }

    /// `validate` sin construir el valor (la op `sculpt` lleva los campos sueltos).
    pub fn check(surface: &SurfacePatch, offsets: &[[f32; 3]]) -> Result<(), String> {
        surface.validate(offsets.len())?;
        if !offsets.iter().flatten().all(|x| x.is_finite()) {
            return Err("offsets: valores no finitos".into());
        }
        Ok(())
    }

    pub fn scale(&mut self, s: [f64; 3]) {
        self.surface.scale(s);
        for d in &mut self.offsets {
            for k in 0..3 {
                d[k] = (d[k] as f64 * s[k]) as f32;
            }
        }
    }
}

/// Pesos pintados a mano en un esqueleto: donde `mask` es 1 mandan estos;
/// donde es 0, los calculados (`weights` del esqueleto); en medio, la mezcla.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WeightPaint {
    pub surface: SurfacePatch,
    /// Huesos de las columnas de `weights`.
    pub bones: Vec<String>,
    /// Cuánto manda lo pintado en cada punto (0 a 1).
    pub mask: Vec<f32>,
    /// Peso de cada hueso de `bones` en cada punto (se normalizan).
    pub weights: Vec<Vec<f32>>,
}

impl WeightPaint {
    pub fn validate(&self) -> Result<(), String> {
        self.surface.validate(self.mask.len())?;
        if self.weights.len() != self.mask.len() {
            return Err(format!("hay {} filas de weights para {} puntos", self.weights.len(), self.mask.len()));
        }
        if let Some(r) = self.weights.iter().find(|r| r.len() != self.bones.len()) {
            return Err(format!("cada fila de weights lleva {} valores (uno por hueso), no {}", self.bones.len(), r.len()));
        }
        let ok = |x: &f32| x.is_finite() && (0.0..=1.0).contains(x);
        if !self.mask.iter().all(ok) || !self.weights.iter().flatten().all(ok) {
            return Err("mask y weights van de 0 a 1".into());
        }
        Ok(())
    }

    /// Cambia el nombre de un hueso.
    pub fn rename_bone(&mut self, old: &str, new: &str) {
        for b in &mut self.bones {
            if b == old {
                *b = new.to_string();
            }
        }
    }
}

/// Jaula de `bake` retocada a mano: cuánto más (o menos) se separa del objeto
/// en cada punto, en metros, sobre la distancia de `bake`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CageOffsets {
    pub surface: SurfacePatch,
    pub offsets: Vec<f32>,
}

impl CageOffsets {
    pub fn validate(&self) -> Result<(), String> {
        self.surface.validate(self.offsets.len())?;
        if !self.offsets.iter().all(|x| x.is_finite()) {
            return Err("offsets: valores no finitos".into());
        }
        Ok(())
    }

    pub fn scale(&mut self, s: [f64; 3]) {
        self.surface.scale(s);
        let mean = (s[0] * s[1] * s[2]).abs().cbrt();
        for d in &mut self.offsets {
            *d = (*d as f64 * mean) as f32;
        }
    }
}

/// Máscara pintada a mano (op `mask` con `paint`): cuánto sube (o baja, si
/// es negativo) la máscara en cada punto sobre lo que ya tenía, de -1 a 1.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaskPaint {
    pub surface: SurfacePatch,
    pub values: Vec<f32>,
}

impl MaskPaint {
    pub fn validate(&self) -> Result<(), String> {
        self.surface.validate(self.values.len())?;
        if !self.values.iter().all(|x| x.is_finite() && (-1.0..=1.0).contains(x)) {
            return Err("paint.values van de -1 a 1".into());
        }
        Ok(())
    }
}

/// Qué edita un pincel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BrushTarget {
    /// Lo esculpido (op `sculpt` al final de las ops, o la forma `shape_key`).
    Sculpt,
    /// Los pesos del esqueleto (`paint`).
    Weights,
    /// La jaula de `bake` (`cage_offsets`).
    Cage,
    /// Una máscara (op `mask` con `paint` al final de las ops).
    Mask,
}

fn half() -> f64 {
    0.5
}

/// Toques de pincel pedidos desde fuera de la interfaz (MCP): cada punto de
/// `strokes` se lleva al más cercano de la superficie y se pinta allí.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrushEdit {
    pub edit: BrushTarget,
    /// sculpt: inflate, deflate, smooth o erase; weights: add, subtract o
    /// erase; cage: push, pull o erase; mask: add, subtract, smooth o erase.
    pub tool: String,
    /// sculpt: la forma clave que se esculpe (sin ella, la malla).
    #[serde(default)]
    pub shape_key: Option<String>,
    /// weights: el hueso que se pinta.
    #[serde(default)]
    pub bone: Option<String>,
    /// mask: la máscara que se pinta (se crea si no existe).
    #[serde(default)]
    pub mask: Option<String>,
    /// Radio del pincel en metros (espacio del objeto).
    pub radius: f64,
    /// Fuerza de cada toque (0 a 1).
    #[serde(default = "half")]
    pub strength: f64,
    /// Puntos [x, y, z] del objeto donde se toca, en orden.
    pub strokes: Vec<[f64; 3]>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_check_lengths_and_indices() {
        let s: Sculpt = serde_json::from_str(
            r#"{"surface": {"points": [[0,0,0],[1,0,0],[0,1,0]], "triangles": [[0,1,2]]},
                "offsets": [[0,0,0.1],[0,0,0],[0,0,0]]}"#,
        )
        .unwrap();
        s.validate().unwrap();
        let mut bad = s.clone();
        bad.surface.triangles[0][2] = 3;
        assert!(bad.validate().unwrap_err().contains("no existe"));
        let mut bad = s.clone();
        bad.offsets.pop();
        assert!(bad.validate().unwrap_err().contains("2 valores para 3 puntos"));
        assert!(serde_json::from_str::<Sculpt>(r#"{"surface": {"points": [], "triangles": []}, "offsets": [], "x": 1}"#)
            .is_err());

        let w = WeightPaint {
            surface: s.surface.clone(),
            bones: vec!["a".into(), "b".into()],
            mask: vec![1.0, 0.5, 0.0],
            weights: vec![vec![1.0, 0.0], vec![0.5, 0.5], vec![0.0, 1.0]],
        };
        w.validate().unwrap();
        let mut bad = w.clone();
        bad.weights[1].pop();
        assert!(bad.validate().unwrap_err().contains("uno por hueso"));
        let mut bad = w;
        bad.mask[0] = 2.0;
        assert!(bad.validate().unwrap_err().contains("de 0 a 1"));
    }
}
