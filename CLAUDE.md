# ModelEasy: guía para Claude

Modelador 3D poligonal en Rust, controlado por IA a través de MCP. Visión general
en `README.md`.

## Al empezar una sesión
1. Lee `docs/ROADMAP.md`: **Estado actual** dice cuál es el siguiente paso y
   **Pendiente** lo que queda.
2. Revisa `git status` (trabajo a medias de una sesión cortada) y
   `git log --oneline | head`.

## Al terminar una tarea
- Pasa `cargo test --workspace` (~10 min, en segundo plano) y
  `cargo clippy --workspace --all-targets` sin avisos.
- En `docs/ROADMAP.md`: **sustituye** «Estado actual» (fecha, la tarea en 2–4
  líneas y el siguiente paso; no añadas entradas), quita la casilla de
  «Pendiente» y súmala a «Hecho» en pocas palabras. Si se descartó un enfoque
  tras probarlo, una línea en «Decisiones que no conviene repetir». Si cambia
  una limitación, actualiza «Limitaciones conocidas».
- Haz un commit con el resumen de la tarea (el detalle va en el mensaje, no en
  el ROADMAP).

## Comandos
```sh
cargo build --release          # binarios en target/release (enlace a ~/.cache/modeleasy-target)
cargo test --workspace
target/release/modeleasy render examples/casa.json -o /tmp/casa.png   # y mira la imagen
MODELEASY_SCREENSHOT=/tmp/gui.png target/release/modeleasy-gui examples/casa.json  # captura de la interfaz
```

## Convenciones del código
- Textos, errores y comentarios en español.
- La escena JSON es la única fuente de verdad: las herramientas MCP cargan, cambian,
  evalúan y solo guardan si todo es válido (`ModelEasyServer::edit`).
- Unidades en metros, Y arriba, frente hacia +Z y grados con orden Euler X→Y→Z (`modeleasy_core::euler_quat`).
- Al añadir una operación: variante en `modeleasy-core/src/ops.rs` (`deny_unknown_fields`),
  implementación en `modeleasy-geom` y caso en `eval::apply_op_with`. Documenta cada
  campo en `OPS_DOC` (`modeleasy-mcp/src/server.rs`); un test lo exige. En la
  interfaz, su editor en `modeleasy-gui/src/op_editor.rs` (el `match` no compila sin
  él) y, si tiene campos obligatorios, su plantilla en `template` (un test la evalúa).
- La lista de herramientas MCP debe ocupar menos de 18 500 caracteres (test `tool_list_stays_small`):
  sé breve en las descripciones; `OPS_DOC` documenta las ops de forma compacta.
- Las mallas nuevas se prueban con invariantes: cerradas, normales coherentes y volumen esperado.
- UV, color y máscaras van por esquina de cara (`Face::uv`, `Face::color`,
  `Face::mask` con los nombres en `Mesh::mask_names`; válidos solo si tienen la
  longitud de `verts`). Una op que cambia las esquinas de una cara usa
  `Face::set_corners`/`derived` (interpolando con `Corner::lerp`) o, si recorta
  dentro del plano, `attrs::AttrField`; `Face::reverse` en vez de `verts.reverse()`.
- `boolean` con `object` lee otro objeto: la escena se evalúa en
  `Document::evaluation_order` y las mallas de un objeto suelto con todo su
  contexto salen de `eval::evaluate_in` (no de `evaluate_prefix`).
- `import` (`geom/src/import/`): las rutas se resuelven con `eval::Context::base_dir`
  (la carpeta de la escena); `import::adopt(doc, before)` crea los materiales de
  las ops import nuevas y debe llamarse en cada sitio que edita la escena (MCP
  `edit`, GUI `SceneFile::change`, CLI). Un lector nuevo devuelve polígonos a
  `import::Builder`, que suelda y junta los coplanarios.
- Huesos y animaciones de `import` (`import/sync.rs`): los huesos del archivo se
  rehacen desde la op y las pistas `clip` se resuelven en `Animation::resolved`
  (no se guardan) con `import::refresh`, que `adopt` llama; llámalo también al
  cargar una escena (MCP `load`, GUI, CLI, escenas de la biblioteca). Quien
  recorra pistas usa `Animation::all_tracks` (o `track`/`sample`).
  Un archivo trae su rig como `FileRig` (glTF: pieles y nodos animados;
  escenas: `scene_rig`, poses muestreadas).
