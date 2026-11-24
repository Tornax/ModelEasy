//! Pinceles de las ediciones a mano: cambian valores por vértice (lo
//! esculpido, las máscaras, los pesos, la jaula de `bake`) alrededor de un punto de la
//! superficie, y los devuelven guardados sobre ella (`surface`). La interfaz
//! abre una sesión al empezar un trazo y escribe el resultado en la escena
//! en cada paso.

use glam::DVec3;
use modeleasy_core::{BrushEdit, BrushTarget, CageOffsets, Document, MaskPaint, Op, Sculpt, Selection, Skeleton, WeightPaint};

use crate::eval::EvaluatedScene;
use crate::mesh::Mesh;
use crate::skin::Skin;

/// Dónde y cuánto: centro y radio en el espacio del objeto, fuerza de 0 a 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brush {
    pub center: DVec3,
    pub radius: f64,
    pub strength: f64,
}

impl Brush {
    /// Lo que le toca a un punto: 1 en el centro y 0 en el borde, suave.
    pub fn falloff(&self, p: DVec3) -> f64 {
        let t = (p - self.center).length() / self.radius.max(1e-12);
        if t >= 1.0 {
            0.0
        } else {
            (1.0 - t * t).powi(2)
        }
    }
}

/// Qué hace el pincel de esculpir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SculptTool {
    /// Hincha por la normal.
    Inflate,
    /// Hunde contra la normal.
    Deflate,
    /// Acerca cada vértice a la media de sus vecinos.
    Smooth,
    /// Vuelve hacia la malla sin esculpir.
    Erase,
}

/// Paso por toque de inflar o de la jaula, en radios del pincel.
const STEP: f64 = 0.04;

/// Vecinos de cada vértice por las aristas de las caras.
fn neighbors(mesh: &Mesh) -> Vec<Vec<u32>> {
    let mut out: Vec<Vec<u32>> = vec![Vec::new(); mesh.positions.len()];
    for f in &mesh.faces {
        for (a, b) in f.edges() {
            if !out[a as usize].contains(&b) {
                out[a as usize].push(b);
                out[b as usize].push(a);
            }
        }
    }
    out
}

/// Lo esculpido mientras se pinta, sobre la malla de entrada (la de antes
/// de la op `sculpt` o la de la forma clave sin él).
pub struct SculptSession {
    pub input: Mesh,
    pub offsets: Vec<DVec3>,
    normals: Vec<DVec3>,
    neighbors: Vec<Vec<u32>>,
    /// Desplazamientos al empezar a arrastrar (`grab`).
    start: Vec<DVec3>,
}

impl SculptSession {
    pub fn new(input: Mesh, current: Option<&Sculpt>) -> SculptSession {
        let offsets = crate::surface::sculpt_offsets(&input, current);
        SculptSession {
            normals: crate::surface::vertex_normals(&input),
            neighbors: neighbors(&input),
            start: offsets.clone(),
            offsets,
            input,
        }
    }

    /// La superficie como se ve (con lo esculpido).
    pub fn shaped(&self, v: usize) -> DVec3 {
        self.input.positions[v] + self.offsets[v]
    }

    pub fn stroke(&mut self, brush: &Brush, tool: SculptTool) {
        let n = self.input.positions.len();
        let fall: Vec<f64> = (0..n).map(|v| brush.falloff(self.shaped(v))).collect();
        let snapshot: Vec<DVec3> = (0..n).map(|v| self.shaped(v)).collect();
        for v in (0..n).filter(|&v| fall[v] > 0.0) {
            let k = fall[v] * brush.strength.clamp(0.0, 1.0);
            match tool {
                SculptTool::Inflate => self.offsets[v] += self.normals[v] * brush.radius * STEP * k,
                SculptTool::Deflate => self.offsets[v] -= self.normals[v] * brush.radius * STEP * k,
                SculptTool::Smooth => {
                    let around = &self.neighbors[v];
                    if !around.is_empty() {
                        let avg: DVec3 = around.iter().map(|&u| snapshot[u as usize]).sum::<DVec3>() / around.len() as f64;
                        self.offsets[v] += (avg - snapshot[v]) * k * 0.5;
                    }
                }
                SculptTool::Erase => self.offsets[v] *= 1.0 - k * 0.5,
            }
        }
    }

    /// Empieza un arrastre: `grab` mueve desde aquí.
    pub fn begin_grab(&mut self) {
        self.start = self.offsets.clone();
    }

    /// Arrastra lo que había bajo el pincel al empezar: `delta` desde allí.
    pub fn grab(&mut self, brush: &Brush, delta: DVec3) {
        for v in 0..self.offsets.len() {
            let at = self.input.positions[v] + self.start[v];
            self.offsets[v] = self.start[v] + delta * brush.falloff(at) * brush.strength.clamp(0.0, 1.0);
        }
    }

