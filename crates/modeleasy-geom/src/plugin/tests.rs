use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use modeleasy_core::{Document, Op};
use serde_json::json;

use super::*;
use crate::eval::{self, Context};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("modeleasy-plugin-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const MESA: &str = r#"{
  "description": "Mesa de cuatro patas",
  "params": {
    "ancho": {"default": 1.2, "min": 0.1, "doc": "en X"},
    "fondo": {"default": 0.7, "min": 0.1},
    "alto": {"default": 0.75, "min": 0.1},
    "grosor": {"default": 0.04},
    "pata": {"default": 0.06},
    "material": {"default": "madera"}
  },
  "ops": [
    {"op": "cube", "size": ["$ancho", "$grosor", "$fondo"], "center": "=vec(0, $alto - $grosor / 2, 0)", "tag": "tablero"},
    {"op": "cube", "size": ["$pata", "=$alto - $grosor", "$pata"],
     "center": ["=$ancho / 2 - $pata", "=($alto - $grosor) / 2", "=$fondo / 2 - $pata"], "tag": "pata"},
    {"op": "mirror", "axis": "x", "bisect": false, "select": "pata"},
    {"op": "mirror", "axis": "z", "bisect": false, "select": "pata"},
    {"op": "material", "name": "$material", "select": "$select"}
  ]
}"#;

fn ops(json: serde_json::Value) -> Vec<Op> {
    serde_json::from_value(json).unwrap()
}

fn eval_in(dir: &Path, list: &[Op]) -> Result<Mesh, String> {
    let ctx = Context { base_dir: Some(dir), ..Context::alone() };
    eval::evaluate_ops_with(list, ctx)
}

#[test]
fn ops_plugin_substitutes_params_and_expressions() {
    let dir = temp_dir("mesa");
    write(&dir.join("plugins/mesa.json"), MESA);
    let mesh = eval_in(&dir, &ops(json!([{"op": "plugin", "name": "mesa", "params": {"alto": 0.9}}]))).unwrap();
    assert_eq!(mesh.faces.len(), 6 * 5);
    let r = crate::analyze(&mesh);
    let (lo, hi) = r.bbox.unwrap();
    assert!((hi.y - 0.9).abs() < 1e-9 && lo.y.abs() < 1e-9, "{lo} {hi}");
    assert!((hi.x - 0.6).abs() < 1e-9 && (hi.z - 0.35).abs() < 1e-9, "{hi}");
    assert_eq!(r.boundary_edges, 0);
    assert!(mesh.find_tag("tablero").is_some() && mesh.material_names == ["madera"]);

    // $select lleva la selección de la op (aquí, al material).
    let mesh = eval_in(
        &dir,
        &ops(json!([{"op": "cube"}, {"op": "plugin", "name": "mesa", "params": {"material": "roble"}, "select": "pata"}])),
    )
    .unwrap();
    let roble = mesh.material_names.iter().position(|m| m == "roble").unwrap() as u16;
    let pata = mesh.find_tag("pata").unwrap();
    for f in &mesh.faces {
        assert_eq!(f.material == Some(roble), f.has_tag(pata));
    }
}

#[test]
fn params_are_checked() {
    let dir = temp_dir("params");
    write(&dir.join("plugins/mesa.json"), MESA);
    write(
        &dir.join("plugins/fila/plugin.json"),
        r#"{"params": {"n": {"default": 3, "min": 1, "max": 50}, "paso": {}},
            "ops": [{"op": "cube", "size": [0.5, 0.5, 0.5]}, {"op": "array", "count": "$n", "offset": "=vec($paso, 0, 0)"}]}"#,
    );
    let run = |v: serde_json::Value| eval_in(&dir, &ops(json!([v])));
    let e = run(json!({"op": "plugin", "name": "mesa", "params": {"altura": 1}})).unwrap_err();
    assert!(e.contains("'altura'") && e.contains("alto=0.75"), "{e}");
    let e = run(json!({"op": "plugin", "name": "mesa", "params": {"alto": "uno"}})).unwrap_err();
    assert!(e.contains("un número"), "{e}");
    let e = run(json!({"op": "plugin", "name": "mesa", "params": {"ancho": 0.01}})).unwrap_err();
    assert!(e.contains("fuera de"), "{e}");
    let e = run(json!({"op": "plugin", "name": "fila"})).unwrap_err();
    assert!(e.contains("falta el parámetro 'paso'"), "{e}");
    let e = run(json!({"op": "plugin", "name": "fila", "params": {"n": 2.5, "paso": 1}})).unwrap_err();
    assert!(e.contains("entero"), "{e}");
    // Un entero que llega como 4.0 vale (la interfaz edita números).
    let m = run(json!({"op": "plugin", "name": "fila", "params": {"n": 4.0, "paso": 1}})).unwrap();
    assert_eq!(m.faces.len(), 24);
    let e = run(json!({"op": "plugin", "name": "silla"})).unwrap_err();
    // (Otros tests añaden carpetas de confianza con más plugins.)
    assert!(e.contains("no hay plugin 'silla'") && e.contains("fila, ") && e.contains("mesa"), "{e}");
    let names: Vec<String> = list(Some(&dir))
        .into_iter()
        .filter(|(_, p)| p.as_ref().is_ok_and(|p| p.manifest.starts_with(&dir)))
        .map(|(n, _)| n)
        .collect();
    assert_eq!(names, ["fila", "mesa"]);
    assert!(catalog_text(Some(&dir)).contains("mesa (ops): Mesa de cuatro patas. parámetros: alto=0.75"));
}

