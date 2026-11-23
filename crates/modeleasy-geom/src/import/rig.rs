//! Esqueletos, pesos, animaciones y cámaras de un modelo importado (glTF).
//!
//! El archivo se lee tal cual (`FileRig`, `FileCamera`, en el espacio del
//! archivo) y `FileRig::build` lo convierte al modelo de ModelEasy con la
//! colocación de la op import: cada articulación pasa a ser un `Bone` con
//! `roll` (sus ejes, los de su pose de enlace) y cada canal de la animación,
//! claves del hueso. La malla llega sin deformar, en la pose de enlace (la de
//! las matrices inversas del skin), que es el reposo de los huesos; si el
//! reposo de un nodo es otro, cada animación lo lleva en claves constantes.
//!
//! Para un hueso, la matriz que lleva su espacio (cabeza en el origen, ejes
//! del objeto) a la malla es G(t) = J(t)·C, con J la del nodo y
//! C = B⁻¹·T(cabeza), B la de enlace; la local respecto al padre,
//! G_p⁻¹·G = (C_p⁻¹·K)·L(t)·C con L la TRS local del nodo y K los nodos que
//! no son huesos entre los dos. Cada canal de glTF (traslación, rotación,
//! escala) da el mismo canal de ModelEasy sin mezclarse con los otros.

use glam::{DMat3, DMat4, DQuat, DVec3};
use modeleasy_core::{
    continuous_euler, Animation, Bone, Channel, Interp, Key, RotationMode, Skeleton, Track, WeightMode,
};

/// Una articulación del archivo.
#[derive(Clone, Debug)]
pub struct FileJoint {
    pub name: String,
    pub parent: Option<usize>,
    /// Pose de enlace en el mundo del archivo (el reposo de los huesos).
    pub bind: DMat4,
    /// Nodos que no son articulaciones entre el padre (o la escena) y este.
    pub base: DMat4,
    /// Traslación, rotación y escala locales en reposo.
    pub local: (DVec3, DQuat, DVec3),
    /// Algún vértice lleva peso de ella.
    pub deform: bool,
    /// Punta del hueso en el mundo del archivo, si la sabe (las escenas .json);
    /// si no, se busca hacia el hijo que sigue su eje Y.
    pub tail: Option<DVec3>,
}

/// Claves de un canal de una articulación (las cúbicas ya muestreadas).
#[derive(Clone, Debug)]
pub struct FileChannel {
    pub joint: usize,
    pub channel: Channel,
    pub step: bool,
    pub times: Vec<f64>,
    /// x, y, z (y w en las rotaciones).
    pub values: Vec<[f64; 4]>,
}

#[derive(Clone, Debug)]
pub struct FileAnimation {
    pub name: String,
    pub looping: bool,
    pub channels: Vec<FileChannel>,
}

/// Esqueleto, pesos y animaciones de un archivo.
#[derive(Clone, Debug, Default)]
pub struct FileRig {
    pub joints: Vec<FileJoint>,
    /// Huesos y pesos de cada vértice de `Imported::mesh` (vacío: ninguno).
    pub weights: Vec<Vec<(u16, f32)>>,
    pub animations: Vec<FileAnimation>,
}

/// Una cámara del archivo: mira por su -Z con +Y arriba.
#[derive(Clone, Debug)]
pub struct FileCamera {
    pub name: String,
    pub world: DMat4,
    /// Campo de visión vertical en grados.
    pub fov: f64,
    pub aspect: Option<f64>,
}

