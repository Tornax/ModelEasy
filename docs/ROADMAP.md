# Hoja de ruta

## Estado actual
**2026-11-25.** Última tarea: arreglos del rig que encontró Cubeshot. La IK de
una cadena recta dobla hacia el pole en reposo o hacia `bend` (antes retorcía
la cadena desde +Z); el `roll` de un hueso importado se conserva (las pistas
de los clips pasan a sus ejes); docs de `target`, `copy_rotation` world y
claves de posición de huesos corregidas.

**Siguiente:** Pendiente ya no tiene tareas abiertas: hay que decidir con el
usuario la próxima fase (p. ej. vista previa de valores en los nodos).

## Hecho
- **Fase 0, cimientos:** escena JSON v1, malla de n-gonos con etiquetas y
  materiales, evaluación determinista, jerarquía e instancias, tests de invariantes.
- **Fase 1, MVP desde Claude:** primitivas, ediciones, selección, vistas
  previas, análisis, exportación `.glb`/`.obj`/`.stl`, CLI y MCP.
- **Fase 2, interfaz:** visor PBR, inspector editable, deshacer, gizmos,
  evaluación en segundo plano.
- **Fase 3, modelado:** booleanas (manifold-rust), bisel, pliegues, curvas,
  sweep, loft, autointersecciones.
- **Fase 4, materiales y UV:** LSCM y proyecciones, color por vértice, paletas,
  texturas procedurales, `ao`, `bake`.
- **Fase 5, juegos:** LOD con cuádricas, colisiones, `pivot`, `target` por motor.
- **Fase 6, renders:** cámaras, vueltas en GIF/APNG, HDRI, path tracer.
- **Fase 7, animación:** esqueletos con pesos por calor, claves, skin y
  animaciones en el `.glb`.
- **Fase 8 (parte):** `import` de glTF/OBJ/STL y biblioteca de assets (escenas
  `.json`, `library`).
- **Fase 9.0–9.3:** `op_doc`; `roll`, `export` con `object`, tapas en
  `boolean`, `corner_radius`, `on_conflict`; mapas PBR completos e `import` de
  materiales, esqueletos, animaciones, cámaras y morph targets; formas clave,
  IK, `twist_segments`, `rotation_mode: quat`, claves en la interfaz, `bake`
  con `cage`/`match` y caché en disco.
- **Fase 9.4 (parte):** `unwrap` en rejilla, `simplify` con posición óptima y
  cuádricas de atributos, `bevel` exacto, `apply_scale`, `boolean` con
  `max_aspect`, `convex` con planos de aristas cóncavas y cortes por adelantado, `heat`
  entre piezas que se tocan, pesos `voxel`, formas clave en el `import` de escenas.
- **Fase 9.5 (parte):** vidrio (`transmission`, `ior`, volumen) en el trazado y
  en el `.glb`; sombras de la luz dominante del entorno, SSAO y suelo en vistas
  rápidas y visor, y el sol en el `.glb`; el suelo del trazado, difuso en los
  rebotes y con la luz rebotada de los objetos; filtro guiado por la sombra
  del sol y entorno sin puntos sueltos.
- **Fase 8, plugins:** op `plugin` con macros de ops (`$parámetros`, `"=expr"`)
  y programas externos desde las carpetas del usuario; `plugins` en la CLI,
  `op_doc plugin` y editor por parámetro en la interfaz.
- **Fase 8, campos:** expresiones por punto (`modeleasy_core::field`: ruido
  Perlin, fbm, Voronoi, máscaras) en `displace`, `scatter`, `mask`, `paint` y
  `select`; las copias de `scatter`, instancias en el `.glb`.
- **Fase 9.5, motores:** `tests/motores.rs` importa los ejemplos en
  gltf-validator, three.js y Godot (`sh crates/modeleasy-io/tests/motores/instalar.sh`
  y `MODELEASY_ENGINES=~/.cache/modeleasy-engines cargo test -p modeleasy-io --test motores`).
