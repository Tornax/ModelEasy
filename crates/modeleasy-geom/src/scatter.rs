//! `scatter`: copias de una malla repartidas al azar por la superficie.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use glam::{DMat4, DQuat, DVec3, IVec3};
use modeleasy_core::field::{Inputs, Kind, Program, Value};
use modeleasy_core::{Align, Field};

use crate::mesh::{Face, Mesh, MAX_MASKS};

/// Puntos que se pueden probar como mucho (count o density × área).
pub const MAX_POINTS: usize = 200_000;

/// Caras que pueden sumar las copias.
const MAX_COPY_FACES: usize = 2_000_000;

pub struct Params<'a> {
    /// Nombre del objeto que se reparte (el de sus instancias en el `.glb`).
    pub object: &'a str,
    pub count: Option<u32>,
    pub density: Option<f64>,
    pub weight: Option<&'a Field>,
    pub spacing: f64,
    pub seed: u32,
    pub align: Align,
    pub rotation: Option<&'a Field>,
    pub scale: Option<&'a Field>,
    pub tag: Option<&'a str>,
}

/// Copias que puso un `scatter`, para exportarlas como instancias
/// (EXT_mesh_gpu_instancing) en vez de como caras de la malla.
#[derive(Clone, Debug, PartialEq)]
pub struct Copies {
    /// Objeto que se repartió.
    pub object: String,
    /// Su malla, en su espacio (como la copia `scatter`).
    pub source: Arc<Mesh>,
    /// Colocación de cada copia en la malla.
    pub matrices: Vec<DMat4>,
    /// Primera cara de la primera copia; las de cada copia van seguidas.
    pub first_face: usize,
}

impl Copies {
    /// Caras de la malla que ocupan las copias.
    pub fn faces(&self) -> Range<usize> {
        self.first_face..self.first_face + self.matrices.len() * self.source.faces.len()
    }

    /// Si las caras de las copias siguen como las dejó `scatter` (mismos
    /// puntos, materiales, UV, color, máscaras y sombreado): una op de
    /// después que las cambie, o que cambie cuántas caras hay delante,
    /// hace que se exporten como caras de la malla.
    pub fn intact(&self, mesh: &Mesh) -> bool {
        let src = &*self.source;
        let n = src.faces.len();
        if n == 0 || self.faces().end > mesh.faces.len() {
            return false;
        }
        fn material<'m>(m: &'m Mesh, f: &Face) -> Option<&'m str> {
            f.material.map(|i| m.material_names[i as usize].as_str())
        }
        // Máscaras de la copia en el orden de la malla (append las reordena por nombre).
        let mask_map: Vec<Option<usize>> =
            src.mask_names.iter().map(|name| mesh.mask_names.iter().position(|m| m == name)).collect();
        let masks_of = |s: &Face| -> Option<Vec<[f32; MAX_MASKS]>> {
            let m = s.masks()?;
            Some(
                m.iter()
                    .map(|sm| {
                        let mut want = [0.0; MAX_MASKS];
                        for (i, to) in mask_map.iter().enumerate() {
                            if let Some(to) = to {
                                want[*to] = sm[i];
                            }
                        }
                        want
                    })
                    .collect(),
            )
        };
        // Sin color es blanco y sin máscaras, 0 (paint y mask rellenan así las demás caras).
        let same_colors = |a: &Face, s: &Face| match (a.colors(), s.colors()) {
            (Some(x), Some(y)) => x == y,
            (Some(c), None) | (None, Some(c)) => c.iter().all(|c| *c == [1.0; 4]),
            (None, None) => true,
        };
        let same_masks = |a: &Face, s: &Face| match (a.masks(), masks_of(s)) {
            (Some(x), Some(y)) => x == &y[..],
            (Some(m), None) => m.iter().all(|m| m.iter().all(|v| *v == 0.0)),
            (None, Some(m)) => m.iter().all(|m| m.iter().all(|v| *v == 0.0)),
            (None, None) => true,
        };
        self.matrices.iter().enumerate().all(|(i, m)| {
            mesh.faces[self.first_face + i * n..][..n].iter().zip(&src.faces).all(|(a, s)| {
                a.verts.len() == s.verts.len()
                    && a.holes.len() == s.holes.len()
                    && a.holes.iter().zip(&s.holes).all(|(x, y)| x.len() == y.len())
                    && a.all_verts()
                        .zip(s.all_verts())
                        .all(|(va, vs)| mesh.positions[va as usize] == m.transform_point3(src.positions[vs as usize]))
                    && material(mesh, a) == material(src, s)
                    && a.uv == s.uv
                    && same_colors(a, s)
                    && a.shading == s.shading
                    && same_masks(a, s)
            })
        })
    }
}

