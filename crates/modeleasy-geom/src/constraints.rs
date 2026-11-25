//! Pila de restricciones del esqueleto (`Skeleton::constraints`): se aplican
//! en orden sobre la pose de las claves, cada una con su peso (el de la
//! escena o el animado en la pista del objeto), y los huesos con `limits` no
//! salen de ellos.

use glam::{DMat4, DQuat, DVec3};
use modeleasy_core::{euler_quat, quat_to_euler, Constraint, CopyRotation, LookAt, Skeleton, Space};

use crate::anim::{pose_globals, BonePose};
use crate::ik::{arc, limit, solve_chain, turn_bone};

/// Aplica los límites a las poses de las claves y después la pila. `weight`
/// da el peso de cada restricción en este instante; `object` la posición de
/// un objeto de la escena en el espacio de la malla (None si no se sabe: la
/// restricción que lo mira no hace nada).
pub fn solve(
    sk: &Skeleton,
    poses: &mut [BonePose],
    weight: &dyn Fn(&Constraint) -> f64,
    object: &dyn Fn(&str) -> Option<DVec3>,
) {
    if poses.len() != sk.bones.len() {
        return;
    }
    for (b, p) in sk.bones.iter().zip(poses.iter_mut()) {
        p.rotation = limit(b, p.rotation);
    }
    for c in &sk.constraints {
        let w = weight(c).clamp(0.0, 1.0);
        if w <= 0.0 {
            continue;
        }
        match c {
            Constraint::Ik(ik) => solve_chain(sk, ik, poses, w),
            Constraint::CopyRotation(cr) => copy_rotation(sk, cr, poses, w),
            Constraint::LookAt(la) => look_at(sk, la, poses, w, object),
        }
    }
}

/// Rotación (sin escala) de la matriz de un hueso.
fn rotation_of(m: &DMat4) -> DQuat {
    m.to_scale_rotation_translation().1
}

/// Deja en `q` solo los ángulos de los ejes `axes` (X→Y→Z).
fn only_axes(q: DQuat, axes: &str) -> DQuat {
    if axes.len() == 3 {
        return q;
    }
    let e = quat_to_euler(q);
    euler_quat(std::array::from_fn(|k| if axes.contains(["x", "y", "z"][k]) { e[k] } else { 0.0 }))
}

fn copy_rotation(sk: &Skeleton, c: &CopyRotation, poses: &mut [BonePose], w: f64) {
    let (Some(b), Some(f)) = (sk.bone_index(&c.bone), sk.bone_index(&c.from)) else {
        return;
    };
    let frame = sk.bones[b].key_frame();
    // El giro copiado, en los ejes de las claves de `bone`.
    let copied = match c.space {
        Space::Local => {
            let from = sk.bones[f].key_frame();
            from.inverse() * poses[f].rotation * from
        }
        Space::World => {
            let g = pose_globals(sk, poses);
            let parent = sk.parents()[b].map_or(DQuat::IDENTITY, |p| rotation_of(&g[p]));
            frame.inverse() * parent.inverse() * rotation_of(&g[f]) * frame
        }
    };
    let mut key = only_axes(copied, &c.axes);
    if c.add {
        key *= frame.inverse() * poses[b].rotation * frame;
    }
    let new = (frame * key * frame.inverse()).normalize();
    let old = poses[b].rotation;
    poses[b].rotation = limit(&sk.bones[b], old.slerp(new, w).normalize());
}

