//! Ejecuta las operaciones de cada objeto y calcula las transformaciones.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::DMat4;
use modeleasy_core::{Document, Object, Op};

use crate::mesh::Mesh;
use crate::ops;
use crate::primitives;
use crate::select::{select_mask, select_required};
use crate::subdivide::{crease_edges, subdivide};

/// Coloca una primitiva (rotación y centro), le pone la etiqueta extra y la añade.
fn place(
    mesh: &mut Mesh,
    mut part: Mesh,
    center: [f64; 3],
    rotation: [f64; 3],
    tag: &Option<String>,
) -> Result<(), String> {
    if center.iter().chain(&rotation).any(|x| !x.is_finite()) {
        return Err("center o rotation no finitos".into());
    }
    if let Some(t) = tag {
        if t.trim().is_empty() {
            return Err("tag no puede estar vacía".into());
        }
        let id = part.tag_id(t);
        for f in &mut part.faces {
            f.add_tag(id);
        }
    }
    part.transform(modeleasy_core::trs_matrix(center, rotation, [1.0; 3]));
    mesh.append(&part);
    Ok(())
}

/// Da la malla de otro objeto (herramienta de boolean con object) ya colocada
/// en el espacio local del objeto que se evalúa.
pub type Tools<'a> = &'a dyn Fn(&str) -> Result<Mesh, String>;

fn no_tools(name: &str) -> Result<Mesh, String> {
    Err(format!("boolean con object '{name}' necesita la escena entera"))
}

/// Lo que una op puede necesitar de fuera de su objeto.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// Mallas de otros objetos (boolean con object, ao con objects).
    pub tools: Tools<'a>,
    /// Carpeta de la escena, para las rutas relativas de import.
    pub base_dir: Option<&'a Path>,
}

impl Context<'static> {
    /// Sin escena: sin otros objetos y con rutas relativas a la carpeta actual.
    pub fn alone() -> Context<'static> {
        Context { tools: &no_tools, base_dir: None }
    }
}

/// Aplica una operación a la malla (sin acceso a otros objetos).
pub fn apply_op(mesh: &mut Mesh, op: &Op) -> Result<(), String> {
    apply_op_with(mesh, op, Context::alone())
}

