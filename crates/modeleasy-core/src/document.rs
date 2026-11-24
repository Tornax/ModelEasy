//! La escena: materiales y objetos, guardada como JSON.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{is_one3, is_true, is_zero3, one3, yes, Animation, Color, Op, Selection, Skeleton};

pub const FORMAT_VERSION: u32 = 1;

fn format_version() -> u32 {
    FORMAT_VERSION
}

fn default_roughness() -> f32 {
    0.6
}

fn is_zero_f32(x: &f32) -> bool {
    *x == 0.0
}

fn one_f32() -> f32 {
    1.0
}

fn is_one_f32(x: &f32) -> bool {
    *x == 1.0
}

/// Dibujo de una textura procedural.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    Checker,
    /// Rayas a lo largo de v.
    Stripes,
    /// Baldosas cuadradas con junta (color2).
    Tiles,
    /// Ladrillos a matajunta (3 hileras por ladrillo de ancho) con mortero (color2).
    Bricks,
    /// Ruido fractal: piedra, tierra, hormigón, óxido.
    Noise,
    /// Vetas de madera a lo largo de u (color2 = vetas).
    Wood,
    /// Lunares (color2).
    Dots,
    /// Una imagen PNG o JPEG (`image`), multiplicada por el color del material
    /// (blanco = la imagen tal cual).
    Image,
}

fn is_zero_u32(x: &u32) -> bool {
    *x == 0
}
fn white() -> Color {
    Color([1.0, 1.0, 1.0])
}
fn is_white(c: &Color) -> bool {
    *c == white()
}

/// Textura: un dibujo procedural que mezcla el color del material con
/// `color2`, o una imagen (`pattern: image`). Se repite `repeat` veces por
/// unidad de UV. Necesita UV (op uv; con uv size=1, una repetición por metro;
/// con unwrap, repeat 1 cubre la isla entera).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Texture {
    pub pattern: Pattern,
    /// Ruta de la imagen (pattern image), relativa a la carpeta de la escena.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default = "white", skip_serializing_if = "is_white")]
    pub color2: Color,
    /// Repeticiones por unidad de UV; 0 = automático (4 en los dibujos, 1 en
    /// las imágenes).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub repeat: u32,
    /// Relieve de 0 a 1 (mapa de normales a partir del dibujo o del brillo
    /// de la imagen).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub bump: f32,
    /// Variación de color entre piezas y manchas, de 0 a 1.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub variation: f32,
    /// Lado en píxeles de la imagen horneada; 0 = automático (512 en los
    /// dibujos; en las imágenes, el de la imagen por las repeticiones).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub size: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub seed: u32,
}

impl Texture {
    /// Repeticiones efectivas por unidad de UV.
    pub fn repeats(&self) -> u32 {
        match (self.repeat, self.pattern) {
            (0, Pattern::Image) => 1,
            (0, _) => 4,
            (n, _) => n,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.repeat > 256 {
            return Err("repeat va de 1 a 256 (0 = automático)".into());
        }
        if self.size != 0 && (!(16..=4096).contains(&self.size) || !self.size.is_power_of_two()) {
            return Err("size debe ser una potencia de 2 entre 16 y 4096 (0 = automático)".into());
        }
        if !(0.0..=1.0).contains(&self.bump) || !(0.0..=1.0).contains(&self.variation) {
            return Err("bump y variation van de 0 a 1".into());
        }
        match (self.pattern, &self.image) {
            (Pattern::Image, None) => Err("pattern image necesita image (ruta de un PNG o JPEG)".into()),
            (Pattern::Image, Some(path)) if path.trim().is_empty() => Err("image está vacía".into()),
            (Pattern::Image, Some(_)) | (_, None) => Ok(()),
            (_, Some(_)) => Err("image solo vale con pattern image".into()),
        }
    }
}

/// Material PBR metálico-rugoso (el de glTF).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub name: String,
    pub color: Color,
    /// 0 = dieléctrico (madera, plástico), 1 = metal.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub metallic: f32,
    /// 0 = espejo, 1 = mate.
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    /// Color que emite luz propia.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<Color>,
    /// 1 = opaco.
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    pub opacity: f32,
    /// Luz que atraviesa el material (vidrio, agua, gemas): 0 = nada, 1 =
    /// todo. A diferencia de `opacity`, la refracta según `ior` y la tiñe
    /// con el color.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub transmission: f32,
    /// Índice de refracción (1.5 vidrio, 1.33 agua, 2.42 diamante): cuánto
    /// dobla la luz y cuánto refleja de frente.
    #[serde(default = "default_ior", skip_serializing_if = "is_default_ior")]
    pub ior: f32,
    /// Grosor (m) con que los motores aproximan la refracción
    /// (KHR_materials_volume); sin él, el del objeto. 0 = pared fina: la luz
    /// pasa sin doblarse (una ventana hecha con un plano).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness: Option<f32>,
    /// Color que toma la luz tras recorrer `attenuation_distance` metros por
    /// dentro (vidrio verde, agua azul, zumo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attenuation_color: Option<Color>,
    /// Metros (1 si no se da).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attenuation_distance: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<Texture>,
    /// Mapa de normales (PNG o JPEG, espacio tangente, verde = +v como en
    /// glTF). Los mapas siguen las UV de las caras (con `uv_transform`, sin
    /// `repeat`) y sus rutas son relativas a la carpeta de la escena.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_map: Option<String>,
    /// Rugosidad en el verde y metálico en el azul (multiplican `roughness`
    /// y `metallic`), como en glTF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metal_rough_map: Option<String>,
    /// Oclusión ambiental en el rojo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion_map: Option<String>,
    /// Color emisivo (multiplica `emissive`, blanco si no hay).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_map: Option<String>,
    /// Cómo se usa la opacidad (`opacity` por el alfa de la imagen de la
    /// textura); sin él, blend si opacity < 1 y si no, opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_mode: Option<AlphaMode>,
    /// Con mask: por debajo de este alfa no se dibuja.
    #[serde(default = "half_f32", skip_serializing_if = "is_half_f32")]
    pub alpha_cutoff: f32,
    /// Desplaza, escala y gira las UV de todas las texturas del material
    /// (las de los mapas con `map_transforms`, no).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv_transform: Option<UvTransform>,
    /// Intensidad del mapa de normales (multiplica su x e y, como
    /// `normalTexture.scale` de glTF).
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    pub normal_scale: f32,
    /// Cuánto oscurece el mapa de oclusión (0 a 1, `occlusionTexture.strength`).
    #[serde(default = "one_f32", skip_serializing_if = "is_one_f32")]
    pub occlusion_strength: f32,
    /// Transformación de las UV propia de cada mapa (en vez de `uv_transform`).
    #[serde(default, skip_serializing_if = "MapTransforms::is_empty")]
    pub map_transforms: MapTransforms,
}

/// Transformaciones de las UV de los mapas que no siguen la del material
/// (un mapa de normales de detalle que se repite más que el color).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapTransforms {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<UvTransform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metal_rough: Option<UvTransform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion: Option<UvTransform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<UvTransform>,
}

impl MapTransforms {
    pub const NAMES: [&'static str; 4] = ["normal", "metal_rough", "occlusion", "emissive"];

    pub fn is_empty(&self) -> bool {
        *self == MapTransforms::default()
    }

    /// La del mapa `name` (uno de `NAMES`).
    pub fn get(&self, name: &str) -> Option<UvTransform> {
        match name {
            "normal" => self.normal,
            "metal_rough" => self.metal_rough,
            "occlusion" => self.occlusion,
            "emissive" => self.emissive,
            _ => None,
        }
    }

    pub fn slot(&mut self, name: &str) -> Option<&mut Option<UvTransform>> {
        match name {
            "normal" => Some(&mut self.normal),
            "metal_rough" => Some(&mut self.metal_rough),
            "occlusion" => Some(&mut self.occlusion),
            "emissive" => Some(&mut self.emissive),
            _ => None,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, UvTransform)> + '_ {
        Self::NAMES.into_iter().filter_map(|n| self.get(n).map(|t| (n, t)))
    }
}

fn default_ior() -> f32 {
    1.5
}

fn is_default_ior(x: &f32) -> bool {
    *x == 1.5
}

fn half_f32() -> f32 {
    0.5
}

fn is_half_f32(x: &f32) -> bool {
    *x == 0.5
}

/// Uso del alfa, como en glTF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    /// Sin transparencia.
    Opaque,
    /// Mezcla con lo de detrás (vidrio, humo).
    Blend,
    /// Recorte: cada punto se ve entero o no se ve (hojas, rejas).
    Mask,
}

impl AlphaMode {
    pub fn name(self) -> &'static str {
        match self {
            AlphaMode::Opaque => "opaque",
            AlphaMode::Blend => "blend",
            AlphaMode::Mask => "mask",
        }
    }
}

fn one2() -> [f32; 2] {
    [1.0, 1.0]
}

fn is_one2(x: &[f32; 2]) -> bool {
    *x == [1.0, 1.0]
}

fn is_zero2(x: &[f32; 2]) -> bool {
    *x == [0.0, 0.0]
}

/// Transformación de las UV (la de KHR_texture_transform, con v hacia
/// arriba): uv' = offset + giro(rotation) · (scale · uv).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UvTransform {
    #[serde(default, skip_serializing_if = "is_zero2")]
    pub offset: [f32; 2],
    #[serde(default = "one2", skip_serializing_if = "is_one2")]
    pub scale: [f32; 2],
    /// Grados, en sentido antihorario.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub rotation: f32,
}

