//! Pesos de los vértices respecto a los huesos de un esqueleto y deformación
//! de la malla (skinning lineal, el de glTF y los motores).
//!
//! Los pesos `heat` siguen a Baran y Popović (Pinocchio, 2007) como el
//! «Automatic Weights» de Blender: cada hueso emite calor hacia los vértices
//! para los que es el más cercano y visible (el segmento que los une no
//! atraviesa la malla) y el calor se difunde por la superficie resolviendo
//! (L + M·H) w = M·H·p con el laplaciano de cotangentes L, las áreas M de los
//! vértices y H = 1 / distancia². Así un brazo pegado al cuerpo no se lleva
//! los vértices del costado, y las articulaciones se doblan con suavidad.
//! Las piezas sueltas que se tocan se unen con aristas virtuales (`bridges`)
//! donde los dos lados reciben calor del mismo hueso, para que una costura
//! entre piezas no se abra al doblarla. Los pesos `voxel` (en `voxel`)
//! difunden el calor por el volumen en vez de por la superficie.

mod voxel;

use std::collections::HashMap;

use glam::{DMat4, DVec3};
use modeleasy_core::{Skeleton, WeightMode};

use crate::bvh::Bvh;
use crate::mesh::Mesh;
use crate::select::select_required;

/// Huesos que influyen como mucho en cada vértice (glTF: JOINTS_0 y JOINTS_1).
pub const INFLUENCES: usize = 8;
/// Los que se calculan (heat, voxel, rigid, pintados): los que leen todos los
/// motores (JOINTS_0). Solo los importados pasan de 4.
pub const AUTO_INFLUENCES: usize = 4;
/// Pesos menores que este (tras normalizar) se descartan.
const MIN_WEIGHT: f32 = 0.01;

/// Pesos de cada vértice de la malla (en el orden de `Mesh::positions`):
/// hasta 8 huesos (4 salvo con pesos importados) (índices en `Skeleton::rig`: los del esqueleto y después
/// los segmentos de giro) con pesos que suman 1, de
/// mayor a menor; los huecos libres llevan peso 0.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skin {
    pub joints: Vec<[u16; INFLUENCES]>,
    pub weights: Vec<[f32; INFLUENCES]>,
    /// Vértices de la malla que lleva cada hueso con algún peso.
    pub bone_vertices: Vec<usize>,
    /// Vértices que ningún hueso veía (sus pesos salen solo de la difusión).
    pub hidden: usize,
    /// Lado de los vóxeles con `weights: voxel` (0 en los demás modos).
    pub voxel: f64,
    /// Vértices con pesos pintados a mano (`Skeleton::paint`).
    pub painted: usize,
    pub seconds: f64,
}

impl Skin {
    /// Algún vértice tiene más de 4 huesos (necesita JOINTS_1).
    pub fn wide(&self) -> bool {
        self.weights.iter().any(|w| w[4..].iter().any(|x| *x > 0.0))
    }

    /// Influencias (hueso, peso) de un vértice.
    pub fn influences(&self, v: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        (0..INFLUENCES)
            .map(move |k| (self.joints[v][k] as usize, self.weights[v][k]))
            .filter(|(_, w)| *w > 0.0)
    }
}

/// Peso del hueso `name` (con sus segmentos de giro) en cada vértice.
pub fn bone_weights(skeleton: &Skeleton, skin: &Skin, name: &str) -> Option<Vec<f32>> {
    let b = skeleton.bone_index(name)?;
    let twists = skeleton.twist_segments();
    let count = skeleton.bones.len();
    let owner = |j: usize| if j < count { j } else { twists.get(j - count).map_or(usize::MAX, |t| t.bone) };
    Some((0..skin.joints.len()).map(|v| skin.influences(v).filter(|(j, _)| owner(*j) == b).map(|e| e.1).sum()).collect())
}

/// Color (lineal) de un peso (0 a 1) en los mapas de calor: azul, verde,
/// amarillo, rojo.
pub fn heat_color(x: f32) -> [f32; 3] {
    let x = x.clamp(0.0, 1.0);
    let stops: [[f32; 3]; 4] = [[0.1, 0.2, 0.75], [0.2, 0.8, 0.35], [0.98, 0.88, 0.2], [0.92, 0.18, 0.1]];
    let t = x * 3.0;
    let k = (t.floor() as usize).min(2);
    let f = t - k as f32;
    std::array::from_fn(|c| (stops[k][c] * (1.0 - f) + stops[k + 1][c] * f).powf(2.2))
}

/// Distancia de `p` al segmento [a, b].
fn segment_distance(p: DVec3, a: DVec3, b: DVec3) -> (f64, DVec3) {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-30)).clamp(0.0, 1.0);
    let q = a + ab * t;
    ((p - q).length(), q)
}

/// Grupos de vértices unidos por caras (unión-búsqueda).
fn components(n: usize, faces: &[Vec<u32>]) -> Vec<usize> {
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for f in faces {
        for w in f.windows(2) {
            let (a, b) = (find(&mut parent, w[0] as usize), find(&mut parent, w[1] as usize));
            if a != b {
                parent[a] = b;
            }
        }
    }
    (0..n).map(|v| find(&mut parent, v)).collect()
}

/// Matriz simétrica dispersa por filas (CSR) con su diagonal aparte.
struct Sparse {
    start: Vec<usize>,
    cols: Vec<u32>,
    vals: Vec<f64>,
    diag: Vec<f64>,
}

impl Sparse {
    /// y = A·x, con los vértices fijos (`fixed`) fuera del sistema.
    fn mul(&self, x: &[f64], y: &mut [f64], fixed: &[bool]) {
        for i in 0..self.diag.len() {
            if fixed[i] {
                y[i] = 0.0;
                continue;
            }
            let mut s = self.diag[i] * x[i];
            for k in self.start[i]..self.start[i + 1] {
                let j = self.cols[k] as usize;
                if !fixed[j] {
                    s += self.vals[k] * x[j];
                }
            }
            y[i] = s;
        }
    }
}

/// Gradiente conjugado con precondicionador de Jacobi sobre los vértices
/// libres; `x` entra con la estimación inicial (y los valores fijos).
/// Para cuando el residuo baja a `tol` veces el lado derecho.
fn solve(a: &Sparse, b: &[f64], x: &mut [f64], fixed: &[bool], tol: f64) {
    let n = b.len();
    // Lado derecho de los libres: b − A_libres,fijos · x_fijos.
    let mut rhs = b.to_vec();
    for i in 0..n {
        if fixed[i] {
            rhs[i] = 0.0;
            continue;
        }
        for k in a.start[i]..a.start[i + 1] {
            let j = a.cols[k] as usize;
            if fixed[j] {
                rhs[i] -= a.vals[k] * x[j];
            }
        }
    }
    let mut ax = vec![0.0; n];
    a.mul(x, &mut ax, fixed);
    let mut r: Vec<f64> = (0..n).map(|i| if fixed[i] { 0.0 } else { rhs[i] - ax[i] }).collect();
    let inv: Vec<f64> = a.diag.iter().map(|d| if *d > 0.0 { 1.0 / d } else { 1.0 }).collect();
    let mut z: Vec<f64> = (0..n).map(|i| r[i] * inv[i]).collect();
    let mut p = z.clone();
    let mut rz: f64 = (0..n).map(|i| r[i] * z[i]).sum();
    let norm_b = rhs.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-30);
    let mut ap = vec![0.0; n];
    for _ in 0..(4 * n).clamp(200, 20_000) {
        let norm_r = r.iter().map(|v| v * v).sum::<f64>().sqrt();
        if norm_r <= tol * norm_b {
            break;
        }
        a.mul(&p, &mut ap, fixed);
        let pap: f64 = (0..n).map(|i| p[i] * ap[i]).sum();
        if pap.abs() < 1e-300 {
            break;
        }
        let alpha = rz / pap;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * ap[i];
            z[i] = r[i] * inv[i];
        }
        let rz_new: f64 = (0..n).map(|i| r[i] * z[i]).sum();
        let beta = rz_new / rz.max(1e-300);
        rz = rz_new;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
    }
}

