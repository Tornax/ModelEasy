//! Herramientas MCP de ModelEasy. Cada edición carga la escena, aplica el
//! cambio, la evalúa entera y solo guarda si todo es válido: el archivo en disco
//! es la única fuente de verdad, compartida con la CLI (y la futura interfaz).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use modeleasy_core::{Bake, Collision, Color, Document, Lod, Material, Object, Op, Pivot, Selection, Texture};
use modeleasy_geom::analysis::analyze;
use modeleasy_geom::eval::{evaluate_in, mask_for};
use modeleasy_geom::report::{object_brief, object_header, scene_summary};
use modeleasy_geom::{evaluate, EvaluatedScene};
use modeleasy_render::{encode_png, render_preview, PreviewOptions, TraceOptions, View};
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde_json::Value;

/// Segundos de trazado como mucho en una llamada a render_views.
const TRACE_SECONDS: f64 = 60.0;

type ToolResult = Result<String, String>;

const INSTRUCTIONS: &str = "\
ModelEasy crea modelos 3D poligonales (juegos, diseño, impresión 3D, renders) a partir de operaciones.

Modelo: una escena es un archivo JSON con MATERIALES (PBR: color, metallic, roughness, emissive, opacity; transmission e ior para vidrio y agua) y \
OBJETOS. Cada objeto tiene transformación (position, rotation en grados XYZ, scale), un padre opcional y una \
lista de OPERACIONES que construye su malla: primitivas que añaden geometría y ediciones que actúan sobre una \
selección de caras. Las primitivas etiquetan sus caras (top, bottom, side, front…) y extrude, inset y bisect \
añaden las etiquetas que pidas: selecciona por etiqueta, normal o caja, nunca por índice. Para agujeros y \
encajes, añade la pieza que hace de herramienta con una etiqueta y usa boolean. Para retocar un modelo hecho \
fuera (.glb, .gltf, .obj, .stl), empieza con la op import: sus piezas llegan etiquetadas con su nombre. \
BIBLIOTECA: los objetos de otras escenas .json se reutilizan con import (path y object; siguen los cambios \
del original y traen sus materiales, huesos y animaciones); library lista los de una carpeta con medidas y miniaturas.

Convenciones: metros, Y arriba, el frente del modelo mira a +Z. Apoya los objetos en y=0 y usa medidas reales \
(una silla mide ~0.9 m, una puerta ~2 m).

Flujo recomendado:
1. create_scene y set_material.
2. add_object con sus ops (op_doc da los campos de cada una). Un objeto puede juntar varias primitivas (piezas sueltas). Usa objetos distintos \
para lo que lleve otra transformación o se repita (instance_of reutiliza la malla); para otro material basta la op material. Una zona que usan varias ops (o el shader del motor: viento, desgaste) se marca con la op mask. Lo procedural va con campos (expresiones por punto con ruido, normal, máscaras: op_doc fields): displace para el relieve, scatter para repartir copias de otro objeto (hierba, piedras), y field en mask, paint y select. \
Un modelo con medidas que repites (una mesa, una escalera) o un algoritmo que las ops no hacen (un engranaje) va en un \
PLUGIN: la op plugin usa los instalados y op_doc plugin explica cómo escribir uno (ops con $parámetros o un programa).
3. render_views para VER el resultado: vistas ortográficas a la misma escala con rejilla en metros y una \
perspectiva. Magenta = caras vistas por detrás (normales invertidas o agujeros). highlight pinta en naranja lo \
que selecciona un select: compruébalo antes de extruir o borrar. Para ver todos los lados, views turntable; \
para un encuadre de presentación, set_camera y su nombre en views (las cámaras van también en el .glb); \
set_environment ilumina con un cielo (estudio, día, atardecer, nublado o un .hdr/.exr), con sombras de su sol, y \
quality final traza la luz (reflejos, rebotes, emisivos) para la imagen definitiva.
4. analyze: medidas, etiquetas y problemas (bordes abiertos, no-manifold, normales, autointersecciones y \
piezas que se atraviesan); con upto, el estado antes de una op.
5. edit_ops corrige la lista (reemplaza, inserta o borra ops); update_object mueve, gira o reasigna.
6. export: .glb para juegos, web y Blender; .obj; .stl (en mm) para imprimir. Para juegos, bake pasa el detalle \
de un objeto alto (oculto) a uno de pocos polígonos (normal map y oclusión), lod añade niveles de detalle con \
presupuesto de triángulos, collision mallas de colisión y pivot el origen (base: lo que se apoya). Con target \
(godot, unity, unreal, threejs), export elige las opciones de ese motor y, como analyze, avisa de lo que no admite.
7. Animación: skeleton en el objeto (huesos dentro de la malla: los pesos salen solos; constraints: ik para \
piernas y brazos, mirar a un objeto, copiar giros, y limits en los huesos: op_doc constraints), bone pega otro objeto a un hueso, shape_keys guarda formas clave (morph targets: op_doc shape_keys), set_animation guarda claves (y \
pesos de formas) y render_views con animation (y bones) muestra las poses; el .glb lleva esqueletos, formas y \
animaciones. Retoques a mano (pesos donde los calculados fallan, bultos en una forma clave, una máscara pintada, la jaula de bake): \
update_object brush (op_doc brush) y render_views weights para ver los pesos de un hueso o una máscara.

Las ediciones confirman con un resumen (tamaño, caras, problemas); get_scene lista todo con las ops numeradas.";

/// Resumen de las operaciones para el esquema de add_object; el detalle de
/// cada una (campos y valores por defecto) está en `OPS_DOC` y lo da op_doc.
const OPS_SUMMARY: &str = "\
Ops en orden: {op: nombre, campos}. op_doc da los campos y valores por defecto. PRIMITIVAS (añaden una pieza; \
center, rotation en grados, tag extra): cube size: caras top, bottom, front (+Z), back, right (+X), left | \
plane size [x,z]: top | cylinder radius, height, radius_top (0 = cono): eje Y; top, bottom, side | sphere radius | \
torus radius, tube | prism points [[x,z],...], height: planta extruida en Y | lathe points \
[[radio,y],...]: perfil girado en Y | sweep path [[x,y,z],...] con points (perfil) o radius: tubos, molduras | \
loft sections [{y, points},...]: une contornos | import path (.glb, .gltf, .obj, .stl o escena .json con \
object): malla editable, piezas etiquetadas. EDICIONES (sobre select; sin él, todo): translate offset \
| rotate degrees | scale factor | extrude distance, tag, side_tag | inset amount | bevel amount, segments | \
subdivide levels | bisect origin, normal, keep, fill | mirror axis | boolean operation, select u object (herramienta) \
| array count, offset, rotation | scatter object: copias al azar | solidify thickness | smooth | \
displace by: relieve | merge | simplify ratio o triangles | delete | flip | \
tag name | shade angle: sombreado | material name | mask name: máscara | uv mode | paint color | ao distance: oclusión | sculpt (pincel) | plugin name, params (op_doc plugin). select: \"etiqueta\" o {tags, not_tags, normal, angle, min, \
max, material, mask, field}. Campos (by, field…): op_doc fields.";

/// Detalle de cada operación (y de select) para op_doc; campo=valor por
/// defecto. Un test comprueba que no falte ningún campo.
const OPS_DOC: &[(&str, &str)] = &[
    ("primitivas", "Todas admiten center=[0,0,0], rotation=[0,0,0] en grados y tag: etiqueta extra de sus caras."),
    ("cube", "{op: cube, size=[1,1,1], segments=[1,1,1]} caras top, bottom, front (+Z), back, right (+X), left"),
    ("plane", "{op: plane, size=[1,1] (x, z), segments=[1,1]} mira a +Y, cara top"),
    ("cylinder", "{op: cylinder, radius=0.5, radius_top (=radius; 0 = cono), height=1, segments=16, caps=true} eje Y; top, bottom, side"),
    ("sphere", "{op: sphere, radius=0.5, segments=16, rings=8} side"),
    ("torus", "{op: torus, radius=0.5, tube=0.15, segments=24, tube_segments=12} anillo horizontal; side"),
    ("prism", "{op: prism, points: [[x,z],...], height=1} contorno visto desde arriba (cóncavo vale) extruido en Y; top, bottom, side"),
    ("lathe", "{op: lathe, points: [[radio,y],...], segments=24, caps=true} perfil girado en Y, de abajo arriba por \
fuera; radio 0 cierra; side, top, bottom"),
    ("sweep", "{op: sweep, path: [[x,y,z],...], points: [[x,y],...] (perfil; sin él, círculo de radius=0.05 y sides=12), \
smooth=false (curva suave, segments=8 tramos por par), corner_radius=0 (sin smooth: arcos en las \
esquinas, codos de tubería; 0 = en inglete), closed=false (anillo), caps=true, \
twist=0 (grados), taper=1 (escala al final)} tubos, cables, molduras; perfil con x a la derecha e y arriba del camino; side, start, end"),
    ("loft", "{op: loft, sections: [{y, points: [[x,z],...], rotation (grados: inclina la sección), offset}, ...] de abajo \
arriba (con distinto número de puntos), smooth=false, segments=8, caps=true} une contornos: cascos, botellas; side, bottom, top"),
    ("import", "{op: import, path (.glb, .gltf, .obj, .stl en mm o escena .json; relativo a la escena), object (de la escena \
.json, con sus hijos y en su espacio; sin él, todo lo visible), merge=true (false: caras del archivo tal cual), quads=0 (ángulo máx. para juntar triángulos en cuadriláteros), scale=1, materials ({del archivo: de la escena}; se rellena solo), on_conflict=rename (con un material de la escena \
del mismo nombre: rename lo usa si es igual y si no crea roble_2; reuse, siempre el de la escena), morphs ({forma \
del archivo: peso})} \
malla editable con UV, colores y materiales (los de una escena, completos); cada pieza (nodo, objeto), etiquetada con su \
nombre; sigue los cambios del archivo. Sus huesos y piezas animadas (glTF o escena) dan al objeto su skeleton \
(weights imported; se rehacen con la op) y cada animación, una con pista clip; sus morph targets (y las formas clave de una escena), shape_keys (params que cambian morphs) con sus animaciones; sus cámaras van a la escena. library lista los assets de una carpeta."),
    ("ediciones", "Actúan sobre select (por defecto todas las caras)."),
    ("translate", "{op: translate, offset, falloff (m: lo de alrededor se mueve en parte, con caída suave), mask \
(máscara que escala el cambio en cada vértice)}"),
    ("rotate", "{op: rotate, degrees: [x,y,z], pivot (centro de la selección), falloff, mask}"),
    ("scale", "{op: scale, factor: [x,y,z], pivot, falloff, mask}"),
    ("extrude", "{op: extrude, distance, direction (normal media de cada región), individual=false, tag (caras movidas), \
side_tag (paredes)} negativo = hundir"),
    ("inset", "{op: inset, amount (m desde el borde), depth=0, individual=false (cada cara aparte; si no, por regiones), \
tag (cara interior), side_tag (anillo)} un amount que no cabe se reduce"),
    ("bevel", "{op: bevel, amount (m), width_mode=offset (offset: lo que entra en cada cara | width: ancho del chaflán | \
depth: de la arista al chaflán), segments=1 (1 chaflán; más, redondeado con arcos), angle (grados), tag (caras nuevas)} bisela \
el borde de select y las aristas que doblan más de angle; sin ninguno, angle 30. Un amount que no cabe se reduce"),
    ("subdivide", "{op: subdivide, levels=1, smooth=true (Catmull-Clark; false = lineal), crease (selección: su borde no se redondea), \
crease_angle (grados: tampoco las aristas más dobladas), sharpness (niveles que sigue afilado; sin él, siempre)} toda la malla"),
    ("bisect", "{op: bisect, origin=[0,0,0], normal=[0,1,0], keep=both (both | above = lado de la normal | below), fill=false \
(tapa el corte), tag (tapa)} both solo añade aristas"),
    ("mirror", "{op: mirror, axis (x|y|z), origin=0, bisect=true (antes quita lo que pasa al otro lado)} copia simétrica soldada"),
    ("boolean", "{op: boolean, operation (union | difference | intersection), tag (caras que vienen de select), object (otro objeto \
como herramienta, donde esté en el mundo; ocúltalo con visible false)} select = sólidos \
cerrados que hacen de herramienta sobre las piezas cerradas que tocan (difference resta y la herramienta \
desaparece); sin select, union junta todo e intersection deja lo común. Una cara agujereada sigue siendo una (con contornos interiores)"),
    ("array", "{op: array, count (total), offset=[0,0,0], rotation=[0,0,0] (grados por copia), pivot=[0,0,0], merge=false}"),
    ("scatter", "{op: scatter, object (otro objeto, oculto: su malla sin su transformación, con su material), count (puntos) \
o density (puntos por m²), weight (campo: probabilidad 0-1 de quedarse; mask('hierba'), n.y > 0.8), spacing=0 (m entre copias), \
seed=0, align=normal (+Y de la copia por la normal | up: de pie), rotation (campo, grados: número = sobre su +Y, vector = X→Y→Z), \
scale (campo: número o vector), tag (caras de las copias)} copias en puntos al azar de select (reproducible): hierba, piedras, \
remaches. Las copias conservan sus etiquetas; en el .glb van como instancias (EXT_mesh_gpu_instancing) si ninguna op de \
después las cambia (con target godot o unreal, en la malla). Ej.: rotation \"360 * random(p)\", scale \"0.7 + 0.6 * random(p + 1)\""),
    ("solidify", "{op: solidify, thickness} grosor hacia dentro; etiquetas inner y rim"),
    ("smooth", "{op: smooth, iterations=1, factor=0.5, mask}"),
    ("displace", "{op: displace, by (campo: número = metros por la normal de cada vértice; vector = en los ejes del objeto)} \
mueve los vértices de select (y los de su borde): relieve, rocas, terreno. Necesita vértices: subdivide o segments antes. \
Ej.: \"0.08 * fbm(p * 3)\", \"0.2 * smoothstep(0.4, 0.6, rel.y)\", \"vec(0, 0.3 * sin(p.x * 6), 0)\""),
    ("fields", "Campo: expresión que da un número o un vector [x,y,z] en cada punto (vértice en displace, esquina en mask y \
paint, centro de la cara en select, punto en scatter); en JSON, texto o número. Lee: p (posición, ejes del objeto), n (normal), \
uv, color (lineal; 1 sin color), rel (p en la caja de la malla, 0-1), bbox_min, bbox_max, pi, mask(\"nombre\"). Operadores + - * / ^, \
< > <= >= == != (dan 0 o 1), .x .y .z; un número con un vector vale en los tres ejes. Funciones: sin cos tan asin acos atan \
atan2 sqrt abs sign floor ceil round fract exp log pow mod min max clamp(x,lo,hi) mix(a,b,t) step(borde,x) \
smoothstep(a,b,x) if(cond,sí,no) vec(x,y,z) length distance dot cross normalize, y ruido de periodo 1 (escala p): noise(v) \
(Perlin, -1 a 1), fbm(v, octavas=5) (fractal, -1 a 1), voronoi(v) (distancia al punto de su celda: 0 a ~0.9), cell(v) \
(número 0-1 de la celda: piedras, baldosas), random(x) (0-1, igual para el mismo valor). Ej.: musgo arriba \
\"smoothstep(0.5, 0.9, n.y) * (0.6 + 0.4 * fbm(p * 5))\""),
    ("merge", "{op: merge, distance=0.0001} suelda vértices"),
    ("simplify", "{op: simplify, ratio (fracción de triángulos que quedan), triangles (cuántos quedan), error (desviación máx. en m), \
attributes=1 (peso de UV y color por vértice frente a la forma; 0 = solo la forma)} menos polígonos sin deformar bordes, costuras UV, \
materiales ni etiquetas"),
    ("delete", "{op: delete, select (obligatoria)}"),
    ("flip", "{op: flip} invierte normales"),
    ("tag", "{op: tag, name, remove=false}"),
    ("material", "{op: material, name} material de la escena para esas caras"),
    ("plugin", "{op: plugin, name, params ({parámetro: valor}; los que falten, por defecto), select (llega a sus ops como \
$select)} op de un plugin: <name>.json o <name>/plugin.json en la carpeta plugins de la escena o en las del usuario \
(~/.config/modeleasy/plugins, MODELEASY_PLUGINS). Para un generador que repites, escribe uno. Manifiesto: {description, \
params: {nombre: {default (da el tipo; sin él, obligatorio), doc, min, max}}, y ops o command}. ops: lista de ops donde \
\"$p\" es el valor del parámetro p, $p dentro de un texto se sustituye (campos, nombres) y un texto \"=expr\" se calcula con \
el lenguaje de los campos (\"=$alto / 2\", \"=vec(0, $alto, 0)\"); sin import ni object; puede usar otros plugins. command: \
[programa, args] (solo en las carpetas del usuario; corre en la del plugin; reads_mesh=false, timeout=30 s): lee de la \
entrada {params, mesh (con reads_mesh): {vertices: [[x,y,z]], faces: [{verts, tags, material, uv, color, selected}]}} y \
escribe {add: malla} (se añade) o {mesh: malla} (sustituye); en sus caras: verts (antihorario visto desde fuera), holes \
(contornos interiores, al revés), tags, material, uv y color (RGB lineal) por esquina, from (índice de una cara recibida: hereda etiquetas, material y atributos). Al cambiar \
sus archivos se rehacen las mallas que lo usan."),
    ("mask", "{op: mask, name, value=1 (0-1; 0 borra), to (degradado hasta este valor según axis=y en la caja de \
select), falloff (m: se apaga alrededor), field (campo 0-1 en cada esquina, por value; en vez de to)} máscara con nombre: un valor por vértice (hasta 4 por objeto; 0 donde no \
se puso) que siguen las ops siguientes. La leen select mask, mask de translate, rotate, scale y smooth, el assign del \
skeleton (mask: cuánto va con el hueso; 1 = entero) y el .glb (atributo _NOMBRE: viento o desgaste en el shader); \
render_views weights la muestra. Con paint: {surface, values} (pintada a mano con brush edit mask; no se escribe a \
mano) va sola y suma lo pintado a lo que había"),
    ("shade", "{op: shade, angle=30 (grados; 0 = plano, 180 = todo suave), sharp=false (el borde de select queda \
vivo)} sombreado de esas caras, que las sigue por las ops (y al importar el objeto) y manda sobre smooth_angle"),
    ("uv", "{op: uv, mode=box (box: desde el lado de la caja al que mira | plane: según axis | cylinder: \
alrededor de axis | sphere | unwrap: islas sin solapes en [0,1], las rejillas de cuadriláteros en \
rectángulos, para hornear), axis=y, size=1 \
(m por repetición), fit=false (estira a [0,1] en la caja de select), rotation=0, offset=[0,0], angle=60 y \
margin=0.01 (unwrap)} coordenadas de textura, tras las ops que cambian la forma"),
    ("paint", "{op: paint, color=\"#ffffff\", to (degradado hasta este color según axis=y), jitter=0 (varía el brillo \
de cada cara, 0-1), field (campo en cada esquina: número 0-1 que mezcla color y to, o sin to multiplica; vector = RGB lineal \
que multiplica)} color por vértice; multiplica al del material (usa uno blanco)"),
    ("ao", "{op: ao, distance (alcance; 1/4 del objeto), samples=64, strength=1, objects (otros que \
también tapan: suelo, pared), texture=false (true: por píxel, horneada sobre las UV de la malla final como bake; \
en el .glb, occlusionTexture)} oclusión ambiental en el color por vértice (más vértices, más detalle)"),
    ("bake", "campo bake del objeto (ver add_object), además: size=1024, distance (m entre superficies; 5 % del \
objeto), ao_distance (1/4 del objeto), samples=32, cage (los rayos salen de una jaula a distance por \
la normal interpolada; \"smooth\": por la normal media de cada vértice, sin cortes en las aristas duras de una malla \
baja facetada; o un objeto oculto con la misma topología, como una instancia escalada: los rayos van de él a esta \
superficie), match: [grupos] (las caras con esa etiqueta solo ven las de from con esa etiqueta o el objeto de ese \
nombre; las demás, lo que no está en ningún grupo; piezas cercanas no se mezclan, ni en la oclusión)"),
    ("shape_keys", "campo del objeto: [{name, weight=0 (peso en reposo; la escena se ve con él), params: [{op: índice, \
set: {campo: valor}}] (cambia ops del objeto), ops: [...] (ediciones al final: translate con falloff, smooth)}] \
formas clave (morph targets del .glb): misma topología, solo mueven vértices. Se animan con shapes en las pistas."),
    ("constraints", "campo constraints del skeleton: pila que se resuelve en orden tras las claves. Todas: {type, \
bone (el que gira), weight=1 (0-1; se anima con constraints en la pista del objeto: {name: [[t, peso]]}, 0 la apaga), \
name (=bone; distinto si dos giran el mismo hueso)}. ik: {bone (último de la cadena), target (hueso de control fuera \
de la cadena, de la raíz o de otro hueso cuya pose sigue: la punta de bone va a su cabeza), pole (hueso hacia el que se \
dobla rodilla o codo; sin él, hacia donde ya se dobla), bend (si la cadena está recta en reposo, hacia dónde va la \
articulación: codo [0,0,-1]; sin él, hacia el pole en reposo o +Z), chain=2 (huesos contando bone; 2 exacta, más \
FABRIK, 1 apunta)}: anima el target (y el pole); en reposo pon \
el target en la punta; el pie suele colgar del target. look_at: {target (hueso) u object (otro objeto, no uno que \
cuelgue de este), axis (dirección en reposo que apunta; sin ella, la del hueso; cabeza: [0,0,1])}: gira lo justo \
para apuntar ahí (cabeza, ojos, cañón). copy_rotation: {from (hueso), axes=\"xyz\" \
(los que copia), space=local (lo que gira from desde su reposo, sobre su padre) | world (lo que gira desde su \
reposo con sus padres; orientados igual en reposo, quedan igual), add=false (suma al \
suyo)}. En un hueso, limits: {min: [x,y,z], max} grados en los ejes de sus claves: claves y restricciones no lo giran \
fuera (la IK llega lo más cerca que le dejan; rodilla: solo X). El .glb lleva los giros horneados."),
    ("sculpt", "{op: sculpt, surface: {points, triangles}, offsets} lo esculpido a mano (pincel de la interfaz o \
brush): un trozo de la superficie con el desplazamiento de cada punto; cada vértice se mueve como el punto más \
cercano (a menos de media arista y del mismo lado), así sobrevive a cambios en otras ops. No se escribe a mano: usa brush"),
    ("brush", "campo brush de update_object: toques de pincel a mano, guardados sobre la superficie (no por \
vértice: siguen valiendo si cambian otras ops; analyze avisa si la superficie se movió). {edit: sculpt (op sculpt al \
final de ops, o la forma shape_key) | mask (op mask con paint al final de ops; la máscara mask, que se crea si no existe) | weights (skeleton.paint: manda sobre los pesos calculados) | cage (bake.cage_offsets: \
separa más o menos la jaula de bake; no con cage objeto), tool (sculpt: inflate | deflate | smooth | erase; weights: \
add | subtract | erase (vuelve a los calculados), con bone; mask: add | subtract | smooth | erase; cage: push | pull | erase), radius (m), strength=0.5, \
strokes: [[x,y,z], ...] (toques, en el espacio del objeto, llevados a la superficie)}. Mira pesos y máscaras con \
render_views weights. Al cambiar skeleton, bake o shape_keys sin paint, cage_offsets o sculpt se conservan los de antes"),
    ("select", "una etiqueta (\"top\") o {tags: [...] (alguna), not_tags, normal: [x,y,z], angle=30 (grados), \
min: [x,y,z], max: [x,y,z] (caja que contiene el centro de la cara; null deja libre un eje), material, mask \
(máscara ≥ 0.5), field (campo ≥ 0.5 en el centro de la cara: \"n.y > 0.7\", \"random(p) < 0.3\")}; todas las condiciones a la vez."),
];

