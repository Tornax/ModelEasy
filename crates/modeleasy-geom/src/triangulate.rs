//! Triangulación de polígonos (también cóncavos y con agujeros) por recorte de
//! orejas, giros de Delaunay y reparto en polígonos convexos.

use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;

use glam::{DVec2, DVec3};

/// Área con signo de un polígono 2D (positiva en sentido antihorario).
pub fn signed_area_2d(pts: &[DVec2]) -> f64 {
    let n = pts.len();
    (0..n)
        .map(|i| pts[i].perp_dot(pts[(i + 1) % n]))
        .sum::<f64>()
        * 0.5
}

/// Proyecta el polígono sobre el plano perpendicular a `normal`, con orientación
/// antihoraria vista desde la normal.
fn project(points: &[DVec3], normal: DVec3) -> Vec<DVec2> {
    let n = normal.normalize_or_zero();
    let n = if n == DVec3::ZERO { DVec3::Z } else { n };
    let u = n.any_orthonormal_vector();
    let v = n.cross(u);
    points.iter().map(|p| DVec2::new(p.dot(u), p.dot(v))).collect()
}

fn point_in_triangle(p: DVec2, a: DVec2, b: DVec2, c: DVec2) -> bool {
    let d1 = (b - a).perp_dot(p - a);
    let d2 = (c - b).perp_dot(p - b);
    let d3 = (a - c).perp_dot(p - c);
    d1 >= 0.0 && d2 >= 0.0 && d3 >= 0.0
}

/// Triángulos (índices locales del polígono) en el mismo sentido que el polígono.
pub fn triangulate(points: &[DVec3], normal: DVec3) -> Vec<[usize; 3]> {
    let n = points.len();
    if n < 3 {
        return Vec::new();
    }
    if n == 3 {
        return vec![[0, 1, 2]];
    }
    let pts = project(points, normal);
    if n == 4 {
        // Quad: la diagonal que deja los dos triángulos bien orientados (y, si
        // ambas valen, la más corta).
        let ok = |a: usize, b: usize, c: usize| (pts[b] - pts[a]).perp_dot(pts[c] - pts[a]) > 0.0;
        let d02 = ok(0, 1, 2) && ok(0, 2, 3);
        let d13 = ok(1, 2, 3) && ok(1, 3, 0);
        let use02 = match (d02, d13) {
            (true, true) => {
                points[0].distance_squared(points[2]) <= points[1].distance_squared(points[3])
            }
            (a, _) => a,
        };
        return if use02 || !d13 {
            vec![[0, 1, 2], [0, 2, 3]]
        } else {
            vec![[1, 2, 3], [1, 3, 0]]
        };
    }
    let mut idx: Vec<usize> = (0..n).collect();
    // Si la proyección salió al revés (polígono muy alabeado), se trabaja invertido.
    let flipped = signed_area_2d(&pts) < 0.0;
    if flipped {
        idx.reverse();
    }
    let mut out = ear_clip(idx, &pts);
    if flipped {
        for t in &mut out {
            t.swap(1, 2);
        }
    }
    out
}

