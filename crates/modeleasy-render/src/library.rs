//! Hoja de miniaturas de una biblioteca de assets.

use std::path::PathBuf;

use modeleasy_core::{Document, Object, Op};

use crate::canvas::Canvas;
use crate::preview::{render_each, render_sheet, PreviewOptions, View};
use crate::text::{draw_label, text_width};

/// Un asset que dibujar: su nombre en la hoja, el archivo y el objeto (en
/// una escena .json).
pub struct AssetThumb {
    pub label: String,
    pub file: PathBuf,
    pub object: Option<String>,
}

/// Cada asset en perspectiva (con el suelo y sus materiales) y su nombre
/// debajo, en una cuadrícula. Cada uno se evalúa en su propia escena, así que
/// materiales con el mismo nombre en archivos distintos no se mezclan; uno que
/// no se puede leer sale con su error.
pub fn asset_sheet(assets: &[AssetThumb], size: u32) -> Canvas {
    let size = size.clamp(64, 512);
    let images: Vec<(Canvas, String)> = assets
        .iter()
        .map(|a| {
            let mut img = match thumbnail(a, size) {
                Ok(img) => img,
                Err(e) => {
                    let mut img = Canvas::new(size, size, [0.03, 0.015, 0.015]);
                    draw_label(&mut img, &fit("no se puede leer", size), 6.0, 6.0, 12.0);
                    draw_label(&mut img, &fit(&e, size), 6.0, 26.0, 11.0);
                    img
                }
            };
            draw_label(&mut img, &fit(&a.label, size), 6.0, size as f32 - 20.0, 13.0);
            (img, String::new())
        })
        .collect();
    render_sheet(&Document::new("biblioteca"), images).0
}

fn thumbnail(a: &AssetThumb, size: u32) -> Result<Canvas, String> {
    let mut doc = Document::new("miniatura");
    let mut o = Object::new("asset");
    o.ops.push(Op::Import {
        path: a.file.to_string_lossy().into_owned(),
        object: a.object.clone(),
        merge: true,
        quads: 0.0,
        scale: 1.0,
        materials: Default::default(),
        on_conflict: Default::default(),
        morphs: Default::default(),
        center: [0.0; 3],
        rotation: [0.0; 3],
        tag: None,
    });
    doc.objects.push(o);
    modeleasy_geom::import::adopt(&mut doc, None);
    let scene = modeleasy_geom::evaluate(&doc)?;
    let opts = PreviewOptions {
        views: vec![View::Perspective],
        size,
        wireframe: false,
        labels: false,
        ..PreviewOptions::default()
    };
    render_each(&doc, &scene, &opts).into_iter().next().map(|(img, _)| img).ok_or_else(|| "sin imagen".to_string())
}

/// Recorta un texto para que quepa en el ancho de la miniatura.
fn fit(text: &str, size: u32) -> String {
    let max = size as f32 - 16.0;
    let line = text.lines().next().unwrap_or("");
    if text_width(line, 13.0) <= max {
        return line.to_string();
    }
    let mut out: String = line.to_string();
    while !out.is_empty() && text_width(&format!("{out}…"), 13.0) > max {
        out.pop();
    }
    format!("{out}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_draws_each_asset_and_marks_the_broken_ones() {
        let dir = std::env::temp_dir().join(format!("modeleasy-hoja-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lib.json");
        std::fs::write(
            &file,
            r##"{"name": "lib", "materials": [{"name": "rojo", "color": "#ff0000"}],
            "objects": [{"name": "caja", "material": "rojo", "ops": [{"op": "cube", "center": [0, 0.5, 0]}]}]}"##,
        )
        .unwrap();
        let thumb = |object: &str| AssetThumb { label: object.into(), file: file.clone(), object: Some(object.into()) };
        let img = asset_sheet(&[thumb("caja"), thumb("no_existe")], 64);
        // Dos celdas de 64 px en una fila (con 2 px de separación).
        assert_eq!((img.width, img.height), (130, 64));
        let px = |x: u32, y: u32| img.pixels[(y * img.width + x) as usize];
        // La caja roja se ve en el centro de la primera; la segunda tiene el fondo del error.
        let c = px(32, 32);
        assert!(c[0] > 2.0 * c[1] && c[0] > 2.0 * c[2], "{c:?}");
        assert_eq!(px(66 + 60, 40), [0.03, 0.015, 0.015]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
