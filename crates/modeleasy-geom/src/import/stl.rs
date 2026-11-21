//! STL binario o de texto, en milímetros (como el que exporta ModelEasy).

use std::path::Path;

use glam::{DMat4, DVec3};

use super::{assemble, clean_name, Builder, Imported, Vertex};

const MM: f64 = 0.001;

fn triangles(bytes: &[u8]) -> Result<Vec<[DVec3; 3]>, String> {
    if bytes.len() >= 84 {
        let n = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        if bytes.len() == 84 + 50 * n {
            let f = |at: usize| {
                f32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as f64
            };
            return Ok((0..n)
                .map(|t| {
                    let base = 84 + 50 * t + 12;
                    [0, 1, 2].map(|k| {
                        let at = base + 12 * k;
                        DVec3::new(f(at), f(at + 4), f(at + 8))
                    })
                })
                .collect());
        }
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "STL binario con un tamaño que no cuadra".to_string())?;
    if !text.trim_start().starts_with("solid") {
        return Err("no es un STL".into());
    }
    let mut points = Vec::new();
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.first() == Some(&"vertex") {
            let v: Vec<f64> = t[1..].iter().filter_map(|x| x.parse().ok()).collect();
            if v.len() < 3 {
                return Err(format!("vértice no válido: {line}"));
            }
            points.push(DVec3::new(v[0], v[1], v[2]));
        }
    }
    if points.len() % 3 != 0 {
        return Err("el número de vértices no es múltiplo de 3".into());
    }
    Ok(points.as_chunks::<3>().0.to_vec())
}

pub(super) fn read(path: &Path) -> Result<Imported, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let part = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(clean_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "objeto".into());
    let mut builder = Builder::new();
    for tri in triangles(&bytes)? {
        let corners = tri.map(|p| Vertex { p: p * MM, ..Vertex::default() });
        builder.polygon(&corners, None, &part);
    }
    let (mesh, _) = assemble(vec![builder.finish(DMat4::IDENTITY)]);
    Ok(Imported { mesh, ..Imported::default() })
}