- **Fase 10 a):** caché de mallas por prefijo de ops (en memoria, para todo el
  proceso) e `import` de escenas que evalúa solo lo que necesita su objeto.
- **Fase 10 b):** sombreado por cara (ángulo y grupos de suavizado) con la op
  `shade`, en el `import` de archivos y en la biblioteca.
- **Fase 10 c):** caras con agujeros en `boolean`, `bisect` e `import`; fuera
  `max_aspect` y el refinado (se ignora al cargar escenas viejas).
- **Fase 10 d):** esqueleto derivado de la op `import`, pistas `clip`, piezas
  rígidas animadas de glTF y rig de la biblioteca.
- **Fase 10 e):** pila de restricciones (`ik`, `look_at`, `copy_rotation`) con
  pesos animables, límites de giro por hueso y gizmo que mueve el objetivo IK.
- **Fase 10 f):** ediciones a mano sobre la superficie (no por índice): op y
  formas clave esculpidas, pesos pintados y jaula de `bake` retocada, con
  pincel en la interfaz y por MCP (`brush`), y vista de pesos.
- **Fase 10 g), arreglos sueltos:** `normal_scale`, `occlusion_strength` y
  `map_transforms` (también al importar glTF), tangentes en los morph targets,
  hasta 8 huesos por vértice (JOINTS_1), `twist_segments` de más de media
  vuelta, volúmenes de vidrio anidados, `render_views save` (.gif/.apng),
  sombras del visor en cascadas ajustadas a la cámara, rejillas partidas de
  antemano en `unwrap` y `convex` que corta de más y junta.
- **Fase 10 h):** máscaras por vértice (op `mask`) que leen selecciones,
  transformaciones, `smooth`, `assign` del esqueleto, `.glb` y vistas.
- **Fase 8, máscaras pintadas:** `mask` con `paint` (pincel de la interfaz y
  `brush` `edit: mask`) y vista de máscaras en el visor.
- **Fase 8, campos como nodos:** ventana de nodos de cada campo en la
  interfaz (`field_nodes.rs`) sobre `field::Tree`.
- **Escritorio:** lanzador e icono (`scripts/install.sh`), «Abrir…» y última
  escena en la interfaz.
- **Rig:** `bend` y pole en reposo para cadenas IK rectas, `roll` propio en
  huesos importados.

## Pendiente

**Fase 10, reestructuración contra las limitaciones**
- Sin arreglo (formato o matemáticas): 256 colores del GIF, una sola luz y
  skinning lineal en glTF, gizmos bajo escala no uniforme (cizalla), `Ni` en
  `.obj`. Caros aunque posibles: cáusticas (otro algoritmo de trazado) y un
  filtro de ruido mucho mejor sin librerías en C.

## Decisiones que no conviene repetir
- Filtro del trazado: inflar la varianza en cada pasada (por la correlación
  entre vecinos), recortar valores atípicos antes de filtrar o tomar normal y
  plano de lo que se ve a través del vidrio no mejoraba (más borroso o más
  ruido); sí la visibilidad del sol como guía y solo el albedo de detrás.
- Vidrio con volumen: si la luz directa solo llega por los caminos refractados
  (lo exacto), sus sombras salen negras (las cáusticas del sol no se encuentran
  muestreando la BSDF); y contar los cruces como rebotes dejaba negra el agua
  de un vaso con 6 rebotes.
- Pesos `voxel`: sembrar cada hueso en todos los grupos del volumen (en los
  más cercanos a él) da el costado del torso al brazo que tiene al lado. Y si
  el volumen fuera solo celdas, se unirían las piezas que se acercan a menos de
  un vóxel; por eso los vóxeles de superficie fuera de toda pieza cerrada se
  parten en un nodo por pieza.
- Puentes de `heat` entre piezas: unir donde los dos lados ven algún hueso en
  común conecta demasiado (desde fuera se ven casi todos) y estiraba el
  tobillo del pantalón hacia el zapato; hay que exigir el mismo hueso más
  cercano.
