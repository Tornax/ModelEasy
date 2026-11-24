//! Ejecuta las operaciones de cada objeto y calcula las transformaciones.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::DMat4;
use modeleasy_core::{Document, Object, Op};

use crate::cache::{self, Key};
use crate::mesh::Mesh;
use crate::ops;
use crate::primitives;
use crate::select::{select_mask, select_required, vertex_mask};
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

/// En qué espacio da `Tools` la malla de otro objeto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolSpace {
    /// Colocada en el espacio local del objeto que se evalúa (boolean, ao).
    Placed,
    /// En el suyo, sin su transformación, y con su material en las caras
    /// que no tienen uno (las copias de scatter).
    Own,
}

impl ToolSpace {
    /// El espacio en que lee `op` los objetos de `Op::object_refs`.
    pub fn of(op: &Op) -> ToolSpace {
        match op {
            Op::Scatter { .. } => ToolSpace::Own,
            _ => ToolSpace::Placed,
        }
    }
}

/// Da la malla de otro objeto (herramienta de boolean con object, copias de
/// scatter) en el espacio pedido.
pub type Tools<'a> = &'a dyn Fn(&str, ToolSpace) -> Result<Mesh, String>;

/// Clave en la caché (`crate::cache`) de la malla de otro objeto como la da
/// `Tools`; None si no se sabe (la op no se guarda).
pub type ToolKeys<'a> = &'a dyn Fn(&str, ToolSpace) -> Option<Key>;

fn no_tools(name: &str, _: ToolSpace) -> Result<Mesh, String> {
    Err(format!("la op con object '{name}' necesita la escena entera"))
}

fn no_keys(_: &str, _: ToolSpace) -> Option<Key> {
    None
}

/// Lo que una op puede necesitar de fuera de su objeto.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// Mallas de otros objetos (boolean con object, ao con objects).
    pub tools: Tools<'a>,
    /// Claves de esas mallas en la caché.
    pub tool_keys: ToolKeys<'a>,
    /// Carpeta de la escena, para las rutas relativas de import.
    pub base_dir: Option<&'a Path>,
}

impl Context<'static> {
    /// Sin escena: sin otros objetos y con rutas relativas a la carpeta actual.
    pub fn alone() -> Context<'static> {
        Context { tools: &no_tools, tool_keys: &no_keys, base_dir: None }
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
    if !understands_holes(op) {
        mesh.split_holes();
    }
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
        Op::Translate { offset, falloff, mask: weight, select } => {
            let mask = select_required(mesh, select)?;
            let weight = weight.as_deref().map(|m| vertex_mask(mesh, m)).transpose()?;
            ops::translate(mesh, &mask, *offset, *falloff, weight.as_deref())
        }
        Op::Rotate { degrees, pivot, falloff, mask: weight, select } => {
            let mask = select_required(mesh, select)?;
            let weight = weight.as_deref().map(|m| vertex_mask(mesh, m)).transpose()?;
            ops::rotate(mesh, &mask, *degrees, *pivot, *falloff, weight.as_deref())
        }
        Op::Scale { factor, pivot, falloff, mask: weight, select } => {
            let mask = select_required(mesh, select)?;
            let weight = weight.as_deref().map(|m| vertex_mask(mesh, m)).transpose()?;
            ops::scale(mesh, &mask, *factor, *pivot, *falloff, weight.as_deref())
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
        Op::Boolean { operation, tag, object, select, .. } => {
            let mask = match object {
                Some(name) => {
                    if !select.is_all() {
                        return Err("usa object o select, no los dos".into());
                    }
                    require_geometry(mesh)?;
                    let tool = tools(name, ToolSpace::Placed)?;
                    if tool.is_empty() {
                        return Err(format!("'{name}' no tiene malla"));
                    }
                    let before = mesh.faces.len();
                    mesh.append(&tool);
                    (0..mesh.faces.len()).map(|f| f >= before).collect()
                }
                None => select_required(mesh, select)?,
            };
            crate::boolean::boolean(mesh, &mask, *operation, tag.as_deref())
        }
        Op::Mirror { axis, origin, bisect, select } => {
            let mask = select_required(mesh, select)?;
            ops::mirror(mesh, &mask, axis.index(), *origin, *bisect)
        }
        Op::Array { count, offset, rotation, pivot, merge, select } => {
            let mask = select_required(mesh, select)?;
            ops::array(mesh, &mask, *count, *offset, *rotation, *pivot, *merge)
        }
        Op::Scatter { object, count, density, weight, spacing, seed, align, rotation, scale, tag, select } => {
            let mask = select_required(mesh, select)?;
            let source = tools(object, ToolSpace::Own)?;
            let params = crate::scatter::Params {
                object,
                count: *count,
                density: *density,
                weight: weight.as_ref(),
                spacing: *spacing,
                seed: *seed,
                align: *align,
                rotation: rotation.as_ref(),
                scale: scale.as_ref(),
                tag: tag.as_deref(),
            };
            crate::scatter::scatter(mesh, &mask, &source, &params).map(|_| ())
        }
        Op::Solidify { thickness } => {
            require_geometry(mesh)?;
            ops::solidify(mesh, *thickness)
        }
        Op::Smooth { iterations, factor, mask: weight, select } => {
            let mask = select_required(mesh, select)?;
            let weight = weight.as_deref().map(|m| vertex_mask(mesh, m)).transpose()?;
            ops::smooth(mesh, &mask, *iterations, *factor, weight.as_deref())
        }
        Op::Displace { by, select } => {
            let mask = select_required(mesh, select)?;
            ops::displace(mesh, &mask, by)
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
        Op::Paint { color, to, axis, jitter, field, select } => {
            let mask = select_required(mesh, select)?;
            ops::paint(mesh, &mask, *color, *to, axis.index(), *jitter, field.as_ref())
        }
        Op::Ao { distance, samples, strength, objects, texture, select } => {
            let mask = select_required(mesh, select)?;
            let mut others = Mesh::new();
            for name in objects {
                others.append(&tools(name, ToolSpace::Placed)?);
            }
            if *texture {
                // Se hornea con el objeto (`Object::baking`): aquí solo se comprueba.
                return ops::check_ao(*distance, *samples, *strength);
            }
            ops::ambient_occlusion(mesh, &mask, *distance, *samples, *strength, &others)
        }
        Op::Shade { angle, sharp, select } => {
            let mask = select_required(mesh, select)?;
            ops::shade(mesh, &mask, *angle, *sharp)
        }
        Op::Material { name, select } => {
            let mask = select_required(mesh, select)?;
            ops::material(mesh, &mask, name);
            Ok(())
        }
        Op::Mask { name, value, to, axis, falloff, field, select, paint } => {
            if name.trim().is_empty() {
                return Err("la máscara necesita un nombre".into());
            }
            if let Some(p) = paint {
                return crate::surface::paint_mask(mesh, name, p);
            }
            let mask = select_required(mesh, select)?;
            ops::mask(mesh, &mask, name, *value, *to, axis.index(), *falloff, field.as_ref())
        }
        Op::Sculpt { surface, offsets } => {
            crate::surface::sculpt(mesh, surface, offsets);
            Ok(())
        }
        Op::Plugin { name, params, select } => crate::plugin::apply(mesh, name, params, select, ctx),
    }
}