impl Default for UvTransform {
    fn default() -> UvTransform {
        UvTransform { offset: [0.0; 2], scale: [1.0; 2], rotation: 0.0 }
    }
}

impl UvTransform {
    pub fn apply(&self, uv: [f32; 2]) -> [f32; 2] {
        let (s, c) = self.rotation.to_radians().sin_cos();
        let (x, y) = (uv[0] * self.scale[0], uv[1] * self.scale[1]);
        [self.offset[0] + c * x - s * y, self.offset[1] + s * x + c * y]
    }

    pub fn is_identity(&self) -> bool {
        *self == UvTransform::default()
    }
}

impl Material {
    pub fn new(name: impl Into<String>, color: Color) -> Material {
        Material {
            name: name.into(),
            color,
            metallic: 0.0,
            roughness: default_roughness(),
            emissive: None,
            opacity: 1.0,
            transmission: 0.0,
            ior: default_ior(),
            thickness: None,
            attenuation_color: None,
            attenuation_distance: None,
            texture: None,
            normal_map: None,
            metal_rough_map: None,
            occlusion_map: None,
            emissive_map: None,
            alpha_mode: None,
            alpha_cutoff: half_f32(),
            uv_transform: None,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            map_transforms: MapTransforms::default(),
        }
    }

    /// El modo de alfa efectivo.
    pub fn alpha(&self) -> AlphaMode {
        self.alpha_mode.unwrap_or(if self.opacity < 1.0 { AlphaMode::Blend } else { AlphaMode::Opaque })
    }

    /// Pared fina: la luz que lo atraviesa no se dobla.
    pub fn thin(&self) -> bool {
        self.thickness == Some(0.0)
    }

    /// Absorción por metro de cada canal (lineal) de lo que atraviesa su
    /// volumen, por `attenuation_color` y `attenuation_distance`.
    pub fn absorption(&self) -> Option<[f32; 3]> {
        let c = self.attenuation_color.filter(|_| self.transmission > 0.0 && !self.thin())?;
        let d = self.attenuation_distance.unwrap_or(1.0).max(1e-6);
        Some(c.linear().map(|x| -x.max(1e-4).ln() / d))
    }

    /// Modo de alfa en las vistas que no refractan (rasterizadas, visor): lo
    /// que transmite luz se mezcla como lo transparente.
    pub fn view_alpha(&self) -> AlphaMode {
        match self.alpha() {
            AlphaMode::Opaque if self.transmission > 0.0 => AlphaMode::Blend,
            mode => mode,
        }
    }

    /// Opacidad en esas vistas: la transmisión deja ver lo de detrás (sin
    /// doblarlo) y queda algo de la superficie para sus reflejos.
    pub fn view_opacity(&self) -> f32 {
        let base = if self.alpha() == AlphaMode::Opaque { 1.0 } else { self.opacity.clamp(0.0, 1.0) };
        base * (1.0 - 0.8 * self.transmission.clamp(0.0, 1.0))
    }

    /// La transformación con que se lee el mapa `name` ("normal",
    /// "metal_rough", "occlusion", "emissive").
    pub fn map_transform(&self, name: &str) -> UvTransform {
        self.map_transforms.get(name).or(self.uv_transform).unwrap_or_default()
    }

    /// Las UV con las que se leen sus texturas.
    pub fn uv(&self, uv: [f32; 2]) -> [f32; 2] {
        match &self.uv_transform {
            Some(t) => t.apply(uv),
            None => uv,
        }
    }

    /// Las rutas de sus mapas, con el nombre del campo.
    pub fn maps(&self) -> impl Iterator<Item = (&'static str, &String)> {
        [
            ("normal_map", &self.normal_map),
            ("metal_rough_map", &self.metal_rough_map),
            ("occlusion_map", &self.occlusion_map),
            ("emissive_map", &self.emissive_map),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.as_ref().map(|v| (k, v)))
    }

    /// Las rutas de sus mapas, para cambiarlas.
    pub fn maps_mut(&mut self) -> impl Iterator<Item = &mut String> {
        [&mut self.normal_map, &mut self.metal_rough_map, &mut self.occlusion_map, &mut self.emissive_map]
            .into_iter()
            .filter_map(Option::as_mut)
    }

    /// Todas las imágenes que lee: la de la textura y los mapas.
    pub fn images(&self) -> impl Iterator<Item = &String> {
        self.texture.as_ref().and_then(|t| t.image.as_ref()).into_iter().chain(self.maps().map(|(_, p)| p))
    }

    /// Las rutas de todas sus imágenes, para cambiarlas.
    pub fn images_mut(&mut self) -> Vec<&mut String> {
        let tex = self.texture.as_mut().and_then(|t| t.image.as_mut());
        let mut out: Vec<&mut String> = tex.into_iter().collect();
        out.extend([&mut self.normal_map, &mut self.metal_rough_map, &mut self.occlusion_map, &mut self.emissive_map]
            .into_iter()
            .filter_map(Option::as_mut));
        out
    }

    /// Necesita una imagen horneada para dibujarse (textura o mapas).
    pub fn has_images(&self) -> bool {
        self.texture.is_some() || self.maps().next().is_some()
    }
}

/// Mapa que se hornea a textura.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BakeMap {
    /// Normales de la superficie de `from` en el espacio tangente del objeto
    /// (MikkTSpace, verde = +v como en glTF).
    Normal,
    /// Oclusión ambiental (de `from`, o del propio objeto sin él).
    Ao,
    /// Color de la superficie (material, textura y color por vértice).
    Color,
}

impl BakeMap {
    pub fn name(self) -> &'static str {
        match self {
            BakeMap::Normal => "normal",
            BakeMap::Ao => "ao",
            BakeMap::Color => "color",
        }
    }
}

fn is_zero_f64(x: &f64) -> bool {
    *x == 0.0
}

/// Niveles de detalle para juegos: copias simplificadas de la malla (que
/// conservan UV, costuras y materiales) que se exportan con el objeto.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lod {
    /// Fracción de los triángulos del objeto que conserva cada nivel (LOD1,
    /// LOD2…), de mayor a menor; vacío = [0.5, 0.25, 0.125].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<f64>,
    /// Triángulos máximos del objeto (LOD0): analyze avisa si se pasa; 0 = sin límite.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub budget: u32,
}

impl Lod {
    pub const DEFAULT_LEVELS: [f64; 3] = [0.5, 0.25, 0.125];

    /// Fracciones efectivas.
    pub fn levels(&self) -> Vec<f64> {
        if self.levels.is_empty() {
            Lod::DEFAULT_LEVELS.to_vec()
        } else {
            self.levels.clone()
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.levels.len() > 6 {
            return Err("levels: como mucho 6 niveles".into());
        }
        let mut last = 1.0;
        for &r in &self.levels {
            if !(r > 0.0 && r < last) {
                return Err("levels: fracciones entre 0 y 1, cada una menor que la anterior".into());
            }
            last = r;
        }
        Ok(())
    }
}

/// Forma de la colisión de un objeto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CollisionShape {
    /// Caja alineada con los ejes del objeto.
    Box,
    /// Una envolvente convexa.
    #[default]
    Hull,
    /// Varias envolventes convexas que siguen los huecos (descomposición).
    Convex,
    /// La propia malla (cóncava; solo para cuerpos estáticos).
    Mesh,
}

impl CollisionShape {
    pub fn name(self) -> &'static str {
        match self {
            CollisionShape::Box => "box",
            CollisionShape::Hull => "hull",
            CollisionShape::Convex => "convex",
            CollisionShape::Mesh => "mesh",
        }
    }
}

/// Malla de colisión para motores de física.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Collision {
    #[serde(default)]
    pub shape: CollisionShape,
    /// convex: envolventes como mucho; 0 = 8.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub max_hulls: u32,
    /// Vértices como mucho en cada envolvente; 0 = 32.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub max_vertices: u32,
    /// convex: volumen de aire que se tolera en cada envolvente, como fracción
    /// del volumen del objeto; 0 = 0.03.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub concavity: f64,
}

impl Collision {
    pub fn max_hulls(&self) -> usize {
        if self.max_hulls == 0 { 8 } else { self.max_hulls as usize }
    }

    pub fn max_vertices(&self) -> usize {
        if self.max_vertices == 0 { 32 } else { self.max_vertices as usize }
    }

    pub fn concavity(&self) -> f64 {
        if self.concavity == 0.0 { 0.03 } else { self.concavity }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.max_hulls > 64 {
            return Err("max_hulls va de 1 a 64 (0 = 8)".into());
        }
        if self.max_vertices != 0 && !(8..=255).contains(&self.max_vertices) {
            return Err("max_vertices va de 8 a 255 (0 = 32)".into());
        }
        if !(0.0..1.0).contains(&self.concavity) {
            return Err("concavity va de 0 a 1 (0 = 0.03)".into());
        }
        Ok(())
    }
}

