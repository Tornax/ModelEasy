// Sombreado del visor: metálico-rugoso (GGX) con una luz principal, un relleno
// desde la cámara y cielo/suelo como luz ambiente; con entorno (environment),
// luz de imagen: difuso en armónicos esféricos y reflejos prefiltrados. Las
// caras vistas por detrás salen en magenta, como en las vistas previas.

struct Globals {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    eye: vec4<f32>,
    // xz = centro de la rejilla, z = radio en el que se desvanece, w = 1 si es ortográfica.
    grid: vec4<f32>,
    // Dirección hacia el sol.
    sun: vec4<f32>,
    // x = 1: textura de cuadros según las UV.
    mode: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
// Texturas de los materiales (una capa cada una) y sus mapas de normales.
@group(0) @binding(1) var tex_color: texture_2d_array<f32>;
@group(0) @binding(2) var tex_normal: texture_2d_array<f32>;
@group(0) @binding(3) var tex_sampler: sampler;
// Oclusión, rugosidad y metálico; alfa 0 = sin mapa.
@group(0) @binding(4) var tex_orm: texture_2d_array<f32>;
// Emisivo (por la escala que lleva el vértice); alfa 0 = sin mapa.
@group(0) @binding(5) var tex_emissive: texture_2d_array<f32>;

// Entorno: mapas equirectangulares (u = 0.5 + atan2(x, -z) / 2π, v = acos(y) / π).
struct EnvParams {
    inv_view_proj: mat4x4<f32>,
    // x = 1 si hay entorno, y = giro (rad), z = intensidad, w = 1 si se ve de fondo.
    params: vec4<f32>,
    sh: array<vec4<f32>, 9>,
};

@group(1) @binding(0) var<uniform> env: EnvParams;
// Reflejos prefiltrados: capa k = rugosidad k / 5.
@group(1) @binding(1) var env_spec: texture_2d_array<f32>;
@group(1) @binding(2) var env_bg: texture_2d<f32>;
@group(1) @binding(3) var env_sampler: sampler;

const PI: f32 = 3.14159265;
const BACKFACE: vec3<f32> = vec3<f32>(0.70, 0.007, 0.32);

struct MeshIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) emissive: vec3<f32>,
    @location(4) pbr: vec2<f32>,
    @location(5) uv: vec3<f32>,
    @location(6) layer: f32,
    @location(7) tangent: vec4<f32>,
    @location(8) tex_uv: vec2<f32>,
    // Uso del alfa (0 opaco, 1 mezcla, 2 recorte) y umbral.
    @location(9) alpha: vec2<f32>,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) emissive: vec3<f32>,
    @location(4) pbr: vec2<f32>,
    @location(5) uv: vec3<f32>,
    @location(6) layer: f32,
    @location(7) tangent: vec4<f32>,
    @location(8) tex_uv: vec2<f32>,
    // Uso del alfa (0 opaco, 1 mezcla, 2 recorte) y umbral.
    @location(9) alpha: vec2<f32>,
};

@vertex
fn vs_mesh(v: MeshIn) -> MeshOut {
    var out: MeshOut;
    out.clip = g.view_proj * vec4<f32>(v.pos, 1.0);
    out.world = v.pos;
    out.normal = v.normal;
    out.color = v.color;
    out.emissive = v.emissive;
    out.pbr = v.pbr;
    out.uv = v.uv;
    out.layer = v.layer;
    out.tangent = v.tangent;
    out.tex_uv = v.tex_uv;
    out.alpha = v.alpha;
    return out;
}

// Textura de prueba como la de las vistas previas: cuadros de 1/8 teñidos
// según (u, v); rojiza en las caras sin UV propias.
fn checker(uv: vec3<f32>) -> vec3<f32> {
    let cell = floor(uv.xy * 8.0);
    let odd = (cell.x + cell.y) - 2.0 * floor((cell.x + cell.y) * 0.5);
    let level = mix(0.32, 0.9, odd);
    var tint = vec3<f32>(1.0, 0.25, 0.2);
    if (uv.z > 0.5) {
        tint = vec3<f32>(0.45 + 0.55 * fract(uv.x), 0.45 + 0.55 * fract(uv.y), 0.8);
    }
    return pow(tint * level, vec3<f32>(2.2));
}

fn view_dir(world: vec3<f32>) -> vec3<f32> {
    if (g.grid.w > 0.5) {
        // Ortográfica: todos los rayos son paralelos.
        return normalize(vec3<f32>(g.view[0].z, g.view[1].z, g.view[2].z));
    }
    return normalize(g.eye.xyz - world);
}