- Dependencias en Rust puro: no hay cmake en esta máquina (manifold-rust, LSCM
  propio en vez de xatlas, crate `exr`). El diálogo «Abrir…» usa `rfd` solo con
  `xdg-portal` (carga libdbus al ejecutar, sin gtk); no asociar el `.desktop` a
  `application/json`: sin otra aplicación GNOME lo hace la de todos los JSON.
- Caras agujereadas de `boolean`: refinarlas (`max_aspect`, Ruppert) para que
  no salieran polígonos alargados obligaba a partir el borde y meter vértices
  alineados en las caras vecinas; se quitó al guardar los agujeros en la cara.
- `sweep`: `corner_radius` es 0 por defecto porque un radio automático no evita
  los pliegues (el arco necesita el mismo sitio que el inglete).
- `unwrap`: girar las islas 45° al empaquetar se midió y no mejoraba nada.
- `simplify`: la ganancia de los atributos viene de llevar cada cuña a su valor
  óptimo (interpolar no mejoraba el color). En bordes y costuras la posición la
  decide solo la forma: con atributos se deslizaban las esquinas de un plano.
  Donde se juntan tres islas UV no se mueve (habría que extrapolar la UV).
- `import` con piel: la malla llega en la pose de enlace, no en el reposo de los
  nodos (deformar al reposo y volver a deformar al animar no es una sola mezcla).
- `import` de morph targets: no se guardan desplazamientos en la escena; cada
  forma clave cambia el peso `morphs` de la op y el archivo sigue siendo la fuente.
- Con pesos de piel, `merge` solo junta polígonos de más de 4 lados donde los
  vértices pesan igual (los que cruzaban una articulación se doblaban).
- `copy_rotation` `world` copia el giro desde el reposo, no los ejes del
  hueso: igualar ejes haría que una mano con `roll` (todas las importadas lo
  llevan) apuntase a donde apunta un control sin él.
- `bake` con jaula `smooth` inclina los rayos hasta 45° en las aristas duras:
  `examples/horneado.json` va sin jaula a propósito.

## Limitaciones conocidas
- La caché de evaluación vive en memoria (por proceso, hasta
  `MODELEASY_CACHE_MB`); los pesos de los esqueletos y las formas clave hechas
  solo con `ops` no pasan por ella (se reutilizan con la evaluación anterior).
- `boolean` opera piezas cerradas; una abierta de fuera de la selección se tapa
  por sus bordes y se opera como el sólido que encierra (bien para un modelo
  con un agujero; en una lámina sin grosor, como una caja sin tapa, el corte
  deja las paredes del agujero cruzando el interior: usa antes `solidify`).
  Las que no encierran volumen (un plano) se quedan como están, y la
  herramienta tiene que ser cerrada. Con `object`, el corte depende de dónde
  estén los dos objetos y las caras de la herramienta traen sus etiquetas. Una
  cara que queda con agujeros sigue siendo una, con contornos interiores
  (también la tapa de `bisect` de un tubo y los polígonos del `import`); las
  ops que no los entienden (`inset`, `bevel`, `subdivide`, `bisect`,
  `simplify`, `uv` `unwrap`, `mirror` al cortar, `collision`) la parten antes
  en polígonos convexos sin vértices nuevos, así que después ya son varias caras.
- `bevel`: un punto que se desliza por una arista sin biselar entre dos caras
  que piden distancias distintas queda en la media, y ahí el ancho es
  aproximado (lo mismo hace Blender). Donde dos aristas biseladas con ángulos
  distintos se juntan a inglete, comparten un perfil, el de la primera.
- `sweep` con esquinas más cerradas que el perfil se rehace por piezas unidas
  (la esquina queda achaflanada; con perfiles no convexos tarda más, ~1 s);
  `corner_radius` redondea las esquinas que tienen sitio.
- `ao` es por vértice (las caras grandes necesitan más vértices); para
  oclusión por píxel, `"texture": true` (o `bake` sin `from`), que necesita UV
  y se calcula sobre la malla final (solo una op ao con texture por objeto).
