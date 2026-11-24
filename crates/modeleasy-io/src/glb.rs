//! glTF 2.0 binario (.glb).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use modeleasy_core::{euler_quat, AlphaMode, Color, Document};
use modeleasy_geom::engine::Target;
use modeleasy_geom::trimesh::build_trimesh;
use modeleasy_geom::{EvaluatedScene, TriMesh};
use serde_json::{json, Value};

const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
const FLOAT: u32 = 5126;
const UNSIGNED_INT: u32 = 5125;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_BYTE: u32 = 5121;
/// Fotogramas por segundo con los que se muestrean las curvas animadas.
const ANIMATION_FPS: f64 = 30.0;

#[derive(Default)]
struct Builder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
}

impl Builder {
    fn push_view(&mut self, bytes: &[u8], target: u32) -> usize {
        let view = self.push_bytes(bytes);
        self.views[view]["target"] = json!(target);
        view
    }

    fn push_bytes(&mut self, bytes: &[u8]) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let offset = self.bin.len();
        self.bin.extend_from_slice(bytes);
        self.views.push(json!({
            "buffer": 0, "byteOffset": offset, "byteLength": bytes.len()
        }));
        self.views.len() - 1
    }

    /// Añade una imagen PNG y una textura que la repite con filtro suave.
    fn texture(&mut self, name: &str, png: &[u8]) -> usize {
        let view = self.push_bytes(png);
        self.images.push(json!({"name": name, "bufferView": view, "mimeType": "image/png"}));
        self.textures.push(json!({"sampler": 0, "source": self.images.len() - 1}));
        self.textures.len() - 1
    }

    fn vec3(&mut self, data: &[[f32; 3]], with_bounds: bool) -> usize {
        let bytes: Vec<u8> = data
            .iter()
            .flat_map(|v| v.iter().flat_map(|c| c.to_le_bytes()))
            .collect();
        let view = self.push_view(&bytes, ARRAY_BUFFER);
        let mut acc = json!({
            "bufferView": view, "componentType": FLOAT, "count": data.len(), "type": "VEC3"
        });
        if with_bounds {
            let mut lo = [f32::INFINITY; 3];
            let mut hi = [f32::NEG_INFINITY; 3];
            for v in data {
                for k in 0..3 {
                    lo[k] = lo[k].min(v[k]);
                    hi[k] = hi[k].max(v[k]);
                }
            }
            acc["min"] = json!(lo.to_vec());
            acc["max"] = json!(hi.to_vec());
        }
        self.accessors.push(acc);
        self.accessors.len() - 1
    }

    /// Atributo de `N` floats por vértice (VEC2, VEC4…), sin límites.
    fn floats<const N: usize>(&mut self, data: &[[f32; N]], ty: &str) -> usize {
        let bytes: Vec<u8> = data
            .iter()
            .flat_map(|v| v.iter().flat_map(|c| c.to_le_bytes()))
            .collect();
        let view = self.push_view(&bytes, ARRAY_BUFFER);
        self.accessors.push(json!({
            "bufferView": view, "componentType": FLOAT, "count": data.len(), "type": ty
        }));
        self.accessors.len() - 1
    }

    /// Índices de hueso por vértice (JOINTS_n): 4 bytes.
    fn joints(&mut self, data: &[[u16; 4]]) -> usize {
        let bytes: Vec<u8> = data.iter().flat_map(|j| j.map(|x| x as u8)).collect();
        let view = self.push_view(&bytes, ARRAY_BUFFER);
        self.accessors.push(json!({
            "bufferView": view, "componentType": UNSIGNED_BYTE, "count": data.len(), "type": "VEC4"
        }));
        self.accessors.len() - 1
    }

    /// Datos que no son de vértices (animaciones, matrices de los huesos): sin
    /// `target` en su bufferView. Con `bounds`, lleva min y max (los tiempos
    /// de una animación los necesitan).
    fn plain<const N: usize>(&mut self, data: &[[f32; N]], ty: &str, bounds: bool) -> usize {
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.iter().flat_map(|c| c.to_le_bytes())).collect();
        let view = self.push_bytes(&bytes);
        let mut acc = json!({"bufferView": view, "componentType": FLOAT, "count": data.len(), "type": ty});
        if bounds {
            let lo: [f32; N] = std::array::from_fn(|k| data.iter().map(|v| v[k]).fold(f32::INFINITY, f32::min));
            let hi: [f32; N] = std::array::from_fn(|k| data.iter().map(|v| v[k]).fold(f32::NEG_INFINITY, f32::max));
            acc["min"] = json!(lo.to_vec());
            acc["max"] = json!(hi.to_vec());
        }
        self.accessors.push(acc);
        self.accessors.len() - 1
    }

    /// Índices de 16 bits si caben (los admite todo hardware) o de 32.
    fn indices(&mut self, data: &[u32]) -> usize {
        let short = data.iter().all(|&i| i <= u16::MAX as u32);
        let bytes: Vec<u8> = if short {
            data.iter().flat_map(|&i| (i as u16).to_le_bytes()).collect()
        } else {
            data.iter().flat_map(|i| i.to_le_bytes()).collect()
        };
        let view = self.push_view(&bytes, ELEMENT_ARRAY_BUFFER);
        let kind = if short { UNSIGNED_SHORT } else { UNSIGNED_INT };
        self.accessors.push(json!({
            "bufferView": view, "componentType": kind, "count": data.len(), "type": "SCALAR"
        }));
        self.accessors.len() - 1
    }
}

fn material_json(name: &str, color: Color, metallic: f32, roughness: f32, opacity: f32, emissive: Option<Color>) -> Value {
    let [r, g, b] = color.linear();
    let mut m = json!({
        "name": name,
        "pbrMetallicRoughness": {
            "baseColorFactor": [r, g, b, opacity],
            "metallicFactor": metallic,
            "roughnessFactor": roughness
        }
    });
    if opacity < 1.0 {
        m["alphaMode"] = json!("BLEND");
    }
    if let Some(e) = emissive {
        m["emissiveFactor"] = json!(e.linear());
    }
    m
}

/// Transmisión, índice de refracción y volumen del material como
/// extensiones de glTF. `auto` es el grosor de los objetos que lo usan.
fn optics_extensions(value: &mut Value, m: &modeleasy_core::Material, auto: Option<f32>) {
    let mut ext = serde_json::Map::new();
    if m.ior != 1.5 {
        ext.insert("KHR_materials_ior".into(), json!({"ior": m.ior}));
    }
    if m.transmission > 0.0 {
        ext.insert("KHR_materials_transmission".into(), json!({"transmissionFactor": m.transmission}));
        let thickness = m.thickness.or(auto).unwrap_or(0.0);
        if thickness > 0.0 {
            let mut volume = json!({"thicknessFactor": thickness});
            if let Some(c) = m.attenuation_color {
                volume["attenuationColor"] = json!(c.linear());
                volume["attenuationDistance"] = json!(m.attenuation_distance.unwrap_or(1.0));
            }
            ext.insert("KHR_materials_volume".into(), volume);
        }
    }
    if ext.is_empty() {
        return;
    }
    match value.get_mut("extensions").and_then(Value::as_object_mut) {
        Some(existing) => existing.extend(ext),
        None => value["extensions"] = Value::Object(ext),
    }
}

/// `uv_transform` (v hacia arriba) como KHR_texture_transform, que trabaja
/// con el origen de la UV arriba: s' = offset + R·S·s con R = [[c, s], [-s, c]].
fn khr_transform(t: &modeleasy_core::UvTransform) -> Value {
    let r = t.rotation.to_radians();
    let (s, c) = r.sin_cos();
    json!({
        "offset": [t.offset[0] - s * t.scale[1], 1.0 - t.offset[1] - c * t.scale[1]],
        "rotation": r,
        "scale": t.scale,
    })
}

/// Celda de la paleta: un color liso o un degradado lineal entre las tres
/// esquinas de un triángulo (colores lineales; la esquina 0 va en el ángulo
/// recto de la celda).
enum Cell {
    Flat([u8; 3]),
    Ramp([[f32; 3]; 3]),
}

/// Celda de un triángulo y, en los degradados, qué esquina va en el ángulo recto.
#[derive(Clone, Copy)]
struct PaletteRef {
    cell: usize,
    turn: usize,
}

/// Paleta: cada celda ocupa 4×4 píxeles. Las lisas se comparten; cada
/// degradado tiene la suya, con la función lineal de sus esquinas muestreada
/// en los centros de los píxeles: el filtro bilineal la reproduce exacta
/// dentro del triángulo.
#[derive(Default)]
struct Palette {
    cells: Vec<Cell>,
    flat: HashMap<[u8; 3], usize>,
    ramps: usize,
}

/// Píxel de la esquina `j` (0, 1, 2) de un triángulo dentro de su celda.
const RAMP_CORNERS: [[f32; 2]; 3] = [[0.5, 0.5], [3.5, 0.5], [0.5, 3.5]];

fn srgb8(c: [f32; 3]) -> [u8; 3] {
    Color::from_linear(c).0.map(|x| (x * 255.0).round() as u8)
}

impl Palette {
    /// Celda para un triángulo con estos colores lineales en sus esquinas.
    fn add(&mut self, corners: [[f32; 3]; 3]) -> PaletteRef {
        let quantized = corners.map(srgb8);
        if quantized[0] == quantized[1] && quantized[1] == quantized[2] {
            let c = quantized[0];
            let cell = *self.flat.entry(c).or_insert_with(|| {
                self.cells.push(Cell::Flat(c));
                self.cells.len() - 1
            });
            return PaletteRef { cell, turn: 0 };
        }
        // El cuarto píxel de la celda vale c1 + c2 - c0: con la esquina de
        // valor intermedio en el ángulo recto no se sale de [0, 1] (exacto en
        // los degradados de paint y en ao, que varían igual en los tres canales).
        let overshoot = |turn: usize| -> f32 {
            let [c0, c1, c2] = [0, 1, 2].map(|j| corners[(turn + j) % 3]);
            (0..3).map(|k| { let x = c1[k] + c2[k] - c0[k]; (x - 1.0).max(0.0) + (-x).max(0.0) }).sum()
        };
        let turn = (0..3).min_by(|&a, &b| overshoot(a).total_cmp(&overshoot(b))).unwrap_or(0);
        self.cells.push(Cell::Ramp([0, 1, 2].map(|j| corners[(turn + j) % 3])));
        self.ramps += 1;
        PaletteRef { cell: self.cells.len() - 1, turn }
    }

    /// Celdas por lado (potencia de 2).
    fn grid(&self) -> u32 {
        ((self.cells.len() as f64).sqrt().ceil() as u32).max(1).next_power_of_two()
    }

    /// UV (con el origen arriba, como glTF) de la esquina `k` de un triángulo.
    fn uv(&self, r: PaletteRef, k: usize) -> [f32; 2] {
        let n = self.grid();
        let (x, y) = (r.cell as u32 % n, r.cell as u32 / n);
        let at = match self.cells[r.cell] {
            Cell::Flat(_) => [2.0, 2.0],
            Cell::Ramp(_) => RAMP_CORNERS[(k + 3 - r.turn) % 3],
        };
        let side = (n * 4) as f32;
        [(x as f32 * 4.0 + at[0]) / side, (y as f32 * 4.0 + at[1]) / side]
    }

    fn png(&self) -> Vec<u8> {
        let n = self.grid();
        let side = n * 4;
        let mut rgb = vec![0u8; (side * side * 3) as usize];
        for (i, cell) in self.cells.iter().enumerate() {
            let (cx, cy) = (i as u32 % n, i as u32 / n);
            for py in 0..4 {
                for px in 0..4 {
                    let c = match cell {
                        Cell::Flat(c) => *c,
                        Cell::Ramp([c0, c1, c2]) => {
                            let (a, b) = (px as f32 / 3.0, py as f32 / 3.0);
                            srgb8([0, 1, 2].map(|k| (c0[k] + (c1[k] - c0[k]) * a + (c2[k] - c0[k]) * b).clamp(0.0, 1.0)))
                        }
                    };
                    let at = (((cy * 4 + py) * side + cx * 4 + px) * 3) as usize;
                    rgb[at..at + 3].copy_from_slice(&c);
                }
            }
        }
        crate::rgb_png(side, &rgb)
    }
}

/// Material de un triángulo (el suyo o el del objeto).
fn tri_material_name(o: &modeleasy_geom::EvaluatedObject, m: Option<u16>) -> Option<String> {
    m.map(|m| o.mesh.material_names[m as usize].clone()).or_else(|| o.material.clone())
}

/// Color final (material × color por vértice) de las esquinas de un
/// triángulo, en lineal.
/// Nombre glTF del atributo de una máscara: los propios de una aplicación
/// empiezan por `_` (en mayúsculas, como los del estándar).
pub fn mask_attribute(name: &str) -> String {
    let clean: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    format!("_{clean}")
}

fn tri_colors(tm: &TriMesh, t: usize, material: Option<&modeleasy_core::Material>) -> [[f32; 3]; 3] {
    let base = material.map_or(Color::GRAY, |m| m.color).linear();
    tm.indices[t].map(|v| match tm.colors.get(v as usize) {
        Some(c) => [0, 1, 2].map(|k| base[k] * c[k]),
        None => base,
    })
}

/// Clase de superficie de un material sin textura: los que comparten metálico,
/// rugosidad, opacidad y emisión se juntan en uno con la paleta.
fn surface_class(m: Option<&modeleasy_core::Material>) -> (u32, u32, u32, String) {
    match m {
        Some(m) => (
            m.metallic.to_bits(),
            m.roughness.to_bits(),
            m.opacity.to_bits(),
            m.emissive.map(Color::to_hex).unwrap_or_default(),
        ),
        None => (0f32.to_bits(), 0.6f32.to_bits(), 1f32.to_bits(), String::new()),
    }
}

/// Malla glTF: malla fuente, material por defecto, sombreado y nivel de detalle.
type MeshKey = (usize, Option<String>, Option<u64>, usize);

/// Nivel (en `MeshKey`) de la malla repartida por el primer scatter de un
/// objeto; los siguientes, `COPIES + k`. Los LOD van de 1 en adelante.
const COPIES: usize = 1 << 20;

/// Cómo van los niveles de detalle de los objetos con `lod`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LodExport {
    /// Extensión MSFT_lod (Babylon.js, three.js con el plugin): el visor
    /// cambia de nivel solo; los que no la conocen muestran el LOD0.
    #[default]
    Msft,
    /// Todos los niveles como hijos `<objeto>_LOD0`, `_LOD1`… (la convención
    /// de nombres de los grupos de LOD de Unity y Unreal).
    Nodes,
    /// Sin niveles: solo la malla del objeto.
    None,
}

/// Cómo se nombran las piezas de colisión de los objetos con `collision`
/// (todas llevan además `extras.collision` con la forma).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CollisionExport {
    /// `<objeto>_colN-convcolonly` (convexas) o `-colonly` (mesh): Godot crea
    /// los cuerpos estáticos y sus formas al importar.
    #[default]
    Godot,
    /// `UCX_<objeto>_NN` (convexas) y `UBX_` (caja), la convención de Unreal.
    Unreal,
    /// `<objeto>_colN`, solo con extras (three.js lo pasa a userData).
    Plain,
    /// Sin colisiones.
    None,
}

impl CollisionExport {
    pub fn parse(name: &str) -> Result<CollisionExport, String> {
        match name {
            "godot" => Ok(CollisionExport::Godot),
            "unreal" => Ok(CollisionExport::Unreal),
            "plain" => Ok(CollisionExport::Plain),
            "none" => Ok(CollisionExport::None),
            other => Err(format!("collision '{other}': godot, unreal, plain o none")),
        }
    }
}

impl LodExport {
    pub fn parse(name: &str) -> Result<LodExport, String> {
        match name {
            "msft" => Ok(LodExport::Msft),
            "nodes" => Ok(LodExport::Nodes),
            "none" => Ok(LodExport::None),
            other => Err(format!("lods '{other}': msft, nodes o none")),
        }
    }
}

/// Opciones de exportación.
#[derive(Clone, Copy, Debug, Default)]
pub struct GlbOptions {
    /// Los materiales sin textura se juntan por clase de superficie y su color
    /// (con el color por vértice, degradados incluidos) va a una textura de
    /// paleta; sus UV originales pasan a TEXCOORD_1.
    pub palette: bool,
    pub lods: LodExport,
    pub collision: CollisionExport,
    /// .obj en centímetros (Unreal) en vez de metros.
    pub obj_centimeters: bool,
    /// Sin las cámaras guardadas (en los motores de juego estorban).
    pub skip_cameras: bool,
    /// Sin la luz dominante del entorno (KHR_lights_punctual), por lo mismo.
    pub skip_lights: bool,
    /// Las animaciones con loop se llaman `<nombre>-loop` (Godot las importa
    /// así en bucle).
    pub loop_suffix: bool,
    /// Solo 4 huesos por vértice (sin JOINTS_1: three.js y Unity no lo leen).
    pub four_joints: bool,
    /// Las copias de `scatter` van como caras de la malla del objeto, sin
    /// EXT_mesh_gpu_instancing (Godot y Unreal no lo leen).
    pub inline_copies: bool,
}

impl GlbOptions {
    /// Lo que mejor encaja con cada motor (sin motor, lo de siempre): Godot
    /// hace sus propios LOD y lee los sufijos -convcolonly; Unity y Unreal no
    /// leen MSFT_lod (van como nodos _LODn) y Unity no usa el color por
    /// vértice (paleta); Unreal tiene sus prefijos UCX_ y mide en cm.
    pub fn for_target(target: Option<Target>, scene: &EvaluatedScene) -> GlbOptions {
        let colored = crate::exported(scene).any(|o| o.mesh.has_color());
        let (palette, lods, collision) = match target {
            None => (false, LodExport::Msft, CollisionExport::Godot),
            Some(Target::Godot) => (false, LodExport::None, CollisionExport::Godot),
            Some(Target::Unity) => (colored, LodExport::Nodes, CollisionExport::Plain),
            Some(Target::Unreal) => (false, LodExport::Nodes, CollisionExport::Unreal),
            Some(Target::Threejs) => (false, LodExport::Msft, CollisionExport::Plain),
        };
        GlbOptions {
            palette,
            lods,
            collision,
            obj_centimeters: target == Some(Target::Unreal),
            skip_cameras: matches!(target, Some(Target::Godot | Target::Unity | Target::Unreal)),
            skip_lights: matches!(target, Some(Target::Godot | Target::Unity | Target::Unreal)),
            loop_suffix: target == Some(Target::Godot),
            four_joints: matches!(target, Some(Target::Unity | Target::Threejs)),
            inline_copies: matches!(target, Some(Target::Godot | Target::Unreal)),
        }
    }
}

