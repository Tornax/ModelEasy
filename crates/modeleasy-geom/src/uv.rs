//! Coordenadas de textura: proyecciones simples y desplegado automático.
//!
//! El desplegado (`unwrap`) reparte las caras en islas cuyas normales no se
//! separan más de un ángulo, aplana cada isla con mapas conformes de mínimos
//! cuadrados (LSCM) y las empaqueta en el cuadrado [0, 1] con la misma
//! densidad de texel en todas.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use glam::{DVec2, DVec3};
use modeleasy_core::UvMode;

use crate::mesh::Mesh;

/// Opciones comunes de las proyecciones.
#[derive(Clone, Copy, Debug)]
pub struct Projection {
    pub mode: UvMode,
    pub axis: usize,
    pub size: f64,
    pub fit: bool,
    pub rotation: f64,
    pub offset: [f64; 2],
}

/// Ejes (u, v) de cada lado de la caja: la textura se ve derecha y sin
/// reflejar mirando la cara desde fuera. Índice: eje * 2 + (negativo).
fn box_axes(axis: usize, negative: bool) -> (DVec3, DVec3) {
    match (axis, negative) {
        (0, false) => (-DVec3::Z, DVec3::Y),
        (0, true) => (DVec3::Z, DVec3::Y),
        (1, false) => (DVec3::X, -DVec3::Z),
        (1, true) => (DVec3::X, DVec3::Z),
        (2, false) => (DVec3::X, DVec3::Y),
        _ => (-DVec3::X, DVec3::Y),
    }
}

/// Eje dominante de una normal y si apunta hacia el lado negativo.
fn dominant(n: DVec3) -> (usize, bool) {
    let a = n.abs();
    let axis = if a.x >= a.y && a.x >= a.z {
        0
    } else if a.y >= a.z {
        1
    } else {
        2
    };
    (axis, n[axis] < 0.0)
}

/// Caja de los vértices de la selección.
fn selection_bbox(mesh: &Mesh, mask: &[bool]) -> (DVec3, DVec3) {
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = DVec3::splat(f64::NEG_INFINITY);
    for (f, face) in mesh.faces.iter().enumerate() {
        if mask[f] {
            for v in face.all_verts() {
                lo = lo.min(mesh.positions[v as usize]);
                hi = hi.max(mesh.positions[v as usize]);
            }
        }
    }
    (lo, hi)
}

/// UV de caja con lado de `size` metros (para las caras que no tienen UV).
pub fn box_uv(p: DVec3, normal: DVec3, size: f64) -> DVec2 {
    let (axis, neg) = dominant(normal);
    let (u, v) = box_axes(axis, neg);
    DVec2::new(p.dot(u), p.dot(v)) / size
}

/// Ángulo alrededor del eje (0 hacia el frente, creciendo hacia la derecha)
/// y altura a lo largo de él.
fn around(d: DVec3, axis: usize) -> (f64, f64, f64) {
    // (derecha, frente) de cada eje, para que en Y sea (x, z).
    let (r, f) = match axis {
        0 => (d.y, d.z),
        1 => (d.x, d.z),
        _ => (d.x, d.y),
    };
    let radial = (r * r + f * f).sqrt();
    let theta = if radial < 1e-12 { f64::NAN } else { r.atan2(f) };
    (theta, d[axis], radial)
}

/// Ángulos de las esquinas de una cara sin saltos de 2π (la costura) y con
/// las esquinas sobre el eje tomando la media de las demás.
fn unwrap_angles(mut thetas: Vec<f64>) -> Vec<f64> {
    let valid: Vec<f64> = thetas.iter().copied().filter(|t| t.is_finite()).collect();
    if valid.is_empty() {
        return vec![0.0; thetas.len()];
    }
    let min = valid.iter().copied().fold(f64::INFINITY, f64::min);
    let max = valid.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if max - min > PI {
        for t in thetas.iter_mut() {
            if *t < 0.0 {
                *t += TAU;
            }
        }
    }
    let valid: Vec<f64> = thetas.iter().copied().filter(|t| t.is_finite()).collect();
    let mean = valid.iter().sum::<f64>() / valid.len() as f64;
    thetas.iter().map(|t| if t.is_finite() { *t } else { mean }).collect()
}