/// Recorta orejas de un polígono antihorario (`idx`, índices en `pts`; puede
/// repetir índices, como los puentes hacia los agujeros).
fn ear_clip(mut idx: Vec<usize>, pts: &[DVec2]) -> Vec<[usize; 3]> {
    let n = idx.len();
    let mut out = Vec::with_capacity(n.saturating_sub(2));
    let mut guard = 0;
    while idx.len() > 3 && guard < n * n {
        guard += 1;
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let (ia, ib, ic) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
            let (a, b, c) = (pts[ia], pts[ib], pts[ic]);
            if (b - a).perp_dot(c - a) <= 1e-15 {
                continue;
            }
            let blocked = idx.iter().any(|&j| {
                j != ia && j != ib && j != ic && point_in_triangle(pts[j], a, b, c)
            });
            if !blocked {
                out.push([ia, ib, ic]);
                idx.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }
    if idx.len() >= 3 {
        // Lo que quede (polígonos degenerados): en abanico.
        for i in 1..idx.len() - 1 {
            out.push([idx[0], idx[i], idx[i + 1]]);
        }
    }
    out
}

/// Triangula un polígono con agujeros: `points` son las esquinas de todos sus
/// contornos seguidas (el exterior y después cada agujero, en sentido
/// contrario) y `loops` el tramo de cada uno. Los triángulos (índices en
/// `points`) van en el sentido del contorno exterior y son de Delaunay.
pub fn triangulate_loops(points: &[DVec3], loops: &[Range<usize>], normal: DVec3) -> Vec<[usize; 3]> {
    if loops.len() <= 1 {
        return triangulate(points, normal);
    }
    let mut pts = project(points, normal);
    // Se trabaja con el exterior en sentido antihorario (si no, en espejo: los
    // triángulos siguen el orden de los contornos, así que no cambian de sentido).
    if signed_area_2d(&pts[loops[0].clone()]) < 0.0 {
        for p in &mut pts {
            p.y = -p.y;
        }
    }
    let mut poly: Vec<usize> = loops[0].clone().collect();
    let mut holes: Vec<Vec<usize>> = loops[1..]
        .iter()
        .filter(|r| r.len() >= 3)
        .map(|r| {
            let mut h: Vec<usize> = r.clone().collect();
            let ring: Vec<DVec2> = h.iter().map(|&i| pts[i]).collect();
            if signed_area_2d(&ring) > 0.0 {
                h.reverse();
            }
            h
        })
        .collect();
    let max_x = |h: &Vec<usize>| h.iter().map(|&i| pts[i].x).fold(f64::NEG_INFINITY, f64::max);
    holes.sort_by(|a, b| max_x(b).total_cmp(&max_x(a)));
    for hole in &holes {
        bridge(&mut poly, hole, &pts);
    }
    let mut tris = ear_clip(poly, &pts);
    delaunay_flips(&mut tris, |i| pts[i]);
    tris
}

/// Une un agujero (horario) al polígono (antihorario) por un puente desde su
/// punto más a la derecha hasta un vértice que se ve desde él (Eberly).
fn bridge(poly: &mut Vec<usize>, hole: &[usize], pts: &[DVec2]) {
    let hm = (0..hole.len()).max_by(|&a, &b| pts[hole[a]].x.total_cmp(&pts[hole[b]].x)).expect("agujero");
    let m = pts[hole[hm]];
    let n = poly.len();
    // La primera arista que corta el rayo hacia +x: las que suben (el interior
    // queda a su izquierda, al oeste).
    let mut hit: Option<(f64, usize)> = None;
    for k in 0..n {
        let (a, b) = (pts[poly[k]], pts[poly[(k + 1) % n]]);
        if !(a.y <= m.y && m.y <= b.y && a.y < b.y) {
            continue;
        }
        let x = a.x + (m.y - a.y) * (b.x - a.x) / (b.y - a.y);
        if x >= m.x && hit.is_none_or(|(bx, _)| x < bx) {
            hit = Some((x, if a.x > b.x { k } else { (k + 1) % n }));
        }
    }
    let Some((ix, first)) = hit else {
        return;
    };
    let p = pts[poly[first]];
    let i = DVec2::new(ix, m.y);
    let inside_tri = |q: DVec2| {
        let s = |a: DVec2, b: DVec2| (b - a).perp_dot(q - a);
        let (d1, d2, d3) = (s(m, i), s(i, p), s(p, m));
        (d1 >= 0.0 && d2 >= 0.0 && d3 >= 0.0) || (d1 <= 0.0 && d2 <= 0.0 && d3 <= 0.0)
    };
    // La esquina del polígono en `k` deja ver `m` (el puente sale por dentro).
    let locally_inside = |k: usize| {
        let (pv, a, nx) = (pts[poly[(k + n - 1) % n]], pts[poly[k]], pts[poly[(k + 1) % n]]);
        let left_in = (a - pv).perp_dot(m - a) >= 0.0;
        let left_out = (nx - a).perp_dot(m - a) >= 0.0;
        if (a - pv).perp_dot(nx - a) >= 0.0 {
            left_in && left_out
        } else {
            left_in || left_out
        }
    };
    // Si otros vértices tapan el que dio el rayo, el que forma menos ángulo con él.
    let mut best: Option<(f64, f64, usize)> = None;
    for k in 0..n {
        let q = pts[poly[k]];
        let candidate = poly[k] == poly[first] || (q.x >= m.x && q != m && inside_tri(q));
        if !candidate || !locally_inside(k) {
            continue;
        }
        let dx = (q.x - m.x).max(1e-300);
        let key = ((q.y - m.y).abs() / dx, q.distance_squared(m));
        if best.is_none_or(|(t, d, _)| key.0 < t || (key.0 == t && key.1 < d)) {
            best = Some((key.0, key.1, k));
        }
    }
    let k = best.map_or(first, |b| b.2);
    let mut spliced = Vec::with_capacity(n + hole.len() + 2);
    spliced.extend_from_slice(&poly[..=k]);
    spliced.extend((0..=hole.len()).map(|j| hole[(hm + j) % hole.len()]));
    spliced.push(poly[k]);
    spliced.extend_from_slice(&poly[k + 1..]);
    *poly = spliced;
}

/// Cambia diagonales (sin tocar el borde) hasta que la triangulación es de
/// Delaunay: triángulos gordos en vez de las astillas en abanico que salen de
/// las esquinas. `flat` da cada punto en el plano; los triángulos quedan en
/// sentido antihorario en él.
pub fn delaunay_flips<I: Copy + Eq + Hash + Ord>(tris: &mut [[I; 3]], flat: impl Fn(I) -> DVec2) {
    let orient = |a: I, b: I, c: I| (flat(b) - flat(a)).perp_dot(flat(c) - flat(a));
    // d dentro del círculo de (a, b, c) en sentido antihorario.
    let in_circle = |a: I, b: I, c: I, d: I| -> bool {
        let (pa, pb, pc) = (flat(a) - flat(d), flat(b) - flat(d), flat(c) - flat(d));
        let det = (pa.length_squared()) * pb.perp_dot(pc) - pb.length_squared() * pa.perp_dot(pc)
            + pc.length_squared() * pa.perp_dot(pb);
        let scale = (pa.length_squared() + pb.length_squared() + pc.length_squared()).powi(2);
        det > scale * 1e-12
    };
    for tri in tris.iter_mut() {
        if orient(tri[0], tri[1], tri[2]) < 0.0 {
            tri.swap(1, 2);
        }
    }
    let mut owner: HashMap<(I, I), usize> = HashMap::new();
    for (k, tri) in tris.iter().enumerate() {
        for i in 0..3 {
            owner.insert((tri[i], tri[(i + 1) % 3]), k);
        }
    }
    let mut queue: Vec<(I, I)> = owner.keys().copied().filter(|(a, b)| a < b).collect();
    queue.sort();
    let mut budget = tris.len() * 30;
    while let Some((a, b)) = queue.pop() {
        if budget == 0 {
            break;
        }
        let (Some(&k1), Some(&k2)) = (owner.get(&(a, b)), owner.get(&(b, a))) else {
            continue;
        };
        let third = |k: usize, x: I, y: I| tris[k].iter().copied().find(|&v| v != x && v != y);
        let (Some(c), Some(d)) = (third(k1, a, b), third(k2, a, b)) else {
            continue;
        };
        // t1 = (a, b, c), t2 = (b, a, d); el cuadrilátero a, d, b, c debe ser convexo.
        if !in_circle(a, b, c, d) || orient(a, d, c) <= 0.0 || orient(d, b, c) <= 0.0 {
            continue;
        }
        if owner.contains_key(&(c, d)) || owner.contains_key(&(d, c)) {
            continue;
        }
        budget -= 1;
        for k in [k1, k2] {
            for i in 0..3 {
                owner.remove(&(tris[k][i], tris[k][(i + 1) % 3]));
            }
        }
        tris[k1] = [a, d, c];
        tris[k2] = [d, b, c];
        for k in [k1, k2] {
            for i in 0..3 {
                owner.insert((tris[k][i], tris[k][(i + 1) % 3]), k);
            }
        }
        // Las aristas del cuadrilátero pueden dejar de ser de Delaunay.
        for (x, y) in [(a, d), (d, b), (b, c), (c, a)] {
            queue.push(if x < y { (x, y) } else { (y, x) });
        }
    }
}

/// Junta triángulos coplanares (antihorarios en `flat`) en polígonos convexos
/// (Hertel y Mehlhorn): quita cada diagonal cuyos dos extremos siguen
/// convexos sin ella, empezando por las más largas (así desaparecen las
/// astillas). No junta dos polígonos con dos aristas en común.
pub fn convex_polygons<I: Copy + Eq + Hash + Ord>(tris: &[[I; 3]], flat: impl Fn(I) -> DVec2) -> Vec<Vec<I>> {
    let mut polys: Vec<Option<Vec<I>>> = tris.iter().map(|t| Some(t.to_vec())).collect();
    let mut owner: HashMap<(I, I), usize> = HashMap::new();
    let mut diagonals = Vec::new();
    for (k, t) in tris.iter().enumerate() {
        for i in 0..3 {
            let (a, b) = (t[i], t[(i + 1) % 3]);
            owner.insert((a, b), k);
            if a < b {
                diagonals.push((a, b));
            }
        }
    }
    let length = |&(a, b): &(I, I)| flat(a).distance(flat(b));
    diagonals.sort_by(|x, y| length(y).total_cmp(&length(x)).then(x.cmp(y)));
    let convex_at = |lp: &[I], at: usize| -> bool {
        let n = lp.len();
        let (p, c, q) = (flat(lp[(at + n - 1) % n]), flat(lp[at]), flat(lp[(at + 1) % n]));
        let (u, v) = (c - p, q - c);
        u.perp_dot(v) >= -1e-9 * u.length() * v.length()
    };
    for (a, b) in diagonals {
        let (Some(&pa), Some(&pb)) = (owner.get(&(a, b)), owner.get(&(b, a))) else {
            continue;
        };
        if pa == pb {
            continue;
        }
        let (Some(first), Some(second)) = (&polys[pa], &polys[pb]) else {
            continue;
        };
        // first = [.., a, b, ..] girado a [b, .., a]; second = [a, .., b].
        let ia = first.iter().position(|&v| v == a).expect("arista");
        let n1 = first.len();
        let rot1: Vec<I> = (0..n1).map(|k| first[(ia + 1 + k) % n1]).collect();
        let ib = second.iter().position(|&v| v == a).expect("arista");
        let n2 = second.len();
        let rot2: Vec<I> = (0..n2).map(|k| second[(ib + k) % n2]).collect();
        let mut merged = rot1;
        merged.extend_from_slice(&rot2[1..n2 - 1]);
        if !(convex_at(&merged, 0) && convex_at(&merged, n1 - 1)) {
            continue;
        }
        // Dos polígonos con dos aristas en común (alrededor de un vértice
        // interior que solo tocan ellos) dejarían una espiga.
        if merged.iter().enumerate().any(|(i, v)| merged[i + 1..].contains(v)) {
            continue;
        }
        let second = second.clone();
        for i in 0..n2 {
            owner.insert((second[i], second[(i + 1) % n2]), pa);
        }
        owner.remove(&(a, b));
        owner.remove(&(b, a));
        polys[pa] = Some(merged);
        polys[pb] = None;
    }
    polys.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area3(pts: &[DVec3], tris: &[[usize; 3]]) -> f64 {
        tris.iter().map(|t| (pts[t[1]] - pts[t[0]]).cross(pts[t[2]] - pts[t[0]]).z * 0.5).sum()
    }

    #[test]
    fn concave_polygon() {
        // Una L en el plano XY, antihoraria vista desde +Z.
        let pts: Vec<DVec3> = [[0., 0.], [2., 0.], [2., 1.], [1., 1.], [1., 2.], [0., 2.]]
            .iter()
            .map(|p| DVec3::new(p[0], p[1], 0.0))
            .collect();
        let tris = triangulate(&pts, DVec3::Z);
        assert_eq!(tris.len(), 4);
        let area = area3(&pts, &tris);
        assert!((area - 3.0).abs() < 1e-12, "{area}");
    }

    /// Cuadrado de lado `s` centrado en `c`, antihorario (o al revés).
    fn square(c: DVec2, s: f64, ccw: bool) -> Vec<DVec3> {
        let h = s / 2.0;
        let mut p: Vec<DVec3> = [[-h, -h], [h, -h], [h, h], [-h, h]]
            .iter()
            .map(|q| DVec3::new(c.x + q[0], c.y + q[1], 0.0))
            .collect();
        if !ccw {
            p.reverse();
        }
        p
    }

    fn check_holes(loops: Vec<Vec<DVec3>>, normal: DVec3, area: f64) {
        let mut pts = Vec::new();
        let mut ranges = Vec::new();
        for l in &loops {
            ranges.push(pts.len()..pts.len() + l.len());
            pts.extend_from_slice(l);
        }
        let tris = triangulate_loops(&pts, &ranges, normal);
        let n = pts.len() + 2 * (loops.len() - 1) - 2;
        assert_eq!(tris.len(), n, "{tris:?}");
        let sign = normal.z.signum();
        let got = area3(&pts, &tris) * sign;
        assert!((got - area).abs() < 1e-9, "área {got}, esperada {area}");
        for t in &tris {
            let a = (pts[t[1]] - pts[t[0]]).cross(pts[t[2]] - pts[t[0]]).z * sign;
            assert!(a > 0.0, "triángulo al revés o plano: {t:?}");
        }
    }

    #[test]
    fn polygon_with_holes() {
        // Un agujero centrado, dos agujeros en fila y uno girado junto al borde.
        check_holes(vec![square(DVec2::ZERO, 4.0, true), square(DVec2::ZERO, 2.0, false)], DVec3::Z, 12.0);
        check_holes(
            vec![
                square(DVec2::ZERO, 6.0, true),
                square(DVec2::new(-1.5, 0.0), 1.0, false),
                square(DVec2::new(1.5, 0.0), 1.0, false),
                square(DVec2::new(0.0, 1.5), 1.0, false),
            ],
            DVec3::Z,
            33.0,
        );
        // Visto desde -Z: el exterior horario en XY.
        check_holes(vec![square(DVec2::ZERO, 4.0, false), square(DVec2::ZERO, 2.0, true)], -DVec3::Z, 12.0);
        // Un agujero circular de 32 lados.
        let circle: Vec<DVec3> = (0..32)
            .rev()
            .map(|i| {
                let a = i as f64 / 32.0 * std::f64::consts::TAU;
                DVec3::new(a.cos(), a.sin(), 0.0)
            })
            .collect();
        let ring_area = 16.0 - 32.0 * 0.5 * (std::f64::consts::TAU / 32.0).sin();
        check_holes(vec![square(DVec2::ZERO, 4.0, true), circle], DVec3::Z, ring_area);
    }

    #[test]
    fn convex_parts_cover_the_ring() {
        let loops = [square(DVec2::ZERO, 4.0, true), square(DVec2::ZERO, 2.0, false)];
        let pts: Vec<DVec3> = loops.concat();
        let tris = triangulate_loops(&pts, &[0..4, 4..8], DVec3::Z);
        let parts = convex_polygons(&tris, |i| pts[i].truncate());
        assert!(parts.len() >= 4 && parts.len() < tris.len(), "{parts:?}");
        let area: f64 = parts
            .iter()
            .map(|p| signed_area_2d(&p.iter().map(|&i| pts[i].truncate()).collect::<Vec<_>>()))
            .sum();
        assert!((area - 12.0).abs() < 1e-9);
    }
}
