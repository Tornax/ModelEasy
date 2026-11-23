//! Texturas: los dibujos procedurales y las imágenes se hornean a una imagen
//! cuadrada que se repite sin costuras (todos los dibujos son periódicos en
//! [0, 1]) para exportarla y verla en las vistas previas.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use modeleasy_core::{Color, Document, Material, Pattern, Texture};

/// Textura horneada de un material: todos los canales cubren las UV [0, 1]
/// (ya con las repeticiones de la textura) en una cuadrícula de `size`. La
/// fila 0 es la de arriba (v = 1), como en las imágenes.
#[derive(Clone, Debug)]
pub struct TextureImage {
    pub size: u32,
    /// Color lineal de cada píxel.
    pub color: Vec<[f32; 3]>,
    /// El color sale de una textura (si no, es el del material liso y no
    /// hace falta exportarlo).
    pub has_color: bool,
    /// Alfa de la imagen de la textura, si tiene.
    pub alpha: Option<Vec<f32>>,
    /// Normal en espacio tangente (x hacia +u, y hacia +v), si hay relieve.
    pub normal: Option<Vec<[f32; 3]>>,
    /// Oclusión, rugosidad y metálico ya multiplicados por los del material
    /// (como el ORM de glTF), si tiene esos mapas.
    pub orm: Option<Vec<[f32; 3]>>,
    /// Color emisivo lineal (mapa por factor), si tiene mapa emisivo.
    pub emissive: Option<Vec<[f32; 3]>>,
}

impl TextureImage {
    /// Una imagen de un solo color, sin más canales.
    pub fn plain(size: u32, color: [f32; 3]) -> TextureImage {
        TextureImage {
            size,
            color: vec![color; (size * size) as usize],
            has_color: false,
            alpha: None,
            normal: None,
            orm: None,
            emissive: None,
        }
    }
}

/// Calcula `f(x, y)` para cada píxel de una imagen de `size` × `size`,
/// repartiendo las filas entre los núcleos.
fn par_pixels<T: Send + Clone + Default>(size: u32, f: impl Fn(usize, usize) -> T + Sync) -> Vec<T> {
    let n = size as usize;
    let mut out = vec![T::default(); n * n];
    let threads = std::thread::available_parallelism().map_or(1, |t| t.get()).min(16);
    let rows_per = n.div_ceil(threads).max(1);
    let f = &f;
    std::thread::scope(|scope| {
        for (chunk, part) in out.chunks_mut(rows_per * n).enumerate() {
            scope.spawn(move || {
                for (i, px) in part.iter_mut().enumerate() {
                    *px = f(i % n, chunk * rows_per + i / n);
                }
            });
        }
    });
    out
}

fn hash(x: i64, y: i64, seed: u32) -> f32 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (seed as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    (h >> 40) as f32 / (1u64 << 24) as f32
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    smooth(((x - a) / (b - a)).clamp(0.0, 1.0))
}

/// Ruido de valor periódico: `pu` × `pv` celdas en [0, 1].
fn value_noise(u: f32, v: f32, pu: u32, pv: u32, seed: u32) -> f32 {
    let (x, y) = (u * pu as f32, v * pv as f32);
    let (ix, iy) = (x.floor() as i64, y.floor() as i64);
    let (fx, fy) = (smooth(x - ix as f32), smooth(y - iy as f32));
    let at = |i: i64, j: i64| hash(i.rem_euclid(pu as i64), j.rem_euclid(pv as i64), seed);
    let a = at(ix, iy) + (at(ix + 1, iy) - at(ix, iy)) * fx;
    let b = at(ix, iy + 1) + (at(ix + 1, iy + 1) - at(ix, iy + 1)) * fx;
    a + (b - a) * fy
}

/// Ruido fractal periódico (5 octavas), de 0 a 1.
fn fbm(u: f32, v: f32, pu: u32, pv: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm) = (0.0, 1.0, 0.0);
    for k in 0..5 {
        sum += value_noise(u, v, pu << k, pv << k, seed.wrapping_add(k * 7919)) * amp;
        norm += amp;
        amp *= 0.5;
    }
    sum / norm
}

/// Una muestra del dibujo: mezcla hacia color2, altura y pieza (para variar el color).
struct Sample {
    t: f32,
    h: f32,
    piece: i64,
}

