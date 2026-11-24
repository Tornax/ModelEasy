//! glTF 2.0 (.gltf con sus .bin o URI data:, y .glb).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use glam::{DMat4, DQuat, DVec2, DVec3};
use gltf::mesh::Mode;
use modeleasy_core::{AlphaMode, Channel, UvTransform};

use crate::skin::INFLUENCES;

use super::{
    assemble, clean_name, Builder, FileAnimation, FileCamera, FileChannel, FileImage, FileJoint,
    FileMaterial, FileMorph, FileMorphAnimation, FileMorphChannel, FileRig, Imported, Vertex,
};

/// Decodifica los %xx de una URI relativa.
fn percent_decode(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Contenido de una URI data: (base64).
fn data_uri(uri: &str) -> Option<Result<Vec<u8>, String>> {
    let rest = uri.strip_prefix("data:")?;
    let (_, data) = rest.split_once(";base64,")?;
    Some(
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("URI data: no válida: {e}")),
    )
}

fn load_uri(dir: &Path, uri: &str) -> Result<Vec<u8>, String> {
    match data_uri(uri) {
        Some(data) => data,
        None => {
            let path = dir.join(percent_decode(uri));
            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

fn image_ext(mime: Option<&str>, name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    match mime {
        Some("image/png") => Some("png"),
        Some("image/jpeg") => Some("jpg"),
        Some(_) => None,
        None if lower.ends_with(".png") => Some("png"),
        None if lower.ends_with(".jpg") || lower.ends_with(".jpeg") => Some("jpg"),
        None => None,
    }
}

/// La imagen de una textura: sus bytes (dentro del archivo) o su ruta.
fn image_of(img: &gltf::Image, buffers: &[Option<Vec<u8>>]) -> Option<FileImage> {
    match img.source() {
        gltf::image::Source::View { view, mime_type } => {
            let data = buffers
                .get(view.buffer().index())
                .and_then(Option::as_ref)
                .and_then(|b| b.get(view.offset()..view.offset() + view.length()))?;
            let ext = image_ext(Some(mime_type), "")?;
            Some(FileImage::Bytes { data: Arc::new(data.to_vec()), ext })
        }
        gltf::image::Source::Uri { uri, mime_type } => match data_uri(uri) {
            Some(Ok(d)) => image_ext(
                mime_type.or_else(|| uri.split(';').next().and_then(|s| s.strip_prefix("data:"))),
                "",
            )
            .map(|ext| FileImage::Bytes { data: Arc::new(d), ext }),
            Some(Err(_)) => None,
            None => {
                let decoded = percent_decode(uri);
                image_ext(mime_type, &decoded).map(|_| FileImage::Path(decoded.into()))
            }
        },
    }
}

/// KHR_texture_transform (origen arriba, rotación en radianes) como
/// `uv_transform` (v hacia arriba, grados): la inversa de la del exportador.
pub(crate) fn from_khr(offset: [f32; 2], rotation: f32, scale: [f32; 2]) -> UvTransform {
    let (s, c) = rotation.sin_cos();
    UvTransform {
        offset: [offset[0] + s * scale[1], 1.0 - offset[1] - c * scale[1]],
        scale,
        rotation: rotation.to_degrees(),
    }
}

/// Copias de una malla colocadas por el nodo (las que exporta ModelEasy de `scatter`).
const INSTANCING: &str = "EXT_mesh_gpu_instancing";

/// Lee el glTF y lo valida; admite además como requeridas las extensiones
/// que se interpretan aquí (el crate solo acepta las suyas).
fn parse(bytes: &[u8]) -> Result<gltf::Gltf, String> {
    let file = gltf::Gltf::from_slice_without_validation(bytes).map_err(|e| format!("glTF no válido: {e}"))?;
    let mut root = file.document.into_json();
    root.extensions_required.retain(|e| e != INSTANCING);
    let document = gltf::Document::from_json(root).map_err(|e| format!("glTF no válido: {e}"))?;
    Ok(gltf::Gltf { document, blob: file.blob })
}

/// Colocación de cada copia de un nodo con EXT_mesh_gpu_instancing, en sus
/// ejes (None: sin la extensión).
fn gpu_instances(node: &gltf::Node, file: &gltf::Document, buffers: &[Option<Vec<u8>>]) -> Result<Option<Vec<DMat4>>, String> {
    let Some(ext) = node.extension_value(INSTANCING) else { return Ok(None) };
    let accessor = |name: &str| -> Result<Option<gltf::Accessor>, String> {
        let Some(i) = ext["attributes"].get(name) else { return Ok(None) };
        let acc = i.as_u64().and_then(|i| file.accessors().nth(i as usize));
        acc.map(Some).ok_or_else(|| format!("{INSTANCING}: {name} no es un accessor"))
    };
    let data = |b: gltf::Buffer| buffers.get(b.index()).and_then(|d| d.as_deref());
    let bad = |name: &str| format!("{INSTANCING}: no se puede leer {name}");
    let vec3 = |name: &str| -> Result<Option<Vec<DVec3>>, String> {
        let Some(acc) = accessor(name)? else { return Ok(None) };
        if acc.data_type() != gltf::accessor::DataType::F32 || acc.dimensions() != gltf::accessor::Dimensions::Vec3 {
            return Err(bad(name));
        }
        let it = gltf::accessor::Iter::<[f32; 3]>::new(acc, data).ok_or_else(|| bad(name))?;
        Ok(Some(it.map(|v| DVec3::from(v.map(f64::from))).collect()))
    };
    let translation = vec3("TRANSLATION")?;
    let scale = vec3("SCALE")?;
    let rotation: Option<Vec<DQuat>> = match accessor("ROTATION")? {
        None => None,
        Some(acc) => {
            use gltf::accessor::{DataType, Iter};
            let quat = |v: [f64; 4]| DQuat::from_array(v).normalize();
            Some(match acc.data_type() {
                DataType::F32 => Iter::<[f32; 4]>::new(acc, data).ok_or_else(|| bad("ROTATION"))?.map(|v| quat(v.map(f64::from))).collect(),
                DataType::I8 => Iter::<[i8; 4]>::new(acc, data)
                    .ok_or_else(|| bad("ROTATION"))?
                    .map(|v| quat(v.map(|x| (x as f64 / 127.0).max(-1.0))))
                    .collect(),
                DataType::I16 => Iter::<[i16; 4]>::new(acc, data)
                    .ok_or_else(|| bad("ROTATION"))?
                    .map(|v| quat(v.map(|x| (x as f64 / 32767.0).max(-1.0))))
                    .collect(),
                _ => return Err(bad("ROTATION")),
            })
        }
    };
    let count = [translation.as_ref().map(Vec::len), rotation.as_ref().map(Vec::len), scale.as_ref().map(Vec::len)]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
    Ok(Some(
        (0..count)
            .map(|i| {
                let t = translation.as_ref().and_then(|v| v.get(i)).copied().unwrap_or(DVec3::ZERO);
                let r = rotation.as_ref().and_then(|v| v.get(i)).copied().unwrap_or(DQuat::IDENTITY);
                let s = scale.as_ref().and_then(|v| v.get(i)).copied().unwrap_or(DVec3::ONE);
                DMat4::from_scale_rotation_translation(s, r, t)
            })
            .collect(),
    ))
}

pub(super) fn read(path: &Path) -> Result<Imported, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let file = parse(&bytes)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut notes: Vec<String> = Vec::new();

    let mut buffers: Vec<Option<Vec<u8>>> = Vec::new();
    for b in file.buffers() {
        buffers.push(match b.source() {
            gltf::buffer::Source::Bin => file.blob.clone(),
            gltf::buffer::Source::Uri(uri) => match load_uri(dir, uri) {
                Ok(data) => Some(data),
                Err(e) => return Err(format!("buffer {}: {e}", b.index())),
            },
        });
    }

    // Materiales: nombre único por material del archivo. Cada imagen se
    // lee una vez (varias texturas pueden compartirla).
    let mut images: HashMap<usize, Option<FileImage>> = HashMap::new();
    let mut keys: Vec<String> = Vec::new();
    let mut materials: Vec<FileMaterial> = Vec::new();
    for m in file.materials() {
        let index = m.index().unwrap_or(0);
        let mut key = clean_name(m.name().unwrap_or(""));
        if key.is_empty() {
            key = format!("material_{index}");
        }
        if keys.contains(&key) {
            key = format!("{key}_{index}");
        }
        keys.push(key.clone());
        let pbr = m.pbr_metallic_roughness();
        let [r, g, b, a] = pbr.base_color_factor();
        let mut fm = FileMaterial::plain(key);
        fm.color = [r, g, b];
        fm.metallic = pbr.metallic_factor();
        fm.roughness = pbr.roughness_factor();
        match m.alpha_mode() {
            gltf::material::AlphaMode::Blend => {
                fm.opacity = a;
                // Con opacity 1 el modo automático sería opaco (y el alfa de la imagen no contaría).
                fm.alpha_mode = (a >= 1.0).then_some(AlphaMode::Blend);
            }
            gltf::material::AlphaMode::Mask => {
                fm.opacity = a;
                fm.alpha_mode = Some(AlphaMode::Mask);
                fm.alpha_cutoff = m.alpha_cutoff().unwrap_or(0.5);
            }
            gltf::material::AlphaMode::Opaque => {}
        }
        if let Some(t) = m.transmission() {
            fm.transmission = t.transmission_factor();
            if t.transmission_texture().is_some() {
                notes.push("transmissionTexture no se importa (vale transmissionFactor)".into());
            }
            match m.volume() {
                Some(v) => {
                    fm.thin = v.thickness_factor() <= 0.0;
                    let (color, distance) = (v.attenuation_color(), v.attenuation_distance());
                    if distance.is_finite() && distance > 0.0 && color != [1.0; 3] {
                        fm.attenuation = Some((color, distance));
                    }
                    if v.thickness_texture().is_some() {
                        notes.push("thicknessTexture no se importa".into());
                    }
                }
                // Sin volumen, glTF la trata como pared fina.
                None => fm.thin = true,
            }
        }
        if let Some(ior) = m.ior().filter(|i| *i >= 1.0) {
            fm.ior = ior;
        }
        let strength = m.emissive_strength().unwrap_or(1.0);
        fm.emissive = Some(m.emissive_factor().map(|e| e * strength)).filter(|e| e.iter().any(|x| *x > 0.0));
        let mut image = |tex: gltf::Texture, tex_coord: u32, notes: &mut Vec<String>| -> Option<FileImage> {
            if tex_coord != 0 {
                notes.push("texturas con TEXCOORD_1 no se importan".into());
                return None;
            }
            let img = tex.source();
            let found = images.entry(img.index()).or_insert_with(|| image_of(&img, &buffers)).clone();
            if found.is_none() {
                notes.push("texturas que no son PNG ni JPEG no se importan".into());
            }
            found
        };
        let base = pbr.base_color_texture();
        let mr = pbr.metallic_roughness_texture();
        let emissive = m.emissive_texture();
        fm.image = base.as_ref().and_then(|i| image(i.texture(), i.tex_coord(), &mut notes));
        fm.metal_rough = mr.as_ref().and_then(|i| image(i.texture(), i.tex_coord(), &mut notes));
        fm.emissive_map = emissive.as_ref().and_then(|i| image(i.texture(), i.tex_coord(), &mut notes));
        if fm.emissive_map.is_some() && fm.emissive.is_none() {
            // En glTF el mapa se multiplica por emissiveFactor (negro por defecto).
            fm.emissive_map = None;
        }
        // KHR_texture_transform de cada textura (el crate no lo lee en las
        // de normales y oclusión: va en sus extensiones sin interpretar).
        let khr = |t: Option<gltf::texture::TextureTransform>| {
            t.map_or_else(UvTransform::default, |t| from_khr(t.offset(), t.rotation(), t.scale()))
        };
        let raw_khr = |v: Option<&serde_json::Value>| -> UvTransform {
            let Some(v) = v else { return UvTransform::default() };
            let pair = |key: &str, default: [f32; 2]| {
                v.get(key)
                    .and_then(|a| a.as_array())
                    .filter(|a| a.len() == 2)
                    .map_or(default, |a| [0, 1].map(|k| a[k].as_f64().unwrap_or(default[k] as f64) as f32))
            };
            let rotation = v.get("rotation").and_then(|r| r.as_f64()).unwrap_or(0.0) as f32;
            from_khr(pair("offset", [0.0; 2]), rotation, pair("scale", [1.0; 2]))
        };
        let mut transforms: Vec<(&str, UvTransform)> = Vec::new();
        if let Some(i) = &base {
            transforms.push(("color", khr(i.texture_transform())));
        }
        if let Some(i) = &mr {
            transforms.push(("metal_rough", khr(i.texture_transform())));
        }
        if let Some(i) = &emissive {
            transforms.push(("emissive", khr(i.texture_transform())));
        }
        if let Some(n) = m.normal_texture() {
            fm.normal = image(n.texture(), n.tex_coord(), &mut notes);
            fm.normal_scale = n.scale();
            transforms.push(("normal", raw_khr(n.extension_value("KHR_texture_transform"))));
        }
        if let Some(o) = m.occlusion_texture() {
            fm.occlusion = image(o.texture(), o.tex_coord(), &mut notes);
            fm.occlusion_strength = o.strength();
            transforms.push(("occlusion", raw_khr(o.extension_value("KHR_texture_transform"))));
        }
        // La del color es la del material; los mapas con otra llevan la suya.
        let main = transforms.first().map(|e| e.1).unwrap_or_default();
        fm.uv_transform = Some(main).filter(|t| !t.is_identity());
        for (name, t) in &transforms {
            if let Some(slot) = fm.map_transforms.slot(name).filter(|_| *t != main) {
                *slot = Some(*t);
            }
        }
        let normal_t = fm.map_transforms.normal.unwrap_or(main);
        if let Some(normal) = &fm.normal {
            // El exportador reorienta el mapa para los motores (que no giran
            // las tangentes); en el material va en el marco de la textura.
            let bytes = match normal {
                FileImage::Bytes { data, .. } => Ok(data.to_vec()),
                FileImage::Path(p) => std::fs::read(dir.join(p)).map_err(|e| e.to_string()),
            };
            match bytes.and_then(|b| crate::texture::normals_from_engine(&b, &normal_t)) {
                Ok(Some(png)) => fm.normal = Some(FileImage::Bytes { data: Arc::new(png), ext: "png" }),
                Ok(None) => {}
                Err(e) => notes
                    .push(format!("mapa de normales con KHR_texture_transform girado: {e}; se usa tal cual")),
            }
        }
        materials.push(fm);
    }

    // Transformación de cada nodo en el mundo (en reposo) y su padre.
    let count = file.nodes().count();
    let mut parent_of: Vec<Option<usize>> = vec![None; count];
    for n in file.nodes() {
        for c in n.children() {
            parent_of[c.index()] = Some(n.index());
        }
    }
    let locals: Vec<DMat4> = file
        .nodes()
        .map(|n| DMat4::from_cols_array_2d(&n.transform().matrix().map(|c| c.map(f64::from))))
        .collect();
    let world: Vec<DMat4> = (0..count)
        .map(|i| {
            let (mut m, mut cur, mut steps) = (locals[i], parent_of[i], 0);
            while let Some(p) = cur {
                m = locals[p] * m;
                cur = parent_of[p];
                steps += 1;
                if steps > count {
                    break;
                }
            }
            m
        })
        .collect();

    // Articulaciones: las de todos los skins, cada nodo una vez, con su pose
    // de enlace B (la de las matrices inversas): la malla con piel está en
    // ella sin deformar (colocada como la deja la raíz del skin, N), y es el
    // reposo de los huesos. N·IBM⁻¹ es esa pose para cada articulación.
    let mut joint_of: HashMap<usize, usize> = HashMap::new();
    let mut joint_nodes: Vec<usize> = Vec::new();
    let mut binds: Vec<DMat4> = Vec::new();
    let mut skin_place: HashMap<usize, DMat4> = HashMap::new();
    for skin in file.skins() {
        let ibm: Vec<DMat4> = skin
            .reader(|b| buffers.get(b.index()).and_then(|d| d.as_deref()))
            .read_inverse_bind_matrices()
            .map(|it| it.map(|m| DMat4::from_cols_array_2d(&m.map(|c| c.map(f64::from)))).collect())
            .unwrap_or_default();
        let ibm_of = |k: usize| {
            ibm.get(k).copied().filter(|m| m.determinant().abs() > 1e-20).unwrap_or(DMat4::IDENTITY)
        };
        let nodes: Vec<usize> = skin.joints().map(|j| j.index()).collect();
        // La raíz del skin: la primera sin otra articulación suya por encima.
        let under = |node: usize| {
            let (mut cur, mut steps) = (parent_of[node], 0);
            while let Some(p) = cur {
                if nodes.contains(&p) {
                    return true;
                }
                cur = parent_of[p];
                steps += 1;
                if steps > count {
                    break;
                }
            }
            false
        };
        let root = (0..nodes.len()).find(|&k| !under(nodes[k])).unwrap_or(0);
        let place = nodes.get(root).map_or(DMat4::IDENTITY, |&n| world[n] * ibm_of(root));
        skin_place.insert(skin.index(), place);
        for (k, &node) in nodes.iter().enumerate() {
            joint_of.entry(node).or_insert_with(|| {
                joint_nodes.push(node);
                binds.push(place * ibm_of(k).inverse());
                joint_nodes.len() - 1
            });
        }
    }
    // Las piezas rígidas animadas (nodos con claves que no son articulaciones
    // y llevan alguna malla debajo) también son huesos: su reposo, colocado
    // como la articulación que tengan encima, y sus mallas pegadas a ellos.
    let mut with_mesh = vec![false; count];
    for n in file.nodes().filter(|n| n.mesh().is_some()) {
        let (mut cur, mut steps) = (Some(n.index()), 0);
        while let Some(i) = cur {
            if std::mem::replace(&mut with_mesh[i], true) || steps > count {
                break;
            }
            cur = parent_of[i];
            steps += 1;
        }
    }
    let depth = |node: usize| {
        let (mut cur, mut d) = (parent_of[node], 0);
        while let Some(p) = cur {
            d += 1;
            if d > count {
                break;
            }
            cur = parent_of[p];
        }
        d
    };
    let mut animated: Vec<usize> = file
        .animations()
        .flat_map(|a| a.channels().collect::<Vec<_>>())
        .filter(|c| c.target().property() != gltf::animation::Property::MorphTargetWeights)
        .map(|c| c.target().node().index())
        .filter(|&n| with_mesh[n] && !joint_of.contains_key(&n))
        .collect();
    animated.sort_by_key(|&n| (depth(n), n));
    animated.dedup();
    for node in animated {
        let (mut cur, mut steps, mut above) = (parent_of[node], 0, None);
        while let Some(i) = cur {
            if let Some(&j) = joint_of.get(&i) {
                above = Some(j);
                break;
            }
            cur = parent_of[i];
            steps += 1;
            if steps > count {
                break;
            }
        }
        let bind = match above {
            Some(j) => binds[j] * world[joint_nodes[j]].inverse() * world[node],
            None => world[node],
        };
        joint_of.insert(node, joint_nodes.len());
        joint_nodes.push(node);
        binds.push(bind);
    }
    // Con huesos, lo que no cuelga de ninguno va a una raíz quieta (si no,
    // los pesos lo repartirían entre los huesos cercanos).
    let spare_root = (!joint_nodes.is_empty()).then_some(joint_nodes.len());
    // La articulación más cercana por encima de un nodo (él incluido).
    let joint_above = |node: usize| -> Option<usize> {
        let (mut cur, mut steps) = (Some(node), 0);
        while let Some(i) = cur {
            if let Some(&j) = joint_of.get(&i) {
                return Some(j);
            }
            cur = parent_of[i];
            steps += 1;
            if steps > count {
                break;
            }
        }
        None
    };

    // Nodos de la escena.
    let scene = file.default_scene().or_else(|| file.scenes().next());
    let roots: Vec<gltf::Node> = match scene {
        Some(s) => s.nodes().collect(),
        None => file.nodes().filter(|n| parent_of[n.index()].is_none()).collect(),
    };
    let mut stack: Vec<gltf::Node> = roots;
    let mut parts = Vec::new();
    let mut part_weights: Vec<Vec<Vec<(u16, f32)>>> = Vec::new();
    // Formas clave: las de todas las mallas, juntas por nombre; de cada pieza,
    // la forma de cada uno de sus morph targets y sus desplazamientos.
    let mut morphs: Vec<FileMorph> = Vec::new();
    let mut part_morphs: Vec<(Vec<usize>, Vec<Vec<DVec3>>)> = Vec::new();
    let mut node_morphs: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut used_materials: HashSet<String> = HashSet::new();
    let mut cameras: Vec<FileCamera> = Vec::new();
    while let Some(node) = stack.pop() {
        if !visited.insert(node.index()) {
            continue;
        }
        stack.extend(node.children());
        if let Some(cam) = node.camera() {
            match cam.projection() {
                gltf::camera::Projection::Perspective(p) => {
                    let name = cam
                        .name()
                        .or(node.name())
                        .map(clean_name)
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| format!("camara_{}", node.index()));
                    cameras.push(FileCamera {
                        name,
                        world: world[node.index()],
                        fov: (p.yfov() as f64).to_degrees(),
                        aspect: p.aspect_ratio().map(f64::from),
                    });
                }
                gltf::camera::Projection::Orthographic(_) => {
                    notes.push("las cámaras ortográficas no se importan".into());
                }
            }
        }
        let Some(mesh) = node.mesh() else { continue };
        let part = node
            .name()
            .or(mesh.name())
            .map(clean_name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("pieza_{}", node.index()));
        // Con piel, la malla va a la pose de enlace (colocada con N) y cada
        // vértice con sus articulaciones; sin ella, entera con la articulación
        // que tenga encima, en la pose de enlace de esa articulación.
        let skin: Option<(DMat4, Vec<u16>)> = node.skin().map(|skin| {
            (skin_place[&skin.index()], skin.joints().map(|j| joint_of[&j.index()] as u16).collect())
        });
        let anchor = joint_above(node.index());
        let rigid_place = match anchor {
            Some(j) => binds[j] * world[joint_nodes[j]].inverse() * world[node.index()],
            None => world[node.index()],
        };
        let anchor = anchor.or(spare_root).map(|j| j as u16);
        let targets = mesh.primitives().map(|p| p.morph_targets().count()).max().unwrap_or(0);
        let ids: Vec<usize> = morph_ids(&mesh, &node, &part, targets, &mut morphs);
        if !ids.is_empty() {
            node_morphs.insert(node.index(), ids.clone());
        }
        let mut builder = Builder::new();
        let mut skinned = false;
        for prim in mesh.primitives() {
            let reader = prim.reader(|b| buffers.get(b.index()).and_then(|d| d.as_deref()));
            let Some(positions) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.collect();
            let normals: Option<Vec<[f32; 3]>> = reader.read_normals().map(Iterator::collect);
            let uvs: Option<Vec<[f32; 2]>> = reader.read_tex_coords(0).map(|t| t.into_f32().collect());
            let colors: Option<Vec<[f32; 4]>> = reader.read_colors(0).map(|c| c.into_rgba_f32().collect());
            // Hasta 8 huesos por vértice: JOINTS_0 y, si lo hay, JOINTS_1.
            let widen = |a: Vec<[u16; 4]>, b: Option<Vec<[u16; 4]>>| -> Vec<[u16; INFLUENCES]> {
                a.iter()
                    .enumerate()
                    .map(|(i, j)| {
                        let hi = b.as_ref().and_then(|b| b.get(i)).copied().unwrap_or([0; 4]);
                        std::array::from_fn(|k| if k < 4 { j[k] } else { hi[k - 4] })
                    })
                    .collect()
            };
            let joints = reader.read_joints(0).map(|j| j.into_u16().collect()).map(|j| {
                widen(j, reader.read_joints(1).map(|j| j.into_u16().collect()))
            });
            let weights: Option<Vec<[f32; INFLUENCES]>> = reader.read_weights(0).map(|w| {
                let hi: Option<Vec<[f32; 4]>> = reader.read_weights(1).map(|w| w.into_f32().collect());
                w.into_f32()
                    .enumerate()
                    .map(|(i, w)| {
                        let hi = hi.as_ref().and_then(|h| h.get(i)).copied().unwrap_or([0.0; 4]);
                        std::array::from_fn(|k| if k < 4 { w[k] } else { hi[k - 4] })
                    })
                    .collect()
            });
            let indices: Vec<u32> = match reader.read_indices() {
                Some(i) => i.into_u32().collect(),
                None => (0..positions.len() as u32).collect(),
            };
            let tris: Vec<[u32; 3]> = match prim.mode() {
                Mode::Triangles => indices.as_chunks::<3>().0.to_vec(),
                Mode::TriangleStrip => (0..indices.len().saturating_sub(2))
                    .map(|i| {
                        let (a, b, c) = (indices[i], indices[i + 1], indices[i + 2]);
                        if i % 2 == 0 {
                            [a, b, c]
                        } else {
                            [b, a, c]
                        }
                    })
                    .collect(),
                Mode::TriangleFan => (1..indices.len().saturating_sub(1))
                    .map(|i| [indices[0], indices[i], indices[i + 1]])
                    .collect(),
                _ => {
                    notes.push("los puntos y las líneas no se importan".into());
                    continue;
                }
            };
            let material = prim.material().index().map(|i| keys[i].clone());
            if let Some(m) = &material {
                used_materials.insert(m.clone());
            }
            let n = positions.len();
            // Desplazamiento de cada vértice en cada morph target (sin POSITION: 0).
            let displaced: Vec<Option<Vec<[f32; 3]>>> = reader
                .read_morph_targets()
                .map(|(p, _, _)| p.map(Iterator::collect).filter(|p: &Vec<[f32; 3]>| p.len() >= n))
                .collect();
            let prim_skin = match (&skin, &joints, &weights) {
                (Some(s), Some(j), Some(w)) if j.len() >= n && w.len() >= n => Some((s, j, w)),
                _ => None,
            };
            skinned |= prim_skin.is_some();
            let vertex = |i: u32| -> Vertex {
                let i = i as usize;
                let p = positions[i];
                let mut v = Vertex {
                    p: DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64),
                    // glTF tiene v hacia abajo; ModelEasy, hacia arriba (como OBJ).
                    uv: uvs
                        .as_ref()
                        .and_then(|u| u.get(i))
                        .map(|u| DVec2::new(u[0] as f64, 1.0 - u[1] as f64)),
                    color: colors.as_ref().and_then(|c| c.get(i)).copied(),
                    normal: normals
                        .as_ref()
                        .and_then(|v| v.get(i))
                        .map(|v| DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)),
                    ..Vertex::default()
                };
                match prim_skin {
                    Some(((place, ids), js, ws)) => {
                        v.p = place.transform_point3(v.p);
                        v.normal = v.normal.map(|n| place.transform_vector3(n));
                        let total: f32 = ws[i].iter().filter(|w| **w > 0.0).sum();
                        for k in 0..INFLUENCES {
                            let (j, w) = (js[i][k] as usize, ws[i][k].max(0.0) / total.max(1e-12));
                            if let (Some(&id), true) = (ids.get(j), w > 0.0) {
                                v.joints[k] = id;
                                v.weights[k] = w;
                            }
                        }
                    }
                    None => {
                        if let Some(a) = anchor {
                            v.joints[0] = a;
                            v.weights[0] = 1.0;
                        }
                    }
                }
                v
            };
            let morph_of = |i: u32| -> Vec<DVec3> {
                (0..targets)
                    .map(|t| {
                        let Some(Some(d)) = displaced.get(t) else {
                            return DVec3::ZERO;
                        };
                        let d = d[i as usize];
                        let d = DVec3::new(d[0] as f64, d[1] as f64, d[2] as f64);
                        match prim_skin {
                            Some(((place, _), _, _)) => place.transform_vector3(d),
                            None => d,
                        }
                    })
                    .collect()
            };
            for t in tris {
                if t.iter().any(|&i| i as usize >= n) {
                    continue;
                }
                let morph: Vec<Vec<DVec3>> =
                    if targets > 0 { t.iter().map(|&i| morph_of(i)).collect() } else { Vec::new() };
                builder.polygon_morphed(&t.map(vertex), &morph, material.as_deref(), &part);
            }
        }
        // Lo que tiene piel ya está colocado (en la pose de enlace).
        let transform = if skinned { DMat4::IDENTITY } else { rigid_place };
        // Con EXT_mesh_gpu_instancing, una pieza por copia (las de una malla
        // con piel no tienen sentido: la piel ya la coloca).
        let copies = match gpu_instances(&node, &file, &buffers)? {
            Some(list) if !skinned => list,
            Some(_) => {
                notes.push(format!("{part}: copias de una malla con piel (se importa una)"));
                vec![DMat4::IDENTITY]
            }
            None => vec![DMat4::IDENTITY],
        };
        let last = copies.len().saturating_sub(1);
        for (k, m) in copies.into_iter().enumerate() {
            let piece = if k == last { std::mem::take(&mut builder) } else { builder.clone() };
            let built = piece.finish_all(transform * m);
            part_morphs.push((ids.clone(), built.morph));
            parts.push(built.mesh);
            part_weights.push(built.skin);
        }
    }

    // Los desplazamientos de cada forma para los vértices de todas las piezas.
    let total: usize = parts.iter().map(|p| p.positions.len()).sum();
    for m in &mut morphs {
        m.deltas = vec![DVec3::ZERO; total];
    }
    let mut offset = 0;
    for ((ids, per_vertex), m) in part_morphs.iter().zip(&parts) {
        for (v, ds) in per_vertex.iter().enumerate() {
            for (&id, d) in ids.iter().zip(ds) {
                morphs[id].deltas[offset + v] = *d;
            }
        }
        offset += m.positions.len();
    }
    let mesh = assemble(parts);
    materials.retain(|m| used_materials.contains(&m.key));
    let weights: Vec<Vec<(u16, f32)>> = part_weights.concat();

    // Las articulaciones con su reposo, y sus animaciones.
    let mut names: Vec<String> = Vec::new();
    let mut joints: Vec<FileJoint> = joint_nodes
        .iter()
        .map(|&node| {
            let n = file.nodes().nth(node).expect("nodo");
            let base_name = n
                .name()
                .map(clean_name)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("hueso_{node}"));
            let mut name = base_name.clone();
            for k in 2.. {
                if !names.contains(&name) {
                    break;
                }
                name = format!("{base_name}_{k}");
            }
            names.push(name.clone());
            let parent = parent_of[node].and_then(joint_above);
            let parent_world = parent_of[node].map_or(DMat4::IDENTITY, |p| world[p]);
            let base = match parent {
                Some(pj) => world[joint_nodes[pj]].inverse() * parent_world,
                None => parent_world,
            };
            let (t, r, s) = n.transform().decomposed();
            FileJoint {
                name,
                parent,
                bind: binds[joint_of[&node]],
                base,
                local: (
                    DVec3::from(t.map(f64::from)),
                    DQuat::from_array(r.map(f64::from)).normalize(),
                    DVec3::from(s.map(f64::from)),
                ),
                deform: false,
                tail: None,
            }
        })
        .collect();
    if let Some(r) = spare_root {
        if weights.iter().flatten().any(|&(j, x)| j as usize == r && x > 0.0) {
            let mut name = "raiz".to_string();
            for k in 2.. {
                if !names.contains(&name) {
                    break;
                }
                name = format!("raiz_{k}");
            }
            joints.push(FileJoint {
                name,
                parent: None,
                bind: DMat4::IDENTITY,
                base: DMat4::IDENTITY,
                local: (DVec3::ZERO, DQuat::IDENTITY, DVec3::ONE),
                deform: false,
                tail: None,
            });
        }
    }
    for w in &weights {
        for &(j, x) in w {
            if x > 0.0 {
                if let Some(joint) = joints.get_mut(j as usize) {
                    joint.deform = true;
                }
            }
        }
    }
    let mut animations: Vec<FileAnimation> = Vec::new();
    let mut morph_animations: Vec<FileMorphAnimation> = Vec::new();
    for (ai, anim) in file.animations().enumerate() {
        let mut name = anim
            .name()
            .map(clean_name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("animacion_{ai}"));
        // Las que se repiten: con extras.loop (el exportador de ModelEasy) o
        // con el sufijo con que las nombra Godot (y el exportador con target godot).
        let mut looping = anim
            .extras()
            .as_ref()
            .and_then(|e| serde_json::from_str::<serde_json::Value>(e.get()).ok())
            .is_some_and(|e| e["loop"] == serde_json::Value::Bool(true));
        if name.ends_with("-loop") {
            looping = true;
            name.truncate(name.len() - "-loop".len());
        }
        let mut channels = Vec::new();
        let mut morph_channels: Vec<FileMorphChannel> = Vec::new();
        for ch in anim.channels() {
            let node = ch.target().node().index();
            let channel = match ch.target().property() {
                gltf::animation::Property::Translation => Channel::Position,
                gltf::animation::Property::Rotation => Channel::Rotation,
                gltf::animation::Property::Scale => Channel::Scale,
                gltf::animation::Property::MorphTargetWeights => {
                    let Some(ids) = node_morphs.get(&node) else {
                        continue;
                    };
                    let reader = ch.reader(|b| buffers.get(b.index()).and_then(|d| d.as_deref()));
                    let Some(times) = reader.read_inputs() else {
                        continue;
                    };
                    let times: Vec<f64> = times.map(f64::from).collect();
                    let Some(gltf::animation::util::ReadOutputs::MorphTargetWeights(w)) =
                        reader.read_outputs()
                    else {
                        continue;
                    };
                    let flat: Vec<f64> = w.into_f32().map(f64::from).collect();
                    let cubic = ch.sampler().interpolation() == gltf::animation::Interpolation::CubicSpline;
                    let step = ch.sampler().interpolation() == gltf::animation::Interpolation::Step;
                    for (t, &id) in ids.iter().enumerate() {
                        // Varios nodos con la misma forma: vale el primero.
                        if morph_channels.iter().any(|c| c.morph == id) {
                            continue;
                        }
                        // Los pesos van por clave: los de todos los targets seguidos.
                        let values: Vec<[f64; 4]> =
                            flat.iter().skip(t).step_by(ids.len()).map(|&x| [x, 0.0, 0.0, 0.0]).collect();
                        let (times, values) = if cubic {
                            super::rig::sample_cubic(&times, &values, false, 30.0)
                        } else {
                            (times.clone(), values)
                        };
                        let n = times.len().min(values.len());
                        if n > 0 {
                            morph_channels.push(FileMorphChannel {
                                morph: id,
                                step,
                                times: times[..n].to_vec(),
                                values: values[..n].iter().map(|v| v[0]).collect(),
                            });
                        }
                    }
                    continue;
                }
            };
            let Some(&joint) = joint_of.get(&node) else {
                notes.push("las animaciones de nodos que no son huesos no se importan".into());
                continue;
            };
            let reader = ch.reader(|b| buffers.get(b.index()).and_then(|d| d.as_deref()));
            let Some(times) = reader.read_inputs() else {
                continue;
            };
            let times: Vec<f64> = times.map(f64::from).collect();
            let values: Vec<[f64; 4]> = match reader.read_outputs() {
                Some(gltf::animation::util::ReadOutputs::Translations(it)) => {
                    it.map(|v| [v[0] as f64, v[1] as f64, v[2] as f64, 0.0]).collect()
                }
                Some(gltf::animation::util::ReadOutputs::Scales(it)) => {
                    it.map(|v| [v[0] as f64, v[1] as f64, v[2] as f64, 0.0]).collect()
                }
                Some(gltf::animation::util::ReadOutputs::Rotations(it)) => {
                    it.into_f32().map(|v| v.map(f64::from)).collect()
                }
                _ => continue,
            };
            let (step, (times, values)) = match ch.sampler().interpolation() {
                gltf::animation::Interpolation::Step => (true, (times, values)),
                gltf::animation::Interpolation::Linear => (false, (times, values)),
                gltf::animation::Interpolation::CubicSpline => {
                    (false, super::rig::sample_cubic(&times, &values, channel == Channel::Rotation, 30.0))
                }
            };
            let n = times.len().min(values.len());
            if n > 0 {
                channels.push(FileChannel {
                    joint,
                    channel,
                    step,
                    times: times[..n].to_vec(),
                    values: values[..n].to_vec(),
                });
            }
        }
        if !morph_channels.is_empty() {
            morph_animations.push(FileMorphAnimation {
                name: name.clone(),
                looping,
                channels: morph_channels,
            });
        }
        if !channels.is_empty() {
            animations.push(FileAnimation { name, looping, channels });
        }
    }
    let (morphs, morph_animations) = drop_still_morphs(morphs, morph_animations);
    let rig = (!joints.is_empty()).then_some(FileRig { joints, weights, animations });
    Ok(Imported {
        mesh,
        materials,
        notes,
        rig,
        cameras,
        morphs,
        morph_animations,
        ..Imported::default()
    })
}

