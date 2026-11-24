//! Ediciones a mano sobre la superficie (`modeleasy_core::surface`): dónde
//! cae cada vértice de una malla en el trozo guardado, los valores que toma
//! de él y cómo se guarda un trozo nuevo a partir de valores por vértice.

use glam::DVec3;
use modeleasy_core::{CageOffsets, MaskPaint, Sculpt, SurfacePatch, WeightPaint};

use crate::mesh::Mesh;
use crate::skin::{closest_on_triangle, PointGrid};

/// Un vértice sobre el trozo: su triángulo y sus coordenadas baricéntricas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub triangle: usize,
    pub points: [usize; 3],
    pub weights: [f64; 3],
}

impl Hit {
    /// Mezcla de los valores de los tres puntos.
    pub fn blend<const N: usize>(&self, rows: &[[f32; N]]) -> [f64; N] {
        std::array::from_fn(|c| (0..3).map(|k| rows[self.points[k]][c] as f64 * self.weights[k]).sum())
    }

    pub fn blend1(&self, values: &[f32]) -> f64 {
        (0..3).map(|k| values[self.points[k]] as f64 * self.weights[k]).sum()
    }
}

/// El trozo preparado para buscar en él.
pub struct Projector {
    points: Vec<DVec3>,
    triangles: Vec<[usize; 3]>,
    normals: Vec<DVec3>,
    /// Distancia máxima a la que un vértice cae en cada triángulo: media arista (la mayor).
    reach: Vec<f64>,
    around: Vec<Vec<u32>>,
    grid: PointGrid,
}

impl Projector {
    pub fn new(patch: &SurfacePatch) -> Option<Projector> {
        if patch.is_empty() {
            return None;
        }
        let points: Vec<DVec3> = patch.points.iter().map(|p| DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)).collect();
        let triangles: Vec<[usize; 3]> = patch.triangles.iter().map(|t| t.map(|i| i as usize)).collect();
        let mut around = vec![Vec::new(); points.len()];
        let mut normals = Vec::with_capacity(triangles.len());
        let mut reach = Vec::with_capacity(triangles.len());
        for (i, t) in triangles.iter().enumerate() {
            let [a, b, c] = t.map(|v| points[v]);
            normals.push((b - a).cross(c - a).normalize_or_zero());
            reach.push(0.5 * (b - a).length().max((c - b).length()).max((a - c).length()));
            for &v in t {
                around[v].push(i as u32);
            }
        }
        let grid = PointGrid::new(&points);
        Some(Projector { points, triangles, normals, reach, around, grid })
    }

    /// Dónde cae el punto `p` de una superficie con normal `n` (cero: sin
    /// comprobar el lado): el punto más cercano de los triángulos que miran
    /// a su lado y están a menos de media arista.
    pub fn locate(&self, p: DVec3, n: DVec3) -> Option<Hit> {
        let mut best: Option<(f64, Hit)> = None;
        for v in self.grid.nearest(&self.points, p, 8) {
            for &t in &self.around[v] {
                let t = t as usize;
                if self.normals[t] == DVec3::ZERO || (n != DVec3::ZERO && self.normals[t].dot(n) <= 0.0) {
                    continue;
                }
                let tri = self.triangles[t];
                let w = closest_on_triangle(p, tri.map(|v| self.points[v]));
                let q: DVec3 = (0..3).map(|k| self.points[tri[k]] * w[k]).sum();
                let d = (q - p).length();
                if d <= self.reach[t] && best.is_none_or(|(e, _)| d < e) {
                    best = Some((d, Hit { triangle: t, points: tri, weights: w }));
                }
            }
        }
        best.map(|(_, h)| h)
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }
}

/// Normal de cada vértice: la suma de las de sus caras por su área.
pub fn vertex_normals(mesh: &Mesh) -> Vec<DVec3> {
    let mut out = vec![DVec3::ZERO; mesh.positions.len()];
    for (f, face) in mesh.faces.iter().enumerate() {
        let n = mesh.face_normal_raw(f);
        for v in face.all_verts() {
            out[v as usize] += n;
        }
    }
    out.into_iter().map(DVec3::normalize_or_zero).collect()
}

