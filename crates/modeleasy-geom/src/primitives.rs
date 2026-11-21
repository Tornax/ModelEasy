//! Primitivas. Cada una devuelve una malla cerrada (salvo el plano), con las
//! caras hacia fuera y etiquetadas, centrada en el origen.

use std::f64::consts::TAU;

use glam::{DVec2, DVec3};

use crate::mesh::Mesh;
use crate::triangulate::signed_area_2d;

const POLE_EPS: f64 = 1e-12;

fn check_positive(name: &str, value: f64) -> Result<(), String> {
    if value > 0.0 && value.is_finite() {
        Ok(())
    } else {
        Err(format!("{name} debe ser mayor que 0 (es {value})"))
    }
}

fn check_segments(name: &str, value: u32, min: u32) -> Result<(), String> {
    if (min..=1024).contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} debe estar entre {min} y 1024 (es {value})"))
    }
}

/// Rejilla de quads desde `origin` a lo largo de `u` y `v`; la normal es u × v.
fn grid(mesh: &mut Mesh, origin: DVec3, u: DVec3, v: DVec3, nu: u32, nv: u32, tag: &str) {
    let start = mesh.positions.len() as u32;
    for j in 0..=nv {
        for i in 0..=nu {
            let p = origin + u * (i as f64 / nu as f64) + v * (j as f64 / nv as f64);
            mesh.add_vertex(p);
        }
    }
    let idx = |i: u32, j: u32| start + j * (nu + 1) + i;
    for j in 0..nv {
        for i in 0..nu {
            mesh.add_face(
                vec![idx(i, j), idx(i + 1, j), idx(i + 1, j + 1), idx(i, j + 1)],
                &[tag],
            );
        }
    }
}

pub fn cube(size: [f64; 3], segments: [u32; 3]) -> Result<Mesh, String> {
    for (axis, s) in ["x", "y", "z"].iter().zip(size) {
        check_positive(&format!("size.{axis}"), s)?;
    }
    for (axis, s) in ["x", "y", "z"].iter().zip(segments) {
        check_segments(&format!("segments.{axis}"), s, 1)?;
    }
    let [hx, hy, hz] = size.map(|s| s / 2.0);
    let [sx, sy, sz] = segments;
    let (x, y, z) = (DVec3::X * size[0], DVec3::Y * size[1], DVec3::Z * size[2]);
    let mut m = Mesh::new();
    grid(&mut m, DVec3::new(-hx, hy, hz), x, -z, sx, sz, "top");
    grid(&mut m, DVec3::new(-hx, -hy, -hz), x, z, sx, sz, "bottom");
    grid(&mut m, DVec3::new(-hx, -hy, hz), x, y, sx, sy, "front");
    grid(&mut m, DVec3::new(hx, -hy, -hz), -x, y, sx, sy, "back");
    grid(&mut m, DVec3::new(hx, -hy, hz), -z, y, sz, sy, "right");
    grid(&mut m, DVec3::new(-hx, -hy, -hz), z, y, sz, sy, "left");
    let smallest = size.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_segments = *segments.iter().max().unwrap_or(&1) as f64;
    m.weld(smallest / max_segments * 1e-6);
    Ok(m)
}

pub fn plane(size: [f64; 2], segments: [u32; 2]) -> Result<Mesh, String> {
    check_positive("size.x", size[0])?;
    check_positive("size.z", size[1])?;
    check_segments("segments.x", segments[0], 1)?;
    check_segments("segments.z", segments[1], 1)?;
    let mut m = Mesh::new();
    let (hx, hz) = (size[0] / 2.0, size[1] / 2.0);
    grid(
        &mut m,
        DVec3::new(-hx, 0.0, hz),
        DVec3::X * size[0],
        -DVec3::Z * size[1],
        segments[0],
        segments[1],
        "top",
    );
    Ok(m)
}

