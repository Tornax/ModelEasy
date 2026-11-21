// Oclusión ambiente en pantalla (SSAO) del visor, como `shadow::ssao` en las
// vistas previas: puntos por la semiesfera de cada píxel comparados con la
// profundidad que se ve en el suyo, y un desenfoque que respeta los bordes.

struct Params {
    proj: mat4x4<f32>,
    // x = radio en metros, y = 1 si es ortográfica, zw = tamaño en píxeles.
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> p: Params;
// Normal (xyz, 0 = vacío) y profundidad (w) de la vista, del prepase.
@group(0) @binding(1) var gbuf: texture_2d<f32>;
// La oclusión sin desenfocar (solo en el desenfoque).
@group(0) @binding(2) var ao_raw: texture_2d<f32>;

const PI: f32 = 3.14159265;

const POISSON = array<vec2<f32>, 16>(
    vec2<f32>(-0.942, -0.399), vec2<f32>(0.946, -0.769), vec2<f32>(-0.094, -0.929), vec2<f32>(0.345, 0.294),
    vec2<f32>(-0.916, 0.458), vec2<f32>(-0.815, -0.879), vec2<f32>(-0.383, 0.277), vec2<f32>(0.975, 0.756),
    vec2<f32>(0.443, -0.975), vec2<f32>(0.537, -0.474), vec2<f32>(-0.265, -0.419), vec2<f32>(0.792, 0.191),
    vec2<f32>(-0.242, 0.997), vec2<f32>(-0.814, 0.914), vec2<f32>(0.200, 0.786), vec2<f32>(0.144, 0.141),
);

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let q = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4<f32>(q, 0.5, 1.0);
}

// Punto de la vista del píxel `px` a la profundidad `depth`.
fn view_pos(px: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(px.x / p.params.z * 2.0 - 1.0, 1.0 - px.y / p.params.w * 2.0);
    if (p.params.y > 0.5) {
        return vec3<f32>((ndc.x - p.proj[3][0]) / p.proj[0][0], (ndc.y - p.proj[3][1]) / p.proj[1][1], -depth);
    }
    return vec3<f32>(ndc.x * depth / p.proj[0][0], ndc.y * depth / p.proj[1][1], -depth);
}

fn inside(px: vec2<i32>) -> bool {
    return px.x >= 0 && px.y >= 0 && px.x < i32(p.params.z) && px.y < i32(p.params.w);
}

@fragment
fn fs_ssao(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let data = textureLoad(gbuf, vec2<i32>(pos.xy), 0);
    if (dot(data.xyz, data.xyz) < 0.5) {
        return vec4<f32>(1.0);
    }
    let n = normalize(data.xyz);
    let point = view_pos(pos.xy, data.w);
    let radius = p.params.x;
    var axis = vec3<f32>(1.0, 0.0, 0.0);
    if (abs(n.x) >= 0.9) {
        axis = vec3<f32>(0.0, 1.0, 0.0);
    }
    let t = normalize(cross(axis, n));
    let b = cross(n, t);
    let a = fract(52.982918 * fract(dot(pos.xy, vec2<f32>(0.06711056, 0.00583715)))) * 2.0 * PI;
    let c = cos(a);
    let s = sin(a);
    var poisson = POISSON;
    var occluded = 0.0;
    for (var k = 0; k < 12; k++) {
        let o = poisson[k];
        let u = o.x * c - o.y * s;
        let v = o.x * s + o.y * c;
        let len = min(sqrt(u * u + v * v), 1.0);
        let up = sqrt(max(1.0 - len * len, 0.0));
        let f = (f32(k) + 0.5) / 12.0;
        let q = point + (t * u * 0.9 + b * v * 0.9 + n * (up * 0.9 + 0.1)) * (radius * (0.2 + 0.8 * f * f));
        let clip = p.proj * vec4<f32>(q, 1.0);
        if (clip.w <= 1e-6) {
            continue;
        }
        let ndc = clip.xy / clip.w;
        let spx = vec2<i32>(floor(vec2<f32>((ndc.x + 1.0) * 0.5 * p.params.z, (1.0 - ndc.y) * 0.5 * p.params.w)));
        if (!inside(spx)) {
            continue;
        }
        let seen = textureLoad(gbuf, spx, 0);
        if (dot(seen.xyz, seen.xyz) < 0.5) {
            continue;
        }
        // Lo que se ve ahí está delante del punto: lo tapa, si no está mucho
        // más cerca (otra pieza por delante).
        let gap = -q.z - seen.w;
        if (gap > radius * 0.02) {
            occluded += min(radius / gap, 1.0);
        }
    }
    return vec4<f32>(clamp(1.0 - occluded / 12.0, 0.0, 1.0));
}

@fragment
fn fs_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let center = vec2<i32>(pos.xy);
    let d0 = textureLoad(gbuf, center, 0);
    if (dot(d0.xyz, d0.xyz) < 0.5) {
        return vec4<f32>(1.0);
    }
    var sum = 0.0;
    var weight = 0.0;
    for (var dy = -2; dy <= 2; dy++) {
        for (var dx = -2; dx <= 2; dx++) {
            let px = center + vec2<i32>(dx, dy);
            if (!inside(px)) {
                continue;
            }
            let d = textureLoad(gbuf, px, 0);
            if (dot(d.xyz, d.xyz) < 0.5 || abs(d.w - d0.w) > abs(d0.w) * 0.02 + 1e-4) {
                continue;
            }
            sum += textureLoad(ao_raw, px, 0).r;
            weight += 1.0;
        }
    }
    return vec4<f32>(sum / max(weight, 1.0));
}
