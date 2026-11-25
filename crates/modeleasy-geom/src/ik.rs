//! Cinemática inversa: gira los huesos de una cadena (`IkChain`, en la pila
//! de restricciones del esqueleto) para que su punta llegue al objetivo.
//!
//! Se resuelve sobre la pose de las claves, cadena a cadena y en el espacio
//! de la malla:
//! 1. Las articulaciones de la cadena forman un plano (raíz, punta y la
//!    articulación más separada de la recta entre ellas). Un giro de toda la
//!    cadena sobre su raíz lleva la recta raíz → punta hacia el objetivo y el
//!    lado al que se dobla hacia el `pole` (o hacia donde ya se doblaba).
//! 2. Dentro de ese plano se colocan las articulaciones: con dos huesos, por
//!    el teorema del coseno; con más, con FABRIK.
//! 3. Cada hueso gira desde su cabeza por el arco más corto hasta su nueva
//!    dirección; como todo está en el plano, el giro es sobre su normal y la
//!    torsión de los huesos solo cambia con el giro del paso 1.
//!
//! El giro se guarda en la pose del hueso (`BonePose::rotation`), así que los
//! hijos de la cadena (el pie) la siguen y el `.glb` lo exporta como claves.

use glam::{DMat3, DMat4, DQuat, DVec3};
use modeleasy_core::{euler_quat, quat_to_euler, Bone, IkChain, Skeleton};

use crate::anim::{pose_globals, BonePose};

/// Vueltas de FABRIK como mucho.
const FABRIK_ITERATIONS: usize = 64;

/// Vueltas del ajuste dentro de los límites como mucho.
const LIMITED_ITERATIONS: usize = 32;

/// Resuelve una cadena IK sobre `poses` (las de las claves y las restricciones
/// anteriores) con peso `weight` (0 a 1): mezcla el giro de cada hueso con
/// el de antes. Los huesos con `limits` se quedan dentro de ellos.
pub fn solve_chain(sk: &Skeleton, ik: &IkChain, poses: &mut [BonePose], weight: f64) {
    let parents = sk.parents();
    let chain = sk.ik_chain(ik);
    let (Some(target), Some(&end)) = (sk.bone_index(&ik.target), chain.last()) else {
        return;
    };
    if chain.len() != ik.chain || poses.len() != sk.bones.len() {
        return;
    }
    let before: Vec<DQuat> = chain.iter().map(|&b| poses[b].rotation).collect();
    let globals = pose_globals(sk, poses);
    let head = |g: &[DMat4], i: usize| g[i].transform_point3(DVec3::ZERO);
    let tail_offset = DVec3::from(sk.bones[end].tail) - DVec3::from(sk.bones[end].head);
    let joints = |g: &[DMat4]| -> Vec<DVec3> {
        let mut p: Vec<DVec3> = chain.iter().map(|&i| head(g, i)).collect();
        p.push(g[end].transform_point3(tail_offset));
        p
    };
    let start = joints(&globals);
    let goal = head(&globals, target);
    let pole = ik.pole.as_deref().and_then(|p| sk.bone_index(p)).map(|p| head(&globals, p));
    // Hacia dónde dobla si está recta: el lado de reposo, girado con la raíz.
    let root_turn = globals[chain[0]].to_scale_rotation_translation().1;
    let hinge = rest_hinge(sk, ik, &chain).map(|h| root_turn * h);
    let Some((turn, solved)) = place(&start, goal, pole, hinge) else {
        return;
    };
    // Cada hueso, de la raíz a la punta, hacia su nueva dirección.
    let normal = (solved[1] - solved[0]).cross(solved[solved.len() - 1] - solved[0]);
    for (k, &bone) in chain.iter().enumerate() {
        let g = pose_globals(sk, poses);
        let now = joints(&g);
        let mut from = now[k + 1] - now[k];
        let mut delta = DQuat::IDENTITY;
        if k == 0 {
            delta = turn;
            from = turn * from;
        }
        delta = arc(from, solved[k + 1] - solved[k], normal) * delta;
        if delta.xyz().length() < 1e-14 {
            continue;
        }
        turn_bone(&parents, &g, poses, bone, delta);
    }
    if chain.iter().any(|&b| sk.bones[b].limits.is_some()) {
        for &b in &chain {
            poses[b].rotation = limit(&sk.bones[b], poses[b].rotation);
        }
        within_limits(sk, &parents, &chain, tail_offset, goal, poses);
    }
    if weight < 1.0 {
        for (k, &b) in chain.iter().enumerate() {
            poses[b].rotation = limit(&sk.bones[b], before[k].slerp(poses[b].rotation, weight).normalize());
        }
    }
}

