//! Esqueleto y animaciones de un objeto de otra escena .json (biblioteca):
//! sus huesos, los hijos que se animan (piezas rígidas) y los objetos
//! pegados a huesos, como articulaciones de un `FileRig`.
//!
//! Cada articulación tiene una matriz en el espacio del import en cada
//! momento: la raíz, quieta; un objeto animado, la suya del mundo; un hueso,
//! la de su objeto por su matriz de skinning y sus ejes en reposo
//! (`Bone::frame`, con origen en la cabeza). Las animaciones se muestrean a
//! 30 fps y en cada clave con la pose completa (IK y segmentos de giro
//! incluidos), y cada articulación guarda su TRS respecto a la del padre,
//! como un nodo de glTF.

use glam::{DMat4, DQuat, DVec3};
use modeleasy_core::{Animation, Channel, Document};

use super::rig::{FileAnimation, FileChannel, FileJoint, FileRig};
use super::clean_name;
use crate::eval::EvaluatedObject;

/// Muestras por segundo de las animaciones de la escena.
const FPS: f64 = 30.0;

/// A qué sigue una articulación.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// La raíz del asset (el objeto importado, o el mundo).
    Root,
    /// Un objeto con claves propias.
    Object(usize),
    /// Un hueso (de `Skeleton::rig`) del objeto.
    Bone(usize, usize),
}

struct Joint {
    name: String,
    parent: Option<usize>,
    kind: Kind,
}

/// Si el objeto tiene claves de posición, giro o escala en alguna animación.
fn has_own_keys(doc: &Document, i: usize) -> bool {
    let name = &doc.objects[i].name;
    doc.animations.iter().flat_map(|a| a.all_tracks()).any(|t| {
        &t.object == name
            && t.bone.is_none()
            && (!t.position.is_empty() || !t.rotation.is_empty() || !t.scale.is_empty())
    })
}

/// Profundidad de `i` bajo `root` (0 en él y en los que no cuelgan de él).
fn depth(doc: &Document, mut i: usize, root: Option<usize>) -> usize {
    let mut d = 0;
    while Some(i) != root && d <= doc.objects.len() {
        match doc.objects[i].parent.as_deref().and_then(|p| doc.object_index(p)) {
            Some(p) => {
                i = p;
                d += 1;
            }
            None => break,
        }
    }
    d
}

/// Traslación, giro y escala de una articulación respecto a su padre.
type Trs = (DVec3, DQuat, DVec3);

fn trs(m: DMat4) -> Trs {
    let (s, r, t) = m.to_scale_rotation_translation();
    (t, r.normalize(), s)
}