/// Pesos leídos de un archivo (`weights: imported`): una malla y, por cada
/// uno de sus vértices, sus huesos (índices en `bones`, por nombre) y pesos.
#[derive(Clone, Debug, Default)]
pub struct SourceWeights {
    pub mesh: Mesh,
    pub bones: Vec<String>,
    pub weights: Vec<Vec<(u16, f32)>>,
}

impl SourceWeights {
    /// Junta los de otra op import del mismo objeto.
    pub fn append(&mut self, other: &SourceWeights) {
        let base = self.mesh.positions.len();
        let map: Vec<u16> = other
            .bones
            .iter()
            .map(|name| {
                let i = self.bones.iter().position(|b| b == name).unwrap_or_else(|| {
                    self.bones.push(name.clone());
                    self.bones.len() - 1
                });
                i as u16
            })
            .collect();
        self.mesh.append(&other.mesh);
        self.weights.resize(base, Vec::new());
        self.weights.extend(
            other
                .weights
                .iter()
                .map(|w| w.iter().map(|&(b, x)| (map[b as usize], x)).collect::<Vec<_>>()),
        );
    }

    /// Pesos (huesos locales de `bones`, que deforman) de los vértices de
    /// `mesh` que están sobre esta malla; None en los demás.
    fn fixed(&self, mesh: &Mesh, skeleton: &Skeleton, bones: &[usize]) -> Vec<Option<Vec<(usize, f64)>>> {
        let local: Vec<Option<usize>> = self
            .bones
            .iter()
            .map(|name| bones.iter().position(|&b| skeleton.bones[b].name == *name))
            .collect();
        if self.mesh.positions.is_empty() {
            return vec![None; mesh.positions.len()];
        }
        let size = mesh.bbox().map_or(1.0, |(lo, hi)| (hi - lo).length());
        let tol = (size * 1e-5).max(1e-9);
        vertex_sources(&self.mesh, mesh)
            .into_iter()
            .zip(&mesh.positions)
            .map(|(src, p)| {
                let q: DVec3 = src.iter().map(|&(v, b)| self.mesh.positions[v] * b).sum();
                if (q - *p).length() > tol {
                    return None;
                }
                let mut acc: Vec<(usize, f64)> = Vec::new();
                for (v, b) in src {
                    for &(bone, w) in self.weights.get(v).into_iter().flatten() {
                        let Some(Some(l)) = local.get(bone as usize) else {
                            continue;
                        };
                        match acc.iter_mut().find(|e| e.0 == *l) {
                            Some(e) => e.1 += b * w as f64,
                            None => acc.push((*l, b * w as f64)),
                        }
                    }
                }
                let total: f64 = acc.iter().map(|e| e.1).sum();
                (total > 1e-9).then(|| acc.into_iter().map(|(l, w)| (l, w / total)).collect())
            })
            .collect()
    }
}

/// Calcula los pesos de la malla (en su espacio, el de los huesos).
pub fn compute(mesh: &Mesh, skeleton: &Skeleton) -> Result<Skin, String> {
    compute_with(mesh, skeleton, None)
}

