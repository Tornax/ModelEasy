//! Atributos por esquina de cara (UV, color y máscaras) y cómo llevarlos a
//! las caras que crean las operaciones.
//!
//! Una operación que parte una cara interpola los atributos de sus esquinas
//! (`Corner::lerp`); una que mueve sus vértices dentro de su plano (inset,
//! bevel, booleanas) los recalcula con el campo afín de la cara original
//! (`AttrField`), que reproduce exactamente cualquier proyección plana.

use glam::{DMat3, DVec2, DVec3};

use crate::mesh::{Face, Mesh};

/// Atributos de una esquina; None = la cara no tiene ese atributo.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corner {
    pub uv: Option<DVec2>,
    pub color: Option<[f32; 4]>,
    /// Valor de cada máscara (`Mesh::mask_names`; las que no existen, 0).
    pub mask: Option<[f32; MAX_MASKS]>,
}

/// Máscaras con nombre que puede tener una malla.
pub const MAX_MASKS: usize = 4;

fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * t)
}

impl Corner {
    pub const NONE: Corner = Corner { uv: None, color: None, mask: None };

    pub fn lerp(self, other: Corner, t: f64) -> Corner {
        Corner {
            uv: self.uv.zip(other.uv).map(|(a, b)| a.lerp(b, t)),
            color: self.color.zip(other.color).map(|(a, b)| lerp4(a, b, t as f32)),
            mask: self.mask.zip(other.mask).map(|(a, b)| lerp4(a, b, t as f32)),
        }
    }

    /// Media de varias esquinas (el centro de una cara al subdividir).
    pub fn average(list: &[Corner]) -> Corner {
        if list.is_empty() {
            return Corner::NONE;
        }
        let n = list.len() as f64;
        let uv = list
            .iter()
            .map(|c| c.uv)
            .sum::<Option<DVec2>>()
            .map(|s| s / n);
        let mean4 = |values: Option<Vec<[f32; 4]>>| {
            values.map(|cs| {
                let mut sum = [0.0f32; 4];
                for c in cs {
                    for k in 0..4 {
                        sum[k] += c[k];
                    }
                }
                sum.map(|x| x / n as f32)
            })
        };
        let color = mean4(list.iter().map(|c| c.color).collect());
        let mask = mean4(list.iter().map(|c| c.mask).collect());
        Corner { uv, color, mask }
    }

    /// Sin la UV (para paredes nuevas, donde copiarla no tiene sentido).
    pub fn without_uv(self) -> Corner {
        Corner { uv: None, ..self }
    }
}

/// Función afín del plano de una cara a sus atributos, ajustada por mínimos
/// cuadrados a sus esquinas (exacta en triángulos y proyecciones planas).
#[derive(Clone, Debug)]
pub struct AttrField {
    origin: DVec3,
    s: DVec3,
    t: DVec3,
    /// Coeficientes (a, b, c) de cada canal: valor = a·s + b·t + c.
    uv: Option<[DVec3; 2]>,
    color: Option<[DVec3; 4]>,
    mask: Option<[DVec3; MAX_MASKS]>,
}

/// Dos ejes perpendiculares del plano de normal `n`.
pub fn plane_basis(n: DVec3) -> (DVec3, DVec3) {
    let helper = if n.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    let s = n.cross(helper).normalize_or_zero();
    (s, n.cross(s))
}

impl AttrField {
    /// None si la cara no tiene atributos o es degenerada.
    pub fn of_face(mesh: &Mesh, f: usize) -> Option<AttrField> {
        let face = &mesh.faces[f];
        Self::fit(&mesh.face_points(f), face)
    }

