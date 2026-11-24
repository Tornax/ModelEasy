//! Operaciones de edición sobre la malla. Reciben la máscara de caras ya resuelta.

use std::collections::{HashMap, HashSet};

use glam::{DMat4, DQuat, DVec3};
use modeleasy_core::Keep;

use crate::attrs::{face_fields, AttrField, Corner};
use crate::mesh::{edge_key, newell, Face, Mesh};
use crate::select::selected_vertices;

fn finite3(name: &str, v: [f64; 3]) -> Result<DVec3, String> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(DVec3::from(v))
    } else {
        Err(format!("{name} tiene valores no finitos"))
    }
}

/// Centro de la caja de los vértices marcados.
fn center_of(mesh: &Mesh, verts: &[bool]) -> DVec3 {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for (i, used) in verts.iter().enumerate() {
        if *used {
            lo = lo.min(mesh.positions[i]);
            hi = hi.max(mesh.positions[i]);
        }
    }
    if lo.x.is_finite() {
        (lo + hi) * 0.5
    } else {
        DVec3::ZERO
    }
}

/// Aplica una transformación a los vértices de la selección. `build` da la
/// matriz para el pivote y un peso (1 = el cambio entero); con `falloff`, los
/// vértices a menos de esa distancia de la selección reciben un peso que cae
/// suavemente hasta 0 (edición proporcional), y con `weight` (una máscara) el
/// peso de cada vértice se multiplica por el suyo.
pub fn transform_selection(
    mesh: &mut Mesh,
    mask: &[bool],
    build: impl Fn(DVec3, f64) -> DMat4,
    pivot: Option<[f64; 3]>,
    falloff: Option<f64>,
    weight: Option<&[f64]>,
) -> Result<(), String> {
    let verts = selected_vertices(mesh, mask);
    let pivot = match (pivot, weight) {
        (Some(p), _) => finite3("pivot", p)?,
        (None, Some(w)) => {
            let inside: Vec<bool> = verts.iter().zip(w).map(|(s, w)| *s && *w > 0.0).collect();
            if !inside.contains(&true) {
                return Err("la máscara vale 0 en toda la selección".into());
            }
            center_of(mesh, &inside)
        }
        (None, None) => center_of(mesh, &verts),
    };
    let m = build(pivot, 1.0);
    let falloff = match falloff {
        Some(r) if !(r.is_finite() && r >= 0.0) => {
            return Err("falloff debe ser un número de metros ≥ 0".into())
        }
        Some(r) if r > 0.0 => Some(r),
        _ => None,
    };
    if falloff.is_some() || weight.is_some() {
        if m.determinant() <= 0.0 {
            return Err("con falloff o mask, la escala no puede ser negativa".into());
        }
        let mut weights = match falloff {
            Some(r) => falloff_weights(mesh, &verts, r),
            None => verts.iter().map(|s| if *s { 1.0 } else { 0.0 }).collect(),
        };
        if let Some(w) = weight {
            for (x, w) in weights.iter_mut().zip(w) {
                *x *= w.clamp(0.0, 1.0);
            }
        }
        for (i, w) in weights.into_iter().enumerate() {
            if w > 0.0 {
                let m = if w >= 1.0 { m } else { build(pivot, w) };
                mesh.positions[i] = m.transform_point3(mesh.positions[i]);
            }
        }
        return Ok(());
    }
    for (i, used) in verts.iter().enumerate() {
        if *used {
            mesh.positions[i] = m.transform_point3(mesh.positions[i]);
        }
    }
    // Una escala negativa en un número impar de ejes da la vuelta a las caras.
    if m.determinant() < 0.0 {
        for (f, face) in mesh.faces.iter_mut().enumerate() {
            if mask[f] {
                face.reverse();
            }
        }
    }
    Ok(())
}

/// Peso de cada vértice para una edición proporcional: 1 en los marcados y,
/// en los demás, una curva suave de 1 a 0 según su distancia al marcado más
/// cercano (0 a `radius` o más).
fn falloff_weights(mesh: &Mesh, marked: &[bool], radius: f64) -> Vec<f64> {
    let cell = |p: DVec3| (p / radius).floor().as_ivec3();
    let mut grid: HashMap<glam::IVec3, Vec<DVec3>> = HashMap::new();
    for (i, used) in marked.iter().enumerate() {
        if *used {
            grid.entry(cell(mesh.positions[i])).or_default().push(mesh.positions[i]);
        }
    }
    let mut used = vec![false; mesh.positions.len()];
    for f in &mesh.faces {
        for &v in &f.verts {
            used[v as usize] = true;
        }
    }
    (0..mesh.positions.len())
        .map(|i| {
            if marked[i] {
                return 1.0;
            }
            if !used[i] {
                return 0.0;
            }
            let p = mesh.positions[i];
            let c = cell(p);
            let mut best = f64::INFINITY;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for q in grid.get(&(c + glam::IVec3::new(dx, dy, dz))).into_iter().flatten() {
                            best = best.min(p.distance_squared(*q));
                        }
                    }
                }
            }
            let s = 1.0 - best.sqrt() / radius;
            if s <= 0.0 {
                0.0
            } else {
                s * s * (3.0 - 2.0 * s)
            }
        })
        .collect()
}

pub fn translate(
    mesh: &mut Mesh,
    mask: &[bool],
    offset: [f64; 3],
    falloff: Option<f64>,
    weight: Option<&[f64]>,
) -> Result<(), String> {
    let d = finite3("offset", offset)?;
    transform_selection(mesh, mask, |_, w| DMat4::from_translation(d * w), None, falloff, weight)
}

/// Mueve los vértices de las caras seleccionadas según el campo `by`: un
/// número, a lo largo de la normal del vértice; un vector, tal cual.
pub fn displace(mesh: &mut Mesh, mask: &[bool], by: &modeleasy_core::Field) -> Result<(), String> {
    use modeleasy_core::field::Value;
    let prog = crate::field::compile(mesh, by, "by", &[])?;
    let moved = selected_vertices(mesh, mask);
    let values = crate::field::vertex_values(mesh, &prog);
    let normals = match prog.kind() {
        modeleasy_core::field::Kind::Number => vertex_normals(mesh),
        modeleasy_core::field::Kind::Vector => Vec::new(),
    };
    for (v, value) in values.into_iter().enumerate() {
        if !moved[v] {
            continue;
        }
        mesh.positions[v] += match value {
            Value::Number(d) => normals[v] * d,
            Value::Vector(d) => d,
        };
    }
    Ok(())
}

pub fn rotate(
    mesh: &mut Mesh,
    mask: &[bool],
    degrees: [f64; 3],
    pivot: Option<[f64; 3]>,
    falloff: Option<f64>,
    weight: Option<&[f64]>,
) -> Result<(), String> {
    finite3("degrees", degrees)?;
    let q = modeleasy_core::euler_quat(degrees);
    // Una fracción del giro sobre su eje (el mismo sentido aunque pase de 180°).
    let (axis, angle) = q.to_axis_angle();
    transform_selection(
        mesh,
        mask,
        |p, w| {
            let r = if w >= 1.0 { q } else { DQuat::from_axis_angle(axis, angle * w) };
            DMat4::from_translation(p) * DMat4::from_quat(r) * DMat4::from_translation(-p)
        },
        pivot,
        falloff,
        weight,
    )
}

pub fn scale(
    mesh: &mut Mesh,
    mask: &[bool],
    factor: [f64; 3],
    pivot: Option<[f64; 3]>,
    falloff: Option<f64>,
    weight: Option<&[f64]>,
) -> Result<(), String> {
    let s = finite3("factor", factor)?;
    if s.x == 0.0 || s.y == 0.0 || s.z == 0.0 {
        return Err("factor no puede tener ceros (aplasta la geometría)".into());
    }
    transform_selection(
        mesh,
        mask,
        |p, w| {
            DMat4::from_translation(p)
                * DMat4::from_scale(DVec3::ONE + (s - DVec3::ONE) * w)
                * DMat4::from_translation(-p)
        },
        pivot,
        falloff,
        weight,
    )
}