/// Como `compute`; con `weights: imported`, `imported` trae los del archivo.
pub fn compute_with(
    mesh: &Mesh,
    skeleton: &Skeleton,
    imported: Option<&SourceWeights>,
) -> Result<Skin, String> {
    let start = std::time::Instant::now();
    skeleton.validate()?;
    let n = mesh.positions.len();
    let bones: Vec<usize> = (0..skeleton.bones.len()).filter(|&b| skeleton.bones[b].deform).collect();
    let seg: Vec<(DVec3, DVec3)> = bones
        .iter()
        .map(|&b| (DVec3::from(skeleton.bones[b].head), DVec3::from(skeleton.bones[b].tail)))
        .collect();

    // Pesos fijos de algunos vértices: los del archivo y, encima, las
    // asignaciones a mano (la última manda).
    let mut fixed_w: Vec<Option<Vec<(usize, f64)>>> = match skeleton.weights {
        WeightMode::Imported => imported
            .ok_or("weights imported: ninguna op import del objeto trae pesos (usa heat o rigid)")?
            .fixed(mesh, skeleton, &bones),
        _ => vec![None; n],
    };
    // Con una máscara, donde vale 1 fija el vértice y donde vale menos se
    // mezcla al final con los pesos calculados (en orden).
    let mut soft: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    for (k, a) in skeleton.assign.iter().enumerate() {
        let mask = select_required(mesh, &a.select).map_err(|e| format!("assign {k}: {e}"))?;
        let local = bones.iter().position(|&b| skeleton.bones[b].name == a.bone).expect("validado");
        let amount = match &a.mask {
            Some(name) => crate::select::vertex_mask(mesh, name).map_err(|e| format!("assign {k}: {e}"))?,
            None => vec![1.0; n],
        };
        let selected = crate::select::selected_vertices(mesh, &mask);
        for v in 0..n {
            let m = amount[v].clamp(0.0, 1.0);
            if !selected[v] || m <= 0.0 {
                continue;
            }
            if m >= 1.0 - 1e-6 {
                fixed_w[v] = Some(vec![(local, 1.0)]);
                soft[v].clear();
            } else {
                soft[v].push((local, m));
            }
        }
    }
    // El hueso que más pesa en un vértice fijo.
    let main_bone = |w: &[(usize, f64)]| w.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |e| e.0);

    let used = {
        let mut used = vec![false; n];
        for f in &mesh.faces {
            for v in f.all_verts() {
                used[v as usize] = true;
            }
        }
        used
    };
    let distances = |v: usize| -> Vec<(f64, DVec3)> {
        seg.iter().map(|(a, b)| segment_distance(mesh.positions[v], *a, *b)).collect()
    };
    let nearest = |d: &[(f64, DVec3)]| -> usize {
        (0..d.len()).min_by(|&i, &j| d[i].0.total_cmp(&d[j].0)).unwrap_or(0)
    };

    let mut weights: Vec<Vec<f64>> = vec![vec![0.0; n]; bones.len()];
    let mut hidden = 0;
    let mut voxel_size = 0.0;
    // Importados sin vértices por rellenar: no hace falta difundir nada.
    let mode = match skeleton.weights {
        WeightMode::Imported if (0..n).all(|v| !used[v] || fixed_w[v].is_some()) => {
            for v in 0..n {
                for &(b, w) in fixed_w[v].iter().flatten() {
                    weights[b][v] = w;
                }
            }
            None
        }
        WeightMode::Imported => Some(WeightMode::Heat),
        m => Some(m),
    };
    match mode {
        None | Some(WeightMode::Imported) => {}
        Some(WeightMode::Rigid) => {
            // Cada pieza al hueso más cercano de la mayoría de sus vértices.
            let faces: Vec<Vec<u32>> = mesh.faces.iter().map(|f| f.corner_verts()).collect();
            let comp = components(n, &faces);
            let mut votes: HashMap<usize, Vec<usize>> = HashMap::new();
            for v in (0..n).filter(|&v| used[v] && fixed_w[v].is_none()) {
                votes.entry(comp[v]).or_insert_with(|| vec![0; bones.len()])[nearest(&distances(v))] += 1;
            }
            for v in 0..n {
                let b = match (&fixed_w[v], votes.get(&comp[v])) {
                    (Some(w), _) => main_bone(w),
                    (None, Some(count)) => {
                        (0..bones.len()).max_by_key(|&b| (count[b], usize::MAX - b)).unwrap_or(0)
                    }
                    (None, None) => nearest(&distances(v)),
                };
                weights[b][v] = 1.0;
            }
        }
        Some(WeightMode::Voxel) => {
            // Los vértices sin caras (o una malla sin ninguna) toman después
            // el hueso más cercano.
            if let Some(vox) = voxel::Voxels::new(&mesh.positions, &triangles(mesh)) {
                let field = vox.weights(&seg);
                for v in (0..n).filter(|&v| used[v]) {
                    match &fixed_w[v] {
                        Some(w) => {
                            for &(b, x) in w {
                                weights[b][v] = x;
                            }
                        }
                        None => {
                            for (c, s) in vox.sample(v, mesh.positions[v]) {
                                for (b, w) in weights.iter_mut().enumerate() {
                                    w[v] += s * field[b][c];
                                }
                            }
                        }
                    }
                }
                voxel_size = vox.size;
            }
        }
        Some(WeightMode::Heat) => {
            let bvh = Bvh::new(mesh);
            // Fuente de calor de cada vértice: los huesos más cercanos que ve.
            let mut h = vec![0.0; n];
            let mut p: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
            // Huesos que ve cada vértice.
            let mut seen: Vec<Vec<usize>> = vec![Vec::new(); n];
            let sources: Vec<(f64, Vec<usize>, Vec<usize>)> = (0..n)
                .map(|v| {
                    if !used[v] {
                        return (0.0, Vec::new(), Vec::new());
                    }
                    let d = distances(v);
                    let min = d.iter().map(|x| x.0).fold(f64::INFINITY, f64::min);
                    let pos = mesh.positions[v];
                    let mut closest = Vec::new();
                    let mut sees = Vec::new();
                    for (b, (dist, q)) in d.iter().enumerate() {
                        let dir = *q - pos;
                        let len = dir.length();
                        if len < 1e-9 || !bvh.occluded(pos, dir / len, len * (1.0 - 1e-6), Some(v as u32)) {
                            sees.push(b);
                            if *dist <= min * (1.0 + 1e-4) + 1e-12 {
                                closest.push(b);
                            }
                        }
                    }
                    (min, closest, sees)
                })
                .collect();
            for (v, (min, closest, sees)) in sources.into_iter().enumerate() {
                seen[v] = sees;
                if !closest.is_empty() {
                    h[v] = closest.len() as f64 / min.max(1e-4).powi(2);
                    let share = 1.0 / closest.len() as f64;
                    p[v] = closest.into_iter().map(|b| (b, share)).collect();
                }
            }
            hidden = (0..n).filter(|&v| used[v] && seen[v].is_empty()).count();

            // Laplaciano de cotangentes y área de cada vértice.
            let tris = triangles(mesh);
            let mut area = vec![0.0; n];
            let mut edge: HashMap<(u32, u32), f64> = HashMap::new();
            for t in &tris {
                let pts = t.map(|v| mesh.positions[v as usize]);
                let a2 = (pts[1] - pts[0]).cross(pts[2] - pts[0]).length();
                if a2 < 1e-18 {
                    continue;
                }
                for k in 0..3 {
                    area[t[k] as usize] += a2 / 6.0;
                    // Cotangente del ángulo en k, para la arista opuesta.
                    let (i, j) = (t[(k + 1) % 3], t[(k + 2) % 3]);
                    let (u, w) = (pts[(k + 1) % 3] - pts[k], pts[(k + 2) % 3] - pts[k]);
                    let cot = u.dot(w) / u.cross(w).length().max(1e-18);
                    *edge.entry(crate::mesh::edge_key(i, j)).or_default() += cot * 0.5;
                }
            }
            // Las piezas sueltas que se tocan se unen con aristas virtuales.
            let mut faces: Vec<Vec<u32>> = tris.iter().map(|t| t.to_vec()).collect();
            let bridges = bridges(&mesh.positions, &used, &components(n, &faces), edge.keys(), &p, &seen);
            faces.extend(bridges.iter().map(|&(i, j, _)| vec![i, j]));
            // Las cotangentes negativas (triángulos obtusos) se recortan: así
            // el calor nunca sale negativo.
            let mut rows: Vec<Vec<(u32, f64)>> = vec![Vec::new(); n];
            let mut diag = vec![0.0; n];
            let cotangents = edge.into_iter().map(|((i, j), w)| (i, j, w.max(1e-6)));
            for (i, j, w) in cotangents.chain(bridges) {
                rows[i as usize].push((j, -w));
                rows[j as usize].push((i, -w));
                diag[i as usize] += w;
                diag[j as usize] += w;
            }

            // Una pieza sin ningún vértice con fuente (todos tapados) ni
            // unida a otra que la tenga toma la del hueso más cercano, aunque
            // no lo vea.
            let comp = components(n, &faces);
            let mut heated: HashMap<usize, bool> = HashMap::new();
            for v in (0..n).filter(|&v| used[v]) {
                *heated.entry(comp[v]).or_default() |= h[v] > 0.0 || fixed_w[v].is_some();
            }
            for v in (0..n).filter(|&v| used[v] && !heated[&comp[v]]) {
                let d = distances(v);
                let b = nearest(&d);
                h[v] = 1.0 / d[b].0.max(1e-4).powi(2);
                p[v] = vec![(b, 1.0)];
            }
            // Vértices sueltos (sin caras): fijos al hueso más cercano.
            let fixed: Vec<bool> = (0..n).map(|v| !used[v] || fixed_w[v].is_some()).collect();
            for v in 0..n {
                diag[v] += area[v] * h[v];
                if !used[v] && fixed_w[v].is_none() {
                    fixed_w[v] = Some(vec![(nearest(&distances(v)), 1.0)]);
                }
                if !used[v] || diag[v] <= 0.0 {
                    diag[v] = diag[v].max(1.0);
                }
            }
            let mut a = Sparse { start: vec![0], cols: Vec::new(), vals: Vec::new(), diag };
            for row in &mut rows {
                row.sort_unstable_by_key(|e| e.0);
                for &(j, w) in row.iter() {
                    a.cols.push(j);
                    a.vals.push(w);
                }
                a.start.push(a.cols.len());
            }

            // Un sistema por hueso, en paralelo.
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(bones.len()).max(1);
            let chunk = bones.len().div_ceil(threads);
            std::thread::scope(|scope| {
                for (c, out) in weights.chunks_mut(chunk).enumerate() {
                    let (a, p, area, h, fixed, fixed_w) = (&a, &p, &area, &h, &fixed, &fixed_w);
                    scope.spawn(move || {
                        for (k, x) in out.iter_mut().enumerate() {
                            let b = c * chunk + k;
                            let mut rhs = vec![0.0; n];
                            for v in 0..n {
                                let pv = p[v].iter().find(|e| e.0 == b).map_or(0.0, |e| e.1);
                                rhs[v] = area[v] * h[v] * pv;
                                x[v] = match &fixed_w[v] {
                                    Some(w) => w.iter().find(|e| e.0 == b).map_or(0.0, |e| e.1),
                                    None => pv,
                                };
                            }
                            solve(a, &rhs, x, fixed, 1e-7);
                        }
                    });
                }
            });
        }
    }

    for (v, list) in soft.iter().enumerate() {
        for &(b, m) in list {
            let auto: f64 = (0..bones.len()).map(|j| weights[j][v].max(0.0)).sum();
            for j in 0..bones.len() {
                let a = if auto > 1e-12 { weights[j][v].max(0.0) / auto } else { 0.0 };
                weights[j][v] = a * (1.0 - m) + if j == b { m } else { 0.0 };
            }
        }
    }

    // Lo pintado a mano manda donde lo dice su máscara.
    let mut painted = 0;
    if let Some(paint) = &skeleton.paint {
        let cols: Vec<Option<usize>> =
            paint.bones.iter().map(|name| bones.iter().position(|&b| skeleton.bones[b].name == *name)).collect();
        for (v, got) in crate::surface::painted(mesh, paint).into_iter().enumerate() {
            let Some((mask, w)) = got else { continue };
            let mut pw = vec![0.0; bones.len()];
            for (c, x) in cols.iter().zip(w) {
                if let Some(l) = c {
                    pw[*l] += x;
                }
            }
            let total: f64 = pw.iter().sum();
            if total <= 1e-9 {
                continue;
            }
            let auto: f64 = (0..bones.len()).map(|b| weights[b][v].max(0.0)).sum();
            for b in 0..bones.len() {
                let a = if auto > 1e-12 { weights[b][v].max(0.0) / auto } else { 0.0 };
                weights[b][v] = a * (1.0 - mask) + pw[b] / total * mask;
            }
            painted += used[v] as usize;
        }
    }

    // Los huesos con segmentos de giro reparten su peso entre ellos.
    let split = TwistSplit::new(skeleton);
    // Las influencias mayores de cada vértice, normalizadas (índices de `rig`).
    let limit = if skeleton.weights == WeightMode::Imported { INFLUENCES } else { AUTO_INFLUENCES };
    let mut skin = Skin {
        joints: vec![[0; INFLUENCES]; n],
        weights: vec![[0.0; INFLUENCES]; n],
        bone_vertices: vec![0; split.len],
        hidden,
        voxel: voxel_size,
        painted,
        seconds: 0.0,
    };
    for v in 0..n {
        let mut list: Vec<(usize, f64)> = (0..bones.len())
            .map(|b| (bones[b], weights[b][v].max(0.0)))
            .filter(|e| e.1 > 0.0)
            .collect();
        if list.is_empty() {
            list = vec![(bones[nearest(&distances(v))], 1.0)];
        }
        let mut list = split.apply(list, mesh.positions[v]);
        list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        list.truncate(limit);
        let total: f64 = list.iter().map(|e| e.1).sum();
        for e in &mut list {
            e.1 /= total;
        }
        list.retain(|e| e.1 as f32 >= MIN_WEIGHT);
        let total: f64 = list.iter().map(|e| e.1).sum();
        for e in &mut list {
            e.1 /= total;
        }
        for (k, (b, w)) in list.into_iter().enumerate() {
            skin.joints[v][k] = b as u16;
            skin.weights[v][k] = w as f32;
            if used[v] {
                skin.bone_vertices[b] += 1;
            }
        }
    }
    skin.seconds = start.elapsed().as_secs_f64();
    Ok(skin)
}