fn pattern(tex: &Texture, u: f32, v: f32) -> Sample {
    let n = tex.repeats();
    let nf = n as f32;
    let seed = tex.seed;
    match tex.pattern {
        Pattern::Checker => {
            let (cx, cy) = ((u * nf).floor() as i64, (v * nf).floor() as i64);
            let odd = (cx + cy).rem_euclid(2) as f32;
            Sample { t: odd, h: 0.5 + odd * 0.5, piece: cx + cy * n as i64 }
        }
        Pattern::Stripes => {
            let x = u * nf;
            let f = x - x.floor();
            let t = if f < 0.5 { 0.0 } else { 1.0 };
            let edge = (f - 0.5).abs().min(f).min(1.0 - f);
            Sample { t, h: smoothstep(0.0, 0.06, edge), piece: (x * 2.0).floor() as i64 }
        }
        Pattern::Tiles => {
            let (x, y) = (u * nf, v * nf);
            let (fx, fy) = (x - x.floor(), y - y.floor());
            let edge = fx.min(1.0 - fx).min(fy).min(1.0 - fy);
            let grout = 0.03;
            Sample {
                t: if edge < grout { 1.0 } else { 0.0 },
                h: smoothstep(grout, grout + 0.05, edge),
                piece: x.floor() as i64 + y.floor() as i64 * n as i64,
            }
        }
        Pattern::Bricks => {
            // Ladrillo de 3:1 (215 × 65 mm con 10 mm de mortero).
            let rows = n * 3;
            let r = (v * rows as f32).floor() as i64;
            let x = u * nf + if r.rem_euclid(2) == 1 { 0.5 } else { 0.0 };
            let fx = x - x.floor();
            let y = v * rows as f32;
            let fy = y - y.floor();
            let edge = fx.min(1.0 - fx).min(fy.min(1.0 - fy) / 3.0);
            let mortar = 0.022;
            let col = (x.floor() as i64).rem_euclid(n as i64);
            Sample {
                t: if edge < mortar { 1.0 } else { 0.0 },
                h: smoothstep(mortar, mortar + 0.03, edge) * 0.9 + fbm(u, v, n * 4, rows, seed) * 0.1,
                piece: r * n as i64 + col,
            }
        }
        Pattern::Noise => {
            let f = fbm(u, v, n, n, seed);
            Sample { t: smoothstep(0.3, 0.7, f), h: f, piece: 0 }
        }
        Pattern::Wood => {
            // Vetas a lo largo de u: el ruido se estira en esa dirección.
            let warp = fbm(u, v, 1.max(n / 4), n * 2, seed);
            let x = v * nf + warp * 1.8;
            let r = x - x.floor();
            let ring = (1.0 - (2.0 * r - 1.0).abs()).powf(6.0);
            let grain = value_noise(u, v, n * 2, n * 64, seed ^ 0x5bd1) * 0.25;
            Sample { t: (ring + grain).min(1.0), h: 1.0 - ring * 0.6, piece: 0 }
        }
        // Sin imagen cargada: liso.
        Pattern::Image => Sample { t: 0.0, h: 0.5, piece: 0 },
        Pattern::Dots => {
            let (x, y) = (u * nf, v * nf);
            let (fx, fy) = (x - x.floor() - 0.5, y - y.floor() - 0.5);
            let d = (fx * fx + fy * fy).sqrt();
            Sample {
                t: if d < 0.3 { 1.0 } else { 0.0 },
                h: 1.0 - smoothstep(0.26, 0.32, d),
                piece: x.floor() as i64 + y.floor() as i64 * n as i64,
            }
        }
    }
}

/// Imagen cargada de disco (fila 0 = arriba): color lineal, o los valores
/// tal cual en los mapas de datos (normales, rugosidad…).
#[derive(Debug)]
pub struct SourceImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 3]>,
    /// Alfa de 0 a 1, si la imagen lo tiene y no es todo opaco.
    pub alpha: Option<Vec<f32>>,
}

/// Muestra bilineal con repetición de una cuadrícula de `w` × `h` en
/// (u, v), v hacia arriba; `at` da el valor de un píxel por su índice.
fn bilinear<const N: usize>(w: u32, h: u32, u: f32, v: f32, at: impl Fn(usize) -> [f32; N]) -> [f32; N] {
    let (w, h) = (w as i64, h as i64);
    let x = u * w as f32 - 0.5;
    let y = (1.0 - v) * h as f32 - 0.5;
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let px = |i: f32, j: f32| at(((j as i64).rem_euclid(h) * w + (i as i64).rem_euclid(w)) as usize);
    let (a, b, c, d) = (px(x0, y0), px(x0 + 1.0, y0), px(x0, y0 + 1.0), px(x0 + 1.0, y0 + 1.0));
    std::array::from_fn(|k| {
        let top = a[k] + (b[k] - a[k]) * fx;
        let bottom = c[k] + (d[k] - c[k]) * fx;
        top + (bottom - top) * fy
    })
}

