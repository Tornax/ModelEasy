//! Poses: la escena en un instante de una animación (objetos movidos y mallas
//! deformadas por sus esqueletos).

use std::sync::Arc;

use glam::{DMat4, DQuat, DVec3};
use modeleasy_core::{euler_quat, Animation, Channel, Constraint, Document, Skeleton};

use crate::eval::EvaluatedScene;

/// Pose de un hueso: desplazamiento desde su reposo (en los ejes del
/// padre), giro en los ejes del objeto (los de un hueso con `roll` ya
/// pasados a ellos) y escala (en los ejes del hueso si tiene `roll`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    pub offset: DVec3,
    pub rotation: DQuat,
    pub scale: DVec3,
}

/// Pose de cada hueso de `Skeleton::rig` en el tiempo `t` de la animación:
/// las claves, después la pila de restricciones y, al final, los segmentos
/// de giro. Las restricciones que miran a otro objeto no hacen nada (para
/// ellas, `ScenePose` o `bone_poses_with`).
pub fn bone_poses(sk: &Skeleton, anim: Option<&Animation>, object: &str, t: f64) -> Vec<BonePose> {
    bone_poses_with(sk, anim, object, t, &|_| None)
}

/// Como `bone_poses`; `objects` da la posición de un objeto de la escena en
/// el espacio de la malla (para `look_at` con `object`).
pub fn bone_poses_with(
    sk: &Skeleton,
    anim: Option<&Animation>,
    object: &str,
    t: f64,
    objects: &dyn Fn(&str) -> Option<DVec3>,
) -> Vec<BonePose> {
    let mut poses: Vec<BonePose> = sk
        .bones
        .iter()
        .map(|b| {
            let sample =
                |c: Channel| anim.and_then(|a| a.sample(object, Some(&b.name), c, t)).unwrap_or(c.rest());
            let frame = b.key_frame();
            BonePose {
                offset: DVec3::from(sample(Channel::Position)),
                rotation: frame * euler_quat(sample(Channel::Rotation)) * frame.inverse(),
                scale: DVec3::from(sample(Channel::Scale)),
            }
        })
        .collect();
    let weight = |c: &Constraint| anim.and_then(|a| a.constraint_weight(object, c.id(), t)).unwrap_or(c.weight());
    crate::constraints::solve(sk, &mut poses, &weight, objects);
    // El giro de cada hueso sobre su eje, seguido en el tiempo por sus claves
    // (más de media vuelta sigue siendo más de media vuelta).
    let keyed = |bone: usize, axis: DVec3| anim.and_then(|a| keyed_twist(sk, a, object, bone, axis, t));
    twist_poses(sk, &mut poses, &keyed);
    poses
}

/// Giro sobre `axis` del hueso `bone` según sus claves en el tiempo `t`,
/// sumando los cambios desde el principio de la animación (sin saltar de
/// media vuelta a menos media vuelta); None si no tiene claves de giro.
fn keyed_twist(sk: &Skeleton, anim: &Animation, object: &str, bone: usize, axis: DVec3, t: f64) -> Option<f64> {
    use std::f64::consts::{PI, TAU};
    let b = &sk.bones[bone];
    let frame = b.key_frame();
    let at = |time: f64| -> Option<f64> {
        let e = anim.sample(object, Some(&b.name), Channel::Rotation, time)?;
        Some(twist_angle(frame * euler_quat(e) * frame.inverse(), axis))
    };
    let wrap = |d: f64| (d + PI).rem_euclid(TAU) - PI;
    let mut prev = at(0.0_f64.min(t))?;
    let mut total = prev;
    // Pasos de 1/60 s (como mucho 6000), partidos donde el giro cambia mucho.
    let steps = ((t * 60.0).ceil() as usize).clamp(1, 6000);
    let dt = t.max(0.0) / steps as f64;
    for k in 1..=steps {
        let time = dt * k as f64;
        let a = at(time)?;
        total += if wrap(a - prev).abs() > PI / 3.0 {
            // Un giro rápido: más fino para no confundir el sentido.
            let (mut p, mut d) = (prev, 0.0);
            for j in 1..=16 {
                let q = at(time - dt + dt * j as f64 / 16.0)?;
                d += wrap(q - p);
                p = q;
            }
            d
        } else {
            wrap(a - prev)
        };
        prev = a;
    }
    Some(total)
}

/// Ángulo (radianes, de -π a π) del giro de `q` sobre el eje unitario
/// `axis`: la parte «twist» de su descomposición q = swing · twist.
pub fn twist_angle(q: DQuat, axis: DVec3) -> f64 {
    let along = DVec3::new(q.x, q.y, q.z).dot(axis);
    if along.abs() < 1e-15 && q.w.abs() < 1e-15 {
        // Media vuelta perpendicular al eje: no hay giro sobre él.
        return 0.0;
    }
    let a = 2.0 * along.atan2(q.w);
    // Mismo giro con el cuaternión opuesto: entre -π y π.
    if a > std::f64::consts::PI {
        a - std::f64::consts::TAU
    } else if a < -std::f64::consts::PI {
        a + std::f64::consts::TAU
    } else {
        a
    }
}