/// Redondeo para que la escena no se llene de decimales sin sentido.
fn round(x: f64, step: f64) -> f64 {
    let r = (x / step).round() * step;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn round3(v: DVec3, step: f64) -> [f64; 3] {
    v.to_array().map(|x| round(x, step))
}

/// Rotación de una matriz sin su escala.
fn rotation_of(m: DMat3) -> DQuat {
    DMat4::from_mat3(m).to_scale_rotation_translation().1.normalize()
}

impl FileRig {
    /// El esqueleto y las animaciones del objeto `object`; `place` lleva el
    /// archivo al espacio de la malla (la escala, el centro y el giro de la op).
    pub fn build(&self, place: DMat4, object: &str) -> (Skeleton, Vec<Animation>) {
        let n = self.joints.len();
        let rest: Vec<DMat4> = self.joints.iter().map(|j| place * j.bind).collect();
        let heads: Vec<DVec3> = rest.iter().map(|m| m.w_axis.truncate()).collect();
        let size = {
            let lo = heads.iter().copied().fold(DVec3::splat(f64::INFINITY), DVec3::min);
            let hi = heads.iter().copied().fold(DVec3::splat(f64::NEG_INFINITY), DVec3::max);
            (hi - lo).length().max(1e-3)
        };
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, j) in self.joints.iter().enumerate() {
            if let Some(p) = j.parent {
                children[p].push(i);
            }
        }
        // Cabeza y punta: hacia el hijo que sigue su eje Y (el de los
        // exportadores de Blender), o el único que tenga; si no, a lo largo de Y.
        let mut lengths = vec![0.0; n];
        let mut bones: Vec<Bone> = Vec::with_capacity(n);
        let order = {
            let mut done = vec![false; n];
            let mut out = Vec::new();
            while out.len() < n {
                let before = out.len();
                for i in 0..n {
                    if !done[i] && self.joints[i].parent.is_none_or(|p| done[p]) {
                        done[i] = true;
                        out.push(i);
                    }
                }
                if out.len() == before {
                    out.extend((0..n).filter(|&i| !done[i]));
                    break;
                }
            }
            out
        };
        let mut tails = vec![DVec3::ZERO; n];
        let mut frames = vec![DQuat::IDENTITY; n];
        for &i in &order {
            let h = heads[i];
            let q = rotation_of(DMat3::from_mat4(rest[i]));
            let axis = (q * DVec3::Y).normalize_or_zero();
            let near: Vec<(f64, DVec3)> = children[i]
                .iter()
                .map(|&c| heads[c] - h)
                .filter(|d| d.length() > size * 1e-4)
                .map(|d| (d.normalize().dot(axis), d))
                .collect();
            let best = near.iter().copied().max_by(|a, b| a.0.total_cmp(&b.0));
            let tail = match (self.joints[i].tail, best) {
                (Some(t), _) if (place.transform_point3(t) - h).length() > size * 1e-4 => {
                    place.transform_point3(t)
                }
                (_, Some((dot, d))) if dot > 0.7 || near.len() == 1 => h + d,
                _ => {
                    let len = match (near.is_empty(), self.joints[i].parent) {
                        (false, _) => near.iter().map(|e| e.1.length()).sum::<f64>() / near.len() as f64,
                        (true, Some(p)) => lengths[p] * 0.5,
                        (true, None) => size * 0.1,
                    };
                    h + axis * len.max(size * 1e-3)
                }
            };
            lengths[i] = (tail - h).length();
            tails[i] = tail;
            let mut bone = Bone::new(self.joints[i].name.clone(), round3(h, 1e-6), round3(tail, 1e-6));
            // El giro sobre su eje que deja los ejes del hueso en los del nodo.
            let twist = bone.frame().inverse() * q;
            let roll = round((2.0 * twist.y.atan2(twist.w)).to_degrees(), 1e-3);
            let roll = if roll <= -180.0 { roll + 360.0 } else { roll };
            bone.roll = Some(if roll > 180.0 { roll - 360.0 } else { roll });
            bone.parent = self.joints[i].parent.map(|p| self.joints[p].name.clone());
            bone.deform = self.joints[i].deform;
            frames[i] = bone.key_frame();
            bones.push(bone);
        }
        // `bones` va en el orden de `order`; vuelve al de las articulaciones.
        let mut sorted: Vec<Option<Bone>> = vec![None; n];
        for (k, &i) in order.iter().enumerate() {
            sorted[i] = Some(bones[k].clone());
        }
        let mut bones: Vec<Bone> = sorted.into_iter().map(|b| b.expect("todos")).collect();
        if !bones.iter().any(|b| b.deform) {
            for b in &mut bones {
                b.deform = true;
            }
        }
        let skeleton = Skeleton { bones, weights: WeightMode::Imported, assign: Vec::new(), constraints: Vec::new(), paint: None };

        // Matrices de cada hueso: G = J·post y la local, pre·L·post.
        let post: Vec<DMat4> =
            (0..n).map(|i| rest[i].inverse() * DMat4::from_translation(heads[i])).collect();
        let pre: Vec<DMat4> = (0..n)
            .map(|i| match self.joints[i].parent {
                Some(p) => post[p].inverse() * self.joints[i].base,
                None => place * self.joints[i].base,
            })
            .collect();
        let offset: Vec<DVec3> = (0..n)
            .map(|i| match self.joints[i].parent {
                Some(p) => heads[i] - heads[p],
                None => heads[i],
            })
            .collect();

        // Valor de cada canal del hueso para una TRS local del nodo, y el
        // de su reposo (distinto de 0 si el reposo del nodo no es el de enlace).
        let value = |i: usize, c: Channel, v: Option<[f64; 4]>, prev: [f64; 3]| -> [f64; 3] {
            let (mut t, mut r, mut s) = self.joints[i].local;
            match (c, v) {
                (Channel::Position, Some(v)) => t = DVec3::new(v[0], v[1], v[2]),
                (Channel::Rotation, Some(v)) => r = DQuat::from_xyzw(v[0], v[1], v[2], v[3]).normalize(),
                (Channel::Scale, Some(v)) => s = DVec3::new(v[0], v[1], v[2]),
                _ => {}
            }
            let m = pre[i] * DMat4::from_scale_rotation_translation(s, r, t) * post[i];
            let frame = DMat3::from_quat(frames[i]);
            let x = frame.transpose() * DMat3::from_mat4(m) * frame;
            match c {
                Channel::Position => round3(m.w_axis.truncate() - offset[i], 1e-6),
                Channel::Rotation => continuous_euler(prev, rotation_of(x)).map(|a| round(a, 1e-4)),
                Channel::Scale => round3(DMat4::from_mat3(x).to_scale_rotation_translation().0, 1e-6),
            }
        };
        let moved = |c: Channel, v: [f64; 3]| (0..3).any(|j| (v[j] - c.rest()[j]).abs() > 1e-5);
        let rest_keys: Vec<Vec<(Channel, [f64; 3])>> = (0..n)
            .map(|i| {
                Channel::ALL
                    .iter()
                    .map(|&c| (c, value(i, c, None, [0.0; 3])))
                    .filter(|&(c, v)| moved(c, v))
                    .collect()
            })
            .collect();

        let mut animations = Vec::new();
        for fa in &self.animations {
            let mut anim = Animation::new(fa.name.clone());
            anim.looping = fa.looping;
            for i in 0..n {
                let chans: Vec<&FileChannel> = fa.channels.iter().filter(|c| c.joint == i).collect();
                if chans.is_empty() && rest_keys[i].is_empty() {
                    continue;
                }
                let all_step = !chans.is_empty() && chans.iter().all(|c| c.step);
                let mut track = Track::new(object, Some(skeleton.bones[i].name.clone()));
                track.rotation_mode = RotationMode::Quat;
                track.interpolation = if all_step { Interp::Step } else { Interp::Linear };
                for c in &chans {
                    let mut keys: Vec<Key> = Vec::with_capacity(c.times.len());
                    let mut prev = [0.0; 3];
                    for (&t, &v) in c.times.iter().zip(&c.values) {
                        let value = value(i, c.channel, Some(v), prev);
                        prev = value;
                        let t = round(t, 1e-6);
                        if keys.last().is_some_and(|k| k.0 >= t) {
                            continue;
                        }
                        // Un canal a saltos dentro de una pista lineal: mantiene
                        // el valor hasta justo antes de la clave siguiente.
                        if c.step && !all_step {
                            if let Some(&(lt, lv)) = keys.last() {
                                if t - lt > 2e-4 {
                                    keys.push((round(t - 1e-4, 1e-6), lv));
                                }
                            }
                        }
                        keys.push((t, value));
                    }
                    // Un canal que no se mueve del reposo no hace falta.
                    if keys.iter().all(|k| !moved(c.channel, k.1)) {
                        continue;
                    }
                    *track.keys_mut(c.channel) = keys;
                }
                // Lo que no anima se queda en el reposo del nodo.
                for &(c, v) in &rest_keys[i] {
                    if !chans.iter().any(|x| x.channel == c) {
                        *track.keys_mut(c) = vec![(0.0, v)];
                    }
                }
                if !track.is_empty() {
                    anim.tracks.push(track);
                }
            }
            if !anim.tracks.is_empty() {
                animations.push(anim);
            }
        }
        (skeleton, animations)
    }
}