impl SourceImage {
    /// Muestra bilineal con repetición en (u, v) ∈ [0, 1], v hacia arriba:
    /// color y alfa.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        bilinear(self.width, self.height, u, v, |i| {
            let c = self.pixels[i];
            [c[0], c[1], c[2], self.alpha.as_ref().map_or(1.0, |a| a[i])]
        })
    }

    /// La media de la imagen sobre el píxel (`x`, `y`) de una cuadrícula de
    /// `size` que la repite `reps` veces (así reducirla no la llena de
    /// dientes de sierra): color y alfa.
    fn texel(&self, size: u32, reps: f32, x: usize, y: usize) -> [f32; 4] {
        // Píxeles de la imagen por píxel horneado, en cada eje.
        let cover = (self.width.max(self.height) as f32 * reps / size as f32).max(1.0);
        let k = (cover.ceil() as usize).clamp(1, 8);
        let mut acc = [0.0f32; 4];
        for j in 0..k {
            for i in 0..k {
                let u = (x as f32 + (i as f32 + 0.5) / k as f32) / size as f32 * reps;
                let v = 1.0 - (y as f32 + (j as f32 + 0.5) / k as f32) / size as f32 * reps;
                let c = self.sample(u.fract(), v.rem_euclid(1.0));
                for ch in 0..4 {
                    acc[ch] += c[ch];
                }
            }
        }
        acc.map(|a| a / (k * k) as f32)
    }

    /// Como `texel` (sin repeticiones), leyendo la imagen en `map.at(uv)`
    /// para las UV de la cuadrícula: un mapa con su propia transformación.
    fn texel_mapped(&self, size: u32, map: &UvMap, x: usize, y: usize) -> [f32; 4] {
        let cover = (self.width.max(self.height) as f32 * map.stretch() / size as f32).max(1.0);
        let k = (cover.ceil() as usize).clamp(1, 8);
        let mut acc = [0.0f32; 4];
        for j in 0..k {
            for i in 0..k {
                let u = (x as f32 + (i as f32 + 0.5) / k as f32) / size as f32;
                let v = 1.0 - (y as f32 + (j as f32 + 0.5) / k as f32) / size as f32;
                let [u, v] = map.at([u, v]);
                let c = self.sample(u.rem_euclid(1.0), v.rem_euclid(1.0));
                for ch in 0..4 {
                    acc[ch] += c[ch];
                }
            }
        }
        acc.map(|a| a / (k * k) as f32)
    }
}

/// Paso afín de las UV de la cuadrícula horneada (las del material, con su
/// `uv_transform`) a las de un mapa con otra: `at(w) = linear · w + offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UvMap {
    /// Columnas de la parte lineal.
    pub linear: [[f32; 2]; 2],
    pub offset: [f32; 2],
}

impl UvMap {
    /// De las UV transformadas con `from` a las transformadas con `to` (None
    /// si son la misma).
    pub fn between(from: &modeleasy_core::UvTransform, to: &modeleasy_core::UvTransform) -> Option<UvMap> {
        if from == to {
            return None;
        }
        // t(uv) = o + R·S·uv: la lineal de `to` por la inversa de la de `from`.
        let lin = |t: &modeleasy_core::UvTransform| {
            let (s, c) = t.rotation.to_radians().sin_cos();
            glam::Mat2::from_cols(glam::Vec2::new(c, s) * t.scale[0], glam::Vec2::new(-s, c) * t.scale[1])
        };
        let l = lin(to) * lin(from).inverse();
        let o = glam::Vec2::from(to.offset) - l * glam::Vec2::from(from.offset);
        Some(UvMap { linear: [l.x_axis.to_array(), l.y_axis.to_array()], offset: o.to_array() })
    }

    pub fn at(&self, w: [f32; 2]) -> [f32; 2] {
        let [a, b] = self.linear;
        [a[0] * w[0] + b[0] * w[1] + self.offset[0], a[1] * w[0] + b[1] * w[1] + self.offset[1]]
    }

    /// Cuánto estira (la mayor longitud de las columnas).
    pub fn stretch(&self) -> f32 {
        let len = |c: [f32; 2]| (c[0] * c[0] + c[1] * c[1]).sqrt();
        len(self.linear[0]).max(len(self.linear[1]))
    }

    /// Repite la cuadrícula sin costuras: un paso entero en cada eje lleva a
    /// un paso entero del mapa (escalas enteras, giros de 90°).
    pub fn periodic(&self) -> bool {
        self.linear.iter().flatten().all(|x| (x - x.round()).abs() < 1e-4)
    }
}

/// Decodifica un PNG o un JPEG en color lineal (por su contenido, no por la
/// extensión).
pub fn decode_image(bytes: &[u8]) -> Result<SourceImage, String> {
    decode_image_as(bytes, true)
}

/// Decodifica un PNG o un JPEG; con `srgb`, pasa el color a lineal (los mapas
/// de datos se leen tal cual).
pub fn decode_image_as(bytes: &[u8], srgb: bool) -> Result<SourceImage, String> {
    let (width, height, channels, data) = if bytes.starts_with(b"\x89PNG") {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|e| format!("PNG: {e}"))?;
        let mut buf = vec![0; reader.output_buffer_size().ok_or("PNG demasiado grande")?];
        let info = reader.next_frame(&mut buf).map_err(|e| format!("PNG: {e}"))?;
        buf.truncate(info.buffer_size());
        let channels = match info.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return Err("PNG con paleta sin expandir".into()),
        };
        (info.width, info.height, channels, buf)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        let data = decoder.decode().map_err(|e| format!("JPEG: {e:?}"))?;
        let info = decoder.info().ok_or("JPEG sin cabecera")?;
        (info.width as u32, info.height as u32, 3, data)
    } else {
        return Err("solo se admiten imágenes PNG o JPEG".into());
    };
    let n = (width * height) as usize;
    if width == 0 || height == 0 || data.len() < n * channels {
        return Err("imagen vacía o incompleta".into());
    }
    // Tabla de los 256 valores (sRGB → lineal en el color).
    let lut: Vec<f32> = (0..256)
        .map(|i| if srgb { Color([i as f32 / 255.0; 3]).linear()[0] } else { i as f32 / 255.0 })
        .collect();
    let pixels = (0..n)
        .map(|i| {
            let px = &data[i * channels..(i + 1) * channels];
            match channels {
                1 | 2 => [lut[px[0] as usize]; 3],
                _ => [lut[px[0] as usize], lut[px[1] as usize], lut[px[2] as usize]],
            }
        })
        .collect();
    let alpha = matches!(channels, 2 | 4)
        .then(|| (0..n).map(|i| data[i * channels + channels - 1] as f32 / 255.0).collect::<Vec<f32>>())
        .filter(|a| a.iter().any(|x| *x < 1.0));
    Ok(SourceImage { width, height, pixels, alpha })
}