/// Añade a las poses de los huesos del esqueleto las de sus segmentos de
/// giro: cada uno gira sobre el eje del hueso lo que deshace su giro sobre
/// ese eje (en la cabeza no gira respecto al padre) más la parte que le toca
/// de él y del giro del hijo de la punta sobre el mismo eje. `keyed` da ese
/// giro según las claves, seguido en el tiempo, para elegir la vuelta.
fn twist_poses(sk: &Skeleton, poses: &mut Vec<BonePose>, keyed: &dyn Fn(usize, DVec3) -> Option<f64>) {
    let mut cache: std::collections::HashMap<(usize, usize), Option<f64>> = std::collections::HashMap::new();
    // El giro de la pose (de -π a π) en la vuelta más cercana al de las claves.
    let mut turn = |bone: usize, owner: usize, axis: DVec3, poses: &[BonePose]| {
        let actual = twist_angle(poses[bone].rotation, axis);
        match *cache.entry((bone, owner)).or_insert_with(|| keyed(bone, axis)) {
            Some(k) => actual + std::f64::consts::TAU * ((k - actual) / std::f64::consts::TAU).round(),
            None => actual,
        }
    };
    for t in sk.twist_segments() {
        let b = &sk.bones[t.bone];
        let axis = (DVec3::from(b.tail) - DVec3::from(b.head)).normalize();
        let own = turn(t.bone, t.bone, axis, poses);
        let child = t.child.map_or(0.0, |c| turn(c, t.bone, axis, poses));
        let angle = -own + t.fraction() * (own + child);
        poses.push(BonePose {
            offset: DVec3::ZERO,
            rotation: DQuat::from_axis_angle(axis, angle),
            scale: DVec3::ONE,
        });
    }
}

/// Matriz de cada hueso con estas poses (de su espacio, con origen en la
/// cabeza y los ejes del objeto en reposo, al de la malla). `sk` es el
/// esqueleto de las poses: el del objeto o su `rig`.
pub fn pose_globals(sk: &Skeleton, poses: &[BonePose]) -> Vec<DMat4> {
    let parents = sk.parents();
    let mut out = vec![DMat4::IDENTITY; sk.bones.len()];
    for i in sk.order() {
        let b = &sk.bones[i];
        let p = &poses[i];
        let head = DVec3::from(b.head);
        let rest = match parents[i] {
            Some(p) => head - DVec3::from(sk.bones[p].head),
            None => head,
        };
        // La escala de un hueso con roll va en sus ejes: O · S · O⁻¹.
        let frame = DMat4::from_quat(b.key_frame());
        let local = DMat4::from_rotation_translation(p.rotation, rest + p.offset)
            * frame
            * DMat4::from_scale(p.scale)
            * frame.inverse();
        out[i] = match parents[i] {
            Some(p) => out[p] * local,
            None => local,
        };
    }
    out
}

/// Matriz de cada hueso en la pose (de su espacio, con origen en la cabeza y
/// los ejes del objeto en reposo, al de la malla). `t` es tiempo de la animación.
/// La rotación y la escala de un hueso con `roll` van en sus ejes. Son los
/// huesos de `Skeleton::rig` (con los segmentos de giro al final).
pub fn bone_globals(sk: &Skeleton, anim: Option<&Animation>, object: &str, t: f64) -> Vec<DMat4> {
    pose_globals(&sk.rig(), &bone_poses(sk, anim, object, t))
}

/// Matrices de skinning (de los huesos de `Skeleton::rig`, como los índices
/// de los pesos): llevan un punto de la malla en reposo a la pose.
pub fn skinning(sk: &Skeleton, globals: &[DMat4]) -> Vec<DMat4> {
    sk.rig()
        .bones
        .iter()
        .zip(globals)
        .map(|(b, g)| *g * DMat4::from_translation(-DVec3::from(b.head)))
        .collect()
}

/// Posición, rotación y escala de un objeto en el tiempo `t` de la animación.
pub fn object_trs(doc: &Document, index: usize, anim: Option<&Animation>, t: f64) -> [[f64; 3]; 3] {
    let o = &doc.objects[index];
    let sample = |c: Channel| anim.and_then(|a| a.sample(&o.name, None, c, t));
    [
        sample(Channel::Position).unwrap_or(o.position),
        sample(Channel::Rotation).unwrap_or(o.rotation),
        sample(Channel::Scale).unwrap_or(o.scale),
    ]
}

