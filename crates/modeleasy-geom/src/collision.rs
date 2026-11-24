//! Mallas de colisión: caja, envolvente convexa, descomposición en varias
//! envolventes o la propia malla. Como los LOD, se calculan cuando hacen falta
//! (exportar, vistas previas, interfaz) y se recuerdan por su contenido.
//!
//! La descomposición (`convex`) parte cada pieza cerrada con planos: en cada
//! paso corta la pieza con más volumen de aire dentro de su envolvente por el
//! plano que deja menos aire entre las dos mitades, hasta que el aire de todas
//! cabe en `concavity` o se llega a `max_hulls`. Los planos candidatos son los
//! de las aristas cóncavas (como en CoACD) y, en los ejes del objeto, los
//! principales de la pieza y las normales de sus caras grandes, posiciones
//! repartidas que se afinan por sección áurea. Los cortes se puntúan sin
//! hacerlos (la envolvente de cada mitad es la de sus vértices y los cruces de
//! las aristas con el plano, `hull::hull_volume`). Si ningún corte quita
//! bastante aire de una vez (un anillo), se mira hasta tres cortes adelante.
//! Solo el corte elegido lo hace Manifold, así que cada mitad sigue siendo un
//! sólido cerrado. Se corta hasta el doble de `max_hulls` y, desde cada paso
//! con más trozos de los pedidos, se juntan los que menos volumen añaden
//! (`merge`): gana el resultado con menos volumen.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use glam::DVec3;
use manifold_rust::linalg::Vec3 as MVec3;
use manifold_rust::manifold::Manifold;
use modeleasy_core::{Collision, CollisionShape, Document};

use crate::eval::EvaluatedScene;
use crate::hull::hull_volume;
use crate::mesh::Mesh;

/// Las piezas de colisión de un objeto, en su espacio local.
#[derive(Clone, Debug)]
pub struct CollisionShapes {
    pub shape: CollisionShape,
    /// Envolventes convexas (box, hull, convex) o la malla (mesh).
    pub parts: Vec<Arc<Mesh>>,
    /// Volumen de las piezas respecto al del objeto (None si está abierto).
    pub coverage: Option<f64>,
}

impl CollisionShapes {
    pub fn summary(&self) -> String {
        let verts: Vec<usize> = self.parts.iter().map(|p| p.positions.len()).collect();
        let mut s = match self.shape {
            CollisionShape::Mesh => {
                format!(
                    "colisión mesh: {} triángulos",
                    self.parts.iter().map(|p| p.triangle_count()).sum::<usize>()
                )
            }
            shape => format!(
                "colisión {}: {} pieza(s) convexa(s) de {} vértices como mucho",
                shape.name(),
                self.parts.len(),
                verts.iter().max().unwrap_or(&0)
            ),
        };
        if let Some(c) = self.coverage.filter(|_| self.shape != CollisionShape::Mesh) {
            s += &format!(", {:.0} % del volumen del objeto", c * 100.0);
            if c > 1.5 {
                s += match self.shape {
                    CollisionShape::Convex => " (! mucho aire: sube max_hulls)",
                    _ => " (! mucho aire: prueba shape convex)",
                };
            }
        }
        s
    }
}

type Cache = Mutex<Vec<(u64, Arc<CollisionShapes>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Las piezas de colisión de una malla.
pub fn collision_shapes(mesh: &Mesh, c: &Collision) -> Arc<CollisionShapes> {
    let mut h = DefaultHasher::new();
    crate::bake::hash_mesh(mesh, &mut h);
    serde_json::to_string(c).unwrap_or_default().hash(&mut h);
    let key = h.finish();
    {
        let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, s)) = cache.iter().find(|(k, _)| *k == key) {
            return s.clone();
        }
    }
    let shapes = Arc::new(compute(mesh, c));
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.push((key, shapes.clone()));
    if cache.len() > 32 {
        cache.remove(0);
    }
    shapes
}

/// Las del objeto `index` (las de su original si es una instancia).
pub fn object_shapes(doc: &Document, scene: &EvaluatedScene, index: usize) -> Option<Arc<CollisionShapes>> {
    let o = scene.objects.iter().find(|o| o.index == index)?;
    let c = doc.objects[o.mesh_source].collision.as_ref()?;
    (!o.mesh.is_empty()).then(|| collision_shapes(&o.mesh, c))
}

/// Informe de la colisión del objeto; None si no tiene.
pub fn report(doc: &Document, scene: &EvaluatedScene, index: usize) -> Option<String> {
    object_shapes(doc, scene, index).map(|s| s.summary())
}