    /// Ajusta el campo a unos puntos (las esquinas de `face`, quizá ya no en
    /// `mesh.positions`).
    pub fn fit(points: &[DVec3], face: &Face) -> Option<AttrField> {
        let (uvs, colors, masks) = (face.uvs(), face.colors(), face.masks());
        if uvs.is_none() && colors.is_none() && masks.is_none() {
            return None;
        }
        let n = crate::mesh::newell(points).normalize_or_zero();
        if n == DVec3::ZERO || points.len() < 3 {
            return None;
        }
        let (s, t) = plane_basis(n);
        let origin = points.iter().sum::<DVec3>() / points.len() as f64;
        let rows: Vec<DVec3> = points
            .iter()
            .map(|p| DVec3::new((*p - origin).dot(s), (*p - origin).dot(t), 1.0))
            .collect();
        let mut m = DMat3::ZERO;
        for r in &rows {
            m += DMat3::from_cols(*r * r.x, *r * r.y, *r * r.z);
        }
        if m.determinant().abs() < 1e-24 {
            return None;
        }
        let inv = m.inverse();
        let solve = |value: &dyn Fn(usize) -> f64| -> DVec3 {
            let rhs: DVec3 = rows.iter().enumerate().map(|(i, r)| *r * value(i)).sum();
            inv * rhs
        };
        let uv = uvs.map(|u| [solve(&|i| u[i].x), solve(&|i| u[i].y)]);
        let color = colors.map(|c| [0, 1, 2, 3].map(|k| solve(&|i| c[i][k] as f64)));
        let mask = masks.map(|m| std::array::from_fn(|k| solve(&|i| m[i][k] as f64)));
        Some(AttrField { origin, s, t, uv, color, mask })
    }

    pub fn eval(&self, p: DVec3) -> Corner {
        let d = p - self.origin;
        let r = DVec3::new(d.dot(self.s), d.dot(self.t), 1.0);
        Corner {
            uv: self.uv.map(|[u, v]| DVec2::new(u.dot(r), v.dot(r))),
            color: self.color.map(|c| c.map(|k| k.dot(r).clamp(0.0, 1.0) as f32)),
            mask: self.mask.map(|c| c.map(|k| k.dot(r).clamp(0.0, 1.0) as f32)),
        }
    }

    /// Atributos de las esquinas de una cara nueva sobre este plano.
    pub fn corners(&self, mesh: &Mesh, verts: &[u32]) -> Vec<Corner> {
        verts.iter().map(|&v| self.eval(mesh.positions[v as usize])).collect()
    }
}

/// Campo de cada cara (None en las que no tienen atributos); vacío si
/// ninguna los tiene, para no gastar nada en las mallas sin atributos.
pub fn face_fields(mesh: &Mesh) -> Vec<Option<AttrField>> {
    if !mesh.has_uv() && !mesh.has_color() && !mesh.has_mask() {
        return Vec::new();
    }
    (0..mesh.faces.len()).map(|f| AttrField::of_face(mesh, f)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_reproduces_planar_projection() {
        let mut m = Mesh::new();
        let pts = [
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(2.0, 0.0, 0.0),
            DVec3::new(2.0, 1.0, 0.0),
            DVec3::new(0.0, 1.0, 0.0),
        ];
        let verts: Vec<u32> = pts.iter().map(|p| m.add_vertex(*p)).collect();
        let mut face = Face::new(verts);
        face.uv = pts.iter().map(|p| DVec2::new(p.x * 0.5, p.y)).collect();
        face.color = vec![[1.0, 0.0, 0.0, 1.0]; 4];
        m.faces.push(face);
        let field = AttrField::of_face(&m, 0).unwrap();
        let c = field.eval(DVec3::new(1.0, 0.5, 0.0));
        assert!(c.uv.unwrap().distance(DVec2::new(0.5, 0.5)) < 1e-9);
        assert_eq!(c.color.unwrap(), [1.0, 0.0, 0.0, 1.0]);
        let mid = m.faces[0].corner(0).lerp(m.faces[0].corner(2), 0.5);
        assert!(mid.uv.unwrap().distance(DVec2::new(0.5, 0.5)) < 1e-9);
    }
}
