//! Bisel de aristas: cada arista elegida se sustituye por una tira de caras
//! (una con segments 1, un chaflán; más, un canto redondeado) y cada vértice
//! donde llegan aristas biseladas, por un parche que cierra las tiras.
//!
//! En cada cara, la esquina de un vértice afectado se recorta:
//! - si sus dos aristas en ese vértice se biselan, entra `amount` desde ambas
//!   (como un inset de esa esquina);
//! - si solo una, se desliza por la otra hasta quedar a `amount` de la biselada
//!   (ese punto se comparte con la cara vecina, así no quedan grietas);
//! - si ninguna, se corta la esquina entre los dos puntos deslizados.
//!
//! Cada arista entra lo suyo (`width_mode` pasa `amount` a lo que entra en
//! cada cara según el ángulo entre ellas), así que la esquina de dos aristas
//! biseladas es la intersección exacta de sus rectas desplazadas. Los perfiles
//! son cónicas racionales: arcos de circunferencia cuando las dos patas son
//! iguales (siempre, salvo donde un punto deslizado reparte la diferencia
//! entre dos caras). Donde solo llegan dos aristas biseladas con los mismos
//! extremos, las dos tiras comparten el perfil (en el plano que pasa por el
//! vértice: el inglete de un canto redondeado) y no hay parche.

use std::collections::{HashMap, HashSet};

use glam::DVec3;
use modeleasy_core::WidthMode;

use crate::mesh::{edge_key, newell, Corner, Face, Mesh};

/// Aristas a biselar: el borde de `mask` (si hay) y las que doblan más de `angle` grados.
pub fn bevel_edges(mesh: &Mesh, mask: Option<&[bool]>, angle: Option<f64>) -> HashSet<(u32, u32)> {
    let cos_limit = angle.map(|a| a.to_radians().cos());
    mesh.edge_faces()
        .into_iter()
        .filter(|(_, faces)| {
            let [f, g] = faces[..] else { return false };
            mask.is_some_and(|m| m[f] != m[g])
                || cos_limit.is_some_and(|c| mesh.face_normal(f).dot(mesh.face_normal(g)) < c - 1e-9)
        })
        .map(|(k, _)| k)
        .collect()
}

/// Punto de la cónica racional de control `p0, p1, p2` y peso `w` en `t`.
fn conic(p0: DVec3, p1: DVec3, p2: DVec3, w: f64, t: f64) -> DVec3 {
    let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * w * t * (1.0 - t), t * t);
    (p0 * a + p1 * b + p2 * c) / (a + b + c)
}

/// Peso de la cónica que es un arco de circunferencia cuando las patas `a` y
/// `b` (de p1 a p0 y a p2) miden lo mismo: el seno de la mitad de su ángulo.
fn circle_weight(a: DVec3, b: DVec3) -> f64 {
    let (la, lb) = (a.length(), b.length());
    if la < 1e-12 || lb < 1e-12 {
        return 1.0;
    }
    let cos = (a.dot(b) / (la * lb)).clamp(-1.0, 1.0);
    ((1.0 - cos) * 0.5).sqrt().max(0.05)
}

/// `segments + 1` puntos de la cónica a la misma distancia unos de otros
/// (en un arco, al mismo ángulo). Con `axis`, la distancia se mide sin esa
/// componente: el perfil de una tira, proyectado en su sección, es el arco.
fn profile(p0: DVec3, p1: DVec3, p2: DVec3, w: f64, segments: u32, axis: Option<DVec3>) -> Vec<DVec3> {
    const N: usize = 64;
    let flat = |p: DVec3| axis.map_or(p, |a| p - a * p.dot(a));
    let mut cum = vec![0.0; N + 1];
    let mut prev = flat(p0);
    for i in 1..=N {
        let q = flat(conic(p0, p1, p2, w, i as f64 / N as f64));
        cum[i] = cum[i - 1] + q.distance(prev);
        prev = q;
    }
    let total = cum[N];
    (0..=segments)
        .map(|k| {
            if k == 0 {
                return p0;
            }
            if k == segments {
                return p2;
            }
            let frac = k as f64 / segments as f64;
            if total < 1e-12 {
                return conic(p0, p1, p2, w, frac);
            }
            let target = total * frac;
            let i = cum.partition_point(|&c| c < target).clamp(1, N);
            let span = cum[i] - cum[i - 1];
            let local = if span > 0.0 { (target - cum[i - 1]) / span } else { 0.0 };
            conic(p0, p1, p2, w, (i as f64 - 1.0 + local) / N as f64)
        })
        .collect()
}