    pub fn result(&self) -> Option<Sculpt> {
        crate::surface::sculpt_from(&self.input, &self.offsets)
    }
}

/// Qué hace el pincel de máscaras.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskTool {
    /// Sube la máscara hacia 1.
    Add,
    /// La baja hacia 0.
    Subtract,
    /// Acerca cada vértice a la media de sus vecinos.
    Smooth,
    /// Vuelve a lo que había sin pintar.
    Erase,
}

/// Una máscara mientras se pinta, sobre la malla de antes de su op pintada.
pub struct MaskSession {
    pub mesh: Mesh,
    /// Valor de cada vértice sin lo pintado.
    pub base: Vec<f64>,
    /// Lo que sube o baja lo pintado en cada vértice.
    pub deltas: Vec<f64>,
    neighbors: Vec<Vec<u32>>,
}

impl MaskSession {
    pub fn new(mesh: Mesh, name: &str, current: Option<&MaskPaint>) -> MaskSession {
        let base = mesh.find_mask(name).map_or_else(|| vec![0.0; mesh.positions.len()], |c| mesh.vertex_mask(c));
        MaskSession {
            deltas: crate::surface::mask_deltas(&mesh, current),
            neighbors: neighbors(&mesh),
            base,
            mesh,
        }
    }

    /// El valor que se ve en el vértice `v`.
    pub fn value(&self, v: usize) -> f64 {
        (self.base[v] + self.deltas[v]).clamp(0.0, 1.0)
    }

    pub fn stroke(&mut self, brush: &Brush, tool: MaskTool) {
        let n = self.mesh.positions.len();
        let snapshot: Vec<f64> = (0..n).map(|v| self.value(v)).collect();
        for v in 0..n {
            let k = brush.falloff(self.mesh.positions[v]) * brush.strength.clamp(0.0, 1.0);
            if k <= 0.0 {
                continue;
            }
            let now = snapshot[v];
            let goal = match tool {
                MaskTool::Add => now + (1.0 - now) * k,
                MaskTool::Subtract => now * (1.0 - k),
                MaskTool::Smooth => {
                    let around = &self.neighbors[v];
                    if around.is_empty() {
                        continue;
                    }
                    let avg = around.iter().map(|&u| snapshot[u as usize]).sum::<f64>() / around.len() as f64;
                    now + (avg - now) * k * 0.5
                }
                MaskTool::Erase => {
                    self.deltas[v] *= 1.0 - k;
                    continue;
                }
            };
            // Sobre lo que ya se ve (el recorte a 0..1 no acumula).
            self.deltas[v] = (goal - self.base[v]).clamp(-1.0, 1.0);
        }
    }

    pub fn result(&self) -> Option<MaskPaint> {
        crate::surface::mask_paint_from(&self.mesh, &self.deltas)
    }
}

/// Qué hace el pincel de pesos con el hueso elegido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintTool {
    /// Sube su peso hacia 1 (los demás bajan en proporción).
    Add,
    /// Lo baja hacia 0 (lo reciben los demás).
    Subtract,
    /// Vuelve a los pesos calculados.
    Erase,
}

/// Pesos pintados mientras se pinta, sobre la malla sin formas clave.
pub struct PaintSession {
    pub mesh: Mesh,
    /// Huesos que deforman (columnas de `rows`).
    pub bones: Vec<String>,
    /// Pesos pintados y cuánto mandan, por vértice.
    pub rows: Vec<Vec<f64>>,
    pub mask: Vec<f64>,
    /// Pesos que se ven (la mezcla con los calculados), por vértice.
    pub shown: Vec<Vec<f64>>,
    /// Segmento de cada hueso, para dar el peso que sobra al más cercano.
    segments: Vec<(DVec3, DVec3)>,
}

