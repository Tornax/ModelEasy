# ModelEasy

Modelador 3D poligonal nativo (Rust) pensado para que una IA construya modelos
a través de MCP: assets de juegos, diseño, impresión 3D y renders.

En vez de mover vértices a mano, cada objeto es una **lista de operaciones**
(primitivas, barridos y lofts, extruir, inset, biselar, cortar, espejo,
booleanas, subdividir con pliegues, UVs, color por vértice…) que se ejecuta
para obtener la malla. Las caras llevan **etiquetas** (`top`, `side`, `puerta`…), y las
selecciones se hacen por etiqueta, orientación o caja, nunca por índice. Cambiar
un parámetro rehace el modelo entero. Los modelos hechos fuera (`.glb`, `.gltf`,
`.obj`, `.stl`) y los objetos de otras escenas (una **biblioteca de assets**)
entran con la op `import` como malla editable, y lo que no viene con
ModelEasy se añade con **plugins** (op `plugin`): listas de ops con parámetros
o programas en cualquier lenguaje.

## Estructura

| Crate              | Qué hace                                                                 |
|--------------------|--------------------------------------------------------------------------|
| `modeleasy-core`   | Formato de la escena (JSON): objetos, operaciones, selecciones, materiales |
| `modeleasy-geom`   | Malla, primitivas, curvas, operaciones, booleanas, importación, evaluación y análisis |
| `modeleasy-render` | Vistas previas por software (rejilla, alambre, etiquetas) y trazado de caminos |
| `modeleasy-io`     | Exportación a `.glb` (glTF binario), `.obj` + `.mtl` y `.stl`            |
| `modeleasy-cli`    | Binario `modeleasy` para crear, revisar, renderizar y exportar           |
| `modeleasy-mcp`    | Servidor MCP para modelar desde un asistente de IA                       |
| `modeleasy-gui`    | Editor 3D (egui + wgpu) que se recarga cuando cambia la escena           |

## Uso

```sh
cargo build --release
B=target/release/modeleasy

$B info examples/casa.json                       # objetos, ops numeradas, medidas y problemas
$B render examples/casa.json -o casa.png         # frente, derecha, arriba y perspectiva
$B render examples/silla.json --views perspective --size 800 --highlight cojin:top
$B render examples/taller.json --views perspective   # booleanas, bisel, sweep, loft y pliegues
$B render examples/texturas.json --views perspective,uv --checker   # UVs con cuadros y el mapa UV
$B render examples/horneado.json --views perspective,bake   # detalle horneado de alto a bajo
$B bake examples/horneado.json -o mapas/         # los mapas horneados en PNG
$B render examples/juego.json --views perspective --lod 2   # assets con LOD, en su nivel 2
$B export examples/juego.json -o juego.glb --lods nodes      # LOD como hijos _LOD0, _LOD1…
$B render examples/juego.json --views perspective --show-collision   # colisiones en verde
$B export examples/juego.json -o juego.glb --target godot   # opciones y avisos para Godot
$B render examples/juego.json --views presentacion,turntable   # una cámara guardada y 8 vistas alrededor
$B render examples/juego.json -o vuelta.gif --frames 36        # vuelta de 360° animada
$B render examples/juego.json --views presentacion --size 800 --quality final   # imagen trazada
$B render examples/personaje.json --anim andar --views right,perspective --bones   # poses de una animación
$B render examples/personaje.json -o andar.gif --anim andar   # la animación en un GIF
$B export examples/personaje.json -o personaje.glb   # esqueleto y animaciones en el .glb
$B export examples/casa.json -o casa.glb -o casa.stl
$B export examples/salon.json -o silla.stl --object silla_roja   # un objeto suelto, con el origen en su pivote
$B import escena.json -i coche.glb --name coche   # malla editable de otro programa (crea la escena si no existe)
$B render examples/salon.json --views perspective   # muebles traídos de examples/biblioteca/muebles.json
$B library examples -o assets.png                # assets de una carpeta (medidas, piezas) y sus miniaturas
$B import salon.json -i examples/biblioteca/muebles.json --object silla   # un objeto de otra escena
$B render examples/comedor.json --views perspective   # mesa, banco y mesita del plugin examples/plugins/mesa.json
$B plugins examples/comedor.json                 # plugins que ve la escena, con sus parámetros
target/release/modeleasy-gui examples/casa.json  # visor en vivo (también «Abrir…» o arrastrar un .json)
cargo test
```

La compilación va a `~/.cache/modeleasy-target` (ver `.cargo/config.toml`)
porque la ruta del proyecto tiene espacios y algunas herramientas nativas no los
admiten; `target` es un enlace simbólico. Todas las dependencias son Rust puro
(no hace falta cmake ni un compilador de C++).

**En el menú de aplicaciones.** `sh scripts/install.sh` compila y copia
`modeleasy` y `modeleasy-gui` a `~/.local/bin`, y añade el lanzador
«ModelEasy» con su icono (`assets/`) para GNOME y otros escritorios
(`--desinstalar` lo quita). Sin argumento, la interfaz reabre la última escena
(`~/.local/state/modeleasy/ultima-escena`); «Abrir…» (`Ctrl+O`) abre otra con
el diálogo de archivos del sistema.

## Convenciones

- Metros, Y arriba, el frente de los modelos mira a **+Z** (como glTF).
- Rotaciones en grados: primero X, luego Y y luego Z (el «XYZ Euler» de Blender).
- Los objetos se apoyan en y = 0.
- `.stl` se escribe en **milímetros**, que es lo que asumen los programas de impresión.

## La interfaz gráfica

`modeleasy-gui escena.json` muestra la escena con sombreado PBR y la vuelve a
cargar en cuanto cambia el archivo, así se ve en directo lo que hace Claude por
MCP. Si un cambio deja la escena con errores, se muestra el error y la última
versión válida.

También edita: el inspector cambia el nombre, el padre, la transformación, el
material, el sombreado, la visibilidad, el horneado, los LOD, la colisión y el pivote de un objeto, los materiales de la escena
y los parámetros de cada operación (con su selección), y añade, duplica, reordena
o borra ops. Igual que el MCP, **solo guarda una escena que evalúa bien**: un valor
inválido se queda sin guardar y la op que falla se marca en rojo. Se guarda sola
al dejar de arrastrar. Al pasar el ratón por una op, el visor marca en **cian**
las caras a las que afecta (su selección en ese punto de la lista, o lo que añade
una primitiva).

La escena se evalúa en segundo plano: mientras se recalcula una escena pesada
la ventana sigue respondiendo («Calculando…» en la barra de estado) y se ve la
última versión. Los materiales con `opacity` menor que 1 (o con
`transmission`) se dibujan transparentes (ordenados de atrás adelante y por las dos caras), y se ven las
texturas con su relieve y el color por vértice.

**Gizmos.** Con un objeto seleccionado, el visor muestra el gizmo de mover
(`W`), girar (`E`) o escalar (`R`); `Q` lo oculta. Se arrastra un eje, un plano
(mover) o el centro (mover en el plano de la vista o escalar por igual); con
`Ctrl`, se ajusta a la rejilla, a 15° o a pasos de 0.1. Mover y girar usan los
ejes del mundo y escalar los del objeto; cada arrastre es un solo paso de
deshacer. **Aplicar escala** (en el inspector; `update_object` con
`apply_scale` por MCP) pasa la escala del objeto a su malla y a sus hijos y lo
deja con escala 1 sin que nada se mueva (se niega si no quedaría igual: con
instancias, claves de su escala u ops que leen otros objetos).