fn look_at(sk: &Skeleton, c: &LookAt, poses: &mut [BonePose], w: f64, object: &dyn Fn(&str) -> Option<DVec3>) {
    let Some(b) = sk.bone_index(&c.bone) else { return };
    let g = pose_globals(sk, poses);
    let goal = match (&c.target, &c.object) {
        (Some(t), _) => match sk.bone_index(t) {
            Some(t) => g[t].transform_point3(DVec3::ZERO),
            None => return,
        },
        (None, Some(o)) => match object(o) {
            Some(p) => p,
            None => return,
        },
        (None, None) => return,
    };
    let bone = &sk.bones[b];
    let head = g[b].transform_point3(DVec3::ZERO);
    let aim = g[b].transform_vector3(c.rest_axis(bone));
    let to = goal - head;
    if to.length() < 1e-9 || aim.length() < 1e-12 {
        return;
    }
    let old = poses[b].rotation;
    turn_bone(&sk.parents(), &g, poses, b, arc(aim, to, DVec3::ZERO));
    poses[b].rotation = limit(bone, old.slerp(poses[b].rotation, w).normalize());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{bone_globals, bone_poses_with, pose_globals};
    use modeleasy_core::{Animation, Document};

    /// Cuello, cabeza mirando a +Z, dos ojos y un control delante.
    fn head(constraints: &str) -> Skeleton {
        let sk: Skeleton = serde_json::from_str(&format!(
            r#"{{"bones": [
                {{"name": "cuello", "head": [0, 1.5, 0], "tail": [0, 1.6, 0]}},
                {{"name": "cabeza", "parent": "cuello", "head": [0, 1.6, 0], "tail": [0, 1.6, 0.2]}},
                {{"name": "ojo.L", "parent": "cabeza", "head": [0.03, 1.7, 0.1], "tail": [0.03, 1.7, 0.12]}},
                {{"name": "ojo.R", "parent": "cabeza", "head": [-0.03, 1.7, 0.1], "tail": [-0.03, 1.7, 0.12], "roll": 90}},
                {{"name": "foco", "head": [0, 1.6, 1], "tail": [0, 1.7, 1], "deform": false}}],
                "constraints": [{constraints}]}}"#
        ))
        .unwrap();
        assert!(sk.validate().is_ok(), "{:?}", sk.validate());
        sk
    }

    fn anim(tracks: &str) -> Animation {
        serde_json::from_str(&format!(r#"{{"name": "a", "tracks": [{tracks}]}}"#)).unwrap()
    }

    /// Dirección (cabeza → punta) del hueso en la pose.
    fn dir(sk: &Skeleton, g: &[DMat4], bone: &str) -> DVec3 {
        let i = sk.bone_index(bone).unwrap();
        let b = &sk.bones[i];
        (g[i].transform_point3(DVec3::from(b.tail) - DVec3::from(b.head)) - g[i].transform_point3(DVec3::ZERO)).normalize()
    }

    #[test]
    fn look_at_follows_a_bone_with_weight_and_animated_influence() {
        let sk = head(r#"{"type": "look_at", "bone": "cabeza", "target": "foco"}"#);
        let a = anim(r#"{"object": "o", "bone": "foco", "position": [[0, [1, 0, -1]]]}"#);
        // El foco pasa a (1, 1.6, 0): la cabeza mira a +X.
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        assert!((dir(&sk, &g, "cabeza") - DVec3::X).length() < 1e-9, "{}", dir(&sk, &g, "cabeza"));
        // Los ojos van con ella.
        assert!((dir(&sk, &g, "ojo.L") - DVec3::X).length() < 1e-9);
        // Con peso 0.5, a medio camino (45°).
        let mut half = sk.clone();
        *half.constraints[0].weight_mut() = 0.5;
        let g = bone_globals(&half, Some(&a), "o", 0.0);
        assert!((dir(&half, &g, "cabeza").angle_between(DVec3::X).to_degrees() - 45.0).abs() < 1e-6);
        // Animado: el peso de la pista manda (0 la apaga).
        let a = anim(
            r#"{"object": "o", "bone": "foco", "position": [[0, [1, 0, -1]]]},
               {"object": "o", "constraints": {"cabeza": [[0, 1], [1, 0]]}}"#,
        );
        let g = bone_globals(&half, Some(&a), "o", 1.0);
        assert!((dir(&half, &g, "cabeza") - DVec3::Z).length() < 1e-9);
        let g = bone_globals(&half, Some(&a), "o", 0.0);
        assert!((dir(&half, &g, "cabeza") - DVec3::X).length() < 1e-9);
    }

    #[test]
    fn copy_rotation_in_local_and_world_space_and_by_axes() {
        let sk = head(r#"{"type": "copy_rotation", "bone": "ojo.R", "from": "ojo.L"}"#);
        // El ojo izquierdo gira 30° en Y y 10° en X; el derecho (con roll) lo copia en sus ejes.
        let a = anim(r#"{"object": "o", "bone": "ojo.L", "rotation": [[0, [10, 30, 0]]]}"#);
        let poses = bone_poses_with(&sk, Some(&a), "o", 0.0, &|_| None);
        let frame = sk.bones[3].key_frame();
        let key = frame.inverse() * poses[3].rotation * frame;
        assert!(key.angle_between(euler_quat([10.0, 30.0, 0.0])) < 1e-6);
        // Solo Y.
        let mut y = sk.clone();
        if let Constraint::CopyRotation(c) = &mut y.constraints[0] {
            c.axes = "y".into();
        }
        let poses = bone_poses_with(&y, Some(&a), "o", 0.0, &|_| None);
        let key = frame.inverse() * poses[3].rotation * frame;
        assert!(key.angle_between(euler_quat([0.0, 30.0, 0.0])) < 1e-6);
        // En el mundo: el cuello copia la orientación final del ojo (con la de la cabeza).
        let w = head(r#"{"type": "copy_rotation", "bone": "foco", "from": "ojo.L", "space": "world"}"#);
        let a = anim(
            r#"{"object": "o", "bone": "cabeza", "rotation": [[0, [0, 40, 0]]]},
               {"object": "o", "bone": "ojo.L", "rotation": [[0, [20, 0, 0]]]}"#,
        );
        let g = bone_globals(&w, Some(&a), "o", 0.0);
        assert!(rotation_of(&g[4]).angle_between(rotation_of(&g[2])) < 1e-6);
        // Lo que copia es el giro desde el reposo, no los ejes: el ojo derecho
        // (con roll) gira lo mismo que el foco desde su reposo, en la malla.
        let w = head(r#"{"type": "copy_rotation", "bone": "ojo.R", "from": "foco", "space": "world"}"#);
        let a = anim(
            r#"{"object": "o", "bone": "cabeza", "rotation": [[0, [0, 40, 0]]]},
               {"object": "o", "bone": "foco", "rotation": [[0, [0, 0, 25]]]}"#,
        );
        let g = bone_globals(&w, Some(&a), "o", 0.0);
        assert!(rotation_of(&g[3]).angle_between(euler_quat([0.0, 0.0, 25.0])) < 1e-6);
    }

    #[test]
    fn limits_hold_keys_and_constraints() {
        let mut sk = head(r#"{"type": "look_at", "bone": "cabeza", "target": "foco"}"#);
        sk.bones[1].limits = Some(modeleasy_core::RotationLimits { min: [-90.0, -30.0, -90.0], max: [90.0, 30.0, 90.0] });
        // El foco a la derecha (90° en Y): la cabeza se queda en 30°.
        let a = anim(r#"{"object": "o", "bone": "foco", "position": [[0, [1, 0, -1]]]}"#);
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        let angle = dir(&sk, &g, "cabeza").angle_between(DVec3::Z).to_degrees();
        assert!((angle - 30.0).abs() < 1e-6, "{angle}");
        // Las claves tampoco los pasan.
        sk.constraints.clear();
        let a = anim(r#"{"object": "o", "bone": "cabeza", "rotation": [[0, [0, -70, 0]]]}"#);
        let poses = bone_poses_with(&sk, Some(&a), "o", 0.0, &|_| None);
        assert!(poses[1].rotation.angle_between(euler_quat([0.0, -30.0, 0.0])) < 1e-6);
        let _ = pose_globals(&sk, &poses);
    }

    #[test]
    fn look_at_aims_the_chosen_axis() {
        // El cuello va hacia arriba; con axis +Z mira con su cara.
        let sk = head(r#"{"type": "look_at", "bone": "cuello", "target": "foco", "axis": [0, 0, 1]}"#);
        let a = anim(r#"{"object": "o", "bone": "foco", "position": [[0, [1, -0.1, -1]]]}"#);
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        // El foco en (1, 1.5, 0), a la altura de la cabeza del cuello: la cara a +X, la punta sigue arriba.
        assert!((g[0].transform_vector3(DVec3::Z).normalize() - DVec3::X).length() < 1e-9);
        assert!((dir(&sk, &g, "cuello") - DVec3::Y).length() < 1e-9);
        let mut bad = sk.clone();
        if let Constraint::LookAt(c) = &mut bad.constraints[0] {
            c.axis = Some([0.0; 3]);
        }
        assert!(bad.validate().unwrap_err().contains("axis"));
    }

    #[test]
    fn look_at_an_object_of_the_scene() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "o", "position": [0, 0, 2], "rotation": [0, 90, 0],
                 "ops": [{"op": "cube", "size": [0.2, 0.2, 0.2], "center": [0, 1.6, 0.1]}],
                 "skeleton": {"bones": [
                    {"name": "cuello", "head": [0, 1.5, 0], "tail": [0, 1.6, 0]},
                    {"name": "cabeza", "parent": "cuello", "head": [0, 1.6, 0], "tail": [0, 1.6, 0.2]}],
                  "constraints": [{"type": "look_at", "bone": "cabeza", "object": "pelota"}]}},
                {"name": "pelota", "position": [0, 1.6, 0], "ops": [{"op": "sphere", "radius": 0.1}]}],
             "animations": [{"name": "a", "tracks": [{"object": "pelota", "position": [[0, [0, 1.6, 0]], [1, [5, 1.6, 2]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let a = doc.animation("a");
        // El objeto está en z = 2 mirando a +X (giro de 90° en Y); la pelota,
        // en el origen y luego a su derecha.
        for (t, want) in [(0.0, DVec3::NEG_Z), (1.0, DVec3::X)] {
            let pose = crate::anim::ScenePose::new(&doc, a, t);
            let g = pose.globals[0].as_ref().unwrap();
            let sk = doc.objects[0].skeleton.as_ref().unwrap();
            let world = pose.worlds[0].transform_vector3(dir(sk, g, "cabeza")).normalize();
            assert!((world - want).length() < 1e-9, "t={t}: {world}");
        }
        // No puede mirar a sí mismo ni a lo que cuelga de él; renombrar y borrar lo siguen.
        let mut d = doc.clone();
        d.objects[1].parent = Some("o".into());
        assert!(d.validate().join("\n").contains("colgar de él"), "{:?}", d.validate());
        let mut d = doc.clone();
        d.rename_object("pelota", "bola").unwrap();
        assert_eq!(d.objects[0].pose_refs(), vec!["bola"]);
        assert!(d.remove_object("bola", false).unwrap_err().contains("look_at"));
    }
}
