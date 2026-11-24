//! Parámetros de cada operación en el inspector.
//!
//! El catálogo (nombres y descripciones) sale del esquema JSON de `Op`; los
//! controles se eligen por variante, con un `match` exhaustivo: una op nueva no
//! compila hasta que tenga su editor.

use std::sync::OnceLock;

use eframe::egui::{self, Id, Ui};
use modeleasy_core::{Align, Axis, BoolOp, Keep, LoftSection, OnConflict, Op, Selection, UvMode, WidthMode};

use crate::widgets::{self as w, row, Ed};

pub struct OpInfo {
    pub name: String,
    pub doc: String,
    /// Añade geometría (en vez de editar la selección).
    pub primitive: bool,
}

/// Las operaciones en el orden del esquema (primero las primitivas).
pub fn catalog() -> &'static [OpInfo] {
    static CATALOG: OnceLock<Vec<OpInfo>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let schema = serde_json::to_value(schemars::schema_for!(Op)).unwrap_or_default();
        let variants = schema["oneOf"].as_array().cloned().unwrap_or_default();
        variants
            .iter()
            .filter_map(|v| {
                Some(OpInfo {
                    name: v["properties"]["op"]["const"].as_str()?.to_string(),
                    doc: v["description"].as_str().unwrap_or("").replace('\n', " "),
                    primitive: v["properties"].get("center").is_some(),
                })
            })
            .collect()
    })
}

pub fn info(name: &str) -> Option<&'static OpInfo> {
    catalog().iter().find(|i| i.name == name)
}

/// Una op nueva con valores de partida razonables.
pub fn template(name: &str, materials: &[String], objects: &[String]) -> Result<Op, String> {
    let json = match name {
        "prism" => {
            r#"{"op":"prism","points":[[-0.5,-0.5],[0.5,-0.5],[0.5,0.5],[-0.5,0.5]]}"#.into()
        }
        "lathe" => r#"{"op":"lathe","points":[[0,0],[0.4,0],[0.3,0.6],[0.15,1],[0,1]]}"#.into(),
        "sweep" => {
            r#"{"op":"sweep","path":[[0,0,0],[0,0.6,0],[0.4,1,0]],"radius":0.08,"smooth":true}"#
                .into()
        }
        "loft" => r#"{"op":"loft","sections":[
            {"y":0,"points":[[-0.3,-0.3],[0.3,-0.3],[0.3,0.3],[-0.3,0.3]]},
            {"y":1,"points":[[-0.15,-0.15],[0.15,-0.15],[0.15,0.15],[-0.15,0.15]]}]}"#
            .into(),
        "import" => r#"{"op":"import","path":"modelo.glb"}"#.into(),
        "translate" => r#"{"op":"translate","offset":[0,0,0]}"#.into(),
        "rotate" => r#"{"op":"rotate","degrees":[0,0,0]}"#.into(),
        "scale" => r#"{"op":"scale","factor":[1,1,1]}"#.into(),
        "extrude" => r#"{"op":"extrude","distance":0.1,"select":"top"}"#.into(),
        "inset" => r#"{"op":"inset","amount":0.05,"select":"top"}"#.into(),
        "mirror" => r#"{"op":"mirror","axis":"x"}"#.into(),
        "boolean" => r#"{"op":"boolean","operation":"union"}"#.into(),
        "bevel" => r#"{"op":"bevel","amount":0.02}"#.into(),
        "array" => r#"{"op":"array","count":2,"offset":[1,0,0]}"#.into(),
        "solidify" => r#"{"op":"solidify","thickness":0.05}"#.into(),
        "simplify" => r#"{"op":"simplify","ratio":0.5}"#.into(),
        "delete" => r#"{"op":"delete","select":"top"}"#.into(),
        "tag" => r#"{"op":"tag","name":"nueva"}"#.into(),
        "mask" => r#"{"op":"mask","name":"mascara"}"#.into(),
        "paint" => r##"{"op":"paint","color":"#4caf50"}"##.into(),
        "displace" => r#"{"op":"displace","by":"0.05 * fbm(p * 4)"}"#.into(),
        "scatter" => serde_json::json!({
            "op": "scatter",
            "object": objects.first().cloned().unwrap_or_default(),
            "count": 20,
            "rotation": "360 * random(p)",
        })
        .to_string(),
        "sculpt" => r#"{"op":"sculpt","surface":{"points":[],"triangles":[]},"offsets":[]}"#.into(),
        "material" => serde_json::json!({
            "op": "material",
            "name": materials.first().cloned().unwrap_or_default(),
        })
        .to_string(),
        // El menú de añadir pone el nombre de un plugin que existe.
        "plugin" => r#"{"op":"plugin","name":"plugin"}"#.into(),
        other => format!(r#"{{"op":"{other}"}}"#),
    };
    serde_json::from_str(&json).map_err(|e| format!("{name}: {e}"))
}

/// Lo que el editor necesita saber de la escena.
pub struct OpEnv<'a> {
    pub materials: &'a [String],
    /// Los otros objetos de la escena (herramientas de boolean).
    pub objects: &'a [String],
    /// Etiquetas de la malla final del objeto, como ayuda.
    pub tags: &'a str,
    /// Carpeta de la escena (rutas de import).
    pub base_dir: Option<&'a std::path::Path>,
    /// Máscaras de la malla final del objeto, para los nodos de los campos.
    pub masks: &'a [String],
}

fn center_rotation(ui: &mut Ui, ed: &mut Ed, center: &mut [f64; 3], rotation: &mut [f64; 3]) {
    row(ui, "Centro", "center: dónde se coloca la primitiva", |ui| {
        w::numbers(ui, ed, "center", center, 0.01)
    });
    row(ui, "Giro", "rotation: grados X→Y→Z", |ui| {
        w::numbers(ui, ed, "rotation", rotation, 1.0)
    });
}

fn tag_row(ui: &mut Ui, ed: &mut Ed, id: Id, label: &str, hover: &str, tag: &mut Option<String>) {
    row(ui, label, hover, |ui| {
        w::opt_text(ui, ed, id, tag, "ninguna")
    });
}

fn pivot_row(ui: &mut Ui, ed: &mut Ed, pivot: &mut Option<[f64; 3]>) {
    row(
        ui,
        "Pivote",
        "pivot: sin marcar, el centro de la selección",
        |ui| {
            w::optional(ui, ed, pivot, [0.0; 3], |ui, ed, p| {
                w::numbers(ui, ed, "pivot", p, 0.01)
            })
        },
    );
}

