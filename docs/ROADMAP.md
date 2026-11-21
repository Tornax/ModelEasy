# Hoja de ruta

## Estado actual
**Última actualización:** 2026-11-20

- **Fase 9.4, `boolean` con `max_aspect`** (2026-11-20):
  - Campo opcional (0 por defecto, si no al menos 2): las caras que quedan con
    agujeros se refinan antes de juntarlas en polígonos convexos
    (`geom/src/refine.rs`). Es Ruppert sobre la triangulación de Delaunay
    restringida: el peor triángulo (montículo) recibe el centro de su círculo
    o, si está más cerca, el punto fuera de centro de Üngör (inserción de
    Bowyer-Watson). Si el punto cae detrás del borde o lo invade (lente
    diametral de 120°), se parte el segmento por la mitad.
  - Los vértices que parten el borde se devuelven (`BorderPoint`) y
    `append_result` los mete, alineados, en todos los polígonos que tienen esa
    arista (las caras de al lado; sin uniones en T, la malla sigue cerrada).
    Solo con vértices interiores no basta: los triángulos apoyados en un lado
    largo quedan fijos y en las cuñas de las esquinas no cabe ninguno bueno.
  - `convex_merge` no junta lo que pasaría de `max_aspect` (salvo que no
    empeore la peor parte) ni dos polígonos con dos aristas en común (un
    vértice interior que solo tocan ellos dejaba una espiga).
  - Proporción = largo / ancho a lo largo del lado más estrecho (1 el
    cuadrado, 1.15 el equilátero). Placa con agujero de 32 lados: 31.9 → 3.7
    (32 → 42 polígonos en la tapa); agujeros junto al borde, ventana, corte
    inclinado (3) y agujero de 256 lados con otro diminuto, todos por debajo
    del límite. Presupuesto de 8 vértices por vértice de la cara (con 2, que
    está fuera de lo que Ruppert garantiza, lo agota).
  - Editor en la interfaz (casilla «Refinar» + número), `OPS_DOC`, README.
    `MODELEASY_SCREENSHOT_OP` ahora también despliega la op en la captura.
  Siguiente: resto de la fase 9.4 (`convex` tipo CoACD, pesos `heat` entre
  piezas) o formas clave en el `import` de escenas `.json`.