impl PaintSession {
    /// `skin` son los pesos evaluados de `mesh` (ya con lo pintado).
    pub fn new(mesh: Mesh, skeleton: &Skeleton, skin: Option<&Skin>) -> PaintSession {
        let deform: Vec<usize> = (0..skeleton.bones.len()).filter(|&b| skeleton.bones[b].deform).collect();
        let bones: Vec<String> = deform.iter().map(|&b| skeleton.bones[b].name.clone()).collect();
        let n = mesh.positions.len();
        let mut rows = vec![vec![0.0; bones.len()]; n];
        let mut mask = vec![0.0; n];
        if let Some(p) = &skeleton.paint {
            let cols: Vec<Option<usize>> = p.bones.iter().map(|b| bones.iter().position(|x| x == b)).collect();
            for (v, got) in crate::surface::painted(&mesh, p).into_iter().enumerate() {
                if let Some((m, w)) = got {
                    mask[v] = m;
                    for (c, x) in cols.iter().zip(w) {
                        if let Some(c) = c {
                            rows[v][*c] = x;
                        }
                    }
                }
            }
        }
        // Lo que se ve: los pesos evaluados, con los segmentos de giro devueltos a su hueso.
        let twists = skeleton.twist_segments();
        let mut shown = vec![vec![0.0; bones.len()]; n];
        if let Some(skin) = skin.filter(|s| s.joints.len() == n) {
            for (v, row) in shown.iter_mut().enumerate() {
                for (j, w) in skin.influences(v) {
                    let b = if j < skeleton.bones.len() { j } else { twists.get(j - skeleton.bones.len()).map_or(0, |t| t.bone) };
                    if let Some(c) = deform.iter().position(|&d| d == b) {
                        row[c] += w as f64;
                    }
                }
            }
        }
        let segments = deform
            .iter()
            .map(|&b| (DVec3::from(skeleton.bones[b].head), DVec3::from(skeleton.bones[b].tail)))
            .collect();
        PaintSession { mesh, bones, rows, mask, shown, segments }
    }

    /// El hueso más cercano a `p` que no sea `skip`.
    fn nearest_other(&self, p: DVec3, skip: usize) -> Option<usize> {
        (0..self.segments.len()).filter(|&b| b != skip).min_by(|&a, &b| {
            let d = |i: usize| {
                let (h, t) = self.segments[i];
                let ab = t - h;
                let s = ((p - h).dot(ab) / ab.length_squared().max(1e-30)).clamp(0.0, 1.0);
                (p - (h + ab * s)).length()
            };
            d(a).total_cmp(&d(b))
        })
    }

    pub fn stroke(&mut self, brush: &Brush, bone: usize, tool: PaintTool) {
        if bone >= self.bones.len() {
            return;
        }
        for v in 0..self.mesh.positions.len() {
            let p = self.mesh.positions[v];
            let k = brush.falloff(p) * brush.strength.clamp(0.0, 1.0);
            if k <= 0.0 {
                continue;
            }
            if tool == PaintTool::Erase {
                // La máscara baja; lo que se ve vuelve hacia lo calculado
                // (que no se conoce aquí: se ve al evaluar).
                self.mask[v] *= 1.0 - k;
                continue;
            }
            // La primera vez, lo pintado parte de lo que se ve.
            if self.mask[v] < 1.0 {
                self.rows[v] = self.shown[v].clone();
                self.mask[v] = 1.0;
            }
            let fallback = self.nearest_other(p, bone);
            let row = &mut self.rows[v];
            let total: f64 = row.iter().sum();
            if total > 1e-12 {
                row.iter_mut().for_each(|w| *w /= total);
            } else {
                row[bone] = 1.0;
            }
            let old = row[bone];
            let new = match tool {
                PaintTool::Add => old + (1.0 - old) * k,
                _ => old * (1.0 - k),
            };
            let rest = 1.0 - old;
            if rest > 1e-9 {
                let scale = (1.0 - new) / rest;
                for (b, w) in row.iter_mut().enumerate() {
                    if b != bone {
                        *w *= scale;
                    }
                }
            } else if let Some(o) = fallback {
                // Era todo suyo: lo que suelta va al hueso más cercano.
                row[o] = 1.0 - new;
            } else {
                continue;
            }
            row[bone] = new;
            self.shown[v] = row.clone();
        }
    }

    pub fn result(&self) -> Option<WeightPaint> {
        crate::surface::paint_from(&self.mesh, &self.bones, &self.mask, &self.rows)
    }
}

/// Qué hace el pincel de la jaula.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CageTool {
    /// La separa más del objeto.
    Push,
    /// La acerca.
    Pull,
    /// Vuelve a la distancia de `bake`.
    Erase,
}

/// La jaula retocada mientras se pinta, sobre la malla del objeto.
pub struct CageSession {
    pub mesh: Mesh,
    pub offsets: Vec<f64>,
}

impl CageSession {
    pub fn new(mesh: Mesh, current: Option<&CageOffsets>) -> CageSession {
        let offsets = crate::surface::cage_offsets(&mesh, current);
        CageSession { mesh, offsets }
    }

    pub fn stroke(&mut self, brush: &Brush, tool: CageTool) {
        for (p, o) in self.mesh.positions.iter().zip(&mut self.offsets) {
            let k = brush.falloff(*p) * brush.strength.clamp(0.0, 1.0);
            match tool {
                CageTool::Push => *o += brush.radius * STEP * k,
                CageTool::Pull => *o -= brush.radius * STEP * k,
                CageTool::Erase => *o *= 1.0 - k * 0.5,
            }
        }
    }

    pub fn result(&self) -> Option<CageOffsets> {
        crate::surface::cage_from(&self.mesh, &self.offsets)
    }
}