/// Horneado a textura sobre las UV del objeto (op uv con unwrap): copia el
/// detalle de objetos de alto detalle (`from`) a este, de pocos polígonos.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bake {
    /// Objetos de alto detalle superpuestos a este (suelen estar ocultos);
    /// sin ellos, se hornea el propio objeto (ao y color).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<String>,
    /// Mapas; vacío = normal y ao con from, ao sin él.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<BakeMap>,
    /// Lado de las imágenes en píxeles (potencia de 2); 0 = 1024.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub size: u32,
    /// Distancia máxima (m) entre esta superficie y la de `from`; 0 = automático
    /// (5 % de la diagonal del objeto).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub distance: f64,
    /// Alcance (m) de los rayos de la oclusión; 0 = automático (1/4 del objeto).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub ao_distance: f64,
    /// Rayos por píxel de la oclusión; 0 = 32.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub samples: u32,
    /// Jaula desde la que salen los rayos: vacío = a `distance` por la normal
    /// interpolada; `smooth` = por las normales promediadas en cada vértice
    /// (sin cortes en las aristas duras); otro = un objeto con la misma
    /// topología que este (los rayos van de él a esta superficie).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cage: String,
    /// Grupos que se hornean por separado: las caras de este objeto con una de
    /// estas etiquetas solo ven las de `from` con esa etiqueta o de un objeto
    /// con ese nombre; las demás, solo lo que no está en ningún grupo.
    #[serde(default, rename = "match", skip_serializing_if = "Vec::is_empty")]
    pub match_groups: Vec<String>,
    /// La jaula retocada a mano (pincel de la interfaz): metros de más o de
    /// menos sobre `distance` en cada punto de la superficie. Con `cage`
    /// vacío o `smooth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cage_offsets: Option<crate::CageOffsets>,
    /// Lo que añade una op ao con texture (no se guarda: sale de las ops,
    /// ver `Object::baking`).
    #[serde(skip)]
    #[schemars(skip)]
    pub ao_texture: Option<AoTexture>,
}

/// Oclusión por píxel que pide una op `ao` con `texture`: se hornea con el
/// objeto (`Object::baking`) con su fuerza, sus objetos que también tapan y
/// sus caras (el resto de la textura queda a 1).
#[derive(Clone, Debug, PartialEq)]
pub struct AoTexture {
    pub strength: f64,
    pub objects: Vec<String>,
    pub select: Selection,
}

impl Bake {
    /// Valor de `cage` para la jaula por normales promediadas.
    pub const SMOOTH_CAGE: &str = "smooth";

    pub fn new(from: Vec<String>) -> Bake {
        Bake {
            from,
            maps: Vec::new(),
            size: 0,
            distance: 0.0,
            ao_distance: 0.0,
            samples: 0,
            cage: String::new(),
            match_groups: Vec::new(),
            cage_offsets: None,
            ao_texture: None,
        }
    }

    /// Mapas efectivos, sin repetir y en orden normal, ao, color.
    pub fn maps(&self) -> Vec<BakeMap> {
        let all = [BakeMap::Normal, BakeMap::Ao, BakeMap::Color];
        if self.maps.is_empty() {
            return if self.from.is_empty() { vec![BakeMap::Ao] } else { vec![BakeMap::Normal, BakeMap::Ao] };
        }
        all.into_iter().filter(|m| self.maps.contains(m)).collect()
    }

    pub fn has(&self, map: BakeMap) -> bool {
        self.maps().contains(&map)
    }

    pub fn size(&self) -> u32 {
        if self.size == 0 {
            1024
        } else {
            self.size
        }
    }

    pub fn samples(&self) -> u32 {
        if self.samples == 0 {
            32
        } else {
            self.samples
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.size != 0 && (!(64..=4096).contains(&self.size) || !self.size.is_power_of_two()) {
            return Err("size debe ser una potencia de 2 entre 64 y 4096 (0 = 1024)".into());
        }
        if self.samples > 1024 {
            return Err("samples va de 1 a 1024 (0 = 32)".into());
        }
        if !(self.distance >= 0.0 && self.distance.is_finite())
            || !(self.ao_distance >= 0.0 && self.ao_distance.is_finite())
        {
            return Err("distance y ao_distance deben ser positivas (0 = automático)".into());
        }
        if self.from.is_empty() && self.maps.contains(&BakeMap::Normal) {
            return Err("el mapa normal necesita from (los objetos de alto detalle)".into());
        }
        if self.from.is_empty() && (!self.cage.is_empty() || !self.match_groups.is_empty() || self.cage_offsets.is_some()) {
            return Err("cage, cage_offsets y match necesitan from (los objetos de alto detalle)".into());
        }
        if let Some(c) = &self.cage_offsets {
            if self.cage_object().is_some() {
                return Err("cage_offsets retoca la jaula por normales: no va con una jaula objeto (muévela a ella)".into());
            }
            c.validate().map_err(|e| format!("cage_offsets: {e}"))?;
        }
        if let Some(g) = self.match_groups.iter().find(|g| g.trim().is_empty()) {
            return Err(format!("match: nombre vacío ('{g}')"));
        }
        for (i, g) in self.match_groups.iter().enumerate() {
            if self.match_groups[..i].contains(g) {
                return Err(format!("match: '{g}' está repetido"));
            }
        }
        Ok(())
    }

    /// El objeto que hace de jaula (None sin jaula o con `smooth`).
    pub fn cage_object(&self) -> Option<&str> {
        (!self.cage.is_empty() && self.cage != Self::SMOOTH_CAGE).then_some(self.cage.as_str())
    }
}

/// Punto con nombre de la caja de la malla para el pivote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PivotAnchor {
    /// Centro de la cara inferior (lo que se apoya en el suelo).
    Base,
    /// Centro de la caja.
    Center,
    /// Centro de la cara superior (lámparas que cuelgan).
    Top,
}

impl PivotAnchor {
    pub fn name(self) -> &'static str {
        match self {
            PivotAnchor::Base => "base",
            PivotAnchor::Center => "center",
            PivotAnchor::Top => "top",
        }
    }
}

/// Origen con el que se exporta el objeto (el punto sobre el que el motor lo
/// coloca, gira y escala), en el espacio de su malla. El objeto no se mueve:
/// al exportar, la malla se desplaza y la posición del nodo lo compensa.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, expecting = "pivot: \"base\", \"center\", \"top\" o un punto [x, y, z]")]
pub enum Pivot {
    Anchor(PivotAnchor),
    /// Punto en metros en el espacio de la malla.
    Point([f64; 3]),
}

impl Pivot {
    /// Texto corto: «base» o «[x, y, z]».
    pub fn label(&self) -> String {
        match self {
            Pivot::Anchor(a) => a.name().to_string(),
            Pivot::Point(p) => format!("[{}, {}, {}]", p[0], p[1], p[2]),
        }
    }
}

/// Un objeto: transformación, jerarquía y la lista de operaciones de su malla.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub name: String,
    /// Objeto padre: la transformación de este es relativa a la suya.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub position: [f64; 3],
    /// Grados; primero X, luego Y y luego Z.
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub rotation: [f64; 3],
    #[serde(default = "one3", skip_serializing_if = "is_one3")]
    pub scale: [f64; 3],
    /// Material de las caras que no tengan uno propio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// Sombreado suave entre caras que formen menos de este ángulo; sin él, plano.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smooth_angle: Option<f64>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub visible: bool,
    /// Reutiliza la malla de otro objeto (sin ops propias): ruedas, patas…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_of: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
    /// Horneado a textura (normal map, oclusión, color) sobre sus UV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bake: Option<Bake>,
    /// Niveles de detalle (LOD) y presupuesto de triángulos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lod: Option<Lod>,
    /// Malla de colisión para la física de los motores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collision: Option<Collision>,
    /// Origen al exportar; sin él, el del objeto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Pivot>,
    /// Huesos que deforman la malla.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton: Option<Skeleton>,
    /// Hueso del esqueleto del padre al que va pegado (una espada en la mano):
    /// lo sigue al animarse. Su transformación sigue siendo relativa al padre
    /// en reposo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    /// Formas clave: variantes de la malla que se mezclan con pesos (morph targets).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shape_keys: Vec<crate::ShapeKey>,
}

impl Object {
    pub fn new(name: impl Into<String>) -> Object {
        Object {
            name: name.into(),
            parent: None,
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            material: None,
            smooth_angle: None,
            visible: true,
            instance_of: None,
            ops: Vec::new(),
            bake: None,
            lod: None,
            collision: None,
            pivot: None,
            skeleton: None,
            bone: None,
            shape_keys: Vec::new(),
        }
    }

    pub fn shape_key(&self, name: &str) -> Option<&crate::ShapeKey> {
        self.shape_keys.iter().find(|k| k.name == name)
    }

    pub fn local_matrix(&self) -> glam::DMat4 {
        crate::trs_matrix(self.position, self.rotation, self.scale)
    }

    /// Lo que se hornea del objeto: su `bake` y, si una op `ao` lleva
    /// `texture`, el mapa de oclusión (con el alcance y los rayos de la op
    /// si el bake los deja automáticos). None si no hornea nada.
    pub fn baking(&self) -> Option<Bake> {
        let ao = self.ops.iter().rev().find_map(|op| match op {
            Op::Ao { distance, samples, strength, objects, texture: true, select } => {
                Some((*distance, *samples, AoTexture { strength: *strength, objects: objects.clone(), select: select.clone() }))
            }
            _ => None,
        });
        let Some((distance, samples, ao)) = ao else { return self.bake.clone() };
        let mut b = self.bake.clone().unwrap_or_else(|| Bake::new(Vec::new()));
        if !b.has(BakeMap::Ao) {
            b.maps.push(BakeMap::Ao);
        }
        if b.ao_distance == 0.0 {
            b.ao_distance = distance.unwrap_or(0.0);
        }
        if b.samples == 0 {
            b.samples = samples;
        }
        b.ao_texture = Some(ao);
        Some(b)
    }