/// Hacia dónde se dobla la cadena en reposo (en la malla, perpendicular a
/// la recta raíz → punta): `bend`, el lado al que ya se dobla o el del
/// `pole`. None si no hay nada que lo diga (recta y sin pole).
fn rest_hinge(sk: &Skeleton, ik: &IkChain, chain: &[usize]) -> Option<DVec3> {
    let end = &sk.bones[*chain.last()?];
    let mut p: Vec<DVec3> = chain.iter().map(|&i| DVec3::from(sk.bones[i].head)).collect();
    p.push(DVec3::from(end.tail));
    let total: f64 = p.windows(2).map(|w| (w[1] - w[0]).length()).sum();
    let u = (p[p.len() - 1] - p[0]).try_normalize()?;
    if let Some(b) = ik.bend {
        return across(DVec3::from(b), u, 1.0);
    }
    if let Some(side) = bent_side(&p, u, total) {
        return Some(side);
    }
    let pole = sk.bone(ik.pole.as_deref()?)?;
    across(DVec3::from(pole.head) - p[0], u, total)
}

/// Gira el hueso `bone` con `delta` (en los ejes de la malla, sobre su
/// cabeza) dadas las matrices `g` de la pose: en los ejes del padre,
/// R' = Qp⁻¹ · Δ · Qp · R.
pub(crate) fn turn_bone(parents: &[Option<usize>], g: &[DMat4], poses: &mut [BonePose], bone: usize, delta: DQuat) {
    let parent = parents[bone].map_or(DQuat::IDENTITY, |p| g[p].to_scale_rotation_translation().1);
    poses[bone].rotation = (parent.inverse() * delta * parent * poses[bone].rotation).normalize();
}

/// El giro `rotation` (en los ejes del objeto, respecto al padre) dentro de
/// los límites del hueso, que van en los ejes de sus claves.
pub fn limit(bone: &Bone, rotation: DQuat) -> DQuat {
    let Some(limits) = &bone.limits else {
        return rotation;
    };
    let frame = bone.key_frame();
    let euler = quat_to_euler(frame.inverse() * rotation * frame);
    let clamped = limits.clamp(euler);
    if clamped == euler {
        return rotation;
    }
    (frame * euler_quat(clamped) * frame.inverse()).normalize()
}

/// Acerca la punta de la cadena a `goal` girando un hueso cada vez (de la
/// punta a la raíz) dentro de sus límites: llega si los límites lo dejan y,
/// si no, se queda lo más cerca que encuentra.
fn within_limits(
    sk: &Skeleton,
    parents: &[Option<usize>],
    chain: &[usize],
    tail_offset: DVec3,
    goal: DVec3,
    poses: &mut [BonePose],
) {
    let end = *chain.last().expect("cadena con huesos");
    let tip = |poses: &[BonePose]| pose_globals(sk, poses)[end].transform_point3(tail_offset);
    let total: f64 = chain.iter().map(|&b| (DVec3::from(sk.bones[b].tail) - DVec3::from(sk.bones[b].head)).length()).sum();
    let tol = 1e-7 * total.max(1e-9);
    let mut best = (tip(poses) - goal).length();
    for _ in 0..LIMITED_ITERATIONS {
        if best < tol {
            break;
        }
        for &bone in chain.iter().rev() {
            let g = pose_globals(sk, poses);
            let head = g[bone].transform_point3(DVec3::ZERO);
            let now = g[end].transform_point3(tail_offset);
            let delta = arc(now - head, goal - head, DVec3::ZERO);
            if delta.xyz().length() < 1e-14 {
                continue;
            }
            turn_bone(parents, &g, poses, bone, delta);
            poses[bone].rotation = limit(&sk.bones[bone], poses[bone].rotation);
        }
        let gap = (tip(poses) - goal).length();
        if gap > best - tol {
            break;
        }
        best = gap;
    }
}

