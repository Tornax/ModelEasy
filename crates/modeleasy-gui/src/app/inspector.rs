//! Inspector editable: escena y materiales sin selección; con un objeto, su
//! transformación, su material y sus operaciones.
//!
//! Se edita una copia de la escena y, si cambió, se entrega a `SceneFile`
//! como un paso de deshacer. El guardado espera a que la escena evalúe bien.

use std::sync::Arc;

use eframe::egui::{self, Id, RichText, Ui};
use modeleasy_core::{
    AlphaMode, Bake, BakeMap, Bone, Collision, Constraint, CollisionShape, Color, Document, EnvPreset, Environment, Lod, Material, Object,
    Op, Pattern, Pivot, PivotAnchor, RotationLimits, Skeleton, Space, Texture, UvTransform, WeightMode,
};

use super::{fmt_num, Action, ModelEasyApp, ERROR, OK, SELECTED};
use crate::op_editor::{self, OpEnv};
use crate::widgets::{self as w, row, Commit, Ed};

impl ModelEasyApp {
    pub(super) fn inspector(&mut self, ui: &mut Ui) {
        let Some(doc) = self.file.doc.clone() else {
            ui.weak("Sin escena");
            return;
        };
        let mut draft = doc.clone();
        let mut ed = Ed::default();
        self.hover_op = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.file.is_dirty() && self.eval_error.is_some() {
                    ui.colored_label(
                        ERROR,
                        "Sin guardar: la escena no es válida (Ctrl+Z deshace el cambio)",
                    );
                    ui.add_space(4.0);
                }
                match self.selected.clone().and_then(|n| doc.object_index(&n)) {
                    Some(i) => self.object_inspector(ui, &mut ed, &mut draft, i),
                    None => self.scene_inspector(ui, &mut ed, &mut draft),
                }
            });
        if draft != doc {
            match ed.commit() {
                Some(Commit::Drag(key)) => self.file.edit(&key, |d| *d = draft),
                Some(Commit::Discrete) | None => self.file.apply(|d| *d = draft),
            }
        }
        if let Some(msg) = ed.status {
            self.status = msg;
        }
    }

    fn object_inspector(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize) {
        let name = doc.objects[index].name.clone();
        let materials: Vec<String> = doc.materials.iter().map(|m| m.name.clone()).collect();
        let id = Id::unique(("objeto", &name));
        ed.scope = name.clone();

        // Nombre (renombra también las referencias).
        let mut new_name = name.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new("•").color(SELECTED));
            ui.style_mut().override_text_style = Some(egui::TextStyle::Heading);
            w::text(ui, ed, id.with("nombre"), &mut new_name, "nombre");
        });
        if new_name != name {
            match doc.rename_object(&name, &new_name) {
                Ok(()) => self.selected = Some(new_name.clone()),
                Err(e) => ed.status = Some(e),
            }
        }
        let parents: Vec<String> = {
            let below = doc.descendants(&new_name);
            doc.objects
                .iter()
                .map(|o| o.name.clone())
                .filter(|n| *n != new_name && !below.contains(&n.as_str()))
                .collect()
        };
        let obj = &mut doc.objects[index];

        ui.add_space(4.0);
        row(
            ui,
            "Padre",
            "parent: su transformación es relativa a la del padre",
            |ui| {
                w::choose(
                    ui,
                    ed,
                    id.with("padre"),
                    &mut obj.parent,
                    &parents,
                    Some("ninguno"),
                )
            },
        );
        row(ui, "Posición", "position: metros", |ui| {
            w::numbers(ui, ed, "position", &mut obj.position, 0.01)
        });
        row(
            ui,
            "Rotación",
            "rotation: grados, primero X, luego Y y luego Z",
            |ui| w::numbers(ui, ed, "rotation", &mut obj.rotation, 1.0),
        );
        row(ui, "Escala", "scale", |ui| {
            w::numbers(ui, ed, "scale", &mut obj.scale, 0.01)
        });
        row(
            ui,
            "Material",
            "material: el de las caras sin uno propio",
            |ui| {
                w::choose(
                    ui,
                    ed,
                    id.with("material"),
                    &mut obj.material,
                    &materials,
                    Some("ninguno"),
                )
            },
        );
        row(
            ui,
            "Suavizado",
            "smooth_angle: sombreado suave entre caras que formen menos de este ángulo; sin marcar, plano. Solo en las caras sin sombreado propio (op shade, import)",
            |ui| {
                w::optional(ui, ed, &mut obj.smooth_angle, 30.0, |ui, ed, a| {
                    w::number_in(ui, ed, "smooth_angle", a, 0.5, 0.0..=180.0);
                    ui.weak("°");
                })
            },
        );
        row(ui, "", "visible", |ui| {
            w::flag(ui, ed, &mut obj.visible, "Visible")
        });
        if obj.instance_of.is_none() {
            pivot_rows(ui, ed, id, obj);
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Duplicar").on_hover_text("Ctrl+D").clicked() {
                self.action = Some(Action::Duplicate(new_name.clone()));
            }
            if ui
                .button("Borrar")
                .on_hover_text("Supr (con sus hijos)")
                .clicked()
            {
                self.action = Some(Action::Delete(new_name.clone()));
            }
            if obj.scale != [1.0; 3]
                && ui
                    .button("Aplicar escala")
                    .on_hover_text("La pasa a la malla y a los hijos: queda en 1 sin que nada se mueva")
                    .clicked()
            {
                self.action = Some(Action::ApplyScale(new_name.clone()));
            }
        });

        // El material del objeto, editable aquí mismo.
        if let Some(mi) = obj
            .material
            .as_deref()
            .and_then(|m| doc.materials.iter().position(|x| x.name == m))
        {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(format!("Material «{}»", doc.materials[mi].name))
                .id_salt(id.with("editar material"))
                .show(ui, |ui| {
                    ed.scoped("material", |ed| material_fields(ui, ed, doc, mi));
                });
        }

        if let Some(index) = doc.object_index(&new_name) {
            self.bake_section(ui, ed, doc, index);
            self.lod_section(ui, ed, doc, index);
            self.collision_section(ui, ed, doc, index);
            self.skeleton_section(ui, ed, doc, index);
            self.shape_keys_section(ui, ed, doc, index, &materials);
            self.brush_section(ui, ed, doc, index);
        }

        self.mesh_report(ui, &new_name);

        ui.add_space(8.0);
        let Some(index) = doc.object_index(&new_name) else {
            return;
        };
        if let Some(src) = doc.objects[index].instance_of.clone() {
            ui.weak(format!("Instancia: usa la malla de «{src}»"));
            if ui
                .button("Hacerlo independiente")
                .on_hover_text("Copia las operaciones del original para editarlas aparte")
                .clicked()
            {
                let ops = doc.object(&src).map(|o| o.ops.clone()).unwrap_or_default();
                let o = &mut doc.objects[index];
                o.instance_of = None;
                o.ops = ops;
                ed.discrete();
            }
            return;
        }
        self.ops_list(ui, ed, doc, index, &materials);
    }

    /// Horneado a textura del objeto (`bake`) y el resumen del último cálculo.
    fn bake_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize) {
        let obj = &doc.objects[index];
        let id = Id::unique(("horneado", &obj.name));
        if let Some(src) = obj.instance_of.as_deref() {
            if doc.object(src).is_some_and(|o| o.bake.is_some()) {
                ui.add_space(6.0);
                ui.weak(format!("Horneado: usa los mapas de «{src}»"));
            }
            return;
        }
        let note = self.geometry.bake_notes.get(&index).cloned();
        let title = match &obj.bake {
            Some(b) => {
                let maps: Vec<&str> = b.maps().iter().map(|m| m.name()).collect();
                format!("Horneado: {}", maps.join("+"))
            }
            None => "Horneado".to_string(),
        };
        ui.add_space(6.0);
        egui::CollapsingHeader::new(title)
            .id_salt(id)
            .default_open(obj.bake.is_some())
            .show(ui, |ui| {
                // Jaulas posibles: smooth o cualquier otro objeto.
                let cages: Vec<String> = std::iter::once(Bake::SMOOTH_CAGE.to_string())
                    .chain(doc.objects.iter().filter(|o| o.name != doc.objects[index].name).map(|o| o.name.clone()))
                    .collect();
                ed.scoped("bake", |ed| {
                    let obj = &mut doc.objects[index];
                    row(
                        ui,
                        "",
                        "bake: pasa a una textura sobre las UV del objeto el detalle de otros \
                         (normal), su oclusión (ao) y su color; necesita la op uv con mode unwrap",
                        |ui| {
                            let mut on = obj.bake.is_some();
                            if ui.checkbox(&mut on, "Hornear a textura").changed() {
                                obj.bake = on.then(|| Bake::new(Vec::new()));
                                ed.discrete();
                            }
                        },
                    );
                    let Some(bake) = &mut obj.bake else {
                        // Una op ao con texture hornea sin bake.
                        match &note {
                            Some(Ok(text)) => {
                                ui.weak(format!("ao con texture: {text}"));
                            }
                            Some(Err(e)) => {
                                ui.colored_label(ERROR, e);
                            }
                            None => {}
                        }
                        return;
                    };
                    row(
                        ui,
                        "Desde",
                        "from: objetos de alto detalle superpuestos (suelen estar ocultos), \
                         separados por comas; vacío = el propio objeto (ao y color)",
                        |ui| w::text_list(ui, ed, id.with("from"), &mut bake.from, "objeto_alto"),
                    );
                    row(ui, "Mapas", "maps: normal (necesita Desde), ao y color", |ui| {
                        let current = bake.maps();
                        let mut chosen = current.clone();
                        for (map, text) in [
                            (BakeMap::Normal, "normal"),
                            (BakeMap::Ao, "ao"),
                            (BakeMap::Color, "color"),
                        ] {
                            let mut on = current.contains(&map);
                            let enabled = map != BakeMap::Normal || !bake.from.is_empty();
                            if ui.add_enabled(enabled, egui::Checkbox::new(&mut on, text)).changed() {
                                chosen.retain(|m| *m != map);
                                if on {
                                    chosen.push(map);
                                }
                            }
                        }
                        if chosen != current && !chosen.is_empty() {
                            bake.maps = chosen;
                            ed.discrete();
                        }
                    });
                    // Sin from, un mapa normal pedido antes dejaría la escena inválida.
                    if bake.from.is_empty() && bake.maps.contains(&BakeMap::Normal) {
                        bake.maps.retain(|m| *m != BakeMap::Normal);
                        if bake.maps.is_empty() {
                            bake.maps.push(BakeMap::Ao);
                        }
                    }
                    // Lo mismo con la jaula y los grupos.
                    if bake.from.is_empty() {
                        bake.cage.clear();
                        bake.match_groups.clear();
                    }
                    row(ui, "Tamaño", "size: lado de las imágenes en píxeles", |ui| {
                        let mut size = bake.size();
                        let options: Vec<(u32, String)> =
                            (6..=12).map(|k| (1u32 << k, format!("{} px", 1u32 << k))).collect();
                        let options: Vec<(u32, &str)> =
                            options.iter().map(|(v, t)| (*v, t.as_str())).collect();
                        w::choose_enum(ui, ed, id.with("size"), &mut size, &options);
                        bake.size = if size == 1024 { 0 } else { size };
                    });
                    row(
                        ui,
                        "Distancia",
                        "distance: metros entre esta superficie y la de Desde; sin marcar, \
                         el 5 % del objeto",
                        |ui| {
                            let mut d = (bake.distance > 0.0).then_some(bake.distance);
                            w::optional(ui, ed, &mut d, 0.05, |ui, ed, d| {
                                w::number_in(ui, ed, "distance", d, 0.005, 0.0001..=1000.0)
                            });
                            bake.distance = d.unwrap_or(0.0);
                        },
                    );
                    if !bake.from.is_empty() {
                        row(
                            ui,
                            "Jaula",
                            "cage: de dónde salen los rayos. normal: a Distancia por la normal \
                             interpolada; smooth: por la normal media de cada vértice (sin cortes \
                             en las aristas duras); un objeto: otro con la misma topología que este \
                             (una instancia escalada, oculta)",
                            |ui| {
                                let mut cage = (!bake.cage.is_empty()).then(|| bake.cage.clone());
                                w::choose(ui, ed, id.with("cage"), &mut cage, &cages, Some("normal"));
                                bake.cage = cage.unwrap_or_default();
                            },
                        );
                        row(
                            ui,
                            "Grupos",
                            "match: etiquetas de las caras de este objeto, separadas por comas; \
                             cada grupo solo ve las caras de Desde con esa etiqueta o el objeto \
                             con ese nombre (piezas cercanas que no se mezclan)",
                            |ui| w::text_list(ui, ed, id.with("match"), &mut bake.match_groups, "rueda, cuerpo"),
                        );
                    }
                    if bake.has(BakeMap::Ao) {
                        row(
                            ui,
                            "Alcance ao",
                            "ao_distance: metros de los rayos de la oclusión; sin marcar, \
                             un cuarto del objeto",
                            |ui| {
                                let mut d = (bake.ao_distance > 0.0).then_some(bake.ao_distance);
                                w::optional(ui, ed, &mut d, 0.25, |ui, ed, d| {
                                    w::number_in(ui, ed, "ao_distance", d, 0.01, 0.001..=1000.0)
                                });
                                bake.ao_distance = d.unwrap_or(0.0);
                            },
                        );
                        row(ui, "Rayos", "samples: rayos por píxel de la oclusión", |ui| {
                            let mut s = bake.samples();
                            w::integer(ui, ed, "samples", &mut s, 1);
                            let s = s.min(1024);
                            bake.samples = if s == 32 { 0 } else { s };
                        });
                    }
                    match &note {
                        Some(Ok(text)) => {
                            ui.weak(format!("En el visor: {text}"));
                        }
                        Some(Err(e)) => {
                            ui.colored_label(ERROR, e);
                        }
                        None => {}
                    }
                });
            });
    }

    /// Niveles de detalle (`lod`) y presupuesto de triángulos.
    fn lod_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize) {
        let obj = &doc.objects[index];
        let id = Id::unique(("lod", &obj.name));
        if obj.instance_of.is_some() {
            return;
        }
        let note = self.geometry.lod_notes.get(&index).cloned();
        let title = match &obj.lod {
            Some(l) => format!("Niveles de detalle: {}", l.levels().len()),
            None => "Niveles de detalle".to_string(),
        };
        egui::CollapsingHeader::new(title)
            .id_salt(id)
            .default_open(obj.lod.is_some())
            .show(ui, |ui| {
                ed.scoped("lod", |ed| {
                    let obj = &mut doc.objects[index];
                    row(
                        ui,
                        "",
                        "lod: copias simplificadas de la malla (conservan UV, costuras y materiales) \
                         que se exportan con el objeto; el selector LOD de la barra las muestra",
                        |ui| {
                            let mut on = obj.lod.is_some();
                            if ui.checkbox(&mut on, "Generar LOD").changed() {
                                obj.lod = on.then(|| Lod { levels: Vec::new(), budget: 0 });
                                ed.discrete();
                            }
                        },
                    );
                    let Some(lod) = &mut obj.lod else {
                        return;
                    };
                    let mut levels = lod.levels();
                    let mut changed = false;
                    for k in 0..levels.len() {
                        let upper = if k == 0 { 0.99 } else { levels[k - 1] - 0.01 };
                        let lower = levels.get(k + 1).map_or(0.01, |n| n + 0.01);
                        row(
                            ui,
                            &format!("LOD{}", k + 1),
                            "levels: fracción de los triángulos del objeto que conserva",
                            |ui| {
                                let mut v = levels[k];
                                w::number_in(ui, ed, "levels", &mut v, 0.005, lower..=upper.max(lower));
                                if v != levels[k] {
                                    levels[k] = (v * 1000.0).round() / 1000.0;
                                    changed = true;
                                }
                            },
                        );
                    }
                    ui.horizontal(|ui| {
                        if levels.len() < 6 && ui.small_button("+ nivel").clicked() {
                            let last = *levels.last().unwrap_or(&1.0);
                            levels.push((last * 0.5 * 1000.0).round().max(1.0) / 1000.0);
                            changed = true;
                            ed.discrete();
                        }
                        if levels.len() > 1 && ui.small_button("− nivel").clicked() {
                            levels.pop();
                            changed = true;
                            ed.discrete();
                        }
                    });
                    if changed {
                        lod.levels = if levels == Lod::DEFAULT_LEVELS { Vec::new() } else { levels };
                    }
                    row(
                        ui,
                        "Presupuesto",
                        "budget: triángulos máximos del objeto (LOD0); se avisa si se pasa",
                        |ui| {
                            let mut b = (lod.budget > 0).then_some(lod.budget);
                            w::optional(ui, ed, &mut b, 2000, |ui, ed, n| w::count(ui, ed, "budget", n, 1));
                            lod.budget = b.unwrap_or(0);
                        },
                    );
                    if let Some(text) = &note {
                        for (k, part) in text.split(" · ").enumerate() {
                            let label = if k == 0 { part.to_string() } else { format!("  {part}") };
                            if part.contains('!') {
                                ui.colored_label(ERROR, label);
                            } else {
                                ui.weak(label);
                            }
                        }
                    }
                });
            });
    }

    /// Malla de colisión (`collision`).
    fn collision_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize) {
        let obj = &doc.objects[index];
        if obj.instance_of.is_some() {
            return;
        }
        let id = Id::unique(("colision", &obj.name));
        let note = self.geometry.collision_notes.get(&index).cloned();
        let title = match &obj.collision {
            Some(c) => format!("Colisión: {}", c.shape.name()),
            None => "Colisión".to_string(),
        };
        egui::CollapsingHeader::new(title)
            .id_salt(id)
            .default_open(obj.collision.is_some())
            .show(ui, |ui| {
                ed.scoped("collision", |ed| {
                    let obj = &mut doc.objects[index];
                    row(
                        ui,
                        "",
                        "collision: piezas para la física del motor; van en el .glb y la casilla \
                         Colisión de la barra las muestra",
                        |ui| {
                            let mut on = obj.collision.is_some();
                            if ui.checkbox(&mut on, "Malla de colisión").changed() {
                                obj.collision = on.then(Collision::default);
                                ed.discrete();
                            }
                        },
                    );
                    let Some(c) = &mut obj.collision else {
                        return;
                    };
                    row(
                        ui,
                        "Forma",
                        "shape: box (caja), hull (una envolvente convexa), convex (varias que siguen \
                         los huecos) o mesh (la malla; solo cuerpos estáticos)",
                        |ui| {
                            w::choose_enum(
                                ui,
                                ed,
                                id.with("shape"),
                                &mut c.shape,
                                &[
                                    (CollisionShape::Box, "caja"),
                                    (CollisionShape::Hull, "envolvente"),
                                    (CollisionShape::Convex, "varias envolventes"),
                                    (CollisionShape::Mesh, "malla"),
                                ],
                            )
                        },
                    );
                    if matches!(c.shape, CollisionShape::Hull | CollisionShape::Convex) {
                        row(ui, "Vértices", "max_vertices: como mucho en cada envolvente", |ui| {
                            let mut v = c.max_vertices() as u32;
                            w::integer(ui, ed, "max_vertices", &mut v, 8);
                            let v = v.clamp(8, 255);
                            c.max_vertices = if v == 32 { 0 } else { v };
                        });
                    }
                    if c.shape == CollisionShape::Convex {
                        row(ui, "Piezas", "max_hulls: envolventes como mucho", |ui| {
                            let mut n = c.max_hulls() as u32;
                            w::integer(ui, ed, "max_hulls", &mut n, 1);
                            let n = n.clamp(1, 64);
                            c.max_hulls = if n == 8 { 0 } else { n };
                        });
                        row(
                            ui,
                            "Aire",
                            "concavity: volumen vacío tolerado en cada envolvente, fracción del objeto",
                            |ui| {
                                let mut a = c.concavity();
                                w::number_in(ui, ed, "concavity", &mut a, 0.002, 0.001..=0.5);
                                c.concavity = if (a - 0.03).abs() < 1e-9 { 0.0 } else { a };
                            },
                        );
                    }
                    if let Some(text) = &note {
                        if text.contains('!') {
                            ui.colored_label(ERROR, text);
                        } else {
                            ui.weak(text);
                        }
                    }
                });
            });
    }

    /// Esqueleto del objeto (huesos, pesos) y, si su padre tiene uno, el hueso
    /// al que va pegado.
    fn skeleton_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize) {
        let name = doc.objects[index].name.clone();
        let id = Id::unique(("esqueleto", &name));
        // Pegado a un hueso del padre.
        let parent_bones: Option<Vec<String>> = doc.objects[index]
            .parent
            .as_deref()
            .and_then(|p| doc.skeleton_named(p))
            .map(|sk| sk.bones.iter().map(|b| b.name.clone()).collect());
        if let Some(bones) = parent_bones {
            ed.scoped("bone", |ed| {
                row(ui, "Hueso", "bone: el hueso del padre al que va pegado (lo sigue al animarse)", |ui| {
                    w::choose(ui, ed, id.with("pegado"), &mut doc.objects[index].bone, &bones, Some("ninguno"));
                });
            });
        }
        let obj = &doc.objects[index];
        if let Some(source) = &obj.instance_of {
            if let Some(sk) = doc.skeleton_of(index) {
                ui.weak(format!("Esqueleto de '{source}' ({} huesos): se anima con sus propias pistas", sk.bones.len()));
            }
            return;
        }
        let title = match &obj.skeleton {
            Some(sk) => format!("Esqueleto: {} huesos", sk.bones.len()),
            None => "Esqueleto".to_string(),
        };
        let bbox = self.scene.as_ref().and_then(|s| s.get(&name)).and_then(|o| o.mesh.bbox());
        let report = self.scene.as_ref().and_then(|s| modeleasy_geom::report::skin_report(doc, s, &name));
        let mut rename: Option<(String, String)> = None;
        let from_file = modeleasy_geom::import::imported_bones(doc, index);
        // Objetos a los que puede mirar: ni él ni lo que cuelga de él.
        let mine = doc.descendants(&name);
        let watchable: Vec<String> =
            doc.objects.iter().filter(|o| o.name != name && !mine.contains(&o.name.as_str())).map(|o| o.name.clone()).collect();
        egui::CollapsingHeader::new(title)
            .id_salt(id)
            .default_open(obj.skeleton.is_some())
            .show(ui, |ui| {
                ed.scoped("skeleton", |ed| {
                    let obj = &mut doc.objects[index];
                    row(
                        ui,
                        "",
                        "skeleton: huesos que deforman la malla (pesos automáticos); se animan con la \
                         línea de tiempo y van en el .glb",
                        |ui| {
                            let mut on = obj.skeleton.is_some();
                            if ui.checkbox(&mut on, "Huesos").changed() {
                                obj.skeleton = on.then(|| {
                                    // Un hueso de abajo arriba por el centro de la malla.
                                    let (lo, hi) = bbox.unwrap_or((glam::DVec3::ZERO, glam::DVec3::Y));
                                    let c = (lo + hi) * 0.5;
                                    Skeleton {
                                        bones: vec![Bone::new("raiz", [c.x, lo.y, c.z], [c.x, hi.y, c.z])],
                                        weights: WeightMode::Heat,
                                        assign: Vec::new(),
                                        constraints: Vec::new(),
                                        paint: None,
                                    }
                                });
                                ed.discrete();
                            }
                        },
                    );
                    let Some(sk) = &mut obj.skeleton else { return };
                    row(
                        ui,
                        "Pesos",
                        "weights: heat (suaves, para personajes), rigid (cada pieza suelta con un hueso: máquinas), \
                         voxel (por el volumen: piezas que se atraviesan, como ropa sobre el cuerpo) \
                         o imported (los del archivo de la op import; lo que no esté en él, por calor)",
                        |ui| {
                            w::choose_enum(
                                ui,
                                ed,
                                id.with("pesos"),
                                &mut sk.weights,
                                &[
                                    (WeightMode::Heat, "suaves (heat)"),
                                    (WeightMode::Rigid, "rígidos por pieza"),
                                    (WeightMode::Voxel, "por volumen (voxel)"),
                                    (WeightMode::Imported, "del archivo (imported)"),
                                ],
                            )
                        },
                    );
                    if !from_file.is_empty() {
                        ui.weak(format!(
                            "{} huesos vienen del import: se rehacen con la op (se conservan roll, giro repartido y límites)",
                            from_file.len()
                        ));
                    }
                    let names: Vec<String> = sk.bones.iter().map(|b| b.name.clone()).collect();
                    let mut remove = None;
                    for (k, bone) in sk.bones.iter_mut().enumerate() {
                        let bid = id.with(("hueso", k));
                        egui::CollapsingHeader::new(&bone.name).id_salt(bid).show(ui, |ui| {
                            ed.scoped(&format!("bone{k}"), |ed| {
                                row(ui, "Nombre", "Renombrarlo sigue sus pistas y los objetos pegados", |ui| {
                                    let mut n = bone.name.clone();
                                    if w::text(ui, ed, bid.with("nombre"), &mut n, "nombre") && !n.is_empty() {
                                        rename = Some((bone.name.clone(), n));
                                    }
                                });
                                let others: Vec<String> = names.iter().filter(|n| **n != bone.name).cloned().collect();
                                row(ui, "Padre", "parent: el hueso que lo arrastra", |ui| {
                                    w::choose(ui, ed, bid.with("padre"), &mut bone.parent, &others, Some("ninguno"));
                                });
                                row(ui, "Cabeza", "head: la articulación (gira sobre ella), en la malla", |ui| {
                                    w::numbers(ui, ed, "head", &mut bone.head, 0.01);
                                });
                                row(ui, "Cola", "tail: la punta", |ui| {
                                    w::numbers(ui, ed, "tail", &mut bone.tail, 0.01);
                                });
                                row(
                                    ui,
                                    "Roll",
                                    "roll: grados sobre su eje; con él, el hueso tiene ejes propios (+Y a la punta, como Blender) y sus claves de giro y escala van en ellos",
                                    |ui| {
                                        w::optional(ui, ed, &mut bone.roll, 0.0, |ui, ed, v| {
                                            w::number(ui, ed, "roll", v, 1.0)
                                        })
                                    },
                                );
                                row(
                                    ui,
                                    "Giro repartido",
                                    "twist_segments: huesos intermedios (2 a 8) que reparten el giro sobre su eje, \
                                     de nada en la cabeza al del hijo de la punta (la mano): evitan que el antebrazo \
                                     se estrangule al girar la muñeca",
                                    |ui| {
                                        let mut on = bone.twist_segments > 0;
                                        if ui.checkbox(&mut on, "").changed() {
                                            bone.twist_segments = if on { 3 } else { 0 };
                                            ed.discrete();
                                        }
                                        if bone.twist_segments > 0 {
                                            let mut n = bone.twist_segments as u32;
                                            w::integer(ui, ed, "twist_segments", &mut n, 2);
                                            bone.twist_segments = (n as usize).min(modeleasy_core::MAX_TWIST_SEGMENTS);
                                            ui.weak("segmentos");
                                        }
                                    },
                                );
                                row(ui, "", "deform: false para huesos de control que no mueven vértices", |ui| {
                                    w::flag(ui, ed, &mut bone.deform, "Deforma la malla");
                                });
                                row(
                                    ui,
                                    "Límites",
                                    "limits: grados X→Y→Z (en los ejes de sus claves) entre los que puede girar desde \
                                     el reposo; claves, IK y restricciones no lo sacan de ellos (rodilla: solo X)",
                                    |ui| {
                                        let free = RotationLimits { min: [-180.0; 3], max: [180.0; 3] };
                                        w::optional(ui, ed, &mut bone.limits, free, |ui, _, _| {
                                            ui.weak("mín. / máx. abajo");
                                        });
                                    },
                                );
                                if let Some(l) = &mut bone.limits {
                                    row(ui, "  mín.", "limits.min: grados en X, Y y Z", |ui| {
                                        w::numbers(ui, ed, "limits", &mut l.min, 1.0);
                                    });
                                    row(ui, "  máx.", "limits.max: grados en X, Y y Z", |ui| {
                                        w::numbers(ui, ed, "limits", &mut l.max, 1.0);
                                    });
                                    for k in 0..3 {
                                        l.min[k] = l.min[k].clamp(-180.0, 180.0);
                                        l.max[k] = l.max[k].clamp(l.min[k], 180.0);
                                    }
                                }
                                if ui.small_button("Borrar hueso").clicked() {
                                    remove = Some(k);
                                }
                            });
                        });
                    }
                    if let Some(k) = remove.filter(|_| sk.bones.len() > 1) {
                        let gone = sk.bones.remove(k);
                        // Sus hijos pasan a su padre; las restricciones que lo nombran se van.
                        for b in &mut sk.bones {
                            if b.parent.as_deref() == Some(gone.name.as_str()) {
                                b.parent = gone.parent.clone();
                            }
                        }
                        sk.constraints.retain(|c| !c.bone_refs().contains(&gone.name.as_str()));
                        ed.discrete();
                    }
                    if ui.button("Añadir hueso").on_hover_text("Hijo del último, a continuación de su punta").clicked() {
                        let last = sk.bones.last().cloned().expect("al menos un hueso");
                        let dir: [f64; 3] = std::array::from_fn(|k| last.tail[k] - last.head[k]);
                        let mut n = 1;
                        while names.contains(&format!("hueso.{n:03}")) {
                            n += 1;
                        }
                        sk.bones.push(Bone {
                            parent: Some(last.name.clone()),
                            ..Bone::new(
                                format!("hueso.{n:03}"),
                                last.tail,
                                std::array::from_fn(|k| last.tail[k] + dir[k]),
                            )
                        });
                        ed.discrete();
                    }
                    Self::constraint_rows(ui, ed, id, sk, &watchable);
                    if let Some(text) = &report {
                        if text.contains('!') {
                            ui.colored_label(ERROR, text);
                        } else {
                            ui.weak(text);
                        }
                    }
                });
            });
        if let Some((old, new)) = rename {
            if let Err(e) = doc.rename_bone(&name, &old, &new) {
                ed.status = Some(e);
            }
        }
    }

    /// Pila de restricciones del esqueleto: IK, mirar y copiar giro.
    fn constraint_rows(ui: &mut Ui, ed: &mut Ed, id: Id, sk: &mut Skeleton, objects: &[String]) {
        let names: Vec<String> = sk.bones.iter().map(|b| b.name.clone()).collect();
        ui.label(RichText::new("Restricciones").strong()).on_hover_text(
            "constraints: se aplican en orden después de las claves, cada una con su peso (que se anima en la \
             línea de tiempo); en el .glb van horneadas en claves",
        );
        let mut remove = None;
        let mut raise = None;
        let count = sk.constraints.len();
        for (k, c) in sk.constraints.iter_mut().enumerate() {
            if k > 0 {
                ui.separator();
            }
            let kid = id.with(("restriccion", k));
            ed.scoped(&format!("constraint{k}"), |ed| {
                let title = match c {
                    Constraint::Ik(_) => "IK",
                    Constraint::LookAt(_) => "Mirar a",
                    Constraint::CopyRotation(_) => "Copiar giro",
                };
                let hover = match c {
                    Constraint::Ik(_) => "ik: los huesos de la cadena giran para que la punta del último llegue al objetivo",
                    Constraint::LookAt(_) => "look_at: el hueso gira (sin torcerse) para que su punta apunte a un hueso u objeto",
                    Constraint::CopyRotation(_) => "copy_rotation: el hueso gira como otro",
                };
                row(ui, title, hover, |ui| {
                    let mut bone = Some(c.bone().to_string());
                    w::choose(ui, ed, kid.with("bone"), &mut bone, &names, None);
                    if let Some(b) = bone.filter(|b| b != c.bone()) {
                        match c {
                            Constraint::Ik(x) => x.bone = b,
                            Constraint::LookAt(x) => x.bone = b,
                            Constraint::CopyRotation(x) => x.bone = b,
                        }
                    }
                    if w::icon(ui, k > 0, "↑", "Antes en la pila (se aplica antes)") {
                        raise = Some(k);
                    }
                    if w::icon(ui, true, "×", "Quitar la restricción") {
                        remove = Some(k);
                    }
                });
                row(ui, "Peso", "weight: cuánto manda (0 a 1) cuando la animación no lo cambia", |ui| {
                    w::number_in(ui, ed, "weight", c.weight_mut(), 0.01, 0.0..=1.0);
                });
                row(ui, "Nombre", "name: con el que se anima su peso; sin él, el de su hueso", |ui| {
                    w::opt_text(ui, ed, kid.with("name"), c.name_mut(), "como el hueso");
                });
                match c {
                    Constraint::Ik(ik) => {
                        row(ui, "Huesos", "chain: huesos de la cadena contando el último (2: exacta; más: FABRIK; 1: apunta)", |ui| {
                            let mut n = ik.chain as u32;
                            w::integer(ui, ed, "chain", &mut n, 1);
                            ik.chain = n.max(1) as usize;
                        });
                        row(ui, "Objetivo", "target: hueso de control a cuya cabeza llega la punta (fuera de la cadena; sigue a sus padres)", |ui| {
                            let mut target = Some(ik.target.clone());
                            w::choose(ui, ed, kid.with("target"), &mut target, &names, None);
                            ik.target = target.unwrap_or_default();
                        });
                        row(ui, "Pole", "pole: hueso hacia el que se dobla (rodilla, codo); sin él, hacia donde ya se dobla", |ui| {
                            w::choose(ui, ed, kid.with("pole"), &mut ik.pole, &names, Some("ninguno"));
                        });
                        row(
                            ui,
                            "Doblez",
                            "bend: hacia dónde va la articulación (en la malla, en reposo) si la cadena está recta; \
                             sin él, hacia el pole en reposo o hacia delante (+Z). Un codo: [0, 0, -1]",
                            |ui| {
                                w::optional(ui, ed, &mut ik.bend, [0.0, 0.0, -1.0], |ui, ed, v| {
                                    w::numbers(ui, ed, "bend", v, 0.05);
                                });
                            },
                        );
                    }
                    Constraint::LookAt(la) => {
                        row(ui, "Hueso", "target: hueso del esqueleto al que mira", |ui| {
                            let before = la.target.clone();
                            w::choose(ui, ed, kid.with("target"), &mut la.target, &names, Some("ninguno"));
                            if la.target.is_some() && la.target != before {
                                la.object = None;
                            }
                        });
                        row(ui, "Objeto", "object: otro objeto de la escena al que mira (su origen)", |ui| {
                            let before = la.object.clone();
                            w::choose(ui, ed, kid.with("object"), &mut la.object, objects, Some("ninguno"));
                            if la.object.is_some() && la.object != before {
                                la.target = None;
                            }
                        });
                        row(
                            ui,
                            "Eje",
                            "axis: dirección del hueso en reposo (en la malla) que apunta al objetivo; sin ella, de la \
                             cabeza a la punta (una cabeza que va hacia arriba mira con [0, 0, 1])",
                            |ui| {
                                w::optional(ui, ed, &mut la.axis, [0.0, 0.0, 1.0], |ui, ed, v| {
                                    w::numbers(ui, ed, "axis", v, 0.05);
                                });
                            },
                        );
                    }
                    Constraint::CopyRotation(cr) => {
                        row(ui, "De", "from: hueso cuyo giro copia", |ui| {
                            let mut from = Some(cr.from.clone());
                            w::choose(ui, ed, kid.with("from"), &mut from, &names, None);
                            cr.from = from.unwrap_or_default();
                        });
                        row(ui, "Ejes", "axes: los ángulos que copia (X→Y→Z en los ejes de sus claves)", |ui| {
                            for axis in ["x", "y", "z"] {
                                let mut on = cr.axes.contains(axis);
                                if ui.checkbox(&mut on, axis.to_uppercase()).changed() {
                                    let keep: String = ["x", "y", "z"]
                                        .into_iter()
                                        .filter(|a| if *a == axis { on } else { cr.axes.contains(a) })
                                        .collect();
                                    if !keep.is_empty() {
                                        cr.axes = keep;
                                        ed.discrete();
                                    }
                                }
                            }
                        });
                        row(
                            ui,
                            "Espacio",
                            "space: local copia lo que gira desde su reposo respecto a su padre; world, lo que gira desde su reposo \
                             con sus padres (en la malla), gire lo que gire el padre de este",
                            |ui| {
                                w::choose_enum(
                                    ui,
                                    ed,
                                    kid.with("space"),
                                    &mut cr.space,
                                    &[(Space::Local, "local"), (Space::World, "mundo")],
                                );
                                w::flag(ui, ed, &mut cr.add, "Sumar al suyo");
                            },
                        );
                    }
                }
            });
        }
        if let Some(k) = remove {
            sk.constraints.remove(k);
            ed.discrete();
        }
        if let Some(k) = raise.filter(|k| *k > 0 && *k < count) {
            sk.constraints.swap(k - 1, k);
            ed.discrete();
        }
        // Una nueva: del último hueso con padre hacia el primero que no cuelgue de él.
        let parents = sk.parents();
        let end = (0..sk.bones.len()).rev().find(|&i| parents[i].is_some()).unwrap_or(0);
        let free = (0..sk.bones.len()).find(|&i| !sk.is_under(i, end)).unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label("Añadir:");
            if ui.button("IK").on_hover_text("Del penúltimo hueso al último hacia un hueso de control (elígelo en Objetivo)").clicked() {
                let mut ik = modeleasy_core::IkChain::new(names[end].clone(), names[0].clone());
                ik.chain = if parents[end].is_some() { 2 } else { 1 };
                let root = sk.ik_chain(&ik)[0];
                if let Some(t) = (0..sk.bones.len()).find(|&i| !sk.is_under(i, root)) {
                    ik.target = names[t].clone();
                }
                sk.constraints.push(Constraint::Ik(ik));
                ed.discrete();
            }
            if ui.button("Mirar a").on_hover_text("El último hueso apunta a otro hueso o a un objeto").clicked() {
                sk.constraints.push(Constraint::LookAt(modeleasy_core::LookAt {
                    name: None,
                    weight: 1.0,
                    bone: names[end].clone(),
                    target: objects.is_empty().then(|| names[free].clone()),
                    object: objects.first().cloned(),
                    axis: None,
                }));
                ed.discrete();
            }
            if ui.button("Copiar giro").on_hover_text("El último hueso gira como otro").clicked() {
                sk.constraints.push(Constraint::CopyRotation(modeleasy_core::CopyRotation {
                    name: None,
                    weight: 1.0,
                    bone: names[end].clone(),
                    from: names[free].clone(),
                    axes: "xyz".into(),
                    space: Space::Local,
                    add: false,
                }));
                ed.discrete();
            }
        });
    }

    /// Máscaras de la malla evaluada del objeto (para los nodos de los campos).
    fn object_masks(&self, name: &str) -> Vec<String> {
        self.scene.as_ref().and_then(|s| s.get(name)).map_or_else(Vec::new, |o| o.mesh.mask_names.clone())
    }

    /// Formas clave del objeto: peso en reposo, ediciones y cambios de parámetros.
    fn shape_keys_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document, index: usize, materials: &[String]) {
        let name = doc.objects[index].name.clone();
        if doc.objects[index].instance_of.is_some() {
            return;
        }
        let id = Id::unique(("formas", &name));
        let count = doc.objects[index].shape_keys.len();
        let title = if count == 0 { "Formas clave".to_string() } else { format!("Formas clave: {count}") };
        let report = self.scene.as_ref().and_then(|s| modeleasy_geom::report::shape_report(s, &name));
        let objects: Vec<String> = doc.objects.iter().filter(|o| o.name != name).map(|o| o.name.clone()).collect();
        let tags = self.selected_report(&name).map(|r| r.tags.clone()).unwrap_or_default();
        let base_dir = doc.base_dir.clone();
        let masks = self.object_masks(&name);
        let env = OpEnv { materials, objects: &objects, tags: &tags, base_dir: base_dir.as_deref(), masks: &masks };
        let mut rename: Option<(String, String)> = None;
        egui::CollapsingHeader::new(title)
            .id_salt(id)
            .default_open(count > 0)
            .show(ui, |ui| {
                ui.weak("Variantes de la malla que se mezclan con pesos (morph targets del .glb). Solo mueven vértices.");
                ed.scoped("shape_keys", |ed| {
                    let obj = &mut doc.objects[index];
                    let op_names: Vec<String> =
                        obj.ops.iter().enumerate().map(|(i, op)| format!("{i} {}", op.name())).collect();
                    let mut remove = None;
                    for (k, key) in obj.shape_keys.iter_mut().enumerate() {
                        let rename = &mut rename;
                        let kid = id.with(("forma", k));
                        egui::CollapsingHeader::new(&key.name).id_salt(kid).show(ui, |ui| {
                            ed.scoped(&format!("key{k}"), |ed| {
                                row(ui, "Nombre", "name: el de su morph target; renombrarla sigue sus pistas", |ui| {
                                    let mut n = key.name.clone();
                                    if w::text(ui, ed, kid.with("nombre"), &mut n, "nombre") && !n.is_empty() {
                                        *rename = Some((key.name.clone(), n));
                                    }
                                });
                                row(ui, "Peso", "weight: el de reposo (la escena se ve con él); las animaciones lo cambian", |ui| {
                                    let r = ui.add(egui::Slider::new(&mut key.weight, 0.0..=1.0).max_decimals(3));
                                    if r.changed() {
                                        key.weight = (key.weight * 1000.0).round() / 1000.0;
                                        ed.drag("weight");
                                    }
                                });
                                // Cambios de parámetros: op y campos en JSON.
                                let mut drop_param = None;
                                for (j, change) in key.params.iter_mut().enumerate() {
                                    let pid = kid.with(("param", j));
                                    row(ui, "Cambia", "params: una op del objeto con otros valores", |ui| {
                                        let mut chosen = op_names.get(change.op).cloned();
                                        w::choose(ui, ed, pid.with("op"), &mut chosen, &op_names, None);
                                        if let Some(i) = chosen.and_then(|c| op_names.iter().position(|n| *n == c)) {
                                            change.op = i;
                                        }
                                        if w::icon(ui, true, "×", "Quitar el cambio") {
                                            drop_param = Some(j);
                                        }
                                    });
                                    row(ui, "Campos", "set: los campos nuevos en JSON, como en la op", |ui| {
                                        let mut text = serde_json::to_string(&change.set).unwrap_or_default();
                                        if w::text(ui, ed, pid.with("set"), &mut text, "{\"distance\": 0.3}") {
                                            match serde_json::from_str(&text) {
                                                Ok(set) => change.set = set,
                                                Err(e) => ed.status = Some(format!("params: JSON no válido: {e}")),
                                            }
                                        }
                                    });
                                }
                                if let Some(j) = drop_param {
                                    key.params.remove(j);
                                    ed.discrete();
                                }
                                if !op_names.is_empty()
                                    && ui.small_button("+ Cambiar una op").on_hover_text("Otro valor para campos de una op del objeto").clicked()
                                {
                                    key.params.push(modeleasy_core::ParamChange { op: op_names.len() - 1, set: serde_json::Map::new() });
                                    ed.discrete();
                                }
                                // Ediciones de la forma (después de las ops del objeto).
                                let mut drop_op = None;
                                for (j, op) in key.ops.iter_mut().enumerate() {
                                    let oid = kid.with(("op", j));
                                    egui::CollapsingHeader::new(format!("{} {}", op.name(), short(&op_summary(op), 28)))
                                        .id_salt(oid)
                                        .default_open(true)
                                        .show(ui, |ui| {
                                            ed.scoped(&format!("op{j}"), |ed| op_editor::op_fields(ui, ed, oid, op, &env));
                                            if ui.small_button("Quitar").clicked() {
                                                drop_op = Some(j);
                                            }
                                        });
                                }
                                if let Some(j) = drop_op {
                                    key.ops.remove(j);
                                    ed.discrete();
                                }
                                ui.horizontal(|ui| {
                                    ui.menu_button("+ Edición", |ui| {
                                        for op in ["translate", "rotate", "scale", "smooth"] {
                                            if ui.button(op).clicked() {
                                                match op_editor::template(op, materials, &[]) {
                                                    Ok(mut new) => {
                                                        // Con caída, para que se note la deformación suave.
                                                        if let Op::Translate { falloff, .. } | Op::Rotate { falloff, .. } | Op::Scale { falloff, .. } = &mut new {
                                                            *falloff = Some(0.2);
                                                        }
                                                        key.ops.push(new);
                                                        ed.discrete();
                                                    }
                                                    Err(e) => ed.status = Some(e),
                                                }
                                                ui.close();
                                            }
                                        }
                                    });
                                    if ui.small_button("Borrar forma").clicked() {
                                        remove = Some(k);
                                    }
                                });
                            });
                        });
                    }
                    if let Some(k) = remove {
                        obj.shape_keys.remove(k);
                        ed.discrete();
                    }
                    if ui.button("Añadir forma clave").on_hover_text("Con peso 1 para ver lo que hace mientras la editas").clicked() {
                        let mut n = 1;
                        while obj.shape_keys.iter().any(|k| k.name == format!("forma.{n:03}")) {
                            n += 1;
                        }
                        obj.shape_keys.push(modeleasy_core::ShapeKey {
                            weight: 1.0,
                            ..modeleasy_core::ShapeKey::new(format!("forma.{n:03}"))
                        });
                        ed.discrete();
                    }
                });
                if let Some(text) = &report {
                    if text.contains('!') {
                        ui.colored_label(ERROR, text);
                    } else {
                        ui.weak(text);
                    }
                }
            });
        if let Some((old, new)) = rename {
            if let Err(e) = doc.rename_shape_key(&name, &old, &new) {
                ed.status = Some(e);
            }
        }
    }

    fn mesh_report(&mut self, ui: &mut Ui, name: &str) {
        let Some(r) = self.selected_report(name) else {
            return;
        };
        ui.add_space(8.0);
        ui.strong("Malla");
        ui.label(format!(
            "{} vértices · {} caras · {} triángulos",
            r.vertices, r.faces, r.triangles
        ));
        if let Some((lo, hi)) = r.bbox {
            let s = hi - lo;
            ui.label(format!(
                "Tamaño {}, {}, {} m",
                fmt_num(s.x),
                fmt_num(s.y),
                fmt_num(s.z)
            ));
        }
        if !r.tags.is_empty() {
            ui.weak(format!("Etiquetas: {}", r.tags));
        }
        let issues = r.issues();
        if issues.is_empty() {
            ui.colored_label(OK, "Sin problemas");
        }
        for i in issues {
            ui.colored_label(ERROR, i);
        }
    }

    fn ops_list(
        &mut self,
        ui: &mut Ui,
        ed: &mut Ed,
        doc: &mut Document,
        index: usize,
        materials: &[String],
    ) {
        let name = doc.objects[index].name.clone();
        let tags = self
            .selected_report(&name)
            .map(|r| r.tags.clone())
            .unwrap_or_default();
        let objects: Vec<String> = doc
            .objects
            .iter()
            .filter(|o| o.name != name)
            .map(|o| o.name.clone())
            .collect();
        let base_dir = doc.base_dir.clone();
        let masks = self.object_masks(&name);
        let env = OpEnv {
            materials,
            objects: &objects,
            tags: &tags,
            base_dir: base_dir.as_deref(),
            masks: &masks,
        };
        // La op que hace fallar la evaluación, si es de este objeto.
        let failing = self
            .eval_error
            .as_deref()
            .and_then(|e| failing_op(e, &name));

        let obj = &mut doc.objects[index];
        let (ops, keys) = (&mut obj.ops, &mut obj.shape_keys);
        ui.strong(format!("Operaciones ({})", ops.len()))
            .on_hover_text(
                "Con el ratón sobre una op, el visor marca en cian las caras a las que afecta",
            );
        let mut action: Option<(usize, OpAction)> = None;
        let count = ops.len();
        for (i, op) in ops.iter_mut().enumerate() {
            let op_id = Id::unique(("op", &name, i));
            let failed = failing.as_ref().filter(|(k, _)| *k == i);
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                op_id,
                crate::screenshot::hovered_op() == Some(i),
            );
            if failed.is_some() {
                state.set_open(true);
            }
            let scope = ui.scope(|ui| {
                state
                    .show_header(ui, |ui| {
                        let mut title = RichText::new(format!("{i:>2} {}", op.name())).strong();
                        if failed.is_some() {
                            title = title.color(ERROR);
                        }
                        let doc_text = op_editor::info(op.name()).map_or("", |i| i.doc.as_str());
                        ui.label(title).on_hover_text(doc_text);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if w::icon(ui, true, "×", "Borrar la operación") {
                                action = Some((i, OpAction::Remove));
                            }
                            if w::icon(ui, true, "◫", "Duplicar") {
                                action = Some((i, OpAction::Duplicate));
                            }
                            if w::icon(ui, i + 1 < count, "↓", "Bajar") {
                                action = Some((i, OpAction::Down));
                            }
                            if w::icon(ui, i > 0, "↑", "Subir") {
                                action = Some((i, OpAction::Up));
                            }
                            let summary = op_summary(op);
                            ui.add(
                                egui::Label::new(RichText::new(summary).weak().small()).truncate(),
                            );
                        });
                    })
                    .body(|ui| {
                        if let Some((_, e)) = failed {
                            ui.colored_label(ERROR, e);
                        }
                        ed.scoped(&format!("op{i}"), |ed| {
                            op_editor::op_fields(ui, ed, op_id, op, &env)
                        });
                    });
            });
            if ui.rect_contains_pointer(scope.response.rect) {
                self.hover_op = Some(i);
            }
        }
        if let Some((i, a)) = action {
            // Los params de las formas clave siguen a sus ops.
            use modeleasy_core::shape::{splice_params, swap_params};
            match a {
                OpAction::Remove => {
                    ops.remove(i);
                    let lost = splice_params(keys, i, 1, 0);
                    if !lost.is_empty() {
                        ed.status = Some(format!("Formas clave sin el cambio de la op borrada: {}", lost.join(", ")));
                    }
                }
                OpAction::Duplicate => {
                    let copy = ops[i].clone();
                    ops.insert(i + 1, copy);
                    splice_params(keys, i + 1, 0, 1);
                }
                OpAction::Up => {
                    ops.swap(i, i - 1);
                    swap_params(keys, i, i - 1);
                }
                OpAction::Down => {
                    ops.swap(i, i + 1);
                    swap_params(keys, i, i + 1);
                }
            }
            ed.discrete();
        }

        ui.add_space(4.0);
        ui.menu_button("+ Añadir operación", |ui| {
            for (title, primitive) in [("Primitivas (añaden geometría)", true), ("Ediciones", false)] {
                ui.weak(title);
                for info in op_editor::catalog().iter().filter(|i| i.primitive == primitive && i.name != "plugin") {
                    if ui.button(&info.name).on_hover_text(&info.doc).clicked() {
                        match op_editor::template(&info.name, materials, &objects) {
                            Ok(op) => {
                                // La op nueva se abre para editarla.
                                let mut state =
                                    egui::collapsing_header::CollapsingState::load_with_default_open(
                                        ui.ctx(),
                                        Id::unique(("op", &name, ops.len())),
                                        true,
                                    );
                                state.set_open(true);
                                state.store(ui.ctx());
                                ops.push(op);
                                ed.discrete();
                            }
                            Err(e) => ed.status = Some(e),
                        }
                        ui.close();
                    }
                }
                ui.separator();
            }
            ui.weak("Plugins (carpeta plugins de la escena o ~/.config/modeleasy/plugins)");
            let plugins = modeleasy_geom::plugin::list(base_dir.as_deref());
            if plugins.is_empty() {
                ui.weak("  ninguno");
            }
            for (plugin, found) in plugins {
                let hover = match &found {
                    Ok(p) => p.summary(),
                    Err(e) => e.clone(),
                };
                if ui.add_enabled(found.is_ok(), egui::Button::new(&plugin)).on_hover_text(hover).clicked() {
                    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        Id::unique(("op", &name, ops.len())),
                        true,
                    );
                    state.set_open(true);
                    state.store(ui.ctx());
                    ops.push(Op::Plugin { name: plugin, params: Default::default(), select: Default::default() });
                    ed.discrete();
                    ui.close();
                }
            }
        });
    }

    fn scene_inspector(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document) {
        ed.scope = "escena".into();
        ui.horizontal(|ui| {
            ui.style_mut().override_text_style = Some(egui::TextStyle::Heading);
            w::text(
                ui,
                ed,
                Id::unique("nombre escena"),
                &mut doc.name,
                "nombre de la escena",
            );
        });
        ui.label(format!(
            "{} objetos · {} materiales",
            doc.objects.len(),
            doc.materials.len()
        ));
        ui.weak("Haz clic en un objeto para editarlo.");

        if !doc.animations.is_empty() {
            ui.add_space(8.0);
            ui.strong("Animaciones");
            let mut remove = None;
            for (i, a) in doc.animations.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.anim.as_deref() == Some(a.name.as_str()), &a.name)
                        .on_hover_text("Verla en la línea de tiempo")
                        .clicked()
                    {
                        self.anim = Some(a.name.clone());
                        self.anim_time = 0.0;
                        self.playing = true;
                    }
                    ui.weak(format!("{} s · {} pistas", fmt_num(a.duration()), a.tracks.len()));
                    ed.scoped(&format!("animacion{i}"), |ed| w::flag(ui, ed, &mut a.looping, "bucle"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon(ui, true, "×", "Borrar la animación") {
                            remove = Some(i);
                        }
                    });
                });
            }
            if let Some(i) = remove {
                doc.animations.remove(i);
                ed.discrete();
            }
            ui.weak("Claves: en la línea de tiempo (I o el gizmo sobre la pose) o desde Claude (set_animation).");
        }

        ui.add_space(8.0);
        ui.strong("Materiales");
        let mut remove = None;
        for i in 0..doc.materials.len() {
            let m = &doc.materials[i];
            let id = Id::unique(("material", i));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| {
                    w::swatch(ui, m.color);
                    ui.label(&m.name);
                    let mut extra = format!("rugosidad {}", fmt_num(m.roughness as f64));
                    if m.metallic > 0.0 {
                        extra.push_str(&format!(" · metálico {}", fmt_num(m.metallic as f64)));
                    }
                    if m.transmission > 0.0 {
                        extra.push_str(&format!(" · transmisión {}", fmt_num(m.transmission as f64)));
                    }
                    ui.weak(extra);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon(ui, true, "×", "Borrar el material") {
                            remove = Some(i);
                        }
                    });
                })
                .body(|ui| {
                    ed.scoped(&format!("material{i}"), |ed| {
                        material_fields(ui, ed, doc, i)
                    });
                });
        }
        if let Some(i) = remove {
            let name = doc.materials[i].name.clone();
            let users = doc.material_users(&name);
            if users.is_empty() {
                doc.materials.remove(i);
                ed.discrete();
            } else {
                ed.status = Some(format!(
                    "No se borra «{name}»: lo usan {}",
                    users.join(", ")
                ));
            }
        }
        if ui.button("+ Añadir material").clicked() {
            let name = doc.unique_material_name("material");
            doc.materials.push(Material::new(name, Color::GRAY));
            ed.discrete();
        }

        ui.add_space(8.0);
        self.environment_section(ui, ed, doc);

        ui.add_space(8.0);
        ui.strong("Cámaras");
        let mut remove = None;
        for i in 0..doc.cameras.len() {
            let id = Id::unique(("camara", i));
            let name = doc.cameras[i].name.clone();
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| {
                    ui.label(&name);
                    ui.weak(format!("fov {}°", fmt_num(doc.cameras[i].fov)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if w::icon(ui, true, "×", "Borrar la cámara") {
                            remove = Some(i);
                        }
                        if ui.small_button("Ver").on_hover_text("Mirar por esta cámara").clicked() {
                            self.camera.look_through(&doc.cameras[i]);
                        }
                    });
                })
                .body(|ui| {
                    ed.scoped(&format!("camara{i}"), |ed| {
                        let mut new_name = name.clone();
                        row(ui, "Nombre", "name: se pide en render_views por él", |ui| {
                            w::text(ui, ed, id.with("nombre"), &mut new_name, "nombre")
                        });
                        if new_name != name {
                            if doc.camera(&new_name).is_some() || modeleasy_core::VIEW_NAMES.contains(&new_name.as_str()) {
                                ed.status = Some(format!("No se renombra: «{new_name}» ya está en uso"));
                            } else {
                                doc.cameras[i].name = new_name;
                            }
                        }
                        let c = &mut doc.cameras[i];
                        row(ui, "Posición", "position: metros", |ui| w::numbers(ui, ed, "position", &mut c.position, 0.01));
                        row(ui, "Mira a", "target: el punto al que mira", |ui| {
                            w::numbers(ui, ed, "target", &mut c.target, 0.01)
                        });
                        row(ui, "Campo", "fov: campo de visión vertical en grados", |ui| {
                            w::number_in(ui, ed, "fov", &mut c.fov, 0.5, 1.0..=170.0);
                            ui.weak("°");
                        });
                        row(ui, "Proporción", "aspect: ancho entre alto de la imagen (16:9 = 1.778)", |ui| {
                            w::number_in(ui, ed, "aspect", &mut c.aspect, 0.01, 0.25..=4.0);
                            for (name, a) in [("1:1", 1.0), ("4:3", 4.0 / 3.0), ("16:9", 16.0 / 9.0)] {
                                if ui.small_button(name).clicked() {
                                    c.aspect = (a * 1000.0f64).round() / 1000.0;
                                    ed.discrete();
                                }
                            }
                        });
                        if ui.button("Guardar la vista actual aquí").clicked() {
                            let saved = modeleasy_core::Camera { aspect: c.aspect, ..self.camera.to_saved(&c.name) };
                            *c = saved;
                            ed.discrete();
                        }
                    });
                });
        }
        if let Some(i) = remove {
            doc.cameras.remove(i);
            ed.discrete();
        }
        if ui
            .button("+ Guardar la vista como cámara")
            .on_hover_text("Una cámara con el encuadre actual del visor (para render_views y el .glb)")
            .clicked()
        {
            let name = doc.unique_camera_name("camara");
            doc.cameras.push(self.camera.to_saved(&name));
            ed.discrete();
        }
    }
}

