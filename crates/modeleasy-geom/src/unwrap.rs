//! Desplegado automático de UV.
//!
//! 1. Las zonas de cuadriláteros en rejilla se reparten en rectángulos de
//!    celdas que se despliegan como rectángulos (`grid_charts`); el resto de
//!    caras, en islas cuyas normales no se separan más de un ángulo
//!    (`grow_charts`).
//! 2. Cada isla se aplana (`flatten`): las planas por proyección; las curvas
//!    con mapas conformes de mínimos cuadrados (LSCM). Una isla que no es un
//!    disco (un anillo) se abre antes con costuras por los caminos más cortos
//!    entre sus bordes, y una que no se puede aplanar sin solapes se parte en
//!    dos y se vuelve a intentar.
//! 3. Las islas se empaquetan en [0, 1] sobre un mapa de bits (`pack`):
//!    cada una se rasteriza con su forma real en cuatro giros y va al primer
//!    hueco libre, así que las pequeñas rellenan los huecos de las grandes.
//!    Las islas en rejilla se pueden partir por columnas: al vuelo, por donde
//!    llenan el hueco, o de antemano en dos o tres trozos iguales; también se
//!    prueba por estantes y, casi a la par, gana lo que tenga menos trozos.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use glam::{DVec2, DVec3};

use crate::attrs::plane_basis;
use crate::mesh::Mesh;
use crate::triangulate::triangulate;

/// Una isla aplanada: caras, el vértice local de cada esquina y la UV de cada
/// vértice local (en metros hasta empaquetar). Un vértice de la malla tiene
/// varios locales si una costura de la isla pasa por él.
struct Chart {
    faces: Vec<usize>,
    corners: Vec<Vec<usize>>,
    uv: Vec<DVec2>,
    tris: Vec<[usize; 3]>,
    /// Desplegada en rejilla (`grid_layout`): un rectángulo de cuadriláteros
    /// alineados que el empaquetado puede partir por cualquier columna.
    grid: bool,
}

/// Arista sin orientación (vértices de la malla).
type Edge = (u32, u32);

fn undirected(a: u32, b: u32) -> Edge {
    (a.min(b), a.max(b))
}

/// Caras seleccionadas agrupadas en islas por crecimiento: cada isla empieza
/// por la cara más grande libre y se extiende por aristas compartidas a las
/// caras cuya normal no se separa más de `angle` de la normal media de la isla.
fn grow_charts(mesh: &Mesh, mask: &[bool], angle: f64) -> Vec<Vec<usize>> {
    let normals: Vec<DVec3> = (0..mesh.faces.len()).map(|f| mesh.face_normal_raw(f)).collect();
    let cos_limit = angle.to_radians().cos();
    // Vecinos por aristas de dos caras seleccionadas con orientación coherente.
    let mut by_edge: HashMap<(u32, u32), usize> = HashMap::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        if mask[f] {
            for e in face.edges() {
                by_edge.insert(e, f);
            }
        }
    }
    let neighbors = |f: usize| -> Vec<usize> {
        mesh.faces[f]
            .edges()
            .filter_map(|(a, b)| by_edge.get(&(b, a)).copied())
            .filter(|&g| g != f)
            .collect()
    };

    let mut order: Vec<usize> = (0..mesh.faces.len()).filter(|&f| mask[f]).collect();
    order.sort_by(|&a, &b| normals[b].length().total_cmp(&normals[a].length()).then(a.cmp(&b)));
    let mut chart_of = vec![usize::MAX; mesh.faces.len()];
    let mut charts: Vec<Vec<usize>> = Vec::new();

    #[derive(PartialEq)]
    struct Candidate(f64, usize);
    impl Eq for Candidate {}
    impl PartialOrd for Candidate {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Candidate {
        fn cmp(&self, other: &Self) -> Ordering {
            self.0.total_cmp(&other.0).then(other.1.cmp(&self.1))
        }
    }

    for seed in order {
        if chart_of[seed] != usize::MAX {
            continue;
        }
        let id = charts.len();
        let mut faces = vec![seed];
        chart_of[seed] = id;
        let mut sum = normals[seed];
        let mut heap = BinaryHeap::new();
        let push_neighbors = |f: usize, heap: &mut BinaryHeap<Candidate>, sum: DVec3, chart_of: &[usize]| {
            let avg = sum.normalize_or_zero();
            for g in neighbors(f) {
                if chart_of[g] == usize::MAX {
                    heap.push(Candidate(normals[g].normalize_or_zero().dot(avg), g));
                }
            }
        };
        push_neighbors(seed, &mut heap, sum, &chart_of);
        while let Some(Candidate(_, g)) = heap.pop() {
            if chart_of[g] != usize::MAX {
                continue;
            }
            let avg = sum.normalize_or_zero();
            let ng = normals[g].normalize_or_zero();
            // Contra la media y contra la semilla: la isla no se curva sin fin.
            if ng.dot(avg) < cos_limit || ng.dot(normals[seed].normalize_or_zero()) < cos_limit {
                continue;
            }
            chart_of[g] = id;
            faces.push(g);
            sum += normals[g];
            push_neighbors(g, &mut heap, sum, &chart_of);
        }
        charts.push(faces);
    }
    smooth_charts(&normals, &neighbors, &mut chart_of, charts.len(), angle);
    // Reagrupa por piezas unidas (un cambio puede haber partido una isla).
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut seen = vec![false; mesh.faces.len()];
    for f in 0..mesh.faces.len() {
        if !mask[f] || seen[f] {
            continue;
        }
        seen[f] = true;
        let mut group = vec![f];
        let mut i = 0;
        while i < group.len() {
            for g in neighbors(group[i]) {
                if !seen[g] && chart_of[g] == chart_of[f] {
                    seen[g] = true;
                    group.push(g);
                }
            }
            i += 1;
        }
        out.push(group);
    }
    out
}

/// Bordes de isla más rectos y sin islas sueltas de una o dos caras: una cara
/// rodeada sobre todo por otra isla (o que está casi sola) pasa a ella si su
/// normal cabe, con algo de holgura, en la media de esa isla.
fn smooth_charts(
    normals: &[DVec3],
    neighbors: &dyn Fn(usize) -> Vec<usize>,
    chart_of: &mut [usize],
    count: usize,
    angle: f64,
) {
    let loose = (angle * 1.25).min(89.0).to_radians().cos();
    let faces: Vec<usize> = (0..chart_of.len()).filter(|&f| chart_of[f] != usize::MAX).collect();
    for _ in 0..6 {
        let mut sums = vec![DVec3::ZERO; count];
        let mut sizes = vec![0usize; count];
        for &f in &faces {
            sums[chart_of[f]] += normals[f];
            sizes[chart_of[f]] += 1;
        }
        let mut changed = false;
        for &f in &faces {
            let own = chart_of[f];
            let nb = neighbors(f);
            let mut votes: Vec<(usize, usize)> = Vec::new();
            for g in &nb {
                let c = chart_of[*g];
                match votes.iter_mut().find(|v| v.0 == c) {
                    Some(v) => v.1 += 1,
                    None => votes.push((c, 1)),
                }
            }
            let own_votes = votes.iter().find(|v| v.0 == own).map_or(0, |v| v.1);
            let Some(&(target, n)) = votes.iter().filter(|v| v.0 != own).max_by_key(|v| v.1) else {
                continue;
            };
            let majority = n * 2 > nb.len();
            let tiny = sizes[own] <= 2 && n > own_votes;
            if !(majority || tiny) {
                continue;
            }
            let nf = normals[f].normalize_or_zero();
            if nf.dot(sums[target].normalize_or_zero()) < loose {
                continue;
            }
            sums[own] -= normals[f];
            sums[target] += normals[f];
            sizes[own] -= 1;
            sizes[target] += 1;
            chart_of[f] = target;
            changed = true;
        }
        if !changed {
            break;
        }
    }
}

/// Una isla en índices locales. Las esquinas que comparten vértice y están
/// unidas por aristas interiores (sin costura) son el mismo vértice local; así
/// las costuras y los vértices en pajarita quedan separados.
struct ChartMesh {
    /// Vértice de la malla y posición de cada vértice local.
    verts: Vec<u32>,
    points: Vec<DVec3>,
    corners: Vec<Vec<usize>>,
    tris: Vec<[usize; 3]>,
    /// Aristas interiores (locales, una vez cada una) y de borde (orientadas).
    interior: Vec<(usize, usize)>,
    boundary: Vec<(usize, usize)>,
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn chart_mesh(mesh: &Mesh, faces: &[usize], seams: &HashSet<Edge>) -> ChartMesh {
    let mut start = Vec::with_capacity(faces.len());
    let mut total = 0;
    for &f in faces {
        start.push(total);
        total += mesh.faces[f].verts.len();
    }
    let mut by_edge: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    for (i, &f) in faces.iter().enumerate() {
        let v = &mesh.faces[f].verts;
        for k in 0..v.len() {
            by_edge.insert((v[k], v[(k + 1) % v.len()]), (i, k));
        }
    }
    let mut parent: Vec<usize> = (0..total).collect();
    let mut is_interior = vec![false; total];
    for (i, &f) in faces.iter().enumerate() {
        let v = &mesh.faces[f].verts;
        let n = v.len();
        for k in 0..n {
            let (a, b) = (v[k], v[(k + 1) % n]);
            let Some(&(j, m)) = by_edge.get(&(b, a)) else {
                continue;
            };
            if j == i || seams.contains(&undirected(a, b)) {
                continue;
            }
            is_interior[start[i] + k] = true;
            let nj = mesh.faces[faces[j]].verts.len();
            let pairs = [(start[i] + k, start[j] + (m + 1) % nj), (start[i] + (k + 1) % n, start[j] + m)];
            for (x, y) in pairs {
                let (x, y) = (find(&mut parent, x), find(&mut parent, y));
                if x != y {
                    parent[x] = y;
                }
            }
        }
    }
    let mut local_of: Vec<usize> = vec![usize::MAX; total];
    let mut cm = ChartMesh {
        verts: Vec::new(),
        points: Vec::new(),
        corners: Vec::with_capacity(faces.len()),
        tris: Vec::new(),
        interior: Vec::new(),
        boundary: Vec::new(),
    };
    for (i, &f) in faces.iter().enumerate() {
        let v = &mesh.faces[f].verts;
        let ids: Vec<usize> = (0..v.len())
            .map(|k| {
                let root = find(&mut parent, start[i] + k);
                if local_of[root] == usize::MAX {
                    local_of[root] = cm.verts.len();
                    cm.verts.push(v[k]);
                    cm.points.push(mesh.positions[v[k] as usize]);
                }
                local_of[root]
            })
            .collect();
        for t in triangulate(&mesh.face_points(f), mesh.face_normal(f)) {
            cm.tris.push(t.map(|k| ids[k]));
        }
        for k in 0..v.len() {
            let (a, b) = (ids[k], ids[(k + 1) % v.len()]);
            if !is_interior[start[i] + k] {
                cm.boundary.push((a, b));
            } else if v[k] < v[(k + 1) % v.len()] {
                cm.interior.push((a, b));
            }
        }
        cm.corners.push(ids);
    }
    cm
}

impl ChartMesh {
    /// Lazos de borde (vértices locales en orden).
    fn loops(&self) -> Vec<Vec<usize>> {
        let next: HashMap<usize, usize> = self.boundary.iter().copied().collect();
        let mut seen = HashSet::new();
        let mut loops = Vec::new();
        for &(a, _) in &self.boundary {
            if seen.contains(&a) {
                continue;
            }
            let mut lp = Vec::new();
            let mut v = a;
            while seen.insert(v) {
                lp.push(v);
                match next.get(&v) {
                    Some(&w) => v = w,
                    None => break,
                }
            }
            loops.push(lp);
        }
        loops
    }

