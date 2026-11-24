//! Simplificación por colapso de aristas con cuádricas de error (Garland y
//! Heckbert), al estilo de meshoptimizer.
//!
//! Cada colapso lleva un vértice `u` a un vecino `v`, que pasa al punto que
//! minimiza la cuádrica: dentro de una región (sin costuras ni bordes), cerca
//! de la arista; en una costura o un borde, a lo largo de la arista. Sus cuñas
//! se interpolan con las de `u` (`Corner::lerp`). Si alguna cuña de `v` no
//! tiene pareja clara, `v` no se mueve (colapso de media arista).
//!
//! Las esquinas se agrupan en «cuñas» (vértice, región y atributos): una
//! arista donde cambian las cuñas es una costura (de UV, de color, de material
//! o de etiquetas) y, como los bordes abiertos, solo se acorta a lo largo de
//! sí misma, de modo que las costuras y los bordes
//! conservan su forma. Un vértice donde se cruzan o acaban costuras va a un
//! vecino que no se mueve (la costura se desliza hasta él) si cada una de sus
//! cuñas tiene pareja allí. Los de aristas no-manifold y los de caras fuera de
//! la selección no se mueven.
//!
//! Con `attributes` > 0, la UV y el color de cada cuña también cuentan
//! (cuádricas de atributos de Hoppe, 1999): cada triángulo da a cada atributo
//! una función afín de la posición y el error suma lo que se aparta de ella. Se
//! despeja el valor óptimo de cada atributo, de modo que queda una cuádrica de
//! posición más (la del colapso la suma) y el valor nuevo de cada cuña. Para
//! compararlos con distancias, la UV se mide en los metros de superficie que
//! cubre (√(área 3D / área UV)) y el color en una décima de la diagonal.
//!
//! Al terminar, los triángulos vecinos de una misma región que siguen en un
//! mismo plano vuelven a ser un polígono.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use glam::{DMat3, DVec3};

use glam::DVec2;

use crate::mesh::{edge_key, Corner, Mesh};
use crate::triangulate::triangulate;

/// Peso de los planos que sujetan bordes y costuras, respecto a los de las caras.
const BOUNDARY_WEIGHT: f64 = 4.0;
/// Penalización por longitud de arista (m² por m²): a igual error, colapsa
/// antes las aristas cortas, que deja triángulos más regulares en lo plano.
const LENGTH_WEIGHT: f64 = 1e-4;
/// Metros que vale una diferencia de color de 1, por metro de diagonal.
const COLOR_SCALE: f64 = 0.1;

/// Cuádrica simétrica: suma de w·(n·p + d)² de varios planos.
#[derive(Clone, Copy, Default)]
struct Quadric {
    /// xx, xy, xz, xd, yy, yz, yd, zz, zd, dd
    a: [f64; 10],
    /// Suma de los pesos (para pasar el error a distancia).
    w: f64,
}

impl Quadric {
    fn plane(n: DVec3, d: f64, w: f64) -> Quadric {
        let (x, y, z) = (n.x, n.y, n.z);
        Quadric {
            a: [x * x, x * y, x * z, x * d, y * y, y * z, y * d, z * z, z * d, d * d].map(|v| v * w),
            w,
        }
    }

    fn add(&mut self, o: &Quadric) {
        for k in 0..10 {
            self.a[k] += o.a[k];
        }
        self.w += o.w;
    }

    fn sum(&self, o: &Quadric) -> Quadric {
        let mut q = *self;
        q.add(o);
        q
    }

    /// Suma los coeficientes de `o` sin sus pesos (cuádricas de atributos).
    fn add_coeffs(&mut self, o: &Quadric) {
        for k in 0..10 {
            self.a[k] += o.a[k];
        }
    }

    /// Distancia cuadrática media a los planos.
    fn distance2(&self, p: DVec3) -> f64 {
        if self.w > 0.0 {
            (self.value(p) / self.w).max(0.0)
        } else {
            0.0
        }
    }

    /// Suma de w·(n·p + d)², sin dividir por los pesos.
    fn value(&self, p: DVec3) -> f64 {
        let a = &self.a;
        let (x, y, z) = (p.x, p.y, p.z);
        a[0] * x * x
            + 2.0 * a[1] * x * y
            + 2.0 * a[2] * x * z
            + 2.0 * a[3] * x
            + a[4] * y * y
            + 2.0 * a[5] * y * z
            + 2.0 * a[6] * y
            + a[7] * z * z
            + 2.0 * a[8] * z
            + a[9]
    }

    /// Punto que minimiza la cuádrica, si el sistema está bien condicionado.
    fn optimum(&self) -> Option<DVec3> {
        let a = &self.a;
        let m = DMat3::from_cols_array(&[a[0], a[1], a[2], a[1], a[4], a[5], a[2], a[5], a[7]]);
        let scale = (a[0] + a[4] + a[7]) / 3.0;
        let det = m.determinant();
        if !(scale > 0.0 && det.abs() > 1e-9 * scale * scale * scale) {
            return None;
        }
        let p = m.inverse() * -DVec3::new(a[3], a[6], a[8]);
        p.is_finite().then_some(p)
    }

    /// Fracción `s` en [0, 1] que minimiza la cuádrica en `p + s·e`.
    fn line_optimum(&self, p: DVec3, e: DVec3) -> Option<f64> {
        let a = &self.a;
        let ap = |v: DVec3| {
            DVec3::new(
                a[0] * v.x + a[1] * v.y + a[2] * v.z,
                a[1] * v.x + a[4] * v.y + a[5] * v.z,
                a[2] * v.x + a[5] * v.y + a[7] * v.z,
            )
        };
        let curvature = e.dot(ap(e));
        // Sin curvatura a lo largo de la arista (o NaN) no hay mínimo.
        if curvature.partial_cmp(&(1e-12 * self.w * e.length_squared())) != Some(Ordering::Greater) {
            return None;
        }
        let slope = e.dot(ap(p) + DVec3::new(a[3], a[6], a[8]));
        Some((-slope / curvature).clamp(0.0, 1.0))
    }
}

/// Atributos de una cuña: u, v, r, g, b, a y las máscaras.
const ATTRS: usize = 6 + crate::attrs::MAX_MASKS;
/// Valores de los atributos de una cuña, escalados a metros (None = no lo tiene).
type Attrs = [Option<f64>; ATTRS];

fn corner_attrs(c: &Corner, scale: &[f64; ATTRS]) -> Attrs {
    let mut out = [None; ATTRS];
    if let Some(uv) = c.uv {
        out[0] = Some(uv.x * scale[0]);
        out[1] = Some(uv.y * scale[1]);
    }
    if let Some(col) = c.color {
        for k in 0..4 {
            out[2 + k] = Some(col[k] as f64 * scale[2 + k]);
        }
    }
    if let Some(m) = c.mask {
        for (k, x) in m.iter().enumerate() {
            out[6 + k] = Some(*x as f64 * scale[6 + k]);
        }
    }
    for j in 0..ATTRS {
        if scale[j] <= 0.0 {
            out[j] = None;
        }
    }
    out
}