impl ModelEasyApp {
    /// Iluminación de entorno de la escena (`environment`).
    fn environment_section(&mut self, ui: &mut Ui, ed: &mut Ed, doc: &mut Document) {
        let id = Id::unique("entorno");
        let title = match &doc.environment {
            Some(e) => match &e.image {
                Some(_) => "Entorno: imagen".to_string(),
                None => format!("Entorno: {}", e.preset.name()),
            },
            None => "Entorno".to_string(),
        };
        egui::CollapsingHeader::new(title)
            .id_salt(id)
            .default_open(doc.environment.is_some())
            .show(ui, |ui| {
                ed.scoped("environment", |ed| {
                    row(
                        ui,
                        "",
                        "environment: un cielo (o una imagen .hdr o .exr) que ilumina y se refleja en todo, \
                         en el visor y en las vistas previas",
                        |ui| {
                            let mut on = doc.environment.is_some();
                            if ui.checkbox(&mut on, "Iluminación de entorno").changed() {
                                doc.environment = on.then(Environment::default);
                                ed.discrete();
                            }
                        },
                    );
                    let Some(env) = &mut doc.environment else {
                        return;
                    };
                    #[derive(Clone, Copy, PartialEq)]
                    enum Source {
                        Preset(EnvPreset),
                        Image,
                    }
                    row(ui, "Cielo", "preset: cielo procedural, o image: una imagen .hdr o .exr equirectangular", |ui| {
                        let before = match env.image {
                            Some(_) => Source::Image,
                            None => Source::Preset(env.preset),
                        };
                        let mut source = before;
                        w::choose_enum(
                            ui,
                            ed,
                            id.with("cielo"),
                            &mut source,
                            &[
                                (Source::Preset(EnvPreset::Studio), "estudio"),
                                (Source::Preset(EnvPreset::Sky), "exterior"),
                                (Source::Preset(EnvPreset::Sunset), "atardecer"),
                                (Source::Preset(EnvPreset::Overcast), "nublado"),
                                (Source::Image, "imagen .hdr/.exr"),
                            ],
                        );
                        if source != before {
                            match source {
                                Source::Preset(p) => {
                                    env.preset = p;
                                    env.image = None;
                                }
                                Source::Image => env.image = Some("cielo.hdr".into()),
                            }
                        }
                    });
                    if let Some(image) = &mut env.image {
                        row(ui, "Imagen", "image: ruta del .hdr o .exr, relativa a la carpeta de la escena", |ui| {
                            w::text(ui, ed, id.with("imagen"), image, "cielo.hdr")
                        });
                    }
                    row(ui, "Giro", "rotation: grados alrededor de Y (mueve el sol)", |ui| {
                        w::number_in(ui, ed, "rotation", &mut env.rotation, 1.0, -360.0..=360.0);
                        ui.weak("°");
                    });
                    row(ui, "Intensidad", "intensity: multiplica la luz (1 = la cara más iluminada de un blanco)", |ui| {
                        w::number_in(ui, ed, "intensity", &mut env.intensity, 0.01, 0.01..=100.0)
                    });
                    row(ui, "", "background: el cielo de fondo en el visor y en las vistas en perspectiva", |ui| {
                        w::flag(ui, ed, &mut env.background, "Verlo de fondo")
                    });
                });
            });
    }