    /// Característica de Euler V - E + F (1 en un disco).
    fn euler(&self) -> i64 {
        self.points.len() as i64 - (self.interior.len() + self.boundary.len()) as i64
            + self.corners.len() as i64
    }

    fn is_disk(&self) -> bool {
        self.euler() == 1 && self.loops().len() == 1
    }
}

/// Costuras que convierten una isla con varios bordes y sin asas (un anillo)
/// en un disco: une cada borde con los ya unidos por el camino de aristas
/// interiores más corto. None si la isla tiene asas o no tiene borde.
fn cut_seams(cm: &ChartMesh) -> Option<HashSet<Edge>> {
    let loops = cm.loops();
    if loops.is_empty() || cm.euler() != 2 - loops.len() as i64 {
        return None;
    }
    let mut loop_of: HashMap<usize, usize> = HashMap::new();
    for (l, lp) in loops.iter().enumerate() {
        for &v in lp {
            loop_of.insert(v, l);
        }
    }
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); cm.points.len()];
    for &(a, b) in &cm.interior {
        let d = cm.points[a].distance(cm.points[b]);
        adj[a].push((b, d));
        adj[b].push((a, d));
    }
    let mut joined = vec![false; loops.len()];
    joined[0] = true;
    let mut sources: Vec<usize> = loops[0].clone();
    let mut seams = HashSet::new();

    #[derive(PartialEq)]
    struct Item(f64, usize);
    impl Eq for Item {}
    impl PartialOrd for Item {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Item {
        fn cmp(&self, other: &Self) -> Ordering {
            other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
        }
    }

    for _ in 1..loops.len() {
        let mut dist = vec![f64::INFINITY; cm.points.len()];
        let mut prev = vec![usize::MAX; cm.points.len()];
        let mut heap = BinaryHeap::new();
        for &s in &sources {
            dist[s] = 0.0;
            heap.push(Item(0.0, s));
        }
        let mut target = None;
        while let Some(Item(d, v)) = heap.pop() {
            if d > dist[v] {
                continue;
            }
            if loop_of.get(&v).is_some_and(|&l| !joined[l]) {
                target = Some(v);
                break;
            }
            for &(w, len) in &adj[v] {
                if d + len < dist[w] {
                    dist[w] = d + len;
                    prev[w] = v;
                    heap.push(Item(d + len, w));
                }
            }
        }
        let mut v = target?;
        let l = loop_of[&v];
        joined[l] = true;
        sources.extend(&loops[l]);
        while prev[v] != usize::MAX {
            seams.insert(undirected(cm.verts[v], cm.verts[prev[v]]));
            v = prev[v];
            sources.push(v);
        }
    }
    Some(seams)
}

pub(crate) fn signed_area(a: DVec2, b: DVec2, c: DVec2) -> f64 {
    0.5 * ((b - a).perp_dot(c - a))
}

/// Ninguna cara de la isla queda dada la vuelta ni aplastada.
fn layout_ok(cm: &ChartMesh, uv: &[DVec2]) -> bool {
    let total: f64 = cm.tris.iter().map(|t| signed_area(uv[t[0]], uv[t[1]], uv[t[2]]).abs()).sum();
    let eps = total * 1e-9 / cm.tris.len().max(1) as f64;
    uv.iter().all(|p| p.is_finite())
        && cm.tris.iter().all(|t| signed_area(uv[t[0]], uv[t[1]], uv[t[2]]) > eps)
}

/// ¿La isla se pisa a sí misma? (dos triángulos sobre el mismo punto,
/// muestreando una rejilla sobre su caja).
fn self_overlaps(tris: &[[usize; 3]], uv: &[DVec2]) -> bool {
    let (lo, hi) = bounds(uv.iter());
    let span = (hi - lo).max_element();
    if span.is_nan() || span <= 0.0 {
        return false;
    }
    const N: f64 = 128.0;
    let cell = span / N;
    let (w, h) = (((hi.x - lo.x) / cell) as usize + 1, ((hi.y - lo.y) / cell) as usize + 1);
    let mut cover = vec![false; w * h];
    for t in tris {
        let [a, b, c] = t.map(|i| (uv[i] - lo) / cell);
        let area = (b - a).perp_dot(c - a);
        if area.abs() < 1e-12 {
            continue;
        }
        let (tl, th) = (a.min(b).min(c), a.max(b).max(c));
        for y in (tl.y.floor().max(0.0) as usize)..(th.y.ceil() as usize).min(h) {
            for x in (tl.x.floor().max(0.0) as usize)..(th.x.ceil() as usize).min(w) {
                let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                let w0 = (c - b).perp_dot(p - b) / area;
                let w1 = (a - c).perp_dot(p - c) / area;
                let e = 1e-6;
                if w0 > e && w1 > e && w0 + w1 < 1.0 - e {
                    if cover[y * w + x] {
                        return true;
                    }
                    cover[y * w + x] = true;
                }
            }
        }
    }
    false
}

/// Deformación angular media (σ1/σ2 ponderado por área) de una isla.
fn chart_stretch(cm: &ChartMesh, uv: &[DVec2]) -> f64 {
    let (mut sum, mut weight) = (0.0, 0.0);
    for t in &cm.tris {
        let (p, q) = (t.map(|i| cm.points[i]), t.map(|i| uv[i]));
        if let Some((s1, s2, area)) = crate::uv::singular_values(p, q) {
            if s2 > 1e-12 {
                sum += s1 / s2 * area;
                weight += area;
            }
        }
    }
    if weight > 0.0 {
        sum / weight
    } else {
        f64::INFINITY
    }
}

/// Proyección sobre el plano de la normal media.
fn planar_layout(cm: &ChartMesh, normal: DVec3) -> Vec<DVec2> {
    let (s, t) = plane_basis(normal);
    cm.points.iter().map(|p| DVec2::new(p.dot(s), p.dot(t))).collect()
}

/// Dos vértices de borde lejanos entre sí, para fijarlos en LSCM.
fn pick_pins(cm: &ChartMesh) -> Option<(usize, usize)> {
    let candidates: Vec<usize> = cm.boundary.iter().map(|e| e.0).collect();
    let first = *candidates.first()?;
    let far = |from: usize| {
        candidates
            .iter()
            .copied()
            .max_by(|&i, &j| {
                cm.points[i]
                    .distance_squared(cm.points[from])
                    .total_cmp(&cm.points[j].distance_squared(cm.points[from]))
            })
            .unwrap_or(from)
    };
    let a = far(first);
    let b = far(a);
    (a != b && cm.points[a].distance(cm.points[b]) > 0.0).then_some((a, b))
}

