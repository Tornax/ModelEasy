//! Textos de resumen compartidos por la CLI y el servidor MCP.

use glam::DVec3;
use modeleasy_core::Document;

use crate::analysis::{analyze, fmt_vec};
use crate::eval::EvaluatedScene;

pub fn fmt_num(x: f64) -> String {
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fmt_arr(v: [f64; 3]) -> String {
    format!("[{}, {}, {}]", fmt_num(v[0]), fmt_num(v[1]), fmt_num(v[2]))
}

/// Caja de un objeto en coordenadas del mundo.
pub fn world_bbox(scene: &EvaluatedScene, name: &str) -> Option<(DVec3, DVec3)> {
    let o = scene.get(name)?;
    let mut out: Option<(DVec3, DVec3)> = None;
    for f in &o.mesh.faces {
        for v in f.all_verts() {
            let p = o.world.transform_point3(o.mesh.positions[v as usize]);
            out = Some(match out {
                None => (p, p),
                Some((lo, hi)) => (lo.min(p), hi.max(p)),
            });
        }
    }
    out
}

/// Cabecera del objeto: transformación, material y jerarquía, en una línea.
pub fn object_header(doc: &Document, index: usize) -> String {
    let o = &doc.objects[index];
    let mut parts = Vec::new();
    if let Some(p) = &o.parent {
        parts.push(format!("padre {p}"));
    }
    if o.position != [0.0; 3] {
        parts.push(format!("pos {}", fmt_arr(o.position)));
    }
    if o.rotation != [0.0; 3] {
        parts.push(format!("rot {}", fmt_arr(o.rotation)));
    }
    if o.scale != [1.0; 3] {
        parts.push(format!("escala {}", fmt_arr(o.scale)));
    }
    if let Some(m) = &o.material {
        parts.push(format!("material {m}"));
    }
    if let Some(a) = o.smooth_angle {
        parts.push(format!("suave {}°", fmt_num(a)));
    }
    if let Some(s) = &o.instance_of {
        parts.push(format!("instancia de {s}"));
    }
    if !o.visible {
        parts.push("oculto".into());
    }
    if let Some(p) = &o.pivot {
        parts.push(format!("pivote {}", p.label()));
    }
    if let Some(b) = &o.bake {
        parts.push(format!("bake {}", serde_json::to_string(b).unwrap_or_default()));
    }
    if let Some(b) = &o.bone {
        parts.push(format!("pegado al hueso {b}"));
    }
    if let Some(sk) = &o.skeleton {
        parts.push(format!("esqueleto de {} huesos ({})", sk.bones.len(), sk.weights.name()));
    }
    if parts.is_empty() {
        o.name.clone()
    } else {
        format!("{} ({})", o.name, parts.join(", "))
    }
}

/// Resumen de un objeto evaluado: malla y situación en el mundo.
pub fn object_brief(scene: &EvaluatedScene, name: &str) -> String {
    let Some(o) = scene.get(name) else {
        return String::new();
    };
    let r = analyze(&o.mesh);
    let mut s = r.brief();
    if let Some((lo, hi)) = world_bbox(scene, name) {
        s.push_str(&format!("; en el mundo de {} a {}", fmt_vec(lo), fmt_vec(hi)));
    }
    for issue in r.issues() {
        s.push_str(&format!("\n  ! {issue}"));
    }
    s
}

/// Resumen de la escena: materiales y objetos con sus operaciones.
pub fn scene_summary(doc: &Document, scene: Option<&EvaluatedScene>, with_ops: bool) -> String {
    let mut s = format!("Escena '{}'", doc.name);
    if let Some((lo, hi)) = scene.and_then(EvaluatedScene::world_bbox) {
        s.push_str(&format!(", tamaño {} m (de {} a {})", fmt_vec(hi - lo), fmt_vec(lo), fmt_vec(hi)));
    }
    s.push('\n');
    if doc.materials.is_empty() {
        s.push_str("Materiales: ninguno\n");
    } else {
        let mats: Vec<String> = doc
            .materials
            .iter()
            .map(|m| {
                let mut t = format!("{} {}", m.name, m.color.to_hex());
                if m.metallic > 0.0 {
                    t.push_str(&format!(" metal {}", m.metallic));
                }
                t.push_str(&format!(" rug {}", m.roughness));
                if m.opacity < 1.0 {
                    t.push_str(&format!(" opac {}", m.opacity));
                }
                if m.transmission > 0.0 {
                    t.push_str(&format!(" transm {} ior {}", m.transmission, m.ior));
                    if m.thin() {
                        t.push_str(" fina");
                    }
                    if let Some(c) = m.attenuation_color {
                        t.push_str(&format!(" absorbe {} a {} m", c.to_hex(), m.attenuation_distance.unwrap_or(1.0)));
                    }
                } else if m.ior != 1.5 {
                    t.push_str(&format!(" ior {}", m.ior));
                }
                if m.emissive.is_some() {
                    t.push_str(" emite");
                }
                t
            })
            .collect();
        s.push_str(&format!("Materiales: {}\n", mats.join("; ")));
    }
    if let Some(e) = &doc.environment {
        let mut t = e.image.as_ref().map_or_else(|| e.preset.name().to_string(), |i| format!("imagen {i}"));
        if e.rotation != 0.0 {
            t.push_str(&format!(", giro {}°", fmt_num(e.rotation)));
        }
        if e.intensity != 1.0 {
            t.push_str(&format!(", intensidad {}", fmt_num(e.intensity)));
        }
        if e.background {
            t.push_str(", de fondo");
        }
        s.push_str(&format!("Entorno: {t}\n"));
    }
    if !doc.cameras.is_empty() {
        let cams: Vec<String> = doc
            .cameras
            .iter()
            .map(|c| {
                let mut t = format!("{} en {} mirando a {}", c.name, fmt_arr(c.position), fmt_arr(c.target));
                if c.fov != 40.0 {
                    t.push_str(&format!(" fov {}°", fmt_num(c.fov)));
                }
                if c.aspect != 1.0 {
                    t.push_str(&format!(" aspect {}", fmt_num(c.aspect)));
                }
                t
            })
            .collect();
        s.push_str(&format!("Cámaras: {}\n", cams.join("; ")));
    }
    for a in &doc.animations {
        s.push_str(&format!("{}\n", animation_line(a)));
        if with_ops {
            for t in &a.tracks {
                s.push_str(&format!("  {}\n", track_line(t)));
            }
        }
    }
    if doc.objects.is_empty() {
        s.push_str("Objetos: ninguno\n");
        return s;
    }
    s.push_str(&format!("Objetos ({}):\n", doc.objects.len()));
    // En orden jerárquico: raíces y luego sus hijos, sangrados.
    fn walk(
        doc: &Document,
        scene: Option<&EvaluatedScene>,
        with_ops: bool,
        parent: Option<&str>,
        depth: usize,
        out: &mut String,
    ) {
        for (i, o) in doc.objects.iter().enumerate() {
            if o.parent.as_deref() != parent {
                continue;
            }
            let pad = "  ".repeat(depth + 1);
            out.push_str(&format!("{pad}- {}\n", object_header(doc, i)));
            if let Some(scene) = scene {
                let brief = object_brief(scene, &o.name);
                for line in brief.lines() {
                    out.push_str(&format!("{pad}  {line}\n"));
                }
            }
            if with_ops {
                for (k, op) in o.ops.iter().enumerate() {
                    out.push_str(&format!("{pad}  {k}: {}\n", op.to_line()));
                }
                if let Some(sk) = &o.skeleton {
                    out.push_str(&format!("{pad}  huesos: {}\n", bones_line(sk)));
                    if !sk.constraints.is_empty() {
                        out.push_str(&format!(
                            "{pad}  constraints: {}\n",
                            serde_json::to_string(&sk.constraints).unwrap_or_default()
                        ));
                    }
                }
                for k in &o.shape_keys {
                    // Lo esculpido a mano, resumido (no se escribe a mano).
                    let plain = modeleasy_core::ShapeKey { sculpt: None, ..k.clone() };
                    let mut line = serde_json::to_string(&plain).unwrap_or_default();
                    if let Some(sc) = &k.sculpt {
                        line.pop();
                        line.push_str(&format!(r#","sculpt":"{}"}}"#, sc.surface.summary()));
                    }
                    out.push_str(&format!("{pad}  forma clave {line}\n"));
                }
            }
            walk(doc, scene, with_ops, Some(&o.name), depth + 1, out);
        }
    }
    walk(doc, scene, with_ops, None, 0, &mut s);
    s
}

/// «cadera [0, 0.9, 0]→[0, 1.1, 0]; muslo.L<cadera [0.1, 0.9, 0]→…».
pub fn bones_line(sk: &modeleasy_core::Skeleton) -> String {
    sk.bones
        .iter()
        .map(|b| {
            let mut t = b.name.clone();
            if let Some(p) = &b.parent {
                t.push_str(&format!("<{p}"));
            }
            t.push_str(&format!(" {}→{}", fmt_arr(b.head), fmt_arr(b.tail)));
            if let Some(r) = b.roll {
                t.push_str(&format!(" roll {}", fmt_num(r)));
            }
            if b.twist_segments > 0 {
                t.push_str(&format!(" twist {}", b.twist_segments));
            }
            if !b.deform {
                t.push_str(" (no deforma)");
            }
            t
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// «Animación andar: 1 s, en bucle, 5 pistas».
pub fn animation_line(a: &modeleasy_core::Animation) -> String {
    format!(
        "Animación {}: {} s{}, {} pista(s)",
        a.name,
        fmt_num(a.duration()),
        if a.looping { ", en bucle" } else { "" },
        a.tracks.len()
    )
}

/// «personaje/muslo.L: rotation 3 claves (smooth)».
pub fn track_line(t: &modeleasy_core::Track) -> String {
    let channels: Vec<String> = modeleasy_core::Channel::ALL
        .iter()
        .filter(|c| !t.keys(**c).is_empty())
        .map(|c| format!("{} {} claves", c.name(), t.keys(*c).len()))
        .chain(t.shapes.iter().map(|(n, k)| format!("forma {n} {} claves", k.len())))
        .collect();
    let mut interp = match t.interpolation {
        modeleasy_core::Interp::Linear => String::new(),
        other => format!(" ({})", other.name()),
    };
    if t.rotation_mode == modeleasy_core::RotationMode::Quat {
        interp.push_str(" (quat)");
    }
    let clip = t.clip.as_ref().map(|c| format!("clip {c}")).into_iter();
    let channels: Vec<String> = clip.chain(channels).collect();
    format!("{}: {}{interp}", t.target(), channels.join(", "))
}

/// Formas clave de un objeto: peso en reposo y cuánto se mueve como mucho
/// un vértice en cada una; avisa de las que no mueven nada.
pub fn shape_report(scene: &EvaluatedScene, name: &str) -> Option<String> {
    let shapes = scene.get(name)?.shapes.as_ref()?;
    let reach = shapes.reach();
    let list: Vec<String> = shapes
        .names
        .iter()
        .zip(&shapes.weights)
        .zip(&reach)
        .map(|((n, w), r)| format!("{n} (peso {}, hasta {} m)", fmt_num(*w), fmt_num(*r)))
        .collect();
    let mut s = format!("formas clave: {}", list.join(", "));
    let still: Vec<&str> = shapes
        .names
        .iter()
        .zip(&reach)
        .filter(|(_, r)| **r < 1e-9)
        .map(|(n, _)| n.as_str())
        .collect();
    if !still.is_empty() {
        s.push_str(&format!(
            "\n  ! formas que no mueven ningún vértice: {} (¿select vacío o falloff 0?)",
            still.join(", ")
        ));
    }
    Some(s)
}

/// Pesos del esqueleto de un objeto: vértices por hueso y avisos.
pub fn skin_report(doc: &Document, scene: &EvaluatedScene, name: &str) -> Option<String> {
    let o = scene.get(name)?;
    let sk = doc.objects[o.mesh_source].skeleton.as_ref()?;
    let skin = o.skin.as_ref()?;
    let time = if skin.seconds < 1.0 {
        format!("{:.0} ms", skin.seconds * 1000.0)
    } else {
        format!("{:.1} s", skin.seconds)
    };
    let voxels = if skin.voxel > 0.0 {
        format!(
            " (vóxeles de {:.1} mm: se unen las piezas a menos de {:.1} mm)",
            skin.voxel * 1000.0,
            skin.voxel * 500.0
        )
    } else {
        String::new()
    };
    let painted = if skin.painted > 0 { format!(", {} vértices pintados a mano", skin.painted) } else { String::new() };
    let mut s =
        format!("esqueleto: {} huesos, pesos {}{voxels}{painted} en {time}", sk.bones.len(), sk.weights.name());
    let rig = sk.rig();
    let counts: Vec<String> = rig
        .bones
        .iter()
        .zip(&skin.bone_vertices)
        .filter(|(b, _)| b.deform)
        .map(|(b, n)| format!("{} {n}", b.name))
        .collect();
    s.push_str(&format!("\n  vértices por hueso: {}", counts.join(", ")));
    let empty: Vec<&str> = rig
        .bones
        .iter()
        .zip(&skin.bone_vertices)
        .filter(|(b, n)| b.deform && **n == 0)
        .map(|(b, _)| b.name.as_str())
        .collect();
    if !empty.is_empty() {
        s.push_str(&format!(
            "\n  ! huesos que no mueven ningún vértice: {} (¿fuera de la malla? ponlos dentro o deform false)",
            empty.join(", ")
        ));
    }
    if let Some((lo, hi)) = o.mesh.bbox() {
        let margin = (hi - lo).length() * 0.02;
        let outside: Vec<&str> = sk
            .bones
            .iter()
            .filter(|b| b.deform)
            .filter(|b| {
                [b.head, b.tail]
                    .iter()
                    .any(|p| (0..3).any(|k| p[k] < lo[k] - margin || p[k] > hi[k] + margin))
            })
            .map(|b| b.name.as_str())
            .collect();
        if !outside.is_empty() {
            s.push_str(&format!("\n  ! huesos fuera de la caja de la malla: {}", outside.join(", ")));
        }
    }
    if skin.hidden > 0 && sk.weights == modeleasy_core::WeightMode::Heat {
        s.push_str(&format!(
            "\n  {} vértices no ven ningún hueso (tapados por otra pieza): toman el peso de sus vecinos \
             (weights voxel los reparte por el volumen)",
            skin.hidden
        ));
    }
    let twists: Vec<String> = sk
        .bones
        .iter()
        .enumerate()
        .filter(|(_, b)| b.twist_segments > 0)
        .map(|(i, b)| match sk.twist_child(i) {
            Some(c) => format!("{} ×{} (y el de {})", b.name, b.twist_segments, sk.bones[c].name),
            None => format!("{} ×{} (sin hijo en la punta: solo el suyo)", b.name, b.twist_segments),
        })
        .collect();
    if !twists.is_empty() {
        s.push_str(&format!("\n  segmentos de giro: {}", twists.join("; ")));
    }
    s.push_str(&constraints_report(sk));
    Some(s)
}

/// Ediciones a mano del objeto (lo esculpido, las máscaras y los pesos
/// pintados y la jaula retocada) y dónde se han perdido porque la superficie se movió.
pub fn edits_report(doc: &Document, scene: &EvaluatedScene, name: &str) -> Option<String> {
    let o = scene.get(name)?;
    let src = &doc.objects[o.mesh_source];
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut check = |what: String, patch: &modeleasy_core::SurfacePatch, mesh: &crate::mesh::Mesh, edited: &dyn Fn(usize) -> bool| {
        let (lost, total) = crate::surface::lost(patch, mesh, edited);
        items.push(format!("{what} ({total} puntos)"));
        if lost > 0 {
            warnings.push(format!(
                "! {what}: {lost} de {total} puntos editados ya no tienen la superficie cerca (la malla se movió \
                 ahí): esa parte no se aplica"
            ));
        }
    };
    for (k, op) in src.ops.iter().enumerate() {
        match op {
            modeleasy_core::Op::Sculpt { surface, offsets } => {
                if let Ok(input) = crate::eval::evaluate_in(doc, o.mesh_source, Some(k)) {
                    check(format!("sculpt (op {k})"), surface, &input, &|p| offsets[p] != [0.0; 3]);
                }
            }
            modeleasy_core::Op::Mask { name, paint: Some(p), .. } => {
                if let Ok(input) = crate::eval::evaluate_in(doc, o.mesh_source, Some(k)) {
                    check(format!("máscara '{name}' pintada (op {k})"), &p.surface, &input, &|i| p.values[i] != 0.0);
                }
            }
            _ => {}
        }
    }
    for key in &src.shape_keys {
        if let Some(sc) = &key.sculpt {
            // La forma sin lo esculpido es la superficie en la que se esculpió.
            if let Ok(m) = crate::eval::shape_surface(doc, o.mesh_source, &key.name) {
                check(format!("forma '{}' esculpida", key.name), &sc.surface, &m, &|p| sc.offsets[p] != [0.0; 3]);
            }
        }
    }
    if let Some(p) = src.skeleton.as_ref().and_then(|sk| sk.paint.as_ref()) {
        check(format!("pesos pintados ({})", p.bones.join(", ")), &p.surface, o.basis(), &|i| p.mask[i] > 0.0);
    }
    if let Some(c) = src.bake.as_ref().and_then(|b| b.cage_offsets.as_ref()) {
        check("jaula retocada".to_string(), &c.surface, &o.mesh, &|i| c.offsets[i] != 0.0);
    }
    if let Some(sk) = &src.skeleton {
        if let Some(p) = &sk.paint {
            let gone: Vec<&str> = p.bones.iter().filter(|b| sk.bone(b).is_none_or(|b| !b.deform)).map(String::as_str).collect();
            if !gone.is_empty() {
                warnings.push(format!("! pesos pintados de huesos que no existen o no deforman: {}", gone.join(", ")));
            }
        }
    }
    if items.is_empty() {
        return None;
    }
    let mut s = format!("a mano: {}", items.join("; "));
    for w in warnings {
        s.push_str(&format!("\n  {w}"));
    }
    Some(s)
}

/// La pila de restricciones y si la IK y las miradas ya se cumplen en
/// reposo (si no, la malla en reposo y la pose sin animación no coinciden).
fn constraints_report(sk: &modeleasy_core::Skeleton) -> String {
    use modeleasy_core::Constraint;
    if sk.constraints.is_empty() {
        return String::new();
    }
    let weight = |c: &Constraint| if c.weight() < 1.0 { format!(", peso {}", c.weight()) } else { String::new() };
    let named = |c: &Constraint| if c.named_by_bone() { String::new() } else { format!("'{}' ", c.id()) };
    let items: Vec<String> = sk
        .constraints
        .iter()
        .map(|c| {
            let what = match c {
                Constraint::Ik(ik) => {
                    let pole = ik.pole.as_deref().map(|p| format!(", pole {p}")).unwrap_or_default();
                    format!("ik {} ({} huesos) → {}{pole}", ik.bone, ik.chain, ik.target)
                }
                Constraint::CopyRotation(cr) => {
                    let axes = if cr.axes == "xyz" { String::new() } else { format!(" en {}", cr.axes) };
                    let space = if cr.space == modeleasy_core::Space::World { ", mundo" } else { "" };
                    let add = if cr.add { ", suma" } else { "" };
                    format!("{} copia el giro de {}{axes}{space}{add}", cr.bone, cr.from)
                }
                Constraint::LookAt(la) => match (&la.target, &la.object) {
                    (Some(t), _) => format!("{} mira a {t}", la.bone),
                    (_, o) => format!("{} mira al objeto {}", la.bone, o.as_deref().unwrap_or("?")),
                },
            };
            format!("{}{what}{}", named(c), weight(c))
        })
        .collect();
    let mut s = format!("\n  restricciones: {}", items.join("; "));
    let limited: Vec<String> = sk
        .bones
        .iter()
        .filter_map(|b| {
            let l = b.limits?;
            Some(format!("{} {:?}..{:?}", b.name, l.min, l.max))
        })
        .collect();
    if !limited.is_empty() {
        s.push_str(&format!("\n  límites: {}", limited.join("; ")));
    }
    let off: Vec<String> = sk
        .constraints
        .iter()
        .filter(|c| c.weight() > 0.0)
        .filter_map(|c| match c {
            Constraint::Ik(ik) => {
                let tip = DVec3::from(sk.bone(&ik.bone)?.tail);
                let target = DVec3::from(sk.bone(&ik.target)?.head);
                let gap = (tip - target).length();
                (gap > 1e-3).then(|| format!("la punta de {} a {:.0} mm de {}", ik.bone, gap * 1000.0, ik.target))
            }
            Constraint::LookAt(la) => {
                let b = sk.bone(&la.bone)?;
                let target = DVec3::from(sk.bone(la.target.as_deref()?)?.head);
                let angle = la.rest_axis(b).angle_between(target - DVec3::from(b.head)).to_degrees();
                (angle > 0.5).then(|| format!("{} a {angle:.0}° de mirar a {}", la.bone, target_name(la)))
            }
            Constraint::CopyRotation(_) => None,
        })
        .collect();
    if !off.is_empty() {
        s.push_str(&format!(
            "\n  ! en reposo no se cumplen ({}): la pose lo resuelve y no coincide con la malla en reposo; \
             coloca el objetivo donde ya está la punta",
            off.join(", ")
        ));
    }
    s
}

fn target_name(la: &modeleasy_core::LookAt) -> &str {
    la.target.as_deref().or(la.object.as_deref()).unwrap_or("?")
}

/// Lista de los assets de una biblioteca: la ruta para la op import
/// (relativa a la carpeta `base`, la de la escena que importa), el objeto,
/// medidas, triángulos, piezas, materiales y lo que no se trae. `filter`
/// deja los que lo contengan (`Asset::matches`).
pub fn library_report(
    assets: &[crate::import::Asset],
    dir: &std::path::Path,
    base: &std::path::Path,
    filter: Option<&str>,
) -> String {
    let shown: Vec<&crate::import::Asset> =
        assets.iter().filter(|a| a.matches(filter.unwrap_or(""))).collect();
    let mut out = format!(
        "{} de {} assets en {} (path relativo a {}):",
        shown.len(),
        assets.len(),
        dir.display(),
        base.display()
    );
    for a in shown {
        let path = crate::import::relative_path(&a.file, base);
        out.push_str(&format!("\n{path:?}"));
        if let Some(o) = &a.object {
            out.push_str(&format!(" object {o:?}"));
        }
        let d = match &a.data {
            Ok(d) => d,
            Err(e) => {
                out.push_str(&format!(": ! {}", e.lines().next().unwrap_or("")));
                continue;
            }
        };
        let r = analyze(&d.mesh);
        if let Some((lo, hi)) = r.bbox {
            out.push_str(&format!(": {} m, {} tris", fmt_vec(hi - lo), r.triangles));
            if lo.y.abs() > 1e-3 * (hi - lo).max_element().max(1e-9) {
                out.push_str(&format!(", base en y={}", fmt_num(lo.y)));
            }
        }
        let parts = d.parts();
        if parts.len() > 1 {
            let mut list: Vec<&str> = parts.iter().take(8).map(String::as_str).collect();
            if parts.len() > 8 {
                list.push("…");
            }
            out.push_str(&format!("; piezas: {}", list.join(", ")));
        }
        let mats: Vec<&str> = d.mesh.material_names.iter().map(String::as_str).collect();
        if !mats.is_empty() {
            out.push_str(&format!("; materiales: {}", mats.join(", ")));
        }
        for n in &d.notes {
            out.push_str(&format!("; {n}"));
        }
    }
    out
}
