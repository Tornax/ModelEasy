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
    eye: [f32; 4],
    grid: [f32; 4],
    sun: [f32; 4],
    /// x = 1: textura de cuadros según las UV.
    mode: [f32; 4],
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
        EnvGpu { layout, params, sampler, group, lighting: None, rotation: 0.0, intensity: 1.0, background: false }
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("visor"),
            bind_group_layouts: &[Some(&layout), Some(&env.layout)],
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
        })
    }

    /// Dibuja el fotograma y devuelve la textura para egui.
    pub fn render(&mut self, rs: &RenderState, p: &FrameParams) -> egui::TextureId {
        let size = [p.size[0].max(1), p.size[1].max(1)];
        let aspect = size[0] as f32 / size[1] as f32;
        let view = p.camera.view();
        let proj = p.camera.proj(aspect, p.scene_radius);
        // El sol viene de delante a la derecha y desde arriba, fijo en el mundo.
        let sun = Vec3::new(0.45, 0.8, 0.55).normalize();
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
        };
        rs.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        let mut sh = [[0.0f32; 4]; 9];
        if let Some(l) = &self.env.lighting {
            for (i, c) in l.sh.iter().enumerate() {
                sh[i] = [c[0], c[1], c[2], 0.0];
            }
        }
        let has_env = self.env.lighting.is_some();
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