pub fn write_glb_with(
    doc: &Document,
    scene: &EvaluatedScene,
    options: GlbOptions,
) -> Result<(Vec<u8>, String), String> {
    let mut b = Builder::default();
    let mut baked: HashMap<String, modeleasy_geom::texture::TextureImage> = HashMap::new();
    for m in &doc.materials {
        if let Some(img) = modeleasy_geom::texture::bake(doc, m)? {
            baked.insert(m.name.clone(), img);
        }
    }
    // Mapas horneados por objeto original, y sus texturas (normal, ao, color) ya escritas.
    let bakes = modeleasy_geom::bake::bake_scene(doc, scene, None)?;
    let mut bake_textures: HashMap<usize, [Option<usize>; 3]> = HashMap::new();
    // Grosor de cada material que transmite (KHR_materials_volume): la menor
    // medida de las mallas que lo usan, en sus coordenadas.
    let mut thickness: HashMap<String, f32> = HashMap::new();
    for o in &scene.objects {
        let Some((lo, hi)) = o.mesh.bbox() else { continue };
        let size = (hi - lo).min_element() as f32;
        for name in o.mesh.material_names.iter().chain(o.material.as_ref()) {
            if doc.material(name).is_some_and(|m| m.transmission > 0.0) && size > 0.0 {
                let t = thickness.entry(name.clone()).or_insert(size);
                *t = t.min(size);
            }
        }
    }
    let mut materials: Vec<Value> = Vec::new();
    let mut material_index: HashMap<String, usize> = HashMap::new();
    // Material de unas caras; con `bake` (objeto original horneado), una copia con sus mapas.
    let mut material_for = |name: Option<&str>, bake: Option<usize>, materials: &mut Vec<Value>, b: &mut Builder| -> usize {
        let key = format!("{}|{bake:?}", name.unwrap_or(""));
        if let Some(i) = material_index.get(&key) {
            return *i;
        }
        let mut value = match name.and_then(|n| doc.material(n)) {
            Some(m) => {
                let mut value =
                    material_json(&m.name, m.color, m.metallic, m.roughness, m.opacity, m.emissive);
                match m.alpha() {
                    AlphaMode::Opaque => {
                        value.as_object_mut().map(|o| o.remove("alphaMode"));
                        value["pbrMetallicRoughness"]["baseColorFactor"][3] = json!(1.0);
                    }
                    AlphaMode::Blend => value["alphaMode"] = json!("BLEND"),
                    AlphaMode::Mask => {
                        value["alphaMode"] = json!("MASK");
                        value["alphaCutoff"] = json!(m.alpha_cutoff);
                    }
                }
                if let Some(img) = baked.get(&m.name) {
                    // Las texturas del material siguen sus UV con KHR_texture_transform.
                    let info = |index: usize| -> Value {
                        let mut v = json!({"index": index});
                        if let Some(t) = m.uv_transform.filter(|t| !t.is_identity()) {
                            v["extensions"] = json!({"KHR_texture_transform": khr_transform(&t)});
                        }
                        v
                    };
                    let use_alpha = m.alpha() != AlphaMode::Opaque;
                    if img.has_color || (use_alpha && img.alpha.is_some()) {
                        // La textura ya lleva el color: el factor queda en blanco.
                        let pbr = &mut value["pbrMetallicRoughness"];
                        pbr["baseColorFactor"] = json!([1.0, 1.0, 1.0, if use_alpha { m.opacity } else { 1.0 }]);
                        let png = match img.color_rgba8().filter(|_| use_alpha) {
                            Some(rgba) => crate::rgba_png(img.size, &rgba),
                            None => crate::rgb_png(img.size, &img.color_rgb8()),
                        };
                        let color = b.texture(&format!("{}_color", m.name), &png);
                        pbr["baseColorTexture"] = info(color);
                    }
                    if let Some(normal) = img.normal_rgb8() {
                        let t = b.texture(&format!("{}_normal", m.name), &crate::rgb_png(img.size, &normal));
                        value["normalTexture"] = info(t);
                    }
                    if let Some(orm) = img.orm_rgb8() {
                        // Una imagen para los dos (glTF lee la oclusión del rojo y
                        // rugosidad y metálico del verde y el azul); ya lleva los factores.
                        let t = b.texture(&format!("{}_orm", m.name), &crate::rgb_png(img.size, &orm));
                        let pbr = &mut value["pbrMetallicRoughness"];
                        if m.metal_rough_map.is_some() {
                            pbr["metallicFactor"] = json!(1.0);
                            pbr["roughnessFactor"] = json!(1.0);
                            pbr["metallicRoughnessTexture"] = info(t);
                        }
                        if m.occlusion_map.is_some() {
                            value["occlusionTexture"] = info(t);
                        }
                    }
                    if let Some((rgb, scale)) = img.emissive_rgb8() {
                        let t = b.texture(&format!("{}_emissive", m.name), &crate::rgb_png(img.size, &rgb));
                        value["emissiveTexture"] = info(t);
                        value["emissiveFactor"] = json!([1.0, 1.0, 1.0]);
                        if scale > 1.0 {
                            value["extensions"] = json!({"KHR_materials_emissive_strength": {"emissiveStrength": scale}});
                        }
                    }
                }
                optics_extensions(&mut value, m, thickness.get(&m.name).copied());
                value
            }
            None => material_json("default", Color::GRAY, 0.0, 0.6, 1.0, None),
        };
        if let Some(src) = bake {
            let maps = &bakes[&src];
            let object = &doc.objects[src].name;
            let [normal, ao, color] = *bake_textures.entry(src).or_insert_with(|| {
                let mut tex = |suffix: &str, rgb: Option<Vec<u8>>| {
                    rgb.map(|rgb| b.texture(&format!("{object}_{suffix}"), &crate::rgb_png(maps.size, &rgb)))
                };
                [tex("normal", maps.normal_rgb8()), tex("ao", maps.ao_rgb8()), tex("color", maps.color_rgb8())]
            });
            let base = value["name"].as_str().unwrap_or("default").to_string();
            value["name"] = json!(format!("{base}_{object}"));
            if let Some(t) = normal {
                value["normalTexture"] = json!({"index": t});
            }
            if let Some(t) = ao {
                value["occlusionTexture"] = json!({"index": t});
            }
            if let Some(t) = color {
                let opacity = name
                    .and_then(|n| doc.material(n))
                    .map_or(1.0, |m| if m.alpha() == AlphaMode::Opaque { 1.0 } else { m.opacity });
                let pbr = &mut value["pbrMetallicRoughness"];
                pbr["baseColorFactor"] = json!([1.0, 1.0, 1.0, opacity]);
                pbr["baseColorTexture"] = json!({"index": t});
            }
        }
        materials.push(value);
        material_index.insert(key, materials.len() - 1);
        materials.len() - 1
    };

    // Una malla glTF por combinación de malla fuente, material por defecto y sombreado:
    // las instancias que coinciden la comparten.
    let mut meshes: Vec<Value> = Vec::new();
    let mut mesh_index: HashMap<MeshKey, usize> = HashMap::new();
    let mut nodes: Vec<Value> = Vec::new();
    let mut node_of: HashMap<usize, usize> = HashMap::new();
    let mut triangles = 0usize;
    let mut instanced = 0usize;

    // Los objetos y, de los que tienen lod, sus niveles (con la malla
    // simplificada y el nombre `<objeto>_LOD<n>`).
    let mut lod_objects: Vec<(modeleasy_geom::EvaluatedObject, usize)> = Vec::new();
    let mut lod_ratios: HashMap<usize, Vec<f64>> = HashMap::new();
    if options.lods != LodExport::None {
        for o in crate::exported(scene) {
            let Some(levels) = modeleasy_geom::lod::object_levels(doc, scene, o.index) else { continue };
            lod_ratios.insert(o.index, levels.iter().map(|l| l.ratio).collect());
            for (k, l) in levels.iter().enumerate() {
                let mut lo = o.clone();
                lo.name = format!("{}_LOD{}", o.name, k + 1);
                lo.mesh = l.mesh.clone();
                // Las formas clave, llevadas al nivel simplificado.
                lo.shapes = o
                    .shapes
                    .as_ref()
                    .map(|s| Arc::new(modeleasy_geom::shape::transfer(s, &o.mesh, &l.mesh)));
                lod_objects.push((lo, k + 1));
            }
        }
    }
    // Pivote de cada objeto (el de su malla original): la malla se desplaza y
    // el nodo lo compensa, así que el objeto no se mueve.
    let pivots: HashMap<usize, glam::DVec3> = crate::exported(scene)
        .map(|o| (o.index, modeleasy_geom::engine::object_pivot(doc, scene, o.index)))
        .collect();
    let shifts: HashMap<usize, [f32; 3]> =
        crate::exported(scene).map(|o| (o.mesh_source, pivots[&o.index].as_vec3().to_array())).collect();
    let shift_of = |source: usize| -> [f32; 3] { shifts.get(&source).copied().unwrap_or_default() };
    // Copias de scatter como instancias (EXT_mesh_gpu_instancing): el objeto
    // se exporta sin ellas y cada scatter da una malla, la del objeto
    // repartido (nivel `COPIES + k`), y un nodo hijo con sus colocaciones.
    // Solo las que siguen intactas y en mallas sin huesos, formas clave, LOD
    // ni bake (esas las deforman, simplifican u hornean enteras).
    let mut copy_sets: HashMap<usize, Vec<&modeleasy_geom::scatter::Copies>> = HashMap::new();
    if !options.inline_copies {
        let mut blocked: HashSet<usize> = HashSet::new();
        for o in crate::exported(scene) {
            if o.skin.is_some() || o.shapes.is_some() || lod_ratios.contains_key(&o.index) || bakes.contains_key(&o.mesh_source) {
                blocked.insert(o.mesh_source);
            }
        }
        for o in crate::exported(scene).filter(|o| !blocked.contains(&o.mesh_source)) {
            let intact: Vec<_> = o.mesh.copies.iter().filter(|c| c.intact(&o.mesh)).collect();
            if !intact.is_empty() {
                copy_sets.entry(o.mesh_source).or_insert(intact);
            }
        }
    }
    let bases: HashMap<usize, Arc<modeleasy_geom::Mesh>> = copy_sets
        .iter()
        .map(|(&source, sets)| {
            let o = crate::exported(scene).find(|o| o.mesh_source == source).expect("objeto");
            let mut drop = vec![false; o.mesh.faces.len()];
            for c in sets {
                drop[c.faces()].fill(true);
            }
            let mut base = (*o.mesh).clone();
            let mut k = drop.iter();
            base.faces.retain(|_| !*k.next().unwrap());
            base.copies.clear();
            base.remove_unused_vertices();
            (source, Arc::new(base))
        })
        .collect();
    let split_objects: HashMap<usize, modeleasy_geom::EvaluatedObject> = crate::exported(scene)
        .filter_map(|o| {
            let base = bases.get(&o.mesh_source)?;
            let mut split = o.clone();
            split.mesh = base.clone();
            Some((o.index, split))
        })
        .collect();
    let copy_objects: Vec<(modeleasy_geom::EvaluatedObject, usize)> = crate::exported(scene)
        .flat_map(|o| {
            copy_sets.get(&o.mesh_source).into_iter().flatten().enumerate().map(move |(k, c)| {
                let mut copy = o.clone();
                copy.name = format!("{}_{}", o.name, c.object);
                copy.mesh = c.source.clone();
                (copy, COPIES + k)
            })
        })
        .collect();
    let exported: Vec<(&modeleasy_geom::EvaluatedObject, usize)> = crate::exported(scene)
        .map(|o| (split_objects.get(&o.index).unwrap_or(o), 0))
        .chain(lod_objects.iter().map(|(o, k)| (o, *k)))
        .chain(copy_objects.iter().map(|(o, k)| (o, *k)))
        .collect();
    // Triangulaciones (una por malla glTF) y, con paleta, el color de cada
    // triángulo de material sin textura.
    let key_of = |o: &modeleasy_geom::EvaluatedObject, level: usize| -> MeshKey {
        (o.mesh_source, o.material.clone(), o.smooth_angle.map(f64::to_bits), level)
    };
    let mut trimeshes: HashMap<MeshKey, TriMesh> = HashMap::new();
    let mut palette = Palette::default();
    let mut tri_cells: HashMap<MeshKey, Vec<Option<PaletteRef>>> = HashMap::new();
    for &(o, level) in &exported {
        let key = key_of(o, level);
        if o.mesh.is_empty() || trimeshes.contains_key(&key) {
            continue;
        }
        // Sin formas clave: el motor las mezcla con los pesos de `mesh.weights`.
        let tm = build_trimesh(o.basis(), o.smooth_angle);
        // Los objetos horneados ya llevan sus texturas: no van a la paleta.
        if options.palette && !bakes.contains_key(&o.mesh_source) {
            let cells = (0..tm.indices.len())
                .map(|t| {
                    let name = tri_material_name(o, tm.tri_material[t]);
                    let m = name.as_deref().and_then(|n| doc.material(n));
                    // Lo que transmite lleva sus extensiones: va con su material.
                    m.is_none_or(|m| m.texture.is_none() && m.transmission == 0.0 && m.ior == 1.5)
                        .then(|| palette.add(tri_colors(&tm, t, m)))
                })
                .collect();
            tri_cells.insert(key.clone(), cells);
        }
        trimeshes.insert(key, tm);
    }
    // Pesos de los huesos de cada malla con esqueleto (los LOD los copian de la suya).
    let mut mesh_skins: HashMap<MeshKey, Arc<modeleasy_geom::skin::Skin>> = HashMap::new();
    for &(o, level) in &exported {
        let (Some(skin), Some(base)) = (&o.skin, scene.objects.iter().find(|e| e.index == o.index)) else { continue };
        let skin = if level == 0 {
            skin.clone()
        } else {
            Arc::new(modeleasy_geom::skin::transfer(&base.mesh, skin, &o.mesh))
        };
        mesh_skins.insert(key_of(o, level), skin);
    }
    let mut palette_texture: Option<usize> = None;
    let mut class_material: HashMap<(u32, u32, u32, String), usize> = HashMap::new();

    let mut lod_nodes: HashMap<usize, (usize, Vec<usize>)> = HashMap::new();
    let mut lod_triangles = 0usize;
    // Nodos con la malla de cada objeto con esqueleto (llevan su skin).
    let mut skin_nodes: HashMap<usize, Vec<usize>> = HashMap::new();
    // Malla con esqueleto de cada objeto: va en la raíz de la escena (glTF
    // ignora la transformación de los padres de una malla con skin y
    // gltf-validator avisa si tiene alguno).
    let mut skinned_mesh: HashMap<usize, usize> = HashMap::new();
    // Nodos con la malla de cada objeto con formas clave (se animan sus pesos).
    let mut morph_nodes: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut shape_count = 0usize;
    // Giro en reposo de cada hueso: su +Y apunta de la cabeza a la punta (la
    // convención de Blender, que así dibuja los huesos donde están).
    let bone_rest: HashMap<usize, Vec<glam::DQuat>> = exported
        .iter()
        .filter(|(o, level)| *level == 0 && doc.skeleton_of(o.index).is_some())
        .map(|(o, _)| (o.index, bone_rest_rotations(doc, o.index)))
        .collect();
    // Giro en reposo del hueso al que va pegado un objeto (su nodo cuelga del
    // del hueso, así que su transformación se expresa en esos ejes).
    let parent_frame = |index: usize| -> glam::DQuat {
        let src = &doc.objects[index];
        let Some(p) = src.parent.as_deref().and_then(|p| doc.object_index(p)) else { return glam::DQuat::IDENTITY };
        let i = src.bone.as_deref().and_then(|b| doc.skeleton_of(p)?.bone_index(b));
        match (i, bone_rest.get(&p)) {
            (Some(i), Some(rest)) => rest[i].inverse(),
            _ => glam::DQuat::IDENTITY,
        }
    };
    // Origen de cada objeto en el espacio de la malla de su padre: el pivote
    // del padre o, si va pegado a un hueso, la cabeza del hueso.
    let parent_origin = |index: usize| -> glam::DVec3 {
        let src = &doc.objects[index];
        let Some(p) = src.parent.as_deref().and_then(|p| doc.object_index(p)) else { return glam::DVec3::ZERO };
        if let (Some(bone), Some(sk)) = (&src.bone, doc.skeleton_of(p)) {
            if let Some(b) = sk.bone(bone) {
                return glam::DVec3::from(b.head);
            }
        }
        pivots.get(&p).copied().unwrap_or_default()
    };
    for &(o, level) in &exported {
        let key = key_of(o, level);
        let mesh_id = match mesh_index.get(&key) {
            Some(id) => {
                instanced += 1;
                Some(*id)
            }
            None if o.mesh.is_empty() => None,
            None => {
                let tm = &trimeshes[&key];
                let cells = tri_cells.get(&key);
                // Agrupa los triángulos por material (o, con paleta, por clase de superficie).
                #[derive(PartialEq)]
                enum Group {
                    Material(Option<u16>),
                    Class((u32, u32, u32, String)),
                }
                let mut groups: Vec<(Group, Vec<usize>)> = Vec::new();
                for (t, m) in tm.tri_material.iter().enumerate() {
                    let group = match cells.and_then(|c| c[t]) {
                        Some(_) => {
                            let name = tri_material_name(o, *m);
                            Group::Class(surface_class(name.as_deref().and_then(|n| doc.material(n))))
                        }
                        None => Group::Material(*m),
                    };
                    match groups.iter_mut().find(|(g, _)| *g == group) {
                        Some((_, list)) => list.push(t),
                        None => groups.push((group, vec![t])),
                    }
                }
                let mut primitives = Vec::new();
                let bake = bakes.contains_key(&o.mesh_source).then_some(o.mesh_source);
                // Normales de cada esquina en cada forma clave entera (morph targets).
                let shape_normals: Vec<Vec<Vec<glam::DVec3>>> = o.shapes.as_ref().map_or(Vec::new(), |s| {
                    (0..s.names.len())
                        .map(|k| {
                            let mut w = vec![0.0; s.names.len()];
                            w[k] = 1.0;
                            modeleasy_geom::trimesh::corner_normals(&s.morph(&w), o.smooth_angle)
                        })
                        .collect()
                });
                // Tangentes de cada forma clave entera, si algún grupo lleva mapa de
                // normales (se calculan la primera vez que hacen falta).
                let mut shape_tangents: Option<Vec<Vec<[f32; 4]>>> = None;
                // Con el color horneado, el color por vértice ya va en la textura.
                let vertex_colors = bake.is_none_or(|src| bakes[&src].color.is_none());
                for (group, tris) in groups {
                    let paletted = matches!(group, Group::Class(_));
                    let material = match &group {
                        Group::Material(m) => {
                            let name = tri_material_name(o, *m);
                            material_for(name.as_deref(), bake, &mut materials, &mut b)
                        }
                        Group::Class(class) => match class_material.get(class) {
                            Some(i) => *i,
                            None => {
                                let tex = *palette_texture
                                    .get_or_insert_with(|| b.texture("paleta", &palette.png()));
                                let (metallic, roughness, opacity) = (
                                    f32::from_bits(class.0),
                                    f32::from_bits(class.1),
                                    f32::from_bits(class.2),
                                );
                                let emissive = (!class.3.is_empty())
                                    .then(|| Color::from_hex(&class.3).ok())
                                    .flatten();
                                let mut value = material_json(
                                    &format!("paleta{}", if class_material.is_empty() { String::new() } else { format!("_{}", class_material.len()) }),
                                    Color([1.0; 3]),
                                    metallic,
                                    roughness,
                                    opacity,
                                    emissive,
                                );
                                value["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index": tex});
                                materials.push(value);
                                class_material.insert(class.clone(), materials.len() - 1);
                                materials.len() - 1
                            }
                        },
                    };
                    // Con mapa de normales, las tangentes MikkTSpace con las que se hornea.
                    let tan = materials[material].get("normalTexture").map(|_| modeleasy_geom::trimesh::tangents(tm));
                    let mut tangents_out: Vec<[f32; 4]> = Vec::new();
                    // Con paleta, cada esquina lleva la UV de su celda (los vértices
                    // se separan por celda y esquina) y la UV original va aparte.
                    let keep_uv = paletted && o.mesh.has_uv();
                    let skin = mesh_skins.get(&key);
                    let (mut joints, mut weights) = (Vec::new(), Vec::new());
                    if tan.is_some() && shape_tangents.is_none() {
                        if let Some(shapes) = &o.shapes {
                            shape_tangents = Some(
                                (0..shapes.names.len())
                                    .map(|k| {
                                        let mut morphed = tm.clone();
                                        for v in 0..tm.positions.len() {
                                            let d = shapes.deltas[k][tm.source[v] as usize].as_vec3();
                                            morphed.positions[v] = (glam::Vec3::from(tm.positions[v]) + d).to_array();
                                            let (f, c) = tm.corner[v];
                                            morphed.normals[v] = shape_normals[k][f as usize][c as usize].as_vec3().to_array();
                                        }
                                        modeleasy_geom::trimesh::tangents(&morphed)
                                    })
                                    .collect(),
                            );
                        }
                    }
                    let shape_tan = shape_tangents.as_ref().filter(|_| tan.is_some());
                    // Por forma clave: desplazamiento y cambio de normal (y de
                    // tangente, con mapa de normales) de cada vértice.
                    type Target = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 3]>);
                    let mut targets: Vec<Target> = vec![Default::default(); shape_normals.len()];
                    let mut remap: HashMap<(u32, usize, usize), u32> = HashMap::new();
                    // Las copias van en el espacio del objeto repartido (su nodo compensa el pivote).
                    let shift = if level >= COPIES { [0.0; 3] } else { shift_of(o.mesh_source) };
                    let (mut pos, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
                    let (mut uvs, mut uvs1, mut colors) = (Vec::new(), Vec::new(), Vec::new());
                    // Las máscaras van como atributos propios (_NOMBRE), un número por vértice.
                    let mask_names = if tm.masks.is_empty() { &[][..] } else { &o.basis().mask_names[..] };
                    let mut masks: Vec<Vec<[f32; 1]>> = vec![Vec::new(); mask_names.len()];
                    for &t in &tris {
                        let cell = if paletted { cells.and_then(|c| c[t]) } else { None };
                        for (k, v) in tm.indices[t].into_iter().enumerate() {
                            let corner = cell.map_or((usize::MAX, 0), |r| match palette.cells[r.cell] {
                                Cell::Flat(_) => (r.cell, 0),
                                Cell::Ramp(_) => (r.cell, k),
                            });
                            let new = *remap.entry((v, corner.0, corner.1)).or_insert_with(|| {
                                let p = tm.positions[v as usize];
                                pos.push([p[0] - shift[0], p[1] - shift[1], p[2] - shift[2]]);
                                if let Some(skin) = skin {
                                    let src = tm.source[v as usize] as usize;
                                    let (mut j, mut w) = (skin.joints[src], skin.weights[src]);
                                    if options.four_joints && w[4..].iter().any(|x| *x > 0.0) {
                                        // Los 4 que más pesan (ya van de mayor a menor), normalizados.
                                        let total: f32 = w[..4].iter().sum();
                                        for k in 0..8 {
                                            w[k] = if k < 4 { w[k] / total.max(1e-12) } else { 0.0 };
                                            j[k] = if k < 4 { j[k] } else { 0 };
                                        }
                                    }
                                    joints.push(j);
                                    weights.push(w);
                                }
                                nrm.push(tm.normals[v as usize]);
                                for (k, m) in masks.iter_mut().enumerate() {
                                    m.push([tm.masks[v as usize][k]]);
                                }
                                if let Some(shapes) = &o.shapes {
                                    let src = tm.source[v as usize] as usize;
                                    let (f, c) = tm.corner[v as usize];
                                    let n0 = glam::Vec3::from(tm.normals[v as usize]);
                                    for (k, (dp, dn, dt)) in targets.iter_mut().enumerate() {
                                        dp.push(shapes.deltas[k][src].as_vec3().to_array());
                                        let n = shape_normals[k][f as usize][c as usize].as_vec3();
                                        dn.push((n - n0).to_array());
                                        if let (Some(st), Some(t0)) = (shape_tan, &tan) {
                                            let (a, b) = (st[k][v as usize], t0[v as usize]);
                                            dt.push([a[0] - b[0], a[1] - b[1], a[2] - b[2]]);
                                        }
                                    }
                                }
                                if let Some(t) = &tan {
                                    tangents_out.push(t[v as usize]);
                                }
                                // glTF pone el origen de la UV arriba a la izquierda.
                                let [u, w] = tm.uvs[v as usize];
                                match cell {
                                    Some(r) => {
                                        uvs.push(palette.uv(r, k));
                                        if keep_uv {
                                            uvs1.push([u, 1.0 - w]);
                                        }
                                    }
                                    None => {
                                        uvs.push([u, 1.0 - w]);
                                        if let Some(c) = tm.colors.get(v as usize).filter(|_| vertex_colors) {
                                            colors.push(*c);
                                        }
                                    }
                                }
                                (pos.len() - 1) as u32
                            });
                            idx.push(new);
                        }
                    }
                    if level == 0 || level >= COPIES {
                        triangles += tris.len();
                    } else {
                        lod_triangles += tris.len();
                    }
                    let p = b.vec3(&pos, true);
                    let n = b.vec3(&nrm, false);
                    let uv = b.floats(&uvs, "VEC2");
                    let mut attributes = json!({"POSITION": p, "NORMAL": n, "TEXCOORD_0": uv});
                    if !uvs1.is_empty() {
                        attributes["TEXCOORD_1"] = json!(b.floats(&uvs1, "VEC2"));
                    }
                    if !colors.is_empty() {
                        attributes["COLOR_0"] = json!(b.floats(&colors, "VEC4"));
                    }
                    for (name, values) in mask_names.iter().zip(&masks) {
                        attributes[mask_attribute(name)] = json!(b.floats(values, "SCALAR"));
                    }
                    if !tangents_out.is_empty() {
                        attributes["TANGENT"] = json!(b.floats(&tangents_out, "VEC4"));
                    }
                    if !joints.is_empty() {
                        let half = |k: usize| -> (Vec<[u16; 4]>, Vec<[f32; 4]>) {
                            let j = joints.iter().map(|j: &[u16; 8]| std::array::from_fn(|i| j[4 * k + i])).collect();
                            let w = weights.iter().map(|w: &[f32; 8]| std::array::from_fn(|i| w[4 * k + i])).collect();
                            (j, w)
                        };
                        let (j0, w0) = half(0);
                        attributes["JOINTS_0"] = json!(b.joints(&j0));
                        attributes["WEIGHTS_0"] = json!(b.floats(&w0, "VEC4"));
                        let (j1, w1) = half(1);
                        if w1.iter().flatten().any(|x| *x > 0.0) {
                            attributes["JOINTS_1"] = json!(b.joints(&j1));
                            attributes["WEIGHTS_1"] = json!(b.floats(&w1, "VEC4"));
                        }
                    }
                    let i = b.indices(&idx);
                    let mut primitive = json!({
                        "attributes": attributes,
                        "indices": i,
                        "material": material
                    });
                    if !targets.is_empty() {
                        let targets: Vec<Value> = targets
                            .iter()
                            .map(|(dp, dn, dt)| {
                                let mut target = json!({"POSITION": b.vec3(dp, true), "NORMAL": b.vec3(dn, false)});
                                if !dt.is_empty() {
                                    target["TANGENT"] = json!(b.vec3(dt, false));
                                }
                                target
                            })
                            .collect();
                        primitive["targets"] = json!(targets);
                    }
                    primitives.push(primitive);
                }
                let src_name = &doc.objects[o.mesh_source].name;
                let name = match level {
                    0 => src_name.clone(),
                    COPIES.. => format!("{src_name}_{}", copy_sets[&o.mesh_source][level - COPIES].object),
                    _ => format!("{src_name}_LOD{level}"),
                };
                let mut mesh = json!({"name": name, "primitives": primitives});
                if let Some(s) = &o.shapes {
                    mesh["weights"] = json!(s.weights);
                    mesh["extras"] = json!({"targetNames": s.names});
                    shape_count += s.names.len();
                }
                meshes.push(mesh);
                mesh_index.insert(key, meshes.len() - 1);
                Some(meshes.len() - 1)
            }
        };

        if level >= COPIES {
            // Su nodo va debajo del del objeto (se crea después).
            continue;
        }
        if level > 0 {
            // Nivel de detalle: un nodo sin transformación (ocupa el sitio del LOD0).
            let mut node = json!({"name": o.name});
            if let Some(m) = mesh_id {
                node["mesh"] = json!(m);
            }
            nodes.push(node);
            if let Some(entry) = lod_nodes.get_mut(&o.index) {
                entry.1.push(nodes.len() - 1);
            }
            if o.skin.is_some() {
                skin_nodes.entry(o.index).or_default().push(nodes.len() - 1);
            }
            if o.shapes.is_some() && mesh_id.is_some() {
                morph_nodes.entry(o.index).or_default().push(nodes.len() - 1);
            }
            continue;
        }
        let src = &doc.objects[o.index];
        let mut node = json!({"name": o.name});
        // Con pivote, el origen del nodo es el punto del pivote; y el de un
        // hijo, relativo al pivote de su padre.
        let pivot = pivots.get(&o.index).copied().unwrap_or_default();
        let parent_pivot = parent_origin(o.index);
        let frame = parent_frame(o.index);
        let translation = if pivot == glam::DVec3::ZERO && parent_pivot == glam::DVec3::ZERO {
            src.position
        } else {
            (src.local_matrix().transform_point3(pivot) - parent_pivot).to_array()
        };
        let translation = (frame * glam::DVec3::from(translation)).to_array();
        if translation.iter().any(|x| x.abs() > 1e-12) {
            node["translation"] = json!(translation);
        }
        if src.rotation != [0.0; 3] || frame != glam::DQuat::IDENTITY {
            let q = frame * euler_quat(src.rotation);
            node["rotation"] = json!([q.x, q.y, q.z, q.w]);
        }
        if src.scale != [1.0; 3] {
            node["scale"] = json!(src.scale);
        }
        match mesh_id {
            // Con LOD, la malla va en un hijo `<objeto>_LOD0` junto a los
            // demás niveles; el nodo del objeto guarda la transformación y los hijos.
            Some(m) if lod_ratios.contains_key(&o.index) => {
                nodes.push(json!({"name": format!("{}_LOD0", o.name), "mesh": m}));
                let lod0 = nodes.len() - 1;
                node["children"] = json!([lod0]);
                lod_nodes.insert(o.index, (lod0, Vec::new()));
                if o.skin.is_some() {
                    skin_nodes.entry(o.index).or_default().push(lod0);
                }
                if o.shapes.is_some() {
                    morph_nodes.entry(o.index).or_default().push(lod0);
                }
            }
            // Con esqueleto, el nodo del objeto hace de armadura (los huesos
            // cuelgan de él) y la malla va aparte, en la raíz.
            Some(m) if o.skin.is_some() => {
                nodes.push(json!({"name": format!("{}_malla", o.name), "mesh": m}));
                let child = nodes.len() - 1;
                skinned_mesh.insert(o.index, child);
                skin_nodes.entry(o.index).or_default().push(child);
                if o.shapes.is_some() {
                    morph_nodes.entry(o.index).or_default().push(child);
                }
            }
            Some(m) => node["mesh"] = json!(m),
            None => {}
        }
        let own_mesh = node.get("mesh").is_some();
        nodes.push(node);
        node_of.insert(o.index, nodes.len() - 1);
        if o.shapes.is_some() && own_mesh {
            morph_nodes.entry(o.index).or_default().push(nodes.len() - 1);
        }
    }
    // Las copias: un nodo hijo del objeto con la malla repartida y la
    // colocación de cada copia (en el espacio de la malla, así que deshace el
    // pivote). Los objetos con la misma malla comparten las colocaciones.
    let mut placements: HashMap<(usize, usize), Value> = HashMap::new();
    let mut copy_count = 0usize;
    for (o, level) in exported.iter().filter(|(_, level)| *level >= COPIES) {
        let set = copy_sets[&o.mesh_source][level - COPIES];
        let attributes = placements
            .entry((o.mesh_source, *level))
            .or_insert_with(|| {
                let (mut t, mut r, mut s) = (Vec::new(), Vec::new(), Vec::new());
                for m in &set.matrices {
                    let (scale, rot, pos) = m.to_scale_rotation_translation();
                    t.push(pos.as_vec3().to_array());
                    r.push(rot.normalize().as_quat().to_array());
                    s.push(scale.as_vec3().to_array());
                }
                json!({"TRANSLATION": b.floats(&t, "VEC3"), "ROTATION": b.floats(&r, "VEC4"), "SCALE": b.floats(&s, "VEC3")})
            })
            .clone();
        let Some(&mesh) = mesh_index.get(&key_of(o, *level)) else { continue };
        let mut node = json!({"name": o.name, "mesh": mesh,
            "extensions": {"EXT_mesh_gpu_instancing": {"attributes": attributes}}});
        let shift = shift_of(o.mesh_source);
        if shift.iter().any(|x| x.abs() > 0.0) {
            node["translation"] = json!(shift.map(|x| -x));
        }
        nodes.push(node);
        let child = nodes.len() - 1;
        let parent = node_of[&o.index];
        let children = nodes[parent].as_object_mut().unwrap().entry("children").or_insert_with(|| json!([]));
        children.as_array_mut().unwrap().push(json!(child));
        copy_count += set.matrices.len();
    }
    for (index, (lod0, levels)) in &lod_nodes {
        match options.lods {
            LodExport::Msft => {
                // Umbrales de pantalla de cada nivel (fracción de la altura de la vista).
                let ratios = &lod_ratios[index];
                let mut coverage = vec![0.5];
                coverage.extend(ratios.iter().take(ratios.len().saturating_sub(1)).map(|r| 0.5 * r));
                coverage.push(0.0);
                nodes[*lod0]["extensions"] = json!({"MSFT_lod": {"ids": levels}});
                nodes[*lod0]["extras"] = json!({"MSFT_screencoverage": coverage});
            }
            LodExport::Nodes => {
                let parent = node_of[index];
                let children = nodes[parent]["children"].as_array_mut().expect("hijos");
                children.extend(levels.iter().map(|n| json!(n)));
            }
            LodExport::None => {}
        }
    }

    // Esqueletos: un nodo por hueso (en la cabeza, con +Y hacia la punta) bajo
    // el nodo del objeto, y un skin con las matrices inversas de reposo.
    let mut skins: Vec<Value> = Vec::new();
    let mut joint_nodes: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut bone_count = 0usize;
    for &(o, level) in &exported {
        let (0, Some(sk), Some(mesh_nodes)) = (level, doc.skeleton_of(o.index), skin_nodes.get(&o.index)) else {
            continue;
        };
        let pivot = pivots.get(&o.index).copied().unwrap_or_default();
        // Con los segmentos de giro, que deforman en lugar de su hueso.
        let sk = sk.rig();
        let parents = sk.parents();
        let rest = &bone_rest[&o.index];
        let first = nodes.len();
        for (i, b) in sk.bones.iter().enumerate() {
            let origin = parents[i].map_or(pivot, |p| glam::DVec3::from(sk.bones[p].head));
            let parent_rot = parents[i].map_or(glam::DQuat::IDENTITY, |p| rest[p]).inverse();
            let mut node = json!({"name": b.name});
            let t = parent_rot * (glam::DVec3::from(b.head) - origin);
            if t.length() > 1e-12 {
                node["translation"] = json!(t.to_array());
            }
            let q = parent_rot * rest[i];
            if !q.abs_diff_eq(glam::DQuat::IDENTITY, 1e-12) {
                node["rotation"] = json!([q.x, q.y, q.z, q.w]);
            }
            nodes.push(node);
        }
        let ids: Vec<usize> = (first..first + sk.bones.len()).collect();
        for (i, parent) in parents.iter().enumerate() {
            let holder = parent.map_or(node_of[&o.index], |p| ids[p]);
            let children = nodes[holder].as_object_mut().unwrap().entry("children").or_insert_with(|| json!([]));
            children.as_array_mut().unwrap().push(json!(ids[i]));
        }
        let inverse: Vec<[f32; 16]> = sk
            .bones
            .iter()
            .zip(rest)
            .map(|(b, r)| {
                let bind = glam::DMat4::from_rotation_translation(*r, glam::DVec3::from(b.head) - pivot);
                bind.inverse().as_mat4().to_cols_array()
            })
            .collect();
        let ibm = b.plain(&inverse, "MAT4", false);
        skins.push(json!({"name": o.name, "joints": ids, "inverseBindMatrices": ibm}));
        for &n in mesh_nodes {
            nodes[n]["skin"] = json!(skins.len() - 1);
        }
        bone_count += sk.bones.len();
        joint_nodes.insert(o.index, ids);
    }

    // Colisiones: hijos del objeto con las envolventes (o la malla), con los
    // nombres que reconoce el motor elegido y `extras.collision`.
    let mut collision_meshes: HashMap<(usize, usize), usize> = HashMap::new();
    let mut collision_material: Option<usize> = None;
    let mut collision_parts = 0usize;
    if options.collision != CollisionExport::None {
        for &(o, level) in &exported {
            if level > 0 {
                continue;
            }
            let Some(shapes) = modeleasy_geom::collision::object_shapes(doc, scene, o.index) else { continue };
            for (i, part) in shapes.parts.iter().enumerate() {
                let material = *collision_material.get_or_insert_with(|| {
                    let mut m = material_json("colision", Color([0.2, 0.85, 0.35]), 0.0, 1.0, 0.35, None);
                    m["doubleSided"] = json!(true);
                    materials.push(m);
                    materials.len() - 1
                });
                let mesh = *collision_meshes.entry((o.mesh_source, i)).or_insert_with(|| {
                    let tm = build_trimesh(part, None);
                    let shift = shift_of(o.mesh_source);
                    let shifted: Vec<[f32; 3]> =
                        tm.positions.iter().map(|p| [p[0] - shift[0], p[1] - shift[1], p[2] - shift[2]]).collect();
                    let p = b.vec3(&shifted, true);
                    let n = b.vec3(&tm.normals, false);
                    let idx: Vec<u32> = tm.indices.iter().flatten().copied().collect();
                    let i_acc = b.indices(&idx);
                    let name = format!("{}_col{i}", doc.objects[o.mesh_source].name);
                    meshes.push(json!({"name": name, "primitives": [{
                        "attributes": {"POSITION": p, "NORMAL": n}, "indices": i_acc, "material": material
                    }]}));
                    meshes.len() - 1
                });
                let convex = shapes.shape != modeleasy_core::CollisionShape::Mesh;
                let name = match options.collision {
                    CollisionExport::Godot if convex => format!("{}_col{i}-convcolonly", o.name),
                    CollisionExport::Godot => format!("{}_col{i}-colonly", o.name),
                    CollisionExport::Unreal if shapes.shape == modeleasy_core::CollisionShape::Box => {
                        format!("UBX_{}_{i:02}", o.name)
                    }
                    CollisionExport::Unreal if convex => format!("UCX_{}_{i:02}", o.name),
                    _ => format!("{}_col{i}", o.name),
                };
                nodes.push(json!({"name": name, "mesh": mesh, "extras": {"collision": shapes.shape.name()}}));
                let child = nodes.len() - 1;
                let parent = node_of[&o.index];
                let children = nodes[parent].as_object_mut().unwrap().entry("children").or_insert_with(|| json!([]));
                children.as_array_mut().unwrap().push(json!(child));
                collision_parts += 1;
            }
        }
    }

    let mut roots = Vec::new();
    for &(o, level) in &exported {
        if level > 0 {
            continue;
        }
        let node = node_of[&o.index];
        match doc.objects[o.index].parent.as_deref().and_then(|p| doc.object_index(p)) {
            Some(parent) => {
                // Pegado a un hueso: hijo del nodo de ese hueso.
                let bone = doc.objects[o.index].bone.as_deref().and_then(|b| {
                    let i = doc.skeleton_of(parent)?.bone_index(b)?;
                    Some(joint_nodes.get(&parent)?[i])
                });
                let pn = bone.unwrap_or(node_of[&parent]);
                let children = nodes[pn]
                    .as_object_mut()
                    .unwrap()
                    .entry("children")
                    .or_insert_with(|| json!([]));
                children.as_array_mut().unwrap().push(json!(node));
            }
            None => roots.push(node),
        }
        roots.extend(skinned_mesh.get(&o.index));
    }

    let frames = Frames { pivots: &pivots, bone_rest: &bone_rest, parent_origin: &parent_origin, parent_frame: &parent_frame };
    let targets = Targets { joints: &joint_nodes, morphs: &morph_nodes };
    let animations = write_animations(doc, &mut b, &node_of, &targets, &frames, options.loop_suffix);

    // Cámaras guardadas: nodos en la raíz que miran por su -Z con +Y arriba.
    let mut cameras = Vec::new();
    if !options.skip_cameras {
        for c in &doc.cameras {
            let forward = c.forward();
            let right = forward.cross(c.up()).normalize();
            let up = right.cross(forward);
            let q = glam::DQuat::from_mat3(&glam::DMat3::from_cols(right, up, -forward));
            let mut perspective = json!({"yfov": c.fov.to_radians(), "znear": 0.01});
            if c.aspect != 1.0 {
                perspective["aspectRatio"] = json!(c.aspect);
            }
            cameras.push(json!({"name": c.name, "type": "perspective", "perspective": perspective}));
            nodes.push(json!({"name": c.name, "camera": cameras.len() - 1,
                "translation": c.position, "rotation": [q.x, q.y, q.z, q.w]}));
            roots.push(nodes.len() - 1);
        }
    }

    // La luz dominante del entorno como luz direccional (alumbra por su -Z)
    // con su irradiancia en las unidades del cielo normalizado, como la toma
    // three.js. Un entorno que no se puede leer se queda sin luz (evaluate ya lo avisa).
    let mut lights = Vec::new();
    if !options.skip_lights {
        if let Some(sun) = modeleasy_geom::environment::scene_light(doc).ok().flatten().and_then(|l| l.sun()) {
            let peak = sun.color.iter().copied().fold(1e-6f32, f32::max);
            let q = glam::DQuat::from_rotation_arc(-glam::DVec3::Z, -sun.dir.as_dvec3().normalize());
            lights.push(json!({"name": "sol", "type": "directional",
                "color": sun.color.map(|c| c / peak), "intensity": std::f32::consts::PI * peak}));
            nodes.push(json!({"name": "sol", "rotation": [q.x, q.y, q.z, q.w],
                "extensions": {"KHR_lights_punctual": {"light": 0}}}));
            roots.push(nodes.len() - 1);
        }
    }

    while !b.bin.len().is_multiple_of(4) {
        b.bin.push(0);
    }
    let mut gltf = json!({
        "asset": {"version": "2.0", "generator": concat!("ModelEasy ", env!("CARGO_PKG_VERSION"))},
        "scene": 0,
        "scenes": [{"name": doc.name, "nodes": roots}],
        "nodes": nodes,
    });
    let mut used = Vec::new();
    if options.lods == LodExport::Msft && !lod_nodes.is_empty() {
        used.push("MSFT_lod");
    }
    let text = serde_json::to_string(&materials).unwrap_or_default();
    for ext in [
        "KHR_texture_transform",
        "KHR_materials_emissive_strength",
        "KHR_materials_transmission",
        "KHR_materials_ior",
        "KHR_materials_volume",
    ] {
        if text.contains(ext) {
            used.push(ext);
        }
    }
    // Requerida: quien no la lea vería una sola copia en el origen del objeto.
    let required: Vec<&str> = if copy_count > 0 { vec!["EXT_mesh_gpu_instancing"] } else { Vec::new() };
    used.extend(&required);
    if !lights.is_empty() {
        used.push("KHR_lights_punctual");
        gltf["extensions"] = json!({"KHR_lights_punctual": {"lights": lights}});
    }
    if !used.is_empty() {
        gltf["extensionsUsed"] = json!(used);
    }
    if !required.is_empty() {
        gltf["extensionsRequired"] = json!(required);
    }
    if !cameras.is_empty() {
        gltf["cameras"] = json!(cameras);
    }
    if !skins.is_empty() {
        gltf["skins"] = json!(skins);
    }
    if !animations.is_empty() {
        gltf["animations"] = json!(animations);
    }
    if !meshes.is_empty() {
        gltf["meshes"] = json!(meshes);
        gltf["materials"] = json!(materials);
        gltf["accessors"] = json!(b.accessors);
        gltf["bufferViews"] = json!(b.views);
        gltf["buffers"] = json!([{"byteLength": b.bin.len()}]);
        if !b.textures.is_empty() {
            gltf["images"] = json!(b.images);
            gltf["textures"] = json!(b.textures);
            // 10497 = REPEAT, 9729 = LINEAR, 9987 = LINEAR_MIPMAP_LINEAR. La paleta
            // también es bilineal: las celdas lisas se leen en su centro y los
            // degradados necesitan la mezcla.
            gltf["samplers"] = json!([
                {"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}
            ]);
        }
    }

    let mut json_bytes = serde_json::to_vec(&gltf).map_err(|e| e.to_string())?;
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let has_bin = !b.bin.is_empty();
    let total = 12 + 8 + json_bytes.len() + if has_bin { 8 + b.bin.len() } else { 0 };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    if has_bin {
        out.extend_from_slice(&(b.bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&b.bin);
    }
    let mut summary = format!(
        "{} nodos, {} mallas ({} reutilizadas por instancias), {} triángulos, {} materiales",
        nodes_len(&gltf),
        meshes.len(),
        instanced,
        triangles,
        materials.len()
    );
    if !b.images.is_empty() {
        summary += &format!(", {} texturas", b.images.len());
    }
    if !cameras.is_empty() {
        summary += &format!(", {} cámara(s)", cameras.len());
    }
    if !lights.is_empty() {
        summary += ", el sol del entorno (KHR_lights_punctual)";
    }
    if !skins.is_empty() {
        summary += &format!(", {} esqueleto(s) con {bone_count} huesos", skins.len());
    }
    if shape_count > 0 {
        summary += &format!(", {shape_count} forma(s) clave (morph targets)");
    }
    if !animations.is_empty() {
        let names: Vec<&str> = animations.iter().filter_map(|a| a["name"].as_str()).collect();
        summary += &format!(", animaciones: {}", names.join(", "));
    }
    if collision_parts > 0 {
        summary += &format!(
            ", {collision_parts} pieza(s) de colisión ({})",
            match options.collision {
                CollisionExport::Godot => "nombres de Godot",
                CollisionExport::Unreal => "nombres de Unreal",
                _ => "_colN con extras",
            }
        );
    }
    if !lod_nodes.is_empty() {
        summary += &format!(
            ", LOD en {} objeto(s): {} triángulos más ({})",
            lod_nodes.len(),
            lod_triangles,
            match options.lods {
                LodExport::Msft => "MSFT_lod",
                _ => "nodos _LODn",
            }
        );
    }
    if copy_count > 0 {
        summary += &format!(", {copy_count} copias de scatter como instancias (EXT_mesh_gpu_instancing)");
    }
    if palette_texture.is_some() {
        summary += &format!(", paleta de {} colores", palette.flat.len());
        if palette.ramps > 0 {
            summary += &format!(" y {} degradados", palette.ramps);
        }
    }
    Ok((out, summary))
}

/// Las animaciones de la escena como animaciones glTF sobre los nodos de los
/// objetos y de los huesos. Las curvas suaves y las rotaciones (en grados de
/// Euler, que pueden dar varias vueltas) se muestrean y se quedan las
/// muestras necesarias para que la interpolación lineal del motor las siga.
/// Giro en reposo de cada hueso de un objeto: sus ejes (`Bone::frame`, +Y de
/// la cabeza a la punta). Un hueso sin `roll` con escala no uniforme en alguna
/// animación se queda sin giro (glTF escala en los ejes del nodo, y la escala
/// de esos huesos va en los del objeto); con `roll` sus claves ya van en sus ejes.
/// Son los huesos de `Skeleton::rig`: los segmentos de giro, con los de su hueso.
fn bone_rest_rotations(doc: &Document, index: usize) -> Vec<glam::DQuat> {
    let o = &doc.objects[index];
    let Some(sk) = doc.skeleton_of(index) else { return Vec::new() };
    let mut rest: Vec<glam::DQuat> = sk.bones
        .iter()
        .map(|b| {
            let stretched = b.roll.is_none()
                && doc.animations.iter().flat_map(|a| a.all_tracks()).any(|t| {
                    t.object == o.name
                        && t.bone.as_deref() == Some(b.name.as_str())
                        && t.scale.iter().any(|k| (k.1[0] - k.1[1]).abs() > 1e-9 || (k.1[0] - k.1[2]).abs() > 1e-9)
                });
            if stretched {
                glam::DQuat::IDENTITY
            } else {
                b.frame()
            }
        })
        .collect();
    let twists: Vec<glam::DQuat> = sk.twist_segments().iter().map(|t| rest[t.bone]).collect();
    rest.extend(twists);
    rest
}

/// Ejes y orígenes de los nodos (pivotes, huesos) para escribir las animaciones.
struct Frames<'a> {
    pivots: &'a HashMap<usize, glam::DVec3>,
    bone_rest: &'a HashMap<usize, Vec<glam::DQuat>>,
    parent_origin: &'a dyn Fn(usize) -> glam::DVec3,
    parent_frame: &'a dyn Fn(usize) -> glam::DQuat,
}