/// Lo más cercano entre las rectas `p + u·s` y `q + v·t`: el punto medio y
/// (s, t); None si son paralelas.
fn meet(p: DVec3, u: DVec3, q: DVec3, v: DVec3) -> Option<(DVec3, f64, f64)> {
    let w = p - q;
    let (a, b, c) = (u.dot(u), u.dot(v), v.dot(v));
    let (d, e) = (u.dot(w), v.dot(w));
    let den = a * c - b * b;
    if den.abs() < 1e-9 * a.max(c).max(1e-30) {
        return None;
    }
    let s = (b * e - c * d) / den;
    let t = (a * e - b * d) / den;
    Some((((p + u * s) + (q + v * t)) * 0.5, s, t))
}

/// Punto donde se cruzarían las dos caras si el canto siguiera vivo: lo más
/// cercano entre las rectas que salen de cada punto, dentro de su cara y
/// perpendiculares a la arista. Si son paralelas, `fallback`.
fn corner_control(from: DVec3, n_from: DVec3, to: DVec3, n_to: DVec3, edge: DVec3, fallback: DVec3) -> DVec3 {
    let u = n_from.cross(edge).normalize_or_zero();
    let v = n_to.cross(edge).normalize_or_zero();
    meet(from, u, to, v).map_or(fallback, |(m, _, _)| m)
}

/// Lo que entra en cada cara una arista entre las direcciones `u` y `v`
/// (dentro de cada cara, perpendiculares a la arista) para que `amount` mida
/// lo que pide `mode`.
fn edge_offset(mode: WidthMode, amount: f64, u: DVec3, v: DVec3) -> f64 {
    // Medio ángulo entre las dos caras (90° si son coplanarias).
    let half = u.dot(v).clamp(-1.0, 1.0).acos() * 0.5;
    match mode {
        WidthMode::Offset => amount,
        // Entre las dos aristas nuevas: 2·d·sen(medio).
        WidthMode::Width => amount / (2.0 * half.sin()).max(1e-3),
        // De la arista al chaflán: d·cos(medio).
        WidthMode::Depth => amount / half.cos().max(0.02),
    }
}

/// Por qué falla un bisel: si amount no cabe, con uno menor saldría.
enum Fail {
    TooBig(String),
    Other(String),
}

impl From<String> for Fail {
    fn from(e: String) -> Fail {
        Fail::Other(e)
    }
}

impl From<&str> for Fail {
    fn from(e: &str) -> Fail {
        Fail::Other(e.to_string())
    }
}