    /// Objetos que usan las restricciones de su esqueleto (al posarse).
    pub fn pose_refs(&self) -> Vec<&str> {
        self.skeleton.iter().flat_map(|sk| sk.constraints.iter().filter_map(|c| c.object_ref())).collect()
    }

    /// Objetos que usa (como herramienta de sus ops o para hornear).
    pub fn object_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.ops.iter().flat_map(Op::object_refs).collect();
        out.extend(self.bake.iter().flat_map(|b| b.from.iter().map(String::as_str).chain(b.cage_object())));
        out
    }
}

fn default_fov() -> f64 {
    40.0
}

fn is_default_fov(x: &f64) -> bool {
    *x == 40.0
}

fn default_aspect() -> f64 {
    1.0
}

fn is_default_aspect(x: &f64) -> bool {
    *x == 1.0
}

/// Nombres de las vistas fijas de las vistas previas: una cámara no puede llamarse así.
pub const VIEW_NAMES: [&str; 10] =
    ["front", "back", "right", "left", "top", "bottom", "perspective", "uv", "bake", "turntable"];

/// Cámara guardada: un encuadre para las vistas previas (por su nombre), la
/// interfaz y el .glb.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub name: String,
    /// Dónde está, en metros.
    pub position: [f64; 3],
    /// Punto al que mira.
    pub target: [f64; 3],
    /// Campo de visión vertical en grados.
    #[serde(default = "default_fov", skip_serializing_if = "is_default_fov")]
    pub fov: f64,
    /// Ancho entre alto de la imagen (16/9 = 1.778); 1 = cuadrada.
    #[serde(default = "default_aspect", skip_serializing_if = "is_default_aspect")]
    pub aspect: f64,
}

impl Camera {
    pub fn new(name: impl Into<String>, position: [f64; 3], target: [f64; 3]) -> Camera {
        Camera { name: name.into(), position, target, fov: default_fov(), aspect: 1.0 }
    }

    /// Dirección en la que mira (unitaria).
    pub fn forward(&self) -> glam::DVec3 {
        (glam::DVec3::from_array(self.target) - glam::DVec3::from_array(self.position)).normalize_or_zero()
    }

    /// Ancho y alto en píxeles de una imagen de esta cámara cuyo lado mayor es `size`.
    pub fn image_size(&self, size: u32) -> (u32, u32) {
        let a = if self.aspect.is_finite() { self.aspect.clamp(0.25, 4.0) } else { 1.0 };
        if a >= 1.0 {
            (size, ((size as f64 / a).round() as u32).max(1))
        } else {
            (((size as f64 * a).round() as u32).max(1), size)
        }
    }

    /// Vector arriba de la imagen: +Y salvo que mire en vertical (entonces -Z o +Z).
    pub fn up(&self) -> glam::DVec3 {
        let f = self.forward();
        if f.cross(glam::DVec3::Y).length() > 1e-6 {
            glam::DVec3::Y
        } else if f.y < 0.0 {
            -glam::DVec3::Z
        } else {
            glam::DVec3::Z
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.position.iter().chain(&self.target).all(|x| x.is_finite()) {
            return Err("position y target deben ser finitos".into());
        }
        if self.forward() == glam::DVec3::ZERO {
            return Err("position y target no pueden coincidir".into());
        }
        if !(1.0..=170.0).contains(&self.fov) {
            return Err("fov va de 1 a 170 grados".into());
        }
        if !(0.25..=4.0).contains(&self.aspect) {
            return Err("aspect (ancho/alto) va de 0.25 a 4".into());
        }
        Ok(())
    }
}

/// Cielo procedural para la iluminación de entorno.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvPreset {
    /// Estudio gris con tres focos suaves (principal, relleno y contraluz).
    #[default]
    Studio,
    /// Exterior de día: cielo azul y sol alto.
    Sky,
    /// Atardecer: horizonte anaranjado y sol bajo.
    Sunset,
    /// Nublado: luz blanca y suave desde arriba.
    Overcast,
}

impl EnvPreset {
    pub const ALL: [EnvPreset; 4] = [EnvPreset::Studio, EnvPreset::Sky, EnvPreset::Sunset, EnvPreset::Overcast];

    pub fn name(self) -> &'static str {
        match self {
            EnvPreset::Studio => "studio",
            EnvPreset::Sky => "sky",
            EnvPreset::Sunset => "sunset",
            EnvPreset::Overcast => "overcast",
        }
    }
}

fn is_default_preset(p: &EnvPreset) -> bool {
    *p == EnvPreset::Studio
}

/// Iluminación de entorno (HDRI): un cielo que ilumina y se refleja en todo,
/// en el visor y en las vistas previas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    /// Cielo procedural (si no hay `image`).
    #[serde(default, skip_serializing_if = "is_default_preset")]
    pub preset: EnvPreset,
    /// Imagen equirectangular .hdr (Radiance) o .exr (OpenEXR), relativa a la carpeta de la escena.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Giro del entorno alrededor de Y, en grados.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub rotation: f64,
    /// Multiplica la luz (1 = tal cual).
    #[serde(default = "one_f64", skip_serializing_if = "is_one_f64")]
    pub intensity: f64,
    /// Se ve de fondo (si no, el fondo gris de siempre).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
}

fn one_f64() -> f64 {
    1.0
}

fn is_one_f64(x: &f64) -> bool {
    *x == 1.0
}

impl Default for Environment {
    fn default() -> Self {
        Environment { preset: EnvPreset::Studio, image: None, rotation: 0.0, intensity: 1.0, background: false }
    }
}

