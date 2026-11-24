//! Pruebas opcionales con importadores de verdad: los ejemplos de `examples/`
//! se exportan a `.glb` para cada motor (y sin motor) y se pasan por
//! gltf-validator de Khronos, por GLTFLoader de three.js (en Node, con las
//! animaciones reproducidas por AnimationMixer) y por el importador de Godot
//! sin interfaz. Sin `MODELEASY_ENGINES` no hacen nada; la carpeta la prepara
//! `tests/motores/instalar.sh` (node_modules con three y gltf-validator, y el
//! ejecutable `godot`):
//!
//! ```sh
//! sh crates/modeleasy-io/tests/motores/instalar.sh
//! MODELEASY_ENGINES=~/.cache/modeleasy-engines cargo test -p modeleasy-io --test motores
//! ```

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use glam::DVec3;
use modeleasy_core::Document;
use modeleasy_geom::{evaluate, EvaluatedScene};
use modeleasy_io::{ExportOptions, LodExport, Target};
use serde_json::{json, Value};

/// La carpeta de los motores, o None (y la prueba no hace nada).
fn engines() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("MODELEASY_ENGINES")?);
    assert!(
        dir.join("node_modules/three").is_dir() && dir.join("node_modules/gltf-validator").is_dir() && dir.join("godot").is_file(),
        "{} no está preparada: sh crates/modeleasy-io/tests/motores/instalar.sh {}",
        dir.display(),
        dir.display()
    );
    Some(dir)
}

fn scripts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/motores")
}

/// Un ejemplo exportado para un motor.
struct Export {
    path: PathBuf,
    target: Option<Target>,
    options: ExportOptions,
    doc: Document,
    scene: EvaluatedScene,
    /// El JSON del .glb.
    json: Value,
}

impl Export {
    fn file_name(&self) -> String {
        self.path.file_name().unwrap().to_string_lossy().into_owned()
    }

    /// Nodos del .glb que cuelgan de la escena.
    fn scene_nodes(&self) -> Vec<&Value> {
        let nodes = self.json["nodes"].as_array().cloned().unwrap_or_default();
        let mut out = Vec::new();
        let mut stack: Vec<u64> = self.json["scenes"][0]["nodes"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
        while let Some(i) = stack.pop() {
            let node = &self.json["nodes"][i as usize];
            stack.extend(node["children"].as_array().into_iter().flatten().filter_map(Value::as_u64));
            out.push(node);
        }
        assert!(out.len() <= nodes.len());
        out
    }

    fn count_nodes(&self, has: impl Fn(&Value) -> bool) -> usize {
        self.scene_nodes().into_iter().filter(|n| has(n)).count()
    }

    /// Copias de los nodos con EXT_mesh_gpu_instancing.
    fn instance_count(&self) -> usize {
        self.scene_nodes()
            .into_iter()
            .filter_map(|n| n["extensions"]["EXT_mesh_gpu_instancing"]["attributes"]["TRANSLATION"].as_u64())
            .map(|a| self.json["accessors"][a as usize]["count"].as_u64().unwrap() as usize)
            .sum()
    }

    /// Pide extensiones que Godot no lee (EXT_mesh_gpu_instancing): sin
    /// motor solo se exporta así lo que no va a Godot.
    fn needs_more_than_godot(&self) -> bool {
        self.json.get("extensionsRequired").is_some()
    }

    fn animation_names(&self) -> Vec<String> {
        self.json["animations"].as_array().into_iter().flatten().map(|a| a["name"].as_str().unwrap().to_string()).collect()
    }

    fn morph_names(&self) -> BTreeSet<String> {
        let meshes = self.json["meshes"].as_array().cloned().unwrap_or_default();
        meshes
            .iter()
            .flat_map(|m| m["extras"]["targetNames"].as_array().cloned().unwrap_or_default())
            .map(|n| n.as_str().unwrap().to_string())
            .collect()
    }
}

fn target_label(target: Option<Target>) -> &'static str {
    match target {
        None => "sin-motor",
        Some(Target::Godot) => "godot",
        Some(Target::Unity) => "unity",
        Some(Target::Unreal) => "unreal",
        Some(Target::Threejs) => "threejs",
    }
}

fn json_chunk(bytes: &[u8]) -> Value {
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&bytes[20..20 + len]).unwrap()
}