pub fn project(mesh: &mut Mesh, mask: &[bool], opts: Projection) -> Result<(), String> {
    if !(opts.size > 0.0 && opts.size.is_finite()) {
        return Err("size debe ser mayor que 0".into());
    }
    if !opts.rotation.is_finite() || !opts.offset.iter().all(|x| x.is_finite()) {
        return Err("rotation u offset no son finitos".into());
    }
    let (lo, hi) = selection_bbox(mesh, mask);
    let center = (lo + hi) * 0.5;
    let span = (hi - lo).max(DVec3::splat(1e-9));
    // Coordenada de un punto a lo largo de una dirección de eje (±X, ±Y, ±Z):
    // en metros/size, o en [0, 1] dentro de la caja con fit.
    let along = |p: DVec3, dir: DVec3| -> f64 {
        let k = (0..3).find(|&k| dir[k] != 0.0).expect("eje");
        if opts.fit {
            let t = (p[k] - lo[k]) / span[k];
            if dir[k] > 0.0 {
                t
            } else {
                1.0 - t
            }
        } else {
            p[k] * dir[k] / opts.size
        }
    };
    let planar = |p: DVec3, axis: usize, neg: bool| -> DVec2 {
        let (u, v) = box_axes(axis, neg);
        DVec2::new(along(p, u), along(p, v))
    };
    // Radio medio de la selección alrededor del eje (cylinder sin fit).
    let mean_radius = {
        let (mut sum, mut n) = (0.0, 0usize);
        for (f, face) in mesh.faces.iter().enumerate() {
            if mask[f] {
                for v in face.all_verts() {
                    sum += around(mesh.positions[v as usize] - center, opts.axis).2;
                    n += 1;
                }
            }
        }
        (sum / n.max(1) as f64).max(1e-9)
    };
    let axis_dir = {
        let mut a = DVec3::ZERO;
        a[opts.axis] = 1.0;
        a
    };
    let (sin, cos) = opts.rotation.to_radians().sin_cos();
    let offset = DVec2::from(opts.offset);

    for f in 0..mesh.faces.len() {
        if !mask[f] {
            continue;
        }
        let normal = mesh.face_normal(f);
        let pts = mesh.corner_points(f);
        let uvs: Vec<DVec2> = match opts.mode {
            UvMode::Box => {
                let (axis, neg) = dominant(normal);
                pts.iter().map(|p| planar(*p, axis, neg)).collect()
            }
            UvMode::Plane => pts.iter().map(|p| planar(*p, opts.axis, false)).collect(),
            UvMode::Cylinder if normal.dot(axis_dir).abs() > 0.75 => {
                let neg = normal.dot(axis_dir) < 0.0;
                pts.iter().map(|p| planar(*p, opts.axis, neg)).collect()
            }
            UvMode::Cylinder | UvMode::Sphere => {
                let polar: Vec<(f64, f64, f64)> =
                    pts.iter().map(|p| around(*p - center, opts.axis)).collect();
                let thetas = unwrap_angles(polar.iter().map(|a| a.0).collect());
                polar
                    .iter()
                    .zip(thetas)
                    .map(|(&(_, h, radial), theta)| {
                        if opts.mode == UvMode::Sphere {
                            let lat = h.atan2(radial);
                            DVec2::new(theta / TAU + 0.5, lat / PI + 0.5)
                        } else if opts.fit {
                            DVec2::new(
                                theta / TAU + 0.5,
                                (h + center[opts.axis] - lo[opts.axis]) / span[opts.axis],
                            )
                        } else {
                            DVec2::new(theta * mean_radius, h + center[opts.axis]) / opts.size
                        }
                    })
                    .collect()
            }
            UvMode::Unwrap => unreachable!("unwrap va aparte"),
        };
        mesh.faces[f].uv = uvs
            .into_iter()
            .map(|uv| DVec2::new(uv.x * cos - uv.y * sin, uv.x * sin + uv.y * cos) + offset)
            .collect();
    }
    Ok(())
}