type ImageCache = Mutex<HashMap<(PathBuf, bool), (SystemTime, u64, Arc<SourceImage>)>>;

/// Carga una imagen en color lineal, reutilizando la ya decodificada si el
/// archivo no ha cambiado.
pub fn load_image(path: &Path) -> Result<Arc<SourceImage>, String> {
    load_image_as(path, true)
}

/// Como `load_image`; sin `srgb`, con los valores tal cual (mapas de datos).
pub fn load_image_as(path: &Path, srgb: bool) -> Result<Arc<SourceImage>, String> {
    static CACHE: std::sync::OnceLock<ImageCache> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
    let key = (path.to_path_buf(), srgb);
    if let Some((t, len, img)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if (*t, *len) == stamp {
            return Ok(img.clone());
        }
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let img = Arc::new(decode_image_as(&bytes, srgb).map_err(|e| format!("{}: {e}", path.display()))?);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (stamp.0, stamp.1, img.clone()));
    Ok(img)
}

/// Lo que hace falta para hornear una textura: su imagen, si la tiene.
pub struct TextureSource {
    pub image: Option<Arc<SourceImage>>,
}

impl TextureSource {
    /// Carga la imagen de la textura (relativa a la carpeta de la escena).
    pub fn of(doc: &Document, tex: &Texture) -> Result<TextureSource, String> {
        let image = match (&tex.image, tex.pattern) {
            (Some(name), Pattern::Image) => Some(load_image(&doc.asset_path(name))?),
            _ => None,
        };
        Ok(TextureSource { image })
    }

    /// Lado automático: 512 en los dibujos; en las imágenes, la potencia de 2
    /// que conserva su detalle con las repeticiones (hasta 2048).
    pub fn size(&self, tex: &Texture) -> u32 {
        if tex.size != 0 {
            return tex.size;
        }
        match &self.image {
            Some(img) => (img.width.max(img.height) * tex.repeats()).next_power_of_two().clamp(16, 2048),
            None => 512,
        }
    }
}

/// Las imágenes de un material: la de su textura y sus mapas.
pub struct MaterialSource {
    pub texture: Option<TextureSource>,
    pub normal: Option<Arc<SourceImage>>,
    pub metal_rough: Option<Arc<SourceImage>>,
    pub occlusion: Option<Arc<SourceImage>>,
    pub emissive: Option<Arc<SourceImage>>,
}

/// Cómo se lee en la cuadrícula del material el mapa `name`, si tiene su
/// propia transformación.
pub fn map_uv(m: &Material, name: &str) -> Option<UvMap> {
    m.map_transforms.get(name)?;
    UvMap::between(&m.uv_transform.unwrap_or_default(), &m.map_transform(name))
}

impl MaterialSource {
    /// Carga las imágenes del material (relativas a la carpeta de la escena).
    pub fn of(doc: &Document, m: &Material) -> Result<MaterialSource, String> {
        let err = |e: String| format!("material '{}': {e}", m.name);
        let map = |path: &Option<String>, srgb: bool| -> Result<Option<Arc<SourceImage>>, String> {
            path.as_ref().map(|p| load_image_as(&doc.asset_path(p), srgb)).transpose().map_err(err)
        };
        Ok(MaterialSource {
            texture: m.texture.as_ref().map(|t| TextureSource::of(doc, t)).transpose().map_err(err)?,
            normal: map(&m.normal_map, false)?,
            metal_rough: map(&m.metal_rough_map, false)?,
            occlusion: map(&m.occlusion_map, false)?,
            emissive: map(&m.emissive_map, true)?,
        })
    }

    fn maps(&self) -> impl Iterator<Item = &Arc<SourceImage>> {
        [&self.normal, &self.metal_rough, &self.occlusion, &self.emissive].into_iter().flatten()
    }

    /// Lado automático: el de la textura y el de la mayor de los mapas
    /// (potencia de 2, hasta 2048).
    pub fn size(&self, m: &Material) -> u32 {
        let tex = match (&self.texture, &m.texture) {
            (Some(src), Some(tex)) => src.size(tex),
            _ => 16,
        };
        let named = [("normal", &self.normal), ("metal_rough", &self.metal_rough), ("occlusion", &self.occlusion), ("emissive", &self.emissive)];
        let maps = named
            .into_iter()
            .filter_map(|(name, img)| {
                // Un mapa que se repite más necesita más píxeles en la cuadrícula.
                let stretch = map_uv(m, name).map_or(1.0, |t| t.stretch().max(1.0));
                img.as_ref().map(|i| ((i.width.max(i.height) as f32 * stretch) as u32).next_power_of_two().clamp(16, 2048))
            })
            .max()
            .unwrap_or(16);
        tex.max(maps)
    }

