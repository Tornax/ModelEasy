//! Colores sRGB, escritos como "#rrggbb" en el JSON.

use std::borrow::Cow;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Color sRGB con componentes de 0 a 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub [f32; 3]);

impl Color {
    pub const GRAY: Color = Color([0.75, 0.75, 0.75]);

    pub fn from_hex(text: &str) -> Result<Color, String> {
        let hex = text.trim().trim_start_matches('#');
        let expanded: String = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect(),
            6 => hex.to_string(),
            _ => return Err(format!("color inválido '{text}': usa #rrggbb")),
        };
        let mut out = [0.0f32; 3];
        for (i, slot) in out.iter_mut().enumerate() {
            let byte = u8::from_str_radix(&expanded[i * 2..i * 2 + 2], 16)
                .map_err(|_| format!("color inválido '{text}': usa #rrggbb"))?;
            *slot = byte as f32 / 255.0;
        }
        Ok(Color(out))
    }

    pub fn to_hex(self) -> String {
        let [r, g, b] = self.0.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    /// Desde componentes lineales.
    pub fn from_linear(c: [f32; 3]) -> Color {
        Color(c.map(|c| {
            let c = c.clamp(0.0, 1.0);
            if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            }
        }))
    }

    /// Componentes en espacio lineal, como las espera glTF.
    pub fn linear(self) -> [f32; 3] {
        self.0.map(|c| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(s) => Color::from_hex(&s).map_err(D::Error::custom),
            Value::Array(items) if items.len() == 3 => {
                let mut out = [0.0f32; 3];
                for (slot, item) in out.iter_mut().zip(&items) {
                    let x = item
                        .as_f64()
                        .filter(|x| (0.0..=1.0).contains(x))
                        .ok_or_else(|| D::Error::custom("color [r, g, b] con valores de 0 a 1"))?;
                    *slot = x as f32;
                }
                Ok(Color(out))
            }
            other => Err(D::Error::custom(format!(
                "color inválido {other}: usa \"#rrggbb\" o [r, g, b] de 0 a 1"
            ))),
        }
    }
}

impl JsonSchema for Color {
    fn schema_name() -> Cow<'static, str> {
        "Color".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "description": "Color sRGB \"#rrggbb\"."})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let c = Color::from_hex("#ff8000").unwrap();
        assert_eq!(c.to_hex(), "#ff8000");
        assert_eq!(Color::from_hex("f80").unwrap().to_hex(), "#ff8800");
        assert!(Color::from_hex("#12345").is_err());
        let lin = Color::from_hex("#808080").unwrap().linear();
        assert!((lin[0] - 0.2158).abs() < 1e-3);
    }
}