- Botón izquierdo: girar (o arrastrar el gizmo). Derecho, central o Mayús+izquierdo: desplazar. Rueda: acercar.
- Clic: seleccionar (naranja). Doble clic o `F`: encuadrar la selección; `Inicio`: todo.
- `1`/`3`/`7`: frente, derecha y arriba (con `Ctrl`, las opuestas); `0`: perspectiva;
  `5`: ortográfica. `Z`: alambre. `G`: rejilla. `U`: cuadros UV. `Esc`: quitar la selección.
- `Ctrl+Z` / `Ctrl+Mayús+Z` (o `Ctrl+Y`): deshacer y rehacer; los cambios que llegan
  del MCP también se deshacen. `Ctrl+D`: duplicar. `Supr`: borrar con sus hijos.
- `+` en la jerarquía añade un objeto; clic derecho en uno, duplicar o borrar.
- Abajo está la **línea de tiempo**: elige una animación (o crea una con `+`;
  `…` la pone en bucle, la renombra, duplica o borra), reprodúcela (`Espacio`)
  o arrastra el cursor en la regla; el visor muestra la pose y los huesos
  (casilla Huesos). La sección Esqueleto del inspector edita los huesos y el
  modo de pesos, y la de la escena lista las animaciones.
- **Claves**: clic en un hueso del visor lo selecciona. `I` (botón Clave) pone
  una clave del objeto o hueso seleccionado en el instante del cursor, con los
  canales que ya tienen claves o se apartan del reposo (si no hay ninguno, la
  posición, el giro y la escala de un objeto o el giro de un hueso); `Alt+I` la
  borra. En una animación, el gizmo sobre un hueso o sobre un objeto con pista
  pone la clave de lo que mueve en ese instante (sobre un objeto sin pista
  cambia su reposo). Cada pista es una fila de rombos: arrastrarlos mueve sus
  claves (paso de 0,05 s; con `Mayús`, 0,01 s) y el clic derecho borra la clave
  o cambia la interpolación y el giro por el camino corto de la pista. Con un
  objeto con formas clave, sus pesos en ese instante también ponen claves.

Para revisarla sin interacción: `MODELEASY_SCREENSHOT=captura.png` guarda una
captura y cierra (`MODELEASY_SCREENSHOT_SIZE=1100x700` y
`MODELEASY_SCREENSHOT_SELECT=objeto` u `objeto/hueso`, `MODELEASY_SCREENSHOT_OP=2`, que resalta
esa op, `MODELEASY_SCREENSHOT_GIZMO=move|rotate|scale|none` y
`MODELEASY_SCREENSHOT_CHECKER=1`, `MODELEASY_SCREENSHOT_LOD=2`,
`MODELEASY_SCREENSHOT_COLLISION=1`, `MODELEASY_SCREENSHOT_CAMERA=cámara`,
`MODELEASY_SCREENSHOT_RENDER=16`, que traza la vista en la ventana Render (con
`MODELEASY_SCREENSHOT_ASPECT=16:9`, en esa proporción),
`MODELEASY_SCREENSHOT_ANIM=andar@0.25`, una pose, y `MODELEASY_SCREENSHOT_BONES=0`, opcionales).

## La vista previa

`render` (y la herramienta MCP `render_views`) dibuja por software, sin GPU, en
unos milisegundos:

- Las vistas ortográficas comparten escala, como en un plano técnico, y llevan
  una rejilla en metros con los ejes en color (X rojo, Y verde, Z azul).
- La perspectiva muestra el suelo en y = 0.
- Alambre negro = aristas de los polígonos.
- **Magenta** = caras vistas por detrás: normales invertidas o agujeros.
- **Naranja** = caras resaltadas (`--highlight` / `highlight`), para comprobar
  una selección antes de usarla.
- `--checker` (`checker`) cambia los materiales por una textura de cuadros según
  las UV, teñida según (u, v) para ver la dirección y los reflejos; las caras sin
  UV propias salen rojizas. La vista `uv` dibuja el mapa UV: las caras de cada
  objeto en el cuadrado [0, 1], con los solapes en rojo.
- La vista `bake` muestra los mapas horneados de cada objeto; en rojo, los
  píxeles que no encontraron la superficie de `from`.
- Se ven las texturas procedurales (con su relieve), el color por vértice y la
  transparencia.

## Formato de la escena

```json
{
  "name": "mesa",
  "materials": [{"name": "madera", "color": "#8b5a2b", "roughness": 0.7}],
  "objects": [
    {"name": "mesa", "material": "madera", "ops": [
      {"op": "cube", "size": [1.2, 0.05, 0.8], "center": [0, 0.725, 0], "tag": "tablero"},
      {"op": "cube", "size": [0.05, 0.7, 0.05], "center": [0.55, 0.35, 0.35], "tag": "pata"},
      {"op": "mirror", "axis": "x", "select": "pata"},
      {"op": "mirror", "axis": "z", "select": "pata"},
      {"op": "inset", "amount": 0.05, "select": {"tags": ["tablero"], "normal": [0, 1, 0]}, "tag": "centro"},
      {"op": "extrude", "distance": -0.01, "select": "centro"}
    ]},
    {"name": "mesa2", "instance_of": "mesa", "position": [2, 0, 0]}
  ]
}
```

La referencia completa de las operaciones está en `crates/modeleasy-core/src/ops.rs`
y, en versión compacta, en la descripción de `add_object` del servidor MCP.

Algunas recetas:

