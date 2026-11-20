// Grass spawn (ADR-017): one invocation per cell of a world-anchored grid around the focus. A cell keeps a blade with
// probability = grass field density × distance LOD (hash of the world cell: stable as the camera moves), takes its
// clump's height/colour/facing (Voronoi clumps on a coarse grid), and appends to the blade list; the atomic count is
// the indirect draw's instance count.
#import "common.wgsl"
#import "grass_common.wgsl"

struct Args {
    vertex_count: u32,
    instance_count: atomic<u32>,
    first_vertex: u32,
    first_instance: u32,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var t_height: texture_2d<f32>;
@group(0) @binding(3) var t_field: texture_2d<f32>; // rgb linear tint, a density
@group(0) @binding(4) var<storage, read_write> blades: array<Blade>;
@group(0) @binding(5) var<storage, read_write> args: Args;
@group(0) @binding(6) var<storage, read_write> flowers: array<Flower>;
@group(0) @binding(7) var<storage, read_write> fargs: Args;
// Far blade list (vertex LOD): blades under ~24 px tall on screen draw with 2 segments instead of 4.
@group(0) @binding(11) var<storage, read_write> blades_far: array<Blade>;
@group(0) @binding(12) var<storage, read_write> args_far: Args;
// Push field (ADR-021): xy = horizontal displacement of a plant's top per unit height, zw = its velocity.
@group(0) @binding(8) var t_push: texture_2d<f32>;
// Grass brush: blade height scale per terrain sample (r = scale / GRASS_HEIGHT_MAX).
@group(0) @binding(9) var t_hscale: texture_2d<f32>;

const GRASS_HEIGHT_MAX: f32 = 2.5; // gouache_procgen::GRASS_HEIGHT_MAX
// Blades shorter than this on screen (px) use the 2-segment far list.
const FAR_PX: f32 = 24.0;
// Rock cover (mm above the ground per terrain sample, from the rock drape; ADR-023).
@group(0) @binding(10) var<storage, read> rock_cover: array<u32>;

// Rock surface height over the ground at `xz` (m), from the nearest terrain sample. No dilation: grass runs right up
// to the rock's foot and may clip its thin edges a little (user: a little clipping is fine; bare ground is not).
fn rock_cover_at(xz: vec2<f32>) -> f32 {
    let n = u32(gu.grid.w);
    if (arrayLength(&rock_cover) < n * n) { return 0.0; }
    let c = texel(xz);
    let i = min(vec2<u32>(c.xy + round(c.zw)), vec2(n - 1u));
    return f32(rock_cover[i.y * n + i.x]) * 0.001;
}

fn hscale_at(xz: vec2<f32>) -> f32 {
    let c = texel(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_hscale, i, 0).r;
    let b = textureLoad(t_hscale, i + vec2(1, 0), 0).r;
    let d = textureLoad(t_hscale, i + vec2(0, 1), 0).r;
    let e = textureLoad(t_hscale, i + vec2(1, 1), 0).r;
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w) * GRASS_HEIGHT_MAX;
}

