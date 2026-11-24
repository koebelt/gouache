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
// Grass attributes per terrain sample (ADR-022, ADR-027): r = blade height scale / GRASS_HEIGHT_MAX (grass brush),
// g = moisture, b = dryness, a = path proximity (CPU rules, gouache_procgen::grass).
@group(0) @binding(9) var t_attr: texture_2d<f32>;

// Flowers brush layer per terrain sample (ADR-096): 128 + 127 × layer in R8 (-1 none, 0 the rules, 1 dense).
@group(0) @binding(15) var t_bloom: texture_2d<f32>;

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

fn attr_at(xz: vec2<f32>) -> vec4<f32> {
    let c = texel(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_attr, i, 0);
    let b = textureLoad(t_attr, i + vec2(1, 0), 0);
    let d = textureLoad(t_attr, i + vec2(0, 1), 0);
    let e = textureLoad(t_attr, i + vec2(1, 1), 0);
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
}

// Flowers brush layer at `xz`, -1..1 (bilinear). Stored as 128 + 127 × layer, so untouched ground decodes to 0.
fn bloom_tap(i: vec2<i32>) -> f32 {
    return (round(textureLoad(t_bloom, i, 0).r * 255.0) - 128.0) / 127.0;
}

fn bloom_at(xz: vec2<f32>) -> f32 {
    let c = texel(xz);
    let i = vec2<i32>(c.xy);
    let a = bloom_tap(i);
    let b = bloom_tap(i + vec2(1, 0));
    let d = bloom_tap(i + vec2(0, 1));
    let e = bloom_tap(i + vec2(1, 1));
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
}

// Brushed flowers (ADR-096; `brush::plant_bias`): -1 none, 0 the drift, 1 a full drift everywhere.
fn brushed_drift(drift: f32, v: f32) -> f32 {
    if (v < 0.0) { return drift * (1.0 + v); }
    return mix(drift, max(drift, 1.0), v);
}

// Where meadow flowers may grow: full, unmown meadow by the rules; brushed flowers wherever the grass grows well.
fn meadow_ok(density: f32, scale: f32, v: f32) -> bool {
    if (v > 0.05) { return density >= 0.5; }
    return density >= 0.85 && scale >= 0.35;
}

// Meadow flower drifts (ADR-026/027): 2-octave noise over ~12 m (values mostly 0.3-0.7); `coverage` moves the
// threshold through that range; dry and wet ground carry fewer. Shared by the flowers and the far speckles (ADR-029).
fn flower_drift(xz: vec2<f32>, at: vec4<f32>) -> f32 {
    let n = 0.65 * vnoise(xz / 12.0, 0x51u) + 0.35 * vnoise(xz / 4.0, 0x52u);
    let cov = gu.flowers.y;
    return smoothstep(0.66 - 0.36 * cov, 0.74 - 0.3 * cov, n) * (1.0 - 0.7 * max(at.b, at.g));
}

// Mixed drifts (flowers v2, ref 03): each 9 m lattice cell picks three species (45/30/25 %); 10 % strays.
// Seasons (ADR-031): each cell takes one season by its hash against the season weights (so changes of season blend
// cell by cell); summer draws from all 8 species, spring from the early ones (daisy, buttercup, anemone, bluebell),
// autumn from the late ones (lavender, orange cup poppy, poppy, wild rose). Winter has no flowers (abundance 0).
fn meadow_species(xz: vec2<f32>, h0: u32) -> u32 {
    let ch = ghash2(vec2<i32>(floor(xz / 9.0)), 0x5eu);
    let r3 = g01(ghash(h0 ^ 0x9u));
    let slot = select(select(2u, 1u, r3 < 0.75), 0u, r3 < 0.45);
    let pick = g01(ghash(ch ^ 0x5ea5u)) * max(gu.season.x + gu.season.y + gu.season.z, 1e-4);
    var k = (ch >> (slot * 3u)) % 8u;
    if (g01(ghash(h0 ^ 0xau)) < 0.1) { k = ghash(h0 ^ 0xbu) % 8u; }
    if (pick < gu.season.x) {
        return array<u32, 4>(0u, 1u, 5u, 6u)[k % 4u];
    }
    if (pick >= gu.season.x + gu.season.y) {
        return array<u32, 4>(3u, 7u, 2u, 4u)[k % 4u];
    }
    return k;
}