/// La op trabaja con caras con agujeros (`Face::holes`); a las demás se les
/// parten antes en polígonos convexos (`Mesh::split_holes`). Las de un
/// plugin lo deciden cada una (un programa recibe la malla sin agujeros).
fn understands_holes(op: &Op) -> bool {
    !matches!(
        op,
        Op::Inset { .. }
            | Op::Bevel { .. }
            | Op::Subdivide { .. }
            | Op::Bisect { .. }
            | Op::Simplify { .. }
            | Op::Uv { mode: modeleasy_core::UvMode::Unwrap, .. }
    )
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
    let index = mesh_source(doc, index);
    let o = &doc.objects[index];
    let ops = &o.ops[..upto.unwrap_or(o.ops.len()).min(o.ops.len())];
    with_scene_context(doc, index, |ctx| evaluate_ops_with(ops, ctx))
}

/// La forma clave `key` del objeto `index` entera (peso 1) sin lo esculpido
/// a mano en ella: la superficie en la que se esculpe.
pub fn shape_surface(doc: &Document, index: usize, key: &str) -> Result<Mesh, String> {
    let index = mesh_source(doc, index);
    let o = &doc.objects[index];
    let k = o.shape_keys.iter().find(|k| k.name == key).ok_or_else(|| format!("no existe la forma clave '{key}'"))?;
    let plain = modeleasy_core::ShapeKey { sculpt: None, ..k.clone() };
    with_scene_context(doc, index, |ctx| {
        let basis = run(&o.ops, ctx, &[])?.0;
        Ok(crate::shape::compute(&[plain], &o.ops, basis, ctx)?.morph(&[1.0]))
    })
}

/// El objeto cuyas ops hacen la malla de `i` (el de instance_of o él mismo).
fn mesh_source(doc: &Document, i: usize) -> usize {
    doc.objects[i].instance_of.as_deref().and_then(|s| doc.object_index(s)).unwrap_or(i)
}