/// Bisela las aristas. Si `amount` no cabe (aristas cortas o caras
/// estrechas), usa el mayor que cabe, un poco menos para que no queden caras
/// aplastadas (como «clamp overlap» en Blender).
pub fn bevel(
    mesh: &mut Mesh,
    edges: &HashSet<(u32, u32)>,
    amount: f64,
    mode: WidthMode,
    segments: u32,
    tag: Option<&str>,
) -> Result<(), String> {
    let mut trial = mesh.clone();
    match bevel_once(&mut trial, edges, amount, mode, segments, tag) {
        Ok(()) => {
            *mesh = trial;
            Ok(())
        }
        Err(Fail::Other(e)) => Err(e),
        Err(Fail::TooBig(e)) => {
            let (mut lo, mut hi) = (0.0, amount);
            for _ in 0..30 {
                let mid = (lo + hi) * 0.5;
                if bevel_once(&mut mesh.clone(), edges, mid, mode, segments, tag).is_ok() {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            if lo <= amount * 1e-4 {
                return Err(e);
            }
            bevel_once(mesh, edges, lo * 0.98, mode, segments, tag).map_err(|f| match f {
                Fail::TooBig(e) | Fail::Other(e) => e,
            })
        }
    }
}

fn bevel_once(
    mesh: &mut Mesh,
    edges: &HashSet<(u32, u32)>,
    amount: f64,
    mode: WidthMode,
    segments: u32,
    tag: Option<&str>,
) -> Result<(), Fail> {
    if !(amount > 0.0 && amount.is_finite()) {
        return Err("amount debe ser mayor que 0".into());
    }
    if !(1..=16).contains(&segments) {
        return Err("segments debe estar entre 1 y 16".into());
    }
    if edges.is_empty() {
        return Err(
            "no hay aristas que biselar (usa angle o una select cuyo borde sean aristas interiores)".into()
        );
    }
    let tag = tag.map(|t| mesh.tag_id(t));
    let beveled = |a: u32, b: u32| edges.contains(&edge_key(a, b));
    let mut touched: HashSet<u32> = HashSet::new();
    for &(a, b) in edges {
        touched.insert(a);
        touched.insert(b);
    }
    let original = mesh.faces.clone();
    let normals: Vec<DVec3> = (0..original.len()).map(|f| mesh.face_normal(f)).collect();
    let pos = mesh.positions.clone();
    let fields = crate::attrs::face_fields(mesh);

    // Caras que contienen cada arista dirigida, para recorrer los vértices.
    let mut face_of: HashMap<(u32, u32), usize> = HashMap::new();
    for (f, face) in original.iter().enumerate() {
        for (a, b) in face.edges() {
            face_of.insert((a, b), f);
        }
    }
    // Lo que entra cada arista en sus dos caras, y cuántas biseladas llegan a
    // cada vértice (con la media de lo que entran, para los puntos deslizados
    // que no pide ninguna).
    let mut offsets: HashMap<(u32, u32), f64> = HashMap::new();
    let mut at_vertex: HashMap<u32, (usize, f64)> = HashMap::new();
    for &(x, y) in edges {
        let (Some(&f), Some(&g)) = (face_of.get(&(x, y)), face_of.get(&(y, x))) else {
            return Err("solo se pueden biselar aristas entre dos caras".into());
        };
        let dir = pos[y as usize] - pos[x as usize];
        let u = normals[f].cross(dir).normalize_or_zero();
        let v = normals[g].cross(-dir).normalize_or_zero();
        let d = edge_offset(mode, amount, u, v);
        offsets.insert((x, y), d);
        for end in [x, y] {
            let e = at_vertex.entry(end).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += d;
        }
    }
    let offset = |a: u32, b: u32| offsets[&edge_key(a, b)];
    let beveled_at = |v: u32| at_vertex.get(&v).map_or(0, |e| e.0);

    // Puntos deslizados por una arista sin biselar: (v, w) → vértice, y las
    // distancias pedidas por cada cara (se usa la media).
    let mut slides: HashMap<(u32, u32), (u32, Vec<f64>)> = HashMap::new();
    let mut slide = |mesh: &mut Mesh, v: u32, w: u32, d: Option<f64>| -> u32 {
        let entry = slides.entry((v, w)).or_insert_with(|| (mesh.add_vertex(pos[v as usize]), Vec::new()));
        if let Some(d) = d {
            entry.1.push(d);
        }
        entry.0
    };

    // Puntos nuevos de cada esquina, en el orden de la cara.
    let mut corners: Vec<Vec<Vec<u32>>> = Vec::with_capacity(original.len());
    for (f, face) in original.iter().enumerate() {
        let n = face.verts.len();
        let mut list = Vec::with_capacity(n);
        for i in 0..n {
            let (p, v, q) = (face.verts[(i + n - 1) % n], face.verts[i], face.verts[(i + 1) % n]);
            if !touched.contains(&v) {
                list.push(vec![v]);
                continue;
            }
            let (pp, pv, pq) = (pos[p as usize], pos[v as usize], pos[q as usize]);
            let (din, dout) = ((pv - pp).normalize_or_zero(), (pq - pv).normalize_or_zero());
            let sin = din.cross(dout).length().max(0.05);
            list.push(match (beveled(p, v), beveled(v, q)) {
                (true, true) => {
                    // Intersección de las dos rectas desplazadas: x·in1 = d1,
                    // x·in2 = d2 con x = a·in1 + b·in2.
                    let nf = normals[f];
                    let in1 = nf.cross(din).normalize_or_zero();
                    let in2 = nf.cross(dout).normalize_or_zero();
                    let (d1, d2) = (offset(p, v), offset(v, q));
                    let c = in1.dot(in2);
                    let den = 1.0 - c * c;
                    let miter = if den < 1e-9 {
                        // Aristas seguidas en línea recta (o una que vuelve).
                        in1 * if c > 0.0 { (d1 + d2) * 0.5 } else { d1 }
                    } else {
                        in1 * ((d1 - c * d2) / den) + in2 * ((d2 - c * d1) / den)
                    };
                    vec![mesh.add_vertex(pv + miter)]
                }
                (true, false) => vec![slide(mesh, v, q, Some(offset(p, v) / sin))],
                (false, true) => vec![slide(mesh, v, p, Some(offset(v, q) / sin))],
                (false, false) => vec![slide(mesh, v, p, None), slide(mesh, v, q, None)],
            });
        }
        corners.push(list);
    }
    for (&(v, w), (id, ds)) in &slides {
        let d = if ds.is_empty() {
            at_vertex.get(&v).map_or(amount, |&(n, sum)| sum / n as f64)
        } else {
            ds.iter().sum::<f64>() / ds.len() as f64
        };
        let (pv, pw) = (pos[v as usize], pos[w as usize]);
        let len = pv.distance(pw);
        // Un punto deslizado por cada extremo: deben quedar separados.
        let limit = if touched.contains(&w) { 0.5 } else { 1.0 };
        if d >= len * limit - 1e-9 {
            return Err(Fail::TooBig(format!(
                "amount {amount} es demasiado grande para la arista de longitud {len:.4}"
            )));
        }
        mesh.positions[*id as usize] = pv + (pw - pv) / len * d;
    }

    let corner_at = |f: usize, v: u32| -> &Vec<u32> {
        let i = original[f].verts.iter().position(|&x| x == v).expect("vértice de la cara");
        &corners[f][i]
    };

    // Tiras: para cada arista (a, b) de la cara f (y b → a de la cara g), los
    // arcos en a y en b del lado de f al de g.
    let mut arcs: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    // Perfiles ya hechos por (vértice, de, a): dos tiras con los mismos
    // extremos en un vértice comparten el suyo.
    let mut made: HashMap<(u32, u32, u32), Vec<u32>> = HashMap::new();
    // Normal de la superficie redondeada en los puntos de los perfiles (para
    // que el parche de la esquina salga tangente a las tiras).
    let mut surface: HashMap<u32, DVec3> = HashMap::new();
    let mut new_faces: Vec<Face> = Vec::new();
    let mut sorted: Vec<(u32, u32)> = edges.iter().copied().collect();
    sorted.sort_unstable();
    for (x, y) in sorted {
        let (a, b, f, g) = match (face_of.get(&(x, y)), face_of.get(&(y, x))) {
            (Some(&f), Some(&g)) => (x, y, f, g),
            _ => return Err("solo se pueden biselar aristas entre dos caras".into()),
        };
        let edge_dir = pos[b as usize] - pos[a as usize];
        let axis = edge_dir.normalize_or_zero();
        let mut ends: Vec<Vec<u32>> = Vec::with_capacity(2);
        for (end, from, to) in [
            (a, *corner_at(f, a).last().expect("esquina"), *corner_at(g, a).first().expect("esquina")),
            (b, *corner_at(f, b).first().expect("esquina"), *corner_at(g, b).last().expect("esquina")),
        ] {
            if let Some(shared) = made.get(&(end, from, to)) {
                ends.push(shared.clone());
                continue;
            }
            if let Some(shared) = made.get(&(end, to, from)) {
                ends.push(shared.iter().rev().copied().collect());
                continue;
            }
            let (pf, pg) = (mesh.positions[from as usize], mesh.positions[to as usize]);
            // Con una o dos aristas biseladas, el perfil está en el plano que
            // pasa por el vértice (el de la cara sin biselar o el inglete);
            // con más, donde se cruzan las caras desplazadas (el parche cierra).
            let control = if beveled_at(end) <= 2 {
                pos[end as usize]
            } else {
                corner_control(pf, normals[f], pg, normals[g], edge_dir, pos[end as usize])
            };
            // El peso sale de la sección perpendicular a la arista, donde el
            // perfil es el arco.
            let flat = |d: DVec3| d - axis * d.dot(axis);
            let w = circle_weight(flat(pf - control), flat(pg - control));
            let points = profile(pf, control, pg, w, segments, Some(axis));
            let outward = normals[f] + normals[g];
            let mut ids = vec![from];
            for k in 1..segments as usize {
                let id = mesh.add_vertex(points[k]);
                let mut n = (points[k + 1] - points[k - 1]).cross(axis).normalize_or_zero();
                if n.dot(outward) < 0.0 {
                    n = -n;
                }
                surface.insert(id, n);
                ids.push(id);
            }
            ids.push(to);
            made.insert((end, from, to), ids.clone());
            ends.push(ids);
        }
        let (arc_a, arc_b) = (&ends[0], &ends[1]);
        // Para los parches, cada arco va de la cara que sale del vértice por la
        // arista (v → otro) a la vecina: en a es f → g; en b, g → f.
        arcs.insert((a, b), arc_a.clone());
        arcs.insert((b, a), arc_b.iter().rev().copied().collect());
        for k in 0..segments as usize {
            let mut quad = Face::new(vec![arc_b[k], arc_a[k], arc_a[k + 1], arc_b[k + 1]]);
            quad.material = original[f].material;
            quad.shading = original[f].shading;
            quad.tags = common_tags(&original[f], &original[g]);
            if let Some(t) = tag {
                quad.add_tag(t);
            }
            new_faces.push(quad);
        }
    }

    // Parches de los vértices: se recorren sus caras en orden.
    let mut vertices: Vec<u32> = touched.iter().copied().collect();
    vertices.sort_unstable();
    for v in vertices {
        let start = original.iter().position(|f| f.verts.contains(&v)).expect("el vértice tiene caras");
        let mut ring: Vec<u32> = Vec::new();
        // Normal de la superficie en cada punto del anillo.
        let mut along: HashMap<u32, DVec3> = HashMap::new();
        let mut normal = DVec3::ZERO;
        let mut f = start;
        let mut steps = 0;
        // En el borde de una malla abierta, las esquinas y los arcos ya forman
        // una cadena de un lado al otro del borde (el borde nuevo): no hay
        // parche que cerrar.
        let mut open = false;
        loop {
            let face = &original[f];
            let i = face.verts.iter().position(|&x| x == v).expect("vértice de la cara");
            let q = face.verts[(i + 1) % face.verts.len()];
            normal += normals[f];
            for &c in corner_at(f, v) {
                *along.entry(c).or_default() += normals[f];
                ring.push(c);
            }
            if beveled(v, q) {
                // Arco de f (la cara con v → q) a la vecina, sin sus extremos.
                let a = &arcs[&(v, q)];
                for &c in &a[1..a.len() - 1] {
                    along.insert(c, surface.get(&c).copied().unwrap_or(normals[f]));
                    ring.push(c);
                }
            }
            let Some(&next) = face_of.get(&(q, v)) else {
                open = true;
                break;
            };
            f = next;
            steps += 1;
            if f == start || steps > original.len() {
                break;
            }
        }
        if open {
            continue;
        }
        ring.dedup();
        while ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        // Dos tiras que comparten el perfil por los dos lados: ida y vuelta
        // por los mismos puntos, sin hueco que tapar.
        let unique: HashSet<u32> = ring.iter().copied().collect();
        if ring.len() < 3 || ring.len() + 2 == 2 * unique.len() {
            continue;
        }
        let pts: Vec<DVec3> = ring.iter().map(|&i| mesh.positions[i as usize]).collect();
        if newell(&pts).dot(normal) < 0.0 {
            ring.reverse();
        }
        let source = &original[start];
        let mut patch = |verts: Vec<u32>| {
            let mut face = Face::new(verts);
            face.material = source.material;
            face.shading = source.shading;
            if let Some(t) = tag {
                face.add_tag(t);
            }
            new_faces.push(face);
        };
        if segments == 1 {
            patch(ring);
        } else {
            // Redondeado: anillos concéntricos hacia un centro, por radios que
            // salen de cada punto del anillo tangentes a su superficie (la de
            // la tira o la cara) y llegan al centro en horizontal.
            let pts: Vec<DVec3> = ring.iter().map(|&i| mesh.positions[i as usize]).collect();
            let radii = corner_spokes(&pts, &ring.iter().map(|i| along[i]).collect::<Vec<_>>(), normal, segments);
            let m = ring.len();
            let mut prev = ring.clone();
            for j in 1..segments as usize {
                let next: Vec<u32> = radii.iter().map(|r| mesh.add_vertex(r[j])).collect();
                for k in 0..m {
                    patch(vec![prev[k], prev[(k + 1) % m], next[(k + 1) % m], next[k]]);
                }
                prev = next;
            }
            let center = mesh.add_vertex(radii[0][segments as usize]);
            for k in 0..m {
                patch(vec![prev[k], prev[(k + 1) % m], center]);
            }
        }
    }

    // Las caras originales con sus esquinas recortadas.
    for (f, face) in mesh.faces.iter_mut().enumerate() {
        let verts: Vec<u32> = corners[f].iter().flatten().copied().collect();
        // Las esquinas recortadas siguen en el plano de la cara: su campo de
        // atributos da la UV y el color de los vértices nuevos.
        let attrs: Vec<Corner> = match fields.get(f).and_then(Option::as_ref) {
            Some(field) => verts.iter().map(|&v| field.eval(mesh.positions[v as usize])).collect(),
            None => vec![Corner::NONE; verts.len()],
        };
        face.set_corners(verts, &attrs);
        face.dedup_corners();
    }
    for (f, face) in original.iter().enumerate() {
        let pts = mesh.face_points(f);
        // Cada lado debe seguir apuntando como el original: si no, la cara se
        // ha dado la vuelta (amount mayor que la mitad de su ancho).
        let n = face.verts.len();
        let flipped = (0..n).any(|i| {
            let j = (i + 1) % n;
            let (a, b) = (*corners[f][i].last().expect("esquina"), corners[f][j][0]);
            let new = mesh.positions[b as usize] - mesh.positions[a as usize];
            let old = pos[face.verts[j] as usize] - pos[face.verts[i] as usize];
            a != b && new.dot(old) <= 0.0
        });
        if flipped || pts.len() < 3 || newell(&pts).dot(normals[f]) <= 0.0 {
            return Err(Fail::TooBig(format!("amount {amount} es demasiado grande para la cara {f}")));
        }
    }
    mesh.faces.extend(new_faces);
    mesh.remove_unused_vertices();
    Ok(())
}

/// Radios del parche de una esquina redondeada: para cada punto del anillo
/// (`pts`, con la normal de su superficie en `normals`), `segments + 1` puntos
/// hasta el centro común. Cada radio es un arco (cónica) que sale tangente a
/// la superficie del punto hacia el eje del anillo y llega a él en horizontal;
/// el centro queda a la altura media a la que llegarían. En la esquina de una
/// caja (tres arcos de 90°), los radios son meridianos de la esfera.
fn corner_spokes(pts: &[DVec3], normals: &[DVec3], outward: DVec3, segments: u32) -> Vec<Vec<DVec3>> {
    let avg = pts.iter().sum::<DVec3>() / pts.len() as f64;
    let mut up = newell(pts).normalize_or_zero();
    if up == DVec3::ZERO {
        up = outward.normalize_or_zero();
    }
    if up.dot(outward) < 0.0 {
        up = -up;
    }
    let max_tilt = 75f64.to_radians();
    // Dirección inicial, horizontal hacia el eje y distancia a él de cada punto.
    let starts: Vec<(DVec3, DVec3, f64)> = pts
        .iter()
        .zip(normals)
        .map(|(&p, &n)| {
            let r = avg - p;
            let flat = r - up * r.dot(up);
            let d = flat.length();
            let toward = if d > 1e-12 { flat / d } else { DVec3::ZERO };
            let n = n.normalize_or_zero();
            let mut t = (r - n * r.dot(n)).normalize_or_zero();
            if t.dot(toward) <= 1e-6 {
                t = toward;
            }
            // Sin pasar de max_tilt sobre la horizontal.
            let tilt = t.dot(up).clamp(-1.0, 1.0).asin();
            if tilt.abs() > max_tilt {
                t = (toward * max_tilt.cos() + up * max_tilt.sin().copysign(tilt)).normalize_or_zero();
            }
            (t, toward, d)
        })
        .collect();
    // Un arco que sale con inclinación α y llega en horizontal tras recorrer
    // d sube d·tan(α/2).
    let height = pts
        .iter()
        .zip(&starts)
        .map(|(&p, &(t, _, d))| (p - avg).dot(up) + d * (t.dot(up).clamp(-1.0, 1.0).asin() * 0.5).tan())
        .sum::<f64>()
        / pts.len() as f64;
    let center = avg + up * height;
    pts.iter()
        .zip(&starts)
        .map(|(&p, &(t, toward, _))| {
            let straight = (p + center) * 0.5;
            let (control, w) = match meet(p, t, center, -toward) {
                Some((c, s, u)) if s > 0.0 && u > 0.0 => (c, circle_weight(p - c, center - c)),
                _ => (straight, 1.0),
            };
            profile(p, control, center, w, segments, None)
        })
        .collect()
}

/// Etiquetas que comparten dos caras (la tira entre ellas las hereda).
fn common_tags(a: &Face, b: &Face) -> Vec<u16> {
    a.tags.iter().copied().filter(|t| b.has_tag(*t)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::primitives::{cube, cylinder};
    use crate::select::select_mask;
    use modeleasy_core::Selection;

    fn check(m: &Mesh) -> f64 {
        let r = analyze(m);
        assert_eq!(
            (
                r.boundary_edges,
                r.nonmanifold_edges,
                r.inconsistent_edges,
                r.degenerate_faces,
                r.self_intersections
            ),
            (0, 0, 0, 0, 0),
            "{r:?}"
        );
        r.volume.unwrap()
    }

    #[test]
    fn chamfer_every_edge_of_a_cube() {
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let e = bevel_edges(&m, None, Some(30.0));
        assert_eq!(e.len(), 12);
        bevel(&mut m, &e, 0.1, WidthMode::Offset, 1, Some("bisel")).unwrap();
        // 6 caras, 12 tiras y 8 triángulos en las esquinas.
        assert_eq!(m.faces.len(), 26);
        let v = check(&m);
        // Se quitan 12 prismas triangulares (0.005·0.8) y 8 esquinas (tetraedros
        // de 0.1³/6 menos lo ya contado en los prismas).
        let expected = 1.0 - 12.0 * 0.005 * 0.8 - 8.0 * (0.001 - 0.001 / 6.0);
        assert!((v - expected).abs() < 1e-9, "{v} vs {expected}");
        let tags = crate::select::tag_summary(&m);
        assert!(tags.contains("bisel(20)"), "{tags}");
    }

    #[test]
    fn rounded_bevel_and_partial_selection() {
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let e = bevel_edges(&m, None, Some(30.0));
        bevel(&mut m, &e, 0.1, WidthMode::Offset, 4, None).unwrap();
        let v = check(&m);
        // Redondeado: entre el chaflán y el cubo.
        assert!(v > 0.9658 && v < 1.0, "{v}");
        // Las esquinas son parches de la esfera de radio ~amount con centro en
        // (0.4, 0.4, 0.4) (en cada octante): sus vértices quedan cerca de ella.
        let corner = DVec3::splat(0.4);
        let near: Vec<f64> = m
            .positions
            .iter()
            .filter(|p| p.min_element() > 0.4 + 1e-9)
            .map(|p| p.distance(corner))
            .collect();
        assert!(!near.is_empty());
        // Arcos de circunferencia y radios por meridianos: sobre la esfera.
        assert!(near.iter().all(|d| (d - 0.1).abs() < 1e-6), "{near:?}");

        // Solo el borde de la cara de arriba.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let top = select_mask(&m, &Selection::tag("top"));
        let e = bevel_edges(&m, Some(&top), None);
        assert_eq!(e.len(), 4);
        bevel(&mut m, &e, 0.1, WidthMode::Offset, 1, None).unwrap();
        let v = check(&m);
        assert!((v - (1.0 - 4.0 * 0.005 * 1.0)).abs() < 0.01, "{v}");

        // Una sola arista.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let top = select_mask(&m, &Selection::tag("top"));
        let front = select_mask(&m, &Selection::tag("front"));
        let mask: Vec<bool> = top.iter().zip(&front).map(|(a, b)| *a || *b).collect();
        let only: HashSet<(u32, u32)> = bevel_edges(&m, Some(&top), None)
            .intersection(&bevel_edges(&m, Some(&front), None))
            .copied()
            .collect();
        assert_eq!(only.len(), 1);
        bevel(&mut m, &only, 0.1, WidthMode::Offset, 2, None).unwrap();
        let v = check(&m);
        assert!(v < 1.0 && v > 0.99, "{v}");
        let _ = mask;
    }

    #[test]
    fn open_mesh_border_vertices() {
        // Caja sin tapa: las aristas verticales llegan al borde abierto.
        for segments in [1, 3] {
            let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
            let top = select_mask(&m, &Selection::tag("top"));
            crate::ops::delete(&mut m, &top);
            let e = bevel_edges(&m, None, Some(30.0));
            assert_eq!(e.len(), 8, "4 verticales y 4 del fondo");
            bevel(&mut m, &e, 0.1, WidthMode::Offset, segments, None).unwrap();
            let r = analyze(&m);
            assert_eq!(
                (r.nonmanifold_edges, r.inconsistent_edges, r.degenerate_faces, r.self_intersections),
                (0, 0, 0, 0),
                "{r:?}"
            );
            // El borde sigue siendo un solo lazo: 4 lados y, en cada esquina, el arco.
            assert_eq!(r.boundary_edges, 4 + 4 * segments as usize, "{r:?}");
        }
    }

    #[test]
    fn cylinder_rim_and_errors() {
        let mut m = cylinder(0.5, None, 1.0, 24, true).unwrap();
        let e = bevel_edges(&m, None, Some(45.0));
        assert_eq!(e.len(), 48, "los dos bordes de las tapas");
        bevel(&mut m, &e, 0.05, WidthMode::Offset, 3, None).unwrap();
        check(&m);
        // Más de lo que cabe: se reduce y la malla sigue cerrada.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let e = bevel_edges(&m, None, Some(30.0));
        bevel(&mut m, &e, 0.6, WidthMode::Offset, 1, None).unwrap();
        let v = check(&m);
        assert!(v > 0.0 && v < 0.5, "{v}");
    }

    #[test]
    fn rounded_box_volume_converges() {
        // Caja de 1 m con cantos de radio 0.1: (a−2r)³ + 6(a−2r)²r + 3(a−2r)πr² + 4/3πr³.
        let (a, r) = (1.0f64, 0.1f64);
        let core = a - 2.0 * r;
        let exact = core.powi(3)
            + 6.0 * core * core * r
            + 3.0 * core * std::f64::consts::PI * r * r
            + 4.0 / 3.0 * std::f64::consts::PI * r.powi(3);
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let e = bevel_edges(&m, None, Some(30.0));
        bevel(&mut m, &e, r, WidthMode::Offset, 16, None).unwrap();
        let v = check(&m);
        // Inscrito: algo por debajo, a menos de 1/1000.
        assert!(v < exact && exact - v < 1e-3, "{v} vs {exact}");
    }

    /// Distancia de un punto a la recta que pasa por `a` y `b`.
    fn to_line(p: DVec3, a: DVec3, b: DVec3) -> f64 {
        let d = (b - a).normalize();
        let r = p - a;
        (r - d * r.dot(d)).length()
    }

    #[test]
    fn width_modes_on_a_hexagonal_prism() {
        // Aristas verticales de un prisma hexagonal: las caras forman 120°.
        for (mode, check_width) in [(WidthMode::Offset, 0), (WidthMode::Width, 1), (WidthMode::Depth, 2)] {
            let mut m = cylinder(0.5, None, 1.0, 6, true).unwrap();
            let before = m.clone();
            let e = bevel_edges(&m, None, Some(45.0));
            let e: HashSet<(u32, u32)> = e
                .into_iter()
                .filter(|&(a, b)| (before.positions[a as usize].y - before.positions[b as usize].y).abs() > 0.5)
                .collect();
            assert_eq!(e.len(), 6);
            let tag = format!("bisel{check_width}");
            bevel(&mut m, &e, 0.05, mode, 1, Some(&tag)).unwrap();
            check(&m);
            let mask = select_mask(&m, &Selection::tag(&tag));
            let f = mask.iter().position(|&x| x).unwrap();
            let pts = m.face_points(f);
            assert_eq!(pts.len(), 4);
            // Las dos aristas largas del chaflán y la arista original más cercana.
            let (&(a, b), _) = e
                .iter()
                .map(|k| {
                    let (pa, pb) = (before.positions[k.0 as usize], before.positions[k.1 as usize]);
                    (k, to_line(pts[0], pa, pb) + to_line(pts[2], pa, pb))
                })
                .min_by(|x, y| x.1.total_cmp(&y.1))
                .unwrap();
            let (pa, pb) = (before.positions[a as usize], before.positions[b as usize]);
            let long: Vec<(DVec3, DVec3)> = (0..4)
                .map(|i| (pts[i], pts[(i + 1) % 4]))
                .filter(|(p, q)| (p.y - q.y).abs() > 0.5)
                .collect();
            assert_eq!(long.len(), 2);
            let got = match mode {
                // Lo que entra en cada cara: de la arista a cada arista nueva.
                WidthMode::Offset => to_line(long[0].0, pa, pb),
                WidthMode::Width => to_line(long[0].0, long[1].0, long[1].1),
                WidthMode::Depth => {
                    let n = m.face_normal(f);
                    (pa - long[0].0).dot(n).abs()
                }
            };
            assert!((got - 0.05).abs() < 1e-9, "{mode:?}: {got}");
        }
    }

    #[test]
    fn two_beveled_edges_share_their_profile() {
        // Borde de la tapa de un cubo, redondeado: en cada esquina llegan dos
        // aristas biseladas y la vertical no; las tiras se juntan a inglete
        // por un perfil en el plano diagonal, sin parche.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let top = select_mask(&m, &Selection::tag("top"));
        let e = bevel_edges(&m, Some(&top), None);
        bevel(&mut m, &e, 0.1, WidthMode::Offset, 3, Some("bisel")).unwrap();
        check(&m);
        // 6 caras y 4 tiras de 3 tramos.
        assert_eq!(m.faces.len(), 6 + 4 * 3);
        // Puntos del canto en la esquina (+x, +z): en el plano x = z.
        let corner: Vec<&DVec3> = m.positions.iter().filter(|p| p.x > 0.4 - 1e-9 && p.z > 0.4 - 1e-9 && p.y > 0.0).collect();
        assert_eq!(corner.len(), 4, "{corner:?}");
        assert!(corner.iter().all(|p| (p.x - p.z).abs() < 1e-9), "{corner:?}");
        // Proyectados a lo largo de x, en el arco de radio 0.1 con centro (0.4, 0.4).
        assert!(corner.iter().all(|p| ((p.y - 0.4).hypot(p.z - 0.4) - 0.1).abs() < 1e-9), "{corner:?}");
    }

    #[test]
    fn irregular_rounded_corners_stay_closed() {
        // Esquinas de un prisma hexagonal (aristas de 90° y de 120°) y de una
        // pirámide (cuatro aristas en la punta).
        for segments in [2, 3, 5] {
            let mut m = cylinder(0.5, None, 1.0, 6, true).unwrap();
            let e = bevel_edges(&m, None, Some(30.0));
            bevel(&mut m, &e, 0.08, WidthMode::Width, segments, None).unwrap();
            let v = check(&m);
            let prism = 1.5 * 3f64.sqrt() * 0.25;
            assert!(v < prism && v > prism * 0.9, "{v}");

            let mut m = cylinder(0.5, Some(0.0), 1.0, 4, true).unwrap();
            let e = bevel_edges(&m, None, Some(30.0));
            bevel(&mut m, &e, 0.05, WidthMode::Offset, segments, None).unwrap();
            check(&m);
        }
    }
}