- `bake` lanza 4 rayos por píxel desde la jaula (por defecto, a lo largo de la
  normal interpolada): con `distance` demasiado grande, piezas cercanas de
  `from` pueden proyectarse donde no tocan (para eso, `match`); los píxeles que
  no encuentran nada se avisan en `analyze` y en la vista `bake`. La jaula
  `smooth` inclina los rayos cerca de las aristas duras y limita su
  alargamiento en aristas muy cerradas (×4); `cage_offsets` la retoca a mano
  (no con una jaula objeto, que se hace con ops). El primer horneado
  de cada versión tarda (≈0.5 s por objeto a 1024 px); la caché en disco
  guarda solo los 8 más recientes.
- La descomposición `convex` corta solo por planos (los de las aristas
  cóncavas y los perpendiculares a los ejes del objeto, a los principales y a
  las caras grandes), de forma voraz y mirando como mucho tres cortes
  adelante, hasta el doble de `max_hulls`; después junta los trozos que menos
  aire añaden. Formas curvas muy cóncavas pueden necesitar más `max_hulls`
  que una descomposición óptima (taza de pared fina con 8: 143 % del volumen;
  con 16 para en 12 piezas y 125 %, porque cada una ya cabe en `concavity`).
- `simplify`: en una costura o un borde, el vértice solo va a lo largo de la
  arista; donde se juntan tres o más islas UV no se mueve, así que una malla
  con muchas islas pequeñas no baja tanto (esfera desplegada de 3968
  triángulos: hasta 58; analyze lo avisa en los LOD). La escala del color (una
  décima de la diagonal por unidad) es fija; `attributes` la sube o baja junto
  con la de la UV. Los pesos de un LOD con huesos se interpolan del punto más
  cercano de la malla en reposo.
- `unwrap` despliega las rejillas de cuadriláteros en rectángulos con el ancho
  medio de cada columna y fila (deformación media hasta 1.15 por isla); lo
  demás se reparte por ángulo de normales y se aplana con LSCM, en islas curvas
  que empaquetan peor (cilindro 69 %, esfera 78 %, toro 87 %, cubo 75 %). Los
  trozos de una rejilla miden al menos su alto (un cuadrado no se parte), y
  los márgenes pesan en mallas de muchas islas pequeñas (480 islas: 52 %).
- Los gizmos de girar y escalar bajo un padre con escala no uniforme son
  aproximados (la rotación no se puede representar exacta).
- `.obj` y `.stl` van en coordenadas del mundo (sin pivote) salvo con `export`
  `object`, que saca un objeto suelto con el origen en su pivote. Ahí las
  claves de posición y giro del propio objeto siguen siendo las de la escena.
- Los avisos de `target` se basan en el comportamiento documentado de cada
  importador (Godot 4, glTFast/Unity, Interchange/Unreal 5, GLTFLoader); no
  importan el archivo en el motor (los tests opcionales de `motores.rs` sí
  pasan los ejemplos por Godot y three.js, no por Unity ni Unreal).
- Los mapas de un material siguen las UV de las caras sin `repeat`. Los que
  llevan su propia transformación (`map_transforms`) se hornean en la
  cuadrícula del material: exacto si las UV caben en [0, 1] o si la relación
  entre las dos transformaciones se repite (escalas enteras, giros de 90°); si
  no, hay un salto en las costuras de la repetición. El `.glb` lleva los mapas
  así horneados, con la transformación del material (igual `normal_scale` y
  `occlusion_strength`, ya aplicadas). El visor hornea cada material a 512 px;
  el trazado calcula su propia oclusión (no usa `occlusion_map`).
