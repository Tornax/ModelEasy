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
use crate::triangulate::triangulate;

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
        for &v in &mesh.faces[f].verts {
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
        let face = &mesh.faces[f];
        let ids: Vec<u64> = face
            .verts
            .iter()
            .map(|&v| {
                *local.entry(v).or_insert_with(|| {
                    gl.vert_properties.extend(mesh.positions[v as usize].to_array());
                    (gl.vert_properties.len() / 3 - 1) as u64
                })
            })
            .collect();
        for t in triangulate(&mesh.face_points(f), mesh.face_normal(f)) {
            gl.tri_verts.extend(t.map(|i| ids[i]));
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
/// triángulos de una misma cara original que forman un disco vuelven a ser un
/// polígono; si la cara quedó con agujeros, se juntan en polígonos convexos.
/// Las caras desde `caps_from` son tapas provisionales y no vuelven.
#[allow(clippy::too_many_arguments)]
fn append_result(
    out: &mut Mesh,
    src: &Mesh,
    m: &Manifold,
    is_tool_face: &[bool],
    tool_tag: Option<u16>,
    fields: &[Option<AttrField>],
    caps_from: usize,
    max_aspect: f64,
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
    // Primero los polígonos de todas las caras: el refinamiento añade
    // vértices, también en aristas que comparten con otras.
    let mut faces: Vec<(u64, Vec<Vec<u32>>)> = Vec::new();
    let mut border = Vec::new();
    for (id, tris) in by_face {
        if id as usize >= caps_from && id != u64::MAX {
            continue;
        }
        let mut polys = Vec::new();
        for cluster in tri_clusters(&tris, &tri) {
            match boundary_loop(&cluster, &tri) {
                Some(lp) => polys.push(lp),
                None => {
                    let normal = src.faces.get(id as usize).map(|_| src.face_normal(id as usize));
                    let tris: Vec<[u32; 3]> = cluster.iter().map(|&t| tri(t)).collect();
                    let (merged, points) =
                        convex_merge(tris, &mut out.positions, normal.unwrap_or(DVec3::ZERO), max_aspect);
                    polys.extend(merged);
                    border.extend(points);
                }
            }
        }
        faces.push((id, polys));
    }
    if !border.is_empty() {
        let mut on_edge: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        let mut edge_of: HashMap<u32, (u32, u32)> = HashMap::new();
        for (v, e) in border {
            on_edge.entry(e).or_default().push(v);
            edge_of.insert(v, e);
        }
        for (_, polys) in &mut faces {
            for lp in polys.iter_mut() {
                *lp = with_border_points(lp, &on_edge, &edge_of, &out.positions);
            }
        }
    }
    for (id, polys) in faces {
        let source = src.faces.get(id as usize);
        let field = fields.get(id as usize).and_then(Option::as_ref);
        let make = |verts: Vec<u32>| -> Face {
            let mut face = Face::new(Vec::new());
            match field {
                Some(field) => {
                    let corners: Vec<Corner> =
                        verts.iter().map(|&v| field.eval(out.positions[v as usize])).collect();
                    face.set_corners(verts, &corners);
                }
                None => face.verts = verts,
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
        let faces: Vec<Face> = polys.into_iter().map(make).collect();
        out.faces.extend(faces);
    }
    Ok(())
}

/// Mete en el polígono `lp` los vértices que el refinamiento puso en el
/// borde de una cara (`on_edge`: los de cada arista original; `edge_of`: la
/// arista de cada uno) y caen dentro de sus aristas, en orden.
fn with_border_points(
    lp: &[u32],
    on_edge: &HashMap<(u32, u32), Vec<u32>>,
    edge_of: &HashMap<u32, (u32, u32)>,
    positions: &[DVec3],
) -> Vec<u32> {
    let n = lp.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (u, v) = (lp[i], lp[(i + 1) % n]);
        out.push(u);
        let edge = edge_of.get(&u).or(edge_of.get(&v)).copied().unwrap_or((u.min(v), u.max(v)));
        let Some(points) = on_edge.get(&edge) else {
            continue;
        };
        let (pu, pv) = (positions[u as usize], positions[v as usize]);
        let d = pv - pu;
        let len2 = d.length_squared();
        let mut inside: Vec<(f64, u32)> = points
            .iter()
            .filter(|&&w| w != u && w != v)
            .filter_map(|&w| {
                let q = positions[w as usize] - pu;
                let t = q.dot(d) / len2;
                let off = (q - d * t).length_squared();
                (t > 1e-9 && t < 1.0 - 1e-9 && off < 1e-18 + 1e-16 * len2).then_some((t, w))
            })
            .collect();
        inside.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(inside.into_iter().map(|(_, w)| w));
    }
    out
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
    };
    let fields = crate::attrs::face_fields(&faces);
    append_result(&mut out, &faces, &solid, &vec![false; faces.faces.len()], None, &fields, usize::MAX, 0.0)?;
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

/// Junta los triángulos coplanares de un grupo en polígonos convexos (Hertel y
/// Mehlhorn): quita cada diagonal cuyos dos extremos siguen convexos sin ella,
/// empezando por las más largas.
/// Cambia diagonales (sin tocar el borde) hasta que la triangulación es de
/// Delaunay: triángulos gordos en vez de las astillas en abanico que salen de
/// las esquinas, así los polígonos que se juntan después no son alargados.
fn delaunay_flips(tris: &mut [[u32; 3]], positions: &[DVec3], normal: DVec3) {
    let (s, t) = crate::attrs::plane_basis(normal);
    let flat = |v: u32| {
        let p = positions[v as usize];
        glam::DVec2::new(p.dot(s), p.dot(t))
    };
    let orient = |a: u32, b: u32, c: u32| (flat(b) - flat(a)).perp_dot(flat(c) - flat(a));
    // d dentro del círculo de (a, b, c) en sentido antihorario.
    let in_circle = |a: u32, b: u32, c: u32, d: u32| -> bool {
        let (pa, pb, pc) = (flat(a) - flat(d), flat(b) - flat(d), flat(c) - flat(d));
        let det = (pa.length_squared()) * pb.perp_dot(pc) - pb.length_squared() * pa.perp_dot(pc)
            + pc.length_squared() * pa.perp_dot(pb);
        let scale = (pa.length_squared() + pb.length_squared() + pc.length_squared()).powi(2);
        det > scale * 1e-12
    };
    // Todos en sentido antihorario en el plano.
    for tri in tris.iter_mut() {
        if orient(tri[0], tri[1], tri[2]) < 0.0 {
            tri.swap(1, 2);
        }
    }
    let mut owner: HashMap<(u32, u32), usize> = HashMap::new();
    for (k, tri) in tris.iter().enumerate() {
        for i in 0..3 {
            owner.insert((tri[i], tri[(i + 1) % 3]), k);
        }
    }
    let mut queue: Vec<(u32, u32)> = owner.keys().copied().filter(|(a, b)| a < b).collect();
    let mut budget = tris.len() * 30;
    while let Some((a, b)) = queue.pop() {
        if budget == 0 {
            break;
        }
        let (Some(&k1), Some(&k2)) = (owner.get(&(a, b)), owner.get(&(b, a))) else {
            continue;
        };
        let third = |k: usize, x: u32, y: u32| tris[k].iter().copied().find(|&v| v != x && v != y);
        let (Some(c), Some(d)) = (third(k1, a, b), third(k2, a, b)) else {
            continue;
        };
        // t1 = (a, b, c), t2 = (b, a, d); el cuadrilátero a, d, b, c debe ser convexo.
        if !in_circle(a, b, c, d) || orient(a, d, c) <= 0.0 || orient(d, b, c) <= 0.0 {
            continue;
        }
        budget -= 1;
        for k in [k1, k2] {
            for i in 0..3 {
                owner.remove(&(tris[k][i], tris[k][(i + 1) % 3]));
            }
        }
        tris[k1] = [a, d, c];
        tris[k2] = [d, b, c];
        for k in [k1, k2] {
            for i in 0..3 {
                owner.insert((tris[k][i], tris[k][(i + 1) % 3]), k);
            }
        }
        // Las aristas del cuadrilátero pueden dejar de ser de Delaunay.
        for (x, y) in [(a, d), (d, b), (b, c), (c, a)] {
            queue.push((x.min(y), x.max(y)));
        }
    }
}

///
/// Con `max_aspect` > 0, antes se refina la triangulación (`refine`: devuelve
/// también los vértices que pone en el borde) y no se junta lo que pasaría de
/// esa proporción (salvo que no empeore la peor de las dos partes).
fn convex_merge(
    mut tris: Vec<[u32; 3]>,
    positions: &mut Vec<DVec3>,
    normal: DVec3,
    max_aspect: f64,
) -> (Vec<Vec<u32>>, Vec<crate::refine::BorderPoint>) {
    let normal = if normal == DVec3::ZERO {
        let v = tris[0].map(|i| positions[i as usize]);
        (v[1] - v[0]).cross(v[2] - v[0]).normalize_or_zero()
    } else {
        normal
    };
    delaunay_flips(&mut tris, positions, normal);
    let border = if max_aspect > 0.0 {
        crate::refine::refine(&mut tris, positions, normal, max_aspect)
    } else {
        Vec::new()
    };
    let positions = &positions[..];
    let (s, t) = crate::attrs::plane_basis(normal);
    let aspect = |lp: &[u32]| {
        let pts: Vec<glam::DVec2> = lp
            .iter()
            .map(|&v| {
                let p = positions[v as usize];
                glam::DVec2::new(p.dot(s), p.dot(t))
            })
            .collect();
        crate::refine::aspect(&pts)
    };
    let mut polys: Vec<Option<Vec<u32>>> = tris.iter().map(|t| Some(t.to_vec())).collect();
    let mut owner: HashMap<(u32, u32), usize> = HashMap::new();
    let mut diagonals = Vec::new();
    for (k, p) in polys.iter().enumerate() {
        let p = p.as_ref().expect("recién creado");
        for i in 0..3 {
            let (a, b) = (p[i], p[(i + 1) % 3]);
            owner.insert((a, b), k);
            if a < b {
                diagonals.push((a, b));
            }
        }
    }
    // Primero las diagonales más largas: así desaparecen las astillas.
    let length = |&(a, b): &(u32, u32)| positions[a as usize].distance(positions[b as usize]);
    diagonals.sort_by(|x, y| length(y).total_cmp(&length(x)).then(x.cmp(y)));
    let convex_at = |lp: &[u32], at: usize| -> bool {
        let n = lp.len();
        let (p, c, q) = (
            positions[lp[(at + n - 1) % n] as usize],
            positions[lp[at] as usize],
            positions[lp[(at + 1) % n] as usize],
        );
        let (u, v) = (c - p, q - c);
        u.cross(v).dot(normal) >= -1e-9 * u.length() * v.length()
    };
    for (a, b) in diagonals {
        let (Some(&pa), Some(&pb)) = (owner.get(&(a, b)), owner.get(&(b, a))) else {
            continue;
        };
        if pa == pb {
            continue;
        }
        let (Some(first), Some(second)) = (&polys[pa], &polys[pb]) else {
            continue;
        };
        // first = [.., a, b, ..] girado a [b, .., a]; second = [a, .., b].
        let ia = first.iter().position(|&v| v == a).expect("arista");
        let n1 = first.len();
        let rot1: Vec<u32> = (0..n1).map(|k| first[(ia + 1 + k) % n1]).collect();
        let ib = second.iter().position(|&v| v == a).expect("arista");
        let n2 = second.len();
        let rot2: Vec<u32> = (0..n2).map(|k| second[(ib + k) % n2]).collect();
        let mut merged = rot1;
        merged.extend_from_slice(&rot2[1..n2 - 1]);
        let at_a = n1 - 1;
        if !(convex_at(&merged, 0) && convex_at(&merged, at_a)) {
            continue;
        }
        // Dos polígonos con dos aristas en común (alrededor de un vértice
        // interior que solo tocan ellos) dejarían una espiga.
        if merged.iter().enumerate().any(|(i, v)| merged[i + 1..].contains(v)) {
            continue;
        }
        if max_aspect > 0.0 {
            let joined = aspect(&merged);
            if joined > max_aspect && joined > aspect(first).max(aspect(second)) {
                continue;
            }
        }
        for i in 0..n2 {
            owner.insert((second[i], second[(i + 1) % n2]), pa);
        }
        owner.remove(&(a, b));
        owner.remove(&(b, a));
        polys[pa] = Some(merged);
        polys[pb] = None;
    }
    (polys.into_iter().flatten().collect(), border)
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
        let pts = mesh.face_points(f);
        for t in triangulate(&pts, mesh.face_normal(f)) {
            v += pts[t[0]].dot(pts[t[1]].cross(pts[t[2]]));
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

///
/// Con `max_aspect` > 0 (al menos 2), las caras que quedan con agujeros se
/// refinan (Ruppert) hasta que ningún polígono pase de esa proporción (largo
/// / ancho); los vértices que parten su borde entran también en las caras
/// vecinas.
pub fn boolean(
    mesh: &mut Mesh,
    mask: &[bool],
    op: BoolOp,
    tag: Option<&str>,
    max_aspect: f64,
) -> Result<(), String> {
    if max_aspect != 0.0 && !(max_aspect >= 2.0 && max_aspect.is_finite()) {
        return Err(format!("max_aspect debe ser 0 (sin refinar) o al menos 2, no {max_aspect}"));
    }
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
    };
    out.faces = mesh.faces[..n]
        .iter()
        .zip(&removed)
        .filter(|(_, gone)| !**gone)
        .map(|(f, _)| f.clone())
        .collect();
    let fields = crate::attrs::face_fields(original);
    for m in &results {
        append_result(&mut out, mesh, m, mask, tool_tag, &fields, n, max_aspect)?;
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
        // La cara de arriba sigue etiquetada (en polígonos, no en triángulos sueltos).
        // La tapa con el agujero se rehace en polígonos convexos: cada uno
        // puede tocar solo una arista del agujero, así que 32 es el mínimo.
        let top = crate::select::select_mask(&m, &modeleasy_core::Selection::tag("top"));
        let n = top.iter().filter(|t| **t).count();
        assert!((32..=40).contains(&n), "{n} caras top");
        assert!(m.faces.len() < 120, "{} caras", m.faces.len());
    }

    /// La proporción de cada cara de `m` con la etiqueta `tag`.
    fn aspects(m: &Mesh, tag: &str) -> Vec<f64> {
        let t = m.find_tag(tag).unwrap();
        (0..m.faces.len())
            .filter(|&f| m.faces[f].tags.contains(&t))
            .map(|f| {
                let (s, u) = crate::attrs::plane_basis(m.face_normal(f));
                let pts: Vec<glam::DVec2> =
                    m.face_points(f).iter().map(|p| glam::DVec2::new(p.dot(s), p.dot(u))).collect();
                crate::refine::aspect(&pts)
            })
            .collect()
    }

    #[test]
    fn max_aspect_refines_holed_faces() {
        let ops = |max: &str| {
            format!(
                r#"[
                {{"op": "cube", "size": [2, 1, 2]}},
                {{"op": "uv", "mode": "box"}},
                {{"op": "cylinder", "radius": 0.3, "height": 2, "segments": 32, "tag": "broca"}},
                {{"op": "boolean", "operation": "difference", "select": "broca"{max}}}
            ]"#
            )
        };
        let plain = run(&ops("")).unwrap();
        let fine = run(&ops(r#", "max_aspect": 4"#)).unwrap();
        let worst = |m: &Mesh| aspects(m, "top").into_iter().fold(0.0, f64::max);
        let count = |m: &Mesh| aspects(m, "top").len();
        eprintln!("sin refinar: {} caras, peor {:.1}; con 4: {} caras, peor {:.2}, {} caras en total",
            count(&plain), worst(&plain), count(&fine), worst(&fine), fine.faces.len());
        assert!(worst(&plain) > 10.0);
        assert!(worst(&fine) <= 4.0 + 1e-9, "{}", worst(&fine));
        // Sigue cerrada, con el mismo volumen y UV en los vértices nuevos.
        assert!((closed_volume(&fine) - closed_volume(&plain)).abs() < 1e-9);
        let top = fine.find_tag("top").unwrap();
        assert!(fine.faces.iter().filter(|f| f.tags.contains(&top)).all(|f| f.uv.len() == f.verts.len()));
        // Los vértices que parten el borde de la tapa entran también en los
        // lados (si no, closed_volume vería bordes abiertos): siguen planos.
        assert!(aspects(&fine, "front").iter().all(|a| (a - 2.0).abs() < 1e-6));

        assert!(fine.faces.iter().any(|f| f.verts.len() > 4 && f.tags.contains(&fine.find_tag("front").unwrap())));

        let e = run(&ops(r#", "max_aspect": 1.5"#)).unwrap_err();
        assert!(e.contains("max_aspect"), "{e}");
    }

    #[test]
    fn max_aspect_in_hard_cases() {
        let cases = [
            // Agujeros junto al borde, una ventana, un corte inclinado y uno
            // de 256 lados con otro diminuto.
            (r#"{"op": "cylinder", "radius": 0.3, "height": 2, "segments": 32, "center": [0.62, 0, 0.3], "tag": "t"},
                {"op": "cylinder", "radius": 0.15, "height": 2, "segments": 24, "center": [-0.5, 0, -0.5], "tag": "t"}"#, 4.0),
            (r#"{"op": "cube", "size": [0.6, 1, 0.9], "center": [0.2, 0, 0.1], "tag": "t"}"#, 4.0),
            (r#"{"op": "cylinder", "radius": 0.4, "height": 3, "segments": 48, "rotation": [30, 20, 0], "tag": "t"}"#, 3.0),
            (r#"{"op": "cylinder", "radius": 0.5, "height": 2, "segments": 256, "tag": "t"},
                {"op": "cylinder", "radius": 0.05, "height": 2, "segments": 64, "center": [0.8, 0, 0.8], "tag": "t"}"#, 4.0),
        ];
        for (tool, max) in cases {
            let ops = |extra: &str| {
                format!(
                    r#"[{{"op": "cube", "size": [2, 0.3, 2]}}, {tool},
                    {{"op": "boolean", "operation": "difference", "select": "t"{extra}}}]"#
                )
            };
            let plain = run(&ops("")).unwrap();
            let fine = run(&ops(&format!(r#", "max_aspect": {max}"#))).unwrap();
            assert!((closed_volume(&fine) - closed_volume(&plain)).abs() < 1e-9);
            assert_eq!(analyze(&fine).degenerate_faces, 0);
            let worst = |m: &Mesh| aspects(m, "top").into_iter().fold(0.0, f64::max);
            eprintln!("{max}: {:.2} -> {:.2}, caras {} -> {}", worst(&plain), worst(&fine), plain.faces.len(), fine.faces.len());
            assert!(worst(&fine) <= max + 1e-9, "{tool}: {}", worst(&fine));
        }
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
