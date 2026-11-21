//! Pesos `voxel`, a partir de la «geodesic voxel binding» de Dionne y de Lasa
//! (2013): la malla se convierte en un volumen de vóxeles (sus superficies y
//! lo que encierran, así que las piezas que se atraviesan forman un solo
//! sólido), cada vóxel toma como fuente de calor el hueso más cercano por
//! dentro del volumen (distancia geodésica, que rodea los huecos en vez de
//! mirar si se ve) y el calor se difunde por el volumen como en `heat` por la
//! superficie: (L + M·H) w = M·H·p. Los pesos de cada vértice se interpolan
//! de los vóxeles que lo rodean, así que dependen solo de dónde está: dos
//! piezas que se cruzan (la manga dentro del brazo) se mueven igual.
//!
//! Para que dos piezas que solo se acercan (un brazo a un centímetro del
//! costado) no se unan por los vóxeles de superficie que comparten, el
//! volumen es un grafo: un vóxel cuyo centro está dentro de alguna pieza
//! cerrada es un nodo de esas piezas (y de las que pasan por él); uno de
//! superficie con el centro fuera de todas se parte en un nodo por pieza.
//! Dos nodos vecinos se unen si comparten alguna pieza. Lo encerrado por
//! piezas abiertas (o entre varias) une con todo lo que toca.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use glam::DVec3;

use super::{closest_on_triangle, components, segment_distance, solve, Sparse};

/// Vóxeles en el lado más largo de la malla.
const RESOLUTION: f64 = 160.0;
/// Celdas de la rejilla como mucho (con la capa vacía de alrededor).
const MAX_CELLS: f64 = 12.0e6;
const EMPTY: u32 = u32::MAX;

/// Volumen de la malla en una rejilla regular, como grafo de nodos.
pub(super) struct Voxels {
    origin: DVec3,
    /// Lado de un vóxel.
    pub size: f64,
    dims: [usize; 3],
    /// Primer nodo de cada celda (`EMPTY` si está vacía); los de una celda van seguidos.
    first: Vec<u32>,
    /// Celda de cada nodo.
    cell: Vec<u32>,
    /// Piezas de cada nodo (`sets[set_start[k]..set_start[k + 1]]`, ordenadas;
    /// ninguna: une con todo).
    set_start: Vec<u32>,
    sets: Vec<u32>,
    /// Pieza de cada vértice de la malla.
    piece: Vec<u32>,
}