/// Llama a `f` con el contexto de las ops del objeto `host`, que evalúa cada
/// herramienta entera (con la caché, las que no han cambiado salen de ella).
fn with_scene_context<T>(doc: &Document, host: usize, f: impl FnOnce(Context) -> T) -> T {
    let tools = |name: &str, space: ToolSpace| -> Result<Mesh, String> {
        let j = doc.object_index(name).ok_or_else(|| format!("no existe el objeto '{name}'"))?;
        let mesh = object_mesh(doc, j).map_err(|e| format!("herramienta '{name}': {e}"))?;
        Ok(tool_in(doc, host, j, &mesh, space))
    };
    let keys = |name: &str, space: ToolSpace| -> Option<Key> {
        let j = doc.object_index(name)?;
        Some(tool_key(doc, host, j, object_key(doc, j, 0)?, space))
    };
    f(Context { tools: &tools, tool_keys: &keys, base_dir: doc.base_dir.as_deref() })
}

/// La malla de un objeto como la ven las booleanas de otro: sus ops y, si
/// tiene formas clave, mezcladas con los pesos en reposo.
fn object_mesh(doc: &Document, i: usize) -> Result<Arc<Mesh>, String> {
    let i = mesh_source(doc, i);
    let o = &doc.objects[i];
    with_scene_context(doc, i, |ctx| {
        let mesh = run(&o.ops, ctx, &[])?.0;
        if o.shape_keys.is_empty() {
            return Ok(mesh);
        }
        Ok(crate::shape::compute(&o.shape_keys, &o.ops, mesh, ctx)?.rest())
    })
}

/// Clave de la malla de `object_mesh` (None si alguna op no la tiene).
fn object_key(doc: &Document, i: usize, depth: usize) -> Option<Key> {
    if depth > doc.objects.len() {
        return None;
    }
    let i = mesh_source(doc, i);
    let o = &doc.objects[i];
    let keys = |name: &str, space: ToolSpace| -> Option<Key> {
        let j = doc.object_index(name)?;
        Some(tool_key(doc, i, j, object_key(doc, j, depth + 1)?, space))
    };
    let ctx = Context { tools: &no_tools, tool_keys: &keys, base_dir: doc.base_dir.as_deref() };
    with_shapes(ops_key(&o.ops, ctx)?, &o.shape_keys)
}

/// La clave de la malla de un objeto con sus formas clave en reposo.
fn with_shapes(key: Key, shapes: &[modeleasy_core::ShapeKey]) -> Option<Key> {
    if shapes.is_empty() {
        return Some(key);
    }
    Some(cache::key_of((key, serde_json::to_string(shapes).ok()?)))
}

/// La clave de la herramienta `tool` (con clave `key`) como la da `tool_in`.
fn tool_key(doc: &Document, host: usize, tool: usize, key: Key, space: ToolSpace) -> Key {
    match space {
        ToolSpace::Placed => {
            let m = doc.world_matrix(host).0.inverse() * doc.world_matrix(tool).0;
            cache::key_of((key, m.to_cols_array().map(f64::to_bits)))
        }
        ToolSpace::Own => cache::key_of((key, "own", doc.objects[tool].material.clone())),
    }
}

/// La malla del objeto `tool` para el objeto `host`: llevada a su espacio
/// local o en el suyo con su material (`ToolSpace`).
fn tool_in(doc: &Document, host: usize, tool: usize, mesh: &Mesh, space: ToolSpace) -> Mesh {
    let mut out = mesh.clone();
    match space {
        ToolSpace::Placed => {
            let (host_world, _) = doc.world_matrix(host);
            let (tool_world, _) = doc.world_matrix(tool);
            out.transform(host_world.inverse() * tool_world);
        }
        ToolSpace::Own => {
            if let Some(m) = &doc.objects[tool].material {
                let id = out.material_id(m);
                for f in out.faces.iter_mut().filter(|f| f.material.is_none()) {
                    f.material = Some(id);
                }
            }
        }
    }
    out
}

/// Clave del estado que deja `op` aplicada al estado `prev`: la op y lo que
/// lee de fuera. None si eso no tiene clave (no se guarda en la caché).
pub fn op_key(prev: Key, op: &Op, ctx: Context) -> Option<Key> {
    let mut parts = vec![serde_json::to_string(op).ok()?];
    for name in op.object_refs() {
        parts.push(format!("{name}={}", (ctx.tool_keys)(name, ToolSpace::of(op))?));
    }
    if let Op::Import { path, .. } = op {
        let p = crate::import::resolve(ctx.base_dir, path);
        let stamp = crate::import::file_stamp(&p)?;
        parts.push(format!("{}@{}", p.display(), cache::key_of(stamp)));
    }
    if let Op::Plugin { name, params, .. } = op {
        let stamp = crate::plugin::stamp(ctx.base_dir, name, params)?;
        parts.push(format!("plugin@{}", cache::key_of(stamp)));
    }
    Some(cache::key_of((prev, parts)))
}

/// Clave de la malla que dan todas las ops de `list`.
pub fn ops_key(list: &[Op], ctx: Context) -> Option<Key> {
    list.iter().try_fold(cache::EMPTY, |k, op| op_key(k, op, ctx))
}

