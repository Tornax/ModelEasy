//! Esqueletos y animaciones.
//!
//! Un esqueleto pertenece a un objeto y deforma su malla. Los huesos se
//! definen en el espacio de la malla por su cabeza (`head`, el punto sobre el
//! que giran) y su cola (`tail`); en reposo no están girados: sus ejes son los
//! del objeto, así que una rotación [x, y, z] de una pose gira el hueso
//! alrededor de su cabeza en los ejes del objeto (ya girados por los huesos
//! padre), igual que la rotación de un objeto. Un hueso con `roll` tiene sus
//! propios ejes (`Bone::frame`, como en Blender: +Y hacia la punta): su
//! rotación y su escala van en ellos.
//!
//! Una animación guarda claves (tiempo en segundos y valor) de la posición,
//! rotación y escala de objetos y huesos. En un objeto, los valores sustituyen
//! a su `position`, `rotation` y `scale`; en un hueso, se suman a su reposo
//! (desplazamiento en los ejes del padre, giro y escala desde la cabeza).

use std::collections::{BTreeMap, HashSet};

use glam::{DQuat, DVec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{is_false, is_true, yes, Selection};

/// Huesos como mucho en un esqueleto.
pub const MAX_BONES: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bone {
    pub name: String,
    /// Hueso padre: al girar, lo arrastra.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Articulación (el punto sobre el que gira), en metros en el espacio de la malla.
    pub head: [f64; 3],
    /// Punta del hueso.
    pub tail: [f64; 3],
    /// Deforma la malla; false para huesos de control (raíz, objetivos) que
    /// solo mueven a sus hijos.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub deform: bool,
    /// Giro en grados sobre su eje (cabeza → punta). Con él, el hueso tiene
    /// ejes propios (`frame`) y su rotación y escala de las animaciones van en
    /// ellos; sin él, en los del objeto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roll: Option<f64>,
    /// Huesos intermedios (2 a 8) que reparten el giro sobre su eje, contra el
    /// efecto «caramelo» al retorcer antebrazo o muñeca: van de no girar
    /// nada respecto al padre en la cabeza a girar como el hijo que empieza
    /// en su punta (la mano) en ella. Se llaman `<hueso>.twist1…N`, deforman
    /// en su lugar y van en el `.glb` como huesos normales.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub twist_segments: usize,
    /// Cuánto puede girar desde el reposo: el giro final (claves, IK y
    /// restricciones) no sale de ellos y la IK los tiene en cuenta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<RotationLimits>,
}

/// Límites del giro de un hueso respecto a su padre, en grados X→Y→Z en los
/// ejes de sus claves (los suyos si tiene `roll`; si no, los del objeto).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RotationLimits {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl RotationLimits {
    /// Los ángulos dentro de los límites.
    pub fn clamp(&self, e: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|k| e[k].clamp(self.min[k], self.max[k]))
    }

    pub fn validate(&self) -> Result<(), String> {
        for k in 0..3 {
            let (lo, hi) = (self.min[k], self.max[k]);
            if !(lo.is_finite() && hi.is_finite() && (-180.0..=180.0).contains(&lo) && (-180.0..=180.0).contains(&hi)) {
                return Err("limits: min y max van de -180 a 180 grados".into());
            }
            if lo > hi {
                return Err(format!("limits: min mayor que max en {}", ["x", "y", "z"][k]));
            }
        }
        Ok(())
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Segmentos de giro como mucho en un hueso.
pub const MAX_TWIST_SEGMENTS: usize = 8;

/// Hueso intermedio de `twist_segments` (en `Skeleton::rig`, después de los
/// del esqueleto, en el orden de sus huesos).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwistSegment {
    /// Hueso que se divide.
    pub bone: usize,
    /// Segmento desde la cabeza (0) y cuántos hay.
    pub index: usize,
    pub count: usize,
    /// Hijo que empieza en la punta (deforma y no se divide): su giro sobre
    /// el eje del hueso llega a la punta.
    pub child: Option<usize>,
}

impl TwistSegment {
    /// Parte del giro que lleva: 0 en el primero (la cabeza) y 1 en el último.
    pub fn fraction(&self) -> f64 {
        self.index as f64 / (self.count - 1) as f64
    }
}

/// Nombre del segmento `index` (desde 0) de un hueso.
pub fn twist_name(bone: &str, index: usize) -> String {
    format!("{bone}.twist{}", index + 1)
}

impl Bone {
    pub fn new(name: impl Into<String>, head: [f64; 3], tail: [f64; 3]) -> Bone {
        Bone { name: name.into(), parent: None, head, tail, deform: true, roll: None, twist_segments: 0, limits: None }
    }

    /// Ejes del hueso en la malla, como los construye Blender: +Y de la
    /// cabeza a la punta por el giro más corto desde +Y (media vuelta sobre Z
    /// si apunta hacia -Y) y después `roll` grados sobre ese eje.
    pub fn frame(&self) -> DQuat {
        let dir = (DVec3::from(self.tail) - DVec3::from(self.head)).normalize_or_zero();
        let arc = if dir == DVec3::ZERO {
            DQuat::IDENTITY
        } else if dir.y < -1.0 + 1e-12 {
            DQuat::from_rotation_z(std::f64::consts::PI)
        } else {
            DQuat::from_rotation_arc(DVec3::Y, dir)
        };
        arc * DQuat::from_rotation_y(self.roll.unwrap_or(0.0).to_radians())
    }

    /// Giro que lleva los ejes del objeto a los del hueso para sus claves: el
    /// de `frame` con `roll`; sin él, ninguno.
    pub fn key_frame(&self) -> DQuat {
        match self.roll {
            Some(_) => self.frame(),
            None => DQuat::IDENTITY,
        }
    }
}

/// Cómo se reparten los vértices entre los huesos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WeightMode {
    /// Difusión de calor desde los huesos que ve cada vértice (la de
    /// Blender): transiciones suaves en las articulaciones. Para personajes.
    #[default]
    Heat,
    /// Cada pieza suelta de la malla va entera con un hueso (el que más
    /// cerca tiene la mayoría de sus vértices). Para máquinas y robots.
    Rigid,
    /// Calor difundido por el volumen de la malla (vóxeles) desde el hueso
    /// más cercano por dentro: para piezas que se atraviesan (ropa sobre el
    /// cuerpo) o vértices tapados; los pesos dependen solo de la posición.
    Voxel,
    /// Los del archivo de las ops import (glTF con piel), por nombre de
    /// hueso; los vértices que ya no están sobre la superficie importada (o
    /// sin pesos de huesos que existan) se reparten por calor desde los demás.
    Imported,
}

impl WeightMode {
    pub fn name(self) -> &'static str {
        match self {
            WeightMode::Heat => "heat",
            WeightMode::Rigid => "rigid",
            WeightMode::Voxel => "voxel",
            WeightMode::Imported => "imported",
        }
    }
}

fn is_heat(m: &WeightMode) -> bool {
    *m == WeightMode::Heat
}

/// Caras que van enteras con un hueso (fijan sus vértices antes de repartir
/// el resto). Con `mask`, cada vértice va con el hueso en la medida de la
/// máscara (1 = entero; en medio, mezclado con los pesos calculados).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoneAssign {
    pub bone: String,
    #[serde(default, skip_serializing_if = "Selection::is_all")]
    pub select: Selection,
    /// Máscara de la malla (op mask) que da cuánto va cada vértice con el hueso.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
}

/// Esqueleto de un objeto: huesos y cómo se calculan los pesos de los vértices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "SkeletonFile")]
pub struct Skeleton {
    pub bones: Vec<Bone>,
    #[serde(default, skip_serializing_if = "is_heat")]
    pub weights: WeightMode,
    /// Asignaciones a mano, en orden (la última manda).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assign: Vec<BoneAssign>,
    /// Pila de restricciones: se resuelven en orden en cada pose, después de
    /// las claves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<Constraint>,
    /// Pesos pintados a mano (pincel de la interfaz), sobre los calculados.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<crate::WeightPaint>,
}

/// El esqueleto como se lee: las escenas de antes guardaban las cadenas IK
/// en `ik` (van delante de la pila, que entonces no existía).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SkeletonFile {
    bones: Vec<Bone>,
    #[serde(default)]
    weights: WeightMode,
    #[serde(default)]
    assign: Vec<BoneAssign>,
    #[serde(default)]
    #[schemars(skip)]
    ik: Vec<IkChain>,
    #[serde(default)]
    constraints: Vec<Constraint>,
    #[serde(default)]
    paint: Option<crate::WeightPaint>,
}