    /// Identifica las imágenes cargadas (cambia si alguna cambia en disco).
    pub fn id(&self) -> Vec<usize> {
        let tex = self.texture.as_ref().and_then(|t| t.image.as_ref());
        tex.into_iter().chain(self.maps()).map(|i| Arc::as_ptr(i) as usize).collect()
    }
}

/// Hornea la textura y los mapas de un material (None si no tiene).
pub fn bake(doc: &Document, material: &Material) -> Result<Option<TextureImage>, String> {
    if !material.has_images() {
        return Ok(None);
    }
    let src = MaterialSource::of(doc, material)?;
    let size = src.size(material);
    Ok(Some(bake_material(material, &src, size)))
}

/// La textura y los mapas de un material en una cuadrícula de `size`.
pub fn bake_material(m: &Material, src: &MaterialSource, size: u32) -> TextureImage {
    let mut out = match (&m.texture, &src.texture) {
        (Some(tex), Some(ts)) => bake_texture(tex, ts, m.color, size),
        _ => TextureImage::plain(size, m.color.linear()),
    };
    let map = |img: &SourceImage, name: &str| match map_uv(m, name) {
        Some(t) => par_pixels(size, |x, y| img.texel_mapped(size, &t, x, y)),
        None => par_pixels(size, |x, y| img.texel(size, 1.0, x, y)),
    };
    // Las tangentes salen de las UV sin transformar: si la transformación
    // gira o refleja, el x y el y del mapa se pasan a ese marco (así lo ve
    // igual un motor, que no corrige las tangentes).
    let to_raw = |normals: &mut Vec<[f32; 3]>, t: modeleasy_core::UvTransform| {
        if turns_tangents(&t) {
            let frame = tangent_frame(&t);
            for n in normals.iter_mut() {
                let (x, y) = (n[0] * frame[0][0] + n[1] * frame[1][0], n[0] * frame[0][1] + n[1] * frame[1][1]);
                *n = [x, y, n[2]];
            }
        }
    };
    if let Some(bump) = &mut out.normal {
        to_raw(bump, m.uv_transform.unwrap_or_default());
    }
    if let Some(img) = &src.normal {
        let mapped = map(img, "normal");
        let scale = m.normal_scale;
        let mut normals: Vec<[f32; 3]> = mapped
            .iter()
            .map(|c| {
                let n = glam::Vec3::new(c[0], c[1], c[2]) * 2.0 - glam::Vec3::ONE;
                (n * glam::Vec3::new(scale, scale, 1.0)).try_normalize().unwrap_or(glam::Vec3::Z).to_array()
            })
            .collect();
        to_raw(&mut normals, m.map_transform("normal"));
        if let Some(bump) = &out.normal {
            // Con relieve de la textura, los dos se suman (mezcla «whiteout»).
            for (n, b) in normals.iter_mut().zip(bump) {
                *n = glam::Vec3::new(n[0] + b[0], n[1] + b[1], n[2] * b[2])
                    .try_normalize()
                    .unwrap_or(glam::Vec3::Z)
                    .to_array();
            }
        }
        out.normal = Some(normals);
    }
    if src.metal_rough.is_some() || src.occlusion.is_some() {
        let mr = src.metal_rough.as_deref().map(|i| map(i, "metal_rough"));
        let occ = src.occlusion.as_deref().map(|i| map(i, "occlusion"));
        let strength = m.occlusion_strength.clamp(0.0, 1.0);
        out.orm = Some(
            (0..out.color.len())
                .map(|i| {
                    let (r, mt) = mr.as_ref().map_or((1.0, 1.0), |mr| (mr[i][1], mr[i][2]));
                    let o = occ.as_ref().map_or(1.0, |o| 1.0 + strength * (o[i][0] - 1.0));
                    [o, r * m.roughness, mt * m.metallic]
                })
                .collect(),
        );
    }
    if let Some(img) = &src.emissive {
        let factor = m.emissive.map_or([1.0; 3], Color::linear);
        out.emissive = Some(map(img, "emissive").into_iter().map(|c| [0, 1, 2].map(|k| c[k] * factor[k])).collect());
    }
    out
}

/// Si la transformación gira o refleja las UV (los mapas de normales se
/// reorientan al hornearlos).
fn turns_tangents(t: &modeleasy_core::UvTransform) -> bool {
    t.rotation != 0.0 || t.scale.iter().any(|s| *s < 0.0)
}

/// Un mapa de normales tal como lo lee un motor con `t` (tangentes de las UV
/// sin transformar, como lo exporta `bake_material`) pasado al marco de la
/// textura, que es como lo guarda un material: el PNG RGB resultante, o None
/// si `t` no gira ni refleja.
pub fn normals_from_engine(bytes: &[u8], t: &modeleasy_core::UvTransform) -> Result<Option<Vec<u8>>, String> {
    if !turns_tangents(t) {
        return Ok(None);
    }
    let img = decode_image_as(bytes, false)?;
    // bake_material hace n' = F·n con las columnas de F en `tangent_frame`.
    let [du, dv] = tangent_frame(t);
    let det = du[0] * dv[1] - dv[0] * du[1];
    if det.abs() < 1e-6 {
        return Ok(None);
    }
    let rgb: Vec<u8> = img
        .pixels
        .iter()
        .flat_map(|p| {
            let (x, y, z) = (p[0] * 2.0 - 1.0, p[1] * 2.0 - 1.0, p[2] * 2.0 - 1.0);
            let n = glam::Vec3::new((dv[1] * x - dv[0] * y) / det, (du[0] * y - du[1] * x) / det, z);
            let n = n.try_normalize().unwrap_or(glam::Vec3::Z);
            n.to_array().map(|c| ((c * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8)
        })
        .collect();
    Ok(Some(rgb_png(img.width, img.height, &rgb)))
}

/// Codifica un PNG RGB de 8 bits.
pub fn rgb_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("cabecera PNG en memoria");
        writer.write_image_data(rgb).expect("PNG en memoria");
    }
    out
}