/// El objeto cuyas ops hacen la malla de `name` (el de instance_of o él mismo).
fn source_index(doc: &Document, name: &str) -> Result<usize, String> {
    let i = doc.object_index(name).ok_or_else(|| format!("no existe el objeto '{name}'"))?;
    Ok(doc.objects[i].instance_of.as_deref().and_then(|s| doc.object_index(s)).unwrap_or(i))
}

/// La superficie en la que se esculpe y lo esculpido que ya tiene: la forma
/// `shape_key` sin lo suyo o, sin ella, la malla antes de la op `sculpt` final
/// (o la malla entera si no la hay: se añadirá una).
pub fn sculpt_start(doc: &Document, name: &str, shape_key: Option<&str>) -> Result<(Mesh, Option<Sculpt>), String> {
    let i = source_index(doc, name)?;
    let o = &doc.objects[i];
    match shape_key {
        Some(k) => {
            let key = o.shape_key(k).ok_or_else(|| format!("'{}' no tiene la forma clave '{k}'", o.name))?;
            Ok((crate::eval::shape_surface(doc, i, k)?, key.sculpt.clone()))
        }
        None => match o.ops.last() {
            Some(Op::Sculpt { surface, offsets }) => Ok((
                crate::eval::evaluate_in(doc, i, Some(o.ops.len() - 1))?,
                Some(Sculpt { surface: surface.clone(), offsets: offsets.clone() }),
            )),
            _ => Ok((crate::eval::evaluate_in(doc, i, None)?, None)),
        },
    }
}

/// Guarda lo esculpido donde lo leyó `sculpt_start` (None lo quita).
pub fn sculpt_store(doc: &mut Document, name: &str, shape_key: Option<&str>, result: Option<Sculpt>) -> Result<(), String> {
    let i = source_index(doc, name)?;
    let o = &mut doc.objects[i];
    match shape_key {
        Some(k) => {
            let key = o.shape_keys.iter_mut().find(|x| x.name == k).ok_or_else(|| format!("no existe la forma clave '{k}'"))?;
            key.sculpt = result;
        }
        None => {
            let last = matches!(o.ops.last(), Some(Op::Sculpt { .. }));
            match (result, last) {
                (Some(s), true) => *o.ops.last_mut().expect("hay una") = Op::Sculpt { surface: s.surface, offsets: s.offsets },
                (Some(s), false) => o.ops.push(Op::Sculpt { surface: s.surface, offsets: s.offsets }),
                (None, true) => {
                    o.ops.pop();
                }
                (None, false) => {}
            }
        }
    }
    Ok(())
}

/// La op `mask` pintada de la máscara `mask` que sigue el pincel: la última
/// con ese nombre entre las ops a mano del final (lo esculpido y las máscaras
/// pintadas); si no la hay, se añadirá una al final.
pub fn painted_mask_op(ops: &[Op], mask: &str) -> Option<usize> {
    for (i, op) in ops.iter().enumerate().rev() {
        match op {
            Op::Mask { name, paint: Some(_), .. } if name == mask => return Some(i),
            Op::Mask { paint: Some(_), .. } | Op::Sculpt { .. } => {}
            _ => return None,
        }
    }
    None
}

/// La máscara `mask` de `name` para pintarla: la malla antes de su op pintada
/// (o la del objeto, si aún no la tiene) y lo que ya lleva pintado.
pub fn mask_start(doc: &Document, name: &str, mask: &str) -> Result<MaskSession, String> {
    if mask.trim().is_empty() {
        return Err("Escribe el nombre de la máscara que se pinta".into());
    }
    let i = source_index(doc, name)?;
    let ops = &doc.objects[i].ops;
    let (mesh, current) = match painted_mask_op(ops, mask) {
        Some(k) => {
            let Op::Mask { paint, .. } = &ops[k] else { unreachable!() };
            (crate::eval::evaluate_in(doc, i, Some(k))?, paint.clone())
        }
        None => (crate::eval::evaluate_in(doc, i, None)?, None),
    };
    if mesh.find_mask(mask).is_none() && mesh.mask_names.len() >= crate::attrs::MAX_MASKS {
        return Err(format!(
            "'{name}' ya tiene {} máscaras ({}): pinta una de ellas",
            mesh.mask_names.len(),
            mesh.mask_names.join(", ")
        ));
    }
    Ok(MaskSession::new(mesh, mask, current.as_ref()))
}