impl From<SkeletonFile> for Skeleton {
    fn from(f: SkeletonFile) -> Skeleton {
        let mut constraints: Vec<Constraint> = f.ik.into_iter().map(Constraint::Ik).collect();
        constraints.extend(f.constraints);
        Skeleton { bones: f.bones, weights: f.weights, assign: f.assign, constraints, paint: f.paint }
    }
}

fn two() -> usize {
    2
}

fn is_two(n: &usize) -> bool {
    *n == 2
}

fn one() -> f64 {
    1.0
}

fn is_one(x: &f64) -> bool {
    *x == 1.0
}

/// Cinemática inversa: los `chain` huesos que acaban en `bone` (él y sus
/// padres) giran para que la punta de `bone` llegue a la cabeza de `target`.
/// Con dos huesos (pierna, brazo) la solución es exacta; con más, FABRIK; si
/// algún hueso de la cadena tiene `limits`, se ajusta girándolos de uno en
/// uno dentro de ellos (llega tan cerca como le dejan).
/// Las claves de giro de la cadena solo cuentan para el plano en que se
/// dobla (con `weight` 1); en el `.glb` va horneada en claves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IkChain {
    /// Nombre con el que se anima su peso (sin él, el de `bone`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Cuánto manda sobre las claves (0 a 1); se anima con `constraints` en
    /// la pista del objeto.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub weight: f64,
    /// Último hueso de la cadena (espinilla, antebrazo).
    pub bone: String,
    /// Hueso de control (normalmente `deform: false`, fuera de la cadena) a
    /// cuya cabeza llega la punta de `bone`; se anima con claves. Puede colgar
    /// de cualquier hueso de fuera de la cadena (del pecho, para que las manos
    /// vayan con el torso): cuenta su posición con la de sus padres.
    pub target: String,
    /// Hueso hacia cuya cabeza se dobla la cadena (rodilla, codo). Sin él, se
    /// dobla hacia donde ya lo está.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pole: Option<String>,
    /// Hacia dónde va la articulación (en la malla, en reposo) cuando la
    /// cadena está recta: [0, 0, -1] para un codo. Sin él, hacia el `pole` en
    /// reposo y, sin `pole`, hacia delante (+Z). Gira con la raíz de la cadena.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bend: Option<[f64; 3]>,
    /// Huesos de la cadena contando `bone`.
    #[serde(default = "two", skip_serializing_if = "is_two")]
    pub chain: usize,
}

impl IkChain {
    pub fn new(bone: impl Into<String>, target: impl Into<String>) -> IkChain {
        IkChain { name: None, weight: 1.0, bone: bone.into(), target: target.into(), pole: None, bend: None, chain: 2 }
    }
}

/// En qué espacio copia el giro `copy_rotation`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    /// Lo que gira `from` desde su reposo respecto a su padre (sus claves).
    #[default]
    Local,
    /// Lo que gira `from` desde su reposo con lo que giran sus padres (en la
    /// malla): `bone` acaba girado eso mismo desde su reposo, gire lo que
    /// gire su padre. Si los dos huesos estaban orientados igual en reposo,
    /// quedan orientados igual.
    World,
}

fn is_local(s: &Space) -> bool {
    *s == Space::Local
}

fn xyz() -> String {
    "xyz".into()
}

fn is_xyz(s: &String) -> bool {
    s == "xyz"
}

/// Copia el giro de otro hueso (ojos que miran juntos, dedos que siguen a
/// un control).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyRotation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub weight: f64,
    /// Hueso que gira.
    pub bone: String,
    /// Hueso cuyo giro copia (no puede colgar de `bone`).
    pub from: String,
    /// Ejes que copia (de los ángulos X→Y→Z en los ejes de las claves de `bone`).
    #[serde(default = "xyz", skip_serializing_if = "is_xyz")]
    pub axes: String,
    #[serde(default, skip_serializing_if = "is_local")]
    pub space: Space,
    /// Suma el giro copiado al suyo en vez de sustituirlo.
    #[serde(default, skip_serializing_if = "is_false")]
    pub add: bool,
}

/// Gira un hueso (por el camino más corto) para que su punta (o `axis`)
/// apunte a la cabeza de otro hueso o al origen de un objeto.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub weight: f64,
    pub bone: String,
    /// Hueso del mismo esqueleto al que mira (no puede colgar de `bone`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Otro objeto de la escena al que mira (no el propio ni uno que cuelgue de él).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// Dirección del hueso en reposo, en la malla, que apunta al objetivo
    /// (la cara de una cabeza que va hacia arriba: [0, 0, 1]); sin ella, de
    /// la cabeza a la punta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<[f64; 3]>,
}

impl LookAt {
    /// La dirección que apunta, en la malla en reposo (unitaria).
    pub fn rest_axis(&self, bone: &Bone) -> DVec3 {
        self.axis.map_or(DVec3::from(bone.tail) - DVec3::from(bone.head), DVec3::from).normalize_or_zero()
    }
}

/// Una restricción de la pila del esqueleto.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Constraint {
    Ik(IkChain),
    CopyRotation(CopyRotation),
    LookAt(LookAt),
}

impl Constraint {
    pub fn kind(&self) -> &'static str {
        match self {
            Constraint::Ik(_) => "ik",
            Constraint::CopyRotation(_) => "copy_rotation",
            Constraint::LookAt(_) => "look_at",
        }
    }

    /// Hueso que gira (el último de la cadena en la IK).
    pub fn bone(&self) -> &str {
        match self {
            Constraint::Ik(c) => &c.bone,
            Constraint::CopyRotation(c) => &c.bone,
            Constraint::LookAt(c) => &c.bone,
        }
    }

    fn name_field(&self) -> &Option<String> {
        match self {
            Constraint::Ik(c) => &c.name,
            Constraint::CopyRotation(c) => &c.name,
            Constraint::LookAt(c) => &c.name,
        }
    }

    /// Nombre con que se anima su peso: `name` o, sin él, el de su hueso.
    pub fn id(&self) -> &str {
        self.name_field().as_deref().unwrap_or(self.bone())
    }

    /// ¿Se llama como su hueso (sin `name`)? Renombrar el hueso la renombra.
    pub fn named_by_bone(&self) -> bool {
        self.name_field().is_none()
    }

    pub fn weight(&self) -> f64 {
        match self {
            Constraint::Ik(c) => c.weight,
            Constraint::CopyRotation(c) => c.weight,
            Constraint::LookAt(c) => c.weight,
        }
    }

    pub fn weight_mut(&mut self) -> &mut f64 {
        match self {
            Constraint::Ik(c) => &mut c.weight,
            Constraint::CopyRotation(c) => &mut c.weight,
            Constraint::LookAt(c) => &mut c.weight,
        }
    }

    pub fn name_mut(&mut self) -> &mut Option<String> {
        match self {
            Constraint::Ik(c) => &mut c.name,
            Constraint::CopyRotation(c) => &mut c.name,
            Constraint::LookAt(c) => &mut c.name,
        }
    }

    pub fn as_ik(&self) -> Option<&IkChain> {
        match self {
            Constraint::Ik(c) => Some(c),
            _ => None,
        }
    }

    /// Los huesos que nombra (para renombrar y borrar).
    pub fn bone_refs_mut(&mut self) -> Vec<&mut String> {
        match self {
            Constraint::Ik(c) => [&mut c.bone, &mut c.target].into_iter().chain(c.pole.as_mut()).collect(),
            Constraint::CopyRotation(c) => vec![&mut c.bone, &mut c.from],
            Constraint::LookAt(c) => std::iter::once(&mut c.bone).chain(c.target.as_mut()).collect(),
        }
    }

    pub fn bone_refs(&self) -> Vec<&str> {
        match self {
            Constraint::Ik(c) => [c.bone.as_str(), &c.target].into_iter().chain(c.pole.as_deref()).collect(),
            Constraint::CopyRotation(c) => vec![&c.bone, &c.from],
            Constraint::LookAt(c) => std::iter::once(c.bone.as_str()).chain(c.target.as_deref()).collect(),
        }
    }

    /// Objeto de la escena que usa (el de `look_at`).
    pub fn object_ref(&self) -> Option<&str> {
        match self {
            Constraint::LookAt(c) => c.object.as_deref(),
            _ => None,
        }
    }

    pub fn object_ref_mut(&mut self) -> Option<&mut String> {
        match self {
            Constraint::LookAt(c) => c.object.as_mut(),
            _ => None,
        }
    }
}