    /// Diagnóstico de la malla del objeto (de la última evaluación correcta).
    fn selected_report(&self, name: &str) -> Option<Arc<modeleasy_geom::MeshReport>> {
        let mesh = self.scene.as_ref()?.get(name)?.mesh.clone();
        self.report_for(&mesh)
    }
}

/// Campos de un material (también renombrarlo, con sus referencias).
fn material_fields(ui: &mut Ui, ed: &mut Ed, doc: &mut Document, i: usize) {
    let old = doc.materials[i].name.clone();
    let mut name = old.clone();
    row(ui, "Nombre", "name", |ui| {
        w::text(
            ui,
            ed,
            Id::unique(("nombre material", i)),
            &mut name,
            "nombre",
        )
    });
    if name != old {
        if let Err(e) = doc.rename_material(&old, &name) {
            ed.status = Some(e);
        }
    }
    let m = &mut doc.materials[i];
    row(ui, "Color", "color: sRGB", |ui| {
        w::color(ui, ed, "color", &mut m.color)
    });
    row(
        ui,
        "Metálico",
        "metallic: 0 = dieléctrico, 1 = metal",
        |ui| w::number_f32(ui, ed, "metallic", &mut m.metallic),
    );
    row(ui, "Rugosidad", "roughness: 0 = espejo, 1 = mate", |ui| {
        w::number_f32(ui, ed, "roughness", &mut m.roughness)
    });
    row(
        ui,
        "Opacidad",
        "opacity: 1 = opaco; menos, transparente",
        |ui| w::number_f32(ui, ed, "opacity", &mut m.opacity),
    );
    row(
        ui,
        "Transmisión",
        "transmission: luz que lo atraviesa refractada (vidrio, agua), teñida por el color; el visor la muestra como transparencia y el render trazado la refracta",
        |ui| w::number_f32(ui, ed, "transmission", &mut m.transmission),
    );
    if m.transmission > 0.0 || m.ior != 1.5 {
        row(ui, "IOR", "ior: índice de refracción (1.5 vidrio, 1.33 agua, 2.42 diamante)", |ui| {
            w::number_f32_in(ui, ed, "ior", &mut m.ior, 0.01, 1.0..=4.0)
        });
    }
    if m.transmission > 0.0 {
        let mut thin = m.thin();
        row(ui, "Pared fina", "thickness 0: la luz pasa sin doblarse (una ventana hecha con un plano)", |ui| {
            w::flag(ui, ed, &mut thin, "")
        });
        if thin != m.thin() {
            m.thickness = thin.then_some(0.0);
        }
        if !thin {
            row(ui, "Grosor", "thickness: metros con que los motores aproximan la refracción; sin marcar, el del objeto", |ui| {
                w::optional(ui, ed, &mut m.thickness, 0.1, |ui, ed, t| {
                    w::number_f32_in(ui, ed, "thickness", t, 0.005, 0.0001..=100.0)
                })
            });
            row(ui, "Absorción", "attenuation_color: color que toma la luz tras cruzar attenuation_distance metros por dentro", |ui| {
                w::optional(ui, ed, &mut m.attenuation_color, Color([0.5, 0.8, 0.6]), |ui, ed, c| {
                    w::color(ui, ed, "attenuation_color", c)
                })
            });
            if m.attenuation_color.is_some() {
                let mut d = m.attenuation_distance.unwrap_or(1.0);
                row(ui, "Distancia", "attenuation_distance: metros", |ui| {
                    w::number_f32_in(ui, ed, "attenuation_distance", &mut d, 0.01, 0.001..=1000.0)
                });
                m.attenuation_distance = (d != 1.0).then_some(d);
            }
        }
    }
    row(ui, "Emisión", "emissive: color de luz propia", |ui| {
        w::optional(
            ui,
            ed,
            &mut m.emissive,
            Color([1.0, 1.0, 1.0]),
            |ui, ed, c| w::color(ui, ed, "emissive", c),
        )
    });
    let default_texture = Texture {
        pattern: Pattern::Checker,
        image: None,
        color2: Color([0.2, 0.2, 0.2]),
        repeat: 0,
        bump: 0.0,
        variation: 0.0,
        size: 0,
        seed: 0,
    };
    row(ui, "Textura", "texture: dibujo procedural o imagen (necesita UV: op uv)", |ui| {
        w::optional(ui, ed, &mut m.texture, default_texture, |ui, ed, t| {
            w::choose_enum(
                ui,
                ed,
                Id::unique(("textura", i)),
                &mut t.pattern,
                &[
                    (Pattern::Checker, "Cuadros"),
                    (Pattern::Stripes, "Rayas"),
                    (Pattern::Tiles, "Baldosas"),
                    (Pattern::Bricks, "Ladrillos"),
                    (Pattern::Noise, "Ruido"),
                    (Pattern::Wood, "Madera"),
                    (Pattern::Dots, "Lunares"),
                    (Pattern::Image, "Imagen"),
                ],
            )
        })
    });
    if let Some(t) = &mut m.texture {
        if t.pattern == Pattern::Image {
            row(ui, "Imagen", "image: PNG o JPEG, relativo a la carpeta de la escena; se multiplica por el color", |ui| {
                w::opt_text(ui, ed, Id::unique(("imagen", i)), &mut t.image, "foto.png")
            });
        } else {
            t.image = None;
            row(ui, "Color 2", "color2: juntas, vetas, manchas", |ui| {
                w::color(ui, ed, "color2", &mut t.color2)
            });
        }
        row(ui, "Repetir", "repeat: veces por unidad de UV (0 = automático: 4, o 1 en imágenes)", |ui| {
            w::integer(ui, ed, "repeat", &mut t.repeat, 0)
        });
        row(ui, "Relieve", "bump: mapa de normales a partir del dibujo", |ui| {
            w::number_f32(ui, ed, "bump", &mut t.bump)
        });
        row(ui, "Variación", "variation: color distinto entre piezas y manchas", |ui| {
            w::number_f32(ui, ed, "variation", &mut t.variation)
        });
        row(ui, "Semilla", "seed: otra variante del ruido", |ui| {
            w::integer(ui, ed, "seed", &mut t.seed, 0)
        });
        t.repeat = t.repeat.min(256);
    }
    let maps: [(&str, &str, &str, &mut Option<String>); 4] = [
        ("Normales", "normal", "normal_map: mapa de normales en espacio tangente (glTF: verde = +v)", &mut m.normal_map),
        ("Rug./metal", "metal_rough", "metal_rough_map: rugosidad en el verde y metálico en el azul (multiplican los de arriba)", &mut m.metal_rough_map),
        ("Oclusión", "occlusion", "occlusion_map: oclusión ambiental en el rojo", &mut m.occlusion_map),
        ("Mapa emisión", "emissive", "emissive_map: color emitido (multiplica emissive; blanco si no hay)", &mut m.emissive_map),
    ];
    for (label, key, hover, path) in maps {
        row(ui, label, &format!("{hover}. PNG o JPEG relativo a la escena; sigue las UV, sin repeat"), |ui| {
            w::opt_text(ui, ed, Id::unique((label, i)), path, "mapa.png")
        });
        if path.is_none() {
            *m.map_transforms.slot(key).expect("mapa") = None;
            continue;
        }
        match key {
            "normal" => row(ui, "Intensidad", "normal_scale: multiplica la inclinación del mapa (1 tal cual)", |ui| {
                w::number_f32_in(ui, ed, "normal_scale", &mut m.normal_scale, 0.01, -4.0..=4.0)
            }),
            "occlusion" => {
                row(ui, "Fuerza", "occlusion_strength: cuánto oscurece (0 nada, 1 todo)", |ui| {
                    w::number_f32(ui, ed, "occlusion_strength", &mut m.occlusion_strength)
                });
                m.occlusion_strength = m.occlusion_strength.clamp(0.0, 1.0);
            }
            _ => {}
        }
        let slot = m.map_transforms.slot(key).expect("mapa");
        row(ui, "UV propias", &format!("map_transforms.{key}: UV de este mapa en vez de las del material"), |ui| {
            w::optional(ui, ed, slot, m.uv_transform.unwrap_or_default(), |_, _, _| {})
        });
        if let Some(t) = slot {
            uv_transform_rows(ui, ed, key, t);
        }
    }
    let mut alpha = m.alpha_mode;
    row(ui, "Alfa", "alpha_mode: auto = blend si opacity < 1; mask recorta por el alfa de la imagen (hojas, rejas)", |ui| {
        w::choose_enum(
            ui,
            ed,
            Id::unique(("alfa", i)),
            &mut alpha,
            &[
                (None, "auto"),
                (Some(AlphaMode::Opaque), "opaque"),
                (Some(AlphaMode::Blend), "blend"),
                (Some(AlphaMode::Mask), "mask"),
            ],
        )
    });
    m.alpha_mode = alpha;
    if m.alpha() == AlphaMode::Mask {
        row(ui, "Umbral", "alpha_cutoff: por debajo de este alfa no se dibuja", |ui| {
            w::number_f32(ui, ed, "alpha_cutoff", &mut m.alpha_cutoff)
        });
    }
    row(ui, "UV", "uv_transform: desplaza, escala y gira las UV de todas sus texturas", |ui| {
        w::optional(ui, ed, &mut m.uv_transform, UvTransform::default(), |_, _, _| {})
    });
    if let Some(t) = &mut m.uv_transform {
        uv_transform_rows(ui, ed, "uv", t);
    }
}