/// Mapa conforme de mínimos cuadrados (Lévy et al. 2002) con dos vértices
/// fijos, resuelto con gradiente conjugado precondicionado. `init` da los
/// valores iniciales y los de los vértices fijos.
fn lscm(cm: &ChartMesh, pins: (usize, usize), init: &[DVec2]) -> Vec<DVec2> {
    let n = cm.points.len();
    let (pin_a, pin_b) = pins;
    // Filas: (columna, coeficiente). Columna u_i = i, v_i = n + i.
    let mut rows: Vec<[(usize, f64); 6]> = Vec::with_capacity(cm.tris.len() * 2);
    for t in &cm.tris {
        let [p0, p1, p2] = t.map(|i| cm.points[i]);
        let e1 = p1 - p0;
        let normal = e1.cross(p2 - p0);
        let area = normal.length() * 0.5;
        if area < 1e-18 {
            continue;
        }
        let x_axis = e1.normalize();
        let y_axis = normal.normalize().cross(x_axis);
        let local = [
            DVec2::ZERO,
            DVec2::new(e1.length(), 0.0),
            DVec2::new((p2 - p0).dot(x_axis), (p2 - p0).dot(y_axis)),
        ];
        let w = area.sqrt();
        // Gradiente de la función base de cada vértice: perpendicular al lado opuesto.
        let grad: [DVec2; 3] = [0, 1, 2].map(|j| {
            let (a, b) = (local[(j + 1) % 3], local[(j + 2) % 3]);
            (b - a).perp() / (2.0 * area)
        });
        let mut r1 = [(0, 0.0); 6];
        let mut r2 = [(0, 0.0); 6];
        for j in 0..3 {
            let i = t[j];
            // Cauchy-Riemann: u_x - v_y = 0 y u_y + v_x = 0.
            r1[j * 2] = (i, grad[j].x * w);
            r1[j * 2 + 1] = (n + i, -grad[j].y * w);
            r2[j * 2] = (i, grad[j].y * w);
            r2[j * 2 + 1] = (n + i, grad[j].x * w);
        }
        rows.push(r1);
        rows.push(r2);
    }
    let pinned = |c: usize| -> bool {
        let i = c % n;
        i == pin_a || i == pin_b
    };
    let mut x = vec![0.0; 2 * n];
    for i in 0..n {
        x[i] = init[i].x;
        x[n + i] = init[i].y;
    }
    // A^T A x restringido a las columnas libres (las fijas valen 0 en `v`).
    let normal_apply = |v: &[f64], out: &mut [f64]| {
        out.iter_mut().for_each(|o| *o = 0.0);
        for row in &rows {
            let dot: f64 = row.iter().map(|&(c, a)| a * v[c]).sum();
            for &(c, a) in row {
                out[c] += a * dot;
            }
        }
        for c in 0..2 * n {
            if pinned(c) {
                out[c] = 0.0;
            }
        }
    };
    // b = -A_f^T A_p x_p.
    let mut fixed = vec![0.0; 2 * n];
    for c in 0..2 * n {
        if pinned(c) {
            fixed[c] = x[c];
        }
    }
    let mut b = vec![0.0; 2 * n];
    normal_apply(&fixed, &mut b);
    b.iter_mut().for_each(|v| *v = -*v);
    let mut diag = vec![0.0; 2 * n];
    for row in &rows {
        for &(c, a) in row {
            diag[c] += a * a;
        }
    }
    let mut free_x: Vec<f64> = (0..2 * n).map(|c| if pinned(c) { 0.0 } else { x[c] }).collect();
    let mut ax = vec![0.0; 2 * n];
    normal_apply(&free_x, &mut ax);
    let mut r: Vec<f64> = (0..2 * n).map(|c| b[c] - ax[c]).collect();
    let precond = |r: &[f64]| -> Vec<f64> {
        (0..2 * n)
            .map(|c| if pinned(c) || diag[c] <= 0.0 { 0.0 } else { r[c] / diag[c] })
            .collect()
    };
    let mut z = precond(&r);
    let mut p = z.clone();
    let mut rz: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
    let b_norm = b.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-30);
    let mut ap = vec![0.0; 2 * n];
    for _ in 0..(4 * n).clamp(200, 8000) {
        let r_norm = r.iter().map(|v| v * v).sum::<f64>().sqrt();
        if r_norm <= b_norm * 1e-10 {
            break;
        }
        normal_apply(&p, &mut ap);
        let pap: f64 = p.iter().zip(&ap).map(|(a, b)| a * b).sum();
        if pap <= 0.0 || !pap.is_finite() {
            break;
        }
        let alpha = rz / pap;
        for c in 0..2 * n {
            free_x[c] += alpha * p[c];
            r[c] -= alpha * ap[c];
        }
        z = precond(&r);
        let rz_new: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
        let beta = rz_new / rz;
        rz = rz_new;
        for c in 0..2 * n {
            p[c] = z[c] + beta * p[c];
        }
    }
    for c in 0..2 * n {
        if !pinned(c) {
            x[c] = free_x[c];
        }
    }
    (0..n).map(|i| DVec2::new(x[i], x[n + i])).collect()
}

/// LSCM de una isla con forma de disco, o None si sale con caras dadas la
/// vuelta o pisándose.
fn conformal(cm: &ChartMesh, planar: &[DVec2]) -> Option<Vec<DVec2>> {
    let (a, b) = pick_pins(cm)?;
    // Valores iniciales: la proyección girada y escalada para que los fijos
    // queden en (0, 0) y (d, 0), con d su distancia real.
    let d = cm.points[a].distance(cm.points[b]);
    let w = planar[b] - planar[a];
    let init: Vec<DVec2> = if w.length() > d * 1e-6 {
        let k = d / w.length_squared();
        planar
            .iter()
            .map(|p| {
                let q = *p - planar[a];
                DVec2::new(q.x * w.x + q.y * w.y, q.y * w.x - q.x * w.y) * k
            })
            .collect()
    } else {
        let mut v: Vec<DVec2> = planar.iter().map(|p| *p - planar[a]).collect();
        v[b] = DVec2::new(d, 0.0);
        v
    };
    let mut uv = lscm(cm, (a, b), &init);
    let total: f64 = cm.tris.iter().map(|t| signed_area(uv[t[0]], uv[t[1]], uv[t[2]])).sum();
    if total < 0.0 {
        uv.iter_mut().for_each(|p| p.x = -p.x);
    }
    (layout_ok(cm, &uv) && !self_overlaps(&cm.tris, &uv)).then_some(uv)
}

/// Despliegue en rejilla de una isla de cuadriláteros con forma de disco
/// (como «seguir cuadriláteros» de Blender): cada vértice recibe una columna
/// y una fila enteras recorriendo las caras por sus aristas, y la isla se
/// coloca con cada columna tan ancha como la media de sus aristas (lo mismo
/// las filas). Sale un polígono de lados rectos que se empaqueta sin huecos.
/// None si alguna cara no es un cuadrilátero o las caras no forman una
/// rejilla (un vértice de valencia 3 o 5 en medio, o dos vértices en la misma
/// celda).
fn grid_layout(cm: &ChartMesh) -> Option<Vec<DVec2>> {
    if cm.corners.iter().any(|c| c.len() != 4) || cm.corners.is_empty() {
        return None;
    }
    let interior: HashSet<(usize, usize)> = cm.interior.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
    let mut by_edge: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    for (f, c) in cm.corners.iter().enumerate() {
        for k in 0..4 {
            by_edge.insert((c[k], c[(k + 1) % 4]), (f, k));
        }
    }
    type Cell = (i64, i64);
    let mut coord: Vec<Option<Cell>> = vec![None; cm.points.len()];
    let mut placed = vec![false; cm.corners.len()];
    // Coloca la cara `f` con las esquinas dadas; false si choca con lo ya puesto.
    let place = |f: usize, cells: [Cell; 4], coord: &mut Vec<Option<Cell>>| -> bool {
        for k in 0..4 {
            let v = cm.corners[f][k];
            match coord[v] {
                Some(c) if c != cells[k] => return false,
                _ => coord[v] = Some(cells[k]),
            }
        }
        true
    };
    if !place(0, [(0, 0), (1, 0), (1, 1), (0, 1)], &mut coord) {
        return None;
    }
    placed[0] = true;
    let mut queue = std::collections::VecDeque::from([0usize]);
    while let Some(f) = queue.pop_front() {
        let c = &cm.corners[f];
        for k in 0..4 {
            let (a, b) = (c[k], c[(k + 1) % 4]);
            if !interior.contains(&(a.min(b), a.max(b))) {
                continue;
            }
            let Some(&(g, m)) = by_edge.get(&(b, a)) else {
                continue;
            };
            let (pa, pb) = (coord[a]?, coord[b]?);
            let d = (pb.0 - pa.0, pb.1 - pa.1);
            // La cara vecina queda al otro lado de la arista (las caras van
            // en sentido antihorario: dentro de `f` es girar d a la izquierda).
            let out = (d.1, -d.0);
            let mut cells = [(0, 0); 4];
            cells[m] = pb;
            cells[(m + 1) % 4] = pa;
            cells[(m + 2) % 4] = (pa.0 + out.0, pa.1 + out.1);
            cells[(m + 3) % 4] = (pb.0 + out.0, pb.1 + out.1);
            if placed[g] {
                if (0..4).any(|i| coord[cm.corners[g][i]] != Some(cells[i])) {
                    return None;
                }
                continue;
            }
            if !place(g, cells, &mut coord) {
                return None;
            }
            placed[g] = true;
            queue.push_back(g);
        }
    }
    if placed.iter().any(|p| !p) {
        return None;
    }
    // Cada celda de la rejilla, un solo vértice y una sola cara.
    let coord: Vec<Cell> = coord.into_iter().collect::<Option<_>>()?;
    let mut seen = HashSet::new();
    if !coord.iter().all(|c| seen.insert(*c)) {
        return None;
    }
    let mut cells = HashSet::new();
    for c in &cm.corners {
        let lo = c.iter().map(|&v| coord[v]).min()?;
        if !cells.insert(lo) {
            return None;
        }
    }
    // Ancho medio de cada columna y alto medio de cada fila.
    let (lo_i, hi_i) = (coord.iter().map(|c| c.0).min()?, coord.iter().map(|c| c.0).max()?);
    let (lo_j, hi_j) = (coord.iter().map(|c| c.1).min()?, coord.iter().map(|c| c.1).max()?);
    let mut cols = vec![(0.0, 0usize); (hi_i - lo_i) as usize];
    let mut rows = vec![(0.0, 0usize); (hi_j - lo_j) as usize];
    for c in &cm.corners {
        for k in 0..4 {
            let (a, b) = (c[k], c[(k + 1) % 4]);
            // Cada arista interior se ve desde sus dos caras: cuenta igual.
            let len = cm.points[a].distance(cm.points[b]);
            let (pa, pb) = (coord[a], coord[b]);
            let slot = if pa.1 == pb.1 {
                &mut cols[(pa.0.min(pb.0) - lo_i) as usize]
            } else {
                &mut rows[(pa.1.min(pb.1) - lo_j) as usize]
            };
            slot.0 += len;
            slot.1 += 1;
        }
    }
    let prefix = |spans: &[(f64, usize)]| -> Option<Vec<f64>> {
        let mut acc = vec![0.0];
        for &(sum, n) in spans {
            if n == 0 || sum <= 0.0 {
                return None;
            }
            acc.push(acc.last()? + sum / n as f64);
        }
        Some(acc)
    };
    let (u, v) = (prefix(&cols)?, prefix(&rows)?);
    Some(
        coord
            .iter()
            .map(|c| DVec2::new(u[(c.0 - lo_i) as usize], v[(c.1 - lo_j) as usize]))
            .collect(),
    )
}

/// Deformación angular media que se admite en una isla en rejilla: por
/// encima, LSCM (que no deforma ángulos) aunque empaquete peor.
const GRID_STRETCH: f64 = 1.15;

/// Lo más que se deforma una cara de una isla en rejilla (cociente entre
/// cómo se estira a lo ancho y a lo alto).
const GRID_CELL: f64 = 1.4;

