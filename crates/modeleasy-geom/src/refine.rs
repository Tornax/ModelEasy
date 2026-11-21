//! Refinamiento de Delaunay de una cara plana triangulada (Ruppert, con los
//! puntos «fuera de centro» de Üngör): añade vértices hasta que ningún
//! triángulo supere una proporción. Cuando un punto cae detrás del borde de
//! la cara o invade un segmento suyo, el segmento se parte por la mitad;
//! esos vértices se devuelven para meterlos también en la cara vecina
//! (alineados: sin uniones en T).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use glam::{DVec2, DVec3};

/// Proporción de un polígono convexo: su largo entre su ancho, medidos a lo
/// largo del lado en el que es más estrecho (1 el cuadrado, 1.15 el
/// triángulo equilátero; en un triángulo, la arista mayor entre su altura).
pub(crate) fn aspect(pts: &[DVec2]) -> f64 {
    let n = pts.len();
    let mut best = (f64::INFINITY, 0.0);
    for i in 0..n {
        let d = (pts[(i + 1) % n] - pts[i]).normalize_or_zero();
        if d == DVec2::ZERO {
            continue;
        }
        let (mut lo, mut hi, mut width) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        for &p in pts {
            let q = p - pts[i];
            lo = lo.min(q.dot(d));
            hi = hi.max(q.dot(d));
            width = width.max(d.perp_dot(q).abs());
        }
        if width < best.0 {
            best = (width, hi - lo);
        }
    }
    if best.0 <= 0.0 {
        return f64::INFINITY;
    }
    best.1 / best.0
}

/// Un vértice nuevo sobre el borde de la cara y la arista original (sus
/// extremos, de menor a mayor) en la que está.
pub(crate) type BorderPoint = (u32, (u32, u32));

/// Lo que impide insertar un punto.
enum Blocked {
    /// El punto cae detrás de este segmento del borde o lo invade.
    Segment(u32, u32),
    /// Fuera de la cara o un caso numérico raro: se abandona.
    Fail,
}

/// Un triángulo pendiente en el montículo, por su proporción.
struct Bad(f64, usize);

impl PartialEq for Bad {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Bad {}
impl PartialOrd for Bad {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Bad {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(other.1.cmp(&self.1))
    }
}

struct Refiner<'a> {
    tris: Vec<Option<[u32; 3]>>,
    /// Los triángulos que pasan de `max_aspect` (los quitados se saltan).
    bad: BinaryHeap<Bad>,
    max_aspect: f64,
    owner: HashMap<(u32, u32), usize>,
    /// Arista original de cada segmento del borde (dirigido como en la cara).
    segments: HashMap<(u32, u32), (u32, u32)>,
    positions: &'a mut Vec<DVec3>,
    s: DVec3,
    t: DVec3,
    normal: DVec3,
    height: f64,
}