/// Trabajo tras el que se guarda un estado intermedio en la caché.
const SNAPSHOT: std::time::Duration = std::time::Duration::from_millis(10);

/// Evalúa `list` desde el estado más avanzado que haya en la caché y guarda
/// en ella el resultado, los estados de `keep` (la malla antes de esas ops) y
/// uno cada `SNAPSHOT` de trabajo. Devuelve también la clave del resultado.
fn run(list: &[Op], ctx: Context, keep: &[usize]) -> Result<(Arc<Mesh>, Option<Key>), String> {
    let mut keys: Vec<Option<Key>> = vec![Some(cache::EMPTY)];
    if cache::enabled() {
        for op in list {
            let k = keys.last().copied().flatten().and_then(|p| op_key(p, op, ctx));
            keys.push(k);
        }
    } else {
        keys.resize(list.len() + 1, None);
    }
    let found = (0..=list.len()).rev().find_map(|k| Some((k, cache::get(keys[k]?)?)));
    let (start, mesh) = found.unwrap_or_else(|| (0, Arc::new(Mesh::new())));
    if start == list.len() {
        return Ok((mesh, keys[start]));
    }
    let mut mesh = Arc::unwrap_or_clone(mesh);
    let mut since = std::time::Instant::now();
    for (i, op) in list.iter().enumerate().skip(start) {
        apply_op_with(&mut mesh, op, ctx).map_err(|e| format!("op {i} ({}): {e}", op.name()))?;
        if mesh.faces.len() > MAX_FACES {
            return Err(format!("op {i} ({}): la malla supera {MAX_FACES} caras", op.name()));
        }
        let state = i + 1;
        if let Some(k) = keys[state].filter(|_| state < list.len()) {
            if keep.contains(&state) || since.elapsed() >= SNAPSHOT {
                cache::put(k, Arc::new(mesh.clone()));
                since = std::time::Instant::now();
            }
        }
    }
    let mesh = Arc::new(mesh);
    if let Some(k) = keys[list.len()] {
        cache::put(k, mesh.clone());
    }
    Ok((mesh, keys[list.len()]))
}

pub fn evaluate_ops_with(list: &[Op], ctx: Context) -> Result<Mesh, String> {
    run(list, ctx, &[]).map(|(m, _)| Arc::unwrap_or_clone(m))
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
    /// Versión de los archivos de cada op plugin (por su JSON) cuando se evaluó.
    pub plugins: HashMap<String, Option<crate::import::Stamp>>,
}

impl EvaluatedScene {
    pub fn get(&self, name: &str) -> Option<&EvaluatedObject> {
        self.objects.iter().find(|o| o.name == name)
    }

    /// El objeto `Document::objects[index]` (en `evaluate_meshes` puede faltar).
    pub fn at(&self, index: usize) -> Option<&EvaluatedObject> {
        match self.objects.get(index) {
            Some(o) if o.index == index => Some(o),
            _ => self.objects.iter().find(|o| o.index == index),
        }
    }