- El GIF de la vuelta tiene 256 colores (el `.apng` va a todo color).
- Las sombras de las vistas rápidas y del visor son solo las de la luz
  dominante del entorno (lo que pasa de una décima del pico y de cuatro veces
  la media a menos de 30° de él; el resto del cielo solo da SSAO, que no ve lo
  que queda fuera de la pantalla), las hace lo opaco y lo recortado (no lo
  transparente ni el vidrio). En las vistas rápidas, el mapa de 2048 px
  abarca toda la escena, así que en escenas muy grandes los detalles pequeños
  pierden su sombra; el visor usa dos capas más ajustadas a lo que ve la
  cámara (cerca y a media distancia) y solo lo lejano la pierde. Sin
  entorno no hay sombras ni oclusión (la luz neutra de siempre). En el `.glb`
  solo va esa luz (el resto del cielo no tiene estándar en glTF).
- Vidrio (`transmission`): el trazado no hace cáusticas; las sombras del
  vidrio dejan pasar la luz recta (teñida y absorbida) solo desde superficies
  rugosas y el suelo, y un espejo pulido no ve la luz a través de él más que
  refractando. Los volúmenes se anidan: manda el último en el que entró el
  camino (el de dentro donde se solapan), así que el agua de un vaso conviene
  metida un poco en la pared (justo en ella deja una capa de aire entre las
  dos caras). El tinte del color se aplica en cada cruce. El
  visor y las vistas rápidas lo muestran como transparencia, sin refracción. En
  el `.obj` solo va `Ni`. La opacidad sigue siendo cobertura, como en los
  motores. El suelo que recoge sombras es difuso (no
  refleja) y su albedo es el que hace que lejos de todo se vea como el cielo
  de debajo del horizonte, como mucho 1: si ese cielo brilla más que lo que
  recibiría un suelo blanco, la luz rebotada en él se queda corta.
  Con `draft` (16 muestras) el filtro guarda los bordes de la sombra del sol
  (no las de los emisivos ni las que deja el vidrio, que la luz cruza), pero
  aún deja algo moteadas las zonas lisas.
- Esqueletos: skinning lineal (giros muy fuertes de un hueso sobre su eje
  estrechan la malla, «caramelo», salvo con `twist_segments`; estos reparten
  el giro que llevan las claves seguido en el tiempo, más de media vuelta
  incluida; lo que añaden las restricciones toma la vuelta más cercana a él).
  Un hueso sin `roll` gira y
  escala en los ejes del objeto: en el `.glb` su +Y va hacia la punta por el
  giro más corto, y si tiene escala no uniforme en alguna animación se queda
  sin giro (glTF escala en los ejes del nodo); con `roll` no hay esa diferencia.
- Restricciones: los `limits` recortan cada ángulo de Euler X→Y→Z por
  separado (cerca de ±90° en Y la descomposición cambia de rama). La IK con
  límites se ajusta hueso a hueso desde la solución sin ellos y llega tan cerca
  como encuentra (no sigue el pole en ese ajuste). `look_at` gira lo justo
  (no fija hacia dónde queda «arriba»), mira al origen de un objeto (no a uno
  de sus huesos) y `copy_rotation` copia de huesos, no de objetos. Las
  restricciones también actúan sin animación: si en reposo no se cumplen, la
  vista de reposo no es la malla en reposo del `.glb` (`analyze` lo avisa con
  objetivos que son huesos). Miradas en ciclo entre objetos dejan sin
  objetivo a la primera que no se puede resolver.
- Pesos `heat`: el calor pasa entre piezas sueltas solo donde se tocan (a
  menos de media arista) y los dos lados reciben calor del mismo hueso; una
  pieza que no ve ningún hueso ni toca otra con calor toma el más cercano, y los vértices tapados por otra pieza solo
  reciben lo que difunden sus vecinos (analyze los cuenta; para eso, `voxel`). Se recalculan al
  cambiar la malla o los huesos, no la IK (~0.4 s con 16 000 vértices y 20 huesos).
- Por defecto las rotaciones se interpolan grado a grado (Euler X→Y→Z) y en el
  `.glb` se muestrean a 30 fps (con `rotation_mode: quat`, slerp y claves tal
  cual, salvo `smooth`, que se muestrea); con target godot, las animaciones en
  bucle cambian de nombre (`-loop`).