impl Voxels {
    /// Rellena la rejilla con los triángulos (`tris`, índices en `positions`):
    /// las celdas cuyo centro está a menos de medio vóxel de alguno (una capa
    /// sin huecos por la que no se cuela el relleno) y las que no se alcanzan
    /// desde fuera.
    pub fn new(positions: &[DVec3], tris: &[[u32; 3]]) -> Option<Voxels> {
        let mut lo = DVec3::splat(f64::MAX);
        let mut hi = DVec3::splat(f64::MIN);
        for t in tris {
            for &v in t {
                lo = lo.min(positions[v as usize]);
                hi = hi.max(positions[v as usize]);
            }
        }
        if tris.is_empty() || !(hi - lo).max_element().is_finite() {
            return None;
        }
        let ext = hi - lo;
        let mut size = (ext.max_element() / RESOLUTION).max(1e-6);
        let cells = |size: f64| ext.to_array().map(|e| (e / size).ceil() as usize + 3);
        let count = |d: [usize; 3]| d[0] as f64 * d[1] as f64 * d[2] as f64;
        if count(cells(size)) > MAX_CELLS {
            size *= (count(cells(size)) / MAX_CELLS).cbrt();
        }
        let dims = cells(size);
        // Una capa vacía alrededor, para que el relleno de fuera dé la vuelta
        // y los vecinos de un nodo no se salgan de la rejilla.
        let origin = lo - DVec3::splat(size * 1.5);
        let index = |c: [usize; 3]| (c[2] * dims[1] + c[1]) * dims[0] + c[0];
        let center = |c: [usize; 3]| origin + (DVec3::new(c[0] as f64, c[1] as f64, c[2] as f64) + 0.5) * size;
        let total = dims[0] * dims[1] * dims[2];

        // Piezas (vértices unidos por caras) y cuáles son cerradas: cada
        // arista en dos triángulos.
        let faces: Vec<Vec<u32>> = tris.iter().map(|t| t.to_vec()).collect();
        let roots = components(positions.len(), &faces);
        let mut ids = std::collections::HashMap::new();
        let piece: Vec<u32> = roots
            .iter()
            .map(|r| {
                let n = ids.len() as u32;
                *ids.entry(*r).or_insert(n)
            })
            .collect();
        let mut closed = vec![true; ids.len()];
        let mut edges: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::new();
        for t in tris {
            for k in 0..3 {
                *edges.entry(crate::mesh::edge_key(t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        for ((a, _), c) in edges {
            if c != 2 {
                closed[piece[a as usize] as usize] = false;
            }
        }

        // Superficie: (celda, pieza) de cada celda a menos de medio vóxel de un triángulo.
        let mut band: Vec<(u32, u32)> = Vec::new();
        let mut state = vec![0u8; total]; // 0 = sin ver, 1 = superficie, 2 = fuera
        let half = size * 0.5 * (1.0 + 1e-9);
        let range = |a: DVec3, b: DVec3| {
            let first = ((a - origin) / size - 0.5).ceil().max(DVec3::ZERO).as_uvec3();
            let last = ((b - origin) / size - 0.5).floor().as_uvec3();
            (first, last.min(glam::UVec3::new(dims[0] as u32 - 1, dims[1] as u32 - 1, dims[2] as u32 - 1)))
        };
        for t in tris {
            let pts = t.map(|v| positions[v as usize]);
            let p = piece[t[0] as usize];
            let (first, last) = range(pts[0].min(pts[1]).min(pts[2]) - half, pts[0].max(pts[1]).max(pts[2]) + half);
            for z in first.z..=last.z {
                for y in first.y..=last.y {
                    for x in first.x..=last.x {
                        let c = [x as usize, y as usize, z as usize];
                        let q = center(c);
                        let w = closest_on_triangle(q, pts);
                        if (pts[0] * w[0] + pts[1] * w[1] + pts[2] * w[2] - q).length() <= half {
                            state[index(c)] = 1;
                            band.push((index(c) as u32, p));
                        }
                    }
                }
            }
        }
        band.sort_unstable();
        band.dedup();
        // Lo que se alcanza desde la esquina sin cruzar la superficie, fuera.
        let mut stack = vec![[0usize; 3]];
        state[0] = 2;
        while let Some(c) = stack.pop() {
            for n in neighbors6(c, dims) {
                let i = index(n);
                if state[i] == 0 {
                    state[i] = 2;
                    stack.push(n);
                }
            }
        }

        // Dentro de qué piezas cerradas está el centro de cada celda: número
        // de giro por pieza a lo largo de cada fila en X (con las filas
        // movidas un poco para no pasar justo por aristas y vértices).
        let jitter = DVec3::new(0.0, 1.234_567e-4, 2.345_671e-4) * size;
        let mut rows: Vec<Vec<(f64, u32, i32)>> = vec![Vec::new(); dims[1] * dims[2]];
        for t in tris.iter().filter(|t| closed[piece[t[0] as usize] as usize]) {
            let pts = t.map(|v| positions[v as usize]);
            let n = (pts[1] - pts[0]).cross(pts[2] - pts[0]);
            if n.x.abs() < 1e-30 {
                continue;
            }
            let (first, last) = range(pts[0].min(pts[1]).min(pts[2]) - jitter, pts[0].max(pts[1]).max(pts[2]) - jitter);
            for z in first.z..=last.z {
                for y in first.y..=last.y {
                    let q = center([0, y as usize, z as usize]) + jitter;
                    // Baricéntricas del punto (y, z) en la proyección del triángulo.
                    let e = |a: DVec3, b: DVec3| (b.y - a.y) * (q.z - a.z) - (b.z - a.z) * (q.y - a.y);
                    let w = [e(pts[1], pts[2]), e(pts[2], pts[0]), e(pts[0], pts[1])];
                    if w.iter().all(|x| *x >= 0.0) || w.iter().all(|x| *x <= 0.0) {
                        let s: f64 = w.iter().sum();
                        if s.abs() < 1e-300 {
                            continue;
                        }
                        let x = (pts[0].x * w[0] + pts[1].x * w[1] + pts[2].x * w[2]) / s;
                        let sign = if n.x > 0.0 { -1 } else { 1 };
                        rows[z as usize * dims[1] + y as usize].push((x, piece[t[0] as usize], sign));
                    }
                }
            }
        }

        // Nodos de cada celda sólida.
        let mut out = Voxels {
            origin,
            size,
            dims,
            first: vec![EMPTY; total],
            cell: Vec::new(),
            set_start: vec![0],
            sets: Vec::new(),
            piece,
        };
        let mut bands = band.iter().peekable();
        let mut winding: Vec<(u32, i32)> = Vec::new();
        let mut inside: Vec<u32> = Vec::new();
        let mut here: Vec<u32> = Vec::new();
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                let row = &mut rows[z * dims[1] + y];
                row.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut next = 0;
                winding.clear();
                for x in 0..dims[0] {
                    let i = index([x, y, z]);
                    let cx = center([x, y, z]).x;
                    while next < row.len() && row[next].0 < cx {
                        let (_, p, s) = row[next];
                        match winding.iter_mut().find(|e| e.0 == p) {
                            Some(e) => e.1 += s,
                            None => winding.push((p, s)),
                        }
                        next += 1;
                    }
                    here.clear();
                    while let Some(&&(c, p)) = bands.peek() {
                        if c as usize != i {
                            break;
                        }
                        here.push(p);
                        bands.next();
                    }
                    if state[i] == 2 {
                        continue;
                    }
                    inside.clear();
                    inside.extend(winding.iter().filter(|e| e.1 != 0).map(|e| e.0));
                    out.first[i] = out.cell.len() as u32;
                    if inside.is_empty() && !here.is_empty() {
                        // Superficie fuera de toda pieza cerrada: un nodo por pieza.
                        for &p in &here {
                            out.cell.push(i as u32);
                            out.sets.push(p);
                            out.set_start.push(out.sets.len() as u32);
                        }
                    } else {
                        inside.extend(&here);
                        inside.sort_unstable();
                        inside.dedup();
                        out.cell.push(i as u32);
                        out.sets.extend(&inside);
                        out.set_start.push(out.sets.len() as u32);
                    }
                }
            }
        }
        Some(out)
    }

    /// Nodos.
    pub fn len(&self) -> usize {
        self.cell.len()
    }

    fn coords(&self, cell: usize) -> [usize; 3] {
        let [nx, ny, _] = self.dims;
        [cell % nx, (cell / nx) % ny, cell / (nx * ny)]
    }

    fn index(&self, c: [usize; 3]) -> usize {
        (c[2] * self.dims[1] + c[1]) * self.dims[0] + c[0]
    }

    fn center(&self, node: usize) -> DVec3 {
        let c = self.coords(self.cell[node] as usize);
        self.origin + (DVec3::new(c[0] as f64, c[1] as f64, c[2] as f64) + 0.5) * self.size
    }

    fn set(&self, node: usize) -> &[u32] {
        &self.sets[self.set_start[node] as usize..self.set_start[node + 1] as usize]
    }

    /// Nodos de una celda.
    fn nodes(&self, cell: usize) -> std::ops::Range<usize> {
        let first = self.first[cell];
        if first == EMPTY {
            return 0..0;
        }
        let first = first as usize;
        let mut end = first + 1;
        while end < self.cell.len() && self.cell[end] as usize == cell {
            end += 1;
        }
        first..end
    }

    /// Si dos nodos vecinos se unen: comparten alguna pieza o uno no tiene ninguna.
    fn joined(&self, a: usize, b: usize) -> bool {
        let (sa, sb) = (self.set(a), self.set(b));
        if sa.is_empty() || sb.is_empty() {
            return true;
        }
        let (mut i, mut j) = (0, 0);
        while i < sa.len() && j < sb.len() {
            match sa[i].cmp(&sb[j]) {
                std::cmp::Ordering::Equal => return true,
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
            }
        }
        false
    }

    /// Nodos unidos a `node` en las celdas vecinas: por cara (`full` falso)
    /// o también por arista y vértice, con el número de ejes que cambian.
    fn neighbors(&self, node: usize, full: bool, mut f: impl FnMut(usize, usize)) {
        let c = self.coords(self.cell[node] as usize);
        for dz in -1i64..=1 {
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let k = (dx.abs() + dy.abs() + dz.abs()) as usize;
                    if k == 0 || (!full && k > 1) {
                        continue;
                    }
                    // Los nodos nunca están en la capa de fuera: no se sale.
                    let m = [c[0] as i64 + dx, c[1] as i64 + dy, c[2] as i64 + dz].map(|x| x as usize);
                    for u in self.nodes(self.index(m)) {
                        if self.joined(node, u) {
                            f(u, k);
                        }
                    }
                }
            }
        }
    }