/// Islas rectangulares en las zonas de cuadriláteros en rejilla (toros,
/// laterales de cilindros, mallas subdivididas): desde la cara más grande
/// libre, un rectángulo de celdas crece por filas y columnas enteras mientras
/// no cruce una arista más viva que `angle`, las aristas de cada columna y
/// fila midan parecido (ninguna celda deformada más de `GRID_CELL` y la
/// media estimada hasta `grow`, que no cuenta la cizalla) y no se alargue
/// más del doble de su ancho por encima de `size` veces el lado de un
/// cuadrado con el área de toda la selección. Cada rectángulo de al menos 2×2 (o tira que ocupa todo el ancho de
/// su rejilla) que se despliega bien es una isla y sus caras salen de `mask`;
/// el resto se reparte por normales.
fn grid_charts(mesh: &Mesh, mask: &mut [bool], angle: f64, grow: f64, size: f64) -> Vec<Chart> {
    let n = mesh.faces.len();
    let quad = |f: usize| mask[f] && mesh.faces[f].verts.len() == 4;
    let mut by_edge: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    for f in (0..n).filter(|&f| quad(f)) {
        let v = &mesh.faces[f].verts;
        for k in 0..4 {
            by_edge.insert((v[k], v[(k + 1) % 4]), (f, k));
        }
    }
    if by_edge.is_empty() {
        return Vec::new();
    }
    let normals: Vec<DVec3> = (0..n).map(|f| mesh.face_normal(f)).collect();
    let cos_limit = angle.to_radians().cos();
    // Una celda es (cara, o): el lado s de la celda (0 abajo, 1 derecha,
    // 2 arriba, 3 izquierda) es la arista o + s de la cara.
    type Cell = (usize, usize);
    let step = |(f, o): Cell, s: usize| -> Option<Cell> {
        let v = &mesh.faces[f].verts;
        let e = (o + s) % 4;
        let &(g, m) = by_edge.get(&(v[(e + 1) % 4], v[e]))?;
        // Se entra por el lado opuesto: la arista m de g es su lado s + 2.
        (g != f && normals[f].dot(normals[g]) >= cos_limit).then_some((g, (m + 6 - s) % 4))
    };
    let side = |(f, o): Cell, s: usize| -> f64 {
        let v = &mesh.faces[f].verts;
        let e = (o + s) % 4;
        mesh.positions[v[e] as usize].distance(mesh.positions[v[(e + 1) % 4] as usize])
    };
    // Ancho y alto del rectángulo desplegado (cada columna, la media de sus
    // lados de abajo y arriba; cada fila, la de sus lados) y su deformación
    // estimada: cada celda se estira en u por el ancho de su columna entre
    // su propio ancho, y en v igual; None si una celda se deforma más de
    // `GRID_CELL` o la media (por área) pasa de `GRID_STRETCH`.
    let spans = |cells: &[Vec<Cell>]| -> Option<(f64, f64)> {
        let (h, w) = (cells.len(), cells[0].len());
        let mean = |lens: &mut dyn Iterator<Item = f64>| -> f64 {
            let (sum, k) = lens.fold((0.0, 0), |(s, k), l| (s + l, k + 1));
            sum / k as f64
        };
        let cols: Vec<f64> = (0..w)
            .map(|i| mean(&mut (0..h).flat_map(|j| [side(cells[j][i], 0), side(cells[j][i], 2)])))
            .collect();
        let rows: Vec<f64> = cells
            .iter()
            .map(|row| mean(&mut row.iter().flat_map(|&c| [side(c, 1), side(c, 3)])))
            .collect();
        let (mut sum, mut weight) = (0.0, 0.0);
        for (j, row) in cells.iter().enumerate() {
            for (i, &c) in row.iter().enumerate() {
                let (cw, ch) = ((side(c, 0) + side(c, 2)) * 0.5, (side(c, 1) + side(c, 3)) * 0.5);
                if cw <= 0.0 || ch <= 0.0 {
                    return None;
                }
                let ratio = (cols[i] / cw) / (rows[j] / ch);
                let stretch = ratio.max(1.0 / ratio);
                if stretch > GRID_CELL {
                    return None;
                }
                sum += stretch * cw * ch;
                weight += cw * ch;
            }
        }
        (sum <= weight * grow).then(|| (cols.iter().sum(), rows.iter().sum()))
    };
    let total: f64 = (0..n).filter(|&f| mask[f]).map(|f| mesh.face_area(f)).sum();
    let cap = size * total.sqrt();

    let mut order: Vec<usize> = (0..n).filter(|&f| quad(f)).collect();
    order.sort_by(|&a, &b| mesh.face_area(b).total_cmp(&mesh.face_area(a)).then(a.cmp(&b)));
    let mut charts = Vec::new();
    for seed in order {
        if !mask[seed] {
            continue;
        }
        let mut cells: Vec<Vec<Cell>> = vec![vec![(seed, 0)]];
        let mut inside: HashSet<usize> = HashSet::from([seed]);
        let mut open = [true; 4];
        // Lados donde se acaba la rejilla (borde, arista viva u otra cara).
        let mut walled = [false; 4];
        // Primero a lo largo (una tira tan larga como se pueda, o un anillo
        // entero) y después por filas enteras: salen bandas, que el
        // empaquetado por estantes parte donde haga falta.
        for phase in [[1, 3], [2, 0], [1, 3]] {
            while phase.iter().any(|&s| open[s]) {
                for s in phase {
                    if !open[s] {
                        continue;
                    }
                    let (h, w) = (cells.len(), cells[0].len());
                    // Las celdas del borde que crece, en orden, y por dónde se
                    // sigue a lo largo de la tira nueva.
                    let (edge, along): (Vec<Cell>, usize) = match s {
                        1 => ((0..h).map(|j| cells[j][w - 1]).collect(), 2),
                        3 => ((0..h).map(|j| cells[j][0]).collect(), 2),
                        2 => (cells[h - 1].clone(), 1),
                        _ => (cells[0].clone(), 1),
                    };
                    let strip: Option<Vec<Cell>> = edge.iter().map(|&c| step(c, s)).collect();
                    let ok = strip.filter(|strip| {
                        let mut seen = HashSet::new();
                        strip.iter().all(|&(g, _)| mask[g] && !inside.contains(&g) && seen.insert(g))
                            && strip.windows(2).all(|p| step(p[0], along) == Some(p[1]))
                    });
                    walled[s] = ok.is_none();
                    let grown = ok.and_then(|strip| {
                        let mut next = cells.clone();
                        match s {
                            1 => next.iter_mut().zip(&strip).for_each(|(row, &c)| row.push(c)),
                            3 => next.iter_mut().zip(&strip).for_each(|(row, &c)| row.insert(0, c)),
                            2 => next.push(strip),
                            _ => next.insert(0, strip),
                        }
                        let (width, height) = spans(&next)?;
                        let fits = if s % 2 == 1 {
                            width <= cap.max(2.0 * height)
                        } else {
                            height <= cap.max(2.0 * width)
                        };
                        fits.then_some(next)
                    });
                    match grown {
                        Some(next) => {
                            inside.extend(next.iter().flatten().map(|c| c.0));
                            cells = next;
                        }
                        None => open[s] = false,
                    }
                }
            }
        }
        // Una tira de una celda de ancho solo si no hay más rejilla a sus
        // lados (el lateral de un cilindro): junto a un polo, mejor con él.
        let (h, w) = (cells.len(), cells[0].len());
        if h * w < 2 || (h < 2 && !(walled[0] && walled[2])) || (w < 2 && !(walled[1] && walled[3])) {
            continue;
        }
        // Costura: las aristas entre caras del rectángulo que no son vecinas
        // en él (donde un anillo se cierra sobre sí mismo).
        let mut joined = HashSet::new();
        for (j, row) in cells.iter().enumerate() {
            for (i, &c) in row.iter().enumerate() {
                let v = &mesh.faces[c.0].verts;
                for s in [1, 2] {
                    if (s == 1 && i + 1 < row.len()) || (s == 2 && j + 1 < cells.len()) {
                        let e = (c.1 + s) % 4;
                        joined.insert(undirected(v[e], v[(e + 1) % 4]));
                    }
                }
            }
        }
        let faces: Vec<usize> = cells.iter().flatten().map(|c| c.0).collect();
        let seams: HashSet<Edge> = faces
            .iter()
            .flat_map(|&f| mesh.faces[f].edges())
            .map(|(a, b)| undirected(a, b))
            .filter(|e| !joined.contains(e))
            .collect();
        let cm = chart_mesh(mesh, &faces, &seams);
        let uv = cm
            .is_disk()
            .then(|| grid_layout(&cm))
            .flatten()
            .filter(|uv| layout_ok(&cm, uv) && chart_stretch(&cm, uv) < GRID_STRETCH);
        if let Some(uv) = uv {
            for &f in &faces {
                mask[f] = false;
            }
            charts.push(finish(mesh, &faces, cm, uv, true));
        }
    }
    charts
}

/// Aplana una isla. None si no hay forma de hacerlo sin solapes (entonces se
/// parte en dos).
fn flatten(mesh: &Mesh, faces: &[usize]) -> Option<Chart> {
    let none = HashSet::new();
    let cm = chart_mesh(mesh, faces, &none);
    let normal: DVec3 = faces.iter().map(|&f| mesh.face_normal_raw(f)).sum::<DVec3>().normalize_or_zero();
    if normal == DVec3::ZERO {
        return None;
    }
    let planar = planar_layout(&cm, normal);
    let planar_ok = layout_ok(&cm, &planar) && !self_overlaps(&cm.tris, &planar);
    let flat = faces.iter().all(|&f| mesh.face_normal(f).dot(normal) > 1.0 - 1e-9);
    let (cm, uv) = if flat && planar_ok {
        (cm, planar)
    } else {
        // Un anillo se abre antes con costuras; si la proyección apenas
        // deforma, se prefiere (sin costura).
        let opened = if cm.is_disk() {
            None
        } else {
            cut_seams(&cm).map(|seams| chart_mesh(mesh, faces, &seams)).filter(|c| c.is_disk())
        };
        let target = opened.as_ref().unwrap_or(&cm);
        let lscm_uv = if target.is_disk() { conformal(target, &planar_layout(target, normal)) } else { None };
        let planar_good = planar_ok && chart_stretch(&cm, &planar) < 1.1;
        match lscm_uv {
            Some(uv) if !planar_good => (opened.unwrap_or(cm), uv),
            _ if planar_ok => (cm, planar),
            _ => return None,
        }
    };
    Some(finish(mesh, faces, cm, uv, false))
}

/// Misma densidad de texel en todas las islas: área UV = área 3D.
fn finish(mesh: &Mesh, faces: &[usize], cm: ChartMesh, mut uv: Vec<DVec2>, grid: bool) -> Chart {
    let area3: f64 = faces.iter().map(|&f| mesh.face_area(f)).sum();
    let area2: f64 = cm.tris.iter().map(|t| signed_area(uv[t[0]], uv[t[1]], uv[t[2]])).sum();
    let k = (area3 / area2.max(1e-300)).sqrt();
    uv.iter_mut().for_each(|p| *p *= k);
    Chart { faces: faces.to_vec(), corners: cm.corners, uv, tris: cm.tris, grid }
}