/// Pone en `c` los atributos que da `value` (los que ya tiene; el color sin
/// salirse de 0 a 1).
fn set_attrs(c: &mut Corner, scale: &[f64; ATTRS], value: impl Fn(usize) -> Option<f64>) {
    let get = |j: usize| value(j).filter(|_| scale[j] > 0.0).map(|s| s / scale[j]);
    if let Some(uv) = &mut c.uv {
        *uv = DVec2::new(get(0).unwrap_or(uv.x), get(1).unwrap_or(uv.y));
    }
    if let Some(col) = &mut c.color {
        for k in 0..4 {
            if let Some(x) = get(2 + k) {
                col[k] = x.clamp(0.0, 1.0) as f32;
            }
        }
    }
    if let Some(m) = &mut c.mask {
        for (k, x) in m.iter_mut().enumerate() {
            if let Some(v) = get(6 + k) {
                *x = v.clamp(0.0, 1.0) as f32;
            }
        }
    }
}

/// Cuádrica de atributos de una cuña: por cada atributo j, suma de
/// área·(g·p + d − s)², donde g·p + d es el valor que cada triángulo da al
/// punto p (su gradiente en el plano) y s el valor de la cuña.
#[derive(Clone, Copy, Default)]
struct AttrQuadric {
    /// Σ área·(g·p + d)² de todos los atributos (sin pesos).
    q: Quadric,
    /// Por atributo: Σ área·g, Σ área·d y Σ área.
    g: [DVec3; ATTRS],
    d: [f64; ATTRS],
    area: [f64; ATTRS],
}

impl AttrQuadric {
    fn triangle(p: [DVec3; 3], s: [Attrs; 3]) -> AttrQuadric {
        let mut out = AttrQuadric::default();
        let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
        let area = e1.cross(e2).length() * 0.5;
        let (a11, a12, a22) = (e1.dot(e1), e1.dot(e2), e2.dot(e2));
        let det = a11 * a22 - a12 * a12;
        if !(area > 0.0 && det > 1e-12 * a11 * a22) {
            return out;
        }
        for j in 0..ATTRS {
            let (Some(s0), Some(s1), Some(s2)) = (s[0][j], s[1][j], s[2][j]) else { continue };
            // g en el plano del triángulo con g·e1 = s1 − s0 y g·e2 = s2 − s0.
            let (b1, b2) = (s1 - s0, s2 - s0);
            let g = e1 * ((a22 * b1 - a12 * b2) / det) + e2 * ((a11 * b2 - a12 * b1) / det);
            let d = s0 - g.dot(p[0]);
            out.q.add_coeffs(&Quadric::plane(g, d, area));
            out.g[j] = g * area;
            out.d[j] = d * area;
            out.area[j] = area;
        }
        out
    }

    fn add(&mut self, o: &AttrQuadric) {
        self.q.add_coeffs(&o.q);
        for j in 0..ATTRS {
            self.g[j] += o.g[j];
            self.d[j] += o.d[j];
            self.area[j] += o.area[j];
        }
    }

    /// Valor óptimo del atributo `j` en `p`.
    fn optimum(&self, p: DVec3, j: usize) -> Option<f64> {
        (self.area[j] > 0.0).then(|| (self.g[j].dot(p) + self.d[j]) / self.area[j])
    }

    /// Cuádrica de posición con cada atributo en su valor óptimo.
    fn reduced(&self) -> Quadric {
        let mut q = self.q;
        for j in 0..ATTRS {
            if self.area[j] > 0.0 {
                let r = Quadric::plane(self.g[j], self.d[j], 1.0 / self.area[j]);
                for k in 0..10 {
                    q.a[k] -= r.a[k];
                }
            }
        }
        q
    }