/// Nodos que animan las pistas además de los de los objetos: los de los
/// huesos y los que llevan la malla con formas clave (sus pesos).
struct Targets<'a> {
    joints: &'a HashMap<usize, Vec<usize>>,
    morphs: &'a HashMap<usize, Vec<usize>>,
}

fn write_animations(
    doc: &Document,
    b: &mut Builder,
    node_of: &HashMap<usize, usize>,
    targets: &Targets,
    frames: &Frames,
    loop_suffix: bool,
) -> Vec<Value> {
    let pivots = frames.pivots;
    use modeleasy_core::Channel;
    use modeleasy_geom::anim::sample_curve;
    let mut out = Vec::new();
    for anim in &doc.animations {
        let mut channels = Vec::new();
        let mut samplers = Vec::new();
        let mut push = |b: &mut Builder, node: usize, path: &str, step: bool, times: Vec<f64>, values: Vec<Vec<f32>>| {
            if times.is_empty() {
                return;
            }
            let input = b.plain(&times.iter().map(|t| [*t as f32]).collect::<Vec<_>>(), "SCALAR", true);
            let output = if path == "weights" {
                b.plain(&values.iter().flatten().map(|w| [*w]).collect::<Vec<_>>(), "SCALAR", false)
            } else if path == "rotation" {
                b.plain(&values.iter().map(|v| [v[0], v[1], v[2], v[3]]).collect::<Vec<_>>(), "VEC4", false)
            } else {
                b.plain(&values.iter().map(|v| [v[0], v[1], v[2]]).collect::<Vec<_>>(), "VEC3", false)
            };
            samplers.push(json!({"input": input, "output": output,
                "interpolation": if step { "STEP" } else { "LINEAR" }}));
            channels.push(json!({"sampler": samplers.len() - 1, "target": {"node": node, "path": path}}));
        };
        // Huesos que mueven las restricciones (o tienen límites) y los
        // segmentos de giro en los objetos que anima: su giro va horneado (los
        // segmentos van detrás en `rig`). Si miran a otros objetos, también
        // cuando se mueven ellos.
        let mut ik_bones: HashMap<usize, Vec<usize>> = HashMap::new();
        for (index, o) in doc.objects.iter().enumerate() {
            let Some(sk) = doc.skeleton_of(index) else { continue };
            let watches = sk.constraints.iter().any(|c| c.object_ref().is_some());
            let animated = anim.all_tracks().any(|t| {
                (t.object == o.name && (t.bone.is_some() || !t.constraints.is_empty())) || (watches && t.object != o.name)
            });
            if !targets.joints.contains_key(&index) || !animated {
                continue;
            }
            let mut bones: Vec<usize> = sk.constrained_bones();
            bones.extend((0..sk.bones.len()).filter(|&b| sk.bones[b].limits.is_some()));
            bones.sort_unstable();
            bones.dedup();
            bones.extend(sk.bones.len()..sk.rig().bones.len());
            if !bones.is_empty() {
                ik_bones.insert(index, bones);
            }
        }
        for track in anim.all_tracks() {
            let Some(index) = doc.object_index(&track.object) else { continue };
            let step = track.interpolation == modeleasy_core::Interp::Step;
            // Pesos de las formas clave: todos los de la malla en cada clave
            // (las formas sin claves, con su peso en reposo).
            if let Some(nodes) = targets.morphs.get(&index).filter(|_| !track.shapes.is_empty()) {
                let keys = doc.shape_keys_of(index);
                let mut times: Vec<f64> = track.shapes.values().flatten().map(|k| k.0).collect();
                times.sort_by(f64::total_cmp);
                times.dedup();
                let value = |t: f64| -> Vec<f64> {
                    keys.iter().map(|k| track.shape_weight(&k.name, t, false).unwrap_or(k.weight)).collect()
                };
                // Lineal y a saltos: las claves bastan; suave, muestreada.
                let (times, values) = if track.interpolation == modeleasy_core::Interp::Smooth {
                    modeleasy_geom::anim::sample_curve_n(&times, ANIMATION_FPS, 1e-4, value)
                } else {
                    let values = times.iter().map(|&t| value(t)).collect();
                    (times, values)
                };
                let values: Vec<Vec<f32>> = values.iter().map(|v| v.iter().map(|x| *x as f32).collect()).collect();
                for &node in nodes {
                    push(b, node, "weights", step, times.clone(), values.clone());
                }
            }
            let times_of = |channels: &[Channel]| -> Vec<f64> {
                let mut t: Vec<f64> = channels.iter().flat_map(|c| track.keys(*c).iter().map(|k| k.0)).collect();
                t.sort_by(f64::total_cmp);
                t.dedup();
                t
            };
            // Valor del nodo en `t`: traslación, rotación (cuaternión) y escala.
            type Trs = ([f64; 3], [f64; 4], [f64; 3]);
            let (node, trs): (usize, Box<dyn Fn(f64) -> Trs>) = match &track.bone {
                None => {
                    let Some(&node) = node_of.get(&index) else { continue };
                    let pivot = pivots.get(&index).copied().unwrap_or_default();
                    let origin = (frames.parent_origin)(index);
                    let frame = (frames.parent_frame)(index);
                    (
                        node,
                        Box::new(move |t| {
                            let [p, r, s] = modeleasy_geom::anim::object_trs(doc, index, Some(anim), t);
                            let local = modeleasy_core::trs_matrix(p, r, s);
                            let q = frame * euler_quat(r);
                            ((frame * (local.transform_point3(pivot) - origin)).to_array(), [q.x, q.y, q.z, q.w], s)
                        }),
                    )
                }
                Some(bone) => {
                    let (Some(sk), Some(ids)) = (doc.skeleton_of(index), targets.joints.get(&index)) else { continue };
                    let Some(i) = sk.bone_index(bone) else { continue };
                    let origin = match sk.parents()[i] {
                        Some(p) => glam::DVec3::from(sk.bones[p].head),
                        None => pivots.get(&index).copied().unwrap_or_default(),
                    };
                    let rest = glam::DVec3::from(sk.bones[i].head) - origin;
                    // El nodo va en los ejes del hueso padre y gira desde los suyos.
                    let Some(rots) = frames.bone_rest.get(&index) else { continue };
                    let parent_rot = sk.parents()[i].map_or(glam::DQuat::IDENTITY, |p| rots[p]).inverse();
                    let own = rots[i];
                    // Las claves de un hueso con roll giran en sus ejes.
                    let keys = sk.bones[i].key_frame();
                    let sample = move |c: Channel, t: f64| track.sample(c, t, false).unwrap_or(c.rest());
                    (
                        ids[i],
                        Box::new(move |t| {
                            let q = parent_rot * keys * euler_quat(sample(Channel::Rotation, t)) * keys.inverse() * own;
                            (
                                (parent_rot * (rest + glam::DVec3::from(sample(Channel::Position, t)))).to_array(),
                                [q.x, q.y, q.z, q.w],
                                sample(Channel::Scale, t),
                            )
                        }),
                    )
                }
            };
            // Con pivote, la traslación del nodo depende también del giro y la escala.
            let pivoted = track.bone.is_none() && pivots.get(&index).is_some_and(|p| *p != glam::DVec3::ZERO);
            let translation_keys = if pivoted {
                times_of(&Channel::ALL)
            } else {
                times_of(&[Channel::Position])
            };
            let curves: [(&str, Vec<f64>, bool, f64); 3] = [
                ("translation", translation_keys, false, 1e-5),
                ("rotation", times_of(&[Channel::Rotation]), true, 1e-4),
                ("scale", times_of(&[Channel::Scale]), false, 1e-5),
            ];
            let solved = track.bone.as_deref().is_some_and(|bone| {
                let bones = ik_bones.get(&index);
                doc.skeleton_of(index)
                    .and_then(|sk| sk.bone_index(bone))
                    .is_some_and(|i| bones.is_some_and(|b| b.contains(&i)))
            });
            for (path, keys, quat, tol) in curves {
                if keys.is_empty() || (solved && path == "rotation") {
                    continue;
                }
                let value = |t: f64| -> [f64; 4] {
                    let (p, r, s) = trs(t);
                    match path {
                        "translation" => [p[0], p[1], p[2], 0.0],
                        "rotation" => r,
                        _ => [s[0], s[1], s[2], 0.0],
                    }
                };
                // En quat y lineal, el slerp del glTF reproduce el de las claves.
                let direct = quat
                    && track.rotation_mode == modeleasy_core::RotationMode::Quat
                    && track.interpolation == modeleasy_core::Interp::Linear;
                let (times, values) = if step || direct {
                    let mut values: Vec<[f64; 4]> = keys.iter().map(|&t| value(t)).collect();
                    for k in 1..values.len() {
                        let (a, b) = (values[k - 1], values[k]);
                        if (0..4).map(|i| a[i] * b[i]).sum::<f64>() < 0.0 {
                            values[k] = b.map(|x| -x);
                        }
                    }
                    (keys, values)
                } else {
                    sample_curve(&keys, ANIMATION_FPS, quat, tol, value)
                };
                let values = values.iter().map(|v| v.iter().map(|x| *x as f32).collect()).collect();
                push(b, node, path, step, times, values);
            }
        }
        // Los giros de la IK y de los segmentos, muestreados en las claves del
        // objeto y a ANIMATION_FPS.
        let mut ik_objects: Vec<_> = ik_bones.iter().collect();
        ik_objects.sort_by_key(|(index, _)| **index);
        for (&index, bones) in ik_objects {
            let (Some(sk), Some(ids), Some(rots)) =
                (doc.skeleton_of(index), targets.joints.get(&index), frames.bone_rest.get(&index))
            else {
                continue;
            };
            let name = &doc.objects[index].name;
            let watches = sk.constraints.iter().any(|c| c.object_ref().is_some());
            let mut times: Vec<f64> = anim
                .all_tracks()
                .filter(|t| t.object == *name || watches)
                .flat_map(|t| t.key_times())
                .chain([0.0])
                .collect();
            times.sort_by(f64::total_cmp);
            times.dedup();
            let parents = sk.rig().parents();
            // La pose de cada instante, una vez para todos los huesos.
            let posed = std::cell::RefCell::new(HashMap::<u64, Vec<modeleasy_geom::anim::BonePose>>::new());
            let pose_at = |t: f64, i: usize| -> glam::DQuat {
                posed
                    .borrow_mut()
                    .entry(t.to_bits())
                    .or_insert_with(|| modeleasy_geom::anim::object_bone_poses(doc, index, Some(anim), t))
                    .get(i)
                    .map_or(glam::DQuat::IDENTITY, |p| p.rotation)
            };
            for &i in bones {
                let parent_rot = parents[i].map_or(glam::DQuat::IDENTITY, |p| rots[p]).inverse();
                let own = rots[i];
                let (times, values) = sample_curve(&times, ANIMATION_FPS, true, 1e-4, |t| {
                    let r = pose_at(t, i);
                    let q = parent_rot * r * own;
                    [q.x, q.y, q.z, q.w]
                });
                let values = values.iter().map(|v| v.iter().map(|x| *x as f32).collect()).collect();
                push(b, ids[i], "rotation", false, times, values);
            }
        }
        if channels.is_empty() {
            continue;
        }
        let lower = anim.name.to_lowercase();
        let name = if loop_suffix && anim.looping && !lower.ends_with("-loop") && !lower.ends_with("_loop") {
            format!("{}-loop", anim.name)
        } else {
            anim.name.clone()
        };
        let mut value = json!({"name": name, "channels": channels, "samplers": samplers});
        if anim.looping {
            value["extras"] = json!({"loop": true});
        }
        out.push(value);
    }
    out
}

