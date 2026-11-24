//! Dibujo del visor con wgpu en una textura propia (con MSAA y profundidad)
//! que egui muestra como una imagen.

use bytemuck::{Pod, Zeroable};
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use eframe::wgpu::util::DeviceExt;
use glam::Vec3;
use std::sync::Arc;

use crate::camera::OrbitCamera;
use crate::geometry::{TextureLayer, Vertex, TEXTURE_SIZE};

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// La misma textura vista sin conversión sRGB, como la lee egui.
const EGUI_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Normal y profundidad de la vista, del prepase de la oclusión ambiente.
const GBUF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
/// Lado del mapa de sombras (el mismo que `SHADOW_SIZE` en el shader).
const SHADOW_SIZE: u32 = 2048;
/// Capas del mapa de sombras: dos ajustadas a lo que ve la cámara y la escena entera.
const CASCADES: usize = 3;
/// Fondo en espacio lineal.
pub const BACKGROUND: [f64; 3] = [0.028, 0.031, 0.038];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LineVertex {
    pub pos: [f32; 3],
    /// Lineal, con alfa.
    pub color: [f32; 4],
    /// 1 = se desvanece lejos del centro de la rejilla.
    pub fade: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    cascades: [[[f32; 4]; 4]; CASCADES],
    /// Metros por píxel de cada capa.
    cascade_texel: [f32; 4],
    /// Metros de profundidad de cada capa.
    cascade_range: [f32; 4],
    /// Profundidad en la vista hasta la que vale cada una de las dos primeras.
    cascade_split: [f32; 4],
    eye: [f32; 4],
    grid: [f32; 4],
    sun: [f32; 4],
    /// x = 1: textura de cuadros según las UV.
    mode: [f32; 4],
    /// Color de la luz dominante del entorno; w = 1 si la hay.
    sun_color: [f32; 4],
    /// x = 1 si hay sombras; z, tangente del radio de la luz.
    shadow: [f32; 4],
    /// Suelo que recoge sombras: centro (x, z), radio y altura.
    ground: [f32; 4],
    /// x = 1 si hay oclusión ambiente.
    effects: [f32; 4],
}

/// Parámetros de la oclusión ambiente (ssao.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SsaoParams {
    proj: [[f32; 4]; 4],
    /// Radio en metros, 1 si es ortográfica y tamaño en píxeles.
    params: [f32; 4],
}

/// Parámetros del entorno (group 1, binding 0).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EnvParams {
    inv_view_proj: [[f32; 4]; 4],
    /// x = 1 si hay entorno, y = giro (rad), z = intensidad, w = 1 si se ve de fondo.
    params: [f32; 4],
    /// Difuso en armónicos esféricos (rgb).
    sh: [[f32; 4]; 9],
}

/// Texturas y estado del entorno subido.
struct EnvGpu {
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    sampler: wgpu::Sampler,
    group: wgpu::BindGroup,
    /// El entorno subido (por identidad) y sus parámetros.
    lighting: Option<Arc<modeleasy_geom::environment::Lighting>>,
    rotation: f32,
    intensity: f32,
    background: bool,
    /// La luz dominante en el mundo (con el giro y la intensidad).
    sun: Option<modeleasy_geom::environment::Sun>,
}

/// f32 → f16 (redondeo al más cercano; satura en 65504).
fn f16_bits(x: f32) -> u16 {
    let x = x.clamp(0.0, 65504.0);
    if x < 6.1e-5 {
        // Subnormales (y cero): mantisa = x / 2^-24.
        return (x / 5.960_464_5e-8).round() as u16;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x7f_ffff;
    let mut h = ((exp as u32) << 10) | (mant >> 13);
    if mant & 0x1000 != 0 {
        h += 1;
    }
    h.min(0x7bff) as u16
}

/// Bytes Rgba16Float de un mapa de entorno.
fn env_bytes(map: &modeleasy_geom::environment::EnvMap) -> Vec<u8> {
    map.data
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .flat_map(|c| f16_bits(c).to_le_bytes())
        .collect()
}

impl EnvGpu {
    fn new(device: &wgpu::Device, rs: &RenderState) -> EnvGpu {
        let tex = |binding, dim| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: dim,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("visor entorno"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex(1, wgpu::TextureViewDimension::D2Array),
                tex(2, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("visor entorno"),
            size: std::mem::size_of::<EnvParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // u da la vuelta; v (de polo a polo) se recorta.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("visor entorno"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = Self::make_group(rs, &layout, &params, &sampler, None);
        EnvGpu { layout, params, sampler, group, lighting: None, rotation: 0.0, intensity: 1.0, background: false, sun: None }
    }

    fn make_group(
        rs: &RenderState,
        layout: &wgpu::BindGroupLayout,
        params: &wgpu::Buffer,
        sampler: &wgpu::Sampler,
        lighting: Option<&modeleasy_geom::environment::Lighting>,
    ) -> wgpu::BindGroup {
        let device = &rs.device;
        let empty = modeleasy_geom::environment::EnvMap { width: 1, height: 1, data: vec![[0.0; 3]] };
        let layers: Vec<&modeleasy_geom::environment::EnvMap> = match lighting {
            Some(l) => l.specular.iter().collect(),
            None => vec![&empty; 2],
        };
        let upload = |label: &str, maps: &[&modeleasy_geom::environment::EnvMap], dim| {
            let (w, h) = (maps[0].width as u32, maps[0].height as u32);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: maps.len() as u32 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (i, m) in maps.iter().enumerate() {
                rs.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: 0, y: 0, z: i as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &env_bytes(m),
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 8), rows_per_image: Some(h) },
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
            }
            texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(dim), ..Default::default() })
        };
        let spec = upload("visor reflejos", &layers, wgpu::TextureViewDimension::D2Array);
        let bg_map = lighting.map_or(&empty, |l| &l.background);
        let bg = upload("visor fondo", &[bg_map], wgpu::TextureViewDimension::D2);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("visor entorno"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&spec) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&bg) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    }
}