    /// Grupos de nodos unidos (por cara).
    fn components(&self) -> (Vec<u32>, usize) {
        let mut comp = vec![EMPTY; self.len()];
        let mut count = 0;
        let mut stack = Vec::new();
        for s in 0..self.len() {
            if comp[s] != EMPTY {
                continue;
            }
            comp[s] = count as u32;
            stack.push(s);
            while let Some(v) = stack.pop() {
                self.neighbors(v, false, |u, _| {
                    if comp[u] == EMPTY {
                        comp[u] = count as u32;
                        stack.push(u);
                    }
                });
            }
            count += 1;
        }
        (comp, count)
    }

    /// Distancia geodésica (por dentro del volumen, con pasos a los 26
    /// vecinos) al hueso más cercano de cada nodo, y cuál es. Cada hueso
    /// empieza en los nodos de cada grupo más cercanos a su segmento (los
    /// que atraviesa, si está dentro), con su distancia en línea recta.
    fn geodesic(&self, seg: &[(DVec3, DVec3)]) -> Vec<(f64, u16)> {
        let n = self.len();
        let (comp, groups) = self.components();
        let centers: Vec<DVec3> = (0..n).map(|v| self.center(v)).collect();
        let mut best = vec![(f64::INFINITY, 0u16); n];
        let mut heap: BinaryHeap<Reverse<(u64, u32, u16)>> = BinaryHeap::new();
        // Distancia de cada grupo a cada hueso.
        let mut closest = vec![vec![f64::INFINITY; groups]; seg.len()];
        for (b, &(a, t)) in seg.iter().enumerate() {
            for v in 0..n {
                let c = &mut closest[b][comp[v] as usize];
                *c = c.min(segment_distance(centers[v], a, t).0);
            }
        }
        // Un hueso empieza en los grupos que atraviesa (o, si no atraviesa
        // ninguno, en el más cercano); un grupo sin huesos, en todos.
        let reach = self.size;
        let mut starts = vec![vec![false; groups]; seg.len()];
        let mut boned = vec![false; groups];
        for b in 0..seg.len() {
            let near = closest[b].iter().copied().fold(f64::INFINITY, f64::min);
            for g in 0..groups {
                if closest[b][g] <= reach.max(near) {
                    starts[b][g] = true;
                    boned[g] = true;
                }
            }
        }
        for g in (0..groups).filter(|&g| !boned[g]) {
            for s in &mut starts {
                s[g] = true;
            }
        }
        for (b, &(a, t)) in seg.iter().enumerate() {
            for v in 0..n {
                let g = comp[v] as usize;
                if !starts[b][g] {
                    continue;
                }
                let d = segment_distance(centers[v], a, t).0;
                if d <= closest[b][g] + self.size && d < best[v].0 {
                    best[v] = (d, b as u16);
                    heap.push(Reverse((d.to_bits(), v as u32, b as u16)));
                }
            }
        }
        let step = [1.0, 2f64.sqrt(), 3f64.sqrt()].map(|s| s * self.size);
        while let Some(Reverse((bits, v, b))) = heap.pop() {
            let d = f64::from_bits(bits);
            let v = v as usize;
            if d > best[v].0 || best[v].1 != b {
                continue;
            }
            self.neighbors(v, true, |u, k| {
                let nd = d + step[k - 1];
                if nd < best[u].0 {
                    best[u] = (nd, b);
                    heap.push(Reverse((nd.to_bits(), u as u32, b)));
                }
            });
        }
        best
    }

