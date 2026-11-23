//! modeleasy: crea, revisa, renderiza y exporta escenas desde la terminal.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use modeleasy_core::{Document, Selection};
use modeleasy_geom::report::scene_summary;
use modeleasy_geom::{analyze, evaluate};
use modeleasy_render::{encode_png, render_preview, PreviewOptions, View};

const USAGE: &str = "\
Uso:
  modeleasy new <escena.json> [--name NOMBRE]
  modeleasy info <escena.json> [--object NOMBRE] [--target MOTOR]
  modeleasy render <escena.json> [-o vista.png] [--views front,right,top,perspective,uv]
                   [--size 400] [--object NOMBRE]... [--no-wire] [--checker]
                   [--highlight OBJETO:ETIQUETA] [--lod N] [--show-collision]
                   [--quality draft|final] [--samples N] [--time S] [--no-denoise]
                   [--anim ANIMACIÓN] [--at 0,0.25,0.5] [--bones]
  modeleasy render <escena.json> -o vuelta.gif [--frames 36] [--camera NOMBRE] [--size 400]
  modeleasy render <escena.json> -o andar.gif --anim ANIMACIÓN [--fps 15] [--camera NOMBRE] [--bones]
  modeleasy export <escena.json> -o modelo.glb [-o modelo.obj] [-o modelo.stl] [--palette]
                   [--lods msft|nodes|none] [--collision godot|unreal|plain|none]
                   [--target godot|unity|unreal|threejs] [--no-cameras] [--object NOMBRE]
  modeleasy bake <escena.json> [-o carpeta]   mapas horneados (bake) de cada objeto en PNG
  modeleasy import <escena.json> -i modelo.glb [--name OBJETO] [--scale S]
  modeleasy import <escena.json> -i biblioteca/muebles.json --object silla
  modeleasy library <carpeta> [-o miniaturas.png]   assets de una biblioteca

Formatos: .glb (juegos, Blender, web), .obj (+ .mtl), .stl (impresión 3D, en mm).
import añade un objeto con la malla editable de un .glb, .gltf, .obj o .stl (op
import, con sus materiales y texturas); crea la escena si no existe. Con una
escena .json (biblioteca de assets), --object elige el objeto (con sus hijos);
sin él, toda la escena visible. library lista los objetos de la raíz de las
escenas .json y los modelos de una carpeta (rutas relativas a la actual), y
con -o dibuja una miniatura de cada uno.
--palette: en .glb, los colores sin textura (y el color por vértice) van a una
textura de paleta con un material por tipo de superficie (motores que ignoran
el color por vértice, como Unity).
--lods: cómo van en .glb los niveles de detalle de los objetos con lod: msft
(extensión MSFT_lod, por defecto), nodes (hijos <objeto>_LOD0, _LOD1…, la
convención de Unity y Unreal) o none. --lod N: la vista previa con el nivel N.
--collision: nombres de las piezas de colisión de los objetos con collision:
godot (<objeto>_colN-convcolonly, por defecto), unreal (UCX_/UBX_), plain o none.
--show-collision: la vista previa con las colisiones en verde translúcido.
--views también acepta el nombre de una cámara guardada de la escena y
turntable (8 vistas alrededor; turntable:CÁMARA, alrededor de su objetivo).
Con -o *.gif, render hace una vuelta de 360° animada de --frames fotogramas,
desde la vista perspectiva o desde --camera; con -o *.apng, igual a todo color
(PNG animado, sin paleta).
--anim: las vistas en la pose de una animación en los segundos de --at (por
defecto, 4 momentos repartidos por la animación); con -o *.gif, la animación
entera a --fps fotogramas por segundo. --bones dibuja los huesos.
--quality: draft (16 muestras) o final (128) traza caminos de luz en vez de
rasterizar: sombras, reflejos, luz rebotada, el entorno y los emisivos como
luz y el suelo con sombras (sin alambre ni rejilla). --samples N elige las
muestras por píxel, --time S para antes con las que lleve y --no-denoise deja
el ruido. Vale también para el .gif.
--target: avisa de lo que el motor no admite o cambia al importar (nombres,
escalas, mallas abiertas, transparencia, LOD, colisiones) y, al exportar, elige
lods, collision y palette para él (godot: sin LOD; unity: nodos, plain y paleta
si hay color por vértice; unreal: nodos, UCX_ y el .obj en cm; threejs: msft, plain).
Las cámaras guardadas van en el .glb salvo con --no-cameras o target godot, unity
o unreal. export --object saca solo ese objeto (con sus hijos) con el origen en
su pivote, sin su posición ni su giro: igual en .glb, .obj y .stl.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    file: PathBuf,
    inputs: Vec<PathBuf>,
    scale: f64,
    outputs: Vec<PathBuf>,
    name: Option<String>,
    objects: Vec<String>,
    views: Option<String>,
    size: Option<u32>,
    wire: bool,
    checker: bool,
    palette: bool,
    lods: Option<modeleasy_io::LodExport>,
    lod: usize,
    collision: Option<modeleasy_io::CollisionExport>,
    target: Option<modeleasy_io::Target>,
    show_collision: bool,
    highlight: Option<String>,
    frames: u16,
    camera: Option<String>,
    no_cameras: bool,
    trace: Option<modeleasy_render::TraceOptions>,
    anim: Option<String>,
    at: Option<Vec<f64>>,
    bones: bool,
    fps: u32,
}

