//! Malla de triángulos con normales por vértice, lista para dibujar o exportar.

use std::collections::HashMap;

use glam::DVec3;

use crate::mesh::{Mesh, MAX_MASKS};
use crate::uv::box_uv;

#[derive(Clone, Debug, Default)]
pub struct TriMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// UV de cada vértice; las caras sin UV llevan una proyección de caja de 1 m.
    pub uvs: Vec<[f32; 2]>,
    /// Color RGBA lineal de cada vértice; vacío si ninguna cara tiene color
    /// (las que no lo tienen, blanco).
    pub colors: Vec<[f32; 4]>,
    /// Máscaras de cada vértice (`Mesh::mask_names`); vacío si la malla no
    /// tiene (las caras sin ellas, 0).
    pub masks: Vec<[f32; MAX_MASKS]>,
    pub indices: Vec<[u32; 3]>,
    /// Cara de la malla original de cada triángulo.
    pub tri_face: Vec<u32>,
    /// Material de cada triángulo (índice en `Mesh::material_names`).
    pub tri_material: Vec<Option<u16>>,
    /// Vértice de la malla original de cada vértice (para sus pesos de huesos).
    pub source: Vec<u32>,
    /// Cara y esquina de la malla original que dieron cada vértice (para
    /// rehacer su normal en otra forma de la misma malla).
    pub corner: Vec<(u32, u32)>,
}

/// Vértice de salida: vértice de la malla, normal cuantizada, UV, color y máscaras.
type CornerKey = (u32, [i32; 3], [u32; 2], [u32; 4], [u32; MAX_MASKS]);

/// Ángulo que forma la esquina `v` de la cara (para ponderar normales).
pub(crate) fn corner_angle(pts: &[DVec3], i: usize) -> f64 {
    let n = pts.len();
    let a = (pts[(i + n - 1) % n] - pts[i]).normalize_or_zero();
    let b = (pts[(i + 1) % n] - pts[i]).normalize_or_zero();
    a.dot(b).clamp(-1.0, 1.0).acos()
}

/// Ángulo de cada esquina de la cara (todos sus contornos, en el orden de
/// `Face::corner_verts`).
pub(crate) fn corner_angles(mesh: &Mesh, f: usize) -> Vec<f64> {
    let face = &mesh.faces[f];
    let pts = mesh.corner_points(f);
    let mut out = Vec::with_capacity(pts.len());
    for r in face.loop_ranges() {
        let lp = &pts[r];
        out.extend((0..lp.len()).map(|i| corner_angle(lp, i)));
    }
    out
}

/// Normal de cada esquina de cada cara: la media (por ángulo de esquina) de
/// las caras del vértice de su mismo grupo de suavizado que no se doblan
/// respecto a ella más que el ángulo de las dos (`Face::shading`; el de las
/// que no tienen el suyo, `smooth_angle`). Con ángulo 0, la de la cara.
pub fn corner_normals(mesh: &Mesh, smooth_angle: Option<f64>) -> Vec<Vec<DVec3>> {
    let face_normals: Vec<DVec3> = (0..mesh.faces.len()).map(|f| mesh.face_normal(f)).collect();
    let angles: Vec<f64> = mesh.faces.iter().map(|f| f.shading.angle_or(smooth_angle)).collect();
    if angles.iter().all(|a| *a <= 0.0) {
        return mesh.faces.iter().zip(&face_normals).map(|(f, n)| vec![*n; f.corner_count()]).collect();
    }
    // Para cada vértice, las caras suaves que lo usan con el ángulo de esa esquina.
    let mut incident: Vec<Vec<(usize, f64)>> = vec![Vec::new(); mesh.positions.len()];
    for (fi, f) in mesh.faces.iter().enumerate() {
        if angles[fi] <= 0.0 {
            continue;
        }
        for (v, angle) in f.all_verts().zip(corner_angles(mesh, fi)) {
            incident[v as usize].push((fi, angle));
        }
    }
    let limit = |a: f64| a.to_radians().cos() - 1e-9;
    mesh.faces
        .iter()
        .enumerate()
        .map(|(fi, f)| {
            let nf = face_normals[fi];
            if angles[fi] <= 0.0 {
                return vec![nf; f.corner_count()];
            }
            let group = f.shading.group;
            f.all_verts()
                .map(|v| {
                    let sum: DVec3 = incident[v as usize]
                        .iter()
                        .filter(|(g, _)| {
                            *g == fi
                                || (mesh.faces[*g].shading.group == group
                                    && face_normals[*g].dot(nf) >= limit(angles[fi].min(angles[*g])))
                        })
                        .map(|(g, w)| face_normals[*g] * *w)
                        .sum();
                    let n = sum.normalize_or_zero();
                    if n == DVec3::ZERO {
                        nf
                    } else {
                        n
                    }
                })
                .collect()
        })
        .collect()
}

