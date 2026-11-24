//! Preparación para motores de juego: el pivote con el que se exporta cada
//! objeto y los avisos de lo que cada motor no admite o cambia al importar.

use std::collections::{BTreeSet, HashMap, HashSet};

use glam::{DMat3, DVec3};
use modeleasy_core::{CollisionShape, Document, Pivot, PivotAnchor};

use crate::eval::EvaluatedScene;
use crate::mesh::Mesh;
use crate::report::fmt_num;

/// Punto de la malla (en su espacio) que hace de origen con este pivote.
pub fn pivot_point(mesh: &Mesh, pivot: &Pivot) -> DVec3 {
    match pivot {
        Pivot::Point(p) => DVec3::from_array(*p),
        Pivot::Anchor(anchor) => {
            let Some((lo, hi)) = mesh.bbox() else {
                return DVec3::ZERO;
            };
            let c = (lo + hi) * 0.5;
            match anchor {
                PivotAnchor::Base => DVec3::new(c.x, lo.y, c.z),
                PivotAnchor::Center => c,
                PivotAnchor::Top => DVec3::new(c.x, hi.y, c.z),
            }
        }
    }
}

/// Desplazamiento del origen del objeto `index` al exportar (el de su
/// original si es una instancia); cero sin pivote.
pub fn object_pivot(doc: &Document, scene: &EvaluatedScene, index: usize) -> DVec3 {
    let Some(o) = scene.objects.iter().find(|o| o.index == index) else {
        return DVec3::ZERO;
    };
    match &doc.objects[o.mesh_source].pivot {
        Some(p) => pivot_point(&o.mesh, p),
        None => DVec3::ZERO,
    }
}

/// Motor de destino de la exportación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Godot,
    Unity,
    Unreal,
    Threejs,
}

impl Target {
    pub fn parse(name: &str) -> Result<Target, String> {
        match name.to_ascii_lowercase().as_str() {
            "godot" => Ok(Target::Godot),
            "unity" => Ok(Target::Unity),
            "unreal" => Ok(Target::Unreal),
            "threejs" | "three.js" | "three" => Ok(Target::Threejs),
            other => Err(format!("target '{other}': godot, unity, unreal o threejs")),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Target::Godot => "Godot",
            Target::Unity => "Unity",
            Target::Unreal => "Unreal",
            Target::Threejs => "three.js",
        }
    }

    /// Cómo nombra el motor un nodo al importarlo (None si lo deja igual).
    fn imported_name(self, name: &str) -> Option<String> {
        let out: String = match self {
            // Godot cambia por _ lo que no vale en un nombre de nodo.
            Target::Godot => name.chars().map(|c| if ".:@/\"%".contains(c) { '_' } else { c }).collect(),
            // GLTFLoader (PropertyBinding.sanitizeNodeName): espacios a _ y quita []./:
            Target::Threejs => name
                .chars()
                .filter(|c| !"[].:/".contains(*c))
                .map(|c| if c.is_whitespace() { '_' } else { c })
                .collect(),
            // Caracteres que Unreal no admite en nombres de objetos y assets.
            Target::Unreal => name
                .chars()
                .map(|c| if "\"' ,/.:|&!~\n\r\t@#(){}[]=;^%$`".contains(c) { '_' } else { c })
                .collect(),
            Target::Unity => return None,
        };
        (out != name).then_some(out)
    }
}

/// Lista corta: los primeros `max` y cuántos más.
fn short_list(items: &[String], max: usize) -> String {
    let mut s = items.iter().take(max).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > max {
        s += &format!(" y {} más", items.len() - max);
    }
    s
}

/// Sufijos con los que Godot convierte un nodo en colisión, cuerpo, etc. al importar.
const GODOT_HINTS: [&str; 13] = [
    "-noimp",
    "-col",
    "-convcol",
    "-colonly",
    "-convcolonly",
    "-navmesh",
    "-occ",
    "-occonly",
    "-rigid",
    "-vehicle",
    "-wheel",
    "-loop",
    "-cycle",
];
/// Prefijos con los que Unreal trata un nodo como colisión o socket.
const UNREAL_PREFIXES: [&str; 5] = ["UCX_", "UBX_", "USP_", "UCP_", "SOCKET_"];