fn parse(rest: &[String]) -> Result<Args, String> {
    let mut a = Args {
        file: PathBuf::new(),
        inputs: Vec::new(),
        scale: 1.0,
        outputs: Vec::new(),
        name: None,
        objects: Vec::new(),
        views: None,
        size: None,
        wire: true,
        checker: false,
        palette: false,
        lods: None,
        lod: 0,
        collision: None,
        target: None,
        show_collision: false,
        highlight: None,
        frames: 36,
        camera: None,
        no_cameras: false,
        trace: None,
        anim: None,
        at: None,
        bones: false,
        fps: 15,
    };
    let mut it = rest.iter();
    let mut file = None;
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or(format!("falta el valor de {flag}"));
        match arg.as_str() {
            "-o" | "--output" => a.outputs.push(PathBuf::from(value(arg)?)),
            "-i" | "--input" => a.inputs.push(PathBuf::from(value(arg)?)),
            "--scale" => {
                a.scale = value(arg)?.parse().ok().filter(|s: &f64| *s > 0.0 && s.is_finite()).ok_or("--scale necesita un número mayor que 0")?
            }
            "--name" => a.name = Some(value(arg)?),
            "--object" => a.objects.push(value(arg)?),
            "--views" => a.views = Some(value(arg)?),
            "--size" => {
                a.size = Some(value(arg)?.parse().map_err(|_| "--size necesita un número")?)
            }
            "--highlight" => a.highlight = Some(value(arg)?),
            "--no-wire" => a.wire = false,
            "--checker" => a.checker = true,
            "--palette" => a.palette = true,
            "--lods" => a.lods = Some(modeleasy_io::LodExport::parse(&value(arg)?)?),
            "--collision" => a.collision = Some(modeleasy_io::CollisionExport::parse(&value(arg)?)?),
            "--target" => a.target = Some(modeleasy_io::Target::parse(&value(arg)?)?),
            "--show-collision" => a.show_collision = true,
            "--lod" => a.lod = value(arg)?.parse().map_err(|_| "--lod necesita un número")?,
            "--frames" => {
                a.frames = value(arg)?.parse().ok().filter(|n| (2..=360).contains(n)).ok_or("--frames va de 2 a 360")?
            }
            "--camera" => a.camera = Some(value(arg)?),
            "--no-cameras" => a.no_cameras = true,
            "--quality" => {
                let q = modeleasy_render::TraceOptions::quality(&value(arg)?)?;
                // --samples, --time o --no-denoise antes que --quality se conservan.
                a.trace = q.map(|q| match a.trace.take() {
                    Some(t) => modeleasy_render::TraceOptions { samples: q.samples, ..t },
                    None => q,
                });
            }
            "--samples" => {
                let n: u32 =
                    value(arg)?.parse().ok().filter(|n| (1..=65_536).contains(n)).ok_or("--samples va de 1 a 65536")?;
                a.trace.get_or_insert_with(Default::default).samples = n;
            }
            "--time" => {
                let s: f64 = value(arg)?.parse().ok().filter(|s: &f64| *s > 0.0).ok_or("--time necesita segundos")?;
                a.trace.get_or_insert_with(Default::default).time_limit = Some(std::time::Duration::from_secs_f64(s));
            }
            "--no-denoise" => a.trace.get_or_insert_with(Default::default).denoise = false,
            "--anim" => a.anim = Some(value(arg)?),
            "--at" => {
                let list: Result<Vec<f64>, _> = value(arg)?.split(',').map(|t| t.trim().parse::<f64>()).collect();
                a.at = Some(list.ok().filter(|l| !l.is_empty() && l.iter().all(|t| t.is_finite())).ok_or("--at necesita segundos separados por comas")?);
            }
            "--bones" => a.bones = true,
            "--fps" => a.fps = value(arg)?.parse().ok().filter(|n| (1..=60).contains(n)).ok_or("--fps va de 1 a 60")?,
            other if other.starts_with('-') => return Err(format!("opción desconocida {other}")),
            other if file.is_none() => file = Some(PathBuf::from(other)),
            other => return Err(format!("argumento de más: {other}")),
        }
    }
    a.file = file.ok_or("falta el archivo de escena")?;
    Ok(a)
}