```json
{"op": "cylinder", "radius": 0.01, "height": 1, "center": [0, 0.5, 0], "tag": "broca"},
{"op": "boolean", "operation": "difference", "select": "broca", "tag": "agujero"}
```
Un agujero: la herramienta es una pieza cerrada con su etiqueta; `union` junta
piezas que se tocan e `intersection` deja lo común. Funciona con
[manifold-rust](https://crates.io/crates/manifold-rust) (Manifold en Rust puro) y
conserva etiquetas, materiales, UV y color de las caras. La cara que queda con el
agujero sigue siendo una sola, con contornos interiores (se triangula solo al
pintar o exportar); las ops que no entienden agujeros (`inset`, `bevel`,
`subdivide`, `bisect`, `solidify`, `simplify`, `uv` `unwrap`) la parten antes en
polígonos convexos, sin vértices nuevos.

```json
{"name": "hueco", "visible": false, "position": [0.3, 0.65, -0.8], "ops": [{"op": "cube", "size": [0.6, 0.5, 0.5]}]},
{"name": "muro", "ops": [{"op": "cube", "size": [2, 1.2, 0.25], "center": [0, 0.6, -0.8]},
                         {"op": "boolean", "operation": "difference", "object": "hueco"}]}
```
La herramienta también puede ser **otro objeto**, donde esté en el mundo (aquí,
uno oculto que abre una ventana). Moverlo rehace el corte; renombrarlo actualiza
la referencia y no se puede borrar mientras se use.

```json
{"op": "bevel", "amount": 0.005, "segments": 3}
{"op": "bevel", "amount": 0.01, "width_mode": "width", "select": "top"}
{"op": "subdivide", "levels": 2, "crease_angle": 30, "sharpness": 2}
{"op": "sweep", "path": [[0,0,0], [0,0.5,0], [0.3,0.8,0]], "smooth": true, "radius": 0.02}
{"op": "sweep", "path": [[0,0,0], [0,1,0], [1,1,0]], "radius": 0.05, "corner_radius": 0.2}
{"op": "loft", "smooth": true, "sections": [{"y": 0, "points": [[-0.1,-0.1], [0.1,-0.1], [0.1,0.1], [-0.1,0.1]]},
                                            {"y": 0.3, "points": [[0.05,0], [0,0.05], [-0.05,0], [0,-0.05]]}]}
```
Bisel de las aristas vivas (cantos redondeados con arcos de circunferencia;
`width_mode` dice si `amount` es lo que entra en cada cara, `offset`, el ancho
del chaflán, `width`, o su profundidad desde la arista, `depth`), subdivisión que
respeta los cantos, un tubo por una curva suave y una pieza que pasa de cuadrada
a redonda.

### Sombreado suave o plano

`smooth_angle` en el objeto suaviza las caras que formen menos de ese ángulo;
para que cada parte tenga el suyo, la op `shade` lo guarda en las propias
caras (un atributo de la malla que las sigue por las ops siguientes y al
importar el objeto en otra escena) y manda sobre el del objeto:

```json
{"op": "shade", "angle": 180, "select": "side"}
{"op": "shade", "angle": 0, "select": {"tags": ["top", "bottom"]}}
{"op": "shade", "angle": 180, "sharp": true, "select": "visera"}
```
Con `sharp`, las caras de la selección pasan a otro grupo de suavizado y su
borde con el resto queda vivo aunque se doble poco (como una arista marcada
*sharp* en Blender).

### Máscaras y campos (lo procedural)

Una **máscara** es un valor de 0 a 1 en cada vértice, con nombre, que siguen
las ops siguientes (como la UV y el color). La pone la op `mask` y la leen
las selecciones (`mask`), `translate`, `rotate`, `scale` y `smooth` (escalan el
cambio), el `assign` del esqueleto, el `.glb` (atributo `_NOMBRE`, para el
shader del motor) y `render_views weights`. Hasta 4 por objeto.

Un **campo** es una expresión que da un número o un vector en cada punto de la
malla: el grafo de nodos de ModelEasy, escrito como texto (cada función es un
nodo). Lee la posición `p` (ejes del objeto), la normal `n`, `uv`, `color`,
`rel` (la posición en la caja de la malla, de 0 a 1) y `mask("nombre")`, con
aritmética, comparaciones (0 o 1), `.x .y .z`, funciones como `mix`,
`smoothstep`, `clamp` o `if`, y ruido de periodo 1: `noise` (Perlin), `fbm`
(fractal), `voronoi`/`cell` (celdas) y `random` (MCP: `op_doc fields`).

```json
{"op": "cube", "size": [6, 0.6, 6], "center": [0, -0.3, 0], "segments": [40, 1, 40]},
{"op": "displace", "select": "top", "by": "vec(0, 0.9 * smoothstep(2.9, 0.6, length(vec(p.x, 0, p.z))) * (0.75 + 0.35 * fbm(p * 0.6, 4)), 0)"},
{"op": "mask", "name": "musgo", "field": "smoothstep(0.8, 0.95, n.y) * smoothstep(-0.15, 0.25, fbm(p * 1.2 + 4, 3))"},
{"op": "paint", "color": "#8c6a48", "to": "#557a35", "field": "mask('musgo')"},
{"op": "scatter", "object": "mata", "density": 7, "weight": "mask('musgo')", "select": "top",
 "rotation": "360 * random(p)", "scale": "0.6 + 0.8 * random(p + 3)", "tag": "hierba"}
```
`displace` mueve cada vértice de la selección: un número, a lo largo de su
normal (relieve, rocas); un vector, en los ejes del objeto. `mask` y `paint`
con `field` lo evalúan en cada esquina (en `paint`, con `to` mezcla los dos
colores; sin él, multiplica), y una selección con `field` toma las caras en
las que vale 0.5 o más en su centro (`"n.y > 0.7"`, `"random(p) < 0.3"`).
`scatter` reparte copias de la malla de otro objeto (sus ops, sin su
transformación; ocúltalo) en puntos al azar de la selección, reproducibles con
`seed`: `count` puntos o `density` por m², `weight` la probabilidad de que
quede una copia en cada uno, `spacing` la distancia mínima entre copias, el
+Y de cada copia por la normal (o de pie, `align: up`) y `rotation` y `scale`
como campos. Las copias forman parte de la malla (`examples/campos.json`: una
isla con musgo, hierba y piedras).

### Importar modelos

```json
{"name": "coche", "ops": [
  {"op": "import", "path": "modelos/coche.glb", "materials": {"Pintura": "Pintura", "Cristal": "Cristal"}},
  {"op": "delete", "select": "antena"},
  {"op": "bevel", "amount": 0.01, "select": "paragolpes"}
]}
```
`import` lee `.glb`/`.gltf` (con sus `.bin` o datos incrustados), `.obj` (con su
`.mtl`) y `.stl` (en milímetros, como el que exporta ModelEasy) desde una ruta
relativa a la escena. La malla conserva UV, colores por vértice y materiales;
los vértices que el archivo repite en cada costura se sueldan y los triángulos
coplanarios con atributos continuos vuelven a ser polígonos (una cara de un cubo
exportado es otra vez un cuadrilátero), así que las ediciones normales funcionan
sobre ella. Cada pieza (nodo de glTF, `o`/`g` de OBJ) lleva su nombre como
etiqueta para seleccionarla. `quads` (ángulo máximo en grados; 0 por defecto)
empareja además en cuadriláteros los triángulos que quedan, como los de una
malla subdividida y triangulada en otro programa, y `"merge": false` deja las
caras del archivo tal cual (un `.stl` conserva las divisiones de sus caras).

`materials` enlaza cada material del archivo con uno de la escena (las caras de
los que falten usan el material del objeto). Al añadir la op desde el MCP, la
CLI (`modeleasy import`) o la interfaz se rellena solo: se crean los materiales
que falten con el material PBR completo: color, metálico, rugosidad, opacidad,
emisión, sus texturas (color, normales, metal/rugosidad, oclusión y emisión),
`alpha_mode` (`MASK` con su umbral) y `KHR_texture_transform` como
`uv_transform` (las imágenes que van dentro de un `.glb` se copian a
`<archivo>_texturas/`, junto al modelo, una vez cada una). De un `.mtl` llegan
`map_Kd`, `norm` o `map_Bump` (como mapa de normales, como lo escriben Blender y
ModelEasy; uno gris es de alturas y se salta), `map_Pr` y `map_Pm` (juntos en
`metal_rough_map`) y `map_Ke`. Si la escena ya tiene un material con
ese nombre, se usa ese cuando es igual; si no, se crea otro con sufijo
(`roble_2`), salvo con `"on_conflict": "reuse"`, que usa siempre el de la
escena. Las caras traen el sombreado de las normales del archivo (grupos de
suavizado donde las aristas son vivas y, por pieza, el ángulo que separa lo
suave de lo vivo; ver `shade`). Si el archivo cambia en disco, la malla se rehace (la interfaz lo
vigila como a la escena).

Un `.glb`/`.gltf` con piel trae también su esqueleto: cada articulación es un
hueso (con `roll`, los ejes de su nodo) del `skeleton` del objeto, con
`"weights": "imported"` (los pesos del archivo por nombre de hueso; los vértices
que añadan o muevan ops posteriores se reparten por calor desde los demás), y
sus animaciones pasan a la escena con `rotation_mode: quat` (las cúbicas,
muestreadas a 30 fps; los ángulos, sin saltos de una clave a otra; `loop` si lo
lleva en `extras` o el nombre acaba en `-loop`). La malla llega en la pose de
enlace; si el reposo de un nodo es otro, cada animación lo lleva en claves.
Las piezas sin piel bajo una articulación (un arma en la mano) van enteras con
ella, y con piel solo se juntan en polígonos las caras que se mueven igual
(uno que cruzara una articulación se doblaría). Las cámaras del archivo se
añaden a la escena. No se importan animaciones de nodos que no son huesos ni
texturas sobre `TEXCOORD_1`: la nota de la edición dice qué se ha quedado fuera.

Los morph targets del archivo llegan como formas clave: la op import tiene
`"morphs": {"sonrisa": 0.5}` (pesos de las formas del archivo; la malla sin él
es la base) y el objeto recibe una forma clave por cada una, que cambia ese
campo (`"params": [{"op": 0, "set": {"morphs": {"sonrisa": 1}}}]`), con el peso
por defecto del archivo como `weight`. Se llaman como en `extras.targetNames`
(lo que escriben Blender y ModelEasy; sin nombre, `<pieza>_forma_<n>`), las del
mismo nombre en varias mallas son una sola, y las animaciones de sus pesos van a
pistas `shapes` del objeto (en la misma animación que los huesos si se llaman
igual). Los vértices que coinciden pero se mueven distinto en alguna forma (dos
labios que se tocan) no se sueldan, y solo se juntan en polígonos las caras que
se mueven juntas.

### Biblioteca de assets

```json
{"name": "silla_roja", "position": [0.35, 0, 0.55], "rotation": [0, 180, 0], "ops": [
  {"op": "import", "path": "biblioteca/muebles.json", "object": "silla"},
  {"op": "material", "name": "tela_roja", "select": "cojin"}
]}
```
Cualquier escena sirve de biblioteca: `import` con una escena `.json` trae el
objeto `object` junto con sus hijos visibles, en su propio espacio (sin su
posición ni su giro en la biblioteca; sin `object`, todo lo visible en el
espacio del mundo). Cada objeto es una pieza etiquetada con su nombre y sus
caras conservan las etiquetas de sus ops (`asiento`, `top`…), así que se puede
seguir editando. Los materiales llegan completos (texturas procedurales o de
imagen incluidas; las rutas de las imágenes se reescriben para la escena que
importa) y, con el mismo nombre que uno de la escena, se usa el suyo si es igual
o se crea otro con sufijo (`on_conflict`, como arriba). Las formas clave llegan
como las de un glTF: la malla es la base, el objeto que importa recibe una
forma clave por cada una (las del mismo nombre en el objeto y sus hijos son una
sola) con su peso en reposo, y las pistas `shapes` de sus animaciones pasan a la
escena (las suaves, muestreadas). La copia
sigue al original: cambiar la biblioteca (o lo que ella importe) rehace la
malla, y la interfaz vigila también esos archivos. Solo se evalúa lo que
necesita el objeto (él, sus hijos y sus herramientas), así que un error en otro
objeto de la biblioteca no lo impide. Los ciclos (una escena que
se importa a sí misma, directa o indirectamente) dan error.

`library` (MCP y CLI) lista los assets de una carpeta y sus subcarpetas: los
objetos de la raíz visibles de cada escena y cada modelo, con medidas,
triángulos, piezas, materiales y la ruta que hay que poner en `path`; con
`preview` (o `-o` en la CLI) dibuja una miniatura de cada uno. La carpeta por
defecto del MCP es `MODELEASY_LIBRARY` o su raíz. En la interfaz, el menú
**+ → Biblioteca** ofrece los de la carpeta de la escena y los de
`MODELEASY_LIBRARY`, y el editor de la op tiene un desplegable con los objetos
de la escena elegida. Esqueletos, animaciones de objetos y huesos, `bake`, `lod`
y `collision` del original no se traen (van en el objeto que importa); cada
objeto trae su sombreado (su `smooth_angle` pasa a sus caras).

### Plugins

```json
{"name": "banco", "material": "roble", "ops": [
  {"op": "plugin", "name": "mesa", "params": {"ancho": 1.4, "fondo": 0.32, "alto": 0.45}},
  {"op": "material", "name": "nogal", "select": "pata"}
]}
```
Un plugin es un manifiesto JSON, `<nombre>.json` o `<nombre>/plugin.json`, en
la carpeta `plugins` de la escena o en las del usuario (`MODELEASY_PLUGINS`,
varias separadas como en `PATH`, y `~/.config/modeleasy/plugins`); gana el
primero que se encuentra en ese orden. Declara sus parámetros (`default` da el
tipo: un entero pide enteros; sin él, es obligatorio; `doc`, `min`, `max`) y
hace una de dos cosas:

- **`ops`**: una lista de ops (una macro, como `examples/plugins/mesa.json`).
  Un texto `"$alto"` se cambia por el valor del parámetro (de cualquier tipo),
  `$alto` dentro de un texto por su texto (para campos y nombres; `$$` es un
  `$`), y un texto que empieza por `=` se calcula con el lenguaje de los campos
  (`"=$alto / 2"`, `"=vec(0, $alto - $grosor / 2, 0)"`). `$select` es la
  selección de la op. No puede llevar `import` ni ops que lean otros objetos;
  sí otros plugins (como mucho 8 uno dentro de otro).
- **`command`**: un programa (`["python3", "engranaje.py"]`, que corre en la
  carpeta del plugin) que lee de la entrada estándar `{"params": {...}}` y, con
  `"reads_mesh": true`, `"mesh": {"vertices": [[x, y, z]], "faces": [{"verts",
  "tags", "material", "uv", "color", "selected"}]}` (las caras con agujeros
  llegan partidas), y escribe `{"add": malla}` (se añade) o `{"mesh": malla}`
  (sustituye a la de antes). En las caras de la salida: `verts` en sentido
  antihorario visto desde fuera, `holes` (contornos interiores, al revés),
  `tags`, `material`, `uv` y `color` (RGB lineal) por esquina, y `from`: el
  índice de una cara recibida de la que hereda etiquetas, material y
  sombreado y, si tiene las mismas esquinas, UV, color y máscaras. Si el
  programa falla, su salida de errores va en el error de la op; `timeout`
  (30 s por defecto) lo corta. Como ejecuta código, solo se aceptan los de
  las carpetas del usuario: uno en la carpeta de una escena da error (cópialo
  si confías en él). `examples/programas/engranaje` es un engranaje de
  evolvente en Python (`MODELEASY_PLUGINS=examples/programas`).

La malla del plugin entra en la caché con la versión de sus archivos (el
manifiesto y, en su carpeta propia, todo lo de dentro; si no, los que nombra
`command`), así que cambiarlo rehace las mallas que lo usan, y la interfaz
los vigila como a los archivos importados. Se espera que un programa dé lo
mismo con la misma entrada y no escriba en su carpeta. `plugins` (CLI) y
`op_doc plugin` (MCP) los listan con sus parámetros; en la interfaz salen al
final del menú **+ Añadir operación** y el editor de la op tiene un control
por parámetro.

### UVs, color por vértice y texturas

```json
{"op": "uv"}                                   // caja: cada cara desde el lado al que mira, 1 m por repetición
{"op": "uv", "mode": "cylinder", "fit": true}  // también plane y sphere, a lo largo de axis
{"op": "uv", "mode": "unwrap"}                 // islas sin solapes en [0, 1] (LSCM + empaquetado)
{"op": "paint", "color": "#2f6b35", "to": "#6fbf4a", "jitter": 0.2, "select": "copa"}
{"op": "ao", "distance": 0.5}                  // oclusión ambiental por vértice en el color
{"op": "ao", "distance": 0.4, "objects": ["suelo"]}   // también tapan otros objetos (donde estén)
{"op": "ao", "texture": true, "objects": ["suelo"]}   // por píxel, horneada sobre las UV
```
`ao` con `"texture": true` no toca el color por vértice: la oclusión se hornea
por píxel sobre las UV de la malla final (como un `bake` del propio objeto, que
completa si lo tiene) con su fuerza, sus `objects` y su `select`, y en el `.glb`
va como `occlusionTexture`.
Las UV y los colores van por esquina de cara: las operaciones que parten caras
(subdividir, cortar) los interpolan y las que recortan dentro del plano (inset,
bevel, booleanas) los recalculan, así que se conservan casi siempre; aun así, lo
natural es ponerlos al final. Las caras sin UV se exportan con una proyección de
caja de 1 m y `analyze` avisa. `unwrap` despliega las zonas de cuadriláteros en
rejilla (toros, laterales, mallas subdivididas) en rectángulos que no cruzan
aristas más vivas que `angle`; el resto de caras lo reparte en islas por ángulo
y las aplana con mapas conformes (LSCM). Todo se empaqueta con la misma
densidad de texel; `analyze` informa de islas, ocupación, solapes, deformación
y caras reflejadas.

Un material puede llevar una textura procedural (`checker`, `stripes`, `tiles`,
`bricks`, `noise`, `wood`, `dots`) que mezcla su color con `color2`, con relieve
opcional (mapa de normales) y variación entre piezas. Se hornea a PNG al
exportar (dentro del `.glb`, junto al `.obj`) y se ve en la interfaz y en las
vistas previas:

```json
{"name": "ladrillo", "color": "#9c4a32", "roughness": 0.9,
 "texture": {"pattern": "bricks", "color2": "#c9c2b5", "repeat": 3, "bump": 0.6, "variation": 0.4}}
```

Con `"pattern": "image"` la textura es un PNG o JPEG (ruta relativa a la carpeta
de la escena) teñido por el color del material (blanco = la imagen tal cual);
`bump` saca el relieve de su brillo. Se recarga si cambia en disco:

```json
{"name": "lienzo", "color": "#ffffff", "texture": {"pattern": "image", "image": "assets/paisaje.png"}}
```

Además de la textura, un material lleva los mapas de glTF, que siguen las UV
de las caras (sin `repeat`; con `uv_transform`) y van a la exportación tal cual:
`normal_map` (espacio tangente, verde = +v), `metal_rough_map` (rugosidad en el
verde y metálico en el azul, multiplican `roughness` y `metallic`),
`occlusion_map` (rojo) y `emissive_map` (multiplica `emissive`, blanco si no
hay). `alpha_mode` elige cómo cuenta el alfa (`opacity` por el de la imagen):
`opaque`, `blend` (vidrio; por defecto si `opacity` < 1) o `mask`, un recorte
con `alpha_cutoff` (hojas, rejas), que se ve en el visor, las vistas, el
trazado (también en las sombras) y los motores. `uv_transform` desplaza, escala y
gira las UV de todas sus texturas (va al `.glb` como `KHR_texture_transform`).
En el MCP, `set_material` con `maps`, `alpha_mode`, `alpha_cutoff` y
`uv_transform`; ejemplo en `examples/mapas.json`:

```json
{"name": "placa", "color": "#c8ccd2", "metallic": 1, "roughness": 1, "emissive": "#ffffff",
 "normal_map": "assets/placa_normal.png", "metal_rough_map": "assets/placa_mr.png",
 "occlusion_map": "assets/placa_ao.png", "emissive_map": "assets/placa_emisivo.png"},
{"name": "hoja", "color": "#ffffff", "texture": {"pattern": "image", "image": "assets/hoja.png"},
 "alpha_mode": "mask", "alpha_cutoff": 0.5},
{"name": "placa_girada", "color": "#b0884a", "normal_map": "assets/placa_normal.png",
 "uv_transform": {"offset": [0.1, 0.25], "scale": [2, 2], "rotation": 45}}
```

**Vidrio y agua.** `transmission` (0–1) deja pasar la luz refractada según `ior`
(1.5 vidrio, 1.33 agua, 2.42 diamante) y teñida por el color (usa blanco para
un vidrio claro); `attenuation_color` es el color que toma tras recorrer
`attenuation_distance` metros por dentro (vidrio verde, agua azulada) y
`thickness: 0` hace una pared fina que no dobla la luz (una ventana hecha con un
plano). El trazado (`quality` draft o final) refracta de verdad con la malla
(dale `smooth_angle` a las piezas curvas o cada faceta será un prisma); las
sombras del vidrio dejan pasar la luz recta y teñida, sin cáusticas. El visor y
las vistas rápidas lo muestran como transparente. Va al `.glb` como
`KHR_materials_transmission`, `KHR_materials_ior` y `KHR_materials_volume` (con
el grosor de los objetos que lo usan si no das `thickness`), que leen three.js
y Blender; Godot y glTFast (Unity) no los importan y `target` lo avisa. En el
MCP, `set_material` con `transmission`, `ior`, `thickness` y `attenuation:
{color, distance}`; ejemplo en `examples/vidrio.json`:

```json
{"name": "botella", "color": "#ffffff", "roughness": 0.02, "transmission": 1,
 "attenuation_color": "#3fae5a", "attenuation_distance": 0.12},
{"name": "ventana", "color": "#e8f4ff", "roughness": 0, "transmission": 1, "thickness": 0}
```

`export --palette` (o `palette` en la herramienta MCP) lleva el color de cada
cara sin textura (material × color por vértice) a una textura de paleta y junta
esos materiales en uno por tipo de superficie: el formato habitual del low-poly
para motores que ignoran el color por vértice (Unity).

### Simplificación y niveles de detalle

```json
{"op": "simplify", "ratio": 0.25}          // quedan la cuarta parte de los triángulos
{"op": "simplify", "triangles": 2000}      // o un número fijo
{"op": "simplify", "error": 0.002}         // lo que se pueda sin apartarse más de 2 mm
{"op": "simplify", "ratio": 0.25, "attributes": 0}   // solo la forma, sin mirar UV ni color
```
Colapsa aristas con cuádricas de error sin deformar los bordes abiertos ni las
costuras de UV, color, material o etiquetas, y lo que queda plano vuelve a ser
un polígono. El vértice que queda va al punto de menos error (cerca de la
arista; en una costura o un borde, a lo largo de ella). La UV y el color por
vértice también cuentan (cuádricas de atributos): los triángulos se quedan
donde cambia la pintura o se estira la textura, y cada esquina toma el valor
que mejor la reproduce. `attributes` es su peso frente a la forma (1 por
defecto: la UV se mide en los metros de superficie que cubre; 0 = solo la
forma). Los vértices donde se cruzan o acaban costuras se deslizan a un vecino
cuando su UV sigue siendo exacta. Admite `select`.

El campo `lod` de un objeto genera niveles de detalle para juegos y un
presupuesto de triángulos:

```json
{"name": "tonel", "lod": {"levels": [0.5, 0.2], "budget": 1500}, "ops": [...]}
```
`levels` es la fracción de triángulos de LOD1, LOD2… (por defecto 0.5, 0.25 y
0.125); `budget`, el máximo del objeto (`analyze` y las ediciones del MCP avisan
si se pasa). En `.glb` van con la extensión `MSFT_lod` (Babylon.js, three.js con
su plugin; el resto ve el LOD0) o, con `--lods nodes`, como hijos
`<objeto>_LOD0`, `_LOD1`…, la convención de nombres de los grupos de LOD de
Unity y Unreal, fácil de montar con un script de importación (Godot genera sus
propios LOD al importar, así que le basta el LOD0). `analyze` da los triángulos y el error de cada nivel, y
`render --lod N` (o el selector LOD de la interfaz) los muestra.

### Colisiones

```json
{"name": "arco", "collision": {"shape": "convex", "max_hulls": 6}, "ops": [...]}
```
`shape`: `box` (caja del objeto), `hull` (una envolvente convexa, por defecto),
`convex` (varias envolventes que siguen los huecos: parte cada pieza con planos
perpendiculares a los ejes del objeto, a los ejes principales de la pieza o a
sus caras más grandes, así que las piezas en diagonal se cortan igual de bien,
hasta que el aire dentro de cada envolvente baja de `concavity`, 3 % del
volumen, o se llega a `max_hulls`, 8) o `mesh` (la propia malla, para cuerpos
estáticos). Cada envolvente tiene como mucho `max_vertices` (32) y, si hay que
quitarle vértices, conserva su volumen. En `.glb` van como hijos del objeto con
`extras.collision` y los nombres que reconoce el motor (`--collision`):
`godot` (`<objeto>_colN-convcolonly` o `-colonly`, Godot crea los cuerpos al
importar), `unreal` (`UCX_`/`UBX_`), `plain` o `none`. `analyze` da cuántas
piezas y qué parte del volumen cubren; `render --show-collision` (o la casilla
Colisión de la interfaz) las dibuja en verde translúcido. LOD y colisiones solo
van en `.glb`.

### Pivote y motor de destino

`pivot` fija el origen con el que se exporta el objeto, el punto sobre el que el
motor lo coloca, gira y escala: `"base"` (centro de la cara inferior de su caja,
lo que se apoya en el suelo), `"center"`, `"top"` (lo que cuelga) o un punto
`[x, y, z]` de su malla. El objeto no se mueve: al exportar a `.glb`, la malla
(con sus LOD y colisiones) se desplaza y el nodo lo compensa, también para sus
hijos. Las instancias usan el del original y el gizmo de la interfaz gira desde él.

```json
{"name": "farola", "pivot": "base", "ops": [...]}
```

`--target godot|unity|unreal|threejs` (`target` en `analyze` y `export` del MCP)
avisa de lo que ese motor no admite o cambia al importar: nombres que renombra
(`caja.001` → `caja_001` en Godot, `caja001` en three.js) o que chocan, sufijos y
prefijos que interpreta (`-col`, `UCX_`), cizalla por girar un hijo bajo una
escala no uniforme (Unity, Unreal), escala no uniforme o negativa en las
colisiones de Godot, mallas abiertas (los motores no dibujan las caras traseras),
transparencias, el origen fuera de la malla (sugiere `pivot`), mallas de más de
65 535 vértices en Unity y texturas de más de 2048 px en la web. Al exportar,
elige además lo que mejor le va si no se indica: Godot sin LOD (hace los suyos),
Unity con LOD en nodos, colisiones `plain` y paleta si hay color por vértice,
Unreal con LOD en nodos, `UCX_` y el `.obj` en centímetros, y three.js con
`MSFT_lod`. Los índices del `.glb` son de 16 bits si caben.

### Cámaras y vueltas

`cameras` guarda encuadres con nombre en la escena:

```json
"cameras": [{"name": "presentacion", "position": [4.2, 2.4, 5.2], "target": [0, 0.7, 0], "fov": 35}]
```
`fov` es el campo de visión vertical en grados (40 por defecto) y `aspect` el
ancho entre el alto de la imagen (1 por defecto; `1.778` para 16:9): las vistas de
esa cámara, sus imágenes trazadas y su vuelta salen con esa proporción (`--size`
es el lado mayor) y el `.glb` la lleva como `aspectRatio`. Por MCP se crean
con `set_camera`; `render_views` (o `render --views`) acepta su nombre como vista,
y `turntable` da 8 vistas alrededor de la escena (`turntable:presentacion`, alrededor
del objetivo de esa cámara y desde su altura y distancia). `render -o vuelta.gif`
hace la vuelta animada (`--frames`, `--camera`); con `-o vuelta.apng`, un PNG
animado a todo color en vez de los 256 colores del GIF. En el `.glb` van como cámaras glTF
(Blender y three.js las leen), salvo con `--no-cameras` o un `--target` de motor de
juego. En la interfaz, la sección Cámaras del inspector de la escena guarda la vista
actual como cámara y mira por cualquiera de ellas (Ver); la ventana Render elige
la proporción de la imagen (1:1, 4:3, 3:2, 16:9 o 9:16).

### Iluminación de entorno (HDRI)

```json
"environment": {"preset": "sky", "rotation": 20, "background": true}
```
Un cielo que ilumina y se refleja en todo, en el visor y en las vistas previas:
`preset` es `studio` (estudio gris con tres focos suaves, por defecto), `sky` (día
con sol), `sunset` (atardecer) u `overcast` (nublado), o `image` una imagen
equirectangular `.hdr` (Radiance RGBE) o `.exr` (OpenEXR, de 16 o 32 bits y
cualquier compresión), relativa a la escena. `rotation` gira el cielo
(mueve el sol), `intensity` multiplica la luz y `background` lo pone de fondo. El
brillo se normaliza (la cara más iluminada de un blanco mate recibe 1), así que
cualquier imagen sale bien expuesta. El difuso va en armónicos esféricos y los
reflejos en mapas prefiltrados con GGX para seis rugosidades, todo calculado en la
CPU (~0,25 s, recordado). Por MCP, `set_environment`; en la interfaz, la sección
Entorno del inspector de la escena. Sin `environment`, la luz neutra de siempre.

La luz dominante del cielo (el sol de `sky` y `sunset`, el foco principal de
`studio` o lo que más destaque de una imagen) se separa del resto y hace sombras
en el visor y en las vistas previas: un mapa de sombras visto desde ella con
penumbra según su tamaño (PCSS: nítidas al sol, suaves con el foco del estudio),
oclusión ambiente en pantalla (SSAO) y un suelo en y = 0 (o lo más bajo de la
escena) que recoge las sombras sobre el fondo, como en las imágenes trazadas.
`set_environment` dice de dónde viene. Un cielo sin nada que destaque (`overcast`)
solo da oclusión. En el `.glb` va como luz direccional (`KHR_lights_punctual`,
con la irradiancia en las unidades del cielo normalizado, como la lee three.js),
salvo con un `--target` de motor de juego o al exportar un objeto suelto.

### Imágenes trazadas (path tracing)

`render --quality final` (o `draft`; `render_views` con `quality`) traza caminos
de luz en la CPU en vez de rasterizar: sombras, oclusión, luz rebotada entre
objetos, reflejos PBR (Lambert + GGX, como glTF), transparencia por cobertura,
el entorno como luz (con muestreo de importancia: el sol de `sky` da sombras
nítidas) y los materiales emisivos como lámparas. El suelo (y = 0, o lo más
bajo de la escena) solo recoge sombras sobre el fondo, que en las vistas
trazadas es un estudio gris claro (o el cielo con `background`). Sin
`environment`, ilumina el estudio.

`draft` son 16 muestras por píxel (~0,5 s a 400 px) y `final` 128 (unos
segundos); `--samples N` elige otra cantidad, `--time S` para antes con las que
lleve y `--no-denoise` deja el ruido. Las muestras se acumulan por pasadas y un
filtro à-trous guiado por normales, posición y varianza (como SVGF) quita el
ruido que queda. Vale para cualquier vista menos `uv` y `bake` (sin alambre ni
rejilla) y para el `.gif` de la vuelta. Por MCP, `render_views` traza como mucho
un minuto por llamada. En la interfaz, el botón Render de la barra abre una
ventana que traza la vista del visor mientras se ve cómo se limpia, y la guarda
como `<escena>-render.png` junto a la escena.

### Esqueletos y animación

Un objeto con `skeleton` deforma su malla con huesos; los pesos de cada vértice
se calculan solos:

```json
{"name": "personaje", "ops": [...],
 "skeleton": {"bones": [
   {"name": "cadera", "head": [0, 0.86, 0], "tail": [0, 1.0, 0]},
   {"name": "muslo.L", "parent": "cadera", "head": [0.09, 0.88, 0], "tail": [0.09, 0.48, 0]}]}}
```

- Cada hueso va de `head` (la articulación) a `tail`, en el espacio de la malla,
  y **no está girado en reposo**: sus ejes son los del objeto. Ponlos dentro de la
  malla. `deform: false` para huesos de control (una raíz) que no mueven vértices.
- `roll` (grados) gira el hueso sobre su eje y le da ejes propios, como en
  Blender (+Y hacia la punta): la rotación y la escala de sus claves van en
  ellos y en el `.glb` el nodo es exactamente el hueso (también con escala no
  uniforme animada).
- `twist_segments` (2 a 8) divide un hueso en otros tantos huesos intermedios
  (`antebrazo.twist1…N`, hijos suyos) que reparten el giro sobre su eje: el
  primero no gira respecto al padre y el último gira como el hijo que empieza
  en su punta (la mano) más el giro propio del hueso. Así, al girar la muñeca
  o retorcer el antebrazo, la malla no se estrangula («efecto caramelo» del
  skinning lineal). El peso del hueso se reparte entre sus segmentos según la
  posición a lo largo de él; en el `.glb` son huesos normales con su giro
  horneado en claves (los motores no necesitan nada especial). Las claves, las
  restricciones y los objetos pegados siguen usando el hueso original. Ejemplo:
  `examples/muneca.json` (el mismo giro sin y con segmentos).
- `weights`: `heat` (por defecto) difunde el peso por la superficie desde los
  huesos que ve cada vértice, como los «pesos automáticos» de Blender: las
  articulaciones se doblan con suavidad y un brazo pegado al cuerpo no se lleva el
  costado. `rigid` da cada pieza suelta entera a un hueso (máquinas, robots).
  `voxel` difunde el calor por el volumen (vóxeles de 1/160 del lado mayor)
  desde el hueso más cercano por dentro: para piezas que se atraviesan (ropa
  sobre el cuerpo, una pieza metida en otra), cuyos vértices tapados `heat`
  solo rellena con los vecinos. Los pesos dependen solo de la posición, así
  que dos piezas superpuestas se mueven igual; las que solo se acercan a menos
  de medio vóxel se unen (`analyze` da el tamaño) y `assign` fija sus caras
  sin suavizar alrededor.
  `imported` usa los del archivo de la op `import` (ver «Importar modelos»).
  `assign: [{"bone": ..., "select": ...}]` fija a un hueso las caras de una selección.
- Cada vértice lleva hasta 4 huesos. `analyze` cuenta los vértices de cada hueso y
  avisa de los huesos sin vértices o fuera de la malla.
- `bone` en otro objeto (hijo del que tiene el esqueleto) lo pega a un hueso: un
  sombrero a la cabeza, una espada a la mano. Su posición sigue siendo la de
  siempre respecto al padre.
- `constraints` es la pila de restricciones del esqueleto: se aplican en
  orden después de las claves y cada una gira un hueso (`bone`) con un peso
  (`weight`, de 0 a 1). El peso se anima en la pista del objeto con
  `"constraints": {"pierna.L": [[0, 1], [1, 0]]}` (0 la apaga; el nombre es
  su `name` o, sin él, el de su hueso). Tres tipos:
  - `ik` (cinemática inversa): `{"type": "ik", "bone": "pierna.L", "target":
    "pie_ik.L", "pole": "rodilla.L"}` gira `pierna.L` y su padre (`chain`, 2
    por defecto) para que la punta de `pierna.L` llegue a la cabeza de
    `pie_ik.L`, doblándose hacia `rodilla.L` (sin `pole`, hacia donde ya se
    dobla; recta, hacia delante). Con dos huesos la solución es exacta; con
    más, FABRIK; con uno, el hueso apunta al objetivo. El objetivo y el pole
    son huesos `deform: false` fuera de la cadena (de la raíz o de la cadera)
    y se animan con claves; colgar el pie del objetivo lo deja plano en el
    suelo. En reposo pon el objetivo en la punta (`analyze` avisa si no).
  - `look_at`: el hueso gira lo justo para que su punta (o `axis`, una
    dirección del hueso en reposo: la cara de una cabeza, `[0, 0, 1]`) apunte
    a otro hueso (`target`) o a otro objeto de la escena (`object`, que no
    puede colgar de este).
  - `copy_rotation`: el hueso gira como `from`, en `space` `local` (lo que
    gira `from` desde su reposo) o `world` (su orientación final), solo en
    los ejes `axes` (`"xyz"`) y sumado al suyo con `add`.

  `limits` en un hueso (`{"min": [x, y, z], "max": [...]}`, grados en los
  ejes de sus claves) lo deja girar solo entre ellos: claves, IK y
  restricciones (una rodilla: solo X). La IK los tiene en cuenta y, si no
  llega, se queda lo más cerca que puede. El `.glb` lleva los giros de los
  huesos que mueven las restricciones horneados en claves (los motores no
  necesitan nada). En la interfaz, el gizmo sobre un hueso de una cadena IK
  activa mueve su objetivo, y la línea de tiempo enseña los pesos del objeto
  (o del hueso) seleccionado: cambiarlos pone una clave. Las escenas con el
  campo `ik` de antes se leen como restricciones `ik` al principio de la
  pila. Ejemplo: `examples/agacharse.json` (la cadera baja, los pies no se
  mueven y la cabeza sigue a una pelota dentro de sus límites).
- Un objeto con esqueleto se puede instanciar (`instance_of`): la copia comparte
  malla, huesos y pesos, y se anima con sus propias pistas (`"object": "copia"`),
  así que varios personajes iguales no repiten el cálculo de pesos ni la malla del
  `.glb`.

Las animaciones van en la escena:

```json
"animations": [{"name": "andar", "loop": true, "tracks": [
  {"object": "personaje", "bone": "muslo.L", "interpolation": "smooth",
   "rotation": [[0, [-28, 0, 0]], [0.5, [24, 0, 0]], [1, [-28, 0, 0]]]},
  {"object": "puerta", "rotation": [[0, [0, 0, 0]], [1.5, [0, 90, 0]]]}]}]
```

Una pista anima un objeto o uno de sus huesos con claves `[segundos, [x, y, z]]`
de `position`, `rotation` (grados, X→Y→Z: pueden dar varias vueltas) y `scale`.
En un objeto, los valores sustituyen a su transformación; en un hueso se suman al
reposo (desplazamiento, giro sobre su cabeza y escala). `interpolation` es
`linear`, `step` o `smooth` (curva que frena en las claves sin pasarse; con
`loop` y la misma clave al principio y al final, el bucle no tiene saltos).
Con `"rotation_mode": "quat"` las claves de rotación (aún en grados) se
interpolan por el camino más corto (slerp), sin las vueltas raras de Euler, y
en el `.glb` van tal cual si son `linear`, sin muestrear.

Por MCP: `skeleton` y `bone` en `add_object`/`update_object`, `set_animation`
para las pistas y `render_views` con `animation`, `times` (segundos) y `bones`
para ver las poses, todas con el mismo encuadre. En la CLI, `render --anim
andar --at 0,0.25 --bones` y `-o andar.gif --anim andar --fps 15`. El `.glb` lleva
los huesos como nodos (bajo el del objeto, y la malla en `<objeto>_malla`, en
la raíz, porque glTF ignora los padres de una malla con skin;
cada nodo en la cabeza de su hueso y girado para que su +Y apunte a la punta,
como los exporta Blender, que así los dibuja donde están),
`JOINTS_0`/`WEIGHTS_0`, el skin y las animaciones (las curvas suaves y los giros en
Euler se muestrean a 30 fps y se quedan las muestras necesarias); con `--target godot`, las
de `loop` se llaman `<nombre>-loop` para que Godot las importe en bucle.

### Formas clave (morph targets)

`shape_keys` en un objeto guarda variantes de su malla que se mezclan con pesos:
expresiones, una boca que se abre, un músculo que se hincha. Cada forma se
describe con ops, como el resto del modelo:

```json
{"name": "cabeza", "ops": [
   {"op": "sphere", "radius": 0.5, "center": [0, 0.5, 0]},
   {"op": "scale", "factor": [1, 1, 1], "pivot": [0, 0, 0]}],
 "shape_keys": [
   {"name": "estirar", "params": [{"op": 1, "set": {"factor": [0.88, 1.25, 0.88]}}]},
   {"name": "boca", "weight": 0.2, "ops": [
     {"op": "translate", "offset": [0, -0.1, 0], "select": {"material": "boca"}, "falloff": 0.15}]}]}
```

- `params` cambia campos de las ops del objeto (`op` es su índice; `edit_ops`
  y la interfaz lo mantienen al insertar, borrar o mover ops) y `ops` añade
  ediciones al final. La forma tiene que conservar los vértices y las caras:
  solo los mueve (una que cambia la topología se rechaza con un error). Una
  forma con `params` se rehace desde la primera op que cambia (las anteriores
  salen de la caché de evaluación).
- `falloff` (metros) en `translate`, `rotate` y `scale` hace una edición
  proporcional: lo que está a esa distancia de la selección se mueve en parte,
  con una caída suave. Sirve también fuera de las formas clave.
- `weight` es el peso en reposo (0 por defecto): la escena se ve con él. Las
  pistas lo animan con `"shapes": {"boca": [[0, 0], [0.3, 1]]}` (claves
  `[segundos, peso]`, con la `interpolation` de la pista); `render_views` con
  `animation` muestra las poses.
- Los huesos pesan la malla sin formas, y en la pose las formas van antes que
  los huesos (como en glTF). Las instancias comparten las formas y las animan
  con sus propias pistas.
- En el `.glb` son morph targets (`POSITION` y `NORMAL`) con `mesh.weights` y
  sus nombres en `extras.targetNames` (los que leen Blender, Godot y three.js);
  las pistas van como canales `weights` (las suaves, muestreadas). Los LOD
  llevan las formas llevadas a su malla simplificada.
- Las de un `.glb`/`.gltf` o de un asset de la biblioteca importado llegan
  solas (ver la op import): cambian el campo `morphs` de la op y las ops que
  siguen se aplican también a ellas.

`analyze` dice cuánto se mueve como mucho un vértice en cada forma y avisa de
las que no mueven nada. En la interfaz, la sección «Formas clave» del inspector
tiene el peso en un deslizador, sus ediciones y sus cambios de parámetros.

### Horneado a textura

`bake` en un objeto (no es una op: actúa sobre su malla final) pasa a texturas
sobre sus UV el detalle de otros objetos, para juegos: una malla de pocos
polígonos con el aspecto de una de muchos. Necesita UV sin solapes (termina sus
ops con `{"op": "uv", "mode": "unwrap"}`):

```json
{"name": "caja", "bake": {"from": ["caja_alta"], "maps": ["normal", "ao", "color"], "size": 1024},
 "ops": [{"op": "cube", "size": [0.8, 0.6, 0.6], "center": [0, 0.3, 0]}, {"op": "uv", "mode": "unwrap"}]}
```

- `from`: objetos de alto detalle en el mismo sitio (suelen ir con
  `"visible": false`). Desde una «jaula» a `distance` por fuera de la malla baja
  se lanzan rayos hacia dentro (4 por píxel, que se promedian: bordes sin
  dientes) y se copia lo que encuentran.
- `maps`: `normal` (espacio tangente MikkTSpace, verde = +v como en glTF), `ao`
  (oclusión de la superficie alta) y `color` (material, textura y color por
  vértice). Sin `from` se hornea el propio objeto (`ao` y `color`): la oclusión
  por píxel en vez de por vértice.
- `size` (potencia de 2, 1024 por defecto), `distance` y `ao_distance` (metros;
  automáticos) y `samples` (rayos de oclusión por píxel, 32).
- `cage`: de dónde salen los rayos. Sin ella, a `distance` por la normal
  interpolada de cada cara (en una malla baja facetada, las caras de una
  arista dura miran a sitios distintos). `"smooth"` infla la malla por la
  normal media de cada vértice, a `distance` de todas sus caras: las caras
  vecinas comparten la jaula y no quedan huecos en las aristas, a cambio de
  rayos inclinados cerca de ellas. O el nombre de un objeto oculto con la misma
  topología (una instancia escalada o la misma malla retocada): los rayos van
  de él a la malla baja y siguen `distance` más allá.
- `match`: grupos que se hornean por separado, para piezas que están cerca
  (sin tener que separarlas): las caras de la malla baja con la etiqueta `rueda`
  solo ven las caras de `from` con esa etiqueta o el objeto que se llama
  `rueda`; las que no tienen ningún grupo ven lo que no está en ningún grupo.
  La oclusión también va por grupos.

```json
"bake": {"from": ["cuerpo", "rueda"], "cage": "smooth", "match": ["rueda"]}
```

Los mapas no se guardan en la escena: se calculan al exportar (`.glb` lleva
`normalTexture` y `occlusionTexture`; `.obj`, `map_Bump` y la oclusión multiplicada
en `map_Kd`), en las
vistas previas y en la interfaz, y se recuerdan mientras no cambie nada; los de
tamaño completo (exportaciones) se guardan además en `~/.cache/modeleasy/bake`
(los 8 más recientes; `MODELEASY_BAKE_CACHE` cambia la carpeta o, con `off`, lo
desactiva), así que exportar otra vez no rehornea. `analyze`
resume el horneado (cobertura y píxeles sin superficie, con la distancia que
falta). `modeleasy bake` escribe los PNG.

## Servidor MCP

El archivo `.mcp.json` de este repositorio registra el servidor en Claude Code
al abrir esta carpeta. Para usarlo desde cualquier carpeta:

```sh
claude mcp add --scope user modeleasy -- "$PWD/target/release/modeleasy-mcp"
```

Herramientas: `create_scene`, `get_scene`, `set_material`, `set_camera`, `set_environment`,
`set_animation`, `add_object`, `update_object`, `remove_object`, `edit_ops`, `op_doc`,
`library`, `analyze`, `render_views` y `export`.
Cada edición evalúa la escena entera y **solo se guarda si es válida**. Los
errores indican la operación que falla y qué etiquetas existen.

**Caché de evaluación.** Servidor, interfaz y CLI guardan en memoria las mallas
intermedias de cada objeto con una clave por prefijo de ops (las ops, las
herramientas de `boolean`/`ao` con su posición y la versión de los archivos
importados): cambiar la op k de un objeto rehace solo desde ella, y lo que no
cambia entre dos herramientas MCP no se vuelve a calcular. Ocupa como mucho
`MODELEASY_CACHE_MB` (256 por defecto; 0 la apaga).

## Hoja de ruta

Ver [docs/ROADMAP.md](docs/ROADMAP.md).