/// Aplica una operación a la malla; `ctx` resuelve los object de boolean y
/// las rutas de import.
pub fn apply_op_with(mesh: &mut Mesh, op: &Op, ctx: Context) -> Result<(), String> {
    let tools = ctx.tools;
    match op {
        Op::Cube { size, center, rotation, segments, tag } => {
            place(mesh, primitives::cube(*size, *segments)?, *center, *rotation, tag)
        }
        Op::Plane { size, center, rotation, segments, tag } => {
            place(mesh, primitives::plane(*size, *segments)?, *center, *rotation, tag)
        }
        Op::Cylinder { radius, radius_top, height, segments, caps, center, rotation, tag } => place(
            mesh,
            primitives::cylinder(*radius, *radius_top, *height, *segments, *caps)?,
            *center,
            *rotation,
            tag,
        ),
        Op::Sphere { radius, segments, rings, center, rotation, tag } => {
            place(mesh, primitives::sphere(*radius, *segments, *rings)?, *center, *rotation, tag)
        }
        Op::Torus { radius, tube, segments, tube_segments, center, rotation, tag } => place(
            mesh,
            primitives::torus(*radius, *tube, *segments, *tube_segments)?,
            *center,
            *rotation,
            tag,
        ),
        Op::Prism { points, height, center, rotation, tag } => {
            place(mesh, primitives::prism(points, *height)?, *center, *rotation, tag)
        }
        Op::Lathe { points, segments, caps, center, rotation, tag } => place(
            mesh,
            primitives::revolve(points, *segments, false, *caps, Some("side"))?,
            *center,
            *rotation,
            tag,
        ),
        Op::Sweep {
            path,
            points,
            radius,
            sides,
            smooth,
            segments,
            corner_radius,
            closed,
            caps,
            twist,
            taper,
            center,
            rotation,
            tag,
        } => place(
            mesh,
            crate::curves::sweep(
                path,
                points,
                *radius,
                *sides,
                *smooth,
                *segments,
                *corner_radius,
                *closed,
                *caps,
                *twist,
                *taper,
            )?,
            *center,
            *rotation,
            tag,
        ),
        Op::Import {
            path,
            object,
            merge,
            quads,
            scale,
            materials,
            on_conflict: _,
            morphs,
            center,
            rotation,
            tag,
        } => place(
            mesh,
            crate::import::import_mesh(
                path,
                object.as_deref(),
                crate::import::Shape { merge: *merge, quads: *quads },
                *scale,
                materials,
                morphs,
                ctx.base_dir,
            )?,
            *center,
            *rotation,
            tag,
        ),
        Op::Loft { sections, smooth, segments, caps, center, rotation, tag } => {
            place(mesh, crate::curves::loft(sections, *smooth, *segments, *caps)?, *center, *rotation, tag)
        }
        Op::Translate { offset, falloff, select } => {
            let mask = select_required(mesh, select)?;
            ops::translate(mesh, &mask, *offset, *falloff)
        }
        Op::Rotate { degrees, pivot, falloff, select } => {
            let mask = select_required(mesh, select)?;
            ops::rotate(mesh, &mask, *degrees, *pivot, *falloff)
        }
        Op::Scale { factor, pivot, falloff, select } => {
            let mask = select_required(mesh, select)?;
            ops::scale(mesh, &mask, *factor, *pivot, *falloff)
        }
        Op::Extrude { distance, direction, individual, tag, side_tag, select } => {
            let mask = select_required(mesh, select)?;
            ops::extrude(mesh, &mask, *distance, *direction, *individual, tag.as_deref(), side_tag.as_deref())
        }
        Op::Inset { amount, depth, individual, tag, side_tag, select } => {
            let mask = select_required(mesh, select)?;
            ops::inset(mesh, &mask, *amount, *depth, *individual, tag.as_deref(), side_tag.as_deref())
        }
        Op::Bevel { amount, width_mode, segments, angle, tag, select } => {
            require_geometry(mesh)?;
            if let Some(a) = angle {
                if !(0.0..=180.0).contains(a) {
                    return Err("angle va de 0 a 180 grados".into());
                }
            }
            let mask = if select.is_all() { None } else { Some(select_required(mesh, select)?) };
            let angle = if mask.is_none() { Some(angle.unwrap_or(30.0)) } else { *angle };
            let edges = crate::bevel::bevel_edges(mesh, mask.as_deref(), angle);
            crate::bevel::bevel(mesh, &edges, *amount, *width_mode, *segments, tag.as_deref())
        }
        Op::Subdivide { levels, smooth, crease, crease_angle, sharpness } => {
            require_geometry(mesh)?;
            if let Some(a) = crease_angle {
                if !(0.0..=180.0).contains(a) {
                    return Err("crease_angle va de 0 a 180 grados".into());
                }
            }
            let sharpness = match sharpness {
                Some(s) if !(*s > 0.0 && s.is_finite()) => {
                    return Err("sharpness debe ser mayor que 0".into())
                }
                Some(s) => *s,
                None => f64::INFINITY,
            };
            let mask = match crease {
                Some(sel) => Some(select_required(mesh, sel)?),
                None => None,
            };
            let creases = crease_edges(mesh, mask.as_deref(), *crease_angle, sharpness);
            subdivide(mesh, *levels, *smooth, creases)
        }
        Op::Bisect { origin, normal, keep, fill, tag } => {
            require_geometry(mesh)?;
            ops::bisect(mesh, *origin, *normal, *keep, *fill, tag.as_deref())
        }
        Op::Boolean { operation, tag, object, max_aspect, select } => {
            let mask = match object {
                Some(name) => {
                    if !select.is_all() {
                        return Err("usa object o select, no los dos".into());
                    }
                    require_geometry(mesh)?;
                    let tool = tools(name)?;
                    if tool.is_empty() {
                        return Err(format!("'{name}' no tiene malla"));
                    }
                    let before = mesh.faces.len();
                    mesh.append(&tool);
                    (0..mesh.faces.len()).map(|f| f >= before).collect()
                }
                None => select_required(mesh, select)?,
            };
            crate::boolean::boolean(mesh, &mask, *operation, tag.as_deref(), *max_aspect)
        }
        Op::Mirror { axis, origin, bisect, select } => {
            let mask = select_required(mesh, select)?;
            ops::mirror(mesh, &mask, axis.index(), *origin, *bisect)
        }
        Op::Array { count, offset, rotation, pivot, merge, select } => {
            let mask = select_required(mesh, select)?;
            ops::array(mesh, &mask, *count, *offset, *rotation, *pivot, *merge)
        }
        Op::Solidify { thickness } => {
            require_geometry(mesh)?;
            ops::solidify(mesh, *thickness)
        }
        Op::Smooth { iterations, factor, select } => {
            let mask = select_required(mesh, select)?;
            ops::smooth(mesh, &mask, *iterations, *factor)
        }
        Op::Simplify { ratio, triangles, error, attributes, select } => {
            require_geometry(mesh)?;
            let mask = select_required(mesh, select)?;
            crate::simplify::simplify_op(mesh, &mask, *ratio, *triangles, *error, *attributes)
        }
        Op::Merge { distance } => {
            require_geometry(mesh)?;
            if !(*distance > 0.0 && distance.is_finite()) {
                return Err("distance debe ser mayor que 0".into());
            }
            mesh.weld(*distance);
            Ok(())
        }
        Op::Delete { select } => {
            if select.is_all() {
                return Err("delete necesita una selección (no borra todo)".into());
            }
            let mask = select_required(mesh, select)?;
            ops::delete(mesh, &mask);
            Ok(())
        }
        Op::Flip { select } => {
            let mask = select_required(mesh, select)?;
            ops::flip(mesh, &mask);
            Ok(())
        }
        Op::Tag { name, remove, select } => {
            let mask = select_required(mesh, select)?;
            ops::tag(mesh, &mask, name, *remove)
        }
        Op::Uv { mode, axis, size, fit, rotation, offset, angle, margin, select } => {
            let mask = select_required(mesh, select)?;
            if *mode == modeleasy_core::UvMode::Unwrap {
                crate::uv::unwrap(mesh, &mask, *angle, *margin).map(|_| ())
            } else {
                let opts = crate::uv::Projection {
                    mode: *mode,
                    axis: axis.index(),
                    size: *size,
                    fit: *fit,
                    rotation: *rotation,
                    offset: *offset,
                };
                crate::uv::project(mesh, &mask, opts)
            }
        }
        Op::Paint { color, to, axis, jitter, select } => {
            let mask = select_required(mesh, select)?;
            ops::paint(mesh, &mask, *color, *to, axis.index(), *jitter)
        }
        Op::Ao { distance, samples, strength, objects, texture, select } => {
            let mask = select_required(mesh, select)?;
            let mut others = Mesh::new();
            for name in objects {
                others.append(&tools(name)?);
            }
            if *texture {
                // Se hornea con el objeto (`Object::baking`): aquí solo se comprueba.
                return ops::check_ao(*distance, *samples, *strength);
            }
            ops::ambient_occlusion(mesh, &mask, *distance, *samples, *strength, &others)
        }
        Op::Material { name, select } => {
            let mask = select_required(mesh, select)?;
            ops::material(mesh, &mask, name);
            Ok(())
        }
    }
}