/// Dónde cae cada vértice de `mesh` en el trozo (None: fuera de él).
pub fn locate_all(patch: &SurfacePatch, mesh: &Mesh) -> Vec<Option<Hit>> {
    let Some(proj) = Projector::new(patch) else {
        return vec![None; mesh.positions.len()];
    };
    let normals = vertex_normals(mesh);
    mesh.positions.iter().zip(&normals).map(|(p, n)| proj.locate(*p, *n)).collect()
}

/// Aplica lo esculpido: cada vértice que cae en el trozo se mueve lo que
/// diga su punto.
pub fn sculpt(mesh: &mut Mesh, surface: &SurfacePatch, offsets: &[[f32; 3]]) {
    let hits = locate_all(surface, mesh);
    for (p, h) in mesh.positions.iter_mut().zip(hits) {
        if let Some(h) = h {
            *p += DVec3::from(h.blend(offsets));
        }
    }
}

/// Desplazamiento de cada vértice de `mesh` por lo esculpido (cero fuera).
pub fn sculpt_offsets(mesh: &Mesh, sculpt: Option<&Sculpt>) -> Vec<DVec3> {
    let Some(s) = sculpt else { return vec![DVec3::ZERO; mesh.positions.len()] };
    locate_all(&s.surface, mesh)
        .into_iter()
        .map(|h| h.map_or(DVec3::ZERO, |h| DVec3::from(h.blend(&s.offsets))))
        .collect()
}

/// Cuánto sube o baja lo pintado la máscara en cada vértice de `mesh` (cero fuera).
pub fn mask_deltas(mesh: &Mesh, paint: Option<&MaskPaint>) -> Vec<f64> {
    let Some(p) = paint else { return vec![0.0; mesh.positions.len()] };
    locate_all(&p.surface, mesh).into_iter().map(|h| h.map_or(0.0, |h| h.blend1(&p.values))).collect()
}

/// Aplica una máscara pintada: suma lo de cada vértice a todas sus esquinas
/// (entre 0 y 1).
pub fn paint_mask(mesh: &mut Mesh, name: &str, paint: &MaskPaint) -> Result<(), String> {
    let channel = mesh.mask_id(name)?;
    let deltas = mask_deltas(mesh, Some(paint));
    for face in &mut mesh.faces {
        let corners = face.corner_verts();
        if corners.iter().all(|&v| deltas[v as usize] == 0.0) {
            continue;
        }
        let mut stored = face.masks().map_or_else(|| vec![[0.0; crate::attrs::MAX_MASKS]; corners.len()], <[_]>::to_vec);
        for (m, &v) in stored.iter_mut().zip(&corners) {
            m[channel] = (m[channel] as f64 + deltas[v as usize]).clamp(0.0, 1.0) as f32;
        }
        face.mask = stored;
    }
    Ok(())
}

/// La máscara pintada con lo que sube o baja cada vértice de `mesh` (None
/// si no cambia nada).
pub fn mask_paint_from(mesh: &Mesh, deltas: &[f64]) -> Option<MaskPaint> {
    let active: Vec<bool> = deltas.iter().map(|d| d.abs() > 1e-4).collect();
    let (surface, source) = patch_from(mesh, &active);
    if surface.is_empty() {
        return None;
    }
    let values = source.iter().map(|&v| deltas[v].clamp(-1.0, 1.0) as f32).collect();
    Some(MaskPaint { surface, values })
}

/// Distancia de más de la jaula en cada vértice de `mesh` (cero fuera).
pub fn cage_offsets(mesh: &Mesh, cage: Option<&CageOffsets>) -> Vec<f64> {
    let Some(c) = cage else { return vec![0.0; mesh.positions.len()] };
    locate_all(&c.surface, mesh).into_iter().map(|h| h.map_or(0.0, |h| h.blend1(&c.offsets))).collect()
}