/// Gira un perfil [radio, y] alrededor de Y. Los puntos con radio 0 se
/// convierten en un único vértice (polo). `closed` une el último con el primero.
pub fn revolve(
    profile: &[[f64; 2]],
    segments: u32,
    closed: bool,
    caps: bool,
    side_tag: Option<&str>,
) -> Result<Mesh, String> {
    check_segments("segments", segments, 3)?;
    if profile.len() < 2 {
        return Err("el perfil necesita al menos 2 puntos".into());
    }
    if profile.iter().any(|p| p[0] < 0.0 || !p[0].is_finite() || !p[1].is_finite()) {
        return Err("los radios del perfil no pueden ser negativos".into());
    }
    let n = segments as usize;
    let mut m = Mesh::new();
    // Primer vértice de cada anillo y si es un polo.
    let mut rings: Vec<(u32, bool)> = Vec::with_capacity(profile.len());
    for &[r, y] in profile {
        let start = m.positions.len() as u32;
        if r <= POLE_EPS {
            m.add_vertex(DVec3::new(0.0, y, 0.0));
            rings.push((start, true));
        } else {
            for i in 0..n {
                let a = TAU * i as f64 / n as f64;
                // z = -sin para que las caras miren hacia fuera con este orden.
                m.add_vertex(DVec3::new(r * a.cos(), y, -r * a.sin()));
            }
            rings.push((start, false));
        }
    }
    let at = |ring: (u32, bool), i: usize| -> u32 {
        if ring.1 {
            ring.0
        } else {
            ring.0 + (i % n) as u32
        }
    };
    let side: Vec<&str> = side_tag.into_iter().collect();
    let pairs = profile.len() - 1 + usize::from(closed);
    for k in 0..pairs {
        let lower = rings[k];
        let upper = rings[(k + 1) % rings.len()];
        if lower.1 && upper.1 {
            continue;
        }
        for i in 0..n {
            let mut verts = vec![at(lower, i), at(lower, i + 1), at(upper, i + 1), at(upper, i)];
            verts.dedup();
            if verts.first() == verts.last() {
                verts.pop();
            }
            if verts.len() >= 3 {
                m.add_face(verts, &side);
            }
        }
    }
    if caps && !closed {
        let first = rings[0];
        if !first.1 {
            m.add_face((0..n).rev().map(|i| at(first, i)).collect(), &["bottom"]);
        }
        let last = rings[rings.len() - 1];
        if !last.1 {
            m.add_face((0..n).map(|i| at(last, i)).collect(), &["top"]);
        }
    }
    m.weld(1e-9);
    if m.is_empty() {
        return Err("el perfil no genera ninguna cara".into());
    }
    Ok(m)
}

pub fn cylinder(
    radius: f64,
    radius_top: Option<f64>,
    height: f64,
    segments: u32,
    caps: bool,
) -> Result<Mesh, String> {
    check_positive("radius", radius)?;
    check_positive("height", height)?;
    let top = radius_top.unwrap_or(radius);
    if top < 0.0 || !top.is_finite() {
        return Err("radius_top no puede ser negativo".into());
    }
    let h = height / 2.0;
    revolve(&[[radius, -h], [top, h]], segments, false, caps, Some("side"))
}

pub fn sphere(radius: f64, segments: u32, rings: u32) -> Result<Mesh, String> {
    check_positive("radius", radius)?;
    check_segments("rings", rings, 2)?;
    let profile: Vec<[f64; 2]> = (0..=rings)
        .map(|k| {
            // De abajo (polo sur) arriba.
            let phi = std::f64::consts::PI * (1.0 - k as f64 / rings as f64);
            let r = if k == 0 || k == rings { 0.0 } else { radius * phi.sin() };
            [r, radius * phi.cos()]
        })
        .collect();
    revolve(&profile, segments, false, false, Some("side"))
}

pub fn torus(radius: f64, tube: f64, segments: u32, tube_segments: u32) -> Result<Mesh, String> {
    check_positive("radius", radius)?;
    check_positive("tube", tube)?;
    check_segments("tube_segments", tube_segments, 3)?;
    if tube >= radius {
        return Err(format!(
            "tube ({tube}) debe ser menor que radius ({radius}) o el toroide se corta a sí mismo"
        ));
    }
    let profile: Vec<[f64; 2]> = (0..tube_segments)
        .map(|j| {
            let a = TAU * j as f64 / tube_segments as f64 - std::f64::consts::FRAC_PI_2;
            [radius + tube * a.cos(), tube * a.sin()]
        })
        .collect();
    revolve(&profile, segments, true, false, Some("side"))
}

