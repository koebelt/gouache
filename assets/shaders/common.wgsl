// Shared frame uniforms and helpers. Must match `FrameUniforms` in frame.rs (std140-ish, vec4 aligned).

struct Frame {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    sun_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,      // xyz, w = near
    sun_dir: vec4<f32>,         // xyz toward the sun, w = sun angular radius (rad)
    sun_color: vec4<f32>,       // rgb tint multiplier, w = sun intensity
    shadow: vec4<f32>,          // x world extent (m), y depth range (m), z softness, w unused
    resolution: vec4<f32>,      // w, h, 1/w, 1/h
    jitter: vec4<f32>,          // xy current jitter (ndc), z frame index, w GI hysteresis
    params: vec4<f32>,          // x exposure (linear), y gi strength, z ao strength, w sky intensity
    params2: vec4<f32>,         // x bloom, y tonemap contrast, z saturation, w time (s)
    gi_origin: vec4<f32>,       // probe grid min corner xyz, w spacing (m)
    gi_dims: vec4<u32>,         // probe counts x,y,z, w probe update offset (round robin)
    vol_origin: vec4<f32>,      // SDF volume min corner xyz, w voxel size (m)
    vol_dims: vec4<u32>,        // SDF voxel counts xyz, w probes updated per frame
    debug: vec4<u32>,           // x view mode, y accumulated frames, z still camera (1), w unused
    ambient_tint: vec4<f32>,    // rgb tint on sky light reaching surfaces
    sky_tint: vec4<f32>,        // rgb tint on the visible sky
    haze: vec4<f32>,            // x density (1/m), y diorama edge radius (m), zw diorama centre xz
    shade_tint: vec4<f32>,      // rgb multiplier on ambient where the sun does not reach
    sky_low: vec4<f32>,         // rgb linear horizon colour of the art-directed sky gradient
    sky_high: vec4<f32>,        // rgb linear zenith colour
    fill_dir: array<vec4<f32>, 2>,   // xyz toward fill light, w wrap
    fill_color: array<vec4<f32>, 2>, // rgb linear radiance-scaled colour (already x sun intensity)
    post: vec4<f32>,            // x sunlit-exposure stops, y camera focus distance (m)
    brush: vec4<f32>,           // brush ring: x, z, radius (m), w = visible
    sun_view_proj_near: mat4x4<f32>, // near shadow cascade around the camera focus (grass/flower detail)
    shadow_near: vec4<f32>,     // x world extent (m), y depth range (m), z unused, w enabled
    night: vec4<f32>,           // x star visibility, y 1 = moon is the primary light, z scotopic shift
    ground_fog: vec4<f32>,      // x density at reference height (1/m), y reference world y (m), z falloff (1/m)
    fog_tint: vec4<f32>,        // rgb linear tint on haze and the near-horizon backdrop
    quality: vec4<f32>,         // x shadow denoise (0/1), y PCSS blocker taps, z PCSS filter taps, w GTAO slices (ADR-046)
    quality2: vec4<f32>,        // x GTAO steps, y TAA live blend, z TAA live clamp (sigma), w TAA un-jitter (0/1)
    out_res: vec4<f32>,         // output (post-TAA) w, h, 1/w, 1/h: > resolution when upscaling temporally (ADR-050)
    lowres: vec4<f32>,          // AO/GI resolution: x factor F (≥ 2) below `resolution`, y 1/F (ADR-051)
};

// Two unshadowed art-directed fill lights (irradiance / pi, like the other diffuse terms).
fn fill_light(f: Frame, n: vec3<f32>) -> vec3<f32> {
    var e = vec3(0.0);
    for (var i = 0u; i < 2u; i++) {
        let w = f.fill_dir[i].w;
        let k = max((dot(n, f.fill_dir[i].xyz) + w) / (1.0 + w), 0.0);
        e += f.fill_color[i].rgb * k / PI;
    }
    return e;
}