// Push displacement at `xz` (bilinear; zero outside the field).
fn push_at(xz: vec2<f32>) -> vec2<f32> {
    let n = gu.push.w;
    if (n < 1.0) { return vec2(0.0); }
    let g = (xz - gu.push.xy) / gu.push.z - 0.5;
    if (any(g < vec2(0.0)) || any(g > vec2(n - 1.001))) { return vec2(0.0); }
    let i = vec2<i32>(floor(g));
    let f = fract(g);
    let a = textureLoad(t_push, i, 0).xy;
    let b = textureLoad(t_push, i + vec2(1, 0), 0).xy;
    let c = textureLoad(t_push, i + vec2(0, 1), 0).xy;
    let d = textureLoad(t_push, i + vec2(1, 1), 0).xy;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

fn texel(xz: vec2<f32>) -> vec4<f32> {
    let n = gu.grid.w;
    let g = clamp((xz - gu.grid.xy) / gu.grid.z, vec2(0.0), vec2(n - 1.001));
    return vec4(floor(g), fract(g));
}

fn height_at(xz: vec2<f32>) -> f32 {
    let c = texel(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_height, i, 0).r;
    let b = textureLoad(t_height, i + vec2(1, 0), 0).r;
    let d = textureLoad(t_height, i + vec2(0, 1), 0).r;
    let e = textureLoad(t_height, i + vec2(1, 1), 0).r;
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
}

fn field_at(xz: vec2<f32>) -> vec4<f32> {
    let c = texel(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_field, i, 0);
    let b = textureLoad(t_field, i + vec2(1, 0), 0);
    let d = textureLoad(t_field, i + vec2(0, 1), 0);
    let e = textureLoad(t_field, i + vec2(1, 1), 0);
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
}

fn pack_tint(c: vec3<f32>) -> u32 {
    return pack4x8unorm(vec4(clamp(c, vec3(0.0), vec3(1.0)), 1.0));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let side = u32(gu.lod.z);
    if (gid.x >= side || gid.y >= side) { return; }
    let s = gu.area.w;
    let stride = i32(gu.stride.x);
    let first = vec2<i32>(floor((gu.area.xy - gu.area.z) / (s * f32(stride)))) * stride;
    let cell = first + vec2<i32>(gid.xy) * stride;
    let h0 = ghash2(cell, 0x9e37u);
    let grow = level_keep(cell, stride, gu.stride.z, h0);
    if (grow <= 0.0) { return; }
    let xz = (vec2<f32>(cell) + vec2(g01(h0), g01(ghash(h0 ^ 0x51edu)))) * s;
    if (distance(xz, gu.area.xy) > gu.area.z) { return; }
    // Distance LOD from the focus: full density near, thinning to the end distance (blades widen to keep cover).
    let d = distance(xz, gu.area.xy);
    let lod = 1.0 - smoothstep(gu.lod.x, gu.lod.y, d);
    let keep_lod = max(lod, 0.0) * (0.85 + 0.15 * lod);
    let f = field_at(xz);
    if (g01(ghash(h0 ^ 0x2c1bu)) >= f.a * keep_lod) { return; }
    let y = height_at(xz);
    let scale = hscale_at(xz);
    if (scale < 0.02) { return; } // mown to nothing
    if (rock_cover_at(xz) > 0.25) { return; } // under rock standing proud of the ground
    // Clump: nearest of the jittered points of a 1.6 m grid (3x3 search).
    let cs = 1.6;
    let cq = xz / cs;
    let cb = vec2<i32>(floor(cq));
    var best = 1e9;
    var ch = 0u;
    var cpos = vec2(0.0);
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let c = cb + vec2(i, j);
            let hh = ghash2(c, 0x7f4au);
            let p = (vec2<f32>(c) + vec2(g01(hh), g01(ghash(hh ^ 0x1234u)))) * cs;
            let dd = distance(p, xz);
            if (dd < best) { best = dd; ch = hh; cpos = p; }
        }
    }
    // Frustum cull (base and tip, with a margin).
    let hmax = gu.shape.y * 1.6 * max(scale, 1.0);
    let pb = frame.view_proj * vec4(xz.x, y, xz.y, 1.0);
    let pt = frame.view_proj * vec4(xz.x, y + hmax, xz.y, 1.0);
    let m = 1.15;
    let outb = pb.w <= 0.0 || any(abs(pb.xy) > vec2(pb.w * m));
    let outt = pt.w <= 0.0 || any(abs(pt.xy) > vec2(pt.w * m));
    if (outb && outt) { return; }
    // Clump traits: taller in the middle of a clump, per-clump tone, blades lean out from the clump centre.
    let r = g01(ghash(h0 ^ 0x77u));
    // Clump variation stays small (±~8 %) so blades keep the look's length range (user: 40-50 cm).
    let clump_h = mix(0.94, 1.06, g01(ghash(ch ^ 0x3u)));
    let centre = 1.0 - smoothstep(0.0, cs * 0.7, best);
    var height = mix(gu.shape.x, gu.shape.y, r) * clump_h * mix(0.97, 1.03, centre);
    height *= mix(0.6, 1.0, smoothstep(0.15, 0.6, f.a)); // sparse grass is short
    height *= scale; // grass brush
    height *= grow; // zoom LOD: blades dropped by the next level sink away
    let away = xz - cpos;
    let yaw_clump = atan2(away.y, away.x);
    let yaw = mix(g01(ghash(h0 ^ 0x99u)) * 6.2831853, yaw_clump, 0.55);
    let width = gu.shape.z * mix(0.8, 1.2, g01(ghash(h0 ^ 0x5u))) * min(1.0 / sqrt(max(keep_lod, 0.1)), 2.5);
    let tone = 1.0 + (g01(ghash(ch ^ 0x11u)) - 0.5) * 2.0 * gu.look.z;
    let hue = (g01(ghash(ch ^ 0x22u)) - 0.5) * gu.look.z;
    let tint = f.rgb * tone * vec3(1.0 - hue * 0.5, 1.0 + hue * 0.3, 1.0 - hue);
    // On-screen height of the blade (px) picks its list.
    let ptip = frame.view_proj * vec4(xz.x, y + height, xz.y, 1.0);
    var far = false;
    if (pb.w > 0.0 && ptip.w > 0.0) {
        far = abs(ptip.y / ptip.w - pb.y / pb.w) * frame.resolution.y * 0.5 < FAR_PX;
    }
    var idx = 0u;
    if (far) {
        idx = atomicAdd(&args_far.instance_count, 1u);
    } else {
        idx = atomicAdd(&args.instance_count, 1u);
    }
    if (idx >= u32(gu.lod.w)) { return; }
    var b: Blade;
    b.pos = vec3(xz.x, y, xz.y);
    b.height = height;
    b.yaw = yaw;
    b.width = width;
    b.tint = pack_tint(tint);
    b.seed = h0;
    // Motion this frame: the world wind + the push field (pushed grass lies over, the wind still stirs it a little).
    let wind = wind_at(xz, h0, 0.0, height);
    let push = push_at(xz);
    let pushed = clamp(length(push) / 1.2, 0.0, 1.0);
    b.bend = wind.bend.xz * (1.0 - 0.6 * pushed) + push;
    b.gust = wind.gust;
    b.pushed = pushed;
    if (far) {
        blades_far[idx] = b;
    } else {
        blades[idx] = b;
    }
}

