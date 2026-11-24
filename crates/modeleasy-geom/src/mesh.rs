//! La malla poligonal.

use std::collections::HashMap;

use glam::{DVec2, DVec3};

use crate::triangulate::{triangulate, triangulate_loops};

pub use crate::attrs::{AttrField, Corner, MAX_MASKS};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Face {
    /// Índices de vértice del contorno, en sentido antihorario visto desde fuera.
    pub verts: Vec<u32>,
    /// Contornos interiores (agujeros), en sentido horario visto desde fuera
    /// y en el plano de la cara. Las ops que no los entienden parten antes la
    /// cara (`Mesh::split_holes`); la triangulación los respeta.
    pub holes: Vec<Vec<u32>>,
    /// Índices en `Mesh::tag_names`, ordenados y sin repetir.
    pub tags: Vec<u16>,
    /// Índice en `Mesh::material_names`.
    pub material: Option<u16>,
    /// UV de cada esquina: las de `verts` y después las de cada agujero.
    /// Vacío (o de otra longitud, si una operación cambió las esquinas sin
    /// rehacerlas) = sin UV.
    pub uv: Vec<DVec2>,
    /// Color RGBA lineal de cada esquina, como `uv`.
    pub color: Vec<[f32; 4]>,
    /// Valor (0 a 1) de cada máscara de `Mesh::mask_names` en cada esquina,
    /// como `uv`; vacío = 0 en todas.
    pub mask: Vec<[f32; MAX_MASKS]>,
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

    /// Número de esquinas: las del contorno y las de los agujeros.
    pub fn corner_count(&self) -> usize {
        self.verts.len() + self.holes.iter().map(Vec::len).sum::<usize>()
    }

    pub fn has_holes(&self) -> bool {
        !self.holes.is_empty()
    }

    /// Los contornos: el exterior y después cada agujero.
    pub fn loops(&self) -> impl Iterator<Item = &[u32]> + '_ {
        std::iter::once(&self.verts[..]).chain(self.holes.iter().map(|h| &h[..]))
    }

    /// Tramo de esquinas de cada contorno (en el orden de `loops`).
    pub fn loop_ranges(&self) -> Vec<std::ops::Range<usize>> {
        let mut start = 0;
        self.loops()
            .map(|l| {
                start += l.len();
                start - l.len()..start
            })
            .collect()
    }

    /// Los vértices de todas las esquinas, en el orden de `uv` y `color`.
    pub fn corner_verts(&self) -> Vec<u32> {
        self.all_verts().collect()
    }

    /// Vértices de todos los contornos.
    pub fn all_verts(&self) -> impl Iterator<Item = u32> + '_ {
        self.loops().flatten().copied()
    }

    /// Cambia cada vértice de todos los contornos.
    pub fn map_verts(&mut self, mut f: impl FnMut(u32) -> u32) {
        for v in self.verts.iter_mut().chain(self.holes.iter_mut().flatten()) {
            *v = f(*v);
        }
    }

    /// UV de las esquinas, si las tiene todas.
    pub fn uvs(&self) -> Option<&[DVec2]> {
        (!self.uv.is_empty() && self.uv.len() == self.corner_count()).then_some(&self.uv[..])
    }

    /// Colores de las esquinas, si los tiene todos.
    pub fn colors(&self) -> Option<&[[f32; 4]]> {
        (!self.color.is_empty() && self.color.len() == self.corner_count()).then_some(&self.color[..])
    }

    /// Máscaras de las esquinas, si las tiene todas.
    pub fn masks(&self) -> Option<&[[f32; MAX_MASKS]]> {
        (!self.mask.is_empty() && self.mask.len() == self.corner_count()).then_some(&self.mask[..])
    }

    /// Atributos de la esquina `i` (en el orden de `corner_verts`).
    pub fn corner(&self, i: usize) -> Corner {
        Corner { uv: self.uvs().map(|u| u[i]), color: self.colors().map(|c| c[i]), mask: self.masks().map(|m| m[i]) }
    }

    /// Atributos de todas las esquinas (en el orden de `corner_verts`).
    pub fn corners(&self) -> Vec<Corner> {
        (0..self.corner_count()).map(|i| self.corner(i)).collect()
    }

    /// Cambia los vértices y sus atributos a la vez; la cara queda sin
    /// agujeros. Un atributo que falte en alguna esquina se quita de toda la cara.
    pub fn set_corners(&mut self, verts: Vec<u32>, corners: &[Corner]) {
        self.set_loops(verts, Vec::new(), corners);
    }

    /// Como `set_corners`, con agujeros: `corners` lleva las esquinas del
    /// contorno y después las de cada agujero.
    pub fn set_loops(&mut self, verts: Vec<u32>, holes: Vec<Vec<u32>>, corners: &[Corner]) {
        self.verts = verts;
        self.holes = holes;
        debug_assert_eq!(self.corner_count(), corners.len());
        self.uv = corners.iter().map(|c| c.uv).collect::<Option<Vec<_>>>().unwrap_or_default();
        self.color = corners.iter().map(|c| c.color).collect::<Option<Vec<_>>>().unwrap_or_default();
        self.mask = corners.iter().map(|c| c.mask).collect::<Option<Vec<_>>>().unwrap_or_default();
    }

    /// Una cara nueva (sin agujeros) con las etiquetas, el material y el
    /// sombreado de esta.
    pub fn derived(&self, verts: Vec<u32>, corners: &[Corner]) -> Face {
        let mut face =
            Face { tags: self.tags.clone(), material: self.material, shading: self.shading, ..Face::default() };
        face.set_corners(verts, corners);
        face
    }

    /// Le da la vuelta (invierte la normal) conservando los atributos de cada
    /// esquina; cada contorno se invierte por separado.
    pub fn reverse(&mut self) {
        let ranges = self.loop_ranges();
        if self.uvs().is_some() {
            for r in &ranges {
                self.uv[r.clone()].reverse();
            }
        } else {
            self.uv.clear();
        }
        if self.colors().is_some() {
            for r in &ranges {
                self.color[r.clone()].reverse();
            }
        } else {
            self.color.clear();
        }
        if self.masks().is_some() {
            for r in &ranges {
                self.mask[r.clone()].reverse();
            }
        } else {
            self.mask.clear();
        }
        self.verts.reverse();
        for h in &mut self.holes {
            h.reverse();
        }
    }

    /// Quita los vértices repetidos consecutivos de cada contorno (también el
    /// último si repite el primero), con sus atributos, y los agujeros que
    /// se quedan con menos de 3.
    pub fn dedup_corners(&mut self) {
        let verts = self.corner_verts();
        let mut keep_loops: Vec<Vec<usize>> = Vec::new();
        for r in self.loop_ranges() {
            let mut keep: Vec<usize> = Vec::with_capacity(r.len());
            for i in r {
                if keep.last().map(|&j| verts[j]) != Some(verts[i]) {
                    keep.push(i);
                }
            }
            while keep.len() > 1 && verts[keep[0]] == verts[*keep.last().unwrap()] {
                keep.pop();
            }
            keep_loops.push(keep);
        }
        let holes_ok = keep_loops[1..].iter().all(|k| k.len() >= 3);
        if keep_loops.iter().map(Vec::len).sum::<usize>() == verts.len() && holes_ok {
            return;
        }
        let mut corners = Vec::new();
        let mut loops: Vec<Vec<u32>> = Vec::new();
        for (l, keep) in keep_loops.iter().enumerate() {
            if l > 0 && keep.len() < 3 {
                continue;
            }
            corners.extend(keep.iter().map(|&i| self.corner(i)));
            loops.push(keep.iter().map(|&i| verts[i]).collect());
        }
        let outer = loops.remove(0);
        self.set_loops(outer, loops, &corners);
    }

    pub fn clear_attributes(&mut self) {
        self.uv.clear();
        self.color.clear();
        self.mask.clear();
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

    /// Las aristas dirigidas de todos los contornos: (v[i], v[i+1]).
    pub fn edges(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.loops().flat_map(|l| {
            let n = l.len();
            (0..n).map(move |i| (l[i], l[(i + 1) % n]))
        })
    }

    /// Las aristas de todos los contornos como pares de esquinas (índices
    /// en el orden de `corner_verts`).
    pub fn corner_edges(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.loop_ranges().into_iter().flat_map(|r| {
            let n = r.len();
            (0..n).map(move |i| (r.start + i, r.start + (i + 1) % n))
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<DVec3>,
    pub faces: Vec<Face>,
    pub tag_names: Vec<String>,
    pub material_names: Vec<String>,
    /// Nombres de las máscaras (`Face::mask`), como mucho `MAX_MASKS`.
    pub mask_names: Vec<String>,
    /// Copias que puso `scatter` (el `.glb` las lleva como instancias si
    /// siguen como quedaron: `Copies::intact`).
    pub copies: Vec<crate::scatter::Copies>,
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

    pub fn find_mask(&self, name: &str) -> Option<usize> {
        self.mask_names.iter().position(|m| m == name)
    }

    /// Canal de la máscara `name`, creándolo si hace falta.
    pub fn mask_id(&mut self, name: &str) -> Result<usize, String> {
        if let Some(i) = self.find_mask(name) {
            return Ok(i);
        }
        if self.mask_names.len() >= MAX_MASKS {
            return Err(format!(
                "como mucho {MAX_MASKS} máscaras por objeto (ya tiene {})",
                self.mask_names.join(", ")
            ));
        }
        self.mask_names.push(name.to_string());
        Ok(self.mask_names.len() - 1)
    }

    /// Valor de la máscara `channel` en cada vértice: el mayor de sus
    /// esquinas (un vértice está en ella si lo está alguna de sus caras, como
    /// en las selecciones).
    pub fn vertex_mask(&self, channel: usize) -> Vec<f64> {
        let mut out = vec![0.0; self.positions.len()];
        for f in &self.faces {
            if let Some(m) = f.masks() {
                for (v, m) in f.all_verts().zip(m) {
                    let o = &mut out[v as usize];
                    *o = f64::max(*o, m[channel] as f64);
                }
            }
        }
        out
    }

    /// Valor medio de la máscara `channel` en las esquinas de la cara `f`.
    pub fn face_mask(&self, f: usize, channel: usize) -> f64 {
        self.faces[f].masks().map_or(0.0, |m| m.iter().map(|c| c[channel] as f64).sum::<f64>() / m.len() as f64)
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
    /// Con agujeros, los suyos restan (van en sentido contrario).
    pub fn face_normal_raw(&self, f: usize) -> DVec3 {
        self.faces[f]
            .edges()
            .map(|(a, b)| newell_term(self.positions[a as usize], self.positions[b as usize]))
            .sum()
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

    /// Posiciones del contorno exterior.
    pub fn face_points(&self, f: usize) -> Vec<DVec3> {
        self.faces[f].verts.iter().map(|&v| self.positions[v as usize]).collect()
    }

    /// Posiciones de todas las esquinas (contorno y agujeros, en el orden de
    /// `Face::corner_verts`).
    pub fn corner_points(&self, f: usize) -> Vec<DVec3> {
        self.faces[f].all_verts().map(|v| self.positions[v as usize]).collect()
    }

    /// Triángulos de la cara como índices de esquina (`Face::corner_verts`),
    /// en su sentido; respetan los agujeros.
    pub fn face_corner_tris(&self, f: usize) -> Vec<[usize; 3]> {
        let face = &self.faces[f];
        let normal = self.face_normal(f);
        if face.holes.is_empty() {
            return triangulate(&self.face_points(f), normal);
        }
        triangulate_loops(&self.corner_points(f), &face.loop_ranges(), normal)
    }

    /// Triángulos de la cara como índices de vértice.
    pub fn face_triangles(&self, f: usize) -> Vec<[u32; 3]> {
        let verts = self.faces[f].corner_verts();
        self.face_corner_tris(f).into_iter().map(|t| t.map(|i| verts[i])).collect()
    }

    /// La malla con las caras con agujeros partidas (`split_holes`); prestada
    /// si no tiene ninguna.
    pub fn without_holes(&self) -> std::borrow::Cow<'_, Mesh> {
        if !self.has_holes() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut m = self.clone();
        m.split_holes();
        std::borrow::Cow::Owned(m)
    }

    /// Alguna cara tiene agujeros.
    pub fn has_holes(&self) -> bool {
        self.faces.iter().any(Face::has_holes)
    }

    /// Parte cada cara con agujeros en polígonos convexos sin vértices nuevos
    /// (los mismos atributos en cada esquina), para las operaciones que no
    /// entienden agujeros. Las caras vecinas no cambian. Devuelve la cara de
    /// la que sale cada una.
    pub fn split_holes(&mut self) -> Vec<usize> {
        if !self.has_holes() {
            return (0..self.faces.len()).collect();
        }
        let mut faces = Vec::with_capacity(self.faces.len());
        let mut origin = Vec::with_capacity(self.faces.len());
        for f in 0..self.faces.len() {
            let face = &self.faces[f];
            if face.holes.is_empty() {
                faces.push(face.clone());
                origin.push(f);
                continue;
            }
            let pts = self.corner_points(f);
            let (s, t) = crate::attrs::plane_basis(self.face_normal(f));
            let flat = |i: usize| DVec2::new(pts[i].dot(s), pts[i].dot(t));
            let mut tris = self.face_corner_tris(f);
            crate::triangulate::delaunay_flips(&mut tris, flat);
            let verts = face.corner_verts();
            let corners = face.corners();
            for part in crate::triangulate::convex_polygons(&tris, flat) {
                let attrs: Vec<Corner> = part.iter().map(|&i| corners[i]).collect();
                faces.push(face.derived(part.iter().map(|&i| verts[i]).collect(), &attrs));
                origin.push(f);
            }
        }
        self.faces = faces;
        origin
    }

    pub fn has_uv(&self) -> bool {
        self.faces.iter().any(|f| f.uvs().is_some())
    }

    pub fn has_color(&self) -> bool {
        self.faces.iter().any(|f| f.colors().is_some())
    }

    pub fn has_mask(&self) -> bool {
        !self.mask_names.is_empty() && self.faces.iter().any(|f| f.masks().is_some())
    }

    pub fn triangle_count(&self) -> usize {
        self.faces.iter().map(|f| (f.corner_count() + 2 * f.holes.len()).saturating_sub(2)).sum()
    }

    /// Caja de los vértices usados por alguna cara.
    pub fn bbox(&self) -> Option<(DVec3, DVec3)> {
        let mut out: Option<(DVec3, DVec3)> = None;
        for f in &self.faces {
            for v in f.all_verts() {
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

    /// Añade otra malla, traduciendo sus etiquetas, materiales y máscaras
    /// (las que no caben en `MAX_MASKS` se pierden).
    pub fn append(&mut self, other: &Mesh) {
        let offset = self.positions.len() as u32;
        self.positions.extend_from_slice(&other.positions);
        let tag_map: Vec<u16> = other.tag_names.iter().map(|t| self.tag_id(t)).collect();
        let mat_map: Vec<u16> = other.material_names.iter().map(|m| self.material_id(m)).collect();
        let mask_map: Vec<Option<usize>> = other.mask_names.iter().map(|m| self.mask_id(m).ok()).collect();
        let same_masks = mask_map.iter().enumerate().all(|(i, m)| *m == Some(i));
        for f in &other.faces {
            let mut face = f.clone();
            if !same_masks {
                for m in &mut face.mask {
                    let mut out = [0.0; MAX_MASKS];
                    for (i, to) in mask_map.iter().enumerate() {
                        if let Some(to) = to {
                            out[*to] = m[i];
                        }
                    }
                    *m = out;
                }
            }
            face.map_verts(|v| v + offset);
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
            for v in f.all_verts() {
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
            f.map_verts(|v| remap[v as usize]);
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
                f.map_verts(|v| remap[v as usize]);
            }
            self.cleanup_faces();
        }
        merged
    }
}
