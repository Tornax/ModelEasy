//! Volumen de la envolvente convexa de unos puntos (quickhull). La
//! descomposición `convex` lo pide miles de veces por pieza para puntuar
//! cortes, y construir la envolvente como sólido (Manifold) costaba diez veces
//! más.

use glam::DVec3;

struct Face {
    v: [usize; 3],
    normal: DVec3,
    offset: f64,
    /// Puntos por fuera de esta cara aún sin envolver.
    outside: Vec<usize>,
    alive: bool,
}

impl Face {
    fn new(points: &[DVec3], v: [usize; 3]) -> Face {
        let [a, b, c] = v.map(|i| points[i]);
        let normal = (b - a).cross(c - a).normalize_or_zero();
        Face { v, normal, offset: normal.dot(a), outside: Vec::new(), alive: true }
    }

    fn distance(&self, p: DVec3) -> f64 {
        self.normal.dot(p) - self.offset
    }
}

/// Volumen de la envolvente convexa; 0 si los puntos son coplanares.
pub fn hull_volume(points: &[DVec3]) -> f64 {
    if points.len() < 4 {
        return 0.0;
    }
    let (lo, hi) = points.iter().fold((points[0], points[0]), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
    let eps = 1e-10 * (hi - lo).length().max(1e-300);
    let Some(tetra) = initial_tetrahedron(points, eps) else { return 0.0 };
    let inside = tetra.iter().map(|&i| points[i]).sum::<DVec3>() / 4.0;
    let mut faces: Vec<Face> = Vec::new();
    for skip in 0..4 {
        let mut v = [0; 3];
        let mut k = 0;
        for (j, &t) in tetra.iter().enumerate() {
            if j != skip {
                v[k] = t;
                k += 1;
            }
        }
        let mut f = Face::new(points, v);
        if f.distance(inside) > 0.0 {
            f = Face::new(points, [v[0], v[2], v[1]]);
        }
        faces.push(f);
    }
    for (i, p) in points.iter().enumerate() {
        if tetra.contains(&i) {
            continue;
        }
        if let Some(f) = faces.iter_mut().find(|f| f.distance(*p) > eps) {
            f.outside.push(i);
        }
    }
    let mut pending: Vec<usize> = (0..faces.len()).collect();
    while let Some(fi) = pending.pop() {
        if !faces[fi].alive || faces[fi].outside.is_empty() {
            continue;
        }
        // El punto más lejano de la cara entra en la envolvente.
        let face = &faces[fi];
        let apex = *face
            .outside
            .iter()
            .max_by(|&&a, &&b| face.distance(points[a]).total_cmp(&face.distance(points[b])))
            .unwrap_or(&face.outside[0]);
        let p = points[apex];
        let visible: Vec<usize> =
            (0..faces.len()).filter(|&f| faces[f].alive && faces[f].distance(p) > eps).collect();
        // El horizonte: aristas de las caras visibles cuya opuesta no lo es.
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for &f in &visible {
            let [a, b, c] = faces[f].v;
            edges.extend([(a, b), (b, c), (c, a)]);
        }
        let mut sorted = edges.clone();
        sorted.sort_unstable();
        let horizon: Vec<(usize, usize)> =
            edges.into_iter().filter(|&(a, b)| sorted.binary_search(&(b, a)).is_err()).collect();
        let mut orphans: Vec<usize> = Vec::new();
        for &f in &visible {
            faces[f].alive = false;
            orphans.append(&mut faces[f].outside);
        }
        let first = faces.len();
        for (a, b) in horizon {
            faces.push(Face::new(points, [a, b, apex]));
        }
        for i in orphans {
            if i == apex {
                continue;
            }
            if let Some(f) = faces[first..].iter_mut().find(|f| f.distance(points[i]) > eps) {
                f.outside.push(i);
            }
        }
        pending.extend(first..faces.len());
    }
    faces
        .iter()
        .filter(|f| f.alive)
        .map(|f| {
            let [a, b, c] = f.v.map(|i| points[i] - inside);
            a.dot(b.cross(c)) / 6.0
        })
        .sum::<f64>()
        .max(0.0)
}

/// Cuatro puntos que no son coplanares, lo más separados posible.
fn initial_tetrahedron(points: &[DVec3], eps: f64) -> Option<[usize; 4]> {
    let mut extremes = [0usize; 6];
    for (i, p) in points.iter().enumerate() {
        for axis in 0..3 {
            if p[axis] < points[extremes[2 * axis]][axis] {
                extremes[2 * axis] = i;
            }
            if p[axis] > points[extremes[2 * axis + 1]][axis] {
                extremes[2 * axis + 1] = i;
            }
        }
    }
    let (mut a, mut b, mut far) = (0, 0, -1.0);
    for &i in &extremes {
        for &j in &extremes {
            let d = points[i].distance_squared(points[j]);
            if d > far {
                (a, b, far) = (i, j, d);
            }
        }
    }
    let (pa, pb) = (points[a], points[b]);
    let dir = (pb - pa).normalize_or_zero();
    let line = |p: DVec3| (p - pa).reject_from_normalized(dir).length();
    let c = (0..points.len()).max_by(|&i, &j| line(points[i]).total_cmp(&line(points[j])))?;
    if line(points[c]) <= eps {
        return None;
    }
    let n = (pb - pa).cross(points[c] - pa).normalize();
    let plane = |p: DVec3| (p - pa).dot(n).abs();
    let d = (0..points.len()).max_by(|&i, &j| plane(points[i]).total_cmp(&plane(points[j])))?;
    (plane(points[d]) > eps).then_some([a, b, c, d])
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_rust::linalg::Vec3 as MVec3;
    use manifold_rust::manifold::Manifold;

    fn manifold_volume(points: &[DVec3]) -> f64 {
        let pts: Vec<MVec3> = points.iter().map(|p| MVec3::new(p.x, p.y, p.z)).collect();
        Manifold::hull(&pts).volume()
    }

    #[test]
    fn matches_manifold_on_random_and_coplanar_points() {
        // Generador congruencial: determinista.
        let mut seed = 12345u64;
        let mut rand = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for n in [4, 5, 10, 50, 300] {
            let pts: Vec<DVec3> = (0..n).map(|_| DVec3::new(rand(), rand() * 2.0, rand() - 0.5)).collect();
            let (ours, theirs) = (hull_volume(&pts), manifold_volume(&pts));
            assert!((ours - theirs).abs() < 1e-9 * theirs.max(1.0), "{n}: {ours} {theirs}");
        }
        // Rejilla de un cubo: muchos puntos en las mismas caras y aristas.
        let mut grid = Vec::new();
        for i in 0..5 {
            for j in 0..5 {
                for k in 0..5 {
                    grid.push(DVec3::new(i as f64, j as f64 * 0.5, k as f64 * 0.25));
                }
            }
        }
        assert!((hull_volume(&grid) - 4.0 * 2.0 * 1.0).abs() < 1e-9);
        // Una esfera de puntos, todos en la envolvente.
        let sphere: Vec<DVec3> = (0..400)
            .map(|i| {
                let t = i as f64 / 400.0;
                let (y, a) = (1.0 - 2.0 * t, i as f64 * 2.399_963);
                let r = (1.0 - y * y).sqrt();
                DVec3::new(r * a.cos(), y, r * a.sin())
            })
            .collect();
        let (ours, theirs) = (hull_volume(&sphere), manifold_volume(&sphere));
        assert!((ours - theirs).abs() < 1e-9, "{ours} {theirs}");
        // Coplanares o repetidos: sin volumen.
        let flat: Vec<DVec3> = (0..20).map(|i| DVec3::new(i as f64, (i * i) as f64, 0.0)).collect();
        assert_eq!(hull_volume(&flat), 0.0);
        assert_eq!(hull_volume(&[DVec3::ONE; 6]), 0.0);
    }
}