/// `n` momentos repartidos por una animación (sin repetir el final si se repite).
fn sample_times(anim: &modeleasy_core::Animation, n: usize) -> Vec<f64> {
    let d = anim.duration();
    let steps = if anim.looping { n } else { n.saturating_sub(1).max(1) };
    let mut out: Vec<f64> = (0..n).map(|k| (d * k as f64 / steps as f64 * 1000.0).round() / 1000.0).collect();
    out.dedup();
    out
}

fn load(path: &Path) -> Result<Document, String> {
    let mut doc = Document::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Los huesos y clips de los import, al día con sus archivos.
    modeleasy_geom::import::refresh(&mut doc, None);
    Ok(doc)
}

/// Ruta de `target` para la escena de la carpeta `base`: relativa si está
/// dentro, absoluta si no.
fn import(a: &Args) -> Result<String, String> {
    if a.inputs.is_empty() {
        return Err("indica el modelo con -i modelo.glb".into());
    }
    let mut doc = if a.file.exists() {
        load(&a.file)?
    } else {
        let name = a.file.file_stem().and_then(|s| s.to_str()).unwrap_or("escena");
        let mut doc = Document::new(name);
        doc.base_dir = Some(Document::folder_of(&a.file));
        doc
    };
    let before = doc.clone();
    let folder = Document::folder_of(&a.file);
    let mut added = Vec::new();
    let scene_input = a.inputs.iter().any(|i| modeleasy_geom::import::is_scene(i));
    if a.objects.len() > 1 || (!a.objects.is_empty() && (!scene_input || a.inputs.len() > 1)) {
        return Err("--object elige un objeto de una sola escena .json (-i escena.json --object NOMBRE)".into());
    }
    let object = a.objects.first().cloned();
    for input in &a.inputs {
        let stem = object.as_deref().or(input.file_stem().and_then(|s| s.to_str())).unwrap_or("importado");
        let base = match (&a.name, a.inputs.len()) {
            (Some(n), 1) => n.clone(),
            _ => stem.split_whitespace().collect::<Vec<_>>().join("_"),
        };
        let name = doc.unique_object_name(&base);
        let mut o = modeleasy_core::Object::new(name.clone());
        o.ops.push(modeleasy_core::Op::Import {
            path: modeleasy_geom::import::relative_path(input, &folder),
            object: object.clone(),
            merge: true,
            quads: 0.0,
            scale: a.scale,
            materials: Default::default(),
            on_conflict: Default::default(),
            morphs: Default::default(),
            center: [0.0; 3],
            rotation: [0.0; 3],
            tag: None,
        });
        doc.objects.push(o);
        added.push(name);
    }
    let notes = modeleasy_geom::import::adopt(&mut doc, Some(&before));
    let scene = evaluate(&doc)?;
    doc.save(&a.file).map_err(|e| format!("{}: {e}", a.file.display()))?;
    let mut out = format!("Guardada {}\n", a.file.display());
    for name in &added {
        let o = scene.get(name).expect("evaluado");
        out.push_str(&format!("{name}: {}\n", analyze(&o.mesh).brief()));
    }
    for n in notes {
        out.push_str(&format!("{n}\n"));
    }
    Ok(out)
}