/// Parámetros de un fotograma.
pub struct FrameParams<'a> {
    pub size: [u32; 2],
    pub camera: &'a OrbitCamera,
    pub scene_radius: f32,
    /// Centro (x, z) y radio de la rejilla.
    pub grid: (f32, f32, f32),
    /// Cuadros de prueba según las UV en vez del color.
    pub checker: bool,
}

struct Target {
    size: [u32; 2],
    msaa: Option<wgpu::TextureView>,
    resolved: wgpu::TextureView,
    depth: wgpu::TextureView,
    texture_id: egui::TextureId,
    /// Prepase de la oclusión ambiente (sin MSAA): normal y profundidad.
    gbuf: wgpu::TextureView,
    gbuf_depth: wgpu::TextureView,
    /// Oclusión ambiente sin desenfocar y desenfocada.
    ao_raw: wgpu::TextureView,
    ao: wgpu::TextureView,
    ssao_group: wgpu::BindGroup,
    blur_group: wgpu::BindGroup,
    /// Mapa de sombras y oclusión para la pasada principal (group 2).
    frame_group: wgpu::BindGroup,
}

/// Sombras de la luz dominante del entorno y oclusión ambiente.
struct Effects {
    /// Todas las capas del mapa (para leerlo) y cada una (para dibujarla).
    shadow_view: wgpu::TextureView,
    shadow_layers: Vec<wgpu::TextureView>,
    shadow_sampler: wgpu::Sampler,
    shadow_pipeline: wgpu::RenderPipeline,
    /// El mapa de sombras está al día con la malla, la luz y la cámara.
    shadow_fresh: bool,
    /// La capa de la escena entera está al día (no depende de la cámara).
    whole_fresh: bool,
    /// Cámaras de la luz de cada capa y la vista para la que se ajustaron.
    light: Option<Cascades>,
    frame_layout: wgpu::BindGroupLayout,
    prepass_pipeline: wgpu::RenderPipeline,
    prepass_ground_pipeline: wgpu::RenderPipeline,
    /// El suelo en la pasada principal (oscurece lo de detrás).
    ground_pipeline: wgpu::RenderPipeline,
    ssao_layout: wgpu::BindGroupLayout,
    ssao_params: wgpu::Buffer,
    ssao_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    /// Caja de lo opaco (lo que hace sombra).
    bounds: Option<(Vec3, Vec3)>,
}

/// Cámara ortográfica de la luz: matriz del mundo al mapa, metros por píxel
/// y metros de profundidad.
type LightCamera = (glam::Mat4, f32, f32);

/// La cámara ortográfica de la luz que abarca la caja: matriz del mundo al
/// mapa (profundidad 0 en lo más cercano a la luz), metros por píxel y
/// metros de profundidad. Con `focus`, solo el trozo del mapa que cubre esos
/// puntos (vistos desde la luz), con la misma profundidad: todo lo que hace
/// sombra sigue dentro.
fn light_camera(to_light: Vec3, (lo, hi): (Vec3, Vec3), focus: Option<&[Vec3]>) -> LightCamera {
    use glam::camera::rh::{proj::directx, view::look_to_mat4};
    let forward = -to_light.normalize();
    let up = if forward.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let view = look_to_mat4(Vec3::ZERO, forward, up);
    let corners = (0..8).map(|k| {
        Vec3::new(
            if k & 1 == 0 { lo.x } else { hi.x },
            if k & 2 == 0 { lo.y } else { hi.y },
            if k & 4 == 0 { lo.z } else { hi.z },
        )
    });
    let span = |points: &mut dyn Iterator<Item = Vec3>| {
        points.fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(a, b), p| {
            let q = view.transform_point3(p);
            (a.min(q), b.max(q))
        })
    };
    let (a, b) = span(&mut corners.into_iter());
    let (mut fa, mut fb) = (a, b);
    if let Some(points) = focus {
        let (pa, pb) = span(&mut points.iter().copied());
        fa = fa.max(pa);
        fb = fb.min(pb);
        if fa.x >= fb.x || fa.y >= fb.y {
            (fa, fb) = (a, b);
        }
    }
    let mut extent = (fb.x - fa.x).max(fb.y - fa.y).max(1e-4) * 1.02;
    let (mut cx, mut cy) = ((fa.x + fb.x) * 0.5, (fa.y + fb.y) * 0.5);
    if focus.is_some() {
        // Tamaños y centros en pasos fijos: la sombra no tiembla al mover la cámara.
        extent = 1.1f32.powf(extent.log(1.1).ceil());
        let step = extent / SHADOW_SIZE as f32;
        (cx, cy) = ((cx / step).round() * step, (cy / step).round() * step);
    }
    let margin = (b.z - a.z).max(1e-4) * 0.01;
    let (near, far) = (-b.z - margin, -a.z + margin);
    let proj = directx::orthographic(cx - extent * 0.5, cx + extent * 0.5, cy - extent * 0.5, cy + extent * 0.5, near, far);
    (proj * view, extent / SHADOW_SIZE as f32, far - near)
}

/// Corte de una capa sin ajustar: ninguna profundidad queda antes (el shader
/// usa la capa de la escena entera y la capa no se dibuja).
const NO_SPLIT: f32 = f32::MIN;

