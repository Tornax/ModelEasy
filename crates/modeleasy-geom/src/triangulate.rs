//! Triangulación de polígonos (también cóncavos) por recorte de orejas.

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
    let mut out = Vec::with_capacity(n - 2);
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
    if flipped {
        for t in &mut out {
            t.swap(1, 2);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concave_polygon() {
        // Una L en el plano XY, antihoraria vista desde +Z.
        let pts: Vec<DVec3> = [[0., 0.], [2., 0.], [2., 1.], [1., 1.], [1., 2.], [0., 2.]]
            .iter()
            .map(|p| DVec3::new(p[0], p[1], 0.0))
            .collect();
        let tris = triangulate(&pts, DVec3::Z);
        assert_eq!(tris.len(), 4);
        let area: f64 = tris
            .iter()
            .map(|t| (pts[t[1]] - pts[t[0]]).cross(pts[t[2]] - pts[t[0]]).z * 0.5)
            .sum();
        assert!((area - 3.0).abs() < 1e-12, "{area}");
    }
}
