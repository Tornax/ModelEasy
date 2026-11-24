//! Booleanas entre sólidos con `manifold-rust` (el núcleo de Manifold portado
//! a Rust, sin dependencias nativas).
//!
//! La malla se parte en piezas (caras conectadas por aristas). Las piezas de la
//! selección son la herramienta; cada pieza cerrada del resto que la toca se
//! opera con ella y las demás no cambian. Cada triángulo lleva el número de su
//! cara original (`face_id` de Manifold), así que al volver se reconstruyen los
//! polígonos y se recuperan sus etiquetas y materiales.

use std::collections::{BTreeMap, HashMap};

use glam::DVec3;
use manifold_rust::linalg::Vec3 as MVec3;
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{BooleanEngine, Error as ManifoldError, MeshGL64, OpType};
use modeleasy_core::BoolOp;

use crate::attrs::AttrField;
use crate::mesh::{edge_key, Corner, Face, Mesh};
use crate::ops::connected_regions;

/// La pieza es una superficie cerrada y bien orientada: cada arista la usan
/// exactamente dos de sus caras, en sentidos opuestos.
pub(crate) fn is_closed(mesh: &Mesh, piece: &[usize]) -> bool {
    let mut directed: HashMap<(u32, u32), i32> = HashMap::new();
    for &f in piece {
        for (a, b) in mesh.faces[f].edges() {
            *directed.entry((a, b)).or_default() += 1;
        }
    }
    directed.iter().all(|(&(a, b), &n)| n == 1 && directed.get(&(b, a)) == Some(&1))
}

fn piece_bbox(mesh: &Mesh, piece: &[usize]) -> (DVec3, DVec3) {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for &f in piece {
        for v in mesh.faces[f].all_verts() {
            lo = lo.min(mesh.positions[v as usize]);
            hi = hi.max(mesh.positions[v as usize]);
        }
    }
    (lo, hi)
}

fn boxes_overlap(a: (DVec3, DVec3), b: (DVec3, DVec3)) -> bool {
    let pad = ((a.1 - a.0).max_element() + (b.1 - b.0).max_element()) * 1e-9;
    (0..3).all(|i| a.0[i] <= b.1[i] + pad && b.0[i] <= a.1[i] + pad)
}

fn status_error(m: &Manifold) -> Option<String> {
    match m.status() {
        ManifoldError::NoError => None,
        e => Some(e.to_str().to_lowercase()),
    }
}

/// Pasa una pieza cerrada a Manifold; cada triángulo recuerda su cara.
pub(crate) fn to_manifold(mesh: &Mesh, piece: &[usize]) -> Result<Manifold, String> {
    let mut local: HashMap<u32, u64> = HashMap::new();
    let mut gl = MeshGL64 { num_prop: 3, ..MeshGL64::default() };
    for &f in piece {
        for t in mesh.face_triangles(f) {
            for v in t {
                let id = *local.entry(v).or_insert_with(|| {
                    gl.vert_properties.extend(mesh.positions[v as usize].to_array());
                    (gl.vert_properties.len() / 3 - 1) as u64
                });
                gl.tri_verts.push(id);
            }
            gl.face_id.push(f as u64);
        }
    }
    let m = Manifold::from_mesh_gl64(&gl);
    if status_error(&m).is_none() {
        return Ok(m);
    }
    // Vértices en pajarita y otras rarezas: el motor robusto los acepta.
    let m = Manifold::from_mesh_gl64_robust(&gl);
    match status_error(&m) {
        None => Ok(m),
        Some(e) => Err(format!("la pieza de la cara {} no se puede usar como sólido ({e})", piece[0])),
    }
}

fn combine(parts: Vec<Manifold>, op: OpType) -> Manifold {
    Manifold::batch_boolean_with_engine(&parts, op, BooleanEngine::Auto)
}

