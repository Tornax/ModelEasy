//! Lo que las ops import derivan en la escena, recalculado cada vez que se
//! carga o se edita: el esqueleto del objeto (los huesos del archivo,
//! colocados como la op en ese momento) y las pistas de huesos de cada
//! `clip` (las animaciones del archivo con la misma colocación). Así, cambiar
//! la escala o el giro de la op, o el archivo, mueve también los huesos y sus
//! animaciones.
//!
//! Los huesos derivados se guardan en el `skeleton` del objeto (se ven y se
//! nombran como los demás); los que no vienen del archivo, `weights`,
//! `assign` y las restricciones son del usuario y se conservan, igual que el
//! `roll`, los segmentos de giro y los límites de un hueso del archivo (el
//! `roll` vuelve al del archivo si la op lo recoloca). Las pistas de los clips
//! no se guardan (`Animation::resolved`) y van en los ejes de los huesos del
//! objeto.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use glam::{DMat3, DMat4};
use modeleasy_core::{continuous_euler, euler_quat, Animation, Bone, Document, Op, Skeleton, Track, WeightMode};

use super::{file_stamp, load_shaped, placement, Shape, Stamp};

/// El esqueleto y las animaciones de un archivo con una colocación (las
/// pistas, sin objeto).
pub(crate) struct Built {
    pub skeleton: Skeleton,
    pub animations: Vec<Animation>,
}

type BuildKey = (PathBuf, Option<String>, [u64; 9]);

