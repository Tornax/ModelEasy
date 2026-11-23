//! Resuelve una `Selection` sobre una malla.

use glam::DVec3;
use modeleasy_core::Selection;

use crate::mesh::Mesh;

/// Máscara de caras seleccionadas.
pub fn select_mask(mesh: &Mesh, sel: &Selection) -> Vec<bool> {
    let tags: Vec<Option<u16>> = sel.tags.iter().map(|t| mesh.find_tag(t)).collect();
    let not_tags: Vec<u16> = sel.not_tags.iter().filter_map(|t| mesh.find_tag(t)).collect();
    let material = sel
        .material
        .as_ref()
        .map(|m| mesh.material_names.iter().position(|n| n == m).map(|i| i as u16));
    let normal = sel.normal.map(|n| DVec3::from(n).normalize_or_zero());
    let cos_limit = sel.angle_or_default().to_radians().cos();

    (0..mesh.faces.len())
        .map(|fi| {
            let face = &mesh.faces[fi];
            if !tags.is_empty() && !tags.iter().flatten().any(|t| face.has_tag(*t)) {
                return false;
            }
            if not_tags.iter().any(|t| face.has_tag(*t)) {
                return false;
            }
            if let Some(m) = material {
                if m.is_none() || face.material != m {
                    return false;
                }
            }
            if let Some(n) = normal {
                if mesh.face_normal(fi).dot(n) < cos_limit - 1e-9 {
                    return false;
                }
            }
            if sel.min.is_some() || sel.max.is_some() {
                let c = mesh.face_center(fi).to_array();
                for axis in 0..3 {
                    if let Some(Some(lo)) = sel.min.map(|m| m[axis]) {
                        if c[axis] < lo - 1e-9 {
                            return false;
                        }
                    }
                    if let Some(Some(hi)) = sel.max.map(|m| m[axis]) {
                        if c[axis] > hi + 1e-9 {
                            return false;
                        }
                    }
                }
            }
            true
        })
        .collect()
}

/// Como `select_mask`, pero falla si no selecciona nada, explicando qué hay.
pub fn select_required(mesh: &Mesh, sel: &Selection) -> Result<Vec<bool>, String> {
    if mesh.is_empty() {
        return Err("la malla está vacía: empieza con una primitiva".into());
    }
    let mask = select_mask(mesh, sel);
    if mask.iter().any(|m| *m) {
        return Ok(mask);
    }
    let missing: Vec<&str> = sel
        .tags
        .iter()
        .filter(|t| mesh.find_tag(t).is_none())
        .map(String::as_str)
        .collect();
    let mut msg = String::from("la selección no coincide con ninguna cara");
    if !missing.is_empty() {
        msg.push_str(&format!(" (no existe la etiqueta {})", missing.join(", ")));
    }
    msg.push_str(&format!("; etiquetas: {}", tag_summary(mesh)));
    Err(msg)
}

/// "top(1), side(16)…" con el número de caras de cada etiqueta.
pub fn tag_summary(mesh: &Mesh) -> String {
    let mut counts = vec![0usize; mesh.tag_names.len()];
    for f in &mesh.faces {
        for &t in &f.tags {
            counts[t as usize] += 1;
        }
    }
    let parts: Vec<String> = mesh
        .tag_names
        .iter()
        .zip(&counts)
        .filter(|(_, c)| **c > 0)
        .map(|(n, c)| format!("{n}({c})"))
        .collect();
    if parts.is_empty() {
        "ninguna".into()
    } else {
        parts.join(", ")
    }
}

/// Vértices usados por las caras seleccionadas.
pub fn selected_vertices(mesh: &Mesh, mask: &[bool]) -> Vec<bool> {
    let mut used = vec![false; mesh.positions.len()];
    for (f, face) in mesh.faces.iter().enumerate() {
        if mask[f] {
            for v in face.all_verts() {
                used[v as usize] = true;
            }
        }
    }
    used
}