#[test]
fn bad_templates_and_cycles_fail_with_the_op() {
    let dir = temp_dir("malos");
    write(&dir.join("plugins/raro.json"), r#"{"ops": [{"op": "cube", "size": "$lado"}]}"#);
    write(&dir.join("plugins/otro.json"), r#"{"ops": [{"op": "boolean", "operation": "union", "object": "x"}]}"#);
    write(&dir.join("plugins/ciclo.json"), r#"{"ops": [{"op": "cube"}, {"op": "plugin", "name": "ciclo"}]}"#);
    write(&dir.join("plugins/ambos.json"), r#"{"ops": [], "command": ["true"]}"#);
    let run = |name: &str| eval_in(&dir, &ops(json!([{"op": "plugin", "name": name}]))).unwrap_err();
    let e = run("raro");
    assert!(e.contains("$lado no es un parámetro"), "{e}");
    assert!(run("otro").contains("no puede ir en un plugin"));
    let e = run("ciclo");
    assert!(e.contains("más de 8 plugins"), "{e}");
    assert!(run("ambos").contains("ops o command"));
    assert!(run("../x").contains("inválido"));
    // Un ciclo tiene clave (no se queda colgado calculándola).
    let cycle = ops(json!([{"op": "plugin", "name": "ciclo"}]));
    assert!(eval::ops_key(&cycle, Context { base_dir: Some(&dir), ..Context::alone() }).is_some());
}

#[test]
fn substitution_inside_text() {
    let mut vars = Map::new();
    vars.insert("a".into(), json!(2));
    vars.insert("v".into(), json!([1, 2, 3]));
    vars.insert("s".into(), json!("borde"));
    assert_eq!(substitute_str("$v", &vars).unwrap(), json!([1, 2, 3]));
    assert_eq!(substitute_str("0.1 * noise(p * $a)", &vars).unwrap(), json!("0.1 * noise(p * 2)"));
    assert_eq!(substitute_str("${s}", &vars).ok(), None);
    assert_eq!(substitute_str("$s_2", &vars).ok(), None);
    assert_eq!(substitute_str("=$a * 3", &vars).unwrap(), json!(6));
    assert_eq!(substitute_str("=$a / 4", &vars).unwrap(), json!(0.5));
    assert_eq!(substitute_str("=$v * $a", &vars).unwrap(), json!([2.0, 4.0, 6.0]));
    assert_eq!(substitute_str("cuesta $$5", &vars).unwrap(), json!("cuesta $5"));
}

/// Una carpeta de confianza con un programa.
fn program(dir: &Path, name: &str, manifest: &str, script: &str) {
    write(&dir.join(name).join("plugin.json"), manifest);
    write(&dir.join(name).join("run.sh"), script);
}

const TETRA: &str = r#"{"add":{"vertices":[[0,0,0],[1,0,0],[0,1,0],[0,0,1]],"faces":[
  {"verts":[0,2,1],"tags":["base"]},{"verts":[0,1,3]},{"verts":[0,3,2]},{"verts":[1,2,3],"material":"rojo"}]}}"#;

#[test]
fn programs_add_or_replace_the_mesh() {
    let user = temp_dir("usuario");
    trust(&user);
    let scene = temp_dir("escena-programa");
    program(&user, "tetra", r#"{"params": {"n": {"default": 1}}, "command": ["sh", "run.sh"]}"#, &format!("cat > /dev/null\nprintf '%s' '{TETRA}'\n"));
    // Devuelve la malla que recibe (sin los params): la misma malla.
    program(
        &user,
        "eco",
        r#"{"command": ["sh", "run.sh"], "reads_mesh": true}"#,
        "sed -e 's/^{\"params\":{},/{/' -e 's/,\"params\":{}}$/}/'\n",
    );
    program(&user, "falla", r#"{"command": ["sh", "run.sh"]}"#, "echo 'algo salió mal' >&2\nexit 3\n");
    program(&user, "lento", r#"{"command": ["sh", "run.sh"], "timeout": 0.3}"#, "sleep 5\n");
    program(&user, "basura", r#"{"command": ["sh", "run.sh"]}"#, "echo hola\n");
    program(&user, "fuera", r#"{"command": ["sh", "run.sh"]}"#, "printf '%s' '{\"add\":{\"vertices\":[[0,0,0]],\"faces\":[{\"verts\":[0,1,2]}]}}'\n");

    let m = eval_in(&scene, &ops(json!([{"op": "plugin", "name": "tetra"}]))).unwrap();
    let r = crate::analyze(&m);
    assert!(r.issues().is_empty(), "{:?}", r.issues());
    assert!((r.volume.unwrap() - 1.0 / 6.0).abs() < 1e-9);
    assert!(m.find_tag("base").is_some() && m.material_names == ["rojo"]);

    let before = eval_in(&scene, &ops(json!([{"op": "cube"}, {"op": "uv"}]))).unwrap();
    let after = eval_in(&scene, &ops(json!([{"op": "cube"}, {"op": "uv"}, {"op": "plugin", "name": "eco", "select": "top"}]))).unwrap();
    assert_eq!(after.positions, before.positions);
    assert_eq!(after.faces.len(), 6);
    for (a, b) in after.faces.iter().zip(&before.faces) {
        assert_eq!(a.verts, b.verts);
        assert_eq!(a.uv, b.uv);
        let names = |m: &Mesh, f: &Face| f.tags.iter().map(|&t| m.tag_names[t as usize].clone()).collect::<Vec<_>>();
        assert_eq!(names(&after, a), names(&before, b));
    }

    let run = |name: &str| eval_in(&scene, &ops(json!([{"op": "plugin", "name": name}]))).unwrap_err();
    let e = run("falla");
    assert!(e.contains("algo salió mal"), "{e}");
    let t = std::time::Instant::now();
    assert!(run("lento").contains("tardó más de 0.3 s"));
    assert!(t.elapsed().as_secs_f64() < 3.0);
    assert!(run("basura").contains("no es JSON"));
    assert!(run("fuera").contains("el vértice 1 no existe"));

    // En la carpeta de la escena, un programa no se ejecuta.
    program(&scene.join("plugins"), "local", r#"{"command": ["sh", "run.sh"]}"#, &format!("printf '%s' '{TETRA}'\n"));
    let e = run("local");
    assert!(e.contains("por seguridad"), "{e}");
}

#[test]
fn stamps_follow_the_plugin_files() {
    let dir = temp_dir("versiones");
    write(&dir.join("plugins/caja.json"), r#"{"ops": [{"op": "cube"}, {"op": "plugin", "name": "dentro"}]}"#);
    write(&dir.join("plugins/dentro.json"), r#"{"ops": [{"op": "flip"}]}"#);
    let none = BTreeMap::new();
    let a = stamp(Some(&dir), "caja", &none).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&dir.join("plugins/dentro.json"), r#"{"ops": [{"op": "flip"}, {"op": "flip"}]}"#);
    let b = stamp(Some(&dir), "caja", &none).unwrap();
    assert_ne!(a, b, "cambiar un plugin usado por otro cambia la versión");

    let mut doc = Document::from_json(r#"{"name": "p", "objects": [{"name": "c", "ops": [{"op": "plugin", "name": "caja"}]}]}"#).unwrap();
    doc.base_dir = Some(dir.clone());
    let files: Vec<String> =
        scene_files(&doc).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(files, ["caja.json", "dentro.json"]);
    // Una evaluación reutiliza la malla mientras el plugin no cambia.
    let first = eval::evaluate(&doc).unwrap();
    let again = eval::evaluate_reusing(&doc, Some((&doc, &first))).unwrap();
    assert!(Arc::ptr_eq(&first.objects[0].mesh, &again.objects[0].mesh));
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&dir.join("plugins/dentro.json"), r#"{"ops": [{"op": "flip"}]}"#);
    let changed = eval::evaluate_reusing(&doc, Some((&doc, &first))).unwrap();
    assert!(!Arc::ptr_eq(&first.objects[0].mesh, &changed.objects[0].mesh));
    assert_ne!(first.objects[0].mesh.faces[0].verts, changed.objects[0].mesh.faces[0].verts);
}

/// El programa de ejemplo (Python): engranajes cerrados del tamaño pedido.
#[test]
fn example_gear_program() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("sin python3: no se prueba el engranaje");
        return;
    }
    trust(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/programas"));
    let scene = temp_dir("engranaje");
    for (agujero, holes) in [(0.004, 2), (0.0, 0)] {
        let list = ops(json!([{"op": "plugin", "name": "engranaje", "params": {"dientes": 20, "modulo": 0.004, "agujero": agujero}}]));
        let m = eval_in(&scene, &list).unwrap();
        let r = crate::analyze(&m);
        assert!(r.issues().is_empty(), "{:?}", r.issues());
        assert_eq!(r.holed_faces, holes);
        // Radio de cabeza: primitivo + módulo.
        let (lo, hi) = r.bbox.unwrap();
        assert!((hi.x - 0.044).abs() < 1e-3 && lo.y.abs() < 1e-12 && (hi.y - 0.01).abs() < 1e-12, "{lo} {hi}");
        assert!(m.find_tag("dientes").is_some() && m.find_tag("top").is_some());
    }
    let e = eval_in(&scene, &ops(json!([{"op": "plugin", "name": "engranaje", "params": {"agujero": 0.5}}]))).unwrap_err();
    assert!(e.contains("no cabe"), "{e}");
}

/// Una escena de la biblioteca que usa un plugin: su versión lo incluye.
#[test]
fn imported_scenes_follow_their_plugins() {
    let dir = temp_dir("biblioteca");
    write(&dir.join("lib/plugins/caja.json"), r#"{"ops": [{"op": "cube", "size": [1, 2, 1]}]}"#);
    write(&dir.join("lib/muebles.json"), r#"{"name": "m", "objects": [{"name": "c", "ops": [{"op": "plugin", "name": "caja"}]}]}"#);
    let mut doc = Document::from_json(
        r#"{"name": "s", "objects": [{"name": "x", "ops": [{"op": "import", "path": "lib/muebles.json", "object": "c"}]}]}"#,
    )
    .unwrap();
    doc.base_dir = Some(dir.clone());
    let files = crate::import::scene_files(&doc);
    assert!(files.iter().any(|f| f.ends_with("plugins/caja.json")), "{files:?}");
    let first = eval::evaluate(&doc).unwrap();
    assert!((first.objects[0].mesh.bbox().unwrap().1.y - 1.0).abs() < 1e-9);
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&dir.join("lib/plugins/caja.json"), r#"{"ops": [{"op": "cube", "size": [1, 4, 1]}]}"#);
    let again = eval::evaluate_reusing(&doc, Some((&doc, &first))).unwrap();
    assert!((again.objects[0].mesh.bbox().unwrap().1.y - 2.0).abs() < 1e-9);
}
