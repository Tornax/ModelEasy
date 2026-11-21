//! Árbol BSP de los triángulos transparentes: se construye una vez por cada
//! cambio de geometría (partiendo los triángulos que se cruzan con el plano
//! de otro) y da, para cualquier cámara, un orden de atrás adelante exacto.
//! Así dos cristales que se cruzan se mezclan bien también donde se cortan.

use glam::Vec3;

use crate::geometry::Vertex;

const NONE: u32 = u32::MAX;
/// Con más triángulos transparentes se ordena por centros (construirlo
/// costaría demasiado).
const MAX_TRIS: usize = 20_000;
/// Candidatos a plano divisor que se prueban en cada nodo.
const CANDIDATES: usize = 6;

#[derive(Debug)]
struct Node {
    normal: Vec3,
    d: f32,
    /// Triángulos en el plano del nodo.
    tris: Vec<u32>,
    front: u32,
    back: u32,
}

#[derive(Debug)]
pub struct Bsp {
    nodes: Vec<Node>,
    /// Triángulos (ya partidos), por índices de vértice.
    pub tris: Vec<[u32; 3]>,
}

fn lerp_vertex(a: &Vertex, b: &Vertex, t: f32) -> Vertex {
    let mix = |x: f32, y: f32| x + (y - x) * t;
    let mix3 = |x: [f32; 3], y: [f32; 3]| [0, 1, 2].map(|k| mix(x[k], y[k]));
    let normal = Vec3::from(mix3(a.normal, b.normal)).normalize_or_zero();
    let tangent = Vec3::new(mix(a.tangent[0], b.tangent[0]), mix(a.tangent[1], b.tangent[1]), mix(a.tangent[2], b.tangent[2]))
        .normalize_or_zero();
    Vertex {
        pos: mix3(a.pos, b.pos),
        normal: normal.to_array(),
        color: [0, 1, 2, 3].map(|k| mix(a.color[k], b.color[k])),
        emissive: mix3(a.emissive, b.emissive),
        pbr: [mix(a.pbr[0], b.pbr[0]), mix(a.pbr[1], b.pbr[1])],
        uv: [mix(a.uv[0], b.uv[0]), mix(a.uv[1], b.uv[1]), a.uv[2]],
        layer: a.layer,
        tangent: [tangent.x, tangent.y, tangent.z, a.tangent[3]],
        tex_uv: [mix(a.tex_uv[0], b.tex_uv[0]), mix(a.tex_uv[1], b.tex_uv[1])],
        alpha: a.alpha,
    }
}

/// Lado de cada vértice respecto al plano: 1 delante, -1 detrás, 0 en él.
fn sides(vertices: &[Vertex], tri: [u32; 3], normal: Vec3, d: f32, eps: f32) -> ([i8; 3], [f32; 3]) {
    let dist = tri.map(|v| normal.dot(Vec3::from(vertices[v as usize].pos)) - d);
    (dist.map(|x| if x > eps { 1 } else if x < -eps { -1 } else { 0 }), dist)
}