/// El rig de los objetos `included` (el primero es `root` si lo hay) de la
/// escena `doc`; `evaluated[k]` es la evaluación de `included[k]` y
/// `offsets[k]` su primer vértice en la malla del import. None si nada se
/// mueve (ni huesos ni piezas animadas). `notes` recibe lo que no se importa.
pub(super) fn scene_rig(
    doc: &Document,
    included: &[usize],
    evaluated: &[&EvaluatedObject],
    offsets: &[usize],
    root: Option<usize>,
    notes: &mut Vec<String>,
) -> Result<Option<FileRig>, String> {
    let moving: Vec<bool> = included.iter().map(|&i| Some(i) != root && has_own_keys(doc, i)).collect();
    let skinned: Vec<bool> = included.iter().map(|&i| doc.skeleton_of(i).is_some()).collect();
    if let Some(r) = root {
        if has_own_keys(doc, r) {
            notes.push("las claves del propio objeto no se importan (anímalo en la escena que lo importa)".into());
        }
    }
    if !moving.iter().chain(&skinned).any(|x| *x) {
        return Ok(None);
    }

    // Articulaciones: la raíz y, de arriba abajo, cada objeto animado y los
    // huesos de cada esqueleto.
    let mut names: Vec<String> = Vec::new();
    let mut unique = |base: &str| -> String {
        let base = match clean_name(base) {
            n if n.is_empty() => "hueso".to_string(),
            n => n,
        };
        let mut name = base.clone();
        for k in 2.. {
            if !names.contains(&name) {
                break;
            }
            name = format!("{base}_{k}");
        }
        names.push(name.clone());
        name
    };
    let root_name = root.map_or("raiz".to_string(), |r| doc.objects[r].name.clone());
    let mut joints = vec![Joint { name: unique(&root_name), parent: None, kind: Kind::Root }];
    // De cada objeto incluido: la articulación que lo mueve y la de cada hueso.
    let n = doc.objects.len();
    let mut anchor: Vec<Option<usize>> = vec![None; n];
    let mut bone_joints: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut order: Vec<usize> = (0..included.len()).collect();
    order.sort_by_key(|&k| (depth(doc, included[k], root), k));
    for k in order {
        let i = included[k];
        let o = &doc.objects[i];
        // Lo que mueve al objeto desde su padre: el hueso al que va pegado o
        // la articulación del padre (la raíz si el padre no se importa).
        let parent = o.parent.as_deref().and_then(|p| doc.object_index(p)).filter(|_| Some(i) != root);
        let from_parent = match parent {
            Some(p) if anchor[p].is_some() => {
                let bone = o.bone.as_deref().and_then(|b| doc.skeleton_of(p)?.rig().bone_index(b));
                match bone.and_then(|b| bone_joints[p].get(b)) {
                    Some(&j) => j,
                    None => anchor[p].expect("hecho"),
                }
            }
            _ => 0,
        };
        anchor[i] = Some(if moving[k] {
            joints.push(Joint { name: unique(&o.name), parent: Some(from_parent), kind: Kind::Object(i) });
            joints.len() - 1
        } else {
            from_parent
        });
        if let Some(sk) = doc.skeleton_of(i) {
            let rig = sk.rig();
            let parents = rig.parents();
            let first = joints.len();
            for (b, bone) in rig.bones.iter().enumerate() {
                let parent = match parents[b] {
                    Some(p) => first + p,
                    None => anchor[i].expect("puesto"),
                };
                joints.push(Joint { name: unique(&bone.name), parent: Some(parent), kind: Kind::Bone(i, b) });
            }
            bone_joints[i] = (first..joints.len()).collect();
        }
    }
    if joints.len() > modeleasy_core::rig::MAX_BONES {
        notes.push(format!(
            "{} huesos y piezas animadas (más de {}): sin esqueleto",
            joints.len(),
            modeleasy_core::rig::MAX_BONES
        ));
        return Ok(None);
    }

    // Matriz de cada articulación en el espacio del import en un momento.
    let worlds = |anim: Option<&Animation>, t: f64| -> Vec<DMat4> {
        let w = crate::anim::posed_worlds(doc, anim, t);
        let base = root.map_or(DMat4::IDENTITY, |r| w[r].inverse());
        let mut skinning: Vec<Option<Vec<DMat4>>> = vec![None; n];
        joints
            .iter()
            .map(|j| match j.kind {
                Kind::Root => DMat4::IDENTITY,
                Kind::Object(i) => base * w[i],
                Kind::Bone(i, b) => {
                    let sk = doc.skeleton_of(i).expect("tiene esqueleto");
                    let mats = skinning[i].get_or_insert_with(|| {
                        let name = &doc.objects[i].name;
                        crate::anim::skinning(sk, &crate::anim::bone_globals(sk, anim, name, t))
                    });
                    let rig = sk.rig();
                    let bone = &rig.bones[b];
                    let frame = DMat4::from_rotation_translation(bone.frame(), DVec3::from(bone.head));
                    base * w[i] * mats[b] * frame
                }
            })
            .collect()
    };
    let locals = |w: &[DMat4]| -> Vec<Trs> {
        joints
            .iter()
            .enumerate()
            .map(|(k, j)| trs(j.parent.map_or(w[k], |p| w[p].inverse() * w[k])))
            .collect()
    };
    let rest = worlds(None, 0.0);
    let rest_local = locals(&rest);

    // Pesos: los de la piel en los objetos con esqueleto; los demás, enteros
    // a la articulación que los mueve.
    let total: usize = offsets.last().copied().unwrap_or(0)
        + evaluated.last().map_or(0, |e| e.basis().positions.len());
    let mut weights: Vec<Vec<(u16, f32)>> = vec![Vec::new(); total];
    for (k, (&i, e)) in included.iter().zip(evaluated).enumerate() {
        let count = e.basis().positions.len();
        let range = offsets[k]..offsets[k] + count;
        match doc.skeleton_of(i) {
            Some(sk) => {
                let src = e.mesh_source;
                let imported = (sk.weights == modeleasy_core::WeightMode::Imported)
                    .then(|| super::source_weights(doc, src))
                    .flatten();
                let skin = crate::skin::compute_with(e.basis(), sk, imported.as_ref())
                    .map_err(|err| format!("objeto '{}': skeleton: {err}", doc.objects[i].name))?;
                for (v, w) in range.zip(0..count) {
                    weights[v] =
                        skin.influences(w).map(|(b, x)| (bone_joints[i][b] as u16, x)).collect();
                }
            }
            None => {
                let j = anchor[i].unwrap_or(0) as u16;
                for v in range {
                    weights[v] = vec![(j, 1.0)];
                }
            }
        }
    }

    // Animaciones: las que mueven algo de lo importado, muestreadas.
    let names_in: Vec<&str> = included.iter().map(|&i| doc.objects[i].name.as_str()).collect();
    let mut animations = Vec::new();
    for a in &doc.animations {
        let relevant = a.all_tracks().any(|t| {
            names_in.contains(&t.object.as_str())
                && (t.bone.is_some()
                    || (Some(t.object.as_str()) != root.map(|r| doc.objects[r].name.as_str())
                        && (!t.position.is_empty() || !t.rotation.is_empty() || !t.scale.is_empty())))
        });
        if !relevant {
            continue;
        }
        let end = a.duration();
        let mut times: Vec<f64> = a
            .all_tracks()
            .filter(|t| names_in.contains(&t.object.as_str()))
            .flat_map(|t| Channel::ALL.iter().flat_map(move |c| t.keys(*c).iter().map(|k| k.0)))
            .collect();
        let steps = (end * FPS).ceil() as usize;
        times.extend((0..=steps).map(|s| (end * s as f64 / steps.max(1) as f64 * 1e6).round() / 1e6));
        times.sort_by(f64::total_cmp);
        times.dedup_by(|x, y| (*x - *y).abs() < 1e-6);
        let samples: Vec<Vec<Trs>> =
            times.iter().map(|&t| locals(&worlds(Some(a), t))).collect();
        let mut channels = Vec::new();
        for k in 0..joints.len() {
            let values = |f: &dyn Fn(&Trs) -> [f64; 4]| -> Vec<[f64; 4]> {
                samples.iter().map(|s| f(&s[k])).collect()
            };
            let all = [
                (Channel::Position, values(&|x| x.0.extend(0.0).to_array())),
                (Channel::Rotation, values(&|x| x.1.to_array())),
                (Channel::Scale, values(&|x| x.2.extend(0.0).to_array())),
            ];
            let still = |c: Channel, v: &[[f64; 4]]| {
                let r = &rest_local[k];
                let rest: [f64; 4] = match c {
                    Channel::Position => r.0.extend(0.0).to_array(),
                    Channel::Rotation => r.1.to_array(),
                    Channel::Scale => r.2.extend(0.0).to_array(),
                };
                v.iter().all(|x| match c {
                    // q y -q son el mismo giro.
                    Channel::Rotation => DQuat::from_array(*x).dot(DQuat::from_array(rest)).abs() > 1.0 - 1e-10,
                    _ => (0..3).all(|m| (x[m] - rest[m]).abs() < 1e-7),
                })
            };
            for (channel, v) in all {
                if !still(channel, &v) {
                    channels.push(FileChannel { joint: k, channel, step: false, times: times.clone(), values: v });
                }
            }
        }
        if !channels.is_empty() {
            animations.push(FileAnimation { name: a.name.clone(), looping: a.looping, channels });
        }
    }

    let file_joints = joints
        .iter()
        .enumerate()
        .map(|(k, j)| FileJoint {
            name: j.name.clone(),
            parent: j.parent,
            bind: rest[k],
            base: DMat4::IDENTITY,
            local: rest_local[k],
            deform: weights.iter().flatten().any(|&(x, w)| x as usize == k && w > 0.0),
            tail: match j.kind {
                Kind::Bone(i, b) => {
                    let w = evaluated[included.iter().position(|&x| x == i).expect("incluido")].world;
                    let base = root.map_or(DMat4::IDENTITY, |r| doc.world_matrix(r).0.inverse());
                    doc.skeleton_of(i)
                        .map(|sk| (base * w).transform_point3(DVec3::from(sk.rig().bones[b].tail)))
                }
                _ => None,
            },
        })
        .collect();
    Ok(Some(FileRig { joints: file_joints, weights, animations }))
}
