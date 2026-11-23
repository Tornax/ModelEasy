use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine as _;
use modeleasy_core::{Document, Object, Op};

use super::*;
use crate::analysis::analyze;
use crate::trimesh::build_trimesh;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("modeleasy-import-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn closed(mesh: &Mesh) -> crate::MeshReport {
    let r = analyze(mesh);
    assert!(r.issues().is_empty(), "{:?}", r.issues());
    r
}

/// Un .gltf con un buffer data: con la malla de triángulos `tm` (como la
/// exportaría cualquier programa: vértices repetidos en cada costura).
fn write_gltf(path: &Path, tm: &crate::TriMesh, extra_material: serde_json::Value) {
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut push = |bytes: Vec<u8>| {
        let at = bin.len();
        bin.extend_from_slice(&bytes);
        views.push(serde_json::json!({"buffer": 0, "byteOffset": at, "byteLength": bytes.len()}));
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        views.len() - 1
    };
    let f32s = |v: &[[f32; 3]]| v.iter().flatten().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let (lo, hi) = tm.positions.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
        ([0, 1, 2].map(|k| lo[k].min(p[k])), [0, 1, 2].map(|k| hi[k].max(p[k])))
    });
    let p = push(f32s(&tm.positions));
    let n = push(f32s(&tm.normals));
    let uv = push(tm.uvs.iter().flat_map(|[u, v]| [*u, 1.0 - *v]).flat_map(f32::to_le_bytes).collect());
    let i = push(tm.indices.iter().flatten().flat_map(|x| x.to_le_bytes()).collect());
    let count = tm.positions.len();
    let json = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "Mi pieza", "mesh": 0, "translation": [0.0, 0.5, 0.0]}],
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
            "indices": 3, "material": 0
        }]}],
        "materials": [extra_material],
        "accessors": [
            {"bufferView": p, "componentType": 5126, "count": count, "type": "VEC3", "min": lo, "max": hi},
            {"bufferView": n, "componentType": 5126, "count": count, "type": "VEC3"},
            {"bufferView": uv, "componentType": 5126, "count": count, "type": "VEC2"},
            {"bufferView": i, "componentType": 5125, "count": tm.indices.len() * 3, "type": "SCALAR"}
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bin)
        )}]
    });
    std::fs::write(path, serde_json::to_string(&json).unwrap()).unwrap();
}

