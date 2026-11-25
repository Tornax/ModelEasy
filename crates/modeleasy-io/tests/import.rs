//! Ida y vuelta: lo que exporta ModelEasy se vuelve a importar con la op import
//! con la misma forma, las mismas piezas y los mismos materiales.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use modeleasy_core::{Document, Object, Op};
use modeleasy_geom::{analyze, evaluate, Mesh};

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("modeleasy-ida-vuelta-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Las mallas visibles de la escena juntas en el mundo.
fn world_mesh(doc: &Document) -> Mesh {
    let scene = evaluate(doc).unwrap();
    let mut out = Mesh::new();
    for o in scene.objects.iter().filter(|o| o.visible) {
        let mut m = (*o.mesh).clone();
        m.transform(o.world);
        out.append(&m);
    }
    out
}

/// Una escena con un solo objeto que importa `file`, ya completada con adopt.
fn importing(dir: &Path, file: &str) -> Document {
    let mut doc = Document::new("importada");
    doc.base_dir = Some(dir.to_path_buf());
    let mut o = Object::new("modelo");
    o.ops.push(serde_json::from_str(&format!(r#"{{"op":"import","path":"{file}"}}"#)).unwrap());
    doc.objects.push(o);
    modeleasy_geom::import::adopt(&mut doc, None);
    doc
}

/// Las normales de cada esquina, juntas por posición (redondeadas).
fn normals_by_position(meshes: &[(Mesh, Option<f64>)]) -> HashMap<[i64; 3], Vec<[f32; 3]>> {
    let mut out: HashMap<[i64; 3], Vec<[f32; 3]>> = HashMap::new();
    for (m, angle) in meshes {
        let tm = modeleasy_geom::trimesh::build_trimesh(m, *angle);
        for (p, n) in tm.positions.iter().zip(&tm.normals) {
            out.entry(p.map(|x| (x as f64 * 1e4).round() as i64)).or_default().push(*n);
        }
    }
    out
}

/// Las dos escenas se ven con las mismas normales en cada vértice.
fn assert_same_normals(original: &Document, imported: &Document, what: &str) {
    let meshes = |doc: &Document| -> Vec<(Mesh, Option<f64>)> {
        let scene = evaluate(doc).unwrap();
        scene
            .objects
            .iter()
            .filter(|o| o.visible)
            .map(|o| {
                let mut m = (*o.mesh).clone();
                m.transform(o.world);
                (m, o.smooth_angle)
            })
            .collect()
    };
    let (a, b) = (normals_by_position(&meshes(original)), normals_by_position(&meshes(imported)));
    // Al juntar los triángulos en polígonos cambia algo el peso de cada cara
    // en la media; suave o viva, la diferencia es mucho mayor.
    let close = |x: &[f32; 3], y: &[f32; 3]| (0..3).map(|k| x[k] * y[k]).sum::<f32>() > 2f32.to_radians().cos();
    // Las normales de `m` en `p` y en las celdas vecinas (un punto que llega
    // por otro camino, como una instancia, puede caer al otro lado del redondeo).
    let near = |m: &HashMap<[i64; 3], Vec<[f32; 3]>>, p: &[i64; 3]| -> Vec<[f32; 3]> {
        let mut out = Vec::new();
        for d in 0..27 {
            let q = [p[0] + d % 3 - 1, p[1] + d / 3 % 3 - 1, p[2] + d / 9 - 1];
            out.extend(m.get(&q).into_iter().flatten());
        }
        out
    };
    for (p, ns) in &a {
        let other = near(&b, p);
        assert!(!other.is_empty(), "{what}: falta el vértice {p:?}");
        for n in ns {
            assert!(other.iter().any(|m| close(n, m)), "{what}: en {p:?} la normal {n:?} pasa a {other:?}");
        }
    }
    for (p, ms) in &b {
        let ns = near(&a, p);
        for m in ms {
            assert!(ns.iter().any(|n| close(n, m)), "{what}: en {p:?} sobra la normal {m:?} (eran {ns:?})");
        }
    }
}

fn assert_same_shape(original: &Mesh, imported: &Mesh, what: &str) {
    let (a, b) = (analyze(original), analyze(imported));
    let rel = |x: f64, y: f64| (x - y).abs() / x.abs().max(1e-9);
    assert!(rel(a.area, b.area) < 1e-4, "{what}: área {} → {}", a.area, b.area);
    if let (Some(va), Some(vb)) = (a.volume, b.volume) {
        assert!(rel(va, vb) < 1e-4, "{what}: volumen {va} → {vb}");
    }
    let ((lo_a, hi_a), (lo_b, hi_b)) = (a.bbox.unwrap(), b.bbox.unwrap());
    assert!(lo_a.distance(lo_b) < 1e-4 && hi_a.distance(hi_b) < 1e-4, "{what}: caja");
    assert_eq!(a.boundary_edges, b.boundary_edges, "{what}: bordes abiertos");
    assert_eq!(b.inconsistent_edges, 0, "{what}: normales");
    // Los triángulos coplanarios vuelven a ser polígonos: no más caras que
    // triángulos tenía el original, y bastantes menos.
    assert!(b.faces < a.triangles, "{what}: {} caras de {} triángulos", b.faces, a.triangles);
}

#[test]
fn glb_obj_and_stl_come_back() {
    let doc = Document::load(examples().join("silla.json")).unwrap();
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("silla");
    for file in ["silla.glb", "silla.obj", "silla.stl"] {
        modeleasy_io::export(&doc, &scene, &dir.join(file)).unwrap();
    }
    let original = world_mesh(&doc);
    for file in ["silla.glb", "silla.obj", "silla.stl"] {
        let back = importing(&dir, file);
        let mesh = world_mesh(&back);
        assert_same_shape(&original, &mesh, file);
        if file == "silla.stl" {
            continue;
        }
        // Una pieza por objeto, con su nombre.
        for name in ["silla", "cojin", "jarron"] {
            assert!(mesh.find_tag(name).is_some(), "{file}: falta la pieza {name}: {:?}", mesh.tag_names);
        }
        // Los materiales vuelven con el mismo color.
        for m in &doc.materials {
            let got = back.material(&m.name).unwrap_or_else(|| panic!("{file}: falta el material {}", m.name));
            let (a, b) = (m.color.linear(), got.color.linear());
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 2e-3), "{file}: {} {:?} → {:?}", m.name, m.color, got.color);
            assert!((m.roughness - got.roughness).abs() < 0.02, "{file}: {} rugosidad {} → {}", m.name, m.roughness, got.roughness);
        }
        let Op::Import { materials, .. } = &back.objects[0].ops[0] else { panic!() };
        assert_eq!(materials.len(), doc.materials.len(), "{file}: {materials:?}");
        // Cada pieza vuelve con su sombreado: plana la silla, suaves el cojín
        // (180°) y el jarrón (50°, con el borde vivo).
        assert_same_normals(&doc, &back, file);
    }
}

#[test]
fn textures_come_back_as_images() {
    let doc = Document::load(examples().join("texturas.json")).unwrap();
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("texturas");
    modeleasy_io::export(&doc, &scene, &dir.join("texturas.glb")).unwrap();
    let back = importing(&dir, "texturas.glb");
    assert_same_shape(&world_mesh(&doc), &world_mesh(&back), "texturas.glb");
    let wood = back.material("madera").unwrap();
    let tex = wood.texture.as_ref().expect("textura");
    assert_eq!(tex.image.as_deref(), Some("texturas_texturas/madera.png"));
    assert!(dir.join("texturas_texturas/madera.png").exists());
    // La escena importada se vuelve a exportar sin problemas.
    let again = evaluate(&back).unwrap();
    modeleasy_io::export(&back, &again, &dir.join("otra_vez.glb")).unwrap();
}

/// Diferencia media entre dos canales horneados (None si solo uno lo tiene).
fn mean_diff(a: &Option<Vec<[f32; 3]>>, b: &Option<Vec<[f32; 3]>>) -> Option<f32> {
    match (a, b) {
        (None, None) => Some(0.0),
        (Some(a), Some(b)) if a.len() == b.len() => {
            let sum: f32 = a.iter().zip(b).map(|(x, y)| (0..3).map(|k| (x[k] - y[k]).abs()).sum::<f32>() / 3.0).sum();
            Some(sum / a.len() as f32)
        }
        _ => None,
    }
}

#[test]
fn pbr_maps_come_back_from_glb() {
    let doc = Document::load(examples().join("mapas.json")).unwrap();
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("mapas");
    modeleasy_io::export(&doc, &scene, &dir.join("mapas.glb")).unwrap();
    let back = importing(&dir, "mapas.glb");
    assert_same_shape(&world_mesh(&doc), &world_mesh(&back), "mapas.glb");
    for m in &doc.materials {
        let got = back.material(&m.name).unwrap_or_else(|| panic!("falta el material {}", m.name));
        let has = |m: &modeleasy_core::Material| [m.normal_map.is_some(), m.metal_rough_map.is_some(), m.occlusion_map.is_some(), m.emissive_map.is_some()];
        assert_eq!(has(m), has(got), "{}: mapas", m.name);
        assert_eq!(m.alpha(), got.alpha(), "{}", m.name);
        assert_eq!(m.alpha_cutoff, got.alpha_cutoff, "{}", m.name);
        match (m.uv_transform, got.uv_transform) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                let close = |x: f32, y: f32| (x - y).abs() < 1e-4;
                assert!(
                    (0..2).all(|k| close(a.offset[k], b.offset[k]) && close(a.scale[k], b.scale[k])) && close(a.rotation, b.rotation),
                    "{}: {a:?} → {b:?}",
                    m.name
                );
            }
            (a, b) => panic!("{}: uv_transform {a:?} → {b:?}", m.name),
        }
        // Horneados desde la escena, los dos materiales dan la misma imagen
        // (también el mapa de normales del material girado, que el exportador
        // reorienta para los motores y el importador devuelve a su marco).
        let (Some(a), Some(b)) =
            (modeleasy_geom::texture::bake(&doc, m).unwrap(), modeleasy_geom::texture::bake(&back, got).unwrap())
        else {
            assert!(!m.has_images() && !got.has_images(), "{}", m.name);
            continue;
        };
        assert_eq!(a.size, b.size, "{}", m.name);
        for (what, x, y) in [
            ("color", Some(a.color.clone()), Some(b.color.clone())),
            ("normal", a.normal.clone(), b.normal.clone()),
            ("orm", a.orm.clone(), b.orm.clone()),
            ("emisivo", a.emissive.clone(), b.emissive.clone()),
        ] {
            let d = mean_diff(&x, &y).unwrap_or_else(|| panic!("{}: {what} solo en uno", m.name));
            assert!(d < 0.01, "{}: {what} difiere {d}", m.name);
        }
    }
    // Las texturas que comparten imagen (oclusión y metal/rugosidad) se escriben una vez.
    let placa = back.material("placa").unwrap();
    assert_eq!(placa.metal_rough_map, placa.occlusion_map);
}

