//! Wavefront OBJ + MTL, en coordenadas del mundo.

use std::fmt::Write as _;
use std::path::Path;

use glam::{DMat3, DVec3, Vec3};
use modeleasy_core::{Color, Document};
use modeleasy_geom::trimesh::build_trimesh;
use modeleasy_geom::EvaluatedScene;

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect()
}

/// El material de unas caras si tiene uv_transform (y el objeto no está
/// horneado: sus mapas van en las UV de la malla).
fn material_of(doc: &Document, baked: bool, name: Option<&str>) -> Option<(String, modeleasy_core::UvTransform)> {
    let m = doc.material(name?)?;
    let t = m.uv_transform.filter(|t| !t.is_identity() && !baked)?;
    Some((m.name.clone(), t))
}

/// Escribe las imágenes de una textura horneada (`<prefijo>_<mapa>.png`) y
/// devuelve sus líneas del MTL (con las extensiones PBR que leen Blender y
/// otros: map_Pr, map_Pm, map_Ke; la oclusión no tiene).
fn texture_lines(
    prefix: &str,
    img: &modeleasy_geom::texture::TextureImage,
    use_alpha: bool,
    images: &mut Vec<(String, Vec<u8>)>,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut add = |suffix: &str, png: Vec<u8>, key: &str| {
        let file = if suffix.is_empty() { format!("{prefix}.png") } else { format!("{prefix}_{suffix}.png") };
        images.push((file.clone(), png));
        lines.push(format!("{key} {file}"));
    };
    if img.has_color || (use_alpha && img.alpha.is_some()) {
        match img.color_rgba8().filter(|_| use_alpha) {
            Some(rgba) => {
                // La textura lleva el color y el alfa.
                add("", crate::rgba_png(img.size, &rgba), "Kd 1 1 1\nmap_Kd");
                let gray: Vec<u8> = rgba.chunks(4).flat_map(|c| [c[3]; 3]).collect();
                add("alpha", crate::rgb_png(img.size, &gray), "map_d");
            }
            None => add("", crate::rgb_png(img.size, &img.color_rgb8()), "Kd 1 1 1\nmap_Kd"),
        }
    }
    if let Some(n) = img.normal_rgb8() {
        add("normal", crate::rgb_png(img.size, &n), "map_Bump");
    }
    if let Some(orm) = img.orm_rgb8() {
        let channel = |k: usize| -> Vec<u8> { orm.chunks(3).flat_map(|c| [c[k]; 3]).collect() };
        add("roughness", crate::rgb_png(img.size, &channel(1)), "map_Pr");
        add("metallic", crate::rgb_png(img.size, &channel(2)), "map_Pm");
    }
    if let Some((rgb, _)) = img.emissive_rgb8() {
        add("emissive", crate::rgb_png(img.size, &rgb), "map_Ke");
    }
    lines
}