/// Esqueleto y animaciones de la op import `op`, si su archivo tiene huesos
/// (guardados por versión del archivo y colocación: la interfaz lo pide en
/// cada edición).
pub(crate) fn built(doc: &Document, op: &Op) -> Option<Arc<Built>> {
    let Op::Import { path, object, merge, quads, scale, center, rotation, .. } = op else {
        return None;
    };
    let file = doc.asset_path(path);
    let st: Stamp = file_stamp(&file)?;
    let bits = [
        *merge as u64,
        quads.to_bits(),
        scale.to_bits(),
        center[0].to_bits(),
        center[1].to_bits(),
        center[2].to_bits(),
        rotation[0].to_bits(),
        rotation[1].to_bits(),
        rotation[2].to_bits(),
    ];
    let key: BuildKey = (file.clone(), object.clone(), bits);
    type Cache = Mutex<HashMap<BuildKey, (Stamp, Option<Arc<Built>>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((s, b)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if *s == st {
            return b.clone();
        }
    }
    let shape = Shape { merge: *merge, quads: *quads };
    let data = load_shaped(&file, object.as_deref(), shape).ok()?;
    let out = data.rig.as_ref().filter(|r| r.joints.len() <= modeleasy_core::rig::MAX_BONES).map(|rig| {
        let (skeleton, animations) = rig.build(placement(*scale, *center, *rotation), "");
        Arc::new(Built { skeleton, animations })
    });
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= 64 {
        c.clear();
    }
    c.insert(key, (st, out.clone()));
    out
}

/// Lo que derivan las ops import del objeto `i` (en su orden).
fn builds_of(doc: &Document, i: usize) -> Vec<Arc<Built>> {
    doc.objects[i].ops.iter().filter_map(|op| built(doc, op)).collect()
}

/// Nombres de los huesos que trae `builds` (sin repetir: el primero manda).
fn bone_names(builds: &[Arc<Built>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for b in builds {
        for bone in &b.skeleton.bones {
            if !out.contains(&bone.name) {
                out.push(bone.name.clone());
            }
        }
    }
    out
}

/// Pone al día lo que derivan las ops import: los huesos de cada objeto y las
/// pistas de los clips. Con `before` (la escena antes de editarla) también
/// quita los huesos que traía una versión anterior de la op y ya no.
pub fn refresh(doc: &mut Document, before: Option<&Document>) {
    let mut builds: HashMap<usize, Vec<Arc<Built>>> = HashMap::new();
    for i in 0..doc.objects.len() {
        if doc.objects[i].instance_of.is_some() {
            continue;
        }
        let own = builds_of(doc, i);
        // Huesos que derivaba la op antes del cambio.
        let old: Vec<String> = before
            .and_then(|b| {
                let j = b.object_index(&doc.objects[i].name)?;
                (b.objects[j].ops != doc.objects[i].ops).then(|| bone_names(&builds_of(b, j)))
            })
            .unwrap_or_default();
        if own.is_empty() && old.is_empty() {
            continue;
        }
        sync_skeleton(doc, i, &own, &old);
        builds.insert(i, own);
    }
    resolve_clips(doc, &builds);
}

/// Los huesos del archivo delante; después, los del usuario (los que no
/// vienen del archivo ni venían de la versión anterior de la op).
fn sync_skeleton(doc: &mut Document, i: usize, builds: &[Arc<Built>], old: &[String]) {
    let o = &mut doc.objects[i];
    let mut bones: Vec<modeleasy_core::Bone> = Vec::new();
    for b in builds {
        for bone in &b.skeleton.bones {
            if bones.iter().any(|x| x.name == bone.name) {
                continue;
            }
            let mut bone = bone.clone();
            // Los segmentos de giro, los límites y el roll los pone el usuario
            // (el roll, mientras la op no mueva el hueso).
            if let Some(prev) = o.skeleton.as_ref().and_then(|s| s.bone(&bone.name)) {
                bone.twist_segments = prev.twist_segments;
                bone.limits = prev.limits;
                if old.is_empty() || (prev.head == bone.head && prev.tail == bone.tail) {
                    bone.roll = prev.roll;
                }
            }
            bones.push(bone);
        }
    }
    let derived = bones.len();
    match &mut o.skeleton {
        None if derived == 0 => {}
        None => {
            o.skeleton =
                Some(Skeleton { bones, weights: WeightMode::Imported, assign: Vec::new(), constraints: Vec::new(), paint: None });
        }
        Some(sk) => {
            let names: Vec<String> = bones.iter().map(|b| b.name.clone()).collect();
            let user = sk.bones.iter().filter(|b| !names.contains(&b.name) && !old.contains(&b.name));
            bones.extend(user.cloned());
            if bones.is_empty() && sk.weights == WeightMode::Imported {
                o.skeleton = None;
            } else if sk.bones != bones {
                sk.bones = bones;
            }
        }
    }
}

/// El objeto cuya malla (y ops import) usa `i`: él o su original.
fn source_of(doc: &Document, i: usize) -> usize {
    match &doc.objects[i].instance_of {
        Some(s) => doc.object_index(s).unwrap_or(i),
        None => i,
    }
}

/// Las pistas de huesos de cada clip (las que la animación no anima ya).
fn resolve_clips(doc: &mut Document, builds: &HashMap<usize, Vec<Arc<Built>>>) {
    let mut all: Vec<Vec<modeleasy_core::Track>> = Vec::with_capacity(doc.animations.len());
    for a in &doc.animations {
        let mut out: Vec<modeleasy_core::Track> = Vec::new();
        for t in a.tracks.iter().filter(|t| t.bone.is_none()) {
            let (Some(clip), Some(i)) = (&t.clip, doc.object_index(&t.object)) else {
                continue;
            };
            let Some(list) = builds.get(&source_of(doc, i)) else { continue };
            let sk = doc.skeleton_of(i);
            for b in list {
                let Some(fa) = b.animations.iter().find(|x| &x.name == clip) else { continue };
                for tr in &fa.tracks {
                    let bone = tr.bone.as_deref();
                    let taken = |u: &modeleasy_core::Track| u.object == t.object && u.bone.as_deref() == bone;
                    if a.tracks.iter().any(taken)
                        || out.iter().any(taken)
                        || bone.is_none_or(|n| sk.is_none_or(|s| s.bone(n).is_none()))
                    {
                        continue;
                    }
                    let mut tr = tr.clone();
                    tr.object = t.object.clone();
                    if let (Some(n), Some(sk)) = (bone, sk) {
                        if let (Some(from), Some(to)) = (b.skeleton.bone(n), sk.bone(n)) {
                            reframe(&mut tr, from, to);
                        }
                    }
                    out.push(tr);
                }
            }
        }
        all.push(out);
    }
    for (a, out) in doc.animations.iter_mut().zip(all) {
        a.resolved = out;
    }
}

/// Pasa las claves de giro y escala de una pista de los ejes del hueso del
/// archivo (`from`) a los del hueso del objeto (`to`, otro `roll`). El giro es
/// exacto; una escala distinta en cada eje, aproximada (la de cada eje nuevo).
fn reframe(track: &mut Track, from: &Bone, to: &Bone) {
    let (a, b) = (from.key_frame(), to.key_frame());
    if a.angle_between(b) < 1e-9 {
        return;
    }
    // Lleva los ejes del archivo a los nuevos.
    let r = b.inverse() * a;
    let mut prev = [0.0; 3];
    for key in &mut track.rotation {
        key.1 = continuous_euler(prev, r * euler_quat(key.1) * r.inverse());
        prev = key.1;
    }
    let m = DMat3::from_quat(r);
    for key in &mut track.scale {
        let s = m * DMat3::from_diagonal(key.1.into()) * m.transpose();
        key.1 = DMat4::from_mat3(s).to_scale_rotation_translation().0.into();
    }
}

/// Huesos que traen las ops import del objeto `i` (o de su original).
pub fn imported_bones(doc: &Document, i: usize) -> Vec<String> {
    bone_names(&builds_of(doc, source_of(doc, i)))
}

/// Animaciones que ofrecen las ops import del objeto `i` (o de su original).
pub fn clips_of(doc: &Document, i: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for b in builds_of(doc, source_of(doc, i)) {
        for a in &b.animations {
            if !out.contains(&a.name) {
                out.push(a.name.clone());
            }
        }
    }
    out
}

/// Los clips que no existen en los archivos de sus objetos. Un archivo que
/// no se puede leer no se cuenta aquí (lo dice la evaluación de su malla).
pub fn clip_problems(doc: &Document) -> Vec<String> {
    let mut out = Vec::new();
    for a in &doc.animations {
        for t in &a.tracks {
            let (Some(clip), Some(i)) = (&t.clip, doc.object_index(&t.object)) else {
                continue;
            };
            let src = source_of(doc, i);
            let imports: Vec<&Op> =
                doc.objects[src].ops.iter().filter(|op| matches!(op, Op::Import { .. })).collect();
            let readable = imports.iter().any(|op| match op {
                Op::Import { path, .. } => file_stamp(&doc.asset_path(path)).is_some(),
                _ => false,
            });
            let who = format!("animación '{}': pista de '{}'", a.name, t.object);
            if imports.is_empty() {
                out.push(format!("{who}: clip necesita una op import en el objeto"));
            } else if readable {
                let names = clips_of(doc, i);
                if !names.contains(clip) {
                    out.push(if names.is_empty() {
                        format!("{who}: el archivo no tiene animaciones de huesos ni piezas ('{clip}')")
                    } else {
                        format!("{who}: no existe el clip '{clip}'; clips: {}", names.join(", "))
                    });
                }
            }
        }
    }
    out
}
