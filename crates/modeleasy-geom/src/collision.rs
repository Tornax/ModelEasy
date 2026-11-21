//! Mallas de colisión: caja, envolvente convexa, descomposición en varias
//! envolventes o la propia malla. Como los LOD, se calculan cuando hacen falta
//! (exportar, vistas previas, interfaz) y se recuerdan por su contenido.
//!
//! La descomposición (`convex`) parte cada pieza cerrada con planos: en cada
//! paso corta la pieza con más volumen de aire dentro de su envolvente por el
//! plano que deja menos aire entre las dos mitades (perpendicular a los ejes
//! del objeto, a los ejes principales de la pieza o a sus caras más grandes,
//! así que las piezas en diagonal se cortan igual de bien), hasta
//! que el aire de todas cabe en `concavity` o se llega a `max_hulls`. Los cortes
//! los hace Manifold, así que cada mitad sigue siendo un sólido cerrado.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use glam::DVec3;
use manifold_rust::linalg::Vec3 as MVec3;
use manifold_rust::manifold::Manifold;
use modeleasy_core::{Collision, CollisionShape, Document};

use crate::eval::EvaluatedScene;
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
                s += " (! mucho aire: prueba shape convex o sube max_hulls)";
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

fn hull_volume(points: &[DVec3]) -> f64 {
    if points.len() < 4 {
        return 0.0;
    }
    let pts: Vec<MVec3> = points.iter().map(|p| to_m(*p)).collect();
    Manifold::hull(&pts).volume()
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
}

impl Part {
    fn of_solid(m: Manifold) -> Part {
        let points = vertices(&m);
        let hull = hull_volume(&points);
        Part { volume: m.volume(), solid: Some(m), points, hull, done: false }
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
    for piece in &pieces {
        let solid = crate::boolean::is_closed(mesh, piece)
            .then(|| crate::boolean::to_manifold(mesh, piece).ok())
            .flatten()
            .filter(|m| !m.is_empty() && m.volume() > 0.0);
        match solid {
            Some(m) => parts.push(Part::of_solid(m)),
            None => {
                let mut points: Vec<DVec3> = piece
                    .iter()
                    .flat_map(|&f| mesh.faces[f].verts.iter().map(|&v| mesh.positions[v as usize]))
                    .collect();
                points.dedup();
                let hull = hull_volume(&points);
                parts.push(Part { solid: None, points, hull, volume: hull, done: true });
            }
        }
    }
    let reference = volume.unwrap_or_else(|| parts.iter().map(|p| p.hull).sum());
    while parts.len() < max_hulls {
        let Some((i, air)) =
            parts.iter().enumerate().map(|(i, p)| (i, p.air())).max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        if air <= concavity * reference {
            break;
        }
        match best_split(&parts[i]) {
            Some((a, b)) => {
                parts[i] = Part::of_solid(a);
                parts.push(Part::of_solid(b));
            }
            None => parts[i].done = true,
        }
    }
    parts.into_iter().map(|p| p.points).filter(|p| p.len() >= 4).collect()
}

/// Direcciones de corte de una pieza: los ejes del objeto, los ejes
/// principales de sus puntos y las normales de sus caras más grandes, sin
/// repetir (las que se separan menos de ~8° cuentan como la misma).
fn split_directions(solid: &Manifold, points: &[DVec3]) -> Vec<DVec3> {
    let mut dirs: Vec<DVec3> = vec![DVec3::X, DVec3::Y, DVec3::Z];
    let add = |d: DVec3, dirs: &mut Vec<DVec3>| {
        let d = d.normalize_or_zero();
        if d != DVec3::ZERO && dirs.iter().all(|e| e.dot(d).abs() < 0.99) {
            dirs.push(d);
        }
    };
    for axis in principal_axes(points) {
        add(axis, &mut dirs);
    }
    // Área de las caras por dirección (con su opuesta).
    let mesh = manifold_mesh(solid);
    let mut normals: Vec<(DVec3, f64)> = Vec::new();
    for f in 0..mesh.faces.len() {
        let area = mesh.face_area(f);
        let mut n = mesh.face_normal(f);
        if n.dot(DVec3::new(1.0, 1e-3, 1e-6)) < 0.0 {
            n = -n;
        }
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

/// El corte (7 posiciones por dirección de `split_directions`) que deja menos aire.
fn best_split(part: &Part) -> Option<(Manifold, Manifold)> {
    let solid = part.solid.as_ref()?;
    let mut best: Option<(f64, Manifold, Manifold)> = None;
    for normal in split_directions(solid, &part.points) {
        let (lo, hi) = part
            .points
            .iter()
            .map(|p| p.dot(normal))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| (lo.min(x), hi.max(x)));
        if hi - lo <= 1e-9 {
            continue;
        }
        for k in 1..8 {
            let offset = lo + (hi - lo) * k as f64 / 8.0;
            let (a, b) = solid.split_by_plane(to_m(normal), offset);
            if a.is_empty() || b.is_empty() || a.volume() <= 0.0 || b.volume() <= 0.0 {
                continue;
            }
            let score = hull_volume(&vertices(&a)) + hull_volume(&vertices(&b));
            if best.as_ref().is_none_or(|(s, _, _)| score < *s) {
                best = Some((score, a, b));
            }
        }
    }
    let (score, a, b) = best?;
    // Si cortar apenas quita aire, no merece otra envolvente.
    (score < part.hull - 0.25 * part.air()).then_some((a, b))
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