fn compute(mesh: &Mesh, c: &Collision) -> CollisionShapes {
    let mesh = &*mesh.without_holes();
    let volume = crate::analyze(mesh).volume.filter(|v| *v > 0.0);
    let parts: Vec<Mesh> = match c.shape {
        CollisionShape::Mesh => vec![mesh.clone()],
        CollisionShape::Box => mesh.bbox().map(|(lo, hi)| box_mesh(lo, hi)).into_iter().collect(),
        CollisionShape::Hull => hull_mesh(&mesh.positions, c.max_vertices()).into_iter().collect(),
        CollisionShape::Convex => decompose(mesh, c.max_hulls(), c.concavity(), volume)
            .iter()
            .filter_map(|pts| hull_mesh(pts, c.max_vertices()))
            .collect(),
    };
    let coverage = volume.map(|v| {
        let total: f64 = parts.iter().filter_map(|p| crate::analyze(p).volume).sum();
        total / v
    });
    CollisionShapes { shape: c.shape, parts: parts.into_iter().map(Arc::new).collect(), coverage }
}

fn box_mesh(lo: DVec3, hi: DVec3) -> Mesh {
    let mut m = Mesh::new();
    for i in 0..8 {
        m.add_vertex(DVec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        ));
    }
    for f in [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]] {
        m.add_face(f.to_vec(), &[]);
    }
    m
}

fn to_m(p: DVec3) -> MVec3 {
    MVec3::new(p.x, p.y, p.z)
}

fn vertices(m: &Manifold) -> Vec<DVec3> {
    let gl = m.get_mesh_gl64(-1);
    let np = gl.num_prop as usize;
    (0..gl.num_vert())
        .map(|v| {
            DVec3::new(
                gl.vert_properties[v * np],
                gl.vert_properties[v * np + 1],
                gl.vert_properties[v * np + 2],
            )
        })
        .collect()
}

fn manifold_mesh(m: &Manifold) -> Mesh {
    let gl = m.get_mesh_gl64(-1);
    let mut out = Mesh::new();
    out.positions = vertices(m);
    for t in 0..gl.num_tri() {
        out.add_face(gl.get_tri_verts(t).map(|i| i as u32).to_vec(), &[]);
    }
    out
}

/// Envolvente convexa de los puntos con `max_vertices` vértices como mucho,
/// con sus caras planas juntas en polígonos. Si hay que quitar vértices, se
/// simplifica, se vuelve a envolver lo que queda y se escala desde el centro
/// hasta recuperar el volumen de la envolvente completa (si no, encogería).
fn hull_mesh(points: &[DVec3], max_vertices: usize) -> Option<Mesh> {
    let mut pts: Vec<MVec3> = points.iter().map(|p| to_m(*p)).collect();
    let full = Manifold::hull(&pts);
    if full.is_empty() || full.volume() <= 0.0 {
        return None;
    }
    let target_volume = full.volume();
    let mut hull = full;
    for _ in 0..4 {
        let mesh = manifold_mesh(&hull);
        if mesh.positions.len() <= max_vertices {
            break;
        }
        // Una envolvente con V vértices tiene 2V - 4 triángulos.
        let reduced = crate::simplify::simplify_weighted(&mesh, None, 2 * max_vertices - 4, f64::INFINITY, 0.0);
        pts = reduced.mesh.positions.iter().map(|p| to_m(*p)).collect();
        hull = Manifold::hull(&pts);
        if hull.is_empty() || hull.volume() <= 0.0 {
            return None;
        }
    }
    let mut mesh = manifold_mesh(&hull);
    let ratio = target_volume / hull.volume();
    if ratio > 1.0 + 1e-9 {
        let center = mesh.positions.iter().sum::<DVec3>() / mesh.positions.len() as f64;
        let s = ratio.cbrt();
        for p in &mut mesh.positions {
            *p = center + (*p - center) * s;
        }
    }
    // Solo junta lo coplanar (error casi nulo).
    Some(crate::simplify::simplify_weighted(&mesh, None, 0, 1e-12, 0.0).mesh)
}

/// Un trozo de la descomposición.
struct Part {
    solid: Option<Manifold>,
    points: Vec<DVec3>,
    hull: f64,
    volume: f64,
    /// Ya no mejora al cortarlo.
    done: bool,
    /// La pieza suelta de la malla de la que sale (solo se juntan trozos de la misma).
    origin: usize,
}

impl Part {
    fn of_solid(m: Manifold, origin: usize) -> Part {
        let points = vertices(&m);
        let hull = hull_volume(&points);
        Part { volume: m.volume(), solid: Some(m), points, hull, done: false, origin }
    }

    fn air(&self) -> f64 {
        if self.done || self.solid.is_none() {
            0.0
        } else {
            (self.hull - self.volume).max(0.0)
        }
    }
}