/// Lo pintado en cada vértice de `mesh`: cuánto manda (`mask`) y el peso de
/// cada hueso de `paint.bones` (None fuera del trozo o sin máscara).
pub fn painted(mesh: &Mesh, paint: &WeightPaint) -> Vec<Option<(f64, Vec<f64>)>> {
    locate_all(&paint.surface, mesh)
        .into_iter()
        .map(|h| {
            let h = h?;
            let mask = h.blend1(&paint.mask);
            (mask > 1e-6).then(|| {
                let w = (0..paint.bones.len())
                    .map(|b| (0..3).map(|k| paint.weights[h.points[k]][b] as f64 * h.weights[k]).sum())
                    .collect();
                (mask, w)
            })
        })
        .collect()
}

/// Trozo de `mesh` con los triángulos que tocan algún vértice `active` (y
/// así también el anillo de vecinos, que cierra la edición). Devuelve el
/// vértice de la malla de cada punto.
pub fn patch_from(mesh: &Mesh, active: &[bool]) -> (SurfacePatch, Vec<usize>) {
    let mut index = vec![u32::MAX; mesh.positions.len()];
    let mut patch = SurfacePatch::default();
    let mut source = Vec::new();
    for f in 0..mesh.faces.len() {
        for t in mesh.face_triangles(f) {
            if !t.iter().any(|&v| active[v as usize]) {
                continue;
            }
            let t = t.map(|v| {
                let v = v as usize;
                if index[v] == u32::MAX {
                    index[v] = patch.points.len() as u32;
                    patch.points.push(mesh.positions[v].as_vec3().to_array());
                    source.push(v);
                }
                index[v]
            });
            patch.triangles.push(t);
        }
    }
    (patch, source)
}

/// Lo esculpido con un desplazamiento por vértice de `mesh` (None si no
/// mueve nada).
pub fn sculpt_from(mesh: &Mesh, offsets: &[DVec3]) -> Option<Sculpt> {
    let eps = mesh.bbox().map_or(1e-9, |(lo, hi)| (hi - lo).length() * 1e-7);
    let active: Vec<bool> = offsets.iter().map(|d| d.length() > eps).collect();
    let (surface, source) = patch_from(mesh, &active);
    if surface.is_empty() {
        return None;
    }
    let offsets = source.iter().map(|&v| offsets[v].as_vec3().to_array()).collect();
    Some(Sculpt { surface, offsets })
}

/// La jaula retocada con una distancia de más por vértice (None si es toda 0).
pub fn cage_from(mesh: &Mesh, offsets: &[f64]) -> Option<CageOffsets> {
    let active: Vec<bool> = offsets.iter().map(|d| d.abs() > 1e-7).collect();
    let (surface, source) = patch_from(mesh, &active);
    if surface.is_empty() {
        return None;
    }
    let offsets = source.iter().map(|&v| offsets[v] as f32).collect();
    Some(CageOffsets { surface, offsets })
}

/// Los pesos pintados con, por vértice, la máscara y los pesos de cada hueso
/// de `bones` (None si no queda nada pintado).
pub fn paint_from(mesh: &Mesh, bones: &[String], mask: &[f64], weights: &[Vec<f64>]) -> Option<WeightPaint> {
    let active: Vec<bool> = mask.iter().map(|m| *m > 1e-4).collect();
    let (surface, source) = patch_from(mesh, &active);
    if surface.is_empty() {
        return None;
    }
    // Solo las columnas de los huesos que pesan algo.
    let used: Vec<usize> =
        (0..bones.len()).filter(|&b| source.iter().any(|&v| mask[v] > 1e-4 && weights[v][b] > 1e-4)).collect();
    let paint = WeightPaint {
        bones: used.iter().map(|&b| bones[b].clone()).collect(),
        mask: source.iter().map(|&v| mask[v].clamp(0.0, 1.0) as f32).collect(),
        weights: source
            .iter()
            .map(|&v| used.iter().map(|&b| weights[v][b].clamp(0.0, 1.0) as f32).collect())
            .collect(),
        surface,
    };
    Some(paint)
}