/// Parte un grupo de caras en dos mitades unidas, creciendo a la vez desde
/// las dos caras más alejadas (en saltos por aristas).
fn bisect(mesh: &Mesh, faces: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let mut by_edge: HashMap<(u32, u32), usize> = HashMap::new();
    for (i, &f) in faces.iter().enumerate() {
        for e in mesh.faces[f].edges() {
            by_edge.insert(e, i);
        }
    }
    let adj: Vec<Vec<usize>> = faces
        .iter()
        .map(|&f| mesh.faces[f].edges().filter_map(|(a, b)| by_edge.get(&(b, a)).copied()).collect())
        .collect();
    let bfs = |from: usize| -> Vec<usize> {
        let mut dist = vec![usize::MAX; faces.len()];
        dist[from] = 0;
        let mut queue = std::collections::VecDeque::from([from]);
        while let Some(i) = queue.pop_front() {
            for &j in &adj[i] {
                if dist[j] == usize::MAX {
                    dist[j] = dist[i] + 1;
                    queue.push_back(j);
                }
            }
        }
        dist
    };
    let farthest = |dist: &[usize]| {
        (0..faces.len()).filter(|&i| dist[i] != usize::MAX).max_by_key(|&i| dist[i]).unwrap_or(0)
    };
    let a = farthest(&bfs(0));
    let b = farthest(&bfs(a));
    let b = if a == b { faces.len() - 1 } else { b };
    let mut side = vec![u8::MAX; faces.len()];
    side[a] = 0;
    side[b] = 1;
    let mut queues = [std::collections::VecDeque::from([a]), std::collections::VecDeque::from([b])];
    while queues.iter().any(|q| !q.is_empty()) {
        for s in 0..2 {
            if let Some(i) = queues[s].pop_front() {
                for &j in &adj[i] {
                    if side[j] == u8::MAX {
                        side[j] = s as u8;
                        queues[s].push_back(j);
                    }
                }
            }
        }
    }
    // Las caras sin conexión con ninguna de las dos van a la primera mitad.
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for (i, &f) in faces.iter().enumerate() {
        if side[i] == 1 {
            right.push(f);
        } else {
            left.push(f);
        }
    }
    (left, right)
}

fn bounds<'a>(points: impl Iterator<Item = &'a DVec2>) -> (DVec2, DVec2) {
    points.fold((DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)), |(lo, hi), p| {
        (lo.min(*p), hi.max(*p))
    })
}

