//! Curvas y superficies que las siguen: barrido de un perfil a lo largo de un
//! camino (`sweep`) y piel entre secciones (`loft`).
//!
//! Las curvas suaves son splines Catmull-Rom centrípetas: pasan por los puntos
//! dados sin bucles ni picos. El perfil viaja con marcos de rotación mínima
//! (doble reflexión), así que no gira solo al doblar el camino.

use glam::{DQuat, DVec2, DVec3};

use crate::mesh::Mesh;
use crate::triangulate::signed_area_2d;

fn finite(name: &str, values: impl IntoIterator<Item = f64>) -> Result<(), String> {
    if values.into_iter().all(f64::is_finite) {
        Ok(())
    } else {
        Err(format!("{name} tiene valores no finitos"))
    }
}

fn check_count(name: &str, value: u32, range: std::ops::RangeInclusive<u32>) -> Result<(), String> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} debe estar entre {} y {} (es {value})", range.start(), range.end()))
    }
}

/// Spline Catmull-Rom centrípeta que pasa por `points`, con `segments` tramos
/// entre cada par. Cerrada, vuelve al primero (sin repetirlo al final).
pub fn catmull_rom(points: &[DVec3], segments: u32, closed: bool) -> Vec<DVec3> {
    let n = points.len();
    if n < 2 || segments <= 1 {
        return points.to_vec();
    }
    let at = |i: isize| -> DVec3 {
        if closed {
            points[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            points[0] * 2.0 - points[1]
        } else if i as usize >= n {
            points[n - 1] * 2.0 - points[n - 2]
        } else {
            points[i as usize]
        }
    };
    let spans = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(spans * segments as usize + 1);
    for s in 0..spans as isize {
        let p = [at(s - 1), at(s), at(s + 1), at(s + 2)];
        let mut t = [0.0f64; 4];
        for k in 1..4 {
            t[k] = t[k - 1] + p[k].distance(p[k - 1]).sqrt().max(1e-9);
        }
        for j in 0..segments {
            let u = t[1] + (t[2] - t[1]) * j as f64 / segments as f64;
            let lerp = |a: DVec3, b: DVec3, ta: f64, tb: f64| {
                a * ((tb - u) / (tb - ta)) + b * ((u - ta) / (tb - ta))
            };
            let a1 = lerp(p[0], p[1], t[0], t[1]);
            let a2 = lerp(p[1], p[2], t[1], t[2]);
            let a3 = lerp(p[2], p[3], t[2], t[3]);
            let b1 = lerp(a1, a2, t[0], t[2]);
            let b2 = lerp(a2, a3, t[1], t[3]);
            out.push(lerp(b1, b2, t[1], t[2]));
        }
    }
    if !closed {
        out.push(points[n - 1]);
    }
    out
}

/// Une anillos de puntos (todos con el mismo número) con quads y, si `caps`,
/// tapa el primero y el último. Las caras quedan hacia fuera.
fn skin(rings: &[Vec<DVec3>], closed: bool, caps: bool, tags: [&str; 3]) -> Result<Mesh, String> {
    let [side, first, last] = tags;
    let m = rings[0].len();
    let mut mesh = Mesh::new();
    let ids: Vec<Vec<u32>> = rings.iter().map(|r| r.iter().map(|p| mesh.add_vertex(*p)).collect()).collect();
    let spans = if closed { rings.len() } else { rings.len() - 1 };
    for i in 0..spans {
        let (a, b) = (&ids[i], &ids[(i + 1) % rings.len()]);
        for k in 0..m {
            let k1 = (k + 1) % m;
            mesh.add_face(vec![a[k], b[k], b[k1], a[k1]], &[side]);
        }
    }
    // Orientación: volumen con signo de los lados más las tapas (aunque no se
    // añadan, cierran la cuenta).
    let cap_start: Vec<u32> = ids[0].clone();
    let cap_end: Vec<u32> = ids[rings.len() - 1].iter().rev().copied().collect();
    let tet = |f: &[u32], mesh: &Mesh| -> f64 {
        let p0 = mesh.positions[f[0] as usize];
        (1..f.len() - 1)
            .map(|i| {
                let (p1, p2) = (mesh.positions[f[i] as usize], mesh.positions[f[i + 1] as usize]);
                p0.dot(p1.cross(p2))
            })
            .sum()
    };
    let mut volume: f64 = mesh.faces.iter().map(|f| tet(&f.verts, &mesh)).sum();
    if !closed {
        volume += tet(&cap_start, &mesh) + tet(&cap_end, &mesh);
    }
    if caps && !closed {
        mesh.add_face(cap_start, &[first]);
        mesh.add_face(cap_end, &[last]);
    }
    if volume.abs() < 1e-15 {
        return Err("la forma no tiene volumen (¿perfil o secciones degenerados?)".into());
    }
    if volume < 0.0 {
        for f in &mut mesh.faces {
            f.reverse();
        }
    }
    Ok(mesh)
}

/// Polígono del perfil: los puntos dados o un círculo, en sentido antihorario.
fn profile(points: &[[f64; 2]], radius: f64, sides: u32) -> Result<Vec<DVec2>, String> {
    let mut pts: Vec<DVec2> = if points.is_empty() {
        if !(radius > 0.0 && radius.is_finite()) {
            return Err(format!("radius debe ser mayor que 0 (es {radius})"));
        }
        check_count("sides", sides, 3..=256)?;
        (0..sides)
            .map(|k| {
                let a = k as f64 / sides as f64 * std::f64::consts::TAU;
                DVec2::new(a.cos(), a.sin()) * radius
            })
            .collect()
    } else {
        finite("points", points.iter().flatten().copied())?;
        if points.len() < 3 {
            return Err("points necesita al menos 3 puntos".into());
        }
        points.iter().map(|p| DVec2::from(*p)).collect()
    };
    let area = signed_area_2d(&pts);
    if area.abs() < 1e-12 {
        return Err("el perfil no tiene área".into());
    }
    if area < 0.0 {
        pts.reverse();
    }
    Ok(pts)
}

#[allow(clippy::too_many_arguments)]
pub fn sweep(
    path: &[[f64; 3]],
    points: &[[f64; 2]],
    radius: f64,
    sides: u32,
    smooth: bool,
    segments: u32,
    corner_radius: f64,
    closed: bool,
    caps: bool,
    twist: f64,
    taper: f64,
) -> Result<Mesh, String> {
    finite("path", path.iter().flatten().copied())?;
    finite("twist", [twist])?;
    if !(corner_radius >= 0.0 && corner_radius.is_finite()) {
        return Err(format!("corner_radius debe ser 0 o mayor (es {corner_radius})"));
    }
    if !(taper > 0.0 && taper.is_finite()) {
        return Err(format!("taper debe ser mayor que 0 (es {taper})"));
    }
    check_count("segments", segments, 1..=64)?;
    let shape = profile(points, radius, sides)?;
    let mut raw: Vec<DVec3> = Vec::with_capacity(path.len());
    for p in path.iter().map(|p| DVec3::from(*p)) {
        if raw.last().is_none_or(|q: &DVec3| q.distance(p) > 1e-9) {
            raw.push(p);
        }
    }
    if closed && raw.len() > 2 && raw[0].distance(raw[raw.len() - 1]) < 1e-9 {
        raw.pop();
    }
    if raw.len() < 2 || (closed && raw.len() < 3) {
        return Err("path necesita al menos 2 puntos distintos (3 si es cerrado)".into());
    }
    let pts = if smooth {
        catmull_rom(&raw, segments, closed)
    } else {
        round_corners(&raw, closed, corner_radius, segments)
    };
    let n = pts.len();
    if n * shape.len() > 2_000_000 {
        return Err("el barrido daría demasiados vértices".into());
    }

    // Direcciones de cada tramo y tangente de cada punto.
    let seg = |i: usize| -> DVec3 { (pts[(i + 1) % n] - pts[i]).normalize_or_zero() };
    let spans = if closed { n } else { n - 1 };
    let dirs: Vec<DVec3> = (0..spans).map(seg).collect();
    let tangent: Vec<DVec3> = (0..n)
        .map(|i| {
            let before = if i > 0 {
                Some(dirs[i - 1])
            } else if closed {
                Some(dirs[spans - 1])
            } else {
                None
            };
            let after = if i < spans { Some(dirs[i]) } else { None };
            match (before, after) {
                (Some(a), Some(b)) => (a + b).normalize_or_zero(),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => DVec3::Y,
            }
        })
        .collect();
    if tangent.contains(&DVec3::ZERO) {
        return Err("el camino da media vuelta sobre sí mismo".into());
    }

    // «Arriba» del perfil: el eje Y del mundo (o -Z si el camino es vertical),
    // llevado con rotación mínima (doble reflexión).
    let t0 = tangent[0];
    let reference = if t0.y.abs() > 0.999 { -DVec3::Z } else { DVec3::Y };
    let mut up = vec![(reference - t0 * reference.dot(t0)).normalize()];
    for i in 0..n - 1 {
        let v1 = pts[i + 1] - pts[i];
        let c1 = v1.dot(v1);
        let r_l = up[i] - v1 * (2.0 / c1 * v1.dot(up[i]));
        let t_l = tangent[i] - v1 * (2.0 / c1 * v1.dot(tangent[i]));
        let v2 = tangent[i + 1] - t_l;
        let c2 = v2.dot(v2);
        let r = if c2 < 1e-18 { r_l } else { r_l - v2 * (2.0 / c2 * v2.dot(r_l)) };
        let t = tangent[i + 1];
        up.push((r - t * r.dot(t)).normalize_or_zero());
    }
    // Longitud recorrida, para el giro y el estrechamiento.
    let mut length = vec![0.0];
    for i in 1..n {
        length.push(length[i - 1] + pts[i].distance(pts[i - 1]));
    }
    let total = if closed { length[n - 1] + pts[0].distance(pts[n - 1]) } else { length[n - 1] };
    // En un camino cerrado, el marco vuelve girado: el desfase se reparte.
    let closing = if closed {
        let v = pts[0] - pts[n - 1];
        let c = v.dot(v);
        let r_l = up[n - 1] - v * (2.0 / c * v.dot(up[n - 1]));
        let t_l = tangent[n - 1] - v * (2.0 / c * v.dot(tangent[n - 1]));
        let v2 = tangent[0] - t_l;
        let c2 = v2.dot(v2);
        let back = if c2 < 1e-18 { r_l } else { r_l - v2 * (2.0 / c2 * v2.dot(r_l)) };
        up[0].cross(back).dot(tangent[0]).atan2(up[0].dot(back))
    } else {
        0.0
    };

    // Marco de cada punto: «arriba» (con el giro), derecha y escala.
    let frames: Vec<(DVec3, DVec3, f64)> = (0..n)
        .map(|i| {
            let s = length[i] / total.max(1e-12);
            let angle = twist.to_radians() * s - closing * s;
            let t = tangent[i];
            let u = DQuat::from_axis_angle(t, angle) * up[i];
            (u, t.cross(u), 1.0 + (taper - 1.0) * s)
        })
        .collect();
    let rings: Vec<Vec<DVec3>> = (0..n)
        .map(|i| {
            let t = tangent[i];
            let (u, right, scale) = frames[i];
            // Inglete en las esquinas: el perfil se estira en la dirección del
            // giro para que el tubo conserve su grosor.
            let bend = match (i > 0 || closed, i < spans) {
                (true, true) => {
                    let a = dirs[(i + spans - 1) % spans];
                    let b = dirs[i % spans];
                    let cos_half = t.dot(b).clamp(0.2, 1.0);
                    let d = b - a;
                    let d = (d - t * d.dot(t)).normalize_or_zero();
                    Some((d, 1.0 / cos_half))
                }
                _ => None,
            };
            shape
                .iter()
                .map(|p| {
                    let mut offset = (right * p.x + u * p.y) * scale;
                    if let Some((d, k)) = bend {
                        offset += d * (offset.dot(d) * (k - 1.0));
                    }
                    pts[i] + offset
                })
                .collect()
        })
        .collect();
    // Una esquina más cerrada que el grosor del perfil pliega el tubo sobre sí
    // mismo: un anillo queda detrás del anterior. Si es un sólido, se rehace
    // por piezas que se unen.
    let size = shape.iter().map(|p| p.length()).fold(0.0, f64::max) * taper.max(1.0);
    let eps = size * 1e-9;
    let folds: Vec<bool> = (0..spans)
        .map(|i| {
            let j = (i + 1) % n;
            rings[j].iter().any(|q| (*q - pts[i]).dot(tangent[i]) < -eps)
                || rings[i].iter().any(|q| (*q - pts[j]).dot(tangent[j]) > eps)
        })
        .collect();
    if folds.contains(&true) && (caps || closed) {
        return sweep_pieces(&pts, &dirs, &frames, &rings, &folds, &shape, closed);
    }
    skin(&rings, closed, caps, ["side", "start", "end"])
}

/// Esquinas del camino redondeadas con arcos de `radius` (`segments` tramos
/// por cuarto de vuelta). Un arco que no cabe en la mitad de sus tramos (o en
/// el tramo entero si llega al extremo de un camino abierto) se cierra más.
/// No evita que un perfil más grueso que el arco se pliegue: eso necesita el
/// mismo espacio que el inglete.
fn round_corners(raw: &[DVec3], closed: bool, radius: f64, segments: u32) -> Vec<DVec3> {
    let n = raw.len();
    if radius == 0.0 || n < 3 {
        return raw.to_vec();
    }
    let span = |i: usize| raw[i].distance(raw[(i + 1) % n]);
    let mut out: Vec<DVec3> = Vec::with_capacity(n);
    for i in 0..n {
        let interior = closed || (i > 0 && i < n - 1);
        let (prev, next) = ((i + n - 1) % n, (i + 1) % n);
        let a = (raw[i] - raw[prev]).normalize_or_zero();
        let b = (raw[next] - raw[i]).normalize_or_zero();
        let turn = a.dot(b).clamp(-1.0, 1.0).acos();
        if !interior || turn < 1e-6 || turn > std::f64::consts::PI - 1e-3 {
            out.push(raw[i]);
            continue;
        }
        let tan_half = (turn / 2.0).tan();
        // Lo que puede ocupar el arco en cada tramo: la mitad, o entero si el
        // otro extremo es el final de un camino abierto.
        let room = |s: usize, end: usize| {
            if !closed && (end == 0 || end == n - 1) {
                span(s)
            } else {
                span(s) / 2.0
            }
        };
        let fit = room(prev, prev).min(room(i, next));
        let d = (radius * tan_half).min(fit);
        if d <= 1e-12 {
            out.push(raw[i]);
            continue;
        }
        let r = d / tan_half;
        let (start, end) = (raw[i] - a * d, raw[i] + b * d);
        let center = raw[i] + (b - a).normalize() * (r / (turn / 2.0).cos());
        let (v0, v1) = (start - center, end - center);
        let axis = v0.cross(v1).normalize_or_zero();
        let steps = ((segments as f64 * turn / std::f64::consts::FRAC_PI_2).ceil() as usize).max(2);
        for k in 0..=steps {
            let p = center + DQuat::from_axis_angle(axis, turn * k as f64 / steps as f64) * v0;
            if out.last().is_none_or(|q| q.distance(p) > 1e-9) {
                out.push(p);
            }
        }
    }
    if closed && out.len() > 2 && out[0].distance(out[out.len() - 1]) < 1e-9 {
        out.pop();
    }
    out
}

/// Barrido por piezas: el camino se corta en las esquinas de los tramos que
/// se pliegan; cada trozo entre cortes es una piel normal (con inglete por
/// dentro) acabada en extremos perpendiculares, y cada corte se rellena con la
/// envolvente convexa de los dos extremos que se encuentran en él (por
/// triángulos del perfil si no es convexo). Todo se une en un sólido sin cruces.
fn sweep_pieces(
    pts: &[DVec3],
    dirs: &[DVec3],
    frames: &[(DVec3, DVec3, f64)],
    rings: &[Vec<DVec3>],
    folds: &[bool],
    shape: &[DVec2],
    closed: bool,
) -> Result<Mesh, String> {
    let n = pts.len();
    let spans = dirs.len();
    let ring_at = |i: usize, dir: DVec3| -> Vec<DVec3> {
        let (u, right, scale) = frames[i];
        let mut u2 = (u - dir * u.dot(dir)).normalize_or_zero();
        if u2 == DVec3::ZERO {
            u2 = (right - dir * right.dot(dir)).normalize_or_zero().cross(dir);
        }
        let r2 = dir.cross(u2);
        shape.iter().map(|p| pts[i] + (r2 * p.x + u2 * p.y) * scale).collect()
    };
    // Esquinas cortadas: las de los extremos de un tramo que se pliega.
    let mut cut = vec![false; n];
    for (s, &f) in folds.iter().enumerate() {
        if f {
            cut[s] = true;
            cut[(s + 1) % n] = true;
        }
    }
    if !closed {
        cut[0] = false;
        cut[n - 1] = false;
    }
    let corners: Vec<usize> = (0..n).filter(|&i| cut[i]).collect();
    // Trozos: de un corte (o el principio) al siguiente (o el final).
    let mut stops: Vec<usize> = corners.clone();
    if !closed {
        stops.insert(0, 0);
        stops.push(n - 1);
    } else {
        stops.push(stops[0] + n);
    }
    let mut pieces = Mesh::new();
    for w in stops.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut chunk: Vec<Vec<DVec3>> = Vec::with_capacity(b - a + 1);
        for k in a..=b {
            let i = k % n;
            chunk.push(if k == a && (closed || a > 0) {
                ring_at(i, dirs[i % spans])
            } else if k == b && (closed || b < n - 1) {
                ring_at(i, dirs[(i + spans - 1) % spans])
            } else {
                rings[i].clone()
            });
        }
        let first = if a == 0 && !closed { "start" } else { "side" };
        let last = if b == n - 1 && !closed { "end" } else { "side" };
        pieces.append(&skin(&chunk, false, true, ["side", first, last])?);
    }
    // Triángulos del perfil (uno solo, entero, si es convexo).
    let convex = {
        let m = shape.len();
        let turns: Vec<f64> = (0..m)
            .map(|k| (shape[(k + 1) % m] - shape[k]).perp_dot(shape[(k + 2) % m] - shape[(k + 1) % m]))
            .collect();
        turns.iter().all(|t| *t >= -1e-12) || turns.iter().all(|t| *t <= 1e-12)
    };
    let groups: Vec<Vec<usize>> = if convex {
        vec![(0..shape.len()).collect()]
    } else {
        let flat: Vec<DVec3> = shape.iter().map(|p| DVec3::new(p.x, p.y, 0.0)).collect();
        crate::triangulate::triangulate(&flat, DVec3::Z).into_iter().map(|t| t.to_vec()).collect()
    };
    let mut hulls = Vec::new();
    for i in corners {
        let before = dirs[(i + spans - 1) % spans];
        let (a, b) = (ring_at(i, before), ring_at(i, dirs[i % spans]));
        for g in &groups {
            hulls.push((g.iter().flat_map(|&k| [a[k], b[k]]).collect::<Vec<_>>(), 0));
        }
    }
    crate::boolean::union_solids(&pieces, &hulls)
}