/// Triángulos de las caras de la malla (índices de vértice).
fn triangles(mesh: &Mesh) -> Vec<[u32; 3]> {
    let mut tris = Vec::new();
    for f in 0..mesh.faces.len() {
        tris.extend(mesh.face_triangles(f));
    }
    tris
}

/// Aristas virtuales (i, j, peso) entre piezas sueltas que se tocan: une cada
/// vértice con los de otras piezas a menos de media arista (la media de las
/// suyas, la menor de los dos), con más peso cuanto más cerca, si los dos
/// reciben calor del mismo hueso (el más cercano que ven) o uno no ve ninguno.
/// Así el calor pasa por una costura entre dos piezas, pero no entre un brazo
/// pegado al costado y el cuerpo, ni entre el bajo de una pieza y la que
/// empieza ahí con otro hueso (pantalón y zapato).
fn bridges<'a>(
    positions: &[DVec3],
    used: &[bool],
    comp: &[usize],
    edges: impl Iterator<Item = &'a (u32, u32)>,
    sources: &[Vec<(usize, f64)>],
    seen: &[Vec<usize>],
) -> Vec<(u32, u32, f64)> {
    let ids: Vec<usize> = (0..positions.len()).filter(|&v| used[v]).collect();
    if ids.iter().all(|&v| comp[v] == comp[ids[0]]) {
        return Vec::new();
    }
    let mut length = vec![(0.0, 0usize); positions.len()];
    for &(i, j) in edges {
        let l = positions[i as usize].distance(positions[j as usize]);
        for k in [i as usize, j as usize] {
            length[k].0 += l;
            length[k].1 += 1;
        }
    }
    let reach: Vec<f64> =
        length.iter().map(|&(l, c)| if c > 0 { 0.5 * l / c as f64 } else { 0.0 }).collect();
    // Cada pareja se busca desde el vértice de menos alcance (el que manda),
    // en una rejilla con celdas del alcance mediano.
    let mut sorted: Vec<f64> = ids.iter().map(|&v| reach[v]).filter(|r| *r > 0.0).collect();
    sorted.sort_by(f64::total_cmp);
    let Some(&cell) = sorted.get(sorted.len() / 2) else { return Vec::new() };
    let key = |p: DVec3| (p / cell).floor().as_i64vec3().to_array();
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for &v in &ids {
        grid.entry(key(positions[v])).or_default().push(v);
    }
    let mut out: Vec<(u32, u32, f64)> = Vec::new();
    let mut near: Vec<usize> = Vec::new();
    for &v in &ids {
        let rv = reach[v];
        if rv <= 0.0 {
            continue;
        }
        near.clear();
        let span = (rv / cell).ceil() as i64;
        if (2 * span + 1).pow(3) as usize > ids.len() {
            near.extend(&ids);
        } else {
            let c = key(positions[v]);
            for x in -span..=span {
                for y in -span..=span {
                    for z in -span..=span {
                        near.extend(grid.get(&[c[0] + x, c[1] + y, c[2] + z]).into_iter().flatten());
                    }
                }
            }
        }
        for &u in &near {
            if comp[u] == comp[v] || reach[u] < rv || (reach[u] == rv && u < v) {
                continue;
            }
            let d = positions[v].distance(positions[u]);
            let (sv, su) = (&sources[v], &sources[u]);
            let hidden = seen[v].is_empty() || seen[u].is_empty();
            if d < rv && (hidden || sv.iter().any(|x| su.iter().any(|y| x.0 == y.0))) {
                let (i, j) = crate::mesh::edge_key(v as u32, u as u32);
                out.push((i, j, BRIDGE * (1.0 - d / rv)));
            }
        }
    }
    out.sort_unstable_by_key(|e| (e.0, e.1));
    out
}

/// Peso de una arista virtual entre dos vértices que coinciden. Mucho más que
/// el de una arista de la superficie (~0.6 con triángulos equiláteros): con 1,
/// la costura de un brazo en dos piezas doblado 60° se abría 1 cm; con 20, 1 mm.
const BRIDGE: f64 = 20.0;

/// Reparto del peso de los huesos con `twist_segments` entre sus segmentos
/// (en `Skeleton::rig`): por la posición del vértice a lo largo del hueso,
/// entre los dos segmentos que la rodean (el primero, en la cabeza; el
/// último, en la punta), así el giro crece seguido de una punta a otra.
struct TwistSplit {
    /// Huesos de `rig`.
    len: usize,
    /// Por hueso del esqueleto: cabeza, eje (de la cabeza a la punta, entre
    /// su longitud al cuadrado), primer segmento y cuántos.
    bones: HashMap<usize, (DVec3, DVec3, usize, usize)>,
}