impl Skeleton {
    pub fn bone(&self, name: &str) -> Option<&Bone> {
        self.bones.iter().find(|b| b.name == name)
    }

    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    /// Índice del padre de cada hueso.
    pub fn parents(&self) -> Vec<Option<usize>> {
        self.bones.iter().map(|b| b.parent.as_deref().and_then(|p| self.bone_index(p))).collect()
    }

    /// Huesos en un orden en que cada padre va antes que sus hijos (validado).
    pub fn order(&self) -> Vec<usize> {
        let parents = self.parents();
        let mut done = vec![false; self.bones.len()];
        let mut out = Vec::with_capacity(self.bones.len());
        while out.len() < self.bones.len() {
            let before = out.len();
            for i in 0..self.bones.len() {
                if !done[i] && parents[i].is_none_or(|p| done[p]) {
                    done[i] = true;
                    out.push(i);
                }
            }
            if out.len() == before {
                // Un ciclo (validate lo rechaza): los que quedan, en su orden.
                out.extend((0..self.bones.len()).filter(|&i| !done[i]));
                break;
            }
        }
        out
    }

    /// Las cadenas IK de la pila, en orden.
    pub fn ik_chains(&self) -> impl Iterator<Item = &IkChain> {
        self.constraints.iter().filter_map(Constraint::as_ik)
    }

    /// La restricción que se anima con este nombre.
    pub fn constraint(&self, id: &str) -> Option<&Constraint> {
        self.constraints.iter().find(|c| c.id() == id)
    }

    /// Nombres de las restricciones para los mensajes de error.
    pub fn constraint_names(&self) -> String {
        let names: Vec<&str> = self.constraints.iter().map(Constraint::id).collect();
        if names.is_empty() {
            "ninguna".into()
        } else {
            names.join(", ")
        }
    }