/// Muestras lineales de un canal cúbico de glTF (tangente de entrada,
/// valor, tangente de salida por clave) a `fps` y en cada clave.
pub fn sample_cubic(times: &[f64], data: &[[f64; 4]], rotation: bool, fps: f64) -> (Vec<f64>, Vec<[f64; 4]>) {
    let n = times.len().min(data.len() / 3);
    if n == 0 {
        return (Vec::new(), Vec::new());
    }
    let value = |k: usize| data[3 * k + 1];
    let at = |t: f64| -> [f64; 4] {
        let k = times[..n].partition_point(|x| *x <= t).saturating_sub(1).min(n - 1);
        if k + 1 >= n || t <= times[k] {
            return value(k);
        }
        let td = times[k + 1] - times[k];
        let s = (t - times[k]) / td;
        let (s2, s3) = (s * s, s * s * s);
        let (b, a) = (data[3 * k + 2], data[3 * (k + 1)]);
        let (v0, v1) = (value(k), value(k + 1));
        let mut out = [0.0; 4];
        for j in 0..4 {
            out[j] = (2.0 * s3 - 3.0 * s2 + 1.0) * v0[j]
                + (s3 - 2.0 * s2 + s) * td * b[j]
                + (-2.0 * s3 + 3.0 * s2) * v1[j]
                + (s3 - s2) * td * a[j];
        }
        if rotation {
            let l = out.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
            out = out.map(|x| x / l);
        }
        out
    };
    let mut ts: Vec<f64> = times[..n].to_vec();
    let (t0, t1) = (times[0], times[n - 1]);
    let steps = ((t1 - t0) * fps).ceil() as usize;
    ts.extend((1..steps).map(|k| t0 + k as f64 / fps));
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let values = ts.iter().map(|&t| at(t)).collect();
    (ts, values)
}