impl TwistSplit {
    fn new(sk: &Skeleton) -> TwistSplit {
        let mut bones = HashMap::new();
        let mut next = sk.bones.len();
        for (i, b) in sk.bones.iter().enumerate().filter(|(_, b)| b.twist_segments > 0) {
            let (head, tail) = (DVec3::from(b.head), DVec3::from(b.tail));
            let axis = (tail - head) / (tail - head).length_squared();
            bones.insert(i, (head, axis, next, b.twist_segments));
            next += b.twist_segments;
        }
        TwistSplit { len: next, bones }
    }

    fn apply(&self, list: Vec<(usize, f64)>, p: DVec3) -> Vec<(usize, f64)> {
        if self.bones.is_empty() {
            return list;
        }
        let mut out: Vec<(usize, f64)> = Vec::with_capacity(list.len() + 1);
        let mut add = |b: usize, w: f64| match out.iter_mut().find(|e| e.0 == b) {
            Some(e) => e.1 += w,
            None => out.push((b, w)),
        };
        for (b, w) in list {
            let Some(&(head, axis, first, count)) = self.bones.get(&b) else {
                add(b, w);
                continue;
            };
            let x = ((p - head).dot(axis)).clamp(0.0, 1.0) * (count - 1) as f64;
            let k = (x.floor() as usize).min(count - 2);
            let s = x - k as f64;
            add(first + k, w * (1.0 - s));
            add(first + k + 1, w * s);
        }
        out.retain(|e| e.1 > 0.0);
        out
    }
}

/// Punto de un vértice de `to` sobre `from`: hasta tres vértices de `from`
/// con sus coordenadas baricéntricas (suman 1).
pub(crate) type Source = [(usize, f64); 3];

/// De dónde sale cada vértice de `to` (una versión simplificada de `from`,
/// un LOD): del vértice de `from` en la misma posición o, si `simplify` lo
/// llevó a la posición óptima, del punto más cercano de la superficie de
/// `from` (buscado en los triángulos de sus vértices más próximos).
pub(crate) fn vertex_sources(from: &Mesh, to: &Mesh) -> Vec<Source> {
    let key = |p: DVec3| p.to_array().map(f64::to_bits);
    let exact: HashMap<[u64; 3], usize> =
        from.positions.iter().enumerate().map(|(v, p)| (key(*p), v)).collect();
    if from.positions.is_empty() {
        return vec![[(0, 1.0), (0, 0.0), (0, 0.0)]; to.positions.len()];
    }
    let mut tris: Vec<[usize; 3]> = Vec::new();
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); from.positions.len()];
    let mut grid: Option<PointGrid> = None;
    to.positions
        .iter()
        .map(|&p| {
            if let Some(&v) = exact.get(&key(p)) {
                return [(v, 1.0), (v, 0.0), (v, 0.0)];
            }
            // Lo caro solo si algún vértice se movió.
            let grid = grid.get_or_insert_with(|| {
                for (fi, f) in from.faces.iter().enumerate() {
                    if f.verts.len() < 3 {
                        continue;
                    }
                    for t in from.face_triangles(fi) {
                        let t = t.map(|v| v as usize);
                        for &v in &t {
                            around[v].push(tris.len() as u32);
                        }
                        tris.push(t);
                    }
                }
                PointGrid::new(&from.positions)
            });
            let near = grid.nearest(&from.positions, p, 8);
            let mut best: Option<(f64, Source)> = None;
            for &v in &near {
                for &t in &around[v] {
                    let t = tris[t as usize];
                    let b = closest_on_triangle(p, t.map(|v| from.positions[v]));
                    let q: DVec3 = (0..3).map(|k| from.positions[t[k]] * b[k]).sum();
                    let d = (q - p).length_squared();
                    if best.is_none_or(|(e, _)| d < e) {
                        best = Some((d, [(t[0], b[0]), (t[1], b[1]), (t[2], b[2])]));
                    }
                }
            }
            best.map_or([(near[0], 1.0), (near[0], 0.0), (near[0], 0.0)], |(_, s)| s)
        })
        .collect()
}

/// Coordenadas baricéntricas del punto del triángulo más cercano a `p`
/// (Ericson, «Real-Time Collision Detection», 5.1.5).
pub(crate) fn closest_on_triangle(p: DVec3, [a, b, c]: [DVec3; 3]) -> [f64; 3] {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [1.0 - v, v, 0.0];
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [1.0 - w, 0.0, w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0.0, 1.0 - w, w];
    }
    let denom = va + vb + vc;
    if denom.abs() < f64::MIN_POSITIVE {
        return [1.0, 0.0, 0.0];
    }
    let (v, w) = (vb / denom, vc / denom);
    [1.0 - v - w, v, w]
}

/// Rejilla de puntos para buscar los más cercanos a uno dado.
pub(crate) struct PointGrid {
    min: DVec3,
    cell: f64,
    cells: HashMap<[i64; 3], Vec<u32>>,
}

impl PointGrid {
    pub(crate) fn new(points: &[DVec3]) -> PointGrid {
        let min = points.iter().copied().fold(DVec3::splat(f64::MAX), DVec3::min);
        let max = points.iter().copied().fold(DVec3::splat(f64::MIN), DVec3::max);
        // Unos pocos puntos por celda.
        let side = (points.len() as f64 / 4.0).cbrt().max(1.0);
        let cell = ((max - min).max_element() / side).max(1e-9);
        let mut grid = PointGrid { min, cell, cells: HashMap::new() };
        for (i, &p) in points.iter().enumerate() {
            grid.cells.entry(grid.cell_of(p)).or_default().push(i as u32);
        }
        grid
    }

    fn cell_of(&self, p: DVec3) -> [i64; 3] {
        ((p - self.min) / self.cell).floor().to_array().map(|x| x as i64)
    }

    /// Hasta `k` puntos cercanos a `p` (todos los de las capas de celdas
    /// alrededor hasta juntar `k`, y una capa más), del más cercano al más lejano.
    pub(crate) fn nearest(&self, points: &[DVec3], p: DVec3, k: usize) -> Vec<usize> {
        let c = self.cell_of(p);
        let mut found: Vec<usize> = Vec::new();
        let mut extra = None;
        for r in 0i64.. {
            for x in -r..=r {
                for y in -r..=r {
                    for z in -r..=r {
                        if x.abs().max(y.abs()).max(z.abs()) != r {
                            continue;
                        }
                        if let Some(list) = self.cells.get(&[c[0] + x, c[1] + y, c[2] + z]) {
                            found.extend(list.iter().map(|&i| i as usize));
                        }
                    }
                }
            }
            if extra.is_none() && found.len() >= k.min(points.len()) {
                extra = Some(r + 1);
            }
            if extra.is_some_and(|e| r >= e) || found.len() == points.len() {
                break;
            }
        }
        found.sort_by(|&a, &b| (points[a] - p).length_squared().total_cmp(&(points[b] - p).length_squared()));
        found.truncate(k.max(1));
        found
    }
}