/// Conjuntos de puntos cuyas envolventes cubren la malla siguiendo sus huecos.
fn decompose(mesh: &Mesh, max_hulls: usize, concavity: f64, volume: Option<f64>) -> Vec<Vec<DVec3>> {
    let all = vec![true; mesh.faces.len()];
    let pieces = crate::ops::connected_regions(mesh, &all, &mesh.edge_faces());
    let mut parts: Vec<Part> = Vec::new();
    for (origin, piece) in pieces.iter().enumerate() {
        let solid = crate::boolean::is_closed(mesh, piece)
            .then(|| crate::boolean::to_manifold(mesh, piece).ok())
            .flatten()
            .filter(|m| !m.is_empty() && m.volume() > 0.0);
        match solid {
            Some(m) => parts.push(Part::of_solid(m, origin)),
            None => {
                let mut points: Vec<DVec3> = piece
                    .iter()
                    .flat_map(|&f| mesh.faces[f].verts.iter().map(|&v| mesh.positions[v as usize]))
                    .collect();
                points.dedup();
                let hull = hull_volume(&points);
                parts.push(Part { solid: None, points, hull, volume: hull, done: true, origin });
            }
        }
    }
    let reference = volume.unwrap_or_else(|| parts.iter().map(|p| p.hull).sum());
    // Se corta hasta el doble de envolventes y, desde cada paso que pasa de
    // `max_hulls`, se juntan los trozos que menos aire añaden: el orden voraz
    // de los cortes no siempre gasta bien las piezas (una silla con 6 no
    // quedaba en asiento, respaldo y patas). Gana lo que deje menos volumen,
    // cortar sin más incluido.
    let limit = if max_hulls <= 1 { max_hulls } else { 2 * max_hulls };
    let mut best: Option<(f64, Vec<Vec<DVec3>>)> = None;
    let mut consider = |parts: &[Part]| {
        let mut copy: Vec<Part> = parts
            .iter()
            .map(|p| Part { solid: None, points: p.points.clone(), done: true, ..*p })
            .collect();
        merge(&mut copy, max_hulls);
        let total: f64 = copy.iter().map(|p| p.hull).sum();
        if best.as_ref().is_none_or(|b| total < b.0 * (1.0 - 1e-9)) {
            best = Some((total, copy.into_iter().map(|p| p.points).collect()));
        }
    };
    while parts.len() < limit {
        if parts.len() >= max_hulls {
            consider(&parts);
        }
        let Some((i, air)) =
            parts.iter().enumerate().map(|(i, p)| (i, p.air())).max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        if air <= concavity * reference {
            break;
        }
        let origin = parts[i].origin;
        match split_part(&parts[i], limit - parts.len() + 1) {
            Some((a, b)) => {
                parts[i] = Part::of_solid(a, origin);
                parts.push(Part::of_solid(b, origin));
            }
            None => parts[i].done = true,
        }
    }
    consider(&parts);
    let points = best.map(|b| b.1).unwrap_or_default();
    points.into_iter().filter(|p| p.len() >= 4).collect()
}

/// Junta trozos de la misma pieza, el par cuya envolvente común añade menos
/// volumen cada vez, hasta que queden `max` (o no haya pares).
fn merge(parts: &mut Vec<Part>, max: usize) {
    if parts.len() <= max {
        return;
    }
    let union = |a: &Part, b: &Part| -> (f64, Vec<DVec3>) {
        let points: Vec<DVec3> = a.points.iter().chain(&b.points).copied().collect();
        (hull_volume(&points), points)
    };
    // Lo que añade juntar cada par (i < j).
    let mut cost: HashMap<(usize, usize), f64> = HashMap::new();
    for i in 0..parts.len() {
        for j in i + 1..parts.len() {
            if parts[i].origin == parts[j].origin {
                cost.insert((i, j), union(&parts[i], &parts[j]).0 - parts[i].hull - parts[j].hull);
            }
        }
    }
    while parts.len() > max {
        let Some((&(i, j), _)) = cost.iter().min_by(|a, b| a.1.total_cmp(b.1).then(a.0.cmp(b.0))) else {
            return;
        };
        let (hull, points) = union(&parts[i], &parts[j]);
        let b = parts.swap_remove(j);
        let a = &mut parts[i];
        *a = Part { solid: None, points, hull, volume: a.volume + b.volume, done: true, origin: a.origin };
        // Los índices: j desaparece y el último pasa a j.
        let last = parts.len();
        cost.retain(|&(x, y), _| x != i && y != i && x != j && y != j);
        cost = cost
            .into_iter()
            .map(|((x, y), c)| {
                let (x, y) = (if x == last { j } else { x }, if y == last { j } else { y });
                ((x.min(y), x.max(y)), c)
            })
            .collect();
        for k in 0..parts.len() {
            if k != i && parts[k].origin == parts[i].origin {
                let c = union(&parts[i], &parts[k]).0 - parts[i].hull - parts[k].hull;
                cost.insert((i.min(k), i.max(k)), c);
            }
        }
    }
}

