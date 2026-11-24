//! Diagnóstico de una malla: tamaño, topología y problemas habituales.

use std::collections::{HashMap, HashSet};

use glam::DVec3;

use crate::mesh::{edge_key, Mesh};
use crate::select::tag_summary;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshReport {
    pub vertices: usize,
    pub faces: usize,
    pub triangles: usize,
    pub tris: usize,
    pub quads: usize,
    pub ngons: usize,
    /// Caras con agujeros (contornos interiores; cuentan también como n-gonos
    /// salvo que su contorno sea un triángulo o un cuadrilátero).
    pub holed_faces: usize,
    pub bbox: Option<(DVec3, DVec3)>,
    pub area: f64,
    /// Solo si la malla es cerrada y coherente; negativo = normales hacia dentro.
    pub volume: Option<f64>,
    /// Aristas con una sola cara: agujeros o bordes abiertos.
    pub boundary_edges: usize,
    /// Aristas con más de dos caras.
    pub nonmanifold_edges: usize,
    /// Aristas entre dos caras con orientación opuesta (normales incoherentes).
    pub inconsistent_edges: usize,
    pub degenerate_faces: usize,
    /// Piezas sueltas (conectadas por aristas).
    pub components: usize,
    /// Pares de caras de una misma pieza que se atraviesan.
    pub self_intersections: usize,
    /// Pares de piezas distintas que se atraviesan (habitual al modelar por
    /// partes; para imprimir conviene unirlas con boolean union).
    pub overlapping_pieces: usize,
    pub tags: String,
    pub uv: Option<crate::uv::UvStats>,
    /// Caras con color por vértice.
    pub colored_faces: usize,
    /// Cada máscara: nombre, vértices en los que vale más de 0 y valor máximo.
    pub masks: Vec<(String, usize, f64)>,
}