/// Añade a `out` el resultado de Manifold, rehaciendo los polígonos: los
/// triángulos de una misma cara original que forman una región conectada
/// vuelven a ser un polígono, con agujeros si los tiene (si sus bordes no son
/// lazos simples, se juntan en polígonos convexos). Las caras desde
/// `caps_from` son tapas provisionales y no vuelven.
#[allow(clippy::too_many_arguments)]
fn append_result(
    out: &mut Mesh,
    src: &Mesh,
    m: &Manifold,
    is_tool_face: &[bool],
    tool_tag: Option<u16>,
    fields: &[Option<AttrField>],
    caps_from: usize,
) -> Result<(), String> {
    if let Some(e) = status_error(m) {
        return Err(format!("la booleana falló ({e})"));
    }
    let gl = m.get_mesh_gl64(-1);
    let np = gl.num_prop as usize;
    let base = out.positions.len() as u32;
    for v in 0..gl.num_vert() {
        let p = &gl.vert_properties[v * np..v * np + 3];
        out.positions.push(DVec3::new(p[0], p[1], p[2]));
    }
    let tri = |t: usize| -> [u32; 3] { gl.get_tri_verts(t).map(|i| base + i as u32) };

    let mut by_face: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for t in 0..gl.num_tri() {
        let id = gl.face_id.get(t).copied().unwrap_or(u64::MAX);
        by_face.entry(id).or_default().push(t);
    }
    for (id, tris) in by_face {
        if id as usize >= caps_from && id != u64::MAX {
            continue;
        }
        let source = src.faces.get(id as usize);
        let field = fields.get(id as usize).and_then(Option::as_ref);
        let make = |verts: Vec<u32>, holes: Vec<Vec<u32>>| -> Face {
            let mut face = Face::new(Vec::new());
            match field {
                Some(field) => {
                    let corners: Vec<Corner> = verts
                        .iter()
                        .chain(holes.iter().flatten())
                        .map(|&v| field.eval(out.positions[v as usize]))
                        .collect();
                    face.set_loops(verts, holes, &corners);
                }
                None => {
                    face.verts = verts;
                    face.holes = holes;
                }
            }
            if let Some(s) = source {
                face.tags = s.tags.clone();
                face.material = s.material;
                face.shading = s.shading;
                if is_tool_face[id as usize] {
                    if let Some(t) = tool_tag {
                        face.add_tag(t);
                    }
                }
            }
            face
        };
        let mut faces = Vec::new();
        for cluster in tri_clusters(&tris, &tri) {
            let tris: Vec<[u32; 3]> = cluster.iter().map(|&t| tri(t)).collect();
            // La de los triángulos: las caras de la herramienta vuelven al revés al restar.
            let normal = tris_normal(&tris, &out.positions);
            match boundary_loops(&tris, &out.positions, normal) {
                Some((outer, holes)) => faces.push(make(outer, holes)),
                None => {
                    for lp in convex_merge(tris, &out.positions, normal) {
                        faces.push(make(lp, Vec::new()));
                    }
                }
            }
        }
        out.faces.extend(faces);
    }
    Ok(())
}

/// Normal media (por área) de unos triángulos.
pub(crate) fn tris_normal(tris: &[[u32; 3]], positions: &[DVec3]) -> DVec3 {
    let sum: DVec3 = tris
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| positions[v as usize]);
            (b - a).cross(c - a)
        })
        .sum();
    sum.normalize_or_zero()
}