/// El detalle de las ops pedidas (todas si no se pide ninguna).
fn op_doc(names: &[String]) -> Result<String, String> {
    if names.is_empty() {
        return Ok(OPS_DOC.iter().map(|(_, d)| *d).collect::<Vec<_>>().join("\n"));
    }
    let mut out = Vec::new();
    for name in names {
        let Some((_, d)) = OPS_DOC.iter().find(|(n, _)| n == name) else {
            let all: Vec<&str> = OPS_DOC.iter().map(|(n, _)| *n).collect();
            return Err(format!("no hay op '{name}'; hay: {}", all.join(", ")));
        };
        out.push(*d);
    }
    Ok(out.join("\n"))
}

fn ops_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "array", "items": {"type": "object"}, "description": OPS_SUMMARY})
}

fn ops_ref_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "array",
        "items": {"type": "object"},
        "description": "Operaciones como en add_object ({op: ..., ...})."
    })
}

/// Quita del esquema lo que no aporta y ocupa contexto.
fn slim_schema(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            // [x, y, z] ya dice cuántos números van.
            for keyword in ["$schema", "title", "format", "minimum", "maximum", "minItems", "maxItems"] {
                map.remove(keyword);
            }
            let trivial = |v: &Value| matches!(v, Value::Null | Value::Bool(false)) || v.as_array().is_some_and(Vec::is_empty);
            if map.get("default").is_some_and(trivial) {
                map.remove("default");
            }
            if let Some(Value::Array(types)) = map.get_mut("type") {
                types.retain(|t| t != "null");
                if let [only] = types.as_slice() {
                    let only = only.clone();
                    map.insert("type".into(), only);
                }
            }
            if let Some(Value::Object(properties)) = map.get_mut("properties") {
                properties.values_mut().for_each(slim_schema);
            }
            for (key, value) in map.iter_mut() {
                if key != "properties" && key != "default" {
                    slim_schema(value);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(slim_schema),
        _ => {}
    }
}

/// Mapas, alfa y transformación de UV de un material, para el resumen.
fn material_extras(m: &Material) -> String {
    let mut out = String::new();
    if m.transmission > 0.0 {
        out += &format!(" transmission {} ior {}", m.transmission, m.ior);
        match m.thickness {
            Some(0.0) => out += " pared fina",
            Some(t) => out += &format!(" thickness {t}"),
            None => {}
        }
        if let Some(c) = m.attenuation_color {
            out += &format!(" attenuation {} a {} m", c.to_hex(), m.attenuation_distance.unwrap_or(1.0));
        }
    } else if m.ior != 1.5 {
        out += &format!(" ior {}", m.ior);
    }
    for (field, path) in m.maps() {
        let key = field.trim_end_matches("_map");
        out += &format!(" {key} {path}");
        if let Some(t) = m.map_transforms.get(key) {
            out += &format!(" (uv {})", serde_json::to_string(&t).unwrap_or_default());
        }
        match key {
            "normal" if m.normal_scale != 1.0 => out += &format!(" ×{}", m.normal_scale),
            "occlusion" if m.occlusion_strength != 1.0 => out += &format!(" ×{}", m.occlusion_strength),
            _ => {}
        }
    }
    if m.alpha_mode.is_some() {
        out += &format!(" alpha {}", m.alpha().name());
        if m.alpha() == modeleasy_core::AlphaMode::Mask {
            out += &format!(" {}", m.alpha_cutoff);
        }
    }
    if let Some(t) = &m.uv_transform {
        out += &format!(" uv_transform {}", serde_json::to_string(t).unwrap_or_default());
    }
    out
}

fn texture_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": ["object", "string"]})
}

fn pivot_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": ["string", "array"]})
}

fn shapes_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "array", "items": {"type": "object"}})
}

fn parse_shape_keys(value: Value) -> Result<Vec<modeleasy_core::ShapeKey>, String> {
    serde_json::from_value(value).map_err(|e| format!("shape_keys: {e}"))
}

fn object_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "object"})
}

fn parse_bake(value: Value) -> Result<Bake, String> {
    let b: Bake = serde_json::from_value(value).map_err(|e| format!("bake: {e}"))?;
    b.validate().map_err(|e| format!("bake: {e}"))?;
    Ok(b)
}

fn parse_collision(value: Value) -> Result<Collision, String> {
    let c: Collision = serde_json::from_value(value).map_err(|e| format!("collision: {e}"))?;
    c.validate().map_err(|e| format!("collision: {e}"))?;
    Ok(c)
}

fn parse_pivot(value: Value) -> Result<Pivot, String> {
    serde_json::from_value(value).map_err(|e| e.to_string())
}

fn parse_skeleton(value: Value) -> Result<modeleasy_core::Skeleton, String> {
    let s: modeleasy_core::Skeleton = serde_json::from_value(value).map_err(|e| format!("skeleton: {e}"))?;
    s.validate().map_err(|e| format!("skeleton: {e}"))?;
    Ok(s)
}

fn tracks_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "array", "items": {"type": "object"}, "description": "{object, bone (sin él, el objeto), \
interpolation=linear (step | smooth: frena en las claves), rotation_mode=euler (quat: \
camino más corto, claves directas al .glb), position, rotation (grados), scale: \
[[t, [x,y,z]], ...], shapes: {forma clave: [[t, peso], ...]}, constraints: {restricción: [[t, peso]]}, clip: animación del archivo de su op import \
(mueve sus huesos; los que tengan pista propia usan la suya)} t en s, en aumento. Objeto: valores de su transformación. Hueso: se suman al reposo \
(position en ejes del padre; rotation sobre su head en los del objeto; con roll, rotation y scale en \
los suyos)."})
}

fn parse_lod(value: Value) -> Result<Lod, String> {
    let l: Lod = serde_json::from_value(value).map_err(|e| format!("lod: {e}"))?;
    l.validate().map_err(|e| format!("lod: {e}"))?;
    Ok(l)
}

fn parse_ops(values: Vec<Value>) -> Result<Vec<Op>, String> {
    values
        .into_iter()
        .enumerate()
        .map(|(i, v)| {
            // Con el error, el detalle de la op: así se corrige sin preguntar.
            let doc = v.get("op").and_then(Value::as_str).and_then(|n| op_doc(&[n.to_string()]).ok());
            serde_json::from_value::<Op>(v)
                .map_err(|e| format!("op {i}: {e}{}", doc.map(|d| format!("\n{d}")).unwrap_or_default()))
        })
        .collect()
}

/// `n` momentos repartidos por una animación (sin repetir el final si se repite).
fn sample_times(anim: &modeleasy_core::Animation, n: usize) -> Vec<f64> {
    let d = anim.duration();
    let steps = if anim.looping { n } else { n.saturating_sub(1).max(1) };
    let mut out: Vec<f64> = (0..n).map(|k| (d * k as f64 / steps as f64 * 1000.0).round() / 1000.0).collect();
    out.dedup();
    out
}

fn parse_color(field: &str, text: &str) -> Result<Color, String> {
    Color::from_hex(text).map_err(|e| format!("{field}: {e}"))
}