- Biblioteca de assets (`import/scene.rs`): `import` de una escena `.json` con
  `object`. La versión de un archivo importado es `import::file_stamp` (incluye
  lo que importa la otra escena); los ciclos se cortan con la pila `OPEN` por
  hilo, así que la evaluación de objetos debe seguir siendo secuencial.
  `catalog`/`entries` alimentan `library` (MCP, CLI) y el menú de la interfaz.
- Campos (`core/src/field.rs`): el texto es lo que se guarda; `field::Tree` lo
  lee y lo reescribe (`to_source`) para los nodos de la interfaz
  (`modeleasy-gui/src/field_nodes.rs`). Una función nueva va en `FUNCTIONS`,
  `kind_of`, la evaluación, `Tree::call_template` y los `GROUPS` de los nodos
  (los tests lo comprueban).
- Plugins (`geom/src/plugin.rs`, op `plugin`): manifiesto con `ops` (macro con
  `$parámetros` y `"=expr"`) o `command` (programa por stdin/stdout, solo desde
  `plugin::user_folders`, nunca desde la carpeta de la escena). Su versión
  (`plugin::stamp`) entra en `eval::op_key` y en `EvaluatedScene::plugins`; la
  interfaz vigila `plugin::scene_files`. Los tests añaden carpetas de confianza
  con `plugin::trust` (no con variables de entorno, que comparten los hilos).
- `modeleasy-gui`: el inspector edita una copia de la escena y la entrega a `SceneFile`
  (`edit` agrupa arrastres con una clave, `apply` es un paso propio); `SceneFile` solo
  guarda revisiones que evaluaron bien. Las ediciones de nombres que tocan referencias
  van en `modeleasy_core::Document` (`rename_object`, `rename_material`, `remove_object`)
  para que GUI y MCP hagan lo mismo.
- `modeleasy-gui`: la escena se evalúa en un hilo (`worker::Latest`, la última petición
  gana) y el resultado se aplica en `sync_scene`; nada pesado en el hilo de la interfaz.
  Las selecciones se aplican al final del fotograma (`apply_selection`) para que el
  inspector entregue antes el texto en edición. Los arrastres del gizmo usan
  `SceneFile::edit_gesture` (un paso de deshacer por gesto).
- Booleanas con `manifold-rust` (Rust puro): cada triángulo lleva su cara original
  en `face_id` para recuperar polígonos, etiquetas y materiales (`geom/src/boolean.rs`).
- Ediciones a mano (`core/src/surface.rs`, `geom/src/surface.rs`): se guardan como
  `SurfacePatch` (trozo de superficie) con valores por punto, nunca por índice de
  vértice, y se leen con `surface::locate_all`. Los pinceles (`geom/src/brush.rs`,
  sesiones y `*_start`/`*_store`) los comparten la interfaz (`app/brush.rs`) y MCP
  (`update_object` `brush`); MCP conserva `paint`, `cage_offsets` y `sculpt` al
  reemplazar esqueleto, bake o formas sin nombrarlos.
- `modeleasy-render`: el path tracer (`trace.rs`) usa los triángulos de `preview::prepare`;
  una propiedad nueva de material debe leerse en `rasterize` y en `TraceScene::surface`.
  Pruébalo con escenas pequeñas (64 px, pocas muestras) y mira la imagen con `--quality`.
  Los mapas de imagen de un material se hornean en `texture::bake_material` (canales de
  `TextureImage`) y de ahí los leen vistas, trazado, visor (capas de `geometry.rs`), `.glb` y `.obj`.
- `modeleasy-gui`: la textura del visor se dibuja por una vista sRGB y egui la lee con una
  vista `Rgba8Unorm` (espera bytes ya en gamma). Revisa los cambios visuales con una captura.
- Rigging (`core/src/rig.rs`, `geom/src/skin.rs`, `geom/src/anim.rs`): los pesos se
  calculan en `evaluate` (`EvaluatedObject::skin`, reutilizados si no cambian malla
  ni esqueleto); una pose es `anim::pose_scene` sobre la escena evaluada (las vistas
  previas con `PreviewOptions::pose`). La interfaz guarda la escena en reposo para
  reutilizar mallas e informes y dibuja la posada (`build_cached(posed, rest…)`).
  El `.glb` se comprueba reproduciéndolo como un motor (`play_glb` en los tests de `glb.rs`).
  La interfaz edita claves en `app/timeline.rs` (con `Track::set_key`/`move_keys`); el gizmo
  escribe a través de `GizmoEdit` (reposo, claves del objeto o del hueso).