/// Une en un solo sólido las piezas cerradas de `src` y las envolventes
/// convexas de `hulls`; cada envolvente toma las etiquetas y el material de
/// la cara de `src` que la acompaña.
pub(crate) fn union_solids(src: &Mesh, hulls: &[(Vec<DVec3>, usize)]) -> Result<Mesh, String> {
    let all = vec![true; src.faces.len()];
    let pieces = connected_regions(src, &all, &src.edge_faces());
    let mut parts = pieces.iter().map(|p| to_manifold(src, p)).collect::<Result<Vec<_>, _>>()?;
    // Cada plano de cada envolvente es una cara nueva de `faces` (copia de la
    // de referencia), para que sus triángulos vuelvan a juntarse en un polígono.
    let mut faces = src.clone();
    for (points, reference) in hulls {
        let pts: Vec<MVec3> = points.iter().map(|p| MVec3::new(p.x, p.y, p.z)).collect();
        let hull = Manifold::hull(&pts);
        if status_error(&hull).is_some() || hull.is_empty() {
            continue;
        }
        let mut gl = hull.get_mesh_gl64(-1);
        let np = gl.num_prop as usize;
        let at = |gl: &MeshGL64, i: u64| {
            let k = i as usize * np;
            DVec3::new(gl.vert_properties[k], gl.vert_properties[k + 1], gl.vert_properties[k + 2])
        };
        let mut planes: Vec<(DVec3, f64, u64)> = Vec::new();
        let mut ids = Vec::with_capacity(gl.num_tri());
        for t in 0..gl.num_tri() {
            let [a, b, c] = gl.get_tri_verts(t).map(|i| at(&gl, i));
            let n = (b - a).cross(c - a).normalize_or_zero();
            let d = n.dot(a);
            let id = match planes.iter().find(|(m, e, _)| m.dot(n) > 1.0 - 1e-9 && (e - d).abs() < 1e-9) {
                Some(&(_, _, id)) => id,
                None => {
                    let verts = [a, b, c].map(|p| faces.add_vertex(p)).to_vec();
                    let mut face = Face::new(verts);
                    face.tags = src.faces[*reference].tags.clone();
                    face.material = src.faces[*reference].material;
                    face.shading = src.faces[*reference].shading;
                    faces.faces.push(face);
                    let id = (faces.faces.len() - 1) as u64;
                    planes.push((n, d, id));
                    id
                }
            };
            ids.push(id);
        }
        gl.face_id = ids;
        let hull = Manifold::from_mesh_gl64(&gl);
        if status_error(&hull).is_none() {
            parts.push(hull);
        }
    }
    let solid = combine(parts, OpType::Add);
    let mut out = Mesh {
        positions: Vec::new(),
        faces: Vec::new(),
        tag_names: src.tag_names.clone(),
        material_names: src.material_names.clone(),
        mask_names: src.mask_names.clone(),
        copies: Vec::new(),
    };
    let fields = crate::attrs::face_fields(&faces);
    append_result(&mut out, &faces, &solid, &vec![false; faces.faces.len()], None, &fields, usize::MAX)?;
    out.remove_unused_vertices();
    Ok(out)
}