    /// Error en `p` con los atributos `s` (los que faltan, en su óptimo).
    fn value(&self, p: DVec3, s: &Attrs) -> f64 {
        let mut v = self.q.value(p);
        for j in 0..ATTRS {
            if let Some(o) = self.optimum(p, j) {
                let sj = s[j].unwrap_or(o);
                v += self.area[j] * (sj * sj - 2.0 * sj * o);
            }
        }
        v.max(0.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// Interior de una región: se puede llevar a cualquier vecino.
    Free,
    /// En un borde o una costura: solo a lo largo de ella (sus dos vecinos en ella).
    Chain([u32; 2]),
    /// Donde se cruzan o acaban costuras: colapsa sin mover el destino, si
    /// cada cuña tiene pareja (la costura se desliza hasta él).
    Junction,
    /// En una arista no-manifold, fuera de la selección o ya quitado.
    Locked,
}

/// Un colapso candidato u → v.
struct Candidate {
    cost: f64,
    /// Error con los atributos y solo de la forma.
    error2: f64,
    shape2: f64,
    u: u32,
    v: u32,
    /// Dónde queda `v` y su fracción del camino hacia `u` (para las cuñas).
    p: DVec3,
    t: f64,
    /// Las cuñas de `v` cambian (interpoladas y, con atributos, al óptimo).
    movable: bool,
    stamp: (u32, u32),
}

impl PartialEq for Candidate {
    fn eq(&self, o: &Self) -> bool {
        self.cost == o.cost
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Candidate {
    /// Al revés: el montículo saca primero el de menor coste.
    fn cmp(&self, o: &Self) -> Ordering {
        o.cost.total_cmp(&self.cost).then_with(|| (o.u, o.v).cmp(&(self.u, self.v)))
    }
}

/// Resultado de una simplificación.
#[derive(Clone, Debug)]
pub struct Simplified {
    pub mesh: Mesh,
    /// Triángulos al final.
    pub triangles: usize,
    /// Estimación (cuádricas) de la mayor distancia a la superficie original, en metros.
    pub error: f64,
}

struct State {
    pos: Vec<DVec3>,
    tris: Vec<[u32; 3]>,
    /// Cuña de cada esquina.
    tw: Vec<[u32; 3]>,
    alive: Vec<bool>,
    /// Triángulos de cada vértice (puede llevar muertos: se filtran al usarlos).
    vt: Vec<Vec<u32>>,
    quadric: Vec<Quadric>,
    kind: Vec<Kind>,
    /// Vértices que no se mueven nunca (no-manifold o fuera de la selección).
    pinned: Vec<bool>,
    version: Vec<u32>,
    /// Atributos de cada cuña y sus cuádricas (vacías sin `attributes`).
    wedges: Vec<Corner>,
    attr: Vec<AttrQuadric>,
    scale: [f64; ATTRS],
}

impl State {
    fn tris_of(&self, v: u32) -> impl Iterator<Item = u32> + '_ {
        self.vt[v as usize].iter().copied().filter(|&t| self.alive[t as usize])
    }

    fn neighbors(&self, v: u32) -> Vec<u32> {
        let mut out: Vec<u32> =
            self.tris_of(v).flat_map(|t| self.tris[t as usize]).filter(|&x| x != v).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn candidate(&self, u: u32, v: u32) -> Option<Candidate> {
        match self.kind[u as usize] {
            Kind::Locked => return None,
            Kind::Chain(c) if !c.contains(&v) => return None,
            _ => {}
        }
        let shape = self.quadric[u as usize].sum(&self.quadric[v as usize]);
        let (pu, pv) = (self.pos[u as usize], self.pos[v as usize]);
        let e = pu - pv;
        let movable = self.kind[u as usize] != Kind::Junction && self.wedge_pairs(u, v).is_some();
        // Con atributos, los de las cuñas de v (con los de u que van a cada una):
        // si v se mueve, en su óptimo (una cuádrica de posición más); si no,
        // con los valores que ya tiene v.
        let groups = if self.attr.is_empty() { Vec::new() } else { self.attr_groups(u, v) };
        let mut q = shape;
        let mut fixed = 0.0;
        for (ws, aq) in &groups {
            if movable {
                q.add_coeffs(&aq.reduced());
            } else {
                fixed += aq.value(pv, &corner_attrs(&self.wedges[ws[0] as usize], &self.scale));
            }
        }
        let error = |p: DVec3| if q.w > 0.0 { ((q.value(p) + fixed) / q.w).max(0.0) } else { 0.0 };
        let (mut p, mut t, mut error2) = (pv, 0.0, error(pv));
        let free = |x: u32| self.kind[x as usize] == Kind::Free;
        let chain = |x: u32| matches!(self.kind[x as usize], Kind::Chain(_));
        if e.length_squared() > 0.0 && movable {
            let mut options = Vec::new();
            // Dentro de una región, a cualquier sitio cerca de la arista; en una
            // costura o un borde, solo a lo largo de la arista (sigue en ella).
            if free(u) && free(v) {
                if let Some(o) = q.optimum() {
                    let s = ((o - pv).dot(e) / e.length_squared()).clamp(0.0, 1.0);
                    if (o - (pv + e * s)).length_squared() <= e.length_squared() {
                        options.push((o, s));
                    }
                }
            }
            // En una cadena, dónde queda lo decide solo la forma (los atributos
            // moverían las esquinas de los bordes).
            let line = if free(u) && free(v) {
                Some(&q)
            } else {
                (chain(u) && chain(v)).then_some(&shape)
            };
            if let Some(s) = line.and_then(|q| q.line_optimum(pv, e)) {
                options.push((pv + e * s, s));
            }
            for (o, s) in options {
                let err = error(o);
                if err < error2 {
                    (p, t, error2) = (o, s, err);
                }
            }
        }
        let len2 = e.length_squared();
        let shape2 = shape.distance2(p);
        Some(Candidate {
            cost: error2 + LENGTH_WEIGHT * len2,
            error2,
            shape2,
            u,
            v,
            p,
            t,
            movable,
            stamp: (self.version[u as usize], self.version[v as usize]),
        })
    }

    /// Qué cuña de `u` va a cada cuña de `v` (por los triángulos de la arista),
    /// si todas las cuñas de `v` tienen pareja y solo una: entonces `v` se
    /// puede mover interpolando cada una con la suya.
    fn wedge_pairs(&self, u: u32, v: u32) -> Option<Vec<(u32, u32)>> {
        let at = |t: usize, x: u32| self.tris[t].iter().position(|&y| y == x).map(|i| self.tw[t][i]);
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for t in self.tris_of(u) {
            let t = t as usize;
            if let Some(wv) = at(t, v) {
                let wu = at(t, u)?;
                match pairs.iter().find(|(a, b)| *a == wu || *b == wv) {
                    Some(&pair) if pair != (wu, wv) => return None,
                    Some(_) => {}
                    None => pairs.push((wu, wv)),
                }
            }
        }
        let covered =
            self.tris_of(v).all(|t| at(t as usize, v).is_some_and(|w| pairs.iter().any(|p| p.1 == w)));
        (!pairs.is_empty() && covered).then_some(pairs)
    }

    /// Pares (cuña de u, cuña de v) de los triángulos de la arista.
    fn edge_wedges(&self, u: u32, v: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for t in self.tris_of(u) {
            let t = t as usize;
            let iv = self.tris[t].iter().position(|&x| x == v);
            let iu = self.tris[t].iter().position(|&x| x == u);
            if let (Some(iu), Some(iv)) = (iu, iv) {
                let pair = (self.tw[t][iu], self.tw[t][iv]);
                if !out.contains(&pair) {
                    out.push(pair);
                }
            }
        }
        out
    }

    /// Las cuñas de v tras colapsar u → v, cada una con la cuádrica de
    /// atributos suya y de las de u que van a ella. Las que tienen los mismos
    /// atributos y la misma pareja (a ambos lados de una costura de material,
    /// p. ej.) van juntas, para que sigan iguales.
    fn attr_groups(&self, u: u32, v: u32) -> Vec<(Vec<u32>, AttrQuadric)> {
        let map = self.edge_wedges(u, v);
        let mut wv: Vec<u32> = self
            .tris_of(v)
            .filter_map(|t| {
                let t = t as usize;
                self.tris[t].iter().position(|&x| x == v).map(|i| self.tw[t][i])
            })
            .collect();
        wv.sort_unstable();
        wv.dedup();
        let mut groups: Vec<(Vec<u32>, AttrQuadric, Corner, Option<Corner>)> = Vec::new();
        for w in wv {
            let mut q = self.attr[w as usize];
            let mut partner = None;
            for &(a, b) in &map {
                if b == w {
                    q.add(&self.attr[a as usize]);
                    partner = Some(self.wedges[a as usize]);
                }
            }
            let value = self.wedges[w as usize];
            match groups.iter_mut().find(|g| g.2 == value && g.3 == partner) {
                Some(g) => {
                    g.0.push(w);
                    g.1.add(&q);
                }
                None => groups.push((vec![w], q, value, partner)),
            }
        }
        groups.into_iter().map(|(ws, q, _, _)| (ws, q)).collect()
    }

    /// ¿El triángulo `t` sigue bien (sin volteo ni aplastamiento) si su esquina `i` va a `p`?
    fn keeps_shape(&self, t: usize, i: usize, p: DVec3) -> bool {
        let a = self.tris[t].map(|x| self.pos[x as usize]);
        let mut b = a;
        b[i] = p;
        let n0 = (a[1] - a[0]).cross(a[2] - a[0]);
        let n1 = (b[1] - b[0]).cross(b[2] - b[0]);
        n0.length_squared() == 0.0
            || (n1.length_squared() > n0.length_squared() * 1e-12
                && n0.normalize().dot(n1.normalize()) >= 0.05)
    }

    fn push_around(&self, v: u32, heap: &mut BinaryHeap<Candidate>) {
        for x in self.neighbors(v) {
            heap.extend(self.candidate(v, x));
            heap.extend(self.candidate(x, v));
        }
    }

    /// Hace el colapso u → v si no estropea la malla; devuelve los triángulos quitados.
    fn collapse(&mut self, c: &Candidate) -> Option<usize> {
        let (u, v, pv) = (c.u, c.v, c.p);
        let tu: Vec<u32> = self.tris_of(u).collect();
        let (shared, moved): (Vec<u32>, Vec<u32>) =
            tu.iter().partition(|&&t| self.tris[t as usize].contains(&v));
        if shared.is_empty() {
            return None;
        }
        // Enlace: los vecinos comunes son justo los opuestos de la arista (si
        // no, el colapso pegaría dos partes de la superficie).
        let nu = self.neighbors(u);
        let nv = self.neighbors(v);
        let mut opposite: Vec<u32> =
            shared.iter().flat_map(|&t| self.tris[t as usize]).filter(|&x| x != u && x != v).collect();
        opposite.sort_unstable();
        opposite.dedup();
        let common: Vec<u32> = nu.iter().copied().filter(|x| nv.binary_search(x).is_ok()).collect();
        if common != opposite {
            return None;
        }
        // Cada cuña de u pasa a la cuña de v del mismo lado de la arista.
        let mut map: Vec<(u32, u32)> = Vec::new();
        for &t in &shared {
            let t = t as usize;
            let iu = self.tris[t].iter().position(|&x| x == u)?;
            let iv = self.tris[t].iter().position(|&x| x == v)?;
            let (wu, wv) = (self.tw[t][iu], self.tw[t][iv]);
            match map.iter().find(|(a, _)| *a == wu) {
                Some(&(_, b)) if b != wv => return None,
                Some(_) => {}
                None => map.push((wu, wv)),
            }
        }
        let mut new_wedges = Vec::with_capacity(moved.len());
        for &t in &moved {
            let t = t as usize;
            let iu = self.tris[t].iter().position(|&x| x == u)?;
            let wv = map.iter().find(|(a, _)| *a == self.tw[t][iu])?.1;
            // Ni volteos ni triángulos que se aplastan.
            if !self.keeps_shape(t, iu, pv) {
                return None;
            }
            // Que no repita un triángulo que ya tiene v (cerraría la malla en dos caras).
            let others = self.tris[t].map(|x| if x == u { v } else { x });
            let mut key = others;
            key.sort_unstable();
            if self.tris_of(v).any(|s| {
                let mut k = self.tris[s as usize];
                k.sort_unstable();
                k == key
            }) {
                return None;
            }
            new_wedges.push((t, iu, wv));
        }
        // Si `v` se mueve, sus otros triángulos tampoco pueden voltearse.
        let moves = pv != self.pos[v as usize];
        let pairs = if c.movable { Some(self.wedge_pairs(u, v)?) } else { None };
        if moves {
            pairs.as_ref()?;
            for t in self.tris_of(v).filter(|t| !shared.contains(t)) {
                let t = t as usize;
                let iv = self.tris[t].iter().position(|&x| x == v)?;
                if !self.keeps_shape(t, iv, pv) {
                    return None;
                }
            }
        }
        // Las cuñas de v se interpolan con sus parejas de u y, con atributos,
        // van a su valor óptimo (aunque v no se mueva).
        if let Some(pairs) = pairs {
            let groups = if self.attr.is_empty() { Vec::new() } else { self.attr_groups(u, v) };
            for (wu, wv) in pairs {
                self.wedges[wv as usize] = self.wedges[wv as usize].lerp(self.wedges[wu as usize], c.t);
            }
            for (ws, aq) in groups {
                for w in ws {
                    set_attrs(&mut self.wedges[w as usize], &self.scale, |j| aq.optimum(pv, j));
                }
            }
        }
        if !self.attr.is_empty() {
            for &(wu, wv) in &map {
                let a = self.attr[wu as usize];
                self.attr[wv as usize].add(&a);
            }
        }
        self.pos[v as usize] = pv;

        for &t in &shared {
            self.alive[t as usize] = false;
        }
        for (t, iu, wv) in new_wedges {
            self.tris[t][iu] = v;
            self.tw[t][iu] = wv;
            self.vt[v as usize].push(t as u32);
        }
        self.vt[u as usize].clear();
        self.vt[v as usize].retain(|&t| self.alive[t as usize]);
        let qu = self.quadric[u as usize];
        self.quadric[v as usize].add(&qu);
        self.version[u as usize] += 1;
        self.version[v as usize] += 1;

        self.kind[u as usize] = Kind::Locked;
        Some(shared.len())
    }

    /// ¿La arista a-b es un borde o una costura? None si es no-manifold.
    fn constrained(&self, a: u32, b: u32) -> Option<bool> {
        let ts: Vec<usize> = self.tris_of(a).map(|t| t as usize).filter(|&t| self.tris[t].contains(&b)).collect();
        let at = |t: usize, x: u32| self.tw[t][self.tris[t].iter().position(|&y| y == x).unwrap_or(0)];
        match ts[..] {
            [_] => Some(true),
            [t0, t1] => {
                // Dos caras con la arista en el mismo sentido (orientación
                // incoherente) también se tratan como costura.
                let dir = |t: usize| (0..3).any(|i| self.tris[t][i] == a && self.tris[t][(i + 1) % 3] == b);
                Some(dir(t0) == dir(t1) || at(t0, a) != at(t1, a) || at(t0, b) != at(t1, b))
            }
            _ => None,
        }
    }

    /// Qué puede hacer el vértice `x` según las costuras y bordes que lo tocan.
    fn classify(&self, x: u32) -> Kind {
        if self.pinned[x as usize] {
            return Kind::Locked;
        }
        let mut links = Vec::new();
        for y in self.neighbors(x) {
            match self.constrained(x, y) {
                None => return Kind::Locked,
                Some(true) => links.push(y),
                Some(false) => {}
            }
        }
        match links[..] {
            [] => Kind::Free,
            [a, b] => Kind::Chain([a, b]),
            _ => Kind::Junction,
        }
    }

    /// Tras un colapso hacia `v`, las costuras de `v` y sus vecinos han
    /// cambiado (se acortan o se deslizan): se reclasifican y los que cambian
    /// vuelven a ofrecer sus colapsos.
    fn reclassify(&mut self, v: u32, heap: &mut BinaryHeap<Candidate>) {
        for x in std::iter::once(v).chain(self.neighbors(v)) {
            let kind = self.classify(x);
            if kind != self.kind[x as usize] {
                self.kind[x as usize] = kind;
                self.version[x as usize] += 1;
                self.push_around(x, heap);
            }
        }
    }
}

/// Región de una cara: material, etiquetas y sombreado (ángulo en bits y grupo).
type RegionKey = (Option<u16>, Vec<u16>, (Option<u32>, u32));

/// Clave de una cuña: vértice, región (material y etiquetas) y atributos.
type WedgeKey = (u32, u32, Option<[i64; 2]>, Option<[i32; 4]>, Option<[i32; crate::attrs::MAX_MASKS]>);

/// Simplifica hasta `target` triángulos o hasta que el siguiente colapso se
/// aparte más de `max_error` metros (contando la UV y el color). `mask`: caras
/// que se pueden cambiar (los vértices de las demás no se mueven).
pub fn simplify(mesh: &Mesh, mask: Option<&[bool]>, target: usize, max_error: f64) -> Simplified {
    simplify_weighted(mesh, mask, target, max_error, 1.0)
}

/// Como `simplify`, con el peso de la UV y el color frente a la forma (0 =
/// solo la forma).
pub fn simplify_weighted(
    mesh: &Mesh,
    mask: Option<&[bool]>,
    target: usize,
    max_error: f64,
    attributes: f64,
) -> Simplified {
    if mesh.has_holes() {
        let mut split = mesh.clone();
        let origin = split.split_holes();
        let mask = mask.map(|m| origin.iter().map(|&o| m[o]).collect::<Vec<bool>>());
        return simplify_weighted(&split, mask.as_deref(), target, max_error, attributes);
    }
    let mut regions: HashMap<RegionKey, u32> = HashMap::new();
    let mut wedge_of: HashMap<WedgeKey, u32> = HashMap::new();
    let mut wedges: Vec<Corner> = Vec::new();
    let mut tris = Vec::new();
    let mut tw = Vec::new();
    let mut tface: Vec<u32> = Vec::new();
    let nv = mesh.positions.len();
    let mut locked = vec![false; nv];
    for (fi, f) in mesh.faces.iter().enumerate() {
        if f.verts.len() < 3 {
            continue;
        }
        if mask.is_some_and(|m| !m[fi]) {
            for &v in &f.verts {
                locked[v as usize] = true;
            }
        }
        let next = regions.len() as u32;
        let shading = (f.shading.angle.map(f32::to_bits), f.shading.group);
        let region = *regions.entry((f.material, f.tags.clone(), shading)).or_insert(next);
        let w: Vec<u32> = f
            .verts
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let c = f.corner(i);
                let key = (
                    v,
                    region,
                    c.uv.map(|uv| [(uv.x * 1e6).round() as i64, (uv.y * 1e6).round() as i64]),
                    c.color.map(|c| c.map(|x| (x * 1e5).round() as i32)),
                    c.mask.map(|m| m.map(|x| (x * 1e5).round() as i32)),
                );
                *wedge_of.entry(key).or_insert_with(|| {
                    wedges.push(c);
                    (wedges.len() - 1) as u32
                })
            })
            .collect();
        for t in triangulate(&mesh.face_points(fi), mesh.face_normal(fi)) {
            let verts = t.map(|i| f.verts[i]);
            if verts[0] == verts[1] || verts[1] == verts[2] || verts[0] == verts[2] {
                continue;
            }
            tris.push(verts);
            tw.push(t.map(|i| w[i]));
            tface.push(fi as u32);
        }
    }

    let scale = attribute_scale(mesh, &tris, &tw, &wedges, attributes);
    let attr = if scale.iter().any(|&x| x > 0.0) {
        let mut attr = vec![AttrQuadric::default(); wedges.len()];
        for (tri, w) in tris.iter().zip(&tw) {
            let q = AttrQuadric::triangle(
                tri.map(|v| mesh.positions[v as usize]),
                w.map(|w| corner_attrs(&wedges[w as usize], &scale)),
            );
            for &w in w {
                attr[w as usize].add(&q);
            }
        }
        attr
    } else {
        Vec::new()
    };
    let mut st = State {
        pos: mesh.positions.clone(),
        alive: vec![true; tris.len()],
        vt: vec![Vec::new(); nv],
        quadric: vec![Quadric::default(); nv],
        kind: vec![Kind::Free; nv],
        pinned: locked,
        version: vec![0; nv],
        tris,
        tw,
        wedges,
        attr,
        scale,
    };
    for (t, tri) in st.tris.iter().enumerate() {
        for &v in tri {
            st.vt[v as usize].push(t as u32);
        }
    }

    // Planos de las caras (ponderados por área) y de los bordes y costuras.
    let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    for (t, tri) in st.tris.iter().enumerate() {
        let p = tri.map(|v| st.pos[v as usize]);
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        let area = n.length() * 0.5;
        if area > 0.0 {
            let n = n.normalize();
            let q = Quadric::plane(n, -n.dot(p[0]), area);
            for &v in tri {
                st.quadric[v as usize].add(&q);
            }
        }
        for i in 0..3 {
            edges.entry(edge_key(tri[i], tri[(i + 1) % 3])).or_default().push(t as u32);
        }
    }
    for (&(a, b), ts) in &edges {
        let Some(constrained) = st.constrained(a, b) else {
            st.pinned[a as usize] = true;
            st.pinned[b as usize] = true;
            continue;
        };
        if constrained {
            let (pa, pb) = (st.pos[a as usize], st.pos[b as usize]);
            let e = pb - pa;
            for &t in ts {
                let p = st.tris[t as usize].map(|v| st.pos[v as usize]);
                let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                let m = e.cross(n).normalize_or_zero();
                if m != DVec3::ZERO {
                    let q = Quadric::plane(m, -m.dot(pa), e.length_squared() * BOUNDARY_WEIGHT);
                    st.quadric[a as usize].add(&q);
                    st.quadric[b as usize].add(&q);
                }
            }
        }
    }
    for v in 0..nv {
        st.kind[v] = st.classify(v as u32);
    }

    let mut heap = BinaryHeap::new();
    for &(a, b) in edges.keys() {
        heap.extend(st.candidate(a, b));
        heap.extend(st.candidate(b, a));
    }
    let mut count = st.tris.len();
    let max_error2 = max_error * max_error;
    let mut worst2 = 0.0f64;
    while count > target {
        let Some(c) = heap.pop() else { break };
        if c.stamp != (st.version[c.u as usize], st.version[c.v as usize]) || c.error2 > max_error2 {
            continue;
        }
        // Entre dos vértices libres no cambia ninguna costura.
        let free = st.kind[c.u as usize] == Kind::Free && st.kind[c.v as usize] == Kind::Free;
        if let Some(removed) = st.collapse(&c) {
            count -= removed;
            worst2 = worst2.max(c.shape2);
            st.push_around(c.v, &mut heap);
            if !free {
                st.reclassify(c.v, &mut heap);
            }
        }
    }

    let mesh = rebuild(mesh, &st, &tface);
    Simplified { triangles: count, error: worst2.sqrt(), mesh }
}

/// Metros que vale una unidad de cada atributo (0 = no cuenta): la UV, los
/// de superficie que cubre; el color, una décima de la diagonal.
fn attribute_scale(
    mesh: &Mesh,
    tris: &[[u32; 3]],
    tw: &[[u32; 3]],
    wedges: &[Corner],
    weight: f64,
) -> [f64; ATTRS] {
    let mut scale = [0.0; ATTRS];
    if weight.is_nan() || weight <= 0.0 {
        return scale;
    }
    let (mut area3, mut area_uv, mut color, mut mask) = (0.0, 0.0, false, false);
    for (tri, w) in tris.iter().zip(tw) {
        let c = w.map(|w| wedges[w as usize]);
        color |= c.iter().any(|c| c.color.is_some());
        mask |= c.iter().any(|c| c.mask.is_some());
        if let [Some(a), Some(b), Some(d)] = c.map(|c| c.uv) {
            let p = tri.map(|v| mesh.positions[v as usize]);
            area3 += (p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5;
            area_uv += (b - a).perp_dot(d - a).abs() * 0.5;
        }
    }
    if area_uv > 1e-20 && area3 > 0.0 {
        scale[0] = (area3 / area_uv).sqrt() * weight;
        scale[1] = scale[0];
    }
    if color || mask {
        let (lo, hi) = mesh.positions.iter().fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(*p), hi.max(*p))
        });
        let diagonal = (hi - lo).length();
        if diagonal > 0.0 {
            // Las máscaras cuentan como el color.
            let from = if color { 2 } else { 6 };
            let to = if mask { ATTRS } else { 6 };
            for s in &mut scale[from..to] {
                *s = COLOR_SCALE * diagonal * weight;
            }
        }
    }
    scale
}