/// Guarda la máscara pintada donde la leyó `mask_start` (None quita su op).
pub fn mask_store(doc: &mut Document, name: &str, mask: &str, result: Option<MaskPaint>) -> Result<(), String> {
    let i = source_index(doc, name)?;
    let ops = &mut doc.objects[i].ops;
    match (painted_mask_op(ops, mask), result) {
        (Some(k), Some(r)) => {
            if let Op::Mask { paint, .. } = &mut ops[k] {
                *paint = Some(r);
            }
        }
        (Some(k), None) => {
            ops.remove(k);
        }
        (None, Some(r)) => ops.push(Op::Mask {
            name: mask.to_string(),
            value: 1.0,
            to: None,
            axis: modeleasy_core::Axis::Y,
            falloff: None,
            field: None,
            select: Selection::default(),
            paint: Some(r),
        }),
        (None, None) => {}
    }
    Ok(())
}

/// La malla en que se pintan los pesos (sin formas clave), el esqueleto y los pesos evaluados.
pub fn paint_start(doc: &Document, scene: &EvaluatedScene, name: &str) -> Result<PaintSession, String> {
    let i = source_index(doc, name)?;
    let sk = doc.objects[i].skeleton.as_ref().ok_or_else(|| format!("'{name}' no tiene skeleton"))?;
    let e = scene.objects.iter().find(|e| e.index == i).ok_or("la escena no está evaluada")?;
    Ok(PaintSession::new((**e.basis()).clone(), sk, e.skin.as_deref()))
}

pub fn paint_store(doc: &mut Document, name: &str, result: Option<WeightPaint>) -> Result<(), String> {
    let i = source_index(doc, name)?;
    let sk = doc.objects[i].skeleton.as_mut().ok_or_else(|| format!("'{name}' no tiene skeleton"))?;
    sk.paint = result;
    Ok(())
}

pub fn cage_start(doc: &Document, scene: &EvaluatedScene, name: &str) -> Result<CageSession, String> {
    let i = source_index(doc, name)?;
    let bake = doc.objects[i].bake.as_ref().filter(|b| !b.from.is_empty());
    let bake = bake.ok_or_else(|| format!("'{name}' no hornea desde otros objetos (bake con from)"))?;
    if bake.cage_object().is_some() {
        return Err(format!("la jaula de '{name}' es el objeto '{}': muévelo a él", bake.cage));
    }
    let e = scene.objects.iter().find(|e| e.index == i).ok_or("la escena no está evaluada")?;
    Ok(CageSession::new((*e.mesh).clone(), bake.cage_offsets.as_ref()))
}

pub fn cage_store(doc: &mut Document, name: &str, result: Option<CageOffsets>) -> Result<(), String> {
    let i = source_index(doc, name)?;
    let bake = doc.objects[i].bake.as_mut().ok_or_else(|| format!("'{name}' no tiene bake"))?;
    bake.cage_offsets = result;
    Ok(())
}

/// El punto de la superficie más cercano a `p`.
fn closest_on(mesh: &Mesh, p: DVec3) -> Option<DVec3> {
    let mut best: Option<(f64, DVec3)> = None;
    for f in 0..mesh.faces.len() {
        for t in mesh.face_triangles(f) {
            let tri = t.map(|v| mesh.positions[v as usize]);
            let w = crate::skin::closest_on_triangle(p, tri);
            let q = tri[0] * w[0] + tri[1] * w[1] + tri[2] * w[2];
            let d = (q - p).length_squared();
            if best.is_none_or(|(e, _)| d < e) {
                best = Some((d, q));
            }
        }
    }
    best.map(|(_, q)| q)
}