/// Las filas de una transformación de UV (`key` distingue los arrastres).
fn uv_transform_rows(ui: &mut Ui, ed: &mut Ed, key: &str, t: &mut UvTransform) {
    let mut offset = t.offset.map(f64::from);
    let mut scale = t.scale.map(f64::from);
    let mut rotation = f64::from(t.rotation);
    row(ui, "Desplazar", "offset: desplazamiento en UV", |ui| w::numbers(ui, ed, &format!("{key} offset"), &mut offset, 0.01));
    row(ui, "Repetir", "scale: repeticiones en u y v", |ui| w::numbers(ui, ed, &format!("{key} scale"), &mut scale, 0.01));
    row(ui, "Girar", "rotation: grados, antihorario", |ui| {
        w::number_in(ui, ed, &format!("{key} rotation"), &mut rotation, 1.0, -360.0..=360.0)
    });
    t.offset = offset.map(|x| x as f32);
    t.scale = scale.map(|x| if x == 0.0 { 1.0 } else { x as f32 });
    t.rotation = rotation as f32;
}

enum OpAction {
    Remove,
    Duplicate,
    Up,
    Down,
}

/// Los parámetros de la op en una línea, sin el nombre.
/// Los primeros `max` caracteres de `text`, con «…» si sigue.
fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn op_summary(op: &Op) -> String {
    let line = op.to_line();
    line.strip_prefix(&format!("{{\"op\":\"{}\"", op.name()))
        .map(|r| r.trim_start_matches(',').trim_end_matches('}').to_string())
        .unwrap_or(line)
}