pub fn analyze(mesh: &Mesh) -> MeshReport {
    let mut r = MeshReport {
        vertices: mesh.positions.len(),
        faces: mesh.faces.len(),
        triangles: mesh.triangle_count(),
        bbox: mesh.bbox(),
        tags: tag_summary(mesh),
        uv: crate::uv::uv_stats(mesh),
        colored_faces: mesh.faces.iter().filter(|f| f.colors().is_some()).count(),
        masks: (0..mesh.mask_names.len())
            .map(|m| {
                let values = mesh.vertex_mask(m);
                let used = values.iter().filter(|x| **x > 0.0).count();
                (mesh.mask_names[m].clone(), used, values.iter().copied().fold(0.0, f64::max))
            })
            .collect(),
        ..MeshReport::default()
    };
    let scale = r.bbox.map(|(lo, hi)| (hi - lo).length()).unwrap_or(1.0).max(1e-9);
    let mut directed: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        match f.verts.len() {
            3 => r.tris += 1,
            4 => r.quads += 1,
            _ => r.ngons += 1,
        }
        let area = mesh.face_area(fi);
        r.area += area;
        r.holed_faces += f.has_holes() as usize;
        let mut unique = f.corner_verts();
        unique.sort_unstable();
        unique.dedup();
        if area < scale * scale * 1e-12 || unique.len() != f.corner_count() {
            r.degenerate_faces += 1;
        }
        for (a, b) in f.edges() {
            let entry = directed.entry(edge_key(a, b)).or_default();
            if a < b {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
    }
    for (forward, backward) in directed.values() {
        match forward + backward {
            1 => r.boundary_edges += 1,
            2 if *forward != 1 => r.inconsistent_edges += 1,
            2 => {}
            _ => r.nonmanifold_edges += 1,
        }
    }

    // Componentes conectadas por aristas.
    let mut parent: Vec<usize> = (0..mesh.positions.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut used = vec![false; mesh.positions.len()];
    for f in &mesh.faces {
        // Con agujeros, la cara une también sus contornos.
        let first = f.verts.first().copied();
        for (a, b) in f.edges().chain(f.holes.iter().filter_map(|h| Some((first?, h[0])))) {
            used[a as usize] = true;
            let (x, y) = (find(&mut parent, a as usize), find(&mut parent, b as usize));
            if x != y {
                parent[x] = y;
            }
        }
    }
    r.components = (0..parent.len()).filter(|&v| used[v] && find(&mut parent, v) == v).count();
    let piece: Vec<usize> = mesh
        .faces
        .iter()
        .map(|f| f.verts.first().map_or(0, |&v| find(&mut parent, v as usize)))
        .collect();
    (r.self_intersections, r.overlapping_pieces) = intersections(mesh, &piece, scale);

    if r.boundary_edges == 0 && r.nonmanifold_edges == 0 && r.inconsistent_edges == 0 && r.faces > 0 {
        let mut volume = 0.0;
        // En abanico por contorno: en una cara plana, los de los agujeros restan.
        for lp in mesh.faces.iter().flat_map(|f| f.loops()) {
            let p0 = mesh.positions[lp[0] as usize];
            for i in 1..lp.len() - 1 {
                let p1 = mesh.positions[lp[i] as usize];
                let p2 = mesh.positions[lp[i + 1] as usize];
                volume += p0.dot(p1.cross(p2));
            }
        }
        r.volume = Some(volume / 6.0);
    }
    r
}

/// Triángulos que se atraviesan: (pares de caras de una misma pieza, pares de
/// piezas). Los triángulos que comparten un vértice no se comparan, y tocarse
/// sin cruzarse (caras apoyadas, aristas en contacto) no cuenta.
fn intersections(mesh: &Mesh, piece: &[usize], scale: f64) -> (usize, usize) {
    struct Tri {
        p: [DVec3; 3],
        v: [u32; 3],
        face: usize,
        lo: DVec3,
        hi: DVec3,
    }
    let mut tris = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let (pts, verts) = (mesh.corner_points(fi), f.corner_verts());
        for t in mesh.face_corner_tris(fi) {
            let p = t.map(|i| pts[i]);
            tris.push(Tri {
                p,
                v: t.map(|i| verts[i]),
                face: fi,
                lo: p[0].min(p[1]).min(p[2]),
                hi: p[0].max(p[1]).max(p[2]),
            });
        }
    }
    if tris.len() < 2 {
        return (0, 0);
    }
    let eps = scale * 1e-7;
    // Rejilla uniforme: celdas del tamaño medio de un triángulo.
    let mean = tris.iter().map(|t| (t.hi - t.lo).max_element()).sum::<f64>() / tris.len() as f64;
    let cell = mean.max(scale / 256.0).max(1e-9);
    let key = |p: DVec3| (p / cell).floor().as_i64vec3();
    let mut grid: HashMap<glam::I64Vec3, Vec<u32>> = HashMap::new();
    for (i, t) in tris.iter().enumerate() {
        let (a, b) = (key(t.lo), key(t.hi));
        for x in a.x..=b.x {
            for y in a.y..=b.y {
                for z in a.z..=b.z {
                    grid.entry(glam::I64Vec3::new(x, y, z)).or_default().push(i as u32);
                }
            }
        }
    }
    let mut faces = HashSet::new();
    let mut pieces = HashSet::new();
    for (cell_key, list) in &grid {
        for (n, &i) in list.iter().enumerate() {
            for &j in &list[n + 1..] {
                let (a, b) = (&tris[i as usize], &tris[j as usize]);
                let shared = a.v.iter().filter(|v| b.v.contains(v)).count();
                // Las vecinas por una arista no pueden cruzarse sin solaparse.
                if a.face == b.face || shared >= 2 {
                    continue;
                }
                let (lo, hi) = (a.lo.max(b.lo), a.hi.min(b.hi));
                // Cada par se prueba solo en la celda donde empieza su solape.
                if lo.cmpgt(hi + eps).any() || key(lo) != *cell_key {
                    continue;
                }
                let hit = if shared == 1 {
                    // Comparten un vértice: se cruzan si el lado opuesto de una
                    // atraviesa la otra.
                    let opposite = |t: &[DVec3; 3], v: &[u32; 3], other: &[u32; 3]| -> (DVec3, DVec3) {
                        let k = (0..3).find(|&k| other.contains(&v[k])).expect("compartido");
                        (t[(k + 1) % 3], t[(k + 2) % 3])
                    };
                    let (a1, a2) = opposite(&a.p, &a.v, &b.v);
                    let (b1, b2) = opposite(&b.p, &b.v, &a.v);
                    segment_crosses(a1, a2, &b.p, eps)
                        || segment_crosses(b1, b2, &a.p, eps)
                        || coplanar_overlap(&a.p, &b.p, eps)
                } else {
                    triangles_cross(&a.p, &b.p, eps) || coplanar_overlap(&a.p, &b.p, eps)
                };
                if !hit {
                    continue;
                }
                let (pa, pb) = (piece[a.face], piece[b.face]);
                if pa == pb {
                    faces.insert((a.face.min(b.face), a.face.max(b.face)));
                } else {
                    pieces.insert((pa.min(pb), pa.max(pb)));
                }
            }
        }
    }
    (faces.len(), pieces.len())
}

/// Dos triángulos en el mismo plano, mirando al mismo lado, que se solapan
/// (superficies duplicadas que parpadean al dibujarse). Tocarse por el borde
/// o apoyarse cara contra cara (normales opuestas) no cuenta.
fn coplanar_overlap(a: &[DVec3; 3], b: &[DVec3; 3], eps: f64) -> bool {
    let na = (a[1] - a[0]).cross(a[2] - a[0]);
    let nb = (b[1] - b[0]).cross(b[2] - b[0]);
    let (la, lb) = (na.length(), nb.length());
    if la < 1e-18 || lb < 1e-18 {
        return false;
    }
    let n = na / la;
    if n.dot(nb / lb) < 1.0 - 1e-9 || b.iter().any(|p| (*p - a[0]).dot(n).abs() > eps) {
        return false;
    }
    // Separación de ejes en 2D: si algún lado separa los triángulos (o solo
    // se tocan), no se solapan.
    let (s, t) = crate::attrs::plane_basis(n);
    let to2 = |p: &DVec3| glam::DVec2::new(p.dot(s), p.dot(t));
    let (pa, pb) = (a.map(|p| to2(&p)), b.map(|p| to2(&p)));
    for tri in [&pa, &pb] {
        for i in 0..3 {
            let edge = tri[(i + 1) % 3] - tri[i];
            let axis = glam::DVec2::new(-edge.y, edge.x).normalize_or_zero();
            let range = |q: &[glam::DVec2; 3]| {
                q.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                    let d = p.dot(axis);
                    (lo.min(d), hi.max(d))
                })
            };
            let ((alo, ahi), (blo, bhi)) = (range(&pa), range(&pb));
            if ahi <= blo + eps || bhi <= alo + eps {
                return false;
            }
        }
    }
    true
}