/// Las cámaras de la luz de cada capa del mapa y dónde empieza cada una.
#[derive(Clone, Copy, Debug)]
struct Cascades {
    layers: [LightCamera; CASCADES],
    /// Profundidad en la vista hasta la que vale cada capa ajustada.
    splits: [f32; 2],
    /// La vista y proyección de la cámara para la que se ajustaron.
    camera: glam::Mat4,
}

impl Cascades {
    /// Las dos primeras capas cubren tramos cada vez más largos de lo que ve
    /// la cámara (`view`, `proj`) dentro de la caja de la escena; la última,
    /// la escena entera.
    fn fit(to_light: Vec3, bounds: (Vec3, Vec3), view: glam::Mat4, proj: glam::Mat4) -> Cascades {
        let whole = light_camera(to_light, bounds, None);
        let camera = proj * view;
        let inv = camera.inverse();
        let depth_of = |p: Vec3| -view.transform_point3(p).z;
        // Las cuatro aristas del encuadre, del plano cercano al lejano.
        let rays: Vec<(Vec3, Vec3)> = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
            .iter()
            .map(|&(x, y)| (inv.project_point3(Vec3::new(x, y, 0.0)), inv.project_point3(Vec3::new(x, y, 1.0))))
            .collect();
        let (near, far) = (depth_of(rays[0].0), depth_of(rays[0].1));
        let (lo, hi) = bounds;
        let (dmin, dmax) = (0..8).fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), k| {
            let p = Vec3::new(
                if k & 1 == 0 { lo.x } else { hi.x },
                if k & 2 == 0 { lo.y } else { hi.y },
                if k & 4 == 0 { lo.z } else { hi.z },
            );
            let d = depth_of(p);
            (a.min(d), b.max(d))
        });
        let (dmin, dmax) = (dmin.max(near), dmax.min(far));
        if dmax.is_nan() || dmin.is_nan() || dmax <= dmin || far <= near {
            return Cascades { layers: [whole; CASCADES], splits: [NO_SPLIT; 2], camera };
        }
        // En perspectiva, reparto entre logarítmico y uniforme (lo cercano,
        // más detallado); en ortográfica todo se ve del mismo tamaño: tercios.
        let ortho = proj.z_axis.w == 0.0;
        let start = dmin.max((dmax - dmin) * 0.02).max(near);
        let split = |i: f32| {
            let t = i / 3.0;
            if ortho {
                return dmin + (dmax - dmin) * t;
            }
            0.7 * start * (dmax / start).powf(t) + 0.3 * (start + (dmax - start) * t)
        };
        let splits = [split(1.0), split(2.0)];
        let at = |d: f32| -> Vec<Vec3> {
            let t = (d - near) / (far - near);
            rays.iter().map(|(a, b)| a.lerp(*b, t)).collect()
        };
        let slice = |from: f32, to: f32| {
            let mut points = at(from);
            points.extend(at(to));
            light_camera(to_light, bounds, Some(&points))
        };
        Cascades { layers: [slice(near.max(dmin), splits[0]), slice(splits[0], splits[1]), whole], splits, camera }
    }
}

struct GpuBuffer {
    buffer: wgpu::Buffer,
    count: u32,
}

pub struct Viewport {
    /// Caras delanteras y traseras (en magenta) por separado.
    front_pipeline: wgpu::RenderPipeline,
    back_pipeline: wgpu::RenderPipeline,
    /// Caras de materiales con opacidad < 1: mezcla sin escribir profundidad.
    transparent_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    /// Líneas superpuestas por donde las tapa la malla.
    hidden_line_pipeline: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Claves de las texturas subidas (para no repetir la subida).
    texture_keys: Vec<String>,
    sample_count: u32,
    vertices: Option<GpuBuffer>,
    opaque: Option<GpuBuffer>,
    transparent: Option<GpuBuffer>,
    /// Triángulos transparentes y sus centros, para ordenarlos según la cámara.
    transparent_tris: Vec<[u32; 3]>,
    transparent_centers: Vec<Vec3>,
    transparent_bsp: Option<Arc<crate::bsp::Bsp>>,
    /// Posición de la cámara con la que se ordenaron por última vez.
    sorted_for: Option<Vec3>,
    lines: Option<GpuBuffer>,
    overlay: Option<GpuBuffer>,
    target: Option<Target>,
    env: EnvGpu,
    /// Fondo con el cielo del entorno (triángulo a pantalla completa).
    sky_pipeline: wgpu::RenderPipeline,
    effects: Effects,
}

impl Viewport {
    pub fn new(rs: &RenderState) -> Viewport {
        let device = &rs.device;
        let features = rs.adapter.get_texture_format_features(COLOR_FORMAT);
        let sample_count = if features.flags.sample_count_supported(4)
            && rs
                .adapter
                .get_texture_format_features(DEPTH_FORMAT)
                .flags
                .sample_count_supported(4)
        {
            4
        } else {
            1
        };

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("visor"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("visor globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let texture_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("visor globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1),
                texture_entry(2),
                texture_entry(4),
                texture_entry(5),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("visor texturas"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let bind_group = Self::make_bind_group(rs, &layout, &globals, &sampler, &[]);
        let env = EnvGpu::new(device, rs);
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("visor sombras"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("visor"),
            bind_group_layouts: &[Some(&layout), Some(&env.layout), Some(&frame_layout)],
            immediate_size: 0,
        });

        let mesh_attrs = wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x3, 4 => Float32x2,
            5 => Float32x3, 6 => Float32, 7 => Float32x4, 8 => Float32x2, 9 => Float32x2
        ];
        let line_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4, 2 => Float32];
        let multisample = wgpu::MultisampleState {
            count: sample_count,
            ..Default::default()
        };