impl Refiner<'_> {
    fn flat(&self, v: u32) -> DVec2 {
        let p = self.positions[v as usize];
        DVec2::new(p.dot(self.s), p.dot(self.t))
    }

    fn corners(&self, k: usize) -> [DVec2; 3] {
        self.tris[k].expect("triángulo vivo").map(|v| self.flat(v))
    }

    fn tri_aspect(&self, k: usize) -> f64 {
        aspect(&self.corners(k))
    }

    /// El triángulo al otro lado de la arista (a, b); None en el borde.
    fn twin(&self, a: u32, b: u32) -> Option<usize> {
        self.owner.get(&(b, a)).copied()
    }

    fn add(&mut self, v: [u32; 3]) {
        let k = self.tris.len();
        for i in 0..3 {
            self.owner.insert((v[i], v[(i + 1) % 3]), k);
        }
        self.tris.push(Some(v));
        let a = self.tri_aspect(k);
        if a > self.max_aspect {
            self.bad.push(Bad(a, k));
        }
    }

    fn remove(&mut self, k: usize) {
        if let Some(v) = self.tris[k].take() {
            for i in 0..3 {
                self.owner.remove(&(v[i], v[(i + 1) % 3]));
            }
        }
    }

    /// Camina desde `start` hacia `p`. Si lo tapa el borde, devuelve ese
    /// segmento.
    fn locate(&self, start: usize, p: DVec2) -> Result<usize, Blocked> {
        let mut cur = start;
        for _ in 0..self.tris.len() + 8 {
            let v = self.tris[cur].ok_or(Blocked::Fail)?;
            let mut next = None;
            let mut worst = 0.0;
            for i in 0..3 {
                let (a, b) = (v[i], v[(i + 1) % 3]);
                let (pa, pb) = (self.flat(a), self.flat(b));
                let o = (pb - pa).perp_dot(p - pa);
                if o < -1e-12 * (pb - pa).length() * (p - pa).length() && o < worst {
                    worst = o;
                    next = Some((a, b));
                }
            }
            match next {
                None => return Ok(cur),
                Some((a, b)) => match self.twin(a, b) {
                    Some(j) => cur = j,
                    None if self.segments.contains_key(&(a, b)) => return Err(Blocked::Segment(a, b)),
                    None => return Err(Blocked::Fail),
                },
            }
        }
        Err(Blocked::Fail)
    }

    /// `p` dentro del círculo circunscrito del triángulo `k`.
    fn in_circle(&self, k: usize, p: DVec2) -> bool {
        let [a, b, c] = self.corners(k);
        let (pa, pb, pc) = (a - p, b - p, c - p);
        let det = pa.length_squared() * pb.perp_dot(pc) - pb.length_squared() * pa.perp_dot(pc)
            + pc.length_squared() * pa.perp_dot(pb);
        let scale = (pa.length_squared() + pb.length_squared() + pc.length_squared()).powi(2);
        det > scale * 1e-12
    }

    /// Los triángulos cuyo círculo contiene `p`, conectados con `start` sin
    /// cruzar el borde (Bowyer-Watson).
    fn cavity(&self, start: usize, p: DVec2) -> HashSet<usize> {
        let mut cavity = HashSet::from([start]);
        let mut stack = vec![start];
        while let Some(k) = stack.pop() {
            let v = self.tris[k].expect("vivo");
            for i in 0..3 {
                if let Some(j) = self.twin(v[i], v[(i + 1) % 3]) {
                    if !cavity.contains(&j) && self.in_circle(j, p) {
                        cavity.insert(j);
                        stack.push(j);
                    }
                }
            }
        }
        cavity
    }

    /// Quita la cavidad y une `p` con su borde. `split` es el segmento sobre
    /// el que está `p`, si lo parte. None si el hueco no se ve entero desde
    /// `p` (no debería pasar en una triangulación de Delaunay restringida).
    fn fill(&mut self, p: DVec2, cavity: &HashSet<usize>, split: Option<(u32, u32)>) -> Option<u32> {
        let mut rim = Vec::new();
        for &k in cavity {
            let v = self.tris[k].expect("vivo");
            for i in 0..3 {
                let (a, b) = (v[i], v[(i + 1) % 3]);
                if Some((a, b)) != split && self.twin(a, b).is_none_or(|j| !cavity.contains(&j)) {
                    rim.push((a, b));
                }
            }
        }
        for &(a, b) in &rim {
            let (pa, pb) = (self.flat(a), self.flat(b));
            if (pb - pa).perp_dot(p - pa) <= 1e-10 * (pb - pa).length_squared() {
                return None;
            }
        }
        let id = self.positions.len() as u32;
        self.positions.push(self.s * p.x + self.t * p.y + self.normal * self.height);
        for &k in cavity {
            self.remove(k);
        }
        for (a, b) in rim {
            self.add([a, b, id]);
        }
        Some(id)
    }

    /// Inserta `p` (hallado desde el triángulo `from`) si no invade ningún
    /// segmento del borde de su cavidad.
    fn insert(&mut self, p: DVec2, from: usize) -> Result<(), Blocked> {
        let start = self.locate(from, p)?;
        let cavity = self.cavity(start, p);
        for &k in &cavity {
            let v = self.tris[k].expect("vivo");
            for i in 0..3 {
                let (a, b) = (v[i], v[(i + 1) % 3]);
                if self.twin(a, b).is_none() && self.segments.contains_key(&(a, b)) {
                    // Lente diametral (Shewchuk): el segmento se ve desde p
                    // con más de 120°. Parte menos segmentos que el círculo.
                    let (u, w) = (self.flat(a) - p, self.flat(b) - p);
                    if u.dot(w) < -0.5 * u.length() * w.length() {
                        return Err(Blocked::Segment(a, b));
                    }
                }
            }
        }
        self.fill(p, &cavity, None).map(|_| ()).ok_or(Blocked::Fail)
    }

    /// Parte el segmento (a, b) por la mitad.
    fn split(&mut self, a: u32, b: u32, out: &mut Vec<BorderPoint>) -> bool {
        let (Some(&origin), Some(&k)) = (self.segments.get(&(a, b)), self.owner.get(&(a, b))) else {
            return false;
        };
        let mid = (self.flat(a) + self.flat(b)) * 0.5;
        let cavity = self.cavity(k, mid);
        let Some(m) = self.fill(mid, &cavity, Some((a, b))) else {
            return false;
        };
        // El vértice nuevo, sobre la recta 3D de la arista (no proyectado).
        self.positions[m as usize] = (self.positions[a as usize] + self.positions[b as usize]) * 0.5;
        self.segments.remove(&(a, b));
        self.segments.insert((a, m), origin);
        self.segments.insert((m, b), origin);
        out.push((m, origin));
        true
    }
}

