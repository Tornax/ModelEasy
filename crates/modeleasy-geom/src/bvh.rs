//! Jerarquía de cajas (BVH) sobre los triángulos de una malla, para lanzar
//! rayos: oclusión ambiental y horneados.

use glam::DVec3;

use crate::mesh::Mesh;
use crate::triangulate::triangulate;

struct Node {
    lo: DVec3,
    hi: DVec3,
    /// Hoja: rango en `Bvh::tris`; interior: hijos en `Bvh::nodes`.
    first: u32,
    count: u32,
}

pub struct Bvh {
    nodes: Vec<Node>,
    tris: Vec<Tri>,
}

#[derive(Clone, Copy)]
struct Tri {
    p: [DVec3; 3],
    verts: [u32; 3],
    /// Índice del triángulo en la lista de `Bvh::from_triangles`.
    id: u32,
}

/// Impacto de un rayo: distancia, triángulo y coordenadas baricéntricas
/// (pesos de sus vértices 0, 1 y 2).
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub t: f64,
    pub tri: u32,
    pub bary: [f64; 3],
}

/// Profundidad máxima de la pila al recorrer el árbol (el reparto por la
/// mediana lo deja en ~log2(triángulos)).
const STACK: usize = 64;

/// Hojas: siempre con estos triángulos o menos; hasta MAX_LEAF si cortar no compensa.
const LEAF: usize = 2;
const MAX_LEAF: usize = 8;
/// Cubetas de la heurística de área.
const BINS: usize = 12;

/// Media área de la superficie de una caja (la escala no importa para comparar).
fn area(lo: DVec3, hi: DVec3) -> f64 {
    let d = (hi - lo).max(DVec3::ZERO);
    d.x * d.y + d.y * d.z + d.z * d.x
}

impl Bvh {
    pub fn new(mesh: &Mesh) -> Bvh {
        let mut tris = Vec::new();
        for (f, face) in mesh.faces.iter().enumerate() {
            let pts = mesh.face_points(f);
            for t in triangulate(&pts, mesh.face_normal(f)) {
                tris.push(Tri {
                    p: t.map(|i| pts[i]),
                    verts: t.map(|i| face.verts[i]),
                    id: tris.len() as u32,
                });
            }
        }
        Bvh::build_from(tris)
    }

    /// Árbol sobre una lista de triángulos; `Hit::tri` es su posición en ella.
    pub fn from_triangles(list: &[[DVec3; 3]]) -> Bvh {
        let tris = list
            .iter()
            .enumerate()
            .map(|(i, p)| Tri { p: *p, verts: [u32::MAX; 3], id: i as u32 })
            .collect();
        Bvh::build_from(tris)
    }

    fn build_from(tris: Vec<Tri>) -> Bvh {
        let mut bvh = Bvh { nodes: Vec::new(), tris };
        if !bvh.tris.is_empty() {
            let n = bvh.tris.len();
            bvh.build(0, n);
        }
        bvh
    }

