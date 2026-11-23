//! Vistas previas por software (sin GPU): funcionan igual en un servidor sin
//! pantalla, son deterministas y tardan milisegundos con modelos de juego.
//!
//! La imagen junta varias vistas (frente, derecha, arriba, perspectiva) con la
//! rejilla en metros, el alambre de los polígonos y las caras traseras en
//! magenta: si se ve magenta desde fuera, hay normales invertidas o un agujero.

mod canvas;
mod library;
mod preview;
mod shadow;
mod text;
mod trace;

pub use canvas::Canvas;
pub use library::{asset_sheet, AssetThumb};
pub use preview::{
    default_camera, render_each, render_frames, render_preview, render_sheet, trace_camera, PreviewOptions, View,
    TURNTABLE_FRAMES,
};
pub use trace::TraceOptions;

/// Codifica una imagen RGBA8 como PNG.
pub fn encode_png(canvas: &Canvas) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, canvas.width, canvas.height);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("cabecera PNG");
        let rgb: Vec<u8> = canvas
            .pixels
            .iter()
            .flat_map(|p| srgb8(*p))
            .collect();
        writer.write_image_data(&rgb).expect("datos PNG");
    }
    out
}

/// sRGB de 8 bits de un píxel lineal.
fn srgb8(p: [f32; 3]) -> [u8; 3] {
    p.map(|c| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8)
}

/// GIF animado que se repite sin fin, con una paleta común de 256 colores
/// para todos los fotogramas (no parpadea) y `delay` centésimas por fotograma.
pub fn encode_gif(frames: &[Canvas], delay: u16) -> Result<Vec<u8>, String> {
    let first = frames.first().ok_or("no hay fotogramas")?;
    let (w, h) = (first.width, first.height);
    if w > u16::MAX as u32 || h > u16::MAX as u32 || frames.iter().any(|f| (f.width, f.height) != (w, h)) {
        return Err("los fotogramas deben tener el mismo tamaño".into());
    }
    // Paleta de una muestra de todos los fotogramas.
    let step = ((frames.len() * (w * h) as usize) / 400_000).max(1);
    let sample: Vec<u8> = frames
        .iter()
        .flat_map(|f| f.pixels.iter().step_by(step))
        .flat_map(|p| {
            let [r, g, b] = srgb8(*p);
            [r, g, b, 255]
        })
        .collect();
    let quant = color_quant::NeuQuant::new(10, 256, &sample);
    let palette = quant.color_map_rgb();
    let mut out = Vec::new();
    {
        let mut enc = gif::Encoder::new(&mut out, w as u16, h as u16, &palette).map_err(|e| e.to_string())?;
        enc.set_repeat(gif::Repeat::Infinite).map_err(|e| e.to_string())?;
        for f in frames {
            let indices: Vec<u8> = f
                .pixels
                .iter()
                .map(|p| {
                    let [r, g, b] = srgb8(*p);
                    quant.index_of(&[r, g, b, 255]) as u8
                })
                .collect();
            let mut frame = gif::Frame::from_indexed_pixels(w as u16, h as u16, indices, None);
            frame.delay = delay;
            enc.write_frame(&frame).map_err(|e| e.to_string())?;
        }
    }
    Ok(out)
}

