//! Subdivisión Catmull-Clark (o lineal): cada cara de n lados pasa a n quads.

use std::collections::HashMap;

use glam::DVec3;

use crate::mesh::{edge_key, Corner, Mesh};

/// Afilado de las aristas con pliegue: clave de arista → niveles que se
/// mantiene afilada (`f64::INFINITY` = siempre).
pub type Creases = HashMap<(u32, u32), f64>;

/// Aristas de pliegue: el borde de las caras de `mask` (si hay) y las aristas
/// cuyas caras forman más de `angle` grados.
pub fn crease_edges(mesh: &Mesh, mask: Option<&[bool]>, angle: Option<f64>, sharpness: f64) -> Creases {
    let mut out = Creases::new();
    let cos_limit = angle.map(|a| a.to_radians().cos());
    for (key, faces) in mesh.edge_faces() {
        let [f, g] = faces[..] else { continue };
        let border = mask.is_some_and(|m| m[f] != m[g]);
        let folded = cos_limit.is_some_and(|c| mesh.face_normal(f).dot(mesh.face_normal(g)) < c - 1e-9);
        if border || folded {
            out.insert(key, sharpness);
        }
    }
    out
}

pub fn subdivide(mesh: &mut Mesh, levels: u32, smooth: bool, mut creases: Creases) -> Result<(), String> {
    if !(1..=4).contains(&levels) {
        return Err("levels debe estar entre 1 y 4".into());
    }
    for _ in 0..levels {
        let quads: usize = mesh.faces.iter().map(|f| f.verts.len()).sum();
        if quads > 2_000_000 {
            return Err(format!("subdividir daría {quads} caras; demasiadas (máximo 2 millones)"));
        }
        creases = subdivide_once(mesh, smooth, &creases);
    }
    Ok(())
}