/// Agrupa las caras seleccionadas en regiones conectadas por aristas.
pub(crate) fn connected_regions(
    mesh: &Mesh,
    mask: &[bool],
    edges: &HashMap<(u32, u32), Vec<usize>>,
) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..mesh.faces.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for faces in edges.values() {
        let sel: Vec<usize> = faces.iter().copied().filter(|&f| mask[f]).collect();
        for w in sel.windows(2) {
            let (a, b) = (find(&mut parent, w[0]), find(&mut parent, w[1]));
            if a != b {
                parent[a] = b;
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for f in 0..mesh.faces.len() {
        if mask[f] {
            let root = find(&mut parent, f);
            groups.entry(root).or_default().push(f);
        }
    }
    let mut out: Vec<Vec<usize>> = groups.into_values().collect();
    out.sort_by_key(|g| g[0]);
    out
}

#[allow(clippy::too_many_arguments)]
pub fn extrude(
    mesh: &mut Mesh,
    mask: &[bool],
    distance: f64,
    direction: Option<[f64; 3]>,
    individual: bool,
    tag: Option<&str>,
    side_tag: Option<&str>,
) -> Result<(), String> {
    if !distance.is_finite() || distance == 0.0 {
        return Err("distance debe ser distinta de 0".into());
    }
    let direction = match direction {
        Some(d) => {
            let d = finite3("direction", d)?.normalize_or_zero();
            if d == DVec3::ZERO {
                return Err("direction no puede ser [0, 0, 0]".into());
            }
            Some(d)
        }
        None => None,
    };
    let tag = tag.map(|t| mesh.tag_id(t));
    let side_tag = side_tag.map(|t| mesh.tag_id(t));
    let edges = mesh.edge_faces();
    let regions: Vec<Vec<usize>> = if individual {
        (0..mesh.faces.len()).filter(|&f| mask[f]).map(|f| vec![f]).collect()
    } else {
        connected_regions(mesh, mask, &edges)
    };
    let mut region_of = vec![usize::MAX; mesh.faces.len()];
    for (r, faces) in regions.iter().enumerate() {
        for &f in faces {
            region_of[f] = r;
        }
    }

    let mut new_faces = Vec::new();
    for (r, faces) in regions.iter().enumerate() {
        let normal = direction.unwrap_or_else(|| {
            let sum: DVec3 = faces.iter().map(|&f| mesh.face_normal_raw(f)).sum();
            sum.normalize_or_zero()
        });
        if normal == DVec3::ZERO {
            return Err(format!(
                "la región de la cara {} no tiene una normal clara (sus caras se anulan); indica direction",
                faces[0]
            ));
        }
        let offset = normal * distance;
        let mut moved: HashMap<u32, u32> = HashMap::new();
        for &f in faces {
            for v in mesh.faces[f].corner_verts() {
                if let std::collections::hash_map::Entry::Vacant(e) = moved.entry(v) {
                    let p = mesh.positions[v as usize] + offset;
                    mesh.positions.push(p);
                    e.insert((mesh.positions.len() - 1) as u32);
                }
            }
        }
        for &f in faces {
            let verts = mesh.faces[f].corner_verts();
            let corner_edges: Vec<(usize, usize)> = mesh.faces[f].corner_edges().collect();
            for (i, j) in corner_edges {
                let (a, b) = (verts[i], verts[j]);
                let inner = edges[&edge_key(a, b)].iter().any(|&g| g != f && region_of[g] == r);
                if !inner {
                    // Las paredes heredan el color y las máscaras de la arista, no la UV.
                    let (ca, cb) = (mesh.faces[f].corner(i).without_uv(), mesh.faces[f].corner(j).without_uv());
                    let mut side = Face::new(Vec::new());
                    side.set_corners(vec![a, b, moved[&b], moved[&a]], &[ca, cb, cb, ca]);
                    side.material = mesh.faces[f].material;
                    side.shading = mesh.faces[f].shading;
                    if let Some(t) = side_tag {
                        side.add_tag(t);
                    }
                    new_faces.push(side);
                }
            }
            let face = &mut mesh.faces[f];
            face.map_verts(|v| moved[&v]);
            if let Some(t) = tag {
                face.add_tag(t);
            }
        }
    }
    mesh.faces.extend(new_faces);
    mesh.remove_unused_vertices();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn inset(
    mesh: &mut Mesh,
    mask: &[bool],
    amount: f64,
    depth: f64,
    individual: bool,
    tag: Option<&str>,
    side_tag: Option<&str>,
) -> Result<(), String> {
    if !(amount > 0.0 && amount.is_finite()) || !depth.is_finite() {
        return Err("amount debe ser mayor que 0".into());
    }
    let tag = tag.map(|t| mesh.tag_id(t));
    let side_tag = side_tag.map(|t| mesh.tag_id(t));
    let regions: Vec<Vec<usize>> = if individual {
        (0..mesh.faces.len()).filter(|&f| mask[f]).map(|f| vec![f]).collect()
    } else {
        connected_regions(mesh, mask, &mesh.edge_faces())
    };
    let fields = face_fields(mesh);
    let mut new_faces = Vec::new();
    for region in &regions {
        inset_region(mesh, region, amount, depth, tag, side_tag, &fields, &mut new_faces)?;
    }
    mesh.faces.extend(new_faces);
    Ok(())
}

fn find_root(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

#[allow(clippy::too_many_arguments)]
/// Inset de una región conectada: el borde de la región se encoge hacia dentro
/// y se une al original con un anillo de quads.
///
/// Cada esquina (cara, vértice) se agrupa con las de sus vecinas de la región
/// que comparten una arista con ese vértice: un grupo es un abanico alrededor
/// del vértice y recibe su propio vértice interior (así dos regiones que solo se
/// tocan en un vértice no se sueldan).
fn inset_region(
    mesh: &mut Mesh,
    faces: &[usize],
    amount: f64,
    depth: f64,
    tag: Option<u16>,
    side_tag: Option<u16>,
    fields: &[Option<AttrField>],
    new_faces: &mut Vec<Face>,
) -> Result<(), String> {
    // Esquinas de la región: (posición en `faces`, índice dentro de la cara).
    let mut corner_base = Vec::with_capacity(faces.len());
    let mut corners = 0usize;
    for &f in faces {
        corner_base.push(corners);
        corners += mesh.faces[f].verts.len();
    }
    let corner = |k: usize, i: usize| corner_base[k] + i;

    // Aristas de la región: cuántas veces aparecen y dónde.
    let mut uses: HashMap<(u32, u32), Vec<(usize, usize)>> = HashMap::new();
    for (k, &f) in faces.iter().enumerate() {
        let n = mesh.faces[f].verts.len();
        for i in 0..n {
            let (a, b) = (mesh.faces[f].verts[i], mesh.faces[f].verts[(i + 1) % n]);
            uses.entry(edge_key(a, b)).or_default().push((k, i));
        }
    }
    let is_boundary = |a: u32, b: u32| uses[&edge_key(a, b)].len() == 1;

    // Une las esquinas de un mismo vértice a través de las aristas interiores.
    let mut parent: Vec<usize> = (0..corners).collect();
    for list in uses.values() {
        if list.len() < 2 {
            continue;
        }
        for w in list.windows(2) {
            let ((k1, i1), (k2, _)) = (w[0], w[1]);
            let (n1, n2) = (mesh.faces[faces[k1]].verts.len(), mesh.faces[faces[k2]].verts.len());
            let v1 = [mesh.faces[faces[k1]].verts[i1], mesh.faces[faces[k1]].verts[(i1 + 1) % n1]];
            for (j1, v) in [(i1, v1[0]), ((i1 + 1) % n1, v1[1])] {
                let j2 = (0..n2).find(|&j| mesh.faces[faces[k2]].verts[j] == v);
                if let Some(j2) = j2 {
                    let (x, y) =
                        (find_root(&mut parent, corner(k1, j1)), find_root(&mut parent, corner(k2, j2)));
                    if x != y {
                        parent[x] = y;
                    }
                }
            }
        }
    }

    // Normal, aristas de borde entrante y saliente de cada grupo.
    struct Group {
        vert: u32,
        normal: DVec3,
        incoming: Option<u32>,
        outgoing: Option<u32>,
        new_vert: Option<u32>,
    }
    let mut groups: HashMap<usize, Group> = HashMap::new();
    for (k, &f) in faces.iter().enumerate() {
        let normal = mesh.face_normal_raw(f);
        let verts = &mesh.faces[f].verts;
        let n = verts.len();
        for i in 0..n {
            let root = find_root(&mut parent, corner(k, i));
            let v = verts[i];
            let (prev, next) = (verts[(i + n - 1) % n], verts[(i + 1) % n]);
            let g = groups.entry(root).or_insert(Group {
                vert: v,
                normal: DVec3::ZERO,
                incoming: None,
                outgoing: None,
                new_vert: None,
            });
            g.normal += normal;
            if is_boundary(prev, v) && g.incoming.is_none() {
                g.incoming = Some(prev);
            }
            if is_boundary(v, next) && g.outgoing.is_none() {
                g.outgoing = Some(next);
            }
        }
    }

    // Dirección de cada vértice del borde: su posición nueva es
    // c + dir·amount + n·depth (lineal en amount).
    let mut roots: Vec<usize> = groups.keys().copied().collect();
    roots.sort_unstable();
    let mut moves: HashMap<usize, (DVec3, DVec3)> = HashMap::new();
    for &root in &roots {
        let g = &groups[&root];
        let n = g.normal.normalize_or_zero();
        let c = mesh.positions[g.vert as usize];
        let dir = match (g.incoming, g.outgoing) {
            (None, None) => None,
            (incoming, outgoing) => {
                let p = mesh.positions[incoming.or(outgoing).expect("alguna") as usize];
                let q = mesh.positions[outgoing.or(incoming).expect("alguna") as usize];
                // Hacia dentro de cada arista (a la izquierda, visto desde la normal).
                let in1 =
                    if incoming.is_some() { n.cross(c - p) } else { n.cross(q - c) }.normalize_or_zero();
                let in2 = if outgoing.is_some() { n.cross(q - c) } else { in1 }.normalize_or_zero();
                let denom = 1.0 + in1.dot(in2);
                Some(if denom < 1e-6 { in1 } else { (in1 + in2) / denom })
            }
        };
        moves.insert(root, (n, dir.unwrap_or(DVec3::ZERO)));
    }
    // Grupo de cada esquina, ya resuelto.
    let root_of: Vec<Vec<usize>> = faces
        .iter()
        .enumerate()
        .map(|(k, &f)| (0..mesh.faces[f].verts.len()).map(|i| find_root(&mut parent, corner(k, i))).collect())
        .collect();
    let moved = |k: usize, i: usize, a: f64| -> DVec3 {
        let root = root_of[k][i];
        let (n, dir) = moves[&root];
        mesh.positions[groups[&root].vert as usize] + dir * a + n * depth
    };
    let border = |k: usize, i: usize| {
        let g = &groups[&root_of[k][i]];
        g.incoming.is_some() || g.outgoing.is_some()
    };
    // La cara interior debe seguir orientada igual y cada arista debe apuntar
    // como la original: si amount pasa de la mitad del ancho, un cuadrado se
    // «da la vuelta» (giro de 180°) y conserva la normal, pero no las aristas.
    let fits = |a: f64| -> bool {
        faces.iter().enumerate().all(|(k, &f)| {
            let n = mesh.faces[f].verts.len();
            let before = mesh.face_points(f);
            let after: Vec<DVec3> = (0..n).map(|i| moved(k, i, a)).collect();
            let (normal, inner_normal) = (newell(&before), newell(&after));
            let flipped_edge = (0..n).any(|i| {
                let j = (i + 1) % n;
                (border(k, i) || border(k, j)) && (after[j] - after[i]).dot(before[j] - before[i]) <= 0.0
            });
            !flipped_edge && inner_normal.dot(normal) > 0.0 && inner_normal.length() >= normal.length() * 1e-6
        })
    };
    // Si no cabe, el mayor amount que cabe (un poco menos, para que no quede
    // una cara aplastada).
    let amount = if fits(amount) {
        amount
    } else {
        let (mut lo, mut hi) = (0.0, amount);
        for _ in 0..40 {
            let mid = (lo + hi) * 0.5;
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        if lo <= amount * 1e-4 {
            return Err(format!("no cabe ningún inset en las caras {faces:?}"));
        }
        lo * 0.98
    };
    for &root in &roots {
        let (n, dir) = moves[&root];
        let g = groups.get_mut(&root).expect("existe");
        let c = mesh.positions[g.vert as usize];
        if g.incoming.is_none() && g.outgoing.is_none() {
            // Vértice interior de la región: solo lo mueve depth.
            if depth != 0.0 {
                mesh.positions[g.vert as usize] = c + n * depth;
            }
        } else {
            g.new_vert = Some(mesh.add_vertex(c + dir * amount + n * depth));
        }
    }

    let new_of = |parent: &mut [usize], k: usize, i: usize, v: u32| -> u32 {
        let root = find_root(parent, corner(k, i));
        groups[&root].new_vert.unwrap_or(v)
    };
    let mut changed: Vec<(usize, Vec<u32>)> = Vec::with_capacity(faces.len());
    for (k, &f) in faces.iter().enumerate() {
        let verts = mesh.faces[f].verts.clone();
        let inner: Vec<u32> = (0..verts.len()).map(|i| new_of(&mut parent, k, i, verts[i])).collect();
        let n = verts.len();
        for i in 0..n {
            let j = (i + 1) % n;
            if is_boundary(verts[i], verts[j]) {
                let ring_verts = vec![verts[i], verts[j], inner[j], inner[i]];
                let mut ring = Face::new(Vec::new());
                match fields.get(f).and_then(Option::as_ref) {
                    Some(field) => {
                        let corners = field.corners(mesh, &ring_verts);
                        ring.set_corners(ring_verts, &corners);
                    }
                    None => ring.verts = ring_verts,
                }
                ring.material = mesh.faces[f].material;
                ring.shading = mesh.faces[f].shading;
                if let Some(t) = side_tag {
                    ring.add_tag(t);
                }
                new_faces.push(ring);
            }
        }
        changed.push((f, inner));
    }
    for (f, inner) in changed {
        let corners = match fields.get(f).and_then(Option::as_ref) {
            Some(field) => field.corners(mesh, &inner),
            None => vec![Corner::NONE; inner.len()],
        };
        let face = &mut mesh.faces[f];
        face.set_corners(inner, &corners);
        if let Some(t) = tag {
            face.add_tag(t);
        }
    }
    Ok(())
}

pub fn bisect(
    mesh: &mut Mesh,
    origin: [f64; 3],
    normal: [f64; 3],
    keep: Keep,
    fill: bool,
    tag: Option<&str>,
) -> Result<(), String> {
    let origin = finite3("origin", origin)?;
    let n = finite3("normal", normal)?.normalize_or_zero();
    if n == DVec3::ZERO {
        return Err("normal no puede ser [0, 0, 0]".into());
    }
    if fill && keep == Keep::Both {
        return Err("fill solo tiene sentido con keep above o below".into());
    }
    let all = vec![true; mesh.faces.len()];
    let split = split_by_plane(mesh, &all, origin, n);
    let mut i = 0;
    mesh.faces.retain(|_| {
        let side = split.side[i];
        i += 1;
        match keep {
            Keep::Both => true,
            Keep::Above => side >= 0,
            Keep::Below => side <= 0,
        }
    });
    if fill {
        fill_planar_holes(mesh, &split.dist, n, tag)?;
    }
    mesh.remove_unused_vertices();
    if mesh.is_empty() {
        return Err("el corte no deja ninguna cara (¿plano fuera del objeto o keep al revés?)".into());
    }
    Ok(())
}

/// Resultado de `split_by_plane`, alineado con las caras nuevas.
struct PlaneSplit {
    /// 1 por encima del plano, -1 por debajo, 0 sobre él.
    side: Vec<i8>,
    /// La cara sale de una cara de la máscara.
    selected: Vec<bool>,
    /// Distancia de cada vértice al plano (0 exacto sobre él).
    dist: Vec<f64>,
}

/// Corta por el plano las caras de `mask` que lo cruzan. Las demás no se
/// cortan, pero reciben los vértices nuevos de sus aristas para que no queden
/// uniones en T.
fn split_by_plane(mesh: &mut Mesh, mask: &[bool], origin: DVec3, n: DVec3) -> PlaneSplit {
    let scale = mesh.bbox().map(|(lo, hi)| (hi - lo).length()).unwrap_or(1.0).max(1e-9);
    let eps = scale * 1e-9;
    let mut dist: Vec<f64> = mesh
        .positions
        .iter()
        .map(|p| {
            let d = (*p - origin).dot(n);
            if d.abs() < eps {
                0.0
            } else {
                d
            }
        })
        .collect();
    let side_of = |ds: &[f64]| -> i8 {
        let any_pos = ds.iter().any(|d| *d > 0.0);
        let any_neg = ds.iter().any(|d| *d < 0.0);
        match (any_pos, any_neg) {
            (true, false) => 1,
            (false, true) => -1,
            _ => 0,
        }
    };

    let mut cuts: HashMap<(u32, u32), u32> = HashMap::new();
    let mut out = PlaneSplit {
        side: Vec::with_capacity(mesh.faces.len()),
        selected: Vec::with_capacity(mesh.faces.len()),
        dist: Vec::new(),
    };
    let mut faces: Vec<Face> = Vec::with_capacity(mesh.faces.len());
    let old_faces = std::mem::take(&mut mesh.faces);
    let mut untouched = Vec::new();
    for (fi, face) in old_faces.into_iter().enumerate() {
        let ds: Vec<f64> = face.verts.iter().map(|&v| dist[v as usize]).collect();
        let crosses = ds.iter().any(|d| *d > 0.0) && ds.iter().any(|d| *d < 0.0);
        if !mask[fi] {
            untouched.push(face);
            continue;
        }
        if !crosses {
            out.side.push(side_of(&ds));
            out.selected.push(true);
            faces.push(face);
            continue;
        }
        let mut pos = Vec::new();
        let mut neg = Vec::new();
        let (mut pos_c, mut neg_c) = (Vec::new(), Vec::new());
        let m = face.verts.len();
        for i in 0..m {
            let (a, b) = (face.verts[i], face.verts[(i + 1) % m]);
            let (da, db) = (ds[i], ds[(i + 1) % m]);
            if da >= 0.0 {
                pos.push(a);
                pos_c.push(face.corner(i));
            }
            if da <= 0.0 {
                neg.push(a);
                neg_c.push(face.corner(i));
            }
            if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
                let at = face.corner(i).lerp(face.corner((i + 1) % m), da / (da - db));
                pos_c.push(at);
                neg_c.push(at);
                let key = edge_key(a, b);
                let cut = match cuts.get(&key) {
                    Some(c) => *c,
                    None => {
                        let (p0, p1) = (mesh.positions[key.0 as usize], mesh.positions[key.1 as usize]);
                        let (d0, d1) = (dist[key.0 as usize], dist[key.1 as usize]);
                        let t = d0 / (d0 - d1);
                        let c = mesh.add_vertex(p0 + (p1 - p0) * t);
                        dist.push(0.0);
                        cuts.insert(key, c);
                        c
                    }
                };
                pos.push(cut);
                neg.push(cut);
            }
        }
        for (verts, corners, side) in [(pos, pos_c, 1i8), (neg, neg_c, -1i8)] {
            if verts.len() >= 3 {
                faces.push(face.derived(verts, &corners));
                out.side.push(side);
                out.selected.push(true);
            }
        }
    }
    for mut face in untouched {
        if !cuts.is_empty() {
            let m = face.verts.len();
            let mut verts = Vec::with_capacity(m + 2);
            let mut corners = Vec::with_capacity(m + 2);
            for i in 0..m {
                let (a, b) = (face.verts[i], face.verts[(i + 1) % m]);
                verts.push(a);
                corners.push(face.corner(i));
                if let Some(&c) = cuts.get(&edge_key(a, b)) {
                    let (pa, pb, pc) =
                        (mesh.positions[a as usize], mesh.positions[b as usize], mesh.positions[c as usize]);
                    let t = (pc - pa).length() / (pb - pa).length().max(1e-300);
                    verts.push(c);
                    corners.push(face.corner(i).lerp(face.corner((i + 1) % m), t));
                }
            }
            face.set_corners(verts, &corners);
        }
        let ds: Vec<f64> = face.verts.iter().map(|&v| dist[v as usize]).collect();
        out.side.push(side_of(&ds));
        out.selected.push(false);
        faces.push(face);
    }
    mesh.faces = faces;
    out.dist = dist;
    out
}

/// Tapa los bucles de borde que están sobre el plano (distancia 0, normal
/// `n`). Un bucle dentro de otro (el corte de un tubo) es un agujero de la
/// tapa de fuera.
fn fill_planar_holes(mesh: &mut Mesh, dist: &[f64], n: DVec3, tag: Option<&str>) -> Result<(), String> {
    let mut count: HashMap<(u32, u32), usize> = HashMap::new();
    for f in &mesh.faces {
        for (a, b) in f.edges() {
            *count.entry(edge_key(a, b)).or_default() += 1;
        }
    }
    // La tapa recorre los bordes al revés: next[b] = a.
    let mut next: HashMap<u32, u32> = HashMap::new();
    for f in &mesh.faces {
        for (a, b) in f.edges() {
            if count[&edge_key(a, b)] == 1 && dist[a as usize] == 0.0 && dist[b as usize] == 0.0 {
                next.insert(b, a);
            }
        }
    }
    let tag_id = tag.map(|t| mesh.tag_id(t));
    let mut visited: HashSet<u32> = HashSet::new();
    let starts: Vec<u32> = {
        let mut k: Vec<u32> = next.keys().copied().collect();
        k.sort_unstable();
        k
    };
    let mut loops: Vec<Vec<u32>> = Vec::new();
    for start in starts {
        if visited.contains(&start) {
            continue;
        }
        let mut lp = vec![start];
        visited.insert(start);
        let mut cur = start;
        let closed = loop {
            match next.get(&cur) {
                Some(&n) if n == start => break true,
                Some(&n) if !visited.contains(&n) => {
                    visited.insert(n);
                    lp.push(n);
                    cur = n;
                }
                _ => break false,
            }
        };
        if closed && lp.len() >= 3 {
            loops.push(lp);
        }
    }
    // Área con signo en el plano: los bucles exteriores giran como el mayor.
    let (s, t) = crate::attrs::plane_basis(n);
    let flat = |lp: &[u32]| -> Vec<glam::DVec2> {
        lp.iter()
            .map(|&v| {
                let p = mesh.positions[v as usize];
                glam::DVec2::new(p.dot(s), p.dot(t))
            })
            .collect()
    };
    let areas: Vec<f64> = loops.iter().map(|lp| crate::triangulate::signed_area_2d(&flat(lp))).collect();
    let sign = areas.iter().copied().max_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap_or(1.0).signum();
    let mut holes_of: Vec<Vec<usize>> = vec![Vec::new(); loops.len()];
    let mut is_hole = vec![false; loops.len()];
    for h in 0..loops.len() {
        if areas[h] * sign >= 0.0 {
            continue;
        }
        // El exterior más pequeño que lo contiene.
        let p = flat(&loops[h][..1])[0];
        let outer = (0..loops.len())
            .filter(|&o| {
                areas[o] * sign > 0.0 && areas[o].abs() > areas[h].abs() && point_in_polygon(p, &flat(&loops[o]))
            })
            .min_by(|&a, &b| areas[a].abs().total_cmp(&areas[b].abs()));
        if let Some(o) = outer {
            holes_of[o].push(h);
            is_hole[h] = true;
        }
    }
    for (k, lp) in loops.iter().enumerate() {
        if is_hole[k] {
            continue;
        }
        let mut face = Face::new(lp.clone());
        face.holes = holes_of[k].iter().map(|&h| loops[h].clone()).collect();
        if let Some(t) = tag_id {
            face.add_tag(t);
        }
        mesh.faces.push(face);
    }
    Ok(())
}

/// El punto está dentro del polígono (regla par-impar).
fn point_in_polygon(p: glam::DVec2, poly: &[glam::DVec2]) -> bool {
    let mut inside = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y) {
            inside = !inside;
        }
    }
    inside
}

pub fn mirror(mesh: &mut Mesh, mask: &[bool], axis: usize, origin: f64, bisect: bool) -> Result<(), String> {
    if !origin.is_finite() {
        return Err("origin no es finito".into());
    }
    let scale = mesh.bbox().map(|(lo, hi)| (hi - lo).length()).unwrap_or(1.0).max(1e-9);
    let eps = scale * 1e-6;
    let owned_mask: Vec<bool>;
    let mut mask = mask;
    if bisect {
        // Se conserva el lado donde está la mayor parte de la selección (por
        // área); a igualdad, el positivo.
        let mut balance = 0.0;
        let mut crosses = (false, false);
        for f in (0..mesh.faces.len()).filter(|&f| mask[f]) {
            let d = mesh.face_center(f)[axis] - origin;
            balance += d.signum() * mesh.face_area(f) * (d.abs() > eps) as u8 as f64;
            for v in mesh.faces[f].all_verts() {
                let d = mesh.positions[v as usize][axis] - origin;
                crosses.0 |= d > eps;
                crosses.1 |= d < -eps;
            }
        }
        if crosses.0 && crosses.1 {
            // Cortar no entiende de agujeros: se parten antes las caras.
            let origin_face = mesh.split_holes();
            let split_mask: Vec<bool> = origin_face.iter().map(|&o| mask[o]).collect();
            let keep: i8 = if balance >= 0.0 { 1 } else { -1 };
            let mut normal = DVec3::ZERO;
            normal[axis] = 1.0;
            let mut point = DVec3::ZERO;
            point[axis] = origin;
            let split = split_by_plane(mesh, &split_mask, point, normal);
            let mut i = 0;
            let mut selected = Vec::with_capacity(split.selected.len());
            mesh.faces.retain(|_| {
                let (side, sel) = (split.side[i], split.selected[i]);
                i += 1;
                let gone = sel && side == -keep;
                if !gone {
                    selected.push(sel);
                }
                !gone
            });
            owned_mask = selected;
            mask = &owned_mask;
        }
    }
    let n = mesh.positions.len();
    let used = selected_vertices(mesh, mask);
    let mut map = vec![0u32; n];
    let mut on_plane = vec![false; n];
    for v in 0..n {
        if !used[v] {
            continue;
        }
        let mut p = mesh.positions[v];
        if (p[axis] - origin).abs() <= eps {
            p[axis] = origin;
            mesh.positions[v] = p;
            on_plane[v] = true;
            map[v] = v as u32;
        } else {
            p[axis] = 2.0 * origin - p[axis];
            map[v] = mesh.add_vertex(p);
        }
    }
    let originals = mesh.faces.len();
    let mut keep = vec![true; originals];
    let mut copies = Vec::with_capacity(originals);
    for (f, face) in mesh.faces.iter().enumerate() {
        if !mask[f] {
            continue;
        }
        // Las caras sobre el plano quedarían duplicadas por dentro: se borran.
        if face.verts.iter().all(|&v| on_plane[v as usize]) {
            keep[f] = false;
            continue;
        }
        let mut copy = face.clone();
        copy.reverse();
        copy.map_verts(|v| map[v as usize]);
        copies.push(copy);
    }
    let mut i = 0;
    mesh.faces.retain(|_| {
        i += 1;
        keep[i - 1]
    });
    mesh.faces.extend(copies);
    mesh.remove_unused_vertices();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn array(
    mesh: &mut Mesh,
    mask: &[bool],
    count: u32,
    offset: [f64; 3],
    rotation: [f64; 3],
    pivot: [f64; 3],
    merge: bool,
) -> Result<(), String> {
    if !(1..=1000).contains(&count) {
        return Err("count debe estar entre 1 y 1000".into());
    }
    let offset = finite3("offset", offset)?;
    finite3("rotation", rotation)?;
    let pivot = finite3("pivot", pivot)?;
    let step = modeleasy_core::euler_quat(rotation);
    let source: Vec<Face> =
        mesh.faces.iter().enumerate().filter(|(f, _)| mask[*f]).map(|(_, f)| f.clone()).collect();
    let verts = selected_vertices(mesh, mask);
    let mut q = DQuat::IDENTITY;
    for k in 1..count {
        q = step * q;
        let shift = offset * k as f64;
        let mut map: HashMap<u32, u32> = HashMap::new();
        for (v, used) in verts.iter().enumerate() {
            if *used {
                let p = q * (mesh.positions[v] - pivot) + pivot + shift;
                map.insert(v as u32, mesh.add_vertex(p));
            }
        }
        for f in &source {
            let mut copy = f.clone();
            copy.map_verts(|v| map[&v]);
            mesh.faces.push(copy);
        }
    }
    if merge {
        mesh.weld(1e-5);
    }
    Ok(())
}

/// Normal de cada vértice: suma de las normales de sus caras ponderadas por área.
pub fn vertex_normals(mesh: &Mesh) -> Vec<DVec3> {
    let mut normals = vec![DVec3::ZERO; mesh.positions.len()];
    for f in 0..mesh.faces.len() {
        let n = mesh.face_normal_raw(f);
        for v in mesh.faces[f].all_verts() {
            normals[v as usize] += n;
        }
    }
    normals.iter().map(|n| n.normalize_or_zero()).collect()
}

pub fn solidify(mesh: &mut Mesh, thickness: f64) -> Result<(), String> {
    if !thickness.is_finite() || thickness == 0.0 {
        return Err("thickness debe ser distinto de 0".into());
    }
    let normals = vertex_normals(mesh);
    let n = mesh.positions.len();
    for v in 0..n {
        let p = mesh.positions[v] - normals[v] * thickness;
        mesh.add_vertex(p);
    }
    let inner_tag = mesh.tag_id("inner");
    let rim_tag = mesh.tag_id("rim");
    let mut count: HashMap<(u32, u32), usize> = HashMap::new();
    for f in &mesh.faces {
        for (a, b) in f.edges() {
            *count.entry(edge_key(a, b)).or_default() += 1;
        }
    }
    let off = n as u32;
    let mut new_faces = Vec::new();
    for face in &mesh.faces {
        let mut inner = face.clone();
        inner.reverse();
        inner.map_verts(|v| v + off);
        inner.tags.clear();
        inner.add_tag(inner_tag);
        new_faces.push(inner);
        let verts = face.corner_verts();
        for (i, j) in face.corner_edges() {
            let (a, b) = (verts[i], verts[j]);
            if count[&edge_key(a, b)] == 1 {
                let (ca, cb) = (face.corner(i).without_uv(), face.corner(j).without_uv());
                let mut rim = Face::new(Vec::new());
                rim.set_corners(vec![b, a, a + off, b + off], &[cb, ca, ca, cb]);
                rim.material = face.material;
                rim.shading = face.shading;
                rim.add_tag(rim_tag);
                new_faces.push(rim);
            }
        }
    }
    mesh.faces.extend(new_faces);
    mesh.remove_unused_vertices();
    Ok(())
}

/// Suavizado laplaciano; con `weight` (una máscara), el factor de cada
/// vértice se multiplica por el suyo.
pub fn smooth(
    mesh: &mut Mesh,
    mask: &[bool],
    iterations: u32,
    factor: f64,
    weight: Option<&[f64]>,
) -> Result<(), String> {
    if !(1..=100).contains(&iterations) {
        return Err("iterations debe estar entre 1 y 100".into());
    }
    if !(0.0..=1.0).contains(&factor) {
        return Err("factor va de 0 a 1".into());
    }
    let movable = selected_vertices(mesh, mask);
    let mut neighbors: Vec<HashSet<u32>> = vec![HashSet::new(); mesh.positions.len()];
    let mut count: HashMap<(u32, u32), usize> = HashMap::new();
    for f in &mesh.faces {
        for (a, b) in f.edges() {
            neighbors[a as usize].insert(b);
            neighbors[b as usize].insert(a);
            *count.entry(edge_key(a, b)).or_default() += 1;
        }
    }
    let mut fixed = vec![false; mesh.positions.len()];
    for ((a, b), c) in &count {
        if *c != 2 {
            fixed[*a as usize] = true;
            fixed[*b as usize] = true;
        }
    }
    for _ in 0..iterations {
        let old = mesh.positions.clone();
        for v in 0..old.len() {
            if !movable[v] || fixed[v] || neighbors[v].is_empty() {
                continue;
            }
            let avg: DVec3 =
                neighbors[v].iter().map(|&u| old[u as usize]).sum::<DVec3>() / neighbors[v].len() as f64;
            let k = factor * weight.map_or(1.0, |w| w[v].clamp(0.0, 1.0));
            mesh.positions[v] = old[v] + (avg - old[v]) * k;
        }
    }
    Ok(())
}

/// Número pseudoaleatorio en [0, 1) a partir de un punto (reproducible y sin
/// depender del orden de las caras).
fn hash01(p: DVec3) -> f64 {
    let q = (p * 1e4).round().as_i64vec3();
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
    for v in [q.x, q.y, q.z] {
        h ^= v as u64;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 31;
    }
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Pinta las esquinas de las caras: `color` (sRGB), o un degradado hasta `to`
/// a lo largo de `axis` en la caja de la selección.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    mesh: &mut Mesh,
    mask: &[bool],
    color: modeleasy_core::Color,
    to: Option<modeleasy_core::Color>,
    axis: usize,
    jitter: f64,
    field: Option<&modeleasy_core::Field>,
) -> Result<(), String> {
    if !(0.0..=1.0).contains(&jitter) {
        return Err("jitter va de 0 a 1".into());
    }
    use modeleasy_core::field::{Kind, Value};
    let values = match field {
        Some(f) => {
            let prog = crate::field::compile(mesh, f, "field", &[])?;
            if prog.kind() == Kind::Vector && to.is_some() {
                return Err("field da un color (vector): no lleva to (usa un número para mezclar de color a to)".into());
            }
            Some(crate::field::corner_values(mesh, &prog, mask))
        }
        None => None,
    };
    let verts = selected_vertices(mesh, mask);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for (v, used) in verts.iter().enumerate() {
        if *used {
            lo = lo.min(mesh.positions[v][axis]);
            hi = hi.max(mesh.positions[v][axis]);
        }
    }
    let span = (hi - lo).max(1e-12);
    for f in 0..mesh.faces.len() {
        if !mask[f] {
            continue;
        }
        let k = 1.0 + jitter * (hash01(mesh.face_center(f)) * 2.0 - 1.0);
        let colors = mesh.faces[f]
            .all_verts()
            .enumerate()
            .map(|(c, v)| {
                let at = values.as_ref().map(|vals| vals[f][c]);
                // El degradado se mezcla en sRGB, que es como se perciben los colores.
                let srgb = match (to, at) {
                    (Some(end), _) => {
                        let t = match at {
                            Some(x) => x.number().clamp(0.0, 1.0) as f32,
                            None => ((mesh.positions[v as usize][axis] - lo) / span) as f32,
                        };
                        modeleasy_core::Color([0, 1, 2].map(|i| color.0[i] + (end.0[i] - color.0[i]) * t))
                    }
                    _ => color,
                };
                let tint = match (to, at) {
                    (None, Some(Value::Number(x))) => [x as f32; 3],
                    (None, Some(Value::Vector(c))) => [c.x as f32, c.y as f32, c.z as f32],
                    _ => [1.0; 3],
                };
                let lin = srgb.linear();
                let [r, g, b] = [0, 1, 2].map(|i| (lin[i] * tint[i] * k as f32).clamp(0.0, 1.0));
                [r, g, b, 1.0]
            })
            .collect();
        mesh.faces[f].color = colors;
    }
    Ok(())
}

/// Pone la máscara `name` en las caras seleccionadas: `value` (o un
/// degradado hasta `to` a lo largo de `axis` en la caja de la selección),
/// mezclado con lo que ya había según el peso de cada vértice (1 en la
/// selección; con `falloff`, cae suavemente alrededor y también escribe en
/// las esquinas de las caras vecinas).
#[allow(clippy::too_many_arguments)]
pub fn mask(
    mesh: &mut Mesh,
    selected: &[bool],
    name: &str,
    value: f64,
    to: Option<f64>,
    axis: usize,
    falloff: Option<f64>,
    field: Option<&modeleasy_core::Field>,
) -> Result<(), String> {
    if field.is_some() && to.is_some() {
        return Err("usa field o to, no los dos".into());
    }
    for (field, x) in [("value", Some(value)), ("to", to)] {
        if x.is_some_and(|x| !(0.0..=1.0).contains(&x)) {
            return Err(format!("{field} va de 0 a 1"));
        }
    }
    let falloff = match falloff {
        Some(r) if !(r.is_finite() && r >= 0.0) => return Err("falloff debe ser un número de metros ≥ 0".into()),
        Some(r) if r > 0.0 => Some(r),
        _ => None,
    };
    let channel = mesh.mask_id(name)?;
    let verts = selected_vertices(mesh, selected);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for (v, used) in verts.iter().enumerate() {
        if *used {
            lo = lo.min(mesh.positions[v][axis]);
            hi = hi.max(mesh.positions[v][axis]);
        }
    }
    let span = (hi - lo).max(1e-12);
    let target = |p: DVec3| match to {
        Some(end) => value + (end - value) * ((p[axis] - lo) / span).clamp(0.0, 1.0),
        None => value,
    };
    let weights = falloff.map(|r| falloff_weights(mesh, &verts, r));
    // El campo en las esquinas que se escriben (con falloff, también alrededor).
    let values = match field {
        Some(f) => {
            let prog = crate::field::compile(mesh, f, "field", &[modeleasy_core::field::Kind::Number])?;
            let faces: Vec<bool> = if weights.is_some() { vec![true; mesh.faces.len()] } else { selected.to_vec() };
            Some(crate::field::corner_values(mesh, &prog, &faces))
        }
        None => None,
    };
    for f in 0..mesh.faces.len() {
        let face = &mesh.faces[f];
        let corners = face.corner_verts();
        let w: Vec<f64> = match &weights {
            Some(w) => corners.iter().map(|&v| w[v as usize]).collect(),
            None if selected[f] => vec![1.0; corners.len()],
            None => continue,
        };
        if w.iter().all(|w| *w <= 0.0) {
            continue;
        }
        let mut stored = face.masks().map_or_else(|| vec![[0.0; crate::attrs::MAX_MASKS]; corners.len()], <[_]>::to_vec);
        for (c, ((m, &v), w)) in stored.iter_mut().zip(&corners).zip(&w).enumerate() {
            let old = m[channel] as f64;
            let goal = match &values {
                Some(vals) => value * vals[f][c].number().clamp(0.0, 1.0),
                None => target(mesh.positions[v as usize]),
            };
            m[channel] = (old + (goal - old) * w) as f32;
        }
        mesh.faces[f].mask = stored;
    }
    Ok(())
}

/// Comprueba los campos de una op ao.
pub fn check_ao(distance: Option<f64>, samples: u32, strength: f64) -> Result<(), String> {
    if !(1..=1024).contains(&samples) {
        return Err("samples va de 1 a 1024".into());
    }
    if !(0.0..=1.0).contains(&strength) {
        return Err("strength va de 0 a 1".into());
    }
    if distance.is_some_and(|d| !(d > 0.0 && d.is_finite())) {
        return Err("distance debe ser mayor que 0".into());
    }
    Ok(())
}

/// Oclusión ambiental de cada vértice de la selección (rayos contra la propia
/// malla), multiplicada en el color de las esquinas.
pub fn ambient_occlusion(
    mesh: &mut Mesh,
    mask: &[bool],
    distance: Option<f64>,
    samples: u32,
    strength: f64,
    occluders: &Mesh,
) -> Result<(), String> {
    check_ao(distance, samples, strength)?;
    let size = mesh.bbox().map(|(lo, hi)| (hi - lo).length()).unwrap_or(1.0).max(1e-9);
    let reach = distance.unwrap_or(size * 0.25);
    // Los rayos chocan con la propia malla y con la de los otros objetos.
    let bvh = if occluders.faces.is_empty() {
        crate::bvh::Bvh::new(mesh)
    } else {
        let mut all = mesh.clone();
        all.append(occluders);
        crate::bvh::Bvh::new(&all)
    };
    let dirs = crate::bvh::hemisphere(samples as usize);
    let normals = vertex_normals(mesh);
    let used = selected_vertices(mesh, mask);
    let ao: Vec<f32> = (0..mesh.positions.len())
        .map(|v| {
            let n = normals[v];
            if !used[v] || n == DVec3::ZERO {
                return 1.0;
            }
            let (s, t) = crate::attrs::plane_basis(n);
            let origin = mesh.positions[v] + n * size * 1e-6;
            let hits = dirs
                .iter()
                .filter(|d| {
                    let dir = s * d.x + t * d.y + n * d.z;
                    bvh.occluded(origin, dir, reach, None)
                })
                .count();
            (1.0 - strength * hits as f64 / dirs.len() as f64) as f32
        })
        .collect();
    for f in 0..mesh.faces.len() {
        if !mask[f] {
            continue;
        }
        let face = &mut mesh.faces[f];
        let mut colors =
            face.colors().map(<[_]>::to_vec).unwrap_or_else(|| vec![[1.0; 4]; face.corner_count()]);
        for (c, v) in colors.iter_mut().zip(face.corner_verts()) {
            for k in 0..3 {
                c[k] *= ao[v as usize];
            }
        }
        face.color = colors;
    }
    Ok(())
}

pub fn delete(mesh: &mut Mesh, mask: &[bool]) {
    let mut i = 0;
    mesh.faces.retain(|_| {
        i += 1;
        !mask[i - 1]
    });
    mesh.remove_unused_vertices();
}

pub fn flip(mesh: &mut Mesh, mask: &[bool]) {
    for (f, face) in mesh.faces.iter_mut().enumerate() {
        if mask[f] {
            face.reverse();
        }
    }
}

pub fn tag(mesh: &mut Mesh, mask: &[bool], name: &str, remove: bool) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("la etiqueta no puede estar vacía".into());
    }
    let id = mesh.tag_id(name);
    for (f, face) in mesh.faces.iter_mut().enumerate() {
        if mask[f] {
            if remove {
                face.remove_tag(id);
            } else {
                face.add_tag(id);
            }
        }
    }
    Ok(())
}

pub fn material(mesh: &mut Mesh, mask: &[bool], name: &str) {
    let id = mesh.material_id(name);
    for (f, face) in mesh.faces.iter_mut().enumerate() {
        if mask[f] {
            face.material = Some(id);
        }
    }
}

/// Pone el ángulo de suavizado de las caras (`Face::shading`). Con `sharp`,
/// los grupos de suavizado de la selección pasan a ser nuevos (cada uno el
/// suyo, para no perder las aristas vivas que ya hubiera dentro), así que su
/// borde con el resto queda vivo.
pub fn shade(mesh: &mut Mesh, mask: &[bool], angle: f64, sharp: bool) -> Result<(), String> {
    if !(0.0..=180.0).contains(&angle) {
        return Err(format!("angle va de 0 a 180 (pone {angle})"));
    }
    let mut fresh = mesh.free_group();
    let mut renamed: HashMap<u32, u32> = HashMap::new();
    for (f, face) in mesh.faces.iter_mut().enumerate() {
        if !mask[f] {
            continue;
        }
        face.shading.angle = Some(angle as f32);
        if sharp {
            face.shading.group = *renamed.entry(face.shading.group).or_insert_with(|| {
                fresh += 1;
                fresh - 1
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::primitives::{cube, plane, sphere};
    use crate::select::select_mask;
    use modeleasy_core::Selection;

    fn assert_closed(m: &Mesh) -> f64 {
        let r = analyze(m);
        assert_eq!((r.boundary_edges, r.nonmanifold_edges, r.inconsistent_edges), (0, 0, 0), "{r:?}");
        r.volume.unwrap()
    }

    fn mask(m: &Mesh, tag: &str) -> Vec<bool> {
        select_mask(m, &Selection::tag(tag))
    }

    #[test]
    fn extrude_top_of_cube() {
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let sel = mask(&m, "top");
        extrude(&mut m, &sel, 0.5, None, false, None, Some("wall")).unwrap();
        let v = assert_closed(&m);
        assert!((v - 1.5).abs() < 1e-9, "{v}");
        assert_eq!(m.faces.len(), 10);
        let (lo, hi) = m.bbox().unwrap();
        assert!((hi.y - 1.0).abs() < 1e-9 && (lo.y + 0.5).abs() < 1e-9);

        // Hundir crea un hueco y sigue cerrada.
        let sel = mask(&m, "top");
        inset(&mut m, &sel, 0.1, 0.0, false, Some("hole"), None).unwrap();
        let sel = mask(&m, "hole");
        extrude(&mut m, &sel, -0.3, None, false, None, None).unwrap();
        let v = assert_closed(&m);
        assert!((v - (1.5 - 0.8 * 0.8 * 0.3)).abs() < 1e-9, "{v}");
    }

    #[test]
    fn inset_clamps_amount_wider_than_the_face() {
        // Una cara de 0.4 m admite como mucho 0.2: más se reduce a lo que cabe.
        for amount in [0.2, 0.5, 5.0] {
            let mut m = cube([0.4; 3], [1, 1, 1]).unwrap();
            let sel = mask(&m, "top");
            inset(&mut m, &sel, amount, 0.0, false, Some("dentro"), None).unwrap();
            assert_closed(&m);
            let inner =
                m.find_tag("dentro").map(|t| m.faces.iter().position(|f| f.has_tag(t)).unwrap()).unwrap();
            let area = m.face_area(inner);
            assert!(area > 0.0 && area < 0.01, "{amount}: {area}");
        }
        let mut m = cube([0.4; 3], [1, 1, 1]).unwrap();
        let sel = mask(&m, "top");
        inset(&mut m, &sel, 0.19, 0.0, false, None, None).unwrap();
        assert_closed(&m);
        // Cada cara se reduce solo si hace falta: una ancha conserva su amount.
        let mut m = cube([2.0, 1.0, 0.4], [1, 1, 1]).unwrap();
        let sel = mask(&m, "front");
        inset(&mut m, &sel, 0.3, 0.0, true, Some("f"), None).unwrap();
        let f = m.faces.iter().position(|f| f.has_tag(m.find_tag("f").unwrap())).unwrap();
        assert!((m.face_area(f) - 1.4 * 0.4).abs() < 1e-9, "{}", m.face_area(f));
    }

    #[test]
    fn extrude_region_and_individual() {
        let mut m = cube([2.0, 1.0, 1.0], [2, 1, 1]).unwrap();
        let sel = mask(&m, "top");
        let before = m.faces.len();
        extrude(&mut m, &sel, 1.0, None, false, None, None).unwrap();
        assert_eq!(m.faces.len(), before + 6);
        assert_closed(&m);

        let mut m = cube([2.0, 1.0, 1.0], [2, 1, 1]).unwrap();
        let sel = mask(&m, "top");
        extrude(&mut m, &sel, 1.0, None, true, None, None).unwrap();
        assert_eq!(m.faces.len(), before + 8);
    }

    #[test]
    fn extrude_plane_makes_open_box() {
        let mut m = plane([1.0, 1.0], [1, 1]).unwrap();
        let sel = vec![true];
        extrude(&mut m, &sel, 1.0, None, false, None, None).unwrap();
        let r = analyze(&m);
        assert_eq!(m.faces.len(), 5);
        assert_eq!(r.boundary_edges, 4);
        assert_eq!(r.inconsistent_edges, 0);
    }

    #[test]
    fn bisect_and_fill_and_mirror() {
        let mut m = sphere(1.0, 16, 8).unwrap();
        bisect(&mut m, [0.0; 3], [1.0, 0.0, 0.0], Keep::Below, true, Some("cut")).unwrap();
        let half = assert_closed(&m);
        assert!(m.find_tag("cut").is_some());
        let (_, hi) = m.bbox().unwrap();
        assert!(hi.x.abs() < 1e-9);

        let mut whole = sphere(1.0, 16, 8).unwrap();
        bisect(&mut whole, [0.0; 3], [1.0, 0.0, 0.0], Keep::Below, false, None).unwrap();
        let all = vec![true; whole.faces.len()];
        mirror(&mut whole, &all, 0, 0.0, true).unwrap();
        let full = assert_closed(&whole);
        assert!((full - 2.0 * half).abs() < 1e-9, "{full} vs {half}");

        // Mirror de una mitad cerrada borra la tapa interior.
        let all = vec![true; m.faces.len()];
        mirror(&mut m, &all, 0, 0.0, true).unwrap();
        let v = assert_closed(&m);
        assert!((v - full).abs() < 1e-9);
    }

    #[test]
    fn bisect_both_adds_loop() {
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        bisect(&mut m, [0.0, 0.2, 0.0], [0.0, 1.0, 0.0], Keep::Both, false, None).unwrap();
        assert_eq!(m.faces.len(), 10);
        let v = assert_closed(&m);
        assert!((v - 1.0).abs() < 1e-9);
    }

    #[test]
    fn array_solidify_and_transforms() {
        let mut m = cube([0.2; 3], [1, 1, 1]).unwrap();
        let all = vec![true; m.faces.len()];
        array(&mut m, &all, 4, [0.0; 3], [0.0, 90.0, 0.0], [0.0; 3], false).unwrap();
        // Rotar un cubo centrado en el origen lo deja en el mismo sitio.
        assert_eq!(m.faces.len(), 24);

        // Planos contiguos soldados: una sola pieza con un único borde exterior.
        let mut m = plane([1.0, 1.0], [1, 1]).unwrap();
        array(&mut m, &[true], 3, [1.0, 0.0, 0.0], [0.0; 3], [0.0; 3], true).unwrap();
        let r = analyze(&m);
        assert_eq!((r.vertices, r.components, r.boundary_edges), (8, 1, 8));

        let mut m = plane([1.0, 1.0], [2, 2]).unwrap();
        solidify(&mut m, 0.1).unwrap();
        let v = assert_closed(&m);
        assert!((v - 0.1).abs() < 1e-9, "{v}");

        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let all = vec![true; m.faces.len()];
        scale(&mut m, &all, [-1.0, 1.0, 1.0], None, None, None).unwrap();
        assert!(assert_closed(&m) > 0.0);
    }

    #[test]
    fn inset_by_regions_keeps_one_ring() {
        // La cara de arriba partida en 3×3: por regiones, un solo anillo exterior.
        let mut m = cube([1.0, 1.0, 1.0], [3, 1, 3]).unwrap();
        let sel = mask(&m, "top");
        let before = m.faces.len();
        inset(&mut m, &sel, 0.1, 0.0, false, Some("dentro"), Some("anillo")).unwrap();
        assert_eq!(m.faces.len(), before + 12, "12 aristas de borde, 12 quads");
        let v = assert_closed(&m);
        assert!((v - 1.0).abs() < 1e-9, "{v}");
        // El borde interior queda a 0.1 del exterior.
        let inner = mask(&m, "dentro");
        let (mut lo, mut hi) = (DVec3::splat(9.0), DVec3::splat(-9.0));
        for f in (0..m.faces.len()).filter(|&f| inner[f]) {
            for p in m.face_points(f) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        assert!((lo.x + 0.4).abs() < 1e-9 && (hi.z - 0.4).abs() < 1e-9, "{lo} {hi}");

        // Con depth hunde toda la región (también los vértices interiores).
        let mut m = cube([1.0, 1.0, 1.0], [3, 1, 3]).unwrap();
        let sel = mask(&m, "top");
        inset(&mut m, &sel, 0.1, -0.2, false, Some("dentro"), None).unwrap();
        let v = assert_closed(&m);
        // Lo hundido es un tronco de pirámide de bases 1×1 y 0.8×0.8.
        let frustum = 0.2 / 3.0 * (1.0 + 0.64 + 0.8);
        assert!((v - (1.0 - frustum)).abs() < 1e-9, "{v}");

        // Individual: un anillo por cara.
        let mut m = cube([1.0, 1.0, 1.0], [3, 1, 3]).unwrap();
        let sel = mask(&m, "top");
        inset(&mut m, &sel, 0.05, 0.0, true, None, None).unwrap();
        assert_eq!(m.faces.len(), before + 36);
        assert_closed(&m);
    }

    #[test]
    fn ambient_occlusion_darkens_inner_corners_only() {
        // Una L: el rincón interior se oscurece; las esquinas de fuera, no.
        let mut m = cube([2.0, 0.2, 1.0], [2, 1, 2]).unwrap();
        let sel: Vec<bool> =
            (0..m.faces.len()).map(|f| m.face_normal(f).y > 0.9 && m.face_center(f).x > 0.0).collect();
        extrude(&mut m, &sel, 1.0, None, false, None, None).unwrap();
        let all = vec![true; m.faces.len()];
        ambient_occlusion(&mut m, &all, Some(1.0), 128, 1.0, &Mesh::new()).unwrap();
        let value_at = |p: DVec3| -> f32 {
            let v = m.positions.iter().position(|q| q.distance(p) < 1e-9).unwrap() as u32;
            let f = m.faces.iter().find(|f| f.verts.contains(&v)).unwrap();
            let i = f.verts.iter().position(|&x| x == v).unwrap();
            f.colors().unwrap()[i][0]
        };
        let inner = value_at(DVec3::new(0.0, 0.1, 0.0));
        let outer = value_at(DVec3::new(-1.0, 0.1, 0.0));
        assert!(inner < 0.8 && outer > 0.99, "rincón {inner}, esquina {outer}");
    }

    #[test]
    fn inset_regions_touching_at_a_corner_stay_apart() {
        // Dos caras en diagonal de una rejilla 2×2: se tocan en el vértice central.
        let mut m = plane([2.0, 2.0], [2, 2]).unwrap();
        let sel: Vec<bool> = (0..4)
            .map(|f| {
                let c = m.face_center(f);
                (c.x > 0.0) == (c.z > 0.0)
            })
            .collect();
        inset(&mut m, &sel, 0.1, 0.0, false, None, None).unwrap();
        let r = analyze(&m);
        assert_eq!((r.inconsistent_edges, r.nonmanifold_edges, r.degenerate_faces), (0, 0, 0), "{r:?}");
        assert_eq!(m.faces.len(), 4 + 8);
        assert!((r.area - 4.0).abs() < 1e-9);
    }

    #[test]
    fn mirror_cuts_what_crosses_the_plane() {
        // Una esfera centrada: sin cortar, quedaría duplicada.
        let mut m = sphere(1.0, 16, 8).unwrap();
        let reference = assert_closed(&m.clone());
        let all = vec![true; m.faces.len()];
        mirror(&mut m, &all, 0, 0.0, true).unwrap();
        let v = assert_closed(&m);
        assert!((v - reference).abs() < 1e-9, "{v} vs {reference}");

        // Un cubo que cruza el plano por poco: se conserva el lado mayor.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let all = vec![true; m.faces.len()];
        translate(&mut m, &all, [0.3, 0.0, 0.0], None, None).unwrap();
        mirror(&mut m, &all, 0, 0.0, true).unwrap();
        let v = assert_closed(&m);
        assert!((v - 1.6).abs() < 1e-9, "{v}");
        let (lo, hi) = m.bbox().unwrap();
        assert!((lo.x + 0.8).abs() < 1e-9 && (hi.x - 0.8).abs() < 1e-9);

        // Solo la selección se corta; el resto recibe los vértices del corte.
        let mut m = cube([1.0, 1.0, 1.0], [1, 1, 1]).unwrap();
        let sel = mask(&m, "top");
        translate(&mut m, &[true; 6], [0.3, 0.0, 0.0], None, None).unwrap();
        mirror(&mut m, &sel, 0, 0.0, true).unwrap();
        let r = analyze(&m);
        assert_eq!(r.inconsistent_edges, 0, "{r:?}");

        // Sin bisect se copia tal cual (y se solapa).
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let all = vec![true; m.faces.len()];
        mirror(&mut m, &all, 0, 0.0, false).unwrap();
        assert_eq!(m.faces.len(), 12);
    }

    #[test]
    fn falloff_fades_the_edit_around_the_selection() {
        // Una tira de 10 cuadrados a lo largo de X: se sube el primero con
        // 0.35 m de caída. Los vértices se mueven menos cuanto más lejos.
        let mut m = crate::primitives::plane([1.0, 0.1], [10, 1]).unwrap();
        let mask: Vec<bool> = (0..m.faces.len()).map(|f| m.face_center(f).x < -0.4).collect();
        let before = m.positions.clone();
        translate(&mut m, &mask, [0.0, 1.0, 0.0], Some(0.35), None).unwrap();
        let lift = |x: f64| -> f64 {
            let v = before.iter().position(|p| (p.x - x).abs() < 1e-9 && p.z < 0.0).unwrap();
            m.positions[v].y - before[v].y
        };
        assert!((lift(-0.5) - 1.0).abs() < 1e-12 && (lift(-0.4) - 1.0).abs() < 1e-12);
        let fade = [lift(-0.3), lift(-0.2), lift(-0.1)];
        assert!(fade[0] > fade[1] && fade[1] > fade[2] && fade[2] > 0.0, "{fade:?}");
        assert_eq!(lift(0.0), 0.0);
        // Girar con caída reparte el giro; escalar en negativo, no.
        let mut r = crate::primitives::plane([1.0, 0.1], [10, 1]).unwrap();
        rotate(&mut r, &mask, [0.0, 0.0, 270.0], Some([-0.45, 0.0, 0.0]), Some(0.2), None).unwrap();
        let err = scale(&mut r, &mask, [-1.0, 1.0, 1.0], None, Some(0.2), None).unwrap_err();
        assert!(err.contains("negativa"), "{err}");
    }
}