    /// Huesos que gira una restricción (sus claves de giro no son lo que se ve).
    pub fn constrained_bones(&self) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for c in &self.constraints {
            match c {
                Constraint::Ik(ik) => out.extend(self.ik_chain(ik)),
                _ => out.extend(self.bone_index(c.bone())),
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Las restricciones que giran el hueso `bone`.
    pub fn constraints_on(&self, bone: usize) -> impl Iterator<Item = &Constraint> {
        self.constraints.iter().filter(move |c| match c {
            Constraint::Ik(ik) => self.ik_chain(ik).contains(&bone),
            _ => self.bone_index(c.bone()) == Some(bone),
        })
    }

    /// Huesos de una cadena IK, de la raíz a `bone` (más corta si no hay
    /// padres suficientes; validate lo rechaza).
    pub fn ik_chain(&self, ik: &IkChain) -> Vec<usize> {
        let parents = self.parents();
        let mut out = Vec::new();
        let mut cur = self.bone_index(&ik.bone);
        while let Some(i) = cur {
            if out.len() == ik.chain || out.contains(&i) {
                break;
            }
            out.push(i);
            cur = parents[i];
        }
        out.reverse();
        out
    }

    /// ¿`bone` es `root` o cuelga de él?
    pub fn is_under(&self, bone: usize, root: usize) -> bool {
        let parents = self.parents();
        let mut cur = Some(bone);
        let mut steps = 0;
        while let Some(i) = cur {
            if i == root {
                return true;
            }
            steps += 1;
            if steps > self.bones.len() {
                return false;
            }
            cur = parents[i];
        }
        false
    }

    /// Hijo de `bone` cuyo giro reparten sus segmentos: el que deforma, no se
    /// divide y tiene la cabeza más cerca de su punta (a menos de un décimo
    /// de su longitud).
    pub fn twist_child(&self, bone: usize) -> Option<usize> {
        let b = &self.bones[bone];
        let tail = DVec3::from(b.tail);
        let reach = (tail - DVec3::from(b.head)).length() * 0.1;
        self.bones
            .iter()
            .enumerate()
            .filter(|(_, c)| c.parent.as_deref() == Some(b.name.as_str()) && c.deform && c.twist_segments == 0)
            .map(|(i, c)| (i, (DVec3::from(c.head) - tail).length()))
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Los segmentos de giro, en el orden en que van en `rig`.
    pub fn twist_segments(&self) -> Vec<TwistSegment> {
        let mut out = Vec::new();
        for (i, b) in self.bones.iter().enumerate().filter(|(_, b)| b.twist_segments > 0) {
            let child = self.twist_child(i);
            out.extend((0..b.twist_segments).map(|index| TwistSegment { bone: i, index, count: b.twist_segments, child }));
        }
        out
    }

    /// Huesos que deforman de verdad (los del `.glb` y los índices de los
    /// pesos): los del esqueleto, en su orden, y detrás los segmentos de giro,
    /// hijos del hueso que dividen. Ese hueso deja de deformar (lo hacen sus
    /// segmentos) pero sigue moviéndolos a ellos y a sus hijos.
    pub fn rig(&self) -> std::borrow::Cow<'_, Skeleton> {
        if self.bones.iter().all(|b| b.twist_segments == 0) {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut rig = self.clone();
        for t in self.twist_segments() {
            let b = &self.bones[t.bone];
            let at = |f: f64| -> [f64; 3] { std::array::from_fn(|k| b.head[k] + (b.tail[k] - b.head[k]) * f) };
            let n = t.count as f64;
            rig.bones.push(Bone {
                parent: Some(b.name.clone()),
                roll: b.roll,
                ..Bone::new(twist_name(&b.name, t.index), at(t.index as f64 / n), at((t.index + 1) as f64 / n))
            });
        }
        for b in &mut rig.bones {
            if b.twist_segments > 0 {
                b.deform = false;
                b.twist_segments = 0;
            }
        }
        std::borrow::Cow::Owned(rig)
    }

    /// Lo que decide los pesos: todo menos las restricciones (y los límites).
    pub fn same_weights(&self, other: &Skeleton) -> bool {
        self.weights == other.weights
            && self.assign == other.assign
            && self.paint == other.paint
            && self.bones.len() == other.bones.len()
            && self.bones.iter().zip(&other.bones).all(|(a, b)| Bone { limits: None, ..a.clone() } == Bone { limits: None, ..b.clone() })
    }

    /// Nombres de los huesos para los mensajes de error.
    pub fn names(&self) -> String {
        self.bones.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join(", ")
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.bones.is_empty() {
            return Err("bones está vacío".into());
        }
        if self.bones.len() > MAX_BONES {
            return Err(format!("como mucho {MAX_BONES} huesos"));
        }
        let mut seen = HashSet::new();
        for b in &self.bones {
            if b.name.trim().is_empty() {
                return Err("hay un hueso sin nombre".into());
            }
            if !seen.insert(b.name.as_str()) {
                return Err(format!("hueso repetido '{}'", b.name));
            }
            if !b.head.iter().chain(&b.tail).chain(&b.roll).all(|x| x.is_finite()) {
                return Err(format!("hueso '{}': head, tail y roll deben ser finitos", b.name));
            }
            let len: f64 = (0..3).map(|k| (b.tail[k] - b.head[k]).powi(2)).sum::<f64>().sqrt();
            if len < 1e-6 {
                return Err(format!("hueso '{}': head y tail no pueden coincidir", b.name));
            }
            if b.twist_segments == 1 || b.twist_segments > MAX_TWIST_SEGMENTS {
                return Err(format!(
                    "hueso '{}': twist_segments va de 2 a {MAX_TWIST_SEGMENTS} (0, sin segmentos)",
                    b.name
                ));
            }
        }
        for b in self.bones.iter().filter(|b| b.twist_segments > 0) {
            for k in 0..b.twist_segments {
                let name = twist_name(&b.name, k);
                if seen.contains(name.as_str()) {
                    return Err(format!("hueso '{}': twist_segments crea '{name}', que ya es otro hueso", b.name));
                }
            }
        }
        let total = self.bones.len() + self.bones.iter().map(|b| b.twist_segments).sum::<usize>();
        if total > MAX_BONES {
            return Err(format!("como mucho {MAX_BONES} huesos contando los de twist_segments (hay {total})"));
        }
        for b in &self.bones {
            if let Some(p) = &b.parent {
                if p == &b.name {
                    return Err(format!("hueso '{}': no puede ser su propio padre", b.name));
                }
                if self.bone(p).is_none() {
                    return Err(format!("hueso '{}': no existe el padre '{p}'; huesos: {}", b.name, self.names()));
                }
            }
        }
        let parents = self.parents();
        for i in 0..self.bones.len() {
            let mut cur = parents[i];
            let mut steps = 0;
            while let Some(p) = cur {
                steps += 1;
                if p == i || steps > self.bones.len() {
                    return Err(format!("hueso '{}': la jerarquía de huesos tiene un ciclo", self.bones[i].name));
                }
                cur = parents[p];
            }
        }
        if !self.bones.iter().any(|b| b.deform) {
            return Err("ningún hueso deforma (deform false en todos)".into());
        }
        for a in &self.assign {
            match self.bone(&a.bone) {
                None => return Err(format!("assign: no existe el hueso '{}'; huesos: {}", a.bone, self.names())),
                Some(b) if !b.deform => {
                    return Err(format!("assign: el hueso '{}' no deforma (deform false)", a.bone))
                }
                Some(_) => {}
            }
        }
        for b in &self.bones {
            if let Some(l) = &b.limits {
                l.validate().map_err(|e| format!("hueso '{}': {e}", b.name))?;
            }
        }
        // Los huesos pintados que ya no existen (o no deforman) se ignoran:
        // así un import que rehace los suyos no invalida la pintura.
        if let Some(p) = &self.paint {
            p.validate().map_err(|e| format!("paint: {e}"))?;
        }
        let mut ids = HashSet::new();
        for (k, c) in self.constraints.iter().enumerate() {
            let who = format!("constraints {k} ({} {})", c.kind(), c.bone());
            if !ids.insert(c.id()) {
                return Err(format!(
                    "{who}: ya hay otra restricción llamada '{}' (ponles name distintos para animar su peso)",
                    c.id()
                ));
            }
            if c.name_field().as_ref().is_some_and(|n| n.trim().is_empty()) {
                return Err(format!("{who}: name está vacío"));
            }
            if !(0.0..=1.0).contains(&c.weight()) {
                return Err(format!("{who}: weight va de 0 a 1"));
            }
            let find = |field: &str, name: &str| {
                self.bone_index(name)
                    .ok_or_else(|| format!("{who}: {field}: no existe el hueso '{name}'; huesos: {}", self.names()))
            };
            let bone = find("bone", c.bone())?;
            match c {
                Constraint::Ik(ik) => {
                    let target = find("target", &ik.target)?;
                    if ik.chain == 0 {
                        return Err(format!("{who}: chain cuenta los huesos de la cadena (1 o más)"));
                    }
                    let chain = self.ik_chain(ik);
                    if chain.len() < ik.chain {
                        return Err(format!(
                            "{who}: chain {} pero '{}' solo tiene {} huesos contando sus padres",
                            ik.chain,
                            ik.bone,
                            chain.len()
                        ));
                    }
                    // Un control que cuelga de la cadena se movería al resolverla.
                    if self.is_under(target, chain[0]) {
                        return Err(format!(
                            "{who}: target '{}' no puede ser de la cadena ni colgar de ella (cuélgalo de la raíz o de otro hueso de fuera)",
                            ik.target
                        ));
                    }
                    if let Some(pole) = &ik.pole {
                        let pole_i = find("pole", pole)?;
                        if ik.chain < 2 {
                            return Err(format!("{who}: pole necesita una cadena de 2 huesos o más"));
                        }
                        if self.is_under(pole_i, chain[0]) {
                            return Err(format!("{who}: pole '{pole}' no puede ser de la cadena ni colgar de ella"));
                        }
                    }
                    if ik.bend.is_some_and(|b| !b.iter().all(|x| x.is_finite()) || DVec3::from(b).length() < 1e-9) {
                        return Err(format!("{who}: bend es una dirección (no nula)"));
                    }
                }
                Constraint::CopyRotation(cr) => {
                    let from = find("from", &cr.from)?;
                    if self.is_under(from, bone) {
                        return Err(format!("{who}: from '{}' no puede ser el propio hueso ni colgar de él", cr.from));
                    }
                    let mut axes: Vec<char> = cr.axes.chars().collect();
                    axes.sort_unstable();
                    axes.dedup();
                    if axes.is_empty() || axes.len() != cr.axes.len() || axes.iter().any(|a| !"xyz".contains(*a)) {
                        return Err(format!("{who}: axes son los ejes que copia, como \"xyz\" o \"x\""));
                    }
                }
                Constraint::LookAt(la) if la.axis.is_some_and(|a| !a.iter().all(|x| x.is_finite()) || DVec3::from(a).length() < 1e-9) => {
                    return Err(format!("{who}: axis es una dirección (no nula)"));
                }
                Constraint::LookAt(la) => match (&la.target, &la.object) {
                    (Some(t), None) => {
                        let target = find("target", t)?;
                        if self.is_under(target, bone) {
                            return Err(format!("{who}: target '{t}' no puede ser el propio hueso ni colgar de él"));
                        }
                    }
                    (None, Some(o)) if o.trim().is_empty() => return Err(format!("{who}: object está vacío")),
                    (None, Some(_)) => {}
                    _ => return Err(format!("{who}: mira a un hueso (target) o a un objeto (object), uno de los dos")),
                },
            }
        }
        Ok(())
    }
}

/// Cómo pasa el valor de una clave a la siguiente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Interp {
    /// En línea recta (los ángulos, grado a grado).
    #[default]
    Linear,
    /// Salta en cada clave.
    Step,
    /// Curva suave que frena en los extremos (sin pasarse de las claves).
    Smooth,
}

impl Interp {
    pub fn name(self) -> &'static str {
        match self {
            Interp::Linear => "linear",
            Interp::Step => "step",
            Interp::Smooth => "smooth",
        }
    }
}

fn is_linear(i: &Interp) -> bool {
    *i == Interp::Linear
}

/// Cómo se interpolan las claves de rotación (que siempre se escriben en grados).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RotationMode {
    /// Cada ángulo por su lado (puede dar vueltas de más o bloquearse).
    #[default]
    Euler,
    /// Por el camino más corto entre orientaciones (slerp); en el `.glb`, las
    /// claves van directas, sin muestrear.
    Quat,
}

fn is_euler(m: &RotationMode) -> bool {
    *m == RotationMode::Euler
}

/// Clave: tiempo en segundos y valor [x, y, z].
pub type Key = (f64, [f64; 3]);

/// Lo que anima una pista.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Position,
    Rotation,
    Scale,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Position, Channel::Rotation, Channel::Scale];

    pub fn name(self) -> &'static str {
        match self {
            Channel::Position => "position",
            Channel::Rotation => "rotation",
            Channel::Scale => "scale",
        }
    }

    /// Valor de reposo de un hueso (y lo que vale si no hay claves).
    pub fn rest(self) -> [f64; 3] {
        match self {
            Channel::Scale => [1.0; 3],
            _ => [0.0; 3],
        }
    }
}

/// Claves de un objeto o de uno de sus huesos.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub object: String,
    /// Hueso del esqueleto del objeto; sin él, el propio objeto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    #[serde(default, skip_serializing_if = "is_linear")]
    pub interpolation: Interp,
    #[serde(default, skip_serializing_if = "is_euler")]
    pub rotation_mode: RotationMode,
    /// Objeto: su posición. Hueso: desplazamiento desde el reposo, en los ejes
    /// del padre.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub position: Vec<Key>,
    /// Grados X→Y→Z. Objeto: su rotación. Hueso: giro sobre su cabeza (en sus
    /// ejes si tiene `roll`; si no, en los del objeto).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rotation: Vec<Key>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scale: Vec<Key>,
    /// Pesos de las formas clave del objeto: `{"sonrisa": [[t, peso], ...]}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shapes: BTreeMap<String, Vec<(f64, f64)>>,
    /// Pesos de las restricciones del esqueleto del objeto, por su nombre
    /// (`name` o su hueso): `{"pierna_ik": [[t, peso], ...]}`; 0 la apaga.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constraints: BTreeMap<String, Vec<(f64, f64)>>,
    /// Animación del archivo de las ops import del objeto (pista del objeto):
    /// mueve sus huesos con las claves del archivo, colocadas como la op. Los
    /// huesos con pista propia en la animación usan la suya.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
}