/// Un nivel de subdivisión. Devuelve los pliegues de la malla nueva: cada arista
/// afilada se parte en dos con un nivel menos de afilado.
fn subdivide_once(mesh: &mut Mesh, smooth: bool, creases: &Creases) -> Creases {
    let nv = mesh.positions.len();
    let face_points: Vec<DVec3> = (0..mesh.faces.len()).map(|f| mesh.face_center(f)).collect();

    // Aristas: índice, extremos y caras adyacentes.
    let mut edge_index: HashMap<(u32, u32), usize> = HashMap::new();
    let mut edges: Vec<((u32, u32), Vec<usize>)> = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        for (a, b) in f.edges() {
            let key = edge_key(a, b);
            let idx = *edge_index.entry(key).or_insert_with(|| {
                edges.push((key, Vec::new()));
                edges.len() - 1
            });
            edges[idx].1.push(fi);
        }
    }
    let sharpness = |key: &(u32, u32)| creases.get(key).copied().unwrap_or(0.0);

    let p = &mesh.positions;
    let edge_points: Vec<DVec3> = edges
        .iter()
        .map(|(key @ (a, b), faces)| {
            let mid = (p[*a as usize] + p[*b as usize]) * 0.5;
            if !smooth || faces.len() != 2 {
                return mid;
            }
            let round =
                (p[*a as usize] + p[*b as usize] + face_points[faces[0]] + face_points[faces[1]]) * 0.25;
            round.lerp(mid, sharpness(key).clamp(0.0, 1.0))
        })
        .collect();

    let vertex_points: Vec<DVec3> = if smooth {
        let mut face_sum = vec![DVec3::ZERO; nv];
        let mut face_count = vec![0usize; nv];
        for (fi, f) in mesh.faces.iter().enumerate() {
            for &v in &f.verts {
                face_sum[v as usize] += face_points[fi];
                face_count[v as usize] += 1;
            }
        }
        let mut mid_sum = vec![DVec3::ZERO; nv];
        let mut valence = vec![0usize; nv];
        let mut boundary_sum = vec![DVec3::ZERO; nv];
        let mut boundary_count = vec![0usize; nv];
        // Aristas con pliegue: suma de vecinos, cuántas y su afilado total.
        let mut crease_sum = vec![DVec3::ZERO; nv];
        let mut crease_count = vec![0usize; nv];
        let mut crease_sharpness = vec![0.0f64; nv];
        for (key @ (a, b), faces) in &edges {
            let (ia, ib) = (*a as usize, *b as usize);
            let mid = (p[ia] + p[ib]) * 0.5;
            let s = sharpness(key);
            for (v, other) in [(ia, ib), (ib, ia)] {
                mid_sum[v] += mid;
                valence[v] += 1;
                if faces.len() != 2 {
                    boundary_sum[v] += p[other];
                    boundary_count[v] += 1;
                } else if s > 0.0 {
                    crease_sum[v] += p[other];
                    crease_count[v] += 1;
                    crease_sharpness[v] += s;
                }
            }
        }
        (0..nv)
            .map(|v| {
                if boundary_count[v] == 2 && crease_count[v] == 0 {
                    return p[v] * 0.75 + boundary_sum[v] * 0.125;
                }
                if boundary_count[v] > 0 || valence[v] < 3 || face_count[v] == 0 {
                    // Esquinas y vértices raros no se mueven.
                    return p[v];
                }
                let n = valence[v] as f64;
                let f = face_sum[v] / face_count[v] as f64;
                let r = mid_sum[v] / n;
                let round = (f + r * 2.0 + p[v] * (n - 3.0)) / n;
                let sharp = match crease_count[v] {
                    0 | 1 => return round,
                    2 => p[v] * 0.75 + crease_sum[v] * 0.125,
                    _ => p[v],
                };
                let s = crease_sharpness[v] / crease_count[v] as f64;
                round.lerp(sharp, s.clamp(0.0, 1.0))
            })
            .collect()
    } else {
        p.clone()
    };

    let mut positions = vertex_points;
    let edge_base = positions.len() as u32;
    positions.extend(edge_points);
    let face_base = positions.len() as u32;
    positions.extend(face_points);

    let mut faces = Vec::with_capacity(mesh.faces.len() * 4);
    for (fi, f) in mesh.faces.iter().enumerate() {
        let n = f.verts.len();
        let center = face_base + fi as u32;
        let center_corner = Corner::average(&f.corners());
        for i in 0..n {
            let prev = f.verts[(i + n - 1) % n];
            let cur = f.verts[i];
            let next = f.verts[(i + 1) % n];
            let e_next = edge_base + edge_index[&edge_key(cur, next)] as u32;
            let e_prev = edge_base + edge_index[&edge_key(prev, cur)] as u32;
            let corners = [
                f.corner(i),
                f.corner(i).lerp(f.corner((i + 1) % n), 0.5),
                center_corner,
                f.corner((i + n - 1) % n).lerp(f.corner(i), 0.5),
            ];
            faces.push(f.derived(vec![cur, e_next, center, e_prev], &corners));
        }
    }
    mesh.positions = positions;
    mesh.faces = faces;

    let mut next = Creases::new();
    for (key, s) in creases {
        if let Some(&e) = edge_index.get(key) {
            let rest = s - 1.0;
            if rest > 0.0 {
                let mid = edge_base + e as u32;
                next.insert(edge_key(key.0, mid), rest);
                next.insert(edge_key(mid, key.1), rest);
            }
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::primitives::{cube, plane};

    #[test]
    fn cube_becomes_round_and_closed() {
        let mut m = cube([2.0; 3], [1, 1, 1]).unwrap();
        subdivide(&mut m, 3, true, Creases::new()).unwrap();
        assert_eq!(m.faces.len(), 6 * 64);
        let r = analyze(&m);
        assert_eq!((r.boundary_edges, r.inconsistent_edges), (0, 0));
        // Catmull-Clark encoge mucho un cubo (las esquinas van a 2/3 en el primer nivel).
        let v = r.volume.unwrap();
        assert!(v > 2.0 && v < 8.0, "{v}");
        assert!(m.find_tag("top").is_some());
    }

    #[test]
    fn linear_keeps_shape_and_open_borders_stay() {
        let mut m = plane([1.0, 1.0], [1, 1]).unwrap();
        subdivide(&mut m, 1, true, Creases::new()).unwrap();
        let (lo, hi) = m.bbox().unwrap();
        assert!((hi.x - lo.x - 1.0).abs() < 1e-9);
        let mut c = cube([1.0; 3], [1, 1, 1]).unwrap();
        subdivide(&mut c, 2, false, Creases::new()).unwrap();
        assert!((analyze(&c).volume.unwrap() - 1.0).abs() < 1e-9);
    }

    fn creased(m: &Mesh, mask: Option<&[bool]>, angle: Option<f64>, s: f64) -> Creases {
        crease_edges(m, mask, angle, s)
    }

    #[test]
    fn creases_keep_edges_sharp() {
        // Todas las aristas de un cubo afiladas: sigue siendo el mismo cubo.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let c = creased(&m, None, Some(30.0), f64::INFINITY);
        assert_eq!(c.len(), 12);
        subdivide(&mut m, 3, true, c).unwrap();
        let r = analyze(&m);
        assert!((r.volume.unwrap() - 1.0).abs() < 1e-9, "{r:?}");

        // Solo el borde de la cara de arriba: arriba sigue plana y entera.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let top = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("top"));
        let c = creased(&m, Some(&top), None, f64::INFINITY);
        assert_eq!(c.len(), 4);
        subdivide(&mut m, 3, true, c).unwrap();
        let top = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("top"));
        let (mut lo, mut hi) = (DVec3::splat(9.0), DVec3::splat(-9.0));
        for f in (0..m.faces.len()).filter(|&f| top[f]) {
            for p in m.face_points(f) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        // Arriba sigue plana; el pliegue redondea sus esquinas como una curva B-spline.
        assert!((lo.y - 0.5).abs() < 1e-9 && (hi.y - 0.5).abs() < 1e-9, "{lo} {hi}");
        assert!(hi.x > 0.45 && hi.x < 0.5 && lo.z < -0.45, "{lo} {hi}");
        let r = analyze(&m);
        assert_eq!(r.boundary_edges, 0);
        let mut round = cube([1.0; 3], [1, 1, 1]).unwrap();
        subdivide(&mut round, 3, true, Creases::new()).unwrap();
        assert!(r.volume.unwrap() > analyze(&round).volume.unwrap());
    }

    #[test]
    fn partial_sharpness_is_between_round_and_sharp() {
        let volume = |s: Option<f64>| {
            let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
            let c = match s {
                Some(s) => creased(&m, None, Some(30.0), s),
                None => Creases::new(),
            };
            subdivide(&mut m, 3, true, c).unwrap();
            analyze(&m).volume.unwrap()
        };
        let (round, half, two, sharp) =
            (volume(None), volume(Some(0.5)), volume(Some(2.0)), volume(Some(f64::INFINITY)));
        assert!(round < half && half < two && two < sharp, "{round} {half} {two} {sharp}");
    }
}