/// Aplica unos toques de pincel (MCP) al objeto `name` de `doc`, evaluado en
/// `scene`. Devuelve un resumen.
pub fn apply(doc: &mut Document, scene: &EvaluatedScene, name: &str, e: &BrushEdit) -> Result<String, String> {
    if !(e.radius > 0.0 && e.radius.is_finite()) {
        return Err("brush: radius debe ser positivo".into());
    }
    if !(0.0..=1.0).contains(&e.strength) {
        return Err("brush: strength va de 0 a 1".into());
    }
    if e.strokes.is_empty() {
        return Err("brush: strokes está vacío".into());
    }
    let bad_tool = |ok: &str| Err(format!("brush: tool '{}' no vale con edit {:?}; usa {ok}", e.tool, e.edit));
    let brushes = |mesh: &Mesh| -> Vec<Brush> {
        e.strokes
            .iter()
            .filter_map(|p| closest_on(mesh, DVec3::from(*p)))
            .map(|center| Brush { center, radius: e.radius, strength: e.strength })
            .collect()
    };
    let (touched, what) = match e.edit {
        BrushTarget::Sculpt => {
            let tool = match e.tool.as_str() {
                "inflate" => SculptTool::Inflate,
                "deflate" => SculptTool::Deflate,
                "smooth" => SculptTool::Smooth,
                "erase" => SculptTool::Erase,
                _ => return bad_tool("inflate, deflate, smooth o erase"),
            };
            let (input, current) = sculpt_start(doc, name, e.shape_key.as_deref())?;
            let mut s = SculptSession::new(input, current.as_ref());
            let before = s.offsets.clone();
            for b in brushes(&s.input) {
                s.stroke(&b, tool);
            }
            let touched = s.offsets.iter().zip(&before).filter(|(a, b)| (**a - **b).length() > 1e-9).count();
            let result = s.result();
            let what = match (&e.shape_key, &result) {
                (Some(k), _) => format!("forma '{k}' esculpida"),
                (None, Some(r)) => format!("op sculpt ({})", r.surface.summary()),
                (None, None) => "sin nada esculpido".into(),
            };
            sculpt_store(doc, name, e.shape_key.as_deref(), result)?;
            (touched, what)
        }
        BrushTarget::Weights => {
            let tool = match e.tool.as_str() {
                "add" => PaintTool::Add,
                "subtract" => PaintTool::Subtract,
                "erase" => PaintTool::Erase,
                _ => return bad_tool("add, subtract o erase"),
            };
            let mut s = paint_start(doc, scene, name)?;
            let bone = e.bone.as_deref().ok_or("brush: weights necesita bone")?;
            let b = s.bones.iter().position(|x| x == bone).ok_or_else(|| {
                format!("brush: '{bone}' no es un hueso que deforme; huesos: {}", s.bones.join(", "))
            })?;
            let before = (s.rows.clone(), s.mask.clone());
            for br in brushes(&s.mesh) {
                s.stroke(&br, b, tool);
            }
            let touched = (0..s.mask.len()).filter(|&v| s.mask[v] != before.1[v] || s.rows[v] != before.0[v]).count();
            let result = s.result();
            let what = result.as_ref().map_or("sin pesos pintados".into(), |p| format!("pesos pintados ({})", p.surface.summary()));
            paint_store(doc, name, result)?;
            (touched, what)
        }
        BrushTarget::Cage => {
            let tool = match e.tool.as_str() {
                "push" => CageTool::Push,
                "pull" => CageTool::Pull,
                "erase" => CageTool::Erase,
                _ => return bad_tool("push, pull o erase"),
            };
            let mut s = cage_start(doc, scene, name)?;
            let before = s.offsets.clone();
            for b in brushes(&s.mesh) {
                s.stroke(&b, tool);
            }
            let touched = s.offsets.iter().zip(&before).filter(|(a, b)| (**a - **b).abs() > 1e-9).count();
            let result = s.result();
            let what = result.as_ref().map_or("sin retoques en la jaula".into(), |c| format!("jaula retocada ({})", c.surface.summary()));
            cage_store(doc, name, result)?;
            (touched, what)
        }
        BrushTarget::Mask => {
            let tool = match e.tool.as_str() {
                "add" => MaskTool::Add,
                "subtract" => MaskTool::Subtract,
                "smooth" => MaskTool::Smooth,
                "erase" => MaskTool::Erase,
                _ => return bad_tool("add, subtract, smooth o erase"),
            };
            let mask = e.mask.as_deref().ok_or("brush: mask necesita el nombre de la máscara (mask)")?;
            let mut s = mask_start(doc, name, mask)?;
            let before = s.deltas.clone();
            for b in brushes(&s.mesh) {
                s.stroke(&b, tool);
            }
            let touched = s.deltas.iter().zip(&before).filter(|(a, b)| (**a - **b).abs() > 1e-9).count();
            let result = s.result();
            let what = result.as_ref().map_or(format!("máscara '{mask}' sin pintar"), |p| {
                format!("máscara '{mask}' pintada ({})", p.surface.summary())
            });
            mask_store(doc, name, mask, result)?;
            (touched, what)
        }
    };
    Ok(format!("Pincel: {} toques, {touched} vértices cambiados; {what}", e.strokes.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::evaluate;
    use modeleasy_core::Document;

    #[test]
    fn sculpt_brush_inflates_grabs_and_erases() {
        let mesh = crate::eval::evaluate_ops(
            &serde_json::from_str::<Vec<modeleasy_core::Op>>(r#"[{"op": "plane", "segments": [10, 10]}]"#).unwrap(),
        )
        .unwrap();
        let mut s = SculptSession::new(mesh.clone(), None);
        let brush = Brush { center: DVec3::ZERO, radius: 0.3, strength: 1.0 };
        for _ in 0..10 {
            s.stroke(&brush, SculptTool::Inflate);
        }
        let top = (0..mesh.positions.len()).map(|v| s.shaped(v).y).fold(f64::MIN, f64::max);
        // El centro sube con el bulto y se aleja del pincel: algo menos de 10 pasos.
        assert!(top > 0.3 * STEP * 9.0 && top <= 0.3 * STEP * 10.0 + 1e-9, "{top}");
        let saved = s.result().unwrap();
        // Una sesión nueva parte de lo guardado.
        let again = SculptSession::new(mesh.clone(), Some(&saved));
        for (a, b) in again.offsets.iter().zip(&s.offsets) {
            assert!((*a - *b).length() < 1e-6);
        }
        let mut g = again;
        g.begin_grab();
        g.grab(&Brush { center: DVec3::new(0.0, top, 0.0), ..brush }, DVec3::X * 0.1);
        g.grab(&Brush { center: DVec3::new(0.0, top, 0.0), ..brush }, DVec3::X * 0.2);
        let moved = (0..mesh.positions.len()).map(|v| g.offsets[v].x).fold(f64::MIN, f64::max);
        assert!((moved - 0.2).abs() < 1e-6, "{moved}");
        for _ in 0..200 {
            g.stroke(&Brush { radius: 1.0, ..brush }, SculptTool::Erase);
        }
        assert!(g.result().is_none());
    }

    #[test]
    fn painted_weights_override_the_computed_ones() {
        let json = r#"{"name": "x", "objects": [{"name": "barra",
            "ops": [{"op": "cube", "size": [0.2, 2, 0.2], "center": [0, 1, 0], "segments": [1, 8, 1]}],
            "skeleton": {"bones": [{"name": "abajo", "head": [0, 0, 0], "tail": [0, 1, 0]},
                                   {"name": "arriba", "parent": "abajo", "head": [0, 1, 0], "tail": [0, 2, 0]}]}}]}"#;
        let mut doc = Document::from_json(json).unwrap();
        let scene = evaluate(&doc).unwrap();
        let o = &scene.objects[0];
        let sk = doc.objects[0].skeleton.clone().unwrap();
        let mut s = PaintSession::new((*o.mesh).clone(), &sk, o.skin.as_deref());
        // Toda la parte de arriba (y > 1.4) a 'abajo'.
        for v in 0..s.mesh.positions.len() {
            let p = s.mesh.positions[v];
            if p.y > 1.4 {
                for _ in 0..30 {
                    s.stroke(&Brush { center: p, radius: 0.05, strength: 1.0 }, 0, PaintTool::Add);
                }
            }
        }
        let paint = s.result().unwrap();
        paint.validate().unwrap();
        doc.objects[0].skeleton.as_mut().unwrap().paint = Some(paint);
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let painted = evaluate(&doc).unwrap();
        let skin = painted.objects[0].skin.clone().unwrap();
        assert!(skin.painted > 0);
        let rest = o.skin.clone().unwrap();
        for (v, p) in painted.objects[0].mesh.positions.iter().enumerate() {
            let top = |s: &Skin| s.influences(v).find(|e| e.0 == 1).map_or(0.0, |e| e.1);
            if p.y > 1.4 {
                assert!(top(&skin) < 0.02, "{p}: {}", top(&skin));
            } else if p.y < 0.6 {
                assert!((top(&skin) - top(&rest)).abs() < 1e-6, "{p}");
            }
        }
        // Solo se guardan las columnas que pesan: 'arriba' ya no pesa en nada pintado.
        // Renombrar el hueso lo lleva a lo pintado; quitarlo lo deja sin efecto (y lo avisa).
        doc.rename_bone("barra", "abajo", "base").unwrap();
        assert_eq!(doc.objects[0].skeleton.as_ref().unwrap().paint.as_ref().unwrap().bones, ["base"]);
        let scene = evaluate(&doc).unwrap();
        let report = crate::report::edits_report(&doc, &scene, "barra").unwrap();
        assert!(report.contains("pesos pintados (base)") && !report.contains('!'), "{report}");
        doc.objects[0].skeleton.as_mut().unwrap().bones[0].deform = false;
        let scene = evaluate(&doc).unwrap();
        let report = crate::report::edits_report(&doc, &scene, "barra").unwrap();
        assert!(report.contains("no existen o no deforman: base"), "{report}");
    }

    #[test]
    fn mask_brush_paints_on_top_of_the_mask_and_survives_new_ops() {
        let json = r#"{"name": "x", "objects": [{"name": "suelo",
            "ops": [{"op": "plane", "size": [2, 2], "segments": [16, 16]},
                    {"op": "mask", "name": "musgo", "value": 0.5, "select": {"max": [0, null, null]}}]}]}"#;
        let mut doc = Document::from_json(json).unwrap();
        let mask_at = |doc: &Document, p: DVec3| {
            let scene = evaluate(doc).unwrap();
            let m = &scene.objects[0].mesh;
            let c = m.find_mask("musgo").unwrap();
            let v = (0..m.positions.len()).min_by(|&a, &b| (m.positions[a] - p).length().total_cmp(&(m.positions[b] - p).length())).unwrap();
            m.vertex_mask(c)[v]
        };
        // Añadir en x = 0.5 (fuera de lo marcado) y quitar en x = -0.5 (en el 0.5).
        let mut s = mask_start(&doc, "suelo", "musgo").unwrap();
        for _ in 0..20 {
            s.stroke(&Brush { center: DVec3::new(0.5, 0.0, 0.0), radius: 0.3, strength: 1.0 }, MaskTool::Add);
            s.stroke(&Brush { center: DVec3::new(-0.5, 0.0, 0.0), radius: 0.3, strength: 1.0 }, MaskTool::Subtract);
        }
        mask_store(&mut doc, "suelo", "musgo", s.result()).unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        assert!(matches!(doc.objects[0].ops.last(), Some(Op::Mask { paint: Some(_), .. })));
        assert!((mask_at(&doc, DVec3::new(0.5, 0.0, 0.0)) - 1.0).abs() < 1e-6);
        assert!(mask_at(&doc, DVec3::new(-0.5, 0.0, 0.0)) < 1e-6);
        assert!((mask_at(&doc, DVec3::new(-0.9, 0.0, 0.9)) - 0.5).abs() < 1e-6);
        assert!(mask_at(&doc, DVec3::new(0.9, 0.0, 0.9)).abs() < 1e-6);

        // Otro trazo sigue en la misma op (también tras un sculpt), parte de lo
        // guardado y lo que suaviza no pasa de 0..1.
        let (input, _) = sculpt_start(&doc, "suelo", None).unwrap();
        let mut sc = SculptSession::new(input, None);
        sc.stroke(&Brush { center: DVec3::new(0.0, 0.0, 0.8), radius: 0.2, strength: 1.0 }, SculptTool::Inflate);
        sculpt_store(&mut doc, "suelo", None, sc.result()).unwrap();
        let mut s = mask_start(&doc, "suelo", "musgo").unwrap();
        let v = (0..s.mesh.positions.len()).find(|&v| (s.mesh.positions[v] - DVec3::new(0.5, 0.0, 0.0)).length() < 1e-9).unwrap();
        assert!((s.value(v) - 1.0).abs() < 1e-6);
        s.stroke(&Brush { center: DVec3::ZERO, radius: 0.8, strength: 1.0 }, MaskTool::Smooth);
        assert!((0..s.mesh.positions.len()).all(|v| (0.0..=1.0).contains(&s.value(v))));
        mask_store(&mut doc, "suelo", "musgo", s.result()).unwrap();
        let painted = doc.objects[0].ops.iter().filter(|o| matches!(o, Op::Mask { paint: Some(_), .. })).count();
        assert_eq!((painted, doc.objects[0].ops.len()), (1, 4));

        // Subdividir antes de lo pintado: los vértices nuevos lo interpolan.
        doc.objects[0].ops.insert(1, serde_json::from_str(r#"{"op": "subdivide", "smooth": false}"#).unwrap());
        assert!(mask_at(&doc, DVec3::new(0.5, 0.0, 0.0)) > 0.9);
        let scene = evaluate(&doc).unwrap();
        let report = crate::report::edits_report(&doc, &scene, "suelo").unwrap();
        assert!(report.contains("máscara 'musgo' pintada (op 3") && !report.contains('!'), "{report}");

        // Borrarlo todo quita la op.
        let mut s = mask_start(&doc, "suelo", "musgo").unwrap();
        for _ in 0..60 {
            s.stroke(&Brush { center: DVec3::ZERO, radius: 3.0, strength: 1.0 }, MaskTool::Erase);
        }
        mask_store(&mut doc, "suelo", "musgo", s.result()).unwrap();
        assert!(!doc.objects[0].ops.iter().any(|o| matches!(o, Op::Mask { paint: Some(_), .. })));
        // Con paint, la op va sola.
        let mut bad = doc.clone();
        bad.objects[0].ops.push(
            serde_json::from_str(r#"{"op": "mask", "name": "m", "to": 1, "paint": {"surface": {"points": [], "triangles": []}, "values": []}}"#)
                .unwrap(),
        );
        assert!(bad.validate().iter().any(|e| e.contains("va sola")), "{:?}", bad.validate());
    }

    #[test]
    fn cage_brush_round_trips() {
        let mesh = crate::eval::evaluate_ops(
            &serde_json::from_str::<Vec<modeleasy_core::Op>>(r#"[{"op": "cube", "segments": [4, 4, 4]}]"#).unwrap(),
        )
        .unwrap();
        let mut c = CageSession::new(mesh.clone(), None);
        c.stroke(&Brush { center: DVec3::new(0.0, 0.5, 0.0), radius: 0.3, strength: 1.0 }, CageTool::Push);
        let r = c.result().unwrap();
        let again = CageSession::new(mesh, Some(&r));
        let max = again.offsets.iter().copied().fold(f64::MIN, f64::max);
        assert!((max - 0.3 * STEP).abs() < 1e-6, "{max}");
    }
}
