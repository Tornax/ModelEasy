//! Wavefront OBJ con sus materiales MTL.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use glam::{DMat4, DVec2, DVec3};
use modeleasy_core::Color;

use super::{assemble, clean_name, Builder, FileImage, FileMaterial, Imported, Vertex};

fn numbers(tokens: &[&str]) -> Vec<f64> {
    tokens.iter().map_while(|t| t.parse::<f64>().ok()).collect()
}

/// Líneas lógicas (une las que terminan en '\').
fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut start = 0;
    for (i, line) in text.lines().enumerate() {
        if current.is_empty() {
            start = i + 1;
        }
        match line.strip_suffix('\\') {
            Some(rest) => {
                current.push_str(rest);
                current.push(' ');
            }
            None => {
                current.push_str(line);
                out.push((start, std::mem::take(&mut current)));
            }
        }
    }
    if !current.is_empty() {
        out.push((start, current));
    }
    out
}

/// Lo que va tras la palabra clave, sin comentario.
fn rest_of(line: &str) -> &str {
    let line = line.split('#').next().unwrap_or("").trim();
    line.split_once(char::is_whitespace).map_or("", |(_, r)| r.trim())
}

/// Nombre del archivo de un map_Kd, saltando sus opciones (-s 1 1 1, -clamp on…).
fn map_file(rest: &str) -> String {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() && tokens[i].starts_with('-') {
        i += 1;
        while i < tokens.len()
            && (tokens[i].parse::<f64>().is_ok() || tokens[i] == "on" || tokens[i] == "off")
        {
            i += 1;
        }
    }
    tokens[i.min(tokens.len())..].join(" ")
}

/// Mapas de un material del .mtl que hay que leer para convertirlos.
#[derive(Default)]
struct MtlMaps {
    /// map_Bump o bump: un mapa de normales (como lo escriben Blender y
    /// ModelEasy) salvo que sea gris (un mapa de alturas).
    bump: Option<PathBuf>,
    /// map_Pr y map_Pm: rugosidad y metálico, en gris.
    rough: Option<PathBuf>,
    metal: Option<PathBuf>,
}

/// Si la imagen es gris (un mapa de alturas, no de normales).
fn is_gray(img: &crate::texture::SourceImage) -> bool {
    img.pixels.iter().all(|p| (p[0] - p[1]).abs() < 0.02 && (p[1] - p[2]).abs() < 0.02)
}

/// Completa los mapas que hay que leer: el relieve si es de normales y la
/// rugosidad y el metálico en una imagen (verde y azul, como en glTF).
fn convert_maps(
    m: &mut FileMaterial,
    maps: MtlMaps,
    mtl_dir: &Path,
    lib_dir: &Path,
    notes: &mut Vec<String>,
) {
    let load = |file: &PathBuf| crate::texture::load_image_as(&mtl_dir.join(file), false);
    if let Some(file) = maps.bump.filter(|_| m.normal.is_none()) {
        match load(&file) {
            Ok(img) if is_gray(&img) => {
                notes.push(format!("'{}': map_Bump en gris (alturas) no se importa", m.key))
            }
            Ok(_) => m.normal = Some(FileImage::Path(lib_dir.join(file))),
            Err(e) => notes.push(format!("'{}': map_Bump: {e}", m.key)),
        }
    }
    if maps.rough.is_none() && maps.metal.is_none() {
        return;
    }
    let read = |file: &Option<PathBuf>| file.as_ref().map(load).transpose();
    match (read(&maps.rough), read(&maps.metal)) {
        (Ok(rough), Ok(metal)) => {
            let size = |i: &Option<std::sync::Arc<crate::texture::SourceImage>>| {
                i.as_ref().map(|i| (i.width, i.height))
            };
            let (w, h) = match (size(&rough), size(&metal)) {
                (Some(a), Some(b)) if a != b => {
                    notes.push(format!("'{}': map_Pr y map_Pm de distinto tamaño no se importan", m.key));
                    return;
                }
                (Some(a), _) | (None, Some(a)) => a,
                (None, None) => return,
            };
            let at = |i: &Option<std::sync::Arc<crate::texture::SourceImage>>, k: usize| {
                i.as_ref().map_or(255, |i| (i.pixels[k][0] * 255.0).round() as u8)
            };
            let rgb: Vec<u8> =
                (0..(w * h) as usize).flat_map(|k| [0, at(&rough, k), at(&metal, k)]).collect();
            m.metal_rough = Some(FileImage::Bytes {
                data: std::sync::Arc::new(crate::texture::rgb_png(w, h, &rgb)),
                ext: "png",
            });
            // Los mapas multiplican al factor: sin Pr ni Pm valen 1.
            if maps.rough.is_some() {
                m.roughness = 1.0;
            }
            if maps.metal.is_some() {
                m.metallic = 1.0;
            }
        }
        (Err(e), _) | (_, Err(e)) => notes.push(format!("'{}': map_Pr/map_Pm: {e}", m.key)),
    }
}