fn require_geometry(mesh: &Mesh) -> Result<(), String> {
    if mesh.is_empty() {
        Err("la malla está vacía: empieza con una primitiva".into())
    } else {
        Ok(())
    }
}

/// Límite de seguridad para que una operación no deje la máquina sin memoria.
const MAX_FACES: usize = 4_000_000;

/// Ejecuta todas las operaciones de un objeto suelto (sin booleanas con object).
pub fn evaluate_object(obj: &Object) -> Result<Mesh, String> {
    evaluate_ops(&obj.ops)
}

pub fn evaluate_ops(list: &[Op]) -> Result<Mesh, String> {
    evaluate_ops_with(list, Context::alone())
}

/// Malla del objeto `index` de la escena hasta su op `upto` (sin incluirla;
/// None = todas), evaluando también los objetos que usa como herramienta.
pub fn evaluate_in(doc: &Document, index: usize, upto: Option<usize>) -> Result<Mesh, String> {
    if doc.evaluation_order().is_none() {
        return Err("las referencias entre objetos forman un ciclo".into());
    }
    let o = &doc.objects[index];
    if let Some(source) = o.instance_of.as_deref().and_then(|s| doc.object_index(s)) {
        return evaluate_in(doc, source, upto);
    }
    let resolve = |name: &str| -> Result<Mesh, String> {
        let j = doc.object_index(name).ok_or_else(|| format!("no existe el objeto '{name}'"))?;
        let mesh = evaluate_in(doc, j, None).map_err(|e| format!("herramienta '{name}': {e}"))?;
        Ok(tool_in_local(doc, index, j, &mesh))
    };
    let ops = &o.ops[..upto.unwrap_or(o.ops.len()).min(o.ops.len())];
    evaluate_ops_with(ops, Context { tools: &resolve, base_dir: doc.base_dir.as_deref() })
}

/// La malla del objeto `tool` llevada al espacio local del objeto `host`.
fn tool_in_local(doc: &Document, host: usize, tool: usize, mesh: &Mesh) -> Mesh {
    let (host_world, _) = doc.world_matrix(host);
    let (tool_world, _) = doc.world_matrix(tool);
    let mut out = mesh.clone();
    out.transform(host_world.inverse() * tool_world);
    out
}