/// Refina los triángulos `tris` (coplanares, normal `normal`, una
/// triangulación de Delaunay restringida a su borde) hasta que ninguno
/// supere `max_aspect`, añadiendo los vértices nuevos a `positions`.
/// Devuelve los que caen sobre el borde, para meterlos en las caras vecinas.
pub(crate) fn refine(
    tris: &mut Vec<[u32; 3]>,
    positions: &mut Vec<DVec3>,
    normal: DVec3,
    max_aspect: f64,
) -> Vec<BorderPoint> {
    let mut border = Vec::new();
    if tris.is_empty() {
        return border;
    }
    let (s, t) = crate::attrs::plane_basis(normal);
    let height = positions[tris[0][0] as usize].dot(normal);
    let mut r = Refiner {
        tris: Vec::new(),
        bad: BinaryHeap::new(),
        max_aspect,
        owner: HashMap::new(),
        segments: HashMap::new(),
        positions,
        s,
        t,
        normal,
        height,
    };
    for &v in tris.iter() {
        let [a, b, c] = v.map(|i| r.flat(i));
        r.add(if (b - a).perp_dot(c - a) < 0.0 { [v[0], v[2], v[1]] } else { v });
    }
    let edges: Vec<(u32, u32)> = r.owner.keys().copied().collect();
    for (a, b) in edges {
        if r.twin(a, b).is_none() {
            r.segments.insert((a, b), (a.min(b), a.max(b)));
        }
    }
    let vertices: HashSet<u32> = tris.iter().flatten().copied().collect();
    let mut budget = 8 * vertices.len() + 64;
    // El peor triángulo vivo cada vez; uno que no se puede arreglar se
    // abandona (sale del montículo) y se sigue con los demás.
    while budget > 0 {
        let Some(Bad(_, k)) = r.bad.pop() else {
            break;
        };
        if r.tris[k].is_none() {
            continue;
        }
        budget -= 1;
        match r.insert(steiner_point(r.corners(k)), k) {
            Ok(()) => {}
            Err(Blocked::Segment(a, b)) => {
                // El triángulo puede seguir vivo: vuelve a la cola.
                if r.split(a, b, &mut border) && r.tris[k].is_some() {
                    r.bad.push(Bad(r.tri_aspect(k), k));
                }
            }
            Err(Blocked::Fail) => {}
        }
    }
    *tris = r.tris.into_iter().flatten().collect();
    border
}

/// El punto que quita un triángulo malo: el centro de su círculo o, si está
/// más cerca, el punto fuera de centro de Üngör (sobre la mediatriz de la
/// arista más corta, donde el triángulo nuevo sobre ella tiene proporción 2).
fn steiner_point([a, b, c]: [DVec2; 3]) -> DVec2 {
    let d = (b - a).perp_dot(c - a) * 2.0;
    let center = a + DVec2::new(
        (c - a).y * (b - a).length_squared() - (b - a).y * (c - a).length_squared(),
        (b - a).x * (c - a).length_squared() - (c - a).x * (b - a).length_squared(),
    ) / d;
    let edges = [(a, b), (b, c), (c, a)];
    let (p, q) = edges
        .into_iter()
        .min_by(|x, y| x.0.distance_squared(x.1).total_cmp(&y.0.distance_squared(y.1)))
        .expect("tres aristas");
    let mid = (p + q) * 0.5;
    let reach = mid.distance(center);
    let off = p.distance(q) * (2.0 + 3f64.sqrt()) * 0.5;
    if reach > off {
        mid + (center - mid) / reach * off
    } else {
        center
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_of_shapes() {
        let sq = [DVec2::ZERO, DVec2::X, DVec2::ONE, DVec2::Y];
        assert!((aspect(&sq) - 1.0).abs() < 1e-12);
        let eq = [DVec2::ZERO, DVec2::X, DVec2::new(0.5, 3f64.sqrt() / 2.0)];
        assert!((aspect(&eq) - 2.0 / 3f64.sqrt()).abs() < 1e-12);
        let strip = [DVec2::ZERO, DVec2::new(10.0, 0.0), DVec2::new(10.0, 1.0), DVec2::Y];
        assert!((aspect(&strip) - 10.0).abs() < 1e-12);
    }
}