/// Envolvente convexa (cadena monótona de Andrew), en sentido antihorario.
fn convex_hull(mut pts: Vec<DVec2>) -> Vec<DVec2> {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let mut hull: Vec<DVec2> = Vec::with_capacity(pts.len() * 2);
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &DVec2>> =
            if pass == 0 { Box::new(pts.iter()) } else { Box::new(pts.iter().rev()) };
        for &p in iter {
            while hull.len() >= start + 2 {
                let (a, b) = (hull[hull.len() - 2], hull[hull.len() - 1]);
                if (b - a).perp_dot(p - a) <= 0.0 {
                    hull.pop();
                } else {
                    break;
                }
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

/// Gira la isla para que su caja sea la menor posible y la apoya en el
/// origen, apaisada.
fn orient(chart: &mut Chart) {
    let hull = convex_hull(chart.uv.clone());
    let mut best = (f64::INFINITY, DVec2::X);
    for i in 0..hull.len() {
        let e = (hull[(i + 1) % hull.len()] - hull[i]).normalize_or_zero();
        if e == DVec2::ZERO {
            continue;
        }
        let (lo, hi) =
            bounds(hull.iter().map(|p| DVec2::new(p.dot(e), p.perp_dot(e))).collect::<Vec<_>>().iter());
        let area = (hi - lo).x * (hi - lo).y;
        if area < best.0 - 1e-12 {
            best = (area, e);
        }
    }
    let e = best.1;
    for p in chart.uv.iter_mut() {
        *p = DVec2::new(p.dot(e), e.perp_dot(*p));
    }
    let (lo, hi) = bounds(chart.uv.iter());
    if hi.y - lo.y > hi.x - lo.x {
        for p in chart.uv.iter_mut() {
            *p = DVec2::new(p.y, -p.x);
        }
    }
    let (lo, _) = bounds(chart.uv.iter());
    for p in chart.uv.iter_mut() {
        *p -= lo;
    }
}

/// Mapa de bits por filas de palabras de 64 bits.
struct Bitmap {
    w: usize,
    h: usize,
    words: usize,
    bits: Vec<u64>,
}

impl Bitmap {
    fn new(w: usize, h: usize) -> Bitmap {
        let words = w.div_ceil(64).max(1);
        Bitmap { w, h, words, bits: vec![0; words * h] }
    }

    fn set(&mut self, x: usize, y: usize) {
        self.bits[y * self.words + x / 64] |= 1 << (x % 64);
    }

    /// 64 bits de la fila `y` a partir de la columna `x`.
    fn window(&self, x: usize, y: usize) -> u64 {
        let (k, off) = (x / 64, x % 64);
        let row = &self.bits[y * self.words..(y + 1) * self.words];
        let lo = row.get(k).copied().unwrap_or(0) >> off;
        let hi = if off > 0 { row.get(k + 1).copied().unwrap_or(0) << (64 - off) } else { 0 };
        lo | hi
    }

    /// Primera columna del tramo de celdas ocupadas de la fila `r` que
    /// contiene la columna `c` (ocupada).
    fn run_start(&self, r: usize, c: usize) -> usize {
        let row = &self.bits[r * self.words..(r + 1) * self.words];
        let mut k = c / 64;
        // Celdas libres de la palabra por debajo de c.
        let mut free = !row[k] & ((1u64 << (c % 64)) - 1);
        loop {
            if free != 0 {
                return k * 64 + 64 - free.leading_zeros() as usize;
            }
            if k == 0 {
                return 0;
            }
            k -= 1;
            free = !row[k];
        }
    }

    /// None si `shape` cabe en (x, y); si no, cuántas columnas se puede
    /// avanzar sin perder ningún hueco: mientras el tramo de la figura que
    /// choca siga tocando las celdas ocupadas, seguirá chocando.
    fn collision(&self, shape: &Bitmap, x: usize, y: usize, hint: &mut usize) -> Option<usize> {
        // Empieza por la fila que chocó la última vez: al avanzar poco, suele
        // volver a chocar.
        for i in 0..shape.h {
            let r = (*hint + i) % shape.h;
            for k in 0..shape.words {
                let s = shape.bits[r * shape.words + k];
                let hit = if s != 0 { self.window(x + 64 * k, y + r) & s } else { 0 };
                if hit != 0 {
                    *hint = r;
                    let c = 64 * k + hit.trailing_zeros() as usize;
                    let occupied = self.window(x + c, y + r).trailing_ones() as usize;
                    return Some(c - shape.run_start(r, c) + occupied.max(1));
                }
            }
        }
        None
    }

    /// Tramo más largo de celdas ocupadas (`set`) o libres de la fila `y`.
    fn longest_run(&self, y: usize, set: bool) -> usize {
        let (mut best, mut cur, mut x) = (0, 0, 0);
        while x < self.w {
            let mut word = self.window(x, y);
            if !set {
                word = !word;
            }
            let left = (self.w - x).min(64);
            if left < 64 {
                word &= (1u64 << left) - 1;
            }
            if word == u64::MAX {
                cur += 64;
                x += 64;
                continue;
            }
            // Ocupadas al principio de la palabra: continúan el tramo actual.
            let lead = word.trailing_ones() as usize;
            cur += lead;
            best = best.max(cur);
            if lead >= left {
                x += left;
                continue;
            }
            // Resto de la palabra: el tramo más largo dentro de ella.
            let mut rest = word >> lead;
            let mut pos = lead;
            cur = 0;
            while pos < left {
                let zeros = rest.trailing_zeros() as usize;
                if zeros >= left - pos {
                    cur = 0;
                    break;
                }
                rest >>= zeros;
                pos += zeros;
                let ones = (rest.trailing_ones() as usize).min(left - pos);
                cur = ones;
                best = best.max(cur);
                if pos + ones >= left {
                    break;
                }
                rest >>= ones;
                pos += ones;
                cur = 0;
            }
            x += left;
        }
        best.max(cur)
    }

    fn stamp(&mut self, shape: &Bitmap, x: usize, y: usize) {
        for r in 0..shape.h {
            for k in 0..shape.words {
                let s = shape.bits[r * shape.words + k];
                if s == 0 {
                    continue;
                }
                let gx = x + 64 * k;
                let (gk, off) = (gx / 64, gx % 64);
                let row = (y + r) * self.words;
                self.bits[row + gk] |= s << off;
                if off > 0 && gk + 1 < self.words {
                    self.bits[row + gk + 1] |= s >> (64 - off);
                }
            }
        }
    }
}

impl Bitmap {
    fn get(&self, x: usize, y: usize) -> bool {
        self.bits[y * self.words + x / 64] >> (x % 64) & 1 == 1
    }

    /// Marca las columnas [x0, x1) de la fila `y`.
    fn fill(&mut self, y: usize, x0: usize, x1: usize) {
        let row = y * self.words;
        let mut x = x0;
        while x < x1 {
            let (k, off) = (x / 64, x % 64);
            let n = (64 - off).min(x1 - x);
            let mask = if n == 64 { u64::MAX } else { ((1u64 << n) - 1) << off };
            self.bits[row + k] |= mask;
            x += n;
        }
    }

    /// El mapa girado `r` cuartos de vuelta (ver `rotate_cell`).
    fn rotated(&self, r: usize) -> Bitmap {
        if r == 0 {
            return Bitmap { w: self.w, h: self.h, words: self.words, bits: self.bits.clone() };
        }
        let (w, h) = if r % 2 == 1 { (self.h, self.w) } else { (self.w, self.h) };
        let mut out = Bitmap::new(w, h);
        for j in 0..self.h {
            for i in 0..self.w {
                if self.get(i, j) {
                    let (x, y) = match r {
                        1 => (self.h - 1 - j, i),
                        2 => (self.w - 1 - i, self.h - 1 - j),
                        _ => (j, self.w - 1 - i),
                    };
                    out.set(x, y);
                }
            }
        }
        out
    }
}

/// Un punto en celdas de un mapa de `w`×`h` girado `r` cuartos de vuelta
/// (antihorario), con el mapa girado apoyado de nuevo en el origen.
fn rotate_cell(c: DVec2, r: usize, w: usize, h: usize) -> DVec2 {
    let (w, h) = (w as f64, h as f64);
    match r {
        0 => c,
        1 => DVec2::new(h - c.y, c.x),
        2 => DVec2::new(w - c.x, h - c.y),
        _ => DVec2::new(c.y, w - c.x),
    }
}

/// Celdas que toca la isla (puntos en celdas, ya desplazados `pad`),
/// ensanchadas `pad` celdas por cada lado. Cada triángulo se recorre por
/// franjas horizontales: en cada una ocupa un tramo de columnas.
fn rasterize(points: &[DVec2], tris: &[[usize; 3]], pad: usize) -> Bitmap {
    let (_, hi) = bounds(points.iter());
    let (w, h) = ((hi.x.ceil() as usize + pad).max(1), (hi.y.ceil() as usize + pad).max(1));
    let mut bm = Bitmap::new(w, h);
    for t in tris {
        let p = t.map(|i| points[i]);
        let (lo_y, hi_y) = (p[0].y.min(p[1].y).min(p[2].y), p[0].y.max(p[1].y).max(p[2].y));
        let first = lo_y.floor().max(0.0) as usize;
        let last = (hi_y.ceil() as usize).max(first + 1);
        for y in first..last {
            let (y0, y1) = (y as f64, y as f64 + 1.0);
            let (mut x_lo, mut x_hi) = (f64::INFINITY, f64::NEG_INFINITY);
            let mut take = |x: f64| {
                x_lo = x_lo.min(x);
                x_hi = x_hi.max(x);
            };
            for k in 0..3 {
                let (a, b) = (p[k], p[(k + 1) % 3]);
                if (y0..=y1).contains(&a.y) {
                    take(a.x);
                }
                for edge_y in [y0, y1] {
                    if (a.y - edge_y) * (b.y - edge_y) < 0.0 {
                        take(a.x + (b.x - a.x) * (edge_y - a.y) / (b.y - a.y));
                    }
                }
            }
            if x_lo > x_hi {
                continue;
            }
            let x0 = (x_lo.floor().max(0.0) as usize).saturating_sub(pad);
            let x1 = ((x_hi.ceil() as usize).max(x_lo.floor() as usize + 1) + pad).min(w);
            for yy in y.saturating_sub(pad)..(y + pad + 1).min(h) {
                bm.fill(yy, x0, x1);
            }
        }
    }
    bm
}

/// Un trozo de isla: entera o, en una isla en rejilla, sus columnas entre
/// los cortes `from` y `to` (índices en `Packing::cuts`).
#[derive(Clone, Copy)]
struct Piece {
    chart: usize,
    from: usize,
    to: usize,
}

impl Piece {
    fn same(&self, other: &Piece) -> bool {
        (self.chart, self.from, self.to) == (other.chart, other.from, other.to)
    }
}

/// Dónde va cada trozo: giro, celda y tamaño de su mapa sin girar.
struct Placement {
    piece: Piece,
    rot: usize,
    cell: (usize, usize),
    size: (usize, usize),
}

/// La isla en celdas (sin girar, con `pad` alrededor) a `k` celdas por metro.
fn chart_cells(uv: &[DVec2], k: f64, pad: usize) -> Vec<DVec2> {
    uv.iter().map(|p| *p * k + DVec2::splat(pad as f64)).collect()
}

/// ¿Cabe `shape` con su esquina en `cell`?
fn fits(grid: &Bitmap, shape: &Bitmap, cell: (usize, usize)) -> bool {
    cell.0 + shape.w <= grid.w
        && cell.1 + shape.h <= grid.h
        && grid.collision(shape, cell.0, cell.1, &mut 0).is_none()
}

/// Primer hueco de abajo arriba y de izquierda a derecha para `base` en
/// alguno de los giros `rots`: el de techo más bajo (y después el de borde
/// derecho más a la izquierda). `free` es el tramo libre más largo de cada
/// fila: una fila que no lo tiene tan largo como la fila más ancha de la
/// figura se salta entera.
fn find_spot(
    grid: &Bitmap,
    free: &[usize],
    base: &Bitmap,
    rots: &[usize],
) -> Option<(usize, (usize, usize), Bitmap)> {
    let res = grid.w;
    // (techo y borde derecho, giro, celda, figura girada).
    type Best = ((usize, usize), usize, (usize, usize), Bitmap);
    let mut best: Option<Best> = None;
    for &rot in rots {
        let shape = base.rotated(rot);
        if shape.w > res || shape.h > res {
            continue;
        }
        let (widest, need) = (0..shape.h)
            .map(|r| (r, shape.longest_run(r, true)))
            .max_by_key(|&(_, n)| n)
            .unwrap_or((0, 0));
        let mut hint = 0;
        'scan: for y in 0..=res - shape.h {
            // Sin pasar del mejor techo encontrado con otro giro.
            if best.as_ref().is_some_and(|b| (y + shape.h, 0) >= b.0) {
                break;
            }
            if free[y + widest] < need {
                continue;
            }
            let mut x = 0;
            while x + shape.w <= res {
                match grid.collision(&shape, x, y, &mut hint) {
                    Some(skip) => x += skip,
                    None => {
                        let key = (y + shape.h, x + shape.w);
                        if best.as_ref().is_none_or(|b| key < b.0) {
                            best = Some((key, rot, (x, y), shape));
                        }
                        break 'scan;
                    }
                }
            }
        }
    }
    best.map(|(_, rot, cell, shape)| (rot, cell, shape))
}

/// Las islas ya orientadas que se empaquetan en una rejilla de `res` celdas
/// por lado, con `pad` celdas de margen alrededor de cada una.
struct Packing<'a> {
    charts: &'a [Chart],
    /// Posiciones en x de las columnas de cada isla en rejilla (vacío en las
    /// demás): por ahí se pueden partir.
    cuts: Vec<Vec<f64>>,
    heights: Vec<f64>,
    res: usize,
    pad: usize,
}

impl Packing<'_> {
    /// En una isla en rejilla, el hueco más bajo donde cabe un trozo mínimo
    /// (de largo, al menos su alto) y el corte del trozo más largo que cabe
    /// allí: `p.to` si cabe entera, o un corte que deja otro trozo mínimo si
    /// se puede partir (`can_split`). None si no hay sitio así.
    fn split(
        &self,
        p: Piece,
        k: f64,
        grid: &Bitmap,
        free: &[usize],
        rots: &[usize],
        can_split: bool,
    ) -> Option<(usize, usize, (usize, usize))> {
        let cuts = &self.cuts[p.chart];
        if cuts.is_empty() {
            return None;
        }
        let min = self.heights[p.chart];
        let first = (p.from + 1..p.to).find(|&j| cuts[j] - cuts[p.from] >= min).unwrap_or(p.to);
        let last = (p.from + 1..p.to).rev().find(|&j| cuts[p.to] - cuts[j] >= min).unwrap_or(p.from);
        if !can_split || first > last {
            return None;
        }
        let (rot, cell, _) = find_spot(grid, free, &self.shape(Piece { to: first, ..p }, k), rots)?;
        let fits_to = |j: usize| fits(grid, &self.shape(Piece { to: j, ..p }, k).rotated(rot), cell);
        if fits_to(p.to) {
            return Some((p.to, rot, cell));
        }
        // Crecer el trozo desde su esquina solo puede chocar más: búsqueda
        // binaria del corte.
        let (mut lo, mut hi) = (first, last);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if fits_to(mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        Some((lo, rot, cell))
    }

    /// Mapa de bits de un trozo (sin girar) a `k` celdas por metro.
    fn shape(&self, p: Piece, k: f64) -> Bitmap {
        let cuts = &self.cuts[p.chart];
        if cuts.is_empty() {
            let c = &self.charts[p.chart];
            return rasterize(&chart_cells(&c.uv, k, self.pad), &c.tris, self.pad);
        }
        // Un rectángulo lleno, del mismo tamaño que daría `rasterize`.
        let pad = self.pad as f64;
        let w = ((cuts[p.to] - cuts[p.from]) * k + pad).ceil() as usize + self.pad;
        let h = (self.heights[p.chart] * k + pad).ceil() as usize + self.pad;
        let mut bm = Bitmap::new(w.max(1), h.max(1));
        for y in 0..bm.h {
            bm.fill(y, 0, bm.w);
        }
        bm
    }

    /// Los trozos de la isla `c` partida por sus columnas en `parts` de largo
    /// parecido, cada uno al menos de su alto (entera si no se puede).
    fn presplit(&self, c: usize, parts: usize) -> Vec<Piece> {
        let cuts = &self.cuts[c];
        let whole = self.whole(c);
        if parts <= 1 || cuts.len() < 3 {
            return vec![whole];
        }
        let (a, b, min) = (cuts[0], cuts[cuts.len() - 1], self.heights[c]);
        let mut out = Vec::new();
        let mut from = 0;
        for i in 1..parts {
            let target = a + (b - a) * i as f64 / parts as f64;
            let Some(j) = (from + 1..cuts.len() - 1)
                .min_by(|&x, &y| (cuts[x] - target).abs().total_cmp(&(cuts[y] - target).abs()))
            else {
                return vec![whole];
            };
            if cuts[j] - cuts[from] < min || b - cuts[j] < min {
                return vec![whole];
            }
            out.push(Piece { chart: c, from, to: j });
            from = j;
        }
        out.push(Piece { chart: c, from, to: cuts.len() - 1 });
        out
    }

    /// Intenta colocar todos los trozos `start` a la escala `s` (UV por
    /// metro), en ese orden, partiendo como mucho `budget` veces más las islas
    /// en rejilla: cada una pone en el hueco más bajo el trozo más largo que
    /// quepa allí (`split`) y sigue con el resto.
    fn attempt(&self, start: &[Piece], s: f64, budget: usize) -> Option<Vec<Placement>> {
        let res = self.res;
        let mut grid = Bitmap::new(res, res);
        let mut free = vec![res; res];
        let k = s * res as f64;
        let mut out = Vec::new();
        let mut splits = 0;
        let mut queue: std::collections::VecDeque<Piece> = start.iter().copied().collect();
        while let Some(p) = queue.pop_front() {
            let cuts = &self.cuts[p.chart];
            // Un rectángulo solo tiene dos giros distintos.
            let rots: &[usize] = if cuts.is_empty() { &[0, 1, 2, 3] } else { &[0, 1] };
            let (piece, rot, cell, shape) = match find_spot(&grid, &free, &self.shape(p, k), rots) {
                Some((rot, cell, shape)) => (p, rot, cell, shape),
                None => {
                    let (lo, rot, cell) = self.split(p, k, &grid, &free, rots, splits < budget)?;
                    if lo >= p.to {
                        return None;
                    }
                    queue.push_front(Piece { from: lo, ..p });
                    splits += 1;
                    let piece = Piece { to: lo, ..p };
                    (piece, rot, cell, self.shape(piece, k).rotated(rot))
                }
            };
            grid.stamp(&shape, cell.0, cell.1);
            for y in cell.1..cell.1 + shape.h {
                free[y] = grid.longest_run(y, false);
            }
            let size = if rot % 2 == 0 { (shape.w, shape.h) } else { (shape.h, shape.w) };
            out.push(Placement { piece, rot, cell, size });
        }
        Some(out)
    }
}

/// Un estante: franja de `thick` de grueso donde los trozos se ponen uno
/// tras otro desde `origin`: de izquierda a derecha o, si es vertical, de
/// abajo arriba y girados un cuarto de vuelta.
#[derive(Clone, Copy)]
struct Shelf {
    origin: DVec2,
    vertical: bool,
    thick: f64,
    length: f64,
    filled: f64,
}

/// Un trozo colocado en un estante: esquina de su caja (con el margen) y si
/// va girado.
#[derive(Clone, Copy)]
struct Shelved {
    piece: Piece,
    corner: DVec2,
    turned: bool,
}

/// Lo colocado hasta ahora y el hueco libre (x0, y0, x1, y1), que siempre
/// es un rectángulo: cada estante nuevo se lleva una franja de abajo o de la
/// derecha.
#[derive(Clone)]
struct ShelfState {
    free: [f64; 4],
    shelves: Vec<Shelf>,
    out: Vec<Shelved>,
}

impl ShelfState {
    fn put(&mut self, k: usize, piece: Piece, span: f64) {
        let sh = &mut self.shelves[k];
        let at = if sh.vertical { DVec2::new(0.0, sh.filled) } else { DVec2::new(sh.filled, 0.0) };
        self.out.push(Shelved { piece, corner: sh.origin + at, turned: sh.vertical });
        sh.filled += span;
    }
}

impl Packing<'_> {
    fn whole(&self, c: usize) -> Piece {
        Piece { chart: c, from: 0, to: self.cuts[c].len().saturating_sub(1) }
    }

    /// Empaquetado exacto por estantes (sin mapa de bits ni redondeo): las
    /// islas, en el orden dado (de más alta a más baja), van enteras al
    /// primer estante con sitio; si no caben, una isla en rejilla se parte
    /// por la columna que llena el último (trozos de al menos su alto de
    /// largo) y sigue en otro nuevo. Cada estante nuevo se abre abajo o a la
    /// derecha del hueco libre: se prueban las dos cosas (con un tope de
    /// intentos). Cada trozo ocupa su caja más `m`.
    fn shelves(&self, sizes: &[DVec2], order: &[usize], s: f64, m: f64) -> Option<Vec<Shelved>> {
        let mut budget = 2000usize;
        let state = ShelfState { free: [0.0, 0.0, 1.0, 1.0], shelves: Vec::new(), out: Vec::new() };
        let first = self.whole(*order.first()?);
        self.shelve(sizes, order, 0, first, s, m, state, &mut budget).map(|st| st.out)
    }

    /// Coloca desde el trozo `p` de la isla `order[i]` en adelante.
    #[allow(clippy::too_many_arguments)]
    fn shelve(
        &self,
        sizes: &[DVec2],
        order: &[usize],
        mut i: usize,
        mut p: Piece,
        s: f64,
        m: f64,
        mut st: ShelfState,
        budget: &mut usize,
    ) -> Option<ShelfState> {
        const EPS: f64 = 1e-12;
        loop {
            let c = p.chart;
            let cuts = &self.cuts[c];
            let cross = sizes[c].y * s + m;
            let span = |p: Piece| if cuts.is_empty() { sizes[c].x } else { cuts[p.to] - cuts[p.from] } * s + m;
            let fits = |sh: &Shelf| cross <= sh.thick + EPS && span(p) <= sh.length - sh.filled + EPS;
            if let Some(k) = st.shelves.iter().position(fits) {
                st.put(k, p, span(p));
                i += 1;
                match order.get(i) {
                    Some(&c) => p = self.whole(c),
                    None => return Some(st),
                }
                continue;
            }
            if let Some(k) = st.shelves.len().checked_sub(1).filter(|&k| cross <= st.shelves[k].thick + EPS) {
                let room = st.shelves[k].length - st.shelves[k].filled;
                let min = sizes[c].y;
                let cut = (p.from + 1..p.to).rev().find(|&j| {
                    let (a, b) = (cuts[j] - cuts[p.from], cuts[p.to] - cuts[j]);
                    a * s + m <= room + EPS && a >= min && b >= min
                });
                if let Some(j) = cut {
                    st.put(k, Piece { to: j, ..p }, room);
                    p.from = j;
                    continue;
                }
                if st.shelves[k].filled <= EPS {
                    // Ni entero ni partido cabe en un estante vacío.
                    return None;
                }
            }
            // Estante nuevo, abajo o a la derecha del hueco libre (primero a
            // lo largo de su lado más largo).
            *budget = budget.checked_sub(1)?;
            let [x0, y0, x1, y1] = st.free;
            let sides = if x1 - x0 >= y1 - y0 { [false, true] } else { [true, false] };
            for vertical in sides {
                let (length, room) = if vertical { (y1 - y0, x1 - x0) } else { (x1 - x0, y1 - y0) };
                if cross > room + EPS {
                    continue;
                }
                let mut next = st.clone();
                let origin = if vertical { DVec2::new(x1 - cross, y0) } else { DVec2::new(x0, y0) };
                next.shelves.push(Shelf { origin, vertical, thick: cross, length, filled: 0.0 });
                if vertical {
                    next.free[2] -= cross;
                } else {
                    next.free[1] += cross;
                }
                if let Some(done) = self.shelve(sizes, order, i, p, s, m, next, budget) {
                    return Some(done);
                }
            }
            return None;
        }
    }
}