/// Grupos de triángulos conectados por aristas.
pub(crate) fn tri_clusters(tris: &[usize], tri: &impl Fn(usize) -> [u32; 3]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..tris.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut first: HashMap<(u32, u32), usize> = HashMap::new();
    for (k, &t) in tris.iter().enumerate() {
        let v = tri(t);
        for i in 0..3 {
            let key = edge_key(v[i], v[(i + 1) % 3]);
            match first.get(&key) {
                Some(&j) => {
                    let (a, b) = (find(&mut parent, k), find(&mut parent, j));
                    if a != b {
                        parent[a] = b;
                    }
                }
                None => {
                    first.insert(key, k);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for k in 0..tris.len() {
        let root = find(&mut parent, k);
        groups.entry(root).or_default().push(tris[k]);
    }
    groups.into_values().collect()
}

/// El borde de un grupo de triángulos si es un único bucle simple.
pub(crate) fn boundary_loop(cluster: &[usize], tri: &impl Fn(usize) -> [u32; 3]) -> Option<Vec<u32>> {
    if cluster.len() == 1 {
        return Some(tri(cluster[0]).to_vec());
    }
    let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
    for &t in cluster {
        let v = tri(t);
        for i in 0..3 {
            *directed.entry((v[i], v[(i + 1) % 3])).or_default() += 1;
        }
    }
    let mut next: HashMap<u32, u32> = HashMap::new();
    for (&(a, b), &n) in &directed {
        if n != 1 {
            return None;
        }
        if !directed.contains_key(&(b, a)) && next.insert(a, b).is_some() {
            return None;
        }
    }
    let start = *next.keys().min()?;
    let mut lp = vec![start];
    let mut cur = start;
    loop {
        cur = *next.get(&cur)?;
        if cur == start {
            break;
        }
        if lp.len() > next.len() {
            return None;
        }
        lp.push(cur);
    }
    (lp.len() == next.len()).then_some(lp)
}

/// Los bordes de un grupo de triángulos coplanares como un contorno
/// exterior (antihorario visto desde `normal`) y sus agujeros, si son lazos
/// simples (ningún vértice con dos salidas) y solo uno es exterior.
pub(crate) fn boundary_loops(tris: &[[u32; 3]], positions: &[DVec3], normal: DVec3) -> Option<(Vec<u32>, Vec<Vec<u32>>)> {
    if tris.len() == 1 {
        return Some((tris[0].to_vec(), Vec::new()));
    }
    let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
    for v in tris {
        for i in 0..3 {
            *directed.entry((v[i], v[(i + 1) % 3])).or_default() += 1;
        }
    }
    let mut next: BTreeMap<u32, u32> = BTreeMap::new();
    for (&(a, b), &n) in &directed {
        if n != 1 {
            return None;
        }
        if !directed.contains_key(&(b, a)) && next.insert(a, b).is_some() {
            return None;
        }
    }
    let mut outer = None;
    let mut holes = Vec::new();
    while let Some((&start, _)) = next.iter().next() {
        let mut lp = vec![start];
        let mut cur = next.remove(&start)?;
        while cur != start {
            lp.push(cur);
            cur = next.remove(&cur)?;
        }
        if lp.len() < 3 {
            return None;
        }
        let points: Vec<DVec3> = lp.iter().map(|&v| positions[v as usize]).collect();
        if crate::mesh::newell(&points).dot(normal) > 0.0 {
            if outer.replace(lp).is_some() {
                return None;
            }
        } else {
            holes.push(lp);
        }
    }
    Some((outer?, holes))
}

/// Junta los triángulos coplanares de un grupo en polígonos convexos (con
/// giros de Delaunay antes, para que no salgan astillas desde las esquinas).
fn convex_merge(mut tris: Vec<[u32; 3]>, positions: &[DVec3], normal: DVec3) -> Vec<Vec<u32>> {
    let normal = if normal == DVec3::ZERO { tris_normal(&tris, positions) } else { normal };
    let (s, t) = crate::attrs::plane_basis(normal);
    let flat = |v: u32| {
        let p = positions[v as usize];
        glam::DVec2::new(p.dot(s), p.dot(t))
    };
    crate::triangulate::delaunay_flips(&mut tris, flat);
    crate::triangulate::convex_polygons(&tris, flat)
}

/// Tapas de una pieza abierta: un polígono por cada borde (orientado para
/// cerrarla). None si los bordes no forman lazos simples.
fn caps(mesh: &Mesh, piece: &[usize]) -> Option<Vec<Face>> {
    let mut directed: HashMap<(u32, u32), u32> = HashMap::new();
    for &f in piece {
        for e in mesh.faces[f].edges() {
            *directed.entry(e).or_default() += 1;
        }
    }
    // Cada arista de borde (a, b) la cierra la tapa en sentido b → a.
    let mut next: HashMap<u32, u32> = HashMap::new();
    for (&(a, b), &n) in &directed {
        if n != 1 {
            return None;
        }
        if !directed.contains_key(&(b, a)) && next.insert(b, a).is_some() {
            return None;
        }
    }
    let mut out = Vec::new();
    while let Some(&start) = next.keys().next() {
        let mut lp = vec![start];
        let mut at = next.remove(&start)?;
        while at != start {
            lp.push(at);
            at = next.remove(&at)?;
        }
        if lp.len() < 3 {
            return None;
        }
        out.push(Face::new(lp));
    }
    Some(out)
}

/// Volumen con signo de una pieza cerrada.
fn piece_volume(mesh: &Mesh, piece: &[usize]) -> f64 {
    let mut v = 0.0;
    for &f in piece {
        for t in mesh.face_triangles(f) {
            let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
            v += a.dot(b.cross(c));
        }
    }
    v / 6.0
}

/// `mesh` con las tapas de las piezas abiertas de fuera de la selección que
/// encierran volumen (un recipiente, un modelo importado con un agujero); las
/// tapas van al final, a partir de `mesh.faces.len()`. Las que no se pueden
/// tapar (un plano, bordes raros) se quedan abiertas.
fn with_caps(mesh: &Mesh, mask: &[bool], edges: &HashMap<(u32, u32), Vec<usize>>) -> Mesh {
    let rest: Vec<bool> = mask.iter().map(|m| !m).collect();
    let mut out = mesh.clone();
    for piece in connected_regions(mesh, &rest, edges) {
        if is_closed(mesh, &piece) {
            continue;
        }
        let Some(faces) = caps(mesh, &piece) else {
            continue;
        };
        let mut trial = mesh.clone();
        let first = trial.faces.len();
        trial.faces.extend(faces.iter().cloned());
        let capped: Vec<usize> = piece.iter().copied().chain(first..trial.faces.len()).collect();
        let (lo, hi) = piece_bbox(mesh, &piece);
        let size = (hi - lo).max_element();
        if is_closed(&trial, &capped) && piece_volume(&trial, &capped) > 1e-6 * size.powi(3) {
            out.faces.extend(faces);
        }
    }
    out
}

/// Opera las piezas de la selección (la herramienta) con las demás. Cada
/// cara cortada vuelve como un polígono con las etiquetas, el material y los
/// atributos de la original; si queda con agujeros, los lleva como contornos
/// interiores (`Face::holes`).
pub fn boolean(mesh: &mut Mesh, mask: &[bool], op: BoolOp, tag: Option<&str>) -> Result<(), String> {
    let tool_tag = match tag {
        Some(t) if t.trim().is_empty() => return Err("tag no puede estar vacía".into()),
        Some(t) => Some(mesh.tag_id(t)),
        None => None,
    };
    // Las piezas abiertas que encierran volumen se tapan para operar; los
    // triángulos de las tapas no vuelven.
    let original = mesh;
    let n = original.faces.len();
    let mesh = &with_caps(original, mask, &original.edge_faces());
    let mask = &[mask, &vec![false; mesh.faces.len() - n][..]].concat();
    let edges = mesh.edge_faces();
    let tools = connected_regions(mesh, mask, &edges);
    let rest: Vec<bool> = mask.iter().map(|m| !m).collect();
    let others = connected_regions(mesh, &rest, &edges);
    for piece in &tools {
        if !is_closed(mesh, piece) {
            return Err(format!(
                "la selección debe ser de sólidos cerrados; la pieza de la cara {} está abierta o tiene normales incoherentes",
                piece[0]
            ));
        }
    }
    let tool_parts = tools.iter().map(|p| to_manifold(mesh, p)).collect::<Result<Vec<_>, _>>()?;

    let mut removed = mask.to_vec();
    let mut results: Vec<Manifold> = Vec::new();
    if others.is_empty() {
        results.push(match op {
            BoolOp::Union => combine(tool_parts, OpType::Add),
            BoolOp::Intersection => combine(tool_parts, OpType::Intersect),
            BoolOp::Difference => {
                return Err(
                    "difference necesita una selección (lo que se resta) y otras piezas de las que restarla"
                        .into(),
                )
            }
        });
    } else {
        let tool = combine(tool_parts, OpType::Add);
        let tool_box = tools
            .iter()
            .map(|p| piece_bbox(mesh, p))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            .expect("hay herramienta");
        let mut touching = Vec::new();
        for piece in &others {
            // Las piezas abiertas no participan: se quedan como están.
            if !is_closed(mesh, piece) {
                continue;
            }
            let touches = boxes_overlap(piece_bbox(mesh, piece), tool_box);
            if !touches && op != BoolOp::Intersection {
                continue;
            }
            for &f in piece {
                removed[f] = true;
            }
            if !touches {
                continue;
            }
            let part = to_manifold(mesh, piece)?;
            match op {
                BoolOp::Union => touching.push(part),
                BoolOp::Difference => results.push(part.difference_with_engine(&tool, BooleanEngine::Auto)),
                BoolOp::Intersection => {
                    results.push(part.intersection_with_engine(&tool, BooleanEngine::Auto))
                }
            }
        }
        if op == BoolOp::Union {
            touching.insert(0, tool);
            results.push(combine(touching, OpType::Add));
        }
    }

    let mut out = Mesh {
        positions: mesh.positions.clone(),
        faces: Vec::new(),
        tag_names: mesh.tag_names.clone(),
        material_names: mesh.material_names.clone(),
        mask_names: mesh.mask_names.clone(),
        copies: Vec::new(),
    };
    out.faces = mesh.faces[..n]
        .iter()
        .zip(&removed)
        .filter(|(_, gone)| !**gone)
        .map(|(f, _)| f.clone())
        .collect();
    let fields = crate::attrs::face_fields(original);
    for m in &results {
        append_result(&mut out, mesh, m, mask, tool_tag, &fields, n)?;
    }
    out.remove_unused_vertices();
    if out.is_empty() {
        return Err("la booleana no deja ninguna cara (¿las piezas no se tocan?)".into());
    }
    *original = out;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::eval::evaluate_ops;
    use modeleasy_core::Op;

    fn run(json: &str) -> Result<Mesh, String> {
        let ops: Vec<Op> = serde_json::from_str(json).unwrap();
        evaluate_ops(&ops)
    }

    fn closed_volume(m: &Mesh) -> f64 {
        let r = analyze(m);
        assert_eq!((r.boundary_edges, r.nonmanifold_edges, r.inconsistent_edges), (0, 0, 0), "{r:?}");
        r.volume.unwrap()
    }

    #[test]
    fn difference_drills_a_hole_and_keeps_tags() {
        let m = run(r#"[
            {"op": "cube", "size": [2, 1, 2]},
            {"op": "cylinder", "radius": 0.3, "height": 2, "segments": 32, "tag": "broca"},
            {"op": "boolean", "operation": "difference", "select": "broca", "tag": "agujero"}
        ]"#)
        .unwrap();
        let v = closed_volume(&m);
        let hole = 0.5 * 32.0 * (std::f64::consts::TAU / 32.0).sin() * 0.3 * 0.3;
        assert!((v - (4.0 - hole)).abs() < 1e-6, "{v}");
        // Un agujero pasante: género 1, 32 paredes con su etiqueta.
        let walls = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("agujero"));
        assert_eq!(walls.iter().filter(|w| **w).count(), 32);
        // La cara de arriba sigue siendo una sola, con el agujero dentro.
        let top = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("top"));
        let top: Vec<usize> = (0..m.faces.len()).filter(|&f| top[f]).collect();
        assert_eq!(top.len(), 1);
        let face = &m.faces[top[0]];
        assert_eq!((face.verts.len(), face.holes.len(), face.holes[0].len()), (4, 1, 32));
        assert!((m.face_area(top[0]) - (4.0 - hole)).abs() < 1e-9);
        assert_eq!(m.faces.len(), 6 + 32);
        assert_eq!(analyze(&m).components, 1, "los contornos de la tapa son una sola pieza");
        // Se triangula al pintar o exportar: 36 esquinas y un agujero dan
        // 36 + 2 - 2 triángulos en la tapa.
        assert_eq!(m.face_triangles(top[0]).len(), 36);
        assert_eq!(m.triangle_count(), 2 * 36 + 4 * 2 + 32 * 2);
    }

    #[test]
    fn holed_faces_keep_their_attributes() {
        let base = r#"
            {"op": "cube", "size": [2, 1, 2]},
            {"op": "uv", "mode": "box"},
            {"op": "paint", "color": [1, 0, 0], "to": [0, 0, 1], "axis": "x"}"#;
        let before = run(&format!("[{base}]")).unwrap();
        let m = run(&format!(
            r#"[{base},
            {{"op": "cylinder", "radius": 0.3, "height": 2, "segments": 16, "center": [0.4, 0, 0], "tag": "t"}},
            {{"op": "cylinder", "radius": 0.2, "height": 2, "segments": 12, "center": [-0.5, 0, 0.3], "tag": "t"}},
            {{"op": "boolean", "operation": "difference", "select": "t"}}]"#
        ))
        .unwrap();
        closed_volume(&m);
        let top = m.find_tag("top").unwrap();
        let f = m.faces.iter().position(|f| f.has_tag(top)).unwrap();
        let face = &m.faces[f];
        assert_eq!(face.holes.len(), 2);
        let (uv, color) = (face.uvs().unwrap(), face.colors().unwrap());
        // La UV y el color siguen el plano de la cara original.
        let field = crate::attrs::AttrField::of_face(&before, before.faces.iter().position(|f| f.has_tag(top)).unwrap())
            .unwrap();
        for (k, v) in face.corner_verts().into_iter().enumerate() {
            let want = field.eval(m.positions[v as usize]);
            assert!((uv[k] - want.uv.unwrap()).length() < 1e-9);
            let c = want.color.unwrap();
            assert!((0..4).all(|i| (color[k][i] - c[i]).abs() < 1e-5), "{:?} {c:?}", color[k]);
        }
        // Partir los agujeros (para las ops que no los entienden) deja la
        // malla cerrada, con el mismo volumen y los mismos atributos.
        let mut split = m.clone();
        let origin = split.split_holes();
        assert!(split.faces.iter().all(|f| f.holes.is_empty()));
        assert!((closed_volume(&split) - closed_volume(&m)).abs() < 1e-12);
        let parts: Vec<&Face> = (0..split.faces.len()).filter(|&g| origin[g] == f).map(|g| &split.faces[g]).collect();
        assert!(parts.len() > 1 && parts.iter().all(|p| p.colors().is_some() && p.uvs().is_some()));
        assert_eq!(split.positions.len(), m.positions.len());
    }

    #[test]
    fn holed_faces_through_other_ops() {
        let drilled = r#"{"op": "cube", "size": [2, 1, 2]},
            {"op": "cylinder", "radius": 0.3, "height": 2, "segments": 16, "tag": "t"},
            {"op": "boolean", "operation": "difference", "select": "t", "tag": "agujero"}"#;
        let hole = 0.5 * 16.0 * (std::f64::consts::TAU / 16.0).sin() * 0.09;
        // Extruir la tapa agujereada levanta también las paredes del agujero.
        let m = run(&format!(r#"[{drilled}, {{"op": "extrude", "distance": 0.5, "select": "top", "side_tag": "pared"}}]"#))
            .unwrap();
        assert!((closed_volume(&m) - (4.0 - hole) * 1.5).abs() < 1e-9);
        let pared = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("pared"));
        assert_eq!(pared.iter().filter(|p| **p).count(), 4 + 16);
        assert_eq!(m.faces.iter().filter(|f| f.has_holes()).count(), 2);
        // Mover la cara mueve también los vértices del agujero.
        let m = run(&format!(r#"[{drilled}, {{"op": "translate", "offset": [0, 0.25, 0], "select": "top"}}]"#)).unwrap();
        assert!((closed_volume(&m) - (4.0 - hole) * 1.25).abs() < 1e-9);
        // Las ops que no entienden agujeros parten antes la cara.
        let m = run(&format!(r#"[{drilled}, {{"op": "inset", "amount": 0.05, "select": "top"}}]"#)).unwrap();
        closed_volume(&m);
        assert!(!m.has_holes() || m.faces.iter().filter(|f| f.has_holes()).count() == 1);
        // Espejo, copias y grosor siguen cerrados.
        for op in [
            r#"{"op": "mirror", "axis": "x", "origin": 1.5, "bisect": false}"#,
            r#"{"op": "array", "count": 2, "offset": [3, 0, 0]}"#,
            r#"{"op": "flip"}"#,
        ] {
            let m = run(&format!("[{drilled}, {op}]")).unwrap();
            let v = closed_volume(&m).abs();
            assert!((v - (4.0 - hole) * if op.contains("flip") { 1.0 } else { 2.0 }).abs() < 1e-9, "{op}: {v}");
        }
        let m = run(&format!(r#"[{drilled}, {{"op": "delete", "select": "bottom"}}, {{"op": "solidify", "thickness": 0.05}}]"#))
            .unwrap();
        closed_volume(&m);
    }

    #[test]
    fn bisect_of_a_tube_fills_a_ring() {
        let m = run(r#"[
            {"op": "cylinder", "radius": 1, "height": 2, "segments": 24},
            {"op": "cylinder", "radius": 0.5, "height": 3, "segments": 24, "tag": "t"},
            {"op": "boolean", "operation": "difference", "select": "t"},
            {"op": "bisect", "normal": [0, 1, 0], "keep": "below", "fill": true, "tag": "corte"}
        ]"#)
        .unwrap();
        let v = closed_volume(&m);
        let ring = 0.5 * 24.0 * (std::f64::consts::TAU / 24.0).sin() * (1.0 - 0.25);
        assert!((v - ring).abs() < 1e-9, "{v} {ring}");
        let corte = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("corte"));
        let caps: Vec<usize> = (0..m.faces.len()).filter(|&f| corte[f]).collect();
        assert_eq!(caps.len(), 1, "una tapa en anillo");
        assert_eq!(m.faces[caps[0]].holes.len(), 1);
        assert!(m.face_normal(caps[0]).y > 0.99);
    }

    #[test]
    fn union_and_intersection_of_overlapping_cubes() {
        let union = run(r#"[
            {"op": "cube"},
            {"op": "cube", "center": [0.5, 0.5, 0.5]},
            {"op": "boolean", "operation": "union"}
        ]"#)
        .unwrap();
        assert!((closed_volume(&union) - (2.0 - 0.125)).abs() < 1e-9);
        assert_eq!(analyze(&union).components, 1);

        let inter = run(r#"[
            {"op": "cube"},
            {"op": "cube", "center": [0.5, 0.5, 0.5]},
            {"op": "boolean", "operation": "intersection"}
        ]"#)
        .unwrap();
        assert!((closed_volume(&inter) - 0.125).abs() < 1e-9);
        assert_eq!(inter.faces.len(), 6, "un cubo de 6 caras");
    }

    #[test]
    fn untouched_and_open_pieces_stay() {
        let m = run(r#"[
            {"op": "cube", "tag": "a"},
            {"op": "cube", "center": [5, 0, 0], "tag": "lejos"},
            {"op": "plane", "center": [0, 3, 0], "tag": "suelo"},
            {"op": "sphere", "radius": 0.3, "center": [0.5, 0.5, 0.5], "tag": "bola"},
            {"op": "boolean", "operation": "difference", "select": "bola"}
        ]"#)
        .unwrap();
        let r = analyze(&m);
        assert_eq!(r.components, 3, "{r:?}");
        assert_eq!(r.boundary_edges, 4, "el plano sigue abierto");
        let far = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("lejos"));
        assert_eq!(far.iter().filter(|x| **x).count(), 6);
    }

    #[test]
    fn open_pieces_are_capped_to_operate() {
        // Una caja sin tapa atravesada por un cilindro: se tapa para operar y
        // la tapa no vuelve (sigue abierta arriba).
        let m = run(r#"[
            {"op": "cube", "size": [2, 1, 2]},
            {"op": "delete", "select": "top"},
            {"op": "cylinder", "radius": 0.2, "height": 3, "segments": 16, "rotation": [0, 0, 90], "tag": "broca"},
            {"op": "boolean", "operation": "difference", "select": "broca", "tag": "agujero"}
        ]"#)
        .unwrap();
        let r = analyze(&m);
        assert_eq!(r.boundary_edges, 4, "solo el borde de arriba: {r:?}");
        assert_eq!(r.nonmanifold_edges, 0);
        let top = m.find_tag("top").unwrap();
        assert!(m.faces.iter().all(|f| !f.tags.contains(&top)), "sin tapa");
        // Las paredes del agujero, con su etiqueta, y los lados agujereados.
        let walls = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("agujero"));
        assert_eq!(walls.iter().filter(|w| **w).count(), 16);
        let lo = m.positions.iter().copied().fold(DVec3::INFINITY, DVec3::min);
        assert!((lo.y + 0.5).abs() < 1e-9 && (lo.x + 1.0).abs() < 1e-9, "{lo}");

        // Sin volumen (un plano) o con la herramienta abierta, como antes.
        let flat = run(r#"[
            {"op": "plane", "size": [2, 2]},
            {"op": "cube", "size": [0.5, 0.5, 0.5], "tag": "t"},
            {"op": "boolean", "operation": "difference", "select": "t"}
        ]"#)
        .unwrap();
        assert_eq!(analyze(&flat).boundary_edges, 4);
        assert_eq!(flat.faces.len(), 1);
    }

    #[test]
    fn errors_are_clear() {
        let e = run(r#"[{"op": "cube"}, {"op": "plane", "tag": "p"},
            {"op": "boolean", "operation": "difference", "select": "p"}]"#)
        .unwrap_err();
        assert!(e.contains("cerrados"), "{e}");
        let e = run(r#"[{"op": "cube"}, {"op": "boolean", "operation": "difference"}]"#).unwrap_err();
        assert!(e.contains("difference"), "{e}");
        let e = run(r#"[{"op": "cube"}, {"op": "cube", "center": [0.6, 0, 0], "tag": "t"},
            {"op": "boolean", "operation": "difference", "select": {"tags": ["t"]}},
            {"op": "boolean", "operation": "difference", "select": "nada"}]"#)
        .unwrap_err();
        assert!(e.contains("op 3"), "{e}");
    }
}