/// Todos los ejemplos exportados para cada motor (una vez por proceso).
fn exports() -> &'static [Export] {
    static EXPORTS: OnceLock<Vec<Export>> = OnceLock::new();
    EXPORTS.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("modeleasy-motores-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&examples)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        paths.sort();
        let mut out = Vec::new();
        for path in paths {
            let doc = Document::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let scene = evaluate(&doc).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            for target in [None, Some(Target::Godot), Some(Target::Unity), Some(Target::Unreal), Some(Target::Threejs)] {
                let options = ExportOptions::for_target(target, &scene);
                let file = dir.join(format!("{stem}-{}.glb", target_label(target)));
                modeleasy_io::export_with(&doc, &scene, &file, options).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
                let json = json_chunk(&std::fs::read(&file).unwrap());
                out.push(Export { path: file, target, options, doc: doc.clone(), scene: scene.clone(), json });
            }
        }
        out
    })
}

/// Ejecuta `cmd` con `input` en la entrada y devuelve su salida, o falla con
/// lo que dijo por la salida de errores.
fn run(mut cmd: Command, input: &str) -> String {
    let what = format!("{cmd:?}");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{what}: {e}"));
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{what}: {}\n{stdout}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    stdout
}

/// Caja de las mallas visibles de `doc` en la pose de `anim` en `t`.
fn posed_box(doc: &Document, scene: &EvaluatedScene, anim: Option<&str>, t: f64) -> Option<(DVec3, DVec3)> {
    let posed = modeleasy_geom::anim::pose_scene(doc, scene, anim.and_then(|a| doc.animation(a)), t);
    posed
        .objects
        .iter()
        .filter(|o| o.visible)
        .filter_map(|o| modeleasy_geom::report::world_bbox(&posed, &o.name))
        .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
}

fn scene_box(e: &Export, anim: &str, t: f64) -> Option<(DVec3, DVec3)> {
    posed_box(&e.doc, &e.scene, Some(anim), t)
}

/// Caja en reposo como la guarda el `.glb`: sin las restricciones, que en
/// ModelEasy actúan también sin animación (las poses animadas sí las llevan).
fn rest_box(e: &Export) -> Option<(DVec3, DVec3)> {
    let mut doc = e.doc.clone();
    for sk in doc.objects.iter_mut().filter_map(|o| o.skeleton.as_mut()) {
        sk.constraints.clear();
    }
    posed_box(&doc, &e.scene, None, 0.0)
}

fn vec3(v: &Value) -> DVec3 {
    DVec3::new(v[0].as_f64().unwrap(), v[1].as_f64().unwrap(), v[2].as_f64().unwrap())
}

fn assert_box(seen: &Value, expected: Option<(DVec3, DVec3)>, what: &str) {
    let Some((lo, hi)) = expected else {
        assert!(seen.is_null(), "{what}: caja sin mallas {seen}");
        return;
    };
    assert!(!seen.is_null(), "{what}: el motor no ve ninguna malla");
    let (slo, shi) = (vec3(&seen["lo"]), vec3(&seen["hi"]));
    let err = (slo - lo).abs().max((shi - hi).abs()).max_element();
    assert!(err < 2e-3, "{what}: el motor ve {slo}..{shi}, ModelEasy {lo}..{hi}");
}

/// Tiempos de muestra de una animación: en la rejilla de 30 fps del .glb, sin
/// el final de las que se repiten (ahí vuelven a empezar).
fn samples(doc: &Document, name: &str) -> Vec<f64> {
    let a = doc.animation(name).unwrap();
    let d = a.duration();
    let frame = |t: f64| (t * 30.0).round() / 30.0;
    let mut out = vec![0.0, frame(d / 3.0), frame(2.0 * d / 3.0)];
    if !a.looping {
        out.push(d);
    }
    out.dedup();
    out
}

