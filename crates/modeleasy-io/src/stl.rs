//! STL binario, en milímetros y en coordenadas del mundo.

use glam::DVec3;
use modeleasy_geom::triangulate::triangulate;
use modeleasy_geom::EvaluatedScene;

/// Los programas de impresión 3D interpretan STL en milímetros.
const MM: f64 = 1000.0;

pub fn write_stl(scene: &EvaluatedScene) -> (Vec<u8>, u32) {
    let mut tris: Vec<[DVec3; 3]> = Vec::new();
    for obj in crate::exported(scene) {
        let mesh = &obj.mesh;
        let flip = obj.world.determinant() < 0.0;
        for f in 0..mesh.faces.len() {
            let pts: Vec<DVec3> = mesh
                .face_points(f)
                .iter()
                .map(|p| obj.world.transform_point3(*p) * MM)
                .collect();
            for t in triangulate(&mesh.face_points(f), mesh.face_normal(f)) {
                let mut tri = [pts[t[0]], pts[t[1]], pts[t[2]]];
                if flip {
                    tri.swap(1, 2);
                }
                tris.push(tri);
            }
        }
    }
    let mut out = Vec::with_capacity(84 + tris.len() * 50);
    let mut header = [0u8; 80];
    let text = b"ModelEasy STL (unidades: mm)";
    header[..text.len()].copy_from_slice(text);
    out.extend_from_slice(&header);
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for t in &tris {
        let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
        for v in [n, t[0], t[1], t[2]] {
            for c in v.to_array() {
                out.extend_from_slice(&(c as f32).to_le_bytes());
            }
        }
        out.extend_from_slice(&[0, 0]);
    }
    (out, tris.len() as u32)
}