fn ggx(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, albedo: vec3<f32>, metallic: f32, rough: f32) -> vec3<f32> {
    let h = normalize(v + l);
    let nl = max(dot(n, l), 0.0);
    let nv = max(dot(n, v), 1e-4);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let a = max(rough * rough, 0.002);
    let a2 = a * a;
    let d = a2 / (PI * pow(nh * nh * (a2 - 1.0) + 1.0, 2.0));
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let vis = 1.0 / ((nv * (1.0 - k) + k) * (nl * (1.0 - k) + k));
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f = f0 + (1.0 - f0) * pow(1.0 - vh, 5.0);
    let spec = d * vis * f / 4.0;
    let diffuse = (1.0 - f) * (1.0 - metallic) * albedo / PI;
    return (diffuse + spec) * nl;
}

// Dirección del mundo → dirección en el mapa (el entorno está girado params.y).
fn env_dir(d: vec3<f32>) -> vec3<f32> {
    let a = -env.params.y;
    let c = cos(a);
    let s = sin(a);
    return vec3<f32>(c * d.x + s * d.z, d.y, -s * d.x + c * d.z);
}

fn env_uv(d: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(0.5 + atan2(d.x, -d.z) / (2.0 * PI), acos(clamp(d.y, -1.0, 1.0)) / PI);
}

fn env_diffuse(n: vec3<f32>) -> vec3<f32> {
    let d = env_dir(n);
    let x = d.x;
    let y = d.y;
    let z = d.z;
    var c = env.sh[0].rgb * 0.282095;
    c += env.sh[1].rgb * (0.488603 * y) + env.sh[2].rgb * (0.488603 * z) + env.sh[3].rgb * (0.488603 * x);
    c += env.sh[4].rgb * (1.092548 * x * y) + env.sh[5].rgb * (1.092548 * y * z);
    c += env.sh[6].rgb * (0.315392 * (3.0 * z * z - 1.0)) + env.sh[7].rgb * (1.092548 * x * z);
    c += env.sh[8].rgb * (0.546274 * (x * x - y * y));
    return max(c, vec3<f32>(0.0)) * env.params.z;
}

fn env_specular(r: vec3<f32>, rough: f32) -> vec3<f32> {
    let uv = env_uv(env_dir(r));
    let t = clamp(rough, 0.0, 1.0) * 5.0;
    let i = min(floor(t), 4.0);
    let a = textureSampleLevel(env_spec, env_sampler, uv, i32(i), 0.0).rgb;
    let b = textureSampleLevel(env_spec, env_sampler, uv, i32(i) + 1, 0.0).rgb;
    return mix(a, b, t - i) * env.params.z;
}

// Término de BRDF integrado (escala y sesgo de F0), aproximación de Karis.
fn env_brdf(rough: f32, nv: f32) -> vec2<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = rough * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    return vec2<f32>(-1.04, 1.04) * a004 + r.zw;
}