impl Environment {
    pub fn validate(&self) -> Result<(), String> {
        if !(self.intensity > 0.0 && self.intensity <= 100.0) {
            return Err("intensity va de 0 a 100".into());
        }
        if !self.rotation.is_finite() {
            return Err("rotation no es finita".into());
        }
        match &self.image {
            Some(p) if !p.to_lowercase().ends_with(".hdr") && !p.to_lowercase().ends_with(".exr") => {
                Err("image debe ser un .hdr (Radiance RGBE) o un .exr (OpenEXR)".into())
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    #[serde(default = "format_version")]
    pub format: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<Material>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<Object>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<Camera>,
    /// Iluminación de entorno; sin ella, la luz neutra de siempre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<Animation>,
    /// Carpeta del archivo de la escena (para las rutas relativas de las
    /// imágenes); no se guarda.
    #[serde(skip)]
    #[schemars(skip)]
    pub base_dir: Option<std::path::PathBuf>,
}

impl Document {
    pub fn new(name: impl Into<String>) -> Document {
        Document {
            format: FORMAT_VERSION,
            name: name.into(),
            materials: Vec::new(),
            objects: Vec::new(),
            cameras: Vec::new(),
            environment: None,
            animations: Vec::new(),
            base_dir: None,
        }
    }

    pub fn from_json(text: &str) -> Result<Document, String> {
        let doc: Document = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if doc.format > FORMAT_VERSION {
            return Err(format!(
                "formato {} más nuevo que el soportado ({FORMAT_VERSION})",
                doc.format
            ));
        }
        Ok(doc)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("una escena siempre se puede serializar") + "\n"
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Document, String> {
        let text = std::fs::read_to_string(path.as_ref()).map_err(|e| e.to_string())?;
        let mut doc = Document::from_json(&text)?;
        doc.base_dir = Some(Document::folder_of(path.as_ref()));
        Ok(doc)
    }

    /// Carpeta de un archivo de escena ("." si la ruta no tiene).
    pub fn folder_of(path: &Path) -> std::path::PathBuf {
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => std::path::PathBuf::from("."),
        }
    }

    /// Ruta de un archivo que la escena nombra (relativa a su carpeta).
    pub fn asset_path(&self, name: &str) -> std::path::PathBuf {
        let p = Path::new(name);
        match &self.base_dir {
            Some(dir) if p.is_relative() => dir.join(p),
            _ => p.to_path_buf(),
        }
    }

    /// Guarda de forma atómica (archivo temporal + renombrado) para que quien
    /// vigile el archivo nunca lea uno a medio escribir.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), String> {
        let path = path.as_ref();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    pub fn object(&self, name: &str) -> Option<&Object> {
        self.objects.iter().find(|o| o.name == name)
    }

    pub fn object_index(&self, name: &str) -> Option<usize> {
        self.objects.iter().position(|o| o.name == name)
    }

    /// El esqueleto que mueve al objeto `i`: el suyo o, si es una instancia,
    /// el de su original (comparten malla y pesos; cada uno se anima aparte).
    pub fn skeleton_of(&self, i: usize) -> Option<&crate::Skeleton> {
        let o = self.objects.get(i)?;
        match &o.instance_of {
            Some(s) => self.object(s)?.skeleton.as_ref(),
            None => o.skeleton.as_ref(),
        }
    }

    /// Formas clave de la malla del objeto `i` (las del original si es una instancia).
    pub fn shape_keys_of(&self, i: usize) -> &[crate::ShapeKey] {
        let Some(o) = self.objects.get(i) else { return &[] };
        match &o.instance_of {
            Some(s) => self.object(s).map_or(&[], |s| &s.shape_keys[..]),
            None => &o.shape_keys,
        }
    }

    /// Como `skeleton_of`, por nombre.
    pub fn skeleton_named(&self, name: &str) -> Option<&crate::Skeleton> {
        self.skeleton_of(self.object_index(name)?)
    }

    pub fn material(&self, name: &str) -> Option<&Material> {
        self.materials.iter().find(|m| m.name == name)
    }

    pub fn animation(&self, name: &str) -> Option<&Animation> {
        self.animations.iter().find(|a| a.name == name)
    }

    /// Una animación por su nombre, con un error que lista las que hay.
    pub fn find_animation(&self, name: &str) -> Result<&Animation, String> {
        self.animation(name).ok_or_else(|| {
            if self.animations.is_empty() {
                format!("no existe la animación '{name}' (la escena no tiene animaciones)")
            } else {
                let names: Vec<&str> = self.animations.iter().map(|a| a.name.as_str()).collect();
                format!("no existe la animación '{name}'; animaciones: {}", names.join(", "))
            }
        })
    }

    pub fn camera(&self, name: &str) -> Option<&Camera> {
        self.cameras.iter().find(|c| c.name == name)
    }

    pub fn unique_camera_name(&self, base: &str) -> String {
        unique_name(base, |n| self.camera(n).is_some() || VIEW_NAMES.contains(&n))
    }

    pub fn children(&self, name: &str) -> Vec<&Object> {
        self.objects
            .iter()
            .filter(|o| o.parent.as_deref() == Some(name))
            .collect()
    }

    /// `base` si está libre; si no, `base.001`, `base.002`…
    pub fn unique_object_name(&self, base: &str) -> String {
        unique_name(base, |n| self.object(n).is_some())
    }

    pub fn unique_material_name(&self, base: &str) -> String {
        unique_name(base, |n| self.material(n).is_some())
    }

    /// Renombra un objeto; sus hijos e instancias siguen apuntando a él.
    pub fn rename_object(&mut self, old: &str, new: &str) -> Result<(), String> {
        let i = self
            .object_index(old)
            .ok_or_else(|| format!("no existe el objeto '{old}'"))?;
        if new == old {
            return Ok(());
        }
        if new.trim().is_empty() {
            return Err("el nombre no puede estar vacío".into());
        }
        if self.object(new).is_some() {
            return Err(format!("ya existe un objeto '{new}'"));
        }
        for o in &mut self.objects {
            if o.parent.as_deref() == Some(old) {
                o.parent = Some(new.to_string());
            }
            if o.instance_of.as_deref() == Some(old) {
                o.instance_of = Some(new.to_string());
            }
            for op in &mut o.ops {
                op.rename_object(old, new);
            }
            for c in o.skeleton.iter_mut().flat_map(|sk| sk.constraints.iter_mut()) {
                if let Some(target) = c.object_ref_mut().filter(|t| *t == old) {
                    *target = new.to_string();
                }
            }
            if let Some(bake) = &mut o.bake {
                let cage = bake.cage_object().is_some();
                for f in bake.from.iter_mut().chain(cage.then_some(&mut bake.cage)) {
                    if f == old {
                        *f = new.to_string();
                    }
                }
            }
        }
        for t in self.animations.iter_mut().flat_map(|a| a.tracks.iter_mut()) {
            if t.object == old {
                t.object = new.to_string();
            }
        }
        self.objects[i].name = new.to_string();
        Ok(())
    }

    /// Renombra un hueso del esqueleto de un objeto: sus hijos, los objetos
    /// pegados a él, sus asignaciones y sus pistas de animación lo siguen.
    /// Cambia el nombre de una forma clave y el de sus claves en las pistas
    /// del objeto y de sus instancias.
    pub fn rename_shape_key(&mut self, object: &str, old: &str, new: &str) -> Result<(), String> {
        let i = self.object_index(object).ok_or_else(|| format!("no existe el objeto '{object}'"))?;
        let keys = &mut self.objects[i].shape_keys;
        let k = keys.iter().position(|k| k.name == old).ok_or_else(|| format!("no existe la forma clave '{old}'"))?;
        if new == old {
            return Ok(());
        }
        if new.trim().is_empty() {
            return Err("el nombre no puede estar vacío".into());
        }
        if keys.iter().any(|k| k.name == new) {
            return Err(format!("ya existe una forma clave '{new}'"));
        }
        keys[k].name = new.to_string();
        let users: Vec<String> = self
            .objects
            .iter()
            .filter(|o| o.name == object || o.instance_of.as_deref() == Some(object))
            .map(|o| o.name.clone())
            .collect();
        for t in self.animations.iter_mut().flat_map(|a| a.tracks.iter_mut()) {
            if users.contains(&t.object) {
                if let Some(keys) = t.shapes.remove(old) {
                    t.shapes.insert(new.to_string(), keys);
                }
            }
        }
        Ok(())
    }

    pub fn rename_bone(&mut self, object: &str, old: &str, new: &str) -> Result<(), String> {
        let i = self.object_index(object).ok_or_else(|| format!("no existe el objeto '{object}'"))?;
        let sk = self.objects[i].skeleton.as_mut().ok_or_else(|| format!("'{object}' no tiene skeleton"))?;
        let b = sk.bone_index(old).ok_or_else(|| format!("no existe el hueso '{old}'"))?;
        if new == old {
            return Ok(());
        }
        if new.trim().is_empty() {
            return Err("el nombre no puede estar vacío".into());
        }
        if sk.bone(new).is_some() {
            return Err(format!("ya existe un hueso '{new}'"));
        }
        sk.bones[b].name = new.to_string();
        for bone in &mut sk.bones {
            if bone.parent.as_deref() == Some(old) {
                bone.parent = Some(new.to_string());
            }
        }
        for a in &mut sk.assign {
            if a.bone == old {
                a.bone = new.to_string();
            }
        }
        if let Some(p) = &mut sk.paint {
            p.rename_bone(old, new);
        }
        // Las restricciones sin name se llaman como su hueso: sus pesos animados lo siguen.
        let renamed_id = sk.constraints.iter().any(|c| c.named_by_bone() && c.bone() == old);
        for c in &mut sk.constraints {
            for name in c.bone_refs_mut() {
                if name == old {
                    *name = new.to_string();
                }
            }
        }
        // El objeto y sus instancias (usan el mismo esqueleto).
        let users: Vec<String> = self
            .objects
            .iter()
            .filter(|o| o.name == object || o.instance_of.as_deref() == Some(object))
            .map(|o| o.name.clone())
            .collect();
        let uses = |name: &str| users.iter().any(|u| u == name);
        for o in &mut self.objects {
            if o.parent.as_deref().is_some_and(uses) && o.bone.as_deref() == Some(old) {
                o.bone = Some(new.to_string());
            }
        }
        for t in self.animations.iter_mut().flat_map(|a| a.tracks.iter_mut()) {
            if uses(&t.object) && t.bone.as_deref() == Some(old) {
                t.bone = Some(new.to_string());
            }
            if uses(&t.object) && renamed_id {
                if let Some(keys) = t.constraints.remove(old) {
                    t.constraints.insert(new.to_string(), keys);
                }
            }
        }
        Ok(())
    }

    /// Pasa la escala de un objeto a su malla (una op scale al final) y a sus
    /// hijos, que quedan donde estaban: el objeto acaba con escala 1. Se niega
    /// si el resultado no sería igual: instancias suyas o que él lo sea, ops
    /// que leen otros objetos, claves de su escala o, con escala no uniforme,
    /// hijos girados o huesos con roll. Devuelve un resumen.
    pub fn apply_scale(&mut self, name: &str) -> Result<String, String> {
        let i = self.object_index(name).ok_or_else(|| format!("no existe el objeto '{name}'"))?;
        let o = &self.objects[i];
        let s = o.scale;
        if s == [1.0; 3] {
            return Ok(format!("'{name}' ya tiene escala 1"));
        }
        let uniform = s[0] == s[1] && s[1] == s[2];
        let refuse = |why: &str| Err(format!("no se puede aplicar la escala de '{name}': {why}"));
        if o.instance_of.is_some() {
            return refuse("es una instancia (aplícala al original)");
        }
        if let Some(other) = self.objects.iter().find(|x| x.instance_of.as_deref() == Some(name)) {
            return refuse(&format!("'{}' es instancia suya", other.name));
        }
        if o.ops.iter().any(|op| !op.object_refs().is_empty()) {
            return refuse("tiene ops que leen otros objetos");
        }
        if o.shape_keys.iter().any(|k| !k.ops.is_empty()) {
            // Sus ops van después de la escala que se añade, en otras medidas.
            return refuse("tiene formas clave con ops");
        }
        let own_scale_keys = |a: &Animation| a.tracks.iter().any(|t| t.object == name && t.bone.is_none() && !t.scale.is_empty());
        if let Some(a) = self.animations.iter().find(|a| own_scale_keys(a)) {
            return refuse(&format!("la animación '{}' anima su escala", a.name));
        }
        if !uniform {
            if let Some(c) = self.objects.iter().find(|c| c.parent.as_deref() == Some(name) && c.rotation != [0.0; 3]) {
                return refuse(&format!("la escala no es uniforme y su hijo '{}' está girado", c.name));
            }
            if o.skeleton.as_ref().is_some_and(|sk| sk.bones.iter().any(|b| b.roll.is_some())) {
                return refuse("la escala no es uniforme y tiene huesos con roll");
            }
        }
        let mul = |v: &mut [f64; 3]| (0..3).for_each(|k| v[k] *= s[k]);
        let o = &mut self.objects[i];
        o.scale = [1.0; 3];
        if !o.ops.is_empty() {
            o.ops.push(Op::Scale { factor: s, pivot: Some([0.0; 3]), falloff: None, mask: None, select: Selection::default() });
        }
        if let Some(Pivot::Point(p)) = &mut o.pivot {
            mul(p);
        }
        if let Some(sk) = &mut o.skeleton {
            for b in &mut sk.bones {
                mul(&mut b.head);
                mul(&mut b.tail);
            }
            if let Some(p) = &mut sk.paint {
                p.surface.scale(s);
            }
        }
        // Lo esculpido de las formas y la jaula retocada van después de la escala.
        for k in &mut o.shape_keys {
            if let Some(sc) = &mut k.sculpt {
                sc.scale(s);
            }
        }
        if let Some(c) = o.bake.as_mut().and_then(|b| b.cage_offsets.as_mut()) {
            c.scale(s);
        }
        let mut children = Vec::new();
        for c in self.objects.iter_mut().filter(|c| c.parent.as_deref() == Some(name)) {
            mul(&mut c.position);
            mul(&mut c.scale);
            children.push(c.name.clone());
        }
        for t in self.animations.iter_mut().flat_map(|a| a.tracks.iter_mut()) {
            if t.object == name && t.bone.is_some() {
                t.position.iter_mut().for_each(|k| mul(&mut k.1));
            } else if children.contains(&t.object) {
                t.position.iter_mut().for_each(|k| mul(&mut k.1));
                t.scale.iter_mut().for_each(|k| mul(&mut k.1));
            }
        }
        let mut out = format!("Escala [{}, {}, {}] aplicada a '{name}'", s[0], s[1], s[2]);
        if !children.is_empty() {
            out += &format!(" y a sus hijos ({})", children.join(", "));
        }
        Ok(out)
    }

    /// Borra un objeto (con `recursive`, también sus descendientes). Devuelve los
    /// nombres borrados. Se niega si otro objeto lo usa como instance_of.
    pub fn remove_object(&mut self, name: &str, recursive: bool) -> Result<Vec<String>, String> {
        if self.object(name).is_none() {
            return Err(format!("no existe el objeto '{name}'"));
        }
        let mut doomed = vec![name.to_string()];
        let mut k = 0;
        while k < doomed.len() {
            let children: Vec<String> = self
                .children(&doomed[k])
                .iter()
                .map(|c| c.name.clone())
                .filter(|c| !doomed.contains(c))
                .collect();
            if !children.is_empty() && !recursive {
                return Err(format!(
                    "'{}' tiene hijos ({}); usa recursive=true o cámbiales el padre",
                    doomed[k],
                    children.join(", ")
                ));
            }
            doomed.extend(children);
            k += 1;
        }
        let instances: Vec<&str> = self
            .objects
            .iter()
            .filter(|o| {
                o.instance_of.as_ref().is_some_and(|s| doomed.contains(s))
                    && !doomed.contains(&o.name)
            })
            .map(|o| o.name.as_str())
            .collect();
        if !instances.is_empty() {
            return Err(format!("lo usan como instance_of: {}", instances.join(", ")));
        }
        let cutters: Vec<&str> = self
            .objects
            .iter()
            .filter(|o| {
                !doomed.contains(&o.name)
                    && o.object_refs().iter().any(|t| doomed.iter().any(|d| d == t))
            })
            .map(|o| o.name.as_str())
            .collect();
        if !cutters.is_empty() {
            return Err(format!("lo usan otros objetos (boolean, ao o bake): {}", cutters.join(", ")));
        }
        let watchers: Vec<&str> = self
            .objects
            .iter()
            .filter(|o| !doomed.contains(&o.name) && o.pose_refs().iter().any(|t| doomed.iter().any(|d| d == t)))
            .map(|o| o.name.as_str())
            .collect();
        if !watchers.is_empty() {
            return Err(format!("lo miran restricciones look_at de: {}", watchers.join(", ")));
        }
        self.objects.retain(|o| !doomed.contains(&o.name));
        // Sus pistas de animación se van con ellos.
        for a in &mut self.animations {
            a.tracks.retain(|t| !doomed.contains(&t.object));
        }
        Ok(doomed)
    }

    /// Renombra un material y todas sus referencias.
    pub fn rename_material(&mut self, old: &str, new: &str) -> Result<(), String> {
        let i = self
            .materials
            .iter()
            .position(|m| m.name == old)
            .ok_or_else(|| format!("no existe el material '{old}'"))?;
        if new == old {
            return Ok(());
        }
        if new.trim().is_empty() {
            return Err("el nombre no puede estar vacío".into());
        }
        if self.material(new).is_some() {
            return Err(format!("ya existe un material '{new}'"));
        }
        for o in &mut self.objects {
            if o.material.as_deref() == Some(old) {
                o.material = Some(new.to_string());
            }
            for op in &mut o.ops {
                op.rename_material(old, new);
            }
        }
        self.materials[i].name = new.to_string();
        Ok(())
    }

    /// Objetos que usan el material (como material del objeto o en sus ops).
    pub fn material_users(&self, material: &str) -> Vec<&str> {
        self.objects
            .iter()
            .filter(|o| {
                o.material.as_deref() == Some(material)
                    || o.ops.iter().any(|op| op.uses_material(material))
            })
            .map(|o| o.name.as_str())
            .collect()
    }

    /// Matriz de los padres de un objeto (la que convierte su espacio local en el
    /// del mundo, sin su propia transformación). Identidad si no tiene padre.
    pub fn parent_matrix(&self, name: &str) -> glam::DMat4 {
        let mut m = glam::DMat4::IDENTITY;
        let mut parent = self.object(name).and_then(|o| o.parent.as_deref());
        let mut steps = 0;
        while let Some(p) = parent.and_then(|n| self.object(n)) {
            m = p.local_matrix() * m;
            parent = p.parent.as_deref();
            steps += 1;
            if steps > self.objects.len() {
                break;
            }
        }
        m
    }

    /// Descendientes de un objeto (hijos, nietos…).
    pub fn descendants<'a>(&'a self, name: &'a str) -> Vec<&'a str> {
        let mut out: Vec<&str> = vec![name];
        let mut k = 0;
        while k < out.len() && out.len() <= self.objects.len() {
            for c in self.children(out[k]) {
                if !out.contains(&c.name.as_str()) {
                    out.push(&c.name);
                }
            }
            k += 1;
        }
        out.remove(0);
        out
    }

    /// Padres de un objeto, del más cercano a la raíz (corta en un ciclo).
    pub fn ancestors(&self, name: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let mut cur = self.object(name).and_then(|o| o.parent.as_deref());
        while let Some(p) = cur {
            if out.contains(&p) || out.len() > self.objects.len() {
                break;
            }
            out.push(p);
            cur = self.object(p).and_then(|o| o.parent.as_deref());
        }
        out
    }

    /// Problemas de estructura (nombres, referencias, ciclos). Los errores de las
    /// operaciones se detectan al evaluar la malla.
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut seen = HashSet::new();
        for m in &self.materials {
            if m.name.trim().is_empty() {
                problems.push("hay un material sin nombre".into());
            } else if !seen.insert(m.name.as_str()) {
                problems.push(format!("material repetido '{}'", m.name));
            }
            if !(0.0..=1.0).contains(&m.metallic)
                || !(0.0..=1.0).contains(&m.roughness)
                || !(0.0..=1.0).contains(&m.opacity)
            {
                problems.push(format!(
                    "material '{}': metallic, roughness y opacity van de 0 a 1",
                    m.name
                ));
            }
            if !(0.0..=1.0).contains(&m.transmission) {
                problems.push(format!("material '{}': transmission va de 0 a 1", m.name));
            }
            if !(1.0..=4.0).contains(&m.ior) {
                problems.push(format!("material '{}': ior va de 1 a 4 (vidrio 1.5)", m.name));
            }
            if m.thickness.is_some_and(|t| !(t.is_finite() && t >= 0.0)) {
                problems.push(format!("material '{}': thickness es 0 (pared fina) o más", m.name));
            }
            if m.attenuation_distance.is_some_and(|d| !(d.is_finite() && d > 0.0)) {
                problems.push(format!("material '{}': attenuation_distance es mayor que 0", m.name));
            }
            if let Some(Err(e)) = m.texture.as_ref().map(Texture::validate) {
                problems.push(format!("material '{}': texture: {e}", m.name));
            }
            for (field, path) in m.maps() {
                if path.trim().is_empty() {
                    problems.push(format!("material '{}': {field} está vacío", m.name));
                }
            }
            for image in m.images() {
                let path = self.asset_path(image);
                if self.base_dir.is_some() && !image.trim().is_empty() && !path.is_file() {
                    problems.push(format!("material '{}': no existe la imagen {}", m.name, path.display()));
                }
            }
            if !(0.0..=1.0).contains(&m.alpha_cutoff) {
                problems.push(format!("material '{}': alpha_cutoff va de 0 a 1", m.name));
            }
            let transforms = m.uv_transform.map(|t| ("uv_transform".to_string(), t));
            for (field, t) in transforms.into_iter().chain(m.map_transforms.iter().map(|(k, t)| (format!("map_transforms.{k}"), t))) {
                let finite = t.offset.iter().chain(&t.scale).chain([&t.rotation]).all(|x| x.is_finite());
                if !finite || t.scale.contains(&0.0) {
                    problems.push(format!("material '{}': {field} necesita números finitos y scale distinto de 0", m.name));
                }
            }
            if !m.normal_scale.is_finite() {
                problems.push(format!("material '{}': normal_scale tiene que ser un número", m.name));
            }
            if !(0.0..=1.0).contains(&m.occlusion_strength) {
                problems.push(format!("material '{}': occlusion_strength va de 0 a 1", m.name));
            }
        }

        let by_name: HashMap<&str, &Object> = self
            .objects
            .iter()
            .map(|o| (o.name.as_str(), o))
            .collect();
        let mut seen = HashSet::new();
        for o in &self.objects {
            let who = format!("objeto '{}'", o.name);
            if o.name.trim().is_empty() {
                problems.push("hay un objeto sin nombre".into());
            } else if !seen.insert(o.name.as_str()) {
                problems.push(format!("objeto repetido '{}'", o.name));
            }
            if let Some(parent) = &o.parent {
                if !by_name.contains_key(parent.as_str()) {
                    problems.push(format!("{who}: no existe el padre '{parent}'"));
                }
            }
            if let Some(source) = &o.instance_of {
                match by_name.get(source.as_str()) {
                    None => problems.push(format!("{who}: no existe '{source}' (instance_of)")),
                    Some(s) if s.instance_of.is_some() => problems.push(format!(
                        "{who}: '{source}' ya es una instancia; apunta al original"
                    )),
                    Some(_) => {}
                }
                if !o.ops.is_empty() {
                    problems.push(format!(
                        "{who}: una instancia no puede tener ops propias (usa la malla de '{source}')"
                    ));
                }
            }
            for (k, op) in o.ops.iter().enumerate() {
                if let Err(e) = op.validate() {
                    problems.push(format!("{who}: op {k} ({}): {e}", op.name()));
                }
                for tool in op.object_refs() {
                    if tool == o.name {
                        problems.push(format!("{who}: {} no puede usar el propio objeto", op.name()));
                    } else if !by_name.contains_key(tool) {
                        problems.push(format!("{who}: no existe '{tool}' (usado por {})", op.name()));
                    }
                }
            }
            if o.ops.iter().filter(|op| matches!(op, Op::Ao { texture: true, .. })).count() > 1 {
                problems.push(format!("{who}: solo puede haber una op ao con texture"));
            }
            if let Some(bake) = &o.bake {
                if let Err(e) = bake.validate() {
                    problems.push(format!("{who}: bake: {e}"));
                }
                if o.instance_of.is_some() {
                    problems.push(format!("{who}: bake va en el objeto original, no en una instancia"));
                }
                for f in &bake.from {
                    if *f == o.name {
                        problems.push(format!("{who}: bake: from no puede ser el propio objeto (déjalo vacío)"));
                    } else if !by_name.contains_key(f.as_str()) {
                        problems.push(format!("{who}: bake: no existe '{f}'"));
                    }
                }
                if let Some(c) = bake.cage_object() {
                    if c == o.name {
                        problems.push(format!("{who}: bake: la jaula no puede ser el propio objeto"));
                    } else if !by_name.contains_key(c) {
                        problems.push(format!(
                            "{who}: bake: cage es '{}' o un objeto con la misma topología, y no existe '{c}'",
                            Bake::SMOOTH_CAGE
                        ));
                    } else if bake.from.iter().any(|f| f == c) {
                        problems.push(format!("{who}: bake: la jaula '{c}' no puede estar también en from"));
                    }
                }
            }
            if let Some(c) = &o.collision {
                if let Err(e) = c.validate() {
                    problems.push(format!("{who}: collision: {e}"));
                }
                if o.instance_of.is_some() {
                    problems.push(format!("{who}: collision va en el objeto original, no en una instancia"));
                }
            }
            if let Some(lod) = &o.lod {
                if let Err(e) = lod.validate() {
                    problems.push(format!("{who}: lod: {e}"));
                }
                if o.instance_of.is_some() {
                    problems.push(format!("{who}: lod va en el objeto original, no en una instancia"));
                }
            }
            match o.pivot {
                Some(_) if o.instance_of.is_some() => problems
                    .push(format!("{who}: pivot va en el objeto original, no en una instancia (comparten la malla)")),
                Some(Pivot::Point(p)) if !p.iter().all(|x| x.is_finite()) => {
                    problems.push(format!("{who}: pivot no finito"))
                }
                _ => {}
            }
            if let Some(sk) = &o.skeleton {
                if let Err(e) = sk.validate() {
                    problems.push(format!("{who}: skeleton: {e}"));
                }
                if o.instance_of.is_some() {
                    problems.push(format!("{who}: skeleton va en el objeto original, no en una instancia"));
                }
                for target in o.pose_refs() {
                    // Uno que cuelga de él (o de una instancia suya) se movería con la pose que decide.
                    let users = |n: &str| {
                        n == o.name || by_name.get(n).is_some_and(|u| u.instance_of.as_deref() == Some(o.name.as_str()))
                    };
                    if !by_name.contains_key(target) {
                        problems.push(format!("{who}: look_at: no existe el objeto '{target}'"));
                    } else if users(target) || self.ancestors(target).into_iter().any(users) {
                        problems.push(format!(
                            "{who}: look_at: '{target}' no puede ser el propio objeto ni colgar de él (ni de sus instancias)"
                        ));
                    }
                }
            }
            let mut keys = HashSet::new();
            for k in &o.shape_keys {
                if k.name.trim().is_empty() {
                    problems.push(format!("{who}: hay una forma clave sin nombre"));
                } else if !keys.insert(k.name.as_str()) {
                    problems.push(format!("{who}: forma clave repetida '{}'", k.name));
                }
                if let Err(e) = k.validate(&o.ops) {
                    problems.push(format!("{who}: forma clave '{}': {e}", k.name));
                }
            }
            if o.instance_of.is_some() && !o.shape_keys.is_empty() {
                problems.push(format!("{who}: shape_keys va en el objeto original, no en una instancia"));
            }
            if let Some(bone) = &o.bone {
                match o.parent.as_deref().and_then(|p| by_name.get(p)) {
                    None => problems.push(format!("{who}: bone '{bone}' necesita un padre con skeleton")),
                    Some(p) => match self.skeleton_named(&p.name) {
                        None => problems.push(format!("{who}: bone: el padre '{}' no tiene skeleton", p.name)),
                        Some(sk) if sk.bone(bone).is_none() => problems.push(format!(
                            "{who}: no existe el hueso '{bone}' en '{}'; huesos: {}",
                            p.name,
                            sk.names()
                        )),
                        Some(_) => {}
                    },
                }
            }
            let mut materials: Vec<&str> = o.ops.iter().flat_map(Op::material_refs).collect();
            materials.extend(o.material.as_deref());
            for m in materials {
                if self.material(m).is_none() {
                    problems.push(format!("{who}: no existe el material '{m}'"));
                }
            }
            if let Some(angle) = o.smooth_angle {
                if !(0.0..=180.0).contains(&angle) {
                    problems.push(format!("{who}: smooth_angle va de 0 a 180"));
                }
            }
            if o.scale.iter().any(|s| *s == 0.0 || !s.is_finite()) {
                problems.push(format!("{who}: la escala no puede ser 0"));
            }
            let finite = o
                .position
                .iter()
                .chain(&o.rotation)
                .all(|x| x.is_finite());
            if !finite {
                problems.push(format!("{who}: posición o rotación no finita"));
            }
        }

        let mut seen = HashSet::new();
        for c in &self.cameras {
            if c.name.trim().is_empty() {
                problems.push("hay una cámara sin nombre".into());
            } else if !seen.insert(c.name.as_str()) {
                problems.push(format!("cámara repetida '{}'", c.name));
            } else if VIEW_NAMES.contains(&c.name.as_str()) {
                problems.push(format!("cámara '{}': ese nombre es el de una vista fija", c.name));
            }
            if let Err(e) = c.validate() {
                problems.push(format!("cámara '{}': {e}", c.name));
            }
        }

        if let Some(env) = &self.environment {
            if let Err(e) = env.validate() {
                problems.push(format!("environment: {e}"));
            }
            if let Some(image) = &env.image {
                let path = self.asset_path(image);
                if self.base_dir.is_some() && !path.is_file() {
                    problems.push(format!("environment: no existe la imagen {}", path.display()));
                }
            }
        }

        let mut seen = HashSet::new();
        for a in &self.animations {
            let who = format!("animación '{}'", a.name);
            if a.name.trim().is_empty() {
                problems.push("hay una animación sin nombre".into());
            } else if !seen.insert(a.name.as_str()) {
                problems.push(format!("animación repetida '{}'", a.name));
            }
            for (k, t) in a.tracks.iter().enumerate() {
                let what = format!("{who}: pista {k} ({})", t.target());
                if let Err(e) = t.validate() {
                    problems.push(format!("{what}: {e}"));
                }
                if a.tracks[..k].iter().any(|u| u.same_target(t)) {
                    problems.push(format!("{what}: ya hay otra pista para lo mismo (júntalas)"));
                }
                match (by_name.get(t.object.as_str()), &t.bone) {
                    (None, _) => problems.push(format!("{what}: no existe el objeto '{}'", t.object)),
                    (Some(o), Some(bone)) => match self.skeleton_named(&o.name) {
                        None => problems.push(format!("{what}: '{}' no tiene skeleton", o.name)),
                        Some(sk) if sk.bone(bone).is_none() => {
                            problems.push(format!("{what}: no existe el hueso '{bone}'; huesos: {}", sk.names()))
                        }
                        Some(_) => {}
                    },
                    (Some(_), None) => {}
                }
                if let Some(i) = self.object_index(&t.object).filter(|_| !t.constraints.is_empty()) {
                    match self.skeleton_of(i) {
                        None => problems.push(format!("{what}: constraints: '{}' no tiene skeleton", t.object)),
                        Some(sk) => {
                            for name in t.constraints.keys().filter(|n| sk.constraint(n).is_none()) {
                                problems.push(format!(
                                    "{what}: '{}' no tiene la restricción '{name}'; restricciones: {}",
                                    t.object,
                                    sk.constraint_names()
                                ));
                            }
                        }
                    }
                }
                if let Some(i) = self.object_index(&t.object) {
                    let keys = self.shape_keys_of(i);
                    for name in t.shapes.keys() {
                        if !keys.iter().any(|k| k.name == *name) {
                            let names: Vec<&str> = keys.iter().map(|k| k.name.as_str()).collect();
                            problems.push(format!(
                                "{what}: '{}' no tiene la forma clave '{name}'; formas: {}",
                                t.object,
                                if names.is_empty() { "ninguna".to_string() } else { names.join(", ") }
                            ));
                        }
                    }
                }
            }
        }

        // Ciclos en la jerarquía.
        for o in &self.objects {
            let mut current = o.parent.as_deref();
            let mut steps = 0;
            while let Some(name) = current {
                if name == o.name || steps > self.objects.len() {
                    problems.push(format!("objeto '{}': la jerarquía tiene un ciclo", o.name));
                    break;
                }
                current = by_name.get(name).and_then(|p| p.parent.as_deref());
                steps += 1;
            }
        }
        if problems.is_empty() && self.evaluation_order().is_none() {
            problems.push(
                "las referencias entre objetos (boolean con object, ao con objects, instancias) forman un ciclo: un objeto acaba dependiendo de sí mismo"
                    .into(),
            );
        }
        problems
    }

    /// Objetos de los que depende la malla de `i`: su original (instance_of) y
    /// las herramientas de sus booleanas.
    pub fn mesh_dependencies(&self, i: usize) -> Vec<usize> {
        let o = &self.objects[i];
        o.instance_of
            .iter()
            .map(String::as_str)
            .chain(o.ops.iter().flat_map(Op::object_refs))
            .filter_map(|n| self.object_index(n))
            .collect()
    }

    /// Orden en que evaluar las mallas (cada objeto después de los que usa);
    /// None si hay un ciclo.
    pub fn evaluation_order(&self) -> Option<Vec<usize>> {
        let n = self.objects.len();
        // 0 = sin visitar, 1 = en curso, 2 = hecho.
        let mut state = vec![0u8; n];
        let mut order = Vec::with_capacity(n);
        fn visit(doc: &Document, i: usize, state: &mut [u8], order: &mut Vec<usize>) -> bool {
            match state[i] {
                2 => return true,
                1 => return false,
                _ => {}
            }
            state[i] = 1;
            for d in doc.mesh_dependencies(i) {
                if !visit(doc, d, state, order) {
                    return false;
                }
            }
            state[i] = 2;
            order.push(i);
            true
        }
        for i in 0..n {
            if !visit(self, i, &mut state, &mut order) {
                return None;
            }
        }
        Some(order)
    }

    /// Matriz del objeto en el mundo (con sus padres) y si se ve (él y sus padres).
    pub fn world_matrix(&self, i: usize) -> (glam::DMat4, bool) {
        let o = &self.objects[i];
        let mut world = o.local_matrix();
        let mut visible = o.visible;
        let mut parent = o.parent.as_deref();
        let mut steps = 0;
        while let Some(p) = parent.and_then(|name| self.object(name)) {
            world = p.local_matrix() * world;
            visible &= p.visible;
            parent = p.parent.as_deref();
            steps += 1;
            if steps > self.objects.len() {
                break;
            }
        }
        (world, visible)
    }
}

fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = base.trim();
    let base = if base.is_empty() { "objeto" } else { base };
    if !taken(base) {
        return base.to_string();
    }
    // «caja.003» continúa la numeración de «caja».
    let stem = match base.rsplit_once('.') {
        Some((stem, n)) if n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => base,
    };
    (1..)
        .map(|n| format!("{stem}.{n:03}"))
        .find(|n| !taken(n))
        .expect("siempre hay un nombre libre")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_compact() {
        let mut doc = Document::new("prueba");
        doc.materials.push(Material::new("madera", Color::from_hex("#8b5a2b").unwrap()));
        let mut o = Object::new("caja");
        o.material = Some("madera".into());
        o.ops.push(serde_json::from_str(r#"{"op":"cube","size":[1,2,3]}"#).unwrap());
        doc.objects.push(o);
        let json = doc.to_json();
        assert!(!json.contains("scale"), "{json}");
        assert!(!json.contains("visible"), "{json}");
        assert_eq!(Document::from_json(&json).unwrap(), doc);
        assert!(doc.validate().is_empty());
    }

    #[test]
    fn rename_and_remove_keep_references() {
        let json = r##"{"name": "x", "materials": [{"name": "m", "color": "#fff"}],
            "objects": [
                {"name": "a", "material": "m", "ops": [{"op": "cube"},
                    {"op": "material", "name": "m", "select": {"material": "m"}}]},
                {"name": "b", "parent": "a", "ops": [{"op": "cube"}]},
                {"name": "c", "parent": "b", "instance_of": "a"}]}"##;
        let mut doc = Document::from_json(json).unwrap();
        assert_eq!(doc.unique_object_name("a"), "a.001");
        assert_eq!(doc.unique_object_name("z"), "z");
        doc.rename_object("a", "base").unwrap();
        assert!(doc.rename_object("b", "base").is_err());
        assert_eq!(doc.objects[1].parent.as_deref(), Some("base"));
        assert_eq!(doc.objects[2].instance_of.as_deref(), Some("base"));
        assert_eq!(doc.descendants("base"), vec!["b", "c"]);

        doc.rename_material("m", "metal").unwrap();
        assert!(!doc.to_json().contains("\"m\""), "{}", doc.to_json());
        assert_eq!(doc.material_users("metal"), vec!["base"]);
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());

        assert!(doc.remove_object("b", false).is_err());
        // La instancia 'c' se borra con su original.
        assert_eq!(doc.clone().remove_object("base", true).unwrap().len(), 3);
        let mut other = doc.clone();
        other.objects[2].parent = None;
        let err = other.remove_object("base", true).unwrap_err();
        assert!(err.contains("instance_of"), "{err}");
        assert_eq!(doc.remove_object("b", true).unwrap(), vec!["b", "c"]);
        assert_eq!(doc.objects.len(), 1);
    }

    #[test]
    fn unique_names_continue_numbering() {
        let mut doc = Document::new("x");
        doc.objects.push(Object::new("caja"));
        doc.objects.push(Object::new("caja.001"));
        assert_eq!(doc.unique_object_name("caja"), "caja.002");
        assert_eq!(doc.unique_object_name("caja.001"), "caja.002");
    }

    #[test]
    fn validation_finds_problems() {
        let mut doc = Document::new("x");
        let mut a = Object::new("a");
        a.parent = Some("b".into());
        let mut b = Object::new("b");
        b.parent = Some("a".into());
        b.material = Some("nada".into());
        let mut c = Object::new("c");
        c.instance_of = Some("zzz".into());
        doc.objects = vec![a, b, c];
        let problems = doc.validate().join("\n");
        assert!(problems.contains("ciclo"), "{problems}");
        assert!(problems.contains("'nada'"), "{problems}");
        assert!(problems.contains("'zzz'"), "{problems}");
    }

    #[test]
    fn pivot_parses_anchor_or_point() {
        let doc = Document::from_json(
            r#"{"name": "x", "objects": [
                {"name": "a", "pivot": "base", "ops": [{"op": "cube"}]},
                {"name": "b", "pivot": [0, 1, 0], "ops": [{"op": "cube"}]},
                {"name": "c", "instance_of": "a", "pivot": "top"}]}"#,
        )
        .unwrap();
        assert_eq!(doc.objects[0].pivot, Some(Pivot::Anchor(PivotAnchor::Base)));
        assert_eq!(doc.objects[1].pivot, Some(Pivot::Point([0.0, 1.0, 0.0])));
        assert!(doc.to_json().contains("\"pivot\": \"base\""));
        let problems = doc.validate().join("\n");
        assert!(problems.contains("'c': pivot va en el objeto original"), "{problems}");
        let err = Document::from_json(r#"{"name": "x", "objects": [{"name": "a", "pivot": "abajo"}]}"#).unwrap_err();
        assert!(err.contains("\"base\""), "{err}");
    }