pub fn prism(points: &[[f64; 2]], height: f64) -> Result<Mesh, String> {
    check_positive("height", height)?;
    if points.len() < 3 {
        return Err("prism necesita al menos 3 puntos".into());
    }
    // Visto desde arriba (+Y) con x a la derecha y z hacia el observador, el
    // contorno debe ir en sentido antihorario: equivale a área positiva en (x, -z).
    let mut pts: Vec<DVec2> = points.iter().map(|p| DVec2::new(p[0], -p[1])).collect();
    let area = signed_area_2d(&pts);
    if area.abs() < 1e-12 {
        return Err("el contorno de prism no tiene área".into());
    }
    if area < 0.0 {
        pts.reverse();
    }
    let n = pts.len() as u32;
    let h = height / 2.0;
    let mut m = Mesh::new();
    for p in &pts {
        m.add_vertex(DVec3::new(p.x, -h, -p.y));
    }
    for p in &pts {
        m.add_vertex(DVec3::new(p.x, h, -p.y));
    }
    m.add_face((n..2 * n).collect(), &["top"]);
    m.add_face((0..n).rev().collect(), &["bottom"]);
    for i in 0..n {
        let j = (i + 1) % n;
        m.add_face(vec![i, j, n + j, n + i], &["side"]);
    }
    m.weld(1e-9);
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    fn closed_and_outward(m: &Mesh) -> f64 {
        let r = analyze(m);
        assert_eq!(r.boundary_edges, 0, "{r:?}");
        assert_eq!(r.nonmanifold_edges, 0, "{r:?}");
        assert_eq!(r.inconsistent_edges, 0, "{r:?}");
        let v = r.volume.expect("cerrada");
        assert!(v > 0.0, "normales hacia dentro: {v}");
        v
    }

    #[test]
    fn primitives_are_closed_and_outward() {
        let v = closed_and_outward(&cube([1.0, 2.0, 3.0], [1, 1, 1]).unwrap());
        assert!((v - 6.0).abs() < 1e-9);
        let c = cube([1.0; 3], [2, 3, 4]).unwrap();
        assert_eq!(c.faces.len(), 2 * (2 * 4 + 2 * 3 + 4 * 3));
        closed_and_outward(&c);
        let v = closed_and_outward(&cylinder(1.0, None, 2.0, 64, true).unwrap());
        assert!((v - 2.0 * std::f64::consts::PI).abs() < 0.02, "{v}");
        closed_and_outward(&cylinder(1.0, Some(0.0), 2.0, 8, true).unwrap());
        let v = closed_and_outward(&sphere(1.0, 64, 32).unwrap());
        assert!((v - 4.0 / 3.0 * std::f64::consts::PI).abs() < 0.05, "{v}");
        closed_and_outward(&torus(1.0, 0.25, 24, 12).unwrap());
        // Contorno en L (cóncavo), en sentido horario a propósito.
        let l = [[0.0, 0.0], [0.0, 2.0], [1.0, 2.0], [1.0, 1.0], [2.0, 1.0], [2.0, 0.0]];
        let v = closed_and_outward(&prism(&l, 1.0).unwrap());
        assert!((v - 3.0).abs() < 1e-9, "{v}");
    }

    #[test]
    fn cube_tags() {
        let c = cube([1.0; 3], [1, 1, 1]).unwrap();
        let top = c.find_tag("top").unwrap();
        let f = c.faces.iter().position(|f| f.has_tag(top)).unwrap();
        assert!((c.face_normal(f) - DVec3::Y).length() < 1e-9);
        let front = c.find_tag("front").unwrap();
        let f = c.faces.iter().position(|f| f.has_tag(front)).unwrap();
        assert!((c.face_normal(f) - DVec3::Z).length() < 1e-9);
        let right = c.find_tag("right").unwrap();
        let f = c.faces.iter().position(|f| f.has_tag(right)).unwrap();
        assert!((c.face_normal(f) - DVec3::X).length() < 1e-9);
    }
}