- `import` no trae luces (la escena no tiene más luz que el entorno) ni cámaras
  ortográficas; una cámara llega sin giro sobre su eje y mirando a un punto a
  la distancia del centro del modelo. Las formas clave del glTF llegan como
  pesos `morphs` de la op. Los huesos del archivo (y las piezas rígidas
  animadas, como huesos; lo que no cuelga de ninguno, de una `raiz` quieta) se
  rehacen desde la op al cargar y al editar: sus cambios a mano se pierden
  (salvo `twist_segments` y `limits`) y renombrar uno lo duplica; los del
  usuario, las restricciones y `assign` se quedan. Cada animación del archivo es una pista `clip` del
  objeto: empieza en 0 a su velocidad, y la pista propia de un hueso manda
  (poner una clave a un hueso del clip copia sus claves a una pista propia).
  Los pesos `imported` van por nombre de hueso (renombrar un
  hueso pasa sus vértices al calor) y con hasta 8 huesos por vértice
  (JOINTS_0 y JOINTS_1; los pesos calculados llevan 4); con target threejs o
  unity, el `.glb` se queda con los 4 que más pesan. La
  escala no uniforme animada es exacta en los ejes de la pose de enlace de cada
  articulación. El sombreado llega en las caras: grupos de suavizado donde
  el archivo parte las normales y un ángulo por pieza (el que separa, dentro
  de un grupo, las caras de un vértice que comparten normal de las que no; si
  se solapan, gana lo suave). Por eso el `smooth_angle` del objeto ya no
  cambia esas caras (para eso, `shade`). Los triángulos coplanarios (±0.5°) se juntan en polígonos (con
  piel, solo donde los vértices pesan igual; si no, en cuadriláteros); los
  demás quedan en triángulos salvo con `quads` (y `merge: false` deja las caras
  del archivo tal cual).
- `import` de una escena `.json` (biblioteca) trae la malla en reposo con sus
  formas clave (las del mismo nombre en varios objetos se juntan, con un solo
  peso y la pista del primero que la anime) y, como huesos, los de sus
  esqueletos, los hijos con claves y lo pegado a huesos: sus animaciones se
  muestrean a 30 fps con la pose completa (IK incluida; las claves a saltos se
  suavizan entre muestras), sin las claves del propio objeto. Sin `bake`,
  `lod` ni `collision` del original (el sombreado de cada objeto sí, en sus
  caras). Evalúa solo el objeto, sus hijos visibles y sus
  herramientas. Las miniaturas y el catálogo de `library` evalúan cada objeto
  de la carpeta (la primera vez; después, de la caché).
- Pesos `voxel`: vóxeles de 1/160 del lado mayor (fijo), así que dedos o
  piezas más finas que eso y separadas por menos de medio vóxel se unen; las
  caras de `assign` se fijan sin suavizar el resto alrededor. Un grupo de
  vóxeles al que no llega ningún hueso toma cada vóxel del más cercano en
  línea recta. Tarda más que `heat` (~0.3 s un brazo; crece con el volumen).
- Formas clave: solo mueven vértices (misma topología); se describen con ops
  y, después, con lo esculpido a mano (`sculpt`). Cada forma con `params` rehace las ops
  desde la primera que cambia: las de un modelo importado cambian la op 0 y lo
  rehacen todo (el archivo leído sí sale de la caché del import). Una forma con `ops` impide `apply_scale` (sus ops irían en
  otras medidas). En la interfaz, el LOD de un objeto en pose
  no lleva las formas animadas (sí las de reposo).
- En la interfaz, el gizmo sobre la pose de un hueso de una cadena IK activa
  mueve su objetivo, y uno que gira del todo un `look_at` o `copy_rotation` no
  se posa (lo dice la barra de estado: baja su peso).