/// `unit`: metros por unidad del archivo (1 = metros, 0.01 = centímetros).
pub fn write_obj(doc: &Document, scene: &EvaluatedScene, path: &Path, unit: f64) -> Result<String, String> {
    let mtl_path = path.with_extension("mtl");
    let mtl_name = mtl_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("materials.mtl")
        .to_string();
    let mut obj = String::new();
    let _ = writeln!(obj, "# ModelEasy: {}\nmtllib {mtl_name}", doc.name);
    let mut used_default = false;
    let (mut v_base, mut n_base, mut t_base) = (1usize, 1usize, 1usize);
    let mut tris = 0;
    // Los objetos horneados llevan un material propio por cada uno suyo: el
    // del material con sus mapas (la oclusión, multiplicada en el color).
    let baked = modeleasy_geom::bake::bake_scene(doc, scene, None)?;
    let mut variants: Vec<(String, Option<String>, usize)> = Vec::new();
    for o in crate::exported(scene) {
        let maps = baked.get(&o.mesh_source);
        let tm = build_trimesh(&o.mesh, o.smooth_angle);
        let normal_m = DMat3::from_mat4(o.world).inverse().transpose();
        let flip = o.world.determinant() < 0.0;
        let _ = writeln!(obj, "o {}", sanitize(&o.name));
        // Con el color horneado, el color por vértice ya está en la textura.
        let vertex_colors = maps.is_none_or(|m| m.color.is_none());
        for (i, p) in tm.positions.iter().enumerate() {
            let w = o.world.transform_point3(Vec3::from(*p).as_dvec3()) / unit;
            match tm.colors.get(i).filter(|_| vertex_colors) {
                // Extensión habitual (Blender, MeshLab): color sRGB tras la posición.
                Some(c) => {
                    let [r, g, b] = Color::from_linear([c[0], c[1], c[2]]).0;
                    let _ = writeln!(obj, "v {:.6} {:.6} {:.6} {r:.4} {g:.4} {b:.4}", w.x, w.y, w.z);
                }
                None => {
                    let _ = writeln!(obj, "v {:.6} {:.6} {:.6}", w.x, w.y, w.z);
                }
            }
        }
        for [u, v] in &tm.uvs {
            let _ = writeln!(obj, "vt {u:.6} {v:.6}");
        }
        for n in &tm.normals {
            let w: DVec3 = (normal_m * Vec3::from(*n).as_dvec3()).normalize_or_zero();
            let _ = writeln!(obj, "vn {:.5} {:.5} {:.5}", w.x, w.y, w.z);
        }
        let mut current: Option<String> = None;
        // Las caras de un material con uv_transform llevan sus propias UV
        // (el MTL no puede girarlas), escritas al usarlas.
        let mut moved_uv: std::collections::HashMap<(u32, String), usize> = Default::default();
        let mut extra_uv = 0usize;
        for (t, idx) in tm.indices.iter().enumerate() {
            let material = tm.tri_material[t]
                .map(|m| o.mesh.material_names[m as usize].clone())
                .or_else(|| o.material.clone());
            let name = match maps {
                Some(_) => {
                    let variant = format!("{}__{}", material.as_deref().unwrap_or("default"), doc.objects[o.mesh_source].name);
                    if !variants.iter().any(|(v, ..)| *v == variant) {
                        variants.push((variant.clone(), material, o.mesh_source));
                    }
                    variant
                }
                None => material.unwrap_or_else(|| {
                    used_default = true;
                    "default".into()
                }),
            };
            if current.as_ref() != Some(&name) {
                let _ = writeln!(obj, "usemtl {}", sanitize(&name));
                current = Some(name);
            }
            let mut idx = *idx;
            if flip {
                idx.swap(1, 2);
            }
            let transform = material_of(doc, maps.is_some(), tm.tri_material[t].map(|m| o.mesh.material_names[m as usize].as_str()).or(o.material.as_deref()));
            let uv_index = idx.map(|i| match &transform {
                Some((key, tr)) => *moved_uv.entry((i, key.clone())).or_insert_with(|| {
                    let [u, v] = tr.apply(tm.uvs[i as usize]);
                    let _ = writeln!(obj, "vt {u:.6} {v:.6}");
                    extra_uv += 1;
                    t_base + tm.uvs.len() + extra_uv - 1
                }),
                None => i as usize + t_base,
            });
            let [a, b, c] = idx.map(|i| i as usize);
            let k = |i: usize| idx.iter().position(|x| *x as usize == i).unwrap_or(0);
            let corner = |i: usize| format!("{}/{}/{}", i + v_base, uv_index[k(i)], i + n_base);
            let _ = writeln!(obj, "f {} {} {}", corner(a), corner(b), corner(c));
            tris += 1;
        }
        v_base += tm.positions.len();
        n_base += tm.normals.len();
        t_base += tm.uvs.len() + extra_uv;
    }

    let mut textures: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut mtl = String::from("# ModelEasy\n");
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("modelo").to_string();
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut images = Vec::new();
    for m in &doc.materials {
        if let Some(img) = modeleasy_geom::texture::bake(doc, m)? {
            let use_alpha = m.alpha() != modeleasy_core::AlphaMode::Opaque;
            let lines = texture_lines(&format!("{stem}_{}", sanitize(&m.name)), &img, use_alpha, &mut images);
            textures.insert(m.name.clone(), lines);
        }
    }
    let mut material_textures: std::collections::HashMap<String, Option<modeleasy_geom::texture::TextureImage>> =
        Default::default();
    for (variant, base, source) in &variants {
        let maps = &baked[source];
        let m = base.as_deref().and_then(|b| doc.material(b));
        let base_tex = match m {
            Some(m) => match material_textures.get(&m.name) {
                Some(t) => t.clone(),
                None => {
                    let t = modeleasy_geom::texture::bake(doc, m)?;
                    material_textures.insert(m.name.clone(), t.clone());
                    t
                }
            },
            None => None,
        };
        let color = m.map_or(Color::GRAY, |m| m.color).linear();
        let uvt = m.and_then(|m| m.uv_transform).unwrap_or_default();
        let img = maps.composite(base_tex.as_ref(), color, |uv| uvt.apply(uv), maps.size);
        let use_alpha = m.is_some_and(|m| m.alpha() != modeleasy_core::AlphaMode::Opaque);
        let lines = texture_lines(&format!("{stem}_{}", sanitize(variant)), &img, use_alpha, &mut images);
        textures.insert(variant.clone(), lines);
    }
    // Índice de refracción (Ni) de lo que transmite o no es el de por defecto.
    let ior_of = |m: &modeleasy_core::Material| (m.transmission > 0.0 || m.ior != 1.5).then_some(m.ior);
    let mut write_mat = |name: &str, color: Color, roughness: f32, opacity: f32, emissive: Option<Color>, ior: Option<f32>| {
        let [r, g, b] = color.0;
        let _ = writeln!(mtl, "newmtl {}", sanitize(name));
        match textures.get(name) {
            Some(lines) => {
                for line in lines {
                    let _ = writeln!(mtl, "{line}");
                }
                if !lines.iter().any(|l| l.contains("map_Kd")) {
                    let _ = writeln!(mtl, "Kd {r:.4} {g:.4} {b:.4}");
                }
            }
            None => {
                let _ = writeln!(mtl, "Kd {r:.4} {g:.4} {b:.4}");
            }
        }
        let _ = writeln!(mtl, "Ns {:.1}", (1.0 - roughness).powi(2) * 900.0 + 10.0);
        let _ = writeln!(mtl, "d {opacity:.3}");
        if let Some(ior) = ior {
            let _ = writeln!(mtl, "Ni {ior:.3}");
        }
        if let Some(e) = emissive {
            let [r, g, b] = e.0;
            let _ = writeln!(mtl, "Ke {r:.4} {g:.4} {b:.4}");
        }
        let _ = writeln!(mtl);
    };
    for m in &doc.materials {
        write_mat(&m.name, m.color, m.roughness, m.opacity, m.emissive, ior_of(m));
    }
    if used_default {
        write_mat("default", Color::GRAY, 0.6, 1.0, None, None);
    }
    for (variant, base, _) in &variants {
        match base.as_deref().and_then(|b| doc.material(b)) {
            Some(m) => write_mat(variant, m.color, m.roughness, m.opacity, m.emissive, ior_of(m)),
            None => write_mat(variant, Color::GRAY, 0.6, 1.0, None, None),
        }
    }
    std::fs::write(path, obj).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(&mtl_path, mtl).map_err(|e| format!("{}: {e}", mtl_path.display()))?;
    for (file, bytes) in &images {
        let p = dir.join(file);
        std::fs::write(&p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let extra = if images.is_empty() { String::new() } else { format!(" y {} texturas PNG", images.len()) };
    let units = if unit == 1.0 { "" } else { ", en centímetros" };
    Ok(format!("{tris} triángulos{units}, materiales en {mtl_name}{extra}"))
}