    /// Caja de la escena visible en coordenadas del mundo.
    pub fn world_bbox(&self) -> Option<(glam::DVec3, glam::DVec3)> {
        let mut out: Option<(glam::DVec3, glam::DVec3)> = None;
        for o in self.objects.iter().filter(|o| o.visible) {
            for f in &o.mesh.faces {
                for v in f.all_verts() {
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
    evaluate_with(doc, previous, None)
}

/// Solo las mallas de los objetos `wanted` y de los que usan (herramientas,
/// instance_of), sin pesos de esqueletos ni comprobar los horneados: un error
/// en otro objeto no impide nada. `EvaluatedScene::objects` lleva solo esos.
pub fn evaluate_meshes(doc: &Document, wanted: &[usize]) -> Result<EvaluatedScene, String> {
    let mut needed = vec![false; doc.objects.len()];
    let mut stack = wanted.to_vec();
    while let Some(i) = stack.pop() {
        if !std::mem::replace(&mut needed[i], true) {
            stack.extend(doc.mesh_dependencies(i));
        }
    }
    evaluate_with(doc, None, Some(&needed))
}

fn evaluate_with(
    doc: &Document,
    previous: Option<(&Document, &EvaluatedScene)>,
    needed: Option<&[bool]>,
) -> Result<EvaluatedScene, String> {
    let wanted = |i: usize| needed.is_none_or(|n| n[i]);
    let mut problems = doc.validate();
    if problems.is_empty() && needed.is_none() {
        problems = crate::import::clip_problems(doc);
    }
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
    let plugins = crate::plugin::scene_stamps(doc);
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
        let same_plugin = |op: &Op| {
            let line = op.to_line();
            old_scene.plugins.get(&line).is_some_and(|s| s.is_some() && Some(s) == plugins.get(&line))
        };
        let shape_ops = o.shape_keys.iter().flat_map(|k| &k.ops);
        if !o.ops.iter().chain(shape_ops).all(|op| match op {
            Op::Import { path, .. } => unchanged(path),
            Op::Plugin { .. } => same_plugin(op),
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
    // Clave en la caché de la malla de cada objeto (para las que lo usan de herramienta).
    let mut keys: Vec<Option<Key>> = vec![None; doc.objects.len()];
    // Cada objeto después de los que usa como herramienta.
    let order = doc.evaluation_order().ok_or("las referencias entre objetos forman un ciclo")?;
    for i in order.into_iter().filter(|&i| wanted(i)) {
        let o = &doc.objects[i];
        if o.instance_of.is_some() {
            continue;
        }
        let resolve = |name: &str, space: ToolSpace| -> Result<Mesh, String> {
            let j = doc.object_index(name).ok_or_else(|| format!("no existe el objeto '{name}'"))?;
            let mesh = meshes[mesh_source(doc, j)]
                .as_ref()
                .ok_or_else(|| format!("la herramienta '{name}' tiene errores"))?;
            Ok(tool_in(doc, i, j, mesh, space))
        };
        let tool_keys = |name: &str, space: ToolSpace| -> Option<Key> {
            let j = doc.object_index(name)?;
            Some(tool_key(doc, i, j, keys[mesh_source(doc, j)]?, space))
        };
        let ctx = Context { tools: &resolve, tool_keys: &tool_keys, base_dir: doc.base_dir.as_deref() };
        if let Some((mesh, s)) = reusable(i, o) {
            let key = ops_key(&o.ops, ctx).and_then(|k| with_shapes(k, &o.shape_keys));
            meshes[i] = Some(mesh);
            shapes[i] = s;
            keys[i] = key;
            continue;
        }
        // Las formas clave con params rehacen desde la primera op que cambian.
        let keep: Vec<usize> =
            o.shape_keys.iter().filter_map(|k| k.params.iter().map(|c| c.op).min()).collect();
        let result = run(&o.ops, ctx, &keep).and_then(|(m, key)| {
            let key = key.and_then(|k| with_shapes(k, &o.shape_keys));
            if o.shape_keys.is_empty() {
                return Ok((m, None, key));
            }
            let s = crate::shape::compute(&o.shape_keys, &o.ops, m, ctx)?;
            Ok((s.rest(), Some(Arc::new(s)), key))
        });
        match result {
            Ok((m, s, key)) => {
                meshes[i] = Some(m);
                shapes[i] = s;
                keys[i] = key;
            }
            Err(e) => errors.push(format!("objeto '{}': {e}", o.name)),
        }
    }
    // Los horneados no se calculan aquí (son caros), pero se comprueba que se puedan hacer.
    if errors.is_empty() && needed.is_none() {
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
    if errors.is_empty() && needed.is_none() {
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

    let mut out = EvaluatedScene { imports, plugins, ..EvaluatedScene::default() };
    for (i, o) in doc.objects.iter().enumerate().filter(|&(i, _)| wanted(i)) {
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
        // La caché sigue a la herramienta: sin evaluación anterior, la misma
        // malla que con ella, y otra si cambian las ops de la herramienta.
        let fresh = evaluate(&doc).unwrap();
        assert_eq!(*fresh.get("muro").unwrap().mesh, *moved.get("muro").unwrap().mesh);
        assert_eq!(evaluate_in(&doc, 0, None).unwrap(), *moved.get("muro").unwrap().mesh);
        doc.objects[1].ops[0] = serde_json::from_str(r#"{"op": "cube", "size": [0.6, 1.2, 0.4]}"#).unwrap();
        let v = analyze(&evaluate(&doc).unwrap().get("muro").unwrap().mesh).volume.unwrap();
        assert!((v - (0.8 - 0.6 * 1.2 * 0.2)).abs() < 1e-9, "{v}");
        let v = analyze(&evaluate_in(&doc, 0, None).unwrap()).volume.unwrap();
        assert!((v - (0.8 - 0.6 * 1.2 * 0.2)).abs() < 1e-9, "{v}");
    }

    #[test]
    fn prefix_cache_resumes_from_unchanged_ops() {
        let mut ops: Vec<Op> = serde_json::from_str(
            r#"[{"op": "cube", "size": [1.25, 1, 1], "segments": [3, 3, 3]},
                {"op": "extrude", "distance": 0.3, "select": "top", "tag": "tapa"},
                {"op": "extrude", "distance": 0.2, "select": "tapa", "tag": "remate"},
                {"op": "translate", "offset": [0, 0, 0.1], "select": "remate", "falloff": 0.5}]"#,
        )
        .unwrap();
        let by_hand = |ops: &[Op]| {
            let mut m = Mesh::new();
            for op in ops {
                apply_op(&mut m, op).unwrap();
            }
            m
        };
        let ctx = Context::alone();
        // Se guarda el estado pedido en keep y el resultado; los dos, los de siempre.
        let (mesh, key) = run(&ops, ctx, &[2]).unwrap();
        assert_eq!(*mesh, by_hand(&ops));
        assert_eq!(key, ops_key(&ops, ctx));
        assert_eq!(*cache::get(key.unwrap()).unwrap(), by_hand(&ops));
        assert_eq!(*cache::get(ops_key(&ops[..2], ctx).unwrap()).unwrap(), by_hand(&ops[..2]));
        // Cambiar la op 2 sigue desde el estado guardado, con el mismo resultado.
        ops[2] = serde_json::from_str(r#"{"op": "extrude", "distance": 0.5, "select": "tapa", "tag": "remate"}"#)
            .unwrap();
        assert_ne!(ops_key(&ops, ctx), key);
        assert_eq!(evaluate_ops(&ops).unwrap(), by_hand(&ops));
        assert_eq!(evaluate_prefix(&Object { ops: ops.clone(), ..Object::new("x") }, 3).unwrap(), by_hand(&ops[..3]));
        // Lo que lee otro objeto sin clave no se guarda (ni lo que va detrás).
        let boolean: Op =
            serde_json::from_str(r#"{"op": "boolean", "operation": "union", "object": "otro"}"#).unwrap();
        assert!(op_key(cache::EMPTY, &boolean, ctx).is_none());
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

    fn ops_of(json: &str) -> Vec<Op> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn masks_follow_the_faces_and_select_them_later() {
        // La máscara de la tapa sigue a sus caras por inset, subdivide,
        // boolean, mirror y simplify, y una selección la encuentra después.
        let m = evaluate_ops(&ops_of(
            r#"[{"op": "cube", "segments": [2, 2, 2]},
                {"op": "mask", "name": "tapa", "select": "top"},
                {"op": "inset", "amount": 0.05, "select": "front"},
                {"op": "subdivide", "smooth": false},
                {"op": "cylinder", "radius": 0.1, "height": 2, "rotation": [90, 0, 0], "center": [0.3, 0.3, 0], "tag": "broca"},
                {"op": "boolean", "operation": "difference", "select": "broca"},
                {"op": "mirror", "axis": "x"},
                {"op": "simplify", "ratio": 0.6},
                {"op": "tag", "name": "marcada", "select": {"mask": "tapa"}}]"#,
        ))
        .unwrap();
        assert_eq!(m.mask_names, ["tapa"]);
        let r = analyze(&m);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        let marked = m.find_tag("marcada").unwrap();
        for (f, face) in m.faces.iter().enumerate() {
            let up = m.face_normal(f).y > 0.99 && m.face_center(f).y > 0.49;
            assert_eq!(face.has_tag(marked), up, "cara {f} en {}", m.face_center(f));
        }
        // Los vértices de arriba están en la máscara; los de abajo no.
        let v = m.vertex_mask(0);
        for (i, p) in m.positions.iter().enumerate() {
            if p.y > 0.49 {
                assert_eq!(v[i], 1.0, "{p}");
            } else if p.y < 0.4 {
                assert_eq!(v[i], 0.0, "{p}");
            }
        }
        assert!(r.full().contains("máscaras: tapa"), "{}", r.full());
    }

    #[test]
    fn mask_gradient_and_falloff_scale_edits() {
        // Un degradado en x: translate con mask sube cada vértice lo que vale.
        let m = evaluate_ops(&ops_of(
            r#"[{"op": "plane", "size": [2, 2], "segments": [8, 2]},
                {"op": "mask", "name": "viento", "value": 0, "to": 1, "axis": "x"},
                {"op": "translate", "offset": [0, 1, 0], "mask": "viento"}]"#,
        ))
        .unwrap();
        for p in &m.positions {
            assert!((p.y - (p.x + 1.0) / 2.0).abs() < 1e-6, "{p}");
        }
        // Con falloff, la máscara se apaga alrededor de la selección (y
        // también escribe en las caras de al lado).
        let m = evaluate_ops(&ops_of(
            r#"[{"op": "plane", "size": [4, 1], "segments": [8, 1]},
                {"op": "mask", "name": "m", "falloff": 1, "select": {"max": [-1.5, null, null]}},
                {"op": "smooth", "iterations": 5, "factor": 1, "mask": "m"}]"#,
        ))
        .unwrap();
        let v = m.vertex_mask(0);
        for (i, p) in m.positions.iter().enumerate() {
            let want = if p.x <= -1.5 + 1e-9 {
                1.0
            } else {
                let s: f64 = (1.0 - (p.x + 1.5)).max(0.0);
                s * s * (3.0 - 2.0 * s)
            };
            assert!((v[i] - want).abs() < 1e-5, "{p}: {} ≠ {want}", v[i]);
        }
        // Una máscara que no existe y la quinta máscara son errores claros.
        let err = evaluate_ops(&ops_of(r#"[{"op": "cube"}, {"op": "scale", "factor": [2, 2, 2], "mask": "nada"}]"#))
            .unwrap_err();
        assert!(err.contains("no existe la máscara 'nada'") && err.contains("op mask"), "{err}");
        let err = evaluate_ops(&ops_of(r#"[{"op": "cube"}, {"op": "delete", "select": {"mask": "nada"}}]"#)).unwrap_err();
        assert!(err.contains("no existe la máscara nada"), "{err}");
        let five = (0..5).map(|i| format!(r#"{{"op": "mask", "name": "m{i}"}}"#)).collect::<Vec<_>>().join(",");
        let err = evaluate_ops(&ops_of(&format!(r#"[{{"op": "cube"}}, {five}]"#))).unwrap_err();
        assert!(err.contains("como mucho 4 máscaras"), "{err}");
        let err = evaluate_ops(&ops_of(r#"[{"op": "cube"}, {"op": "mask", "name": "a", "value": 2}]"#)).unwrap_err();
        assert!(err.contains("value va de 0 a 1"), "{err}");
    }

    #[test]
    fn boolean_with_an_object_keeps_both_masks() {
        let doc: Document = serde_json::from_str(
            r#"{"name": "x", "objects": [
                {"name": "pieza", "ops": [{"op": "cube"}, {"op": "mask", "name": "a", "select": "top"},
                    {"op": "boolean", "operation": "union", "object": "otra"}]},
                {"name": "otra", "visible": false, "position": [0.5, 0, 0],
                 "ops": [{"op": "cube", "size": [0.5, 0.5, 0.5]}, {"op": "mask", "name": "b", "select": "right"}]}]}"#,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let m = &scene.get("pieza").unwrap().mesh;
        assert_eq!(m.mask_names, ["a", "b"]);
        let b = select_mask(m, &modeleasy_core::Selection { mask: Some("b".into()), ..Default::default() });
        let picked: Vec<usize> = (0..m.faces.len()).filter(|&f| b[f]).collect();
        assert!(!picked.is_empty());
        for f in picked {
            assert!(m.face_normal(f).x > 0.99 && (m.face_center(f).x - 0.75).abs() < 1e-9, "{}", m.face_center(f));
        }
    }

    fn op_list(json: &str) -> Vec<Op> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn displace_moves_along_normals_and_stays_closed() {
        let sphere = r#"{"op":"sphere","radius":1,"segments":32,"rings":16}"#;
        let m = evaluate_ops(&op_list(&format!(r#"[{sphere},{{"op":"displace","by":0.1}}]"#))).unwrap();
        // Las normales de los vértices de la esfera apuntan hacia fuera: radio 1.1.
        for p in &m.positions {
            assert!((p.length() - 1.1).abs() < 1e-3, "{}", p.length());
        }
        let m = evaluate_ops(&op_list(&format!(r#"[{sphere},{{"op":"displace","by":"0.1 * noise(p * 3)"}}]"#))).unwrap();
        let r = analyze(&m);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        let radii: Vec<f64> = m.positions.iter().map(|p| p.length()).collect();
        assert!(radii.iter().any(|r| *r > 1.02) && radii.iter().any(|r| *r < 0.98), "el ruido sube y baja");
        // Un vector mueve en los ejes del objeto; solo la selección (y sus bordes).
        let m = evaluate_ops(&op_list(
            r#"[{"op":"cube","size":[1,1,1],"segments":[2,2,2]},
                {"op":"displace","by":"vec(0, rel.x * 0.5, 0)","select":"top"}]"#,
        ))
        .unwrap();
        let top = m.positions.iter().filter(|p| p.y > 0.4).map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
        assert!((top - 1.0).abs() < 1e-9, "{top}");
        assert!(m.positions.iter().filter(|p| p.y < 0.0).all(|p| p.y == -0.5));
        let err = evaluate_ops(&op_list(r#"[{"op":"cube"},{"op":"displace","by":"noise(p"}]"#)).unwrap_err();
        assert!(err.contains("op 1 (displace): by: falta ')'"), "{err}");
    }

    #[test]
    fn fields_drive_mask_paint_and_select() {
        let m = evaluate_ops(&op_list(
            r##"[{"op":"cube","size":[1,2,1],"segments":[1,4,1]},
                {"op":"mask","name":"alto","field":"rel.y"},
                {"op":"paint","color":"#000000","to":"#ffffff","field":"mask('alto')"},
                {"op":"tag","name":"arriba","select":{"field":"n.y > 0.7"}},
                {"op":"tag","name":"azar","select":{"field":"random(p) < 0.5"}}]"##,
        ))
        .unwrap();
        let ch = m.find_mask("alto").unwrap();
        for f in &m.faces {
            for (v, (mask, color)) in f.all_verts().zip(f.masks().unwrap().iter().zip(f.colors().unwrap())) {
                let rel = m.positions[v as usize].y / 2.0 + 0.5;
                assert!((mask[ch] as f64 - rel).abs() < 1e-6);
                // Mezcla en sRGB: el gris de en medio es 0.5 sRGB.
                let srgb = modeleasy_core::Color([rel as f32; 3]).linear()[0];
                assert!((color[0] - srgb).abs() < 1e-4, "{} {srgb}", color[0]);
            }
        }
        let arriba = m.find_tag("arriba").unwrap();
        let top = m.find_tag("top").unwrap();
        assert!(m.faces.iter().all(|f| f.has_tag(arriba) == f.has_tag(top)));
        let azar = m.find_tag("azar").unwrap();
        let picked = m.faces.iter().filter(|f| f.has_tag(azar)).count();
        assert!(picked > 2 && picked < m.faces.len() - 2, "{picked} de {}", m.faces.len());
        // Errores con el nombre del campo.
        let err = evaluate_ops(&op_list(r#"[{"op":"cube"},{"op":"tag","name":"x","select":{"field":"p"}}]"#)).unwrap_err();
        assert!(err.contains("select.field debe dar un número"), "{err}");
        let err = evaluate_ops(&op_list(r#"[{"op":"cube"},{"op":"mask","name":"x","field":"mask('y')"}]"#)).unwrap_err();
        assert!(err.contains("no existe la máscara 'y'"), "{err}");
        let err = evaluate_ops(&op_list(r##"[{"op":"cube"},{"op":"paint","to":"#000000","field":"n"}]"##)).unwrap_err();
        assert!(err.contains("no lleva to"), "{err}");
        let op: Op = serde_json::from_str(r#"{"op":"displace","by":"sin(","select":{"field":"1 +"}}"#).unwrap();
        assert!(op.validate().unwrap_err().starts_with("by:"));
        assert_eq!(op.fields().len(), 2);
    }

    #[test]
    fn scatter_copies_another_object_in_its_own_space() {
        let mut doc = Document::from_json(
            r##"{"name": "x", "materials": [{"name": "roca", "color": "#777777"}, {"name": "hierba", "color": "#3a7d2c"}],
                "objects": [
                {"name": "suelo", "material": "hierba", "ops": [
                    {"op": "plane", "size": [4, 4]},
                    {"op": "scatter", "object": "piedra", "density": 3, "seed": 2, "tag": "piedras",
                     "rotation": "360 * random(p)", "scale": "0.5 + random(p + 1)"}]},
                {"name": "piedra", "material": "roca", "position": [9, 0, 0], "visible": false,
                 "ops": [{"op": "sphere", "radius": 0.1}]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let suelo = &scene.get("suelo").unwrap().mesh;
        let tag = suelo.find_tag("piedras").unwrap();
        let roca = suelo.material_names.iter().position(|m| m == "roca").unwrap() as u16;
        let copies: Vec<&crate::mesh::Face> = suelo.faces.iter().filter(|f| f.has_tag(tag)).collect();
        let sphere_faces = evaluate_in(&doc, 1, None).unwrap().faces.len();
        assert!(!copies.is_empty() && copies.len().is_multiple_of(sphere_faces));
        assert!((40..56).contains(&(copies.len() / sphere_faces)), "{}", copies.len() / sphere_faces);
        assert!(copies.iter().all(|f| f.material == Some(roca)));
        // Las copias están sobre el suelo (no donde está la piedra).
        let (lo, hi) = suelo.bbox().unwrap();
        assert!(hi.x < 2.2 && lo.x > -2.2, "{lo} {hi}");
        // Mover la piedra no cambia el suelo; cambiar su malla, sí.
        let old = doc.clone();
        doc.objects[1].position = [0.0, 5.0, 0.0];
        let moved = evaluate_reusing(&doc, Some((&old, &scene))).unwrap();
        assert_eq!(*moved.get("suelo").unwrap().mesh, **suelo);
        doc.objects[1].ops = op_list(r#"[{"op": "cube", "size": [0.1, 0.1, 0.1]}]"#);
        let changed = evaluate_reusing(&doc, Some((&old, &scene))).unwrap();
        let faces = changed.get("suelo").unwrap().mesh.faces.iter().filter(|f| f.has_tag(tag)).count();
        assert_eq!(faces % 6, 0);
        assert_ne!(faces, copies.len());
        // Renombrar la piedra sigue la referencia; no se reparte el propio objeto.
        doc.rename_object("piedra", "canto").unwrap();
        assert!(evaluate(&doc).is_ok());
        doc.objects[0].ops[1] = serde_json::from_str(r#"{"op": "scatter", "object": "suelo", "count": 3}"#).unwrap();
        let err = evaluate(&doc).unwrap_err();
        assert!(err.contains("propio objeto"), "{err}");
    }
}