/// Generador pseudoaleatorio (splitmix64): reproducible con la misma semilla.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Un triángulo de la superficie: cara y esquinas.
struct Tri {
    face: usize,
    corners: [usize; 3],
}

/// Entradas de los campos en un punto del triángulo (pesos baricéntricos `w`).
fn point_inputs(mesh: &Mesh, t: &Tri, w: [f64; 3]) -> Inputs {
    let face = &mesh.faces[t.face];
    let verts = face.corner_verts();
    let mix = |f: &dyn Fn(usize) -> DVec3| (0..3).map(|k| f(t.corners[k]) * w[k]).sum::<DVec3>();
    let p = mix(&|c| mesh.positions[verts[c] as usize]);
    let uv = face.uvs().map_or(DVec3::ZERO, |uv| mix(&|c| DVec3::new(uv[c].x, uv[c].y, 0.0)));
    let color = face.colors().map_or(DVec3::ONE, |col| mix(&|c| DVec3::new(col[c][0] as f64, col[c][1] as f64, col[c][2] as f64)));
    let mut mask = [0.0; 4];
    if let Some(m) = face.masks() {
        for (k, o) in mask.iter_mut().enumerate().take(MAX_MASKS) {
            *o = (0..3).map(|i| m[t.corners[i]][k] as f64 * w[i]).sum();
        }
    }
    Inputs { p, n: mesh.face_normal(t.face), uv, color, mask }
}