- **Fase 9.4, `bevel` exacto** (2026-11-20):
  - `width_mode` (`offset` por defecto, `width`, `depth`; `WidthMode` en el
    núcleo): cada arista entra en sus caras lo que toque según el ángulo entre
    ellas (`edge_offset`), y la esquina de dos aristas biseladas es la
    intersección exacta de sus rectas desplazadas (también con distancias
    distintas). Editor en la interfaz y `OPS_DOC`.
  - Perfiles como cónicas racionales (`conic`, `circle_weight`): arcos de
    circunferencia de verdad (antes, Bézier cuadráticas que se salían un 6 %
    en la mitad) con los puntos al mismo ángulo en la sección (`profile`).
    Con una o dos aristas biseladas en el vértice, el control es el propio
    vértice: el perfil cae en la cara sin biselar o en el plano del inglete,
    y dos tiras con los mismos extremos comparten perfil (antes quedaba un
    parche en forma de lente en cada esquina de una tapa redondeada).
  - Parche de esquina (`corner_spokes`): anillos concéntricos por radios que
    salen tangentes a la tira o la cara de cada punto y llegan al centro en
    horizontal (cónicas); el centro, a la altura media a la que llegan. En la
    esquina de una caja son meridianos de la esfera (los puntos quedan sobre
    ella a 1e-6); en esquinas de 90° y 120° (prisma hexagonal) o en la punta
    de una pirámide salen cúpulas suaves sin ajustar nada.
  - Tests: volumen de una caja redondeada (16 tramos) a menos de 1/1000 del
    exacto, ancho/profundidad medidos en un prisma hexagonal, inglete en el
    plano x = z, esquinas irregulares cerradas.
  (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.4, `simplify` con cuádricas de atributos** (2026-11-20):
  - Cada cuña lleva una cuádrica de atributos (`AttrQuadric`, Hoppe 1999): por
    cada triángulo, el gradiente afín de u, v, r, g, b, a en su plano. Se
    despeja el valor óptimo de cada atributo y queda una cuádrica de posición
    (`reduced`, 10 coeficientes) que se suma a la de la forma; tras el colapso,
    cada cuña va a su valor óptimo (`optimum`). Las cuñas de v con los mismos
    valores y la misma pareja (a ambos lados de una costura de material) se
    juntan para que sigan iguales. En una cadena (borde o costura) la posición
    a lo largo de la arista la decide solo la forma: con los atributos se
    deslizaban las esquinas de un plano.
  - Escala: la UV en los metros de superficie que cubre (√(área 3D / área
    UV)); el color, 0.1 × la diagonal por unidad. Campo `attributes` en la op
    (peso, 1 por defecto, 0 = solo la forma); `error` cuenta también los
    atributos y `Simplified::error` sigue siendo solo de forma. Las
    colisiones simplifican sin atributos (`simplify_weighted(…, 0.0)`).
  - Cruces de costuras: `Kind::Junction` (vértices con 1 o 3+ aristas de
    costura) colapsan como media arista si cada cuña tiene pareja; las clases
    se recalculan alrededor de v tras cada colapso que toca una costura
    (`classify`, `reclassify`). Solo los no-manifold y los de fuera de la
    selección quedan fijos (`pinned`).
  - Medido: plano con color y UV no afines a 1/10 de triángulos, error de
    color 0.020 → 0.0093 y de u 0.0045 → 0.0012 (con interpolación en vez del
    valor óptimo, el color no mejoraba); esfera con proyección esférica: de
    258 a 4 triángulos como mínimo; esfera desplegada y pintada de 65 000
    triángulos a 1/10: 0.58 s sin atributos, 0.93 s con ellos (error de forma
    0.7 → 0.8 mm).
  (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.4, `unwrap` en rejilla** (2026-11-18):
  - `grid_charts` (`geom/src/unwrap.rs`): antes del reparto por normales, las
    zonas de cuadriláteros se parten en rectángulos de celdas. Cada uno crece
    desde la cara libre más grande por filas o columnas enteras (las celdas se
    recorren por la arista opuesta, con su orientación) mientras no cruce una
    arista más viva que `angle`, las aristas de cada columna y fila no difieran
    más de ×1.3 (`GRID_SPREAD`) y no se alargue más del doble de su ancho por
    encima de `size`·√área. Un anillo (lateral de cilindro) se corta donde se
    cierra. Se acepta si es de 2×2 o más (o una tira que ocupa toda su
    rejilla), es un disco y `grid_layout` (columna y fila enteras por vértice,
    ancho medio de cada columna y alto de cada fila) da una deformación media
    menor de 1.15 (`GRID_STRETCH`).
  - `unwrap` prueba `size` 0.75, 0.6 y 0.5 (el empaquetado voraz no es
    monótono) y se queda con el que más ocupa, con menos islas si casi empatan;
    `pack` prueba dos órdenes más (por alto y por perímetro).
  - Banco (`uv::bench`, `--ignored`): toro 45 → 81 %, toro de 48×24 a 45°
    46 → 78 % (30 → 11 islas), esfera 64 → 67 %, cilindro 4 islas en vez de 6
    (58 %); 18 000 caras en 0.45 s. Test: rectángulos alineados en el toro y el
    lateral del cilindro, sin solapes en un cubo con Catmull-Clark.
  (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.3, `import` de morph targets** (2026-11-18) — fase 9.3 completa:
  - Op `import` con `morphs` (`{forma del archivo: peso}`): `import_mesh`
    mueve la malla del archivo antes de escalarla (`apply_morphs`; un nombre
    que no está es un error con la lista). Sin estado nuevo en la escena: cada
    forma clave es un `params` que cambia `morphs`, así que las ops que siguen
    se aplican también a la forma y el archivo sigue siendo la fuente.
  - Lector glTF (`gltf_file.rs`): `Imported::morphs` (`FileMorph`: nombre de
    `extras.targetNames` o `<pieza>_forma_<n>`, peso del nodo o de la malla,
    desplazamientos por vértice, girados con la pieza o la pose de enlace; las
    del mismo nombre en varias mallas, una sola; las que no mueven nada, fuera)
    y `morph_animations` (canales `weights`; cúbicos muestreados a 30 fps).
    `Builder::polygon_morphed` no suelda vértices que coinciden pero se mueven
    distinto (labios) y devuelve `Built`; `merge_coplanar` solo hace polígonos
    con las caras que se mueven juntas en todas las formas.
  - `adopt_morphs`: una forma clave por forma del archivo (no repite las que
    ya tiene la op al volver a completarla), pesos animados en una pista del
    objeto, en la animación del mismo nombre que trajo el esqueleto o en una
    nueva. `source_weights` aplica también `morphs`.
  - Interfaz: pesos de `morphs` en el editor de la op. MCP: `morphs` en
    op_doc import. Tests: ida y vuelta de `formas.json` por `.glb` (formas,
    pesos, animaciones posadas iguales), `.gltf` a mano (labios sin soldar,
    nodo escalado, forma sin nombre, animación cúbica) y soldadura del Builder.
  Siguiente: fase 9.4 (`unwrap` en rejilla) o formas clave en el `import` de
  escenas `.json` (biblioteca).

- **Fase 9.3, `bake` con `cage` y `match`** (2026-11-18):
  - `Bake::cage` (`core/src/document.rs`): vacío = rayos a `distance` por la
    normal interpolada, como antes; `"smooth"` = jaula inflada por la normal
    media de cada vértice de la malla (por ángulo de esquina) y alargada para
    quedar a `distance` de todas sus caras (√3 en la esquina de un cubo, ×4
    como mucho), así que las caras de una arista dura comparten rayos; otro
    valor = un objeto con la misma topología (comprobado en `bake::check`;
    una instancia escalada vale): el rayo va de su punto a la malla baja y
    sigue `distance`. Va en `object_refs` (no se borra si lo usa un bake) y
    `rename_object` lo sigue.
  - `Bake::match_groups` (`match` en JSON): las caras bajas con la etiqueta
    de un grupo solo ven los triángulos de `from` con esa etiqueta o de un
    objeto con ese nombre, y las demás solo los de ningún grupo; un árbol por
    grupo (`bake::Target`), también para la oclusión. `check` exige que cada
    grupo esté en las dos mallas. La huella incluye la jaula y las etiquetas.
  - `bake::Rays` construye el rayo de cada punto; interfaz: «Jaula» (normal,
    smooth u objeto) y «Grupos» en el horneado del inspector; MCP: entrada
    `bake` en op_doc. Tests: rayos compartidos en las esquinas, jaula de un
    objeto que inclina la proyección, piezas cercanas separadas por grupos
    (normales y oclusión), errores y renombres.
  - Visto en `horneado.json`: en la caja (cubo facetado con paneles) `smooth`
    capta de lado las paredes de los paneles; el ejemplo sigue sin jaula.
  Siguiente: fase 9.3, `import` de morph targets del glTF (necesita formas
  con desplazamientos guardados), o fase 9.4 (`unwrap` en rejilla).

- **Fase 9.3, editar claves en la interfaz** (2026-11-18):
  - Núcleo (`core/src/rig.rs`): `Track::set_key`, `set_shape_key`,
    `remove_keys_at`, `move_keys` y `key_times` (claves a menos de `KEY_EPS`
    son el mismo instante); `Animation::track_mut` y `drop_empty_tracks`.
  - Interfaz (`gui/src/app/timeline.rs`): la línea de tiempo está siempre;
    `+` crea una animación y `…` la pone en bucle, renombra, duplica o borra.
    Regla con cursor (paso 0,05 s, `Mayús` 0,01 s) y una fila de rombos por
    pista (con un objeto seleccionado, él y sus huesos con claves); arrastrar
    un rombo mueve las claves de ese instante (sin pisar otra), clic derecho:
    borrar la clave, interpolación, giro por el camino corto, borrar la pista.
  - Clic en un hueso del visor lo selecciona (resaltado, su fila en naranja;
    `MODELEASY_SCREENSHOT_SELECT=objeto/hueso`). `I`/botón Clave pone una
    clave con los canales en uso (o objeto: los tres; hueso: el giro) y los
    pesos de formas con claves; `Alt+I` la borra. Pesos de formas clave en la
    barra: cambiarlos pone su clave.
  - Gizmo sobre la pose (`GizmoTarget`/`GizmoEdit`): un hueso (no de una
    cadena IK: lo dice la barra) se mueve en los ejes de sus claves (padre =
    objeto posado · hueso padre · reposo · `key_frame`), y un objeto con pista
    escribe claves del canal del gizmo (y la posición si cambia al girar o
    escalar sobre su pivote); sin pista, el reposo como antes. Una clave a
    menos de 0,025 s del cursor se cambia en vez de poner otra al lado.
  - Tests: edición de claves en orden, el gizmo de un hueso con roll escribe
    claves que reproducen su matriz y el de un objeto los canales que mueve.
  Siguiente: fase 9.3, `bake` con `cage` y `match`, o `import` de morph
  targets del glTF (necesita formas con desplazamientos guardados).

- **Fase 9.3, `twist_segments`** (2026-11-18):
  - `Bone::twist_segments` (2 a 8, `core/src/rig.rs`): `Skeleton::rig()` añade
    al final los segmentos `<hueso>.twist1…N` (hijos del hueso, con su `roll`)
    y el hueso dividido deja de deformar; los índices de los huesos del
    esqueleto no cambian, así que claves, IK y objetos pegados siguen igual.
    `twist_child`: el hijo que deforma, no se divide y empieza en la punta.
  - Poses (`anim::twist_poses`, tras la IK): el segmento k gira sobre el eje
    `-giro propio + k/(N-1)·(giro propio + giro del hijo)` (giros sobre el eje
    por descomposición swing-twist, `anim::twist_angle`). `bone_globals` y
    `skinning` son ya de `rig` (`bone_lines` dibuja solo los del esqueleto).
  - Pesos (`skin::TwistSplit`): se calculan con el esqueleto y el peso del
    hueso pasa a los dos segmentos que rodean la posición del vértice a lo
    largo de él (así el giro crece seguido). `Skin` indexa `rig`.
  - `.glb`: los huesos de `rig`; los segmentos, con el giro en reposo de su
    hueso y su giro horneado (como la IK) si la animación mueve huesos del
    objeto. Test con `play_glb` (mano girando, antebrazo retorcido y con roll)
    y otro que comprueba que la sección no se estrecha (sí sin segmentos).
  - `analyze`/`info`: vértices por segmento y «segmentos de giro»;
    `bones_line` muestra roll y twist. Interfaz: «Giro repartido» en cada
    hueso. MCP: en la descripción de `skeleton`. README y ejemplo
    `examples/muneca.json`.

- **Fase 9.3, cinemática inversa** (2026-11-18):
  - `Skeleton::ik` (`core/src/rig.rs`, `IkChain`): `{bone, target, pole,
    chain=2}`; validado (cadena con padres suficientes, objetivo y pole fuera
    de ella); `rename_bone` la sigue; los pesos no se recalculan al cambiarla
    (`Skeleton::same_weights`).
  - `anim::bone_poses` (claves → `BonePose`: desplazamiento, giro en los ejes
    del objeto y escala) + `ik::solve` + `pose_globals`; `bone_globals` es
    ahora eso, así que pose, huesos dibujados y objetos pegados ven la IK.
  - `geom/src/ik.rs`: giro de toda la cadena al plano objetivo/pole y después
    las articulaciones en ese plano (coseno con 2 huesos, FABRIK con más,
    con un arco inicial si está recta; 1 hueso apunta); cada hueso gira por
    el arco más corto, guardado en su pose (`Qp⁻¹·Δ·Qp·R`).
  - `.glb`: los huesos de las cadenas de un objeto con pistas de huesos
    llevan su giro muestreado (claves del objeto + 30 fps, sin las muestras
    que el slerp reproduce) en lugar del de sus claves; test con `play_glb`
    (pierna con roll, cadera girando y control suave: igual que la vista).
  - `analyze`: lista las cadenas y avisa si en reposo la punta no está en el
    objetivo. MCP: `ik` en la descripción de `skeleton`, `op_doc ik`.
    Interfaz: «Cinemática inversa» en la sección Esqueleto. README y
    ejemplo `examples/agacharse.json`.
  Siguiente: fase 9.3, `twist_segments` (o editar claves en la interfaz).

- **Fase 9.3, formas clave (morph targets)** (2026-11-18):
  - `shape_keys` en el objeto (`core/src/shape.rs`): `params` cambia campos
    de las ops del objeto (`ShapeKey::apply_to` mezcla el JSON y vuelve a
    leer la op) y `ops` añade ediciones al final; `weight`, el peso en reposo.
    `splice_params`/`swap_params` mantienen los índices al editar ops (MCP
    `edit_ops`, botones del inspector); `rename_shape_key` sigue las pistas.
  - `falloff` en translate/rotate/scale (`ops::transform_selection`: peso con
    smoothstep por la distancia al vértice seleccionado más cercano, en rejilla;
    el giro se reparte por eje y ángulo, así que pasa de 180° sin cambiar de
    sentido; con caída, la escala no puede ser negativa).
  - `geom/src/shape.rs`: deltas por vértice respecto a la base (se exige la
    misma topología), `EvaluatedObject::shapes` y `basis()`; la malla mostrada
    es la mezcla con los pesos en reposo y cambiar solo un peso no reevalúa
    nada (`same_but_weights`). Los huesos pesan la base. `pose_scene` mezcla
    los pesos de las pistas antes del skinning.
  - `Track::shapes` (`{forma: [[t, peso]]}`), validado contra las formas del
    objeto (o de su original, si es instancia).
  - `.glb`: morph targets `POSITION`/`NORMAL` (normales por esquina de la
    forma con `trimesh::corner_normals` y `TriMesh::corner`), `mesh.weights`,
    `extras.targetNames`, canal `weights` en cada nodo con la malla (también
    LOD: `shape::transfer`, como `skin::transfer`); `smooth` se muestrea con
    `anim::sample_curve_n`. El test de reproducción (`play_glb`) aplica los
    morph targets: piel + formas + LOD + suave igual que la vista (2e-3).
  - MCP: `shape_keys` en add/update_object, `shapes` en las pistas,
    `op_doc shape_keys`; informe en analyze y en cada edición
    (`report::shape_report`). Interfaz: sección «Formas clave». Ejemplo
    `examples/formas.json` (cabeza que habla y se infla).
  (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.2 terminada: esqueletos, animaciones y cámaras al importar; `ao`
  con `texture`** (2026-11-18):
  - `import` de un `.glb`/`.gltf` con piel (`import/rig.rs`): las
    articulaciones de todos los skins son huesos con `roll` (los ejes de su
    pose de enlace; la punta, hacia el hijo que sigue su +Y o a lo largo de
    él) y la malla llega sin deformar en la pose de enlace (`N·IBM⁻¹`, con N
    la de la raíz del skin): deformarla al reposo de los nodos y volver a
    deformarla al animar no es una sola mezcla. Cada canal glTF da su canal
    de ModelEasy sin mezclarse (`pre·L·post`, ver el comentario del módulo),
    en pistas `rotation_mode: quat` con Euler continuo
    (`modeleasy_core::continuous_euler`); STEP mezclado con lineal mantiene
    el valor hasta la clave siguiente, CUBICSPLINE se muestrea a 30 fps, el
    reposo de un nodo distinto del de enlace va en claves constantes y `loop`
    llega de `extras.loop` o del sufijo `-loop`. Las piezas sin piel bajo una
    articulación van enteras con ella. `adopt` pone el `skeleton` (si el
    objeto no tiene) y añade animaciones y cámaras (las que no estén).
  - `weights: imported` (`skin::compute_with` + `import::source_weights`): los
    vértices sobre la superficie importada toman los pesos del archivo por
    nombre de hueso; el resto (ops posteriores) se resuelve por calor con
    ellos fijos (los pesos fijos ya son fraccionarios, también `assign`).
  - Con pesos, `merge` solo junta polígonos de más de 4 lados donde todos los
    vértices pesan igual (uno que cruzaba la articulación se doblaba al posar;
    lo encontró el test de ida y vuelta).
  - `ao` con `texture: true`: `Object::baking()` junta `bake` y la op (fuerza,
    `objects` que tapan, `select`); todo lo que usaba `bake` usa `baking()`
    (vistas, visor, `.glb`/`.obj`, analyze). Solo una por objeto.
  - Tests: ida y vuelta de un brazo animado con roll, mano pegada, cámara y
    bucle por `.glb` (superficie posada igual a 1e-5), un glTF hecho a mano
    con Armature girado y escalado, reposo ≠ enlace y canales STEP/CUBIC
    comparado vértice a vértice con un «motor» (2e-5), pesos tras editar y
    `ao` por píxel (suelo, fuerza, selección, `occlusionTexture`).
  (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.2, materiales completos** (2026-11-18): `Material` con
  `normal_map`, `metal_rough_map`, `occlusion_map`, `emissive_map`,
  `alpha_mode`/`alpha_cutoff` y `uv_transform`. Se hornean con la textura en
  `texture::bake_material` (canales `normal`, `orm`, `emissive` de
  `TextureImage`) y los leen la vista rápida, el trazado (también el recorte en
  las sombras), el visor (`shader.wgsl`), el `.glb` (con
  `KHR_texture_transform`) y el `.obj`; `set_material` con `maps`, editor en el
  inspector y `examples/mapas.json` (imágenes en `examples/assets`).
  `import` trae el material entero: mapas glTF (cada imagen una vez), MASK con
  su umbral, BLEND con opacidad 1, `KHR_texture_transform` (`from_khr`, inversa
  del exportador; el mapa de normales de un material girado vuelve a su marco
  con `texture::normals_from_engine`) y, del `.mtl`, `norm`/`map_Bump` (salvo
  grises), `map_Pr`+`map_Pm` en una imagen y `map_Ke`. Tests de ida y vuelta
  (`.glb` y `.obj`, comparando los materiales horneados), del recorte en las
  dos vistas y de `set_material`.
  (Ver la entrada de arriba para el siguiente paso.)

- **Revisión y ajustes** (2026-11-18):
  - `simplify` en costuras y bordes: el vértice que queda va también al mínimo
    de la cuádrica, a lo largo de la arista (`Quadric::line_optimum`; lo dejó
    hecho la sesión anterior sin registrar, con una sonda que ahora es el test
    `seams_slide_to_the_optimum`: esfera desplegada a 1/4, volumen −1,2 %,
    error 0,9 cm, cerrada).
  - LOD de mallas con huesos: con la posición óptima, los vértices del LOD ya
    no coinciden con los de reposo, así que `skin::transfer` mezcla los pesos
    del punto más cercano de la malla en reposo (baricéntricas en los
    triángulos de sus vértices más próximos, `PointGrid`; hasta 4 huesos) y la
    interfaz deforma el LOD con las matrices de la pose
    (`EvaluatedObject::skinning`, que rellena `anim::pose_scene`), igual que el
    motor con el `.glb`. `skin::follow` desaparece.
  - README y «Limitaciones conocidas» al día (`quads`/`merge`, `roll`,
    `rotation_mode`, `apply_scale`, `.apng`, caché del horneado, `simplify`).
  (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.3, caché en disco del horneado** (2026-11-12): `bake_object` a
  tamaño completo (exportaciones) guarda los mapas por huella en
  `~/.cache/modeleasy/bake` (`$XDG_CACHE_HOME`; `MODELEASY_BAKE_CACHE` la mueve
  o, con `off`, la desactiva), conserva los 8 más recientes y la huella incluye
  la versión de las imágenes de las texturas. `horneado.json`: 2,0 → 0,3 s.
  Siguiente: cuádricas con atributos en `simplify` o una tarea de 9.2.

- **Fase 9.4, `simplify` con posición óptima** (2026-11-12): si los dos
  vértices de un colapso están dentro de una región con una sola cuña, el que
  queda va al mínimo de la cuádrica (si el sistema está bien condicionado, a
  menos de una arista y con menos error) y su cuña se interpola; se comprueba
  que no voltee ninguno de sus triángulos. Esfera a 1/4: volumen −2 % → −0,6 %,
  error 1,2 → 0,6 cm. (Ver la entrada de arriba para el siguiente paso.)

- **Fase 9.2, primer paso** (2026-11-12): `import` con `merge` (false: las
  caras del archivo tal cual) y `quads` (un solo campo, el ángulo máximo en
  grados; 0 = no) para emparejar en cuadriláteros los triángulos que quedan.
  `Builder::finish` ya no junta: lo hace `shape_faces` sobre la malla entera
  y la caché guarda cada forma aparte (`import::Shape`, `load_shaped`); las
  escenas `.json` llegan siempre como son. Editor en la interfaz.
- **Fase 9.4, `apply_scale`** (2026-11-12): `Document::apply_scale` añade
  una op `scale` (pivote en el origen) al final de las ops, escala el pivote,
  los huesos, la posición y la escala de los hijos y sus claves (y las de
  posición de los huesos); el objeto queda con escala 1 y nada se mueve. Se
  niega cuando no sería igual (instancias, ops con `object`, claves de su
  escala; no uniforme con hijos girados o huesos con roll). MCP:
  `update_object` con `apply_scale`; interfaz: botón «Aplicar escala».
- **Fase 9.3, `rotation_mode: quat`** (2026-11-12): en una pista, las claves
  de rotación (aún en grados) se interpolan por el camino más corto
  (`rig::slerp_keys`; `smooth` frena con smoothstep). `Track::sample` devuelve
  Euler, así que pose, vista previa e interfaz no cambian; el `.glb` escribe
  las claves tal cual si es lineal (sin muestrear, signos alineados).
- **Fase 9.5, vuelta en APNG** (2026-11-12): `render -o vuelta.apng` (y con
  `--anim`) escribe un PNG animado a todo color (`modeleasy_render::encode_apng`;
  `encode_animation` elige por la extensión). Solo en la CLI, como el `.gif`.

- **Fase 9.1, arreglos baratos** (2026-11-12), con tests:
  - `import` con `on_conflict` (`rename` por defecto: un material del archivo
    con el nombre de uno de la escena lo usa si es igual, comparados tal como
    se guardan y con la misma imagen en disco; si no, crea `roble_2`; `reuse`,
    siempre el de la escena). `scene_material` ya no escribe: devuelve la
    textura pendiente (`TextureWrite`), así que comparar no pisa archivos.
  - `boolean` con `tag` ya existía (paredes del agujero): marcado.
  - `export` con `object` (MCP) / `--object` (CLI): `modeleasy_io::isolate`
    deja el objeto y sus hijos con el origen en su pivote, sin su posición ni
    su giro (sí su escala), igual en `.glb`, `.obj` y `.stl`; se exporta aunque
    esté oculto, sin cámaras y con las pistas de esos objetos.
  - Interfaz en pose: LOD de los objetos deformados (`skin::follow`: cada
    vértice del LOD sigue al de reposo en su posición) y gizmo con el padre
    posado (`anim::posed_parents`; sin gizmo un objeto con claves propias).
  - `boolean` con piezas abiertas: las de fuera de la selección que encierran
    volumen se tapan (`with_caps`), se operan y las tapas no vuelven; las que
    no (un plano, bordes raros) siguen igual.
  - `sweep` con `corner_radius`: arcos en las esquinas (codos). No arregla
    los pliegues: un arco de radio ≥ el perfil necesita el mismo espacio que
    el inglete que se pliega, así que la unión por piezas se queda para ellos.
  - `roll` en `Bone` (`Bone::frame` como Blender: +Y a la punta, media vuelta
    sobre Z hacia -Y): con él, rotación y escala de sus claves van en sus ejes
    y el nodo del `.glb` es exactamente el hueso (escala no uniforme incluida).
- **Fase 8, biblioteca de assets** (2026-11-12): cualquier escena `.json` es
  una biblioteca.
  - Op `import` con una escena `.json` y `object` (`geom/src/import/scene.rs`):
    evalúa la otra escena (con sus propios imports, relativos a su carpeta) y
    trae el objeto con sus hijos visibles en su espacio local (sin `object`,
    todo lo visible en el del mundo). Cada objeto es una pieza (etiqueta con
    su nombre) y las caras conservan las etiquetas de sus ops; las caras sin
    material toman el de su objeto. `FileMaterial::scene` lleva el material
    completo y `adopt` lo copia reescribiendo la ruta de su imagen.
  - Caché por la versión del archivo **y de todo lo que importa**
    (`file_stamp`, `scene_files` con las dependencias anidadas): cambiar la
    biblioteca o un modelo que ella importa rehace la malla (evaluación,
    interfaz). Ciclos cortados con una pila por hilo (y 16 niveles como mucho).
  - Catálogo: `import::entries` (barato: objetos de la raíz visibles de cada
    escena y cada modelo, sin carpetas ocultas ni `_texturas`), `catalog`
    (una evaluación por escena; queda en la caché), `Asset::matches` (archivo,
    objeto o etiqueta), `report::library_report` (ruta para `path` relativa a
    la escena que importa, medidas, triángulos, base, piezas, materiales, lo
    que no se trae) y `relative_path` (con `..`).
  - MCP: herramienta `library` (`dir` = `MODELEASY_LIBRARY` o la raíz, `path`,
    `filter`, `preview`: hoja de miniaturas `render::asset_sheet`, cada asset
    evaluado en su propia escena). Lista de herramientas en 15 611 caracteres.
  - CLI: `modeleasy library <carpeta> [-o miniaturas.png]` e `import --object`.
  - Interfaz: **+ → Biblioteca** (carpeta de la escena y `MODELEASY_LIBRARY`,
    sin la propia escena; se vuelve a mirar cada 3 s) y desplegable «Objeto»
    en el editor de la op.
  - Ejemplos `examples/biblioteca/muebles.json` (silla con cojín hijo, mesa,
    lámpara con bombilla) y `examples/salon.json` (los importa, con una silla
    retocada con la op material sobre `cojin`).
  - Tests: espacio local e hijos, materiales con imagen, cambios anidados,
    ciclos, catálogo y filtro, rutas relativas, hoja de miniaturas, MCP
    (library + import que sigue al original) y el menú de la interfaz.
- **Fase 9.0** (2026-11-11): `OPS_SUMMARY` en el esquema y el detalle de cada
  op en la herramienta `op_doc` (y en los errores de una op mal escrita).
- **Fase 8, importación** (2026-11-11): op `import` (`.glb`, `.gltf`, `.obj`
  con `.mtl`, `.stl` en mm) como malla editable.
  - `geom/src/import/`: lectores (crate `gltf` sin decodificar imágenes, OBJ/MTL
    y STL propios) a polígonos con UV, color y normales por esquina; `Builder`
    suelda las posiciones exactas repetidas, junta los triángulos coplanarios
    (región sin vértices interiores y atributos afines → un polígono; si no,
    parejas en cuadriláteros convexos) y deduce `smooth_angle` de las normales.
    Cada pieza (nodo glTF, `o`/`g`) es una etiqueta; los nodos llevan su
    transformación (las mallas con piel, la de reposo). Caché por fecha y tamaño.
  - La op lleva `materials` (material del archivo → de la escena; los que faltan
    usan el del objeto). `import::adopt` lo rellena al añadir o cambiar la op
    (MCP en `edit`, GUI en `SceneFile::change`, CLI `modeleasy import`): crea los
    materiales que faltan (color, metal, rugosidad, opacidad, emisión y textura
    de color; las incrustadas se copian a `<archivo>_texturas/`), reutiliza los
    del mismo nombre y pone `smooth_angle`.
  - Evaluación con `eval::Context` (herramientas + carpeta de la escena);
    `EvaluatedScene::imports` guarda la versión de cada archivo y
    `evaluate_reusing` rehace las mallas si cambia. La interfaz vigila los
    archivos importados como la escena. Editor de la op en el inspector.
  - Tests: lectores, polígonos, materiales, texturas incrustadas, recarga y
    una ida y vuelta (silla y texturas exportadas a `.glb`/`.obj`/`.stl` vuelven
    con la misma área, volumen, caja, bordes, piezas y materiales).
- **Fase 7 terminada** (2026-11-11): rigging y animación.
  - Modelo de datos (`core/src/rig.rs`): `skeleton` en el objeto (huesos con
    `head`/`tail` en el espacio de la malla, sin giro en reposo; `deform`,
    `weights` heat | rigid, `assign` por selección), `bone` (objeto pegado a
    un hueso del padre) y `animations` en la escena (pistas por objeto u
    objeto/hueso con claves `[t, [x,y,z]]` de position, rotation y scale;
    linear | step | smooth con tangentes que no se pasan y cierre suave en
    bucle; `loop`). Validación; `rename_object`, `remove_object` y
    `rename_bone` siguen las pistas y los objetos pegados.
  - Pesos (`geom/src/skin.rs`): difusión de calor con visibilidad por BVH
    (Pinocchio / «Automatic Weights» de Blender; laplaciano de cotangentes,
    gradiente conjugado por hueso en paralelo, ~0.4 s con 16 000 vértices y
    20 huesos), rígidos por pieza, asignaciones fijas como condición de
    contorno; 4 influencias por vértice. Se calculan en `evaluate` (se
    reutilizan si no cambian malla ni esqueleto) y van en
    `EvaluatedObject::skin`; `transfer` los lleva a los LOD.
  - Poses (`geom/src/anim.rs`): `pose_scene` (objetos animados, huesos,
    hijos pegados a huesos, mallas deformadas; las que no cambian se
    comparten), `bone_lines` y `sample_curve` (muestreo a 30 fps +
    reducción; tramos de cuaternión de menos de 90°).
  - Vistas previas: `PreviewOptions::pose`, `bones` (rombos sobre todo) y
    `bounds`; `render_frames` (cada vista en varios tiempos con el mismo
    encuadre), `render_sheet`. CLI `render --anim --at --bones` y GIF de la
    animación (`--fps`); `info --object` con el informe de pesos.
  - `.glb`: JOINTS_0/WEIGHTS_0, nodos de hueso bajo el del objeto, malla en
    `<objeto>_malla` (o `_LOD0`, con skin también en los LOD), skins y
    animaciones; `-loop` con target godot y `extras.loop`. Un test reproduce
    el glTF (muestreo y skinning como un motor) y lo compara con la vista
    previa en varios tiempos.
  - MCP: `skeleton` y `bone` en add/update_object, herramienta
    `set_animation` (las pistas sustituyen a las del mismo objeto y hueso),
    `render_views` con `animation`, `times` y `bones`; informe de pesos en
    las ediciones y en analyze; avisos de target (raíz única en Unreal,
    escala no uniforme, bucles en cada motor). Lista de herramientas en
    18 024 caracteres: el límite pasa a 18 500 (se quitaron minItems,
    maxItems y defaults triviales de los esquemas y se arregló que bake,
    lod, collision y pivot salían como obligatorios en update_object).
  - Interfaz: línea de tiempo (animación, reproducir con Espacio, tiempo),
    pose evaluada en el hilo de trabajo (la escena en reposo se conserva
    para reutilizar mallas; informes, horneados, LOD y colisiones salen del
    reposo), huesos en el visor, sección Esqueleto del inspector (huesos,
    pesos, hueso del padre) y lista de animaciones en el de la escena;
    `MODELEASY_SCREENSHOT_ANIM` y `_BONES`.
  - Ejemplo `examples/personaje.json` (andar en bucle y saludar, sombrero
    pegado a la cabeza).
- **Limitaciones resueltas** (2026-11-11), con tests:
  - Cámaras con `aspect` (ancho/alto): vistas previas, path tracer
    (`trace::render` con ancho y alto), hojas con celdas centradas, ventana
    Render (proporción 1:1…9:16), inspector, `set_camera` y `aspectRatio` en
    el `.glb`.
  - Huesos con giro en reposo en el `.glb`: +Y hacia la punta (como Blender);
    nodos, matrices inversas, pistas y objetos pegados se expresan en esos
    ejes (un hueso con escala no uniforme animada se queda sin giro).
  - `bake` con antialiasing (2×2 muestras por píxel; los rayos de AO se
    reparten entre ellas, así que cuesta ~15 % más).
  - `convex` corta también por los ejes principales de cada pieza y las
    normales de sus caras más grandes (una U en diagonal: 3 piezas, como recta).
  - `environment` lee `.exr` (crate `exr`, Rust puro).
  - Instancias de objetos con esqueleto (`Document::skeleton_of`): comparten
    malla y pesos y se animan con sus pistas (poses, `.glb`, avisos, interfaz).
- **Siguiente paso:** resto de la fase 9.2 (materiales completos e importación),
  empezando por las texturas de `Material` (`normal_map`, `metal_rough_map`…),
  que piden luego `import` con el material PBR completo. Lo que queda de la
  fase 8 (grafo de nodos, plugins) es grande y menos urgente.
- **Hecho antes:** fases 0 a 6 (path tracer el 2026-11-10).
- **Pendiente de decidir:** nada.

## Fase 0: cimientos ✅
- [x] Workspace de crates, formato de escena v1 (JSON compacto, errores de campo desconocido)
- [x] Malla poligonal (n-gonos) con etiquetas y materiales por cara
- [x] Evaluación determinista de las operaciones; errores que nombran la op
- [x] Jerarquía, instancias (`instance_of`) y validación (referencias, ciclos)
- [x] Tests de invariantes: mallas cerradas, normales coherentes, volúmenes exactos

## Fase 1: MVP usable desde Claude ✅
- [x] Primitivas: cube, plane, cylinder/cono, sphere, torus, prism (contornos cóncavos), lathe
- [x] Ediciones: translate, rotate, scale, extrude (por regiones o individual), inset, subdivide
      (Catmull-Clark y lineal), bisect (cortes y tapas), mirror, array (lineal y radial),
      solidify, smooth, merge, delete, flip, tag, material
- [x] Selección por etiquetas, normal, caja y material
- [x] Vista previa por software con varias vistas, rejilla, alambre, caras traseras y resaltado
- [x] Análisis: medidas, bordes abiertos, no-manifold, normales incoherentes, degeneradas, volumen
- [x] Exportación GLB (jerarquía, instancias, PBR), OBJ + MTL y STL (mm)
- [x] CLI y servidor MCP con 10 herramientas

## Fase 2: interfaz gráfica ✅
- [x] eframe/egui con backend wgpu: viewport PBR, cámara orbital, rejilla y vistas predefinidas
- [x] Recarga en vivo del archivo (cambios del MCP o la CLI; un error deja la última versión válida)
- [x] Jerarquía, selección con clic e inspector de solo lectura (malla, problemas, ops)
- [x] Inspector editable: transformación, materiales y parámetros de las ops; añadir,
      duplicar, reordenar y borrar ops y objetos; guarda solo si la escena evalúa bien
- [x] Deshacer/rehacer (también de los cambios externos)
- [x] Resaltar en el visor las caras a las que afecta la op bajo el ratón
- [x] Gizmos de transformación en el visor (mover, girar y escalar; Ctrl ajusta)
- [x] Evaluación en segundo plano y transparencia en el visor

## Fase 3: modelado procedural potente ✅
- [x] Booleanas robustas (manifold-rust): unión, diferencia, intersección
- [x] Bisel de aristas (por etiqueta o ángulo) e inset por regiones
- [x] Pliegues (creases) en la subdivisión para hard-surface
- [x] Curvas (spline Catmull-Rom), barrido de un perfil por una curva, loft
- [x] Comprobación de autointersecciones
- [x] `mirror` que corta lo que cruza el plano

## Fase 4: materiales y UVs ✅
- [x] UVs automáticas (LSCM + empaquetado, en Rust puro) y proyecciones simples (caja, plano, cilindro, esfera)
- [x] Colores por vértice (`paint`: degradados y variación por cara)
- [x] Paletas para low-poly (textura de paleta al exportar)
- [x] Texturas procedurales con relieve, horneadas a PNG al exportar
- [x] Oclusión ambiental por vértice (op `ao`)
- [x] Horneado a textura: normal, AO y color de alto a bajo detalle (`bake`)

## Fase 5: listo para juegos ✅
- [x] LODs (simplificación propia con cuádricas, op `simplify`, `lod` → MSFT_lod o nodos) y presupuestos de triángulos
- [x] Mallas de colisión: caja, envolvente convexa, descomposición convexa y malla (`collision`)
- [x] Pivotes (`pivot`) y validación por motor (`target`: Godot, Unity, Unreal, three.js)

## Fase 6: renders de calidad ✅
- [x] Cámaras guardadas (`cameras`, `set_camera`, nodos de cámara en `.glb`)
- [x] Vueltas de 360° (`turntable` en las vistas, GIF con `render -o *.gif`)
- [x] Iluminación HDRI (`environment`: cielos procedurales o `.hdr`, en el visor y las vistas previas)
- [x] Path tracer opcional para imágenes de presentación (`quality`, ventana Render)

## Fase 7: rigging y animación ✅
- [x] Esqueletos (`skeleton`, huesos pegados con `bone`) y pesos automáticos (calor, rígidos, asignados)
- [x] Fotogramas clave (`animations`: linear, step, smooth, bucles) y poses en vistas previas, CLI, MCP e interfaz
- [x] Exportación glTF: skin, JOINTS/WEIGHTS y animaciones

## Fase 8: ecosistema
- [x] Importar glTF/OBJ (y STL) como malla editable (`import`)
- [x] Biblioteca de assets (`import` de escenas `.json` con `object`, `library`)
- [ ] Grafo de nodos
- [ ] Plugins

## Fase 9: resolver limitaciones
Propuestas para las «Limitaciones conocidas» (2026-11-11), en orden de prioridad.

**9.0 Requisito previo**
- [x] Liberar espacio en la lista de herramientas (18.34k/18.5k): `OPS_SUMMARY` con
  lo esencial de cada op y el detalle en la herramienta `op_doc` (y en los errores
  de una op mal escrita): 14.94k

**9.1 Arreglos baratos** ✅
- [x] `roll` en `Bone`: eje del nodo alineado con el hueso en el `.glb` (orientación
  exacta y escala no uniforme animada sin perder el giro)
- [x] `pivot` en `.obj`/`.stl`: `export` con `object` (el objeto suelto, en su espacio)
- [x] LOD de objetos deformados en la interfaz: pesos llevados al LOD
  (`skin::transfer`, interpolados desde 2026-11-18) y deformado con las matrices de la pose
- [x] Gizmo en pose: matriz posada del padre (`anim::posed_parents`)
- [x] `boolean` con `tag` para las caras del corte (paredes del agujero)
- [x] `boolean` con piezas abiertas: taparlas (tapas etiquetadas), operar y borrar
  después los triángulos cuyo `face_id` sea de una tapa
- [x] `sweep` con `corner_radius`: redondear el camino con arcos antes de barrer
  (0 por defecto: un radio automático no evita los pliegues, ver Estado actual)
- [x] `import` con `on_conflict: reuse | rename` para materiales del mismo nombre
  (también los de la biblioteca: dos `roble` distintos)

**9.2 Materiales completos e importación** ✅
- [x] Más texturas en `Material`: `normal_map`, `metal_rough_map`, `occlusion_map`,
  `emissive_map`, `alpha_mode`/`alpha_cutoff`, `uv_transform`; leerlas en
  `rasterize`, `TraceScene::surface`, `shader.wgsl` y `glb.rs`
- [x] `import` trae el material PBR completo (`KHR_texture_transform`, MASK; del
  `.mtl`, `norm`/`map_Bump`, `map_Pr`+`map_Pm` y `map_Ke`)
- [x] `import` con `quads` (ángulo máximo: junta triángulos de mallas subdivididas
  en cuadriláteros) y `merge: false` (un `.stl` conserva las divisiones de sus caras)
- [x] `import` de esqueletos (articulaciones → `Bone`), pesos (`weights: imported`;
  lo que ya no está en la superficie importada, por calor), animaciones
  (cuaterniones → Euler sin saltos) y cámaras
- [x] `ao` con `texture: true`: horneado de oclusión exportado como `occlusionTexture`

**9.3 Animación y horneado** ✅
- [x] Formas clave como cambios de parámetros de ops o deformaciones con caída
  (misma topología, se exportan como morph targets del glTF con pesos animables)
- [x] `import` de morph targets del glTF como formas clave (pesos `morphs` de la
  op import; cada forma clave del objeto cambia uno)
- [x] IK analítica de dos huesos y FABRIK en `anim::pose_scene`, horneada en
  claves al exportar
- [x] `twist_segments` en un hueso: huesos intermedios que reparten el giro sobre su
  eje (contra el efecto «caramelo», compatible con los motores)
- [x] `rotation_mode: quat` con slerp: claves directas en el `.glb` sin muestrear
- [x] Editar claves en la interfaz: línea de tiempo con un botón para insertar clave
- [x] `bake` con `cage` (inflado por normales promediadas u otro objeto con la
  misma topología) y `match` (emparejar piezas de `from` por etiqueta o nombre)
- [x] Caché en disco del horneado (por hash) para no rehornear en cada exportación

**9.4 Calidad de los algoritmos**
- [x] `unwrap`: regiones de cuadriláteros en rejilla desplegadas como rectángulos
  (toro ~45 % → 81 %), más giros en el empaquetado y rectángulo envolvente de
  área mínima por isla (este ya estaba; girar 45° no mejoraba nada y se quitó)
- [x] `simplify`: posición óptima de la cuádrica en vértices sin costura
  (`Corner::lerp`)
- [x] `simplify`: cuádricas con atributos (Hoppe 1999) y deslizar a lo largo de
  una costura los vértices donde se cruzan varias (los que tienen pareja para
  cada cuña: donde se juntan tres islas UV haría falta extrapolar)
- [x] `bevel`: esquinas exactas (intersección de las rectas desplazadas) con
  `width_mode: offset | width | depth` y parche de esquina que interpola los arcos
  del borde en vez del ajuste a esfera (por radios tangentes a las tiras, no
  Coons: vale para anillos de cualquier forma)
- [x] `boolean`: refinamiento de Delaunay con vértices Steiner cuando un polígono
  supere un `max_aspect` (Ruppert con puntos de Üngör; parte las aristas del borde
  y las lleva a la cara vecina: solo con vértices interiores se atascaba)
- [ ] Descomposición `convex`: planos de las aristas cóncavas como candidatos
  (CoACD) y búsqueda ternaria de la posición
- [ ] Pesos `heat`: aristas virtuales entre piezas sueltas cercanas; después, modo
  `voxel` (geodesic voxel binding) para piezas que se atraviesan y vértices tapados
- [x] `apply_scale` en `Document`: pasa la escala del padre a sus ops y a sus hijos

**9.5 Render y exportación**
- [ ] `transmission` + `ior` en el path tracer (BSDF dieléctrica) y en el `.glb`
  (`KHR_materials_transmission`/`ior`/`volume`)
- [ ] Sombras en las vistas rápidas y el visor: luz direccional dominante del cielo
  con mapa de sombras y SSAO; en el `.glb`, como `KHR_lights_punctual`
- [ ] Suelo que recoge sombras como plano difuso real en los rebotes, y los rayos
  que bajan del horizonte lo intersecan
- [ ] Filtro à-trous guiado por albedo, normal y profundidad (manchas con `draft`)
- [x] Vuelta en APNG o WebP animado, o GIF con paleta por fotograma y tramado
  (APNG a todo color con `-o *.apng`)
- [ ] Tests opcionales (por variable de entorno) que importan de verdad: Godot sin
  interfaz, three.js `GLTFLoader` en Node y `gltf-validator` de Khronos

## Limitaciones resueltas
- [x] Imágenes no cuadradas (`aspect` en las cámaras)
- [x] Giro en reposo de los huesos en el `.glb`
- [x] Antialiasing en `bake`
- [x] Cortes orientados en la descomposición `convex`
- [x] Entornos `.exr`
- [x] Instancias de objetos con esqueleto

## Limitaciones conocidas
- `boolean` opera piezas cerradas; una abierta de fuera de la selección se tapa
  por sus bordes y se opera como el sólido que encierra (bien para un modelo
  con un agujero; en una lámina sin grosor, como una caja sin tapa, el corte
  deja las paredes del agujero cruzando el interior: usa antes `solidify`).
  Las que no encierran volumen (un plano) se quedan como están, y la
  herramienta tiene que ser cerrada. Con
  `object`, el corte depende de dónde estén los dos objetos y las caras de la
  herramienta traen sus etiquetas. Una cara que queda con agujeros se reparte en
  polígonos convexos (con giros de Delaunay) que salen de sus esquinas: sin
  vértices nuevos siguen pudiendo ser alargados; con `max_aspect` se refina,
  pero los vértices que parten sus aristas aparecen también, alineados, en las
  caras vecinas, y cerca de 2 (fuera de lo que garantiza Ruppert) puede agotar
  su presupuesto (8 vértices por cada uno de la cara) sin llegar al límite.
- `bevel`: un punto que se desliza por una arista sin biselar entre dos caras
  que piden distancias distintas (las dos aristas biseladas forman ángulos
  distintos con ella) queda en la media, y ahí el ancho es aproximado (lo
  mismo hace Blender: un punto en la arista no puede cumplir las dos). Donde
  dos aristas biseladas con ángulos distintos se juntan a inglete, comparten
  un perfil, el de la primera.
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
  `smooth` inclina los rayos cerca de las aristas duras (hasta 45° en la de
  una caja: capta de lado las paredes de los relieves de una cara grande) y
  limita su alargamiento en aristas muy cerradas (×4); la jaula de un objeto
  no se edita a mano (se hace con ops, escalando o con una instancia).
  El primer horneado de cada versión tarda (≈0.5 s por objeto a 1024 px); la
  caché en disco guarda solo los 8 más recientes.
- La descomposición `convex` prueba 7 posiciones por dirección de corte (ejes
  del objeto, ejes principales y caras grandes de la pieza): formas curvas
  muy cóncavas pueden necesitar más `max_hulls` que una descomposición óptima.
- `simplify`: en una costura o un borde, el vértice solo va a lo largo de la
  arista. Donde se juntan tres o más islas UV, una de las cuñas no tiene pareja
  en ningún vecino y el vértice no se mueve (llevarlo exigiría extrapolar la UV
  fuera de su isla, que sangra la textura), así que una malla con muchas islas
  pequeñas no baja tanto (esfera desplegada de 3968 triángulos: hasta 58;
  analyze lo avisa en los LOD). La escala del color (una décima de la diagonal
  por unidad) es fija; `attributes` la sube o baja junto con la de la UV. Los
  pesos de un LOD con huesos se interpolan del punto más cercano de la malla
  en reposo.
- `unwrap` despliega las rejillas de cuadriláteros en rectángulos con el ancho
  medio de cada columna y fila (deformación media hasta 1.15 por isla: en un
  toro ~1.10, con la densidad de texel variando ×1.2); lo demás se reparte por
  ángulo de normales y se aplana con LSCM, en islas curvas que empaquetan peor
  (cilindro 58 %, esfera 67 %, toro 81 %, cubo 72 %). Una tira de una sola
  fila junto a otras caras (el anillo de un polo) va con ellas.
- Los gizmos de girar y escalar bajo un padre con escala no uniforme son
  aproximados (la rotación no se puede representar exacta).
- `.obj` y `.stl` van en coordenadas del mundo (sin pivote) salvo con `export`
  `object`, que saca un objeto suelto con el origen en su pivote. Ahí las
  claves de posición y giro del propio objeto siguen siendo las de la escena.
- Los avisos de `target` se basan en el comportamiento documentado de cada
  importador (Godot 4, glTFast/Unity, Interchange/Unreal 5, GLTFLoader); no
  importan el archivo en el motor.
- Los mapas de un material siguen las UV de las caras sin `repeat` y comparten
  un solo `uv_transform`; al importar, un glTF con transformaciones distintas
  por textura usa la de la primera (con nota), y `normalTexture.scale` y
  `occlusionTexture.strength` se toman como 1. El visor hornea cada material a
  512 px; el trazado calcula su propia oclusión (no usa `occlusion_map`).
- El GIF de la vuelta tiene 256 colores (el `.apng`, a todo color, solo en la CLI).
- La luz de entorno de las vistas rápidas y del visor no hace sombras ni
  oclusión entre objetos (para eso, la op `ao`, `bake` o `quality` trazada) y
  no va en el `.glb` (glTF no tiene un estándar para ello).
- El path tracer no refracta (la opacidad es cobertura, como en los motores)
  ni hace cáusticas nítidas. El suelo que recoge sombras no refleja ni se
  colorea con la luz rebotada de los objetos (sí con la de los emisivos), y
  los objetos ven por debajo del horizonte el suelo del cielo, no ese suelo.
  Con `draft` (16 muestras) el filtro puede dejar manchas suaves en sombras
  complejas.
- Esqueletos: skinning lineal (giros muy fuertes de un hueso sobre su eje
  estrechan la malla, «caramelo», salvo con `twist_segments`; estos reparten
  el giro sobre el eje entre -180° y 180°, así que la mano girada más de media
  vuelta lo reparte por el otro lado). La IK (`ik`) no tiene peso ni límites de
  giro por articulación y no se puede apagar en una animación; no hay otras
  restricciones (copiar giro, mirar a un objeto). Un hueso sin `roll` gira y escala en los ejes del objeto: en
  el `.glb` su +Y va hacia la punta por el giro más corto, y si tiene escala no
  uniforme en alguna animación se queda sin giro (glTF escala en los ejes del
  nodo); con `roll` no hay esa diferencia.
- Pesos `heat`: el calor no pasa entre piezas sueltas; una pieza que no ve
  ningún hueso toma el más cercano, y los vértices tapados por otra pieza solo
  reciben lo que difunden sus vecinos (analyze los cuenta). Se recalculan al
  cambiar la malla o los huesos, no la IK (~0.4 s con 16 000 vértices y 20 huesos).
- Por defecto las rotaciones se interpolan grado a grado (Euler X→Y→Z) y en el
  `.glb` se muestrean a 30 fps (con `rotation_mode: quat`, slerp y claves tal
  cual, salvo `smooth`, que se muestrea); con target godot, las animaciones en bucle cambian de
  nombre (`-loop`).
- `import` no trae formas clave, luces ni animaciones de nodos que no son
  huesos (las piezas rígidas animadas sin esqueleto llegan quietas), ni
  cámaras ortográficas; una cámara llega sin giro sobre su eje (las de la
  escena tienen +Y arriba) y mirando a un punto a la distancia del centro del
  modelo. El esqueleto se crea al añadir la op con su `scale`, `center` y
  `rotation` de ese momento: cambiarlos después mueve la malla pero no los
  huesos (vuelve a añadir la op), y un objeto que ya tiene esqueleto se queda
  con el suyo. Los pesos `imported` van por nombre de hueso (renombrar un
  hueso pasa sus vértices al calor) y con 4 huesos por vértice (JOINTS_0).
  La escala no uniforme animada es exacta en los ejes de la pose de enlace de
  cada articulación. Los triángulos coplanarios (±0.5°) se juntan en
  polígonos (con piel, solo donde los vértices pesan igual; si no, en
  cuadriláteros); los demás quedan en triángulos salvo con `quads` (y `merge:
  false` deja las caras del archivo tal cual).
- `import` de una escena `.json` (biblioteca) trae la malla en reposo: sin
  esqueletos, formas clave, animaciones, `bake`, `lod` ni `collision` del original, y con un
  solo `smooth_angle` para todo el asset (el del primer objeto que tenga).
  Evalúa la escena entera, así que un error en otro de sus objetos impide
  importar cualquiera. Las miniaturas y el catálogo de `library` evalúan cada
  escena de la carpeta (la primera vez; después, de la caché).
- Formas clave: solo mueven vértices (misma topología); se describen con ops,
  así que no se pueden esculpir a mano (las de un glTF son pesos de la op
  import: `morphs`). Cada forma con `params` vuelve a evaluar todas las ops del
  objeto (un modelo importado con muchas formas tarda en proporción). Una forma con
  `ops` impide `apply_scale` (sus ops irían en otras medidas). El `.glb` no
  lleva tangentes en los morph targets (los mapas de normales usan las de
  la base). En la interfaz, el LOD de un objeto en pose no lleva las formas
  animadas (sí las de reposo), y los pesos solo se animan por MCP o en el JSON.
- En la interfaz, mientras se ve una pose: un objeto con claves propias en esa
  animación no tiene gizmo (mandan las claves) y las claves no se editan (se
  escriben por MCP o en el JSON).