impl Track {
    pub fn new(object: impl Into<String>, bone: Option<String>) -> Track {
        Track {
            object: object.into(),
            bone,
            interpolation: Interp::Linear,
            rotation_mode: RotationMode::Euler,
            position: Vec::new(),
            rotation: Vec::new(),
            scale: Vec::new(),
            shapes: BTreeMap::new(),
            constraints: BTreeMap::new(),
            clip: None,
        }
    }

    /// Las claves de pesos: las de las formas y las de las restricciones.
    fn weight_keys(&self) -> impl Iterator<Item = &Vec<(f64, f64)>> {
        self.shapes.values().chain(self.constraints.values())
    }

    fn weight_keys_mut(&mut self) -> impl Iterator<Item = &mut Vec<(f64, f64)>> {
        self.shapes.values_mut().chain(self.constraints.values_mut())
    }

    pub fn keys(&self, channel: Channel) -> &[Key] {
        match channel {
            Channel::Position => &self.position,
            Channel::Rotation => &self.rotation,
            Channel::Scale => &self.scale,
        }
    }

    pub fn keys_mut(&mut self, channel: Channel) -> &mut Vec<Key> {
        match channel {
            Channel::Position => &mut self.position,
            Channel::Rotation => &mut self.rotation,
            Channel::Scale => &mut self.scale,
        }
    }

    pub fn is_empty(&self) -> bool {
        Channel::ALL.iter().all(|c| self.keys(*c).is_empty())
            && self.weight_keys().all(|k| k.is_empty())
            && self.clip.is_none()
    }

    /// «personaje» o «personaje/brazo.L».
    pub fn target(&self) -> String {
        match &self.bone {
            Some(b) => format!("{}/{b}", self.object),
            None => self.object.clone(),
        }
    }

    /// Mismo objeto y mismo hueso.
    pub fn same_target(&self, other: &Track) -> bool {
        self.object == other.object && self.bone == other.bone
    }

    /// Último tiempo con clave.
    pub fn end(&self) -> f64 {
        Channel::ALL
            .iter()
            .filter_map(|c| self.keys(*c).last().map(|k| k.0))
            .chain(self.weight_keys().filter_map(|k| k.last().map(|k| k.0)))
            .fold(0.0, f64::max)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.is_empty() {
            return Err("sin claves (position, rotation, scale, shapes o constraints) ni clip".into());
        }
        if self.bone.is_some() && !self.shapes.is_empty() {
            return Err("shapes va en la pista del objeto, no en la de un hueso".into());
        }
        if self.bone.is_some() && !self.constraints.is_empty() {
            return Err("constraints va en la pista del objeto, no en la de un hueso".into());
        }
        for (name, keys) in &self.constraints {
            if keys.iter().any(|(_, w)| !(0.0..=1.0).contains(w)) {
                return Err(format!("constraints '{name}': los pesos van de 0 a 1"));
            }
        }
        match &self.clip {
            Some(_) if self.bone.is_some() => {
                return Err("clip va en la pista del objeto, no en la de un hueso".into())
            }
            Some(c) if c.trim().is_empty() => return Err("clip está vacío".into()),
            _ => {}
        }
        let weights = self.shapes.iter().map(|k| ("shapes", k)).chain(self.constraints.iter().map(|k| ("constraints", k)));
        for (field, (name, keys)) in weights {
            let mut last = f64::NEG_INFINITY;
            for (t, w) in keys {
                if !(t.is_finite() && *t >= 0.0 && w.is_finite()) {
                    return Err(format!("{field} '{name}': tiempos y pesos finitos, tiempos desde 0"));
                }
                if *t <= last {
                    return Err(format!("{field} '{name}': los tiempos de las claves deben ir en aumento"));
                }
                last = *t;
            }
        }
        for c in Channel::ALL {
            let keys = self.keys(c);
            let mut last = f64::NEG_INFINITY;
            for (t, v) in keys {
                if !(t.is_finite() && *t >= 0.0) || !v.iter().all(|x| x.is_finite()) {
                    return Err(format!("{}: tiempos y valores finitos, tiempos desde 0", c.name()));
                }
                if *t <= last {
                    return Err(format!("{}: los tiempos de las claves deben ir en aumento", c.name()));
                }
                if c == Channel::Scale && v.contains(&0.0) {
                    return Err("scale: una escala no puede ser 0".into());
                }
                last = *t;
            }
        }
        Ok(())
    }

    /// Valor del canal en el tiempo `t` (None si no tiene claves).
    pub fn sample(&self, channel: Channel, t: f64, looping: bool) -> Option<[f64; 3]> {
        let keys = self.keys(channel);
        if keys.is_empty() {
            return None;
        }
        if channel == Channel::Rotation && self.rotation_mode == RotationMode::Quat {
            return Some(crate::quat_to_euler(slerp_keys(keys, self.interpolation, t)));
        }
        Some(sample_keys(keys, self.interpolation, t, looping))
    }
}

impl Track {
    /// Peso de la forma clave `name` en el tiempo `t` (None si no tiene claves).
    pub fn shape_weight(&self, name: &str, t: f64, looping: bool) -> Option<f64> {
        self.sample_weight(self.shapes.get(name)?, t, looping)
    }

    /// Peso de la restricción `name` en el tiempo `t` (None si no tiene claves).
    pub fn constraint_weight(&self, name: &str, t: f64, looping: bool) -> Option<f64> {
        self.sample_weight(self.constraints.get(name)?, t, looping).map(|w| w.clamp(0.0, 1.0))
    }

    fn sample_weight(&self, keys: &[(f64, f64)], t: f64, looping: bool) -> Option<f64> {
        if keys.is_empty() {
            return None;
        }
        let as_keys: Vec<Key> = keys.iter().map(|&(t, w)| (t, [w, 0.0, 0.0])).collect();
        Some(sample_keys(&as_keys, self.interpolation, t, looping)[0])
    }
}

/// Dos claves a menos de esto (segundos) están en el mismo instante al editar.
pub const KEY_EPS: f64 = 1e-3;

/// Pone `value` en `t`: sustituye la clave de ese instante o la inserta en orden.
fn put_key<V>(keys: &mut Vec<(f64, V)>, t: f64, value: V) {
    match keys.iter().position(|k| (k.0 - t).abs() < KEY_EPS) {
        Some(i) => keys[i].1 = value,
        None => {
            let i = keys.partition_point(|k| k.0 < t);
            keys.insert(i, (t, value));
        }
    }
}

/// Borra las claves del instante `t`; devuelve si había alguna.
fn drop_keys<V>(keys: &mut Vec<(f64, V)>, t: f64) -> bool {
    let n = keys.len();
    keys.retain(|k| (k.0 - t).abs() >= KEY_EPS);
    keys.len() != n
}

/// Lleva la clave del instante `from` a `to` (la que hubiera allí se pierde).
fn shift_key<V>(keys: &mut Vec<(f64, V)>, from: f64, to: f64) {
    if let Some(i) = keys.iter().position(|k| (k.0 - from).abs() < KEY_EPS) {
        let (_, v) = keys.remove(i);
        put_key(keys, to, v);
    }
}

/// Edición de claves (la interfaz): instantes, poner, borrar y mover.
impl Track {
    /// Instantes con alguna clave (de cualquier canal o forma), en orden.
    pub fn key_times(&self) -> Vec<f64> {
        let mut out: Vec<f64> = Channel::ALL
            .iter()
            .flat_map(|c| self.keys(*c).iter().map(|k| k.0))
            .chain(self.weight_keys().flat_map(|k| k.iter().map(|k| k.0)))
            .collect();
        out.sort_by(f64::total_cmp);
        out.dedup_by(|a, b| (*a - *b).abs() < KEY_EPS);
        out
    }

    /// Pone (o cambia) la clave de un canal en `t`.
    pub fn set_key(&mut self, channel: Channel, t: f64, value: [f64; 3]) {
        put_key(self.keys_mut(channel), t, value);
    }

    /// Pone (o cambia) la clave del peso de una forma en `t`.
    pub fn set_shape_key(&mut self, shape: &str, t: f64, weight: f64) {
        put_key(self.shapes.entry(shape.to_string()).or_default(), t, weight);
    }