/// La escena posada en un instante: matrices de objetos y huesos. Las
/// restricciones `look_at` que miran a otro objeto necesitan dónde está, y
/// los objetos pegados a un hueso, la pose de su esqueleto: se resuelven en
/// el orden en que se puede (un ciclo deja sin objetivo a la restricción).
pub struct ScenePose {
    /// Matriz del mundo de cada objeto.
    pub worlds: Vec<DMat4>,
    /// Matriz del padre de cada objeto, con el hueso al que va pegado (la
    /// identidad en los de la raíz): la del mundo es esta por la local.
    pub parents: Vec<DMat4>,
    /// Pose de los huesos de `Skeleton::rig` de cada objeto con esqueleto.
    pub poses: Vec<Option<Vec<BonePose>>>,
    /// Sus matrices (`pose_globals`).
    pub globals: Vec<Option<Vec<DMat4>>>,
}

impl ScenePose {
    /// `t` es tiempo de la animación (ya local).
    pub fn new(doc: &Document, anim: Option<&Animation>, t: f64) -> ScenePose {
        let n = doc.objects.len();
        let locals: Vec<DMat4> = (0..n)
            .map(|i| {
                let [p, r, s] = object_trs(doc, i, anim, t);
                modeleasy_core::trs_matrix(p, r, s)
            })
            .collect();
        let parent_of: Vec<Option<usize>> =
            doc.objects.iter().map(|o| o.parent.as_deref().and_then(|p| doc.object_index(p))).collect();
        let mut parents: Vec<Option<DMat4>> = vec![None; n];
        let mut worlds: Vec<Option<DMat4>> = vec![None; n];
        let mut poses: Vec<Option<Vec<BonePose>>> = vec![None; n];
        let mut globals: Vec<Option<Vec<DMat4>>> = vec![None; n];
        let pose_of = |i: usize, worlds: &[Option<DMat4>]| -> Vec<BonePose> {
            let sk = doc.skeleton_of(i).expect("con esqueleto");
            let inverse = worlds[i].map(|w| w.inverse());
            let objects = |name: &str| -> Option<DVec3> {
                let w = worlds[doc.object_index(name)?]?;
                Some(inverse?.transform_point3(w.transform_point3(DVec3::ZERO)))
            };
            bone_poses_with(sk, anim, &doc.objects[i].name, t, &objects)
        };
        let mut forced = false;
        loop {
            let mut progress = false;
            for i in 0..n {
                if poses[i].is_none() {
                    if let Some(sk) = doc.skeleton_of(i) {
                        let refs: Vec<&str> = sk.constraints.iter().filter_map(Constraint::object_ref).collect();
                        let ready = refs.is_empty()
                            || (worlds[i].is_some() && refs.iter().all(|r| doc.object_index(r).is_none_or(|j| worlds[j].is_some())));
                        if ready || forced {
                            let p = pose_of(i, &worlds);
                            globals[i] = Some(pose_globals(&sk.rig(), &p));
                            poses[i] = Some(p);
                            progress = true;
                            forced = false;
                        }
                    }
                }
                if parents[i].is_none() {
                    let m = match parent_of[i] {
                        None => Some(DMat4::IDENTITY),
                        Some(p) => worlds[p].and_then(|pw| match (&doc.objects[i].bone, doc.skeleton_of(p)) {
                            (Some(bone), Some(sk)) => {
                                let g = globals[p].as_ref()?;
                                let attach = sk.bone_index(bone).map_or(DMat4::IDENTITY, |b| {
                                    g[b] * DMat4::from_translation(-DVec3::from(sk.bones[b].head))
                                });
                                Some(pw * attach)
                            }
                            _ => Some(pw),
                        }),
                    };
                    if let Some(m) = m {
                        parents[i] = Some(m);
                        worlds[i] = Some(m * locals[i]);
                        progress = true;
                    }
                }
            }
            if parents.iter().all(Option::is_some)
                && (0..n).all(|i| poses[i].is_some() || doc.skeleton_of(i).is_none())
            {
                break;
            }
            if !progress {
                if forced {
                    // Un ciclo en la jerarquía (validate lo rechaza).
                    break;
                }
                // Un ciclo de miradas: el primero que falta se posa sin los objetivos que no se saben.
                forced = true;
            }
        }
        ScenePose {
            worlds: worlds.into_iter().map(|m| m.unwrap_or(DMat4::IDENTITY)).collect(),
            parents: parents.into_iter().map(|m| m.unwrap_or(DMat4::IDENTITY)).collect(),
            poses,
            globals,
        }
    }

    /// Matrices de skinning del objeto `i` (si tiene esqueleto).
    pub fn skinning(&self, doc: &Document, i: usize) -> Option<Vec<DMat4>> {
        Some(skinning(doc.skeleton_of(i)?, self.globals[i].as_ref()?))
    }
}

/// Pose de los huesos de un objeto de la escena en el tiempo `t` (ya local),
/// con los objetos a los que miran sus restricciones.
pub fn object_bone_poses(doc: &Document, index: usize, anim: Option<&Animation>, t: f64) -> Vec<BonePose> {
    let Some(sk) = doc.skeleton_of(index) else { return Vec::new() };
    if sk.constraints.iter().all(|c| c.object_ref().is_none()) {
        return bone_poses(sk, anim, &doc.objects[index].name, t);
    }
    ScenePose::new(doc, anim, t).poses[index].take().unwrap_or_default()
}