fn library(a: &Args) -> Result<String, String> {
    let assets = modeleasy_geom::import::catalog(&a.file)?;
    let mut out = modeleasy_geom::report::library_report(&assets, &a.file, Path::new("."), None);
    out.push('\n');
    if let Some(png) = a.outputs.first() {
        let thumbs: Vec<modeleasy_render::AssetThumb> = assets
            .iter()
            .map(|x| modeleasy_render::AssetThumb { label: x.label(), file: x.file.clone(), object: x.object.clone() })
            .collect();
        if thumbs.is_empty() {
            return Err(format!("{} no tiene assets", a.file.display()));
        }
        let img = modeleasy_render::asset_sheet(&thumbs, a.size.unwrap_or(200));
        std::fs::write(png, modeleasy_render::encode_png(&img)).map_err(|e| format!("{}: {e}", png.display()))?;
        out.push_str(&format!("Guardada {}\n", png.display()));
    }
    Ok(out)
}

fn run(args: &[String]) -> Result<String, String> {
    let Some(command) = args.first() else {
        return Ok(format!("{USAGE}\n"));
    };
    if matches!(command.as_str(), "-h" | "--help" | "help") {
        return Ok(format!("{USAGE}\n"));
    }
    let a = parse(&args[1..])?;
    match command.as_str() {
        "new" => {
            if a.file.exists() {
                return Err(format!("{} ya existe", a.file.display()));
            }
            let name = a.name.clone().unwrap_or_else(|| {
                a.file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("escena")
                    .to_string()
            });
            Document::new(name).save(&a.file)?;
            Ok(format!("Creada {}\n", a.file.display()))
        }
        "info" => {
            let doc = load(&a.file)?;
            let scene = evaluate(&doc)?;
            let target = a.target.map(|t| format!("{}\n", modeleasy_geom::engine::report(&doc, &scene, t)));
            if a.objects.is_empty() {
                return Ok(scene_summary(&doc, Some(&scene), true) + &target.unwrap_or_default());
            }
            let mut out = String::new();
            for name in &a.objects {
                let o = scene.get(name).ok_or(format!("no existe el objeto '{name}'"))?;
                out.push_str(&format!("{name}:\n{}", analyze(&o.mesh).full()));
                if let Some(r) = modeleasy_geom::bake::report(&doc, &scene, o.index) {
                    out.push_str(&format!("{}\n", r?));
                }
                if let Some(r) = modeleasy_geom::lod::report(&doc, &scene, o.index) {
                    out.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::collision::report(&doc, &scene, o.index) {
                    out.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::report::skin_report(&doc, &scene, name) {
                    out.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::report::shape_report(&scene, name) {
                    out.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::report::edits_report(&doc, &scene, name) {
                    out.push_str(&format!("{r}\n"));
                }
            }
            Ok(out + &target.unwrap_or_default())
        }
        "render" => {
            let doc = load(&a.file)?;
            let scene = evaluate(&doc)?;
            let mut opts = PreviewOptions {
                wireframe: a.wire,
                checker: a.checker,
                lod: a.lod,
                collision: a.show_collision,
                trace: a.trace.clone(),
                bones: a.bones,
                ..PreviewOptions::default()
            };
            let anim = match &a.anim {
                Some(name) => Some(doc.find_animation(name)?),
                None => None,
            };
            if let Some(v) = &a.views {
                opts.views = v
                    .split(',')
                    .map(|v| View::parse_in(v, &doc))
                    .collect::<Result<Vec<_>, _>>()?
                    .concat();
            }
            let out = a.outputs.first().cloned().unwrap_or_else(|| a.file.with_extension("png"));
            let camera = match &a.camera {
                Some(c) => Some(doc.cameras.iter().position(|x| x.name == *c).ok_or(format!("no existe la cámara '{c}'"))?),
                None => None,
            };
            let gif = out.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif") || e.eq_ignore_ascii_case("apng"));
            if let (true, Some(anim)) = (gif, anim) {
                // La animación entera, una vez, desde una vista fija.
                let d = anim.duration();
                let count = ((d * a.fps as f64).round() as usize).clamp(1, 600);
                let times: Vec<f64> = (0..count + usize::from(!anim.looping))
                    .map(|k| k as f64 / a.fps as f64)
                    .collect();
                opts.views = vec![camera.map_or(View::Perspective, View::Camera)];
                opts.labels = false;
                opts.size = a.size.unwrap_or(400);
                if !a.objects.is_empty() {
                    opts.objects = Some(a.objects.clone());
                }
                let frames: Vec<_> = modeleasy_render::render_frames(&doc, &scene, &opts, &anim.name, &times)
                    .into_iter()
                    .map(|(img, _)| img)
                    .collect();
                let delay = (100 / a.fps).max(2) as u16;
                let bytes = modeleasy_render::encode_animation(&out, &frames, delay).expect("gif o apng")?;
                std::fs::write(&out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
                return Ok(format!(
                    "Escrito {} ({} fotogramas de {}×{} de '{}', {:.2} s, {:.0} KB)\n",
                    out.display(),
                    frames.len(),
                    frames[0].width,
                    frames[0].height,
                    anim.name,
                    d,
                    bytes.len() as f64 / 1024.0
                ));
            }
            if gif {
                opts.views = (0..a.frames).map(|frame| View::Turn { frame, frames: a.frames, camera }).collect();
                opts.labels = false;
                opts.size = a.size.unwrap_or(400);
                if !a.objects.is_empty() {
                    opts.objects = Some(a.objects.clone());
                }
                let frames: Vec<_> =
                    modeleasy_render::render_each(&doc, &scene, &opts).into_iter().map(|(img, _)| img).collect();
                // Una vuelta en unos 4 s (como mucho 25 fotogramas por segundo).
                let delay = (400 / a.frames as u32).max(4) as u16;
                let gif = modeleasy_render::encode_animation(&out, &frames, delay).expect("gif o apng")?;
                std::fs::write(&out, &gif).map_err(|e| format!("{}: {e}", out.display()))?;
                return Ok(format!(
                    "Escrito {} ({} fotogramas de {}×{}, {:.1} s, {:.0} KB)\n",
                    out.display(),
                    frames.len(),
                    frames[0].width,
                    frames[0].height,
                    frames.len() as f64 * delay as f64 / 100.0,
                    gif.len() as f64 / 1024.0
                ));
            }
            if let Some(s) = a.size {
                opts.size = s;
            }
            if !a.objects.is_empty() {
                opts.objects = Some(a.objects.clone());
            }
            if let Some(h) = &a.highlight {
                let (obj, tag) = h.split_once(':').ok_or("--highlight usa OBJETO:ETIQUETA")?;
                let o = scene.get(obj).ok_or(format!("no existe el objeto '{obj}'"))?;
                let mask = modeleasy_geom::eval::mask_for(&o.mesh, &Selection::tag(tag));
                opts.highlight = Some((obj.to_string(), mask));
            }
            let (img, legend) = match anim {
                Some(anim) => {
                    let times = a.at.clone().unwrap_or_else(|| sample_times(anim, 4));
                    if a.views.is_none() {
                        opts.views = vec![camera.map_or(View::Perspective, View::Camera)];
                    }
                    opts.size = opts.size.min(1024);
                    let images = modeleasy_render::render_frames(&doc, &scene, &opts, &anim.name, &times);
                    modeleasy_render::render_sheet(&doc, images)
                }
                None => render_preview(&doc, &scene, &opts),
            };
            std::fs::write(&out, encode_png(&img)).map_err(|e| format!("{}: {e}", out.display()))?;
            Ok(format!("Escrito {} ({}×{})\n{}\n", out.display(), img.width, img.height, legend.join("\n")))
        }
        "export" => {
            let mut doc = load(&a.file)?;
            let mut scene = evaluate(&doc)?;
            if a.outputs.is_empty() {
                return Err("indica al menos un -o modelo.glb".into());
            }
            match a.objects.as_slice() {
                [] => {}
                [name] => (doc, scene) = modeleasy_io::isolate(&doc, &scene, name)?,
                _ => return Err("export admite un solo --object".into()),
            }
            let mut out = String::new();
            let mut options = modeleasy_io::ExportOptions::for_target(a.target, &scene);
            options.palette |= a.palette;
            options.lods = a.lods.unwrap_or(options.lods);
            options.collision = a.collision.unwrap_or(options.collision);
            options.skip_cameras |= a.no_cameras;
            for path in &a.outputs {
                out.push_str(&modeleasy_io::export_with(&doc, &scene, path, options)?);
                out.push('\n');
            }
            if let Some(t) = a.target {
                out.push_str(&format!("{}\n", modeleasy_geom::engine::report(&doc, &scene, t)));
            }
            Ok(out)
        }
        "bake" => {
            let doc = load(&a.file)?;
            let scene = evaluate(&doc)?;
            let dir = a.outputs.first().cloned().unwrap_or_else(|| Document::folder_of(&a.file));
            Ok(format!("{}\n", modeleasy_io::write_bake_maps(&doc, &scene, &dir)?))
        }
        "import" => import(&a),
        "library" => library(&a),
        other => Err(format!("orden desconocida '{other}'\n{USAGE}")),
    }
}
