//! Formato de las escenas de ModelEasy.
//!
//! Una escena es un archivo JSON con materiales y objetos. La malla de cada
//! objeto no se guarda: se calcula ejecutando su lista de operaciones
//! (`modeleasy-geom`). Así un cambio de parámetro rehace el modelo entero y el
//! archivo sigue siendo pequeño y legible.
//!
//! Convenciones: metros, Y arriba, el frente de los modelos mira a +Z (como glTF)
//! y los ángulos van en grados.

pub mod color;
pub mod document;
pub mod field;
pub mod ops;
pub mod rig;
pub mod selection;
pub mod shape;
pub mod surface;

pub use color::Color;
pub use field::Field;
pub use document::{AlphaMode, AoTexture, Bake, BakeMap, Camera, Collision, CollisionShape, Document, EnvPreset, Environment, Lod, MapTransforms, Material, Object, Pattern, Pivot, PivotAnchor, Texture, UvTransform, FORMAT_VERSION, VIEW_NAMES};
pub use ops::{Align, Axis, BoolOp, Keep, LoftSection, OnConflict, Op, UvMode, WidthMode};
pub use rig::{
    twist_name, Animation, Bone, BoneAssign, Channel, Constraint, CopyRotation, IkChain, Interp, Key, LookAt,
    RotationLimits, RotationMode, Skeleton, Space, Track, TwistSegment, WeightMode, KEY_EPS, MAX_TWIST_SEGMENTS,
};
pub use selection::Selection;
pub use shape::{ParamChange, ShapeKey};
pub use surface::{BrushEdit, BrushTarget, CageOffsets, MaskPaint, Sculpt, SurfacePatch, WeightPaint};

use glam::{DMat4, DQuat, DVec3};

/// Rotación a partir de ángulos de Euler en grados: primero X, luego Y y luego Z,
/// sobre los ejes del mundo (el «XYZ Euler» de Blender).
pub fn euler_quat(degrees: [f64; 3]) -> DQuat {
    let [x, y, z] = degrees.map(f64::to_radians);
    DQuat::from_rotation_z(z) * DQuat::from_rotation_y(y) * DQuat::from_rotation_x(x)
}

/// Ángulos de Euler (grados, X→Y→Z como `euler_quat`) de una rotación. Con
/// Y en ±90° (bloqueo de cardán) deja Z a 0.
pub fn quat_to_euler(q: DQuat) -> [f64; 3] {
    let m = glam::DMat3::from_quat(q.normalize());
    // m[fila][columna] de Rz·Ry·Rx.
    let at = |r: usize, c: usize| m.col(c)[r];
    let sy = (-at(2, 0)).clamp(-1.0, 1.0);
    let y = sy.asin();
    let (x, z) = if sy.abs() < 1.0 - 1e-9 {
        (at(2, 1).atan2(at(2, 2)), at(1, 0).atan2(at(0, 0)))
    } else if sy > 0.0 {
        (at(0, 1).atan2(at(1, 1)), 0.0)
    } else {
        ((-at(0, 1)).atan2(at(1, 1)), 0.0)
    };
    [x, y, z].map(f64::to_degrees)
}

/// Como `quat_to_euler`, pero de las dos soluciones (y sus vueltas de 360°)
/// la más cercana a `prev`: las claves seguidas no saltan.
pub fn continuous_euler(prev: [f64; 3], q: DQuat) -> [f64; 3] {
    let [x, y, z] = quat_to_euler(q);
    let near = |a: f64, p: f64| a + ((p - a) / 360.0).round() * 360.0;
    [[x, y, z], [x + 180.0, 180.0 - y, z + 180.0]]
        .map(|e| [near(e[0], prev[0]), near(e[1], prev[1]), near(e[2], prev[2])])
        .into_iter()
        .min_by(|a, b| {
            let d = |e: &[f64; 3]| (0..3).map(|k| (e[k] - prev[k]).abs()).sum::<f64>();
            d(a).total_cmp(&d(b))
        })
        .expect("dos soluciones")
}

/// Matriz de un objeto: escala, luego rotación y luego traslación.
pub fn trs_matrix(position: [f64; 3], rotation: [f64; 3], scale: [f64; 3]) -> DMat4 {
    DMat4::from_scale_rotation_translation(
        DVec3::from(scale),
        euler_quat(rotation),
        DVec3::from(position),
    )
}

pub(crate) fn is_zero3(v: &[f64; 3]) -> bool {
    *v == [0.0; 3]
}

pub(crate) fn one3() -> [f64; 3] {
    [1.0; 3]
}

pub(crate) fn is_one3(v: &[f64; 3]) -> bool {
    *v == [1.0; 3]
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn is_true(v: &bool) -> bool {
    *v
}

pub(crate) fn yes() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_euler_follows_the_previous_key() {
        // Un giro en Y que pasa de 170° a 190° no salta a -170°, y las dos
        // soluciones de Euler dan la misma orientación.
        let q = euler_quat([0.0, 190.0, 0.0]);
        let e = continuous_euler([0.0, 170.0, 0.0], q);
        assert!(euler_quat(e).angle_between(q) < 1e-9);
        assert!((0..3).all(|k| (e[k] - [0.0, 190.0, 0.0][k]).abs() < 1e-6), "{e:?}");
        for prev in [[0.0; 3], [350.0, -20.0, 700.0], [170.0, 80.0, -170.0]] {
            for q in [euler_quat([30.0, 60.0, -100.0]), euler_quat([179.0, -89.0, 2.0])] {
                let e = continuous_euler(prev, q);
                assert!(euler_quat(e).angle_between(q) < 1e-6, "{prev:?} {e:?}");
            }
        }
    }

    #[test]
    fn euler_order_is_x_then_y_then_z() {
        // X 90° lleva +Y a +Z; después Y 90° lleva +Z a +X.
        let q = euler_quat([90.0, 90.0, 0.0]);
        let v = q * DVec3::Y;
        assert!((v - DVec3::X).length() < 1e-9, "{v}");
    }

    #[test]
    fn euler_round_trip() {
        for deg in [
            [0.0, 0.0, 0.0],
            [10.0, 20.0, 30.0],
            [-45.0, 60.0, 170.0],
            [30.0, 90.0, 0.0],
            [0.0, -90.0, 25.0],
            [120.0, -10.0, -135.0],
        ] {
            let q = euler_quat(deg);
            let back = euler_quat(quat_to_euler(q));
            assert!(q.dot(back).abs() > 1.0 - 1e-12, "{deg:?} -> {:?}", quat_to_euler(q));
        }
        let e = quat_to_euler(euler_quat([10.0, 20.0, 30.0]));
        assert!((e[0] - 10.0).abs() < 1e-9 && (e[2] - 30.0).abs() < 1e-9, "{e:?}");
    }
}