/// La malla de salida: los triángulos vecinos de una misma región (material
/// y etiquetas) que siguen en un mismo plano y forman un disco sin vértices
/// dentro vuelven a ser un polígono.
fn rebuild(src: &Mesh, st: &State, tface: &[u32]) -> Mesh {
    let wedges = &st.wedges;
    let mut out = Mesh {
        positions: st.pos.clone(),
        faces: Vec::new(),
        tag_names: src.tag_names.clone(),
        material_names: src.material_names.clone(),
        mask_names: src.mask_names.clone(),
        copies: Vec::new(),
    };
    let alive: Vec<usize> = (0..st.tris.len()).filter(|&t| st.alive[t]).collect();
    let mut by_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for &t in &alive {
        let v = st.tris[t];
        for i in 0..3 {
            by_edge.entry(edge_key(v[i], v[(i + 1) % 3])).or_default().push(t);
        }
    }
    let normal = |t: usize| {
        let p = st.tris[t].map(|v| st.pos[v as usize]);
        (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()
    };
    let region = |t: usize| {
        let f = &src.faces[tface[t] as usize];
        (f.material, &f.tags, f.shading)
    };
    let mut done = vec![false; st.tris.len()];
    for &seed in &alive {
        if done[seed] {
            continue;
        }
        done[seed] = true;
        let (n0, p0) = (normal(seed), st.pos[st.tris[seed][0] as usize]);
        let mut cluster = vec![seed];
        let mut k = 0;
        while k < cluster.len() && n0 != DVec3::ZERO {
            let t = cluster[k];
            k += 1;
            let v = st.tris[t];
            for i in 0..3 {
                for &o in &by_edge[&edge_key(v[i], v[(i + 1) % 3])] {
                    let flat = || {
                        normal(o).dot(n0) > 1.0 - 1e-9
                            && st.tris[o].iter().all(|&x| (st.pos[x as usize] - p0).dot(n0).abs() < 1e-9)
                    };
                    if !done[o] && region(o) == region(seed) && flat() {
                        done[o] = true;
                        cluster.push(o);
                    }
                }
            }
        }
        let source = &src.faces[tface[seed] as usize];
        match merged(st, wedges, &cluster) {
            Some((verts, corners)) => out.faces.push(source.derived(verts, &corners)),
            None => {
                for &t in &cluster {
                    let corners: Vec<Corner> = st.tw[t].iter().map(|&w| wedges[w as usize]).collect();
                    out.faces.push(src.faces[tface[t] as usize].derived(st.tris[t].to_vec(), &corners));
                }
            }
        }
    }
    out.remove_unused_vertices();
    out
}

fn merged(st: &State, wedges: &[Corner], cluster: &[usize]) -> Option<(Vec<u32>, Vec<Corner>)> {
    if cluster.len() < 2 {
        return None;
    }
    let normal = |t: usize| {
        let p = st.tris[t].map(|v| st.pos[v as usize]);
        (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()
    };
    let n0 = normal(cluster[0]);
    if n0 == DVec3::ZERO || cluster.iter().any(|&t| normal(t).dot(n0) < 1.0 - 1e-9) {
        return None;
    }
    let mut corner_of: HashMap<u32, u32> = HashMap::new();
    for &t in cluster {
        for i in 0..3 {
            let (v, w) = (st.tris[t][i], st.tw[t][i]);
            if *corner_of.entry(v).or_insert(w) != w {
                return None;
            }
        }
    }
    let lp = crate::boolean::boundary_loop(cluster, &|t: usize| st.tris[t])?;
    if lp.len() != corner_of.len() {
        return None;
    }
    let corners = lp.iter().map(|v| wedges[corner_of[v] as usize]).collect();
    Some((lp, corners))
}

/// Triángulos que quedarían de `selected` con `ratio` o `triangles`.
pub fn target_for(total: usize, selected: usize, ratio: Option<f64>, triangles: Option<u32>) -> usize {
    let keep = match (triangles, ratio) {
        (Some(n), _) => (n as usize).min(selected),
        (None, Some(r)) => ((selected as f64) * r).round() as usize,
        (None, None) => 0,
    };
    total - selected + keep
}

/// La op `simplify`.
pub fn simplify_op(
    mesh: &mut Mesh,
    mask: &[bool],
    ratio: Option<f64>,
    triangles: Option<u32>,
    error: Option<f64>,
    attributes: f64,
) -> Result<(), String> {
    if ratio.is_none() && triangles.is_none() && error.is_none() {
        return Err("indica ratio, triangles o error".into());
    }
    if let Some(r) = ratio {
        if !(r > 0.0 && r <= 1.0) {
            return Err("ratio va de 0 a 1 (fracción de triángulos que quedan)".into());
        }
    }
    if let Some(e) = error {
        if !(e > 0.0 && e.is_finite()) {
            return Err("error debe ser mayor que 0 (metros)".into());
        }
    }
    if !(attributes >= 0.0 && attributes.is_finite()) {
        return Err("attributes no puede ser negativo (0 = solo la forma)".into());
    }
    let per_face: Vec<usize> = mesh.faces.iter().map(|f| f.verts.len().saturating_sub(2)).collect();
    let total: usize = per_face.iter().sum();
    let selected: usize = per_face.iter().zip(mask).filter(|(_, m)| **m).map(|(n, _)| n).sum();
    if selected == 0 {
        return Err("la selección no tiene caras".into());
    }
    let target = target_for(total, selected, ratio, triangles);
    let all = mask.iter().all(|m| *m);
    let out = simplify_weighted(mesh, (!all).then_some(mask), target, error.unwrap_or(f64::INFINITY), attributes);
    *mesh = out.mesh;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    fn sphere(segments: u32, rings: u32) -> Mesh {
        let doc = modeleasy_core::Document::from_json(&format!(
            r#"{{"name": "x", "objects": [{{"name": "s", "ops": [
                {{"op": "sphere", "radius": 1, "segments": {segments}, "rings": {rings}}}]}}]}}"#
        ))
        .unwrap();
        crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone()
    }

    fn volume(m: &Mesh) -> f64 {
        analyze(m).volume.unwrap()
    }

    #[test]
    fn halves_a_sphere_and_keeps_it_closed() {
        let m = sphere(48, 24);
        let before = m.triangle_count();
        let s = simplify(&m, None, before / 4, f64::INFINITY);
        assert!(s.triangles <= before / 4 + 2, "{} de {before}", s.triangles);
        assert_eq!(s.mesh.triangle_count(), s.triangles);
        let r = analyze(&s.mesh);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        let (v0, v1) = (volume(&m), volume(&s.mesh));
        // Con la posición óptima de la cuádrica (sin ella, ~2 % y 1,2 cm).
        assert!((v1 - v0).abs() / v0 < 0.01, "{v0} → {v1}");
        assert!(s.error > 0.0 && s.error < 0.008, "{}", s.error);
    }

    #[test]
    fn flat_faces_collapse_to_polygons() {
        // Un cubo muy subdividido vuelve a seis caras planas (sin vértices dentro).
        let doc = modeleasy_core::Document::from_json(
            r#"{"name": "x", "objects": [{"name": "c", "ops": [
                {"op": "cube", "segments": [6, 6, 6]}, {"op": "uv"}]}]}"#,
        )
        .unwrap();
        let m = crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone();
        let s = simplify(&m, None, 0, 1e-6);
        assert_eq!(s.mesh.faces.len(), 6, "{} caras", s.mesh.faces.len());
        assert!(s.mesh.faces.iter().all(|f| f.uvs().is_some()));
        assert!((volume(&s.mesh) - 1.0).abs() < 1e-9);
        assert!(s.error < 1e-6);
        assert!(analyze(&s.mesh).issues().is_empty());
        // Las etiquetas siguen en su sitio.
        let top = s.mesh.find_tag("top").unwrap();
        let tops: Vec<usize> = (0..6).filter(|&f| s.mesh.faces[f].has_tag(top)).collect();
        assert_eq!(tops.len(), 1);
        assert!(s.mesh.face_normal(tops[0]).y > 0.999);
    }

    #[test]
    fn seams_and_borders_keep_their_shape() {
        // Un plano subdividido con dos materiales: el borde exterior y la línea
        // entre materiales siguen rectos.
        let doc = modeleasy_core::Document::from_json(
            r##"{"name": "x", "materials": [{"name": "a", "color": "#ff0000"}, {"name": "b", "color": "#0000ff"}], "objects": [{"name": "p", "ops": [
                {"op": "plane", "size": [2, 2], "segments": [8, 8]},
                {"op": "material", "name": "a"},
                {"op": "material", "name": "b", "select": {"min": [0, null, null]}},
                {"op": "uv", "mode": "plane", "fit": true}]}]}"##,
        )
        .unwrap();
        let m = crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone();
        let s = simplify(&m, None, 0, 1e-6);
        // Dos rectángulos (uno por material), con las esquinas de la línea.
        assert!(s.mesh.faces.len() <= 4, "{} caras", s.mesh.faces.len());
        for p in &s.mesh.positions {
            assert!(p.x.abs() < 1e-9 || (p.x.abs() - 1.0).abs() < 1e-9, "{p}");
            assert!((p.z.abs() - 1.0).abs() < 1e-9, "{p}");
        }
        // La UV se conserva exacta en cada esquina: u = (x + 1) / 2.
        for f in &s.mesh.faces {
            for (i, &v) in f.verts.iter().enumerate() {
                let p = s.mesh.positions[v as usize];
                assert!((f.uv[i].x - (p.x + 1.0) / 2.0).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn selection_limits_the_change() {
        let mut m = sphere(32, 16);
        let before = m.clone();
        let mask: Vec<bool> = (0..m.faces.len()).map(|f| m.face_center(f).y > 0.0).collect();
        let below_before = (0..before.faces.len()).filter(|&f| before.face_center(f).y < 0.0).count();
        simplify_op(&mut m, &mask, Some(0.2), None, None, 1.0).unwrap();
        let below_after = (0..m.faces.len()).filter(|&f| m.face_center(f).y < -1e-3).count();
        assert_eq!(below_after, below_before);
        assert!(m.triangle_count() < before.triangle_count() * 2 / 3);
        assert!(analyze(&m).issues().is_empty());
        assert!(simplify_op(&mut m, &mask, Some(1.5), None, None, 1.0).is_err());
        assert!(simplify_op(&mut m, &mask, None, None, None, 1.0).is_err());
    }

    /// Un plano de 2×2 m (y = 0) con color y UV por esquina.
    fn painted_plane(segments: u32, color: impl Fn(DVec3) -> [f32; 4], uv: impl Fn(DVec3) -> DVec2) -> Mesh {
        let doc = modeleasy_core::Document::from_json(&format!(
            r#"{{"name": "x", "objects": [{{"name": "p", "ops": [
                {{"op": "plane", "size": [2, 2], "segments": [{segments}, {segments}]}}]}}]}}"#
        ))
        .unwrap();
        let mut m = crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone();
        for f in &mut m.faces {
            f.color = f.verts.iter().map(|&v| color(m.positions[v as usize])).collect();
            f.uv = f.verts.iter().map(|&v| uv(m.positions[v as usize])).collect();
        }
        m
    }

    /// Error cuadrático medio de un atributo de la malla simplificada (plana)
    /// en los vértices de la original.
    fn attribute_rms(orig: &Mesh, simple: &Mesh, get: impl Fn(&Mesh, usize, usize) -> f64) -> f64 {
        let mut tris = Vec::new();
        for fi in 0..simple.faces.len() {
            for t in triangulate(&simple.face_points(fi), simple.face_normal(fi)) {
                tris.push((fi, t));
            }
        }
        let flat = |p: DVec3| DVec2::new(p.x, p.z);
        let (mut sum, mut n) = (0.0, 0);
        for f in 0..orig.faces.len() {
            for (i, &v) in orig.faces[f].verts.iter().enumerate() {
                let q = flat(orig.positions[v as usize]);
                let value = tris.iter().find_map(|&(fi, t)| {
                    let p = t.map(|k| flat(simple.positions[simple.faces[fi].verts[k] as usize]));
                    let area = (p[1] - p[0]).perp_dot(p[2] - p[0]);
                    let b1 = (q - p[0]).perp_dot(p[2] - p[0]) / area;
                    let b2 = (p[1] - p[0]).perp_dot(q - p[0]) / area;
                    let b0 = 1.0 - b1 - b2;
                    (b0.min(b1).min(b2) > -1e-9)
                        .then(|| b0 * get(simple, fi, t[0]) + b1 * get(simple, fi, t[1]) + b2 * get(simple, fi, t[2]))
                });
                let d = value.expect("punto fuera del plano simplificado") - get(orig, f, i);
                sum += d * d;
                n += 1;
            }
        }
        (sum / n as f64).sqrt()
    }

    #[test]
    fn linear_attributes_cost_nothing() {
        // Un degradado y una UV afines se reproducen igual con dos triángulos.
        let m = painted_plane(
            8,
            |p| [(0.5 + 0.25 * p.x) as f32, (0.5 - 0.2 * p.z) as f32, 0.3, 1.0],
            |p| DVec2::new(0.3 * p.x + 0.1 * p.z, 0.5 * p.z),
        );
        let s = simplify(&m, None, 0, 1e-6);
        assert!(s.triangles <= 2, "{} triángulos", s.triangles);
        let red = attribute_rms(&m, &s.mesh, |m, f, i| m.faces[f].color[i][0] as f64);
        let u = attribute_rms(&m, &s.mesh, |m, f, i| m.faces[f].uv[i].x);
        assert!(red < 1e-5 && u < 1e-9, "{red} {u}");
    }

    #[test]
    fn attributes_keep_paint_and_texture() {
        // Un plano plano con color y UV que no son afines: sin atributos se
        // queda en dos triángulos; con ellos, los gasta donde cambian.
        let m = painted_plane(
            24,
            |p| [(0.5 + 0.5 * (2.5 * p.x).sin() * (1.5 * p.z).cos()) as f32, 0.2, 0.2, 1.0],
            |p| DVec2::new(0.5 + 0.4 * p.x + 0.1 * (2.0 * p.z).sin(), 0.5 + 0.4 * p.z),
        );
        let target = m.triangle_count() / 10;
        let shape = simplify_weighted(&m, None, target, f64::INFINITY, 0.0);
        let attrs = simplify(&m, None, target, f64::INFINITY);
        assert!(attrs.triangles <= target + 2);
        // Sigue plano y del mismo tamaño.
        assert!(attrs.mesh.positions.iter().all(|p| p.y.abs() < 1e-9));
        assert!((analyze(&attrs.mesh).area - 4.0).abs() < 1e-9);
        let red = |s: &Simplified| attribute_rms(&m, &s.mesh, |m, f, i| m.faces[f].color[i][0] as f64);
        let u = |s: &Simplified| attribute_rms(&m, &s.mesh, |m, f, i| m.faces[f].uv[i].x);
        let (r0, r1, u0, u1) = (red(&shape), red(&attrs), u(&shape), u(&attrs));
        // Medido: color 0,020 → 0,0093 y u 0,0045 → 0,0012 (interpolando las
        // cuñas en vez de llevarlas al óptimo, el color no mejora).
        assert!(r1 < r0 * 0.6 && u1 < u0 * 0.4, "color {r0} → {r1}, u {u0} → {u1}");
        // Con un error máximo, para cuando el color o la UV se apartarían más.
        let bounded = simplify(&m, None, 0, 0.005);
        assert!(bounded.triangles > 20, "{}", bounded.triangles);
        assert_eq!(simplify_weighted(&m, None, 0, 0.005, 0.0).triangles, 2);
    }

    #[test]
    fn seam_junctions_slide() {
        // Con la proyección esférica, cada triángulo del polo tiene su propia
        // UV en el polo: los vértices de alrededor tocan una sola costura. Antes
        // no se movían (no bajaba de 258 triángulos); ahora se deslizan.
        let doc = modeleasy_core::Document::from_json(
            r#"{"name": "x", "objects": [{"name": "s", "ops": [
                {"op": "sphere", "radius": 1, "segments": 64, "rings": 32}, {"op": "uv", "mode": "sphere"}]}]}"#,
        )
        .unwrap();
        let m = crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone();
        let s = simplify(&m, None, 0, f64::INFINITY);
        assert!(s.triangles < 20, "{} triángulos", s.triangles);
        assert!(s.mesh.faces.iter().all(|f| f.uvs().is_some()));
        let quarter = simplify(&m, None, m.triangle_count() / 4, f64::INFINITY);
        let r = analyze(&quarter.mesh);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        assert!((volume(&quarter.mesh) - volume(&m)).abs() / volume(&m) < 0.01);
    }

    #[test]
    fn seams_slide_to_the_optimum() {
        // Una esfera desplegada (costuras UV): los vértices de las costuras
        // también van al mínimo de la cuádrica a lo largo de la arista.
        let doc = modeleasy_core::Document::from_json(
            r#"{"name": "x", "objects": [{"name": "s", "ops": [
                {"op": "sphere", "radius": 1, "segments": 48, "rings": 24}, {"op": "uv", "mode": "unwrap"}]}]}"#,
        )
        .unwrap();
        let m = crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone();
        let n = m.triangle_count();
        let s = simplify(&m, None, n / 4, f64::INFINITY);
        assert!(s.triangles <= n / 4 + 2, "{} de {n}", s.triangles);
        let r = analyze(&s.mesh);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        assert!(s.mesh.faces.iter().all(|f| f.uvs().is_some()));
        let (v0, v1) = (volume(&m), volume(&s.mesh));
        assert!((v1 - v0).abs() / v0 < 0.02, "{v0} → {v1}");
        assert!(s.error < 0.012, "{}", s.error);
    }
}