/// Las caras de una isla en rejilla cuyo centro cae entre `a` y `b` (en x),
/// como isla aparte apoyada en x = 0.
fn slice(chart: &Chart, a: f64, b: f64) -> Chart {
    let mut local: HashMap<usize, usize> = HashMap::new();
    let mut out =
        Chart { faces: Vec::new(), corners: Vec::new(), uv: Vec::new(), tris: Vec::new(), grid: true };
    for (i, &f) in chart.faces.iter().enumerate() {
        let c = &chart.corners[i];
        let mid = c.iter().map(|&l| chart.uv[l].x).sum::<f64>() / c.len() as f64;
        if mid < a || mid > b {
            continue;
        }
        let ids: Vec<usize> = c
            .iter()
            .map(|&l| {
                *local.entry(l).or_insert_with(|| {
                    out.uv.push(chart.uv[l] - DVec2::new(a, 0.0));
                    out.uv.len() - 1
                })
            })
            .collect();
        for t in 1..ids.len() - 1 {
            out.tris.push([ids[0], ids[t], ids[t + 1]]);
        }
        out.faces.push(f);
        out.corners.push(ids);
    }
    out
}

/// Coloca las islas en [0, 1] con `margin` entre ellas (y la mitad con el
/// borde), con la mayor escala común que quepa. Las islas en rejilla se
/// pueden partir por columnas para llenar los huecos, como mucho una vez
/// por isla. Devuelve las islas (con los trozos) y la escala en UV por metro.
fn pack(mut charts: Vec<Chart>, margin: f64) -> Result<(Vec<Chart>, f64), String> {
    charts.iter_mut().for_each(orient);
    let areas: Vec<f64> = charts
        .iter()
        .map(|c| c.tris.iter().map(|t| signed_area(c.uv[t[0]], c.uv[t[1]], c.uv[t[2]])).sum())
        .collect();
    let sizes: Vec<DVec2> = charts.iter().map(|c| bounds(c.uv.iter()).1).collect();
    let area: f64 = areas.iter().sum();
    // Lo que no se puede partir tiene que caber entero.
    let longest = charts
        .iter()
        .zip(&sizes)
        .map(|(c, z)| if c.grid { z.y } else { z.x.max(z.y) })
        .fold(0.0, f64::max);
    if area <= 0.0 || longest <= 0.0 {
        return Err("las caras no tienen área".into());
    }
    let cuts: Vec<Vec<f64>> = charts
        .iter()
        .zip(&sizes)
        .map(|(c, z)| {
            if !c.grid {
                return Vec::new();
            }
            let mut xs: Vec<f64> = c.uv.iter().map(|p| p.x).collect();
            xs.sort_by(f64::total_cmp);
            xs.dedup_by(|a, b| (*a - *b).abs() <= z.x * 1e-9);
            xs
        })
        .collect();
    // Unas 1000 celdas por lado, ajustadas para que el margen sea un número
    // entero de celdas (redondearlo hacia arriba separaría más las islas).
    let pad = (margin * 0.5 * 1000.0).ceil() as usize;
    let res = if pad == 0 { 1024 } else { ((2 * pad) as f64 / margin).floor().clamp(512.0, 1024.0) as usize };
    let room = 1.0 - 2.0 * pad as f64 / res as f64;
    if room <= 0.0 {
        return Err(format!("las islas no caben con margin {margin}: bájalo"));
    }
    if std::env::var("UNWRAP_DEBUG").is_ok() {
        let mut v: Vec<String> = sizes
            .iter()
            .zip(&charts)
            .map(|(z, c)| format!("{}{:.2}x{:.2}", if c.grid { "R" } else { "L" }, z.x, z.y))
            .collect();
        v.sort();
        eprintln!("DEBUG tamaños {}", v.join(" "));
    }
    let packing = Packing { charts: &charts, cuts, heights: sizes.iter().map(|z| z.y).collect(), res, pad };
    let budget = charts.iter().filter(|c| c.grid).count();
    // Varios órdenes de colocación (por caja, por lado más largo, por área
    // real, por alto y por perímetro); se queda el que admite más escala.
    let by = |key: &dyn Fn(usize) -> f64| -> Vec<usize> {
        let mut order: Vec<usize> = (0..charts.len()).collect();
        order.sort_by(|&a, &b| key(b).total_cmp(&key(a)).then(a.cmp(&b)));
        order
    };
    let orders = [
        by(&|i| sizes[i].x * sizes[i].y),
        by(&|i| sizes[i].x.max(sizes[i].y)),
        by(&|i| areas[i]),
        by(&|i| sizes[i].y),
        by(&|i| sizes[i].x + sizes[i].y),
    ];
    let top = (room / area.sqrt()).min(room / longest);
    // Además de enteras, las islas en rejilla largas partidas de antemano en
    // dos o tres trozos iguales: el reparto voraz (el trozo más largo que
    // cabe) deja a veces una franja entera donde dos medias encajan junto a
    // otras islas (el lateral de un cilindro junto a sus tapas).
    let parts_of = |k: usize, c: usize| -> usize {
        if !charts[c].grid || sizes[c].y <= 0.0 {
            return 1;
        }
        k.min((sizes[c].x / sizes[c].y).floor() as usize).max(1)
    };
    let mut starts: Vec<Vec<Piece>> = Vec::new();
    for k in 1..=3 {
        // Partidas, solo con los dos primeros órdenes (por caja y por lado).
        for order in orders.iter().take(if k == 1 { orders.len() } else { 2 }) {
            let start: Vec<Piece> = order.iter().flat_map(|&c| packing.presplit(c, parts_of(k, c))).collect();
            if !starts.iter().any(|s| s.iter().zip(&start).all(|(a, b)| a.same(b)) && s.len() == start.len()) {
                starts.push(start);
            }
        }
    }
    let mut best: Option<(f64, Vec<Placement>)> = None;
    for start in &starts {
        let attempt = |s: f64| packing.attempt(start, s, budget);
        let (mut lo, mut hi) = match &best {
            // Solo interesa si mejora la escala ya conseguida.
            Some((s, _)) => {
                let s = *s * 1.01;
                if s > top {
                    continue;
                }
                match attempt(s) {
                    Some(p) => {
                        best = Some((s, p));
                        (s, top)
                    }
                    None => continue,
                }
            }
            // Baja desde la cota hasta que quepa.
            None => {
                let mut s = top;
                loop {
                    if let Some(p) = attempt(s) {
                        best = Some((s, p));
                        break;
                    }
                    s *= 0.88;
                    if s < top * 1e-4 {
                        return Err(format!("las islas no caben con margin {margin}: bájalo"));
                    }
                }
                (s, (s / 0.88).min(top))
            }
        };
        while hi - lo > hi * 0.003 {
            let mid = (lo + hi) * 0.5;
            match attempt(mid) {
                Some(p) => {
                    lo = mid;
                    best = Some((mid, p));
                }
                None => hi = mid,
            }
        }
    }
    // Por estantes, de más alta a más baja: con islas rectangulares suele
    // llenar más que el mapa de bits.
    let m = 2.0 * pad as f64 / res as f64;
    let tall = by(&|i| sizes[i].y + sizes[i].x * 1e-9);
    let shelf = |s: f64| packing.shelves(&sizes, &tall, s, m);
    // Desde un poco por debajo del mapa de bits: casi a la par, gana lo que
    // tenga menos trozos (menos costuras).
    let mut shelved: Option<(f64, Vec<Shelved>)> = None;
    let bitmap = best.as_ref().map_or((0.0, usize::MAX), |b| (b.0, b.1.len()));
    let (mut lo, mut hi) = (bitmap.0 * 0.99, top);
    if let Some(p) = shelf(lo) {
        shelved = Some((lo, p));
        while hi - lo > hi * 0.002 {
            let mid = (lo + hi) * 0.5;
            match shelf(mid) {
                Some(p) => {
                    lo = mid;
                    shelved = Some((mid, p));
                }
                None => hi = mid,
            }
        }
    }
    shelved = shelved.filter(|(s, p)| *s > bitmap.0 || (*s >= bitmap.0 * 0.99 && p.len() < bitmap.1));
    let piece_of =|Piece { chart, from, to }: Piece| -> Chart {
        let cuts = &packing.cuts[chart];
        if cuts.is_empty() || (from == 0 && to + 1 == cuts.len()) {
            let c = &charts[chart];
            Chart {
                faces: c.faces.clone(),
                corners: c.corners.clone(),
                uv: c.uv.clone(),
                tris: c.tris.clone(),
                grid: c.grid,
            }
        } else {
            slice(&charts[chart], cuts[from], cuts[to])
        }
    };
    let mut out = Vec::new();
    if std::env::var("UNWRAP_DEBUG").is_ok() {
        eprintln!("DEBUG mapa de bits {:.4} estantes {:?}", best.as_ref().map_or(0.0, |b| b.0), shelved.as_ref().map(|b| b.0));
    }
    let s = if let Some((s, places)) = shelved {
        for Shelved { piece: p, corner, turned } in places {
            let mut piece = piece_of(p);
            let (h, at) = (sizes[p.chart].y, corner + DVec2::splat(m * 0.5));
            for q in piece.uv.iter_mut() {
                // Girado: un cuarto de vuelta antihorario, apoyado de nuevo.
                let r = if turned { DVec2::new(h - q.y, q.x) } else { *q };
                *q = r * s + at;
            }
            out.push(piece);
        }
        s
    } else {
        let Some((s, places)) = best else {
            return Err(format!("las islas no caben con margin {margin}: bájalo"));
        };
        let k = s * res as f64;
        for place in places {
            let mut piece = piece_of(place.piece);
            let cell = DVec2::new(place.cell.0 as f64, place.cell.1 as f64);
            piece.uv = chart_cells(&piece.uv, k, pad)
                .into_iter()
                .map(|c| (rotate_cell(c, place.rot, place.size.0, place.size.1) + cell) / res as f64)
                .collect();
            out.push(piece);
        }
        s
    };
    if std::env::var("UNWRAP_DEBUG").is_ok() {
        let m = pad as f64 * 2.0 / res as f64;
        let (mut real, mut padded) = (0.0, 0.0);
        for c in &out {
            let (lo, hi) = bounds(c.uv.iter());
            let z = hi - lo;
            real += c.tris.iter().map(|t| signed_area(c.uv[t[0]], c.uv[t[1]], c.uv[t[2]]).abs()).sum::<f64>();
            padded += (z.x + m) * (z.y + m);
        }
        eprintln!(
            "DEBUG islas {} real {:.3} con margen {:.3} (cuadrado {:.3})",
            out.len(),
            real,
            padded,
            (1.0 + m) * (1.0 + m)
        );
    }
    Ok((out, s))
}