pub fn evaluate_ops_with(list: &[Op], ctx: Context) -> Result<Mesh, String> {
    let mut mesh = Mesh::new();
    for (i, op) in list.iter().enumerate() {
        apply_op_with(&mut mesh, op, ctx).map_err(|e| format!("op {i} ({}): {e}", op.name()))?;
        if mesh.faces.len() > MAX_FACES {
            return Err(format!("op {i} ({}): la malla supera {MAX_FACES} caras", op.name()));
        }
    }
    Ok(mesh)
}

/// Resultado de evaluar las operaciones de un objeto suelto hasta la
/// `upto`-ésima (sin incluirla). Con booleanas de object, usa `evaluate_in`.
pub fn evaluate_prefix(obj: &Object, upto: usize) -> Result<Mesh, String> {
    evaluate_ops(&obj.ops[..upto.min(obj.ops.len())])
}

/// Huella de lo que determina la malla de un objeto con booleanas de object:
/// sus ops, su posición y, de cada herramienta, su posición y su huella.
fn fingerprint(doc: &Document, i: usize, depth: usize) -> String {
    let o = &doc.objects[i];
    let mut out = serde_json::to_string(&o.ops).unwrap_or_default();
    if depth > doc.objects.len() {
        return out;
    }
    let tools: Vec<usize> =
        o.ops.iter().flat_map(Op::object_refs).filter_map(|n| doc.object_index(n)).collect();
    if !tools.is_empty() {
        out += &format!("@{:?}", doc.world_matrix(i).0.to_cols_array());
        for j in tools {
            let src = doc.objects[j].instance_of.as_deref().and_then(|s| doc.object_index(s)).unwrap_or(j);
            out +=
                &format!("|{:?}{}", doc.world_matrix(j).0.to_cols_array(), fingerprint(doc, src, depth + 1));
        }
    }
    out
}

/// Máscara de una selección sobre la malla final de un objeto.
pub fn mask_for(mesh: &Mesh, sel: &modeleasy_core::Selection) -> Vec<bool> {
    select_mask(mesh, sel)
}

#[derive(Clone, Debug)]
pub struct EvaluatedObject {
    /// Índice en `Document::objects`.
    pub index: usize,
    pub name: String,
    pub mesh: Arc<Mesh>,
    /// Índice del objeto cuyas operaciones crearon la malla (él mismo o el de instance_of).
    pub mesh_source: usize,
    pub world: DMat4,
    /// Visible él y todos sus padres.
    pub visible: bool,
    pub smooth_angle: Option<f64>,
    pub material: Option<String>,
    /// Pesos de los vértices si el objeto tiene esqueleto.
    pub skin: Option<Arc<crate::skin::Skin>>,
    /// En una escena posada (`anim::pose_scene`), las matrices de skinning
    /// que deformaron `mesh` (para llevar a la pose sus LOD).
    pub skinning: Option<Arc<Vec<DMat4>>>,
    /// Formas clave de la malla; `mesh` es su mezcla con los pesos en reposo.
    pub shapes: Option<Arc<crate::shape::Shapes>>,
}

impl EvaluatedObject {
    /// La malla sin formas clave (la que exporta el `.glb` y la que pesan los huesos).
    pub fn basis(&self) -> &Arc<Mesh> {
        self.shapes.as_ref().map_or(&self.mesh, |s| &s.basis)
    }
}

#[derive(Clone, Debug, Default)]
pub struct EvaluatedScene {
    pub objects: Vec<EvaluatedObject>,
    /// Versión de cada archivo importado cuando se evaluó (para rehacer las
    /// mallas que los importan si cambian).
    pub imports: HashMap<PathBuf, Option<crate::import::Stamp>>,
}

impl EvaluatedScene {
    pub fn get(&self, name: &str) -> Option<&EvaluatedObject> {
        self.objects.iter().find(|o| o.name == name)
    }

    /// Caja de la escena visible en coordenadas del mundo.
    pub fn world_bbox(&self) -> Option<(glam::DVec3, glam::DVec3)> {
        let mut out: Option<(glam::DVec3, glam::DVec3)> = None;
        for o in self.objects.iter().filter(|o| o.visible) {
            for f in &o.mesh.faces {
                for &v in &f.verts {
                    let p = o.world.transform_point3(o.mesh.positions[v as usize]);
                    out = Some(match out {
                        None => (p, p),
                        Some((lo, hi)) => (lo.min(p), hi.max(p)),
                    });
                }
            }
        }
        out
    }
}

/// Evalúa la escena entera. Devuelve todos los errores juntos.
pub fn evaluate(doc: &Document) -> Result<EvaluatedScene, String> {
    evaluate_reusing(doc, None)
}