/// Reparte `count` puntos por el perímetro de un contorno cerrado, empezando
/// en su primer punto.
fn resample(ring: &[DVec3], count: usize) -> Vec<DVec3> {
    if ring.len() == count {
        return ring.to_vec();
    }
    let n = ring.len();
    let lengths: Vec<f64> = (0..n).map(|i| ring[i].distance(ring[(i + 1) % n])).collect();
    let total: f64 = lengths.iter().sum();
    let mut out = Vec::with_capacity(count);
    let (mut edge, mut start) = (0usize, 0.0f64);
    for k in 0..count {
        let target = total * k as f64 / count as f64;
        while edge < n - 1 && start + lengths[edge] < target {
            start += lengths[edge];
            edge += 1;
        }
        let t = if lengths[edge] > 0.0 { ((target - start) / lengths[edge]).clamp(0.0, 1.0) } else { 0.0 };
        out.push(ring[edge].lerp(ring[(edge + 1) % n], t));
    }
    out
}

/// Secciones ([x, z] a la altura y, inclinadas y desplazadas) unidas de la
/// primera a la última.
pub fn loft(
    sections: &[modeleasy_core::LoftSection],
    smooth: bool,
    segments: u32,
    caps: bool,
) -> Result<Mesh, String> {
    if sections.len() < 2 {
        return Err("sections necesita al menos 2 secciones".into());
    }
    check_count("segments", segments, 1..=64)?;
    // Contornos en el plano de cada sección.
    let mut flats: Vec<Vec<DVec2>> = Vec::with_capacity(sections.len());
    for (i, s) in sections.iter().enumerate() {
        let numbers = s.points.iter().flatten().copied().chain([s.y]).chain(s.rotation).chain(s.offset);
        finite(&format!("sections[{i}]"), numbers)?;
        if s.points.len() < 3 {
            return Err(format!("la sección {i} necesita al menos 3 puntos"));
        }
        let flat: Vec<DVec2> = s.points.iter().map(|p| DVec2::from(*p)).collect();
        if signed_area_2d(&flat).abs() < 1e-12 {
            return Err(format!("la sección {i} no tiene área"));
        }
        flats.push(flat);
    }
    // Todas en el mismo sentido que la primera (los giros no lo cambian).
    let sign = signed_area_2d(&flats[0]).signum();
    for f in flats.iter_mut().skip(1) {
        if signed_area_2d(f).signum() != sign {
            f.reverse();
        }
    }
    // Cada sección empieza en el punto que mira hacia donde empieza la
    // primera (respecto a su centro), para que la piel no se retuerza.
    let centroid = |r: &[DVec2]| r.iter().sum::<DVec2>() / r.len() as f64;
    let reference = (flats[0][0] - centroid(&flats[0])).normalize_or_zero();
    for f in flats.iter_mut().skip(1) {
        let c = centroid(f);
        let best = (0..f.len())
            .max_by(|&a, &b| {
                let score = |k: usize| (f[k] - c).normalize_or_zero().dot(reference);
                score(a).total_cmp(&score(b))
            })
            .unwrap_or(0);
        f.rotate_left(best);
    }
    let rings: Vec<Vec<DVec3>> = sections
        .iter()
        .zip(&flats)
        .map(|(s, f)| {
            let q = modeleasy_core::euler_quat(s.rotation);
            let origin = DVec3::new(0.0, s.y, 0.0) + DVec3::from(s.offset);
            f.iter().map(|p| origin + q * DVec3::new(p.x, 0.0, p.y)).collect()
        })
        .collect();
    let count = rings.iter().map(Vec::len).max().expect("hay secciones");
    let rings: Vec<Vec<DVec3>> = rings.iter().map(|r| resample(r, count)).collect();
    let rings = if smooth && segments > 1 {
        // Cada columna de puntos sigue su propia curva suave.
        let columns: Vec<Vec<DVec3>> = (0..count)
            .map(|k| catmull_rom(&rings.iter().map(|r| r[k]).collect::<Vec<_>>(), segments, false))
            .collect();
        (0..columns[0].len()).map(|j| columns.iter().map(|c| c[j]).collect()).collect()
    } else {
        rings
    };
    skin(&rings, false, caps, ["side", "bottom", "top"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use std::f64::consts::{PI, TAU};

    fn closed_volume(m: &Mesh) -> f64 {
        let r = analyze(m);
        assert_eq!(
            (r.boundary_edges, r.nonmanifold_edges, r.inconsistent_edges, r.self_intersections),
            (0, 0, 0, 0),
            "{r:?}"
        );
        let v = r.volume.unwrap();
        assert!(v > 0.0, "normales hacia dentro: {v}");
        v
    }

    #[test]
    fn spline_passes_through_points() {
        let pts = [DVec3::ZERO, DVec3::X, DVec3::new(2.0, 1.0, 0.0), DVec3::new(3.0, 1.0, 0.0)];
        let c = catmull_rom(&pts, 8, false);
        assert_eq!(c.len(), 3 * 8 + 1);
        for (k, p) in pts.iter().enumerate() {
            assert!(c[k * 8].distance(*p) < 1e-12);
        }
        let closed = catmull_rom(&pts, 4, true);
        assert_eq!(closed.len(), 16);
    }

    #[test]
    fn straight_tube_is_a_cylinder() {
        let m =
            sweep(&[[0.0, 0.0, 0.0], [0.0, 0.0, 2.0]], &[], 0.5, 64, false, 8, 0.0, false, true, 0.0, 1.0)
                .unwrap();
        let area = 0.5 * 64.0 * (TAU / 64.0).sin() * 0.25;
        assert!((closed_volume(&m) - area * 2.0).abs() < 1e-9);
        assert!(m.find_tag("start").is_some() && m.find_tag("end").is_some());
        // Un perfil en sentido horario da lo mismo.
        let square = [[-0.5, -0.5], [-0.5, 0.5], [0.5, 0.5], [0.5, -0.5]];
        let m =
            sweep(&[[0.0, 0.0, 0.0], [0.0, 3.0, 0.0]], &square, 0.0, 0, false, 8, 0.0, false, true, 0.0, 1.0)
                .unwrap();
        assert!((closed_volume(&m) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn bent_path_keeps_thickness_and_ring_closes() {
        // Codo de 90°: con inglete, el tubo de lado 1 sigue midiendo 1 de grosor.
        let square = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
        let m = sweep(
            &[[0.0, 0.0, 0.0], [0.0, 0.0, 2.0], [2.0, 0.0, 2.0]],
            &square,
            0.0,
            0,
            false,
            8,
            0.0,
            false,
            true,
            0.0,
            1.0,
        )
        .unwrap();
        // Dos tramos de 2 m con la esquina compartida: 2·2 − 0 = 4 m³ exactos.
        assert!((closed_volume(&m) - 4.0).abs() < 1e-9);
        let (lo, hi) = m.bbox().unwrap();
        assert!((hi.y - lo.y - 1.0).abs() < 1e-9 && (hi.x - 2.0).abs() < 1e-9 && (lo.x + 0.5).abs() < 1e-9);

        // Un anillo suave cerrado: un toro.
        let path: Vec<[f64; 3]> = (0..8)
            .map(|k| {
                let a = k as f64 / 8.0 * TAU;
                [a.cos(), 0.0, a.sin()]
            })
            .collect();
        let m = sweep(&path, &[], 0.1, 16, true, 8, 0.0, true, true, 0.0, 1.0).unwrap();
        let v = closed_volume(&m);
        // Pappus con el área del perfil de 16 lados.
        let section = 0.5 * 16.0 * (TAU / 16.0).sin() * 0.01;
        let torus = TAU * 1.0 * section;
        assert!((v - torus).abs() / torus < 0.01, "{v} vs {torus}");
    }

    #[test]
    fn corner_radius_rounds_the_path() {
        // Codo de 90° con radio 0.5: el eje mide 1.5 + π/4 + 1.5 (Pappus).
        let path = [[0.0, 0.0, 0.0], [0.0, 0.0, 2.0], [2.0, 0.0, 2.0]];
        let m = sweep(&path, &[], 0.1, 32, false, 8, 0.5, false, true, 0.0, 1.0).unwrap();
        let section = 0.5 * 32.0 * (TAU / 32.0).sin() * 0.01;
        let expected = section * (3.0 + PI / 4.0);
        let v = closed_volume(&m);
        assert!((v - expected).abs() / expected < 0.005, "{v} vs {expected}");
        // La esquina queda dentro: nada pasa de x = -0.1 ni de z = 2.1.
        let (lo, hi) = m.bbox().unwrap();
        assert!(lo.x > -0.1 - 1e-9 && hi.z < 2.1 + 1e-9, "{lo} {hi}");
        // Un radio que no cabe se cierra al espacio que hay; un anillo cuadrado
        // cerrado redondea sus cuatro esquinas.
        let square = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
        let ring = sweep(&square, &[], 0.05, 12, false, 4, 5.0, true, true, 0.0, 1.0).unwrap();
        closed_volume(&ring);
        let (lo, hi) = ring.bbox().unwrap();
        // Un círculo de radio 0.5 (el inglete de cada tramo estira el perfil un 2 %).
        let width = hi.x - lo.x;
        assert!(width > 1.1 && width < 1.0 + 0.1 / (PI / 16.0).cos() + 1e-9, "{lo} {hi}");
        assert!(sweep(&path, &[], 0.1, 8, false, 8, -1.0, false, true, 0.0, 1.0).is_err());
    }

    #[test]
    fn tight_corners_are_rebuilt_without_folds() {
        // Codo de 90° con un tramo (0.3 m) más corto que medio perfil (0.5 m):
        // con inglete se plegaría.
        let square = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
        let m = sweep(
            &[[0.0, 0.0, 0.0], [0.0, 0.0, 0.3], [1.0, 0.0, 0.3]],
            &square,
            0.0,
            0,
            false,
            8,
            0.0,
            false,
            true,
            0.0,
            1.0,
        )
        .unwrap();
        let v = closed_volume(&m);
        // Unión de los dos prismas (0.3 + 1.0) y el rombo de la esquina, menos lo que se pisa.
        assert!(v > 1.0 && v < 1.8, "{v}");
        let (lo, hi) = m.bbox().unwrap();
        assert!((lo.x + 0.5).abs() < 1e-9 && (hi.x - 1.0).abs() < 1e-9, "{lo} {hi}");
        assert!((lo.z + 0.2).abs() < 1e-9 && (hi.z - 0.8).abs() < 1e-9, "{lo} {hi}");
        assert!(m.find_tag("start").is_some() && m.find_tag("end").is_some());
        assert!(m.faces.iter().all(|f| !f.tags.is_empty()));
        // Un zigzag suave y apretado con un perfil en estrella (no convexo).
        let star: Vec<[f64; 2]> = (0..10)
            .map(|k| {
                let r = if k % 2 == 0 { 0.3 } else { 0.12 };
                let a = k as f64 / 10.0 * TAU;
                [a.cos() * r, a.sin() * r]
            })
            .collect();
        let path = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.4], [0.3, 0.0, 0.5], [0.3, 0.0, 0.9], [0.0, 0.0, 1.0]];
        let m = sweep(&path, &star, 0.0, 0, true, 6, 0.0, false, true, 0.0, 1.0).unwrap();
        closed_volume(&m);
    }

    #[test]
    fn twist_and_taper() {
        let square = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
        let m =
            sweep(&[[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]], &square, 0.0, 0, false, 8, 0.0, false, true, 0.0, 0.5)
                .unwrap();
        // Tronco de pirámide de bases 1 y 0.25.
        let v = 1.0 / 3.0 * (1.0 + 0.25 + 0.5);
        assert!((closed_volume(&m) - v).abs() < 1e-9);
        let path: Vec<[f64; 3]> = (0..=10).map(|k| [0.0, k as f64 * 0.1, 0.0]).collect();
        let m = sweep(&path, &square, 0.0, 0, false, 8, 0.0, false, true, 90.0, 1.0).unwrap();
        closed_volume(&m);
    }

    #[test]
    fn loft_between_square_and_circle() {
        let square = vec![[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
        let circle: Vec<[f64; 2]> = (0..16)
            .map(|k| {
                let a = k as f64 / 16.0 * TAU - 0.75 * PI;
                [a.cos() * 0.4, a.sin() * 0.4]
            })
            .collect();
        let sec = |y: f64, points: Vec<[f64; 2]>| modeleasy_core::LoftSection {
            y,
            points,
            rotation: [0.0; 3],
            offset: [0.0; 3],
        };
        let m = loft(&[sec(0.0, square.clone()), sec(1.0, circle), sec(1.5, square)], true, 6, true).unwrap();
        closed_volume(&m);
        assert!(m.find_tag("top").is_some() && m.find_tag("bottom").is_some());
        let (lo, hi) = m.bbox().unwrap();
        assert!(lo.y.abs() < 1e-12 && (hi.y - 1.5).abs() < 1e-12);
        // Sin suavizar, dos cuadrados iguales: un prisma.
        let sq = vec![[-0.5, -0.5], [-0.5, 0.5], [0.5, 0.5], [0.5, -0.5]];
        let m = loft(&[sec(0.0, sq.clone()), sec(2.0, sq.clone())], false, 1, true).unwrap();
        assert!((closed_volume(&m) - 2.0).abs() < 1e-9);
        assert!(loft(&[sec(0.0, vec![[0.0, 0.0], [1.0, 0.0]])], false, 1, true).is_err());
        // Un codo: la segunda sección se inclina 90° y se aparta; cerrado y
        // con la tapa de arriba mirando hacia +X.
        let mut bent = sec(0.0, sq.clone());
        bent.rotation = [0.0, 0.0, -90.0];
        bent.offset = [1.0, 1.0, 0.0];
        let m = loft(&[sec(0.0, sq.clone()), sec(0.5, sq), bent], true, 8, true).unwrap();
        closed_volume(&m);
        let top = m.faces.iter().position(|f| f.has_tag(m.find_tag("top").unwrap())).unwrap();
        assert!(m.face_normal(top).x > 0.99, "{:?}", m.face_normal(top));
    }
}