/// Triangula la malla. `smooth_angle` es el ángulo de las caras sin
/// sombreado propio: None = plano; si no, cada esquina promedia las normales
/// de las caras vecinas que formen menos de ese ángulo con la suya (180 =
/// todo suave). Ver `corner_normals`.
pub fn build_trimesh(mesh: &Mesh, smooth_angle: Option<f64>) -> TriMesh {
    let normals = corner_normals(mesh, smooth_angle);
    let mut out = TriMesh::default();
    let with_color = mesh.has_color();
    let with_mask = mesh.has_mask();
    let mut lookup: HashMap<CornerKey, u32> = HashMap::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let nf = mesh.face_normal(fi);
        let pts = mesh.corner_points(fi);
        let uvs: Vec<[f32; 2]> = match f.uvs() {
            Some(uv) => uv.iter().map(|p| p.as_vec2().to_array()).collect(),
            None => pts.iter().map(|p| box_uv(*p, nf, 1.0).as_vec2().to_array()).collect(),
        };
        let colors: Vec<[f32; 4]> = match f.colors() {
            Some(c) => c.to_vec(),
            None => vec![[1.0; 4]; pts.len()],
        };
        let masks = f.masks();
        let corner_ids: Vec<u32> = f
            .all_verts()
            .enumerate()
            .map(|(i, v)| {
                let n = normals[fi][i];
                let (uv, color) = (uvs[i], colors[i]);
                let mask = masks.map_or([0.0; MAX_MASKS], |m| m[i]);
                let key = (
                    v,
                    (n * 1e4).round().as_ivec3().to_array(),
                    uv.map(f32::to_bits),
                    color.map(f32::to_bits),
                    mask.map(f32::to_bits),
                );
                *lookup.entry(key).or_insert_with(|| {
                    out.positions.push(mesh.positions[v as usize].as_vec3().to_array());
                    out.source.push(v);
                    out.corner.push((fi as u32, i as u32));
                    out.normals.push(n.as_vec3().to_array());
                    out.uvs.push(uv);
                    if with_color {
                        out.colors.push(color);
                    }
                    if with_mask {
                        out.masks.push(mask);
                    }
                    (out.positions.len() - 1) as u32
                })
            })
            .collect();
        for t in mesh.face_corner_tris(fi) {
            out.indices.push([corner_ids[t[0]], corner_ids[t[1]], corner_ids[t[2]]]);
            out.tri_face.push(fi as u32);
            out.tri_material.push(f.material);
        }
    }
    out
}