        let mesh_pipeline = |label: &str,
                             cull: Option<wgpu::Face>,
                             bias: wgpu::DepthBiasState,
                             blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_mesh"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &mesh_attrs,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(blend.is_none()),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias,
                }),
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_mesh"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let front_pipeline =
            mesh_pipeline("visor caras", Some(wgpu::Face::Back), Default::default(), None);
        // Lo transparente se dibuja por las dos caras, ordenado de atrás adelante.
        let transparent_pipeline = mesh_pipeline(
            "visor caras transparentes",
            None,
            Default::default(),
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        // Las caras traseras se alejan un poco: si coinciden con una delantera
        // (dos caras opuestas en el mismo plano) gana la delantera.
        let back_pipeline = mesh_pipeline(
            "visor caras traseras",
            Some(wgpu::Face::Front),
            wgpu::DepthBiasState {
                constant: 16,
                slope_scale: 2.0,
                clamp: 0.0,
            },
            None,
        );

        let line_pipeline = |label: &str, compare: wgpu::CompareFunction, fragment: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_line"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<LineVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &line_attrs,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let hidden_line_pipeline = line_pipeline(
            "visor líneas tapadas",
            wgpu::CompareFunction::Greater,
            "fs_line_hidden",
        );
        let line_pipeline = line_pipeline(
            "visor líneas",
            wgpu::CompareFunction::LessEqual,
            "fs_line",
        );
        let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("visor cielo"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sky"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample,
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_sky"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let effects = Self::make_effects(device, &shader, &layout, &pipeline_layout, frame_layout, multisample);

        Viewport {
            front_pipeline,
            back_pipeline,
            transparent_pipeline,
            line_pipeline,
            hidden_line_pipeline,
            globals,
            bind_group,
            layout,
            sampler,
            texture_keys: Vec::new(),
            sample_count,
            vertices: None,
            opaque: None,
            transparent: None,
            transparent_tris: Vec::new(),
            transparent_centers: Vec::new(),
            transparent_bsp: None,
            sorted_for: None,
            lines: None,
            overlay: None,
            target: None,
            env,
            sky_pipeline,
            effects,
        }
    }

    /// Pipelines y texturas de las sombras y la oclusión ambiente.
    fn make_effects(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::BindGroupLayout,
        main_layout: &wgpu::PipelineLayout,
        frame_layout: wgpu::BindGroupLayout,
        multisample: wgpu::MultisampleState,
    ) -> Effects {
        let ssao_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("visor ssao"),
            source: wgpu::ShaderSource::Wgsl(include_str!("ssao.wgsl").into()),
        });
        // Las pasadas que escriben el mapa y el prepase solo usan el group 0.
        let globals_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("visor prepase"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        let mesh_attrs = wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x3, 4 => Float32x2,
            5 => Float32x3, 6 => Float32, 7 => Float32x4, 8 => Float32x2, 9 => Float32x2
        ];
        let mesh_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &mesh_attrs,
        })];
        let depth = |write: bool, bias: wgpu::DepthBiasState| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias,
        };
        let pipeline = |label: &str,
                        layout: &wgpu::PipelineLayout,
                        module: &wgpu::ShaderModule,
                        (vs, fs): (&str, &str),
                        buffers: &[Option<wgpu::VertexBufferLayout>],
                        cull: Option<wgpu::Face>,
                        depth_stencil: Option<wgpu::DepthStencilState>,
                        target: Option<wgpu::ColorTargetState>,
                        multisample: wgpu::MultisampleState| {
            let targets = [target];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil,
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: if targets[0].is_some() { &targets } else { &[] },
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let single = wgpu::MultisampleState::default();
        let gbuf_target =
            Some(wgpu::ColorTargetState { format: GBUF_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let ao_target =
            Some(wgpu::ColorTargetState { format: AO_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL });
        // Las dos caras hacen sombra; el sesgo evita el acné.
        let shadow_pipeline = pipeline(
            "visor sombras",
            &globals_layout,
            shader,
            ("vs_shadow", "fs_shadow"),
            &mesh_buffers,
            None,
            Some(depth(true, wgpu::DepthBiasState { constant: 2, slope_scale: 1.5, clamp: 0.0 })),
            None,
            single,
        );
        let prepass_pipeline = pipeline(
            "visor prepase",
            &globals_layout,
            shader,
            ("vs_mesh", "fs_prepass"),
            &mesh_buffers,
            Some(wgpu::Face::Back),
            Some(depth(true, Default::default())),
            gbuf_target.clone(),
            single,
        );
        let prepass_ground_pipeline = pipeline(
            "visor prepase suelo",
            &globals_layout,
            shader,
            ("vs_ground", "fs_ground_prepass"),
            &[],
            None,
            Some(depth(true, Default::default())),
            gbuf_target,
            single,
        );
        let ground_pipeline = pipeline(
            "visor suelo",
            main_layout,
            shader,
            ("vs_ground", "fs_ground"),
            &[],
            None,
            Some(depth(false, Default::default())),
            Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            }),
            multisample,
        );
        let unfilterable = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let ssao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("visor ssao"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                unfilterable(1),
                unfilterable(2),
            ],
        });
        let ssao_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("visor ssao"),
            bind_group_layouts: &[Some(&ssao_layout)],
            immediate_size: 0,
        });
        let ssao_pipeline = pipeline(
            "visor ssao",
            &ssao_pipeline_layout,
            &ssao_shader,
            ("vs_full", "fs_ssao"),
            &[],
            None,
            None,
            ao_target.clone(),
            single,
        );
        let blur_pipeline = pipeline(
            "visor ssao desenfoque",
            &ssao_pipeline_layout,
            &ssao_shader,
            ("vs_full", "fs_blur"),
            &[],
            None,
            None,
            ao_target,
            single,
        );
        let ssao_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("visor ssao"),
            size: std::mem::size_of::<SsaoParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("visor mapa de sombras"),
            size: wgpu::Extent3d { width: SHADOW_SIZE, height: SHADOW_SIZE, depth_or_array_layers: CASCADES as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_layers = (0..CASCADES as u32)
            .map(|k| {
                shadow_texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: k,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("visor sombras"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        Effects {
            shadow_view,
            shadow_layers,
            shadow_sampler,
            shadow_pipeline,
            shadow_fresh: false,
            whole_fresh: false,
            light: None,
            frame_layout,
            prepass_pipeline,
            prepass_ground_pipeline,
            ground_pipeline,
            ssao_layout,
            ssao_params,
            ssao_pipeline,
            blur_pipeline,
            bounds: None,
        }
    }

    /// Entorno de la escena: sube sus mapas si es otro y guarda giro, intensidad y fondo.
    pub fn set_environment(&mut self, rs: &RenderState, light: Option<&modeleasy_geom::environment::SceneLight>) {
        let same = match (&self.env.lighting, light) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, &b.lighting),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.env.group = EnvGpu::make_group(
                rs,
                &self.env.layout,
                &self.env.params,
                &self.env.sampler,
                light.map(|l| &*l.lighting),
            );
            self.env.lighting = light.map(|l| l.lighting.clone());
        }
        if let Some(l) = light {
            self.env.rotation = l.rotation;
            self.env.intensity = l.intensity;
            self.env.background = l.background;
        }
        let sun = light.and_then(|l| l.sun());
        if sun.map(|s| s.dir) != self.env.sun.map(|s| s.dir) {
            self.effects.shadow_fresh = false;
            self.effects.whole_fresh = false;
        }
        self.env.sun = sun;
    }

    /// Grupo de enlace con los globales y las texturas (o una capa vacía).
    fn make_bind_group(
        rs: &RenderState,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        sampler: &wgpu::Sampler,
        layers: &[Arc<TextureLayer>],
    ) -> wgpu::BindGroup {
        let device = &rs.device;
        let (size, count) = if layers.is_empty() { (1, 1) } else { (TEXTURE_SIZE, layers.len() as u32) };
        let mips = if layers.is_empty() { 1 } else { size.ilog2() + 1 };
        let make = |label: &str, format: wgpu::TextureFormat, pick: &dyn Fn(&TextureLayer) -> &[u8]| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: count },
                mip_level_count: mips,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (i, layer) in layers.iter().enumerate() {
                let mut level = pick(layer).to_vec();
                let mut side = size;
                for mip in 0..mips {
                    rs.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: mip,
                            origin: wgpu::Origin3d { x: 0, y: 0, z: i as u32 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &level,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(side * 4),
                            rows_per_image: Some(side),
                        },
                        wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
                    );
                    if side > 1 {
                        level = half_size(&level, side);
                        side /= 2;
                    }
                }
            }
            if layers.is_empty() {
                rs.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &[255, 255, 255, 255],
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
                    wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                );
            }
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        let color = make("visor texturas", wgpu::TextureFormat::Rgba8UnormSrgb, &|l| &l.color);
        let normal = make("visor normales", wgpu::TextureFormat::Rgba8Unorm, &|l| &l.normal);
        let orm = make("visor orm", wgpu::TextureFormat::Rgba8Unorm, &|l| &l.orm);
        let emissive = make("visor emisivo", wgpu::TextureFormat::Rgba8UnormSrgb, &|l| &l.emissive);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("visor globals"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&color) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&normal) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&orm) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&emissive) },
            ],
        })
    }

    /// Sube las texturas de la escena si han cambiado.
    pub fn set_textures(&mut self, rs: &RenderState, layers: &[Arc<TextureLayer>]) {
        let keys: Vec<String> = layers.iter().map(|l| l.key.clone()).collect();
        if keys == self.texture_keys {
            return;
        }
        self.bind_group = Self::make_bind_group(rs, &self.layout, &self.globals, &self.sampler, layers);
        self.texture_keys = keys;
    }

    /// Ordena los triángulos transparentes de atrás adelante si la cámara se
    /// ha movido (la mezcla solo sale bien en ese orden): con el árbol BSP,
    /// exacto; si no lo hay (demasiados triángulos), por sus centros.
    fn sort_transparent(&mut self, rs: &RenderState, camera: &crate::camera::OrbitCamera, view: glam::Mat4) {
        let Some(buffer) = &self.transparent else { return };
        let eye = camera.eye();
        if self.sorted_for.is_some_and(|e| e.distance(eye) < 1e-4) {
            return;
        }
        self.sorted_for = Some(eye);
        let sorted: Vec<u32> = match &self.transparent_bsp {
            Some(bsp) => bsp.back_to_front(eye, camera.ortho.then(|| camera.backward())),
            None => {
                // Profundidad en el espacio de la vista (sirve también en ortográfica).
                let depth: Vec<f32> =
                    self.transparent_centers.iter().map(|c| view.transform_point3(*c).z).collect();
                let mut order: Vec<usize> = (0..self.transparent_tris.len()).collect();
                order.sort_by(|&a, &b| depth[a].total_cmp(&depth[b]));
                order.iter().flat_map(|&i| self.transparent_tris[i]).collect()
            }
        };
        rs.queue.write_buffer(&buffer.buffer, 0, bytemuck::cast_slice(&sorted));
    }

    fn upload(
        rs: &RenderState,
        label: &str,
        data: &[u8],
        count: usize,
        usage: wgpu::BufferUsages,
    ) -> Option<GpuBuffer> {
        (count > 0).then(|| GpuBuffer {
            buffer: rs
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: data,
                    usage,
                }),
            count: count as u32,
        })
    }

    pub fn set_mesh(
        &mut self,
        rs: &RenderState,
        vertices: &[Vertex],
        opaque: &[u32],
        transparent: &[u32],
        transparent_bsp: Option<Arc<crate::bsp::Bsp>>,
    ) {
        self.vertices = Self::upload(
            rs,
            "visor vértices",
            bytemuck::cast_slice(vertices),
            vertices.len(),
            wgpu::BufferUsages::VERTEX,
        );
        self.opaque = Self::upload(
            rs,
            "visor índices",
            bytemuck::cast_slice(opaque),
            opaque.len(),
            wgpu::BufferUsages::INDEX,
        );
        self.transparent = Self::upload(
            rs,
            "visor índices transparentes",
            bytemuck::cast_slice(transparent),
            transparent.len(),
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        );
        self.transparent_tris = transparent.chunks(3).map(|t| [t[0], t[1], t[2]]).collect();
        self.transparent_centers = self
            .transparent_tris
            .iter()
            .map(|t| t.iter().map(|&i| Vec3::from(vertices[i as usize].pos)).sum::<Vec3>() / 3.0)
            .collect();
        self.transparent_bsp = transparent_bsp;
        self.sorted_for = None;
        self.effects.bounds = opaque.iter().fold(None, |acc, &i| {
            let p = Vec3::from(vertices[i as usize].pos);
            Some(acc.map_or((p, p), |(lo, hi): (Vec3, Vec3)| (lo.min(p), hi.max(p))))
        });
        self.effects.shadow_fresh = false;
        self.effects.whole_fresh = false;
    }

    /// Líneas que se ven también a través de la malla (más tenues donde las tapa).
    pub fn set_overlay(&mut self, rs: &RenderState, lines: &[LineVertex]) {
        self.overlay = Self::upload(
            rs,
            "visor líneas superpuestas",
            bytemuck::cast_slice(lines),
            lines.len(),
            wgpu::BufferUsages::VERTEX,
        );
    }

    pub fn set_lines(&mut self, rs: &RenderState, lines: &[LineVertex]) {
        self.lines = Self::upload(
            rs,
            "visor líneas",
            bytemuck::cast_slice(lines),
            lines.len(),
            wgpu::BufferUsages::VERTEX,
        );
    }

    fn ensure_target(&mut self, rs: &RenderState, size: [u32; 2]) -> &Target {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return self.target.as_ref().expect("comprobado");
        }
        let device = &rs.device;
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let texture =
            |label: &str, format, samples, usage, view_formats: &[wgpu::TextureFormat]| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats,
                })
            };
        let make = |label: &str, format, samples, usage| {
            texture(label, format, samples, usage, &[]).create_view(&Default::default())
        };
        // Se dibuja a través de una vista sRGB (la mezcla y el MSAA trabajan en
        // lineal) y egui lee los mismos bytes con una vista sin conversión,
        // porque espera texturas ya codificadas en gamma.
        let image = texture(
            "visor imagen",
            COLOR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            &[EGUI_FORMAT],
        );
        let resolved = image.create_view(&Default::default());
        let for_egui = image.create_view(&wgpu::TextureViewDescriptor {
            format: Some(EGUI_FORMAT),
            ..Default::default()
        });
        let msaa = (self.sample_count > 1).then(|| {
            make(
                "visor msaa",
                COLOR_FORMAT,
                self.sample_count,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
        });
        let depth = make(
            "visor profundidad",
            DEPTH_FORMAT,
            self.sample_count,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let single = |label: &str, format| {
            make(label, format, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
        };
        let gbuf = single("visor prepase", GBUF_FORMAT);
        let gbuf_depth = make("visor prepase profundidad", DEPTH_FORMAT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let ao_raw = single("visor ssao", AO_FORMAT);
        let ao = single("visor ssao desenfocada", AO_FORMAT);
        let fx = &self.effects;
        let make_ssao_group = |third: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("visor ssao"),
                layout: &fx.ssao_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: fx.ssao_params.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&gbuf) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(third) },
                ],
            })
        };
        // La pasada de la oclusión escribe en ao_raw: no puede leerla a la vez.
        let ssao_group = make_ssao_group(&ao);
        let blur_group = make_ssao_group(&ao_raw);
        let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("visor sombras"),
            layout: &fx.frame_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&fx.shadow_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&fx.shadow_sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&ao) },
            ],
        });
        let mut renderer = rs.renderer.write();
        let texture_id = match self.target.take() {
            Some(old) => {
                renderer.update_egui_texture_from_wgpu_texture(
                    device,
                    &for_egui,
                    wgpu::FilterMode::Linear,
                    old.texture_id,
                );
                old.texture_id
            }
            None => renderer.register_native_texture(device, &for_egui, wgpu::FilterMode::Linear),
        };
        self.target.insert(Target {
            size,
            msaa,
            resolved,
            depth,
            texture_id,
            gbuf,
            gbuf_depth,
            ao_raw,
            ao,
            ssao_group,
            blur_group,
            frame_group,
        })
    }

    /// Dibuja el fotograma y devuelve la textura para egui.
    pub fn render(&mut self, rs: &RenderState, p: &FrameParams) -> egui::TextureId {
        let size = [p.size[0].max(1), p.size[1].max(1)];
        let aspect = size[0] as f32 / size[1] as f32;
        let view = p.camera.view();
        let proj = p.camera.proj(aspect, p.scene_radius);
        let has_env = self.env.lighting.is_some();
        // Con entorno, la luz dominante del cielo con sombras; sin él, el sol
        // de siempre: de delante a la derecha y desde arriba, fijo en el mundo.
        let env_sun = self.env.sun.filter(|_| has_env);
        let sun = env_sun.map_or(Vec3::new(0.45, 0.8, 0.55).normalize(), |s| s.dir.normalize());
        let fx = &mut self.effects;
        // Las capas ajustadas siguen a la cámara: se rehacen si se mueve.
        if fx.light.is_some_and(|c| c.camera != proj * view) {
            fx.shadow_fresh = false;
        }
        if !fx.shadow_fresh {
            fx.light = match (env_sun, fx.bounds) {
                (Some(s), Some(b)) => Some(Cascades::fit(s.dir, b, view, proj)),
                _ => None,
            };
        }
        let shadows = env_sun.is_some() && fx.light.is_some();
        let cascades = fx.light.unwrap_or(Cascades {
            layers: [(glam::Mat4::IDENTITY, 1.0, 1.0); CASCADES],
            splits: [NO_SPLIT; 2],
            camera: glam::Mat4::IDENTITY,
        });
        let per_layer = |f: &dyn Fn(&LightCamera) -> f32| {
            let mut out = [0.0; 4];
            for (k, l) in cascades.layers.iter().enumerate() {
                out[k] = f(l);
            }
            out
        };
        // El suelo bajo lo más bajo (como en el trazado), si la cámara lo ve desde arriba.
        let ground_y = fx.bounds.map_or(0.0, |(lo, _)| lo.y.min(0.0));
        let ground = has_env && fx.bounds.is_some() && p.camera.eye().y > ground_y + 1e-4;
        let occlusion = has_env && fx.bounds.is_some();
        let diagonal = fx.bounds.map_or(1.0, |(lo, hi)| (hi - lo).length().max(1e-3));
        let globals = Globals {
            view_proj: (proj * view).to_cols_array_2d(),
            view: view.to_cols_array_2d(),
            proj: proj.to_cols_array_2d(),
            eye: p.camera.eye().extend(1.0).to_array(),
            grid: [
                p.grid.0,
                p.grid.1,
                p.grid.2,
                if p.camera.ortho { 1.0 } else { 0.0 },
            ],
            sun: sun.extend(0.0).to_array(),
            mode: [p.checker as u8 as f32, 0.0, 0.0, 0.0],
            cascades: cascades.layers.map(|l| l.0.to_cols_array_2d()),
            cascade_texel: per_layer(&|l| l.1),
            cascade_range: per_layer(&|l| l.2),
            cascade_split: [cascades.splits[0], cascades.splits[1], 0.0, 0.0],
            sun_color: env_sun.map_or([0.0; 4], |s| [s.color[0], s.color[1], s.color[2], 1.0]),
            shadow: [shadows as u8 as f32, 0.0, env_sun.map_or(0.0, |s| s.radius.tan()), 0.0],
            ground: [p.grid.0, p.grid.1, p.grid.2, ground_y],
            effects: [occlusion as u8 as f32, 0.0, 0.0, 0.0],
        };
        rs.queue.write_buffer(
            &self.effects.ssao_params,
            0,
            bytemuck::bytes_of(&SsaoParams {
                proj: proj.to_cols_array_2d(),
                params: [diagonal * 0.05, p.camera.ortho as u8 as f32, size[0] as f32, size[1] as f32],
            }),
        );
        rs.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        let mut sh = [[0.0f32; 4]; 9];
        if let Some(l) = &self.env.lighting {
            // Con luz dominante, el cielo sin ella: ella va aparte (con su sombra).
            let source = if env_sun.is_some() { &l.sh_sky } else { &l.sh };
            for (i, c) in source.iter().enumerate() {
                sh[i] = [c[0], c[1], c[2], 0.0];
            }
        }
        let sky = has_env && self.env.background;
        let env_params = EnvParams {
            inv_view_proj: (proj * view).inverse().to_cols_array_2d(),
            params: [has_env as u8 as f32, self.env.rotation, self.env.intensity, sky as u8 as f32],
            sh,
        };
        rs.queue.write_buffer(&self.env.params, 0, bytemuck::bytes_of(&env_params));
        self.sort_transparent(rs, p.camera, view);

        self.ensure_target(rs, size);
        let target = self.target.as_ref().expect("creada");
        let mut encoder = rs
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("visor"),
            });
        let fx = &self.effects;
        if shadows && !fx.shadow_fresh {
            // Cada capa con su cámara (la elige el número de instancia).
            for (layer, layer_view) in fx.shadow_layers.iter().enumerate() {
                let (Some(v), Some(i)) = (&self.vertices, &self.opaque) else { break };
                let skip = match layer {
                    2 => fx.whole_fresh,
                    _ => cascades.splits[layer] == NO_SPLIT,
                };
                if skip {
                    continue;
                }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("visor sombras"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: layer_view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&fx.shadow_pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, v.buffer.slice(..));
                pass.set_index_buffer(i.buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..i.count, 0, layer as u32..layer as u32 + 1);
            }
        }
        if occlusion {
            // Prepase (normal y profundidad de lo opaco y del suelo), oclusión y desenfoque.
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("visor prepase"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target.gbuf,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &target.gbuf_depth,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.bind_group, &[]);
                if let (Some(v), Some(i)) = (&self.vertices, &self.opaque) {
                    pass.set_pipeline(&fx.prepass_pipeline);
                    pass.set_vertex_buffer(0, v.buffer.slice(..));
                    pass.set_index_buffer(i.buffer.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..i.count, 0, 0..1);
                }
                if ground {
                    pass.set_pipeline(&fx.prepass_ground_pipeline);
                    pass.draw(0..6, 0..1);
                }
            }
            for (label, pipeline, group, out) in [
                ("visor ssao", &fx.ssao_pipeline, &target.ssao_group, &target.ao_raw),
                ("visor ssao desenfoque", &fx.blur_pipeline, &target.blur_group, &target.ao),
            ] {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: out,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        {
            let (view, resolve_target) = match &target.msaa {
                Some(msaa) => (msaa, Some(&target.resolved)),
                None => (&target.resolved, None),
            };
            let [r, g, b] = BACKGROUND;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("visor"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_bind_group(1, &self.env.group, &[]);
            pass.set_bind_group(2, &target.frame_group, &[]);
            if sky {
                pass.set_pipeline(&self.sky_pipeline);
                pass.draw(0..3, 0..1);
            }
            if let (Some(v), Some(i)) = (&self.vertices, &self.opaque) {
                pass.set_vertex_buffer(0, v.buffer.slice(..));
                pass.set_index_buffer(i.buffer.slice(..), wgpu::IndexFormat::Uint32);
                for pipeline in [&self.front_pipeline, &self.back_pipeline] {
                    pass.set_pipeline(pipeline);
                    pass.draw_indexed(0..i.count, 0, 0..1);
                }
            }
            if ground {
                pass.set_pipeline(&fx.ground_pipeline);
                pass.draw(0..6, 0..1);
            }
            if let Some(l) = &self.lines {
                pass.set_pipeline(&self.line_pipeline);
                pass.set_vertex_buffer(0, l.buffer.slice(..));
                pass.draw(0..l.count, 0..1);
            }
            if let (Some(v), Some(i)) = (&self.vertices, &self.transparent) {
                pass.set_vertex_buffer(0, v.buffer.slice(..));
                pass.set_index_buffer(i.buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_pipeline(&self.transparent_pipeline);
                pass.draw_indexed(0..i.count, 0, 0..1);
            }
            if let Some(l) = &self.overlay {
                pass.set_vertex_buffer(0, l.buffer.slice(..));
                for pipeline in [&self.hidden_line_pipeline, &self.line_pipeline] {
                    pass.set_pipeline(pipeline);
                    pass.draw(0..l.count, 0..1);
                }
            }
        }
        rs.queue.submit([encoder.finish()]);
        if shadows {
            self.effects.shadow_fresh = true;
            self.effects.whole_fresh = true;
        }
        target.texture_id
    }
}

/// Siguiente nivel de mipmap: media de cada bloque de 2×2 píxeles RGBA8.
fn half_size(data: &[u8], side: u32) -> Vec<u8> {
    let (n, half) = (side as usize, (side / 2) as usize);
    let mut out = vec![0u8; half * half * 4];
    for y in 0..half {
        for x in 0..half {
            for c in 0..4 {
                let at = |dx: usize, dy: usize| data[((y * 2 + dy) * n + x * 2 + dx) * 4 + c] as u32;
                out[(y * half + x) * 4 + c] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cada punto visible de la escena cae dentro del mapa de la capa que le
    /// toca por su profundidad (como la elige el shader), y las capas ajustadas
    /// tienen más detalle que la de la escena entera.
    #[test]
    fn cascades_cover_what_the_camera_sees() {
        let bounds = (Vec3::new(-30.0, -0.04, -30.0), Vec3::new(30.0, 12.0, 30.0));
        let sun = Vec3::new(-0.5, 0.7, 0.4).normalize();
        for ortho in [false, true] {
            let camera = OrbitCamera { target: Vec3::new(1.0, 0.5, 1.0), distance: 6.0, ortho, ..Default::default() };
            let (view, proj) = (camera.view(), camera.proj(1.6, 42.0));
            let c = Cascades::fit(sun, bounds, view, proj);
            assert!(c.splits[0] > NO_SPLIT && c.splits[0] < c.splits[1], "{:?}", c.splits);
            let texels = c.layers.map(|l| l.1);
            // En ortográfica las dos ajustadas pueden medir lo mismo (tercios de igual ancho).
            let finer = texels[0] < texels[1] || (ortho && texels[0] == texels[1]);
            assert!(finer && texels[1] < texels[2], "{ortho} {texels:?} {:?}", c.splits);
            let mut checked = 0;
            for i in 0..=40 {
                for j in 0..=12 {
                    for k in 0..=40 {
                        let t = Vec3::new(i as f32 / 40.0, j as f32 / 12.0, k as f32 / 40.0);
                        let p = bounds.0 + (bounds.1 - bounds.0) * t;
                        let ndc = (proj * view).project_point3(p);
                        if ndc.x.abs() > 1.0 || ndc.y.abs() > 1.0 || !(0.0..=1.0).contains(&ndc.z) {
                            continue;
                        }
                        let depth = -view.transform_point3(p).z;
                        let layer = (0..2).find(|&l| depth < c.splits[l]).unwrap_or(2);
                        let q = c.layers[layer].0.project_point3(p);
                        assert!(q.x.abs() <= 1.0 && q.y.abs() <= 1.0, "{p} en la capa {layer}: {q}");
                        assert!((0.0..=1.0).contains(&q.z), "{p} fuera de la profundidad de la capa {layer}: {q}");
                        checked += 1;
                    }
                }
            }
            assert!(checked > 300, "{checked}");
        }
    }
}