#[test]
fn khronos_validator_finds_no_problems() {
    let Some(dir) = engines() else { return };
    let mut cmd = Command::new("node");
    cmd.arg(scripts().join("validar.mjs")).arg(&dir).args(exports().iter().map(|e| &e.path));
    let reports: Value = serde_json::from_str(&run(cmd, "")).unwrap();
    let mut problems = Vec::new();
    for r in reports.as_array().unwrap() {
        for m in r["messages"].as_array().unwrap() {
            let kind = if m["severity"] == 0 { "error" } else { "aviso" };
            problems.push(format!("{} {kind} {} {}: {}", r["file"], m["code"], m["pointer"], m["message"]));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn threejs_loads_and_plays_like_the_preview() {
    let Some(dir) = engines() else { return };
    let request: Vec<Value> = exports()
        .iter()
        .map(|e| {
            let samples: Vec<Value> = e
                .doc
                .animations
                .iter()
                .flat_map(|a| samples(&e.doc, &a.name).into_iter().map(|t| json!([exported_animation(e, &a.name), t])))
                .collect();
            json!({"file": e.path, "samples": samples})
        })
        .collect();
    let mut cmd = Command::new("node");
    cmd.arg(scripts().join("three.mjs")).arg(&dir);
    let seen: Value = serde_json::from_str(&run(cmd, &Value::from(request).to_string())).unwrap();
    for (e, r) in exports().iter().zip(seen.as_array().unwrap()) {
        let what = e.file_name();
        assert!(r["error"].is_null(), "{what}: {}", r["error"]);
        let warnings = r["warnings"].as_array().unwrap();
        assert!(warnings.is_empty(), "{what}: avisos de GLTFLoader {warnings:?}");

        assert_box(&r["rest"], rest_box(e), &format!("{what} en reposo"));
        for p in r["poses"].as_array().unwrap() {
            let (anim, t) = (p["anim"].as_str().unwrap(), p["t"].as_f64().unwrap());
            assert!(p["missing"].is_null(), "{what}: three no encuentra la animación {anim}");
            let name = e.doc.animations.iter().find(|a| exported_animation(e, &a.name) == anim).unwrap().name.clone();
            assert_box(&p["box"], scene_box(e, &name, t), &format!("{what} {anim} t={t}"));
        }

        let names: Vec<&str> = r["animations"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect();
        assert_eq!(names, e.animation_names(), "{what}: animaciones");
        for (a, seen) in e.doc.animations.iter().zip(r["animations"].as_array().unwrap()) {
            let d = seen["duration"].as_f64().unwrap();
            assert!((d - a.duration()).abs() < 1e-4, "{what} {}: dura {d} y no {}", a.name, a.duration());
        }
        assert_eq!(r["cameras"].as_u64().unwrap() as usize, e.count_nodes(|n| n.get("camera").is_some()), "{what}: cámaras");
        assert_eq!(
            r["lights"].as_u64().unwrap() as usize,
            e.count_nodes(|n| n["extensions"].get("KHR_lights_punctual").is_some()),
            "{what}: luces"
        );
        assert_eq!(r["skins"].as_u64().unwrap() as usize, e.count_nodes(|n| n.get("skin").is_some()), "{what}: skins");
        assert_eq!(r["instances"].as_u64().unwrap() as usize, e.instance_count(), "{what}: copias instanciadas");
        assert_eq!(
            r["collisions"].as_array().unwrap().len(),
            e.count_nodes(|n| n["extras"].get("collision").is_some()),
            "{what}: colisiones"
        );
        let morphs: BTreeSet<String> = r["morphs"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();
        assert_eq!(morphs, e.morph_names(), "{what}: formas clave");

        // El vidrio llega como vidrio (con la paleta, los materiales se juntan y cambian de nombre).
        for m in e.doc.materials.iter().filter(|m| m.transmission > 0.0) {
            let Some(seen) = r["materials"].get(&m.name) else { continue };
            assert_eq!(seen["type"], "MeshPhysicalMaterial", "{what} {}", m.name);
            assert!((seen["transmission"].as_f64().unwrap() - m.transmission as f64).abs() < 1e-6, "{what} {}: {seen}", m.name);
            assert!((seen["ior"].as_f64().unwrap() - m.ior as f64).abs() < 1e-6, "{what} {}: {seen}", m.name);
            // thickness 0 pide vidrio de pared fina (sin volumen).
            let thick = seen["thickness"].as_f64().unwrap() > 0.0;
            assert_eq!(thick, m.thickness != Some(0.0), "{what} {}: {seen}", m.name);
        }
    }
}

/// Nombre de la animación en el .glb (con target godot, las que se repiten
/// llevan `-loop`).
fn exported_animation(e: &Export, name: &str) -> String {
    let looping = e.doc.animation(name).is_some_and(|a| a.looping);
    if e.options.loop_suffix && looping {
        format!("{name}-loop")
    } else {
        name.to_string()
    }
}

#[test]
fn godot_imports_what_was_exported() {
    let Some(dir) = engines() else { return };
    // Godot lee los sufijos de colisión y bucle; sin motor los nombres de
    // colisión son los mismos.
    let chosen: Vec<&Export> = exports()
        .iter()
        .filter(|e| matches!(e.target, None | Some(Target::Godot)) && !e.needs_more_than_godot())
        .collect();
    assert!(exports().iter().filter(|e| e.target == Some(Target::Godot)).all(|e| !e.needs_more_than_godot()));
    let project = std::env::temp_dir().join(format!("modeleasy-godot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("project.godot"), "config_version=5\n\n[application]\nconfig/name=\"modeleasy\"\n").unwrap();
    std::fs::copy(scripts().join("revisar.gd"), project.join("revisar.gd")).unwrap();
    for e in &chosen {
        std::fs::copy(&e.path, project.join(e.file_name())).unwrap();
    }
    let godot = dir.join("godot");
    let import = Command::new(&godot).args(["--headless", "--import", "--path"]).arg(&project).output().unwrap();
    let log = String::from_utf8_lossy(&import.stdout).into_owned() + &String::from_utf8_lossy(&import.stderr);
    assert!(import.status.success(), "godot --import: {}\n{log}", import.status);
    let errors: Vec<&str> = log.lines().filter(|l| l.contains("ERROR")).collect();
    assert!(errors.is_empty(), "errores al importar:\n{log}");

    let mut cmd = Command::new(&godot);
    cmd.args(["--headless", "--path"]).arg(&project).args(["--script", "res://revisar.gd"]);
    let out = run(cmd, "");
    let line = out.lines().find_map(|l| l.strip_prefix("MODELEASY_JSON ")).unwrap_or_else(|| panic!("sin resultado:\n{out}"));
    let seen: Value = serde_json::from_str(line).unwrap();
    for e in chosen {
        let what = e.file_name();
        let r = &seen[&what];
        assert!(r["error"].is_null(), "{what}: {}", r["error"]);

        // Las animaciones con -loop pierden el sufijo y se repiten.
        let anims = r["animations"].as_object().cloned().unwrap_or_default();
        assert_eq!(anims.len(), e.doc.animations.len(), "{what}: animaciones {anims:?}");
        for a in &e.doc.animations {
            let name = if e.options.loop_suffix { a.name.clone() } else { exported_animation(e, &a.name) };
            let seen = anims.get(&name).unwrap_or_else(|| panic!("{what}: falta la animación {name} en {anims:?}"));
            assert!((seen["length"].as_f64().unwrap() - a.duration()).abs() < 1e-3, "{what} {name}: {seen}");
            if e.options.loop_suffix {
                assert_eq!(seen["loop"], a.looping, "{what} {name}: bucle");
            }
        }

        // Cada pieza de colisión es una forma de un cuerpo estático, sin malla.
        let collisions = e.count_nodes(|n| n["extras"].get("collision").is_some());
        let shapes = r["shapes"].as_array().unwrap();
        assert_eq!(shapes.len(), collisions, "{what}: formas de colisión {shapes:?}");
        assert!(shapes.iter().all(|s| s != "ninguna"), "{what}: {shapes:?}");
        assert_eq!(r["bodies"].as_u64().unwrap() > 0, collisions > 0, "{what}: cuerpos");

        let skins = e.count_nodes(|n| n.get("skin").is_some());
        assert_eq!(r["skinned"].as_u64().unwrap() as usize, skins, "{what}: mallas con skin");
        let joints: usize = e.json["skins"].as_array().into_iter().flatten().map(|s| s["joints"].as_array().unwrap().len()).sum();
        let bones: u64 = r["bones"].as_array().unwrap().iter().map(|b| b.as_u64().unwrap()).sum();
        assert!(bones as usize >= joints.min(1), "{what}: {bones} huesos para {joints} articulaciones");
        assert_eq!(r["cameras"].as_u64().unwrap() as usize, e.count_nodes(|n| n.get("camera").is_some()), "{what}: cámaras");

        // La caja en reposo de lo que no tiene skin (los LOD de Godot son
        // suyos y su caja de una malla con formas clave las abarca todas).
        if skins == 0 && e.options.lods != LodExport::Nodes && e.morph_names().is_empty() {
            let b = &r["box"];
            let seen = if b.is_null() { Value::Null } else { json!({"lo": [b[0], b[1], b[2]], "hi": [b[3], b[4], b[5]]}) };
            assert_box(&seen, rest_box(e), &format!("{what} en Godot"));
        }
    }
}