/// Islas repartidas por normales (`grow_charts`) y aplanadas; las que no se
/// pueden aplanar sin solapes se parten en dos.
fn normal_charts(mesh: &Mesh, mask: &[bool], angle: f64) -> Vec<Chart> {
    let mut charts = Vec::new();
    let mut pending = grow_charts(mesh, mask, angle);
    while let Some(faces) = pending.pop() {
        match flatten(mesh, &faces) {
            Some(c) => charts.push(c),
            // Sin forma de aplanarla entera: en dos mitades.
            None if faces.len() > 1 => {
                let (a, b) = bisect(mesh, &faces);
                if a.is_empty() || b.is_empty() {
                    charts.extend(faces.iter().filter_map(|&f| flatten(mesh, &[f])));
                } else {
                    pending.push(a);
                    pending.push(b);
                }
            }
            None => {}
        }
    }
    charts
}

pub fn unwrap(mesh: &mut Mesh, mask: &[bool], angle: f64, margin: f64) -> Result<usize, String> {
    if !(1.0..=90.0).contains(&angle) {
        return Err("angle va de 1 a 90 grados".into());
    }
    if !(0.0..0.25).contains(&margin) {
        return Err("margin va de 0 a 0.25".into());
    }
    // Cuánto crecen los rectángulos de las rejillas (deformación media
    // estimada y largo máximo) cambia cómo encajan, y el empaquetado no es
    // monótono: se prueban varios repartos y se queda el que más ocupa (el
    // primero, que deforma menos, si casi empatan). Sin tope de largo salen
    // bandas enteras que el empaquetado por estantes parte a su medida.
    let mut best: Option<(f64, Vec<Chart>)> = None;
    for (grow, size) in [(1.06, 0.75), (1.06, 0.5), (1.06, 100.0), (1.1, 0.75), (1.1, 0.5), (1.1, 100.0)] {
        let mut rest = mask.to_vec();
        let mut charts = grid_charts(mesh, &mut rest, angle, grow, size);
        let grids = charts.len();
        charts.extend(normal_charts(mesh, &rest, angle));
        if charts.is_empty() {
            return Err("ninguna cara seleccionada tiene área".into());
        }
        let (charts, s) = pack(charts, margin)?;
        let area: f64 = charts.iter().flat_map(|c| c.faces.iter()).map(|&f| mesh.face_area(f)).sum();
        let coverage = s * s * area;
        if std::env::var("UNWRAP_DEBUG").is_ok() {
            eprintln!("DEBUG variante {grow} {size}: {} islas, {:.1}%", charts.len(), coverage * 100.0);
        }
        if best.as_ref().is_none_or(|b| coverage > b.0 * 1.02) {
            best = Some((coverage, charts));
        }
        if grids == 0 {
            break;
        }
    }
    let (_, charts) = best.ok_or("ninguna cara seleccionada tiene área")?;
    for chart in &charts {
        for (i, &f) in chart.faces.iter().enumerate() {
            mesh.faces[f].uv = chart.corners[i].iter().map(|&l| chart.uv[l]).collect();
        }
    }
    Ok(charts.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_runs_and_rotation() {
        let mut bm = Bitmap::new(130, 3);
        bm.fill(0, 3, 10);
        bm.fill(0, 60, 129);
        bm.fill(1, 0, 130);
        assert_eq!(bm.longest_run(0, true), 69);
        assert_eq!(bm.longest_run(0, false), 50);
        assert_eq!(bm.longest_run(1, true), 130);
        assert_eq!(bm.longest_run(2, false), 130);
        assert_eq!(bm.run_start(0, 100), 60);
        // Girar cuatro veces deja el mapa igual.
        let r = bm.rotated(1).rotated(1).rotated(1).rotated(1);
        assert_eq!((r.w, r.h, r.bits), (bm.w, bm.h, bm.bits.clone()));
        let r1 = bm.rotated(1);
        assert_eq!((r1.w, r1.h), (3, 130));
        assert!(r1.get(2, 5) && !r1.get(2, 1));
    }
}