/// Los pesos de `skin` (sobre `from`) llevados a `to`, una versión
/// simplificada de la misma malla (LOD): cada vértice toma los del vértice de
/// `from` en la misma posición o, si `simplify` lo movió, la mezcla de los del
/// punto más cercano de `from` (hasta 4 huesos, como `compute`).
pub fn transfer(from: &Mesh, skin: &Skin, to: &Mesh) -> Skin {
    let mut out = Skin {
        joints: Vec::with_capacity(to.positions.len()),
        weights: Vec::with_capacity(to.positions.len()),
        bone_vertices: skin.bone_vertices.clone(),
        hidden: 0,
        voxel: skin.voxel,
        painted: 0,
        seconds: 0.0,
    };
    for src in vertex_sources(from, to) {
        let mut acc: Vec<(usize, f64)> = Vec::new();
        for (v, b) in src {
            if b <= 0.0 || v >= skin.joints.len() {
                continue;
            }
            for (bone, w) in skin.influences(v) {
                match acc.iter_mut().find(|e| e.0 == bone) {
                    Some(e) => e.1 += b * w as f64,
                    None => acc.push((bone, b * w as f64)),
                }
            }
        }
        acc.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        acc.truncate(INFLUENCES);
        let total: f64 = acc.iter().map(|e| e.1).sum();
        acc.retain(|e| e.1 / total >= MIN_WEIGHT as f64);
        let total: f64 = acc.iter().map(|e| e.1).sum();
        let (mut joints, mut weights) = ([0u16; INFLUENCES], [0f32; INFLUENCES]);
        if acc.is_empty() {
            weights[0] = 1.0;
        }
        for (k, (bone, w)) in acc.into_iter().enumerate() {
            joints[k] = bone as u16;
            weights[k] = (w / total) as f32;
        }
        out.joints.push(joints);
        out.weights.push(weights);
    }
    out
}