impl Bsp {
    /// None si hay demasiados triángulos o se parten demasiado.
    pub fn build(vertices: &mut Vec<Vertex>, tris: &[u32]) -> Option<Bsp> {
        let count = tris.len() / 3;
        if count == 0 || count > MAX_TRIS {
            return None;
        }
        let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for &v in tris {
            let p = Vec3::from(vertices[v as usize].pos);
            lo = lo.min(p);
            hi = hi.max(p);
        }
        let eps = (hi - lo).max_element().max(1e-6) * 1e-5;
        let mut bsp = Bsp { nodes: Vec::new(), tris: tris.chunks(3).map(|t| [t[0], t[1], t[2]]).collect() };
        // Pila de (nodo a rellenar, triángulos que le tocan); el nodo ya existe.
        let mut stack: Vec<(u32, Vec<u32>)> = Vec::new();
        let root_tris: Vec<u32> = (0..count as u32).collect();
        bsp.nodes.push(Node { normal: Vec3::ZERO, d: 0.0, tris: Vec::new(), front: NONE, back: NONE });
        stack.push((0, root_tris));
        while let Some((node, list)) = stack.pop() {
            if bsp.tris.len() > count * 4 {
                return None;
            }
            // Plano divisor: de unos pocos candidatos, el que menos parte y
            // reparte mejor.
            let plane_of = |t: u32, vertices: &[Vertex], tris: &[[u32; 3]]| -> Option<(Vec3, f32)> {
                let [a, b, c] = tris[t as usize].map(|v| Vec3::from(vertices[v as usize].pos));
                let n = (b - a).cross(c - a).normalize_or_zero();
                (n != Vec3::ZERO).then(|| (n, n.dot(a)))
            };
            let step = (list.len() / CANDIDATES).max(1);
            let mut best: Option<(usize, Vec3, f32)> = None;
            for &cand in list.iter().step_by(step).take(CANDIDATES) {
                let Some((n, d)) = plane_of(cand, vertices, &bsp.tris) else { continue };
                let (mut front, mut back, mut split) = (0usize, 0usize, 0usize);
                for &t in &list {
                    let (s, _) = sides(vertices, bsp.tris[t as usize], n, d, eps);
                    let (has_f, has_b) = (s.contains(&1), s.contains(&-1));
                    match (has_f, has_b) {
                        (true, true) => split += 1,
                        (true, false) => front += 1,
                        (false, true) => back += 1,
                        _ => {}
                    }
                }
                let cost = split * 8 + front.abs_diff(back);
                if best.is_none_or(|(c, _, _)| cost < c) {
                    best = Some((cost, n, d));
                }
            }
            let Some((_, normal, d)) = best else {
                // Solo triángulos degenerados: van todos a este nodo.
                bsp.nodes[node as usize].tris = list;
                continue;
            };
            let (mut on, mut front, mut back) = (Vec::new(), Vec::new(), Vec::new());
            for t in list {
                let tri = bsp.tris[t as usize];
                let (s, dist) = sides(vertices, tri, normal, d, eps);
                let (has_f, has_b) = (s.contains(&1), s.contains(&-1));
                match (has_f, has_b) {
                    (false, false) => on.push(t),
                    (true, false) => front.push(t),
                    (false, true) => back.push(t),
                    (true, true) => {
                        // Sutherland–Hodgman: un polígono a cada lado.
                        let (mut f_poly, mut b_poly) = (Vec::with_capacity(4), Vec::with_capacity(4));
                        for k in 0..3 {
                            let (i, j) = (k, (k + 1) % 3);
                            let (vi, vj) = (tri[i], tri[j]);
                            if s[i] >= 0 {
                                f_poly.push(vi);
                            }
                            if s[i] <= 0 {
                                b_poly.push(vi);
                            }
                            if s[i] * s[j] < 0 {
                                let t = dist[i] / (dist[i] - dist[j]);
                                let v = lerp_vertex(&vertices[vi as usize], &vertices[vj as usize], t);
                                vertices.push(v);
                                let id = (vertices.len() - 1) as u32;
                                f_poly.push(id);
                                b_poly.push(id);
                            }
                        }
                        let mut emit = |poly: &[u32], into: &mut Vec<u32>, first: &mut Option<u32>| {
                            for k in 1..poly.len().saturating_sub(1) {
                                let piece = [poly[0], poly[k], poly[k + 1]];
                                // El primer trozo reutiliza el sitio del original.
                                let id = match first.take() {
                                    Some(id) => {
                                        bsp.tris[id as usize] = piece;
                                        id
                                    }
                                    None => {
                                        bsp.tris.push(piece);
                                        (bsp.tris.len() - 1) as u32
                                    }
                                };
                                into.push(id);
                            }
                        };
                        let mut first = Some(t);
                        emit(&f_poly, &mut front, &mut first);
                        emit(&b_poly, &mut back, &mut first);
                    }
                }
            }
            let n = &mut bsp.nodes[node as usize];
            (n.normal, n.d, n.tris) = (normal, d, on);
            for (list, is_front) in [(front, true), (back, false)] {
                if list.is_empty() {
                    continue;
                }
                let child = bsp.nodes.len() as u32;
                bsp.nodes.push(Node { normal: Vec3::ZERO, d: 0.0, tris: Vec::new(), front: NONE, back: NONE });
                if is_front {
                    bsp.nodes[node as usize].front = child;
                } else {
                    bsp.nodes[node as usize].back = child;
                }
                stack.push((child, list));
            }
        }
        Some(bsp)
    }