/// PNG animado (APNG) que se repite sin fin, a todo color (sin paleta ni
/// tramado), con `delay` centésimas por fotograma.
pub fn encode_apng(frames: &[Canvas], delay: u16) -> Result<Vec<u8>, String> {
    let first = frames.first().ok_or("no hay fotogramas")?;
    let (w, h) = (first.width, first.height);
    if frames.iter().any(|f| (f.width, f.height) != (w, h)) {
        return Err("los fotogramas deben tener el mismo tamaño".into());
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_animated(frames.len() as u32, 0).map_err(|e| e.to_string())?;
        enc.set_frame_delay(delay, 100).map_err(|e| e.to_string())?;
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        for f in frames {
            let data: Vec<u8> = f.pixels.iter().flat_map(|p| srgb8(*p)).collect();
            writer.write_image_data(&data).map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Fotogramas animados según la extensión de `path`: `.apng` (a todo color)
/// o `.gif`; None si no es ninguna de las dos.
pub fn encode_animation(path: &std::path::Path, frames: &[Canvas], delay: u16) -> Option<Result<Vec<u8>, String>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "gif" => Some(encode_gif(frames, delay)),
        "apng" => Some(encode_apng(frames, delay)),
        _ => None,
    }
}

/// Lo que se anima en un `.gif` o `.apng`.
pub enum Motion<'a> {
    /// Una vuelta de 360° de `frames` fotogramas en unos 4 s, desde la vista
    /// perspectiva o alrededor del objetivo de una cámara.
    Turn { frames: u16, camera: Option<usize> },
    /// La animación entera, una vez, a `fps` desde la perspectiva o una cámara.
    Animation { name: &'a str, fps: u32, camera: Option<usize> },
}

/// Los fotogramas de `motion` con las opciones de `opts` (sus vistas no
/// cuentan) y las centésimas de cada uno.
pub fn render_motion(
    doc: &modeleasy_core::Document,
    scene: &modeleasy_geom::EvaluatedScene,
    opts: &PreviewOptions,
    motion: &Motion,
) -> Result<(Vec<Canvas>, u16), String> {
    let mut opts = PreviewOptions { labels: false, ..opts.clone() };
    match *motion {
        Motion::Turn { frames, camera } => {
            let frames = frames.clamp(2, 360);
            opts.views = (0..frames).map(|frame| View::Turn { frame, frames, camera }).collect();
            let images = render_each(doc, scene, &opts).into_iter().map(|(img, _)| img).collect();
            // Como mucho 25 fotogramas por segundo.
            Ok((images, (400 / frames as u32).max(4) as u16))
        }
        Motion::Animation { name, fps, camera } => {
            let anim = doc.find_animation(name)?;
            let fps = fps.clamp(1, 50);
            let count = ((anim.duration() * fps as f64).round() as usize).clamp(1, 600);
            let times: Vec<f64> = (0..count + usize::from(!anim.looping)).map(|k| k as f64 / fps as f64).collect();
            opts.views = vec![camera.map_or(View::Perspective, View::Camera)];
            let images = render_frames(doc, scene, &opts, &anim.name, &times).into_iter().map(|(img, _)| img).collect();
            Ok((images, (100 / fps).max(2) as u16))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use modeleasy_core::Document;

    fn scene() -> (Document, modeleasy_geom::EvaluatedScene) {
        let doc = Document::from_json(
            r##"{"name": "t", "materials": [{"name": "rojo", "color": "#ff0000"}],
            "objects": [{"name": "caja", "material": "rojo", "ops": [{"op": "cube", "center": [0, 0.5, 0]}]}],
            "cameras": [{"name": "frente", "position": [0, 0.5, 4], "target": [0, 0.5, 0], "fov": 30}]}"##,
        )
        .unwrap();
        let scene = modeleasy_geom::evaluate(&doc).unwrap();
        (doc, scene)
    }

    /// Fracción de píxeles rojizos (la caja) de una imagen.
    fn red_share(img: &Canvas) -> f64 {
        let red = img.pixels.iter().filter(|p| p[0] > 0.2 && p[0] > p[1] * 3.0 && p[0] > p[2] * 3.0).count();
        red as f64 / img.pixels.len() as f64
    }

    #[test]
    fn mask_cuts_out_the_transparent_half() {
        // Un panel rojo cuya imagen es transparente en la mitad izquierda.
        let dir = std::env::temp_dir().join(format!("modeleasy-mask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rgba: Vec<u8> = (0..64).flat_map(|i| [255, 0, 0, if i % 8 < 4 { 0 } else { 255 }]).collect();
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, 8, 8);
            enc.set_color(png::ColorType::Rgba);
            enc.write_header().unwrap().write_image_data(&rgba).unwrap();
        }
        std::fs::write(dir.join("medio.png"), png).unwrap();
        let share = |mode: &str, trace: bool| {
            let mut doc = Document::from_json(&format!(
                r##"{{"name": "t", "materials": [{{"name": "m", "color": "#ffffff", "roughness": 1,
                    "texture": {{"pattern": "image", "image": "medio.png"}}, "alpha_mode": "{mode}"}}],
                "objects": [{{"name": "panel", "material": "m", "ops": [
                    {{"op": "plane", "size": [1, 1], "rotation": [90, 0, 0]}},
                    {{"op": "uv", "mode": "plane", "axis": "z", "fit": true}}]}}]}}"##
            ))
            .unwrap();
            doc.base_dir = Some(dir.clone());
            let scene = modeleasy_geom::evaluate(&doc).unwrap();
            let opts = PreviewOptions {
                views: vec![View::Front],
                size: 64,
                wireframe: false,
                grid: false,
                labels: false,
                trace: trace.then(|| TraceOptions { samples: 4, ..TraceOptions::default() }),
                ..PreviewOptions::default()
            };
            red_share(&render_each(&doc, &scene, &opts)[0].0)
        };
        for trace in [false, true] {
            let (opaque, mask) = (share("opaque", trace), share("mask", trace));
            assert!(opaque > 0.2, "trazado {trace}: {opaque}");
            assert!((0.4..0.6).contains(&(mask / opaque)), "trazado {trace}: {mask} de {opaque}");
        }
    }

    #[test]
    fn camera_views_frame_what_they_look_at() {
        let (doc, scene) = scene();
        let views = View::parse_in("frente", &doc).unwrap();
        assert_eq!(views, vec![View::Camera(0)]);
        let opts = PreviewOptions { views, size: 128, wireframe: false, grid: false, ..PreviewOptions::default() };
        let images = render_each(&doc, &scene, &opts);
        assert!(images[0].1.starts_with("frente: desde [0.00, 0.50, 4.00]"), "{}", images[0].1);
        // Un cubo de 1 m a 3.5 m con 30° de campo: ~0.57 de la altura, ~1/3 de la imagen.
        let share = red_share(&images[0].0);
        assert!((0.25..0.42).contains(&share), "{share}");
        // Mirando hacia otro lado no se ve.
        let mut away = doc.clone();
        away.cameras[0].target = [0.0, 0.5, 8.0];
        let images = render_each(&away, &scene, &opts);
        assert_eq!(red_share(&images[0].0), 0.0);
        assert!(View::parse_in("nada", &doc).unwrap_err().contains("frente"));
    }

    #[test]
    fn wide_cameras_give_wide_images() {
        let (mut doc, scene) = scene();
        doc.cameras[0].aspect = 2.0;
        let views = vec![View::Camera(0), View::Front];
        let opts = PreviewOptions { views, size: 128, wireframe: false, grid: false, ..PreviewOptions::default() };
        let images = render_each(&doc, &scene, &opts);
        assert_eq!((images[0].0.width, images[0].0.height), (128, 64));
        assert_eq!((images[1].0.width, images[1].0.height), (128, 128));
        // El fov es el vertical: la caja ocupa la misma fracción de la altura
        // que en la cuadrada (la mitad de píxeles, porque la ancha mide la mitad de alto).
        let square = render_each(&scene_square(&doc), &scene, &opts);
        let rows = |img: &Canvas| {
            let y = img.height / 2;
            (0..img.width).filter(|&x| {
                let p = img.pixels[(y * img.width + x) as usize];
                p[0] > 0.2 && p[0] > p[1] * 3.0
            })
            .count()
        };
        let (wide, sq) = (rows(&images[0].0), rows(&square[0].0));
        assert!((wide as i64 * 2 - sq as i64).abs() <= 3, "{wide} {sq}");
        // Las imágenes de distinto tamaño se centran en celdas iguales.
        let (sheet, legends) = render_sheet(&doc, images);
        assert_eq!((sheet.width, sheet.height), (128 * 2 + 2, 128));
        assert_eq!(legends.len(), 2);
        // El trazado respeta la proporción.
        let opts = crate::TraceOptions { samples: 2, denoise: false, ..crate::TraceOptions::default() };
        let (img, _) = trace_camera(&doc, &scene, &doc.cameras[0], 64, &opts, &mut |_, _| true);
        assert_eq!((img.width, img.height), (64, 32));
        assert!(red_share(&img) > 0.05);
    }

    fn scene_square(doc: &Document) -> Document {
        let mut d = doc.clone();
        d.cameras[0].aspect = 1.0;
        d
    }

    #[test]
    fn turntable_goes_around_and_encodes_as_gif() {
        let (doc, scene) = scene();
        let views = View::parse_in("turntable:frente", &doc).unwrap();
        assert_eq!(views.len(), TURNTABLE_FRAMES as usize);
        let opts = PreviewOptions { views, size: 64, labels: false, ..PreviewOptions::default() };
        let frames: Vec<Canvas> = render_each(&doc, &scene, &opts).into_iter().map(|(c, _)| c).collect();
        // A 90° la cámara mira desde +X: misma caja, mismo tamaño en pantalla.
        let (a, b) = (red_share(&frames[0]), red_share(&frames[2]));
        assert!((a - b).abs() < 0.03, "{a} {b}");
        let gif = encode_gif(&frames, 10).unwrap();
        let mut decoder = gif::DecodeOptions::new().read_info(gif.as_slice()).unwrap();
        let mut count = 0;
        while decoder.read_next_frame().unwrap().is_some() {
            count += 1;
        }
        assert_eq!(count, frames.len());
        // El APNG lleva los mismos fotogramas a todo color.
        let apng = encode_animation(std::path::Path::new("vuelta.APNG"), &frames, 10).unwrap().unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(apng)).read_info().unwrap();
        let ctl = reader.info().animation_control.unwrap();
        assert_eq!((ctl.num_frames, ctl.num_plays), (frames.len() as u32, 0));
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let mut count = 0;
        while reader.next_frame(&mut buf).is_ok() {
            count += 1;
        }
        assert_eq!(count, frames.len());
        let px = frames[0].pixels[0];
        assert_eq!(&buf[..3], &srgb8(px)[..]);
        assert!(encode_animation(std::path::Path::new("x.png"), &frames, 10).is_none());
    }
}