/// Giro más corto de `from` a `to`; media vuelta sobre `normal` si son opuestos.
pub(crate) fn arc(from: DVec3, to: DVec3, normal: DVec3) -> DQuat {
    let (a, b) = (from.normalize_or_zero(), to.normalize_or_zero());
    if a == DVec3::ZERO || b == DVec3::ZERO {
        return DQuat::IDENTITY;
    }
    if a.dot(b) < -1.0 + 1e-12 {
        let axis = normal.try_normalize().unwrap_or_else(|| a.any_orthonormal_vector());
        return DQuat::from_axis_angle(axis, std::f64::consts::PI);
    }
    DQuat::from_rotation_arc(a, b)
}

/// Parte de `v` perpendicular a la dirección unitaria `u`, normalizada (None
/// si es casi paralela).
fn across(v: DVec3, u: DVec3, scale: f64) -> Option<DVec3> {
    let p = v - u * v.dot(u);
    (p.length() > 1e-9 * scale.max(1e-9)).then(|| p.normalize())
}

/// Hacia dónde se dobla la cadena `p` (perpendicular a `u`): la articulación
/// más separada de la recta raíz → `u`. None si está recta.
fn bent_side(p: &[DVec3], u: DVec3, scale: f64) -> Option<DVec3> {
    let root = p[0];
    let far = p[1..p.len() - 1]
        .iter()
        .map(|&q| q - root)
        .map(|d| d - u * d.dot(u))
        .max_by(|a, b| a.length().total_cmp(&b.length()));
    far.and_then(|d| across(d, u, scale))
}

/// Hacia dónde se dobla la cadena `p` (perpendicular a `u`): hacia donde ya
/// lo está; recta, hacia `hinge` y, sin él, hacia delante (+Z) o arriba.
fn bend_side(p: &[DVec3], u: DVec3, scale: f64, hinge: Option<DVec3>) -> DVec3 {
    bent_side(p, u, scale)
        .or_else(|| hinge.and_then(|h| across(h, u, 1.0)))
        .or_else(|| across(DVec3::Z, u, 1.0))
        .unwrap_or_else(|| across(DVec3::Y, u, 1.0).unwrap_or(DVec3::X))
}

/// Nuevas posiciones de las articulaciones `p` (cabezas y la punta final)
/// para que la punta llegue a `goal`, y el giro de toda la cadena sobre su
/// raíz que las lleva al plano en que se resuelve. `hinge` es hacia dónde se
/// dobla si está recta. None si no hay nada que hacer (objetivo en la raíz,
/// cadena sin longitud).
pub fn place(p: &[DVec3], goal: DVec3, pole: Option<DVec3>, hinge: Option<DVec3>) -> Option<(DQuat, Vec<DVec3>)> {
    let n = p.len() - 1;
    let lengths: Vec<f64> = p.windows(2).map(|w| (w[1] - w[0]).length()).collect();
    let total: f64 = lengths.iter().sum();
    let root = p[0];
    let reach = goal - root;
    if total < 1e-12 || reach.length() < 1e-9 * total {
        return None;
    }
    let u = reach.normalize();
    // 1. El plano de la cadena hacia el objetivo y el pole.
    let u_old = (p[n] - root).try_normalize().unwrap_or_else(|| (p[1] - root).normalize());
    let v_old = bend_side(p, u_old, total, hinge);
    let v = if n == 1 {
        across(v_old, u, 1.0)
    } else {
        pole.and_then(|q| across(q - root, u, total)).or_else(|| across(v_old, u, 1.0))
    }
    .unwrap_or_else(|| bend_side(&[root, root + u], u, total, None));
    let basis = |u: DVec3, v: DVec3| DMat3::from_cols(u, v, u.cross(v));
    let turn = DQuat::from_mat3(&(basis(u, v) * basis(u_old, v_old).transpose())).normalize();
    let mut q: Vec<DVec3> = p.iter().map(|&x| root + turn * (x - root)).collect();
    // 2. Las articulaciones en el plano.
    let d = reach.length();
    if n == 1 {
        q[1] = root + u * lengths[0];
    } else if d >= total {
        // No llega: recta hacia el objetivo.
        for k in 0..n {
            q[k + 1] = q[k] + u * lengths[k];
        }
    } else if n == 2 {
        let (a, b) = (lengths[0], lengths[1]);
        let d = d.max((a - b).abs()).max(1e-12);
        let cos = ((a * a + d * d - b * b) / (2.0 * a * d)).clamp(-1.0, 1.0);
        let sin = (1.0 - cos * cos).sqrt();
        q[1] = root + (u * cos + v * sin) * a;
        q[2] = root + u * d;
    } else {
        // Recta, FABRIK no sabría hacia dónde doblarla: un arco hacia `v`.
        let straight = q[1..n].iter().all(|&x| (x - root).cross(u).length() < 1e-6 * total);
        if straight {
            let mut along = 0.0;
            for k in 1..n {
                along += lengths[k - 1];
                let s = along / total;
                q[k] = root + u * (along * d / total) + v * (total * 0.25 * (std::f64::consts::PI * s).sin());
            }
        }
        fabrik(&mut q, &lengths, goal, total);
    }
    Some((turn, q))
}