    /// Índices de los triángulos de atrás adelante vistos desde `eye` (o, en
    /// ortográfica, mirando hacia `-toward_eye`).
    pub fn back_to_front(&self, eye: Vec3, toward_eye: Option<Vec3>) -> Vec<u32> {
        enum Step {
            Visit(u32),
            Emit(u32),
        }
        let mut out = Vec::with_capacity(self.tris.len() * 3);
        let mut stack = vec![Step::Visit(0)];
        while let Some(step) = stack.pop() {
            match step {
                Step::Emit(i) => {
                    for &t in &self.nodes[i as usize].tris {
                        out.extend_from_slice(&self.tris[t as usize]);
                    }
                }
                Step::Visit(i) => {
                    let n = &self.nodes[i as usize];
                    let side = match toward_eye {
                        Some(dir) => n.normal.dot(dir),
                        None => n.normal.dot(eye) - n.d,
                    };
                    // Lo del lado contrario al ojo, antes (la pila invierte el orden).
                    let (near, far) = if side >= 0.0 { (n.front, n.back) } else { (n.back, n.front) };
                    if near != NONE {
                        stack.push(Step::Visit(near));
                    }
                    stack.push(Step::Emit(i));
                    if far != NONE {
                        stack.push(Step::Visit(far));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(p: [f32; 3]) -> Vertex {
        Vertex {
            pos: p,
            normal: [0.0, 0.0, 1.0],
            color: [1.0, 1.0, 1.0, 0.5],
            emissive: [0.0; 3],
            pbr: [0.0, 0.5],
            uv: [0.0; 3],
            layer: -1.0,
            tangent: [1.0, 0.0, 0.0, 1.0],
            tex_uv: [0.0; 2],
            alpha: [1.0, 0.5],
        }
    }

    #[test]
    fn crossing_triangles_are_split_and_ordered() {
        // Dos triángulos que se cruzan en X (vistos desde arriba).
        let mut vertices = vec![
            vertex([-1.0, 0.0, -1.0]),
            vertex([1.0, 0.0, 1.0]),
            vertex([0.0, 1.0, 0.0]),
            vertex([-1.0, 0.0, 1.0]),
            vertex([1.0, 0.0, -1.0]),
            vertex([0.0, 1.0, 0.01]),
        ];
        let bsp = Bsp::build(&mut vertices, &[0, 1, 2, 3, 4, 5]).unwrap();
        assert!(bsp.tris.len() > 2, "uno de los dos se parte");
        // Desde cualquier lado, cada trozo dibujado después no queda detrás
        // de uno anterior que lo tape: comprobado con el plano de cada trozo.
        for eye in [Vec3::new(0.0, 0.5, 5.0), Vec3::new(5.0, 0.5, 0.0), Vec3::new(-3.0, 2.0, -4.0)] {
            let order = bsp.back_to_front(eye, None);
            assert_eq!(order.len(), bsp.tris.len() * 3);
            let tris: Vec<[Vec3; 3]> = order
                .chunks(3)
                .map(|t| [0, 1, 2].map(|k| Vec3::from(vertices[t[k] as usize].pos)))
                .collect();
            for (i, a) in tris.iter().enumerate() {
                for b in &tris[i + 1..] {
                    // Si `b` (después) está entero detrás del plano de `a` mirando
                    // desde el ojo, el orden estaría mal.
                    let n = (a[1] - a[0]).cross(a[2] - a[0]).normalize();
                    let eye_side = n.dot(eye - a[0]);
                    let behind = b.iter().all(|p| n.dot(*p - a[0]) * eye_side < -1e-4);
                    assert!(!behind, "trozo dibujado después y detrás desde {eye}");
                }
            }
        }
    }
}