    fn bounds(&self, first: usize, count: usize) -> (DVec3, DVec3) {
        let mut lo = DVec3::splat(f64::INFINITY);
        let mut hi = DVec3::splat(f64::NEG_INFINITY);
        for t in &self.tris[first..first + count] {
            for p in t.p {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        (lo, hi)
    }

    /// Construye el nodo de los triángulos [first, first + count) y devuelve su índice.
    fn build(&mut self, first: usize, count: usize) -> usize {
        let (lo, hi) = self.bounds(first, count);
        let id = self.nodes.len();
        self.nodes.push(Node { lo, hi, first: first as u32, count: count as u32 });
        if count <= LEAF {
            return id;
        }
        let mid = match self.sah_split(first, count, area(lo, hi)) {
            Some(mid) => mid,
            None if count <= MAX_LEAF => return id,
            None => {
                // Sin un corte que compense (centros iguales): por la mediana.
                let axis = (hi - lo).max_position();
                let center = |t: &Tri| t.p[0][axis] + t.p[1][axis] + t.p[2][axis];
                self.tris[first..first + count]
                    .select_nth_unstable_by(count / 2, |a, b| center(a).total_cmp(&center(b)));
                first + count / 2
            }
        };
        let left = self.build(first, mid - first);
        let right = self.build(mid, first + count - mid);
        debug_assert_eq!(left, id + 1);
        // Interior: count = 0 y first = hijo derecho (el izquierdo es id + 1).
        self.nodes[id].first = right as u32;
        self.nodes[id].count = 0;
        id
    }

    /// Mejor corte por la heurística de área (SAH) con cubetas por el centro
    /// de los triángulos: reparte y devuelve dónde empieza la mitad derecha, o
    /// None si una hoja sale más barata.
    fn sah_split(&mut self, first: usize, count: usize, node_area: f64) -> Option<usize> {
        let tris = &mut self.tris[first..first + count];
        let centroid = |t: &Tri| (t.p[0] + t.p[1] + t.p[2]) / 3.0;
        let (mut clo, mut chi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for t in tris.iter() {
            clo = clo.min(centroid(t));
            chi = chi.max(centroid(t));
        }
        let extent = chi - clo;
        let mut best: Option<(f64, usize, usize)> = None;
        for axis in 0..3 {
            if extent[axis] <= 1e-12 {
                continue;
            }
            let bin_of = |t: &Tri| {
                (((centroid(t)[axis] - clo[axis]) / extent[axis] * BINS as f64) as usize).min(BINS - 1)
            };
            let mut bins = [(DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY), 0usize); BINS];
            for t in tris.iter() {
                let b = &mut bins[bin_of(t)];
                for p in t.p {
                    b.0 = b.0.min(p);
                    b.1 = b.1.max(p);
                }
                b.2 += 1;
            }
            // Coste de dejar las cubetas [0, k) a la izquierda y el resto a la derecha.
            let mut right_cost = [0.0; BINS];
            let (mut lo, mut hi, mut n) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY), 0);
            for k in (1..BINS).rev() {
                lo = lo.min(bins[k].0);
                hi = hi.max(bins[k].1);
                n += bins[k].2;
                right_cost[k] = if n > 0 { area(lo, hi) * n as f64 } else { 0.0 };
            }
            let (mut lo, mut hi, mut n) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY), 0);
            for k in 1..BINS {
                lo = lo.min(bins[k - 1].0);
                hi = hi.max(bins[k - 1].1);
                n += bins[k - 1].2;
                if n == 0 || n == count {
                    continue;
                }
                let cost = area(lo, hi) * n as f64 + right_cost[k];
                if best.is_none_or(|b| cost < b.0) {
                    best = Some((cost, axis, k));
                }
            }
        }
        let (cost, axis, k) = best?;
        // Recorrer un nodo cuesta como ~1 triángulo; una hoja, todos los suyos.
        if count <= MAX_LEAF && node_area + cost >= node_area * count as f64 {
            return None;
        }
        let bin_of =
            |t: &Tri| (((centroid(t)[axis] - clo[axis]) / extent[axis] * BINS as f64) as usize).min(BINS - 1);
        let mut mid = 0;
        for i in 0..count {
            if bin_of(&tris[i]) < k {
                tris.swap(i, mid);
                mid += 1;
            }
        }
        Some(first + mid)
    }

    /// ¿El rayo choca con algo antes de `max`? Los triángulos que usan el
    /// vértice `skip` no cuentan (el rayo sale de él).
    pub fn occluded(&self, origin: DVec3, dir: DVec3, max: f64, skip: Option<u32>) -> bool {
        let mut found = false;
        self.traverse(origin, dir, max, |t| {
            if skip.is_some_and(|v| t.verts.contains(&v)) {
                return None;
            }
            match ray_triangle(origin, dir, &t.p) {
                Some((d, ..)) if d < max => {
                    found = true;
                    Some(0.0)
                }
                _ => None,
            }
        });
        found
    }

    /// El primer triángulo que corta el rayo antes de `max` (por cualquiera de sus caras).
    pub fn closest(&self, origin: DVec3, dir: DVec3, max: f64) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        self.traverse(origin, dir, max, |t| {
            let (d, u, v) = ray_triangle(origin, dir, &t.p)?;
            if d < best.map_or(max, |b| b.t) {
                best = Some(Hit { t: d, tri: t.id, bary: [1.0 - u - v, u, v] });
                return Some(d);
            }
            None
        });
        best
    }

    /// Recorre las hojas que corta el rayo, de la más cercana a la más lejana.
    /// `visit` devuelve la nueva distancia máxima si encuentra algo más cerca
    /// (0 = parar).
    fn traverse(&self, origin: DVec3, dir: DVec3, max: f64, mut visit: impl FnMut(&Tri) -> Option<f64>) {
        if self.nodes.is_empty() {
            return;
        }
        let inv = DVec3::ONE / dir;
        let mut max = max;
        let root = &self.nodes[0];
        let Some(t) = ray_box(origin, inv, root.lo, root.hi, max) else {
            return;
        };
        // Pila de (nodo, distancia de entrada).
        let mut stack = [(0usize, 0.0f64); STACK];
        stack[0] = (0, t);
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let (id, enter) = stack[top];
            if enter > max {
                continue;
            }
            let node = &self.nodes[id];
            if node.count > 0 {
                let range = node.first as usize..(node.first + node.count) as usize;
                for t in &self.tris[range] {
                    if let Some(d) = visit(t) {
                        if d <= 0.0 {
                            return;
                        }
                        max = d;
                    }
                }
                continue;
            }
            // Interior: el hijo izquierdo va justo después y el derecho en `first`.
            let (l, r) = (id + 1, node.first as usize);
            let hl = ray_box(origin, inv, self.nodes[l].lo, self.nodes[l].hi, max);
            let hr = ray_box(origin, inv, self.nodes[r].lo, self.nodes[r].hi, max);
            let mut push = |entry: (usize, f64)| {
                if top < STACK {
                    stack[top] = entry;
                    top += 1;
                }
            };
            match (hl, hr) {
                (Some(a), Some(b)) => {
                    // El más cercano, arriba de la pila.
                    if a <= b {
                        push((r, b));
                        push((l, a));
                    } else {
                        push((l, a));
                        push((r, b));
                    }
                }
                (Some(a), None) => push((l, a)),
                (None, Some(b)) => push((r, b)),
                (None, None) => {}
            }
        }
    }
}