/// Lo que hay que saber para llevar la escena a un motor.
#[derive(Clone, Debug, Default)]
pub struct EngineReport {
    /// Lo que el motor no admite o cambia al importar: conviene arreglarlo.
    pub warnings: Vec<String>,
    /// Cómo llegan LOD, colisiones y unidades, y qué falta hacer en el motor.
    pub notes: Vec<String>,
}

/// Avisos y notas de `target` para la escena exportada a .glb (objetos visibles).
pub fn check(doc: &Document, scene: &EvaluatedScene, target: Target) -> EngineReport {
    let mut out = Vec::new();
    let mut notes = Vec::new();
    let engine = target.label();
    let exported: Vec<_> = scene.objects.iter().filter(|o| o.visible).collect();
    if exported.is_empty() {
        return EngineReport::default();
    }

    // Nombres.
    let mut renamed = Vec::new();
    let mut after: HashMap<String, Vec<&str>> = HashMap::new();
    for o in &exported {
        let new = target.imported_name(&o.name);
        if let Some(n) = &new {
            renamed.push(format!("{} → {n}", o.name));
        }
        after.entry(new.unwrap_or_else(|| o.name.clone())).or_default().push(&o.name);
    }
    if !renamed.is_empty() {
        out.push(format!("{engine} cambia estos nombres al importar: {}", short_list(&renamed, 6)));
    }
    let mut clashes: Vec<String> = after.values().filter(|v| v.len() > 1).map(|v| v.join(" y ")).collect();
    clashes.sort();
    if !clashes.is_empty() {
        out.push(format!("nombres que quedan iguales en {engine} (renómbralos): {}", clashes.join("; ")));
    }
    if target == Target::Unity {
        let slash: Vec<String> =
            exported.iter().filter(|o| o.name.contains('/')).map(|o| o.name.clone()).collect();
        if !slash.is_empty() {
            out.push(format!(
                "nombres con / (Transform.Find de Unity no los encuentra): {}",
                short_list(&slash, 6)
            ));
        }
    }
    if target == Target::Unreal {
        let mut used: BTreeSet<String> = BTreeSet::new();
        for o in &exported {
            used.extend(o.mesh.material_names.iter().cloned());
            used.extend(o.material.clone());
        }
        let bad: Vec<String> = used
            .iter()
            .filter_map(|m| target.imported_name(m).map(|n| format!("{m} → {n}")))
            .collect();
        if !bad.is_empty() {
            out.push(format!("materiales que Unreal renombra: {}", short_list(&bad, 6)));
        }
    }
    let hinted: Vec<String> = exported
        .iter()
        .filter(|o| match target {
            Target::Godot => {
                let lower = o.name.to_lowercase();
                GODOT_HINTS.iter().any(|h| lower.ends_with(h))
            }
            Target::Unreal => UNREAL_PREFIXES.iter().any(|p| o.name.starts_with(p)),
            _ => false,
        })
        .map(|o| o.name.clone())
        .collect();
    if !hinted.is_empty() {
        let what = if target == Target::Godot { "terminan en un sufijo" } else { "empiezan por un prefijo" };
        out.push(format!(
            "{} {what} que {engine} interpreta al importar (colisión, cuerpo…): renómbralos o usa el campo collision",
            short_list(&hinted, 6)
        ));
    }

    // Transformaciones.
    for o in &exported {
        let src = &doc.objects[o.mesh_source];
        let m = DMat3::from_mat4(o.world);
        let cols = [m.x_axis, m.y_axis, m.z_axis];
        let lens = cols.map(|c| c.length());
        let sheared = (0..3).any(|i| {
            let j = (i + 1) % 3;
            cols[i].dot(cols[j]).abs() > 1e-6 * lens[i] * lens[j]
        });
        let parent = doc.objects[o.index].parent.as_deref().unwrap_or("su padre");
        if sheared && matches!(target, Target::Unreal | Target::Unity) {
            out.push(format!(
                "'{}': está girado bajo la escala no uniforme de '{parent}' (cizalla): {engine} no la representa \
                 bien; deja uniforme la escala del padre (la forma, con la op scale)",
                o.name
            ));
        }
        let with_collision = src.collision.is_some();
        let non_uniform =
            (lens[0] - lens[1]).abs() > 1e-6 * lens[0] || (lens[0] - lens[2]).abs() > 1e-6 * lens[0];
        if target == Target::Godot && with_collision && (non_uniform || sheared || m.determinant() < 0.0) {
            out.push(format!(
                "'{}': la física de Godot no admite escala no uniforme ni negativa en las colisiones: \
                 pásala a la malla (op scale o mirror) y deja scale uniforme",
                o.name
            ));
        }
    }

    // Mallas: bordes abiertos, tamaño y origen (una vez por malla original).
    let mut seen = HashSet::new();
    for o in &exported {
        if o.mesh.is_empty() || !seen.insert(o.mesh_source) {
            continue;
        }
        let src = &doc.objects[o.mesh_source];
        let open = o.mesh.edge_faces().values().filter(|f| f.len() == 1).count();
        if open > 0 {
            out.push(format!(
                "'{}': malla abierta ({open} bordes): {engine} no dibuja las caras por detrás; \
                 ciérrala o dale grosor (solidify)",
                src.name
            ));
        }
        if target == Target::Unity {
            let verts = crate::trimesh::build_trimesh(&o.mesh, o.smooth_angle).positions.len();
            if verts > 65535 {
                out.push(format!(
                    "'{}': {verts} vértices: Unity la importa con índices de 32 bits (algunos móviles no \
                     los admiten); bájala con simplify o lod",
                    src.name
                ));
            }
        }
        if src.pivot.is_none() {
            if let Some((lo, hi)) = o.mesh.bbox() {
                let margin = 0.05 * (hi - lo).length();
                let outside = (0..3).any(|k| lo[k] - margin > 0.0 || hi[k] + margin < 0.0);
                let distance = DVec3::ZERO.clamp(lo, hi).length();
                if outside {
                    out.push(format!(
                        "'{}': el origen queda fuera de la malla (a {} m): {engine} lo coloca y gira desde \
                         ahí; usa pivot base o center",
                        src.name,
                        fmt_num(distance)
                    ));
                }
            }
        }
    }

    // Materiales.
    let mut transparent: BTreeSet<String> = BTreeSet::new();
    let mut glass: BTreeSet<String> = BTreeSet::new();
    let mut vertex_color = false;
    for o in &exported {
        let mut names: Vec<&str> = o.mesh.material_names.iter().map(String::as_str).collect();
        names.extend(o.material.as_deref());
        for n in names {
            if doc.material(n).is_some_and(|m| m.opacity < 1.0) {
                transparent.insert(n.to_string());
            }
            if doc.material(n).is_some_and(|m| m.transmission > 0.0) {
                glass.insert(n.to_string());
            }
        }
        let baked_color =
            doc.objects[o.mesh_source].baking().is_some_and(|b| b.has(modeleasy_core::BakeMap::Color));
        vertex_color |= o.mesh.has_color() && !baked_color;
    }
    if !transparent.is_empty() {
        let list: Vec<String> = transparent.into_iter().collect();
        out.push(format!(
            "transparentes ({}): {engine} ordena lo transparente por objeto, no por cara; si dos piezas \
             transparentes se cruzan, sepáralas en objetos",
            short_list(&list, 6)
        ));
    }
    if !glass.is_empty() && matches!(target, Target::Godot | Target::Unity) {
        let list: Vec<String> = glass.into_iter().collect();
        out.push(format!(
            "transmiten luz ({}): {engine} no importa KHR_materials_transmission, ior ni volume y los \
             deja opacos; para verlos a través en el juego, baja opacity (blend)",
            short_list(&list, 6)
        ));
    }
    if matches!(target, Target::Unity | Target::Threejs) {
        let wide: Vec<String> = exported
            .iter()
            .filter(|o| o.skin.as_ref().is_some_and(|s| s.wide()))
            .map(|o| doc.objects[o.mesh_source].name.clone())
            .collect();
        if !wide.is_empty() {
            out.push(format!(
                "más de 4 huesos por vértice ({}): {engine} solo lee JOINTS_0; el .glb con este target \
                 se queda con los 4 que más pesan",
                short_list(&wide, 6)
            ));
        }
    }
    if vertex_color && target == Target::Unity {
        out.push("color por vértice: los shaders de Unity no lo usan; con target unity el .glb lo pasa a una paleta (palette)".into());
    }
    if target == Target::Threejs {
        let mut big = Vec::new();
        for m in &doc.materials {
            if m.has_images() {
                let size = crate::texture::MaterialSource::of(doc, m).map(|s| s.size(m)).unwrap_or(0);
                if size > 2048 {
                    big.push(format!("{} ({size} px)", m.name));
                }
            }
        }
        for o in &exported {
            if let Some(b) = doc.objects[o.mesh_source].baking().filter(|b| b.size() > 2048) {
                big.push(format!("bake de {} ({} px)", doc.objects[o.mesh_source].name, b.size()));
            }
        }
        big.dedup();
        if !big.is_empty() {
            out.push(format!("texturas de más de 2048 px, pesadas en móviles: {}", short_list(&big, 6)));
        }
    }

    // LOD y colisiones.
    let lod = exported.iter().any(|o| doc.objects[o.mesh_source].lod.is_some());
    let collision: Vec<CollisionShape> = exported
        .iter()
        .filter_map(|o| doc.objects[o.mesh_source].collision.as_ref().map(|c| c.shape))
        .collect();
    if lod {
        notes.push(
            match target {
                Target::Godot => "lod: Godot hace sus propios LOD al importar y no lee los del .glb (con target godot va solo el LOD0)",
                Target::Unity => "lod: Unity no lee MSFT_lod; van como hijos _LOD0, _LOD1… para juntarlos en un LOD Group",
                Target::Unreal => "lod: van como hijos _LOD0, _LOD1…; en Unreal impórtalos como LOD de la malla o usa su reducción automática",
                Target::Threejs => "lod: MSFT_lod necesita un plugin de GLTFLoader (three-gltf-extensions); sin él se ve el LOD0",
            }
            .into(),
        );
    }
    if !collision.is_empty() {
        let note = match target {
            Target::Godot => None,
            Target::Unity => Some(
                "colisiones: Unity no crea colisionadores desde el .glb; añade un MeshCollider (convex) a cada \
                 <objeto>_colN y quítale el MeshRenderer",
            ),
            Target::Unreal if collision.contains(&CollisionShape::Mesh) => Some(
                "colisiones: Unreal no tiene prefijo para la forma mesh (va como <objeto>_colN visible); \
                 usa la colisión compleja (Use Complex As Simple) o hull/convex",
            ),
            Target::Unreal => None,
            Target::Threejs => Some(
                "colisiones: las piezas <objeto>_colN llevan userData.collision; créalas en tu motor de física \
                 (rapier, cannon-es) y ocúltalas",
            ),
        };
        notes.extend(note.map(String::from));
    }
    // Copias de scatter: instancias en el .glb donde el motor las lee.
    let copies: usize = exported
        .iter()
        .flat_map(|o| o.mesh.copies.iter().filter(|c| c.intact(&o.mesh)))
        .map(|c| c.matrices.len())
        .sum();
    if copies > 0 {
        notes.push(match target {
            Target::Godot | Target::Unreal => format!(
                "scatter: {} no lee EXT_mesh_gpu_instancing; las {copies} copias van como caras de la malla",
                target.label()
            ),
            Target::Unity => format!("scatter: {copies} copias como instancias (EXT_mesh_gpu_instancing; glTFast 5 o posterior)"),
            Target::Threejs => {
                format!("scatter: {copies} copias como instancias (EXT_mesh_gpu_instancing): GLTFLoader las carga como InstancedMesh")
            }
        });
    }
    // Esqueletos y animaciones.
    for o in &exported {
        let Some(sk) = doc.skeleton_of(o.index) else {
            continue;
        };
        let roots: Vec<&str> =
            sk.bones.iter().filter(|b| b.parent.is_none()).map(|b| b.name.as_str()).collect();
        if target == Target::Unreal && roots.len() > 1 {
            out.push(format!(
                "'{}': Unreal necesita un solo hueso raíz y hay {} ({}); añade uno (deform false) y cuelga de él los demás",
                o.name,
                roots.len(),
                short_list(&roots.iter().map(|r| r.to_string()).collect::<Vec<_>>(), 4)
            ));
        }
        let m = DMat3::from_mat4(o.world);
        let lens = [m.x_axis.length(), m.y_axis.length(), m.z_axis.length()];
        if (lens[0] - lens[1]).abs() > 1e-6 * lens[0] || (lens[0] - lens[2]).abs() > 1e-6 * lens[0] {
            out.push(format!(
                "'{}': esqueleto bajo una escala no uniforme: los huesos giran deformados en los motores; \
                 pasa la escala a la malla (op scale)",
                o.name
            ));
        }
    }
    let looping: Vec<String> = doc.animations.iter().filter(|a| a.looping).map(|a| a.name.clone()).collect();
    if !doc.animations.is_empty() {
        let names: Vec<String> = doc.animations.iter().map(|a| a.name.clone()).collect();
        let mut note = format!("animaciones ({}) van en el .glb", short_list(&names, 6));
        if !looping.is_empty() {
            note += &match target {
                Target::Godot => {
                    "; las de loop se llaman <nombre>-loop y Godot las importa en bucle".to_string()
                }
                Target::Unity => {
                    "; glTF no guarda el bucle: marca Loop Time en los clips de las de loop".to_string()
                }
                Target::Unreal => {
                    "; glTF no guarda el bucle: activa Loop en la Animation Sequence de las de loop"
                        .to_string()
                }
                Target::Threejs => {
                    "; las de loop llevan extras.loop: action.setLoop(THREE.LoopRepeat)".to_string()
                }
            };
        }
        notes.push(note);
    }
    if target == Target::Unreal {
        notes.push("unidades: Unreal mide en cm; su importador convierte el .glb (en metros) y el .obj se escribe en cm".into());
    }
    EngineReport { warnings: out, notes }
}