// ---------- Argumentos ----------

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateSceneArgs {
    /// Ruta del nuevo archivo .json.
    pub path: String,
    /// Nombre de la escena (por defecto, el del archivo).
    pub name: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetSceneArgs {
    pub path: String,
    /// Incluir las operaciones de cada objeto (por defecto sí).
    pub ops: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetMaterialArgs {
    pub path: String,
    pub name: String,
    /// "#rrggbb" sRGB. Obligatorio al crear.
    pub color: Option<String>,
    /// 0 dieléctrico (madera, plástico) .. 1 metal.
    pub metallic: Option<f32>,
    /// 0 espejo .. 1 mate (por defecto 0.6).
    pub roughness: Option<f32>,
    /// "#rrggbb" de luz propia; "" lo quita.
    pub emissive: Option<String>,
    /// 1 opaco .. 0 transparente.
    pub opacity: Option<f32>,
    /// 0..1 luz que lo atraviesa refractada (vidrio, agua; la tiñe color: usa #ffffff). Con caras curvas, smooth_angle.
    pub transmission: Option<f32>,
    /// Índice de refracción (1.5 vidrio, 1.33 agua, 2.42 diamante).
    pub ior: Option<f32>,
    /// Grosor en m para los motores; 0 = pared fina (no dobla la luz: ventana de un plano); <0 automático.
    pub thickness: Option<f32>,
    /// {color, distance=1 m}: color que toma la luz al cruzar distance por dentro; "" la quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub attenuation: Option<Value>,
    /// Textura (necesita UV: op uv): {pattern: checker | stripes | tiles | bricks | noise | wood | dots
    /// (mezcla color y color2) | image (PNG/JPEG en image, ruta relativa a la escena, teñida por color:
    /// usa #ffffff), color2, repeat (veces por unidad de UV; 4, o 1 en image), bump=0 (relieve 0-1),
    /// variation=0 (0-1), size (px, automático), seed=0}. "" la quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub texture: Option<Value>,
    /// Mapas glTF (sin repeat): {normal, metal_rough (G rugosidad, B metálico), occlusion (R),
    /// emissive}: ruta PNG/JPEG, "" lo quita, o {path, uv_transform, scale (normal), strength (occlusion 0-1)}.
    #[serde(default)]
    #[schemars(schema_with = "object_schema")]
    pub maps: Option<Value>,
    /// opaque, blend (opacity y alfa de la imagen) o mask (recorte: hojas, rejas).
    pub alpha_mode: Option<String>,
    /// Umbral de mask (0.5).
    pub alpha_cutoff: Option<f32>,
    /// {offset [u,v], scale [u,v], rotation grados} de las UV de todas sus texturas; "" lo quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub uv_transform: Option<Value>,
    /// Borrar el material (si nadie lo usa).
    #[serde(default)]
    pub remove: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetEnvironmentArgs {
    pub path: String,
    /// studio (focos), sky (sol), sunset u overcast.
    pub preset: Option<String>,
    /// .hdr o .exr en vez de preset; "" lo quita.
    pub image: Option<String>,
    /// Grados en Y (mueve el sol).
    pub rotation: Option<f64>,
    /// 1 por defecto.
    pub intensity: Option<f64>,
    /// Verlo de fondo.
    pub background: Option<bool>,
    #[serde(default)]
    pub remove: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetCameraArgs {
    pub path: String,
    pub name: String,
    /// m; obligatorio al crear.
    pub position: Option<[f64; 3]>,
    /// Punto al que mira; obligatorio al crear.
    pub target: Option<[f64; 3]>,
    /// Campo de visión vertical en grados (40).
    pub fov: Option<f64>,
    /// Ancho/alto de la imagen (1; 16:9 = 1.778).
    pub aspect: Option<f64>,
    #[serde(default)]
    pub remove: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddObjectArgs {
    pub path: String,
    pub name: String,
    /// Objeto padre; la transformación es relativa a la suya.
    pub parent: Option<String>,
    pub position: Option<[f64; 3]>,
    /// Grados, X luego Y luego Z.
    pub rotation: Option<[f64; 3]>,
    pub scale: Option<[f64; 3]>,
    /// Material de las caras sin material propio.
    pub material: Option<String>,
    /// Sombreado suave entre caras a menos de estos grados (40; 180 = todo). Sin él, plano. Solo en caras sin el suyo (op shade, import).
    pub smooth_angle: Option<f64>,
    /// Reutiliza la malla de otro objeto (sin ops).
    pub instance_of: Option<String>,
    pub visible: Option<bool>,
    #[serde(default)]
    #[schemars(schema_with = "ops_schema")]
    pub ops: Vec<Value>,
    /// Hornea a textura sobre sus UV (acaba las ops con {op: uv, mode: unwrap}): {from: [objetos de alto detalle
    /// superpuestos, ocultos] (sin from, él mismo), maps: [normal | ao | color] (normal y ao; sin from, ao),
    /// size, distance, cage… (op_doc bake)}.
    #[serde(default)]
    #[schemars(schema_with = "object_schema")]
    pub bake: Option<Value>,
    /// LOD para juegos: {levels=[0.5, 0.25, 0.125] (fracción de triángulos de LOD1, LOD2…), budget
    /// (triángulos máx.; se avisa)}. Van en .glb; render_views con lod los dibuja.
    #[serde(default)]
    #[schemars(schema_with = "object_schema")]
    pub lod: Option<Value>,
    /// Colisión: {shape=hull (box | hull: una envolvente convexa | convex: varias que siguen los huecos |
    /// mesh: solo estáticos), max_vertices=32, max_hulls=8 y concavity=0.03 (convex: aire tolerado)}. Va en
    /// .glb; render_views con collision la dibuja.
    #[serde(default)]
    #[schemars(schema_with = "object_schema")]
    pub collision: Option<Value>,
    /// Origen al exportar (el motor lo coloca y gira desde ahí): base (centro de abajo), center, top o [x,y,z]
    /// de la malla. No lo mueve.
    #[serde(default)]
    #[schemars(schema_with = "pivot_schema")]
    pub pivot: Option<Value>,
    /// Esqueleto: {bones: [{name, parent, head: [x,y,z] (articulación), tail, deform=true, roll (grados: ejes
    /// propios como Blender, +Y a la punta; sus claves giran y escalan en ellos), twist_segments (2-8: reparte el giro
    /// sobre su eje y el del hijo de la punta: antebrazo), limits}] en la malla; weights=heat (suave: personajes) | rigid (cada pieza suelta con un hueso: máquinas) | voxel (por volumen: piezas que se atraviesan, ropa) | imported (los del .glb de import); assign:
    /// [{bone, select o mask}] fija caras; constraints: ik, look_at, copy_rotation (op_doc constraints)}.
    #[serde(default)]
    #[schemars(schema_with = "object_schema")]
    pub skeleton: Option<Value>,
    /// Hueso del padre al que va pegado (lo sigue al animarse).
    pub bone: Option<String>,
    /// Formas clave (morph targets): op_doc shape_keys.
    #[serde(default)]
    #[schemars(schema_with = "shapes_schema")]
    pub shape_keys: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateObjectArgs {
    pub path: String,
    pub name: String,
    pub rename: Option<String>,
    /// "" lo deja en la raíz.
    pub parent: Option<String>,
    pub position: Option<[f64; 3]>,
    pub rotation: Option<[f64; 3]>,
    pub scale: Option<[f64; 3]>,
    /// "" lo quita.
    pub material: Option<String>,
    /// 0 vuelve al sombreado plano.
    pub smooth_angle: Option<f64>,
    pub visible: Option<bool>,
    /// "" deja de ser instancia (y queda sin ops).
    pub instance_of: Option<String>,
    /// Como en add_object; "" lo quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub bake: Option<Value>,
    /// Como en add_object; "" lo quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub lod: Option<Value>,
    /// Como en add_object; "" lo quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub collision: Option<Value>,
    /// Como en add_object; "" lo quita.
    #[serde(default)]
    #[schemars(schema_with = "pivot_schema")]
    pub pivot: Option<Value>,
    /// Como en add_object; "" lo quita.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub skeleton: Option<Value>,
    /// "" lo despega.
    pub bone: Option<String>,
    /// La lista entera; [] las quita.
    #[serde(default)]
    #[schemars(schema_with = "shapes_schema")]
    pub shape_keys: Option<Value>,
    /// true: pasa su escala a la malla y a sus hijos (queda en 1, nada se mueve).
    #[serde(default)]
    pub apply_scale: bool,
    /// Pincel a mano (esculpir, máscaras, pesos, jaula): op_doc brush.
    #[serde(default)]
    #[schemars(schema_with = "texture_schema")]
    pub brush: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAnimationArgs {
    pub path: String,
    pub name: String,
    #[serde(default)]
    #[schemars(schema_with = "tracks_schema")]
    pub tracks: Vec<Value>,
    /// Se repite (andar): misma clave al principio y al final.
    #[serde(rename = "loop")]
    pub looping: Option<bool>,
    #[serde(default)]
    pub remove: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveObjectArgs {
    pub path: String,
    pub name: String,
    /// Borrar también sus hijos (si no, se rechaza cuando tiene hijos).
    #[serde(default)]
    pub recursive: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditOpsArgs {
    pub path: String,
    pub object: String,
    /// Posición de la lista donde actuar (por defecto, al final).
    pub at: Option<usize>,
    /// Cuántas ops borrar desde `at` antes de insertar (por defecto 0).
    #[serde(default)]
    pub remove: usize,
    /// Ops a insertar en `at`.
    #[serde(default)]
    #[schemars(schema_with = "ops_ref_schema")]
    pub ops: Vec<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpDocArgs {
    /// Nombres de ops (o select); sin ellos, todas.
    #[serde(default)]
    pub ops: Vec<String>,
    /// Escena (plugins de su carpeta).
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryArgs {
    /// Carpeta; por defecto MODELEASY_LIBRARY o la raíz.
    pub dir: Option<String>,
    /// Escena que importará (path relativo a ella).
    pub path: Option<String>,
    /// Texto en el archivo, objeto o etiqueta.
    pub filter: Option<String>,
    /// Miniaturas (hasta 24).
    pub preview: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalyzeArgs {
    pub path: String,
    /// Un objeto en detalle; sin él, la escena.
    pub object: Option<String>,
    /// Analiza el objeto como estaba antes de su op número `upto`.
    pub upto: Option<usize>,
    /// godot, unity, unreal o threejs: avisa de lo que ese motor no admite o cambia.
    pub target: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HighlightArgs {
    pub object: String,
    pub select: Selection,
    /// Muestra el objeto como estaba antes de su op número `upto`.
    pub upto: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderArgs {
    pub path: String,
    /// front, back, right, left, top, bottom, perspective (por defecto front, right, top, perspective), uv (rojo = solapes), bake (rojo = sin superficie de from), una cámara o turntable (8 vistas alrededor; turntable:<cámara>).
    pub views: Option<Vec<String>>,
    /// Píxeles de cada vista (400).
    pub size: Option<u32>,
    /// Solo estos objetos.
    pub objects: Option<Vec<String>>,
    /// Alambre de los polígonos (por defecto sí).
    pub wireframe: Option<bool>,
    /// Cuadros según las UV (rojiza = sin UV): costuras y estiramientos.
    pub checker: Option<bool>,
    /// Resalta en naranja `select` en `object`.
    pub highlight: Option<HighlightArgs>,
    /// Dibuja el LOD N de los objetos con lod.
    pub lod: Option<usize>,
    /// Dibuja las colisiones en verde translúcido.
    pub collision: Option<bool>,
    /// draft o final: trazado de luz (sombras, reflejos, rebotes; segundos) en vez de rasterizar.
    pub quality: Option<String>,
    /// Poses de esta animación en los segundos `times` (4 repartidos); sin views, perspective.
    pub animation: Option<String>,
    pub times: Option<Vec<f64>>,
    /// Dibuja los huesos.
    pub bones: Option<bool>,
    /// Colorea por el peso de este hueso o el valor de esta máscara (op mask): azul 0, rojo 1.
    pub weights: Option<String>,
    /// Guarda en .gif/.apng la animation o, sin ella, una vuelta (cámara: la de views).
    pub save: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportArgs {
    pub path: String,
    /// Archivos de salida: .glb, .obj o .stl (en mm).
    pub outputs: Vec<String>,
    /// .glb: colores sin textura y color por vértice a una textura de paleta (motores que ignoran el color por vértice).
    pub palette: Option<bool>,
    /// .glb, LOD: msft (por defecto), nodes (hijos _LOD0, _LOD1…) o none.
    pub lods: Option<String>,
    /// .glb, colisiones: godot (-convcolonly, por defecto), unreal (UCX_/UBX_), plain o none.
    pub collision: Option<String>,
    /// godot, unity, unreal o threejs: elige lods, collision y palette para él (.obj en cm en unreal) y avisa de
    /// lo que no admite.
    pub target: Option<String>,
    /// Solo este objeto y sus hijos, con el origen en su pivote y sin su posición ni su giro (un asset suelto).
    pub object: Option<String>,
}

// ---------- Servidor ----------

#[derive(Clone)]
pub struct ModelEasyServer {
    root: Arc<PathBuf>,
    /// Serializa las ediciones para que dos llamadas no pisen el mismo archivo.
    edit_lock: Arc<Mutex<()>>,
    tool_router: ToolRouter<Self>,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("error interno: {e}"))
}

fn object_index(doc: &Document, name: &str) -> Result<usize, String> {
    doc.object_index(name).ok_or_else(|| {
        let names: Vec<&str> = doc.objects.iter().map(|o| o.name.as_str()).collect();
        if names.is_empty() {
            format!("no existe el objeto '{name}'; la escena no tiene objetos")
        } else {
            format!("no existe el objeto '{name}'; objetos: {}", names.join(", "))
        }
    })
}

/// Resumen de un objeto tras una edición.
fn object_status(doc: &Document, scene: &EvaluatedScene, name: &str, with_ops: bool) -> String {
    let Some(i) = doc.object_index(name) else {
        return String::new();
    };
    let mut s = format!("{}\n{}", object_header(doc, i), object_brief(scene, name));
    // El presupuesto de triángulos se avisa en cada edición (es barato).
    let source = doc.objects[i].instance_of.as_deref().and_then(|n| doc.object(n)).unwrap_or(&doc.objects[i]);
    if let (Some(lod), Some(o)) = (&source.lod, scene.get(name)) {
        let tris = o.mesh.triangle_count();
        if lod.budget > 0 && tris > lod.budget as usize {
            s.push_str(&format!("\n  ! {tris} triángulos: se pasa del presupuesto de {} (op simplify)", lod.budget));
        }
    }
    if let Some(r) = modeleasy_geom::report::skin_report(doc, scene, name) {
        s.push_str(&format!("\n{r}"));
    }
    if let Some(r) = modeleasy_geom::report::shape_report(scene, name) {
        s.push_str(&format!("\n{r}"));
    }
    if let Some(r) = modeleasy_geom::report::edits_report(doc, scene, name) {
        s.push_str(&format!("\n{r}"));
    }
    if with_ops {
        let o = &doc.objects[i];
        for (k, op) in o.ops.iter().enumerate() {
            s.push_str(&format!("\n{k}: {}", op.to_line()));
        }
    }
    s
}

fn with_note(text: String, note: Option<String>) -> String {
    match note {
        Some(n) => format!("{text}\n{n}"),
        None => text,
    }
}

impl ModelEasyServer {
    fn resolve(&self, path: &str) -> PathBuf {
        let path = Path::new(path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        }
    }

    fn load(&self, path: &str) -> Result<(PathBuf, Document), String> {
        let path = self.resolve(path);
        let mut doc = Document::load(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Los huesos y clips de los import, al día con sus archivos.
        modeleasy_geom::import::refresh(&mut doc, None);
        Ok((path, doc))
    }

    /// Carga, modifica, evalúa y guarda. Si el resultado es inválido no se guarda nada.
    fn edit(
        &self,
        path: &str,
        change: impl FnOnce(&mut Document) -> Result<Option<String>, String>,
    ) -> Result<(Document, EvaluatedScene, Option<String>), String> {
        let _guard = self.edit_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (path, mut doc) = self.load(path)?;
        let before = doc.clone();
        let mut note = change(&mut doc)?;
        // Las ops import nuevas traen los materiales del archivo.
        let imported = modeleasy_geom::import::adopt(&mut doc, Some(&before));
        if !imported.is_empty() {
            note = Some(note.into_iter().chain(imported).collect::<Vec<_>>().join("\n"));
        }
        let scene = evaluate(&doc).map_err(|e| format!("cambio rechazado, no se ha guardado:\n{e}"))?;
        doc.save(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((doc, scene, note))
    }
}

#[tool_router(router = tool_router)]
impl ModelEasyServer {
    pub fn new(root: PathBuf) -> Self {
        let mut tool_router = Self::tool_router();
        for route in tool_router.map.values_mut() {
            let mut schema = Value::Object(route.attr.input_schema.as_ref().clone());
            slim_schema(&mut schema);
            if let Value::Object(schema) = schema {
                route.attr.input_schema = Arc::new(schema);
            }
        }
        Self {
            root: Arc::new(root),
            edit_lock: Arc::new(Mutex::new(())),
            tool_router,
        }
    }

    #[tool(description = "Crea una escena vacía (archivo .json).")]
    async fn create_scene(&self, params: Parameters<CreateSceneArgs>) -> ToolResult {
        let a = params.0;
        let path = self.resolve(&a.path);
        let _guard = self.edit_lock.lock().unwrap_or_else(|e| e.into_inner());
        if path.exists() && !a.overwrite {
            return Err(format!(
                "{} ya existe; usa overwrite=true para reemplazarla",
                path.display()
            ));
        }
        let name = a.name.unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("escena")
                .to_string()
        });
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        Document::new(name.clone()).save(&path)?;
        Ok(format!("Creada {} ('{name}')", path.display()))
    }

    #[tool(
        description = "Muestra la escena: materiales y objetos en jerarquía con transformación, tamaño, estado de la malla y ops numeradas."
    )]
    async fn get_scene(&self, params: Parameters<GetSceneArgs>) -> ToolResult {
        let a = params.0;
        let (_, doc) = self.load(&a.path)?;
        let with_ops = a.ops.unwrap_or(true);
        blocking(move || match evaluate(&doc) {
            Ok(scene) => scene_summary(&doc, Some(&scene), with_ops),
            Err(e) => format!(
                "{}\nLa escena tiene errores:\n{e}",
                scene_summary(&doc, None, with_ops)
            ),
        })
        .await
    }

    #[tool(
        description = "Crea o modifica un material PBR (solo cambian los campos dados). Asígnalo con material en el objeto o la op material."
    )]
    async fn set_material(&self, params: Parameters<SetMaterialArgs>) -> ToolResult {
        let a = params.0;
        let (doc, _, _) = self.edit(&a.path, |doc| {
            if a.remove {
                let users: Vec<&str> = doc
                    .objects
                    .iter()
                    .filter(|o| {
                        o.material.as_deref() == Some(&a.name)
                            || o.ops.iter().any(|op| op.material_refs().contains(&a.name.as_str()))
                    })
                    .map(|o| o.name.as_str())
                    .collect();
                if !users.is_empty() {
                    return Err(format!("'{}' lo usan: {}", a.name, users.join(", ")));
                }
                let before = doc.materials.len();
                doc.materials.retain(|m| m.name != a.name);
                if doc.materials.len() == before {
                    return Err(format!("no existe el material '{}'", a.name));
                }
                return Ok(None);
            }
            let existing = doc.materials.iter().position(|m| m.name == a.name);
            let m = match existing {
                Some(i) => &mut doc.materials[i],
                None => {
                    let color = a
                        .color
                        .as_deref()
                        .ok_or("color es obligatorio al crear un material")?;
                    doc.materials
                        .push(Material::new(a.name.clone(), parse_color("color", color)?));
                    doc.materials.last_mut().unwrap()
                }
            };
            if let Some(c) = &a.color {
                m.color = parse_color("color", c)?;
            }
            if let Some(x) = a.metallic {
                m.metallic = x;
            }
            if let Some(x) = a.roughness {
                m.roughness = x;
            }
            if let Some(x) = a.opacity {
                m.opacity = x;
            }
            if let Some(x) = a.transmission {
                m.transmission = x;
            }
            if let Some(x) = a.ior {
                m.ior = x;
            }
            if let Some(x) = a.thickness {
                m.thickness = (x >= 0.0).then_some(x);
            }
            match &a.attenuation {
                Some(Value::String(t)) if t.is_empty() => {
                    m.attenuation_color = None;
                    m.attenuation_distance = None;
                }
                Some(Value::Object(o)) => {
                    for k in o.keys() {
                        if k != "color" && k != "distance" {
                            return Err(format!("attenuation: '{k}' no existe (color, distance)"));
                        }
                    }
                    let color = o.get("color").and_then(Value::as_str).ok_or("attenuation necesita color \"#rrggbb\"")?;
                    m.attenuation_color = Some(parse_color("attenuation.color", color)?);
                    m.attenuation_distance = match o.get("distance") {
                        None => None,
                        Some(d) => Some(d.as_f64().ok_or("attenuation.distance: metros")? as f32),
                    };
                }
                Some(_) => return Err("attenuation: {color, distance} o \"\"".into()),
                None => {}
            }
            match a.emissive.as_deref() {
                Some("") => m.emissive = None,
                Some(c) => m.emissive = Some(parse_color("emissive", c)?),
                None => {}
            }
            match &a.texture {
                Some(Value::String(t)) if t.is_empty() => m.texture = None,
                Some(v) => {
                    let t: Texture =
                        serde_json::from_value(v.clone()).map_err(|e| format!("texture: {e}"))?;
                    t.validate().map_err(|e| format!("texture: {e}"))?;
                    m.texture = Some(t);
                }
                None => {}
            }
            if let Some(maps) = &a.maps {
                let maps = maps.as_object().ok_or("maps es un objeto {normal, metal_rough, occlusion, emissive}")?;
                for (k, v) in maps {
                    let slot = match k.as_str() {
                        "normal" => &mut m.normal_map,
                        "metal_rough" => &mut m.metal_rough_map,
                        "occlusion" => &mut m.occlusion_map,
                        "emissive" => &mut m.emissive_map,
                        _ => return Err(format!("maps: '{k}' no existe (normal, metal_rough, occlusion, emissive)")),
                    };
                    let (path, fields) = match v {
                        Value::String(p) => (Some(p.as_str()), None),
                        Value::Object(o) => (o.get("path").map(|p| p.as_str().ok_or(format!("maps.{k}.path: una ruta"))).transpose()?, Some(o)),
                        _ => return Err(format!("maps.{k}: una ruta, \"\" o {{path, uv_transform...}}")),
                    };
                    match path {
                        Some("") => *slot = None,
                        Some(p) => *slot = Some(p.to_string()),
                        None => {}
                    }
                    let Some(fields) = fields else {
                        continue;
                    };
                    for (field, value) in fields {
                        match (k.as_str(), field.as_str()) {
                            (_, "path") => {}
                            (_, "uv_transform") => {
                                let t = match value {
                                    Value::String(t) if t.is_empty() => None,
                                    v => Some(serde_json::from_value(v.clone()).map_err(|e| format!("maps.{k}.uv_transform: {e}"))?),
                                };
                                *m.map_transforms.slot(k).expect("mapa") = t;
                            }
                            ("normal", "scale") => m.normal_scale = value.as_f64().ok_or("maps.normal.scale: un número")? as f32,
                            ("occlusion", "strength") => {
                                m.occlusion_strength = value.as_f64().ok_or("maps.occlusion.strength: un número")? as f32
                            }
                            _ => return Err(format!("maps.{k}: '{field}' no existe (path, uv_transform, scale en normal, strength en occlusion)")),
                        }
                    }
                }
                for name in modeleasy_core::MapTransforms::NAMES {
                    let there = match name {
                        "normal" => m.normal_map.is_some(),
                        "metal_rough" => m.metal_rough_map.is_some(),
                        "occlusion" => m.occlusion_map.is_some(),
                        _ => m.emissive_map.is_some(),
                    };
                    if !there {
                        *m.map_transforms.slot(name).expect("mapa") = None;
                    }
                }
            }
            if let Some(mode) = &a.alpha_mode {
                m.alpha_mode = Some(
                    serde_json::from_value(Value::String(mode.clone()))
                        .map_err(|_| "alpha_mode: opaque, blend o mask")?,
                );
            }
            if let Some(x) = a.alpha_cutoff {
                m.alpha_cutoff = x;
            }
            match &a.uv_transform {
                Some(Value::String(t)) if t.is_empty() => m.uv_transform = None,
                Some(v) => {
                    let t = serde_json::from_value(v.clone()).map_err(|e| format!("uv_transform: {e}"))?;
                    m.uv_transform = Some(t);
                }
                None => {}
            }
            Ok(None)
        })?;
        Ok(if a.remove {
            format!("Material '{}' borrado", a.name)
        } else {
            let m = doc.material(&a.name).unwrap();
            format!(
                "Material '{}': {} metallic {} roughness {}{}{}",
                m.name,
                m.color.to_hex(),
                m.metallic,
                m.roughness,
                if m.opacity < 1.0 { format!(" opacity {}", m.opacity) } else { String::new() },
                m.emissive.map(|e| format!(" emissive {}", e.to_hex())).unwrap_or_default()
            ) + &m
                .texture
                .as_ref()
                .map(|t| format!(" textura {}", serde_json::to_string(t).unwrap_or_default()))
                .unwrap_or_default()
                + &material_extras(m)
        })
    }

    #[tool(
        description = "Luz de entorno (HDRI): un cielo que ilumina y se refleja; su sol hace sombras (visor, render_views) y va al .glb."
    )]
    async fn set_environment(&self, params: Parameters<SetEnvironmentArgs>) -> ToolResult {
        let a = params.0;
        let (doc, _, _) = self.edit(&a.path, |doc| {
            if a.remove {
                doc.environment.take().ok_or("la escena no tiene entorno")?;
                return Ok(None);
            }
            let env = doc.environment.get_or_insert_with(Default::default);
            if let Some(p) = &a.preset {
                env.preset = modeleasy_core::EnvPreset::ALL
                    .into_iter()
                    .find(|x| x.name() == p)
                    .ok_or_else(|| format!("preset '{p}': studio, sky, sunset u overcast"))?;
                env.image = None;
            }
            match a.image.as_deref() {
                Some("") => env.image = None,
                Some(i) => env.image = Some(i.to_string()),
                None => {}
            }
            env.rotation = a.rotation.unwrap_or(env.rotation);
            env.intensity = a.intensity.unwrap_or(env.intensity);
            env.background = a.background.unwrap_or(env.background);
            env.validate()?;
            // Que la imagen exista y se pueda leer antes de guardar.
            let env = env.clone();
            if let Some(p) = doc.validate().into_iter().find(|p| p.starts_with("environment")) {
                return Err(p);
            }
            modeleasy_geom::environment::lighting(doc, &env)?;
            Ok(None)
        })?;
        // La luz dominante (la que hace las sombras) en el mundo, ya girada.
        let sun = match modeleasy_geom::environment::scene_light(&doc).ok().flatten().and_then(|l| l.sun()) {
            Some(s) => format!("; {}: hace las sombras", s.summary()),
            None => "; sin luz dominante: solo oclusión, sin sombras marcadas".into(),
        };
        Ok(match &doc.environment {
            None => "Entorno quitado: vuelve la luz neutra".into(),
            Some(e) => format!(
                "Entorno {}{}{}{}{sun}. Míralo con render_views",
                e.image.as_ref().map_or_else(|| e.preset.name().to_string(), |i| format!("imagen {i}")),
                if e.rotation != 0.0 { format!(", giro {}°", e.rotation) } else { String::new() },
                if e.intensity != 1.0 { format!(", intensidad {}", e.intensity) } else { String::new() },
                if e.background { ", de fondo" } else { "" },
            ),
        })
    }

    #[tool(description = "Crea, cambia o borra una cámara guardada: un encuadre con nombre para render_views y el .glb.")]
    async fn set_camera(&self, params: Parameters<SetCameraArgs>) -> ToolResult {
        let a = params.0;
        let (doc, _, _) = self.edit(&a.path, |doc| {
            let existing = doc.cameras.iter().position(|c| c.name == a.name);
            if a.remove {
                let i = existing.ok_or_else(|| format!("no existe la cámara '{}'", a.name))?;
                doc.cameras.remove(i);
                return Ok(None);
            }
            let i = match existing {
                Some(i) => i,
                None => {
                    let (Some(p), Some(t)) = (a.position, a.target) else {
                        return Err("position y target son obligatorios al crear una cámara".into());
                    };
                    doc.cameras.push(modeleasy_core::Camera::new(a.name.clone(), p, t));
                    doc.cameras.len() - 1
                }
            };
            let c = &mut doc.cameras[i];
            c.position = a.position.unwrap_or(c.position);
            c.target = a.target.unwrap_or(c.target);
            c.fov = a.fov.unwrap_or(c.fov);
            c.aspect = a.aspect.unwrap_or(c.aspect);
            Ok(None)
        })?;
        if a.remove {
            return Ok(format!("Cámara '{}' borrada", a.name));
        }
        let c = doc.camera(&a.name).unwrap();
        Ok(format!(
            "Cámara '{}' en {:?} mirando a {:?}, fov {}°, aspect {}: míralo con render_views views [\"{}\"]",
            c.name, c.position, c.target, c.fov, c.aspect, c.name
        ))
    }

    #[tool(
        description = "Crea, cambia o borra una animación: pistas de claves de objetos y huesos (skeleton). Cada pista sustituye a la del mismo objeto y hueso; sin claves, la borra. Míralas con render_views animation."
    )]
    async fn set_animation(&self, params: Parameters<SetAnimationArgs>) -> ToolResult {
        let a = params.0;
        let tracks: Vec<modeleasy_core::Track> = a
            .tracks
            .into_iter()
            .enumerate()
            .map(|(k, v)| serde_json::from_value(v).map_err(|e| format!("pista {k}: {e}")))
            .collect::<Result<_, _>>()?;
        let (doc, _, note) = self.edit(&a.path, |doc| {
            let existing = doc.animations.iter().position(|x| x.name == a.name);
            if a.remove {
                let i = existing.ok_or_else(|| doc.find_animation(&a.name).unwrap_err())?;
                doc.animations.remove(i);
                return Ok(None);
            }
            let i = existing.unwrap_or_else(|| {
                doc.animations.push(modeleasy_core::Animation::new(a.name.clone()));
                doc.animations.len() - 1
            });
            let anim = &mut doc.animations[i];
            if let Some(l) = a.looping {
                anim.looping = l;
            }
            let mut removed = Vec::new();
            for t in tracks {
                let at = anim.tracks.iter().position(|u| u.same_target(&t));
                match (at, t.is_empty()) {
                    (Some(k), true) => {
                        removed.push(t.target());
                        anim.tracks.remove(k);
                    }
                    (None, true) => return Err(format!("{}: no hay pista que borrar (sin claves)", t.target())),
                    (Some(k), false) => anim.tracks[k] = t,
                    (None, false) => anim.tracks.push(t),
                }
            }
            if anim.tracks.is_empty() {
                return Err("la animación quedaría sin pistas; usa remove".into());
            }
            Ok((!removed.is_empty()).then(|| format!("pistas borradas: {}", removed.join(", "))))
        })?;
        if a.remove {
            return Ok(format!("Animación '{}' borrada", a.name));
        }
        let anim = doc.animation(&a.name).expect("guardada");
        let mut s = modeleasy_geom::report::animation_line(anim);
        for t in &anim.tracks {
            s.push_str(&format!("\n  {}", modeleasy_geom::report::track_line(t)));
        }
        if let Some(n) = note {
            s.push_str(&format!("\n{n}"));
        }
        Ok(s)
    }

    #[tool(
        description = "Añade un objeto con su transformación y las ops que construyen su malla. Devuelve tamaño, caras y problemas."
    )]
    async fn add_object(&self, params: Parameters<AddObjectArgs>) -> ToolResult {
        let a = params.0;
        let ops = parse_ops(a.ops)?;
        let name = a.name.clone();
        let (doc, scene, note) = self.edit(&a.path, |doc| {
            if doc.object(&a.name).is_some() {
                return Err(format!(
                    "ya existe el objeto '{}'; usa edit_ops o update_object",
                    a.name
                ));
            }
            if ops.is_empty() && a.instance_of.is_none() {
                return Err("un objeto necesita ops (o instance_of)".into());
            }
            let mut o = Object::new(a.name.clone());
            o.parent = a.parent;
            o.position = a.position.unwrap_or([0.0; 3]);
            o.rotation = a.rotation.unwrap_or([0.0; 3]);
            o.scale = a.scale.unwrap_or([1.0; 3]);
            o.material = a.material;
            o.smooth_angle = a.smooth_angle.filter(|x| *x > 0.0);
            o.instance_of = a.instance_of;
            o.visible = a.visible.unwrap_or(true);
            o.ops = ops;
            o.bake = a.bake.map(parse_bake).transpose()?;
            o.lod = a.lod.map(parse_lod).transpose()?;
            o.collision = a.collision.map(parse_collision).transpose()?;
            o.pivot = a.pivot.map(parse_pivot).transpose()?;
            o.skeleton = a.skeleton.map(parse_skeleton).transpose()?;
            o.bone = a.bone.filter(|b| !b.is_empty());
            o.shape_keys = a.shape_keys.map(parse_shape_keys).transpose()?.unwrap_or_default();
            doc.objects.push(o);
            Ok(None)
        })?;
        Ok(with_note(format!("Añadido {}", object_status(&doc, &scene, &name, false)), note))
    }

    #[tool(
        description = "Cambia los campos indicados de un objeto (los de add_object, salvo ops, y rename)."
    )]
    async fn update_object(&self, params: Parameters<UpdateObjectArgs>) -> ToolResult {
        let a = params.0;
        let final_name = a.rename.clone().unwrap_or_else(|| a.name.clone());
        let (doc, scene, note) = self.edit(&a.path, |doc| {
            let i = object_index(doc, &a.name)?;
            if let Some(new) = &a.rename {
                // Los hijos y las instancias siguen apuntando a él.
                doc.rename_object(&a.name, new)?;
            }
            let o = &mut doc.objects[i];
            match a.parent.as_deref() {
                Some("") => o.parent = None,
                Some(p) => o.parent = Some(p.to_string()),
                None => {}
            }
            if let Some(v) = a.position {
                o.position = v;
            }
            if let Some(v) = a.rotation {
                o.rotation = v;
            }
            if let Some(v) = a.scale {
                o.scale = v;
            }
            match a.material.as_deref() {
                Some("") => o.material = None,
                Some(m) => o.material = Some(m.to_string()),
                None => {}
            }
            if let Some(x) = a.smooth_angle {
                o.smooth_angle = (x > 0.0).then_some(x);
            }
            if let Some(v) = a.visible {
                o.visible = v;
            }
            match a.instance_of.as_deref() {
                Some("") => o.instance_of = None,
                Some(s) => o.instance_of = Some(s.to_string()),
                None => {}
            }
            match &a.bake {
                Some(Value::String(t)) if t.is_empty() => o.bake = None,
                Some(v) => {
                    let mut b = parse_bake(v.clone())?;
                    // Lo retocado a mano no se escribe: se conserva si no se nombra.
                    if v.get("cage_offsets").is_none() && !b.from.is_empty() && b.cage_object().is_none() {
                        b.cage_offsets = o.bake.as_mut().and_then(|old| old.cage_offsets.take());
                    }
                    o.bake = Some(b);
                }
                None => {}
            }
            match &a.lod {
                Some(Value::String(t)) if t.is_empty() => o.lod = None,
                Some(v) => o.lod = Some(parse_lod(v.clone())?),
                None => {}
            }
            match &a.collision {
                Some(Value::String(t)) if t.is_empty() => o.collision = None,
                Some(v) => o.collision = Some(parse_collision(v.clone())?),
                None => {}
            }
            match &a.pivot {
                Some(Value::String(t)) if t.is_empty() => o.pivot = None,
                Some(v) => o.pivot = Some(parse_pivot(v.clone())?),
                None => {}
            }
            match &a.skeleton {
                Some(Value::String(t)) if t.is_empty() => o.skeleton = None,
                Some(v) => {
                    let mut sk = parse_skeleton(v.clone())?;
                    if v.get("paint").is_none() {
                        sk.paint = o.skeleton.as_mut().and_then(|old| old.paint.take());
                    }
                    o.skeleton = Some(sk);
                }
                None => {}
            }
            match a.bone.as_deref() {
                Some("") => o.bone = None,
                Some(b) => o.bone = Some(b.to_string()),
                None => {}
            }
            if let Some(v) = &a.shape_keys {
                let mut keys = parse_shape_keys(v.clone())?;
                let named = |k: usize| v.get(k).and_then(|k| k.get("sculpt")).is_some();
                for (k, key) in keys.iter_mut().enumerate() {
                    if !named(k) {
                        key.sculpt = o.shape_keys.iter_mut().find(|x| x.name == key.name).and_then(|x| x.sculpt.take());
                    }
                }
                o.shape_keys = keys;
            }
            let name = a.rename.as_deref().unwrap_or(&a.name);
            let mut notes = Vec::new();
            if a.apply_scale {
                notes.push(doc.apply_scale(name)?);
            }
            if let Some(v) = &a.brush {
                let e: modeleasy_core::BrushEdit = serde_json::from_value(v.clone()).map_err(|e| format!("brush: {e}"))?;
                let scene = evaluate(doc)?;
                notes.push(modeleasy_geom::brush::apply(doc, &scene, name, &e)?);
            }
            Ok((!notes.is_empty()).then(|| notes.join("\n")))
        })?;
        let note = note.map(|n| format!("{n}\n")).unwrap_or_default();
        Ok(format!("{note}Actualizado {}", object_status(&doc, &scene, &final_name, false)))
    }

    #[tool(description = "Borra un objeto (con recursive, también sus hijos).")]
    async fn remove_object(&self, params: Parameters<RemoveObjectArgs>) -> ToolResult {
        let a = params.0;
        let (_, _, note) = self.edit(&a.path, |doc| {
            object_index(doc, &a.name)?;
            let doomed = doc.remove_object(&a.name, a.recursive)?;
            Ok(Some(doomed.join(", ")))
        })?;
        Ok(format!("Borrado: {}", note.unwrap_or_default()))
    }

    #[tool(
        description = "Edita las ops de un objeto: borra `remove` ops desde `at` (por defecto, el final) e inserta ahí `ops`. Añadir: solo ops. Reemplazar la 3: at=3, remove=1, ops=[nueva]. Borrar: at y remove. Devuelve la lista."
    )]
    async fn edit_ops(&self, params: Parameters<EditOpsArgs>) -> ToolResult {
        let a = params.0;
        let ops = parse_ops(a.ops)?;
        let object = a.object.clone();
        let (doc, scene, note) = self.edit(&a.path, |doc| {
            let i = object_index(doc, &a.object)?;
            let o = &mut doc.objects[i];
            if o.instance_of.is_some() {
                return Err(format!(
                    "'{}' es una instancia: edita las ops de '{}'",
                    o.name,
                    o.instance_of.as_deref().unwrap_or_default()
                ));
            }
            let len = o.ops.len();
            let at = a.at.unwrap_or(len);
            if at > len || at + a.remove > len {
                return Err(format!(
                    "fuera de rango: el objeto tiene {len} ops (at={at}, remove={})",
                    a.remove
                ));
            }
            if ops.is_empty() && a.remove == 0 {
                return Err("nada que hacer: indica ops o remove".into());
            }
            let inserted = ops.len();
            o.ops.splice(at..at + a.remove, ops);
            if o.ops.is_empty() {
                return Err("el objeto quedaría sin ops; usa remove_object".into());
            }
            // Los params de las formas clave siguen a sus ops.
            let lost = modeleasy_core::shape::splice_params(&mut o.shape_keys, at, a.remove, inserted);
            Ok((!lost.is_empty()).then(|| {
                format!("formas clave que pierden los cambios de una op borrada: {}", lost.join(", "))
            }))
        })?;
        Ok(with_note(object_status(&doc, &scene, &object, true), note))
    }

    #[tool(description = "Campos y valores por defecto de las ops (y de select).")]
    async fn op_doc(&self, params: Parameters<OpDocArgs>) -> ToolResult {
        let a = params.0;
        let mut text = op_doc(&a.ops)?;
        if a.ops.iter().any(|o| o == "plugin") {
            let dir = match &a.path {
                Some(p) => Document::folder_of(&self.resolve(p)),
                None => self.root.as_ref().clone(),
            };
            text.push_str(&format!("\nPlugins:\n{}", modeleasy_geom::plugin::catalog_text(Some(&dir))));
        }
        Ok(text)
    }

    #[tool(
        description = "Biblioteca de assets: objetos de las escenas .json y modelos (.glb, .gltf, .obj, .stl) de una carpeta, con medidas, piezas y materiales. Se traen con {op: import, path, object}."
    )]
    async fn library(&self, params: Parameters<LibraryArgs>) -> Result<CallToolResult, String> {
        use base64::Engine;
        let a = params.0;
        let dir = match a.dir.as_deref().map(str::to_string).or_else(|| std::env::var("MODELEASY_LIBRARY").ok()) {
            Some(d) => self.resolve(&d),
            None => self.root.as_ref().clone(),
        };
        let base = match &a.path {
            Some(p) => Document::folder_of(&self.resolve(p)),
            None => self.root.as_ref().clone(),
        };
        let (text, png) = blocking(move || -> Result<(String, Option<Vec<u8>>), String> {
            let assets = modeleasy_geom::import::catalog(&dir)?;
            let text = modeleasy_geom::report::library_report(&assets, &dir, &base, a.filter.as_deref());
            if !a.preview.unwrap_or(false) {
                return Ok((text, None));
            }
            let thumbs: Vec<modeleasy_render::AssetThumb> = assets
                .iter()
                .filter(|x| x.matches(a.filter.as_deref().unwrap_or("")))
                .take(24)
                .map(|x| modeleasy_render::AssetThumb { label: x.label(), file: x.file.clone(), object: x.object.clone() })
                .collect();
            if thumbs.is_empty() {
                return Ok((text, None));
            }
            let img = modeleasy_render::asset_sheet(&thumbs, 200);
            Ok((text, Some(encode_png(&img))))
        })
        .await??;
        let mut content = vec![ContentBlock::text(text)];
        if let Some(png) = png {
            content.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(png), "image/png"));
        }
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "Analiza la malla: medidas, caras, etiquetas y problemas (bordes abiertos, no-manifold, normales, degeneradas). Sin object, la escena."
    )]
    async fn analyze(&self, params: Parameters<AnalyzeArgs>) -> ToolResult {
        let a = params.0;
        let (_, doc) = self.load(&a.path)?;
        let target = a.target.as_deref().map(modeleasy_io::Target::parse).transpose()?;
        blocking(move || {
            let Some(name) = a.object else {
                let scene = evaluate(&doc)?;
                let mut s = scene_summary(&doc, Some(&scene), false);
                let total: usize = scene
                    .objects
                    .iter()
                    .filter(|o| o.visible)
                    .map(|o| o.mesh.triangle_count())
                    .sum();
                s.push_str(&format!("Total visible: {total} triángulos\n"));
                if let Some(t) = target {
                    s.push_str(&format!("{}\n", modeleasy_geom::engine::report(&doc, &scene, t)));
                }
                return Ok(s);
            };
            let i = object_index(&doc, &name)?;
            let o = &doc.objects[i];
            let source = match &o.instance_of {
                Some(s) => doc.object(s).ok_or(format!("no existe '{s}'"))?,
                None => o,
            };
            let mesh = evaluate_in(&doc, i, a.upto)?;
            let label = match a.upto {
                Some(k) => format!(" antes de la op {k} (de {})", source.ops.len()),
                None => String::new(),
            };
            let mut s = format!("{}{label}:\n{}", object_header(&doc, i), analyze(&mesh).full());
            if a.upto.is_none() {
                let scene = evaluate(&doc)?;
                if let Some(r) = modeleasy_geom::bake::report(&doc, &scene, i) {
                    s.push_str(&format!("{}\n", r?));
                }
                if let Some(r) = modeleasy_geom::lod::report(&doc, &scene, i) {
                    s.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::collision::report(&doc, &scene, i) {
                    s.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::report::skin_report(&doc, &scene, &name) {
                    s.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::report::shape_report(&scene, &name) {
                    s.push_str(&format!("{r}\n"));
                }
                if let Some(r) = modeleasy_geom::report::edits_report(&doc, &scene, &name) {
                    s.push_str(&format!("{r}\n"));
                }
                if source.pivot.is_some() {
                    let p = modeleasy_geom::engine::object_pivot(&doc, &scene, i);
                    s.push_str(&format!("Pivote: {} en la malla\n", modeleasy_geom::analysis::fmt_vec(p)));
                }
                if let Some(t) = target {
                    s.push_str(&format!("{}\n", modeleasy_geom::engine::report(&doc, &scene, t)));
                }
            }
            if o.instance_of.is_some() {
                s.push_str("(medidas de la malla compartida, sin la transformación del objeto)\n");
            }
            Ok(s)
        })
        .await?
    }

    #[tool(
        description = "Imagen con varias vistas: ortográficas a la misma escala con rejilla en metros (X rojo, Y verde, Z azul) y perspectiva con suelo en y=0. Alambre negro = aristas; magenta = caras vistas por detrás (normales invertidas o agujeros); naranja = highlight."
    )]
    async fn render_views(&self, params: Parameters<RenderArgs>) -> Result<CallToolResult, String> {
        use base64::Engine;
        let a = params.0;
        let (_, doc) = self.load(&a.path)?;
        let times = match &a.animation {
            Some(name) => {
                let anim = doc.find_animation(name)?;
                let times = a.times.clone().unwrap_or_else(|| sample_times(anim, 4));
                if times.is_empty() || times.len() > 16 || !times.iter().all(|t| t.is_finite()) {
                    return Err("times: de 1 a 16 segundos".into());
                }
                Some(times)
            }
            None if a.times.is_some() => return Err("times necesita animation".into()),
            None => None,
        };
        let views = match &a.views {
            Some(list) => list.iter().map(|v| View::parse_in(v, &doc)).collect::<Result<Vec<_>, _>>()?.concat(),
            None if times.is_some() => vec![View::Perspective],
            None => PreviewOptions::default().views,
        };
        let frames = views.len() * times.as_ref().map_or(1, Vec::len);
        let mut trace = match &a.quality {
            Some(q) => TraceOptions::quality(q)?,
            None => None,
        };
        if let Some(t) = &mut trace {
            // Un minuto en total como mucho, repartido entre las vistas.
            t.time_limit = Some(std::time::Duration::from_secs_f64(TRACE_SECONDS / frames.max(1) as f64));
        }
        let save = a.save.as_ref().map(|p| self.resolve(p));
        if let Some(p) = &save {
            let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            if !matches!(ext.as_deref(), Some("gif" | "apng")) {
                return Err("save: un archivo .gif o .apng".into());
            }
        }
        let (png, legend) = blocking(move || -> Result<(Vec<u8>, String), String> {
            let mut scene = evaluate(&doc)?;
            let mut opts = PreviewOptions {
                views,
                size: a.size.unwrap_or(400),
                wireframe: a.wireframe.unwrap_or(true),
                checker: a.checker.unwrap_or(false),
                objects: a.objects.clone(),
                lod: a.lod.unwrap_or(0),
                collision: a.collision.unwrap_or(false),
                trace,
                bones: a.bones.unwrap_or(false),
                ..PreviewOptions::default()
            };
            if frames > 1 && a.size.is_none() {
                // Muchas imágenes: más pequeñas.
                opts.size = if frames > 4 { 256 } else { 320 };
            }
            if let Some(objects) = &opts.objects {
                for name in objects {
                    object_index(&doc, name)?;
                }
            }
            let mut notes = Vec::new();
            if let Some(h) = &a.highlight {
                let i = object_index(&doc, &h.object)?;
                if let Some(k) = h.upto {
                    let o = &doc.objects[i];
                    if o.instance_of.is_some() {
                        return Err("upto no se puede usar con una instancia".into());
                    }
                    let mesh = evaluate_in(&doc, i, Some(k))?;
                    let entry = scene.objects.iter_mut().find(|e| e.index == i).unwrap();
                    entry.mesh = Arc::new(mesh);
                    notes.push(format!("'{}' mostrado antes de su op {k}", h.object));
                }
                let entry = scene.get(&h.object).unwrap();
                let mask = mask_for(&entry.mesh, &h.select);
                let count = mask.iter().filter(|m| **m).count();
                notes.push(format!(
                    "highlight: {count} de {} caras de '{}'",
                    mask.len(),
                    h.object
                ));
                opts.highlight = Some((h.object.clone(), mask));
            }
            if let Some(name) = &a.weights {
                // Un hueso o, en los objetos que no lo tienen, una máscara.
                let (mut bones, mut masks) = (0, 0);
                for e in &scene.objects {
                    let sk = doc.objects[e.mesh_source].skeleton.as_ref();
                    if let Some(w) = sk.zip(e.skin.as_deref()).and_then(|(sk, skin)| modeleasy_geom::skin::bone_weights(sk, skin, name)) {
                        opts.weights.push((e.name.clone(), w));
                        bones += 1;
                    } else if let Some(m) = e.mesh.find_mask(name) {
                        opts.weights.push((e.name.clone(), e.mesh.vertex_mask(m).into_iter().map(|x| x as f32).collect()));
                        masks += 1;
                    }
                }
                if opts.weights.is_empty() {
                    return Err(format!("weights: ningún objeto tiene el hueso o la máscara '{name}'"));
                }
                let what = match (bones, masks) {
                    (0, _) => format!("máscara '{name}'"),
                    (_, 0) => format!("pesos de '{name}'"),
                    _ => format!("pesos o máscara '{name}'"),
                };
                notes.push(format!("{what}: azul 0, verde, amarillo, rojo 1"));
            }
            let (img, legends) = match (&a.animation, &times) {
                (Some(name), Some(times)) => {
                    opts.size = opts.size.min(1024);
                    modeleasy_render::render_sheet(&doc, modeleasy_render::render_frames(&doc, &scene, &opts, name, times))
                }
                _ => render_preview(&doc, &scene, &opts),
            };
            let mut text = legends;
            if let Some((lo, hi)) = scene.world_bbox() {
                text.insert(
                    0,
                    format!(
                        "escena de {} a {} m",
                        modeleasy_geom::analysis::fmt_vec(lo),
                        modeleasy_geom::analysis::fmt_vec(hi)
                    ),
                );
            }
            text.extend(notes);
            if let Some(path) = &save {
                // La cámara de la primera vista que la tenga.
                let camera = opts.views.iter().find_map(|v| match v {
                    View::Camera(c) | View::Turn { camera: Some(c), .. } => Some(*c),
                    _ => None,
                });
                let motion = match &a.animation {
                    Some(name) => modeleasy_render::Motion::Animation { name, fps: 15, camera },
                    None => modeleasy_render::Motion::Turn { frames: 24, camera },
                };
                let mut o = PreviewOptions { size: a.size.unwrap_or(320), highlight: None, ..opts.clone() };
                if let Some(t) = &mut o.trace {
                    t.time_limit = Some(std::time::Duration::from_secs_f64(TRACE_SECONDS / 24.0));
                }
                let (frames, delay) = modeleasy_render::render_motion(&doc, &scene, &o, &motion)?;
                let bytes = modeleasy_render::encode_animation(path, &frames, delay).expect("gif o apng")?;
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                std::fs::write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
                text.push(format!(
                    "guardado {} ({} fotogramas de {} px, {:.1} s, {:.0} KB)",
                    path.display(),
                    frames.len(),
                    o.size,
                    frames.len() as f64 * delay as f64 / 100.0,
                    bytes.len() as f64 / 1024.0
                ));
            }
            Ok((encode_png(&img), text.join("\n")))
        })
        .await??;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        Ok(CallToolResult::success(vec![
            ContentBlock::text(legend),
            ContentBlock::image(data, "image/png"),
        ]))
    }

    #[tool(
        description = "Exporta la escena visible: .glb (jerarquía, instancias, PBR, UV y texturas; juegos, web, Blender), .obj (+ .mtl y PNG) o .stl (mm, impresión 3D)."
    )]
    async fn export(&self, params: Parameters<ExportArgs>) -> ToolResult {
        let a = params.0;
        if a.outputs.is_empty() {
            return Err("indica al menos un archivo en outputs".into());
        }
        let (_, doc) = self.load(&a.path)?;
        let outputs: Vec<PathBuf> = a.outputs.iter().map(|o| self.resolve(o)).collect();
        let lods = a.lods.as_deref().map(modeleasy_io::LodExport::parse).transpose()?;
        let collision = a.collision.as_deref().map(modeleasy_io::CollisionExport::parse).transpose()?;
        let target = a.target.as_deref().map(modeleasy_io::Target::parse).transpose()?;
        blocking(move || {
            let mut scene = evaluate(&doc)?;
            let mut doc = doc;
            if let Some(name) = &a.object {
                (doc, scene) = modeleasy_io::isolate(&doc, &scene, name)?;
            }
            let mut options = modeleasy_io::ExportOptions::for_target(target, &scene);
            options.palette = a.palette.unwrap_or(options.palette);
            options.lods = lods.unwrap_or(options.lods);
            options.collision = collision.unwrap_or(options.collision);
            let mut lines = Vec::new();
            for path in &outputs {
                lines.push(modeleasy_io::export_with(&doc, &scene, path, options)?);
            }
            if let Some(t) = target {
                lines.push(modeleasy_geom::engine::report(&doc, &scene, t));
            }
            Ok(lines.join("\n"))
        })
        .await?
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ModelEasyServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("modeleasy", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("modeleasy-mcp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn args<T: serde::de::DeserializeOwned>(value: Value) -> Parameters<T> {
        Parameters(serde_json::from_value(value).unwrap())
    }

    #[tokio::test]
    async fn plugins_are_listed_and_used() {
        let root = temp_root("plugins");
        let s = ModelEasyServer::new(root.clone());
        std::fs::create_dir_all(root.join("sala/plugins")).unwrap();
        std::fs::write(
            root.join("sala/plugins/taco.json"),
            r#"{"description": "Taco de madera", "params": {"lado": {"default": 0.1, "min": 0.01}},
                "ops": [{"op": "cube", "size": ["$lado", "=$lado / 2", "$lado"], "center": "=vec(0, $lado / 4, 0)", "tag": "taco"}]}"#,
        )
        .unwrap();
        let p = "sala/escena.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let doc = s.op_doc(args(json!({"ops": ["plugin"], "path": p}))).await.unwrap();
        assert!(doc.contains("$parámetro") || doc.contains("\"=expr\""), "{doc}");
        assert!(doc.contains("taco (ops): Taco de madera. parámetros: lado=0.1"), "{doc}");
        let out = s
            .add_object(args(json!({"path": p, "name": "t", "ops": [{"op": "plugin", "name": "taco", "params": {"lado": 0.2}}]})))
            .await
            .unwrap();
        assert!(out.contains("[0.200, 0.100, 0.200]"), "{out}");
        let err = s
            .add_object(args(json!({"path": p, "name": "u", "ops": [{"op": "plugin", "name": "taco", "params": {"alto": 1}}]})))
            .await
            .unwrap_err();
        assert!(err.contains("'alto'") && err.contains("lado=0.1"), "{err}");
    }

    #[tokio::test]
    async fn model_render_and_export() {
        let root = temp_root("flow");
        let s = ModelEasyServer::new(root.clone());
        let p = "mesa.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        s.set_material(args(json!({"path": p, "name": "madera", "color": "#8b5a2b"})))
            .await
            .unwrap();
        let err = s
            .set_material(args(json!({"path": p, "name": "madera", "texture": {"pattern": "wood", "color2": "#000", "size": 300}})))
            .await
            .unwrap_err();
        assert!(err.contains("potencia de 2"), "{err}");
        let out = s
            .set_material(args(json!({"path": p, "name": "madera", "texture": {"pattern": "wood", "color2": "#5a3a1a", "size": 64}})))
            .await
            .unwrap();
        assert!(out.contains("wood"), "{out}");
        let out = s
            .add_object(args(json!({
                "path": p, "name": "mesa", "material": "madera",
                "ops": [
                    {"op": "cube", "size": [1.2, 0.05, 0.8], "center": [0, 0.725, 0], "tag": "tablero"},
                    {"op": "cube", "size": [0.05, 0.7, 0.05], "center": [0.55, 0.35, 0.35], "tag": "pata"},
                    {"op": "mirror", "axis": "x", "select": "pata"},
                    {"op": "mirror", "axis": "z", "select": "pata"}
                ]
            })))
            .await
            .unwrap();
        assert!(out.contains("5 pieza(s)"), "{out}");
        assert!(out.contains("cerrada"), "{out}");

        // Reemplazar una op y comprobar la lista devuelta.
        let out = s
            .edit_ops(args(json!({
                "path": p, "object": "mesa", "at": 0, "remove": 1,
                "ops": [{"op": "cube", "size": [1.4, 0.05, 0.8], "center": [0, 0.725, 0], "tag": "tablero"}]
            })))
            .await
            .unwrap();
        assert!(out.contains("0: {\"op\":\"cube\",\"size\":[1.4"), "{out}");

        let img = s
            .render_views(args(json!({
                "path": p, "size": 128,
                "highlight": {"object": "mesa", "select": {"tags": ["tablero"], "normal": [0, 1, 0]}}
            })))
            .await
            .unwrap();
        let text = format!("{:?}", img.content);
        assert!(text.contains("highlight: 1 de"), "{text}");
        assert!(img.content.iter().any(|c| matches!(c, ContentBlock::Image(_))));

        let out = s
            .export(args(json!({"path": p, "outputs": ["out/mesa.glb", "out/mesa.stl", "out/mesa.obj"]})))
            .await
            .unwrap();
        assert!(root.join("out/mesa.glb").exists(), "{out}");
        assert!(root.join("out/mesa.mtl").exists(), "{out}");

        let analysis = s
            .analyze(args(json!({"path": p, "object": "mesa", "upto": 2})))
            .await
            .unwrap();
        assert!(analysis.contains("antes de la op 2"), "{analysis}");
        assert!(analysis.contains("pata(6)"), "{analysis}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn material_maps_alpha_and_uv_transform() {
        let root = temp_root("mapas");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/assets/placa_normal.png"),
            root.join("n.png"),
        )
        .unwrap();
        let s = ModelEasyServer::new(root.clone());
        let p = "m.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let err = s
            .set_material(args(json!({"path": p, "name": "placa", "color": "#ccc", "maps": {"normal": "no.png"}})))
            .await
            .unwrap_err();
        assert!(err.contains("no existe la imagen"), "{err}");
        let err = s
            .set_material(args(json!({"path": p, "name": "placa", "color": "#ccc", "maps": {"bump": "n.png"}})))
            .await
            .unwrap_err();
        assert!(err.contains("'bump' no existe"), "{err}");
        let out = s
            .set_material(args(json!({"path": p, "name": "placa", "color": "#cccccc", "maps": {"normal": "n.png"},
                "alpha_mode": "mask", "alpha_cutoff": 0.3, "uv_transform": {"scale": [2, 2], "rotation": 30}})))
            .await
            .unwrap();
        assert!(out.contains("normal n.png") && out.contains("alpha mask 0.3") && out.contains("\"rotation\":30"), "{out}");
        s.set_material(args(json!({"path": p, "name": "placa", "maps": {"normal": ""}, "uv_transform": ""})))
            .await
            .unwrap();
        let doc = Document::load(root.join(p)).unwrap();
        let m = doc.material("placa").unwrap();
        assert!(m.normal_map.is_none() && m.uv_transform.is_none() && m.alpha() == modeleasy_core::AlphaMode::Mask);
        // Un mapa con su intensidad y sus propias UV.
        let out = s
            .set_material(args(json!({"path": p, "name": "placa",
                "maps": {"normal": {"path": "n.png", "scale": 0.5, "uv_transform": {"scale": [4, 4]}}}})))
            .await
            .unwrap();
        assert!(out.contains("normal n.png (uv {\"scale\":[4.0,4.0]}) ×0.5"), "{out}");
        let err = s
            .set_material(args(json!({"path": p, "name": "placa", "maps": {"emissive": {"strength": 1}}})))
            .await
            .unwrap_err();
        assert!(err.contains("'strength' no existe"), "{err}");
        s.set_material(args(json!({"path": p, "name": "placa", "maps": {"normal": ""}}))).await.unwrap();
        let m = Document::load(root.join(p)).unwrap().material("placa").unwrap().clone();
        assert!(m.map_transforms.is_empty(), "sin mapa no queda su transformación");

        // Vidrio: transmisión, ior, pared fina y absorción.
        let err = s
            .set_material(args(json!({"path": p, "name": "vidrio", "color": "#ffffff", "transmission": 1, "ior": 0.5})))
            .await
            .unwrap_err();
        assert!(err.contains("ior va de 1 a 4"), "{err}");
        let out = s
            .set_material(args(json!({"path": p, "name": "vidrio", "color": "#ffffff", "transmission": 1, "ior": 1.33,
                "attenuation": {"color": "#3080ff", "distance": 0.5}})))
            .await
            .unwrap();
        assert!(out.contains("transmission 1 ior 1.33") && out.contains("attenuation #3080ff a 0.5 m"), "{out}");
        let out = s
            .set_material(args(json!({"path": p, "name": "vidrio", "thickness": 0, "attenuation": ""})))
            .await
            .unwrap();
        assert!(out.contains("pared fina") && !out.contains("attenuation"), "{out}");
        let doc = Document::load(root.join(p)).unwrap();
        assert!(doc.material("vidrio").unwrap().thin());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn game_ready_flow() {
        let root = temp_root("juego");
        let s = ModelEasyServer::new(root.clone());
        let p = "bola.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let err = s
            .add_object(args(json!({"path": p, "name": "bola", "ops": [{"op": "sphere"}], "lod": {"levels": [0.5, 0.7]}})))
            .await
            .unwrap_err();
        assert!(err.contains("menor que la anterior"), "{err}");
        let out = s
            .add_object(args(json!({"path": p, "name": "bola",
                "ops": [{"op": "sphere", "segments": 32, "rings": 16}],
                "lod": {"levels": [0.5], "budget": 100}, "collision": {"max_vertices": 16}})))
            .await
            .unwrap();
        assert!(out.contains("se pasa del presupuesto de 100"), "{out}");
        let analysis = s.analyze(args(json!({"path": p, "object": "bola"}))).await.unwrap();
        assert!(analysis.contains("LOD0 960 tris (! se pasa") && analysis.contains("LOD1 480 tris"), "{analysis}");
        assert!(analysis.contains("colisión hull: 1 pieza(s) convexa(s) de 16 vértices"), "{analysis}");
        s.edit_ops(args(json!({"path": p, "object": "bola", "at": 1, "ops": [{"op": "simplify", "triangles": 90}]})))
            .await
            .unwrap();
        let analysis = s.analyze(args(json!({"path": p, "object": "bola"}))).await.unwrap();
        assert!(analysis.contains("(presupuesto 100)"), "{analysis}");
        let img = s
            .render_views(args(json!({"path": p, "size": 128, "views": ["front"], "lod": 1, "collision": true})))
            .await
            .unwrap();
        assert!(!img.content.is_empty());
        let out = s
            .export(args(json!({"path": p, "outputs": ["bola.glb"], "lods": "nodes", "collision": "unreal"})))
            .await
            .unwrap();
        assert!(out.contains("nodos _LODn") && out.contains("nombres de Unreal"), "{out}");
        let err = s.export(args(json!({"path": p, "outputs": ["bola.glb"], "lods": "todos"}))).await.unwrap_err();
        assert!(err.contains("msft"), "{err}");
        // Motor de destino: avisos y opciones (Godot no lleva LOD; Unreal escribe el .obj en cm).
        s.update_object(args(json!({"path": p, "name": "bola", "position": [0, 2, 0], "scale": [1, 2, 1]})))
            .await
            .unwrap();
        let analysis = s.analyze(args(json!({"path": p, "target": "godot"}))).await.unwrap();
        assert!(analysis.contains("Para Godot:") && analysis.contains("la física de Godot"), "{analysis}");
        let out = s
            .export(args(json!({"path": p, "outputs": ["bola.glb", "bola.obj"], "target": "unreal"})))
            .await
            .unwrap();
        assert!(out.contains("nodos _LODn") && out.contains("en centímetros") && out.contains("Para Unreal"), "{out}");
        let out = s.export(args(json!({"path": p, "outputs": ["bola.glb"], "target": "godot"}))).await.unwrap();
        assert!(!out.contains("LOD") || out.contains("lod: Godot"), "{out}");
        let err = s.analyze(args(json!({"path": p, "target": "cryengine"}))).await.unwrap_err();
        assert!(err.contains("threejs"), "{err}");
        let err = s.update_object(args(json!({"path": p, "name": "bola", "pivot": "abajo"}))).await.unwrap_err();
        assert!(err.contains("base"), "{err}");
        s.update_object(args(json!({"path": p, "name": "bola", "pivot": "base"}))).await.unwrap();
        let analysis = s.analyze(args(json!({"path": p, "object": "bola"}))).await.unwrap();
        assert!(analysis.contains("pivote base") && (analysis.contains(", -0.49") || analysis.contains(", -0.48")), "{analysis}");

        s.update_object(args(json!({"path": p, "name": "bola", "lod": "", "collision": "", "pivot": ""}))).await.unwrap();
        let doc = Document::load(root.join(p)).unwrap();
        assert!(doc.objects[0].lod.is_none() && doc.objects[0].collision.is_none() && doc.objects[0].pivot.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn cameras_flow() {
        let root = temp_root("camaras");
        let s = ModelEasyServer::new(root.clone());
        let p = "c.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        s.add_object(args(json!({"path": p, "name": "caja", "ops": [{"op": "cube"}]}))).await.unwrap();
        let err = s.set_camera(args(json!({"path": p, "name": "vista", "position": [3, 2, 4]}))).await.unwrap_err();
        assert!(err.contains("obligatorios"), "{err}");
        let err = s
            .set_camera(args(json!({"path": p, "name": "front", "position": [3, 2, 4], "target": [0, 0, 0]})))
            .await
            .unwrap_err();
        assert!(err.contains("vista fija"), "{err}");
        let out = s
            .set_camera(args(json!({"path": p, "name": "vista", "position": [3, 2, 4], "target": [0, 0, 0]})))
            .await
            .unwrap();
        assert!(out.contains("fov 40"), "{out}");
        s.set_camera(args(json!({"path": p, "name": "vista", "fov": 25}))).await.unwrap();
        let img = s
            .render_views(args(json!({"path": p, "size": 96, "views": ["vista", "turntable:vista"]})))
            .await
            .unwrap();
        let legend = format!("{:?}", img.content[0]);
        assert!(legend.contains("vista: desde [3.00, 2.00, 4.00]") && legend.contains("turntable:vista 315°"), "{legend}");
        let err = s.render_views(args(json!({"path": p, "views": ["otra"]}))).await.unwrap_err();
        assert!(err.contains("vista"), "{err}");
        // La vuelta alrededor de la cámara, guardada a todo color.
        let img = s
            .render_views(args(json!({"path": p, "size": 64, "views": ["vista"], "save": "out/vuelta.apng"})))
            .await
            .unwrap();
        let legend = format!("{:?}", img.content[0]);
        assert!(legend.contains("vuelta.apng (24 fotogramas de 64 px"), "{legend}");
        let bytes = std::fs::read(root.join("out/vuelta.apng")).unwrap();
        // El bloque acTL de un PNG animado lleva el número de fotogramas.
        let at = bytes.windows(4).position(|w| w == b"acTL").expect("PNG animado");
        assert_eq!(u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()), 24);
        let err = s.render_views(args(json!({"path": p, "save": "vuelta.mp4"}))).await.unwrap_err();
        assert!(err.contains(".gif o .apng"), "{err}");
        let scene = s.get_scene(args(json!({"path": p}))).await.unwrap();
        assert!(scene.contains("Cámaras: vista en [3, 2, 4] mirando a [0, 0, 0] fov 25°"), "{scene}");
        s.set_camera(args(json!({"path": p, "name": "vista", "remove": true}))).await.unwrap();
        assert!(Document::load(root.join(p)).unwrap().cameras.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn environment_flow() {
        let root = temp_root("entorno");
        let s = ModelEasyServer::new(root.clone());
        let p = "e.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        s.add_object(args(json!({"path": p, "name": "bola", "ops": [{"op": "sphere"}]}))).await.unwrap();
        let out = s.set_environment(args(json!({"path": p, "preset": "sunset", "background": true}))).await.unwrap();
        assert!(out.contains("sunset") && out.contains("de fondo"), "{out}");
        // El sol del atardecer (acimut -70° del mapa) viene casi del horizonte.
        assert!(out.contains("acimut 290°") && out.contains("5° de altura"), "{out}");
        let err = s.set_environment(args(json!({"path": p, "preset": "noche"}))).await.unwrap_err();
        assert!(err.contains("overcast"), "{err}");
        let err = s.set_environment(args(json!({"path": p, "image": "nada.hdr"}))).await.unwrap_err();
        assert!(err.contains("no existe la imagen"), "{err}");
        std::fs::write(root.join("roto.hdr"), b"#?RADIANCE\n\n-Y 2 +X 2\n").unwrap();
        let err = s.set_environment(args(json!({"path": p, "image": "roto.hdr"}))).await.unwrap_err();
        assert!(err.contains("cortados"), "{err}");
        // Un .hdr de 2×1 píxeles: arriba blanco, abajo negro.
        let mut hdr = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 1\n".to_vec();
        hdr.extend_from_slice(&[128, 128, 128, 129, 0, 0, 0, 0]);
        std::fs::write(root.join("cielo.hdr"), hdr).unwrap();
        let out = s.set_environment(args(json!({"path": p, "image": "cielo.hdr", "rotation": 90}))).await.unwrap();
        assert!(out.contains("imagen cielo.hdr, giro 90°"), "{out}");
        let img = s.render_views(args(json!({"path": p, "size": 64, "views": ["perspective"]}))).await.unwrap();
        assert!(!format!("{:?}", img.content[0]).contains("luz de siempre"));
        // Con quality, la vista se traza con ese cielo como luz.
        let img = s
            .render_views(args(json!({"path": p, "size": 64, "views": ["perspective"], "quality": "draft"})))
            .await
            .unwrap();
        let text = format!("{:?}", img.content);
        assert!(text.contains("trazado: 16 muestras"), "{text}");
        let err = s.render_views(args(json!({"path": p, "quality": "ultra"}))).await.unwrap_err();
        assert!(err.contains("draft o final"), "{err}");
        s.set_environment(args(json!({"path": p, "remove": true}))).await.unwrap();
        assert!(Document::load(root.join(p)).unwrap().environment.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn bake_flow() {
        let root = temp_root("bake");
        let s = ModelEasyServer::new(root.clone());
        let p = "caja.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        s.add_object(args(json!({"path": p, "name": "alta", "visible": false,
            "ops": [{"op": "cube"}, {"op": "bevel", "amount": 0.1, "segments": 2}]})))
            .await
            .unwrap();
        // Sin UV, el horneado se rechaza y no se guarda.
        let err = s
            .add_object(args(json!({"path": p, "name": "baja", "ops": [{"op": "cube"}],
                "bake": {"from": ["alta"], "size": 64}})))
            .await
            .unwrap_err();
        assert!(err.contains("unwrap"), "{err}");
        let err = s
            .add_object(args(json!({"path": p, "name": "baja", "ops": [{"op": "cube"}], "bake": {"size": 100}})))
            .await
            .unwrap_err();
        assert!(err.contains("potencia de 2"), "{err}");
        s.add_object(args(json!({"path": p, "name": "baja", "smooth_angle": 180,
            "ops": [{"op": "cube"}, {"op": "uv", "mode": "unwrap"}],
            "bake": {"from": ["alta"], "size": 64, "samples": 8}})))
            .await
            .unwrap();
        let analysis = s.analyze(args(json!({"path": p, "object": "baja"}))).await.unwrap();
        assert!(analysis.contains("horneado normal+ao (64 px)"), "{analysis}");
        let img = s
            .render_views(args(json!({"path": p, "size": 128, "views": ["perspective", "bake"]})))
            .await
            .unwrap();
        let text = format!("{:?}", img.content);
        assert!(text.contains("bake: baja: horneado"), "{text}");
        // Renombrar la alta sigue la referencia; no se puede borrar mientras se usa.
        s.update_object(args(json!({"path": p, "name": "alta", "rename": "detalle"}))).await.unwrap();
        let err = s.remove_object(args(json!({"path": p, "name": "detalle"}))).await.unwrap_err();
        assert!(err.contains("bake"), "{err}");
        let out = s.export(args(json!({"path": p, "outputs": ["caja.glb"]}))).await.unwrap();
        assert!(out.contains("2 texturas"), "{out}");
        s.update_object(args(json!({"path": p, "name": "baja", "bake": ""}))).await.unwrap();
        assert!(Document::load(root.join(p)).unwrap().objects[1].bake.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn invalid_edits_are_not_saved() {
        let root = temp_root("invalid");
        let s = ModelEasyServer::new(root.clone());
        let p = "x.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        s.add_object(args(json!({"path": p, "name": "caja", "ops": [{"op": "cube"}]})))
            .await
            .unwrap();
        let before = std::fs::read_to_string(root.join(p)).unwrap();

        let err = s
            .edit_ops(args(json!({"path": p, "object": "caja",
                "ops": [{"op": "extrude", "distance": 1, "select": "techo"}]})))
            .await
            .unwrap_err();
        assert!(err.contains("no se ha guardado") && err.contains("top(1)"), "{err}");
        let err = s
            .edit_ops(args(json!({"path": p, "object": "caja", "ops": [{"op": "cube", "sise": 1}]})))
            .await
            .unwrap_err();
        assert!(err.contains("op 0") && err.contains("sise") && err.contains("segments=[1,1,1]"), "{err}");
        let doc = s.op_doc(args(json!({"ops": ["bevel", "select"]}))).await.unwrap();
        assert!(doc.contains("segments=1 (1 chaflán") && doc.contains("not_tags"), "{doc}");
        let err = s.op_doc(args(json!({"ops": ["bevl"]}))).await.unwrap_err();
        assert!(err.contains("bevel"), "{err}");
        let err = s
            .update_object(args(json!({"path": p, "name": "caja", "material": "oro"})))
            .await
            .unwrap_err();
        assert!(err.contains("oro"), "{err}");
        assert_eq!(std::fs::read_to_string(root.join(p)).unwrap(), before);

        // Renombrar arrastra a los hijos y a las instancias.
        s.add_object(args(json!({"path": p, "name": "copia", "instance_of": "caja", "parent": "caja"})))
            .await
            .unwrap();
        s.update_object(args(json!({"path": p, "name": "caja", "rename": "bloque"})))
            .await
            .unwrap();
        let doc = Document::load(root.join(p)).unwrap();
        assert_eq!(doc.objects[1].parent.as_deref(), Some("bloque"));
        assert_eq!(doc.objects[1].instance_of.as_deref(), Some("bloque"));
        let err = s
            .remove_object(args(json!({"path": p, "name": "bloque"})))
            .await
            .unwrap_err();
        assert!(err.contains("hijos"), "{err}");
        s.remove_object(args(json!({"path": p, "name": "bloque", "recursive": true})))
            .await
            .unwrap();
        assert!(Document::load(root.join(p)).unwrap().objects.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn schema_terms(schema: &Value, out: &mut Vec<String>) {
        match schema {
            Value::Object(map) => {
                if let Some(Value::Object(props)) = map.get("properties") {
                    out.extend(props.keys().cloned());
                }
                if let Some(Value::String(c)) = map.get("const") {
                    out.push(c.clone());
                }
                if let Some(Value::Array(e)) = map.get("enum") {
                    out.extend(e.iter().filter_map(|v| v.as_str().map(String::from)));
                }
                map.values().for_each(|v| schema_terms(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| schema_terms(v, out)),
            _ => {}
        }
    }

    #[test]
    fn ops_doc_covers_every_field() {
        let mut terms = Vec::new();
        schema_terms(&schemars::schema_for!(Op).to_value(), &mut terms);
        schema_terms(&schemars::schema_for!(Selection).to_value(), &mut terms);
        schema_terms(&schemars::schema_for!(modeleasy_core::Constraint).to_value(), &mut terms);
        schema_terms(&schemars::schema_for!(modeleasy_core::RotationLimits).to_value(), &mut terms);
        assert!(terms.len() > 40, "{terms:?}");
        let all = op_doc(&[]).unwrap();
        for term in terms {
            assert!(all.contains(&term), "falta '{term}' en OPS_DOC");
        }
        // Cada op tiene su entrada y sale en el resumen.
        let schema = serde_json::to_string(&schemars::schema_for!(Op).to_value()).unwrap();
        let names: Vec<&str> = schema.split(r#""op":{"const":""#).skip(1).filter_map(|t| t.split('"').next()).collect();
        assert!(names.len() > 30, "{names:?}");
        for name in names {
            assert!(OPS_DOC.iter().any(|(k, _)| *k == name), "falta '{name}' en OPS_DOC");
            assert!(OPS_SUMMARY.contains(&format!("{name} ")), "falta '{name}' en OPS_SUMMARY");
        }
    }

    #[tokio::test]
    async fn brush_edits_live_on_the_surface() {
        let root = temp_root("pincel");
        let s = ModelEasyServer::new(root.clone());
        let p = "barra.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let skeleton = json!({"bones": [{"name": "abajo", "head": [0, 0, 0], "tail": [0, 1, 0]},
            {"name": "arriba", "parent": "abajo", "head": [0, 1, 0], "tail": [0, 2, 0]}]});
        s.add_object(args(json!({"path": p, "name": "barra", "skeleton": skeleton,
            "ops": [{"op": "cube", "size": [0.2, 2, 0.2], "center": [0, 1, 0], "segments": [2, 10, 2]}]})))
            .await
            .unwrap();
        // Lo de arriba pasa a 'abajo'.
        let strokes: Vec<[f64; 3]> = (0..5).map(|k| [0.0, 1.6 + 0.1 * k as f64, 0.0]).collect();
        let out = s
            .update_object(args(json!({"path": p, "name": "barra", "brush": {"edit": "weights", "tool": "add",
                "bone": "abajo", "radius": 0.3, "strength": 1, "strokes": strokes}})))
            .await
            .unwrap();
        assert!(out.contains("Pincel: 5 toques") && out.contains("vértices pintados a mano"), "{out}");
        assert!(out.contains("a mano: pesos pintados (abajo"), "{out}");
        let img = s.render_views(args(json!({"path": p, "views": ["front"], "size": 96, "weights": "arriba"}))).await.unwrap();
        assert!(serde_json::to_string(&img).unwrap().contains("pesos de 'arriba'"));
        let err = s.render_views(args(json!({"path": p, "weights": "nada"}))).await.unwrap_err();
        assert!(err.contains("'nada'"), "{err}");
        // Cambiar el esqueleto sin paint conserva lo pintado.
        let mut sk2 = skeleton.clone();
        sk2["weights"] = json!("voxel");
        let out = s.update_object(args(json!({"path": p, "name": "barra", "skeleton": sk2}))).await.unwrap();
        assert!(out.contains("pesos voxel") && out.contains("pesos pintados"), "{out}");
        // Esculpir añade una op sculpt; una op que se inserta antes no la estropea.
        let out = s
            .update_object(args(json!({"path": p, "name": "barra", "brush": {"edit": "sculpt", "tool": "inflate",
                "radius": 0.3, "strength": 1, "strokes": [[0.1, 1, 0], [0.1, 1, 0]]}})))
            .await
            .unwrap();
        assert!(out.contains("op sculpt ("), "{out}");
        let out = s.edit_ops(args(json!({"path": p, "object": "barra", "at": 1, "ops": [{"op": "tag", "name": "x"}]}))).await.unwrap();
        assert!(out.contains("sculpt (op 2)") && !out.contains("! sculpt"), "{out}");
        let scene = s.get_scene(args(json!({"path": p}))).await.unwrap();
        assert!(scene.contains(r#"2: {"op":"sculpt","surface":""#) && scene.len() < 3000, "{scene}");
        let err = s
            .update_object(args(json!({"path": p, "name": "barra", "brush": {"edit": "cage", "tool": "push", "radius": 0.3,
                "strokes": [[0, 1, 0]]}})))
            .await
            .unwrap_err();
        assert!(err.contains("bake con from"), "{err}");
        // Una máscara pintada se crea, se ve con weights y la leen las selecciones.
        let out = s
            .update_object(args(json!({"path": p, "name": "barra", "brush": {"edit": "mask", "tool": "add", "mask": "musgo",
                "radius": 0.4, "strength": 1, "strokes": [[0, 2, 0], [0, 2, 0], [0, 2, 0]]}})))
            .await
            .unwrap();
        assert!(out.contains("máscara 'musgo' pintada (") && out.contains("a mano: sculpt"), "{out}");
        let scene = s.get_scene(args(json!({"path": p}))).await.unwrap();
        assert!(scene.contains(r#"3: {"op":"mask","name":"musgo","paint":""#) && scene.len() < 3000, "{scene}");
        let img = s.render_views(args(json!({"path": p, "views": ["front"], "size": 64, "weights": "musgo"}))).await.unwrap();
        assert!(serde_json::to_string(&img).unwrap().contains("musgo"));
        let hl = json!({"object": "barra", "select": {"mask": "musgo"}});
        let out = s.render_views(args(json!({"path": p, "views": ["front"], "size": 64, "highlight": hl}))).await;
        assert!(out.is_ok(), "{out:?}");
        let err = s
            .update_object(args(json!({"path": p, "name": "barra", "brush": {"edit": "mask", "tool": "inflate", "mask": "musgo",
                "radius": 0.3, "strokes": [[0, 1, 0]]}})))
            .await
            .unwrap_err();
        assert!(err.contains("add, subtract, smooth o erase"), "{err}");
    }

    #[tokio::test]
    async fn shape_keys_and_their_weights() {
        let root = temp_root("formas");
        let s = ModelEasyServer::new(root.clone());
        let p = "tapa.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let out = s
            .add_object(args(json!({
                "path": p, "name": "caja",
                "ops": [{"op": "cube", "segments": [2, 2, 2]}, {"op": "extrude", "distance": 0.1, "select": "top"}],
                "shape_keys": [{"name": "alta", "params": [{"op": 1, "set": {"distance": 0.5}}]},
                    {"name": "bulto", "weight": 0.5, "ops": [{"op": "translate", "offset": [0, 0, 0.2], "select": "front", "falloff": 0.3}]}]
            })))
            .await
            .unwrap();
        assert!(out.contains("formas clave: alta (peso 0, hasta 0.4 m), bulto (peso 0.5, hasta 0.2 m)"), "{out}");
        // Insertar una op antes mueve el índice de params; borrarla sin sustituta lo quita.
        let out = s
            .edit_ops(args(json!({"path": p, "object": "caja", "at": 1, "ops": [{"op": "translate", "offset": [0, 0, 0]}]})))
            .await
            .unwrap();
        assert!(out.contains("alta (peso 0, hasta 0.4 m)"), "{out}");
        let scene = s.get_scene(args(json!({"path": p}))).await.unwrap();
        assert!(scene.contains(r#"forma clave {"name":"alta","params":[{"op":2,"#), "{scene}");
        let err = s
            .add_object(args(json!({"path": p, "name": "otra", "ops": [{"op": "cube"}],
                "shape_keys": [{"name": "rota", "ops": [{"op": "subdivide"}]}]})))
            .await
            .unwrap_err();
        assert!(err.contains("topología"), "{err}");
        let err = s
            .set_animation(args(json!({"path": p, "name": "a", "tracks": [{"object": "caja", "shapes": {"nada": [[0, 1]]}}]})))
            .await
            .unwrap_err();
        assert!(err.contains("formas: alta, bulto"), "{err}");
        let out = s
            .set_animation(args(json!({"path": p, "name": "a", "tracks": [{"object": "caja", "shapes": {"alta": [[0, 0], [1, 1]]}}]})))
            .await
            .unwrap();
        assert!(out.contains("caja: forma alta 2 claves"), "{out}");
        let out = s.export(args(json!({"path": p, "outputs": ["caja.glb"]}))).await.unwrap();
        assert!(out.contains("2 forma(s) clave"), "{out}");
        let out = s
            .edit_ops(args(json!({"path": p, "object": "caja", "at": 2, "remove": 1})))
            .await
            .unwrap();
        assert!(out.contains("pierden los cambios de una op borrada: alta"), "{out}");
    }

    #[tokio::test]
    async fn masks_are_shown_and_analyzed() {
        let root = temp_root("mascaras");
        let s = ModelEasyServer::new(root.clone());
        let p = "hierba.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let out = s
            .add_object(args(json!({"path": p, "name": "mata", "ops": [
                {"op": "cylinder", "radius": 0.05, "height": 1, "center": [0, 0.5, 0], "segments": 6},
                {"op": "subdivide", "smooth": false},
                {"op": "mask", "name": "viento", "value": 0, "to": 1},
                {"op": "translate", "offset": [0.2, 0, 0], "mask": "viento"}]})))
            .await
            .unwrap();
        assert!(out.contains("mata"), "{out}");
        let report = s.analyze(args(json!({"path": p, "object": "mata"}))).await.unwrap();
        assert!(report.contains("máscaras: viento"), "{report}");
        let img = s.render_views(args(json!({"path": p, "views": ["front"], "size": 64, "weights": "viento"}))).await.unwrap();
        assert!(serde_json::to_string(&img).unwrap().contains("máscara 'viento'"));
        let err = s.render_views(args(json!({"path": p, "weights": "nada"}))).await.unwrap_err();
        assert!(err.contains("'nada'"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn rig_and_animate() {
        let root = temp_root("rig");
        let s = ModelEasyServer::new(root.clone());
        let p = "brazo.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let out = s
            .add_object(args(json!({
                "path": p, "name": "brazo",
                "ops": [{"op": "cylinder", "radius": 0.1, "height": 2, "rotation": [0, 0, 90]},
                    {"op": "bisect", "normal": [1, 0, 0]}],
                "skeleton": {"bones": [{"name": "a", "head": [-1, 0, 0], "tail": [0, 0, 0]},
                    {"name": "b", "parent": "a", "head": [0, 0, 0], "tail": [1, 0, 0]}]}
            })))
            .await
            .unwrap();
        assert!(out.contains("esqueleto: 2 huesos") && out.contains("vértices por hueso: a "), "{out}");
        let err = s
            .add_object(args(json!({"path": p, "name": "mano", "parent": "brazo", "bone": "c", "ops": [{"op": "sphere"}]})))
            .await
            .unwrap_err();
        assert!(err.contains("no existe el hueso 'c'"), "{err}");
        let err = s
            .set_animation(args(json!({"path": p, "name": "doblar",
                "tracks": [{"object": "brazo", "bone": "z", "rotation": [[0, [0, 0, 0]]]}]})))
            .await
            .unwrap_err();
        assert!(err.contains("no existe el hueso 'z'"), "{err}");
        let out = s
            .set_animation(args(json!({"path": p, "name": "doblar", "loop": true,
                "tracks": [{"object": "brazo", "bone": "b", "interpolation": "smooth",
                    "rotation": [[0, [0, 0, 0]], [0.5, [0, 0, 90]], [1, [0, 0, 0]]]},
                    {"object": "brazo", "position": [[0, [0, 0, 0]], [1, [0, 1, 0]]]}]})))
            .await
            .unwrap();
        assert!(out.contains("doblar: 1 s, en bucle, 2 pista(s)") && out.contains("brazo/b: rotation 3 claves (smooth)"), "{out}");
        // Sin claves, la pista se borra.
        let out = s
            .set_animation(args(json!({"path": p, "name": "doblar", "tracks": [{"object": "brazo"}]})))
            .await
            .unwrap();
        assert!(out.contains("1 pista(s)") && out.contains("pistas borradas: brazo"), "{out}");
        let img = s
            .render_views(args(json!({"path": p, "animation": "doblar", "times": [0, 0.5], "bones": true})))
            .await
            .unwrap();
        let text = serde_json::to_string(&img).unwrap();
        assert!(text.contains("perspective t=0.5s"), "{text}");
        let err = s.render_views(args(json!({"path": p, "animation": "nada"}))).await.unwrap_err();
        assert!(err.contains("animaciones: doblar"), "{err}");
        let scene = s.get_scene(args(json!({"path": p}))).await.unwrap();
        assert!(scene.contains("huesos: a [-1, 0, 0]→[0, 0, 0]; b<a"), "{scene}");
        let out = s
            .export(args(json!({"path": p, "outputs": ["brazo.glb"], "target": "godot"})))
            .await
            .unwrap();
        assert!(out.contains("animaciones: doblar-loop"), "{out}");
        s.update_object(args(json!({"path": p, "name": "brazo", "skeleton": ""}))).await.unwrap_err();
        s.set_animation(args(json!({"path": p, "name": "doblar", "remove": true}))).await.unwrap();
        let out = s.update_object(args(json!({"path": p, "name": "brazo", "skeleton": ""}))).await.unwrap();
        assert!(!out.contains("esqueleto"), "{out}");
    }

    #[tokio::test]
    async fn import_brings_materials() {
        let root = temp_root("importar");
        let s = ModelEasyServer::new(root.clone());
        std::fs::write(root.join("m.mtl"), "newmtl Pintura azul\nKd 0 0 1\n").unwrap();
        std::fs::write(
            root.join("caja.obj"),
            "mtllib m.mtl\no tapa\nv 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\nusemtl Pintura azul\nf 4 3 2 1\n",
        )
        .unwrap();
        let p = "escena.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let out = s
            .add_object(args(json!({"path": p, "name": "caja", "ops": [{"op": "import", "path": "caja.obj"}]})))
            .await
            .unwrap();
        assert!(out.contains("import caja.obj: 1 piezas; materiales nuevos: Pintura_azul"), "{out}");
        let scene = s.get_scene(args(json!({"path": p}))).await.unwrap();
        assert!(scene.contains(r#""materials":{"Pintura_azul":"Pintura_azul"}"#), "{scene}");
        // Las piezas se seleccionan por su nombre.
        let out = s
            .edit_ops(args(json!({"path": p, "object": "caja", "ops": [{"op": "extrude", "distance": 0.5, "select": "tapa"}]})))
            .await
            .unwrap();
        assert!(!out.contains("materiales nuevos"), "{out}");
        let err = s
            .edit_ops(args(json!({"path": p, "object": "caja", "at": 0, "remove": 1, "ops": [{"op": "import", "path": "no.glb"}]})))
            .await
            .unwrap_err();
        assert!(err.contains("no se encuentra"), "{err}");
    }

    #[tokio::test]
    async fn library_lists_assets_and_import_brings_them() {
        let root = temp_root("biblioteca");
        let s = ModelEasyServer::new(root.clone());
        let lib = "lib/muebles.json";
        s.create_scene(args(json!({"path": lib}))).await.unwrap();
        s.set_material(args(json!({"path": lib, "name": "roble", "color": "#a0703f", "roughness": 0.7,
            "texture": {"pattern": "wood"}})))
            .await
            .unwrap();
        s.add_object(args(json!({"path": lib, "name": "taburete", "position": [3, 0, 0], "material": "roble",
            "ops": [{"op": "cylinder", "radius": 0.2, "height": 0.05, "center": [0, 0.45, 0], "tag": "asiento"},
                    {"op": "cylinder", "radius": 0.02, "height": 0.43, "center": [0, 0.215, 0], "tag": "pata"}]})))
            .await
            .unwrap();

        let out = s.library(args(json!({"dir": "lib", "path": "salon.json"}))).await.unwrap();
        let text = format!("{:?}", out.content[0]);
        assert!(text.contains(r#"\"lib/muebles.json\" object \"taburete\": [0.400, 0.475, 0.400] m"#), "{text}");
        assert_eq!(out.content.len(), 1);
        let out = s.library(args(json!({"dir": "lib", "filter": "asiento", "preview": true}))).await.unwrap();
        assert_eq!(out.content.len(), 2, "con preview, texto e imagen");
        let out = s.library(args(json!({"dir": "lib", "filter": "sofa"}))).await.unwrap();
        assert!(format!("{:?}", out.content[0]).contains("0 de 1 assets"));
        assert!(s.library(args(json!({"dir": "no"}))).await.is_err());

        let p = "salon.json";
        s.create_scene(args(json!({"path": p}))).await.unwrap();
        let out = s
            .add_object(args(json!({"path": p, "name": "taburete",
                "ops": [{"op": "import", "path": lib, "object": "taburete"}]})))
            .await
            .unwrap();
        assert!(out.contains("import lib/muebles.json#taburete: 1 piezas; materiales nuevos: roble"), "{out}");
        let doc = Document::load(root.join(p)).unwrap();
        assert_eq!(doc.material("roble").unwrap().texture.as_ref().unwrap().pattern, modeleasy_core::Pattern::Wood);
        // Cambiar el original cambia la copia.
        s.edit_ops(args(json!({"path": lib, "object": "taburete", "at": 1, "remove": 1,
            "ops": [{"op": "cylinder", "radius": 0.02, "height": 0.63, "center": [0, 0.315, 0], "tag": "pata"},
                    {"op": "translate", "offset": [0, 0.2, 0], "select": "asiento"}]})))
            .await
            .unwrap();
        let out = s.analyze(args(json!({"path": p, "object": "taburete"}))).await.unwrap();
        assert!(out.contains("[0.400, 0.675, 0.400]"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tool_list_stays_small() {
        let s = ModelEasyServer::new(temp_root("schemas"));
        let tools = s.tool_router.list_all();
        let size: usize = tools
            .iter()
            .map(|t| serde_json::to_string(t).unwrap().len())
            .sum();
        eprintln!("lista de herramientas: {size} caracteres");
        assert!(size < 18_500, "la lista de herramientas ocupa {size}");
        let text = serde_json::to_string(&tools).unwrap();
        assert!(!text.contains("\"format\":"), "{text}");
    }
}