/// Direcciones de corte de una pieza: los ejes del objeto, los ejes
/// principales de sus puntos y las normales de sus caras más grandes, sin
/// repetir (las que se separan menos de ~8° cuentan como la misma).
fn split_directions(mesh: &Mesh) -> Vec<DVec3> {
    let mut dirs: Vec<DVec3> = vec![DVec3::X, DVec3::Y, DVec3::Z];
    let add = |d: DVec3, dirs: &mut Vec<DVec3>| {
        let d = d.normalize_or_zero();
        if d != DVec3::ZERO && dirs.iter().all(|e| e.dot(d).abs() < 0.99) {
            dirs.push(d);
        }
    };
    for axis in principal_axes(&mesh.positions) {
        add(axis, &mut dirs);
    }
    // Área de las caras por dirección (con su opuesta).
    let mut normals: Vec<(DVec3, f64)> = Vec::new();
    for f in 0..mesh.faces.len() {
        let area = mesh.face_area(f);
        let (n, _) = canonical(mesh.face_normal(f), 0.0);
        match normals.iter_mut().find(|(m, _)| m.dot(n) > 0.99) {
            Some(entry) => entry.1 += area,
            None => normals.push((n, area)),
        }
    }
    normals.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (n, _) in normals.into_iter().take(4) {
        add(n, &mut dirs);
    }
    dirs
}

/// Ejes principales (autovectores de la covarianza) de unos puntos, por
/// rotaciones de Jacobi.
fn principal_axes(points: &[DVec3]) -> Vec<DVec3> {
    if points.len() < 3 {
        return Vec::new();
    }
    let mean = points.iter().sum::<DVec3>() / points.len() as f64;
    let mut a = [[0.0f64; 3]; 3];
    for p in points {
        let d = *p - mean;
        for i in 0..3 {
            for j in 0..3 {
                a[i][j] += d[i] * d[j];
            }
        }
    }
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..32 {
        let (mut p, mut q, mut largest) = (0, 1, 0.0);
        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            if a[i][j].abs() > largest {
                (p, q, largest) = (i, j, a[i][j].abs());
            }
        }
        let scale = a[0][0].abs() + a[1][1].abs() + a[2][2].abs();
        if largest <= 1e-12 * scale.max(1e-300) {
            break;
        }
        let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
        let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
        let t = if theta == 0.0 { 1.0 } else { t };
        let (c, s) = (1.0 / (t * t + 1.0).sqrt(), t / (t * t + 1.0).sqrt());
        // A' = Jᵀ A J con J la rotación en el plano (p, q).
        for k in 0..3 {
            let (akp, akq) = (a[k][p], a[k][q]);
            a[k][p] = c * akp - s * akq;
            a[k][q] = s * akp + c * akq;
        }
        for k in 0..3 {
            let (apk, aqk) = (a[p][k], a[q][k]);
            a[p][k] = c * apk - s * aqk;
            a[q][k] = s * apk + c * aqk;
        }
        for row in &mut v {
            let (vp, vq) = (row[p], row[q]);
            row[p] = c * vp - s * vq;
            row[q] = s * vp + c * vq;
        }
    }
    (0..3).map(|k| DVec3::new(v[0][k], v[1][k], v[2][k])).collect()
}

/// Los triángulos y las aristas de un sólido, para puntuar cortes sin hacerlos.
struct Shape {
    mesh: Mesh,
    edges: Vec<(u32, u32)>,
    /// Tolerancia de «en el plano».
    eps: f64,
}

impl Shape {
    fn of(solid: &Manifold) -> Shape {
        let mesh = manifold_mesh(solid);
        let mut edges: Vec<(u32, u32)> =
            mesh.faces.iter().flat_map(|f| f.edges()).map(|(a, b)| (a.min(b), a.max(b))).collect();
        edges.sort_unstable();
        edges.dedup();
        let eps = mesh.bbox().map_or(0.0, |(lo, hi)| 1e-10 * (hi - lo).length());
        Shape { mesh, edges, eps }
    }

    fn points(&self) -> &[DVec3] {
        &self.mesh.positions
    }

    /// Volumen de las envolventes de las dos mitades del corte por el plano
    /// `normal · p = offset`, sin cortar: los vértices de cada mitad son los
    /// suyos más los puntos donde las aristas cruzan el plano. None si el plano
    /// no deja vértices a los dos lados.
    fn cut_score(&self, normal: DVec3, offset: f64) -> Option<f64> {
        let p = &self.mesh.positions;
        let d: Vec<f64> = p.iter().map(|q| q.dot(normal) - offset).collect();
        let (mut above, mut below) = (Vec::new(), Vec::new());
        let (mut any_above, mut any_below) = (false, false);
        for (q, &dq) in p.iter().zip(&d) {
            if dq > self.eps {
                above.push(*q);
                any_above = true;
            } else if dq < -self.eps {
                below.push(*q);
                any_below = true;
            } else {
                above.push(*q);
                below.push(*q);
            }
        }
        if !(any_above && any_below) {
            return None;
        }
        for &(a, b) in &self.edges {
            let (da, db) = (d[a as usize], d[b as usize]);
            if (da > self.eps && db < -self.eps) || (da < -self.eps && db > self.eps) {
                let x = p[a as usize].lerp(p[b as usize], da / (da - db));
                above.push(x);
                below.push(x);
            }
        }
        Some(hull_volume(&above) + hull_volume(&below))
    }
}