/// Reparte copias de `source` por las caras marcadas de `mesh`. Devuelve
/// cuántas puso.
pub fn scatter(mesh: &mut Mesh, selected: &[bool], source: &Mesh, params: &Params) -> Result<usize, String> {
    if source.is_empty() {
        return Err("el objeto que se reparte no tiene malla".into());
    }
    if !(params.spacing.is_finite() && params.spacing >= 0.0) {
        return Err("spacing debe ser un número de metros ≥ 0".into());
    }
    if let Some(t) = params.tag {
        if t.trim().is_empty() {
            return Err("tag no puede estar vacía".into());
        }
    }
    let weight = params.weight.map(|f| crate::field::compile(mesh, f, "weight", &[Kind::Number])).transpose()?;
    let rotation = params.rotation.map(|f| crate::field::compile(mesh, f, "rotation", &[])).transpose()?;
    let scale = params.scale.map(|f| crate::field::compile(mesh, f, "scale", &[])).transpose()?;

    // Triángulos de la selección con su área acumulada.
    let mut tris = Vec::new();
    let mut cdf = Vec::new();
    let mut total = 0.0;
    for f in (0..mesh.faces.len()).filter(|&f| selected[f]) {
        let points = mesh.corner_points(f);
        for c in mesh.face_corner_tris(f) {
            let area = 0.5 * (points[c[1]] - points[c[0]]).cross(points[c[2]] - points[c[0]]).length();
            if area > 0.0 {
                total += area;
                tris.push(Tri { face: f, corners: c });
                cdf.push(total);
            }
        }
    }
    if tris.is_empty() {
        return Err("la selección no tiene superficie".into());
    }
    let wanted = match (params.count, params.density) {
        (Some(_), Some(_)) => return Err("usa count o density, no los dos".into()),
        (Some(c), None) => c as f64,
        (None, Some(d)) if d.is_finite() && d > 0.0 => (d * total).round(),
        (None, Some(_)) => return Err("density debe ser mayor que 0 (puntos por m²)".into()),
        (None, None) => return Err("scatter pide count (puntos) o density (puntos por m²)".into()),
    };
    if wanted > MAX_POINTS as f64 {
        return Err(format!("{wanted} puntos es demasiado (como mucho {MAX_POINTS}): baja count o density"));
    }

    let mut rng = Rng(0x5EED_0000_0000_0000 ^ params.seed as u64);
    let cell = |p: DVec3| (p / params.spacing).floor().as_ivec3();
    let mut grid: HashMap<IVec3, Vec<DVec3>> = HashMap::new();
    let mut placed = Vec::new();
    for _ in 0..wanted as usize {
        // Siempre cuatro números por punto: lo que se descarta no cambia los demás.
        let (a, b, c, keep) = (rng.next(), rng.next(), rng.next(), rng.next());
        let t = &tris[cdf.partition_point(|x| *x < a * total).min(tris.len() - 1)];
        let (r1, r2) = (b.sqrt(), c);
        let w = [1.0 - r1, r1 * (1.0 - r2), r1 * r2];
        let at = point_inputs(mesh, t, w);
        if let Some(prog) = &weight {
            if keep >= prog.number(&at).clamp(0.0, 1.0) {
                continue;
            }
        }
        if params.spacing > 0.0 {
            let k = cell(at.p);
            let near = (-1..=1).any(|dx| {
                (-1..=1).any(|dy| {
                    (-1..=1).any(|dz| {
                        grid.get(&(k + IVec3::new(dx, dy, dz)))
                            .is_some_and(|ps| ps.iter().any(|q| q.distance_squared(at.p) < params.spacing * params.spacing))
                    })
                })
            });
            if near {
                continue;
            }
            grid.entry(k).or_default().push(at.p);
        }
        placed.push(at);
    }
    if placed.len() * source.faces.len() > MAX_COPY_FACES {
        return Err(format!(
            "{} copias de {} caras pasan de {MAX_COPY_FACES} caras: baja count o density, o simplifica el objeto",
            placed.len(),
            source.faces.len()
        ));
    }

    let tag = params.tag.map(|t| mesh.tag_id(t));
    let first_face = mesh.faces.len();
    let mut matrices = Vec::with_capacity(placed.len());
    for at in &placed {
        let m = copy_matrix(at, params.align, rotation.as_ref(), scale.as_ref());
        let mut copy = source.clone();
        copy.transform(m);
        let before = mesh.faces.len();
        mesh.append(&copy);
        if let Some(t) = tag {
            for f in &mut mesh.faces[before..] {
                f.add_tag(t);
            }
        }
        matrices.push(m);
    }
    // Las copias en espejo (escala negativa) dan la vuelta a sus caras: esas
    // se quedan solo como caras de la malla.
    if !matrices.is_empty() && matrices.iter().all(|m| m.determinant() > 0.0 && m.is_finite()) {
        let mut source = source.clone();
        source.copies.clear();
        mesh.copies.push(Copies { object: params.object.to_string(), source: Arc::new(source), matrices, first_face });
    }
    Ok(placed.len())
}