/// Tangente MikkTSpace de cada vértice: dirección de +u y, en w, el signo de
/// la de +v respecto a normal × tangente. Es la que calculan Blender y los
/// motores, así que un mapa de normales horneado con ella se ve igual en todos.
pub fn tangents(tm: &TriMesh) -> Vec<[f32; 4]> {
    struct Geometry<'a> {
        tm: &'a TriMesh,
        out: Vec<Option<[f32; 4]>>,
    }
    impl bevy_mikktspace::Geometry for Geometry<'_> {
        fn num_faces(&self) -> usize {
            self.tm.indices.len()
        }
        fn num_vertices_of_face(&self, _: usize) -> usize {
            3
        }
        fn position(&self, face: usize, vert: usize) -> [f32; 3] {
            self.tm.positions[self.tm.indices[face][vert] as usize]
        }
        fn normal(&self, face: usize, vert: usize) -> [f32; 3] {
            self.tm.normals[self.tm.indices[face][vert] as usize]
        }
        fn tex_coord(&self, face: usize, vert: usize) -> [f32; 2] {
            self.tm.uvs[self.tm.indices[face][vert] as usize]
        }
        fn set_tangent(&mut self, ts: Option<bevy_mikktspace::TangentSpace>, face: usize, vert: usize) {
            let slot = &mut self.out[self.tm.indices[face][vert] as usize];
            if let (None, Some(ts)) = (*slot, ts) {
                *slot = Some(ts.tangent_encoded());
            }
        }
    }
    let mut g = Geometry { tm, out: vec![None; tm.positions.len()] };
    let _ = bevy_mikktspace::generate_tangents(&mut g);
    g.out
        .iter()
        .zip(&tm.normals)
        .map(|(t, n)| {
            t.unwrap_or_else(|| {
                // Sin UV útiles: cualquier dirección perpendicular a la normal.
                let n = glam::Vec3::from(*n);
                let t = n.any_orthonormal_vector();
                [t.x, t.y, t.z, 1.0]
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::{cube, sphere};

    #[test]
    fn flat_cube_has_split_normals() {
        let m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let flat = build_trimesh(&m, None);
        assert_eq!(flat.indices.len(), 12);
        assert_eq!(flat.positions.len(), 24);
        // Normales distintas por vértice (las costuras de UV también parten
        // vértices, pero no cambian la normal).
        let distinct = |t: &TriMesh| {
            let mut set: Vec<[u32; 6]> = t
                .positions
                .iter()
                .zip(&t.normals)
                .map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2]].map(|x| (x * 1e3).round().to_bits()))
                .collect();
            set.sort_unstable();
            set.dedup();
            set.len()
        };
        // Con 30° las aristas de 90° siguen duras.
        assert_eq!(distinct(&build_trimesh(&m, Some(30.0))), 24);
        assert_eq!(distinct(&build_trimesh(&m, Some(180.0))), 8);
        let s = sphere(1.0, 16, 8).unwrap();
        assert_eq!(distinct(&build_trimesh(&s, Some(60.0))), s.positions.len());
        assert!(flat.colors.is_empty() && flat.uvs.len() == flat.positions.len());
    }

    /// Posiciones distintas con su normal (redondeadas).
    fn normal_count(t: &TriMesh) -> usize {
        let mut set: Vec<[i32; 6]> = t
            .positions
            .iter()
            .zip(&t.normals)
            .map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2]].map(|x| (x * 1e3).round() as i32))
            .collect();
        set.sort_unstable();
        set.dedup();
        set.len()
    }

    #[test]
    fn shade_sets_the_angle_per_face_and_sharp_borders() {
        let mesh = |json: &str| crate::eval::evaluate_ops(&serde_json::from_str::<Vec<modeleasy_core::Op>>(json).unwrap()).unwrap();
        // Lateral suave y tapas planas, sin smooth_angle del objeto (que no manda en estas caras).
        let c = mesh(r#"[{"op": "cylinder", "segments": 8}, {"op": "shade", "angle": 180, "select": "side"},
            {"op": "shade", "angle": 0, "select": {"tags": ["top", "bottom"]}}]"#);
        let tm = build_trimesh(&c, Some(180.0));
        for (n, &(f, _)) in tm.normals.iter().zip(&tm.corner) {
            let face = &c.faces[f as usize];
            if face.has_tag(c.find_tag("side").unwrap()) {
                assert!(n[1].abs() < 1e-6, "lateral suave y horizontal: {n:?}");
            } else {
                assert!(n[1].abs() > 0.999, "tapa plana: {n:?}");
            }
        }
        // 16 vértices × (lateral + tapa).
        assert_eq!(normal_count(&tm), 32);

        // Una esfera suave con la mitad de arriba aparte: el ecuador queda vivo.
        let s = mesh(r#"[{"op": "sphere", "segments": 8, "rings": 4}, {"op": "shade", "angle": 180},
            {"op": "shade", "angle": 180, "sharp": true, "select": {"min": [null, 0, null]}}]"#);
        let smooth = mesh(r#"[{"op": "sphere", "segments": 8, "rings": 4}, {"op": "shade", "angle": 180}]"#);
        assert_eq!(normal_count(&build_trimesh(&smooth, None)), smooth.positions.len());
        assert_eq!(normal_count(&build_trimesh(&s, None)), smooth.positions.len() + 8);

        // El sombreado sigue a las caras: las paredes de un extrude heredan el de su cara.
        let e = mesh(r#"[{"op": "cube"}, {"op": "shade", "angle": 60, "select": "top"},
            {"op": "extrude", "distance": 0.5, "select": "top", "side_tag": "pared"}]"#);
        let pared = e.find_tag("pared").unwrap();
        assert!(e.faces.iter().filter(|f| f.has_tag(pared)).all(|f| f.shading.angle == Some(60.0)));
        assert!(crate::eval::evaluate_ops(&serde_json::from_str::<Vec<modeleasy_core::Op>>(
            r#"[{"op": "cube"}, {"op": "shade", "angle": 200}]"#).unwrap()).unwrap_err().contains("angle"));
    }

    #[test]
    fn mikktspace_tangents_follow_u() {
        let ops =
            serde_json::from_str::<Vec<modeleasy_core::Op>>(r#"[{"op": "cube"}, {"op": "uv"}]"#).unwrap();
        let m = crate::eval::evaluate_ops(&ops).unwrap();
        let tm = build_trimesh(&m, None);
        let t = tangents(&tm);
        for (i, tan) in t.iter().enumerate() {
            let n = glam::Vec3::from(tm.normals[i]);
            let tv = glam::Vec3::new(tan[0], tan[1], tan[2]);
            assert!(tv.dot(n).abs() < 1e-5 && (tv.length() - 1.0).abs() < 1e-4);
            // En la cara de delante (+Z) la caja proyecta u hacia +X y v hacia +Y.
            if n.z > 0.9 {
                assert!(tv.x > 0.99 && tan[3] > 0.0, "{tan:?}");
            }
        }
    }
}
