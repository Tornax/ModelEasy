//! Operaciones que construyen la malla de un objeto, en orden.
//!
//! Las primitivas AÑADEN geometría a la malla (un objeto puede juntar varias);
//! las ediciones actúan sobre las caras de `select`. Las primitivas etiquetan sus
//! caras (top, bottom, side…) para poder seleccionarlas después.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{is_false, is_true, is_zero3, one3, yes, Color, Field, Selection};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn index(self) -> usize {
        match self {
            Axis::X => 0,
            Axis::Y => 1,
            Axis::Z => 2,
        }
    }
}

/// Qué parte conserva un corte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Keep {
    /// Corta las caras y conserva las dos mitades (añade un bucle de aristas).
    #[default]
    Both,
    /// Conserva el lado hacia el que apunta la normal del plano.
    Above,
    /// Conserva el lado opuesto.
    Below,
}

/// Una sección de `loft`: contorno [x, z] (visto desde arriba) a la altura
/// `y`, que se puede inclinar (`rotation`, grados XYZ alrededor de su punto
/// (0, y, 0)) y desplazar (`offset`) para lofts que se curvan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoftSection {
    pub y: f64,
    pub points: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub rotation: [f64; 3],
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub offset: [f64; 3],
}

/// Qué hace `import` con un material del archivo que se llama como uno de la escena.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OnConflict {
    /// Usa el de la escena si es igual; si no, crea uno con sufijo (`roble_2`).
    #[default]
    Rename,
    /// Usa siempre el de la escena.
    Reuse,
}

fn is_rename(c: &OnConflict) -> bool {
    *c == OnConflict::Rename
}

/// Qué mide `amount` en un `bevel`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WidthMode {
    /// Lo que entra el bisel en cada cara, desde la arista.
    #[default]
    Offset,
    /// La distancia entre las dos aristas nuevas (el ancho del chaflán).
    Width,
    /// La distancia de la arista original a la cara del chaflán.
    Depth,
}

fn is_offset(m: &WidthMode) -> bool {
    *m == WidthMode::Offset
}

/// Operación booleana entre sólidos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BoolOp {
    /// Junta la selección con las piezas que toca.
    Union,
    /// Resta la selección de las piezas que toca (y la selección desaparece).
    Difference,
    /// Deja solo lo que está a la vez en la selección y en cada pieza que toca.
    Intersection,
}

/// Hacia dónde mira el +Y de cada copia de `scatter`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    /// La normal de la cara en la que cae.
    #[default]
    Normal,
    /// El +Y del objeto (de pie aunque la cara esté inclinada).
    Up,
}

fn is_normal(a: &Align) -> bool {
    *a == Align::Normal
}

fn white() -> Color {
    Color([1.0; 3])
}

fn is_white(c: &Color) -> bool {
    *c == white()
}

fn is_zero_u(x: &u32) -> bool {
    *x == 0
}

/// Cómo calcula `uv` las coordenadas de textura.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UvMode {
    /// Cada cara se proyecta desde el lado de la caja al que más mira.
    #[default]
    Box,
    /// Proyección plana a lo largo de `axis`.
    Plane,
    /// Alrededor de `axis` (las caras que miran a lo largo del eje, en plano).
    Cylinder,
    /// Longitud y latitud alrededor del centro de la selección.
    Sphere,
    /// Despliega en islas sin solapes empaquetadas en [0, 1] (texturas
    /// únicas, pintar, hornear).
    Unwrap,
}

fn is_box(m: &UvMode) -> bool {
    *m == UvMode::Box
}
fn is_y(a: &Axis) -> bool {
    *a == Axis::Y
}
fn axis_y() -> Axis {
    Axis::Y
}
fn is_zero2(v: &[f64; 2]) -> bool {
    *v == [0.0; 2]
}

fn is_both(k: &Keep) -> bool {
    *k == Keep::Both
}

fn half() -> f64 {
    0.5
}
fn one() -> f64 {
    1.0
}
fn is_zero(x: &f64) -> bool {
    *x == 0.0
}
fn one_u() -> u32 {
    1
}
fn is_one_u(x: &u32) -> bool {
    *x == 1
}
fn segs16() -> u32 {
    16
}
fn segs24() -> u32 {
    24
}
fn segs8() -> u32 {
    8
}
fn segs12() -> u32 {
    12
}
fn ones_u3() -> [u32; 3] {
    [1; 3]
}
fn is_ones_u3(v: &[u32; 3]) -> bool {
    *v == [1; 3]
}
fn ones_u2() -> [u32; 2] {
    [1; 2]
}
fn is_ones_u2(v: &[u32; 2]) -> bool {
    *v == [1; 2]
}
fn ones2() -> [f64; 2] {
    [1.0; 2]
}
fn tube() -> f64 {
    0.15
}
fn tube_radius() -> f64 {
    0.05
}
fn shade_angle() -> f64 {
    30.0
}