/// Direcciones de +u' y +v' (las de la textura) en las UV sin transformar,
/// normalizadas: las columnas de la inversa de giro · escala.
fn tangent_frame(t: &modeleasy_core::UvTransform) -> [[f32; 2]; 2] {
    let (s, c) = t.rotation.to_radians().sin_cos();
    // giro · escala = [[c·sx, -s·sy], [s·sx, c·sy]]; su inversa por columnas:
    let du = [c / t.scale[0], -s / t.scale[1]];
    let dv = [s / t.scale[0], c / t.scale[1]];
    let unit = |v: [f32; 2]| {
        let l = (v[0] * v[0] + v[1] * v[1]).sqrt().max(1e-12);
        [v[0] / l, v[1] / l]
    };
    [unit(du), unit(dv)]
}

pub fn bake_texture(tex: &Texture, src: &TextureSource, color: Color, size: u32) -> TextureImage {
    let n = size as usize;
    let (c1, c2) = (color.0, tex.color2.0);
    let image = src.image.as_deref().filter(|_| tex.pattern == Pattern::Image);
    let reps = tex.repeats() as f32;
    // Color, altura y alfa de cada píxel.
    let texels = par_pixels(size, |x, y| match image {
        Some(img) => {
            // La imagen teñida con el color del material; la altura es el brillo.
            let c = img.texel(size, reps, x, y);
            let tint = color.linear();
            let height = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            ([0, 1, 2].map(|k| c[k] * tint[k]), Color::from_linear([height; 3]).0[0], c[3])
        }
        None => {
            let (c, h) = texel(tex, c1, c2, size, x, y);
            (c, h, 1.0)
        }
    });
    let mut out = TextureImage::plain(size, [0.0; 3]);
    out.has_color = true;
    out.color = texels.iter().map(|t| t.0).collect();
    if image.is_some_and(|i| i.alpha.is_some()) {
        out.alpha = Some(texels.iter().map(|t| t.2).collect());
    }
    let height: Vec<f32> = texels.iter().map(|t| t.1).collect();
    if tex.bump > 0.0 {
        let k = tex.bump * 8.0 * size as f32 / 512.0;
        let at = |x: usize, y: usize| height[(y % n) * n + (x % n)];
        let normals = (0..n * n)
            .map(|i| {
                let (x, y) = (i % n, i / n);
                let dhdu = (at(x + 1, y) - at(x + n - 1, y)) * 0.5;
                // La fila de arriba es la de v mayor.
                let dhdv = (at(x, y + n - 1) - at(x, y + 1)) * 0.5;
                let v = glam::Vec3::new(-dhdu * k, -dhdv * k, 1.0).normalize();
                v.to_array()
            })
            .collect();
        out.normal = Some(normals);
    }
    out
}

/// Color lineal y altura de un píxel: 2×2 muestras para que los bordes de los
/// dibujos no salgan dentados.
fn texel(tex: &Texture, c1: [f32; 3], c2: [f32; 3], size: u32, x: usize, y: usize) -> ([f32; 3], f32) {
    let mut acc = [0.0f32; 3];
    let mut h = 0.0;
    for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
        let u = (x as f32 + dx) / size as f32;
        let v = 1.0 - (y as f32 + dy) / size as f32;
        let s = pattern(tex, u, v);
        let mut base = c1;
        if tex.variation > 0.0 {
            // Cada pieza un poco más clara u oscura, y manchas finas encima.
            let piece = if s.piece == 0 { 0.5 } else { hash(s.piece, 17, tex.seed) };
            let blotch = fbm(u, v, tex.repeats() * 4, tex.repeats() * 4, tex.seed ^ 0xa11ce);
            let k = 1.0 + tex.variation * ((piece - 0.5) * 0.7 + (blotch - 0.5) * 0.5);
            base = base.map(|c| (c * k).clamp(0.0, 1.0));
        }
        let srgb = [0, 1, 2].map(|k| base[k] + (c2[k] - base[k]) * s.t);
        let lin = Color(srgb).linear();
        for k in 0..3 {
            acc[k] += lin[k] * 0.25;
        }
        h += s.h * 0.25;
    }
    (acc, h)
}

impl TextureImage {
    /// Muestra bilineal con repetición; `uv` con v hacia arriba.
    pub fn sample(&self, uv: [f32; 2]) -> [f32; 3] {
        Self::bilinear(&self.color, self.size, uv)
    }