    /// Pone (o cambia) la clave del peso de una restricción en `t`.
    pub fn set_constraint_key(&mut self, constraint: &str, t: f64, weight: f64) {
        put_key(self.constraints.entry(constraint.to_string()).or_default(), t, weight);
    }

    /// Borra las claves de todos los canales y formas en `t`; devuelve si había.
    pub fn remove_keys_at(&mut self, t: f64) -> bool {
        let mut any = false;
        for c in Channel::ALL {
            any |= drop_keys(self.keys_mut(c), t);
        }
        for keys in self.weight_keys_mut() {
            any |= drop_keys(keys, t);
        }
        self.shapes.retain(|_, k| !k.is_empty());
        self.constraints.retain(|_, k| !k.is_empty());
        any
    }

    /// Mueve las claves del instante `from` (todas las de la pista) a `to`;
    /// las que ya estuvieran en `to` se sustituyen.
    pub fn move_keys(&mut self, from: f64, to: f64) {
        let to = to.max(0.0);
        if (from - to).abs() < KEY_EPS / 2.0 {
            return;
        }
        for c in Channel::ALL {
            shift_key(self.keys_mut(c), from, to);
        }
        for keys in self.weight_keys_mut() {
            shift_key(keys, from, to);
        }
    }
}

impl Animation {
    /// La pista del objeto (o de su hueso), creándola si no existe: vacía o,
    /// si un clip ya lo anima, con sus claves (desde ahí son propias).
    pub fn track_mut(&mut self, object: &str, bone: Option<&str>) -> &mut Track {
        let same = |t: &Track| t.object == object && t.bone.as_deref() == bone;
        let i = match self.tracks.iter().position(same) {
            Some(i) => i,
            None => {
                let from_clip = self.resolved.iter().position(same).map(|k| self.resolved.remove(k));
                self.tracks.push(from_clip.unwrap_or_else(|| Track::new(object, bone.map(str::to_string))));
                self.tracks.len() - 1
            }
        };
        &mut self.tracks[i]
    }

    /// Quita las pistas que se quedaron sin claves.
    pub fn drop_empty_tracks(&mut self) {
        self.tracks.retain(|t| !t.is_empty());
    }
}

/// Orientación en `t` entre las claves (en grados) por el camino más corto;
/// `smooth` frena en los extremos de cada tramo.
pub fn slerp_keys(keys: &[Key], interp: Interp, t: f64) -> DQuat {
    let n = keys.len();
    let q = |k: usize| crate::euler_quat(keys[k].1);
    if n == 1 || t <= keys[0].0 {
        return q(0);
    }
    if t >= keys[n - 1].0 {
        return q(n - 1);
    }
    let i = keys.partition_point(|k| k.0 <= t) - 1;
    let s = (t - keys[i].0) / (keys[i + 1].0 - keys[i].0);
    let s = match interp {
        Interp::Step => 0.0,
        Interp::Linear => s,
        Interp::Smooth => s * s * (3.0 - 2.0 * s),
    };
    let (a, mut b) = (q(i), q(i + 1));
    if a.dot(b) < 0.0 {
        b = -b;
    }
    a.slerp(b, s)
}

/// Animación con nombre: un conjunto de pistas que suenan a la vez.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub name: String,
    /// Se repite sin fin (andar, reposo). Pon la misma clave al principio y al
    /// final para que el salto no se note.
    #[serde(rename = "loop", default, skip_serializing_if = "is_false")]
    pub looping: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    /// Pistas de huesos que traen los `clip` (no se guardan: las calcula
    /// `modeleasy_geom::import::refresh` del archivo importado). Valen como
    /// las de `tracks`, que mandan si animan lo mismo.
    #[serde(skip)]
    #[schemars(skip)]
    pub resolved: Vec<Track>,
}

/// Las pistas resueltas salen de las demás y de los archivos: no cuentan.
impl PartialEq for Animation {
    fn eq(&self, other: &Animation) -> bool {
        self.name == other.name && self.looping == other.looping && self.tracks == other.tracks
    }
}

impl Animation {
    pub fn new(name: impl Into<String>) -> Animation {
        Animation { name: name.into(), looping: false, tracks: Vec::new(), resolved: Vec::new() }
    }

    /// Las pistas guardadas y las que traen los clips.
    pub fn all_tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().chain(&self.resolved)
    }

    /// Duración en segundos (la última clave, también de los clips).
    pub fn duration(&self) -> f64 {
        self.all_tracks().map(Track::end).fold(0.0, f64::max)
    }

    /// El tiempo de la animación que corresponde a `t` segundos de reproducción:
    /// vuelve a empezar si se repite y, si no, se queda en el final.
    pub fn local_time(&self, t: f64) -> f64 {
        let d = self.duration();
        if d <= 0.0 {
            0.0
        } else if self.looping {
            t.rem_euclid(d)
        } else {
            t.clamp(0.0, d)
        }
    }

    pub fn track(&self, object: &str, bone: Option<&str>) -> Option<&Track> {
        self.all_tracks().find(|t| t.object == object && t.bone.as_deref() == bone)
    }

    /// Peso de una forma clave de un objeto en el tiempo `t` (ya local).
    pub fn shape_weight(&self, object: &str, shape: &str, t: f64) -> Option<f64> {
        self.track(object, None)?.shape_weight(shape, t, self.looping)
    }

    /// Peso de una restricción del esqueleto de un objeto en el tiempo `t` (ya local).
    pub fn constraint_weight(&self, object: &str, constraint: &str, t: f64) -> Option<f64> {
        self.track(object, None)?.constraint_weight(constraint, t, self.looping)
    }

    /// Valor de un canal de un objeto o hueso en el tiempo `t` (ya local).
    pub fn sample(&self, object: &str, bone: Option<&str>, channel: Channel, t: f64) -> Option<[f64; 3]> {
        self.track(object, bone)?.sample(channel, t, self.looping)
    }
}

/// Interpola las claves (ordenadas por tiempo) en `t`. Antes de la primera y
/// después de la última, se queda en ellas.
pub fn sample_keys(keys: &[Key], interp: Interp, t: f64, looping: bool) -> [f64; 3] {
    let n = keys.len();
    if n == 0 {
        return [0.0; 3];
    }
    if n == 1 || t <= keys[0].0 {
        return keys[0].1;
    }
    if t >= keys[n - 1].0 {
        return keys[n - 1].1;
    }
    // Tramo [i, i + 1] que contiene t.
    let i = keys.partition_point(|k| k.0 <= t) - 1;
    let (t0, a) = keys[i];
    let (t1, b) = keys[i + 1];
    let h = t1 - t0;
    let s = (t - t0) / h;
    match interp {
        Interp::Step => a,
        Interp::Linear => std::array::from_fn(|k| a[k] + (b[k] - a[k]) * s),
        Interp::Smooth => {
            let (ma, mb) = (tangent(keys, i, looping), tangent(keys, i + 1, looping));
            let (s2, s3) = (s * s, s * s * s);
            let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
            let h10 = s3 - 2.0 * s2 + s;
            let h01 = -2.0 * s3 + 3.0 * s2;
            let h11 = s3 - s2;
            std::array::from_fn(|k| h00 * a[k] + h10 * h * ma[k] + h01 * b[k] + h11 * h * mb[k])
        }
    }
}