    #[test]
    fn cameras_validate() {
        let mut doc = Document::new("x");
        doc.cameras.push(Camera::new("vista", [3.0, 2.0, 4.0], [0.0, 0.5, 0.0]));
        assert!(doc.validate().is_empty());
        assert!(!doc.to_json().contains("fov"), "{}", doc.to_json());
        assert_eq!(doc.unique_camera_name("vista"), "vista.001");
        assert_eq!(doc.unique_camera_name("front"), "front.001");
        doc.cameras.push(Camera::new("front", [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]));
        let problems = doc.validate().join("\n");
        assert!(problems.contains("vista fija") && problems.contains("no pueden coincidir"), "{problems}");
        let top = Camera::new("arriba", [0.0, 5.0, 0.0], [0.0, 0.0, 0.0]);
        assert_eq!(top.up(), -glam::DVec3::Z);
    }

    #[test]
    fn environment_defaults_are_compact() {
        let mut doc = Document::new("x");
        doc.environment = Some(Environment::default());
        assert!(doc.to_json().contains("\"environment\": {}"), "{}", doc.to_json());
        assert!(doc.validate().is_empty());
        let back = Document::from_json(&doc.to_json()).unwrap();
        assert_eq!(back.environment, Some(Environment::default()));
        doc.environment.as_mut().unwrap().image = Some("cielo.png".into());
        assert!(doc.validate().join("").contains(".hdr"));
    }
}