- Máscaras (op `mask`): como mucho 4 por objeto (al juntar mallas, las que no
  caben se pierden). Se guardan por esquina de cara, como el color: sin
  `falloff` solo se escriben las esquinas de las caras seleccionadas, así que
  el borde de la zona queda neto (y el vértice del borde va dos veces en el
  `.glb`). El valor de un vértice es el mayor de sus esquinas (como en las
  selecciones, está en la zona si lo está alguna de sus caras), así que borrar
  con `value` 0 una zona pegada a otra marcada deja su borde en la otra; una
  selección `mask` toma las caras con media ≥ 0.5. Los atributos `_NOMBRE` del
  `.glb` son propios de la aplicación: three.js los lee; cada motor decide.
  Lo pintado (`paint`) se suma por vértice a todas sus esquinas (recortado
  a 0..1): dentro de lo pintado, un borde neto de antes se mantiene, y una
  op `mask` pintada no admite `select`, `field` ni degradado. El pincel
  sigue la última op pintada de esa máscara entre las ops a mano del final
  (`sculpt` y máscaras pintadas); si hay otras ops detrás, añade una nueva.
- Campos: el ruido tiene periodo 1 en los ejes del objeto (se escala `p`) y
  `random` depende del valor (el mismo punto da lo mismo). La normal `n` de
  una esquina es la del sombreado de su cara (sin él, suave entre caras de
  menos de 45°; el `smooth_angle` del objeto no llega a las ops); en un
  vértice, la media de sus caras, y en un punto de `scatter`, la de su cara.
  `displace` solo mueve vértices: hace falta malla (segments, subdivide).
  Los nodos de la interfaz son un árbol (como el texto: un valor que se usa
  dos veces son dos nodos), se colocan solos y no muestran valores; editarlos
  reescribe el texto con sus paréntesis justos (se pierden espacios y
  paréntesis de más).
- Plugins: una macro no puede llevar `import` ni ops que lean otros objetos
  (`boolean` con `object`, `scatter`, `ao` con `objects`). Un programa recibe
  las caras con agujeros ya partidas y sin máscaras ni sombreado (`from` los
  copia de una cara recibida). La caché sigue la versión de los archivos del
  plugin (con carpeta propia, todo lo de dentro, hasta 500; si no, el
  manifiesto y lo que nombra `command`): un programa que lee algo de fuera de
  ahí o que no da lo mismo con la misma entrada no se rehace solo. Los
  programas de la carpeta de una escena no se ejecutan (hay que copiarlos a
  las del usuario).
- `scatter`: las copias van en la malla del objeto (hasta 200 000 puntos y 2
  millones de caras) y en el `.glb` como instancias (EXT_mesh_gpu_instancing,
  requerida) solo si siguen como las dejó: una op de después que las toque o
  que cambie cuántas caras hay delante, escala negativa, huesos, formas
  clave, `lod`, `bake` o target godot/unreal (no la leen) las dejan en la
  malla. En una instancia con escala no uniforme, las aristas vivas se
  deciden antes de escalar (como en los motores; el visor, después), y sin UV
  la proyección de caja sale de la malla repartida, no del sitio de la copia.
  El reparto es al azar uniforme por área (sin `spacing`, puede amontonar) y
  cambia entero si cambia la superficie de debajo.
- Ediciones a mano (`sculpt`, máscaras y pesos pintados, `cage_offsets`): cada vértice toma el
  valor del punto más cercano del trozo guardado si está a menos de media
  arista (la mayor del triángulo) y mira al mismo lado; si la superficie se
  aleja más (una op de debajo la mueve), esa parte deja de aplicarse
  (`analyze` lo avisa) y, al volver a pintar, el trozo se rehace sobre la malla
  de ese momento (lo que no casaba se pierde). Esculpir mueve la superficie en
  la que se pintaron los pesos (se esculpe después de las ops; los pesos se
  pintan en la malla sin formas). Los desplazamientos van en los ejes del
  objeto (no siguen a la superficie si una op de debajo la gira). El pincel de
  la interfaz trabaja en reposo y sobre la malla que se ve (con una forma clave
  a medias, el punto no es el de la forma entera); los pesos pintados
  sustituyen a los calculados donde la máscara es 1 (la columna de un hueso
  borrado o que no deforma se ignora).