/// Corta el sólido por el plano; None si una mitad queda vacía.
fn cut(solid: &Manifold, normal: DVec3, offset: f64) -> Option<(Manifold, Manifold)> {
    let (a, b) = solid.split_by_plane(to_m(normal), offset);
    (!a.is_empty() && !b.is_empty() && a.volume() > 0.0 && b.volume() > 0.0).then_some((a, b))
}

/// Un plano de corte con el volumen de las envolventes de sus dos mitades.
#[derive(Clone, Copy)]
struct Plane {
    score: f64,
    normal: DVec3,
    offset: f64,
}

impl Plane {
    fn try_on(shape: &Shape, normal: DVec3, offset: f64, best: &mut Option<Plane>) -> f64 {
        let score = shape.cut_score(normal, offset).unwrap_or(f64::INFINITY);
        if score.is_finite() && best.is_none_or(|b| score < b.score) {
            *best = Some(Plane { score, normal, offset });
        }
        score
    }
}

fn extent(points: &[DVec3], normal: DVec3) -> (f64, f64) {
    points.iter().map(|p| p.dot(normal)).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
        (lo.min(x), hi.max(x))
    })
}

/// El plano con la normal en el sentido de `(1, 1e-3, 1e-6)`, para comparar.
fn canonical(n: DVec3, offset: f64) -> (DVec3, f64) {
    if n.dot(DVec3::new(1.0, 1e-3, 1e-6)) < 0.0 { (-n, -offset) } else { (n, offset) }
}

/// Planos que pasan por las aristas cóncavas del sólido (los de sus dos caras,
/// como en CoACD): cortar por ellos deja la arista convexa en las dos mitades.
/// Los planos casi iguales se juntan y se quedan los `limit` con más arista
/// cóncava (longitud por ángulo).
fn concave_planes(shape: &Shape, limit: usize) -> Vec<(DVec3, f64)> {
    let mesh = &shape.mesh;
    let Some((lo, hi)) = mesh.bbox() else { return Vec::new() };
    let tolerance = 1e-3 * (hi - lo).length();
    let mut edges: Vec<((u32, u32), Vec<usize>)> = mesh.edge_faces().into_iter().collect();
    edges.sort_by_key(|(k, _)| *k);
    let mut planes: Vec<(DVec3, f64, f64)> = Vec::new();
    for ((a, b), faces) in edges {
        let [f1, f2] = faces[..] else { continue };
        let (pa, pb) = (mesh.positions[a as usize], mesh.positions[b as usize]);
        let (n1, n2) = (mesh.face_normal(f1), mesh.face_normal(f2));
        // El vértice de f2 que no está en la arista, delante de la cara f1: cóncava.
        let Some(&far) = mesh.faces[f2].verts.iter().find(|&&v| v != a && v != b) else { continue };
        let to_far = mesh.positions[far as usize] - pa;
        if to_far.dot(n1) <= 0.02 * to_far.length() {
            continue;
        }
        let weight = (pb - pa).length() * n1.angle_between(n2);
        for n in [n1, n2] {
            let (n, offset) = canonical(n, n.dot(pa));
            match planes.iter_mut().find(|(m, d, _)| m.dot(n) > 0.9995 && (d - offset).abs() < tolerance) {
                Some(entry) => entry.2 += weight,
                None => planes.push((n, offset, weight)),
            }
        }
    }
    planes.sort_by(|a, b| b.2.total_cmp(&a.2));
    planes.into_iter().take(limit).map(|(n, d, _)| (n, d)).collect()
}