// Curva de tono «Khronos PBR Neutral»: respeta el color base de los
// materiales y solo comprime las luces altas.
fn tonemap(input: vec3<f32>) -> vec3<f32> {
    let start = 0.76;
    let desaturation = 0.15;
    var c = input;
    let x = min(c.r, min(c.g, c.b));
    var offset = 0.04;
    if (x < 0.08) {
        offset = x - 6.25 * x * x;
    }
    c -= offset;
    let peak = max(c.r, max(c.g, c.b));
    if (peak < start) {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (desaturation * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}

@fragment
fn fs_mesh(in: MeshOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Las texturas se muestrean antes de cualquier rama (WGSL exige control de
    // flujo uniforme para textureSample). La fila 0 de la imagen es la de v = 1.
    let st = vec2<f32>(in.tex_uv.x, 1.0 - in.tex_uv.y);
    let layer = max(i32(in.layer + 0.5), 0);
    let tex_rgba = textureSample(tex_color, tex_sampler, st, layer);
    let tex_c = tex_rgba.rgb;
    let tex_n = textureSample(tex_normal, tex_sampler, st, layer).xyz * 2.0 - 1.0;
    let tex_orm = textureSample(tex_orm, tex_sampler, st, layer);
    let tex_e = textureSample(tex_emissive, tex_sampler, st, layer);
    let textured = in.layer >= 0.0 && g.mode.x < 0.5;
    var alpha = in.color.a;
    if (textured && in.alpha.x > 0.5) {
        alpha *= tex_rgba.a;
    }
    // Recorte (mask): o se ve entero o no se ve.
    if (in.alpha.x > 1.5 && g.mode.x < 0.5) {
        if (alpha < in.alpha.y) {
            discard;
        }
        alpha = 1.0;
    }
    let v = view_dir(in.world);
    // Lo transparente enseña su cara de dentro; en lo opaco, magenta.
    let glass = in.alpha.x > 0.5 && in.alpha.x < 1.5 && g.mode.x < 0.5;
    if (!front && !glass) {
        let shade = 0.55 + 0.45 * abs(dot(normalize(in.normal), v));
        return vec4<f32>(BACKFACE * shade, 1.0);
    }
    var n = normalize(in.normal);
    if (!front) {
        n = -n;
    }
    var albedo = in.color.rgb;
    if (in.layer >= 0.0 && g.mode.x < 0.5) {
        albedo *= tex_c;
        let m = tex_n;
        let t = in.tangent.xyz - n * dot(n, in.tangent.xyz);
        if (dot(t, t) > 1e-8) {
            let tn = normalize(t);
            let b = cross(n, tn) * in.tangent.w;
            n = normalize(tn * m.x + b * m.y + n * m.z);
        }
    }
    // Las normales interpoladas pueden quedar un poco de espaldas en las siluetas.
    n = normalize(n + v * max(-dot(n, v), 0.0) * 1.01);
    var metallic = clamp(in.pbr.x, 0.0, 1.0);
    var rough = clamp(in.pbr.y, 0.04, 1.0);
    var occlusion = 1.0;
    var emissive = in.emissive;
    if (textured && tex_orm.a > 0.5) {
        occlusion = tex_orm.r;
        rough = clamp(tex_orm.g, 0.04, 1.0);
        metallic = clamp(tex_orm.b, 0.0, 1.0);
    }
    if (textured && tex_e.a > 0.5) {
        emissive = tex_e.rgb * in.emissive;
    }
    if (g.mode.x > 0.5) {
        albedo = checker(in.uv);
        metallic = 0.0;
        rough = 0.8;
        alpha = 1.0;
    }

    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    var c: vec3<f32>;
    if (env.params.x > 0.5) {
        let ab = env_brdf(rough, max(dot(n, v), 1e-4));
        c = (albedo * (1.0 - metallic) * env_diffuse(n) + env_specular(reflect(-v, n), rough) * (f0 * ab.x + ab.y)) * occlusion;
    } else {
        let sun = normalize(g.sun.xyz);
        c = ggx(n, v, sun, albedo, metallic, rough) * 3.2;
        // Relleno desde arriba de la cámara para que nada quede negro.
        let fill = normalize(v + vec3<f32>(0.0, 0.6, 0.0));
        c += ggx(n, v, fill, albedo, metallic, rough) * 1.1;

        // Ambiente: cielo arriba, suelo cálido abajo.
        let sky = vec3<f32>(0.20, 0.23, 0.28);
        let ground = vec3<f32>(0.10, 0.09, 0.08);
        let amb = mix(ground, sky, n.y * 0.5 + 0.5);
        c += (amb * albedo * (1.0 - metallic) + amb * f0 * (1.2 - rough * 0.7)) * occlusion;
    }

    c += emissive;
    return vec4<f32>(tonemap(c), alpha);
}

struct LineIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) fade: f32,
};

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) fade: f32,
};

@vertex
fn vs_line(v: LineIn) -> LineOut {
    var out: LineOut;
    // Se acerca un poco a la cámara para que las aristas ganen a sus caras.
    var p = g.view * vec4<f32>(v.pos, 1.0);
    if (g.grid.w > 0.5) {
        p.z += 1e-3 * max(1.0, abs(p.z));
    } else {
        p = vec4<f32>(p.xyz * 0.9985, 1.0);
    }
    out.clip = g.proj * p;
    out.world = v.pos;
    out.color = v.color;
    out.fade = v.fade;
    return out;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    var a = in.color.a;
    if (in.fade > 0.5) {
        let r = length(in.world.xz - g.grid.xy);
        a *= 1.0 - smoothstep(g.grid.z * 0.55, g.grid.z, r);
    }
    return vec4<f32>(in.color.rgb, a);
}

// Las partes tapadas de las líneas superpuestas (resaltado de una op) se ven
// tenues a través de la malla.
@fragment
fn fs_line_hidden(in: LineOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb, in.color.a * 0.3);
}

// Fondo con el cielo del entorno: un triángulo que cubre la pantalla.
struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: SkyOut;
    out.clip = vec4<f32>(p, 0.5, 1.0);
    out.ndc = p;
    return out;
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    let near = env.inv_view_proj * vec4<f32>(in.ndc, 0.0, 1.0);
    let far = env.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let d = normalize(far.xyz / far.w - near.xyz / near.w);
    let c = textureSampleLevel(env_bg, env_sampler, env_uv(env_dir(d)), 0.0).rgb * env.params.z;
    return vec4<f32>(tonemap(c), 1.0);
}