/// Distancia a la que el rayo entra en la caja (0 si empieza dentro), si la
/// corta antes de `max`.
fn ray_box(o: DVec3, inv: DVec3, lo: DVec3, hi: DVec3, max: f64) -> Option<f64> {
    let t0 = (lo - o) * inv;
    let t1 = (hi - o) * inv;
    let near = t0.min(t1).max_element().max(0.0);
    let far = t0.max(t1).min_element().min(max);
    (near <= far).then_some(near)
}

/// Möller–Trumbore: distancia al triángulo (por cualquiera de sus caras) y
/// pesos de sus vértices 1 y 2.
fn ray_triangle(o: DVec3, d: DVec3, p: &[DVec3; 3]) -> Option<(f64, f64, f64)> {
    let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
    let h = d.cross(e2);
    let a = e1.dot(h);
    if a.abs() < 1e-14 {
        return None;
    }
    let f = 1.0 / a;
    let s = o - p[0];
    let u = f * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = f * d.dot(q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * e2.dot(q);
    (t > 1e-9).then_some((t, u, v))
}

/// `n` direcciones repartidas por el hemisferio de +Z con densidad de coseno
/// (espiral de Fibonacci: deterministas y uniformes).
pub fn hemisphere(n: usize) -> Vec<DVec3> {
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    (0..n)
        .map(|i| {
            let r = ((i as f64 + 0.5) / n as f64).sqrt();
            let phi = i as f64 * golden;
            DVec3::new(r * phi.cos(), r * phi.sin(), (1.0 - r * r).max(0.0).sqrt())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::cube;

    #[test]
    fn rays_hit_and_miss() {
        let m = cube([1.0; 3], [2, 2, 2]).unwrap();
        let bvh = Bvh::new(&m);
        assert!(bvh.occluded(DVec3::new(0.0, 0.0, -3.0), DVec3::Z, 10.0, None));
        assert!(!bvh.occluded(DVec3::new(0.0, 0.0, -3.0), DVec3::Z, 2.0, None));
        assert!(!bvh.occluded(DVec3::new(2.0, 0.0, -3.0), DVec3::Z, 10.0, None));
        // Desde dentro, todas las direcciones chocan.
        assert!(hemisphere(32).iter().all(|d| bvh.occluded(DVec3::ZERO, *d, 10.0, None)));
        // El impacto más cercano, con sus pesos: el punto que dan es el del rayo.
        let tris: Vec<[DVec3; 3]> = (0..m.faces.len())
            .flat_map(|f| {
                let p = m.face_points(f);
                crate::triangulate::triangulate(&p, m.face_normal(f))
                    .into_iter()
                    .map(move |t| t.map(|i| p[i]))
            })
            .collect();
        let bvh = Bvh::from_triangles(&tris);
        let o = DVec3::new(0.1, 0.2, -3.0);
        let hit = bvh.closest(o, DVec3::Z, 10.0).unwrap();
        assert!((hit.t - 2.5).abs() < 1e-12, "{hit:?}");
        let p: DVec3 = (0..3).map(|k| tris[hit.tri as usize][k] * hit.bary[k]).sum();
        assert!((p - DVec3::new(0.1, 0.2, -0.5)).length() < 1e-12, "{p}");
        assert!(bvh.closest(o, -DVec3::Z, 10.0).is_none());
    }
}
