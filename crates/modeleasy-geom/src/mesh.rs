//! La malla poligonal.

use std::collections::HashMap;

use glam::{DVec2, DVec3};

pub use crate::attrs::{AttrField, Corner};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Face {
    /// Índices de vértice en sentido antihorario visto desde fuera.
    pub verts: Vec<u32>,
    /// Índices en `Mesh::tag_names`, ordenados y sin repetir.
    pub tags: Vec<u16>,
    /// Índice en `Mesh::material_names`.
    pub material: Option<u16>,
    /// UV de cada esquina, en el orden de `verts`. Vacío (o de otra longitud,
    /// si una operación cambió las esquinas sin rehacerlas) = sin UV.
    pub uv: Vec<DVec2>,
    /// Color RGBA lineal de cada esquina, como `uv`.
    pub color: Vec<[f32; 4]>,
    /// Sombreado (suave o plano) de la cara.
    pub shading: Shading,
}

/// Sombreado de una cara: atributo de la malla que sigue a la cara por las
/// operaciones (en vez de un único `smooth_angle` por objeto).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shading {
    /// Ángulo de suavizado en grados (0 = plana); None = el `smooth_angle`
    /// del objeto.
    pub angle: Option<f32>,
    /// Grupo de suavizado: la arista entre caras de grupos distintos es viva.
    pub group: u32,
}

impl Shading {
    /// Ángulo efectivo con el del objeto como respaldo (0 = plana).
    pub fn angle_or(&self, object: Option<f64>) -> f64 {
        self.angle.map(f64::from).or(object).unwrap_or(0.0).clamp(0.0, 180.0)
    }
}

impl Face {
    pub fn new(verts: Vec<u32>) -> Face {
        Face { verts, ..Face::default() }
    }

    /// UV de las esquinas, si las tiene todas.
    pub fn uvs(&self) -> Option<&[DVec2]> {
        (!self.uv.is_empty() && self.uv.len() == self.verts.len()).then_some(&self.uv[..])
    }

    /// Colores de las esquinas, si los tiene todos.
    pub fn colors(&self) -> Option<&[[f32; 4]]> {
        (!self.color.is_empty() && self.color.len() == self.verts.len()).then_some(&self.color[..])
    }

    /// Atributos de la esquina `i`.
    pub fn corner(&self, i: usize) -> Corner {
        Corner { uv: self.uvs().map(|u| u[i]), color: self.colors().map(|c| c[i]) }
    }

    pub fn corners(&self) -> Vec<Corner> {
        (0..self.verts.len()).map(|i| self.corner(i)).collect()
    }

    /// Cambia los vértices y sus atributos a la vez. Un atributo que falte en
    /// alguna esquina se quita de toda la cara.
    pub fn set_corners(&mut self, verts: Vec<u32>, corners: &[Corner]) {
        debug_assert_eq!(verts.len(), corners.len());
        self.verts = verts;
        self.uv = corners.iter().map(|c| c.uv).collect::<Option<Vec<_>>>().unwrap_or_default();
        self.color = corners.iter().map(|c| c.color).collect::<Option<Vec<_>>>().unwrap_or_default();
    }

    /// Una cara nueva con las etiquetas, el material y el sombreado de esta.
    pub fn derived(&self, verts: Vec<u32>, corners: &[Corner]) -> Face {
        let mut face =
            Face { tags: self.tags.clone(), material: self.material, shading: self.shading, ..Face::default() };
        face.set_corners(verts, corners);
        face
    }

    /// Le da la vuelta (invierte la normal) conservando los atributos de cada esquina.
    pub fn reverse(&mut self) {
        let (uv, color) = (self.uvs().is_some(), self.colors().is_some());
        self.verts.reverse();
        if uv {
            self.uv.reverse();
        } else {
            self.uv.clear();
        }
        if color {
            self.color.reverse();
        } else {
            self.color.clear();
        }
    }

    /// Quita los vértices repetidos consecutivos (también el último si repite
    /// el primero), con sus atributos.
    pub fn dedup_corners(&mut self) {
        let mut keep: Vec<usize> = Vec::with_capacity(self.verts.len());
        for i in 0..self.verts.len() {
            if keep.last().map(|&j| self.verts[j]) != Some(self.verts[i]) {
                keep.push(i);
            }
        }
        while keep.len() > 1 && self.verts[keep[0]] == self.verts[*keep.last().unwrap()] {
            keep.pop();
        }
        if keep.len() != self.verts.len() {
            let corners: Vec<Corner> = keep.iter().map(|&i| self.corner(i)).collect();
            let verts = keep.iter().map(|&i| self.verts[i]).collect();
            self.set_corners(verts, &corners);
        }
    }