fn nodes_len(gltf: &Value) -> usize {
    gltf["nodes"].as_array().map_or(0, Vec::len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use modeleasy_geom::evaluate;

    #[test]
    fn glb_is_valid_gltf() {
        let doc = Document::from_json(
            r##"{"name": "t",
            "materials": [{"name": "rojo", "color": "#ff0000", "metallic": 0.5,
                "texture": {"pattern": "bricks", "color2": "#ffffff", "bump": 0.5, "size": 64}},
                {"name": "azul", "color": "#0000ff"}],
            "objects": [
                {"name": "base", "material": "rojo", "rotation": [0, 45, 0], "ops": [
                    {"op": "cube", "size": [1, 0.2, 1]},
                    {"op": "material", "name": "azul", "select": "top"},
                    {"op": "uv", "mode": "unwrap"},
                    {"op": "paint", "color": "#ff8800", "select": "top"}]},
                {"name": "bola", "parent": "base", "position": [0, 0.5, 0], "smooth_angle": 180,
                 "ops": [{"op": "sphere", "radius": 0.3}]},
                {"name": "bola2", "parent": "base", "instance_of": "bola", "position": [0.5, 0.5, 0]},
                {"name": "oculto", "visible": false, "ops": [{"op": "cube"}]}
            ]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("1 reutilizadas"), "{summary}");
        let g = gltf::Gltf::from_slice(&bytes).expect("glTF válido");
        assert_eq!(g.nodes().count(), 3);
        assert_eq!(g.meshes().count(), 2);
        let root = g.scenes().next().unwrap().nodes().next().unwrap();
        assert_eq!(root.name(), Some("base"));
        assert_eq!(root.children().count(), 2);
        let base = g.meshes().find(|m| m.name() == Some("base")).unwrap();
        assert_eq!(base.primitives().count(), 2);
        // Importa también los datos binarios (comprueba accesores y vistas).
        let (doc_g, buffers, images) = gltf::import_slice(&bytes).expect("importa");
        assert_eq!(buffers.len(), 1);
        assert_eq!(images.len(), 2, "color y normales de 'rojo'");
        assert_eq!((images[0].width, images[0].height), (64, 64));
        let rojo = doc_g.materials().find(|m| m.name() == Some("rojo")).unwrap();
        assert!(rojo.pbr_metallic_roughness().base_color_texture().is_some());
        assert!(rojo.normal_texture().is_some());
        let base = doc_g.meshes().find(|m| m.name() == Some("base")).unwrap();
        for prim in base.primitives() {
            let reader = prim.reader(|b| Some(&buffers[b.index()]));
            let uvs: Vec<[f32; 2]> = reader.read_tex_coords(0).expect("UV").into_f32().collect();
            assert!(uvs.iter().all(|[u, v]| (0.0..=1.0).contains(u) && (0.0..=1.0).contains(v)));
            let colors: Vec<[f32; 4]> = reader.read_colors(0).expect("color").into_rgba_f32().collect();
            assert_eq!(colors.len(), uvs.len());
        }
        // La esfera no tiene color por vértice, pero sí UV (de caja).
        let bola = doc_g.meshes().find(|m| m.name() == Some("bola")).unwrap();
        let prim = bola.primitives().next().unwrap();
        assert!(prim.get(&gltf::Semantic::Colors(0)).is_none());
        assert!(prim.get(&gltf::Semantic::TexCoords(0)).is_some());

        // Con paleta: 'azul' (con su color por vértice) y el material por defecto
        // (misma superficie) se juntan; 'rojo' tiene textura y sigue aparte.
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions { palette: true, ..GlbOptions::default() }).unwrap();
        assert!(summary.contains("paleta de 2 colores") && !summary.contains("degradados"), "{summary}");
        let (g, buffers, images) = gltf::import_slice(&bytes).expect("importa");
        assert_eq!(images.len(), 3);
        let names: Vec<_> = g.materials().filter_map(|m| m.name().map(String::from)).collect();
        assert_eq!(names, ["paleta", "rojo"], "{names:?}");
        let base = g.meshes().find(|m| m.name() == Some("base")).unwrap();
        for prim in base.primitives().filter(|p| p.material().name() == Some("paleta")) {
            assert!(prim.get(&gltf::Semantic::Colors(0)).is_none());
            let reader = prim.reader(|b| Some(&buffers[b.index()]));
            let uvs: Vec<[f32; 2]> = reader.read_tex_coords(0).unwrap().into_f32().collect();
            assert!(!uvs.is_empty());
            // La UV del unwrap sigue en TEXCOORD_1.
            let original: Vec<[f32; 2]> = reader.read_tex_coords(1).expect("TEXCOORD_1").into_f32().collect();
            assert_eq!(original.len(), uvs.len());
        }
    }

    #[test]
    fn ao_texture_goes_as_occlusion_texture() {
        let doc = Document::from_json(
            r##"{"name": "t", "materials": [{"name": "pintura", "color": "#88aa44"}],
            "objects": [
                {"name": "caja", "material": "pintura",
                 "ops": [{"op": "cube", "center": [0, 0.5, 0]}, {"op": "uv", "mode": "unwrap"},
                         {"op": "ao", "texture": true, "samples": 8, "objects": ["suelo"]}]},
                {"name": "suelo", "material": "pintura", "ops": [{"op": "plane", "size": [4, 4]}]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("1 texturas"), "{summary}");
        let (g, _, _) = gltf::import_slice(&bytes).expect("importa");
        let m = g.materials().find(|m| m.name() == Some("pintura_caja")).expect("material horneado");
        assert!(m.occlusion_texture().is_some() && m.normal_texture().is_none());
        // El suelo, sin ao, conserva su material.
        assert!(g.materials().any(|m| m.name() == Some("pintura") && m.occlusion_texture().is_none()));
    }

    #[test]
    fn baked_objects_carry_their_maps() {
        let doc = Document::from_json(
            r##"{"name": "t", "materials": [{"name": "pintura", "color": "#88aa44"}],
            "objects": [
                {"name": "bajo", "material": "pintura", "smooth_angle": 180,
                 "bake": {"from": ["alto"], "maps": ["normal", "ao", "color"], "size": 64, "samples": 8},
                 "ops": [{"op": "cube"}, {"op": "paint", "color": "#ff0000"}, {"op": "uv", "mode": "unwrap"}]},
                {"name": "copia", "instance_of": "bajo", "position": [2, 0, 0]},
                {"name": "alto", "visible": false, "material": "pintura",
                 "ops": [{"op": "cube"}, {"op": "bevel", "amount": 0.1, "segments": 3}]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions { palette: true, ..GlbOptions::default() }).unwrap();
        assert!(summary.contains("1 reutilizadas") && summary.contains("3 texturas"), "{summary}");
        let (g, buffers, images) = gltf::import_slice(&bytes).expect("importa");
        assert_eq!(images.len(), 3);
        assert!(images.iter().all(|i| (i.width, i.height) == (64, 64)));
        let m = g.materials().find(|m| m.name() == Some("pintura_bajo")).expect("material horneado");
        assert!(m.normal_texture().is_some() && m.occlusion_texture().is_some());
        assert!(m.pbr_metallic_roughness().base_color_texture().is_some());
        assert_eq!(m.pbr_metallic_roughness().base_color_factor(), [1.0; 4]);
        let mesh = g.meshes().find(|m| m.name() == Some("bajo")).unwrap();
        for prim in mesh.primitives() {
            // Ni paleta ni color por vértice (ya va en la textura); sí tangentes.
            assert_eq!(prim.material().name(), Some("pintura_bajo"));
            assert!(prim.get(&gltf::Semantic::Colors(0)).is_none());
            let reader = prim.reader(|b| Some(&buffers[b.index()]));
            let normals: Vec<[f32; 3]> = reader.read_normals().unwrap().collect();
            let tangents: Vec<[f32; 4]> = reader.read_tangents().expect("TANGENT").collect();
            assert_eq!(normals.len(), tangents.len());
            for (n, t) in normals.iter().zip(&tangents) {
                let dot = n[0] * t[0] + n[1] * t[1] + n[2] * t[2];
                assert!(dot.abs() < 1e-4 && t[3].abs() == 1.0, "{n:?} {t:?}");
            }
        }
    }

    /// Muestra bilineal de una imagen RGB de `side` píxeles (UV con el origen arriba).
    fn bilinear(rgb: &[u8], side: usize, uv: [f32; 2]) -> [f32; 3] {
        let (x, y) = (uv[0] * side as f32 - 0.5, uv[1] * side as f32 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: f32, j: f32| {
            let (i, j) = ((i as usize).min(side - 1), (j as usize).min(side - 1));
            let p = &rgb[(j * side + i) * 3..(j * side + i) * 3 + 3];
            [0, 1, 2].map(|k| Color([p[k] as f32 / 255.0; 3]).linear()[0])
        };
        let (a, b, c, d) = (at(x0, y0), at(x0 + 1.0, y0), at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
        [0, 1, 2].map(|k| {
            let top = a[k] + (b[k] - a[k]) * fx;
            top + (c[k] + (d[k] - c[k]) * fx - top) * fy
        })
    }

    #[test]
    fn palette_gradients_are_exact_under_bilinear_filtering() {
        let mut pal = Palette::default();
        let flat = pal.add([[0.2, 0.4, 0.6]; 3]);
        // Degradado de paint: los tres canales varían a la vez.
        let (a, b) = ([0.9, 0.1, 0.05], [0.1, 0.8, 0.9]);
        let lerp = |t: f32| [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t);
        let tris = [[lerp(0.0), lerp(1.0), lerp(0.4)], [lerp(0.7), lerp(0.2), lerp(1.0)], [[1.0; 3], [0.3; 3], [0.95; 3]]];
        let refs: Vec<PaletteRef> = tris.iter().map(|t| pal.add(*t)).collect();
        assert_eq!((pal.flat.len(), pal.ramps), (1, 3));
        let mut decoder = png::Decoder::new(std::io::Cursor::new(pal.png()));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().unwrap();
        let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgb).unwrap();
        let side = info.width as usize;
        let close = |p: [f32; 3], q: [f32; 3]| (0..3).all(|k| (p[k] - q[k]).abs() < 0.02);
        assert!(close(bilinear(&rgb, side, pal.uv(flat, 1)), [0.2, 0.4, 0.6]));
        for (t, r) in tris.iter().zip(&refs) {
            let uv = [0, 1, 2].map(|k| pal.uv(*r, k));
            // En las esquinas y en puntos interiores, el color interpolado.
            for w in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.2, 0.3, 0.5], [0.6, 0.2, 0.2]] {
                let p = [0, 1].map(|c| uv[0][c] * w[0] + uv[1][c] * w[1] + uv[2][c] * w[2]);
                let want = [0, 1, 2].map(|k| t[0][k] * w[0] + t[1][k] * w[1] + t[2][k] * w[2]);
                let got = bilinear(&rgb, side, p);
                assert!(close(got, want), "{got:?} != {want:?}");
            }
        }
    }

    /// El JSON de un .glb.
    fn json_chunk(bytes: &[u8]) -> Value {
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        serde_json::from_slice(&bytes[20..20 + len]).unwrap()
    }

    #[test]
    fn masks_go_as_custom_vertex_attributes() {
        // Un degradado de viento en una hoja: va como _VIENTO (y _LA_PUNTA)
        // con el valor de cada vértice.
        let doc = Document::from_json(
            r#"{"name": "t", "objects": [{"name": "hoja", "ops": [
                {"op": "plane", "size": [0.2, 1], "segments": [1, 4], "rotation": [90, 0, 0], "center": [0, 0.5, 0]},
                {"op": "mask", "name": "viento", "value": 0, "to": 1},
                {"op": "mask", "name": "la punta", "select": {"min": [null, 0.74, null]}}]}]}"#,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        let json = json_chunk(&bytes);
        let attrs = &json["meshes"][0]["primitives"][0]["attributes"];
        let (g, buffers, _) = gltf::import_slice(&bytes).expect("importa");
        let read = |name: &str| -> Vec<f32> {
            let a = g.accessors().nth(attrs[name].as_u64().expect(name) as usize).unwrap();
            assert_eq!((a.data_type(), a.dimensions()), (gltf::accessor::DataType::F32, gltf::accessor::Dimensions::Scalar));
            let view = a.view().unwrap();
            let start = view.offset() + a.offset();
            let data = &buffers[view.buffer().index()][start..start + 4 * a.count()];
            data.chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
        };
        let pos = g.meshes().next().unwrap().primitives().next().unwrap();
        let reader = pos.reader(|b| Some(&buffers[b.index()]));
        let ys: Vec<f32> = reader.read_positions().unwrap().map(|p| p[1]).collect();
        let (wind, tip) = (read("_VIENTO"), read("_LA_PUNTA"));
        assert_eq!((wind.len(), tip.len()), (ys.len(), ys.len()));
        for ((y, w), t) in ys.iter().zip(&wind).zip(&tip) {
            assert!((w - y).abs() < 1e-5, "{y} {w}");
            // En el borde de la selección el vértice va dos veces (0 y 1).
            if (y - 0.75).abs() > 0.01 {
                assert_eq!(*t, if *y > 0.75 { 1.0 } else { 0.0 }, "{y}");
            }
        }
        assert_eq!(ys.iter().zip(&tip).filter(|(y, _)| (*y - 0.75).abs() < 0.01).map(|(_, t)| *t as i32).sum::<i32>(), 2);
    }

    #[test]
    fn the_sun_of_the_environment_goes_as_a_directional_light() {
        let json = r##"{"name": "t", "environment": {"preset": "sky", "rotation": 40, "intensity": 2},
            "objects": [{"name": "caja", "ops": [{"op": "cube"}]}]}"##;
        let doc = Document::from_json(json).unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("KHR_lights_punctual"), "{summary}");
        let g = json_chunk(&bytes);
        assert!(g["extensionsUsed"].as_array().unwrap().contains(&json!("KHR_lights_punctual")));
        let light = &g["extensions"]["KHR_lights_punctual"]["lights"][0];
        assert_eq!(light["type"], "directional");
        let sun = modeleasy_geom::environment::scene_light(&doc).unwrap().unwrap().sun().unwrap();
        let intensity = light["intensity"].as_f64().unwrap();
        let color: Vec<f64> = light["color"].as_array().unwrap().iter().map(|c| c.as_f64().unwrap()).collect();
        for k in 0..3 {
            assert!((color[k] * intensity / std::f64::consts::PI - sun.color[k] as f64).abs() < 1e-4, "{light}");
        }
        // El nodo alumbra por su -Z hacia donde va la luz (desde el sol).
        let node = g["nodes"].as_array().unwrap().iter().find(|n| n.get("extensions").is_some()).unwrap();
        let r: Vec<f64> = node["rotation"].as_array().unwrap().iter().map(|c| c.as_f64().unwrap()).collect();
        let q = glam::DQuat::from_xyzw(r[0], r[1], r[2], r[3]);
        assert!((q * -glam::DVec3::Z).abs_diff_eq(-sun.dir.as_dvec3(), 1e-5));
        assert!(g["scenes"][0]["nodes"].as_array().unwrap().contains(&json!(g["nodes"].as_array().unwrap().iter().position(|n| n == node).unwrap())));
        // Los motores de juego y un objeto suelto van sin ella; sin sol (nublado), tampoco.
        let godot = GlbOptions::for_target(Some(Target::Godot), &scene);
        assert!(json_chunk(&write_glb_with(&doc, &scene, godot).unwrap().0).get("extensions").is_none());
        let (one, isolated) = crate::isolate(&doc, &scene, "caja").unwrap();
        assert!(json_chunk(&write_glb_with(&one, &isolated, GlbOptions::default()).unwrap().0).get("extensions").is_none());
        let doc = Document::from_json(&json.replace("sky", "overcast")).unwrap();
        assert!(json_chunk(&write_glb_with(&doc, &scene, GlbOptions::default()).unwrap().0).get("extensions").is_none());
    }

    #[test]
    fn transmission_goes_as_khr_extensions_and_comes_back() {
        let doc = Document::from_json(
            r##"{"name": "t", "materials": [
                {"name": "vidrio", "color": "#ffffff", "roughness": 0, "transmission": 1,
                 "attenuation_color": "#40c060", "attenuation_distance": 0.2},
                {"name": "ventana", "color": "#eef6ff", "transmission": 0.9, "thickness": 0},
                {"name": "diamante", "color": "#ffffff", "ior": 2.42}],
            "objects": [
                {"name": "vaso", "material": "vidrio", "ops": [{"op": "cylinder", "radius": 0.1, "height": 0.3}]},
                {"name": "cristal", "material": "ventana", "ops": [{"op": "cube", "size": [1, 1, 0.01], "center": [1, 0, 0]}]},
                {"name": "gema", "material": "diamante", "ops": [{"op": "sphere", "radius": 0.05, "center": [2, 0, 0]}]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        // La paleta no junta los que llevan extensiones.
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions { palette: true, ..GlbOptions::default() }).unwrap();
        let json = json_chunk(&bytes);
        let used = json["extensionsUsed"].as_array().unwrap();
        for ext in ["KHR_materials_transmission", "KHR_materials_volume", "KHR_materials_ior"] {
            assert!(used.contains(&json!(ext)), "{used:?}");
        }
        let mat = |name: &str| json["materials"].as_array().unwrap().iter().find(|m| m["name"] == name).unwrap().clone();
        let glass = &mat("vidrio")["extensions"];
        assert_eq!(glass["KHR_materials_transmission"]["transmissionFactor"], json!(1.0));
        // Grosor automático: lo más estrecho del vaso (su diámetro).
        let thickness = glass["KHR_materials_volume"]["thicknessFactor"].as_f64().unwrap();
        assert!((thickness - 0.2).abs() < 0.01, "{thickness}");
        assert!((glass["KHR_materials_volume"]["attenuationDistance"].as_f64().unwrap() - 0.2).abs() < 1e-6);
        assert!(glass.get("KHR_materials_ior").is_none());
        // Pared fina: sin volumen.
        assert!(mat("ventana")["extensions"].get("KHR_materials_volume").is_none());
        assert!((mat("diamante")["extensions"]["KHR_materials_ior"]["ior"].as_f64().unwrap() - 2.42).abs() < 1e-6);

        // Y el import los recupera.
        let dir = std::env::temp_dir().join(format!("modeleasy-vidrio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vidrio.glb");
        std::fs::write(&path, &bytes).unwrap();
        let data = modeleasy_geom::import::load(&path).unwrap();
        let back = |key: &str| data.materials.iter().find(|m| m.key == key).unwrap().clone();
        let (glass, window, gem) = (back("vidrio"), back("ventana"), back("diamante"));
        assert_eq!((glass.transmission, glass.thin), (1.0, false));
        let (color, distance) = glass.attenuation.unwrap();
        assert!((distance - 0.2).abs() < 1e-6 && (color[1] - Color::from_hex("#40c060").unwrap().linear()[1]).abs() < 1e-4);
        assert!((window.transmission - 0.9).abs() < 1e-6 && window.thin);
        assert!((gem.ior - 2.42).abs() < 1e-6 && gem.transmission == 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lod_levels_go_as_msft_lod_or_nodes() {
        let doc = Document::from_json(
            r#"{"name": "t", "objects": [
                {"name": "bola", "lod": {"levels": [0.5, 0.2]}, "smooth_angle": 60,
                 "ops": [{"op": "sphere", "segments": 24, "rings": 12}, {"op": "uv", "mode": "unwrap"}]},
                {"name": "hijo", "parent": "bola", "position": [0, 1, 0], "ops": [{"op": "cube"}]},
                {"name": "copia", "instance_of": "bola", "position": [3, 0, 0]}]}"#,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("LOD en 2 objeto(s)") && summary.contains("MSFT_lod"), "{summary}");
        let (g, _, _) = gltf::import_slice(&bytes).expect("importa");
        let json = json_chunk(&bytes);
        assert_eq!(json["extensionsUsed"], json!(["MSFT_lod"]));
        let node = |name: &str| g.nodes().find(|n| n.name() == Some(name)).unwrap_or_else(|| panic!("{name}"));
        // El objeto guarda la transformación y los hijos; la malla va en _LOD0.
        let bola = node("bola");
        assert!(bola.mesh().is_none());
        let children: Vec<_> = bola.children().map(|c| c.name().unwrap().to_string()).collect();
        assert_eq!(children, ["bola_LOD0", "hijo"]);
        let lod0 = json["nodes"][node("bola_LOD0").index()].clone();
        let ids: Vec<usize> = serde_json::from_value(lod0["extensions"]["MSFT_lod"]["ids"].clone()).unwrap();
        let names: Vec<_> = ids.iter().map(|&i| g.nodes().nth(i).unwrap().name().unwrap().to_string()).collect();
        assert_eq!(names, ["bola_LOD1", "bola_LOD2"]);
        assert_eq!(lod0["extras"]["MSFT_screencoverage"], json!([0.5, 0.25, 0.0]));
        // Los niveles no están en la jerarquía y las instancias comparten sus mallas.
        let count = |name: &str| g.meshes().filter(|m| m.name() == Some(name)).count();
        assert_eq!((count("bola"), count("bola_LOD1"), count("bola_LOD2")), (1, 1, 1));
        let tris = |name: &str| -> usize {
            let m = g.meshes().find(|m| m.name() == Some(name)).unwrap();
            m.primitives().map(|p| p.indices().unwrap().count() / 3).sum()
        };
        assert!(tris("bola_LOD1") * 2 <= tris("bola") + 4 && tris("bola_LOD2") * 5 <= tris("bola") + 10);
        let roots: Vec<_> = g.scenes().next().unwrap().nodes().map(|n| n.name().unwrap().to_string()).collect();
        assert_eq!(roots, ["bola", "copia"]);

        let opts = GlbOptions { lods: LodExport::Nodes, ..GlbOptions::default() };
        let (bytes, _) = write_glb_with(&doc, &scene, opts).unwrap();
        let (g, _, _) = gltf::import_slice(&bytes).expect("importa");
        assert!(json_chunk(&bytes).get("extensionsUsed").is_none());
        let bola = g.nodes().find(|n| n.name() == Some("bola")).unwrap();
        let children: Vec<_> = bola.children().map(|c| c.name().unwrap().to_string()).collect();
        assert_eq!(children, ["bola_LOD0", "bola_LOD1", "bola_LOD2", "hijo"]);

        let opts = GlbOptions { lods: LodExport::None, ..GlbOptions::default() };
        let (bytes, summary) = write_glb_with(&doc, &scene, opts).unwrap();
        assert!(!summary.contains("LOD"), "{summary}");
        let (g, _, _) = gltf::import_slice(&bytes).expect("importa");
        assert!(g.nodes().find(|n| n.name() == Some("bola")).unwrap().mesh().is_some());
    }

    #[test]
    fn collision_parts_are_named_for_each_engine() {
        let doc = Document::from_json(
            r#"{"name": "t", "objects": [
                {"name": "ele", "collision": {"shape": "convex"},
                 "ops": [{"op": "cube", "size": [2, 0.5, 1], "center": [0, 0.25, 0]},
                         {"op": "cube", "size": [0.5, 2, 1], "center": [-0.75, 1, 0]},
                         {"op": "boolean", "operation": "union"}]},
                {"name": "caja", "collision": {"shape": "box"}, "position": [3, 0, 0], "ops": [{"op": "sphere"}]},
                {"name": "copia", "instance_of": "caja", "position": [5, 0, 0]}]}"#,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let names = |opts: GlbOptions| -> (Vec<String>, String) {
            let (bytes, summary) = write_glb_with(&doc, &scene, opts).unwrap();
            let (g, _, _) = gltf::import_slice(&bytes).expect("importa");
            (g.nodes().filter_map(|n| n.name().map(String::from)).collect(), summary)
        };
        let (godot, summary) = names(GlbOptions::default());
        assert!(summary.contains("4 pieza(s) de colisión"), "{summary}");
        for n in ["ele_col0-convcolonly", "ele_col1-convcolonly", "caja_col0-convcolonly", "copia_col0-convcolonly"] {
            assert!(godot.contains(&n.to_string()), "{n} en {godot:?}");
        }
        let (unreal, _) = names(GlbOptions { collision: CollisionExport::Unreal, ..GlbOptions::default() });
        assert!(unreal.contains(&"UCX_ele_00".to_string()) && unreal.contains(&"UBX_caja_00".to_string()), "{unreal:?}");
        let (none, _) = names(GlbOptions { collision: CollisionExport::None, ..GlbOptions::default() });
        assert!(!none.iter().any(|n| n.contains("col")), "{none:?}");

        // Hijas del objeto, con extras y la malla compartida por la instancia.
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        let (g, _, _) = gltf::import_slice(&bytes).unwrap();
        let caja = g.nodes().find(|n| n.name() == Some("caja")).unwrap();
        let col = caja.children().find(|c| c.name() == Some("caja_col0-convcolonly")).unwrap();
        let copia = g.nodes().find(|n| n.name() == Some("copia_col0-convcolonly")).unwrap();
        assert_eq!(col.mesh().unwrap().index(), copia.mesh().unwrap().index());
        let json = json_chunk(&bytes);
        assert_eq!(json["nodes"][col.index()]["extras"]["collision"], json!("box"));
        assert!(g.materials().any(|m| m.name() == Some("colision")));
    }

    /// Caja en el mundo de cada nodo con malla (recorriendo la jerarquía del glTF).
    fn node_boxes(bytes: &[u8]) -> HashMap<String, (glam::Vec3, glam::Vec3)> {
        let (g, buffers, _) = gltf::import_slice(bytes).expect("importa");
        let mut out = HashMap::new();
        fn walk(
            node: gltf::Node,
            parent: glam::Mat4,
            buffers: &[gltf::buffer::Data],
            out: &mut HashMap<String, (glam::Vec3, glam::Vec3)>,
        ) {
            let world = parent * glam::Mat4::from_cols_array_2d(&node.transform().matrix());
            if let Some(mesh) = node.mesh() {
                let mut lo = glam::Vec3::splat(f32::INFINITY);
                let mut hi = glam::Vec3::splat(f32::NEG_INFINITY);
                for prim in mesh.primitives() {
                    let reader = prim.reader(|b| Some(&buffers[b.index()]));
                    for p in reader.read_positions().unwrap() {
                        let w = world.transform_point3(glam::Vec3::from(p));
                        lo = lo.min(w);
                        hi = hi.max(w);
                    }
                }
                out.insert(node.name().unwrap_or_default().to_string(), (lo, hi));
            }
            for c in node.children() {
                walk(c, world, buffers, out);
            }
        }
        for n in g.scenes().next().unwrap().nodes() {
            walk(n, glam::Mat4::IDENTITY, &buffers, &mut out);
        }
        out
    }

    #[test]
    fn pivot_moves_the_origin_but_not_the_object() {
        let doc = Document::from_json(
            r##"{"name": "t", "objects": [
                {"name": "mesa", "pivot": "base", "position": [3, 0, 0], "rotation": [0, 90, 0], "scale": [2, 2, 2],
                 "lod": {"levels": [0.5]}, "ops": [{"op": "cube"}, {"op": "translate", "offset": [1, 2, 0]}]},
                {"name": "vaso", "parent": "mesa", "position": [1, 3, 0], "pivot": [0, -0.5, 0],
                 "collision": {"shape": "box"}, "ops": [{"op": "cylinder", "radius": 0.1, "height": 0.2}]},
                {"name": "otro", "parent": "mesa", "instance_of": "vaso", "position": [1.2, 3, 0]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let options = GlbOptions { lods: LodExport::Nodes, ..GlbOptions::default() };
        let (bytes, _) = write_glb_with(&doc, &scene, options).unwrap();
        let boxes = node_boxes(&bytes);
        // La caja de colisión coincide con la del vaso.
        for (node, object) in [("mesa_LOD0", "mesa"), ("vaso", "vaso"), ("otro", "otro"), ("vaso_col0-convcolonly", "vaso")] {
            let (lo, hi) = boxes[node];
            let (wlo, whi) = modeleasy_geom::report::world_bbox(&scene, object).unwrap();
            assert!(
                (lo.as_dvec3() - wlo).abs().max_element() < 1e-4 && (hi.as_dvec3() - whi).abs().max_element() < 1e-4,
                "{node}: {lo} {hi} frente a {wlo} {whi}"
            );
        }
        // El nodo de la mesa está en su pivote: el centro de la base de la caja.
        let json = json_chunk(&bytes);
        let mesa = json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "mesa").unwrap();
        let t: Vec<f64> = mesa["translation"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        let expected = doc.objects[0].local_matrix().transform_point3(glam::DVec3::new(1.0, 1.5, 0.0));
        assert!((glam::DVec3::from_slice(&t) - expected).length() < 1e-9, "{t:?}");
        // Mallas pequeñas: índices de 16 bits.
        assert!(json["accessors"].as_array().unwrap().iter().all(|a| a["componentType"] != UNSIGNED_INT));
    }

    #[test]
    fn isolated_object_has_its_pivot_at_the_origin_in_every_format() {
        let doc = Document::from_json(
            r##"{"name": "t", "objects": [
                {"name": "suelo", "ops": [{"op": "cube", "size": [10, 0.1, 10]}]},
                {"name": "mesa", "pivot": "base", "position": [3, 0, 0], "rotation": [0, 90, 0], "scale": [2, 2, 2],
                 "visible": false, "ops": [{"op": "cube"}, {"op": "translate", "offset": [1, 2, 0]}]},
                {"name": "vaso", "parent": "mesa", "position": [1, 3, 0], "rotation": [10, 0, 0],
                 "ops": [{"op": "cylinder", "radius": 0.1, "height": 0.2}]}],
            "cameras": [{"name": "vista", "position": [3, 2, 4], "target": [0, 0.5, 0]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (one, isolated) = crate::isolate(&doc, &scene, "mesa").unwrap();
        // Solo la mesa (aunque estaba oculta) y su hijo, colocado igual respecto a ella.
        let shown: Vec<&str> = crate::exported(&isolated).map(|o| o.name.as_str()).collect();
        assert_eq!(shown, ["mesa", "vaso"]);
        let relative = |s: &EvaluatedScene| s.get("mesa").unwrap().world.inverse() * s.get("vaso").unwrap().world;
        assert!(relative(&isolated).abs_diff_eq(relative(&scene), 1e-9));
        // La caja de la malla es [0.5, 1.5]×[1.5, 2.5]×[-0.5, 0.5]; la base, en el
        // origen y con la escala 2, sin el giro.
        let (lo, hi) = modeleasy_geom::report::world_bbox(&isolated, "mesa").unwrap();
        assert!(lo.abs_diff_eq(glam::DVec3::new(-1.0, 0.0, -1.0), 1e-9) && hi.abs_diff_eq(glam::DVec3::new(1.0, 2.0, 1.0), 1e-9), "{lo} {hi}");

        // .glb: el nodo de la mesa sin transformación más que la escala, sin cámaras.
        let (bytes, _) = write_glb_with(&one, &isolated, GlbOptions::default()).unwrap();
        let json = json_chunk(&bytes);
        let mesa = json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "mesa").unwrap();
        assert!(mesa.get("translation").is_none() && mesa.get("rotation").is_none(), "{mesa}");
        assert_eq!(mesa["scale"], serde_json::json!([2.0, 2.0, 2.0]));
        assert!(json.get("cameras").is_none());
        let boxes = node_boxes(&bytes);
        assert!(!boxes.contains_key("suelo"));
        for name in ["mesa", "vaso"] {
            let (lo, hi) = boxes[name];
            let (wlo, whi) = modeleasy_geom::report::world_bbox(&isolated, name).unwrap();
            assert!(lo.as_dvec3().abs_diff_eq(wlo, 1e-4) && hi.as_dvec3().abs_diff_eq(whi, 1e-4), "{name}: {lo} {hi}");
        }

        // .stl (mm) y .obj: la misma caja que la escena aislada.
        let (wlo, whi) = isolated.world_bbox().unwrap();
        let (stl, _) = crate::stl::write_stl(&isolated);
        let mut b = (glam::DVec3::MAX, glam::DVec3::MIN);
        for t in stl[84..].chunks(50) {
            for v in 1..4 {
                let c: Vec<f64> = (0..3)
                    .map(|k| f32::from_le_bytes(t[v * 12 + k * 4..v * 12 + k * 4 + 4].try_into().unwrap()) as f64 / 1000.0)
                    .collect();
                let p = glam::DVec3::from_slice(&c);
                b = (b.0.min(p), b.1.max(p));
            }
        }
        assert!(b.0.abs_diff_eq(wlo, 1e-5) && b.1.abs_diff_eq(whi, 1e-5), "{b:?} frente a {wlo} {whi}");
        let dir = std::env::temp_dir().join(format!("modeleasy-aislado-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::export(&one, &isolated, &dir.join("mesa.obj")).unwrap();
        let obj = std::fs::read_to_string(dir.join("mesa.obj")).unwrap();
        let mut b = (glam::DVec3::MAX, glam::DVec3::MIN);
        for line in obj.lines().filter_map(|l| l.strip_prefix("v ")) {
            let c: Vec<f64> = line.split_whitespace().take(3).map(|x| x.parse().unwrap()).collect();
            let p = glam::DVec3::from_slice(&c);
            b = (b.0.min(p), b.1.max(p));
        }
        assert!(b.0.abs_diff_eq(wlo, 1e-5) && b.1.abs_diff_eq(whi, 1e-5), "{b:?}");
        assert!(!obj.contains("o suelo"));

        assert!(crate::isolate(&doc, &scene, "nada").unwrap_err().contains("objetos: suelo, mesa, vaso"));
    }

    #[test]
    fn saved_cameras_look_at_their_target() {
        let doc = Document::from_json(
            r##"{"name": "t", "objects": [{"name": "caja", "ops": [{"op": "cube"}]}],
            "cameras": [{"name": "vista", "position": [3, 2, 4], "target": [0, 0.5, 0], "fov": 35},
                        {"name": "planta", "position": [0, 6, 0], "target": [0, 0, 0]}]}"##,
        )
        .unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("2 cámara(s)"), "{summary}");
        let g = gltf::Gltf::from_slice(&bytes).expect("glTF válido");
        for (node, c) in g.nodes().filter(|n| n.camera().is_some()).zip(&doc.cameras) {
            assert_eq!(node.name(), Some(c.name.as_str()));
            let (t, r, _) = node.transform().decomposed();
            let q = glam::Quat::from_array(r).as_dquat();
            let looks = q * -glam::DVec3::Z;
            assert!((looks - c.forward()).length() < 1e-6, "{}: {looks}", c.name);
            assert!((q * glam::DVec3::Y).dot(c.up()) > 0.0);
            assert_eq!(glam::Vec3::from(t).as_dvec3(), glam::DVec3::from_array(c.position));
            match node.camera().unwrap().projection() {
                gltf::camera::Projection::Perspective(p) => assert!((p.yfov() as f64 - c.fov.to_radians()).abs() < 1e-6),
                _ => panic!("ortográfica"),
            }
        }
        let godot = GlbOptions::for_target(Some(Target::Godot), &scene);
        let (bytes, _) = write_glb_with(&doc, &scene, godot).unwrap();
        assert!(gltf::Gltf::from_slice(&bytes).unwrap().cameras().next().is_none());
    }

    /// Lo que haría un motor: cada nodo con su animación en `t` (muestreada
    /// como dice glTF), las mallas con skin deformadas por sus huesos. Caja
    /// en el mundo de cada nodo con malla y posición de cada nodo.
    fn play_glb(bytes: &[u8], anim_name: &str, t: f32) -> (HashMap<String, (glam::Vec3, glam::Vec3)>, HashMap<String, glam::Vec3>) {
        use glam::{Mat4, Quat, Vec3};
        let (g, buffers, _) = gltf::import_slice(bytes).expect("importa");
        let n = g.nodes().count();
        let mut trs: Vec<(Vec3, Quat, Vec3)> = g
            .nodes()
            .map(|node| {
                let (p, r, s) = node.transform().decomposed();
                (Vec3::from(p), Quat::from_array(r), Vec3::from(s))
            })
            .collect();
        // Pesos de las formas clave de cada nodo: los de la malla si no los anima nada.
        let mut morph: HashMap<usize, Vec<f32>> = g
            .nodes()
            .filter_map(|node| Some((node.index(), node.weights().or(node.mesh()?.weights())?.to_vec())))
            .collect();
        let anim = g.animations().find(|a| a.name() == Some(anim_name)).expect("animación");
        for ch in anim.channels() {
            let reader = ch.reader(|b| Some(&buffers[b.index()]));
            let times: Vec<f32> = reader.read_inputs().unwrap().collect();
            let k = times.partition_point(|x| *x <= t).saturating_sub(1).min(times.len() - 1);
            let (k1, s) = if k + 1 < times.len() && t > times[k] {
                let s = (t - times[k]) / (times[k + 1] - times[k]);
                if ch.sampler().interpolation() == gltf::animation::Interpolation::Step { (k, 0.0) } else { (k + 1, s) }
            } else {
                (k, 0.0)
            };
            let node = ch.target().node().index();
            match reader.read_outputs().unwrap() {
                gltf::animation::util::ReadOutputs::Translations(it) => {
                    let v: Vec<Vec3> = it.map(Vec3::from).collect();
                    trs[node].0 = v[k].lerp(v[k1], s);
                }
                gltf::animation::util::ReadOutputs::Rotations(it) => {
                    let v: Vec<Quat> = it.into_f32().map(Quat::from_array).collect();
                    trs[node].1 = v[k].slerp(v[k1], s);
                }
                gltf::animation::util::ReadOutputs::Scales(it) => {
                    let v: Vec<Vec3> = it.map(Vec3::from).collect();
                    trs[node].2 = v[k].lerp(v[k1], s);
                }
                gltf::animation::util::ReadOutputs::MorphTargetWeights(it) => {
                    let v: Vec<f32> = it.into_f32().collect();
                    let w = morph.get_mut(&node).expect("pesos animados en un nodo sin formas clave");
                    let n = w.len();
                    assert_eq!(v.len(), n * times.len());
                    for (i, w) in w.iter_mut().enumerate() {
                        *w = v[k * n + i] + (v[k1 * n + i] - v[k * n + i]) * s;
                    }
                }
            }
        }
        let mut world = vec![Mat4::IDENTITY; n];
        fn walk(node: gltf::Node, parent: Mat4, trs: &[(Vec3, Quat, Vec3)], world: &mut [Mat4]) {
            let (p, r, s) = trs[node.index()];
            world[node.index()] = parent * Mat4::from_scale_rotation_translation(s, r, p);
            for c in node.children() {
                walk(c, world[node.index()], trs, world);
            }
        }
        for root in g.scenes().next().unwrap().nodes() {
            walk(root, Mat4::IDENTITY, &trs, &mut world);
        }
        let mut boxes = HashMap::new();
        let mut origins = HashMap::new();
        for node in g.nodes() {
            origins.insert(node.name().unwrap_or_default().to_string(), world[node.index()].transform_point3(Vec3::ZERO));
            let Some(mesh) = node.mesh() else { continue };
            let joints: Option<Vec<Mat4>> = node.skin().map(|skin| {
                let ibm: Vec<Mat4> = skin
                    .reader(|b| Some(&buffers[b.index()]))
                    .read_inverse_bind_matrices()
                    .unwrap()
                    .map(|m| Mat4::from_cols_array_2d(&m))
                    .collect();
                skin.joints().zip(ibm).map(|(j, m)| world[j.index()] * m).collect()
            });
            let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for prim in mesh.primitives() {
                let reader = prim.reader(|b| Some(&buffers[b.index()]));
                let mut pos: Vec<Vec3> = reader.read_positions().unwrap().map(Vec3::from).collect();
                for (w, (dp, _, _)) in morph.get(&node.index()).into_iter().flatten().zip(reader.read_morph_targets()) {
                    for (p, d) in pos.iter_mut().zip(dp.expect("POSITION en el morph target")) {
                        *p += Vec3::from(d) * *w;
                    }
                }
                let placed: Vec<Vec3> = match &joints {
                    Some(mats) => {
                        // JOINTS_0 y, si lo hay, JOINTS_1 (como un motor con 8 huesos).
                        let mut js: Vec<Vec<u16>> = reader.read_joints(0).unwrap().into_u16().map(|j| j.to_vec()).collect();
                        let mut ws: Vec<Vec<f32>> = reader.read_weights(0).unwrap().into_f32().map(|w| w.to_vec()).collect();
                        if let (Some(j1), Some(w1)) = (reader.read_joints(1), reader.read_weights(1)) {
                            for (v, (j, w)) in j1.into_u16().zip(w1.into_f32()).enumerate() {
                                js[v].extend(j);
                                ws[v].extend(w);
                            }
                        }
                        pos.iter()
                            .enumerate()
                            .map(|(v, p)| {
                                let total: f32 = ws[v].iter().sum();
                                assert!((total - 1.0).abs() < 1e-4, "pesos que no suman 1: {:?}", ws[v]);
                                (0..ws[v].len()).map(|k| mats[js[v][k] as usize].transform_point3(*p) * ws[v][k]).sum()
                            })
                            .collect()
                    }
                    None => pos.iter().map(|p| world[node.index()].transform_point3(*p)).collect(),
                };
                for p in placed {
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
            boxes.insert(node.name().unwrap_or_default().to_string(), (lo, hi));
        }
        (boxes, origins)
    }

    #[test]
    fn skinned_instances_play_their_own_tracks() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "brazo", "ops": [{"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0]},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0]}]}},
                {"name": "copia", "instance_of": "brazo", "position": [0, 0, 2], "rotation": [0, 90, 0]},
                {"name": "mano", "parent": "copia", "bone": "b", "position": [1.1, 0, 0], "pivot": "center",
                 "ops": [{"op": "sphere", "radius": 0.1}]}],
             "animations": [{"name": "doblar", "tracks": [
                {"object": "brazo", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [0, 0, 90]]]},
                {"object": "copia", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [0, 0, -60]]]},
                {"object": "copia", "bone": "a", "rotation": [[0, [0, 0, 0]], [1, [0, 30, 0]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("2 esqueleto(s) con 4 huesos") && summary.contains("1 reutilizadas"), "{summary}");
        let anim = doc.animation("doblar");
        for t in [0.0f32, 0.5, 1.0] {
            let (boxes, origins) = play_glb(&bytes, "doblar", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            for (name, node) in [("brazo", "brazo_malla"), ("copia", "copia_malla"), ("mano", "mano")] {
                let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, name).unwrap();
                let (glo, ghi) = boxes[node];
                let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
                assert!(err < 2e-3, "{name} t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
            }
            let center = posed.get("mano").unwrap().world.transform_point3(glam::DVec3::ZERO);
            assert!((origins["mano"].as_dvec3() - center).length() < 2e-3, "t={t}: {} {center}", origins["mano"]);
        }
    }

    #[test]
    fn bones_with_roll_keep_their_axes_and_stretch() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "brazo", "ops": [{"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}, {"op": "bisect", "origin": [0.5, 0, 0], "normal": [1, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0], "roll": 90},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0], "roll": -45}]}}],
             "animations": [{"name": "doblar", "tracks": [
                {"object": "brazo", "bone": "a", "rotation": [[0, [0, 0, 0]], [1, [0, 60, 20]]], "scale": [[0, [1, 1, 1]], [1, [1.5, 1, 0.5]]]},
                {"object": "brazo", "bone": "b", "rotation": [[0, [0, 0, 0]], [1, [70, 0, 0]]], "scale": [[0, [1, 1, 1]], [1, [1, 1.6, 1]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        // Los nodos en reposo tienen exactamente los ejes de cada hueso (aunque se estiren).
        let json = json_chunk(&bytes);
        let node = |name: &str| json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == name).unwrap().clone();
        let quat = |n: &Value| {
            let r = n["rotation"].as_array().map(|r| r.iter().map(|x| x.as_f64().unwrap()).collect::<Vec<_>>());
            r.map_or(glam::DQuat::IDENTITY, |r| glam::DQuat::from_xyzw(r[0], r[1], r[2], r[3]))
        };
        let sk = doc.objects[0].skeleton.as_ref().unwrap();
        assert!(quat(&node("a")).abs_diff_eq(sk.bones[0].frame(), 1e-6));
        assert!((quat(&node("a")) * quat(&node("b"))).abs_diff_eq(sk.bones[1].frame(), 1e-6));
        // El motor reproduce lo mismo que la vista previa, con la escala no uniforme.
        let anim = doc.animation("doblar");
        for t in [0.0f32, 0.5, 1.0] {
            let (boxes, _) = play_glb(&bytes, "doblar", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, "brazo").unwrap();
            let (glo, ghi) = boxes["brazo_malla"];
            let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
            assert!(err < 2e-3, "t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
        }
    }

    /// Brazo con esqueleto, una mano pegada a un hueso y la animación «doblar».
    const DOBLAR: &str = r#"{"name": "x", "objects": [
                {"name": "brazo", "position": [0.5, 1, 0], "rotation": [0, 30, 0], "pivot": "base",
                 "ops": [{"op": "cylinder", "radius": 0.1, "height": 2, "segments": 8, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}, {"op": "bisect", "origin": [0.3, 0, 0], "normal": [1, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "raiz", "head": [-1.2, 0, 0], "tail": [-1.1, 0, 0], "deform": false},
                    {"name": "a", "parent": "raiz", "head": [-1, 0, 0], "tail": [0, 0, 0]},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0]}]}},
                {"name": "mano", "parent": "brazo", "bone": "b", "position": [1.1, 0, 0], "pivot": "center",
                 "ops": [{"op": "sphere", "radius": 0.1}]}],
             "animations": [{"name": "doblar", "loop": true, "tracks": [
                {"object": "brazo", "bone": "b", "interpolation": "smooth", "rotation": [[0, [0, 0, 0]], [1, [0, 200, 90]], [2, [0, 0, 0]]]},
                {"object": "brazo", "bone": "a", "position": [[0, [0, 0, 0]], [2, [0, 0.3, 0]]], "scale": [[0, [1, 1, 1]], [2, [1, 2, 1]]]},
                {"object": "brazo", "rotation": [[0, [0, 30, 0]], [2, [0, 120, 0]]]},
                {"object": "mano", "interpolation": "step", "scale": [[0, [1, 1, 1]], [1, [2, 2, 2]]]}]}]}"#;

    #[test]
    fn skinned_animation_plays_like_the_preview() {
        let doc = Document::from_json(DOBLAR)
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let options = GlbOptions { loop_suffix: true, ..GlbOptions::default() };
        let (bytes, summary) = write_glb_with(&doc, &scene, options).unwrap();
        assert!(summary.contains("1 esqueleto(s) con 3 huesos") && summary.contains("doblar-loop"), "{summary}");
        let json = json_chunk(&bytes);
        assert_eq!(json["animations"][0]["extras"]["loop"], json!(true));
        // Los huesos apuntan con +Y hacia su punta (como en Blender); «a»,
        // que se estira con escala no uniforme, se queda sin giro.
        let node = |name: &str| json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == name).unwrap().clone();
        let quat = |n: &Value| {
            let r = n["rotation"].as_array().map(|r| r.iter().map(|x| x.as_f64().unwrap()).collect::<Vec<_>>());
            r.map_or(glam::DQuat::IDENTITY, |r| glam::DQuat::from_xyzw(r[0], r[1], r[2], r[3]))
        };
        assert!((quat(&node("raiz")) * glam::DVec3::Y - glam::DVec3::X).length() < 1e-9);
        let a_rest = quat(&node("raiz")) * quat(&node("a"));
        assert!(a_rest.abs_diff_eq(glam::DQuat::IDENTITY, 1e-9), "{a_rest}");
        assert!((a_rest * quat(&node("b")) * glam::DVec3::Y - glam::DVec3::X).length() < 1e-9);
        let anim = doc.animation("doblar");
        for t in [0.0f32, 0.37, 1.0, 1.5] {
            let (boxes, origins) = play_glb(&bytes, "doblar-loop", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            for name in ["brazo", "mano"] {
                let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, name).unwrap();
                let node = if name == "brazo" { "brazo_malla" } else { name };
                let (glo, ghi) = boxes[node];
                let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
                assert!(err < 2e-3, "{name} t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
            }
            // El origen de la mano (su pivote, el centro de la esfera) va con la punta del hueso.
            let center = posed.get("mano").unwrap().world.transform_point3(glam::DVec3::ZERO);
            assert!((origins["mano"].as_dvec3() - center).length() < 2e-3, "t={t}: {} {center}", origins["mano"]);
        }
    }

    #[test]
    fn eight_joints_go_as_joints_1_unless_the_engine_reads_four() {
        // Una barra con 6 huesos en fila, cada uno girando: los pesos de cada
        // vértice se reparten entre todos (como los de un archivo importado).
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "barra", "ops": [{"op": "cube", "size": [3, 0.2, 0.2], "segments": [12, 1, 1]}],
                 "skeleton": {"bones": [
                    {"name": "h0", "head": [-1.5, 0, 0], "tail": [-1, 0, 0]},
                    {"name": "h1", "parent": "h0", "head": [-1, 0, 0], "tail": [-0.5, 0, 0]},
                    {"name": "h2", "parent": "h1", "head": [-0.5, 0, 0], "tail": [0, 0, 0]},
                    {"name": "h3", "parent": "h2", "head": [0, 0, 0], "tail": [0.5, 0, 0]},
                    {"name": "h4", "parent": "h3", "head": [0.5, 0, 0], "tail": [1, 0, 0]},
                    {"name": "h5", "parent": "h4", "head": [1, 0, 0], "tail": [1.5, 0, 0]}]}}],
             "animations": [{"name": "ola", "tracks": [
                {"object": "barra", "bone": "h1", "rotation": [[0, [0, 0, 0]], [1, [0, 0, 25]]]},
                {"object": "barra", "bone": "h3", "rotation": [[0, [0, 0, 0]], [1, [0, 0, -40]]]},
                {"object": "barra", "bone": "h5", "rotation": [[0, [0, 0, 0]], [1, [0, 0, 60]]]}]}]}"#,
        )
        .unwrap();
        let mut scene = evaluate(&doc).unwrap();
        let o = &mut scene.objects[0];
        let mut skin = (**o.skin.as_ref().unwrap()).clone();
        for (v, p) in o.mesh.positions.iter().enumerate() {
            // Seis influencias que caen con la distancia al centro de cada hueso.
            let raw: Vec<f32> = (0..6).map(|b| 1.0 / (0.05 + (p.x as f32 - (-1.25 + 0.5 * b as f32)).abs())).collect();
            let total: f32 = raw.iter().sum();
            let mut order: Vec<usize> = (0..6).collect();
            order.sort_by(|a, b| raw[*b].total_cmp(&raw[*a]));
            skin.joints[v] = [0; 8];
            skin.weights[v] = [0.0; 8];
            for (k, b) in order.into_iter().enumerate() {
                skin.joints[v][k] = b as u16;
                skin.weights[v][k] = raw[b] / total;
            }
        }
        assert!(skin.wide());
        o.skin = Some(std::sync::Arc::new(skin));
        let anim = doc.animation("ola");
        let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, 1.0);
        let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, "barra").unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        let json = json_chunk(&bytes);
        let attributes = &json["meshes"][0]["primitives"][0]["attributes"];
        assert!(attributes.get("JOINTS_1").is_some() && attributes.get("WEIGHTS_1").is_some());
        let (boxes, _) = play_glb(&bytes, "ola", 1.0);
        let (glo, ghi) = boxes["barra_malla"];
        let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
        assert!(err < 2e-3, "glb {glo}..{ghi}, vista {lo}..{hi}");
        // Importado de vuelta, conserva los 8 huesos por vértice y la pose.
        let dir = std::env::temp_dir().join(format!("modeleasy-ocho-huesos-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("barra.glb"), &bytes).unwrap();
        let mut back = Document::new("vuelta");
        back.base_dir = Some(dir.clone());
        let mut o = modeleasy_core::Object::new("modelo");
        o.ops.push(serde_json::from_str(r#"{"op":"import","path":"barra.glb"}"#).unwrap());
        back.objects.push(o);
        modeleasy_geom::import::adopt(&mut back, None);
        let back_scene = evaluate(&back).unwrap();
        assert!(back_scene.objects[0].skin.as_ref().unwrap().wide());
        let posed = modeleasy_geom::anim::pose_scene(&back, &back_scene, back.animation("ola"), 1.0);
        let (blo, bhi) = modeleasy_geom::report::world_bbox(&posed, "modelo").unwrap();
        assert!((blo - lo).abs().max((bhi - hi).abs()).max_element() < 2e-3, "importado {blo}..{bhi}, vista {lo}..{hi}");
        std::fs::remove_dir_all(&dir).ok();
        // three.js y Unity: solo JOINTS_0, con los 4 mayores renormalizados
        // (play_glb comprueba que suman 1); target lo avisa.
        let four = GlbOptions::for_target(Some(Target::Threejs), &scene);
        let (bytes, _) = write_glb_with(&doc, &scene, four).unwrap();
        let json = json_chunk(&bytes);
        assert!(json["meshes"][0]["primitives"][0]["attributes"].get("JOINTS_1").is_none());
        let (boxes, _) = play_glb(&bytes, "ola", 1.0);
        let (glo, ghi) = boxes["barra_malla"];
        let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
        assert!(err < 0.1, "con 4 huesos se parece: glb {glo}..{ghi}, vista {lo}..{hi}");
        let report = modeleasy_geom::engine::report(&doc, &scene, Target::Threejs);
        assert!(report.contains("más de 4 huesos por vértice (barra)"), "{report}");
        assert!(!modeleasy_geom::engine::report(&doc, &scene, Target::Godot).contains("4 huesos"));
    }

    #[test]
    fn twist_segments_are_exported_as_baked_bones() {
        // Brazo de caja con el antebrazo en 4 segmentos (y roll): la mano gira
        // sobre él, el antebrazo se dobla y además se retuerce.
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "brazo", "position": [0, 1, 0], "ops": [
                    {"op": "cube", "size": [2.4, 0.2, 0.3], "segments": [24, 1, 1], "center": [0.2, 0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "hombro", "head": [-1, 0, 0], "tail": [-0.2, 0, 0]},
                    {"name": "antebrazo", "parent": "hombro", "head": [-0.2, 0, 0], "tail": [1, 0, 0], "roll": 20, "twist_segments": 4},
                    {"name": "mano", "parent": "antebrazo", "head": [1, 0, 0], "tail": [1.4, 0, 0]}]}}],
             "animations": [{"name": "girar", "loop": true, "tracks": [
                {"object": "brazo", "bone": "mano", "interpolation": "smooth", "rotation": [[0, [0, 0, 0]], [1, [140, 10, 0]], [2, [0, 0, 0]]]},
                {"object": "brazo", "bone": "antebrazo", "rotation": [[0, [0, 0, 0]], [1, [0, 40, 30]], [2, [0, 0, 0]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("1 esqueleto(s) con 7 huesos"), "{summary}");
        let json = json_chunk(&bytes);
        let names: Vec<&str> = json["nodes"].as_array().unwrap().iter().filter_map(|n| n["name"].as_str()).collect();
        for k in 1..=4 {
            assert!(names.contains(&format!("antebrazo.twist{k}").as_str()), "{names:?}");
        }
        let anim = doc.animation("girar");
        for t in [0.0f32, 0.3, 1.0, 1.6] {
            let (boxes, _) = play_glb(&bytes, "girar", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, "brazo").unwrap();
            let (glo, ghi) = boxes["brazo_malla"];
            let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
            assert!(err < 2e-3, "t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
        }
    }

    #[test]
    fn ik_chains_are_baked_into_rotation_keys() {
        // Una pierna con IK: el control sube y adelanta el pie; la cadera gira.
        // El .glb no tiene IK: los giros de muslo y espinilla van en claves.
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "pierna", "ops": [
                    {"op": "cube", "size": [0.16, 1, 0.16], "segments": [1, 8, 1], "center": [0, 0.5, 0]}],
                 "skeleton": {"bones": [
                    {"name": "cadera", "head": [0, 1, 0], "tail": [0, 1.1, 0], "deform": false},
                    {"name": "muslo", "parent": "cadera", "head": [0, 1, 0], "tail": [0, 0.5, 0.02]},
                    {"name": "espinilla", "parent": "muslo", "head": [0, 0.5, 0.02], "tail": [0, 0, 0], "roll": 20},
                    {"name": "control", "parent": "cadera", "head": [0, 0, 0], "tail": [0, 0, 0.1], "deform": false},
                    {"name": "rodilla", "parent": "cadera", "head": [0, 0.5, 1], "tail": [0, 0.5, 1.1], "deform": false}],
                    "ik": [{"bone": "espinilla", "target": "control", "pole": "rodilla"}]}},
                {"name": "pie", "parent": "pierna", "bone": "espinilla", "position": [0, 0, 0.1], "ops": [
                    {"op": "cube", "size": [0.1, 0.05, 0.2]}]}],
             "animations": [{"name": "paso", "loop": true, "tracks": [
                {"object": "pierna", "bone": "control", "interpolation": "smooth",
                 "position": [[0, [0, 0, 0]], [0.5, [0, 0.35, 0.3]], [1, [0, 0, 0]]]},
                {"object": "pierna", "bone": "espinilla", "rotation": [[0, [0, 0, 0]], [1, [45, 0, 0]]]},
                {"object": "pierna", "bone": "cadera", "rotation": [[0, [0, 0, 0]], [1, [0, 25, 0]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        let json = json_chunk(&bytes);
        let node = |name: &str| json["nodes"].as_array().unwrap().iter().position(|n| n["name"] == name).unwrap();
        let rotated: Vec<u64> = json["animations"][0]["channels"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["target"]["path"] == "rotation")
            .map(|c| c["target"]["node"].as_u64().unwrap())
            .collect();
        // Un canal de giro por hueso: la clave de la espinilla la sustituye la IK.
        for bone in ["muslo", "espinilla", "cadera"] {
            assert_eq!(rotated.iter().filter(|n| **n == node(bone) as u64).count(), 1, "{bone}");
        }
        let anim = doc.animation("paso");
        for t in [0.0f32, 0.2, 0.5, 0.8] {
            let (boxes, origins) = play_glb(&bytes, "paso", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            for name in ["pierna", "pie"] {
                let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, name).unwrap();
                let (glo, ghi) = boxes[if name == "pierna" { "pierna_malla" } else { name }];
                let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
                assert!(err < 2e-3, "{name} t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
            }
            // El pie llega al control, que gira con la cadera.
            let sk = doc.objects[0].skeleton.as_ref().unwrap();
            let g = modeleasy_geom::anim::bone_globals(sk, anim, "pierna", t as f64);
            let control = g[3].transform_point3(glam::DVec3::ZERO);
            let foot = posed.get("pie").unwrap().world.transform_point3(glam::DVec3::new(0.0, 0.0, -0.1));
            assert!((foot - control).length() < 1e-9, "t={t}: {foot} {control}");
            assert!((origins["pie"].as_dvec3() - foot - glam::DVec3::new(0.0, 0.0, 0.1)).length() < 0.2);
        }
    }

    #[test]
    fn constraint_stack_is_baked_like_the_views() {
        // Un cuello que mira a una pelota que se mueve (sin claves de huesos),
        // un brazo cuya IK se apaga a mitad y una mano que copia el giro del
        // control con límites.
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "cuerpo", "ops": [
                    {"op": "cube", "size": [0.12, 0.6, 0.12], "segments": [1, 6, 1], "center": [0, 1.3, 0]},
                    {"op": "cube", "size": [0.8, 0.1, 0.1], "segments": [8, 1, 1], "center": [0.4, 1.0, 0]}],
                 "skeleton": {"bones": [
                    {"name": "raiz", "head": [0, 0.9, 0], "tail": [0, 1.0, 0], "deform": false},
                    {"name": "cuello", "parent": "raiz", "head": [0, 1.0, 0], "tail": [0, 1.6, 0]},
                    {"name": "brazo", "parent": "raiz", "head": [0.05, 1.0, 0], "tail": [0.4, 1.0, -0.02]},
                    {"name": "antebrazo", "parent": "brazo", "head": [0.4, 1.0, -0.02], "tail": [0.75, 1.0, 0]},
                    {"name": "mano", "parent": "antebrazo", "head": [0.75, 1.0, 0], "tail": [0.8, 1.0, 0],
                     "limits": {"min": [-20, -20, -20], "max": [20, 20, 20]}},
                    {"name": "control", "parent": "raiz", "head": [0.75, 1.0, 0], "tail": [0.75, 1.1, 0], "deform": false}],
                  "constraints": [
                    {"type": "look_at", "bone": "cuello", "object": "pelota"},
                    {"type": "ik", "bone": "antebrazo", "target": "control"},
                    {"type": "copy_rotation", "bone": "mano", "from": "control", "space": "world"}]}},
                {"name": "pelota", "position": [0, 3, 0], "ops": [{"op": "sphere", "radius": 0.1, "segments": 8, "rings": 4}]}],
             "animations": [{"name": "a", "tracks": [
                {"object": "pelota", "position": [[0, [0, 3, 0]], [1, [2, 2, 1]]]},
                {"object": "cuerpo", "constraints": {"antebrazo": [[0, 1], [0.5, 1], [1, 0]]}},
                {"object": "cuerpo", "bone": "control", "position": [[0, [0, 0, 0]], [1, [-0.2, 0.2, 0.1]]],
                 "rotation": [[0, [0, 0, 0]], [1, [0, 0, 60]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        let anim = doc.animation("a");
        for t in [0.0f32, 0.3, 0.5, 0.75, 1.0] {
            let (boxes, _) = play_glb(&bytes, "a", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, "cuerpo").unwrap();
            let (glo, ghi) = boxes["cuerpo_malla"];
            let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
            assert!(err < 2e-3, "t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
        }
        // El cuello sigue a la pelota: al final, inclinado hacia ella.
        let end = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, 1.0);
        let (_, hi) = modeleasy_geom::report::world_bbox(&end, "cuerpo").unwrap();
        assert!(hi.z > 0.1, "{hi}");
    }

    #[test]
    fn shape_keys_go_as_morph_targets() {
        // Una cabeza con un hueso que gira y dos formas clave: la boca que se
        // abre (cambio de parámetro) y una mejilla hinchada (translate con
        // caída); la animación mezcla las dos y gira el hueso.
        let doc = Document::from_json(
            r#"{"name": "cara", "objects": [
                {"name": "cabeza", "smooth_angle": 40, "lod": {"levels": [0.5]}, "ops": [
                    {"op": "cube", "size": [0.4, 0.5, 0.4], "center": [0, 0.25, 0], "segments": [4, 5, 4]},
                    {"op": "extrude", "distance": 0.02, "select": {"tags": ["front"], "max": [0.08, 0.15, null], "min": [-0.08, null, null]}, "tag": "boca"}],
                 "skeleton": {"bones": [{"name": "cuello", "head": [0, 0, 0], "tail": [0, 0.3, 0]}]},
                 "shape_keys": [
                    {"name": "abrir", "params": [{"op": 1, "set": {"distance": -0.08}}]},
                    {"name": "mejilla", "weight": 0.25, "ops": [{"op": "translate", "offset": [0.06, 0, 0], "select": "right", "falloff": 0.15}]}]}],
             "animations": [{"name": "hablar", "tracks": [
                {"object": "cabeza", "interpolation": "smooth", "shapes": {"abrir": [[0, 0], [0.5, 1], [1, 0]], "mejilla": [[0.2, 0], [1, 1]]}},
                {"object": "cabeza", "bone": "cuello", "rotation": [[0, [0, 0, 0]], [1, [0, 0, 30]]]}]}]}"#,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, summary) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        assert!(summary.contains("4 forma(s) clave"), "{summary}");
        let json = json_chunk(&bytes);
        let mesh = &json["meshes"][0];
        assert_eq!(mesh["extras"]["targetNames"], json!(["abrir", "mejilla"]));
        assert_eq!(mesh["weights"], json!([0.0, 0.25]));
        assert_eq!(mesh["primitives"][0]["targets"].as_array().unwrap().len(), 2);
        assert_eq!(json["meshes"][1]["primitives"][0]["targets"].as_array().unwrap().len(), 2, "el LOD también");
        let anim = doc.animation("hablar");
        for t in [0.0f32, 0.3, 0.5, 0.8, 1.0] {
            let (boxes, _) = play_glb(&bytes, "hablar", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t as f64);
            let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, "cabeza").unwrap();
            let (glo, ghi) = boxes["cabeza_LOD0"];
            let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
            assert!(err < 2e-3, "t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
        }
        // La mejilla se hincha con el peso: la caja crece por +X (en reposo,
        // con su peso de 0.25; en la animación, las claves mandan desde t=0).
        let right = |anim, t: f64| modeleasy_geom::anim::pose_scene(&doc, &scene, anim, t).get("cabeza").unwrap().mesh.bbox().unwrap().1.x;
        assert!((right(None, 0.0) - (0.2 + 0.06 * 0.25)).abs() < 1e-9);
        assert!((right(anim, 0.0) - 0.2).abs() < 1e-9);
    }

    #[test]
    fn morph_targets_carry_tangents_with_a_normal_map() {
        // Un plano con relieve (mapa de normales) que una forma clave pone de
        // pie: la tangente (+u, a lo largo de X) pasa a apuntar hacia +Y.
        let doc = Document::from_json(
            r##"{"name": "t", "materials": [{"name": "relieve", "color": "#ffffff",
                 "texture": {"pattern": "checker", "bump": 0.5, "size": 16}}],
               "objects": [{"name": "placa", "material": "relieve", "ops": [
                    {"op": "plane", "size": [1, 1]},
                    {"op": "uv", "mode": "plane"}],
                 "shape_keys": [{"name": "de_pie", "ops": [{"op": "rotate", "degrees": [0, 0, 90], "pivot": [0, 0, 0]}]}]}]}"##,
        )
        .unwrap();
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let scene = evaluate(&doc).unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        let (file, buffers, _) = gltf::import_slice(&bytes).unwrap();
        let prim = file.meshes().next().unwrap().primitives().next().unwrap();
        let reader = prim.reader(|b| Some(&buffers[b.index()]));
        let base: Vec<[f32; 4]> = reader.read_tangents().expect("TANGENT").collect();
        let (_, _, deltas) = reader.read_morph_targets().next().expect("una forma");
        let deltas: Vec<[f32; 3]> = deltas.expect("TANGENT en la forma").collect();
        assert_eq!(deltas.len(), base.len());
        for (t, d) in base.iter().zip(&deltas) {
            let t0 = glam::Vec3::new(t[0], t[1], t[2]);
            let t1 = t0 + glam::Vec3::from(*d);
            // Girar 90° en Z lleva +X a +Y (y -X a -Y).
            let turned = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2) * t0;
            assert!((t1 - turned).length() < 1e-3, "{t0} + {d:?} = {t1}, esperaba {turned}");
            assert!(t0.length() > 0.99);
        }
    }

    #[test]
    fn quat_tracks_go_straight_into_the_glb() {
        let json = DOBLAR.replace(r#""interpolation": "smooth", "rotation""#, r#""rotation_mode": "quat", "rotation""#);
        let doc = Document::from_json(&json).unwrap();
        let scene = evaluate(&doc).unwrap();
        let (bytes, _) = write_glb_with(&doc, &scene, GlbOptions::default()).unwrap();
        // El giro del hueso «b» lleva solo sus 3 claves.
        let g = json_chunk(&bytes);
        let b = g["nodes"].as_array().unwrap().iter().position(|n| n["name"] == "b").unwrap();
        let anim = &g["animations"][0];
        let ch = anim["channels"].as_array().unwrap().iter()
            .find(|c| c["target"]["node"] == b && c["target"]["path"] == "rotation").unwrap();
        let input = anim["samplers"][ch["sampler"].as_u64().unwrap() as usize]["input"].as_u64().unwrap();
        assert_eq!(g["accessors"][input as usize]["count"], 3);
        for t in [0.37f32, 1.0, 1.5] {
            let (boxes, _) = play_glb(&bytes, "doblar", t);
            let posed = modeleasy_geom::anim::pose_scene(&doc, &scene, doc.animation("doblar"), t as f64);
            let (lo, hi) = modeleasy_geom::report::world_bbox(&posed, "brazo").unwrap();
            let (glo, ghi) = boxes["brazo_malla"];
            let err = (glo.as_dvec3() - lo).abs().max((ghi.as_dvec3() - hi).abs()).max_element();
            assert!(err < 2e-3, "t={t}: glb {glo}..{ghi}, vista {lo}..{hi}");
        }
    }
}