#[test]
fn gltf_cube_comes_back_as_six_quads() {
    let dir = temp_dir("cubo");
    let mut cube = crate::primitives::cube([1.0, 2.0, 1.0], [1; 3]).unwrap();
    crate::eval::apply_op(&mut cube, &serde_json::from_str(r#"{"op":"uv"}"#).unwrap()).unwrap();
    let tm = build_trimesh(&cube, None);
    assert_eq!(tm.positions.len(), 24);
    write_gltf(
        &dir.join("cubo.gltf"),
        &tm,
        serde_json::json!({
            "name": "Pintura roja",
            "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.1, 0.1, 1.0], "metallicFactor": 0.5, "roughnessFactor": 0.3}
        }),
    );
    let data = load(&dir.join("cubo.gltf")).unwrap();
    let r = closed(&data.mesh);
    assert_eq!((r.vertices, r.faces, r.quads), (8, 6, 6));
    assert!((r.volume.unwrap() - 2.0).abs() < 1e-6);
    // La traslación del nodo se aplica.
    let (lo, hi) = r.bbox.unwrap();
    assert!((lo.y + 0.5).abs() < 1e-6 && (hi.y - 1.5).abs() < 1e-6, "{lo} {hi}");
    assert_eq!(data.parts(), ["Mi_pieza"]);
    assert_eq!(data.mesh.material_names, ["Pintura_roja"]);
    // Las UV de caja sobreviven (con v hacia arriba otra vez) en cada esquina.
    for (f, face) in data.mesh.faces.iter().enumerate() {
        let n = data.mesh.face_normal(f);
        let g = (0..cube.faces.len()).find(|&g| cube.face_normal(g).dot(n) > 0.999).unwrap();
        for (i, &v) in face.verts.iter().enumerate() {
            let p = data.mesh.positions[v as usize] - glam::DVec3::new(0.0, 0.5, 0.0);
            let k = cube.faces[g]
                .verts
                .iter()
                .position(|&w| cube.positions[w as usize].distance(p) < 1e-6)
                .unwrap();
            let (a, b) = (face.uvs().unwrap()[i], cube.faces[g].uvs().unwrap()[k]);
            assert!(a.distance(b) < 1e-6, "{a} {b}");
        }
    }
    // Normales planas: aristas vivas, sin suavizado.
    let tm = build_trimesh(&data.mesh, Some(180.0));
    assert_eq!(tm.positions.len(), 24, "las caras del cubo no se suavizan");
    let m = &data.materials[0];
    assert!((m.metallic - 0.5).abs() < 1e-6 && (m.roughness - 0.3).abs() < 1e-6);
}

#[test]
fn smooth_normals_give_a_smooth_angle() {
    let dir = temp_dir("esfera");
    let sphere = crate::primitives::sphere(0.5, 16, 8).unwrap();
    let tm = build_trimesh(&sphere, Some(180.0));
    write_gltf(&dir.join("esfera.gltf"), &tm, serde_json::json!({}));
    let data = load(&dir.join("esfera.gltf")).unwrap();
    let r = closed(&data.mesh);
    // Las bandas de la esfera UV son cuadriláteros planos; los polos, triángulos.
    assert_eq!(r.faces, sphere.faces.len(), "{}", r.full());
    for f in &data.mesh.faces {
        let a = f.shading.angle.expect("suave");
        assert!((20.0..=60.0).contains(&a), "{a}");
    }
    // Y reproduce las normales del archivo.
    let back = build_trimesh(&data.mesh, None);
    assert_eq!(back.positions.len(), tm.positions.len());
    // Un material sin nombre recibe uno.
    assert_eq!(data.mesh.material_names, ["material_0"]);
}

#[test]
fn obj_with_mtl_textures_and_colors() {
    let dir = temp_dir("obj");
    std::fs::write(
        dir.join("caja.mtl"),
        "newmtl madera clara\nKd 0.5 0.25 0.1\nNs 10\nd 0.5\nmap_Kd -s 1 1 1 tex/madera.png\n",
    )
    .unwrap();
    // Una pirámide de base cuadrada: la base es un n-gono del archivo, las caras
    // con índices negativos; la base lleva otro grupo.
    let obj = "mtllib caja.mtl\no piramide\n\
        v 0 0 0 1 0 0\nv 1 0 0 1 0 0\nv 1 0 1 1 0 0\nv 0 0 1 1 0 0\nv 0.5 1 0.5 1 1 1\n\
        usemtl madera clara\n\
        f -5 -1 -4\nf -4 -1 -3\nf -3 -1 -2\nf -2 -1 -5\n\
        g base\nusemtl sin_definir\nf 1 2 3 4\n";
    std::fs::write(dir.join("caja.obj"), obj).unwrap();
    let data = load(&dir.join("caja.obj")).unwrap();
    let r = closed(&data.mesh);
    assert_eq!((r.vertices, r.faces, r.ngons, r.quads), (5, 5, 0, 1));
    assert_eq!(data.parts(), ["piramide", "base"]);
    let wood = data.materials.iter().find(|m| m.key == "madera_clara").unwrap();
    assert!((wood.opacity - 0.5).abs() < 1e-6 && (wood.roughness - 1.0).abs() < 1e-6);
    assert_eq!(wood.image, Some(FileImage::Path("tex/madera.png".into())));
    assert!(data.notes.iter().any(|n| n.contains("sin_definir")), "{:?}", data.notes);
    // El color por vértice (sRGB en el archivo) pasa a lineal.
    let top = data
        .mesh
        .faces
        .iter()
        .find(|f| f.colors().is_some_and(|c| c.iter().any(|c| c[1] > 0.5)))
        .unwrap();
    assert!(top.colors().unwrap().iter().any(|c| (c[0] - 1.0).abs() < 1e-6 && c[1] == 0.0));
    // Un índice fuera de rango dice la línea.
    std::fs::write(dir.join("mal.obj"), "v 0 0 0\nv 1 0 0\nf 1 2 7\n").unwrap();
    let e = load(&dir.join("mal.obj")).unwrap_err();
    assert!(e.contains("línea 3"), "{e}");
}

/// Un .stl binario (en mm) con los triángulos de `mesh`.
fn write_stl(path: &Path, mesh: &Mesh) {
    let tm = build_trimesh(mesh, None);
    let mut bytes = vec![0u8; 80];
    bytes.extend_from_slice(&(tm.indices.len() as u32).to_le_bytes());
    for t in &tm.indices {
        bytes.extend_from_slice(&[0u8; 12]);
        for &v in t {
            for x in tm.positions[v as usize] {
                bytes.extend_from_slice(&(x * 1000.0).to_le_bytes());
            }
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    std::fs::write(path, &bytes).unwrap();
}

#[test]
fn quads_pair_the_triangles_of_a_smoothed_mesh() {
    let dir = temp_dir("suave");
    let mut cube = crate::primitives::cube([1.0; 3], [4; 3]).unwrap();
    crate::eval::apply_op(&mut cube, &serde_json::from_str(r#"{"op":"smooth","iterations":2}"#).unwrap())
        .unwrap();
    let quads = cube.faces.iter().filter(|f| f.verts.len() == 4).count();
    write_stl(&dir.join("suave.stl"), &cube);
    let path = dir.join("suave.stl");
    // Los cuadriláteros alabeados no son coplanarios: sin quads quedan triángulos.
    let r = closed(&load(&path).unwrap().mesh);
    assert!(r.triangles > quads, "{}", r.full());
    let r = closed(&load_shaped(&path, None, Shape { merge: true, quads: 40.0 }).unwrap().mesh);
    assert!(r.quads * 10 >= quads * 9, "{} de {quads}: {}", r.quads, r.full());
    assert!(load_shaped(&path, None, Shape { merge: true, quads: -1.0 }).is_err());
}

#[test]
fn stl_in_millimetres() {
    let dir = temp_dir("stl");
    let cube = crate::primitives::cube([1.0; 3], [2, 1, 1]).unwrap();
    write_stl(&dir.join("pieza.stl"), &cube);
    let data = load(&dir.join("pieza.stl")).unwrap();
    let r = closed(&data.mesh);
    assert!((r.volume.unwrap() - 1.0).abs() < 1e-6);
    // Sin UV ni colores, las caras coplanarias vuelven a ser una por lado.
    assert_eq!(r.faces, 6);
    // merge: false conserva los triángulos del archivo; con quads, por parejas
    // vuelven a ser los cuadriláteros del cubo dividido.
    let raw = Shape { merge: false, quads: 0.0 };
    let r = closed(&load_shaped(&dir.join("pieza.stl"), None, raw).unwrap().mesh);
    assert_eq!((r.faces, r.triangles), (20, 20));
    let paired = Shape { merge: false, quads: 1.0 };
    let r = closed(&load_shaped(&dir.join("pieza.stl"), None, paired).unwrap().mesh);
    assert_eq!((r.faces, r.quads), (10, 10));

    let ascii = "solid x\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1000 0 0\nvertex 0 1000 0\nendloop\nendfacet\nendsolid\n";
    std::fs::write(dir.join("tri.stl"), ascii).unwrap();
    let data = load(&dir.join("tri.stl")).unwrap();
    assert_eq!(data.mesh.faces.len(), 1);
    assert!((data.mesh.positions[1].x - 1.0).abs() < 1e-9);
}

#[test]
fn op_maps_materials_and_follows_the_file() {
    let dir = temp_dir("op");
    let obj_v1 = "mtllib m.mtl\nv 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\nusemtl rojo\nf 4 3 2 1\n";
    std::fs::write(dir.join("m.mtl"), "newmtl rojo\nKd 1 0 0\n").unwrap();
    std::fs::write(dir.join("suelo.obj"), obj_v1).unwrap();
    let mut doc = Document::new("prueba");
    doc.base_dir = Some(dir.clone());
    let mut o = Object::new("suelo");
    o.ops.push(
        serde_json::from_str(r#"{"op":"import","path":"suelo.obj","scale":2,"tag":"importado"}"#).unwrap(),
    );
    doc.objects.push(o);

    // Sin enlazar, las caras no tienen material.
    let scene = crate::evaluate(&doc).unwrap();
    let mesh = &scene.objects[0].mesh;
    assert!(mesh.faces.iter().all(|f| f.material.is_none()));
    assert!((analyze(mesh).area - 4.0).abs() < 1e-9);
    assert!(mesh.find_tag("importado").is_some() && mesh.find_tag("suelo").is_some());

    // adopt crea el material y lo enlaza.
    let notes = adopt(&mut doc, None);
    assert!(notes[0].contains("rojo"), "{notes:?}");
    let Op::Import { materials, .. } = &doc.objects[0].ops[0] else { panic!() };
    assert_eq!(materials, &BTreeMap::from([("rojo".to_string(), "rojo".to_string())]));
    assert_eq!(doc.material("rojo").unwrap().color.to_hex(), "#ff0000");
    // Otra vez no cambia nada: la op ya estaba.
    let before = doc.clone();
    assert!(adopt(&mut doc, Some(&before)).is_empty());
    let scene = crate::evaluate(&doc).unwrap();
    assert_eq!(scene.objects[0].mesh.material_names, ["rojo"]);
    // Renombrar el material sigue la referencia; borrarlo deja un error.
    doc.rename_material("rojo", "teja").unwrap();
    assert!(crate::evaluate(&doc).is_ok());
    let mut broken = doc.clone();
    broken.materials.clear();
    assert!(crate::evaluate(&broken).unwrap_err().contains("teja"));

    // Si el archivo cambia, la malla se rehace aunque las ops sean iguales.
    let scene = crate::evaluate(&doc).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(dir.join("suelo.obj"), obj_v1.replace("v 1 0 1", "v 1 0 3")).unwrap();
    let again = crate::eval::evaluate_reusing(&doc, Some((&doc, &scene))).unwrap();
    assert!(!Arc::ptr_eq(&again.objects[0].mesh, &scene.objects[0].mesh));
    let same = crate::eval::evaluate_reusing(&doc, Some((&doc, &again))).unwrap();
    assert!(Arc::ptr_eq(&same.objects[0].mesh, &again.objects[0].mesh));

    // Errores claros.
    let mut missing = doc.clone();
    missing.objects[0].ops[0] = serde_json::from_str(r#"{"op":"import","path":"no.obj"}"#).unwrap();
    let e = crate::evaluate(&missing).unwrap_err();
    assert!(e.contains("op 0 (import)") && e.contains("no se encuentra"), "{e}");
}

#[test]
fn adopt_extracts_embedded_textures() {
    let dir = temp_dir("textura");
    let png = {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 4, 4);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&[200u8; 48]).unwrap();
        out
    };
    let image = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png));
    let cube = crate::primitives::cube([1.0; 3], [1; 3]).unwrap();
    let tm = build_trimesh(&cube, None);
    std::fs::create_dir_all(dir.join("modelos")).unwrap();
    let path = dir.join("modelos/caja.gltf");
    write_gltf(
        &path,
        &tm,
        serde_json::json!({"name": "piel", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}),
    );
    // Añade la imagen y la textura al JSON.
    let mut json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    json["images"] = serde_json::json!([{"uri": image}]);
    json["textures"] = serde_json::json!([{"source": 0}]);
    std::fs::write(&path, json.to_string()).unwrap();

    let mut doc = Document::new("prueba");
    doc.base_dir = Some(dir.clone());
    let mut o = Object::new("caja");
    o.ops.push(serde_json::from_str(r#"{"op":"import","path":"modelos/caja.gltf"}"#).unwrap());
    doc.objects.push(o);
    adopt(&mut doc, None);
    let tex = doc.material("piel").unwrap().texture.clone().unwrap();
    assert_eq!(tex.image.as_deref(), Some("modelos/caja_texturas/piel.png"));
    assert_eq!(std::fs::read(dir.join("modelos/caja_texturas/piel.png")).unwrap(), png);
    // La textura se puede hornear desde la escena.
    assert!(crate::texture::bake(&doc, doc.material("piel").unwrap()).unwrap().is_some());

    // Otra vez el mismo archivo: el material es igual y se reutiliza.
    let before = doc.clone();
    let mut o = Object::new("caja2");
    o.ops
        .push(serde_json::from_str(r#"{"op":"import","path":"modelos/caja.gltf","scale":2}"#).unwrap());
    doc.objects.push(o);
    let notes = adopt(&mut doc, Some(&before));
    assert!(notes[0].ends_with("iguales a los de la escena: piel"), "{notes:?}");
    assert_eq!(doc.materials.len(), 1);

    // Con otra imagen es otro material, y la imagen del primero no se toca.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let other =
        format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(tiny_png()));
    json["images"] = serde_json::json!([{"uri": other}]);
    std::fs::write(&path, json.to_string()).unwrap();
    let before = doc.clone();
    let mut o = Object::new("caja3");
    o.ops.push(serde_json::from_str(r#"{"op":"import","path":"modelos/caja.gltf"}"#).unwrap());
    doc.objects.push(o);
    let notes = adopt(&mut doc, Some(&before));
    assert!(
        notes[0].ends_with("distintos de los de la escena con el mismo nombre: piel → piel_2"),
        "{notes:?}"
    );
    let tex = doc.material("piel_2").unwrap().texture.clone().unwrap();
    assert_eq!(tex.image.as_deref(), Some("modelos/caja_texturas/piel_2.png"));
    assert_eq!(std::fs::read(dir.join("modelos/caja_texturas/piel.png")).unwrap(), png);
    assert_eq!(std::fs::read(dir.join("modelos/caja_texturas/piel_2.png")).unwrap(), tiny_png());
}

#[test]
fn materials_with_the_same_name_are_renamed_unless_equal() {
    let dir = temp_dir("conflicto");
    write_library(&dir);
    let mut doc = importer(&dir, r#"{"op":"import","path":"lib/muebles.json","object":"mesa"}"#);
    // Un roble de la escena, distinto del de la biblioteca.
    doc.materials.push(Material::new("roble", Color([0.8, 0.2, 0.1])));
    let notes = adopt(&mut doc, None);
    assert!(
        notes[0].contains(
            "materiales nuevos: metal; distintos de los de la escena con el mismo nombre: roble → roble_2"
        ),
        "{notes:?}"
    );
    let Op::Import { materials, .. } = &doc.objects[0].ops[0] else { panic!() };
    assert_eq!(materials["roble"], "roble_2");
    assert_eq!(doc.material("roble_2").unwrap().roughness, 0.7);
    assert_eq!(doc.material("roble").unwrap().color, Color([0.8, 0.2, 0.1]));

    // La misma mesa en otro objeto (después de pasar por JSON) usa roble_2 y metal.
    let mut doc: Document = serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
    doc.base_dir = Some(dir.clone());
    let before = doc.clone();
    let mut o = Object::new("otra");
    o.ops
        .push(serde_json::from_str(r#"{"op":"import","path":"lib/muebles.json","object":"mesa"}"#).unwrap());
    doc.objects.push(o);
    let notes = adopt(&mut doc, Some(&before));
    assert!(notes[0].contains("roble → roble_2; iguales a los de la escena: metal"), "{notes:?}");
    assert_eq!(doc.materials.len(), 3);

    // Con on_conflict reuse, el de la escena.
    let before = doc.clone();
    let mut o = Object::new("tercera");
    o.ops.push(
        serde_json::from_str(
            r#"{"op":"import","path":"lib/muebles.json","object":"mesa","on_conflict":"reuse"}"#,
        )
        .unwrap(),
    );
    doc.objects.push(o);
    let notes = adopt(&mut doc, Some(&before));
    assert!(notes[0].contains("usa los de la escena con el mismo nombre: roble, metal"), "{notes:?}");
    let Op::Import { materials, .. } = &doc.objects[2].ops[0] else { panic!() };
    assert_eq!(materials["roble"], "roble");
    assert_eq!(doc.materials.len(), 3);
    assert!(crate::evaluate(&doc).is_ok());
}

// ---------------------------------------------------------------------------
// Biblioteca de assets: objetos de otras escenas .json.

#[test]
fn gltf_map_scale_strength_and_transforms_per_texture() {
    let dir = temp_dir("mapas_por_textura");
    let image = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(tiny_png()));
    let cube = crate::primitives::cube([1.0; 3], [1; 3]).unwrap();
    let tm = build_trimesh(&cube, None);
    let path = dir.join("caja.gltf");
    let detail = serde_json::json!({"KHR_texture_transform": {"scale": [4.0, 4.0]}});
    write_gltf(
        &path,
        &tm,
        serde_json::json!({
            "name": "piedra",
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicRoughnessTexture": {"index": 0}},
            "normalTexture": {"index": 0, "scale": 0.4, "extensions": detail},
            "occlusionTexture": {"index": 0, "strength": 0.6, "extensions": detail}
        }),
    );
    let mut json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    json["images"] = serde_json::json!([{"uri": image}]);
    json["textures"] = serde_json::json!([{"source": 0}]);
    json["extensionsUsed"] = serde_json::json!(["KHR_texture_transform"]);
    std::fs::write(&path, json.to_string()).unwrap();
    let mut doc = Document::new("prueba");
    doc.base_dir = Some(dir.clone());
    let mut o = Object::new("caja");
    o.ops.push(serde_json::from_str(r#"{"op":"import","path":"caja.gltf"}"#).unwrap());
    doc.objects.push(o);
    let notes = adopt(&mut doc, None);
    assert!(notes.iter().all(|n| !n.contains("transform") && !n.contains("scale")), "{notes:?}");
    let m = doc.material("piedra").unwrap();
    assert!((m.normal_scale - 0.4).abs() < 1e-6 && (m.occlusion_strength - 0.6).abs() < 1e-6);
    assert!(m.uv_transform.is_none() && m.map_transforms.metal_rough.is_none());
    let t = m.map_transforms.normal.expect("el mapa de normales lleva la suya");
    assert_eq!(t.scale, [4.0, 4.0]);
    assert_eq!(m.map_transforms.occlusion, Some(t));
    assert!(doc.validate().is_empty(), "{:?}", doc.validate());
}

fn tiny_png() -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, 2, 2);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&[180u8; 12]).unwrap();
    out
}

/// `lib/muebles.json`: una mesa lejos del origen y girada, con una pata hija,
/// un hijo oculto y un material con imagen; un vaso; un boceto oculto.
fn write_library(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir.join("lib/img")).unwrap();
    std::fs::write(dir.join("lib/img/veta.png"), tiny_png()).unwrap();
    let path = dir.join("lib/muebles.json");
    std::fs::write(
        &path,
        r##"{"name": "muebles",
        "materials": [
            {"name": "roble", "color": "#a0703f", "roughness": 0.7, "texture": {"pattern": "image", "image": "img/veta.png"}},
            {"name": "metal", "color": "#cccccc", "metallic": 1, "roughness": 0.3}
        ],
        "objects": [
            {"name": "mesa", "position": [5, 0, 0], "rotation": [0, 90, 0], "material": "roble", "smooth_angle": 30,
             "ops": [{"op": "cube", "size": [1, 0.1, 0.5], "center": [0, 0.7, 0], "tag": "tablero"}]},
            {"name": "pata", "parent": "mesa", "position": [0.4, 0, 0], "material": "metal",
             "ops": [{"op": "cylinder", "radius": 0.02, "height": 0.65, "center": [0, 0.325, 0]}]},
            {"name": "oculta", "parent": "mesa", "visible": false, "ops": [{"op": "cube"}]},
            {"name": "boceto", "visible": false, "ops": [{"op": "cube"}]},
            {"name": "vaso", "position": [-3, 0, 0], "ops": [{"op": "cylinder", "radius": 0.04, "height": 0.1, "center": [0, 0.05, 0]}]}
        ]}"##,
    )
    .unwrap();
    path
}

fn importer(dir: &Path, op: &str) -> Document {
    let mut doc = Document::new("salon");
    doc.base_dir = Some(dir.to_path_buf());
    let mut o = Object::new("cosa");
    o.ops.push(serde_json::from_str(op).unwrap());
    doc.objects.push(o);
    doc
}

#[test]
fn scene_object_comes_in_its_local_space_with_children() {
    let dir = temp_dir("biblioteca");
    write_library(&dir);
    let mut doc = importer(&dir, r#"{"op":"import","path":"lib/muebles.json","object":"mesa"}"#);
    let notes = adopt(&mut doc, None);
    assert!(
        notes[0].starts_with("import lib/muebles.json#mesa: 2 piezas; materiales nuevos: roble, metal"),
        "{notes:?}"
    );

    // Los materiales llegan completos y la imagen sigue apuntando a su archivo.
    let roble = doc.material("roble").unwrap();
    assert_eq!(roble.texture.as_ref().unwrap().image.as_deref(), Some("lib/img/veta.png"));
    assert_eq!(roble.roughness, 0.7);
    assert_eq!(doc.material("metal").unwrap().metallic, 1.0);
    assert!(crate::texture::bake(&doc, roble).unwrap().is_some());
    assert_eq!(doc.objects[0].smooth_angle, None);

    // En el espacio de la mesa (sin su posición ni su giro), con la pata y sin lo oculto.
    let scene = crate::evaluate(&doc).unwrap();
    let mesh = &scene.objects[0].mesh;
    let r = closed(mesh);
    let (lo, hi) = r.bbox.unwrap();
    assert!((lo - DVec3::new(-0.5, 0.0, -0.25)).abs().max_element() < 1e-9, "{lo}");
    assert!((hi - DVec3::new(0.5, 0.75, 0.25)).abs().max_element() < 1e-9, "{hi}");
    assert_eq!(mesh.faces.len(), 6 + 18);
    // Cada objeto trae su sombreado en las caras: la mesa, suave a 30°; la pata, plana.
    let (mesa, pata) = (mesh.find_tag("mesa").unwrap(), mesh.find_tag("pata").unwrap());
    assert!(mesh.faces.iter().filter(|f| f.has_tag(mesa)).all(|f| f.shading.angle == Some(30.0)));
    assert!(mesh.faces.iter().filter(|f| f.has_tag(pata)).all(|f| f.shading.angle == Some(0.0)));
    for tag in ["mesa", "pata", "tablero", "side"] {
        assert!(mesh.find_tag(tag).is_some(), "falta la etiqueta {tag}");
    }
    assert!(mesh.find_tag("oculta").is_none());
    assert_eq!(scene.objects[0].mesh.material_names.len(), 2);
    let data = load_part(&dir.join("lib/muebles.json"), Some("mesa")).unwrap();
    assert_eq!(data.parts(), ["mesa", "pata"]);

    // Sin object, toda la escena visible en el espacio del mundo.
    let all = importer(&dir, r#"{"op":"import","path":"lib/muebles.json"}"#);
    let scene = crate::evaluate(&all).unwrap();
    let (lo, hi) = analyze(&scene.objects[0].mesh).bbox.unwrap();
    assert!((lo.x + 3.04).abs() < 1e-9 && (hi.x - 5.25).abs() < 1e-9, "{lo} {hi}");

    // Errores claros.
    let e = crate::evaluate(&importer(&dir, r#"{"op":"import","path":"lib/muebles.json","object":"sofa"}"#))
        .unwrap_err();
    assert!(e.contains("no existe el objeto 'sofa'") && e.contains("mesa, vaso"), "{e}");
    std::fs::write(dir.join("plano.obj"), "v 0 0 0\nv 1 0 0\nv 1 0 1\nf 1 3 2\n").unwrap();
    let e =
        crate::evaluate(&importer(&dir, r#"{"op":"import","path":"plano.obj","object":"x"}"#)).unwrap_err();
    assert!(e.contains("object solo vale con una escena .json"), "{e}");
}

#[test]
fn scene_object_imports_although_another_fails() {
    let dir = temp_dir("rota");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(
        dir.join("lib/mixta.json"),
        r#"{"name": "mixta", "objects": [
            {"name": "bien", "ops": [{"op": "cube"}, {"op": "boolean", "operation": "difference", "object": "molde"}]},
            {"name": "molde", "visible": false, "ops": [{"op": "cube", "size": [0.5, 2, 0.5]}]},
            {"name": "mal", "ops": [{"op": "cube"}, {"op": "extrude", "distance": 0.1, "select": "no_existe"}]}]}"#,
    )
    .unwrap();
    // La escena entera no evalúa, pero «bien» (con su herramienta oculta) sí se importa.
    assert!(crate::evaluate(&Document::load(dir.join("lib/mixta.json")).unwrap()).is_err());
    let scene = crate::evaluate(&importer(&dir, r#"{"op":"import","path":"lib/mixta.json","object":"bien"}"#))
        .unwrap();
    let v = analyze(&scene.objects[0].mesh).volume.unwrap();
    assert!((v - 0.75).abs() < 1e-9, "{v}");
    let e = crate::evaluate(&importer(&dir, r#"{"op":"import","path":"lib/mixta.json","object":"mal"}"#))
        .unwrap_err();
    assert!(e.contains("no_existe"), "{e}");
    assert!(crate::evaluate(&importer(&dir, r#"{"op":"import","path":"lib/mixta.json"}"#)).is_err());
    let assets = catalog(&dir).unwrap();
    let ok: Vec<(&str, bool)> = assets.iter().map(|a| (a.object.as_deref().unwrap(), a.data.is_ok())).collect();
    assert_eq!(ok, [("bien", true), ("mal", false)]);
}

#[test]
fn scene_imports_follow_nested_files_and_stop_cycles() {
    let dir = temp_dir("anidada");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    let quad = "v 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\nf 4 3 2 1\n";
    std::fs::write(dir.join("lib/pieza.obj"), quad).unwrap();
    std::fs::write(
        dir.join("lib/b.json"),
        r#"{"name": "b", "objects": [{"name": "b", "ops": [{"op": "import", "path": "pieza.obj"}]}]}"#,
    )
    .unwrap();
    let doc = importer(&dir, r#"{"op":"import","path":"lib/b.json","object":"b"}"#);
    // Se vigilan también los archivos que importa la otra escena.
    assert_eq!(scene_files(&doc), [dir.join("lib/b.json"), dir.join("lib/pieza.obj")]);
    let scene = crate::evaluate(&doc).unwrap();
    assert!((analyze(&scene.objects[0].mesh).area - 1.0).abs() < 1e-9);
    let same = crate::eval::evaluate_reusing(&doc, Some((&doc, &scene))).unwrap();
    assert!(Arc::ptr_eq(&same.objects[0].mesh, &scene.objects[0].mesh));
    // Cambiar el .obj que importa b.json rehace la malla.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        dir.join("lib/pieza.obj"),
        quad.replace("v 1 0 1", "v 1 0 3").replace("v 0 0 1", "v 0 0 3"),
    )
    .unwrap();
    let again = crate::eval::evaluate_reusing(&doc, Some((&doc, &scene))).unwrap();
    assert!(!Arc::ptr_eq(&again.objects[0].mesh, &scene.objects[0].mesh));
    assert!((analyze(&again.objects[0].mesh).area - 3.0).abs() < 1e-9);

    // Ciclos: entre dos escenas y una que se importa a sí misma.
    std::fs::write(
        dir.join("x.json"),
        r#"{"name": "x", "objects": [{"name": "x", "ops": [{"op": "import", "path": "y.json"}]}]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("y.json"),
        r#"{"name": "y", "objects": [{"name": "y", "ops": [{"op": "import", "path": "x.json"}]}]}"#,
    )
    .unwrap();
    let e = crate::evaluate(&importer(&dir, r#"{"op":"import","path":"x.json"}"#)).unwrap_err();
    assert!(e.contains("ciclo"), "{e}");
    assert!(scene_files(&importer(&dir, r#"{"op":"import","path":"x.json"}"#)).len() == 2);
    let me = Document::load(dir.join("x.json")).unwrap();
    assert!(crate::evaluate(&me).unwrap_err().contains("ciclo"));
}

#[test]
fn catalog_lists_root_objects_and_models() {
    let dir = temp_dir("catalogo");
    write_library(&dir);
    std::fs::write(dir.join("lib/pieza.obj"), "v 0 0 0\nv 1 0 0\nv 1 0 1\nf 1 3 2\n").unwrap();
    std::fs::write(dir.join("lib/ajustes.json"), r#"{"tema": "oscuro"}"#).unwrap();
    std::fs::create_dir_all(dir.join("lib/muebles_texturas")).unwrap();
    std::fs::write(dir.join("lib/muebles_texturas/no.obj"), "v 0 0 0\n").unwrap();
    std::fs::create_dir_all(dir.join("lib/.oculta")).unwrap();
    std::fs::write(dir.join("lib/.oculta/no.stl"), "solid\nendsolid\n").unwrap();

    let lib = dir.join("lib");
    let names: Vec<(String, Option<String>)> = entries(&lib)
        .unwrap()
        .into_iter()
        .map(|(f, o)| (f.file_name().unwrap().to_string_lossy().into_owned(), o))
        .collect();
    assert_eq!(
        names,
        [
            ("muebles.json".to_string(), Some("mesa".to_string())),
            ("muebles.json".to_string(), Some("vaso".to_string())),
            ("pieza.obj".to_string(), None),
        ]
    );
    let assets = catalog(&lib).unwrap();
    assert!(assets.iter().all(|a| a.data.is_ok()));
    // Quedan en la caché: load_part no vuelve a evaluar la escena.
    let cached_mesa = load_part(&lib.join("muebles.json"), Some("mesa")).unwrap();
    assert!(Arc::ptr_eq(&cached_mesa, assets[0].data.as_ref().unwrap()));

    let text = crate::report::library_report(&assets, &lib, &dir.join("escenas"), Some("PATA"));
    assert!(text.starts_with("1 de 3 assets"), "{text}");
    assert!(text.contains(r#""../lib/muebles.json" object "mesa": [1.00, 0.750, 0.500] m"#), "{text}");
    assert!(text.contains("piezas: mesa, pata; materiales: roble, metal"), "{text}");
    assert!(catalog(&dir.join("no")).is_err());
}

#[test]
fn relative_paths_climb_up_when_needed() {
    let dir = temp_dir("rutas");
    std::fs::create_dir_all(dir.join("lib/sub")).unwrap();
    std::fs::create_dir_all(dir.join("escenas")).unwrap();
    assert_eq!(relative_path(&dir.join("lib/sub/a.json"), &dir.join("escenas")), "../lib/sub/a.json");
    assert_eq!(relative_path(&dir.join("lib/sub/a.json"), &dir), "lib/sub/a.json");
    assert_eq!(relative_path(&dir.join("lib/a.json"), &dir.join("lib/sub")), "../a.json");
}

/// Un .gltf como los que salen de otros programas: el esqueleto bajo un nodo
/// «Armature» girado y escalado, la punta con un reposo distinto de la pose
/// de enlace, y canales lineales, a saltos y cúbicos. Importado y posado con
/// ModelEasy, cada vértice acaba donde lo pondría un motor.
#[test]
fn gltf_skins_pose_like_an_engine() {
    use glam::{DMat4, DQuat, DVec3};
    let dir = temp_dir("piel");
    // Una barra vertical de 2 m (en el espacio del Armature) con 4 tramos.
    let bar = crate::eval::evaluate_ops(&[serde_json::from_str(
        r#"{"op": "cube", "size": [0.2, 2, 0.2], "center": [0, 1, 0], "segments": [1, 4, 1]}"#,
    )
    .unwrap()])
    .unwrap();
    let tm = build_trimesh(&bar, None);
    let weight_top = |y: f32| ((y - 0.5) / 1.0).clamp(0.0, 1.0);
    let armature = DMat4::from_scale_rotation_translation(
        DVec3::splat(0.5),
        DQuat::from_rotation_z(30f64.to_radians()),
        DVec3::new(1.0, 0.0, 0.0),
    );
    let rest_top = DQuat::from_rotation_x(20f64.to_radians());
    let bind = [DMat4::IDENTITY, DMat4::from_translation(DVec3::Y)];

    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut push = |bytes: Vec<u8>| {
        let at = bin.len();
        bin.extend_from_slice(&bytes);
        views.push(serde_json::json!({"buffer": 0, "byteOffset": at, "byteLength": bytes.len()}));
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        views.len() - 1
    };
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let count = tm.positions.len();
    let (lo, hi) = tm.positions.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
        ([0, 1, 2].map(|k| lo[k].min(p[k])), [0, 1, 2].map(|k| hi[k].max(p[k])))
    });
    let p = push(f32s(&tm.positions.concat()));
    let j = push(tm.positions.iter().flat_map(|_| [0u16, 1, 0, 0]).flat_map(u16::to_le_bytes).collect());
    let w = push(f32s(
        &tm.positions
            .iter()
            .flat_map(|p| [1.0 - weight_top(p[1]), weight_top(p[1]), 0.0, 0.0])
            .collect::<Vec<_>>(),
    ));
    let i = push(tm.indices.iter().flatten().flat_map(|x| x.to_le_bytes()).collect());
    let ibm =
        push(f32s(&bind.iter().flat_map(|m| m.inverse().as_mat4().to_cols_array()).collect::<Vec<_>>()));
    let q = |q: DQuat| [q.x as f32, q.y as f32, q.z as f32, q.w as f32];
    let bend = rest_top * DQuat::from_rotation_z(60f64.to_radians());
    let turn = DQuat::from_rotation_y(15f64.to_radians());
    let t01 = push(f32s(&[0.0, 1.0]));
    let t_step = push(f32s(&[0.0, 0.5]));
    let rot_top = push(f32s(&[q(rest_top), q(bend)].concat()));
    let rot_root = push(f32s(&[q(DQuat::IDENTITY), q(turn)].concat()));
    let step = push(f32s(&[0.0, 0.0, 0.0, 0.2, 0.0, 0.0]));
    let cubic = push(f32s(&[[0.0; 3], [1.0; 3], [0.0; 3], [0.0; 3], [1.5; 3], [0.0; 3]].concat()));
    let accessor = |view: usize, count: usize, kind: &str, ct: u32| serde_json::json!({"bufferView": view, "componentType": ct, "count": count, "type": kind});
    let mut time_acc = accessor(t01, 2, "SCALAR", 5126);
    time_acc["min"] = serde_json::json!([0.0]);
    time_acc["max"] = serde_json::json!([1.0]);
    let mut step_acc = accessor(t_step, 2, "SCALAR", 5126);
    step_acc["min"] = serde_json::json!([0.0]);
    step_acc["max"] = serde_json::json!([0.5]);
    let mut pos_acc = accessor(p, count, "VEC3", 5126);
    pos_acc["min"] = serde_json::json!(lo);
    pos_acc["max"] = serde_json::json!(hi);
    let (a, r, t) = armature.to_scale_rotation_translation();
    let json = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [
            {"name": "Armature", "scale": a.to_array(), "rotation": [r.x, r.y, r.z, r.w], "translation": t.to_array(), "children": [1, 3]},
            {"name": "raiz", "children": [2]},
            {"name": "punta", "translation": [0.0, 1.0, 0.0], "rotation": q(rest_top)},
            {"name": "cuerpo", "mesh": 0, "skin": 0}
        ],
        "skins": [{"joints": [1, 2], "inverseBindMatrices": 4}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "JOINTS_0": 1, "WEIGHTS_0": 2}, "indices": 3}]}],
        "animations": [{"name": "saludo", "samplers": [
            {"input": 5, "output": 7},
            {"input": 5, "output": 8},
            {"input": 6, "output": 9, "interpolation": "STEP"},
            {"input": 5, "output": 10, "interpolation": "CUBICSPLINE"}
        ], "channels": [
            {"sampler": 0, "target": {"node": 2, "path": "rotation"}},
            {"sampler": 1, "target": {"node": 1, "path": "rotation"}},
            {"sampler": 2, "target": {"node": 1, "path": "translation"}},
            {"sampler": 3, "target": {"node": 2, "path": "scale"}}
        ]}],
        "accessors": [
            pos_acc,
            accessor(j, count, "VEC4", 5123),
            accessor(w, count, "VEC4", 5126),
            accessor(i, tm.indices.len() * 3, "SCALAR", 5125),
            accessor(ibm, 2, "MAT4", 5126),
            time_acc,
            step_acc,
            accessor(rot_top, 2, "VEC4", 5126),
            accessor(rot_root, 2, "VEC4", 5126),
            accessor(step, 2, "VEC3", 5126),
            accessor(cubic, 6, "VEC3", 5126)
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bin)
        )}]
    });
    std::fs::write(dir.join("piel.gltf"), serde_json::to_string(&json).unwrap()).unwrap();

    // El motor: nodos con su animación en t y la mezcla de las articulaciones.
    let engine = |t: f64| -> Vec<DVec3> {
        let s = |a: f64, b: f64| ((t - a) / (b - a)).clamp(0.0, 1.0);
        let root = DMat4::from_rotation_translation(
            DQuat::IDENTITY.slerp(turn, s(0.0, 1.0)),
            if t >= 0.5 { DVec3::new(0.2, 0.0, 0.0) } else { DVec3::ZERO },
        );
        let h = s(0.0, 1.0);
        let k = 1.0 + 0.5 * (3.0 * h * h - 2.0 * h * h * h);
        let top = DMat4::from_scale_rotation_translation(DVec3::splat(k), rest_top.slerp(bend, h), DVec3::Y);
        let joints = [armature * root, armature * root * top];
        tm.positions
            .iter()
            .map(|p| {
                let v = DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
                let wt = weight_top(p[1]) as f64;
                (0..2)
                    .map(|k| {
                        (joints[k] * bind[k].inverse()).transform_point3(v)
                            * if k == 0 { 1.0 - wt } else { wt }
                    })
                    .sum()
            })
            .collect()
    };
    // En reposo, la malla sin deformar (la pose de enlace) colocada por el
    // Armature; la punta doblada de su nodo llega en las claves.
    let rest: Vec<DVec3> = tm
        .positions
        .iter()
        .map(|p| armature.transform_point3(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)))
        .collect();

    let mut doc = Document::new("x");
    doc.base_dir = Some(dir.clone());
    let mut o = Object::new("barra");
    o.ops.push(serde_json::from_str(r#"{"op": "import", "path": "piel.gltf"}"#).unwrap());
    doc.objects.push(o);
    let notes = adopt(&mut doc, None);
    assert!(notes[0].contains("esqueleto de 2 huesos") && notes[0].contains("saludo"), "{notes:?}");
    assert!(doc.validate().is_empty(), "{:?}", doc.validate());
    let sk = doc.objects[0].skeleton.as_ref().unwrap();
    // La punta mira a lo largo del eje Y de su pose de enlace.
    let punta = sk.bone("punta").unwrap();
    let axis = (glam::DVec3::from(punta.tail) - glam::DVec3::from(punta.head)).normalize();
    let bind_axis = armature.transform_vector3(DVec3::Y).normalize();
    assert!(axis.dot(bind_axis) > 0.9999, "{axis} {bind_axis}");
    let anim = doc.animation("saludo").unwrap();
    let raiz = anim.track("barra", Some("raiz")).unwrap();
    assert_eq!(raiz.interpolation, modeleasy_core::Interp::Linear, "a saltos y lineal juntos");
    // El reposo de la punta (20° sobre el de enlace) va en sus claves.
    let top = anim.track("barra", Some("punta")).unwrap();
    assert!(top.rotation[0].1.iter().any(|a| (a.abs() - 20.0).abs() < 1e-3), "{:?}", top.rotation[0]);
    let scene = crate::evaluate(&doc).unwrap();
    let mesh = &scene.objects[0].mesh;
    // Cada vértice del motor con el de la malla importada en la misma posición de reposo.
    let index: Vec<usize> = rest
        .iter()
        .map(|r| {
            let v = (0..mesh.positions.len())
                .min_by(|&a, &b| mesh.positions[a].distance(*r).total_cmp(&mesh.positions[b].distance(*r)))
                .unwrap();
            assert!(mesh.positions[v].distance(*r) < 1e-5, "reposo {r} → {}", mesh.positions[v]);
            v
        })
        .collect();
    for t in [0.0, 0.2, 0.4, 0.6, 0.8, 1.0] {
        let posed = crate::anim::pose_scene(&doc, &scene, Some(anim), t);
        let want = engine(t);
        for (k, &v) in index.iter().enumerate() {
            let got = posed.objects[0].mesh.positions[v];
            assert!(got.distance(want[k]) < 2e-5, "t={t}: vértice {v}: {got} en vez de {}", want[k]);
        }
    }
}

/// Una boca: dos cuadrados que se tocan por un lado (con los vértices de ese
/// lado repetidos, como los labios), una forma que la abre (con nombre),
/// otra que lo sube todo (sin nombre) y una animación cúbica de la primera.
#[test]
fn gltf_morph_targets_become_shape_keys() {
    let dir = temp_dir("morph");
    let quad = |y0: f32, y1: f32| -> [[f32; 3]; 6] {
        [[0.0, y0, 0.0], [1.0, y0, 0.0], [1.0, y1, 0.0], [0.0, y0, 0.0], [1.0, y1, 0.0], [0.0, y1, 0.0]]
    };
    let positions: Vec<[f32; 3]> = quad(0.0, 1.0).into_iter().chain(quad(-1.0, 0.0)).collect();
    // Abrir: los de y=0 del de arriba suben y los del de abajo bajan.
    let open: Vec<[f32; 3]> = positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if p[1] != 0.0 {
                [0.0; 3]
            } else if i < 6 {
                [0.0, 0.1, 0.0]
            } else {
                [0.0, -0.1, 0.0]
            }
        })
        .collect();
    let lift: Vec<[f32; 3]> = positions.iter().map(|_| [0.0, 0.0, 0.2]).collect();
    let times: [f32; 2] = [0.0, 1.0];
    // Por clave: tangentes de entrada (2), valores (2) y de salida (2).
    let weights: [f32; 12] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut push = |bytes: Vec<u8>| {
        let at = bin.len();
        bin.extend_from_slice(&bytes);
        views.push(serde_json::json!({"buffer": 0, "byteOffset": at, "byteLength": bytes.len()}));
        views.len() - 1
    };
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let p = push(f32s(positions.as_flattened()));
    let o = push(f32s(open.as_flattened()));
    let l = push(f32s(lift.as_flattened()));
    let t = push(f32s(&times));
    let w = push(f32s(&weights));
    let json = serde_json::json!({
        "asset": {"version": "2.0"},
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "Boca", "mesh": 0, "translation": [0.0, 1.0, 0.0], "scale": [2.0, 2.0, 2.0], "weights": [0.5, 0.0]}],
        "meshes": [{"extras": {"targetNames": ["abrir"]}, "primitives": [{
            "attributes": {"POSITION": 0}, "targets": [{"POSITION": 1}, {"POSITION": 2}]
        }]}],
        "animations": [{"name": "hablar", "channels": [{"sampler": 0, "target": {"node": 0, "path": "weights"}}],
            "samplers": [{"input": 3, "output": 4, "interpolation": "CUBICSPLINE"}]}],
        "accessors": [
            {"bufferView": p, "componentType": 5126, "count": 12, "type": "VEC3", "min": [0.0, -1.0, 0.0], "max": [1.0, 1.0, 0.0]},
            {"bufferView": o, "componentType": 5126, "count": 12, "type": "VEC3", "min": [0.0, -0.1, 0.0], "max": [0.0, 0.1, 0.0]},
            {"bufferView": l, "componentType": 5126, "count": 12, "type": "VEC3", "min": [0.0, 0.0, 0.2], "max": [0.0, 0.0, 0.2]},
            {"bufferView": t, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0]},
            {"bufferView": w, "componentType": 5126, "count": 12, "type": "SCALAR"}
        ],
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len(), "uri": format!(
            "data:application/octet-stream;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bin)
        )}]
    });
    std::fs::write(dir.join("boca.gltf"), serde_json::to_string(&json).unwrap()).unwrap();

    let data = load(&dir.join("boca.gltf")).unwrap();
    // Los labios no se sueldan: 4 + 4 vértices, y cada cuadrado es una cara.
    assert_eq!(data.mesh.positions.len(), 8);
    assert_eq!(data.mesh.faces.len(), 2);
    assert!(!data.notes.iter().any(|n| n.contains("forma")), "{:?}", data.notes);
    let names: Vec<&str> = data.morphs.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["abrir", "Boca_forma_1"]);
    assert_eq!(data.morphs[0].weight, 0.5);
    // Los desplazamientos, escalados con el nodo.
    let reach = |m: &FileMorph| m.deltas.iter().map(|d| d.length()).fold(0.0, f64::max);
    assert!((reach(&data.morphs[0]) - 0.2).abs() < 1e-6);
    assert!(data.morphs[1].deltas.iter().all(|d| (d.z - 0.4).abs() < 1e-6 && d.x == 0.0 && d.y == 0.0));

    let mut doc = Document::new("x");
    doc.base_dir = Some(dir.clone());
    let mut o = Object::new("modelo");
    o.ops.push(serde_json::from_str(r#"{"op": "import", "path": "boca.gltf"}"#).unwrap());
    doc.objects.push(o);
    let notes = adopt(&mut doc, None);
    assert!(
        notes[0].contains("2 formas clave") && notes[0].contains("animaciones de formas: hablar"),
        "{notes:?}"
    );
    assert!(doc.validate().is_empty(), "{:?}", doc.validate());
    let keys = &doc.objects[0].shape_keys;
    assert_eq!((keys[0].name.as_str(), keys[0].weight), ("abrir", 0.5));
    // La escena se ve con la boca medio abierta.
    let scene = crate::evaluate(&doc).unwrap();
    let ys: Vec<f64> = scene.objects[0].mesh.positions.iter().map(|p| p.y).collect();
    assert!(ys.iter().any(|y| (y - 1.1).abs() < 1e-6) && ys.iter().any(|y| (y - 0.9).abs() < 1e-6), "{ys:?}");
    // La curva cúbica (tangentes 0) llega muestreada.
    let anim = doc.animation("hablar").unwrap();
    for (t, want) in [(0.0, 0.0), (0.25, 0.15625), (0.5, 0.5), (1.0, 1.0)] {
        let got = anim.shape_weight("modelo", "abrir", t).unwrap();
        assert!((got - want).abs() < 2e-3, "t={t}: {got} (quiero {want})");
    }
    assert!(anim.shape_weight("modelo", "Boca_forma_1", 0.5).is_some_and(|w| w == 0.0));
}

#[test]
fn builder_welds_only_vertices_that_move_together() {
    let v = |x: f64, y: f64| Vertex { p: DVec3::new(x, y, 0.0), ..Vertex::default() };
    let mut b = Builder::new();
    let (up, down, still) = (vec![DVec3::Y], vec![-DVec3::Y], vec![DVec3::ZERO]);
    b.polygon_morphed(
        &[v(0.0, 0.0), v(1.0, 0.0), v(0.0, 1.0)],
        &[up.clone(), up.clone(), still.clone()],
        None,
        "a",
    );
    b.polygon_morphed(
        &[v(1.0, 0.0), v(0.0, 0.0), v(1.0, -1.0)],
        &[down.clone(), up.clone(), still.clone()],
        None,
        "a",
    );
    b.polygon(&[v(5.0, 0.0), v(6.0, 0.0), v(5.0, 1.0)], None, "a");
    let built = b.finish_all(DMat4::from_scale(DVec3::splat(2.0)));
    // (1, 0) sube en una y baja en la otra: dos vértices; (0, 0), uno.
    assert_eq!(built.mesh.positions.len(), 8);
    assert_eq!(built.morph.len(), 8);
    assert_eq!(built.morph[0], vec![DVec3::Y * 2.0], "girados y escalados con la pieza");
    assert!(built.morph[5].is_empty(), "sin formas en esa cara");
}

#[test]
fn scene_shape_keys_come_with_the_asset() {
    let dir = temp_dir("biblioteca-formas");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(
        dir.join("lib/caras.json"),
        r#"{"name": "caras",
        "objects": [
            {"name": "cabeza", "position": [2, 0, 0], "rotation": [0, 90, 0], "ops": [
                {"op": "cube", "segments": [1, 4, 1]},
                {"op": "extrude", "distance": 0.2, "select": "top", "tag": "tapa"}],
             "shape_keys": [
                {"name": "alta", "weight": 0.25, "params": [{"op": 1, "set": {"distance": 0.6}}]},
                {"name": "bulto", "ops": [{"op": "translate", "offset": [0, 0, 0.3], "select": "front", "falloff": 0.4}]}]},
            {"name": "ceja", "parent": "cabeza", "position": [0, 1, 0], "rotation": [0, 90, 0],
             "ops": [{"op": "cube", "size": [0.3, 0.05, 0.05], "center": [0, 0.5, 0]}],
             "shape_keys": [{"name": "alta", "weight": 0.25, "ops": [{"op": "translate", "offset": [0.1, 0, 0]}]}]}
        ],
        "animations": [{"name": "hablar", "loop": true, "tracks": [
            {"object": "cabeza", "interpolation": "smooth", "shapes": {"alta": [[0, 0], [1, 1], [2, 0]]},
             "position": [[0, [2, 0, 0]], [2, [2, 1, 0]]]},
            {"object": "ceja", "shapes": {"alta": [[0, 1]]}}]}]}"#,
    )
    .unwrap();
    let lib = Document::load(dir.join("lib/caras.json")).unwrap();
    assert!(lib.validate().is_empty(), "{:?}", lib.validate());

    let data = load_part(&dir.join("lib/caras.json"), Some("cabeza")).unwrap();
    let names: Vec<&str> = data.morphs.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["alta", "bulto"], "las del mismo nombre son una");
    assert!(data.morphs.iter().all(|m| m.deltas.len() == data.mesh.positions.len()));
    // La ceja (girada 90° bajo la cabeza) se mueve en los ejes del asset.
    let ceja: Vec<DVec3> = data.morphs[0].deltas[data.mesh.positions.len() - 8..].to_vec();
    assert!(ceja.iter().all(|d| (*d - DVec3::new(0.0, 0.0, -0.1)).length() < 1e-9), "{ceja:?}");
    assert!(data.morphs[1].deltas[data.mesh.positions.len() - 8..].iter().all(|d| *d == DVec3::ZERO));
    // La malla es la base (pesos 0): el tapón sube 0.2.
    let n = data.mesh.positions.len() - 8;
    let top = data.mesh.positions[..n].iter().map(|p| p.y).fold(f64::MIN, f64::max);
    assert!((top - 0.7).abs() < 1e-9, "{top}");

    let mut doc = importer(&dir, r#"{"op":"import","path":"lib/caras.json","object":"cabeza"}"#);
    let notes = adopt(&mut doc, None);
    for want in ["2 formas clave", "animaciones de formas: hablar", "claves del propio objeto", "varios objetos animan"]
    {
        assert!(notes[0].contains(want), "falta «{want}»: {notes:?}");
    }
    assert!(doc.validate().is_empty(), "{:?}", doc.validate());
    let keys = &doc.objects[0].shape_keys;
    assert_eq!((keys[0].name.as_str(), keys[0].weight), ("alta", 0.25));

    // Se ve como en la biblioteca: el mismo peso en reposo y las mismas formas.
    let ours = crate::evaluate(&doc).unwrap();
    let theirs = crate::evaluate(&lib).unwrap();
    let (o, l) = (&ours.objects[0], theirs.get("cabeza").unwrap());
    let n = l.mesh.positions.len();
    let gap = |a: &[DVec3], b: &[DVec3]| a.iter().zip(b).map(|(p, q)| (*p - *q).length()).fold(0.0, f64::max);
    assert!(gap(&o.mesh.positions[..n], &l.mesh.positions) < 1e-9);
    let (os, ls) = (o.shapes.as_ref().unwrap(), l.shapes.as_ref().unwrap());
    for k in 0..2 {
        assert!(gap(&os.deltas[k][..n], &ls.deltas[k]) < 1e-9, "forma {k}");
    }
    // La pista suave llega muestreada y en bucle.
    let (a, b) = (doc.animation("hablar").unwrap(), lib.animation("hablar").unwrap());
    assert!(a.looping);
    for t in [0.0, 0.3, 0.5, 1.0, 1.7] {
        let (x, y) = (a.shape_weight("cosa", "alta", t).unwrap(), b.shape_weight("cabeza", "alta", t).unwrap());
        assert!((x - y).abs() < 5e-3, "t={t}: {x} frente a {y}");
    }
}
