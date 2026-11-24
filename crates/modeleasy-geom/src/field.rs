//! Entradas de los campos (`modeleasy_core::field`) en cada punto de la
//! malla: vértices (displace), esquinas (mask, paint), caras (selecciones)
//! y puntos sueltos de la superficie (scatter).

use glam::DVec3;
use modeleasy_core::field::{Env, Inputs, Kind, Program, Value};
use modeleasy_core::Field;

use crate::mesh::{Mesh, MAX_MASKS};

/// Ángulo de suavizado de la normal de las esquinas en las caras sin
/// sombreado propio (`Shading::angle`).
const CORNER_SMOOTH: f64 = 45.0;

/// Compila el campo para esta malla (sus máscaras y su caja); `what` nombra
/// el campo en los errores y `kinds`, los tipos que admite.
pub fn compile(mesh: &Mesh, field: &Field, what: &str, kinds: &[Kind]) -> Result<Program, String> {
    let env = Env { masks: mesh.mask_names.clone(), bbox: mesh.bbox().unwrap_or_default() };
    let prog = field.compile(&env).map_err(|e| format!("{what}: {e}"))?;
    match kinds {
        [k] => prog.expect(what, *k),
        _ => Ok(prog),
    }
}

fn rgb(c: [f32; 4]) -> DVec3 {
    DVec3::new(c[0] as f64, c[1] as f64, c[2] as f64)
}

fn masks_of(m: &[f32; MAX_MASKS]) -> [f64; 4] {
    let mut out = [0.0; 4];
    for (o, v) in out.iter_mut().zip(m) {
        *o = *v as f64;
    }
    out
}

/// Valor en cada vértice: normal media de sus caras (por área), UV y color
/// medios de sus esquinas y, de cada máscara, la mayor (como `vertex_mask`).
pub fn vertex_values(mesh: &Mesh, prog: &Program) -> Vec<Value> {
    let reads = prog.reads();
    let n = mesh.positions.len();
    let normals = if reads.normal { crate::ops::vertex_normals(mesh) } else { vec![DVec3::ZERO; n] };
    let mut uv = vec![(DVec3::ZERO, 0usize); n];
    let mut color = vec![(DVec3::ZERO, 0usize); n];
    let mut mask = vec![[0.0f64; 4]; n];
    if reads.uv || reads.color || reads.mask {
        for f in &mesh.faces {
            let verts: Vec<u32> = f.all_verts().collect();
            for (k, &v) in verts.iter().enumerate() {
                let v = v as usize;
                if let Some(t) = f.uvs() {
                    uv[v].0 += DVec3::new(t[k].x, t[k].y, 0.0);
                    uv[v].1 += 1;
                }
                if let Some(c) = f.colors() {
                    color[v].0 += rgb(c[k]);
                    color[v].1 += 1;
                }
                if let Some(m) = f.masks() {
                    for (o, x) in mask[v].iter_mut().zip(masks_of(&m[k])) {
                        *o = o.max(x);
                    }
                }
            }
        }
    }
    let mean = |(sum, count): (DVec3, usize), none: DVec3| if count == 0 { none } else { sum / count as f64 };
    (0..n)
        .map(|v| {
            prog.eval(&Inputs {
                p: mesh.positions[v],
                n: normals[v],
                uv: mean(uv[v], DVec3::ZERO),
                color: mean(color[v], DVec3::ONE),
                mask: mask[v],
            })
        })
        .collect()
}