/// `check` como texto: «Para Godot: sin avisos» o una línea por aviso (!) y por nota (·).
pub fn report(doc: &Document, scene: &EvaluatedScene, target: Target) -> String {
    let r = check(doc, scene, target);
    let mut s = format!("Para {}:", target.label());
    if r.warnings.is_empty() {
        s += " sin avisos";
    }
    for l in &r.warnings {
        s += &format!("\n  ! {l}");
    }
    for l in &r.notes {
        s += &format!("\n  · {l}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(json: &str) -> (Document, EvaluatedScene) {
        let doc = Document::from_json(json).unwrap();
        let scene = crate::evaluate(&doc).unwrap();
        (doc, scene)
    }

    #[test]
    fn pivot_anchors_follow_the_box() {
        let (doc, scene) = scene(
            r#"{"name": "x", "objects": [
            {"name": "a", "pivot": "base", "ops": [{"op": "cube", "size": [2, 4, 2]}, {"op": "translate", "offset": [1, 3, 0]}]},
            {"name": "b", "instance_of": "a", "position": [5, 0, 0]},
            {"name": "c", "pivot": [0, 1, 2], "ops": [{"op": "cube"}]}]}"#,
        );
        assert_eq!(object_pivot(&doc, &scene, 0), DVec3::new(1.0, 1.0, 0.0));
        assert_eq!(object_pivot(&doc, &scene, 1), DVec3::new(1.0, 1.0, 0.0));
        assert_eq!(object_pivot(&doc, &scene, 2), DVec3::new(0.0, 1.0, 2.0));
        let mut doc2 = doc.clone();
        doc2.objects[0].pivot = Some(Pivot::Anchor(PivotAnchor::Top));
        assert_eq!(object_pivot(&doc2, &scene, 0), DVec3::new(1.0, 5.0, 0.0));
    }

    #[test]
    fn scatter_copies_are_instances_where_the_engine_reads_them() {
        let (doc, scene) = scene(
            r#"{"name": "x", "objects": [
            {"name": "suelo", "ops": [{"op": "plane", "size": [4, 4]},
                {"op": "scatter", "object": "poste", "count": 12, "select": "top"}]},
            {"name": "poste", "visible": false, "ops": [{"op": "cube", "size": [0.1, 0.5, 0.1]}]}]}"#,
        );
        assert!(report(&doc, &scene, Target::Godot).contains("Godot no lee EXT_mesh_gpu_instancing; las 12 copias"));
        assert!(report(&doc, &scene, Target::Unreal).contains("Unreal no lee EXT_mesh_gpu_instancing"));
        assert!(report(&doc, &scene, Target::Threejs).contains("12 copias como instancias"));
    }

    #[test]
    fn checks_depend_on_the_engine() {
        let (doc, scene) = scene(
            r##"{"name": "x", "materials": [{"name": "vidrio", "color": "#88ccff", "opacity": 0.4, "transmission": 0.6}],
            "objects": [
            {"name": "caja.001", "ops": [{"op": "cube"}, {"op": "translate", "offset": [0, 3, 0]}]},
            {"name": "caja_001", "ops": [{"op": "plane"}], "material": "vidrio"},
            {"name": "padre", "scale": [1, 3, 1], "ops": [{"op": "cube"}]},
            {"name": "hijo", "parent": "padre", "rotation": [0, 0, 30], "collision": {"shape": "box"},
             "lod": {"levels": [0.5]}, "ops": [{"op": "cube"}]},
            {"name": "muro-col", "ops": [{"op": "cube"}]}]}"##,
        );
        let godot = report(&doc, &scene, Target::Godot);
        assert!(godot.contains("caja.001 → caja_001"), "{godot}");
        assert!(godot.contains("caja.001 y caja_001"), "{godot}");
        assert!(godot.contains("muro-col"), "{godot}");
        assert!(godot.contains("'hijo': la física de Godot"), "{godot}");
        assert!(godot.contains("'caja_001': malla abierta"), "{godot}");
        assert!(godot.contains("'caja.001': el origen queda fuera"), "{godot}");
        assert!(godot.contains("transparentes (vidrio)"), "{godot}");
        assert!(godot.contains("transmiten luz (vidrio)"), "{godot}");
        assert!(godot.contains("· lod: Godot"), "{godot}");
        assert!(!godot.contains("cizalla"), "{godot}");

        let unreal = report(&doc, &scene, Target::Unreal);
        assert!(unreal.contains("'hijo': está girado"), "{unreal}");
        assert!(unreal.contains("unidades"), "{unreal}");
        assert!(!unreal.contains("muro-col"), "{unreal}");

        let three = report(&doc, &scene, Target::Threejs);
        assert!(three.contains("caja.001 → caja001"), "{three}");
        assert!(three.contains("userData.collision"), "{three}");
        assert!(!three.contains("transmiten luz"), "{three}");

        let unity = report(&doc, &scene, Target::Unity);
        assert!(!unity.contains("cambia estos nombres"), "{unity}");
        assert!(unity.contains("MeshCollider"), "{unity}");
        assert!(Target::parse("blender").is_err());
    }
}