/// Matriz del mundo de cada objeto en la pose (con sus padres y los huesos a
/// los que van pegados).
pub fn posed_worlds(doc: &Document, anim: Option<&Animation>, t: f64) -> Vec<DMat4> {
    ScenePose::new(doc, anim, t).worlds
}

/// Matriz del padre de cada objeto en la pose, con el hueso al que va pegado
/// (la identidad en los de la raíz): la del mundo es esta por la local.
pub fn posed_parents(doc: &Document, anim: Option<&Animation>, t: f64) -> Vec<DMat4> {
    ScenePose::new(doc, anim, t).parents
}

/// La escena en el segundo `time` de reproducción de la animación (que se
/// repite o se queda en el final según su `loop`); sin animación, en reposo.
/// Las mallas sin huesos que se muevan ni formas clave animadas se comparten
/// con `scene`.
pub fn pose_scene(
    doc: &Document,
    scene: &EvaluatedScene,
    anim: Option<&Animation>,
    time: f64,
) -> EvaluatedScene {
    let t = anim.map_or(0.0, |a| a.local_time(time));
    let pose = ScenePose::new(doc, anim, t);
    let mut out = scene.clone();
    for o in &mut out.objects {
        o.world = pose.worlds[o.index];
        // Formas clave con pesos animados (antes que los huesos, como en glTF).
        if let (Some(shapes), Some(anim)) = (&o.shapes, anim) {
            let weights: Vec<f64> = shapes
                .names
                .iter()
                .zip(&shapes.weights)
                .map(|(n, w)| anim.shape_weight(&o.name, n, t).unwrap_or(*w))
                .collect();
            if weights != shapes.weights {
                o.mesh = Arc::new(shapes.morph(&weights));
            }
        }
        // Las instancias usan el esqueleto del original con sus propias pistas.
        let (Some(skin), Some(mats)) = (&o.skin, pose.skinning(doc, o.index)) else {
            continue;
        };
        if mats.iter().all(|m| m.abs_diff_eq(DMat4::IDENTITY, 1e-12)) {
            continue;
        }
        o.mesh = Arc::new(crate::skin::deform(&o.mesh, skin, &mats));
        o.skinning = Some(Arc::new(mats));
    }
    out
}

/// Un hueso dibujable: objeto, hueso, cabeza y cola en el mundo, y si deforma.
#[derive(Clone, Debug)]
pub struct BoneLine {
    pub object: String,
    pub bone: String,
    pub head: DVec3,
    pub tail: DVec3,
    pub deform: bool,
}

/// Los huesos de los objetos visibles de una escena posada con `pose_scene`
/// (mismos `anim` y `time`).
pub fn bone_lines(
    doc: &Document,
    scene: &EvaluatedScene,
    anim: Option<&Animation>,
    time: f64,
) -> Vec<BoneLine> {
    let t = anim.map_or(0.0, |a| a.local_time(time));
    let pose = ScenePose::new(doc, anim, t);
    let mut out = Vec::new();
    for o in scene.objects.iter().filter(|o| o.visible) {
        let (Some(sk), Some(globals)) = (doc.skeleton_of(o.index), &pose.globals[o.index]) else {
            continue;
        };
        for (b, g) in sk.bones.iter().zip(globals) {
            let tail = DVec3::from(b.tail) - DVec3::from(b.head);
            out.push(BoneLine {
                object: o.name.clone(),
                bone: b.name.clone(),
                head: o.world.transform_point3(g.transform_point3(DVec3::ZERO)),
                tail: o.world.transform_point3(g.transform_point3(tail)),
                deform: b.deform,
            });
        }
    }
    out
}

/// Muestras de una curva para exportarla con interpolación lineal (o
/// esférica, si `quat`): las claves y una rejilla de `fps` entre la primera y
/// la última, sin las muestras que la interpolación ya reproduce con un error
/// menor que `tol` (en las unidades de la curva; radianes en los cuaterniones).
/// Los cuaterniones salen sin saltos de signo (el camino corto es el bueno).
pub fn sample_curve<const N: usize>(
    keys: &[f64],
    fps: f64,
    quat: bool,
    tol: f64,
    f: impl Fn(f64) -> [f64; N],
) -> (Vec<f64>, Vec<[f64; N]>) {
    let (times, values) = sample_values(keys, fps, quat && N == 4, tol, |t| f(t).to_vec());
    (times, values.into_iter().map(|v| std::array::from_fn(|k| v[k])).collect())
}

/// Como `sample_curve`, con valores de cualquier longitud (los pesos de las
/// formas clave) e interpolación lineal.
pub fn sample_curve_n(
    keys: &[f64],
    fps: f64,
    tol: f64,
    f: impl Fn(f64) -> Vec<f64>,
) -> (Vec<f64>, Vec<Vec<f64>>) {
    sample_values(keys, fps, false, tol, f)
}