// Flowers: a coarser world grid; they grow only where grass grows, in drifts (low-frequency noise patches), one
// species per drift, so meadows read as patches of colour rather than confetti.
fn vnoise(p: vec2<f32>, salt: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = g01(ghash2(i, salt));
    let b = g01(ghash2(i + vec2(1, 0), salt));
    let c = g01(ghash2(i + vec2(0, 1), salt));
    let d = g01(ghash2(i + vec2(1, 1), salt));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

@compute @workgroup_size(8, 8)
fn spawn_flowers(@builtin(global_invocation_id) gid: vec3<u32>) {
    let side = u32(gu.fsize.z);
    if (gid.x >= side || gid.y >= side) { return; }
    let s = gu.flowers.x;
    let stride = i32(gu.stride.y);
    let first = vec2<i32>(floor((gu.area.xy - gu.area.z) / (s * f32(stride)))) * stride;
    let cell = first + vec2<i32>(gid.xy) * stride;
    let h0 = ghash2(cell, 0xf10eu);
    let grow = level_keep(cell, stride, gu.stride.z, h0);
    if (grow <= 0.0) { return; }
    let xz = (vec2<f32>(cell) + vec2(g01(h0), g01(ghash(h0 ^ 0x3a7u)))) * s;
    let d = distance(xz, gu.area.xy);
    if (d > gu.area.z) { return; }
    let lod = 1.0 - smoothstep(gu.lod.x, gu.lod.y, d);
    let f = field_at(xz);
    // Only in full meadow: partial density marks rock fringes (whose surface overhangs the mask edge), banks and
    // path edges, where tall stems would poke through.
    if (f.a < 0.85) { return; }
    // Drifts: 2-octave noise over ~12 m (values mostly 0.3-0.7); `coverage` moves the threshold through that range.
    // Inside a drift ~half of the candidates flower (a few per m²), denser toward its centre.
    let n = 0.65 * vnoise(xz / 12.0, 0x51u) + 0.35 * vnoise(xz / 4.0, 0x52u);
    let cov = gu.flowers.y;
    let drift = smoothstep(0.66 - 0.36 * cov, 0.74 - 0.3 * cov, n);
    if (g01(ghash(h0 ^ 0x77u)) >= f.a * drift * lod * 0.8) { return; }
    // Mown grass has no flowers; in tall grass the stems grow with it (heads stay just above the blades).
    let scale = hscale_at(xz);
    if (scale < 0.35 || rock_cover_at(xz) > 0.02) { return; }
    // Frustum cull.
    let y = height_at(xz);
    let pb = frame.view_proj * vec4(xz.x, y, xz.y, 1.0);
    if (pb.w <= 0.0 || any(abs(pb.xy) > vec2(pb.w * 1.15))) { return; }
    // Mixed drifts (flowers v2, ref 03): each 9 m lattice cell picks three of the 8 species (weighted toward the
    // first) and its flowers mix them; 10 % strays of any species.
    let ch = ghash2(vec2<i32>(floor(xz / 9.0)), 0x5eu);
    let r3 = g01(ghash(h0 ^ 0x9u));
    let slot = select(select(2u, 1u, r3 < 0.75), 0u, r3 < 0.45);
    var species = (ch >> (slot * 3u)) % 8u;
    if (g01(ghash(h0 ^ 0xau)) < 0.1) { species = ghash(h0 ^ 0xbu) % 8u; }
    let idx = atomicAdd(&fargs.instance_count, 1u);
    if (idx >= u32(gu.flowers.w)) { return; }
    var fl: Flower;
    fl.pos = vec3(xz.x, y, xz.y);
    fl.height = mix(gu.fsize.x, gu.fsize.y, g01(ghash(h0 ^ 0x1u))) * select(1.0, 1.5, species == 3u) * grow
        * max(scale, 0.6);
    fl.yaw = g01(ghash(h0 ^ 0x2u)) * 6.2831853;
    fl.size = gu.flowers.z * mix(0.75, 1.25, g01(ghash(h0 ^ 0x3u)));
    fl.species = species;
    fl.seed = h0;
    let wind = wind_at(xz, h0, 0.25, fl.height);
    let push = push_at(xz);
    let pushed = clamp(length(push) / 1.2, 0.0, 1.0);
    fl.bend = wind.bend.xz * (1.0 - 0.6 * pushed) + push * 0.8;
    fl.gust = wind.gust;
    fl.pushed = pushed;
    flowers[idx] = fl;
}