    pub fn sample_normal(&self, uv: [f32; 2]) -> Option<[f32; 3]> {
        self.normal.as_ref().map(|n| Self::bilinear(n, self.size, uv))
    }

    pub fn sample_alpha(&self, uv: [f32; 2]) -> Option<f32> {
        self.alpha.as_ref().map(|a| bilinear(self.size, self.size, uv[0], uv[1], |i| [a[i]])[0])
    }

    /// Oclusión, rugosidad y metálico.
    pub fn sample_orm(&self, uv: [f32; 2]) -> Option<[f32; 3]> {
        self.orm.as_ref().map(|n| Self::bilinear(n, self.size, uv))
    }

    pub fn sample_emissive(&self, uv: [f32; 2]) -> Option<[f32; 3]> {
        self.emissive.as_ref().map(|n| Self::bilinear(n, self.size, uv))
    }

    fn bilinear(data: &[[f32; 3]], size: u32, uv: [f32; 2]) -> [f32; 3] {
        bilinear(size, size, uv[0], uv[1], |i| data[i])
    }

    /// Bytes RGB sRGB del color, fila a fila.
    pub fn color_rgb8(&self) -> Vec<u8> {
        srgb8(&self.color)
    }

    /// Bytes RGBA del color (sRGB) y el alfa, si lo tiene.
    pub fn color_rgba8(&self) -> Option<Vec<u8>> {
        let alpha = self.alpha.as_ref()?;
        Some(
            self.color
                .iter()
                .zip(alpha)
                .flat_map(|(c, a)| {
                    let [r, g, b] = Color::from_linear(*c).0.map(|x| (x * 255.0).round() as u8);
                    [r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8]
                })
                .collect(),
        )
    }

    /// Bytes RGB del mapa de normales (convención de glTF/OpenGL: verde = +v).
    pub fn normal_rgb8(&self) -> Option<Vec<u8>> {
        self.normal.as_ref().map(|n| {
            n.iter()
                .flat_map(|v| v.map(|x| ((x * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8))
                .collect()
        })
    }

    /// Bytes RGB de oclusión, rugosidad y metálico (los valores tal cual).
    pub fn orm_rgb8(&self) -> Option<Vec<u8>> {
        self.orm
            .as_ref()
            .map(|n| n.iter().flat_map(|v| v.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8)).collect())
    }

    /// Bytes RGB sRGB del emisivo y el factor por el que hay que
    /// multiplicarlos (el brillo máximo, si pasa de 1).
    pub fn emissive_rgb8(&self) -> Option<(Vec<u8>, f32)> {
        let e = self.emissive.as_ref()?;
        let peak = e.iter().flatten().fold(1.0f32, |a, b| a.max(*b));
        let scaled: Vec<[f32; 3]> = e.iter().map(|c| c.map(|x| x / peak)).collect();
        Some((srgb8(&scaled), peak))
    }
}

fn srgb8(colors: &[[f32; 3]]) -> Vec<u8> {
    colors
        .iter()
        .flat_map(|c| Color::from_linear(*c).0.map(|x| (x * 255.0).round() as u8))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(pattern: Pattern) -> Texture {
        Texture {
            pattern,
            image: None,
            color2: Color([1.0; 3]),
            repeat: 3,
            bump: 0.5,
            variation: 0.3,
            size: 64,
            seed: 1,
        }
    }

    #[test]
    fn patterns_tile_without_seams() {
        for p in [
            Pattern::Checker,
            Pattern::Stripes,
            Pattern::Tiles,
            Pattern::Bricks,
            Pattern::Noise,
            Pattern::Wood,
            Pattern::Dots,
        ] {
            let img = bake_texture(&tex(p), &TextureSource { image: None }, Color([0.2, 0.3, 0.4]), 64);
            // Los bordes opuestos se parecen tanto como dos columnas vecinas cualesquiera.
            let col = |x: usize| -> Vec<[f32; 3]> { (0..64).map(|y| img.color[y * 64 + x]).collect() };
            let diff = |a: &[[f32; 3]], b: &[[f32; 3]]| -> f32 {
                a.iter().zip(b).map(|(p, q)| (0..3).map(|k| (p[k] - q[k]).abs()).sum::<f32>()).sum()
            };
            let wrap = diff(&col(63), &col(0));
            let typical = (0..63).map(|x| diff(&col(x), &col(x + 1))).fold(0.0f32, f32::max);
            assert!(wrap <= typical + 1e-3, "{p:?}: borde {wrap} > {typical}");
            assert!(img.normal.is_some());
        }
    }

    /// PNG RGB de `w`×`h` con cada píxel dado por `f`.
    fn write_png(path: &Path, w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) {
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut enc = png::Encoder::new(file, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let f = &f;
        let data: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| f(x, y))).collect();
        enc.write_header().unwrap().write_image_data(&data).unwrap();
    }