/// Colocación de una copia: en el punto, con su +Y según `align`, girada y
/// escalada por los campos.
fn copy_matrix(at: &Inputs, align: Align, rotation: Option<&Program>, scale: Option<&Program>) -> DMat4 {
    let up = match align {
        Align::Normal if at.n.length_squared() > 0.5 => at.n,
        _ => DVec3::Y,
    };
    let mut q = DQuat::from_rotation_arc(DVec3::Y, up);
    match rotation.map(|r| r.eval(at)) {
        Some(Value::Number(deg)) => q *= DQuat::from_rotation_y(deg.to_radians()),
        Some(Value::Vector(v)) => q *= modeleasy_core::euler_quat(v.to_array()),
        None => {}
    }
    let s = match scale.map(|s| s.eval(at)) {
        Some(v) => v.vector(),
        None => DVec3::ONE,
    };
    DMat4::from_scale_rotation_translation(s, q, at.p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::evaluate_ops;
    use modeleasy_core::Op;

    fn mesh(json: &str) -> Mesh {
        let ops: Vec<Op> = serde_json::from_str(json).unwrap();
        evaluate_ops(&ops).unwrap()
    }

    fn params<'a>() -> Params<'a> {
        Params {
            object: "copia",
            count: Some(50),
            density: None,
            weight: None,
            spacing: 0.0,
            seed: 0,
            align: Align::Normal,
            rotation: None,
            scale: None,
            tag: Some("copia"),
        }
    }

    #[test]
    fn copies_sit_on_the_selection_and_follow_the_normal() {
        let mut ground = mesh(r#"[{"op":"cube","size":[4,1,4],"center":[0,-0.5,0]}]"#);
        let sel: Vec<bool> = {
            let top = ground.find_tag("top").unwrap();
            ground.faces.iter().map(|f| f.has_tag(top)).collect()
        };
        // Un poste de 0.2 m de alto con la base en su origen.
        let post = mesh(r#"[{"op":"cube","size":[0.02,0.2,0.02],"center":[0,0.1,0]}]"#);
        let before = ground.faces.len();
        let n = scatter(&mut ground, &sel, &post, &params()).unwrap();
        assert_eq!(n, 50);
        assert_eq!(ground.faces.len(), before + 50 * 6);
        let tag = ground.find_tag("copia").unwrap();
        for f in before..ground.faces.len() {
            assert!(ground.faces[f].has_tag(tag));
            for p in ground.face_points(f) {
                assert!(p.y > -1e-9 && p.y < 0.2 + 1e-9, "{p}");
                assert!(p.x.abs() <= 2.02 && p.z.abs() <= 2.02, "{p}");
            }
        }
        // El mismo seed da lo mismo; otro, otra cosa.
        let mut again = mesh(r#"[{"op":"cube","size":[4,1,4],"center":[0,-0.5,0]}]"#);
        scatter(&mut again, &sel, &post, &params()).unwrap();
        assert_eq!(again.positions, ground.positions);
        let mut other = mesh(r#"[{"op":"cube","size":[4,1,4],"center":[0,-0.5,0]}]"#);
        scatter(&mut other, &sel, &post, &Params { seed: 7, ..params() }).unwrap();
        assert_ne!(other.positions, ground.positions);
    }

    #[test]
    fn copies_are_recorded_while_untouched() {
        let ground = || mesh(r#"[{"op":"cube","size":[4,1,4],"center":[0,-0.5,0]}]"#);
        let post = mesh(r#"[{"op":"cube","size":[0.02,0.2,0.02],"center":[0,0.1,0]}, {"op":"material","name":"metal"}]"#);
        let placed = || {
            let mut m = ground();
            let top = m.find_tag("top").unwrap();
            let sel: Vec<bool> = m.faces.iter().map(|f| f.has_tag(top)).collect();
            scatter(&mut m, &sel, &post, &Params { count: Some(10), ..params() }).unwrap();
            m
        };
        let m = placed();
        let [copies] = &m.copies[..] else { panic!("{:?}", m.copies.len()) };
        assert_eq!((copies.object.as_str(), copies.matrices.len(), copies.faces()), ("copia", 10, 6..66));
        assert!(copies.intact(&m));
        // Cada copia es la malla fuente en su sitio.
        for (i, mat) in copies.matrices.iter().enumerate() {
            let p = m.positions[m.faces[6 + 6 * i].verts[0] as usize];
            assert_eq!(p, mat.transform_point3(post.positions[post.faces[0].verts[0] as usize]));
        }
        // Lo que se añade después no las toca; lo que las cambia, sí.
        let after = |json: &str| {
            let mut m = placed();
            let ops: Vec<Op> = serde_json::from_str(json).unwrap();
            for op in &ops {
                crate::eval::apply_op(&mut m, op).unwrap();
            }
            m.copies.iter().all(|c| c.intact(&m))
        };
        assert!(after(r#"[{"op":"sphere","radius":0.5,"center":[0,2,0]}]"#));
        assert!(after(r##"[{"op":"paint","color":"#ff0000","select":{"field":"p.y < -0.1"}}]"##));
        assert!(!after(r##"[{"op":"paint","color":"#ff0000"}]"##));
        assert!(!after(r#"[{"op":"delete","select":"bottom"}]"#));
        assert!(!after(r#"[{"op":"translate","offset":[1,0,0]}]"#));
        // En espejo (escala negativa) no se guardan.
        let mut m = ground();
        let sel = vec![true; m.faces.len()];
        let s = Field::new("vec(-1, 1, 1)");
        scatter(&mut m, &sel, &post, &Params { count: Some(3), scale: Some(&s), ..params() }).unwrap();
        assert!(m.copies.is_empty());
    }

    #[test]
    fn weight_spacing_and_fields() {
        let base = || mesh(r#"[{"op":"plane","size":[10,10]}]"#);
        let post = mesh(r#"[{"op":"cube","size":[0.1,1,0.1],"center":[0,0.5,0]}]"#);
        let all = |m: &Mesh| vec![true; m.faces.len()];
        // Solo en la mitad x > 0.
        let mut m = base();
        let w = Field::new("p.x > 0");
        let sel = all(&m);
        let n = scatter(&mut m, &sel, &post, &Params { count: Some(400), weight: Some(&w), ..params() }).unwrap();
        assert!((150..250).contains(&n), "{n}");
        assert!(m.positions[4..].iter().all(|p| p.x > -0.06), "copias en x < 0");
        // Separación mínima.
        let mut m = base();
        let sel = all(&m);
        scatter(&mut m, &sel, &post, &Params { count: Some(2000), spacing: 1.0, ..params() }).unwrap();
        let feet: Vec<DVec3> = m.positions[4..].chunks(8).map(|c| c.iter().sum::<DVec3>() / 8.0).collect();
        assert!(feet.len() > 40 && feet.len() < 130, "{}", feet.len());
        for (i, a) in feet.iter().enumerate() {
            for b in &feet[i + 1..] {
                assert!(a.distance(*b) >= 1.0 - 1e-9);
            }
        }
        // Escala por campo (número: toda la copia) y align up en un plano inclinado.
        let mut m = mesh(r#"[{"op":"plane","size":[4,4],"rotation":[30,0,0]}]"#);
        let sel = all(&m);
        let s = Field::new("2");
        scatter(&mut m, &sel, &post, &Params { count: Some(5), scale: Some(&s), align: Align::Up, ..params() }).unwrap();
        // De pie aunque el plano esté inclinado: 2 m de alto y 0.2 de ancho en x.
        for copy in m.positions[4..].chunks(8) {
            let (lo, hi) = copy.iter().fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
            assert!((hi.y - lo.y - 2.0).abs() < 1e-9 && (hi.x - lo.x - 0.2).abs() < 1e-9, "{lo} {hi}");
        }
        // Errores.
        let mut m = base();
        let sel = all(&m);
        let err = scatter(&mut m, &sel, &post, &Params { count: None, ..params() }).unwrap_err();
        assert!(err.contains("count"), "{err}");
        let err = scatter(&mut m, &sel, &post, &Params { density: Some(1e9), count: None, ..params() }).unwrap_err();
        assert!(err.contains("demasiado"), "{err}");
        let w = Field::new("p");
        let err = scatter(&mut m, &sel, &post, &Params { weight: Some(&w), ..params() }).unwrap_err();
        assert!(err.contains("weight debe dar un número"), "{err}");
    }
}