    pub fn clear_attributes(&mut self) {
        self.uv.clear();
        self.color.clear();
    }

    pub fn add_tag(&mut self, tag: u16) {
        if let Err(at) = self.tags.binary_search(&tag) {
            self.tags.insert(at, tag);
        }
    }

    pub fn remove_tag(&mut self, tag: u16) {
        self.tags.retain(|t| *t != tag);
    }

    pub fn has_tag(&self, tag: u16) -> bool {
        self.tags.binary_search(&tag).is_ok()
    }

    /// Las aristas dirigidas de la cara: (v[i], v[i+1]).
    pub fn edges(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let n = self.verts.len();
        (0..n).map(move |i| (self.verts[i], self.verts[(i + 1) % n]))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<DVec3>,
    pub faces: Vec<Face>,
    pub tag_names: Vec<String>,
    pub material_names: Vec<String>,
}

fn newell_term(a: DVec3, b: DVec3) -> DVec3 {
    DVec3::new((a.y - b.y) * (a.z + b.z), (a.z - b.z) * (a.x + b.x), (a.x - b.x) * (a.y + b.y))
}

/// Normal de Newell de un polígono, sin normalizar (longitud = doble del área).
pub fn newell(points: &[DVec3]) -> DVec3 {
    let n = points.len();
    (0..n).map(|i| newell_term(points[i], points[(i + 1) % n])).sum()
}

/// Clave de una arista sin dirección.
pub fn edge_key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

impl Mesh {
    pub fn new() -> Mesh {
        Mesh::default()
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    pub fn tag_id(&mut self, name: &str) -> u16 {
        match self.find_tag(name) {
            Some(id) => id,
            None => {
                self.tag_names.push(name.to_string());
                (self.tag_names.len() - 1) as u16
            }
        }
    }

    pub fn find_tag(&self, name: &str) -> Option<u16> {
        self.tag_names.iter().position(|t| t == name).map(|i| i as u16)
    }

    pub fn material_id(&mut self, name: &str) -> u16 {
        match self.material_names.iter().position(|m| m == name) {
            Some(i) => i as u16,
            None => {
                self.material_names.push(name.to_string());
                (self.material_names.len() - 1) as u16
            }
        }
    }

    pub fn add_vertex(&mut self, p: DVec3) -> u32 {
        self.positions.push(p);
        (self.positions.len() - 1) as u32
    }

    /// Añade una cara con etiquetas por nombre.
    pub fn add_face(&mut self, verts: Vec<u32>, tags: &[&str]) -> usize {
        let mut face = Face::new(verts);
        for t in tags {
            let id = self.tag_id(t);
            face.add_tag(id);
        }
        self.faces.push(face);
        self.faces.len() - 1
    }

    /// Normal sin normalizar por el método de Newell: su longitud es el doble del área.
    pub fn face_normal_raw(&self, f: usize) -> DVec3 {
        let verts = &self.faces[f].verts;
        let mut n = DVec3::ZERO;
        for i in 0..verts.len() {
            let a = self.positions[verts[i] as usize];
            let b = self.positions[verts[(i + 1) % verts.len()] as usize];
            n += newell_term(a, b);
        }
        n
    }

    pub fn face_normal(&self, f: usize) -> DVec3 {
        self.face_normal_raw(f).normalize_or_zero()
    }

    pub fn face_area(&self, f: usize) -> f64 {
        self.face_normal_raw(f).length() * 0.5
    }

    pub fn face_center(&self, f: usize) -> DVec3 {
        let verts = &self.faces[f].verts;
        let sum: DVec3 = verts.iter().map(|&v| self.positions[v as usize]).sum();
        sum / verts.len().max(1) as f64
    }

    pub fn face_points(&self, f: usize) -> Vec<DVec3> {
        self.faces[f].verts.iter().map(|&v| self.positions[v as usize]).collect()
    }

    pub fn has_uv(&self) -> bool {
        self.faces.iter().any(|f| f.uvs().is_some())
    }

    pub fn has_color(&self) -> bool {
        self.faces.iter().any(|f| f.colors().is_some())
    }

    pub fn triangle_count(&self) -> usize {
        self.faces.iter().map(|f| f.verts.len().saturating_sub(2)).sum()
    }

    /// Caja de los vértices usados por alguna cara.
    pub fn bbox(&self) -> Option<(DVec3, DVec3)> {
        let mut out: Option<(DVec3, DVec3)> = None;
        for f in &self.faces {
            for &v in &f.verts {
                let p = self.positions[v as usize];
                out = Some(match out {
                    None => (p, p),
                    Some((lo, hi)) => (lo.min(p), hi.max(p)),
                });
            }
        }
        out
    }

    /// Para cada arista sin dirección, las caras que la usan.
    pub fn edge_faces(&self) -> HashMap<(u32, u32), Vec<usize>> {
        let mut map: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (fi, f) in self.faces.iter().enumerate() {
            for (a, b) in f.edges() {
                map.entry(edge_key(a, b)).or_default().push(fi);
            }
        }
        map
    }

    /// Grupo de suavizado que no usa ninguna cara.
    pub fn free_group(&self) -> u32 {
        self.faces.iter().map(|f| f.shading.group).max().map_or(1, |g| g + 1)
    }

    /// Mueve los grupos de suavizado no nulos por encima de los de `other`
    /// (antes de juntar piezas que no deben compartir grupos).
    pub fn shift_groups(&mut self, other: &Mesh) {
        let base = other.free_group();
        for f in &mut self.faces {
            if f.shading.group != 0 {
                f.shading.group += base;
            }
        }
    }

    /// Añade otra malla, traduciendo sus etiquetas y materiales.
    pub fn append(&mut self, other: &Mesh) {
        let offset = self.positions.len() as u32;
        self.positions.extend_from_slice(&other.positions);
        let tag_map: Vec<u16> = other.tag_names.iter().map(|t| self.tag_id(t)).collect();
        let mat_map: Vec<u16> = other.material_names.iter().map(|m| self.material_id(m)).collect();
        for f in &other.faces {
            let mut face = f.clone();
            face.verts = f.verts.iter().map(|v| v + offset).collect();
            face.tags.clear();
            for &t in &f.tags {
                face.add_tag(tag_map[t as usize]);
            }
            face.material = f.material.map(|m| mat_map[m as usize]);
            self.faces.push(face);
        }
    }

    pub fn transform(&mut self, m: glam::DMat4) {
        for p in &mut self.positions {
            *p = m.transform_point3(*p);
        }
        if m.determinant() < 0.0 {
            for f in &mut self.faces {
                f.reverse();
            }
        }
    }

    /// Quita los vértices que ninguna cara usa y renumera.
    pub fn remove_unused_vertices(&mut self) {
        let mut used = vec![false; self.positions.len()];
        for f in &self.faces {
            for &v in &f.verts {
                used[v as usize] = true;
            }
        }
        if used.iter().all(|u| *u) {
            return;
        }
        let mut remap = vec![u32::MAX; self.positions.len()];
        let mut positions = Vec::with_capacity(self.positions.len());
        for (i, p) in self.positions.iter().enumerate() {
            if used[i] {
                remap[i] = positions.len() as u32;
                positions.push(*p);
            }
        }
        self.positions = positions;
        for f in &mut self.faces {
            for v in &mut f.verts {
                *v = remap[*v as usize];
            }
        }
    }

    /// Quita vértices repetidos consecutivos de cada cara y las caras con menos de 3.
    pub fn cleanup_faces(&mut self) {
        for f in &mut self.faces {
            f.dedup_corners();
        }
        self.faces.retain(|f| f.verts.len() >= 3);
        self.remove_unused_vertices();
    }

    /// Suelda los vértices a menos de `distance` (rejilla espacial).
    pub fn weld(&mut self, distance: f64) -> usize {
        let d = distance.max(1e-12);
        let cell = |p: DVec3| -> (i64, i64, i64) {
            ((p.x / d).floor() as i64, (p.y / d).floor() as i64, (p.z / d).floor() as i64)
        };
        let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
        let mut remap: Vec<u32> = (0..self.positions.len() as u32).collect();
        let mut merged = 0;
        for i in 0..self.positions.len() {
            let p = self.positions[i];
            let (cx, cy, cz) = cell(p);
            let mut found = None;
            'search: for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(list) = grid.get(&(cx + dx, cy + dy, cz + dz)) {
                            for &j in list {
                                if self.positions[j as usize].distance(p) <= d {
                                    found = Some(j);
                                    break 'search;
                                }
                            }
                        }
                    }
                }
            }
            match found {
                Some(j) => {
                    remap[i] = j;
                    merged += 1;
                }
                None => grid.entry((cx, cy, cz)).or_default().push(i as u32),
            }
        }
        if merged > 0 {
            for f in &mut self.faces {
                for v in &mut f.verts {
                    *v = remap[*v as usize];
                }
            }
            self.cleanup_faces();
        }
        merged
    }
}
