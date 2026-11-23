//! Exportación. El formato sale de la extensión del archivo:
//! - `.glb`: glTF binario, con jerarquía, instancias y materiales PBR. Para
//!   juegos (Godot, Unity, Unreal, three.js) y para Blender.
//! - `.obj` (+ `.mtl`): malla en coordenadas del mundo, para casi cualquier programa.
//! - `.stl`: binario en MILÍMETROS, que es lo que asumen los programas de impresión 3D.
//!
//! Los objetos invisibles (y sus hijos) no se exportan.

mod glb;
mod obj;
mod stl;

use std::path::Path;

use glam::DVec3;
use modeleasy_core::Document;
use modeleasy_geom::EvaluatedScene;

pub use glb::GlbOptions as ExportOptions;
pub use glb::{CollisionExport, LodExport};
pub use modeleasy_geom::engine::Target;

/// Exporta y devuelve un resumen de una línea.
pub fn export(doc: &Document, scene: &EvaluatedScene, path: &Path) -> Result<String, String> {
    export_with(doc, scene, path, ExportOptions::default())
}

/// Como `export`, con opciones (la paleta solo afecta a `.glb`).
pub fn export_with(
    doc: &Document,
    scene: &EvaluatedScene,
    path: &Path,
    options: ExportOptions,
) -> Result<String, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let summary = match ext.as_str() {
        "glb" => {
            let (bytes, summary) = glb::write_glb_with(doc, scene, options)?;
            std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            summary
        }
        "obj" => obj::write_obj(doc, scene, path, if options.obj_centimeters { 0.01 } else { 1.0 })?,
        "stl" => {
            let (bytes, tris) = stl::write_stl(scene);
            std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            format!("{tris} triángulos, en milímetros")
        }
        other => {
            return Err(format!(
                "formato '{other}' no soportado: usa .glb, .obj o .stl"
            ))
        }
    };
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    Ok(format!(
        "Escrito {} ({:.1} KB): {summary}",
        path.display(),
        size as f64 / 1024.0
    ))
}

/// Escribe los mapas horneados de cada objeto con bake como PNG en `dir`
/// (`<objeto>_normal.png`, `_ao.png`, `_color.png`) y devuelve un resumen.
pub fn write_bake_maps(doc: &Document, scene: &EvaluatedScene, dir: &Path) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let baked = modeleasy_geom::bake::bake_scene(doc, scene, None)?;
    if baked.is_empty() {
        return Err("ningún objeto tiene bake".into());
    }
    let mut lines = Vec::new();
    let mut order: Vec<_> = baked.into_iter().collect();
    order.sort_by_key(|(i, _)| *i);
    for (i, maps) in order {
        let name = &doc.objects[i].name;
        let mut files = Vec::new();
        for (suffix, rgb) in [("normal", maps.normal_rgb8()), ("ao", maps.ao_rgb8()), ("color", maps.color_rgb8())] {
            if let Some(rgb) = rgb {
                let path = dir.join(format!("{name}_{suffix}.png"));
                std::fs::write(&path, rgb_png(maps.size, &rgb)).map_err(|e| format!("{}: {e}", path.display()))?;
                files.push(path.display().to_string());
            }
        }
        lines.push(format!("{name}: {} en {:.2} s\n  {}", maps.summary(), maps.seconds, files.join("\n  ")));
    }
    Ok(lines.join("\n"))
}

/// Codifica una imagen RGB8 cuadrada como PNG.
pub(crate) fn rgb_png(size: u32, rgb: &[u8]) -> Vec<u8> {
    png_of(size, rgb, png::ColorType::Rgb)
}

/// PNG RGBA cuadrado de lado `size`.
pub(crate) fn rgba_png(size: u32, rgba: &[u8]) -> Vec<u8> {
    png_of(size, rgba, png::ColorType::Rgba)
}

fn png_of(size: u32, data: &[u8], color: png::ColorType) -> Vec<u8> {
    let rgb = data;
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, size, size);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("cabecera PNG");
        writer.write_image_data(rgb).expect("datos PNG");
    }
    out
}

/// Objetos que se exportan: visibles y con malla.
pub(crate) fn exported(scene: &EvaluatedScene) -> impl Iterator<Item = &modeleasy_geom::EvaluatedObject> {
    scene.objects.iter().filter(|o| o.visible)
}

/// Deja en la escena solo `name` y sus hijos, en el espacio del objeto: sin
/// su posición ni su giro (sí con su escala) y con el origen en su pivote
/// (sin pivote, en su origen). Así un asset sale igual en `.glb` (nodo en el
/// origen), `.obj` y `.stl`. El objeto se exporta aunque esté oculto; las
/// cámaras y la luz del entorno no van y las animaciones solo llevan las
/// pistas de esos objetos.
pub fn isolate(doc: &Document, scene: &EvaluatedScene, name: &str) -> Result<(Document, EvaluatedScene), String> {
    let index = doc.object_index(name).ok_or_else(|| {
        let names: Vec<&str> = doc.objects.iter().map(|o| o.name.as_str()).collect();
        format!("no existe el objeto '{name}'; objetos: {}", names.join(", "))
    })?;
    let root = scene.objects.iter().find(|o| o.index == index).ok_or(format!("'{name}' no se evaluó"))?;
    let keep: Vec<&str> = std::iter::once(name).chain(doc.descendants(name)).collect();

    let mut out = doc.clone();
    out.cameras.clear();
    out.environment = None;
    let scale = DVec3::from(doc.objects[index].scale);
    let pivot = modeleasy_geom::engine::object_pivot(doc, scene, index);
    {
        let o = &mut out.objects[index];
        o.parent = None;
        o.bone = None;
        o.visible = true;
        o.position = (-scale * pivot).to_array();
        o.rotation = [0.0; 3];
    }
    for a in &mut out.animations {
        a.tracks.retain(|t| keep.contains(&t.object.as_str()));
        a.resolved.retain(|t| keep.contains(&t.object.as_str()));
    }
    out.animations.retain(|a| !a.tracks.is_empty());

    // Las matrices del mundo pasan del sitio del objeto al nuevo.
    let to_new = out.objects[index].local_matrix() * root.world.inverse();
    let mut isolated = scene.clone();
    for o in &mut isolated.objects {
        let name = doc.objects[o.index].name.as_str();
        if !keep.contains(&name) {
            o.visible = false;
            continue;
        }
        o.world = to_new * o.world;
        // Visible si lo son él y sus padres hasta el objeto.
        let mut visible = true;
        let mut at = Some(name);
        while let Some(n) = at.filter(|_| visible) {
            let obj = out.object(n).expect("existe");
            visible = obj.visible;
            at = obj.parent.as_deref();
        }
        o.visible = visible;
    }
    Ok((out, isolated))
}