    /// Pesos de cada hueso en cada nodo: el calor que llega desde el hueso
    /// más cercano de cada uno (H = 1 / distancia²) difundido por el volumen.
    pub fn weights(&self, seg: &[(DVec3, DVec3)]) -> Vec<Vec<f64>> {
        let n = self.len();
        let nearest = self.geodesic(seg);
        // Laplaciano de la rejilla y masas, divididos por el lado: aristas de
        // peso 1 y fuente (lado / distancia)², como `heat` en la superficie.
        let mut a = Sparse { start: vec![0], cols: Vec::new(), vals: Vec::new(), diag: vec![0.0; n] };
        let mut screen = vec![0.0; n];
        let mut row: Vec<u32> = Vec::new();
        for v in 0..n {
            row.clear();
            self.neighbors(v, false, |u, _| row.push(u as u32));
            row.sort_unstable();
            screen[v] = (self.size / nearest[v].0.max(self.size * 0.5)).powi(2);
            a.diag[v] = row.len() as f64 + screen[v];
            a.vals.extend(std::iter::repeat_n(-1.0, row.len()));
            a.cols.extend(&row);
            a.start.push(a.cols.len());
        }
        let fixed = vec![false; n];
        let mut out = vec![vec![0.0; n]; seg.len()];
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(seg.len()).max(1);
        let chunk = seg.len().div_ceil(threads);
        std::thread::scope(|scope| {
            for (c, out) in out.chunks_mut(chunk).enumerate() {
                let (a, nearest, screen, fixed) = (&a, &nearest, &screen, &fixed);
                scope.spawn(move || {
                    for (k, x) in out.iter_mut().enumerate() {
                        let b = (c * chunk + k) as u16;
                        let mut rhs = vec![0.0; n];
                        for v in 0..n {
                            if nearest[v].1 == b {
                                rhs[v] = screen[v];
                                x[v] = 1.0;
                            }
                        }
                        solve(a, &rhs, x, fixed, 1e-5);
                    }
                });
            }
        });
        out
    }