/// FABRIK: alterna fijar la punta en el objetivo y la raíz en su sitio.
fn fabrik(q: &mut [DVec3], lengths: &[f64], goal: DVec3, total: f64) {
    let n = lengths.len();
    let root = q[0];
    let tol = 1e-7 * total;
    for _ in 0..FABRIK_ITERATIONS {
        if (q[n] - goal).length() < tol {
            break;
        }
        q[n] = goal;
        for k in (0..n).rev() {
            let dir = (q[k] - q[k + 1]).try_normalize().unwrap_or(DVec3::Y);
            q[k] = q[k + 1] + dir * lengths[k];
        }
        q[0] = root;
        for k in 0..n {
            let dir = (q[k + 1] - q[k]).try_normalize().unwrap_or(DVec3::Y);
            q[k + 1] = q[k] + dir * lengths[k];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{bone_globals, bone_poses};
    use modeleasy_core::{Animation, Constraint};

    /// Pierna: muslo y espinilla algo doblados hacia delante, pie, un control
    /// colgado de la cadera y un pole delante de la rodilla.
    fn leg(ik: &str) -> Skeleton {
        serde_json::from_str(&format!(
            r#"{{"bones": [
                {{"name": "cadera", "head": [0, 1, 0], "tail": [0, 1.2, 0]}},
                {{"name": "muslo", "parent": "cadera", "head": [0, 1, 0], "tail": [0, 0.5, 0.05]}},
                {{"name": "espinilla", "parent": "muslo", "head": [0, 0.5, 0.05], "tail": [0, 0, 0]}},
                {{"name": "pie", "parent": "espinilla", "head": [0, 0, 0], "tail": [0, 0, 0.2]}},
                {{"name": "control", "parent": "cadera", "head": [0, 0, 0], "tail": [0, 0, 0.2], "deform": false}},
                {{"name": "rodilla", "parent": "cadera", "head": [0, 0.5, 1], "tail": [0, 0.5, 1.1], "deform": false}}],
                "ik": [{ik}]}}"#
        ))
        .unwrap()
    }

    fn anim(tracks: &str) -> Animation {
        serde_json::from_str(&format!(r#"{{"name": "a", "tracks": [{tracks}]}}"#)).unwrap()
    }

    fn point(g: &[DMat4], sk: &Skeleton, bone: &str, tail: bool) -> DVec3 {
        let i = sk.bone_index(bone).unwrap();
        let b = &sk.bones[i];
        let local = if tail { DVec3::from(b.tail) - DVec3::from(b.head) } else { DVec3::ZERO };
        g[i].transform_point3(local)
    }

    fn length(g: &[DMat4], sk: &Skeleton, bone: &str) -> f64 {
        (point(g, sk, bone, true) - point(g, sk, bone, false)).length()
    }

    #[test]
    fn rest_pose_is_already_solved() {
        let sk = leg(r#"{"bone": "espinilla", "target": "control", "pole": "rodilla"}"#);
        assert!(sk.validate().is_ok(), "{:?}", sk.validate());
        let poses = bone_poses(&sk, None, "o", 0.0);
        for p in &poses {
            assert!(p.rotation.angle_between(DQuat::IDENTITY) < 1e-9, "{p:?}");
        }
    }

    #[test]
    fn two_bones_reach_the_target_and_bend_toward_the_pole() {
        let sk = leg(r#"{"bone": "espinilla", "target": "control", "pole": "rodilla"}"#);
        // El control sube 30 cm y se adelanta 20 y el pole va hacia un lado:
        // la punta sigue al control y la rodilla, al pole.
        let a = anim(
            r#"{"object": "o", "bone": "control", "position": [[0, [0, 0, 0]], [1, [0, 0.3, 0.2]]]},
               {"object": "o", "bone": "rodilla", "position": [[0, [0, 0, 0]], [1, [0.8, 0, 0]]]}"#,
        );
        for t in [0.25, 0.5, 1.0] {
            let g = bone_globals(&sk, Some(&a), "o", t);
            let goal = point(&g, &sk, "control", false);
            let tip = point(&g, &sk, "espinilla", true);
            assert!((tip - goal).length() < 1e-9, "t={t}: {tip} {goal}");
            // Los huesos no cambian de largo y la espinilla sigue pegada al muslo.
            assert!((length(&g, &sk, "muslo") - (0.25f64 + 0.0025).sqrt()).abs() < 1e-9);
            assert!((point(&g, &sk, "muslo", true) - point(&g, &sk, "espinilla", false)).length() < 1e-9);
            // La rodilla, en el plano de cadera, objetivo y pole, del lado del pole.
            let (hip, knee) = (point(&g, &sk, "muslo", false), point(&g, &sk, "espinilla", false));
            let pole = point(&g, &sk, "rodilla", false);
            let n = (goal - hip).cross(pole - hip).normalize();
            assert!((knee - hip).dot(n).abs() < 1e-9, "t={t}");
            assert!((knee - hip).dot(pole - hip) > 0.0);
            // El pie (hijo de la espinilla) va con su punta.
            assert!((point(&g, &sk, "pie", false) - tip).length() < 1e-9);
        }
        // Lejos: la pierna se estira recta hacia el objetivo.
        let a = anim(r#"{"object": "o", "bone": "control", "position": [[0, [0, -2, 0]]]}"#);
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        let dir = (point(&g, &sk, "espinilla", true) - point(&g, &sk, "muslo", false)).normalize();
        assert!((dir + DVec3::Y).length() < 1e-9, "{dir}");
    }

    #[test]
    fn without_pole_the_chain_keeps_bending_its_way() {
        let sk = leg(r#"{"bone": "espinilla", "target": "control"}"#);
        let a = anim(r#"{"object": "o", "bone": "control", "position": [[0, [0, 0.4, 0]]]}"#);
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        let knee = point(&g, &sk, "espinilla", false);
        assert!(knee.z > 0.2 && knee.x.abs() < 1e-9, "{knee}");
        assert!((point(&g, &sk, "espinilla", true) - DVec3::new(0.0, 0.4, 0.0)).length() < 1e-9);
    }

    #[test]
    fn longer_chains_use_fabrik_and_single_bones_aim() {
        // Una cola de cuatro huesos en línea que se curva hasta el objetivo.
        let sk: Skeleton = serde_json::from_str(
            r#"{"bones": [
                {"name": "base", "head": [0, 0, 0], "tail": [0, 0, -0.1]},
                {"name": "c1", "parent": "base", "head": [0, 0, 0], "tail": [0, 0, -0.5]},
                {"name": "c2", "parent": "c1", "head": [0, 0, -0.5], "tail": [0, 0, -1]},
                {"name": "c3", "parent": "c2", "head": [0, 0, -1], "tail": [0, 0, -1.5]},
                {"name": "c4", "parent": "c3", "head": [0, 0, -1.5], "tail": [0, 0, -2]},
                {"name": "punta", "parent": "base", "head": [0, 0, -2], "tail": [0, 0, -2.1], "deform": false},
                {"name": "mira", "head": [0, 0, 1], "tail": [0, 0, 1.3]},
                {"name": "foco", "head": [0, 1, 2], "tail": [0, 1, 2.1], "deform": false}],
                "ik": [{"bone": "c4", "target": "punta", "chain": 4}, {"bone": "mira", "target": "foco", "chain": 1}]}"#,
        )
        .unwrap();
        assert!(sk.validate().is_ok(), "{:?}", sk.validate());
        let a = anim(r#"{"object": "o", "bone": "punta", "position": [[0, [1, 0.5, 0.8]]]}"#);
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        let goal = point(&g, &sk, "punta", false);
        assert!((point(&g, &sk, "c4", true) - goal).length() < 1e-6);
        for b in ["c1", "c2", "c3", "c4"] {
            assert!((length(&g, &sk, b) - 0.5).abs() < 1e-9, "{b}");
        }
        assert!((point(&g, &sk, "c1", true) - point(&g, &sk, "c2", false)).length() < 1e-9);
        // Un hueso solo apunta su punta hacia el objetivo.
        let dir = (point(&g, &sk, "mira", true) - point(&g, &sk, "mira", false)).normalize();
        assert!((dir - DVec3::new(0.0, 1.0, 1.0).normalize()).length() < 1e-9, "{dir}");
    }

    #[test]
    fn renames_follow_the_chains_and_scenes_pose_with_them() {
        let mut sk = leg(r#"{"bone": "espinilla", "target": "control", "pole": "rodilla"}"#);
        sk.bones[0].deform = false;
        let mut doc = modeleasy_core::Document::from_json(
            r#"{"name": "x", "objects": [{"name": "o", "ops": [
                {"op": "cube", "size": [0.1, 1, 0.1], "segments": [1, 6, 1], "center": [0, 0.5, 0.03]}]}],
             "animations": [{"name": "a", "tracks": [{"object": "o", "bone": "control", "position": [[0, [0, 0.3, 0.1]]]}]}]}"#,
        )
        .unwrap();
        doc.objects[0].skeleton = Some(sk);
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        for (old, new) in [("espinilla", "tibia"), ("control", "pie_ik"), ("rodilla", "polo")] {
            doc.rename_bone("o", old, new).unwrap();
        }
        let ik = &doc.objects[0].skeleton.as_ref().unwrap().ik_chains().next().unwrap();
        assert_eq!(
            (ik.bone.as_str(), ik.target.as_str(), ik.pole.as_deref()),
            ("tibia", "pie_ik", Some("polo"))
        );
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        // El pie de la malla sube con el control (de 0 a ~0.3 m).
        let scene = crate::eval::evaluate(&doc).unwrap();
        let posed = crate::anim::pose_scene(&doc, &scene, doc.animation("a"), 0.0);
        let low = posed.get("o").unwrap().mesh.positions.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        assert!((low - 0.3).abs() < 0.05, "{low}");
        let lines = crate::anim::bone_lines(&doc, &posed, doc.animation("a"), 0.0);
        let tibia = lines.iter().find(|l| l.bone == "tibia").unwrap();
        assert!((tibia.tail - DVec3::new(0.0, 0.3, 0.1)).length() < 1e-9, "{:?}", tibia.tail);
    }

    #[test]
    fn weight_mixes_and_limits_hold_the_knee() {
        let mut sk = leg(r#"{"bone": "espinilla", "target": "control", "pole": "rodilla", "weight": 0.5}"#);
        assert!(sk.validate().is_ok(), "{:?}", sk.validate());
        let a = anim(r#"{"object": "o", "bone": "control", "position": [[0, [0, 0.1, 0.1]]]}"#);
        let tip = |sk: &Skeleton, a: &Animation| {
            let g = bone_globals(sk, Some(a), "o", 0.0);
            point(&g, sk, "espinilla", true)
        };
        // A medias, la punta no llega pero se acerca.
        let half = tip(&sk, &a);
        let goal = DVec3::new(0.0, 0.1, 0.1);
        assert!((half - goal).length() > 0.01 && (half - goal).length() < goal.length() * 0.75, "{half}");
        // La rodilla solo se dobla hasta 60° (en X, hacia atrás): si llega, llega igual.
        *sk.constraints[0].weight_mut() = 1.0;
        sk.bones[2].limits = Some(modeleasy_core::RotationLimits { min: [0.0, 0.0, 0.0], max: [60.0, 0.0, 0.0] });
        assert!((tip(&sk, &a) - goal).length() < 1e-6, "{}", tip(&sk, &a));
        // Si hace falta doblarla más, se queda en 60° lo más cerca que puede.
        let a = anim(r#"{"object": "o", "bone": "control", "position": [[0, [0, 0.6, 0.1]]]}"#);
        let poses = bone_poses(&sk, Some(&a), "o", 0.0);
        let knee = modeleasy_core::quat_to_euler(poses[2].rotation);
        assert!(knee[0] <= 60.0 + 1e-6 && knee[1].abs() < 1e-6 && knee[2].abs() < 1e-6, "{knee:?}");
        assert!((knee[0] - 60.0).abs() < 1e-3, "{knee:?}");
        let free = leg(r#"{"bone": "espinilla", "target": "control", "pole": "rodilla"}"#);
        let goal = DVec3::new(0.0, 0.6, 0.1);
        let (limited, unlimited) = ((tip(&sk, &a) - goal).length(), (tip(&free, &a) - goal).length());
        assert!(unlimited < 1e-6 && limited > 0.05 && limited < 0.6, "{limited} {unlimited}");
    }

    /// Brazo izquierdo recto a lo largo de +X colgado del pecho, mano y un
    /// control colgado del pecho; `extra` va en la cadena IK.
    fn straight_arm(extra: &str) -> Skeleton {
        let sk: Skeleton = serde_json::from_str(&format!(
            r#"{{"bones": [
                {{"name": "cadera", "head": [0, 1, 0], "tail": [0, 1.2, 0]}},
                {{"name": "pecho", "parent": "cadera", "head": [0, 1.2, 0], "tail": [0, 1.5, 0]}},
                {{"name": "brazo", "parent": "pecho", "head": [0.2, 1.4, 0], "tail": [0.5, 1.4, 0]}},
                {{"name": "antebrazo", "parent": "brazo", "head": [0.5, 1.4, 0], "tail": [0.8, 1.4, 0]}},
                {{"name": "mano", "parent": "antebrazo", "head": [0.8, 1.4, 0], "tail": [0.9, 1.4, 0]}},
                {{"name": "control", "parent": "pecho", "head": [0.8, 1.4, 0], "tail": [0.8, 1.4, 0.1], "deform": false}},
                {{"name": "codo", "parent": "pecho", "head": [0.5, 1.4, -0.4], "tail": [0.5, 1.4, -0.3], "deform": false}}],
                "constraints": [{{"type": "ik", "bone": "antebrazo", "target": "control"{extra}}}]}}"#
        ))
        .unwrap();
        assert!(sk.validate().is_ok(), "{:?}", sk.validate());
        sk
    }

    #[test]
    fn targets_follow_their_parents() {
        // El control cuelga del pecho y es el pecho el que gira (y la cadera
        // se mueve): la mano llega a donde lo deja el pecho.
        let sk = straight_arm("");
        let a = anim(
            r#"{"object": "o", "bone": "cadera", "position": [[0, [0, -0.2, 0.1]]], "rotation": [[0, [10, 0, 0]]]},
               {"object": "o", "bone": "pecho", "rotation": [[0, [0, 30, 20]]]},
               {"object": "o", "bone": "control", "position": [[0, [-0.2, -0.1, 0.1]]]}"#,
        );
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        let goal = point(&g, &sk, "control", false);
        assert!((point(&g, &sk, "antebrazo", true) - goal).length() < 1e-9);
        // La posición de las claves va en los ejes del padre (girados con él).
        let still = bone_globals(&sk, None, "o", 0.0);
        let chest = g[1].to_scale_rotation_translation().1;
        let moved = goal - g[1].transform_point3(still[1].inverse().transform_point3(DVec3::new(0.8, 1.4, 0.0)));
        assert!((moved - chest * DVec3::new(-0.2, -0.1, 0.1)).length() < 1e-9, "{moved}");
    }

    /// Cuánto gira el brazo sobre su propio eje en la pose (grados).
    fn arm_twist(sk: &Skeleton, a: &Animation) -> f64 {
        let poses = bone_poses(sk, Some(a), "o", 0.0);
        let g = crate::anim::pose_globals(sk, &poses);
        let dir = (point(&g, sk, "brazo", true) - point(&g, sk, "brazo", false)).normalize();
        // Sin giro sobre el eje, el arco más corto desde el reposo basta.
        let q = g[2].to_scale_rotation_translation().1;
        let swing = DQuat::from_rotation_arc(DVec3::X, dir);
        (swing.inverse() * q).angle_between(DQuat::IDENTITY).to_degrees()
    }

    #[test]
    fn straight_chains_bend_toward_the_rest_pole_or_bend() {
        // La mano se acerca al hombro: el codo tiene que doblarse.
        let a = anim(r#"{"object": "o", "bone": "control", "position": [[0, [-0.3, 0, 0.2]]]}"#);
        let elbow = |sk: &Skeleton| {
            let g = bone_globals(sk, Some(&a), "o", 0.0);
            assert!((point(&g, sk, "antebrazo", true) - point(&g, sk, "control", false)).length() < 1e-9);
            point(&g, sk, "antebrazo", false)
        };
        // Sin nada que lo diga, la articulación va hacia delante (+Z).
        assert!(elbow(&straight_arm("")).z > 0.1);
        // Con el pole detrás en reposo, hacia atrás y sin retorcer el brazo.
        let pole = straight_arm(r#", "pole": "codo""#);
        assert!(elbow(&pole).z < -0.05, "{}", elbow(&pole));
        assert!(arm_twist(&pole, &a) < 1.0, "{}", arm_twist(&pole, &a));
        // Antes se retorcía media vuelta: el lado por defecto (+Z) mira al pole.
        let mut old = pole.clone();
        if let Constraint::Ik(ik) = &mut old.constraints[0] {
            ik.bend = Some([0.0, 0.0, 1.0]);
        }
        assert!(arm_twist(&old, &a) > 170.0, "{}", arm_twist(&old, &a));
        // bend sin pole: el codo va hacia abajo (en z, a medio camino del objetivo).
        let down = straight_arm(r#", "bend": [0, -1, 0]"#);
        let e = elbow(&down);
        assert!(e.y < 1.3 && (e.z - 0.1).abs() < 1e-9, "{e}");
        // Gira con la raíz de la cadena: con el brazo girado 90° sobre su eje, el codo va hacia +Z.
        let a = anim(
            r#"{"object": "o", "bone": "control", "position": [[0, [-0.3, 0, 0]]]},
               {"object": "o", "bone": "brazo", "rotation": [[0, [-90, 0, 0]]]}"#,
        );
        let g = bone_globals(&down, Some(&a), "o", 0.0);
        let e = point(&g, &down, "antebrazo", false);
        assert!(e.z > 0.1 && (e.y - 1.4).abs() < 1e-9, "{e}");
        let mut zero = down.clone();
        if let Constraint::Ik(ik) = &mut zero.constraints[0] {
            ik.bend = Some([0.0; 3]);
        }
        assert!(zero.validate().unwrap_err().contains("bend"));
    }

    #[test]
    fn bones_with_roll_and_scaled_parents_still_reach() {
        let mut sk = leg(r#"{"bone": "espinilla", "target": "control", "pole": "rodilla"}"#);
        sk.bones[1].roll = Some(40.0);
        sk.bones[2].roll = Some(-15.0);
        let a = anim(
            r#"{"object": "o", "bone": "control", "position": [[0, [0.1, 0.3, 0.3]]]},
               {"object": "o", "bone": "cadera", "rotation": [[0, [0, 30, 10]]], "scale": [[0, [1.2, 1.2, 1.2]]]},
               {"object": "o", "bone": "muslo", "rotation": [[0, [20, 0, 0]]]}"#,
        );
        let g = bone_globals(&sk, Some(&a), "o", 0.0);
        let tip = point(&g, &sk, "espinilla", true);
        assert!((tip - point(&g, &sk, "control", false)).length() < 1e-9, "{tip}");
    }
}