// Flower abundance for the season (SeasonWeights::flowers): spring blooms, autumn a few late flowers, winter none.
fn season_flowers() -> f32 {
    return gu.season.x * 1.6 + gu.season.y + gu.season.z * 0.3;
}

// Clover patches (ADR-027): low-frequency noise on ordinary ground (not wet, not dry, not trampled); inside a patch
// the grass is short and clover rosettes carpet the ground. Shared by the blade and the flower spawns.
fn clover_patch(xz: vec2<f32>, at: vec4<f32>) -> f32 {
    let n = 0.7 * vnoise(xz / 6.0, 0x53u) + 0.3 * vnoise(xz / 2.0, 0x54u);
    let ordinary = (1.0 - at.g) * (1.0 - at.b) * (1.0 - at.a);
    return smoothstep(0.62, 0.7, n) * ordinary;
}

// Near rock (ferns grow at the foot of rocks): rock cover within ~1.5 m but not here.
fn rock_foot(xz: vec2<f32>) -> f32 {
    var m = 0.0;
    for (var k = 0; k < 6; k++) {
        let a = f32(k) * 1.0471976;
        m = max(m, rock_cover_at(xz + vec2(cos(a), sin(a)) * 1.4));
    }
    return smoothstep(0.1, 0.4, m) * (1.0 - smoothstep(0.0, 0.05, rock_cover_at(xz)));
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

// Packed linear tint; alpha carries the blade variant (1 = reed: stiff, upright; grass.wgsl).
fn pack_tint(c: vec3<f32>, reed: bool) -> u32 {
    return pack4x8unorm(vec4(clamp(c, vec3(0.0), vec3(1.0)), select(0.0, 1.0, reed)));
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
    let xz = (vec2<f32>(cell) + vec2(g01(h0), g01(ghash(h0 ^ 0x51edu))) * lod_span(cell)) * s;
    if (distance(xz, gu.area.xy) > gu.area.z) { return; }
    // Distance LOD from the focus: full density near, thinning to the end distance (blades widen to keep cover).
    let d = distance(xz, gu.area.xy);
    let lod = 1.0 - smoothstep(gu.lod.x, gu.lod.y, d);
    let y = height_at(xz);
    let sp = s * f32(stride) * gu.fsize.w / max(distance(vec3(xz.x, y, xz.y), frame.camera_pos.xyz), 1e-3);
    // Screen-density cap (ADR-044/046): where neighbouring cells come closer than gu.quality.x px on screen, a share
    // ∝ spacing² of the blades stays (blades per pixel constant) and the survivors widen; 0 = never thin.
    let min_sp = gu.quality.x;
    let keep_screen = select(1.0, min(sp * sp / max(min_sp * min_sp, 1e-6), 1.0), min_sp > 0.0);
    let keep_dist = max(lod, 0.0) * (0.85 + 0.15 * lod);
    let keep_lod = keep_dist * keep_screen;
    let f = field_at(xz);
    let thr = f.a * keep_lod;
    let r_keep = g01(ghash(h0 ^ 0x2c1bu));
    if (r_keep >= thr) { return; }
    // Blades near the density cut-off grow in instead of popping as the camera approaches.
    let emerge = clamp((thr - r_keep) / max(0.3 * (1.0 - keep_screen) * thr, 1e-6), 0.0, 1.0);
    let at = attr_at(xz);
    let scale = at.r * GRASS_HEIGHT_MAX;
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
    // Variants (ADR-027), decided per clump so they come in patches: reeds where the ground is wet (banks, hollows).
    // Hollows reach moisture 0.5 at most, so reeds (> 0.55) mark water banks only.
    let reed = g01(ghash(ch ^ 0x5u)) < smoothstep(0.55, 0.85, at.g) * 0.9;
    // Frustum cull (base and tip, with a margin).
    let hmax = gu.shape.y * 1.6 * max(scale, 1.0) * select(1.0, 2.4, reed);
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
    // Trampled beside paths, short in clover patches, a little shorter on dry ridges; reeds tower (~1.4 m).
    height *= mix(1.0, 0.45, at.a) * mix(1.0, 0.25, clover_patch(xz, at)) * mix(1.0, 0.85, at.b);
    if (reed) { height *= mix(2.0, 2.4, g01(ghash(h0 ^ 0x7au))); }
    height *= grow * emerge; // zoom LOD: blades dropped by the next level sink away
    let away = xz - cpos;
    let yaw_clump = atan2(away.y, away.x);
    let yaw = mix(g01(ghash(h0 ^ 0x99u)) * 6.2831853, yaw_clump, 0.55);
    // Survivors of the screen-density cap widen by 1/share (the field's blade coverage stays: ground does not show
    // through, ADR-044); the distance LOD keeps its own gentler widening.
    let width = gu.shape.z * mix(0.8, 1.2, g01(ghash(h0 ^ 0x5u))) * min(1.0 / sqrt(max(keep_dist, 0.1)), 2.5)
        * min(1.0 / max(keep_screen, 1e-3), 4.0) * select(1.0, 0.55, reed);
    let tone = 1.0 + (g01(ghash(ch ^ 0x11u)) - 0.5) * 2.0 * gu.look.z;
    let hue = (g01(ghash(ch ^ 0x22u)) - 0.5) * gu.look.z;
    var tint = f.rgb * tone * vec3(1.0 - hue * 0.5, 1.0 + hue * 0.3, 1.0 - hue);
    // Dry ground: straw (keeps the field's brightness, shifts the hue); reeds: deeper blue-green.
    let lum = dot(tint, vec3(0.3, 0.55, 0.15));
    tint = mix(tint, lum * vec3(1.45, 1.2, 0.6), smoothstep(0.2, 0.8, at.b) * 0.7);
    if (reed) { tint = tint * vec3(0.62, 0.8, 0.72); }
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
    b.tint = pack_tint(tint, reed);
    b.seed = h0;
    // Motion this frame: the world wind + the push field (pushed grass lies over, the wind still stirs it a little).
    let wind = wind_at(xz, h0, select(0.0, 0.55, reed), height);
    let push = push_at(xz);
    let pushed = clamp(length(push) / 1.2, 0.0, 1.0);
    b.bend = wind.bend.xz * (1.0 - 0.6 * pushed) + push;
    b.prev_bend = wind_at_state(xz, h0, select(0.0, 0.55, reed), height, gu.wind_prev).bend.xz * (1.0 - 0.6 * pushed)
        + push;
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
    let xz = (vec2<f32>(cell) + vec2(g01(h0), g01(ghash(h0 ^ 0x3a7u))) * lod_span(cell)) * s;
    let d = distance(xz, gu.area.xy);
    if (d > gu.area.z) { return; }
    let lod = 1.0 - smoothstep(gu.lod.x, gu.lod.y, d);
    let f = field_at(xz);
    if (f.a < 0.3) { return; }
    let at = attr_at(xz);
    let scale = at.r * GRASS_HEIGHT_MAX;
    if (rock_cover_at(xz) > 0.02) { return; }
    // Plant kind (ADR-027): ferns at the foot of rocks (moist helps), clover in its patches, else meadow flowers.
    let pick = g01(ghash(h0 ^ 0x77u));
    // Flowers brush (ADR-096): removing takes the clover and ferns too (they share the flowers' list).
    let bloom = bloom_at(xz);
    let keep = 1.0 + min(bloom, 0.0);
    // Ferns like shade and some moisture at the foot of rocks, not waterlogged banks (reeds' ground).
    let fern = rock_foot(xz) * (0.55 + 0.45 * at.g) * (1.0 - smoothstep(0.5, 0.8, at.g)) * (1.0 - 0.75 * gu.season.w);
    let clover = clover_patch(xz, at);
    var species = 0u;
    if (pick < fern * 0.6 * lod * keep) {
        species = 9u;
    } else if (pick < clover * 0.85 * lod * keep && scale >= 0.2) {
        species = 8u;
    } else {
        // Meadow flowers only in full meadow (partial density marks rock fringes, banks and path edges, where tall
        // stems would poke through), in drifts: 2-octave noise over ~12 m (values mostly 0.3-0.7); `coverage` moves
        // the threshold through that range. Mown grass has no flowers; dry and wet ground fewer.
        if (!meadow_ok(f.a, scale, bloom)) { return; }
        let drift = brushed_drift(flower_drift(xz, at), bloom);
        if (g01(ghash(h0 ^ 0x78u)) >= f.a * drift * lod * 0.8 * season_flowers()) { return; }
        species = meadow_species(xz, h0);
    }
    // Frustum cull.
    let y = height_at(xz);
    let pb = frame.view_proj * vec4(xz.x, y, xz.y, 1.0);
    if (pb.w <= 0.0 || any(abs(pb.xy) > vec2(pb.w * 1.15))) { return; }
    let idx = atomicAdd(&fargs.instance_count, 1u);
    if (idx >= u32(gu.flowers.w)) { return; }
    var fl: Flower;
    fl.pos = vec3(xz.x, y, xz.y);
    fl.height = mix(gu.fsize.x, gu.fsize.y, g01(ghash(h0 ^ 0x1u))) * select(1.0, 1.5, species == 3u) * grow
        * max(scale, 0.6);
    // Clover stands a hand high; a fern is a rosette at the ground (its fronds carry the height).
    if (species == 8u) { fl.height = mix(0.07, 0.13, g01(ghash(h0 ^ 0x1u))) * grow; }
    if (species == 9u) { fl.height = 0.04 * grow; }
    fl.yaw = g01(ghash(h0 ^ 0x2u)) * 6.2831853;
    fl.size = gu.flowers.z * mix(0.75, 1.25, g01(ghash(h0 ^ 0x3u)));
    fl.species = species;
    fl.seed = h0;
    let wind = wind_at(xz, h0, 0.25, fl.height);
    let push = push_at(xz);
    let pushed = clamp(length(push) / 1.2, 0.0, 1.0);
    fl.bend = wind.bend.xz * (1.0 - 0.6 * pushed) + push * 0.8;
    fl.prev_bend = wind_at_state(xz, h0, 0.25, fl.height, gu.wind_prev).bend.xz * (1.0 - 0.6 * pushed) + push * 0.8;
    fl.gust = wind.gust;
    fl.pushed = pushed;
    flowers[idx] = fl;
}


// ---- Far grass (ADR-028): tufts beyond the blades. Section 7: blades to ~50 m, then clumped cards, coarser with
// distance, to 400 m. A tuft is two crossed wide 2-segment blades (cards) drawn with the far-blade pipeline. Rings on
// nested world grids around the focus: ring L has spacing TUFT_S0·2^L·stride and covers [r_in(L), r_out(L)] with
// r_out = lod_end·2^L; neighbours overlap over the outer 30 % of a ring and hand off by dithered growth (a tuft grows
// in where its hash passes the ring's weight, so coverage stays constant and nothing pops). Ring 0 grows in over
// exactly the band where the blades thin out (lod_full..lod_end). Card width ∝ spacing keeps coverage per m²
// constant; colour comes from the same field and shading as the blades (their far shading is the flat average).
@group(0) @binding(13) var<storage, read_write> tufts: array<Blade>;
@group(0) @binding(14) var<storage, read_write> args_tuft: Args;

const TUFT_S0: f32 = 0.35;
const TUFT_RINGS: u32 = 4u;

fn ring_in(l: u32) -> f32 {
    if (l == 0u) { return gu.lod.x; }
    return gu.lod.y * exp2(f32(l - 1u)) * 0.7;
}

fn ring_out(l: u32) -> f32 {
    return gu.lod.y * exp2(f32(l));
}

// Weight of ring `l` at distance `d` from the focus (rings sum to ~1 across overlaps; 0 past the last ring).
fn ring_weight(l: u32, d: f32) -> f32 {
    var fade_in = smoothstep(ring_in(l), select(ring_out(l - 1u), gu.lod.y, l == 0u), d);
    if (l == 0u) { fade_in = smoothstep(gu.lod.x, gu.lod.y, d); }
    var fade_out = 1.0;
    if (l + 1u < TUFT_RINGS) { fade_out = 1.0 - smoothstep(ring_out(l) * 0.7, ring_out(l), d); }
    else { fade_out = 1.0 - smoothstep(ring_out(l) * 0.85, ring_out(l), d); }
    return fade_in * fade_out;
}

fn emit_tuft(b: Blade) {
    let idx = atomicAdd(&args_tuft.instance_count, 1u);
    if (idx < u32(gu.stride.w)) { tufts[idx] = b; }
}

// Field density under a card of half-width `hw` at `xz`: the minimum over its centre and four points at its reach,
// so a card beside a path or a building pad does not overhang it.
fn footprint_density(xz: vec2<f32>, hw: f32) -> f32 {
    var m = field_at(xz).a;
    m = min(m, field_at(xz + vec2(hw, 0.0)).a);
    m = min(m, field_at(xz - vec2(hw, 0.0)).a);
    m = min(m, field_at(xz + vec2(0.0, hw)).a);
    m = min(m, field_at(xz - vec2(0.0, hw)).a);
    return m;
}

// Widest card (m): coarse rings emit several narrower card pairs per cell instead of one squat triangle (same total
// width, so the same coverage; more tips keep a grassy silhouette on far ridges).
const TUFT_MAX_W: f32 = 0.5;

@compute @workgroup_size(8, 8)
fn spawn_tufts(@builtin(global_invocation_id) gid: vec3<u32>) {
    let l = gid.z;
    let s = TUFT_S0 * gu.stride.x * exp2(f32(l));
    let r_out = ring_out(l);
    let side = u32(ceil(2.0 * r_out / s)) + 1u;
    if (gid.x >= side || gid.y >= side) { return; }
    let first = vec2<i32>(floor((gu.area.xy - r_out) / s));
    let cell = first + vec2<i32>(gid.xy);
    let hc = ghash2(cell, 0x7a11u + l * 0x3779u);
    let pairs = u32(clamp(ceil(s * 0.9 / TUFT_MAX_W), 1.0, 6.0));
    let width = s * 0.9 / f32(pairs);
    for (var k = 0u; k < pairs; k++) {
        let h0 = ghash(hc ^ (k * 0x9e3779b9u));
        let xz = (vec2<f32>(cell) + vec2(g01(h0), g01(ghash(h0 ^ 0x51edu)))) * s;
        spawn_tuft(xz, h0, l, width);
    }
}

fn spawn_tuft(xz: vec2<f32>, h0: u32, l: u32, width: f32) {
    let d = distance(xz, gu.area.xy);
    let w = ring_weight(l, d);
    // Dithered growth: tufts whose hash is under the weight grow in over a 0.25 window (no popping).
    let t = g01(ghash(h0 ^ 0x6d2bu));
    let grow = clamp((w - t * 0.75) / 0.25, 0.0, 1.0);
    if (grow <= 0.0) { return; }
    // Only on the terrain grid (outside it the field texture would repeat its edge).
    let g = (xz - gu.grid.xy) / gu.grid.z;
    if (any(g < vec2(0.0)) || any(g > vec2(gu.grid.w - 1.0))) { return; }
    let f = field_at(xz);
    if (g01(ghash(h0 ^ 0x2c1bu)) >= footprint_density(xz, width * 0.5)) { return; }
    let at = attr_at(xz);
    let scale = at.r * GRASS_HEIGHT_MAX;
    if (scale < 0.02 || rock_cover_at(xz) > 0.25) { return; }
    let y = height_at(xz);
    var height = mix(gu.shape.x, gu.shape.y, 0.5 + 0.3 * (g01(ghash(h0 ^ 0x77u)) - 0.5)) * scale * grow;
    height *= mix(1.0, 0.45, at.a) * mix(1.0, 0.25, clover_patch(xz, at)) * mix(1.0, 0.85, at.b);
    // Frustum cull.
    let pb = frame.view_proj * vec4(xz.x, y, xz.y, 1.0);
    let pt = frame.view_proj * vec4(xz.x, y + height * 1.6, xz.y, 1.0);
    let outb = pb.w <= 0.0 || any(abs(pb.xy) > vec2(pb.w * 1.2));
    let outt = pt.w <= 0.0 || any(abs(pt.xy) > vec2(pt.w * 1.2));
    if (outb && outt) { return; }
    // Colour: the same clump tone jitter as the blades (1.6 m clumps), dry straw shift.
    let ch = ghash2(vec2<i32>(floor(xz / 1.6)), 0x7f4au);
    let tone = 1.0 + (g01(ghash(ch ^ 0x11u)) - 0.5) * 2.0 * gu.look.z;
    let hue = (g01(ghash(ch ^ 0x22u)) - 0.5) * gu.look.z;
    var tint = f.rgb * tone * vec3(1.0 - hue * 0.5, 1.0 + hue * 0.3, 1.0 - hue);
    let lum = dot(tint, vec3(0.3, 0.55, 0.15));
    tint = mix(tint, lum * vec3(1.45, 1.2, 0.6), smoothstep(0.2, 0.8, at.b) * 0.7);
    var b: Blade;
    b.pos = vec3(xz.x, y, xz.y);
    b.height = height;
    b.width = width;
    b.tint = pack_tint(tint, false);
    b.seed = h0;
    let wind = wind_at(xz, h0, 0.0, height);
    b.bend = wind.bend.xz;
    b.prev_bend = wind_at_state(xz, h0, 0.0, height, gu.wind_prev).bend.xz;
    b.gust = wind.gust;
    b.pushed = 0.0;
    // Two crossed cards.
    let yaw = g01(ghash(h0 ^ 0x99u)) * 6.2831853;
    b.yaw = yaw;
    emit_tuft(b);
    b.yaw = yaw + 1.5707963;
    b.seed = ghash(h0 ^ 0x1u);
    emit_tuft(b);
    // Far flowers (ADR-029): where a meadow drift continues past the flower range, a speckle in the drift's petal
    // colour sits among the card tips — a short, wide 2-segment blade (a few px far away). Same drift, species mix and
    // rules as the flowers (full meadow, not mown, thinner on dry/wet ground); grows in with the ring weight, i.e.
    // exactly where the flowers thin out. Coverage ≈ the flowers' (fewer, larger speckles in coarse rings).
    let bloom = bloom_at(xz);
    if (!meadow_ok(f.a, scale, bloom)) { return; }
    let drift = brushed_drift(flower_drift(xz, at), bloom);
    let p = min(1.0, SPECKLE_RATE * f.a * drift * width * width * season_flowers());
    let hs = ghash(h0 ^ 0x5bu);
    if (g01(hs) >= p) { return; }
    let species = meadow_species(xz, hs);
    let size = SPECKLE_SIZE * max(width, 0.25);
    var sp: Blade;
    let off = (vec2(g01(ghash(hs ^ 0x1u)), g01(ghash(hs ^ 0x2u))) - 0.5) * width;
    let sxz = xz + off;
    sp.pos = vec3(sxz.x, y + height * 0.9, sxz.y);
    sp.height = size * grow;
    sp.width = size * 1.3;
    sp.yaw = g01(ghash(hs ^ 0x3u)) * 6.2831853;
    // The blade shading brightens tips (tip_light) and darkens roots: pre-divide so the speckle averages the petal.
    sp.tint = pack_tint(petal_color(species) / max(gu.look.x * 0.75, 0.5), false);
    sp.seed = hs;
    sp.bend = wind.bend.xz * 0.6;
    sp.gust = 0.0;
    sp.pushed = 0.0;
    emit_tuft(sp);
}

// Far flower speckles: size (× card width) and rate (keep probability per card-width² at full drift) (ADR-029).
const SPECKLE_SIZE: f32 = 0.42;
const SPECKLE_RATE: f32 = 16.0;