use crate::unwrap::signed_area;
pub use crate::unwrap::unwrap;

// ---------------------------------------------------------------------------
// Diagnóstico.

/// Estado de las UV de una malla (para analyze).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UvStats {
    pub faces: usize,
    /// Caras sin UV propias mientras otras sí las tienen.
    pub missing: usize,
    /// Islas: grupos de caras unidas por aristas sin costura.
    pub islands: usize,
    /// Caras con la UV reflejada (giran al revés).
    pub mirrored: usize,
    /// Todas las UV caen en [0, 1] (textura única, no repetida).
    pub in_unit: bool,
    /// Fracción de [0, 1] ocupada y de lo ocupado que se solapa (solo con in_unit).
    pub coverage: f64,
    pub overlap: f64,
    /// Variación de la densidad de texel (área UV / área real): percentil 95
    /// entre percentil 5; 1 = uniforme.
    pub density_ratio: f64,
    /// Deformación angular media (cociente de los valores singulares,
    /// ponderado por área); 1 = sin deformar.
    pub stretch: f64,
}

/// Valores singulares (σ1 ≥ σ2) del paso de un triángulo 3D a su UV y su
/// área real; None si es degenerado.
pub(crate) fn singular_values(p: [DVec3; 3], q: [DVec2; 3]) -> Option<(f64, f64, f64)> {
    let e1 = p[1] - p[0];
    let n = e1.cross(p[2] - p[0]);
    let area3 = n.length() * 0.5;
    if area3 < 1e-18 {
        return None;
    }
    // Jacobiano del triángulo: de su plano (base local) a la UV.
    let x = e1.normalize();
    let y = n.normalize().cross(x);
    let (x1, x2, y2) = (e1.length(), (p[2] - p[0]).dot(x), (p[2] - p[0]).dot(y));
    let (d1, d2) = (q[1] - q[0], q[2] - q[0]);
    // [d1 d2] = J [[x1, x2], [0, y2]].
    let ju = DVec2::new(d1.x / x1, (d2.x - d1.x / x1 * x2) / y2);
    let jv = DVec2::new(d1.y / x1, (d2.y - d1.y / x1 * x2) / y2);
    let (a, b, c) = (ju.length_squared(), ju.dot(jv), jv.length_squared());
    let root = (((a - c) * 0.5).powi(2) + b * b).sqrt();
    Some((((a + c) * 0.5 + root).sqrt(), ((a + c) * 0.5 - root).max(0.0).sqrt(), area3))
}