/// Puntos del trozo con edición (`edited`) a los que ya no llega ningún
/// vértice de `mesh`: ahí la edición se ha perdido. Devuelve (perdidos, total).
pub fn lost(patch: &SurfacePatch, mesh: &Mesh, edited: impl Fn(usize) -> bool) -> (usize, usize) {
    let mut reached = vec![false; patch.points.len()];
    for h in locate_all(patch, mesh).into_iter().flatten() {
        for p in h.points {
            reached[p] = true;
        }
    }
    let total = (0..patch.points.len()).filter(|&p| edited(p)).count();
    let lost = (0..patch.points.len()).filter(|&p| edited(p) && !reached[p]).count();
    (lost, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{apply_op, evaluate_ops};
    use modeleasy_core::Op;

    fn ops(json: &str) -> Vec<Op> {
        serde_json::from_str(json).unwrap()
    }

    /// Un bulto en el centro de la cara de arriba de un plano con 8×8 cuadros.
    fn bump(mesh: &Mesh) -> Vec<DVec3> {
        mesh.positions
            .iter()
            .map(|p| {
                let r = (p.x * p.x + p.z * p.z).sqrt();
                DVec3::Y * (0.2 * (1.0 - r / 0.3).max(0.0))
            })
            .collect()
    }

    #[test]
    fn sculpt_survives_subdividing_and_reordering() {
        let base = ops(r#"[{"op": "plane", "size": [1, 1], "segments": [8, 8]}]"#);
        let mesh = evaluate_ops(&base).unwrap();
        let s = sculpt_from(&mesh, &bump(&mesh)).unwrap();
        s.validate().unwrap();
        // Solo los triángulos alrededor del bulto.
        assert!(s.surface.triangles.len() < mesh.triangle_count(), "{}", s.surface.triangles.len());

        // Con la misma malla, cada vértice vuelve a su sitio exacto.
        let mut same = mesh.clone();
        sculpt(&mut same, &s.surface, &s.offsets);
        for ((a, b), d) in same.positions.iter().zip(&mesh.positions).zip(bump(&mesh)) {
            assert!((*a - (*b + d)).length() < 1e-6);
        }

        // Una op delante que añade una pieza en otro sitio cambia los
        // índices de los vértices, no la superficie editada.
        let mut list = ops(r#"[{"op": "cube", "size": [0.1, 0.1, 0.1], "center": [3, 0, 0]}]"#);
        list.extend(base.clone());
        list.push(Op::Sculpt { surface: s.surface.clone(), offsets: s.offsets.clone() });
        let moved = evaluate_ops(&list).unwrap();
        let top = moved.positions.iter().map(|p| p.y).fold(f64::MIN, f64::max);
        assert!((top - 0.2).abs() < 1e-6, "{top}");
        assert!(moved.positions.iter().filter(|p| p.x > 2.0).all(|p| p.y.abs() <= 0.05 + 1e-9));

        // Subdividir después del plano: los vértices nuevos interpolan.
        let mut list = base.clone();
        list.extend(ops(r#"[{"op": "subdivide", "smooth": false}]"#));
        list.push(Op::Sculpt { surface: s.surface.clone(), offsets: s.offsets.clone() });
        let fine = evaluate_ops(&list).unwrap();
        assert!(fine.positions.len() > mesh.positions.len());
        let (missing, total) = lost(&s.surface, &evaluate_ops(&list[..2]).unwrap(), |p| s.offsets[p] != [0.0; 3]);
        assert_eq!(missing, 0, "{total}");
        for p in &fine.positions {
            let flat = DVec3::new(p.x, 0.0, p.z);
            let want = bump(&Mesh { positions: vec![flat], ..Mesh::new() })[0].y;
            // Lineal a trozos frente al cono: cerca, no exacto.
            assert!((p.y - want).abs() < 0.03, "{p} {want}");
        }

        // El otro lado de una lámina no toma lo esculpido en este.
        let mut flipped = mesh.clone();
        apply_op(&mut flipped, &ops(r#"[{"op": "flip"}]"#)[0]).unwrap();
        sculpt(&mut flipped, &s.surface, &s.offsets);
        assert_eq!(flipped.positions, mesh.positions);

        // Si la superficie se va lejos, la edición no le toca y se cuenta como perdida.
        let mut far = mesh.clone();
        apply_op(&mut far, &ops(r#"[{"op": "translate", "offset": [0, 0.5, 0]}]"#)[0]).unwrap();
        let before = far.positions.clone();
        sculpt(&mut far, &s.surface, &s.offsets);
        assert_eq!(far.positions, before);
        let (missing, total) = lost(&s.surface, &far, |p| s.offsets[p] != [0.0; 3]);
        assert!(total > 0 && missing == total, "{missing}/{total}");
    }

    #[test]
    fn sculpted_shape_keys_follow_the_mesh_and_its_scale() {
        let json = r#"{"name": "x", "objects": [{"name": "cara", "scale": [2, 2, 2],
            "ops": [{"op": "plane", "size": [1, 1], "segments": [8, 8]}],
            "shape_keys": [{"name": "bulto", "weight": 1}]}]}"#;
        let mut doc = modeleasy_core::Document::from_json(json).unwrap();
        let mesh = evaluate_ops(&doc.objects[0].ops).unwrap();
        doc.objects[0].shape_keys[0].sculpt = sculpt_from(&mesh, &bump(&mesh));
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let top = |doc: &modeleasy_core::Document| {
            let scene = crate::evaluate(doc).unwrap();
            let o = &scene.objects[0];
            let reach = o.shapes.as_ref().unwrap().reach()[0];
            (o.mesh.positions.iter().map(|p| p.y).fold(f64::MIN, f64::max), reach)
        };
        let (y, reach) = top(&doc);
        assert!((y - 0.2).abs() < 1e-6 && (reach - 0.2).abs() < 1e-6, "{y} {reach}");
        // Aplicar la escala lleva lo esculpido a las medidas nuevas.
        doc.apply_scale("cara").unwrap();
        let (y, _) = top(&doc);
        assert!((y - 0.4).abs() < 1e-5, "{y}");
        let scene = crate::evaluate(&doc).unwrap();
        let report = crate::report::edits_report(&doc, &scene, "cara").unwrap();
        assert!(report.contains("forma 'bulto' esculpida") && !report.contains('!'), "{report}");
        // Cambiar la op de debajo lo suficiente lo deja fuera y lo avisa.
        doc.objects[0].ops.insert(1, ops(r#"[{"op": "translate", "offset": [0, 0.5, 0]}]"#).remove(0));
        let scene = crate::evaluate(&doc).unwrap();
        let report = crate::report::edits_report(&doc, &scene, "cara").unwrap();
        assert!(report.contains("! forma 'bulto' esculpida"), "{report}");
    }

    #[test]
    fn cage_and_paint_round_trip_by_vertex() {
        let mesh = evaluate_ops(&ops(r#"[{"op": "cube", "segments": [3, 3, 3]}]"#)).unwrap();
        let offsets: Vec<f64> = mesh.positions.iter().map(|p| if p.y > 0.4 && p.x > 0.1 { 0.05 } else { 0.0 }).collect();
        let c = cage_from(&mesh, &offsets).unwrap();
        c.validate().unwrap();
        let back = cage_offsets(&mesh, Some(&c));
        for (a, b) in back.iter().zip(&offsets) {
            assert!((a - b).abs() < 1e-6, "{a} {b}");
        }
        let bones = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let mask: Vec<f64> = mesh.positions.iter().map(|p| if p.x > 0.4 { 1.0 } else { 0.0 }).collect();
        let weights: Vec<Vec<f64>> = mesh.positions.iter().map(|p| vec![0.0, p.y + 0.5, 0.5 - p.y]).collect();
        let paint = paint_from(&mesh, &bones, &mask, &weights).unwrap();
        paint.validate().unwrap();
        // La columna de 'a' no pesa en ningún punto: no se guarda.
        assert_eq!(paint.bones, ["b", "c"]);
        for (v, got) in painted(&mesh, &paint).into_iter().enumerate() {
            match got {
                Some((m, w)) => {
                    assert!((m - mask[v]).abs() < 1e-6);
                    assert!((w[0] - weights[v][1]).abs() < 1e-6 && (w[1] - weights[v][2]).abs() < 1e-6);
                }
                None => assert_eq!(mask[v], 0.0),
            }
        }
    }
}