#[test]
fn pbr_maps_come_back_from_obj() {
    let doc = Document::load(examples().join("mapas.json")).unwrap();
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("mapas-obj");
    modeleasy_io::export(&doc, &scene, &dir.join("mapas.obj")).unwrap();
    let back = importing(&dir, "mapas.obj");
    // map_Bump (normales), map_Pr y map_Pm (juntos en metal_rough) y map_Ke.
    let placa = back.material("placa").expect("placa");
    assert!(placa.normal_map.is_some() && placa.metal_rough_map.is_some() && placa.emissive_map.is_some(), "{placa:?}");
    let (a, b) = (
        modeleasy_geom::texture::bake(&doc, doc.material("placa").unwrap()).unwrap().unwrap(),
        modeleasy_geom::texture::bake(&back, placa).unwrap().unwrap(),
    );
    // El .obj no tiene oclusión: el canal R vuelve a 1 (va multiplicada en el color).
    let rough_metal = |o: &Option<Vec<[f32; 3]>>| o.as_ref().map(|v| v.iter().map(|p| [0.0, p[1], p[2]]).collect());
    assert!(mean_diff(&rough_metal(&a.orm), &rough_metal(&b.orm)).unwrap() < 0.01);
    assert!(mean_diff(&a.normal, &b.normal).unwrap() < 0.01);
    assert!(mean_diff(&a.emissive, &b.emissive).unwrap() < 0.01);
}