/// Pendiente (unidades por segundo) de la curva suave en la clave `i`:
/// Catmull-Rom, plana en los extremos locales (no se pasa de las claves) y en
/// los bordes; si la animación se repite y empieza y acaba igual, los bordes
/// se unen sin saltos.
fn tangent(keys: &[Key], i: usize, looping: bool) -> [f64; 3] {
    let n = keys.len();
    let closed = looping && n > 2 && keys[0].1 == keys[n - 1].1;
    let (prev, next) = if i == 0 || i == n - 1 {
        if !closed {
            return [0.0; 3];
        }
        // Al otro lado del borde está el penúltimo (o el segundo) de la vuelta.
        let span = keys[n - 1].0 - keys[0].0;
        let prev = (keys[n - 2].0 - span, keys[n - 2].1);
        let next = (keys[1].0 + span, keys[1].1);
        if i == 0 {
            (prev, keys[1])
        } else {
            (keys[n - 2], next)
        }
    } else {
        (keys[i - 1], keys[i + 1])
    };
    let cur = keys[i].1;
    std::array::from_fn(|k| {
        let (d0, d1) = (cur[k] - prev.1[k], next.1[k] - cur[k]);
        if d0 * d1 <= 0.0 {
            0.0
        } else {
            (next.1[k] - prev.1[k]) / (next.0 - prev.0)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    #[test]
    fn keys_are_edited_in_order() {
        let mut a = Animation::new("a");
        let t = a.track_mut("brazo", Some("codo"));
        t.set_key(Channel::Rotation, 1.0, [0.0, 0.0, 90.0]);
        t.set_key(Channel::Rotation, 0.0, [0.0; 3]);
        t.set_key(Channel::Rotation, 0.5, [0.0, 0.0, 30.0]);
        // El mismo instante (casi) sustituye la clave.
        t.set_key(Channel::Rotation, 0.5004, [0.0, 0.0, 45.0]);
        t.set_key(Channel::Position, 1.0, [0.1, 0.0, 0.0]);
        assert_eq!(t.rotation.iter().map(|k| k.0).collect::<Vec<_>>(), [0.0, 0.5, 1.0]);
        assert_eq!(t.rotation[1].1, [0.0, 0.0, 45.0]);
        assert_eq!(t.key_times(), [0.0, 0.5, 1.0]);
        assert!(t.validate().is_ok());
        // Mover la de 1 s a 0.25 s lleva rotación y posición, y queda en orden.
        t.move_keys(1.0, 0.25);
        assert_eq!(t.rotation.iter().map(|k| k.0).collect::<Vec<_>>(), [0.0, 0.25, 0.5]);
        assert_eq!(t.position, vec![(0.25, [0.1, 0.0, 0.0])]);
        // Sobre otra clave, la sustituye.
        t.move_keys(0.25, 0.5);
        assert_eq!(t.rotation, vec![(0.0, [0.0; 3]), (0.5, [0.0, 0.0, 90.0])]);
        assert!(t.remove_keys_at(0.5));
        assert!(!t.remove_keys_at(0.5));
        assert_eq!(t.key_times(), [0.0]);
        assert!(std::ptr::eq(a.track_mut("brazo", Some("codo")), &a.tracks[0]));
        a.track_mut("brazo", None).set_shape_key("sonrisa", 0.2, 1.0);
        a.tracks[0].remove_keys_at(0.0);
        a.drop_empty_tracks();
        assert_eq!(a.tracks.len(), 1);
        assert!(a.tracks[0].remove_keys_at(0.2));
        assert!(a.tracks[0].shapes.is_empty());
    }

    #[test]
    fn keys_interpolate_and_hold() {
        let keys: Vec<Key> = vec![(0.0, [0.0, 0.0, 0.0]), (1.0, [10.0, 0.0, 360.0]), (2.0, [0.0, 5.0, 0.0])];
        assert!(close(sample_keys(&keys, Interp::Linear, 0.5, false), [5.0, 0.0, 180.0]));
        assert!(close(sample_keys(&keys, Interp::Step, 1.5, false), [10.0, 0.0, 360.0]));
        assert!(close(sample_keys(&keys, Interp::Linear, -1.0, false), [0.0; 3]));
        assert!(close(sample_keys(&keys, Interp::Linear, 9.0, false), [0.0, 5.0, 0.0]));
        // La curva suave pasa por las claves, no se pasa del máximo y frena en él.
        for k in &keys {
            assert!(close(sample_keys(&keys, Interp::Smooth, k.0, false), k.1));
        }
        let mut peak: f64 = 0.0;
        for i in 0..=200 {
            peak = peak.max(sample_keys(&keys, Interp::Smooth, i as f64 / 100.0, false)[0]);
        }
        assert!((peak - 10.0).abs() < 1e-9, "{peak}");
        let near = sample_keys(&keys, Interp::Smooth, 0.99, false)[0];
        assert!(near > 9.99, "{near}");
    }

    #[test]
    fn looping_curves_close_smoothly() {
        let keys: Vec<Key> = vec![(0.0, [0.0; 3]), (0.5, [1.0, 0.0, 0.0]), (1.0, [0.0, 0.0, 0.0]), (1.5, [-1.0, 0.0, 0.0]), (2.0, [0.0; 3])];
        // Repitiéndose, la pendiente al empezar es la de pasar por 0 subiendo (no plana).
        let open = sample_keys(&keys, Interp::Smooth, 0.05, false)[0];
        let closed = sample_keys(&keys, Interp::Smooth, 0.05, true)[0];
        assert!(closed > open * 1.5, "{open} {closed}");
        let mut anim = Animation::new("a");
        anim.looping = true;
        let mut t = Track::new("x", None);
        t.rotation = keys;
        anim.tracks.push(t);
        assert_eq!(anim.duration(), 2.0);
        assert!((anim.local_time(2.5) - 0.5).abs() < 1e-12);
        anim.looping = false;
        assert_eq!(anim.local_time(2.5), 2.0);
    }

    #[test]
    fn skeleton_validation() {
        let mut s = Skeleton {
            bones: vec![
                Bone::new("cadera", [0.0, 1.0, 0.0], [0.0, 1.2, 0.0]),
                Bone { parent: Some("cadera".into()), ..Bone::new("pecho", [0.0, 1.2, 0.0], [0.0, 1.5, 0.0]) },
            ],
            weights: WeightMode::Heat,
            assign: Vec::new(),
            constraints: Vec::new(),
            paint: None,
        };
        assert!(s.validate().is_ok());
        assert_eq!(s.order(), vec![0, 1]);
        s.bones.swap(0, 1);
        assert_eq!(s.order(), vec![1, 0]);
        s.bones[1].parent = Some("pecho".into());
        assert!(s.validate().unwrap_err().contains("ciclo"));
        s.bones[1].parent = Some("nada".into());
        assert!(s.validate().unwrap_err().contains("'nada'"));
        s.bones[1].parent = None;
        s.bones[1].tail = s.bones[1].head;
        assert!(s.validate().unwrap_err().contains("no pueden coincidir"));
        let json = r#"{"bones": [{"name": "a", "head": [0,0,0], "tail": [0,1,0]}], "assign": [{"bone": "a", "select": "top"}]}"#;
        let s: Skeleton = serde_json::from_str(json).unwrap();
        assert!(s.validate().is_ok());
        assert_eq!(serde_json::to_string(&s).unwrap(), json.replace(' ', "").replace("[0,0,0]", "[0.0,0.0,0.0]").replace("[0,1,0]", "[0.0,1.0,0.0]"));
    }

    #[test]
    fn ik_chains_are_validated() {
        let json = r#"{"bones": [
            {"name": "cadera", "head": [0, 1, 0], "tail": [0, 1.1, 0]},
            {"name": "muslo", "parent": "cadera", "head": [0, 1, 0], "tail": [0, 0.5, 0.05]},
            {"name": "espinilla", "parent": "muslo", "head": [0, 0.5, 0.05], "tail": [0, 0, 0]},
            {"name": "pie", "parent": "espinilla", "head": [0, 0, 0], "tail": [0, 0, 0.2]},
            {"name": "control", "parent": "cadera", "head": [0, 0, 0], "tail": [0, 0, 0.2], "deform": false},
            {"name": "rodilla", "head": [0, 0.5, 1], "tail": [0, 0.5, 1.1], "deform": false}],
            "ik": [{"bone": "espinilla", "target": "control", "pole": "rodilla"}]}"#;
        let mut s: Skeleton = serde_json::from_str(json).unwrap();
        assert!(s.validate().is_ok(), "{:?}", s.validate());
        fn ik(s: &mut Skeleton) -> &mut IkChain {
            match &mut s.constraints[0] {
                Constraint::Ik(ik) => ik,
                _ => unreachable!(),
            }
        }
        // El campo ik de antes entra en la pila; chain = 2 y weight = 1 no se escriben.
        assert_eq!(s.ik_chain(s.ik_chains().next().unwrap()), vec![1, 2]);
        assert!(serde_json::to_string(&s).unwrap().contains(
            r#""constraints":[{"type":"ik","bone":"espinilla","target":"control","pole":"rodilla"}]"#
        ));
        let again: Skeleton = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(again, s);
        ik(&mut s).chain = 4;
        assert!(s.validate().unwrap_err().contains("solo tiene 3"));
        ik(&mut s).chain = 2;
        ik(&mut s).target = "pie".into();
        assert!(s.validate().unwrap_err().contains("colgar"));
        ik(&mut s).target = "nada".into();
        assert!(s.validate().unwrap_err().contains("'nada'"));
        ik(&mut s).target = "control".into();
        ik(&mut s).chain = 1;
        assert!(s.validate().unwrap_err().contains("pole necesita"));
        // Cambiar la pila (o los límites) no cambia los pesos.
        let mut t = s.clone();
        t.constraints.clear();
        t.bones[1].limits = Some(RotationLimits { min: [0.0; 3], max: [90.0, 0.0, 0.0] });
        assert!(s.same_weights(&t) && s != t);
    }

    #[test]
    fn constraint_stack_is_validated() {
        let json = r#"{"bones": [
            {"name": "cuello", "head": [0, 1.5, 0], "tail": [0, 1.6, 0]},
            {"name": "cabeza", "parent": "cuello", "head": [0, 1.6, 0], "tail": [0, 1.8, 0],
             "limits": {"min": [-30, -80, -20], "max": [30, 80, 20]}},
            {"name": "ojo.L", "parent": "cabeza", "head": [0.03, 1.7, 0.1], "tail": [0.03, 1.7, 0.12]},
            {"name": "ojo.R", "parent": "cabeza", "head": [-0.03, 1.7, 0.1], "tail": [-0.03, 1.7, 0.12]}],
            "constraints": [
                {"type": "look_at", "bone": "cabeza", "object": "pelota", "weight": 0.5},
                {"type": "copy_rotation", "bone": "ojo.R", "from": "ojo.L", "axes": "xy"}]}"#;
        let mut s: Skeleton = serde_json::from_str(json).unwrap();
        assert!(s.validate().is_ok(), "{:?}", s.validate());
        assert_eq!(s.constraints[0].id(), "cabeza");
        assert_eq!(s.constraints[0].object_ref(), Some("pelota"));
        assert_eq!(s.constrained_bones(), vec![1, 3]);
        assert_eq!(s.constraints_on(3).count(), 1);
        assert!(s.bones[1].limits.unwrap().clamp([50.0, 0.0, -90.0]) == [30.0, 0.0, -20.0]);
        // Dos en el mismo hueso necesitan nombres para animar sus pesos.
        s.constraints.push(s.constraints[1].clone());
        assert!(s.validate().unwrap_err().contains("ponles name"));
        *s.constraints[2].name_mut() = Some("ojos2".into());
        assert!(s.validate().is_ok());
        let bad = |edit: &dyn Fn(&mut Skeleton), want: &str| {
            let mut t = s.clone();
            edit(&mut t);
            let e = t.validate().unwrap_err();
            assert!(e.contains(want), "{e}");
        };
        bad(&|t| *t.constraints[0].weight_mut() = 1.5, "weight va de 0 a 1");
        bad(&|t| t.bones[1].limits.as_mut().unwrap().min[0] = 40.0, "min mayor que max");
        bad(&|t| if let Constraint::CopyRotation(c) = &mut t.constraints[1] { c.axes = "xx".into() }, "axes");
        bad(&|t| if let Constraint::CopyRotation(c) = &mut t.constraints[1] { c.from = "ojo.R".into() }, "colgar");
        bad(&|t| if let Constraint::LookAt(c) = &mut t.constraints[0] { c.target = Some("cuello".into()) }, "uno de los dos");
        bad(&|t| if let Constraint::LookAt(c) = &mut t.constraints[0] { c.object = None; c.target = Some("ojo.L".into()) }, "colgar");
        // Los pesos se animan en la pista del objeto.
        let mut tr = Track::new("x", None);
        tr.set_constraint_key("cabeza", 0.0, 1.0);
        tr.set_constraint_key("cabeza", 1.0, 0.0);
        assert!(tr.validate().is_ok());
        assert_eq!(tr.constraint_weight("cabeza", 0.25, false), Some(0.75));
        assert_eq!(tr.key_times(), [0.0, 1.0]);
        tr.move_keys(1.0, 2.0);
        assert_eq!(tr.end(), 2.0);
        tr.set_constraint_key("cabeza", 0.5, 2.0);
        assert!(tr.validate().unwrap_err().contains("de 0 a 1"));
        tr.bone = Some("cabeza".into());
        assert!(tr.validate().unwrap_err().contains("pista del objeto"));
    }

    #[test]
    fn twist_segments_expand_into_the_rig() {
        let json = r#"{"bones": [
            {"name": "brazo", "head": [-1, 0, 0], "tail": [0, 0, 0]},
            {"name": "antebrazo", "parent": "brazo", "head": [0, 0, 0], "tail": [1, 0, 0], "roll": 30, "twist_segments": 3},
            {"name": "mano", "parent": "antebrazo", "head": [1.02, 0, 0], "tail": [1.2, 0, 0]},
            {"name": "control", "parent": "antebrazo", "head": [1, 0, 0], "tail": [1, 0.1, 0], "deform": false}]}"#;
        let mut s: Skeleton = serde_json::from_str(json).unwrap();
        assert!(s.validate().is_ok(), "{:?}", s.validate());
        assert!(serde_json::to_string(&s).unwrap().contains(r#""twist_segments":3"#));
        // El hijo que deforma y empieza en la punta (el control no deforma).
        assert_eq!(s.twist_child(1), Some(2));
        let segs = s.twist_segments();
        assert_eq!(segs.len(), 3);
        assert_eq!(segs.iter().map(TwistSegment::fraction).collect::<Vec<_>>(), vec![0.0, 0.5, 1.0]);
        let rig = s.rig();
        assert_eq!(rig.bones.len(), 7);
        // Los del esqueleto, en su sitio; el dividido ya no deforma.
        assert_eq!(rig.bones[1].name, "antebrazo");
        assert!(!rig.bones[1].deform && rig.bones[1].twist_segments == 0);
        let t2 = &rig.bones[5];
        assert_eq!(t2.name, "antebrazo.twist2");
        assert_eq!(t2.parent.as_deref(), Some("antebrazo"));
        assert_eq!(t2.roll, Some(30.0));
        assert!((t2.head[0] - 1.0 / 3.0).abs() < 1e-12 && (t2.tail[0] - 2.0 / 3.0).abs() < 1e-12);
        assert!(rig.validate().is_ok() && rig.rig().bones.len() == 7);
        // Sin segmentos, el mismo esqueleto.
        assert!(matches!(s.bones[0].clone().twist_segments, 0));
        s.bones[1].twist_segments = 1;
        assert!(s.validate().unwrap_err().contains("de 2 a 8"));
        s.bones[1].twist_segments = 2;
        s.bones[3].name = "antebrazo.twist2".into();
        assert!(s.validate().unwrap_err().contains("ya es otro hueso"));
        s.bones[1].twist_segments = 0;
        assert!(matches!(s.rig(), std::borrow::Cow::Borrowed(_)));
        // Lejos de la punta, la mano no cuenta.
        s.bones[2].head = [1.5, 0.0, 0.0];
        assert_eq!(s.twist_child(1), None);
    }

    #[test]
    fn tracks_validate_times() {
        let mut t = Track::new("x", None);
        assert!(t.validate().is_err());
        t.rotation = vec![(0.0, [0.0; 3]), (0.0, [1.0; 3])];
        assert!(t.validate().unwrap_err().contains("aumento"));
        t.rotation = vec![(0.0, [0.0; 3]), (1.0, [1.0; 3])];
        t.scale = vec![(0.0, [1.0, 0.0, 1.0])];
        assert!(t.validate().unwrap_err().contains("scale"));
        t.scale.clear();
        assert!(t.validate().is_ok());
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, r#"{"object":"x","rotation":[[0.0,[0.0,0.0,0.0]],[1.0,[1.0,1.0,1.0]]]}"#);
        // En quat, de 170° a -170° en Y pasa por 180° (20°), no por 0° (340°).
        t.rotation = vec![(0.0, [0.0, 170.0, 0.0]), (1.0, [0.0, -170.0, 0.0])];
        let mid = |t: &Track| crate::euler_quat(t.sample(Channel::Rotation, 0.5, false).unwrap());
        assert!(mid(&t).angle_between(crate::euler_quat([0.0; 3])) < 1e-9);
        t.rotation_mode = RotationMode::Quat;
        assert!(mid(&t).angle_between(crate::euler_quat([0.0, 180.0, 0.0])) < 1e-9);
        assert!(serde_json::to_string(&t).unwrap().contains(r#""rotation_mode":"quat""#));
    }
}