/// Índice y mensaje de la op que falla en `objeto 'nombre': op N (...): ...`.
fn failing_op(error: &str, object: &str) -> Option<(usize, String)> {
    let prefix = format!("objeto '{object}': op ");
    error.lines().find_map(|line| {
        let rest = line.strip_prefix(&prefix)?;
        let (n, _) = rest.split_once(' ')?;
        Some((n.parse().ok()?, rest.to_string()))
    })
}

/// Objeto nuevo con una primitiva, con nombre libre.
pub(super) fn new_object(doc: &Document, primitive: &str) -> Result<Object, String> {
    let op = op_editor::template(primitive, &[], &[])?;
    let mut o = Object::new(doc.unique_object_name(primitive));
    o.ops.push(op);
    Ok(o)
}

/// Pivote del objeto: ninguno, un punto de su caja o uno a mano.
fn pivot_rows(ui: &mut Ui, ed: &mut Ed, id: Id, obj: &mut Object) {
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Origin,
        Anchor(PivotAnchor),
        Point,
    }
    row(
        ui,
        "Pivote",
        "pivot: origen con el que se exporta (donde el motor lo coloca, gira y escala; el gizmo \
         también gira desde ahí). El objeto no se mueve",
        |ui| {
            let before = match obj.pivot {
                None => Kind::Origin,
                Some(Pivot::Anchor(a)) => Kind::Anchor(a),
                Some(Pivot::Point(_)) => Kind::Point,
            };
            let mut kind = before;
            w::choose_enum(
                ui,
                ed,
                id.with("pivote"),
                &mut kind,
                &[
                    (Kind::Origin, "el del objeto"),
                    (Kind::Anchor(PivotAnchor::Base), "base"),
                    (Kind::Anchor(PivotAnchor::Center), "centro"),
                    (Kind::Anchor(PivotAnchor::Top), "arriba"),
                    (Kind::Point, "punto"),
                ],
            );
            if kind != before {
                obj.pivot = match kind {
                    Kind::Origin => None,
                    Kind::Anchor(a) => Some(Pivot::Anchor(a)),
                    Kind::Point => Some(Pivot::Point([0.0; 3])),
                };
            }
        },
    );
    if let Some(Pivot::Point(p)) = &mut obj.pivot {
        row(ui, "", "pivot: punto en metros en el espacio de la malla", |ui| {
            w::numbers(ui, ed, "pivot", p, 0.01)
        });
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_failing_op_of_object() {
        let e = "objeto 'a': op 1 (extrude): no hay caras\nobjeto 'b': op 3 (inset): grande";
        assert_eq!(failing_op(e, "b"), Some((3, "3 (inset): grande".into())));
        assert_eq!(failing_op(e, "c"), None);
    }

    #[test]
    fn op_summary_drops_the_name() {
        let op: Op =
            serde_json::from_str(r#"{"op":"extrude","distance":0.2,"select":"top"}"#).unwrap();
        assert_eq!(op_summary(&op), r#""distance":0.2,"select":"top""#);
    }
}