/// Valor en cada esquina de las caras marcadas (vacío en las demás): los
/// atributos de la esquina y su normal suave (la del sombreado de la cara;
/// sin él, suave entre caras de menos de 45°).
pub fn corner_values(mesh: &Mesh, prog: &Program, faces: &[bool]) -> Vec<Vec<Value>> {
    let normals = prog.reads().normal.then(|| crate::trimesh::corner_normals(mesh, Some(CORNER_SMOOTH)));
    mesh.faces
        .iter()
        .enumerate()
        .map(|(fi, f)| {
            if !faces[fi] {
                return Vec::new();
            }
            f.all_verts()
                .enumerate()
                .map(|(k, v)| {
                    prog.eval(&Inputs {
                        p: mesh.positions[v as usize],
                        n: normals.as_ref().map_or(DVec3::ZERO, |n| n[fi][k]),
                        uv: f.uvs().map_or(DVec3::ZERO, |t| DVec3::new(t[k].x, t[k].y, 0.0)),
                        color: f.colors().map_or(DVec3::ONE, |c| rgb(c[k])),
                        mask: f.masks().map_or([0.0; 4], |m| masks_of(&m[k])),
                    })
                })
                .collect()
        })
        .collect()
}

/// Entradas en el centro de la cara `f`: su normal y la media de sus esquinas.
pub fn face_inputs(mesh: &Mesh, f: usize) -> Inputs {
    let face = &mesh.faces[f];
    let count = face.corner_count().max(1) as f64;
    let uv = face.uvs().map_or(DVec3::ZERO, |t| t.iter().map(|t| DVec3::new(t.x, t.y, 0.0)).sum::<DVec3>() / count);
    let color = face.colors().map_or(DVec3::ONE, |c| c.iter().map(|c| rgb(*c)).sum::<DVec3>() / count);
    let mut mask = [0.0; 4];
    if let Some(m) = face.masks() {
        for c in m {
            for (o, x) in mask.iter_mut().zip(masks_of(c)) {
                *o += x / count;
            }
        }
    }
    Inputs { p: mesh.face_center(f), n: mesh.face_normal(f), uv, color, mask }
}

/// Valor en el centro de cada cara.
pub fn face_values(mesh: &Mesh, prog: &Program) -> Vec<Value> {
    (0..mesh.faces.len()).map(|f| prog.eval(&face_inputs(mesh, f))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::evaluate_ops;
    use modeleasy_core::Op;

    fn ops(json: &str) -> Vec<Op> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn domains_read_their_own_inputs() {
        let mesh = evaluate_ops(&ops(
            r##"[{"op":"cube","size":[2,2,2]},{"op":"mask","name":"m","select":"top"},
                {"op":"paint","color":"#ff0000","select":"top"}]"##,
        ))
        .unwrap();
        // En los vértices, la máscara es la mayor de sus esquinas: los de arriba, 1.
        let prog = compile(&mesh, &Field::new("mask('m') + p.y * 0"), "f", &[Kind::Number]).unwrap();
        for (v, x) in vertex_values(&mesh, &prog).iter().enumerate() {
            assert_eq!(x.number(), if mesh.positions[v].y > 0.0 { 1.0 } else { 0.0 });
        }
        // En las caras, la media: solo la de arriba llega a 1.
        let prog = compile(&mesh, &Field::new("mask('m')"), "f", &[]).unwrap();
        let faces: Vec<f64> = face_values(&mesh, &prog).iter().map(|v| v.number()).collect();
        assert_eq!(faces.iter().filter(|x| **x == 1.0).count(), 1);
        // En las esquinas, la normal de la cara (el cubo no se suaviza a 45°) y su color.
        let prog = compile(&mesh, &Field::new("n.y + color.r"), "f", &[]).unwrap();
        let all = vec![true; mesh.faces.len()];
        let top = mesh.find_tag("top").unwrap();
        for (f, vals) in corner_values(&mesh, &prog, &all).iter().enumerate() {
            let want = if mesh.faces[f].has_tag(top) { 2.0 } else if mesh.face_normal(f).y < -0.5 { -1.0 } else { 0.0 };
            // Las caras sin color leen 1 (blanco); las de arriba, el rojo.
            let want = if mesh.faces[f].has_tag(top) { want } else { want + 1.0 };
            assert!(vals.iter().all(|x| (x.number() - want).abs() < 1e-9), "{f}: {vals:?}");
        }
        let err = compile(&mesh, &Field::new("p"), "by", &[Kind::Number]).unwrap_err();
        assert!(err.contains("by debe dar un número"), "{err}");
    }
}