/// Como `evaluate`, pero reutiliza las mallas de una evaluación anterior cuyos
/// objetos tengan exactamente las mismas ops: mover, girar o cambiar el material
/// de un objeto no rehace ninguna malla.
pub fn evaluate_reusing(
    doc: &Document,
    previous: Option<(&Document, &EvaluatedScene)>,
) -> Result<EvaluatedScene, String> {
    let problems = doc.validate();
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    // Versiones de los archivos importados antes de leerlos: si cambian a
    // mitad, la próxima evaluación los vuelve a leer.
    let imports: HashMap<PathBuf, Option<crate::import::Stamp>> = crate::import::scene_files(doc)
        .into_iter()
        .map(|p| {
            let s = crate::import::file_stamp(&p);
            (p, s)
        })
        .collect();
    // Malla y formas clave de una evaluación anterior que siguen valiendo.
    type Reused = (Arc<Mesh>, Option<Arc<crate::shape::Shapes>>);
    let reusable = |i: usize, o: &Object| -> Option<Reused> {
        let (old_doc, old_scene) = previous?;
        let old_i = old_doc.object_index(&o.name)?;
        let old = &old_doc.objects[old_i];
        if old.instance_of.is_some()
            || old.ops != o.ops
            || old_doc.base_dir != doc.base_dir
            || !crate::shape::same_but_weights(&old.shape_keys, &o.shape_keys)
        {
            return None;
        }
        let unchanged = |path: &str| {
            let p = doc.asset_path(path);
            old_scene.imports.get(&p).is_some_and(|s| s.is_some() && Some(s) == imports.get(&p))
        };
        if !o.ops.iter().all(|op| match op {
            Op::Import { path, .. } => unchanged(path),
            _ => true,
        }) {
            return None;
        }
        // Con booleanas de object, la malla depende también de dónde están él y sus herramientas.
        if o.ops.iter().any(|op| !op.object_refs().is_empty())
            && fingerprint(old_doc, old_i, 0) != fingerprint(doc, i, 0)
        {
            return None;
        }
        let e = old_scene.get(&o.name).filter(|e| e.mesh_source == e.index)?;
        match &e.shapes {
            // Solo cambian los pesos en reposo: las mismas formas, otra mezcla.
            Some(s) if old.shape_keys != o.shape_keys => {
                let s = crate::shape::with_weights(s, &o.shape_keys);
                Some((s.rest(), Some(Arc::new(s))))
            }
            _ => Some((e.mesh.clone(), e.shapes.clone())),
        }
    };
    let mut errors = Vec::new();
    let mut meshes: Vec<Option<Arc<Mesh>>> = vec![None; doc.objects.len()];
    let mut shapes: Vec<Option<Arc<crate::shape::Shapes>>> = vec![None; doc.objects.len()];
    // Cada objeto después de los que usa como herramienta.
    let order = doc.evaluation_order().ok_or("las referencias entre objetos forman un ciclo")?;
    for i in order {
        let o = &doc.objects[i];
        if o.instance_of.is_none() {
            if let Some((mesh, s)) = reusable(i, o) {
                meshes[i] = Some(mesh);
                shapes[i] = s;
                continue;
            }
            let resolve = |name: &str| -> Result<Mesh, String> {
                let j = doc.object_index(name).ok_or_else(|| format!("no existe el objeto '{name}'"))?;
                let src =
                    doc.objects[j].instance_of.as_deref().and_then(|s| doc.object_index(s)).unwrap_or(j);
                let mesh =
                    meshes[src].as_ref().ok_or_else(|| format!("la herramienta '{name}' tiene errores"))?;
                Ok(tool_in_local(doc, i, j, mesh))
            };
            let ctx = Context { tools: &resolve, base_dir: doc.base_dir.as_deref() };
            let result = evaluate_ops_with(&o.ops, ctx).and_then(|m| {
                let m = Arc::new(m);
                if o.shape_keys.is_empty() {
                    return Ok((m, None));
                }
                let s = crate::shape::compute(&o.shape_keys, &o.ops, m, ctx)?;
                Ok((s.rest(), Some(Arc::new(s))))
            });
            match result {
                Ok((m, s)) => {
                    meshes[i] = Some(m);
                    shapes[i] = s;
                }
                Err(e) => errors.push(format!("objeto '{}': {e}", o.name)),
            }
        }
    }
    // Los horneados no se calculan aquí (son caros), pero se comprueba que se puedan hacer.
    if errors.is_empty() {
        for (i, o) in doc.objects.iter().enumerate() {
            if o.baking().is_some() {
                if let Err(e) = crate::bake::check(doc, &|j| meshes[j].clone(), i) {
                    errors.push(format!("objeto '{}': {e}", o.name));
                }
            }
        }
    }
    // Pesos de los esqueletos (se reutilizan si no cambian la malla ni los huesos).
    let mut skins: Vec<Option<Arc<crate::skin::Skin>>> = vec![None; doc.objects.len()];
    if errors.is_empty() {
        for (i, o) in doc.objects.iter().enumerate() {
            let (Some(sk), Some(mesh)) = (&o.skeleton, &meshes[i]) else {
                continue;
            };
            // Los huesos pesan la malla sin formas clave.
            let mesh = shapes[i].as_ref().map_or(mesh, |s| &s.basis);
            let old = previous.and_then(|(old_doc, old_scene)| {
                let prev = old_doc.object(&o.name)?;
                let e = old_scene.get(&o.name)?;
                (prev.skeleton.as_ref().is_some_and(|p| p.same_weights(sk)) && Arc::ptr_eq(e.basis(), mesh))
                    .then(|| e.skin.clone())
                    .flatten()
            });
            let compute = || {
                // Los pesos del archivo, si los usa.
                let imported = (sk.weights == modeleasy_core::WeightMode::Imported)
                    .then(|| crate::import::source_weights(doc, i))
                    .flatten();
                crate::skin::compute_with(mesh, sk, imported.as_ref()).map(Arc::new)
            };
            match old.map(Ok).unwrap_or_else(compute) {
                Ok(skin) => skins[i] = Some(skin),
                Err(e) => errors.push(format!("objeto '{}': skeleton: {e}", o.name)),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }

    let mut out = EvaluatedScene { imports, ..EvaluatedScene::default() };
    for (i, o) in doc.objects.iter().enumerate() {
        let source = match &o.instance_of {
            Some(s) => doc.object_index(s).expect("validado"),
            None => i,
        };
        let (world, visible) = doc.world_matrix(i);
        let src = &doc.objects[source];
        out.objects.push(EvaluatedObject {
            index: i,
            name: o.name.clone(),
            mesh: meshes[source].clone().expect("evaluada"),
            mesh_source: source,
            world,
            visible,
            smooth_angle: o.smooth_angle.or(src.smooth_angle),
            material: o.material.clone().or_else(|| src.material.clone()),
            skin: skins[source].clone(),
            skinning: None,
            shapes: shapes[source].clone(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn table_from_ops() {
        let json = r##"{
            "name": "mesa",
            "materials": [{"name": "madera", "color": "#8b5a2b"}],
            "objects": [
                {"name": "mesa", "material": "madera", "ops": [
                    {"op": "cube", "size": [1.2, 0.05, 0.8], "center": [0, 0.725, 0], "tag": "tablero"},
                    {"op": "cylinder", "radius": 0.03, "height": 0.7, "segments": 8, "center": [0.5, 0.35, 0.3], "tag": "pata"},
                    {"op": "mirror", "axis": "x", "select": "pata"},
                    {"op": "mirror", "axis": "z", "select": "pata"}
                ]},
                {"name": "copia", "instance_of": "mesa", "position": [2, 0, 0], "parent": "mesa"}
            ]
        }"##;
        let doc = Document::from_json(json).unwrap();
        let scene = evaluate(&doc).unwrap();
        let mesa = scene.get("mesa").unwrap();
        let r = analyze(&mesa.mesh);
        assert_eq!(r.components, 5, "{r:?}");
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        let (lo, hi) = r.bbox.unwrap();
        assert!(lo.y.abs() < 1e-9 && (hi.y - 0.75).abs() < 1e-9);
        let copia = scene.get("copia").unwrap();
        assert_eq!(copia.mesh_source, 0);
        assert!((copia.world.w_axis.x - 2.0).abs() < 1e-12);
        assert_eq!(copia.material.as_deref(), Some("madera"));
    }

    #[test]
    fn uv_and_color_survive_later_ops() {
        let ops: Vec<Op> = serde_json::from_str(
            r##"[{"op": "cube", "size": [2, 1, 1]},
                {"op": "cube", "size": [0.3, 2, 0.3], "center": [0.5, 0, 0], "tag": "broca"},
                {"op": "uv"},
                {"op": "paint", "color": "#ff0000", "to": "#0000ff", "axis": "x"},
                {"op": "inset", "amount": 0.1, "select": {"tags": ["front"], "not_tags": ["broca"]}},
                {"op": "boolean", "operation": "difference", "select": "broca"},
                {"op": "subdivide", "smooth": false},
                {"op": "bisect", "origin": [0.2, 0, 0], "normal": [1, 0, 0]},
                {"op": "mirror", "axis": "x"},
                {"op": "array", "count": 2, "offset": [0, 0, 3]},
                {"op": "flip", "select": "top"},
                {"op": "flip", "select": "top"},
                {"op": "merge"}]"##,
        )
        .unwrap();
        let m = evaluate_ops(&ops).unwrap();
        let missing = m.faces.iter().filter(|f| f.uvs().is_none() || f.colors().is_none()).count();
        assert_eq!(missing, 0, "{missing} de {} caras perdieron UV o color", m.faces.len());
        let st = crate::uv::uv_stats(&m).unwrap();
        // La proyección de caja no deforma, aunque las caras se hayan partido;
        // la mitad que copia mirror lleva la UV reflejada (como en Blender).
        assert!((st.stretch - 1.0).abs() < 1e-6 && st.mirrored * 2 == st.faces, "{st:?}");
        assert!(analyze(&m).issues().is_empty(), "{:?}", analyze(&m).issues());
    }

    #[test]
    fn boolean_with_another_object() {
        let mut doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "muro", "position": [1, 0, 0], "ops": [
                    {"op": "cube", "size": [2, 2, 0.2], "center": [0, 1, 0]},
                    {"op": "boolean", "operation": "difference", "object": "hueco", "tag": "jamba"}]},
                {"name": "marco", "parent": "muro", "ops": [{"op": "cube", "size": [0.8, 1.2, 0.4]}]},
                {"name": "hueco", "instance_of": "marco", "parent": "muro", "position": [0, 0.8, 0], "visible": false}]}"#,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let muro = scene.get("muro").unwrap();
        let r = analyze(&muro.mesh);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        // El hueco (0.8 × 1.2 × 0.2 m) se resta del muro: queda abierto por
        // delante y por detrás, pero cerrado.
        let v = r.volume.unwrap();
        assert!((v - (0.8 - 0.8 * 1.2 * 0.2)).abs() < 1e-9, "{v}");
        assert!(muro.mesh.find_tag("jamba").is_some());
        // Mover la herramienta rehace el muro; mover otro objeto, no.
        let old = doc.clone();
        doc.objects[2].position = [0.3, 0.8, 0.0];
        let moved = evaluate_reusing(&doc, Some((&old, &scene))).unwrap();
        assert!(!Arc::ptr_eq(&scene.get("muro").unwrap().mesh, &moved.get("muro").unwrap().mesh));
        let again = evaluate_reusing(&doc, Some((&doc.clone(), &moved))).unwrap();
        assert!(Arc::ptr_eq(&moved.get("muro").unwrap().mesh, &again.get("muro").unwrap().mesh));
        // Un ciclo se rechaza; renombrar la herramienta sigue la referencia.
        let mut cyc = doc.clone();
        cyc.objects[1].ops.push(
            serde_json::from_str(r#"{"op": "boolean", "operation": "union", "object": "muro"}"#).unwrap(),
        );
        assert!(evaluate(&cyc).unwrap_err().contains("ciclo"));
        doc.rename_object("marco", "molde").unwrap();
        assert!(doc.remove_object("hueco", false).is_err());
        assert_eq!(
            evaluate_in(&doc, 0, None).unwrap().faces.len(),
            moved.get("muro").unwrap().mesh.faces.len()
        );
    }

    #[test]
    fn ao_sees_other_objects() {
        // Un cubo apoyado en un suelo que es otro objeto: con objects, su base
        // se oscurece; la tapa, no.
        let doc = |objects: &str| {
            Document::from_json(&format!(
                r#"{{"name": "x", "objects": [
                    {{"name": "caja", "position": [0, 0.5, 0], "ops": [
                        {{"op": "cube", "segments": [2, 2, 2]}},
                        {{"op": "ao", "distance": 0.5, "objects": {objects}}}]}},
                    {{"name": "suelo", "ops": [{{"op": "plane", "size": [4, 4]}}]}}]}}"#
            ))
            .unwrap()
        };
        let darkness = |doc: &Document, y: f64| -> f32 {
            let scene = evaluate(doc).unwrap();
            let m = &scene.get("caja").unwrap().mesh;
            let mut sum = 0.0;
            for f in &m.faces {
                for (k, &v) in f.verts.iter().enumerate() {
                    if (m.positions[v as usize].y - y).abs() < 1e-9 {
                        sum += 1.0 - f.color[k][0];
                    }
                }
            }
            sum
        };
        let (alone, floor) = (doc("[]"), doc(r#"["suelo"]"#));
        assert!(darkness(&floor, -0.5) > darkness(&alone, -0.5) + 1.0);
        assert!((darkness(&floor, 0.5) - darkness(&alone, 0.5)).abs() < 1e-6);
        // Referencias: validar, renombrar y no dejar borrar.
        let mut d = floor.clone();
        d.rename_object("suelo", "piso").unwrap();
        assert!(matches!(&d.objects[0].ops[1], Op::Ao { objects, .. } if objects == &["piso"]));
        assert!(d.remove_object("piso", false).is_err());
        let mut bad = floor.clone();
        bad.objects[0].ops[1] = serde_json::from_str(r#"{"op": "ao", "objects": ["nadie"]}"#).unwrap();
        assert!(evaluate(&bad).unwrap_err().contains("nadie"));
    }

    #[test]
    fn reuses_meshes_with_identical_ops() {
        let mut doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "a", "ops": [{"op": "cube"}]},
                {"name": "b", "ops": [{"op": "sphere"}]},
                {"name": "c", "instance_of": "a"}]}"#,
        )
        .unwrap();
        let first = evaluate(&doc).unwrap();
        let old = doc.clone();
        doc.objects[0].position = [1.0, 0.0, 0.0];
        doc.objects[1].ops.push(serde_json::from_str(r#"{"op":"subdivide"}"#).unwrap());
        let second = evaluate_reusing(&doc, Some((&old, &first))).unwrap();
        let a = (&first.get("a").unwrap().mesh, &second.get("a").unwrap().mesh);
        assert!(Arc::ptr_eq(a.0, a.1), "la malla de 'a' debería reutilizarse");
        assert!(Arc::ptr_eq(a.1, &second.get("c").unwrap().mesh));
        let b = (&first.get("b").unwrap().mesh, &second.get("b").unwrap().mesh);
        assert!(!Arc::ptr_eq(b.0, b.1));
        assert!(b.1.faces.len() > b.0.faces.len());
        assert!((second.get("a").unwrap().world.w_axis.x - 1.0).abs() < 1e-12);
    }

    #[test]
    fn errors_name_the_op() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [{"name": "a", "ops": [
                {"op": "cube"}, {"op": "extrude", "distance": 1, "select": "techo"}]}]}"#,
        )
        .unwrap();
        let err = evaluate(&doc).unwrap_err();
        assert!(err.contains("op 1 (extrude)"), "{err}");
        assert!(err.contains("techo"), "{err}");
        assert!(err.contains("top(1)"), "{err}");
    }

    #[test]
    fn apply_scale_keeps_everything_in_place() {
        let mut doc = Document::from_json(
            r#"{"name": "t", "objects": [
                {"name": "mesa", "position": [1, 0, 0], "rotation": [0, 30, 0], "scale": [2, 1, 3],
                 "pivot": [0, 0.1, 0], "ops": [{"op": "cube", "center": [0.2, 0.5, 0]}]},
                {"name": "vaso", "parent": "mesa", "position": [0.3, 1, 0.1], "scale": [0.5, 1, 1],
                 "ops": [{"op": "cylinder", "radius": 0.1, "height": 0.2}]}],
             "animations": [{"name": "a", "tracks": [{"object": "vaso", "position": [[0, [0.3, 1, 0.1]], [1, [0, 1, 0]]]}]}]}"#,
        )
        .unwrap();
        let boxes = |doc: &Document| {
            let scene = crate::evaluate(doc).unwrap();
            let posed = crate::anim::pose_scene(doc, &scene, doc.animation("a"), 0.5);
            ["mesa", "vaso"].map(|n| crate::report::world_bbox(&posed, n).unwrap())
        };
        let before = boxes(&doc);
        let note = doc.apply_scale("mesa").unwrap();
        assert!(note.contains("vaso"), "{note}");
        assert_eq!(doc.objects[0].scale, [1.0; 3]);
        assert_eq!(doc.objects[1].scale, [1.0, 1.0, 3.0]);
        assert_eq!(doc.objects[0].pivot, Some(modeleasy_core::Pivot::Point([0.0, 0.1, 0.0])));
        for (a, b) in before.iter().zip(boxes(&doc)) {
            assert!((a.0 - b.0).abs().max((a.1 - b.1).abs()).max_element() < 1e-9, "{a:?} {b:?}");
        }
        // No uniforme con un hijo girado: no sería igual.
        doc.objects[0].scale = [1.0, 2.0, 1.0];
        doc.objects[1].rotation = [0.0, 45.0, 0.0];
        assert!(doc.apply_scale("mesa").unwrap_err().contains("girado"));
    }
}