/// La malla deformada: cada vértice por la mezcla de las matrices de sus
/// huesos (`skinning[b]` lleva del reposo a la pose, en el espacio de la malla).
pub fn deform(mesh: &Mesh, skin: &Skin, skinning: &[DMat4]) -> Mesh {
    let mut out = mesh.clone();
    for (v, p) in out.positions.iter_mut().enumerate() {
        if v >= skin.joints.len() {
            break;
        }
        let mut sum = DVec3::ZERO;
        for (b, w) in skin.influences(v) {
            sum += skinning[b].transform_point3(*p) * w as f64;
        }
        *p = sum;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::evaluate_ops;
    use modeleasy_core::Op;

    fn ops(json: &str) -> Mesh {
        let list: Vec<Op> = serde_json::from_str(json).unwrap();
        evaluate_ops(&list).unwrap()
    }

    fn skeleton(json: &str) -> Skeleton {
        serde_json::from_str(json).unwrap()
    }

    /// Un brazo: un cilindro horizontal de 2 m con dos huesos que se juntan en x = 0.
    fn arm() -> (Mesh, Skeleton) {
        let mesh =
            ops(r#"[{"op": "cylinder", "radius": 0.15, "height": 2, "segments": 12, "rotation": [0, 0, 90]},
            {"op": "bisect", "origin": [-0.5, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [-0.2, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0.2, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0.5, 0, 0], "normal": [1, 0, 0]}]"#);
        let sk = skeleton(
            r#"{"bones": [{"name": "brazo", "head": [-1, 0, 0], "tail": [0, 0, 0]},
                {"name": "antebrazo", "parent": "brazo", "head": [0, 0, 0], "tail": [1, 0, 0]}]}"#,
        );
        (mesh, sk)
    }

    #[test]
    fn heat_weights_blend_at_the_joint() {
        let (mesh, sk) = arm();
        let skin = compute(&mesh, &sk).unwrap();
        let w = |v: usize, b: usize| skin.influences(v).find(|e| e.0 == b).map_or(0.0, |e| e.1);
        for (v, p) in mesh.positions.iter().enumerate() {
            let total: f32 = skin.influences(v).map(|e| e.1).sum();
            assert!((total - 1.0).abs() < 1e-5, "{total}");
            if p.x < -0.45 {
                assert!(w(v, 0) > 0.95, "{p} {:?}", skin.weights[v]);
            }
            if p.x > 0.45 {
                assert!(w(v, 1) > 0.95, "{p} {:?}", skin.weights[v]);
            }
            if p.x.abs() < 1e-9 && p.y.abs() > 0.1 {
                assert!((0.3..0.7).contains(&w(v, 0)), "{p} {:?}", skin.weights[v]);
            }
        }
        // Monótono a lo largo del brazo.
        let mut by_x: Vec<(f64, f32)> =
            mesh.positions.iter().enumerate().map(|(v, p)| (p.x, w(v, 1))).collect();
        by_x.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in by_x.windows(2) {
            if pair[1].0 - pair[0].0 > 1e-6 {
                assert!(pair[1].1 >= pair[0].1 - 0.02, "{pair:?}");
            }
        }
        assert_eq!(skin.hidden, 0);
    }

    #[test]
    fn bending_the_forearm_moves_only_its_side() {
        let (mesh, sk) = arm();
        let skin = compute(&mesh, &sk).unwrap();
        // El antebrazo gira 90° alrededor de Z sobre el codo (0, 0, 0).
        let bend = DMat4::from_rotation_z(90f64.to_radians());
        let posed = deform(&mesh, &skin, &[DMat4::IDENTITY, bend]);
        for (v, p) in mesh.positions.iter().enumerate() {
            let q = posed.positions[v];
            if p.x < -0.45 {
                assert!((q - *p).length() < 0.05, "{p} → {q}");
            }
            if p.x > 0.95 {
                // La punta acaba arriba (y ≈ 1).
                assert!((q.y - 1.0).abs() < 0.2 && q.x.abs() < 0.2, "{p} → {q}");
            }
        }
        assert_eq!(posed.faces.len(), mesh.faces.len());
    }

    #[test]
    fn rigid_keeps_each_piece_whole_and_assign_overrides() {
        // Dos cajas sueltas: cada una con su hueso, aunque la de la derecha
        // tenga una esquina más cerca del otro.
        let mesh = ops(r#"[{"op": "cube", "size": [1, 0.2, 0.2], "center": [-0.5, 0, 0], "tag": "a"},
            {"op": "cube", "size": [1, 0.2, 0.2], "center": [0.52, 0, 0], "segments": [4, 1, 1], "tag": "b"}]"#);
        let mut sk = skeleton(
            r#"{"weights": "rigid", "bones": [{"name": "uno", "head": [-1, 0, 0], "tail": [0.1, 0, 0]},
                {"name": "dos", "head": [0.1, 0, 0], "tail": [1, 0, 0]}]}"#,
        );
        let skin = compute(&mesh, &sk).unwrap();
        let a = mesh.find_tag("a").unwrap();
        let in_a = |v: usize| mesh.faces.iter().any(|f| f.has_tag(a) && f.verts.contains(&(v as u32)));
        for v in 0..mesh.positions.len() {
            assert_eq!(skin.weights[v][0], 1.0);
            assert_eq!(skin.joints[v][0], if in_a(v) { 0 } else { 1 }, "{}", mesh.positions[v]);
        }
        sk.assign = vec![serde_json::from_str(r#"{"bone": "uno", "select": "b"}"#).unwrap()];
        let skin = compute(&mesh, &sk).unwrap();
        assert!(skin.joints.iter().all(|j| j[0] == 0));
        assert_eq!(skin.bone_vertices, vec![28, 0]);
        sk.assign[0].select = modeleasy_core::Selection::tag("nada");
        assert!(compute(&mesh, &sk).unwrap_err().contains("assign 0"));
    }

    #[test]
    fn assign_with_a_mask_blends_by_its_value() {
        // Media máscara en la punta del antebrazo: la mitad de su peso va al
        // brazo; donde vale 1, entero.
        let (_, sk) = arm();
        let mesh = ops(r#"[{"op": "cylinder", "radius": 0.15, "height": 2, "segments": 12, "rotation": [0, 0, 90]},
            {"op": "bisect", "origin": [-0.5, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0.5, 0, 0], "normal": [1, 0, 0]},
            {"op": "mask", "name": "medio", "value": 0.5, "select": {"min": [0.55, null, null]}},
            {"op": "mask", "name": "entero", "select": {"max": [-0.55, null, null]}}]"#);
        let mut sk = sk;
        sk.assign = serde_json::from_str(r#"[{"bone": "antebrazo", "mask": "entero"}]"#).unwrap();
        let before = compute(&mesh, &sk).unwrap();
        sk.assign.insert(0, serde_json::from_str(r#"{"bone": "brazo", "mask": "medio"}"#).unwrap());
        let skin = compute(&mesh, &sk).unwrap();
        let w = |s: &Skin, v: usize, b: usize| s.influences(v).find(|e| e.0 == b).map_or(0.0, |e| e.1);
        for (v, p) in mesh.positions.iter().enumerate() {
            if p.x > 0.99 {
                // (Los pesos finales descartan las influencias diminutas.)
                let want = 0.5 + 0.5 * w(&before, v, 0);
                assert!((w(&skin, v, 0) - want).abs() < 0.01 && w(&skin, v, 0) >= 0.5, "{p}: {:?}", skin.weights[v]);
            }
            if p.x < -0.99 {
                assert_eq!(w(&skin, v, 1), 1.0, "{p}: {:?}", skin.weights[v]);
            }
        }
        sk.assign[0].mask = Some("nada".into());
        let err = compute(&mesh, &sk).unwrap_err();
        assert!(err.contains("assign 0") && err.contains("máscara 'nada'"), "{err}");
    }

    #[test]
    fn hidden_bones_do_not_steal_vertices() {
        // Un torso (caja alta) y un brazo pegado a su costado: los vértices
        // del costado del torso no ven el hueso del brazo (lo tapa el propio
        // brazo) y se quedan con el torso.
        let mesh = ops(
            r#"[{"op": "cube", "size": [0.4, 1, 0.3], "center": [0, 1, 0], "segments": [2, 6, 2], "tag": "torso"},
            {"op": "cube", "size": [0.12, 0.8, 0.12], "center": [0.27, 1, 0], "segments": [1, 4, 1], "tag": "brazo"}]"#,
        );
        let sk = skeleton(
            r#"{"bones": [{"name": "torso", "head": [0, 0.5, 0], "tail": [0, 1.5, 0]},
                {"name": "brazo", "head": [0.27, 1.35, 0], "tail": [0.27, 0.65, 0]}]}"#,
        );
        let skin = compute(&mesh, &sk).unwrap();
        let torso = mesh.find_tag("torso").unwrap();
        for f in mesh.faces.iter().filter(|f| f.has_tag(torso)) {
            for &v in &f.verts {
                let w0 = skin.influences(v as usize).find(|e| e.0 == 0).map_or(0.0, |e| e.1);
                assert!(
                    w0 > 0.9,
                    "{} {:?} {:?}",
                    mesh.positions[v as usize],
                    skin.joints[v as usize],
                    skin.weights[v as usize]
                );
            }
        }
    }

    #[test]
    fn loose_pieces_that_touch_share_heat() {
        // El brazo en dos piezas sueltas que se tocan en el codo, cada una con
        // sus cortes: al doblarlo, la costura no se abre.
        let mesh = ops(r#"[
            {"op": "cylinder", "radius": 0.15, "height": 1, "segments": 12, "center": [-0.5, 0, 0], "rotation": [0, 0, 90]},
            {"op": "bisect", "origin": [-0.2, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [-0.5, 0, 0], "normal": [1, 0, 0]},
            {"op": "cylinder", "radius": 0.15, "height": 1, "segments": 12, "center": [0.5, 0, 0], "rotation": [0, 0, 90]},
            {"op": "bisect", "origin": [0.2, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0.5, 0, 0], "normal": [1, 0, 0]}]"#);
        let (_, sk) = arm();
        let skin = compute(&mesh, &sk).unwrap();
        let bend = DMat4::from_rotation_z(60f64.to_radians());
        let posed = deform(&mesh, &skin, &[DMat4::IDENTITY, bend]);
        let mut gap: f64 = 0.0;
        for (i, p) in mesh.positions.iter().enumerate() {
            for (j, q) in mesh.positions.iter().enumerate().skip(i + 1) {
                if (*p - *q).length() < 1e-9 {
                    gap = gap.max((posed.positions[i] - posed.positions[j]).length());
                }
            }
        }
        // Sin las aristas virtuales se abría 2.8 cm.
        assert!(gap < 0.002, "{gap}");
        assert_eq!(skin.hidden, 0);
    }

    /// Peso del hueso `b` en el vértice `v`.
    fn weight(skin: &Skin, v: usize, b: usize) -> f32 {
        skin.influences(v).find(|e| e.0 == b).map_or(0.0, |e| e.1)
    }

    #[test]
    fn voxel_weights_blend_at_the_joint() {
        let (mesh, mut sk) = arm();
        sk.weights = WeightMode::Voxel;
        let skin = compute(&mesh, &sk).unwrap();
        assert!(skin.voxel > 0.0 && skin.voxel < 0.02, "{}", skin.voxel);
        for (v, p) in mesh.positions.iter().enumerate() {
            let total: f32 = skin.influences(v).map(|e| e.1).sum();
            assert!((total - 1.0).abs() < 1e-5, "{total}");
            if p.x < -0.45 {
                assert!(weight(&skin, v, 0) > 0.95, "{p} {:?}", skin.weights[v]);
            }
            if p.x > 0.45 {
                assert!(weight(&skin, v, 1) > 0.95, "{p} {:?}", skin.weights[v]);
            }
            if p.x.abs() < 1e-9 && p.y.abs() > 0.1 {
                assert!((0.3..0.7).contains(&weight(&skin, v, 0)), "{p} {:?}", skin.weights[v]);
            }
        }
        let mut by_x: Vec<(f64, f32)> =
            mesh.positions.iter().enumerate().map(|(v, p)| (p.x, weight(&skin, v, 1))).collect();
        by_x.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in by_x.windows(2) {
            if pair[1].0 - pair[0].0 > 1e-6 {
                assert!(pair[1].1 >= pair[0].1 - 0.02, "{pair:?}");
            }
        }
    }

    #[test]
    fn voxel_weights_follow_position_through_overlapping_pieces() {
        // Una manga (cilindro cerrado más ancho) alrededor del codo: sus
        // vértices no ven los huesos (los tapa el brazo). Con `voxel`, cada
        // vértice de la manga pesa como el del brazo que tiene debajo.
        let mesh = ops(r#"[
            {"op": "cylinder", "radius": 0.15, "height": 2, "segments": 12, "rotation": [0, 0, 90], "tag": "brazo"},
            {"op": "cylinder", "radius": 0.18, "height": 1.2, "segments": 12, "rotation": [0, 0, 90], "tag": "manga"},
            {"op": "bisect", "origin": [-0.5, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [-0.2, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0.2, 0, 0], "normal": [1, 0, 0]},
            {"op": "bisect", "origin": [0.5, 0, 0], "normal": [1, 0, 0]}]"#);
        let (_, mut sk) = arm();
        let pairs: Vec<(usize, usize)> = mesh
            .positions
            .iter()
            .enumerate()
            .filter(|(_, p)| p.x.abs() < 0.55 && (p.y * p.y + p.z * p.z).sqrt() > 0.17)
            .filter_map(|(s, p)| {
                let q = DVec3::new(p.x, p.y * 0.15 / 0.18, p.z * 0.15 / 0.18);
                mesh.positions.iter().position(|r| (*r - q).length() < 1e-6).map(|a| (s, a))
            })
            .collect();
        assert!(pairs.len() >= 60, "{}", pairs.len());
        let worst = |skin: &Skin| {
            pairs.iter().map(|&(s, a)| (weight(skin, s, 1) - weight(skin, a, 1)).abs()).fold(0.0, f32::max)
        };
        let heat = compute(&mesh, &sk).unwrap();
        sk.weights = WeightMode::Voxel;
        let skin = compute(&mesh, &sk).unwrap();
        assert!(worst(&skin) < 0.08, "voxel {} heat {}", worst(&skin), worst(&heat));
        assert!(worst(&skin) < worst(&heat), "voxel {} heat {}", worst(&skin), worst(&heat));
        assert_eq!(skin.hidden, 0);
        assert!(heat.hidden > 0);
    }

    #[test]
    fn voxel_weights_keep_close_pieces_apart() {
        // El brazo a 4 mm del costado (menos que un vóxel, 6 mm): los vóxeles
        // de las dos superficies se tocan, pero el torso no se lleva el brazo.
        let mesh = ops(
            r#"[{"op": "cube", "size": [0.4, 1, 0.3], "center": [0, 1, 0], "segments": [2, 6, 2], "tag": "torso"},
            {"op": "cube", "size": [0.12, 0.8, 0.12], "center": [0.264, 1, 0], "segments": [1, 4, 1], "tag": "brazo"}]"#,
        );
        let sk = skeleton(
            r#"{"weights": "voxel", "bones": [{"name": "torso", "head": [0, 0.5, 0], "tail": [0, 1.5, 0]},
                {"name": "brazo", "head": [0.264, 1.35, 0], "tail": [0.264, 0.65, 0]}]}"#,
        );
        let skin = compute(&mesh, &sk).unwrap();
        assert!(skin.voxel > 0.004, "{}", skin.voxel);
        let (torso, brazo) = (mesh.find_tag("torso").unwrap(), mesh.find_tag("brazo").unwrap());
        for f in &mesh.faces {
            let b = if f.has_tag(torso) { 0 } else if f.has_tag(brazo) { 1 } else { continue };
            for &v in &f.verts {
                let p = mesh.positions[v as usize];
                assert!(weight(&skin, v as usize, b) > 0.99, "{p} {:?}", skin.weights[v as usize]);
            }
        }
    }

    #[test]
    fn voxel_weights_reach_pieces_inside_others() {
        // El brazo entra en el torso: sus vértices de dentro no ven ningún
        // hueso, pero por el volumen siguen siendo del brazo, y el torso no
        // se lleva nada del brazo.
        let mesh = ops(
            r#"[{"op": "cube", "size": [0.4, 1, 0.3], "center": [0, 1, 0], "segments": [2, 6, 2], "tag": "torso"},
            {"op": "cube", "size": [0.5, 0.12, 0.12], "center": [0.35, 1.3, 0], "segments": [5, 1, 1], "tag": "brazo"}]"#,
        );
        let mut sk = skeleton(
            r#"{"weights": "voxel", "bones": [{"name": "torso", "head": [0, 0.5, 0], "tail": [0, 1.5, 0]},
                {"name": "brazo", "head": [0.2, 1.3, 0], "tail": [0.6, 1.3, 0]}]}"#,
        );
        let skin = compute(&mesh, &sk).unwrap();
        let (torso, brazo) = (mesh.find_tag("torso").unwrap(), mesh.find_tag("brazo").unwrap());
        for f in &mesh.faces {
            for &v in &f.verts {
                let (v, p) = (v as usize, mesh.positions[v as usize]);
                if f.has_tag(brazo) && p.x > 0.3 {
                    assert!(weight(&skin, v, 1) > 0.9, "{p} {:?}", skin.weights[v]);
                }
                if f.has_tag(torso) && p.y < 1.1 {
                    assert!(weight(&skin, v, 0) > 0.9, "{p} {:?}", skin.weights[v]);
                }
            }
        }
        // `assign` sigue mandando.
        sk.assign = vec![serde_json::from_str(r#"{"bone": "torso", "select": "brazo"}"#).unwrap()];
        let skin = compute(&mesh, &sk).unwrap();
        for f in mesh.faces.iter().filter(|f| f.has_tag(brazo)) {
            for &v in &f.verts {
                assert_eq!(weight(&skin, v as usize, 0), 1.0);
            }
        }
    }

    #[test]
    fn simplified_mesh_follows_the_pose() {
        let (mesh, sk) = arm();
        let skin = compute(&mesh, &sk).unwrap();
        let lod = crate::simplify::simplify(&mesh, None, mesh.faces.len() / 3, f64::INFINITY).mesh;
        assert!(lod.positions.len() < mesh.positions.len());
        let sources = vertex_sources(&mesh, &lod);
        // `simplify` mueve algunos vértices a la posición óptima: salen de
        // un punto de la superficie original, cerca de ellos.
        let moved = sources.iter().filter(|s| s[0].1 < 1.0).count();
        assert!(moved > 0);
        for (p, s) in lod.positions.iter().zip(&sources) {
            let q: DVec3 = s.iter().map(|&(v, b)| mesh.positions[v] * b).sum();
            assert!((q - *p).length() < 0.02, "{p} {q}");
            assert!((s.iter().map(|e| e.1).sum::<f64>() - 1.0).abs() < 1e-9);
        }
        // El antebrazo doblado 90° sobre la articulación: cada vértice del LOD
        // va donde va la malla original en su punto de origen (por la mezcla
        // de los pesos, a pocos milímetros).
        let bend = DMat4::from_rotation_z(std::f64::consts::FRAC_PI_2);
        let mats = [DMat4::IDENTITY, bend];
        let posed = deform(&mesh, &skin, &mats);
        let lod_skin = transfer(&mesh, &skin, &lod);
        let followed = deform(&lod, &lod_skin, &mats);
        for (v, s) in sources.iter().enumerate() {
            let exact = s[0].1 == 1.0;
            let q: DVec3 = s.iter().map(|&(i, b)| posed.positions[i] * b).sum();
            let d = (followed.positions[v] - q).length();
            assert!(if exact { d < 1e-12 } else { d < 0.02 }, "{v}: {d}");
            let w: f32 = lod_skin.weights[v].iter().sum();
            assert!((w - 1.0).abs() < 1e-5);
        }
        // Algo se ha movido: la punta sube.
        let top = followed.positions.iter().map(|p| p.y).fold(f64::MIN, f64::max);
        assert!(top > 0.8, "{top}");
    }

    #[test]
    fn closest_point_on_a_triangle() {
        let t = [DVec3::ZERO, DVec3::X, DVec3::Y];
        let at = |p: DVec3| {
            let b = closest_on_triangle(p, t);
            t[0] * b[0] + t[1] * b[1] + t[2] * b[2]
        };
        assert!((at(DVec3::new(0.25, 0.25, 1.0)) - DVec3::new(0.25, 0.25, 0.0)).length() < 1e-12);
        assert!((at(DVec3::new(-1.0, -1.0, 0.0)) - DVec3::ZERO).length() < 1e-12);
        assert!((at(DVec3::new(2.0, 0.5, 0.0)) - DVec3::X).length() < 1e-12);
        assert!((at(DVec3::new(1.0, 1.0, 0.0)) - DVec3::new(0.5, 0.5, 0.0)).length() < 1e-12);
    }
}