pub fn uv_stats(mesh: &Mesh) -> Option<UvStats> {
    if !mesh.has_uv() {
        return None;
    }
    let mut st = UvStats { in_unit: true, ..UvStats::default() };
    let mut density: Vec<(f64, f64)> = Vec::new();
    let (mut stretch_sum, mut weight) = (0.0, 0.0);
    let mut tris: Vec<[DVec2; 3]> = Vec::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        let Some(uv) = face.uvs() else {
            st.missing += 1;
            continue;
        };
        st.faces += 1;
        let pts = mesh.corner_points(f);
        let mut uv_area = 0.0;
        for t in mesh.face_corner_tris(f) {
            let (p, q) = (t.map(|i| pts[i]), t.map(|i| uv[i]));
            let a2 = signed_area(q[0], q[1], q[2]);
            uv_area += a2;
            tris.push(q);
            if a2.abs() < 1e-18 {
                continue;
            }
            if let Some((s1, s2, area3)) = singular_values(p, q) {
                if s2 > 1e-12 {
                    stretch_sum += (s1 / s2) * area3;
                    weight += area3;
                }
            }
        }
        if uv_area < 0.0 {
            st.mirrored += 1;
        }
        let area3 = mesh.face_area(f);
        if area3 > 1e-15 {
            density.push((uv_area.abs() / area3, area3));
        }
        if uv.iter().any(|p| p.x < -1e-6 || p.y < -1e-6 || p.x > 1.0 + 1e-6 || p.y > 1.0 + 1e-6) {
            st.in_unit = false;
        }
    }
    if st.faces == mesh.faces.len() {
        st.missing = 0;
    }
    st.stretch = if weight > 0.0 { stretch_sum / weight } else { 1.0 };
    // Percentiles ponderados por área: las astillas no cuentan más que una cara grande.
    density.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = density.iter().map(|d| d.1).sum();
    let pct = |q: f64| -> f64 {
        let mut acc = 0.0;
        for (d, w) in &density {
            acc += w;
            if acc >= total * q {
                return *d;
            }
        }
        density.last().map_or(0.0, |d| d.0)
    };
    st.density_ratio = if density.is_empty() { 1.0 } else { pct(0.95) / pct(0.05).max(1e-300) };

    // Islas: caras unidas por aristas cuyas dos esquinas tienen la misma UV.
    let mut parent: Vec<usize> = (0..mesh.faces.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut by_edge: HashMap<(u32, u32), (usize, DVec2, DVec2)> = HashMap::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        let Some(uv) = face.uvs() else { continue };
        let verts = face.corner_verts();
        for (i, j) in face.corner_edges() {
            by_edge.insert((verts[i], verts[j]), (f, uv[i], uv[j]));
        }
    }
    for (&(a, b), &(f, ua, ub)) in &by_edge {
        if let Some(&(g, vb, va)) = by_edge.get(&(b, a)) {
            if ua.distance(va) < 1e-6 && ub.distance(vb) < 1e-6 {
                let (x, y) = (find(&mut parent, f), find(&mut parent, g));
                if x != y {
                    parent[x] = y;
                }
            }
        }
    }
    st.islands = (0..mesh.faces.len())
        .filter(|&f| mesh.faces[f].uvs().is_some() && find(&mut parent, f) == f)
        .count();

    // Ocupación y solapes en una rejilla de 256×256 sobre [0, 1].
    if st.in_unit {
        const N: usize = 256;
        let mut cover = vec![0u8; N * N];
        for t in &tris {
            let [a, b, c] = t.map(|p| p * N as f64);
            let area = (b - a).perp_dot(c - a);
            if area.abs() < 1e-12 {
                continue;
            }
            let (lo, hi) = (a.min(b).min(c), a.max(b).max(c));
            for y in (lo.y.floor().max(0.0) as usize)..(hi.y.ceil().min(N as f64) as usize) {
                for x in (lo.x.floor().max(0.0) as usize)..(hi.x.ceil().min(N as f64) as usize) {
                    let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                    let w0 = (c - b).perp_dot(p - b) / area;
                    let w1 = (a - c).perp_dot(p - c) / area;
                    if w0 > 0.0 && w1 > 0.0 && w0 + w1 < 1.0 {
                        cover[y * N + x] = cover[y * N + x].saturating_add(1);
                    }
                }
            }
        }
        let used = cover.iter().filter(|c| **c > 0).count();
        let over = cover.iter().filter(|c| **c > 1).count();
        st.coverage = used as f64 / (N * N) as f64;
        st.overlap = over as f64 / used.max(1) as f64;
    }
    Some(st)
}