/// Un lado de un triángulo atraviesa el otro triángulo (por dentro, no por el borde).
fn triangles_cross(a: &[DVec3; 3], b: &[DVec3; 3], eps: f64) -> bool {
    (0..3).any(|i| segment_crosses(a[i], a[(i + 1) % 3], b, eps))
        || (0..3).any(|i| segment_crosses(b[i], b[(i + 1) % 3], a, eps))
}

fn segment_crosses(p: DVec3, q: DVec3, t: &[DVec3; 3], eps: f64) -> bool {
    let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
    if n == DVec3::ZERO {
        return false;
    }
    let (d0, d1) = ((p - t[0]).dot(n), (q - t[0]).dot(n));
    if !((d0 > eps && d1 < -eps) || (d0 < -eps && d1 > eps)) {
        return false;
    }
    let x = p + (q - p) * (d0 / (d0 - d1));
    (0..3).all(|i| {
        let (u, v) = (t[i], t[(i + 1) % 3]);
        (v - u).cross(x - u).dot(n) > eps * (v - u).length().max(eps)
    })
}

fn fmt_len(x: f64) -> String {
    if x.abs() >= 1.0 {
        format!("{x:.2}")
    } else if x.abs() >= 0.01 {
        format!("{x:.3}")
    } else {
        format!("{x:.4}")
    }
}