fn is_shade_angle(x: &f64) -> bool {
    *x == 30.0
}

fn is_one(x: &f64) -> bool {
    *x == 1.0
}
fn weld_distance() -> f64 {
    1e-4
}
fn uv_angle() -> f64 {
    60.0
}
fn is_uv_angle(x: &f64) -> bool {
    *x == 60.0
}
fn uv_margin() -> f64 {
    0.01
}
fn is_uv_margin(x: &f64) -> bool {
    *x == 0.01
}
fn ao_samples() -> u32 {
    64
}
fn is_ao_samples(x: &u32) -> bool {
    *x == 64
}
fn up() -> [f64; 3] {
    [0.0, 1.0, 0.0]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    // ---------- Primitivas: añaden geometría ----------
    /// Caja. Etiquetas: top, bottom, front (+Z), back, right (+X), left.
    Cube {
        #[serde(default = "one3")]
        size: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        /// Divisiones por eje.
        #[serde(default = "ones_u3", skip_serializing_if = "is_ones_u3")]
        segments: [u32; 3],
        /// Etiqueta extra para todas sus caras.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Plano horizontal (normal +Y), de tamaño [x, z]. Etiqueta: top.
    Plane {
        #[serde(default = "ones2")]
        size: [f64; 2],
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default = "ones_u2", skip_serializing_if = "is_ones_u2")]
        segments: [u32; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Cilindro vertical (eje Y); con radius_top distinto es un tronco de cono,
    /// con radius_top 0 un cono. Etiquetas: top, bottom, side.
    Cylinder {
        #[serde(default = "half")]
        radius: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius_top: Option<f64>,
        #[serde(default = "one")]
        height: f64,
        #[serde(default = "segs16")]
        segments: u32,
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        caps: bool,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Esfera UV con polos en ±Y. Etiqueta: side.
    Sphere {
        #[serde(default = "half")]
        radius: f64,
        #[serde(default = "segs16")]
        segments: u32,
        #[serde(default = "segs8")]
        rings: u32,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Toroide horizontal (anillo alrededor de Y). Etiqueta: side.
    Torus {
        #[serde(default = "half")]
        radius: f64,
        #[serde(default = "tube")]
        tube: f64,
        #[serde(default = "segs24")]
        segments: u32,
        #[serde(default = "segs12")]
        tube_segments: u32,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Polígono [x, z] (visto desde arriba) extruido en vertical `height`.
    /// Admite contornos cóncavos. Etiquetas: top, bottom, side.
    Prism {
        points: Vec<[f64; 2]>,
        #[serde(default = "one")]
        height: f64,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Perfil [radio, y] girado alrededor del eje Y (jarrones, columnas,
    /// botellas). Ordénalo de abajo arriba por el exterior; radio 0 cierra en un
    /// punto. Etiquetas: side y, con caps, top/bottom.
    Lathe {
        points: Vec<[f64; 2]>,
        #[serde(default = "segs24")]
        segments: u32,
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        caps: bool,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },

    /// Perfil llevado a lo largo de un camino 3D: tubos, cables, barandillas,
    /// molduras. El perfil son `points` [x, y] (x a la derecha e y arriba,
    /// mirando en el sentido del camino) o, sin ellos, un círculo de `radius`.
    /// smooth convierte el camino en una curva suave que pasa por sus puntos.
    /// Etiquetas: side, start, end.
    Sweep {
        path: Vec<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<[f64; 2]>,
        #[serde(default = "tube_radius")]
        radius: f64,
        #[serde(default = "segs12")]
        sides: u32,
        #[serde(default, skip_serializing_if = "is_false")]
        smooth: bool,
        /// Tramos entre cada par de puntos del camino con smooth (y por cada
        /// cuarto de vuelta de una esquina redondeada).
        #[serde(default = "segs8")]
        segments: u32,
        /// Radio de las esquinas del camino (sin smooth): se redondean con
        /// arcos (codos de tubería). 0 = vivas, en inglete.
        #[serde(default, skip_serializing_if = "is_zero")]
        corner_radius: f64,
        /// El camino vuelve al principio (anillo, sin tapas).
        #[serde(default, skip_serializing_if = "is_false")]
        closed: bool,
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        caps: bool,
        /// Grados que gira el perfil de principio a fin.
        #[serde(default, skip_serializing_if = "is_zero")]
        twist: f64,
        /// Escala del perfil al final (se reparte a lo largo del camino).
        #[serde(default = "one", skip_serializing_if = "is_one")]
        taper: f64,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Piel que une secciones horizontales de abajo arriba: cascos, botellas,
    /// mangos, formas que cambian de contorno. Las secciones pueden tener
    /// distinto número de puntos. Etiquetas: side, bottom, top.
    Loft {
        sections: Vec<LoftSection>,
        /// Curva suave entre secciones en vez de tramos rectos.
        #[serde(default, skip_serializing_if = "is_false")]
        smooth: bool,
        #[serde(default = "segs8")]
        segments: u32,
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        caps: bool,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Malla de un archivo .glb/.gltf, .obj o .stl (ruta relativa a la
    /// escena) para retocarla: conserva UV, colores por vértice y materiales,
    /// suelda los vértices y junta los triángulos coplanarios en polígonos.
    /// Cada pieza (nodo glTF, o/g de OBJ) lleva su nombre como etiqueta. El
    /// .stl va en milímetros. Sin esqueletos ni animaciones.
    ///
    /// Con una escena .json (biblioteca de assets) trae el objeto `object`
    /// con sus hijos, en su espacio local (sin object, toda la escena
    /// visible); cada objeto es una pieza y los materiales llegan completos.
    /// Sigue los cambios del archivo.
    Import {
        path: String,
        /// Objeto de la escena .json (con sus hijos).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        /// Junta los triángulos coplanarios vecinos en polígonos (false: las
        /// caras del archivo tal cual, p. ej. las divisiones de un .stl).
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        merge: bool,
        /// Ángulo máximo (grados) para emparejar los triángulos que quedan en
        /// cuadriláteros (mallas subdivididas); 0 = no.
        #[serde(default, skip_serializing_if = "is_zero")]
        quads: f64,
        /// Escala uniforme (la del archivo × scale).
        #[serde(default = "one", skip_serializing_if = "is_one")]
        scale: f64,
        /// Material de la escena para cada material del archivo; las caras de
        /// los que no estén usan el del objeto. Al añadir la op desde el MCP,
        /// la CLI o la interfaz se crean los que falten.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        materials: BTreeMap<String, String>,
        /// Materiales del archivo con el nombre de uno de la escena.
        #[serde(default, skip_serializing_if = "is_rename")]
        on_conflict: OnConflict,
        /// Pesos de las formas clave (morph targets) del archivo: `{"sonrisa": 1}`.
        /// Al añadir la op se crea una forma clave del objeto por cada una que
        /// cambia este campo.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        morphs: BTreeMap<String, f64>,
        #[serde(default, skip_serializing_if = "is_zero3")]
        center: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },

    // ---------- Ediciones: actúan sobre la selección ----------
    /// Mueve los vértices de las caras seleccionadas.
    Translate {
        offset: [f64; 3],
        /// Metros alrededor de la selección en los que el cambio se apaga
        /// suavemente (edición proporcional); sin él, solo la selección.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        falloff: Option<f64>,
        /// Máscara (op mask) que escala el cambio en cada vértice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mask: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Gira la selección (grados XYZ) alrededor de `pivot` (por defecto, su centro).
    Rotate {
        degrees: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pivot: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        falloff: Option<f64>,
        /// Máscara (op mask) que escala el cambio en cada vértice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mask: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Escala la selección desde `pivot` (por defecto, su centro).
    Scale {
        factor: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pivot: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        falloff: Option<f64>,
        /// Máscara (op mask) que escala el cambio en cada vértice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mask: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Extruye las caras: cada región conectada se desplaza `distance` a lo largo
    /// de su normal media (o de `direction`) y se crean paredes en su borde.
    /// Negativo hunde. Las caras movidas conservan sus etiquetas.
    Extrude {
        distance: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direction: Option<[f64; 3]>,
        /// Cada cara por separado en vez de por regiones.
        #[serde(default, skip_serializing_if = "is_false")]
        individual: bool,
        /// Etiqueta extra para las caras movidas.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        /// Etiqueta para las paredes nuevas.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side_tag: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Crea dentro de cada región de caras seleccionadas (o de cada cara, con
    /// individual) otra más pequeña a `amount` metros del borde, unida por un
    /// anillo; `depth` la saca (+) o la hunde (-).
    Inset {
        amount: f64,
        #[serde(default, skip_serializing_if = "is_zero")]
        depth: f64,
        /// Cada cara por separado en vez de por regiones.
        #[serde(default, skip_serializing_if = "is_false")]
        individual: bool,
        /// Etiqueta extra para las caras interiores.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        /// Etiqueta para las caras del anillo.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side_tag: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Bisela aristas: el borde de `select` (las aristas entre esas caras y el
    /// resto) y las que doblan más de `angle` grados; sin ninguno de los dos,
    /// angle 30. segments 1 es un chaflán; más, un canto redondeado.
    Bevel {
        amount: f64,
        #[serde(default, skip_serializing_if = "is_offset")]
        width_mode: WidthMode,
        #[serde(default = "one_u", skip_serializing_if = "is_one_u")]
        segments: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle: Option<f64>,
        /// Etiqueta para las caras nuevas del bisel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Subdivide toda la malla; smooth = Catmull-Clark (redondea), si no, lineal.
    /// Los pliegues (crease, crease_angle) mantienen aristas vivas.
    Subdivide {
        #[serde(default = "one_u", skip_serializing_if = "is_one_u")]
        levels: u32,
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        smooth: bool,
        /// El borde de estas caras (las aristas que las separan del resto) no se redondea.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crease: Option<Selection>,
        /// Tampoco las aristas cuyas caras formen más de estos grados.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crease_angle: Option<f64>,
        /// Niveles que el pliegue se mantiene afilado (decimales: a medias); sin
        /// valor, siempre. 1-2 dan un canto ligeramente redondeado.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sharpness: Option<f64>,
    },
    /// Corta la malla con un plano (`origin`, `normal`). Con keep both añade un
    /// bucle de aristas; above/below borra un lado y fill tapa el hueco.
    Bisect {
        #[serde(default, skip_serializing_if = "is_zero3")]
        origin: [f64; 3],
        #[serde(default = "up")]
        normal: [f64; 3],
        #[serde(default, skip_serializing_if = "is_both")]
        keep: Keep,
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
        /// Etiqueta para la tapa de fill.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Booleana con sólidos cerrados: la selección (sus piezas) es la
    /// herramienta y el resto de piezas cerradas que toca, lo que se modifica.
    /// Con select vacía, union junta todas las piezas e intersection deja lo
    /// común a todas. Las caras conservan etiquetas y materiales; las que
    /// quedan con agujeros los llevan como contornos interiores.
    Boolean {
        operation: BoolOp,
        /// Etiqueta extra para las caras que salen de la selección (paredes del
        /// hueco al restar).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        /// Otro objeto como herramienta (en vez de select), donde esté en el
        /// mundo; ocúltalo con visible false si solo sirve para cortar.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
        /// Obsoleto (refinaba las caras agujereadas, que ahora quedan
        /// enteras): se acepta para cargar escenas viejas y no se guarda.
        #[serde(default, skip_serializing)]
        #[schemars(skip)]
        max_aspect: Option<f64>,
    },
    /// Añade la copia simétrica de la selección (por defecto, toda la malla)
    /// respecto al plano axis = origin y suelda los vértices que estén sobre el
    /// plano. Antes corta la selección por el plano y descarta lo que pase al
    /// otro lado (el lado donde queda menos), para no duplicarlo.
    Mirror {
        axis: Axis,
        #[serde(default, skip_serializing_if = "is_zero")]
        origin: f64,
        /// false: copia la selección entera aunque cruce el plano.
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        bisect: bool,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Repite la selección `count` veces en total; cada copia se desplaza
    /// `offset` y gira `rotation` grados alrededor de `pivot` respecto a la anterior.
    Array {
        count: u32,
        #[serde(default, skip_serializing_if = "is_zero3")]
        offset: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        rotation: [f64; 3],
        #[serde(default, skip_serializing_if = "is_zero3")]
        pivot: [f64; 3],
        /// Soldar vértices coincidentes entre copias.
        #[serde(default, skip_serializing_if = "is_false")]
        merge: bool,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Reparte copias de la malla de otro objeto (sus ops, sin su
    /// transformación) en puntos al azar de las caras: hierba, piedras,
    /// remaches. Las copias conservan sus etiquetas y materiales (las caras
    /// sin material toman el de ese objeto).
    Scatter {
        object: String,
        /// Puntos que se prueban (en vez de density).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
        /// Puntos por metro cuadrado.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        density: Option<f64>,
        /// Campo: probabilidad (0 a 1) de que quede una copia en cada punto.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weight: Option<Field>,
        /// Distancia mínima entre copias en metros.
        #[serde(default, skip_serializing_if = "is_zero")]
        spacing: f64,
        #[serde(default, skip_serializing_if = "is_zero_u")]
        seed: u32,
        #[serde(default, skip_serializing_if = "is_normal")]
        align: Align,
        /// Campo en grados: un número gira la copia sobre su +Y; un vector,
        /// Euler X→Y→Z en sus ejes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<Field>,
        /// Campo: un número escala la copia entera; un vector, cada eje.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<Field>,
        /// Etiqueta extra para las caras de las copias.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Da grosor a una superficie: copia hacia dentro (contra la normal) y cierra
    /// los bordes. Etiquetas: inner y rim.
    Solidify { thickness: f64 },
    /// Suavizado laplaciano de los vértices seleccionados (los bordes abiertos no se mueven).
    Smooth {
        #[serde(default = "one_u", skip_serializing_if = "is_one_u")]
        iterations: u32,
        #[serde(default = "half")]
        factor: f64,
        /// Máscara (op mask) que escala el cambio en cada vértice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mask: Option<String>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Mueve cada vértice de la selección según un campo (op_doc fields): un
    /// número lo lleva a lo largo de su normal (relieve, ruido); un vector,
    /// en los ejes del objeto.
    Displace {
        by: Field,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Reduce los triángulos colapsando aristas (cuádricas de error) sin
    /// deformar bordes, costuras de UV o color, materiales ni etiquetas. Pide
    /// al menos uno de ratio, triangles o error.
    Simplify {
        /// Fracción de los triángulos de la selección que quedan (0 a 1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ratio: Option<f64>,
        /// Triángulos que quedan en la selección (en vez de ratio).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        triangles: Option<u32>,
        /// Desviación máxima de la superficie en metros: para antes si no cabe.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<f64>,
        /// Peso de la UV y el color por vértice frente a la forma (0 = solo la forma).
        #[serde(default = "one", skip_serializing_if = "is_one")]
        attributes: f64,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Suelda los vértices más cercanos que `distance`.
    Merge {
        #[serde(default = "weld_distance")]
        distance: f64,
    },
    /// Borra las caras seleccionadas.
    Delete { select: Selection },
    /// Invierte la orientación (normales) de las caras.
    Flip {
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Añade (o con remove quita) una etiqueta.
    Tag {
        name: String,
        #[serde(default, skip_serializing_if = "is_false")]
        remove: bool,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Coordenadas de textura (UV) de las caras. box, plane y cylinder
    /// repiten la textura cada `size` metros (o la estiran a la selección con
    /// fit); sphere y unwrap ocupan [0, 1].
    Uv {
        #[serde(default, skip_serializing_if = "is_box")]
        mode: UvMode,
        /// Eje de plane, cylinder y sphere.
        #[serde(default = "axis_y", skip_serializing_if = "is_y")]
        axis: Axis,
        /// Metros que ocupa una repetición de la textura.
        #[serde(default = "one", skip_serializing_if = "is_one")]
        size: f64,
        /// Ajusta la proyección a [0, 1] en la caja de la selección.
        #[serde(default, skip_serializing_if = "is_false")]
        fit: bool,
        /// Giro de la UV en grados (después de proyectar).
        #[serde(default, skip_serializing_if = "is_zero")]
        rotation: f64,
        #[serde(default, skip_serializing_if = "is_zero2")]
        offset: [f64; 2],
        /// unwrap: grados que puede desviarse una cara de la normal de su isla
        /// (en las rejillas de cuadriláteros, entre dos caras vecinas).
        #[serde(default = "uv_angle", skip_serializing_if = "is_uv_angle")]
        angle: f64,
        /// unwrap: separación entre islas, en fracción de la textura.
        #[serde(default = "uv_margin", skip_serializing_if = "is_uv_margin")]
        margin: f64,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Color por vértice: multiplica al del material (con un material blanco
    /// es el color final). Varios colores en un solo material, como en el
    /// low-poly. Con `to`, degradado a lo largo de `axis` en la selección
    /// (o según `field`).
    Paint {
        #[serde(default = "white", skip_serializing_if = "is_white")]
        color: Color,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<Color>,
        #[serde(default = "axis_y", skip_serializing_if = "is_y")]
        axis: Axis,
        /// Variación reproducible del brillo de cada cara (0 a 1).
        #[serde(default, skip_serializing_if = "is_zero")]
        jitter: f64,
        /// Campo en cada esquina: un número mezcla de color a to (sin to,
        /// multiplica el color); un vector es un color RGB lineal que lo multiplica.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<Field>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Oclusión ambiental por vértice: oscurece rincones y huecos (de la propia
    /// malla) multiplicando el color por vértice. Cuantos más vértices, más
    /// detalle. Con `texture`, por píxel: se hornea sobre las UV del objeto
    /// (como `bake`) y va al `.glb` como occlusionTexture.
    Ao {
        /// Alcance de los rayos en metros (por defecto, un cuarto del tamaño del objeto).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        distance: Option<f64>,
        #[serde(default = "ao_samples", skip_serializing_if = "is_ao_samples")]
        samples: u32,
        /// 0 = nada, 1 = rincones negros.
        #[serde(default = "one", skip_serializing_if = "is_one")]
        strength: f64,
        /// Otros objetos que también tapan (el suelo, una pared), donde estén.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        objects: Vec<String>,
        /// Por píxel en una textura horneada (necesita UV) en vez de en el
        /// color por vértice; se calcula sobre la malla final.
        #[serde(default, skip_serializing_if = "is_false")]
        texture: bool,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Sombreado de las caras, que va con ellas por las ops siguientes (y al
    /// importar el objeto en otra escena) en vez del `smooth_angle` del objeto:
    /// suave entre las que formen menos de `angle` grados (0 = plano).
    Shade {
        #[serde(default = "shade_angle", skip_serializing_if = "is_shade_angle")]
        angle: f64,
        /// El borde de la selección queda vivo aunque se doble menos que angle.
        #[serde(default, skip_serializing_if = "is_false")]
        sharp: bool,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Lo esculpido a mano (pincel de la interfaz): mueve cada vértice como
    /// el punto más cercano de `surface` (a menos de media arista y mirando
    /// al mismo lado; si no, no lo toca). Sobrevive a cambios de la malla
    /// que no muevan esa superficie.
    Sculpt {
        surface: crate::SurfacePatch,
        /// Desplazamiento [dx, dy, dz] de cada punto de `surface`.
        offsets: Vec<[f32; 3]>,
    },
    /// Máscara con nombre: un valor de 0 a 1 en cada vértice que siguen las
    /// ops siguientes (como la UV y el color) y que leen las selecciones
    /// (`mask`), translate, rotate, scale, smooth, el `assign` del esqueleto
    /// y el `.glb`. Hasta 4 por objeto; donde no se ha puesto, vale 0.
    /// Con `paint` (pincel), suma lo pintado a lo que ya había en vez de
    /// poner un valor.
    Mask {
        name: String,
        /// Valor que se pone (0 borra).
        #[serde(default = "one", skip_serializing_if = "is_one")]
        value: f64,
        /// Degradado de `value` a `to` a lo largo de `axis` en la caja de la selección.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<f64>,
        #[serde(default = "axis_y", skip_serializing_if = "is_y")]
        axis: Axis,
        /// Metros alrededor de la selección en los que el valor se apaga
        /// suavemente; sin él, solo las caras seleccionadas.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        falloff: Option<f64>,
        /// Campo en cada esquina (0 a 1) en vez de value y to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<Field>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
        /// Lo pintado a mano: cuánto sube o baja la máscara en cada punto de
        /// la superficie (va sola, sin value, to, falloff, field ni select).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paint: Option<crate::MaskPaint>,
    },
    /// Operación de un plugin: un archivo `<name>.json` (o `<name>/plugin.json`)
    /// de la carpeta `plugins` de la escena o de las del usuario
    /// (`~/.config/modeleasy/plugins`, `MODELEASY_PLUGINS`). Es una lista de
    /// ops con `$parámetros` o, solo en las del usuario, un programa que
    /// recibe la malla en JSON y devuelve la suya.
    Plugin {
        name: String,
        /// Valores de los parámetros del plugin (los que falten, por defecto).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        params: BTreeMap<String, serde_json::Value>,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
    /// Asigna un material de la escena a las caras.
    Material {
        name: String,
        #[serde(default, skip_serializing_if = "Selection::is_all")]
        select: Selection,
    },
}

impl Op {
    /// Nombre de la operación tal como aparece en el JSON.
    pub fn name(&self) -> &'static str {
        match self {
            Op::Cube { .. } => "cube",
            Op::Plane { .. } => "plane",
            Op::Cylinder { .. } => "cylinder",
            Op::Sphere { .. } => "sphere",
            Op::Torus { .. } => "torus",
            Op::Prism { .. } => "prism",
            Op::Lathe { .. } => "lathe",
            Op::Sweep { .. } => "sweep",
            Op::Loft { .. } => "loft",
            Op::Import { .. } => "import",
            Op::Translate { .. } => "translate",
            Op::Rotate { .. } => "rotate",
            Op::Scale { .. } => "scale",
            Op::Extrude { .. } => "extrude",
            Op::Inset { .. } => "inset",
            Op::Bevel { .. } => "bevel",
            Op::Subdivide { .. } => "subdivide",
            Op::Bisect { .. } => "bisect",
            Op::Boolean { .. } => "boolean",
            Op::Mirror { .. } => "mirror",
            Op::Array { .. } => "array",
            Op::Scatter { .. } => "scatter",
            Op::Solidify { .. } => "solidify",
            Op::Smooth { .. } => "smooth",
            Op::Displace { .. } => "displace",
            Op::Simplify { .. } => "simplify",
            Op::Merge { .. } => "merge",
            Op::Delete { .. } => "delete",
            Op::Flip { .. } => "flip",
            Op::Tag { .. } => "tag",
            Op::Uv { .. } => "uv",
            Op::Paint { .. } => "paint",
            Op::Ao { .. } => "ao",
            Op::Shade { .. } => "shade",
            Op::Sculpt { .. } => "sculpt",
            Op::Mask { .. } => "mask",
            Op::Plugin { .. } => "plugin",
            Op::Material { .. } => "material",
        }
    }

    /// Otros objetos cuya malla usa (boolean con object, ao con objects).
    pub fn object_refs(&self) -> Vec<&str> {
        match self {
            Op::Boolean { object, .. } => object.iter().map(String::as_str).collect(),
            Op::Ao { objects, .. } => objects.iter().map(String::as_str).collect(),
            Op::Scatter { object, .. } => vec![object],
            _ => Vec::new(),
        }
    }

    /// Cambia la referencia a un objeto renombrado.
    pub fn rename_object(&mut self, old: &str, new: &str) {
        let refs: Vec<&mut String> = match self {
            Op::Boolean { object, .. } => object.iter_mut().collect(),
            Op::Ao { objects, .. } => objects.iter_mut().collect(),
            Op::Scatter { object, .. } => vec![object],
            _ => Vec::new(),
        };
        for o in refs {
            if o == old {
                *o = new.to_string();
            }
        }
    }

    /// Materiales de la escena a los que hace referencia (sin las
    /// selecciones), para validar la escena.
    pub fn material_refs(&self) -> Vec<&str> {
        match self {
            Op::Material { name, .. } => vec![name],
            Op::Import { materials, .. } => materials.values().map(String::as_str).collect(),
            _ => Vec::new(),
        }
    }

    pub fn selections(&self) -> Vec<&Selection> {
        match self {
            Op::Translate { select, .. }
            | Op::Rotate { select, .. }
            | Op::Scale { select, .. }
            | Op::Extrude { select, .. }
            | Op::Inset { select, .. }
            | Op::Array { select, .. }
            | Op::Boolean { select, .. }
            | Op::Bevel { select, .. }
            | Op::Mirror { select, .. }
            | Op::Smooth { select, .. }
            | Op::Displace { select, .. }
            | Op::Scatter { select, .. }
            | Op::Simplify { select, .. }
            | Op::Delete { select }
            | Op::Flip { select }
            | Op::Tag { select, .. }
            | Op::Uv { select, .. }
            | Op::Paint { select, .. }
            | Op::Ao { select, .. }
            | Op::Shade { select, .. }
            | Op::Mask { select, .. }
            | Op::Plugin { select, .. }
            | Op::Material { select, .. } => vec![select],
            Op::Subdivide { crease, .. } => crease.iter().collect(),
            _ => vec![],
        }
    }

    pub fn selections_mut(&mut self) -> Vec<&mut Selection> {
        match self {
            Op::Translate { select, .. }
            | Op::Rotate { select, .. }
            | Op::Scale { select, .. }
            | Op::Extrude { select, .. }
            | Op::Inset { select, .. }
            | Op::Array { select, .. }
            | Op::Boolean { select, .. }
            | Op::Bevel { select, .. }
            | Op::Mirror { select, .. }
            | Op::Smooth { select, .. }
            | Op::Displace { select, .. }
            | Op::Scatter { select, .. }
            | Op::Simplify { select, .. }
            | Op::Delete { select }
            | Op::Flip { select }
            | Op::Tag { select, .. }
            | Op::Uv { select, .. }
            | Op::Paint { select, .. }
            | Op::Ao { select, .. }
            | Op::Shade { select, .. }
            | Op::Mask { select, .. }
            | Op::Plugin { select, .. }
            | Op::Material { select, .. } => vec![select],
            Op::Subdivide { crease, .. } => crease.iter_mut().collect(),
            _ => vec![],
        }
    }

    /// Cambia las referencias a un material (la op material y las selecciones).
    pub fn rename_material(&mut self, old: &str, new: &str) {
        match self {
            Op::Material { name, .. } if *name == old => *name = new.to_string(),
            Op::Import { materials, .. } => {
                for v in materials.values_mut().filter(|v| *v == old) {
                    *v = new.to_string();
                }
            }
            _ => {}
        }
        for sel in self.selections_mut() {
            if sel.material.as_deref() == Some(old) {
                sel.material = Some(new.to_string());
            }
        }
    }

    /// Usa el material como op o en una selección.
    pub fn uses_material(&self, material: &str) -> bool {
        self.material_refs().contains(&material)
            || self
                .selections()
                .iter()
                .any(|s| s.material.as_deref() == Some(material))
    }

    /// Una línea JSON compacta para mostrar la operación (lo esculpido, resumido).
    pub fn to_line(&self) -> String {
        match self {
            Op::Sculpt { surface, .. } => format!(r#"{{"op":"sculpt","surface":"{}"}}"#, surface.summary()),
            Op::Mask { name, paint: Some(p), .. } => {
                format!(r#"{{"op":"mask","name":{},"paint":"{}"}}"#, serde_json::json!(name), p.surface.summary())
            }
            _ => serde_json::to_string(self).unwrap_or_default(),
        }
    }

    /// Los campos de la op (y de sus selecciones) con su nombre.
    pub fn fields(&self) -> Vec<(&'static str, &Field)> {
        let mut out: Vec<(&'static str, &Field)> = match self {
            Op::Displace { by, .. } => vec![("by", by)],
            Op::Scatter { weight, rotation, scale, .. } => {
                [("weight", weight), ("rotation", rotation), ("scale", scale)]
                    .into_iter()
                    .filter_map(|(n, f)| Some((n, f.as_ref()?)))
                    .collect()
            }
            Op::Paint { field, .. } | Op::Mask { field, .. } => field.iter().map(|f| ("field", f)).collect(),
            _ => Vec::new(),
        };
        out.extend(self.selections().into_iter().filter_map(|s| Some(("select.field", s.field.as_ref()?))));
        out
    }

    /// Comprobaciones propias de la op que no necesitan evaluar la malla.
    pub fn validate(&self) -> Result<(), String> {
        for (name, f) in self.fields() {
            f.check().map_err(|e| format!("{name}: {e}"))?;
        }
        match self {
            Op::Sculpt { surface, offsets } => crate::Sculpt::check(surface, offsets),
            Op::Mask { paint: Some(p), value, to, falloff, field, select, .. } => {
                if *value != 1.0 || to.is_some() || falloff.is_some() || field.is_some() || !select.is_all() {
                    return Err("mask con paint va sola: sin value, to, falloff, field ni select".into());
                }
                p.validate()
            }
            Op::Plugin { name, .. } if name.trim().is_empty() => Err("plugin necesita name".into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_max_aspect_loads_and_is_dropped() {
        let op: Op = serde_json::from_str(r#"{"op":"boolean","operation":"difference","select":"t","max_aspect":4}"#)
            .unwrap();
        assert!(!op.to_line().contains("max_aspect"), "{}", op.to_line());
        let schema = serde_json::to_string(&schemars::schema_for!(Op)).unwrap();
        assert!(!schema.contains("max_aspect"));
    }

    #[test]
    fn parse_defaults_and_reject_typos() {
        let op: Op = serde_json::from_str(r#"{"op":"cube"}"#).unwrap();
        assert_eq!(
            op,
            Op::Cube {
                size: [1.0; 3],
                center: [0.0; 3],
                rotation: [0.0; 3],
                segments: [1; 3],
                tag: None
            }
        );
        let op: Op =
            serde_json::from_str(r#"{"op":"extrude","distance":0.2,"select":"top"}"#).unwrap();
        assert_eq!(
            op.to_line(),
            r#"{"op":"extrude","distance":0.2,"select":"top"}"#
        );
        let err = serde_json::from_str::<Op>(r#"{"op":"cube","sise":[1,1,1]}"#).unwrap_err();
        assert!(err.to_string().contains("sise"), "{err}");
        let err =
            serde_json::from_str::<Op>(r#"{"op":"extrude","distance":1,"select":{"tag":"x"}}"#)
                .unwrap_err();
        assert!(err.to_string().contains("tag"), "{err}");
        let err = serde_json::from_str::<Op>(r#"{"op":"cubo"}"#).unwrap_err();
        assert!(err.to_string().contains("cubo"), "{err}");
    }
}