/// Materiales de un .mtl; las texturas, relativas a la carpeta del .obj.
fn read_mtl(
    path: &Path,
    lib: &str,
    out: &mut HashMap<String, FileMaterial>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let text = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&text);
    let lib_dir = Path::new(lib).parent().map(Path::to_path_buf).unwrap_or_default();
    let mtl_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut current: Option<(FileMaterial, MtlMaps)> = None;
    let mut has_d = false;
    let mut flush = |m: Option<(FileMaterial, MtlMaps)>, out: &mut HashMap<String, FileMaterial>| {
        if let Some((mut m, maps)) = m {
            if !out.contains_key(&m.key) {
                convert_maps(&mut m, maps, &mtl_dir, &lib_dir, notes);
                out.insert(m.key.clone(), m);
            }
        }
    };
    for line in text.lines() {
        let tokens: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        let Some((&key, args)) = tokens.split_first() else {
            continue;
        };
        if key == "newmtl" {
            flush(current.take(), out);
            current = Some((FileMaterial::plain(clean_name(rest_of(line))), MtlMaps::default()));
            has_d = false;
            continue;
        }
        let Some((m, maps)) = current.as_mut() else {
            continue;
        };
        let v = numbers(args);
        // Los colores del MTL van en sRGB (como los escribe ModelEasy).
        let srgb = |v: &[f64]| -> Option<[f32; 3]> {
            match v {
                [r, g, b, ..] => Some(Color([*r as f32, *g as f32, *b as f32]).linear()),
                [x] => Some(Color([*x as f32; 3]).linear()),
                _ => None,
            }
        };
        match key {
            "Kd" => m.color = srgb(&v).unwrap_or(m.color),
            "Ke" => m.emissive = srgb(&v).filter(|e| e.iter().any(|x| *x > 0.0)),
            "d" => {
                if let Some(d) = v.first() {
                    m.opacity = *d as f32;
                    has_d = true;
                }
            }
            "Tr" if !has_d => {
                if let Some(t) = v.first() {
                    m.opacity = 1.0 - *t as f32;
                }
            }
            "Ns" => {
                if let Some(ns) = v.first() {
                    // Inversa de la rugosidad que escribe el exportador de OBJ.
                    m.roughness = 1.0 - ((ns - 10.0) / 900.0).clamp(0.0, 1.0).sqrt() as f32;
                }
            }
            "Pr" => m.roughness = v.first().map_or(m.roughness, |x| *x as f32),
            "Pm" => m.metallic = v.first().map_or(m.metallic, |x| *x as f32),
            "map_Kd" | "norm" | "map_Ke" | "map_Bump" | "bump" | "map_Pr" | "map_Pm" => {
                let file = map_file(rest_of(line)).replace('\\', "/");
                if file.is_empty() {
                    continue;
                }
                let file = PathBuf::from(file);
                match key {
                    "map_Kd" => m.image = Some(FileImage::Path(lib_dir.join(file))),
                    "norm" => m.normal = Some(FileImage::Path(lib_dir.join(file))),
                    "map_Ke" => m.emissive_map = Some(FileImage::Path(lib_dir.join(file))),
                    "map_Pr" => maps.rough = Some(file),
                    "map_Pm" => maps.metal = Some(file),
                    _ => maps.bump = Some(file),
                }
            }
            _ => {}
        }
    }
    flush(current, out);
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Imported, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    let dir = path.parent().unwrap_or(Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).map(clean_name).unwrap_or_default();
    let mut part = if stem.is_empty() { "objeto".to_string() } else { stem };
    let mut positions: Vec<DVec3> = Vec::new();
    let mut vcolors: Vec<Option<[f32; 4]>> = Vec::new();
    let mut uvs: Vec<DVec2> = Vec::new();
    let mut normals: Vec<DVec3> = Vec::new();
    let mut libs: Vec<String> = Vec::new();
    let mut material: Option<String> = None;
    let mut used: HashSet<String> = HashSet::new();
    let mut builder = Builder::new();
    let mut notes = Vec::new();
    for (number, line) in logical_lines(&text) {
        let tokens: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        let Some((&key, args)) = tokens.split_first() else {
            continue;
        };
        let bad = |what: &str| format!("línea {number}: {what}");
        match key {
            "v" => {
                let v = numbers(args);
                if v.len() < 3 {
                    return Err(bad("v necesita x y z"));
                }
                positions.push(DVec3::new(v[0], v[1], v[2]));
                vcolors.push((v.len() >= 6).then(|| {
                    let [r, g, b] = Color([v[3] as f32, v[4] as f32, v[5] as f32]).linear();
                    [r, g, b, 1.0]
                }));
            }
            "vt" => {
                let v = numbers(args);
                uvs.push(DVec2::new(v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0)));
            }
            "vn" => {
                let v = numbers(args);
                if v.len() < 3 {
                    return Err(bad("vn necesita x y z"));
                }
                normals.push(DVec3::new(v[0], v[1], v[2]));
            }
            "f" => {
                // Índices desde 1; negativos, desde el final.
                let index = |text: &str, len: usize| -> Result<Option<usize>, String> {
                    if text.is_empty() {
                        return Ok(None);
                    }
                    let i: i64 = text.parse().map_err(|_| bad(&format!("índice no válido '{text}'")))?;
                    let at = if i > 0 { i - 1 } else { len as i64 + i };
                    if i == 0 || at < 0 || at as usize >= len {
                        return Err(bad(&format!("índice {i} fuera de rango")));
                    }
                    Ok(Some(at as usize))
                };
                let mut corners = Vec::with_capacity(args.len());
                for c in args {
                    let mut it = c.split('/');
                    let p = index(it.next().unwrap_or(""), positions.len())?
                        .ok_or_else(|| bad("cara sin vértice"))?;
                    let t = index(it.next().unwrap_or(""), uvs.len())?;
                    let n = index(it.next().unwrap_or(""), normals.len())?;
                    corners.push(Vertex {
                        p: positions[p],
                        uv: t.map(|t| uvs[t]),
                        color: vcolors[p],
                        normal: n.map(|n| normals[n]),
                        ..Vertex::default()
                    });
                }
                if let Some(m) = &material {
                    used.insert(m.clone());
                }
                builder.polygon(&corners, material.as_deref(), &part);
            }
            "o" | "g" => {
                let name = clean_name(rest_of(&line));
                if !name.is_empty() {
                    part = name;
                }
            }
            "usemtl" => {
                let name = clean_name(rest_of(&line));
                material = (!name.is_empty()).then_some(name);
            }
            "mtllib" => libs.push(rest_of(&line).replace('\\', "/")),
            "l" | "p" => notes.push("los puntos y las líneas no se importan".to_string()),
            _ => {}
        }
    }
    let mut library: HashMap<String, FileMaterial> = HashMap::new();
    for lib in &libs {
        let lib_path: PathBuf = dir.join(lib);
        if let Err(e) = read_mtl(&lib_path, lib, &mut library, &mut notes) {
            notes.push(format!("no se pudo leer el .mtl ({e})"));
        }
    }
    let mut materials: Vec<FileMaterial> = Vec::new();
    let mut names: Vec<&String> = used.iter().collect();
    names.sort();
    for name in names {
        materials.push(library.remove(name).unwrap_or_else(|| {
            notes.push(format!("el material '{name}' no está en el .mtl"));
            FileMaterial::plain(name.clone())
        }));
    }
    let (mesh, smooth_angle) = assemble(vec![builder.finish(DMat4::IDENTITY)]);
    Ok(Imported { mesh, materials, smooth_angle, notes, ..Imported::default() })
}