const PI: f32 = 3.14159265359;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let x = max(c, vec3(0.0));
    return select(1.055 * pow(x, vec3(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3(0.0031308));
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

// PCG-style integer hash for per-pixel noise.
fn hash_u32(v: u32) -> u32 {
    var x = v * 747796405u + 2891336453u;
    let w = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (w >> 22u) ^ w;
}

fn hash_f(v: u32) -> f32 {
    return f32(hash_u32(v) >> 8u) * (1.0 / 16777216.0);
}

// Lattice hash in [0, 1) for value noise.
fn rhash(p: vec3<i32>) -> f32 {
    let h = hash_u32(u32(p.x) * 73856093u ^ u32(p.y) * 19349663u ^ u32(p.z) * 83492791u);
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

// Smooth 3D value noise in [0, 1].
fn vnoise3(p: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let x00 = mix(rhash(i), rhash(i + vec3(1, 0, 0)), u.x);
    let x10 = mix(rhash(i + vec3(0, 1, 0)), rhash(i + vec3(1, 1, 0)), u.x);
    let x01 = mix(rhash(i + vec3(0, 0, 1)), rhash(i + vec3(1, 0, 1)), u.x);
    let x11 = mix(rhash(i + vec3(0, 1, 1)), rhash(i + vec3(1, 1, 1)), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

// `vnoise3` and its gradient in one evaluation: [value, d/dx, d/dy, d/dz] (the same 8 lattice hashes; four central
// differences cost 32).
fn vnoise3_d(p: vec3<f32>) -> vec4<f32> {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let du = 6.0 * f * (1.0 - f);
    let a = rhash(i);
    let b = rhash(i + vec3(1, 0, 0));
    let c = rhash(i + vec3(0, 1, 0));
    let d = rhash(i + vec3(1, 1, 0));
    let e = rhash(i + vec3(0, 0, 1));
    let g = rhash(i + vec3(1, 0, 1));
    let h = rhash(i + vec3(0, 1, 1));
    let k = rhash(i + vec3(1, 1, 1));
    let k1 = b - a;
    let k2 = c - a;
    let k3 = e - a;
    let k4 = a - b - c + d;
    let k5 = a - c - e + h;
    let k6 = a - b - e + g;
    let k7 = -a + b + c - d + e - g - h + k;
    let v = a + k1 * u.x + k2 * u.y + k3 * u.z + k4 * u.x * u.y + k5 * u.y * u.z + k6 * u.z * u.x
        + k7 * u.x * u.y * u.z;
    let grad = du * vec3(
        k1 + k4 * u.y + k6 * u.z + k7 * u.y * u.z,
        k2 + k5 * u.z + k4 * u.x + k7 * u.z * u.x,
        k3 + k6 * u.x + k5 * u.y + k7 * u.x * u.y);
    return vec4(v, grad);
}

// Interleaved gradient noise (Jimenez) for spatial dithering.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

// R2 low-discrepancy sequence.
fn r2(i: u32) -> vec2<f32> {
    return fract(vec2(0.5) + f32(i) * vec2(0.7548776662, 0.5698402910));
}

fn world_from_depth(uv: vec2<f32>, depth: f32, inv_vp: mat4x4<f32>) -> vec3<f32> {
    let ndc = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let w = inv_vp * ndc;
    return w.xyz / w.w;
}

// Build an orthonormal basis around n (Frisvad / Duff et al.).
fn basis(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3(b, s + n.y * n.y * a, -n.y);
    return mat3x3(t, bt, n);
}

fn cosine_dir(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let r = sqrt(u.x);
    let phi = 2.0 * PI * u.y;
    let l = vec3(r * cos(phi), r * sin(phi), sqrt(max(0.0, 1.0 - u.x)));
    return normalize(basis(n) * l);
}

fn sphere_dir(u: vec2<f32>) -> vec3<f32> {
    let z = 1.0 - 2.0 * u.x;
    let r = sqrt(max(0.0, 1.0 - z * z));
    let phi = 2.0 * PI * u.y;
    return vec3(r * cos(phi), z, r * sin(phi));
}

// L2 SH irradiance evaluation; coefficients pre-convolved with the cosine lobe.
fn sh9_irradiance(sh: array<vec4<f32>, 9>, n: vec3<f32>) -> vec3<f32> {
    var r = sh[0].rgb * 0.282095;
    r += sh[1].rgb * 0.488603 * n.y;
    r += sh[2].rgb * 0.488603 * n.z;
    r += sh[3].rgb * 0.488603 * n.x;
    r += sh[4].rgb * 1.092548 * n.x * n.y;
    r += sh[5].rgb * 1.092548 * n.y * n.z;
    r += sh[6].rgb * 0.315392 * (3.0 * n.z * n.z - 1.0);
    r += sh[7].rgb * 1.092548 * n.x * n.z;
    r += sh[8].rgb * 0.546274 * (n.x * n.x - n.y * n.y);
    return max(r, vec3(0.0));
}

// AO/GI texel `lp` → the full-resolution pixel it evaluates (factor `f` = frame.lowres.x, ADR-051; F = 2 is the old
// half resolution).
fn lowres_px(lp: vec2<i32>, f: f32, res: vec2<f32>) -> vec2<i32> {
    return min(vec2<i32>(floor(vec2<f32>(lp) * f)), vec2<i32>(res) - 1);
}

// G-buffer normal + material tag in an rgba8unorm target (ADR-054): the octahedral normal at 12 + 12 bits spread over
// rgb (direction error ~0.05°), the tag (translucency / material, 8-bit) in a. Half the bytes of rgba16f for a target
// most screen passes read (several times per pixel in the denoisers). Exact texel loads only (no filtering).
fn oct_wrap(v: vec2<f32>) -> vec2<f32> {
    return (1.0 - abs(v.yx)) * select(vec2(-1.0), vec2(1.0), v >= vec2(0.0));
}

fn gb_pack(n: vec3<f32>, tag: f32) -> vec4<f32> {
    var p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    if (n.z < 0.0) { p = oct_wrap(p); }
    let q = vec2<u32>(round(clamp(p * 0.5 + 0.5, vec2(0.0), vec2(1.0)) * 4095.0));
    let c = vec3<u32>(q.x >> 4u, ((q.x & 15u) << 4u) | (q.y >> 8u), q.y & 255u);
    return vec4(vec3<f32>(c) / 255.0, tag);
}

fn gb_unpack(t: vec4<f32>) -> vec4<f32> {
    let c = vec3<u32>(round(t.rgb * 255.0));
    let q = vec2<f32>(f32((c.x << 4u) | (c.y >> 4u)), f32(((c.y & 15u) << 8u) | c.z)) / 4095.0 * 2.0 - 1.0;
    var n = vec3(q, 1.0 - abs(q.x) - abs(q.y));
    if (n.z < 0.0) { n = vec3(oct_wrap(n.xy), n.z); }
    return vec4(normalize(n), t.a);
}

// Motion target (ADR-054): rg16float, previous minus current uv for moving foliage; static pixels keep the clear value
// (MOTION_NONE) and use camera reprojection.
const MOTION_NONE: f32 = 1000.0;

fn has_motion(m: vec4<f32>) -> bool {
    return m.x < 100.0;
}