impl UvStats {
    pub fn line(&self) -> String {
        let mut s = format!("UV: {} isla(s)", self.islands);
        if self.in_unit {
            s += &format!(", en [0, 1] ocupando el {:.0}%", self.coverage * 100.0);
            if self.overlap > 0.001 {
                s += &format!(", {:.0}% solapado", self.overlap * 100.0);
            }
        } else {
            s += ", se repiten (fuera de [0, 1])";
        }
        if self.density_ratio > 1.5 {
            s += &format!(", densidad de texel desigual (x{:.1})", self.density_ratio);
        }
        if self.stretch > 1.15 {
            s += &format!(", deformación media x{:.2}", self.stretch);
        }
        if self.mirrored > 0 {
            s += &format!(", {} caras reflejadas", self.mirrored);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::{cube, cylinder, sphere};

    fn all(m: &Mesh) -> Vec<bool> {
        vec![true; m.faces.len()]
    }

    fn proj(mode: UvMode) -> Projection {
        Projection { mode, axis: 1, size: 1.0, fit: false, rotation: 0.0, offset: [0.0; 2] }
    }

    /// Área UV con signo de cada cara (positiva = sin reflejar).
    fn uv_areas(m: &Mesh) -> Vec<f64> {
        m.faces
            .iter()
            .map(|f| {
                let uv = f.uvs().expect("tiene UV");
                (0..uv.len()).map(|i| uv[i].perp_dot(uv[(i + 1) % uv.len()])).sum::<f64>() * 0.5
            })
            .collect()
    }

    #[test]
    fn box_projection_is_upright_and_to_scale() {
        let mut m = cube([2.0, 1.0, 1.0], [1, 1, 1]).unwrap();
        let mask = all(&m);
        project(&mut m, &mask, proj(UvMode::Box)).unwrap();
        // Cada cara: área UV = área real y sin reflejar.
        for (f, a) in uv_areas(&m).iter().enumerate() {
            assert!((a - m.face_area(f)).abs() < 1e-9, "cara {f}: {a}");
        }
        let front = m.faces.iter().position(|f| m.tag_names[f.tags[0] as usize] == "front").unwrap();
        let (lo, hi) = m.faces[front]
            .uv
            .iter()
            .fold((DVec2::splat(9.0), DVec2::splat(-9.0)), |(l, h), p| (l.min(*p), h.max(*p)));
        assert!((hi - lo - DVec2::new(2.0, 1.0)).length() < 1e-9);
    }

    #[test]
    fn cylinder_and_sphere_wrap_without_seam_jumps() {
        let mut m = cylinder(0.5, None, 2.0, 16, true).unwrap();
        let mut p = proj(UvMode::Cylinder);
        p.fit = true;
        let mask = all(&m);
        project(&mut m, &mask, p).unwrap();
        for a in uv_areas(&m) {
            assert!(a > 0.0, "cara reflejada o cruzando la costura: {a}");
        }
        let mut s = sphere(1.0, 16, 8).unwrap();
        let mask = all(&s);
        project(&mut s, &mask, proj(UvMode::Sphere)).unwrap();
        let total: f64 = uv_areas(&s).iter().sum();
        assert!(uv_areas(&s).iter().all(|a| *a > 0.0));
        // Los triángulos de los polos ocupan media celda: 1 - 1/rings.
        assert!((total - 0.875).abs() < 1e-9, "{total}");
    }

    #[test]
    fn unwrap_packs_without_overlaps() {
        for (name, mut m) in [
            ("cubo", cube([1.0, 2.0, 0.5], [1, 1, 1]).unwrap()),
            ("cilindro", cylinder(0.5, None, 1.0, 24, true).unwrap()),
            ("esfera", sphere(1.0, 24, 12).unwrap()),
            ("toro", crate::primitives::torus(1.0, 0.3, 32, 16).unwrap()),
        ] {
            let mask = all(&m);
            let charts = unwrap(&mut m, &mask, 60.0, 0.01).unwrap();
            let areas = uv_areas(&m);
            assert!(areas.iter().all(|a| *a > 0.0), "{name}: caras reflejadas");
            for f in &m.faces {
                for p in &f.uv {
                    assert!(p.x >= 0.0 && p.y >= 0.0 && p.x <= 1.0 && p.y <= 1.0, "{name}: {p}");
                }
            }
            // Sin solapes: las áreas suman menos que el cuadrado y, muestreando,
            // ningún punto cae en dos caras.
            let total: f64 = areas.iter().sum();
            assert!(total < 1.0 && total > 0.4, "{name}: ocupa {total} con {charts} islas");
            assert_no_overlaps(name, &m);
        }
    }

    /// Ningún punto de una rejilla de 64×64 sobre [0, 1] cae en dos caras.
    fn assert_no_overlaps(name: &str, m: &Mesh) {
        let tris: Vec<[DVec2; 3]> = m
            .faces
            .iter()
            .flat_map(|f| (1..f.uv.len() - 1).map(move |i| [f.uv[0], f.uv[i], f.uv[i + 1]]))
            .collect();
        let inside = |t: &[DVec2; 3], p: DVec2| {
            let s = |a: DVec2, b: DVec2| (b - a).perp_dot(p - a);
            s(t[0], t[1]) > 1e-9 && s(t[1], t[2]) > 1e-9 && s(t[2], t[0]) > 1e-9
        };
        for y in 0..64 {
            for x in 0..64 {
                let p = DVec2::new(x as f64 + 0.5, y as f64 + 0.5) / 64.0;
                let hits = tris.iter().filter(|t| inside(t, p)).count();
                assert!(hits <= 1, "{name}: {hits} caras en {p}");
            }
        }
    }

    /// Cada lado de la UV de la cara es horizontal o vertical.
    fn is_upright_rect(uv: &[DVec2]) -> bool {
        uv.len() == 4
            && (0..4).all(|i| {
                let d = uv[(i + 1) % 4] - uv[i];
                d.x.abs() < 1e-9 || d.y.abs() < 1e-9
            })
    }

    #[test]
    fn unwrap_grid_regions_become_rectangles() {
        // Toro: rectángulos de celdas desplegados como rectángulos, que
        // llenan el cuadrado mucho mejor que las islas curvas de LSCM (~45 %).
        let mut m = crate::primitives::torus(1.0, 0.3, 32, 16).unwrap();
        let mask = all(&m);
        let charts = unwrap(&mut m, &mask, 60.0, 0.01).unwrap();
        assert!(m.faces.iter().all(|f| is_upright_rect(&f.uv)), "caras que no son rectángulos");
        let st = uv_stats(&m).unwrap();
        assert!(st.coverage > 0.7 && st.overlap < 0.001, "{charts} islas: {st:?}");
        assert!(st.stretch < 1.15 && st.mirrored == 0, "{st:?}");
        assert_no_overlaps("toro", &m);

        // El lateral de un cilindro (una sola fila de cuadriláteros) se
        // despliega en tiras rectas sin deformar; las tapas, por su lado.
        let mut m = cylinder(0.5, None, 1.0, 24, true).unwrap();
        let mask = all(&m);
        unwrap(&mut m, &mask, 60.0, 0.01).unwrap();
        let st = uv_stats(&m).unwrap();
        assert!(st.islands <= 4 && (st.stretch - 1.0).abs() < 1e-6, "{st:?}");
        // El lateral partido en dos mitades, cada una junto a una tapa (~69 %;
        // entero y voraz, ~60 %).
        assert!(st.coverage > 0.66, "{st:?}");
        let side: Vec<&crate::mesh::Face> = m.faces.iter().filter(|f| f.verts.len() == 4).collect();
        assert!(side.len() == 24 && side.iter().all(|f| is_upright_rect(&f.uv)));

        // Catmull-Clark de un cubo: vértices de valencia 3 donde la rejilla
        // no sigue; los rectángulos no los cruzan y nada se solapa.
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        crate::subdivide::subdivide(&mut m, 3, true, Default::default()).unwrap();
        let mask = all(&m);
        let charts = unwrap(&mut m, &mask, 60.0, 0.01).unwrap();
        let st = uv_stats(&m).unwrap();
        assert!(st.overlap < 0.001 && st.mirrored == 0 && st.stretch < 1.15, "{charts} islas: {st:?}");
        assert_no_overlaps("cubo subdividido", &m);
    }

    #[test]
    fn stats_report_overlaps_and_missing() {
        let mut m = cube([1.0; 3], [1, 1, 1]).unwrap();
        let mask = all(&m);
        unwrap(&mut m, &mask, 60.0, 0.01).unwrap();
        let st = uv_stats(&m).unwrap();
        assert_eq!((st.islands, st.missing, st.mirrored), (6, 0, 0), "{st:?}");
        assert!(st.in_unit && st.overlap < 0.001 && (st.stretch - 1.0).abs() < 1e-6, "{st:?}");
        assert!((st.density_ratio - 1.0).abs() < 1e-6);
        // Caja con fit: las caras opuestas se solapan.
        let mut p = proj(UvMode::Box);
        p.fit = true;
        project(&mut m, &mask, p).unwrap();
        let st = uv_stats(&m).unwrap();
        assert!(st.overlap > 0.9, "{st:?}");
        // Una cara sin UV.
        m.faces[0].uv.clear();
        assert_eq!(uv_stats(&m).unwrap().missing, 1);
    }

    #[test]
    fn unwrap_cylinder_side_is_not_distorted() {
        // Las islas de un cilindro son desarrollables: LSCM las deja sin
        // deformar, así que cada cara conserva su forma (escala común).
        let mut m = cylinder(0.5, None, 1.0, 24, true).unwrap();
        let mask = all(&m);
        unwrap(&mut m, &mask, 60.0, 0.01).unwrap();
        let areas = uv_areas(&m);
        let ratios: Vec<f64> = (0..m.faces.len()).map(|f| areas[f] / m.face_area(f)).collect();
        let (lo, hi) = ratios.iter().fold((f64::INFINITY, 0.0f64), |(l, h), r| (l.min(*r), h.max(*r)));
        assert!(hi / lo < 1.01, "densidad de texel de {lo} a {hi}");
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use crate::primitives::{cube, cylinder, sphere, torus};

    #[test]
    #[ignore]
    fn unwrap_quality() {
        for (name, mut m, angle) in [
            ("cubo", cube([1.0, 2.0, 0.5], [1, 1, 1]).unwrap(), 60.0),
            ("cilindro", cylinder(0.5, None, 1.0, 24, true).unwrap(), 60.0),
            ("esfera", sphere(1.0, 24, 12).unwrap(), 60.0),
            ("toro", torus(1.0, 0.3, 32, 16).unwrap(), 60.0),
            ("toro45", torus(1.0, 0.3, 48, 24).unwrap(), 45.0),
            ("esfera-caras", sphere(1.0, 32, 16).unwrap(), 1.0),
            ("cubo-seg", cube([1.0, 1.0, 1.0], [8, 8, 8]).unwrap(), 30.0),
            ("toro-denso", torus(1.0, 0.3, 192, 96).unwrap(), 60.0),
            ("cono", cylinder(0.5, Some(0.2), 1.0, 32, true).unwrap(), 60.0),
            ("plano", crate::primitives::plane([2.0, 1.0], [32, 16]).unwrap(), 60.0),
        ] {
            let mask = vec![true; m.faces.len()];
            let t = std::time::Instant::now();
            let n = unwrap(&mut m, &mask, angle, 0.01).unwrap();
            let st = uv_stats(&m).unwrap();
            println!(
                "{name}: {n} islas, {:?}, deformación {:.3}, densidad x{:.2} — {}",
                t.elapsed(),
                st.stretch,
                st.density_ratio,
                st.line()
            );
        }
    }
}
