//! Selección de caras sin clics: por etiqueta, por orientación, por posición o
//! por material. Las condiciones se combinan (todas deben cumplirse).

use std::borrow::Cow;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::Field;

/// Ángulo máximo por defecto entre la normal de una cara y la pedida.
pub const DEFAULT_ANGLE: f64 = 30.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectionRepr {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    not_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    normal: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    angle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min: Option<[Option<f64>; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max: Option<[Option<f64>; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    field: Option<Field>,
}

/// Qué caras afecta una operación. Vacía = todas.
///
/// En JSON es un objeto (`{"tags": ["top"], "normal": [0,1,0]}`) o, como
/// atajo, el nombre de una etiqueta (`"top"`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// Caras con alguna de estas etiquetas.
    pub tags: Vec<String>,
    /// Caras sin ninguna de estas etiquetas.
    pub not_tags: Vec<String>,
    /// Caras cuya normal se desvía como mucho `angle` grados de esta dirección.
    pub normal: Option<[f64; 3]>,
    pub angle: Option<f64>,
    /// Caras cuyo centro cae dentro de la caja; un `None` deja ese eje libre.
    pub min: Option<[Option<f64>; 3]>,
    pub max: Option<[Option<f64>; 3]>,
    /// Caras con este material asignado.
    pub material: Option<String>,
    /// Caras en las que esta máscara (op mask) vale de media 0.5 o más.
    pub mask: Option<String>,
    /// Caras en las que este campo (op_doc fields, en el centro de la cara)
    /// vale 0.5 o más.
    pub field: Option<Field>,
}

impl Selection {
    pub fn tag(name: impl Into<String>) -> Selection {
        Selection {
            tags: vec![name.into()],
            ..Selection::default()
        }
    }

    pub fn is_all(&self) -> bool {
        *self == Selection::default()
    }

    pub fn angle_or_default(&self) -> f64 {
        self.angle.unwrap_or(DEFAULT_ANGLE)
    }

    fn to_repr(&self) -> SelectionRepr {
        SelectionRepr {
            tags: self.tags.clone(),
            not_tags: self.not_tags.clone(),
            normal: self.normal,
            angle: self.angle,
            min: self.min,
            max: self.max,
            material: self.material.clone(),
            mask: self.mask.clone(),
            field: self.field.clone(),
        }
    }

    fn from_repr(r: SelectionRepr) -> Selection {
        Selection {
            tags: r.tags,
            not_tags: r.not_tags,
            normal: r.normal,
            angle: r.angle,
            min: r.min,
            max: r.max,
            material: r.material,
            mask: r.mask,
            field: r.field,
        }
    }
}

impl Serialize for Selection {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let only_one_tag = Selection::tag(self.tags.first().cloned().unwrap_or_default());
        if self.tags.len() == 1 && *self == only_one_tag {
            s.serialize_str(&self.tags[0])
        } else {
            self.to_repr().serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(tag) => Ok(Selection::tag(tag)),
            Value::Null => Ok(Selection::default()),
            value @ Value::Object(_) => serde_json::from_value::<SelectionRepr>(value)
                .map(Selection::from_repr)
                .map_err(|e| D::Error::custom(format!("selección: {e}"))),
            other => Err(D::Error::custom(format!(
                "selección inválida {other}: usa una etiqueta o un objeto"
            ))),
        }
    }
}

impl JsonSchema for Selection {
    fn schema_name() -> Cow<'static, str> {
        "Selection".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": ["string", "object"],
            "description": "Caras a las que afecta: una etiqueta (\"top\") o {tags: [cualquiera de], not_tags, \
                normal: [x,y,z], angle: 30 (grados de tolerancia con normal), min: [x,y,z], max: [x,y,z] \
                (caja que contiene el centro de la cara; null deja libre un eje), material, mask y field (≥ 0.5)}. \
                Todas las condiciones a la vez; vacía = todas las caras.",
            "properties": {
                "tags": {"type": "array", "items": {"type": "string"}},
                "not_tags": {"type": "array", "items": {"type": "string"}},
                "normal": {"type": "array", "items": {"type": "number"}},
                "angle": {"type": "number"},
                "min": {"type": "array", "items": {"type": ["number", "null"]}},
                "max": {"type": "array", "items": {"type": ["number", "null"]}},
                "material": {"type": "string"},
                "mask": {"type": "string"},
                "field": {"type": ["string", "number"]}
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorthand_and_strictness() {
        let s: Selection = serde_json::from_str("\"top\"").unwrap();
        assert_eq!(s, Selection::tag("top"));
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"top\"");

        let s: Selection =
            serde_json::from_str(r#"{"normal":[0,1,0],"min":[null,0.5,null]}"#).unwrap();
        assert_eq!(s.min, Some([None, Some(0.5), None]));
        let back = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Selection>(&back).unwrap(), s);

        let err = serde_json::from_str::<Selection>(r#"{"tag":"top"}"#).unwrap_err();
        assert!(err.to_string().contains("tag"), "{err}");
    }
}