    /// Nodo de la pieza `p` (o que une con todo) en una celda.
    fn node_of(&self, cell: usize, p: u32) -> Option<usize> {
        self.nodes(cell).find(|&k| {
            let s = self.set(k);
            s.is_empty() || s.binary_search(&p).is_ok()
        })
    }

    /// Nodos alrededor del vértice `v` (en `p`) con su parte de la
    /// interpolación trilineal (solo los de su pieza, renormalizada) o, si no
    /// hay ninguno, el más cercano de las celdas vecinas.
    pub fn sample(&self, v: usize, p: DVec3) -> Vec<(usize, f64)> {
        let piece = self.piece[v];
        let u = (p - self.origin) / self.size - 0.5;
        let base = u.floor();
        let f = u - base;
        let inside = |c: DVec3| c.min_element() >= 0.0 && (0..3).all(|i| c[i] < self.dims[i] as f64);
        let cell = |c: DVec3| self.index(c.as_uvec3().to_array().map(|x| x as usize));
        let mut out = Vec::with_capacity(8);
        for k in 0..8 {
            let o = DVec3::new((k & 1) as f64, ((k >> 1) & 1) as f64, ((k >> 2) & 1) as f64);
            let c = base + o;
            if !inside(c) {
                continue;
            }
            let w = (0..3).map(|i| if o[i] > 0.0 { f[i] } else { 1.0 - f[i] }).product::<f64>();
            if let Some(node) = self.node_of(cell(c), piece).filter(|_| w > 0.0) {
                out.push((node, w));
            }
        }
        if out.is_empty() {
            // Vecinos hasta dos celdas más allá.
            let c = (u + 0.5).floor();
            let mut found: Option<(f64, usize)> = None;
            for dz in -2i64..=2 {
                for dy in -2i64..=2 {
                    for dx in -2i64..=2 {
                        let m = c + DVec3::new(dx as f64, dy as f64, dz as f64);
                        if !inside(m) {
                            continue;
                        }
                        if let Some(node) = self.node_of(cell(m), piece) {
                            let d = (self.center(node) - p).length_squared();
                            if found.is_none_or(|(e, _)| d < e) {
                                found = Some((d, node));
                            }
                        }
                    }
                }
            }
            out.extend(found.map(|(_, v)| (v, 1.0)));
        }
        let total: f64 = out.iter().map(|e| e.1).sum();
        for e in &mut out {
            e.1 /= total;
        }
        out
    }
}

/// Celdas vecinas por cara dentro de la rejilla.
fn neighbors6(c: [usize; 3], dims: [usize; 3]) -> impl Iterator<Item = [usize; 3]> {
    (0..6).filter_map(move |k| {
        let axis = k / 2;
        let mut n = c;
        if k % 2 == 0 {
            n[axis] = n[axis].checked_sub(1)?;
        } else {
            n[axis] += 1;
            if n[axis] >= dims[axis] {
                return None;
            }
        }
        Some(n)
    })
}