pub fn fmt_vec(v: DVec3) -> String {
    format!("[{}, {}, {}]", fmt_len(v.x), fmt_len(v.y), fmt_len(v.z))
}

impl MeshReport {
    pub fn size(&self) -> Option<DVec3> {
        self.bbox.map(|(lo, hi)| hi - lo)
    }

    /// Problemas, en lenguaje llano; vacío si la malla está limpia.
    pub fn issues(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.faces == 0 {
            out.push("malla vacía".into());
            return out;
        }
        if self.boundary_edges > 0 {
            out.push(format!(
                "{} aristas de borde: la malla está abierta (agujeros o caras sueltas)",
                self.boundary_edges
            ));
        }
        if self.nonmanifold_edges > 0 {
            out.push(format!(
                "{} aristas no-manifold (compartidas por más de 2 caras)",
                self.nonmanifold_edges
            ));
        }
        if self.inconsistent_edges > 0 {
            out.push(format!(
                "{} aristas entre caras con normales opuestas: usa flip en las caras invertidas",
                self.inconsistent_edges
            ));
        }
        if matches!(self.volume, Some(v) if v < 0.0) {
            out.push("volumen negativo: las normales apuntan hacia dentro (flip)".into());
        }
        if self.self_intersections > 0 {
            out.push(format!(
                "{} pares de caras de una misma pieza se atraviesan (autointersección)",
                self.self_intersections
            ));
        }
        if self.degenerate_faces > 0 {
            out.push(format!(
                "{} caras degeneradas (sin área o con vértices repetidos)",
                self.degenerate_faces
            ));
        }
        if let Some(uv) = self.uv.as_ref().filter(|uv| uv.missing > 0) {
            out.push(format!(
                "{} caras sin UV (las crearon ops posteriores a uv; se exportan con proyección de caja): \
                 mueve la op uv al final",
                uv.missing
            ));
        }
        out
    }

    /// Una línea: tamaño, recuento y estado.
    pub fn brief(&self) -> String {
        let size = self.size().map(|s| format!("{} m", fmt_vec(s))).unwrap_or_else(|| "vacía".into());
        let state = if self.issues().is_empty() {
            if self.volume.is_some() {
                "cerrada".to_string()
            } else {
                "ok".to_string()
            }
        } else {
            format!("{} problema(s)", self.issues().len())
        };
        format!(
            "{size}, {} vért, {} caras ({} tris), {} pieza(s), {state}",
            self.vertices, self.faces, self.triangles, self.components
        )
    }