/// Superficie de las mallas visibles de una escena posada, en el mundo: área,
/// centro (ponderado por área) y caja. No depende de cómo se triangule.
fn posed_surface(doc: &Document, anim: &str, t: f64) -> (f64, glam::DVec3, glam::DVec3, glam::DVec3) {
    let scene = evaluate(doc).unwrap();
    let posed = modeleasy_geom::anim::pose_scene(doc, &scene, doc.animation(anim), t);
    let (mut area, mut center) = (0.0, glam::DVec3::ZERO);
    let (mut lo, mut hi) = (glam::DVec3::splat(f64::INFINITY), glam::DVec3::splat(f64::NEG_INFINITY));
    for o in posed.objects.iter().filter(|o| o.visible) {
        let tm = modeleasy_geom::trimesh::build_trimesh(&o.mesh, None);
        let p: Vec<glam::DVec3> = tm.positions.iter().map(|p| o.world.transform_point3(glam::Vec3::from(*p).as_dvec3())).collect();
        for t in &tm.indices {
            let [a, b, c] = t.map(|i| p[i as usize]);
            let s = (b - a).cross(c - a).length() / 2.0;
            area += s;
            center += (a + b + c) / 3.0 * s;
        }
        for q in p {
            lo = lo.min(q);
            hi = hi.max(q);
        }
    }
    (area, center / area, lo, hi)
}