/// Las formas de los morph targets de una malla (índices en `morphs`): se
/// llaman como en `extras.targetNames` (lo que escriben Blender y ModelEasy) y
/// las del mismo nombre en varias mallas son una sola forma. El peso por
/// defecto, el del nodo o el de la malla.
fn morph_ids(
    mesh: &gltf::Mesh,
    node: &gltf::Node,
    part: &str,
    targets: usize,
    morphs: &mut Vec<FileMorph>,
) -> Vec<usize> {
    let names: Vec<String> = mesh
        .extras()
        .as_ref()
        .and_then(|e| serde_json::from_str::<serde_json::Value>(e.get()).ok())
        .and_then(|e| {
            e["targetNames"]
                .as_array()
                .map(|a| a.iter().map(|n| n.as_str().map(clean_name).unwrap_or_default()).collect())
        })
        .unwrap_or_default();
    let weights = node.weights().or(mesh.weights()).unwrap_or(&[]);
    (0..targets)
        .map(|t| {
            let name = names
                .get(t)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("{part}_forma_{t}"));
            morphs.iter().position(|m| m.name == name).unwrap_or_else(|| {
                let weight = weights.get(t).map_or(0.0, |&w| w as f64);
                morphs.push(FileMorph {
                    name,
                    weight: if weight.is_finite() { weight } else { 0.0 },
                    deltas: Vec::new(),
                });
                morphs.len() - 1
            })
        })
        .collect()
}

/// Quita las formas que no mueven ningún vértice (y los canales que las animan).
fn drop_still_morphs(
    morphs: Vec<FileMorph>,
    animations: Vec<FileMorphAnimation>,
) -> (Vec<FileMorph>, Vec<FileMorphAnimation>) {
    let mut remap = Vec::with_capacity(morphs.len());
    let mut kept = Vec::new();
    for m in morphs {
        if m.deltas.iter().any(|d| *d != DVec3::ZERO) {
            remap.push(Some(kept.len()));
            kept.push(m);
        } else {
            remap.push(None);
        }
    }
    let animations = animations
        .into_iter()
        .filter_map(|mut a| {
            a.channels.retain_mut(|c| match remap[c.morph] {
                Some(k) => {
                    c.morph = k;
                    true
                }
                None => false,
            });
            (!a.channels.is_empty()).then_some(a)
        })
        .collect();
    (kept, animations)
}