    pub fn full(&self) -> String {
        let mut s = String::new();
        if let Some((lo, hi)) = self.bbox {
            s.push_str(&format!("tamaño {} m, de {} a {}\n", fmt_vec(hi - lo), fmt_vec(lo), fmt_vec(hi)));
        }
        let holed = match self.holed_faces {
            0 => String::new(),
            n => format!(", {n} con agujeros"),
        };
        s.push_str(&format!(
            "{} vértices, {} caras ({} triángulos, {} quads, {} n-gonos{holed}), {} triángulos al exportar\n",
            self.vertices, self.faces, self.tris, self.quads, self.ngons, self.triangles
        ));
        s.push_str(&format!("{} pieza(s), área {:.4} m²", self.components, self.area));
        match self.volume {
            Some(v) => s.push_str(&format!(", volumen {:.5} m³ (cerrada)\n", v.abs())),
            None => s.push_str(", sin volumen (malla abierta o con normales incoherentes)\n"),
        }
        s.push_str(&format!("etiquetas: {}\n", self.tags));
        if let Some(uv) = &self.uv {
            s.push_str(&uv.line());
            s.push('\n');
        }
        if self.colored_faces > 0 {
            s.push_str(&format!("color por vértice en {} de {} caras\n", self.colored_faces, self.faces));
        }
        if !self.masks.is_empty() {
            let list: Vec<String> = self
                .masks
                .iter()
                .map(|(name, used, max)| format!("{name} ({used} vértices, hasta {max:.2})"))
                .collect();
            s.push_str(&format!("máscaras: {}\n", list.join(", ")));
        }
        if self.overlapping_pieces > 0 {
            s.push_str(&format!(
                "{} pares de piezas se atraviesan (para imprimir, únelas con boolean union)\n",
                self.overlapping_pieces
            ));
        }
        let issues = self.issues();
        if issues.is_empty() {
            s.push_str("sin problemas\n");
        } else {
            for i in issues {
                s.push_str(&format!("! {i}\n"));
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::evaluate_ops;
    use modeleasy_core::Op;

    fn report(json: &str) -> MeshReport {
        let ops: Vec<Op> = serde_json::from_str(json).unwrap();
        analyze(&evaluate_ops(&ops).unwrap())
    }

    #[test]
    fn finds_crossing_faces() {
        // Dos cubos que se atraviesan: piezas solapadas, no autointersección.
        let r = report(r#"[{"op": "cube"}, {"op": "cube", "center": [0.5, 0.3, 0.2]}]"#);
        assert_eq!((r.self_intersections, r.overlapping_pieces), (0, 1), "{r:?}");
        assert!(r.issues().is_empty());
        assert!(r.full().contains("se atraviesan"));

        // Apoyados cara con cara o separados: nada.
        let r = report(
            r#"[{"op": "cube"}, {"op": "cube", "center": [1, 0, 0]}, {"op": "sphere", "center": [5, 0, 0]}]"#,
        );
        assert_eq!((r.self_intersections, r.overlapping_pieces), (0, 0), "{r:?}");

        // Una pieza que se dobla sobre sí misma.
        // Hundir un hueco más que el grosor: sus paredes atraviesan la base.
        let r = report(
            r#"[{"op": "cube"}, {"op": "inset", "amount": 0.1, "select": "top", "tag": "h"},
            {"op": "extrude", "distance": -1.5, "select": "h"}]"#,
        );
        assert!(r.self_intersections > 0, "{r:?}");
        assert!(r.issues().iter().any(|i| i.contains("autointersección")));

        // Dos caras que comparten un vértice y se cruzan.
        let mut m = Mesh::new();
        for p in [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.2, 0.2, -1.0], [0.2, 0.2, 1.0]] {
            m.add_vertex(DVec3::from(p));
        }
        m.add_face(vec![0, 1, 2], &[]);
        m.add_face(vec![0, 3, 4], &[]);
        assert_eq!(analyze(&m).self_intersections, 1);
        m.positions[4] = DVec3::new(0.2, 0.2, -0.5);
        assert_eq!(analyze(&m).self_intersections, 0);

        // Una cara duplicada encima de otra (mismo plano y sentido).
        let r = report(r#"[{"op": "cube"}, {"op": "plane", "size": [0.5, 0.5], "center": [0, 0.5, 0]}]"#);
        assert_eq!(r.overlapping_pieces, 1, "{r:?}");

        // Las primitivas solas están limpias.
        for p in ["cube", "sphere", "torus", "cylinder"] {
            let r = report(&format!(r#"[{{"op": "{p}"}}, {{"op": "subdivide"}}]"#));
            assert_eq!((r.self_intersections, r.overlapping_pieces), (0, 0), "{p}: {r:?}");
        }
    }
}