#[test]
fn skeletons_animations_and_cameras_come_back_from_glb() {
    // Un brazo de dos huesos (uno con roll) colocado y girado en el mundo,
    // con una mano pegada a un hueso, una animación que gira, desplaza y
    // escala, y una cámara.
    let doc = Document::from_json(
        r#"{"name": "x",
            "objects": [
                {"name": "brazo", "position": [1, 0.5, 0], "rotation": [0, 30, 0],
                 "ops": [{"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}, {"op": "bisect", "origin": [0.5, 0, 0], "normal": [1, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0], "roll": 90},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0]}]}},
                {"name": "mano", "parent": "brazo", "bone": "b", "position": [1.1, 0, 0],
                 "ops": [{"op": "cube", "size": [0.2, 0.2, 0.2]}]}],
            "cameras": [{"name": "vista", "position": [3, 2, 4], "target": [1, 0.5, 0], "fov": 35, "aspect": 1.5}],
            "animations": [{"name": "doblar", "loop": true, "tracks": [
                {"object": "brazo", "bone": "b", "rotation": [[0, [0, 0, 0]], [0.5, [0, 0, 60]], [1, [20, 0, 90]]],
                 "position": [[0, [0, 0, 0]], [1, [0.1, 0, 0]]]},
                {"object": "brazo", "bone": "a", "rotation_mode": "quat",
                 "rotation": [[0, [0, 0, 0]], [1, [45, 0, 0]]], "scale": [[0, [1, 1, 1]], [1, [1.2, 1.2, 1.2]]]}]}]}"#,
    )
    .unwrap();
    assert!(doc.validate().is_empty(), "{:?}", doc.validate());
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("esqueleto");
    modeleasy_io::export(&doc, &scene, &dir.join("brazo.glb")).unwrap();

    let back = importing(&dir, "brazo.glb");
    assert!(back.validate().is_empty(), "{:?}", back.validate());
    let sk = back.objects[0].skeleton.as_ref().expect("esqueleto");
    assert_eq!(sk.weights, modeleasy_core::WeightMode::Imported);
    let names: Vec<&str> = sk.bones.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(sk.bones[1].parent.as_deref(), Some("a"));
    let anim = back.animation("doblar").expect("animación");
    assert!(anim.looping && anim.tracks.iter().all(|t| t.object == "modelo"));
    let cam = back.camera("vista").expect("cámara");
    let want = doc.camera("vista").unwrap();
    assert!((cam.forward() - want.forward()).length() < 1e-5 && (cam.fov - 35.0).abs() < 1e-3 && (cam.aspect - 1.5).abs() < 1e-4);
    assert!(glam::DVec3::from(cam.position).distance(glam::DVec3::from(want.position)) < 1e-5);

    // Posados, el original y el importado ocupan lo mismo en cada instante.
    for t in [0.0, 0.25, 0.5, 0.8, 1.0] {
        let (a0, c0, lo0, hi0) = posed_surface(&doc, "doblar", t);
        let (a1, c1, lo1, hi1) = posed_surface(&back, "doblar", t);
        assert!((a0 - a1).abs() / a0 < 1e-5, "t={t}: área {a0} → {a1}");
        let err = c0.distance(c1).max(lo0.distance(lo1)).max(hi0.distance(hi1));
        assert!(err < 1e-4, "t={t}: centro {c0} → {c1}, caja {lo0}..{hi0} → {lo1}..{hi1}");
    }

    // Una op después de import: los vértices nuevos toman pesos por calor y
    // los demás siguen con los del archivo.
    let mut edited = back.clone();
    edited.objects[0].ops.push(serde_json::from_str(r#"{"op": "cube", "size": [0.1, 0.1, 0.1], "center": [1.5, 0.5, 0.6]}"#).unwrap());
    let before = evaluate(&back).unwrap();
    let after = evaluate(&edited).unwrap();
    let (old, new) = (before.objects[0].skin.as_ref().unwrap(), after.objects[0].skin.as_ref().unwrap());
    assert_eq!(new.joints.len(), after.objects[0].mesh.positions.len());
    let n = old.joints.len();
    assert!(n < new.joints.len());
    for v in 0..n {
        let same = (0..4).all(|k| old.weights[v][k] == 0.0 || (old.joints[v][k] == new.joints[v][k] && (old.weights[v][k] - new.weights[v][k]).abs() < 1e-6));
        assert!(same, "vértice {v}: {:?} {:?} → {:?} {:?}", old.joints[v], old.weights[v], new.joints[v], new.weights[v]);
    }
    for w in &new.weights[n..] {
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
    }
}

#[test]
fn shape_keys_and_their_animations_come_back_from_glb() {
    let mut doc = Document::load(examples().join("formas.json")).unwrap();
    doc.objects[0].shape_keys[1].weight = 0.25;
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("formas");
    modeleasy_io::export(&doc, &scene, &dir.join("formas.glb")).unwrap();

    let back = importing(&dir, "formas.glb");
    assert!(back.validate().is_empty(), "{:?}", back.validate());
    let keys = &back.objects[0].shape_keys;
    let names: Vec<&str> = keys.iter().map(|k| k.name.as_str()).collect();
    assert_eq!(names, ["boca_abierta", "mofletes", "estirar"]);
    assert_eq!(keys[1].weight, 0.25, "el peso por defecto del archivo es el de reposo");
    // Cada forma cambia el campo morphs de la op import.
    let set = &keys[0].params[0].set;
    assert_eq!(keys[0].params[0].op, 0);
    assert_eq!(set["morphs"], serde_json::json!({"boca_abierta": 1.0}));

    // Las formas mueven lo mismo y las animaciones, igual.
    let (a, b) = (evaluate(&doc).unwrap(), evaluate(&back).unwrap());
    let (sa, sb) = (a.objects[0].shapes.as_ref().unwrap(), b.objects[0].shapes.as_ref().unwrap());
    for (x, y) in sa.reach().iter().zip(sb.reach()) {
        assert!((x - y).abs() < 1e-5, "alcance {:?} → {:?}", sa.reach(), sb.reach());
    }
    for anim in ["hablar", "inflar"] {
        assert!(back.animation(anim).is_some(), "falta la animación {anim}");
        for t in [0.0, 0.2, 0.25, 0.6, 0.9] {
            let (a0, c0, lo0, hi0) = posed_surface(&doc, anim, t);
            let (a1, c1, lo1, hi1) = posed_surface(&back, anim, t);
            assert!((a0 - a1).abs() / a0 < 1e-3, "{anim} t={t}: área {a0} → {a1}");
            let err = c0.distance(c1).max(lo0.distance(lo1)).max(hi0.distance(hi1));
            assert!(err < 1e-3, "{anim} t={t}: centro {c0} → {c1}, caja {lo0}..{hi0} → {lo1}..{hi1}");
        }
    }
    assert!(back.animation("hablar").unwrap().looping);

    // Volver a completar la op (al cambiarla) no repite las formas.
    let mut again = back.clone();
    if let Op::Import { scale, .. } = &mut again.objects[0].ops[0] {
        *scale = 2.0;
    }
    modeleasy_geom::import::adopt(&mut again, Some(&back));
    assert_eq!(again.objects[0].shape_keys.len(), 3);
    assert_eq!(again.animations.len(), back.animations.len());

    // Un peso en la op mueve la malla base; una forma que no existe es un error.
    let mut weighted = back.clone();
    if let Op::Import { morphs, .. } = &mut weighted.objects[0].ops[0] {
        morphs.insert("estirar".into(), 1.0);
    }
    let tall = evaluate(&weighted).unwrap().objects[0].shapes.as_ref().unwrap().basis.bbox().unwrap();
    let base = sb.basis.bbox().unwrap();
    assert!(tall.1.y - tall.0.y > (base.1.y - base.0.y) * 1.2);
    if let Op::Import { morphs, .. } = &mut weighted.objects[0].ops[0] {
        morphs.insert("nada".into(), 1.0);
    }
    let err = evaluate(&weighted).unwrap_err();
    assert!(err.contains("no tiene la forma clave 'nada'") && err.contains("boca_abierta"), "{err}");
}

/// El brazo de `skeletons_animations_and_cameras_come_back_from_glb`,
/// exportado e importado.
fn imported_arm(name: &str) -> (Document, Document, PathBuf) {
    let doc = Document::from_json(
        r#"{"name": "x",
            "objects": [
                {"name": "brazo", "position": [1, 0.5, 0], "rotation": [0, 30, 0],
                 "ops": [{"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0], "roll": 90},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0]}]}}],
            "animations": [{"name": "doblar", "tracks": [
                {"object": "brazo", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [20, 0, 90]]],
                 "position": [[0, [0, 0, 0]], [1, [0.1, 0, 0]]]}]}]}"#,
    )
    .unwrap();
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir(name);
    modeleasy_io::export(&doc, &scene, &dir.join("brazo.glb")).unwrap();
    let back = importing(&dir, "brazo.glb");
    (doc, back, dir)
}

#[test]
fn imported_skeleton_and_clips_follow_the_op() {
    let (_, back, _) = imported_arm("esqueleto-escala");
    // La animación es un clip: no guarda las claves de los huesos.
    let anim = back.animation("doblar").unwrap();
    assert_eq!(anim.tracks.len(), 1);
    assert_eq!(anim.tracks[0].clip.as_deref(), Some("doblar"));
    assert!(anim.resolved.iter().any(|t| t.bone.as_deref() == Some("b")));
    assert!(!back.to_json().contains("\"bone\""), "{}", back.to_json());
    assert!((anim.duration() - 1.0).abs() < 1e-6);

    // Al doblar la escala de la op, huesos y claves la siguen.
    let mut big = back.clone();
    let Op::Import { scale, .. } = &mut big.objects[0].ops[0] else { panic!() };
    *scale = 2.0;
    modeleasy_geom::import::adopt(&mut big, Some(&back));
    let (a, b) = (back.objects[0].skeleton.as_ref().unwrap(), big.objects[0].skeleton.as_ref().unwrap());
    for (x, y) in a.bones.iter().zip(&b.bones) {
        let (hx, hy) = (glam::DVec3::from(x.head), glam::DVec3::from(y.head));
        assert!((hx * 2.0 - hy).length() < 1e-5, "{}: {hx} → {hy}", x.name);
    }
    for t in [0.0, 0.5, 1.0] {
        let (a0, c0, lo0, hi0) = posed_surface(&back, "doblar", t);
        let (a1, c1, lo1, hi1) = posed_surface(&big, "doblar", t);
        assert!((a1 - 4.0 * a0).abs() / a1 < 1e-5, "t={t}: área {a0} → {a1}");
        let err = (c0 * 2.0).distance(c1).max((lo0 * 2.0).distance(lo1)).max((hi0 * 2.0).distance(hi1));
        assert!(err < 1e-4, "t={t}: {c0} → {c1}");
    }

    // Los clips van al .glb con sus claves: otra vuelta da lo mismo.
    let dir = temp_dir("esqueleto-escala-2");
    modeleasy_io::export(&big, &evaluate(&big).unwrap(), &dir.join("grande.glb")).unwrap();
    let again = importing(&dir, "grande.glb");
    for t in [0.0, 0.5, 1.0] {
        let (a0, c0, ..) = posed_surface(&big, "doblar", t);
        let (a1, c1, ..) = posed_surface(&again, "doblar", t);
        assert!((a0 - a1).abs() / a0 < 1e-5 && c0.distance(c1) < 1e-4, "t={t}: {c0} → {c1}");
    }

    // Una pista propia de un hueso manda sobre la del clip.
    let mut own = back.clone();
    let mut track = modeleasy_core::Track::new("modelo", Some("b".into()));
    track.rotation = vec![(0.0, [0.0; 3])];
    own.animations[0].tracks.push(track);
    modeleasy_geom::import::refresh(&mut own, None);
    assert!(own.animations[0].resolved.iter().all(|t| t.bone.as_deref() != Some("b")));
    let (_, c_own, ..) = posed_surface(&own, "doblar", 1.0);
    let (_, c_rest, ..) = posed_surface(&own, "doblar", 0.0);
    let (_, c_clip, ..) = posed_surface(&back, "doblar", 1.0);
    assert!(c_own.distance(c_clip) > 1e-3 && c_own.distance(c_rest) < 0.06, "{c_own} {c_rest} {c_clip}");

    // Un clip que el archivo no tiene no se acepta.
    let mut bad = back.clone();
    bad.animations[0].tracks[0].clip = Some("correr".into());
    let err = evaluate(&bad).unwrap_err();
    assert!(err.contains("no existe el clip 'correr'; clips: doblar"), "{err}");
}

#[test]
fn rigid_animated_pieces_come_back_from_glb() {
    // Una base quieta, unas aspas que giran y una punta que se desliza sobre ellas.
    let doc = Document::from_json(
        r#"{"name": "molino",
            "objects": [
                {"name": "base", "ops": [{"op": "cube", "size": [1, 1, 1], "center": [0, 0.5, 0]}]},
                {"name": "aspas", "position": [0, 2, 0.6], "ops": [{"op": "cube", "size": [2, 0.2, 0.1]}]},
                {"name": "punta", "parent": "aspas", "position": [1, 0, 0],
                 "ops": [{"op": "cube", "size": [0.2, 0.2, 0.2]}]}],
            "animations": [{"name": "girar", "loop": true, "tracks": [
                {"object": "aspas", "rotation": [[0, [0, 0, 0]], [1, [0, 0, 90]], [2, [0, 0, 180]]]},
                {"object": "punta", "position": [[0, [1, 0, 0]], [2, [1.5, 0, 0]]]}]}]}"#,
    )
    .unwrap();
    let scene = evaluate(&doc).unwrap();
    let dir = temp_dir("piezas-rigidas");
    modeleasy_io::export(&doc, &scene, &dir.join("molino.glb")).unwrap();

    let mut back = Document::new("importada");
    back.base_dir = Some(dir.clone());
    let mut o = Object::new("modelo");
    o.ops.push(serde_json::from_str(r#"{"op":"import","path":"molino.glb"}"#).unwrap());
    back.objects.push(o);
    let notes = modeleasy_geom::import::adopt(&mut back, None);
    assert!(!notes[0].contains("no se importan"), "{notes:?}");
    let sk = back.objects[0].skeleton.as_ref().expect("esqueleto");
    let mut names: Vec<&str> = sk.bones.iter().map(|b| b.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["aspas", "punta", "raiz"]);
    assert!(back.animation("girar").unwrap().looping);
    for t in [0.0, 0.3, 1.0, 1.5, 1.9] {
        let (a0, c0, lo0, hi0) = posed_surface(&doc, "girar", t);
        let (a1, c1, lo1, hi1) = posed_surface(&back, "girar", t);
        assert!((a0 - a1).abs() / a0 < 1e-5, "t={t}: área {a0} → {a1}");
        let err = c0.distance(c1).max(lo0.distance(lo1)).max(hi0.distance(hi1));
        assert!(err < 1e-4, "t={t}: centro {c0} → {c1}, caja {lo0}..{hi0} → {lo1}..{hi1}");
    }
}

#[test]
fn library_assets_bring_their_rig_and_animations() {
    let dir = temp_dir("biblioteca-rig");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    let lib_json = |angle: &str| {
        format!(
            r#"{{"name": "lib",
            "objects": [
                {{"name": "robot", "position": [3, 0, 1], "rotation": [0, 40, 0],
                 "ops": [{{"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]}},
                    {{"op": "bisect", "normal": [1, 0, 0]}}],
                 "skeleton": {{"bones": [
                    {{"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0]}},
                    {{"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0], "roll": 30}}]}}}},
                {{"name": "mano", "parent": "robot", "bone": "b", "position": [1.1, 0, 0],
                 "ops": [{{"op": "cube", "size": [0.2, 0.2, 0.2]}}]}},
                {{"name": "antena", "parent": "robot", "position": [0, 0.3, 0],
                 "ops": [{{"op": "cube", "size": [0.05, 0.3, 0.05]}}]}}],
            "animations": [{{"name": "saludar", "loop": true, "tracks": [
                {{"object": "robot", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [0, 0, {angle}]]]}},
                {{"object": "antena", "interpolation": "smooth", "rotation": [[0, [0, 0, 0]], [1, [30, 0, 0]]]}},
                {{"object": "robot", "position": [[0, [3, 0, 1]], [1, [4, 0, 1]]]}}]}}]}}"#
        )
    };
    std::fs::write(dir.join("lib/robot.json"), lib_json("60")).unwrap();
    let mut doc = Document::new("nivel");
    doc.base_dir = Some(dir.clone());
    let mut o = Object::new("cosa");
    o.position = [3.0, 0.0, 1.0];
    o.rotation = [0.0, 40.0, 0.0];
    o.ops.push(serde_json::from_str(r#"{"op":"import","path":"lib/robot.json","object":"robot"}"#).unwrap());
    doc.objects.push(o);
    let notes = modeleasy_geom::import::adopt(&mut doc, None);
    assert!(notes[0].contains("claves del propio objeto"), "{notes:?}");
    assert!(doc.validate().is_empty(), "{:?}", doc.validate());
    let sk = doc.objects[0].skeleton.as_ref().expect("esqueleto");
    let names: Vec<&str> = sk.bones.iter().map(|b| b.name.as_str()).collect();
    for want in ["robot", "antena", "a", "b"] {
        assert!(names.contains(&want), "{names:?}");
    }
    assert_eq!(doc.animation("saludar").unwrap().tracks[0].clip.as_deref(), Some("saludar"));

    // Se mueve como en la biblioteca (sin las claves del propio robot).
    let mut lib = Document::load(dir.join("lib/robot.json")).unwrap();
    lib.animations[0].tracks.retain(|t| !(t.object == "robot" && t.bone.is_none()));
    // (en bucle de 1 s: el segundo 1 es el 0)
    for t in [0.0, 0.25, 0.5, 0.9] {
        let (a0, c0, lo0, hi0) = posed_surface(&lib, "saludar", t);
        let (a1, c1, lo1, hi1) = posed_surface(&doc, "saludar", t);
        assert!((a0 - a1).abs() / a0 < 1e-5, "t={t}: área {a0} → {a1}");
        let err = c0.distance(c1).max(lo0.distance(lo1)).max(hi0.distance(hi1));
        assert!(err < 2e-3, "t={t}: centro {c0} → {c1}, caja {lo0}..{hi0} → {lo1}..{hi1}");
    }

    // Si cambia la biblioteca, la escena la sigue al cargarla.
    let (_, before, ..) = posed_surface(&doc, "saludar", 0.5);
    std::fs::write(dir.join("lib/robot.json"), lib_json("120.5")).unwrap();
    modeleasy_geom::import::refresh(&mut doc, None);
    let (_, after, ..) = posed_surface(&doc, "saludar", 0.5);
    assert!(before.distance(after) > 1e-3, "{before} → {after}");

    // Un roll propio en un hueso del archivo se queda y el clip pasa a sus
    // ejes: se mueve igual (también sin roll, en los del objeto).
    let roll_of = |doc: &Document| doc.objects[0].skeleton.as_ref().unwrap().bone("b").unwrap().roll;
    let (area, center, lo, hi) = posed_surface(&doc, "saludar", 0.3);
    for roll in [Some(-50.0), None] {
        let before = doc.clone();
        let sk = doc.objects[0].skeleton.as_mut().unwrap();
        sk.bones.iter_mut().find(|b| b.name == "b").unwrap().roll = roll;
        modeleasy_geom::import::adopt(&mut doc, Some(&before));
        assert_eq!(roll_of(&doc), roll);
        modeleasy_geom::import::refresh(&mut doc, None);
        assert_eq!(roll_of(&doc), roll, "al cargar");
        let (a, c, l, h) = posed_surface(&doc, "saludar", 0.3);
        assert!((a - area).abs() / area < 1e-6, "{roll:?}: área {area} → {a}");
        let err = c.distance(center).max(l.distance(lo)).max(h.distance(hi));
        assert!(err < 1e-6, "{roll:?}: centro {center} → {c}");
    }
    // Si la op recoloca los huesos, vuelve el del archivo.
    let before = doc.clone();
    let Op::Import { scale, .. } = &mut doc.objects[0].ops[0] else { panic!() };
    *scale = 2.0;
    modeleasy_geom::import::adopt(&mut doc, Some(&before));
    assert_eq!(roll_of(&doc), Some(30.0));
}

#[test]
fn scatter_copies_come_back_from_gpu_instances() {
    // Con el objeto girado y un pivote: el nodo de las copias deshace el
    // desplazamiento de la malla.
    let mut doc = Document::load(examples().join("campos.json")).unwrap();
    let isla = &mut doc.objects[0];
    isla.position = [1.0, 0.0, -0.5];
    isla.rotation = [0.0, 30.0, 0.0];
    isla.pivot = Some(modeleasy_core::Pivot::Point([0.7, 0.2, -1.1]));
    // Escala uniforme en las piedras: con una no uniforme, las aristas vivas de
    // una instancia se deciden antes de escalarla (como en los motores).
    let Op::Scatter { scale, .. } = &mut isla.ops[5] else { panic!("{:?}", isla.ops[5]) };
    *scale = Some(modeleasy_core::Field::new("0.6 + 0.9 * random(p + 7)"));
    let scene = evaluate(&doc).unwrap();
    let copies: usize = scene.get("isla").unwrap().mesh.copies.iter().map(|c| c.matrices.len()).sum();
    assert!(copies > 50, "{copies}");
    let dir = temp_dir("campos");
    let gltf_json = |name: &str, target| {
        let options = modeleasy_io::ExportOptions::for_target(target, &scene);
        let summary = modeleasy_io::export_with(&doc, &scene, &dir.join(name), options).unwrap();
        let bytes = std::fs::read(dir.join(name)).unwrap();
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        (serde_json::from_slice::<serde_json::Value>(&bytes[20..20 + len]).unwrap(), summary)
    };
    let (json, summary) = gltf_json("campos.glb", None);
    assert!(summary.contains(&format!("{copies} copias de scatter como instancias")), "{summary}");
    assert_eq!(json["extensionsRequired"], serde_json::json!(["EXT_mesh_gpu_instancing"]));
    let instanced: Vec<&serde_json::Value> = json["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["extensions"].get("EXT_mesh_gpu_instancing"))
        .collect();
    assert_eq!(instanced.len(), 2);
    let counted: u64 =
        instanced.iter().map(|e| json["accessors"][e["attributes"]["TRANSLATION"].as_u64().unwrap() as usize]["count"].as_u64().unwrap()).sum();
    assert_eq!(counted as usize, copies);
    // Godot no lee la extensión: copias en la malla.
    let (json, _) = gltf_json("campos-godot.glb", Some(modeleasy_io::Target::Godot));
    assert!(json.get("extensionsRequired").is_none() && !json.to_string().contains("EXT_mesh_gpu_instancing"));
    // Las dos vuelven igual (no exactamente como el original: el terreno
    // desplazado tiene cuadriláteros que no son planos y se triangulan de otra forma).
    let (back, inline) = (importing(&dir, "campos.glb"), importing(&dir, "campos-godot.glb"));
    assert_same_shape(&world_mesh(&inline), &world_mesh(&back), "campos.glb");
    assert_same_normals(&inline, &back, "campos.glb");
    assert_eq!(analyze(&world_mesh(&back)).triangles, analyze(&world_mesh(&doc)).triangles);
    // Una op que cambia las copias después del scatter las deja en la malla.
    doc.objects[0].ops.push(serde_json::from_str(r##"{"op": "paint", "color": "#ff0000"}"##).unwrap());
    let scene = evaluate(&doc).unwrap();
    let options = modeleasy_io::ExportOptions::for_target(None, &scene);
    let summary = modeleasy_io::export_with(&doc, &scene, &dir.join("pintado.glb"), options).unwrap();
    assert!(!summary.contains("instancias (EXT"), "{summary}");
}