fn sample_values(
    keys: &[f64],
    fps: f64,
    quat: bool,
    tol: f64,
    f: impl Fn(f64) -> Vec<f64>,
) -> (Vec<f64>, Vec<Vec<f64>>) {
    let (Some(&t0), Some(&t1)) = (keys.first(), keys.last()) else {
        return (Vec::new(), Vec::new());
    };
    let mut times: Vec<f64> = keys.to_vec();
    let steps = ((t1 - t0) * fps).ceil() as usize;
    times.extend((1..steps).map(|k| t0 + k as f64 / fps));
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let mut values: Vec<Vec<f64>> = times.iter().map(|&t| f(t)).collect();
    let dot = |a: &[f64], b: &[f64]| -> f64 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
    if quat {
        for i in 1..values.len() {
            if dot(&values[i], &values[i - 1]) < 0.0 {
                values[i] = values[i].iter().map(|x| -x).collect();
            }
        }
    }
    let lerp = |a: &[f64], b: &[f64], s: f64| -> Vec<f64> {
        if quat {
            let q = |v: &[f64]| glam::DQuat::from_xyzw(v[0], v[1], v[2], v[3]);
            let r = q(a).slerp(q(b), s);
            vec![r.x, r.y, r.z, r.w]
        } else {
            a.iter().zip(b).map(|(x, y)| x + (y - x) * s).collect()
        }
    };
    let error = |a: &[f64], b: &[f64]| -> f64 {
        if quat {
            2.0 * dot(a, b).abs().min(1.0).acos()
        } else {
            a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
        }
    };
    // ¿Las muestras entre i y j salen de interpolar i con j?
    // En los cuaterniones, tramos de menos de 90° de giro: cerca de 180° el
    // camino de slerp es ambiguo y cada motor podría ir por un lado.
    let fits = |i: usize, j: usize| -> bool {
        if quat && dot(&values[i], &values[j]) < std::f64::consts::FRAC_1_SQRT_2 {
            return false;
        }
        (i + 1..j).all(|k| {
            let s = (times[k] - times[i]) / (times[j] - times[i]);
            error(&lerp(&values[i], &values[j], s), &values[k]) <= tol
        })
    };
    let mut kept = vec![0];
    let n = times.len();
    let mut j = 2;
    while j < n {
        let last = *kept.last().unwrap();
        if !fits(last, j) {
            kept.push(j - 1);
        }
        j += 1;
    }
    if n > 1 {
        kept.push(n - 1);
    }
    // Una curva constante se queda en una muestra.
    if kept.len() == 2 && error(&values[kept[0]], &values[kept[1]]) <= tol && fits(kept[0], kept[1]) {
        kept.pop();
    }
    (kept.iter().map(|&i| times[i]).collect(), kept.iter().map(|&i| values[i].clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::evaluate;

    fn doc() -> Document {
        Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "brazo", "position": [0, 1, 0], "ops": [
                    {"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0]},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0]}]}},
                {"name": "mano", "parent": "brazo", "bone": "b", "position": [1.1, 0, 0], "ops": [{"op": "sphere", "radius": 0.1}]}],
             "animations": [{"name": "doblar", "tracks": [
                {"object": "brazo", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [0, 0, 90]]]},
                {"object": "brazo", "position": [[0, [0, 1, 0]], [1, [0, 2, 0]]]}]}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn pose_moves_objects_bones_and_attached_children() {
        let doc = doc();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let anim = doc.animation("doblar");
        // En reposo (t = 0) todo queda igual y las mallas se comparten.
        let rest = pose_scene(&doc, &scene, anim, 0.0);
        for (a, b) in scene.objects.iter().zip(&rest.objects) {
            assert!(Arc::ptr_eq(&a.mesh, &b.mesh));
            assert!(a.world.abs_diff_eq(b.world, 1e-12));
        }
        // Al final, el objeto ha subido 1 m y el hueso b apunta hacia arriba.
        let end = pose_scene(&doc, &scene, anim, 1.0);
        let brazo = end.get("brazo").unwrap();
        assert!((brazo.world.w_axis.y - 2.0).abs() < 1e-12);
        let tip = brazo.mesh.positions.iter().copied().fold(DVec3::NEG_INFINITY, DVec3::max);
        assert!((tip.y - 1.0).abs() < 0.15, "{tip}");
        // La mano sigue a la punta del hueso: (1.1, 0, 0) gira a (0, 1.1, 0) + 1 m de subida + 1 m del objeto.
        let mano = end.get("mano").unwrap().world.transform_point3(DVec3::ZERO);
        assert!((mano - DVec3::new(0.0, 3.1, 0.0)).length() < 1e-9, "{mano}");
        let lines = bone_lines(&doc, &end, anim, 1.0);
        assert_eq!(lines.len(), 2);
        assert!((lines[1].tail - DVec3::new(0.0, 3.0, 0.0)).length() < 1e-9, "{:?}", lines[1]);
        // El padre posado de la mano (para el gizmo): mover su posición en reposo
        // la lleva a lo largo del hueso doblado.
        let parent = posed_parents(&doc, anim, 1.0)[1];
        assert!((parent * doc.objects[1].local_matrix()).abs_diff_eq(end.get("mano").unwrap().world, 1e-12));
        let moved = parent.transform_point3(DVec3::new(1.2, 0.0, 0.0));
        assert!((moved - DVec3::new(0.0, 3.2, 0.0)).length() < 1e-9, "{moved}");
        assert_eq!(posed_parents(&doc, anim, 1.0)[0], DMat4::IDENTITY);
        // A mitad, en medio.
        let mid = pose_scene(&doc, &scene, anim, 0.5);
        assert!((mid.get("brazo").unwrap().world.w_axis.y - 1.5).abs() < 1e-12);
    }

    #[test]
    fn bones_with_roll_turn_and_scale_in_their_own_axes() {
        let sk: Skeleton = serde_json::from_str(
            r#"{"bones": [{"name": "a", "head": [0, 0, 0], "tail": [1, 0, 0], "roll": 30},
                {"name": "b", "parent": "a", "head": [1, 0, 0], "tail": [1, -1, 0]}]}"#,
        )
        .unwrap();
        let anim: Animation = serde_json::from_str(
            r#"{"name": "x", "tracks": [{"object": "o", "bone": "a", "rotation": [[0, [0, 90, 0]]], "scale": [[0, [1, 1, 1]], [1, [1, 2, 1]]]}]}"#,
        )
        .unwrap();
        // +Y del hueso hacia la punta (+X): girar en Y lo retuerce sin mover la punta.
        assert!((sk.bones[0].frame() * DVec3::Y - DVec3::X).length() < 1e-12);
        let tail = |t: f64| bone_globals(&sk, Some(&anim), "o", t)[0].transform_point3(DVec3::X);
        assert!((tail(0.0) - DVec3::X).length() < 1e-12, "{}", tail(0.0));
        // Escalar su Y lo alarga (en los ejes del objeto, estiraría hacia arriba).
        assert!((tail(1.0) - DVec3::X * 2.0).length() < 1e-12, "{}", tail(1.0));
        // Un hueso hacia -Y: media vuelta sobre Z.
        assert!((sk.bones[1].frame() * DVec3::Y + DVec3::Y).length() < 1e-12);
        assert!((sk.bones[1].frame() * DVec3::X + DVec3::X).length() < 1e-12);
        // Sin roll, el giro va en los ejes del objeto: la punta se mueve.
        let mut plain = sk.clone();
        plain.bones[0].roll = None;
        let moved = bone_globals(&plain, Some(&anim), "o", 0.0)[0].transform_point3(DVec3::X);
        assert!((moved - DVec3::new(0.0, 0.0, -1.0)).length() < 1e-12, "{moved}");
    }

    #[test]
    fn instances_share_the_skeleton_and_move_apart() {
        // Una copia del brazo con su propia pista: se dobla al revés que el
        // original; la mano pegada a la copia la sigue.
        let mut d = doc();
        let extra: Document = Document::from_json(
            r#"{"name": "y", "objects": [
                {"name": "copia", "instance_of": "brazo", "position": [0, 0, 3]},
                {"name": "mano2", "parent": "copia", "bone": "b", "position": [1.1, 0, 0], "ops": [{"op": "sphere", "radius": 0.1}]}],
             "animations": [{"name": "doblar", "tracks": [
                {"object": "copia", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [0, 0, -90]]]}]}]}"#,
        )
        .unwrap();
        d.objects.extend(extra.objects);
        d.animations[0].tracks.extend(extra.animations[0].tracks.clone());
        assert!(d.validate().is_empty(), "{:?}", d.validate());
        let scene = evaluate(&d).unwrap();
        let (a, b) = (scene.get("brazo").unwrap(), scene.get("copia").unwrap());
        assert!(
            Arc::ptr_eq(&a.mesh, &b.mesh) && Arc::ptr_eq(a.skin.as_ref().unwrap(), b.skin.as_ref().unwrap())
        );
        let end = pose_scene(&d, &scene, d.animation("doblar"), 1.0);
        let top = |name: &str| {
            let o = end.get(name).unwrap();
            o.mesh
                .positions
                .iter()
                .map(|p| o.world.transform_point3(*p).y)
                .fold(f64::NEG_INFINITY, f64::max)
        };
        // El original sube 1 m y dobla hacia arriba; la copia (en y = 0) dobla hacia abajo.
        assert!((top("brazo") - 3.0).abs() < 0.15, "{}", top("brazo"));
        assert!((top("copia") - 0.1).abs() < 1e-9, "{}", top("copia"));
        let mano2 = end.get("mano2").unwrap().world.transform_point3(DVec3::ZERO);
        assert!((mano2 - DVec3::new(0.0, -1.1, 3.0)).length() < 1e-9, "{mano2}");
        assert_eq!(bone_lines(&d, &end, d.animation("doblar"), 1.0).len(), 4);
        // Renombrar un hueso del original sigue también las pistas y pegados de la copia.
        d.rename_bone("brazo", "b", "antebrazo").unwrap();
        assert_eq!(d.objects[3].bone.as_deref(), Some("antebrazo"));
        assert!(d.validate().is_empty(), "{:?}", d.validate());
    }

    #[test]
    fn skeleton_rules_are_validated() {
        let mut d = doc();
        d.objects[1].bone = Some("c".into());
        assert!(d.validate().join("\n").contains("no existe el hueso 'c'"));
        let mut d = doc();
        d.animations[0].tracks[0].bone = Some("c".into());
        assert!(d.validate().join("\n").contains("pista 0 (brazo/c)"), "{:?}", d.validate());
        // Una instancia no lleva esqueleto propio (usa el del original).
        let mut d = doc();
        let mut copy = modeleasy_core::Object::new("copia");
        copy.instance_of = Some("brazo".into());
        copy.skeleton = d.objects[0].skeleton.clone();
        d.objects.push(copy);
        assert!(d.validate().join("\n").contains("skeleton va en el objeto original"));
        // Renombrar un hueso lo sigue en pistas y objetos pegados.
        let mut d = doc();
        d.rename_bone("brazo", "b", "antebrazo").unwrap();
        assert_eq!(d.objects[1].bone.as_deref(), Some("antebrazo"));
        assert_eq!(d.animations[0].tracks[0].bone.as_deref(), Some("antebrazo"));
        assert!(d.rename_bone("brazo", "a", "antebrazo").is_err());
        assert!(d.validate().is_empty(), "{:?}", d.validate());
        // Renombrar el objeto sigue sus pistas; borrarlo las quita.
        let mut d = doc();
        d.rename_object("brazo", "pierna").unwrap();
        assert_eq!(d.animations[0].tracks[0].object, "pierna");
        d.remove_object("pierna", true).unwrap();
        assert!(d.animations[0].tracks.is_empty());
        assert!(d.validate().is_empty());
    }

    /// Antebrazo de caja a lo largo de X y una mano que gira `degrees` sobre él.
    fn twisted_by(segments: usize, degrees: f64) -> (Document, EvaluatedScene) {
        let doc = Document::from_json(&format!(
            r#"{{"name": "x", "objects": [
                {{"name": "brazo", "ops": [{{"op": "cube", "size": [2, 0.2, 0.2], "segments": [20, 1, 1]}}],
                 "skeleton": {{"bones": [
                    {{"name": "antebrazo", "head": [-1, 0, 0], "tail": [0.6, 0, 0], "twist_segments": {segments}}},
                    {{"name": "mano", "parent": "antebrazo", "head": [0.6, 0, 0], "tail": [1, 0, 0]}}]}}}}],
             "animations": [{{"name": "girar", "tracks": [
                {{"object": "brazo", "bone": "mano", "rotation": [[0, [0, 0, 0]], [1, [{degrees}, 0, 0]]]}}]}}]}}"#
        ))
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        (doc, scene)
    }

    fn twisted(segments: usize) -> (Document, EvaluatedScene) {
        twisted_by(segments, 150.0)
    }

    /// Distancia al eje X más corta de los vértices del antebrazo posado.
    fn thinnest(doc: &Document, scene: &EvaluatedScene) -> f64 {
        let posed = pose_scene(doc, scene, doc.animation("girar"), 1.0);
        let mesh = &posed.get("brazo").unwrap().mesh;
        mesh.positions
            .iter()
            .map(|p| (p.y * p.y + p.z * p.z).sqrt())
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn twist_segments_spread_the_wrist_turn() {
        assert!((twist_angle(DQuat::from_rotation_x(2.0), DVec3::X) - 2.0).abs() < 1e-12);
        assert!((twist_angle(DQuat::from_rotation_x(-3.0), DVec3::X) + 3.0).abs() < 1e-12);
        let swing = DQuat::from_rotation_z(0.7) * DQuat::from_rotation_x(0.4);
        assert!((twist_angle(swing, DVec3::X) - 0.4).abs() < 1e-12);
        assert!(twist_angle(DQuat::from_rotation_y(1.0), DVec3::X).abs() < 1e-12);

        // Sin segmentos, la muñeca se estrangula (efecto caramelo).
        let rest = 0.1 * 2f64.sqrt();
        let (doc, scene) = twisted(0);
        let plain = thinnest(&doc, &scene);
        assert!(plain < 0.5 * rest, "{plain}");
        // Con cuatro, el giro se reparte y la sección apenas adelgaza.
        let (doc, scene) = twisted(4);
        let skin = scene.get("brazo").unwrap().skin.clone().unwrap();
        assert_eq!(skin.bone_vertices.len(), 6);
        assert_eq!(skin.bone_vertices[0], 0, "el antebrazo cede sus vértices a sus segmentos");
        assert!(skin.bone_vertices[2..].iter().all(|n| *n > 0), "{:?}", skin.bone_vertices);
        let spread = thinnest(&doc, &scene);
        assert!(spread > 0.85 * rest, "{spread}");
        // En reposo, nada se mueve; posado, el codo no gira y la muñeca gira como la mano.
        let posed = pose_scene(&doc, &scene, doc.animation("girar"), 1.0);
        let (before, after) = (&scene.get("brazo").unwrap().mesh, &posed.get("brazo").unwrap().mesh);
        for (p, q) in before.positions.iter().zip(&after.positions) {
            let turn = (q.z.atan2(q.y) - p.z.atan2(p.y)).rem_euclid(std::f64::consts::TAU).to_degrees();
            let turn = if turn > 180.0 { turn - 360.0 } else { turn };
            if p.x < -0.95 {
                assert!(turn.abs() < 1.0, "codo {p} gira {turn}°");
            }
            if p.x > 0.55 {
                assert!((turn - 150.0).abs() < 1.0, "muñeca {p} gira {turn}°");
            }
        }
        let lines = bone_lines(&doc, &posed, doc.animation("girar"), 1.0);
        assert_eq!(lines.len(), 2, "se dibujan los huesos del esqueleto, no los segmentos");
    }

    #[test]
    fn twist_segments_follow_turns_beyond_half_a_turn() {
        // La mano gira 270° en un segundo: el antebrazo reparte los 270
        // (a mitad, unos 135°), no los -90° a los que equivale el giro final.
        let (doc, scene) = twisted_by(4, 270.0);
        let anim = doc.animation("girar");
        let rest = &scene.get("brazo").unwrap().mesh;
        let middle_turn = |t: f64| {
            let posed = pose_scene(&doc, &scene, anim, t);
            let mesh = &posed.get("brazo").unwrap().mesh;
            // Un vértice de la mitad del antebrazo (de -1 a 0.6) en la cara +Y.
            let v = (0..rest.positions.len())
                .filter(|&v| rest.positions[v].y > 0.05 && rest.positions[v].z > 0.05)
                .min_by(|&a, &b| (rest.positions[a].x + 0.2).abs().total_cmp(&(rest.positions[b].x + 0.2).abs()))
                .unwrap();
            let (p, q) = (rest.positions[v], mesh.positions[v]);
            (q.z.atan2(q.y) - p.z.atan2(p.y)).rem_euclid(std::f64::consts::TAU).to_degrees()
        };
        let quarter = middle_turn(0.5);
        assert!((quarter - 67.5).abs() < 12.0, "a medio camino: {quarter}°");
        let full = middle_turn(1.0);
        assert!((full - 135.0).abs() < 15.0, "al final, la mitad de 270: {full}°");
        // Sin saltos al pasar de media vuelta (la mano a 180° hacia t = 0.67).
        let turns: Vec<f64> = (10..=20).map(|k| middle_turn(k as f64 / 20.0)).collect();
        for w in turns.windows(2) {
            assert!(w[1] > w[0] && w[1] - w[0] < 12.0, "{turns:?}");
        }
    }

    #[test]
    fn sampled_curves_drop_what_interpolation_rebuilds() {
        // Una recta: solo los extremos.
        let (t, v) = sample_curve(&[0.0, 1.0], 30.0, false, 1e-6, |t| [t * 2.0, 0.0, 0.0]);
        assert_eq!(t, vec![0.0, 1.0]);
        assert_eq!(v[1], [2.0, 0.0, 0.0]);
        // Constante: una muestra.
        let (t, _) = sample_curve(&[0.0, 1.0], 30.0, false, 1e-6, |_| [1.0, 1.0, 1.0]);
        assert_eq!(t.len(), 1);
        // Una vuelta entera en Y: los cuaterniones necesitan muestras
        // intermedias (dos claves iguales no girarían nada) y no saltan de signo.
        let (t, v) = sample_curve(&[0.0, 1.0], 30.0, true, 1e-4, |t| {
            let q = euler_quat([0.0, 360.0 * t, 0.0]);
            [q.x, q.y, q.z, q.w]
        });
        assert!(t.len() >= 4, "{t:?}");
        for w in v.windows(2) {
            let dot: f64 = (0..4).map(|k| w[0][k] * w[1][k]).sum();
            assert!(dot > 0.0);
        }
        // Y reproduce la curva en medio de las muestras que quedan.
        let q = glam::DQuat::from_xyzw(v[0][0], v[0][1], v[0][2], v[0][3]);
        let r = glam::DQuat::from_xyzw(v[1][0], v[1][1], v[1][2], v[1][3]);
        let mid = q.slerp(r, 0.5);
        let want = euler_quat([0.0, 360.0 * (t[0] + t[1]) / 2.0, 0.0]);
        assert!(mid.dot(want).abs() > 1.0 - 1e-6);
    }
}