    #[test]
    fn maps_take_their_scale_strength_and_own_uv() {
        let dir = std::env::temp_dir().join(format!("modeleasy-mapas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Normales inclinadas hacia +u en la mitad izquierda y hacia -u en la derecha.
        write_png(&dir.join("n.png"), 32, 32, |x, _| if x < 16 { [218, 128, 218] } else { [37, 128, 218] });
        // Oclusión: mitad izquierda negra, derecha blanca.
        write_png(&dir.join("ao.png"), 32, 32, |x, _| if x < 16 { [0; 3] } else { [255; 3] });
        let mut doc = Document::new("t");
        doc.base_dir = Some(dir.clone());
        let mut m = Material::new("m", Color([1.0; 3]));
        m.normal_map = Some("n.png".into());
        m.occlusion_map = Some("ao.png".into());
        let tilt = |img: &TextureImage, u: f32| {
            let n = TextureImage::bilinear(img.normal.as_ref().unwrap(), img.size, [u, 0.5]);
            n[0] / n[2]
        };
        let occ = |img: &TextureImage, u: f32| TextureImage::bilinear(img.orm.as_ref().unwrap(), img.size, [u, 0.5])[0];
        let plain = bake(&doc, &m).unwrap().unwrap();
        assert!(tilt(&plain, 0.2) > 0.5 && tilt(&plain, 0.7) < -0.5);
        assert!(occ(&plain, 0.2) < 0.02 && occ(&plain, 0.7) > 0.98);
        // normal_scale multiplica la inclinación; occlusion_strength aclara.
        m.normal_scale = 0.5;
        m.occlusion_strength = 0.25;
        let soft = bake(&doc, &m).unwrap().unwrap();
        assert!((tilt(&soft, 0.2) - tilt(&plain, 0.2) * 0.5).abs() < 0.02, "{}", tilt(&soft, 0.2));
        assert!((occ(&soft, 0.2) - 0.75).abs() < 0.02, "{}", occ(&soft, 0.2));
        // La oclusión con su propia escala (2): se repite dos veces en la
        // cuadrícula del material, y la cuadrícula crece para conservarla.
        m.map_transforms.occlusion = Some(modeleasy_core::UvTransform { scale: [2.0, 2.0], ..Default::default() });
        m.occlusion_strength = 1.0;
        let detail = bake(&doc, &m).unwrap().unwrap();
        assert_eq!(detail.size, 64);
        assert!(occ(&detail, 0.1) < 0.05 && occ(&detail, 0.35) > 0.95 && occ(&detail, 0.6) < 0.05, "{}", occ(&detail, 0.6));
        // Las normales siguen sin repetir (las del material).
        assert!(tilt(&detail, 0.2) > 0.2 && tilt(&detail, 0.7) < -0.2);
        assert!(map_uv(&m, "occlusion").unwrap().periodic() && map_uv(&m, "normal").is_none());
        // Con el material girado, el mapa con su propia transformación (sin
        // giro) sigue leyéndose en sus UV.
        m.uv_transform = Some(modeleasy_core::UvTransform { rotation: 90.0, ..Default::default() });
        m.map_transforms.occlusion = Some(modeleasy_core::UvTransform::default());
        let t = map_uv(&m, "occlusion").unwrap();
        let uv = [0.3f32, 0.1];
        let back = t.at(m.uv(uv));
        assert!((back[0] - uv[0]).abs() < 1e-5 && (back[1] - uv[1]).abs() < 1e-5, "{back:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn image_textures_load_tile_and_tint() {
        let dir = std::env::temp_dir().join(format!("modeleasy-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Mitad izquierda roja, derecha azul; la fila de arriba es v = 1.
        write_png(&dir.join("rojo_azul.png"), 64, 32, |x, _| if x < 32 { [255, 0, 0] } else { [0, 0, 255] });
        let mut doc = Document::new("t");
        doc.base_dir = Some(dir.clone());
        let mut tex = tex(Pattern::Image);
        tex.image = Some("rojo_azul.png".into());
        tex.bump = 0.0;
        let material = |color: [f32; 3], tex: &Texture| {
            let mut m = Material::new("m", Color(color));
            m.texture = Some(tex.clone());
            m
        };
        tex.repeat = 0;
        let img = bake(&doc, &material([1.0; 3], &tex)).unwrap().unwrap();
        // Automático: una repetición y el lado de la imagen.
        assert_eq!(img.size, 64);
        let left = img.sample([0.2, 0.5]);
        let right = img.sample([0.8, 0.5]);
        assert!(left[0] > 0.95 && left[2] < 0.05, "{left:?}");
        assert!(right[2] > 0.95 && right[0] < 0.05, "{right:?}");
        // Dos repeticiones: en u = 0.3 ya es la mitad azul de la primera copia.
        tex.repeat = 2;
        let img = bake(&doc, &material([1.0; 3], &tex)).unwrap().unwrap();
        assert!(img.sample([0.4, 0.5])[2] > 0.9);
        // El color del material tiñe la imagen.
        tex.repeat = 1;
        let img = bake(&doc, &material([0.5, 1.0, 1.0], &tex)).unwrap().unwrap();
        let tinted = img.sample([0.2, 0.5])[0];
        assert!((tinted - Color([0.5; 3]).linear()[0]).abs() < 0.02, "{tinted}");
        // Un archivo que no existe es un error con su ruta.
        tex.image = Some("no_existe.png".into());
        let err = bake(&doc, &material([1.0; 3], &tex)).unwrap_err();
        assert!(err.contains("no_existe.png"), "{err}");
        assert!(decode_image(b"GIF89a").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