/// El plano que deja menos aire: 7 posiciones por cada dirección de
/// `split_directions`, las tres mejores afinadas por sección áurea, y los
/// planos de las aristas cóncavas.
fn best_plane(shape: &Shape) -> Option<Plane> {
    let points = shape.points();
    let mut best: Option<Plane> = None;
    // Primero los cóncavos: a igual aire, gana el que pasa justo por la arista.
    for (normal, offset) in concave_planes(shape, 12) {
        Plane::try_on(shape, normal, offset, &mut best);
    }
    // (aire, dirección, extensión y posición en octavos) de la mejor muestra de cada dirección.
    let mut samples: Vec<(f64, DVec3, f64, f64, usize)> = Vec::new();
    for normal in split_directions(&shape.mesh) {
        let (lo, hi) = extent(points, normal);
        if hi - lo <= 1e-9 {
            continue;
        }
        let mut best_here = (f64::INFINITY, 0);
        for k in 1..8 {
            let score = Plane::try_on(shape, normal, lo + (hi - lo) * k as f64 / 8.0, &mut best);
            if score < best_here.0 {
                best_here = (score, k);
            }
        }
        if best_here.0.is_finite() {
            samples.push((best_here.0, normal, lo, hi, best_here.1));
        }
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    for &(_, normal, lo, hi, k) in samples.iter().take(3) {
        // Sección áurea entre las muestras vecinas.
        let mut score = |t: f64| Plane::try_on(shape, normal, lo + (hi - lo) * t / 8.0, &mut best);
        const R: f64 = 0.381_966_011_250_105;
        let (mut a, mut b) = (k as f64 - 1.0, k as f64 + 1.0);
        let (mut c, mut d) = (a + R * (b - a), b - R * (b - a));
        let (mut fc, mut fd) = (score(c), score(d));
        for _ in 0..5 {
            if fc < fd {
                (b, d, fd) = (d, c, fc);
                c = a + R * (b - a);
                fc = score(c);
            } else {
                (a, c, fc) = (c, d, fd);
                d = b - R * (b - a);
                fd = score(d);
            }
        }
    }
    best
}

/// Lo menos que suman las envolventes del sólido partido en 2^depth piezas
/// como mucho, cortando cada vez por el mejor plano.
fn refined(solid: &Manifold, depth: u32) -> f64 {
    let shape = Shape::of(solid);
    let hull = hull_volume(shape.points());
    if depth == 0 {
        return hull;
    }
    match best_plane(&shape) {
        Some(p) if p.score < hull => match (depth > 1).then(|| cut(solid, p.normal, p.offset)).flatten() {
            Some((a, b)) => (refined(&a, depth - 1) + refined(&b, depth - 1)).min(p.score),
            None => p.score,
        },
        _ => hull,
    }
}

/// El corte que conviene hacer en la pieza (que puede acabar en `room`
/// envolventes), si alguno quita bastante aire. Si ninguno lo quita de una
/// vez (un anillo partido por la mitad deja dos C con la misma envolvente),
/// mira más cortes adelante: el mejor plano y los que pasan por el centro,
/// con cada mitad partida a su vez hasta en 4 piezas si caben.
fn split_part(part: &Part, room: usize) -> Option<(Manifold, Manifold)> {
    let solid = part.solid.as_ref()?;
    let shape = Shape::of(solid);
    let goal = part.hull - 0.25 * part.air();
    let best = best_plane(&shape)?;
    if best.score < goal {
        return cut(solid, best.normal, best.offset);
    }
    let depth = match room {
        8.. => 2,
        4..=7 => 1,
        _ => return None,
    };
    let center = part.points.iter().sum::<DVec3>() / part.points.len() as f64;
    let mut planes = vec![(best.normal, best.offset)];
    let mut dirs: Vec<DVec3> = vec![DVec3::X, DVec3::Y, DVec3::Z];
    for axis in principal_axes(&part.points) {
        if dirs.iter().all(|d| d.dot(axis).abs() < 0.99) {
            dirs.push(axis);
        }
    }
    planes.extend(dirs.into_iter().map(|n| (n, center.dot(n))));
    let (total, a, b) = planes
        .into_iter()
        .filter_map(|(n, o)| cut(solid, n, o))
        .map(|(a, b)| (refined(&a, depth) + refined(&b, depth), a, b))
        .min_by(|x, y| x.0.total_cmp(&y.0))?;
    (total < goal).then_some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh(ops: &str) -> Mesh {
        let doc =
            Document::from_json(&format!(r#"{{"name": "x", "objects": [{{"name": "a", "ops": {ops}}}]}}"#))
                .unwrap();
        crate::evaluate(&doc).unwrap().objects[0].mesh.as_ref().clone()
    }

    fn convex(m: &Mesh) -> bool {
        // Todos los vértices quedan detrás del plano de cada cara.
        (0..m.faces.len()).all(|f| {
            let n = m.face_normal(f);
            let p = m.face_center(f);
            m.positions.iter().all(|q| (*q - p).dot(n) < 1e-7)
        })
    }

    #[test]
    fn hull_of_a_sphere_respects_the_vertex_limit() {
        let m = mesh(r#"[{"op": "sphere", "segments": 32, "rings": 16}]"#);
        let s = collision_shapes(&m, &Collision { max_vertices: 24, ..Collision::default() });
        assert_eq!(s.parts.len(), 1);
        let hull = &s.parts[0];
        assert!(hull.positions.len() <= 24, "{}", hull.positions.len());
        assert!(convex(hull));
        assert!(crate::analyze(hull).issues().is_empty());
        let c = s.coverage.unwrap();
        assert!((0.97..1.03).contains(&c), "{c}");
        assert!(s.summary().starts_with("colisión hull: 1 pieza"), "{}", s.summary());
    }

    #[test]
    fn box_and_mesh_shapes() {
        let m = mesh(r#"[{"op": "cylinder", "radius": 0.5, "height": 2}]"#);
        let b = collision_shapes(&m, &Collision { shape: CollisionShape::Box, ..Collision::default() });
        assert_eq!(b.parts[0].faces.len(), 6);
        assert!((crate::analyze(&b.parts[0]).volume.unwrap() - 2.0).abs() < 1e-9);
        assert!(crate::analyze(&b.parts[0]).issues().is_empty());
        let t = collision_shapes(&m, &Collision { shape: CollisionShape::Mesh, ..Collision::default() });
        assert_eq!(t.parts[0].faces.len(), m.faces.len());
    }

    #[test]
    fn convex_decomposition_follows_the_hole() {
        // Una U: una sola envolvente llena el hueco; la descomposición no.
        let u = mesh(
            r#"[{"op": "cube", "size": [3, 1, 1], "center": [0, 0.5, 0]},
                {"op": "cube", "size": [1, 2, 1], "center": [0, 1.5, 0], "tag": "hueco"},
                {"op": "boolean", "operation": "difference", "select": "hueco"}]"#,
        );
        // El cubo de 3x1x1 menos el hueco central de 1x0.5: volumen 2.5.
        let v = crate::analyze(&u).volume.unwrap();
        assert!((v - 2.5).abs() < 1e-6, "{v}");
        let hull = collision_shapes(&u, &Collision::default());
        assert!(hull.coverage.unwrap() > 1.15);
        let parts =
            collision_shapes(&u, &Collision { shape: CollisionShape::Convex, ..Collision::default() });
        assert!((2..=4).contains(&parts.parts.len()), "{}", parts.parts.len());
        let c = parts.coverage.unwrap();
        assert!((0.99..1.05).contains(&c), "{c}");
        assert!(parts.parts.iter().all(|p| convex(p) && crate::analyze(p).issues().is_empty()));
        // Dos piezas sueltas, dos envolventes como mínimo.
        let two = mesh(r#"[{"op": "cube"}, {"op": "sphere", "center": [3, 0, 0]}]"#);
        let s = collision_shapes(&two, &Collision { shape: CollisionShape::Convex, ..Collision::default() });
        assert_eq!(s.parts.len(), 2);
        let one = collision_shapes(
            &u,
            &Collision { shape: CollisionShape::Convex, max_hulls: 1, ..Collision::default() },
        );
        assert_eq!(one.parts.len(), 1);
    }

    #[test]
    fn convex_decomposition_cuts_tilted_pieces() {
        // La misma U girada en diagonal: los cortes siguen sus ejes, no los del objeto.
        let u = mesh(
            r#"[{"op": "cube", "size": [3, 1, 1], "center": [0, 0.5, 0]},
                {"op": "cube", "size": [1, 2, 1], "center": [0, 1.5, 0], "tag": "hueco"},
                {"op": "boolean", "operation": "difference", "select": "hueco"},
                {"op": "rotate", "degrees": [20, 30, 35]}]"#,
        );
        let parts =
            collision_shapes(&u, &Collision { shape: CollisionShape::Convex, ..Collision::default() });
        let c = parts.coverage.unwrap();
        // Igual que la U recta: 3 piezas y apenas aire.
        assert_eq!(parts.parts.len(), 3);
        assert!((0.99..1.02).contains(&c), "{c}");
        assert!(parts.parts.iter().all(|p| convex(p) && crate::analyze(p).issues().is_empty()));
    }

    fn convex_parts(m: &Mesh, max_hulls: u32) -> Arc<CollisionShapes> {
        let s = collision_shapes(m, &Collision { shape: CollisionShape::Convex, max_hulls, ..Collision::default() });
        assert!(s.parts.iter().all(|p| convex(p) && crate::analyze(p).issues().is_empty()));
        s
    }

    #[test]
    fn convex_decomposition_cuts_through_concave_edges() {
        // Una cruz girada: los planos de las esquinas interiores la parten en
        // una barra y dos medias barras.
        let cross = mesh(
            r#"[{"op": "prism", "points": [[-0.2,1],[0.2,1],[0.2,0.2],[1,0.2],[1,-0.2],[0.2,-0.2],
                [0.2,-1],[-0.2,-1],[-0.2,-0.2],[-1,-0.2],[-1,0.2],[-0.2,0.2]], "height": 0.4,
                "rotation": [10, 25, 40]}]"#,
        );
        let s = convex_parts(&cross, 8);
        let c = s.coverage.unwrap();
        assert_eq!(s.parts.len(), 3);
        assert!(c < 1.01, "{c}");
    }

    #[test]
    fn convex_decomposition_looks_ahead_in_rings() {
        // Ningún corte solo quita aire a un anillo (las dos mitades en C
        // envuelven lo mismo): hay que mirar un corte más allá.
        let torus = mesh(r#"[{"op": "torus", "radius": 1, "tube": 0.25}]"#);
        assert!(collision_shapes(&torus, &Collision::default()).coverage.unwrap() > 1.8);
        let s = convex_parts(&torus, 8);
        let c = s.coverage.unwrap();
        assert!((6..=8).contains(&s.parts.len()) && c < 1.12, "{} {c}", s.parts.len());
        // Una taza de pared fina necesita más piezas y mira dos cortes adelante.
        let cup = mesh(
            r#"[{"op": "lathe", "points": [[0,0],[0.5,0],[0.5,1],[0.45,1],[0.45,0.1],[0,0.1]], "segments": 24}]"#,
        );
        assert!(collision_shapes(&cup, &Collision::default()).coverage.unwrap() > 3.5);
        let c = convex_parts(&cup, 16).coverage.unwrap();
        assert!(c < 1.4, "{c}");
    }

    /// Una silla de tablas: asiento, respaldo y cuatro patas.
    const CHAIR: &str = r#"[{"op": "cube", "size": [0.44, 0.04, 0.44], "center": [0, 0.45, 0]},
        {"op": "cube", "size": [0.04, 0.45, 0.04], "center": [0.2, 0.225, 0.2]},
        {"op": "cube", "size": [0.04, 0.45, 0.04], "center": [-0.2, 0.225, 0.2]},
        {"op": "cube", "size": [0.04, 0.45, 0.04], "center": [0.2, 0.225, -0.2]},
        {"op": "cube", "size": [0.04, 0.45, 0.04], "center": [-0.2, 0.225, -0.2]},
        {"op": "cube", "size": [0.44, 0.4, 0.04], "center": [0, 0.67, -0.2]},
        {"op": "boolean", "operation": "union"}]"#;

    #[test]
    fn convex_decomposition_merges_back_what_greedy_cut_badly() {
        // Con 6 piezas, cortando sin más salía 1.23 de volumen; cortando
        // hasta 12 y juntando, asiento, respaldo y patas.
        let s = convex_parts(&mesh(CHAIR), 6);
        let c = s.coverage.unwrap();
        assert!(s.parts.len() == 6 && c < 1.06, "{} {c}", s.parts.len());
    }

    /// Aire y tiempo de la descomposición en varias formas (`--ignored --nocapture`).
    #[test]
    #[ignore]
    fn convex_quality() {
        let cup = r#"[{"op": "lathe", "points": [[0,0],[0.5,0],[0.5,1],[0.45,1],[0.45,0.1],[0,0.1]], "segments": 24}]"#;
        let chair = CHAIR;
        let cases = [
            ("toro", r#"[{"op": "torus", "radius": 1, "tube": 0.25}]"#.to_string(), [4, 8, 16]),
            ("taza", cup.to_string(), [8, 16, 32]),
            ("silla", chair.to_string(), [4, 6, 8]),
            ("arco", r#"[{"op": "torus", "radius": 1, "tube": 0.2, "rotation": [90, 0, 0]}, {"op": "cube", "size": [3, 1.5, 1], "center": [0, -0.75, 0], "tag": "c"}, {"op": "boolean", "operation": "difference", "select": "c"}]"#.to_string(), [3, 6, 12]),
            ("anillo", r#"[{"op": "torus", "radius": 1, "tube": 0.2}, {"op": "cube", "size": [3, 1.5, 1], "center": [0, -0.75, 0], "tag": "c"}, {"op": "boolean", "operation": "difference", "select": "c"}]"#.to_string(), [3, 6, 12]),
        ];
        for (name, ops, hulls) in cases {
            let m = mesh(&ops);
            for h in hulls {
                let t = std::time::Instant::now();
                let s = convex_parts(&m, h);
                println!("{name} {h}: {} piezas, {:.3} — {:?}", s.parts.len(), s.coverage.unwrap(), t.elapsed());
            }
        }
    }

    #[test]
    fn principal_axes_follow_a_diagonal_bar() {
        let dir = DVec3::new(1.0, 2.0, -0.5).normalize();
        let side = dir.any_orthonormal_vector();
        let points: Vec<DVec3> =
            (0..40).map(|i| dir * (i as f64 * 0.1) + side * (i % 2) as f64 * 0.05).collect();
        let axes = principal_axes(&points);
        assert!(axes.iter().any(|a| a.dot(dir).abs() > 0.999), "{axes:?}");
        for i in 0..3 {
            for j in 0..3 {
                let d = axes[i].dot(axes[j]);
                assert!((d - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9);
            }
        }
    }
}