fn falloff_row(ui: &mut Ui, ed: &mut Ed, falloff: &mut Option<f64>) {
    row(
        ui,
        "Caída",
        "falloff: metros alrededor de la selección que se mueven en parte (edición proporcional)",
        |ui| {
            w::optional(ui, ed, falloff, 0.2, |ui, ed, r| {
                w::number(ui, ed, "falloff", r, 0.005)
            })
        },
    );
}

fn mask_row(ui: &mut Ui, ed: &mut Ed, id: Id, mask: &mut Option<String>) {
    row(ui, "Máscara", "mask: una máscara (op mask) que escala el cambio en cada vértice", |ui| {
        w::opt_text(ui, ed, id.with("mask"), mask, "ninguna")
    });
}

/// Controles de los parámetros de `op`.
pub fn op_fields(ui: &mut Ui, ed: &mut Ed, id: Id, op: &mut Op, env: &OpEnv) {
    let tag_hover = "tag: etiqueta extra para sus caras";
    match op {
        Op::Cube {
            size,
            center,
            rotation,
            segments,
            tag,
        } => {
            row(ui, "Tamaño", "size: [x, y, z]", |ui| {
                w::numbers(ui, ed, "size", size, 0.01)
            });
            row(ui, "Divisiones", "segments: por eje", |ui| {
                w::integers(ui, ed, "segments", segments, 1)
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
        }
        Op::Plane {
            size,
            center,
            rotation,
            segments,
            tag,
        } => {
            row(ui, "Tamaño", "size: [x, z]", |ui| {
                w::numbers(ui, ed, "size", size, 0.01)
            });
            row(ui, "Divisiones", "segments: [x, z]", |ui| {
                w::integers(ui, ed, "segments", segments, 1)
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
        }
        Op::Cylinder {
            radius,
            radius_top,
            height,
            segments,
            caps,
            center,
            rotation,
            tag,
        } => {
            row(ui, "Radio", "radius", |ui| {
                w::number(ui, ed, "radius", radius, 0.005)
            });
            let r = *radius;
            row(
                ui,
                "Radio arriba",
                "radius_top: sin marcar, igual que radius; 0 = cono",
                |ui| {
                    w::optional(ui, ed, radius_top, r, |ui, ed, v| {
                        w::number(ui, ed, "radius_top", v, 0.005)
                    })
                },
            );
            row(ui, "Altura", "height", |ui| {
                w::number(ui, ed, "height", height, 0.01)
            });
            row(ui, "Lados", "segments", |ui| {
                w::integer(ui, ed, "segments", segments, 3)
            });
            row(ui, "", "caps: tapas arriba y abajo", |ui| {
                w::flag(ui, ed, caps, "Tapas")
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
        }
        Op::Sphere {
            radius,
            segments,
            rings,
            center,
            rotation,
            tag,
        } => {
            row(ui, "Radio", "radius", |ui| {
                w::number(ui, ed, "radius", radius, 0.005)
            });
            row(ui, "Meridianos", "segments", |ui| {
                w::integer(ui, ed, "segments", segments, 3)
            });
            row(ui, "Paralelos", "rings", |ui| {
                w::integer(ui, ed, "rings", rings, 2)
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
        }
        Op::Torus {
            radius,
            tube,
            segments,
            tube_segments,
            center,
            rotation,
            tag,
        } => {
            row(ui, "Radio", "radius: del centro al eje del tubo", |ui| {
                w::number(ui, ed, "radius", radius, 0.005)
            });
            row(ui, "Tubo", "tube: radio del tubo", |ui| {
                w::number(ui, ed, "tube", tube, 0.002)
            });
            row(
                ui,
                "Divisiones",
                "segments (anillo) y tube_segments (tubo)",
                |ui| {
                    w::integer(ui, ed, "segments", segments, 3);
                    w::integer(ui, ed, "tube_segments", tube_segments, 3);
                },
            );
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
        }
        Op::Prism {
            points,
            height,
            center,
            rotation,
            tag,
        } => {
            row(ui, "Altura", "height", |ui| {
                w::number(ui, ed, "height", height, 0.01)
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
            ui.weak("Contorno visto desde arriba (points)");
            w::points(ui, ed, "points", points, ["x", "z"]);
        }
        Op::Lathe {
            points,
            segments,
            caps,
            center,
            rotation,
            tag,
        } => {
            row(ui, "Lados", "segments", |ui| {
                w::integer(ui, ed, "segments", segments, 3)
            });
            row(ui, "", "caps: cierra arriba y abajo", |ui| {
                w::flag(ui, ed, caps, "Tapas")
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
            ui.weak("Perfil de abajo arriba (points)");
            w::points(ui, ed, "points", points, ["radio", "y"]);
        }
        Op::Sweep {
            path,
            points,
            radius,
            sides,
            smooth,
            segments,
            corner_radius,
            closed,
            caps,
            twist,
            taper,
            center,
            rotation,
            tag,
        } => {
            row(ui, "", "smooth: curva suave que pasa por los puntos del camino", |ui| {
                w::flag(ui, ed, smooth, "Camino suave")
            });
            if *smooth {
                row(ui, "Tramos", "segments: entre cada par de puntos del camino", |ui| {
                    w::integer(ui, ed, "segments", segments, 1)
                });
            } else {
                row(ui, "Radio esquinas", "corner_radius: arcos en las esquinas del camino (codos); 0 = vivas, en inglete", |ui| {
                    w::number_in(ui, ed, "corner_radius", corner_radius, 0.005, 0.0..=1000.0)
                });
                if *corner_radius > 0.0 {
                    row(ui, "Tramos", "segments: por cada cuarto de vuelta de una esquina redondeada", |ui| {
                        w::integer(ui, ed, "segments", segments, 1)
                    });
                }
            }
            row(ui, "", "closed: el camino vuelve al principio (anillo)", |ui| {
                w::flag(ui, ed, closed, "Cerrado")
            });
            if !*closed {
                row(ui, "", "caps: tapas al principio y al final", |ui| {
                    w::flag(ui, ed, caps, "Tapas")
                });
            }
            row(ui, "Giro", "twist: grados que gira el perfil de principio a fin", |ui| {
                w::number(ui, ed, "twist", twist, 1.0)
            });
            row(ui, "Final", "taper: escala del perfil al final", |ui| {
                w::number(ui, ed, "taper", taper, 0.01)
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
            ui.weak("Camino (path)");
            ed.scoped("path", |ed| w::points(ui, ed, "path", path, ["x", "y", "z"]));
            if points.is_empty() {
                row(ui, "Radio", "radius: del círculo que se barre (sin points)", |ui| {
                    w::number(ui, ed, "radius", radius, 0.002)
                });
                row(ui, "Lados", "sides: del círculo", |ui| {
                    w::integer(ui, ed, "sides", sides, 3)
                });
            }
            ui.weak("Perfil propio (points; vacío = círculo)");
            ed.scoped("perfil", |ed| w::points(ui, ed, "points", points, ["x", "y"]));
        }
        Op::Import {
            path,
            object,
            merge,
            quads,
            scale,
            materials,
            on_conflict,
            morphs,
            center,
            rotation,
            tag,
        } => {
            row(ui, "Archivo", "path: .glb, .gltf, .obj, .stl o una escena .json (biblioteca), relativo a la escena", |ui| {
                w::text(ui, ed, id.with("path"), path, "modelo.glb")
            });
            let assets = modeleasy_geom::import::scene_assets(&modeleasy_geom::import::resolve(env.base_dir, path));
            if !assets.is_empty() || object.is_some() {
                row(ui, "Objeto", "object: objeto de la escena .json, con sus hijos (sin él, toda la escena visible)", |ui| {
                    w::choose(ui, ed, id.with("object"), object, &assets, Some("toda la escena"))
                });
            }
            if !modeleasy_geom::import::is_scene(std::path::Path::new(path.as_str())) {
                row(ui, "Caras", "merge: junta los triángulos coplanarios vecinos en polígonos", |ui| {
                    w::flag(ui, ed, merge, "Juntar coplanarios")
                });
                row(ui, "Cuadriláteros", "quads: ángulo máximo (°) para emparejar los triángulos que quedan; 0 = no", |ui| {
                    w::number_in(ui, ed, "quads", quads, 1.0, 0.0..=180.0)
                });
            }
            row(ui, "Escala", "scale: uniforme (el .stl ya pasa de mm a m)", |ui| {
                w::number_in(ui, ed, "scale", scale, 0.01, 0.0001..=10000.0)
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
            row(ui, "Mismo nombre", "on_conflict: material del archivo (aún sin enlazar en la lista) que se llama como uno de la escena", |ui| {
                w::choose_enum(
                    ui,
                    ed,
                    id.with("on_conflict"),
                    on_conflict,
                    &[(OnConflict::Rename, "otro si es distinto"), (OnConflict::Reuse, "el de la escena")],
                )
            });
            if !materials.is_empty() {
                ui.weak("Materiales del archivo → de la escena");
            }
            for (key, value) in materials.iter_mut() {
                let mut v = Some(value.clone());
                row(ui, key, "materials: material de la escena para las caras de este material del archivo", |ui| {
                    w::choose(ui, ed, id.with(("material", key.as_str())), &mut v, env.materials, None)
                });
                if let Some(v) = v {
                    *value = v;
                }
            }
            if !morphs.is_empty() {
                ui.weak("Formas clave del archivo (pesos)");
            }
            for (key, value) in morphs.iter_mut() {
                row(ui, key, "morphs: peso de esta forma clave del archivo (las formas clave del objeto la cambian)", |ui| {
                    w::number_in(ui, ed, &format!("morphs.{key}"), value, 0.01, -1.0..=2.0)
                });
            }
        }
        Op::Loft {
            sections,
            smooth,
            segments,
            caps,
            center,
            rotation,
            tag,
        } => {
            row(ui, "", "smooth: curva suave entre secciones", |ui| {
                w::flag(ui, ed, smooth, "Suave")
            });
            if *smooth {
                row(ui, "Tramos", "segments: entre cada par de secciones", |ui| {
                    w::integer(ui, ed, "segments", segments, 1)
                });
            }
            row(ui, "", "caps: tapas abajo y arriba", |ui| {
                w::flag(ui, ed, caps, "Tapas")
            });
            center_rotation(ui, ed, center, rotation);
            tag_row(ui, ed, id.with("tag"), "Etiqueta", tag_hover, tag);
            let mut remove = None;
            let count = sections.len();
            for (i, section) in sections.iter_mut().enumerate() {
                ui.separator();
                ed.scoped(&format!("seccion{i}"), |ed| {
                    ui.horizontal(|ui| {
                        ui.weak(format!("Sección {i} a la altura"));
                        w::number(ui, ed, "y", &mut section.y, 0.01);
                        if count > 2 && w::icon(ui, true, "×", "Quitar la sección") {
                            remove = Some(i);
                        }
                    });
                    w::points(ui, ed, "points", &mut section.points, ["x", "z"]);
                    row(ui, "Inclinar", "rotation: grados X→Y→Z alrededor de (0, y, 0)", |ui| {
                        w::numbers(ui, ed, "rotation", &mut section.rotation, 1.0)
                    });
                    row(ui, "Desplazar", "offset: [x, y, z]", |ui| {
                        w::numbers(ui, ed, "offset", &mut section.offset, 0.01)
                    });
                });
            }
            if let Some(i) = remove {
                sections.remove(i);
                ed.discrete();
            }
            if ui
                .small_button("+ Sección")
                .on_hover_text("Copia la última, un poco más arriba")
                .clicked()
            {
                let last = sections.last().cloned().unwrap_or(LoftSection {
                    y: 0.0,
                    points: vec![[-0.2, -0.2], [0.2, -0.2], [0.2, 0.2], [-0.2, 0.2]],
                    rotation: [0.0; 3],
                    offset: [0.0; 3],
                });
                sections.push(LoftSection {
                    y: last.y + 0.2,
                    ..last
                });
                ed.discrete();
            }
        }
        Op::Translate { offset, falloff, mask, select } => {
            row(ui, "Desplazar", "offset: [x, y, z]", |ui| {
                w::numbers(ui, ed, "offset", offset, 0.01)
            });
            falloff_row(ui, ed, falloff);
            mask_row(ui, ed, id, mask);
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Rotate {
            degrees,
            pivot,
            falloff,
            mask,
            select,
        } => {
            row(ui, "Grados", "degrees: X→Y→Z", |ui| {
                w::numbers(ui, ed, "degrees", degrees, 1.0)
            });
            pivot_row(ui, ed, pivot);
            falloff_row(ui, ed, falloff);
            mask_row(ui, ed, id, mask);
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Scale {
            factor,
            pivot,
            falloff,
            mask,
            select,
        } => {
            row(ui, "Factor", "factor: [x, y, z]", |ui| {
                w::numbers(ui, ed, "factor", factor, 0.01)
            });
            pivot_row(ui, ed, pivot);
            falloff_row(ui, ed, falloff);
            mask_row(ui, ed, id, mask);
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Extrude {
            distance,
            direction,
            individual,
            tag,
            side_tag,
            select,
        } => {
            row(ui, "Distancia", "distance: negativa hunde", |ui| {
                w::number(ui, ed, "distance", distance, 0.005)
            });
            row(
                ui,
                "Dirección",
                "direction: sin marcar, la normal media de cada región",
                |ui| {
                    w::optional(ui, ed, direction, [0.0, 1.0, 0.0], |ui, ed, d| {
                        w::numbers(ui, ed, "direction", d, 0.01)
                    })
                },
            );
            row(ui, "", "individual: cada cara por separado", |ui| {
                w::flag(ui, ed, individual, "Cada cara por separado")
            });
            tag_row(
                ui,
                ed,
                id.with("tag"),
                "Etiqueta",
                "tag: para las caras movidas",
                tag,
            );
            tag_row(
                ui,
                ed,
                id.with("side_tag"),
                "Etiq. paredes",
                "side_tag: para las paredes nuevas",
                side_tag,
            );
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Inset {
            amount,
            depth,
            individual,
            tag,
            side_tag,
            select,
        } => {
            row(ui, "Margen", "amount: metros desde el borde", |ui| {
                w::number(ui, ed, "amount", amount, 0.002)
            });
            row(ui, "Profundidad", "depth: + saca, − hunde", |ui| {
                w::number(ui, ed, "depth", depth, 0.002)
            });
            row(
                ui,
                "",
                "individual: cada cara por separado (si no, por regiones conectadas)",
                |ui| w::flag(ui, ed, individual, "Cada cara por separado"),
            );
            tag_row(
                ui,
                ed,
                id.with("tag"),
                "Etiqueta",
                "tag: para las caras interiores",
                tag,
            );
            tag_row(
                ui,
                ed,
                id.with("side_tag"),
                "Etiq. anillo",
                "side_tag: para las caras del anillo",
                side_tag,
            );
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Bevel {
            amount,
            width_mode,
            segments,
            angle,
            tag,
            select,
        } => {
            row(ui, "Ancho", "amount: metros (lo que mida width_mode)", |ui| {
                w::number(ui, ed, "amount", amount, 0.001)
            });
            row(ui, "Mide", "width_mode: qué mide amount", |ui| {
                w::choose_enum(
                    ui,
                    ed,
                    id.with("width_mode"),
                    width_mode,
                    &[
                        (WidthMode::Offset, "lo que entra en cada cara"),
                        (WidthMode::Width, "el ancho del chaflán"),
                        (WidthMode::Depth, "la profundidad desde la arista"),
                    ],
                )
            });
            row(ui, "Tramos", "segments: 1 = chaflán; más, canto redondeado", |ui| {
                w::integer(ui, ed, "segments", segments, 1)
            });
            row(
                ui,
                "Ángulo >",
                "angle: aristas cuyas caras formen más de estos grados (sin marcar ni selección, 30)",
                |ui| {
                    w::optional(ui, ed, angle, 30.0, |ui, ed, a| {
                        w::number_in(ui, ed, "angle", a, 0.5, 0.0..=180.0);
                        ui.weak("°");
                    })
                },
            );
            tag_row(
                ui,
                ed,
                id.with("tag"),
                "Etiqueta",
                "tag: para las caras nuevas del bisel",
                tag,
            );
            ui.weak("Se biselan las aristas del borde de la selección");
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Subdivide {
            levels,
            smooth,
            crease,
            crease_angle,
            sharpness,
        } => {
            row(ui, "Niveles", "levels", |ui| {
                w::integer(ui, ed, "levels", levels, 1)
            });
            row(ui, "", "smooth: Catmull-Clark (si no, lineal)", |ui| {
                w::flag(ui, ed, smooth, "Suavizar")
            });
            row(
                ui,
                "Pliegue >",
                "crease_angle: no se redondean las aristas cuyas caras formen más de estos grados",
                |ui| {
                    w::optional(ui, ed, crease_angle, 30.0, |ui, ed, a| {
                        w::number_in(ui, ed, "crease_angle", a, 0.5, 0.0..=180.0);
                        ui.weak("°");
                    })
                },
            );
            row(
                ui,
                "Afilado",
                "sharpness: niveles que el pliegue sigue afilado (1-2 = canto algo redondeado); sin marcar, siempre",
                |ui| {
                    w::optional(ui, ed, sharpness, 2.0, |ui, ed, x| {
                        w::number_in(ui, ed, "sharpness", x, 0.05, 0.05..=10.0)
                    })
                },
            );
            row(
                ui,
                "Pliegue en",
                "crease: el borde de estas caras no se redondea",
                |ui| {
                    let mut on = crease.is_some();
                    if ui.checkbox(&mut on, "").changed() {
                        *crease = on.then(Selection::default);
                        ed.discrete();
                    }
                },
            );
            if let Some(sel) = crease {
                selection(ui, ed, id.with("crease"), sel, env);
            }
        }
        Op::Bisect {
            origin,
            normal,
            keep,
            fill,
            tag,
        } => {
            row(ui, "Origen", "origin: un punto del plano", |ui| {
                w::numbers(ui, ed, "origin", origin, 0.01)
            });
            row(ui, "Normal", "normal del plano", |ui| {
                w::numbers(ui, ed, "normal", normal, 0.01)
            });
            row(ui, "Conservar", "keep", |ui| {
                w::choose_enum(
                    ui,
                    ed,
                    id.with("keep"),
                    keep,
                    &[
                        (Keep::Both, "ambas mitades"),
                        (Keep::Above, "lado de la normal"),
                        (Keep::Below, "lado opuesto"),
                    ],
                )
            });
            row(ui, "", "fill: tapa el hueco del corte", |ui| {
                w::flag(ui, ed, fill, "Tapar")
            });
            tag_row(
                ui,
                ed,
                id.with("tag"),
                "Etiq. tapa",
                "tag: para la tapa",
                tag,
            );
        }
        Op::Boolean {
            operation,
            tag,
            object,
            select,
            ..
        } => {
            row(
                ui,
                "Operación",
                "operation: la selección es la herramienta; las piezas cerradas que toca se operan con ella",
                |ui| {
                    w::choose_enum(
                        ui,
                        ed,
                        id.with("operation"),
                        operation,
                        &[
                            (BoolOp::Union, "unir"),
                            (BoolOp::Difference, "restar"),
                            (BoolOp::Intersection, "intersecar"),
                        ],
                    )
                },
            );
            tag_row(
                ui,
                ed,
                id.with("tag"),
                "Etiqueta",
                "tag: para las caras que vienen de la selección (las paredes de un hueco)",
                tag,
            );
            row(
                ui,
                "Objeto",
                "object: otro objeto hace de herramienta, donde esté (ocúltalo si solo sirve para cortar)",
                |ui| w::choose(ui, ed, id.with("object"), object, env.objects, Some("la selección")),
            );
            if object.is_none() {
                selection(ui, ed, id.with("select"), select, env);
            }
        }
        Op::Mirror {
            axis,
            origin,
            bisect,
            select,
        } => {
            row(ui, "Eje", "axis", |ui| {
                w::choose_enum(
                    ui,
                    ed,
                    id.with("axis"),
                    axis,
                    &[(Axis::X, "X"), (Axis::Y, "Y"), (Axis::Z, "Z")],
                )
            });
            row(
                ui,
                "Origen",
                "origin: posición del plano en ese eje",
                |ui| w::number(ui, ed, "origin", origin, 0.01),
            );
            row(
                ui,
                "",
                "bisect: antes corta la selección por el plano y quita lo que pase al otro lado",
                |ui| w::flag(ui, ed, bisect, "Cortar en el plano"),
            );
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Array {
            count,
            offset,
            rotation,
            pivot,
            merge,
            select,
        } => {
            row(ui, "Copias", "count: en total, con el original", |ui| {
                w::integer(ui, ed, "count", count, 1)
            });
            row(
                ui,
                "Desplazar",
                "offset: de cada copia respecto a la anterior",
                |ui| w::numbers(ui, ed, "offset", offset, 0.01),
            );
            row(ui, "Giro", "rotation: grados de cada copia", |ui| {
                w::numbers(ui, ed, "rotation", rotation, 1.0)
            });
            row(ui, "Pivote", "pivot: centro del giro", |ui| {
                w::numbers(ui, ed, "pivot", pivot, 0.01)
            });
            row(ui, "", "merge: suelda vértices coincidentes", |ui| {
                w::flag(ui, ed, merge, "Soldar")
            });
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Scatter { object, count, density, weight, spacing, seed, align, rotation, scale, tag, select } => {
            let mut value = Some(object.clone());
            row(ui, "Objeto", "object: su malla (sus ops, sin su transformación) se copia en cada punto; ocúltalo", |ui| {
                w::choose(ui, ed, id.with("object"), &mut value, env.objects, None)
            });
            if let Some(v) = value {
                *object = v;
            }
            row(ui, "Puntos", "count: puntos al azar que se prueban", |ui| {
                w::optional(ui, ed, count, 20, |ui, ed, n| w::count(ui, ed, "count", n, 1))
            });
            row(ui, "Densidad", "density: puntos por metro cuadrado (en vez de count)", |ui| {
                w::optional(ui, ed, density, 10.0, |ui, ed, d| w::number_in(ui, ed, "density", d, 0.1, 0.001..=100000.0))
            });
            row(ui, "Peso", "weight (op_doc fields): probabilidad de 0 a 1 de que quede una copia en cada punto", |ui| {
                w::opt_field(ui, ed, id.with("weight"), weight, "todos", "scatter weight", env.masks)
            });
            row(ui, "Separación", "spacing: distancia mínima entre copias, en metros", |ui| {
                w::number_in(ui, ed, "spacing", spacing, 0.005, 0.0..=1000.0)
            });
            row(ui, "Semilla", "seed: otro número, otro reparto", |ui| w::integer(ui, ed, "seed", seed, 0));
            row(ui, "Orientar", "align: hacia dónde mira el +Y de cada copia", |ui| {
                w::choose_enum(ui, ed, id.with("align"), align, &[(Align::Normal, "normal"), (Align::Up, "arriba")])
            });
            row(ui, "Giro", "rotation (op_doc fields): grados; un número gira sobre el +Y de la copia, un vector es X→Y→Z", |ui| {
                w::opt_field(ui, ed, id.with("rotation"), rotation, "0", "scatter rotation", env.masks)
            });
            row(ui, "Escala", "scale (op_doc fields): un número escala la copia entera; un vector, cada eje", |ui| {
                w::opt_field(ui, ed, id.with("scale"), scale, "1", "scatter scale", env.masks)
            });
            tag_row(ui, ed, id.with("tag"), "Etiqueta", "tag: para las caras de las copias", tag);
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Solidify { thickness } => {
            row(ui, "Grosor", "thickness: hacia dentro", |ui| {
                w::number(ui, ed, "thickness", thickness, 0.002)
            });
        }
        Op::Smooth {
            iterations,
            factor,
            mask,
            select,
        } => {
            row(ui, "Pasadas", "iterations", |ui| {
                w::integer(ui, ed, "iterations", iterations, 1)
            });
            row(ui, "Factor", "factor: de 0 a 1", |ui| {
                w::number_in(ui, ed, "factor", factor, 0.01, 0.0..=1.0)
            });
            mask_row(ui, ed, id, mask);
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Displace { by, select } => {
            row(ui, "Desplazar", "by (op_doc fields): un número mueve cada vértice por su normal; un vector, en los ejes del objeto", |ui| {
                w::field(ui, ed, id.with("by"), by, "0.05 * fbm(p * 4)", "displace by", env.masks)
            });
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Simplify {
            ratio,
            triangles,
            error,
            attributes,
            select,
        } => {
            row(ui, "Fracción", "ratio: de los triángulos de la selección, los que quedan", |ui| {
                w::optional(ui, ed, ratio, 0.5, |ui, ed, r| {
                    w::number_in(ui, ed, "ratio", r, 0.01, 0.01..=1.0)
                })
            });
            row(ui, "Triángulos", "triangles: cuántos quedan (en vez de la fracción)", |ui| {
                w::optional(ui, ed, triangles, 500, |ui, ed, n| w::count(ui, ed, "triangles", n, 1))
            });
            row(ui, "Error máx.", "error: desviación máxima de la superficie, en metros", |ui| {
                w::optional(ui, ed, error, 0.005, |ui, ed, e| {
                    w::number_in(ui, ed, "error", e, 0.0005, 0.00001..=100.0)
                })
            });
            row(ui, "Atributos", "attributes: peso de la UV y el color frente a la forma (0 = solo la forma)", |ui| {
                w::number_in(ui, ed, "attributes", attributes, 0.05, 0.0..=10.0)
            });
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Merge { distance } => {
            row(
                ui,
                "Distancia",
                "distance: suelda vértices más cercanos",
                |ui| w::number_in(ui, ed, "distance", distance, 0.0001, 0.0..=1.0),
            );
        }
        Op::Delete { select } | Op::Flip { select } => {
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Tag {
            name,
            remove,
            select,
        } => {
            row(ui, "Etiqueta", "name", |ui| {
                w::text(ui, ed, id.with("name"), name, "nombre")
            });
            row(
                ui,
                "",
                "remove: quita la etiqueta en vez de añadirla",
                |ui| w::flag(ui, ed, remove, "Quitar"),
            );
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Uv {
            mode,
            axis,
            size,
            fit,
            rotation,
            offset,
            angle,
            margin,
            select,
        } => {
            row(ui, "Modo", "mode: cómo se calculan las UV", |ui| {
                w::choose_enum(
                    ui,
                    ed,
                    id.with("mode"),
                    mode,
                    &[
                        (UvMode::Box, "Caja"),
                        (UvMode::Plane, "Plano"),
                        (UvMode::Cylinder, "Cilindro"),
                        (UvMode::Sphere, "Esfera"),
                        (UvMode::Unwrap, "Desplegar"),
                    ],
                )
            });
            if *mode == UvMode::Unwrap {
                row(ui, "Ángulo", "angle: grados que una cara se aparta de la normal de su isla", |ui| {
                    w::number_in(ui, ed, "angle", angle, 1.0, 1.0..=90.0)
                });
                row(ui, "Margen", "margin: separación entre islas (fracción de la textura)", |ui| {
                    w::number_in(ui, ed, "margin", margin, 0.001, 0.0..=0.2)
                });
            } else {
                if matches!(mode, UvMode::Plane | UvMode::Cylinder | UvMode::Sphere) {
                    row(ui, "Eje", "axis", |ui| {
                        w::choose_enum(
                            ui,
                            ed,
                            id.with("axis"),
                            axis,
                            &[(Axis::X, "X"), (Axis::Y, "Y"), (Axis::Z, "Z")],
                        )
                    });
                }
                if *mode != UvMode::Sphere {
                    row(ui, "", "fit: estira la textura a la caja de la selección", |ui| {
                        w::flag(ui, ed, fit, "Ajustar a [0, 1]")
                    });
                    if !*fit {
                        row(ui, "Tamaño", "size: metros de una repetición de la textura", |ui| {
                            w::number_in(ui, ed, "size", size, 0.01, 0.001..=1000.0)
                        });
                    }
                }
                row(ui, "Giro", "rotation: grados", |ui| {
                    w::number(ui, ed, "rotation", rotation, 1.0)
                });
                row(ui, "Desplazar", "offset: [u, v]", |ui| {
                    w::numbers(ui, ed, "offset", offset, 0.01)
                });
            }
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Paint {
            color,
            to,
            axis,
            jitter,
            field,
            select,
        } => {
            row(ui, "Color", "color: multiplica al del material", |ui| {
                w::color(ui, ed, "color", color)
            });
            row(ui, "Hasta", "to: degradado hasta este color a lo largo del eje", |ui| {
                w::optional(ui, ed, to, *color, |ui, ed, c| w::color(ui, ed, "to", c))
            });
            row(ui, "Campo", "field (op_doc fields): con to, un número de 0 a 1 que mezcla los dos colores; sin to, multiplica el color (un número o un vector RGB lineal)", |ui| {
                w::opt_field(ui, ed, id.with("field"), field, "ninguno", "field", env.masks)
            });
            if to.is_some() && field.is_none() {
                row(ui, "Eje", "axis del degradado", |ui| {
                    w::choose_enum(
                        ui,
                        ed,
                        id.with("axis"),
                        axis,
                        &[(Axis::X, "X"), (Axis::Y, "Y"), (Axis::Z, "Z")],
                    )
                });
            }
            row(ui, "Variación", "jitter: brillo distinto en cada cara (0 a 1)", |ui| {
                w::number_in(ui, ed, "jitter", jitter, 0.01, 0.0..=1.0)
            });
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Ao {
            distance,
            samples,
            strength,
            objects,
            texture,
            select,
        } => {
            row(ui, "Textura", "texture: oclusión por píxel horneada sobre las UV (va al .glb como occlusionTexture) en vez de en el color por vértice", |ui| {
                w::flag(ui, ed, texture, "por píxel")
            });
            row(ui, "Alcance", "distance: metros; sin marcar, un cuarto del objeto", |ui| {
                w::optional(ui, ed, distance, 0.25, |ui, ed, d| {
                    w::number_in(ui, ed, "distance", d, 0.01, 0.001..=1000.0)
                })
            });
            row(ui, "Rayos", "samples por vértice", |ui| {
                w::integer(ui, ed, "samples", samples, 1)
            });
            row(ui, "Fuerza", "strength: 1 = rincones negros", |ui| {
                w::number_in(ui, ed, "strength", strength, 0.01, 0.0..=1.0)
            });
            row(ui, "Objetos", "objects: otros objetos que también tapan (el suelo, una pared), separados por comas", |ui| {
                w::text_list(ui, ed, id.with("objects"), objects, "suelo, pared")
            });
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Shade { angle, sharp, select } => {
            row(ui, "Ángulo", "angle: suave entre caras que formen menos de estos grados (0 = plano, 180 = todo suave)", |ui| {
                w::number_in(ui, ed, "angle", angle, 0.5, 0.0..=180.0);
                ui.weak("°");
            });
            row(ui, "", "sharp: el borde de la selección queda vivo", |ui| w::flag(ui, ed, sharp, "Borde vivo"));
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Sculpt { surface, offsets } => {
            ui.weak(format!("Lo esculpido a mano: {}. Se edita con el pincel (Esculpir) del inspector.", surface.summary()));
            if !surface.is_empty() && ui.button("Quitar lo esculpido").clicked() {
                *surface = modeleasy_core::SurfacePatch::default();
                offsets.clear();
                ed.discrete();
            }
        }
        Op::Mask { name, value, to, axis, falloff, field, select, paint } => {
            row(ui, "Máscara", "name: hasta 4 por objeto", |ui| {
                w::text(ui, ed, id.with("name"), name, "nombre")
            });
            if let Some(p) = paint {
                ui.weak(format!("Pintada a mano: {}. Se edita con el pincel (Máscara) del inspector.", p.surface.summary()));
                if !p.surface.is_empty() && ui.button("Quitar lo pintado").clicked() {
                    *p = modeleasy_core::MaskPaint::default();
                    ed.discrete();
                }
                return;
            }
            row(ui, "Valor", "value: de 0 a 1 (0 borra)", |ui| {
                w::number_in(ui, ed, "value", value, 0.01, 0.0..=1.0)
            });
            row(ui, "Campo", "field (op_doc fields): valor de 0 a 1 en cada esquina, por value (en vez de to)", |ui| {
                w::opt_field(ui, ed, id.with("field"), field, "ninguno", "field", env.masks)
            });
            if field.is_none() {
                row(ui, "Hasta", "to: degradado hasta este valor a lo largo del eje", |ui| {
                    w::optional(ui, ed, to, 0.0, |ui, ed, t| w::number_in(ui, ed, "to", t, 0.01, 0.0..=1.0))
                });
            }
            if to.is_some() {
                row(ui, "Eje", "axis del degradado", |ui| {
                    w::choose_enum(ui, ed, id.with("axis"), axis, &[(Axis::X, "X"), (Axis::Y, "Y"), (Axis::Z, "Z")])
                });
            }
            falloff_row(ui, ed, falloff);
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Plugin { name, params, select } => {
            let found: Vec<String> = modeleasy_geom::plugin::list(env.base_dir).into_iter().map(|(n, _)| n).collect();
            let mut value = Some(name.clone());
            row(ui, "Plugin", "name: de la carpeta plugins de la escena o de ~/.config/modeleasy/plugins", |ui| {
                w::choose(ui, ed, id.with("name"), &mut value, &found, None)
            });
            if let Some(v) = value.filter(|v| v != name) {
                *name = v;
                params.clear();
            }
            match modeleasy_geom::plugin::find(env.base_dir, name) {
                Ok(p) => {
                    if !p.description.is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(&p.description).weak()).wrap());
                    }
                    for (key, param) in &p.params {
                        let hover = if param.doc.is_empty() { key.clone() } else { format!("{key}: {}", param.doc) };
                        row(ui, key, &hover, |ui| plugin_param(ui, ed, id.with(("param", key.as_str())), key, param, params));
                    }
                    let unknown: Vec<&str> =
                        params.keys().filter(|k| !p.params.contains_key(*k)).map(String::as_str).collect();
                    if !unknown.is_empty() {
                        let color = ui.visuals().error_fg_color;
                        ui.colored_label(color, format!("El plugin no tiene: {}", unknown.join(", ")));
                    }
                }
                Err(e) => {
                    let color = ui.visuals().error_fg_color;
                    ui.add(egui::Label::new(egui::RichText::new(e).color(color).small()).wrap());
                }
            }
            selection(ui, ed, id.with("select"), select, env);
        }
        Op::Material { name, select } => {
            let mut value = Some(name.clone());
            row(ui, "Material", "name: un material de la escena", |ui| {
                w::choose(ui, ed, id.with("name"), &mut value, env.materials, None)
            });
            if let Some(v) = value {
                *name = v;
            }
            selection(ui, ed, id.with("select"), select, env);
        }
    }
}

/// Un parámetro de un plugin con el control de su tipo (el del valor por
/// defecto); el valor por defecto no se escribe en la op.
fn plugin_param(
    ui: &mut Ui,
    ed: &mut Ed,
    id: Id,
    key: &str,
    param: &modeleasy_geom::plugin::Param,
    params: &mut std::collections::BTreeMap<String, serde_json::Value>,
) {
    use serde_json::Value as Json;
    let before = params.get(key).or(param.default.as_ref()).cloned().unwrap_or(Json::Null);
    let lo = param.min.unwrap_or(f64::NEG_INFINITY);
    let hi = param.max.unwrap_or(f64::INFINITY);
    let field = format!("param.{key}");
    let integer = param.default.as_ref().is_some_and(|d| d.is_i64() || d.is_u64());
    let after = match &before {
        Json::Number(n) if integer => {
            let mut v = n.as_f64().unwrap_or(0.0).round() as i64;
            let r = ui.add_sized(
                [54.0, ui.spacing().interact_size.y],
                egui::DragValue::new(&mut v).speed(0.05).range(lo.max(-1e9) as i64..=hi.min(1e9) as i64),
            );
            if r.changed() {
                ed.drag(&field);
            }
            serde_json::json!(v)
        }
        Json::Number(n) => {
            let mut v = n.as_f64().unwrap_or(0.0);
            let speed = (v.abs() * 0.01).max(0.001);
            w::number_in(ui, ed, &field, &mut v, speed, lo..=hi);
            serde_json::Number::from_f64(v).map_or(before.clone(), Json::Number)
        }
        Json::Bool(b) => {
            let mut v = *b;
            w::flag(ui, ed, &mut v, "");
            Json::Bool(v)
        }
        Json::String(s) => {
            let mut v = s.clone();
            w::text(ui, ed, id, &mut v, "");
            Json::String(v)
        }
        Json::Array(a) if a.len() == 3 && a.iter().all(Json::is_number) => {
            let mut v = [0.0; 3];
            for (x, j) in v.iter_mut().zip(a) {
                *x = j.as_f64().unwrap_or(0.0);
            }
            w::numbers(ui, ed, &field, &mut v, 0.01);
            if v.iter().zip(a).all(|(x, j)| Some(*x) == j.as_f64()) {
                before.clone()
            } else {
                serde_json::json!(v)
            }
        }
        // Lo demás (listas, objetos, sin valor), como JSON.
        other => {
            let mut text = if other.is_null() { String::new() } else { other.to_string() };
            if w::text(ui, ed, id, &mut text, "JSON") {
                match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => Json::String(text),
                }
            } else {
                before.clone()
            }
        }
    };
    if after != before {
        if Some(&after) == param.default.as_ref() {
            params.remove(key);
        } else {
            params.insert(key.to_string(), after);
        }
    }
}

/// Texto corto de una selección.
pub fn selection_summary(sel: &Selection) -> String {
    if sel.is_all() {
        "todas las caras".into()
    } else {
        serde_json::to_string(sel).unwrap_or_default()
    }
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max - 1).chain(['…']).collect()
    }
}

fn selection(ui: &mut Ui, ed: &mut Ed, id: Id, sel: &mut Selection, env: &OpEnv) {
    let header = format!("Selección: {}", shorten(&selection_summary(sel), 34));
    // Abierta si tiene algo más que etiquetas: el resumen no lo enseñaría entero.
    let only_tags = Selection {
        tags: sel.tags.clone(),
        ..Selection::default()
    };
    egui::CollapsingHeader::new(header)
        .id_salt(id)
        .default_open(*sel != only_tags)
        .show(ui, |ui| {
            ed.scoped("select", |ed| {
                let tags_hover = if env.tags.is_empty() {
                    "Separadas por comas".to_string()
                } else {
                    format!("Separadas por comas. En la malla final: {}", env.tags)
                };
                row(ui, "Etiquetas", &format!("tags: cualquiera de ellas. {tags_hover}"), |ui| {
                    w::text_list(ui, ed, id.with("tags"), &mut sel.tags, "todas")
                });
                row(ui, "Sin etiquetas", &format!("not_tags: ninguna de ellas. {tags_hover}"), |ui| {
                    w::text_list(ui, ed, id.with("not_tags"), &mut sel.not_tags, "ninguna")
                });
                row(ui, "Normal", "normal: caras que miran hacia aquí", |ui| {
                    w::optional(ui, ed, &mut sel.normal, [0.0, 1.0, 0.0], |ui, ed, n| {
                        w::numbers(ui, ed, "normal", n, 0.01)
                    })
                });
                if sel.normal.is_some() {
                    let mut angle = sel.angle_or_default();
                    row(ui, "Tolerancia", "angle: grados de desvío con la normal", |ui| {
                        w::number_in(ui, ed, "angle", &mut angle, 0.5, 0.0..=180.0)
                    });
                    if angle != sel.angle_or_default() {
                        sel.angle = Some(angle);
                    }
                }
                for (label, field, bound) in [
                    ("Mínimo", "min", &mut sel.min),
                    ("Máximo", "max", &mut sel.max),
                ] {
                    let hover = format!(
                        "{field}: caja que debe contener el centro de la cara; un eje sin marcar queda libre"
                    );
                    row(ui, label, &hover, |ui| {
                        w::optional(ui, ed, bound, [None; 3], |_, _, _| {})
                    });
                    if let Some(b) = bound {
                        for (axis, v) in ["   x", "   y", "   z"].iter().zip(b.iter_mut()) {
                            row(ui, axis, &hover, |ui| {
                                w::optional(ui, ed, v, 0.0, |ui, ed, x| {
                                    w::number(ui, ed, field, x, 0.01)
                                })
                            });
                        }
                    }
                }
                row(ui, "Material", "material: caras con este material", |ui| {
                    w::choose(
                        ui,
                        ed,
                        id.with("material"),
                        &mut sel.material,
                        env.materials,
                        Some("cualquiera"),
                    )
                });
                row(ui, "Máscara", "mask: caras en las que esta máscara (op mask) vale 0.5 o más", |ui| {
                    w::opt_text(ui, ed, id.with("mask"), &mut sel.mask, "ninguna")
                });
                row(ui, "Campo", "field (op_doc fields): caras en las que vale 0.5 o más en su centro (n.y > 0.7, random(p) < 0.3)", |ui| {
                    w::opt_field(ui, ed, id.with("field"), &mut sel.field, "ninguno", "select field", env.masks)
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorten_keeps_short_text() {
        assert_eq!(shorten("top", 10), "top");
        assert_eq!(shorten("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn catalog_has_every_op_with_a_valid_template() {
        let names: Vec<&str> = catalog().iter().map(|i| i.name.as_str()).collect();
        assert!(names.len() >= 23, "{names:?}");
        assert_eq!(names[0], "cube");
        assert!(info("cube").unwrap().primitive);
        assert!(info("lathe").unwrap().primitive);
        assert!(!info("translate").unwrap().primitive);
        assert!(!info("bisect").unwrap().primitive);
        for i in catalog() {
            let op = template(&i.name, &["madera".into()], &["otro".into()]).unwrap();
            assert_eq!(op.name(), i.name);
            assert!(!i.doc.is_empty(), "{} sin descripción", i.name);
        }
    }

    /// Dibujar los editores sin tocar nada no debe cambiar ninguna op (un
    /// redondeo o un valor por defecto mal puesto llenaría el historial).
    #[test]
    fn drawing_without_input_changes_nothing() {
        let mut ops: Vec<Op> = catalog()
            .iter()
            .map(|i| template(&i.name, &["madera".into()], &["otro".into()]).unwrap())
            .collect();
        ops.push(
            serde_json::from_str(
                r#"{"op":"extrude","distance":0.123456789,"direction":[0,1,0],"select":
                {"tags":["a","b"],"not_tags":["c"],"normal":[0,1,0],"angle":12.5,
                 "min":[null,0.2,null],"max":[1,null,3],"material":"madera","mask":"m"}}"#,
            )
            .unwrap(),
        );
        ops.push(serde_json::from_str(r#"{"op":"cylinder","radius_top":0,"caps":false}"#).unwrap());
        ops.push(
            serde_json::from_str(r#"{"op":"import","path":"a.obj","scale":0.5,"materials":{"Mat.001":"madera"}}"#)
                .unwrap(),
        );
        let ctx = egui::Context::default();
        let env = OpEnv {
            materials: &["madera".into()],
            objects: &["otro".into()],
            tags: "top(1)",
            base_dir: None,
            masks: &[],
        };
        for frame in 0..3 {
            let mut edited = ops.clone();
            let mut ed = Ed::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (i, op) in edited.iter_mut().enumerate() {
                        op_fields(ui, &mut ed, Id::unique(("prueba", i)), op, &env);
                    }
                });
            });
            output.textures_delta.clear();
            assert_eq!(edited, ops, "fotograma {frame}");
            assert!(ed.commit().is_none(), "fotograma {frame}");
        }
    }

    #[test]
    fn primitive_templates_evaluate_closed() {
        for i in catalog()
            .iter()
            // import necesita un archivo (sus tests están en modeleasy-geom).
            .filter(|i| i.primitive && i.name != "plane" && i.name != "import")
        {
            let op = template(&i.name, &[], &[]).unwrap();
            let mesh = modeleasy_geom::eval::evaluate_ops(&[op]).unwrap();
            let r = modeleasy_geom::analyze(&mesh);
            assert!(r.issues().is_empty(), "{}: {:?}", i.name, r.issues());
        }
    }
}
