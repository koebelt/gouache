// Shared by the grass passes (ADR-017): uniforms, blade record, hashing.

struct GrassUniforms {
    grid: vec4<f32>,    // terrain grid: origin x, origin z, cell (m), samples per side
    area: vec4<f32>,    // spawn area: centre x, centre z, radius (m), cell spacing (m)
    shape: vec4<f32>,   // blade height min, max (m), width (m), lean
    look: vec4<f32>,    // tip lightening, tip warmth, per-clump jitter, root darkening
    wind: vec4<f32>,    // direction x, direction z, strength now, time (s) — world wind (WindState, ADR-021)
    lod: vec4<f32>,     // full-density distance, end distance (m), cells per side, capacity
    flowers: vec4<f32>, // cell spacing (m), drift coverage 0..1, head size (m), capacity
    fsize: vec4<f32>,   // stem height min, max (m), cells per side, screen px per metre at 1 m (ADR-044)
    wind2: vec4<f32>,   // gustiness 0..1, wave length (m), wave speed (m/s), rustle
    stride: vec4<f32>,  // zoom LOD: x grass cell stride, y flower cell stride (powers of 2), z fade 0..1 of the cells
                        // that the next level drops, w far-grass tuft capacity (ADR-028)
    wind3: vec4<f32>,   // wind lines: x amount 0..1, y brightness, z line count, w unused
    push: vec4<f32>,    // push field: origin x, origin z, texel (m), texels per side (0 = none)
    season: vec4<f32>,  // season weights: spring, summer, autumn, winter (ADR-031)
    quality: vec4<f32>, // x min blade spacing (px, 0 = off), y min shadow caster share, z wind line min width (px),
                        // w motion vectors on this frame (ADR-052)
    wind_prev: vec4<f32>, // last frame's world wind (as `wind`): plants' previous bend for motion vectors (ADR-048)
};

// Screen motion (uv, previous minus current, unjittered) of a moving plant's fragment from its clip positions now and
// last frame (ADR-048; rg16f target, ADR-054). Grass and flowers sway sideways, so history depth tests use the current
// view depth.
fn motion(cur: vec4<f32>, prev: vec4<f32>) -> vec4<f32> {
    let cu = vec2(cur.x / cur.w * 0.5 + 0.5, 0.5 - cur.y / cur.w * 0.5);
    let pu = vec2(prev.x / prev.w * 0.5 + 0.5, 0.5 - prev.y / prev.w * 0.5);
    return vec4(pu - cu, 0.0, 0.0);
}

// Shadow casting thins with on-screen size (ADR-044): every plant taller than CAST_PX_FULL px casts; smaller ones
// cast with probability ∝ their size (at least gu.quality.y, ADR-046) and the caller widens the survivors by 1/p, so
// the shadowed share of the field (the depth of a far meadow) stays while far fewer blades are drawn into the map.
const CAST_PX_FULL: f32 = 40.0;

// Cast probability of a plant (0 = skip it: its hash fell outside), else the kept share p in [CAST_MIN, 1].
fn cast_share(base: vec3<f32>, height: f32, seed: u32) -> f32 {
    let pb = frame.view_proj * vec4(base, 1.0);
    let pt = frame.view_proj * vec4(base + vec3(0.0, height, 0.0), 1.0);
    if (pb.w <= 0.0 || pt.w <= 0.0) { return 1.0; }
    let px = abs(pt.y / pt.w - pb.y / pb.w) * frame.resolution.y * 0.5;
    let p = clamp(px / CAST_PX_FULL, gu.quality.y, 1.0);
    return select(0.0, p, g01(ghash(seed ^ 0xca57u)) < p);
}

// Zoom LOD on a fixed world grid: a level visits every `stride`-th cell, so coarser levels keep exactly the blades
// of finer ones (no reshuffle while zooming); cells dropped by the next level fade out by `fade`.
// Returns a growth factor 0..1: cells kept by the next level are always 1; the others shrink into the ground over a
// window around their own hash threshold instead of popping out (a sparkle while zooming).
// Zoom-LOD scatter span in cells (ADR-056). A cell whose index is a multiple of 2^k is kept up to level k; it scatters
// its plant over 2^k cells (capped at 2^7). Before, every plant stayed inside its own fine cell, so a level visiting
// every 4th cell put all blades in one corner of each 4×4 block: a lattice of rows in every zoomed-out view. Positions
// still never depend on the level (no reshuffle while zooming).
fn lod_span(cell: vec2<i32>) -> f32 {
    let k = min(countTrailingZeros(bitcast<u32>(cell.x) | bitcast<u32>(cell.y)), 7u);
    return f32(1u << k);
}

fn level_keep(cell: vec2<i32>, stride: i32, fade: f32, h: u32) -> f32 {
    let s2 = stride * 2;
    if (cell.x % s2 == 0 && cell.y % s2 == 0) { return 1.0; }
    let t = g01(ghash(h ^ 0x6d2bu));
    return clamp((1.0 - fade - t * 0.75) / 0.25, 0.0, 1.0);
}

// One blade: base position + height, then yaw, width, packed linear tint (rgba8), seed, and its motion this frame
// (evaluated once per plant in the spawn pass, ADR-021): bend = horizontal lean of the tip per unit height from wind +
// push, gust = wave intensity here (sheen), pushed = how laid-over by pushers 0..1.
struct Blade {
    pos: vec3<f32>,
    height: f32,
    yaw: f32,
    width: f32,
    tint: u32,
    seed: u32,
    bend: vec2<f32>,
    gust: f32,
    pushed: f32,
    // Bend last frame (wind at the previous wind state, same push): motion vectors for TAA (ADR-048).
    prev_bend: vec2<f32>,
};

// One flower: base position + stem height, yaw, head size, species index, seed, motion (as for blades).
struct Flower {
    pos: vec3<f32>,
    height: f32,
    yaw: f32,
    size: f32,
    species: u32,
    seed: u32,
    bend: vec2<f32>,
    gust: f32,
    pushed: f32,
    prev_bend: vec2<f32>,
};

fn ghash(v: u32) -> u32 {
    var x = v * 747796405u + 2891336453u;
    let w = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (w >> 22u) ^ w;
}

fn ghash2(c: vec2<i32>, salt: u32) -> u32 {
    return ghash(u32(c.x) * 73856093u ^ u32(c.y) * 19349663u ^ salt);
}

fn g01(v: u32) -> f32 {
    return f32(v >> 8u) * (1.0 / 16777216.0);
}

// ---- Flower species (flowers.wgsl, ADR-026/027): petal colours (linear), shared with the far speckles (ADR-029).
fn petal_color(s: u32) -> vec3<f32> {
    switch s {
        case 0u: { return vec3(0.93, 0.91, 0.88); }
        case 1u: { return vec3(0.95, 0.74, 0.1); }
        case 2u: { return vec3(0.86, 0.16, 0.07); }
        case 3u: { return vec3(0.42, 0.28, 0.72); }
        case 4u: { return vec3(0.95, 0.52, 0.58); }
        case 5u: { return vec3(0.97, 0.72, 0.78); }
        case 6u: { return vec3(0.3, 0.32, 0.8); }
        case 8u: { return vec3(0.1, 0.26, 0.04); }
        case 9u: { return vec3(0.17, 0.38, 0.07); }
        default: { return vec3(0.98, 0.5, 0.1); }
    }
}

// ---- Foliage wind (ADR-018): one field for every plant, so grass, flowers (and later bushes and trees) move together.

// Smooth 2D value noise in [0, 1].
fn wnoise2(p: vec2<f32>, salt: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = g01(ghash2(i, salt));
    let b = g01(ghash2(i + vec2(1, 0), salt));
    let c = g01(ghash2(i + vec2(0, 1), salt));
    let d = g01(ghash2(i + vec2(1, 1), salt));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

struct Wind {
    // Horizontal bend (lean per unit plant height) at the plant's top.
    bend: vec3<f32>,
    // Wave intensity 0..1 here and now (laid-over grass shows a lighter sheen: bright waves roll across a field).
    gust: f32,
};

// Rolling wind waves (ADR-021) at `xz`, time `t`: 0..1. Long soft bands across the wind (value noise stretched 3x
// across it) that scroll downwind and slowly bend and break up (domain warp), so gusts sweep over a field like
// waves over water instead of marching in parallel stripes.
fn wind_wave(xz: vec2<f32>, t: f32) -> f32 {
    let dir = vec2(gu.wind.x, gu.wind.y);
    let perp = vec2(-dir.y, dir.x);
    let size = max(gu.wind2.y, 1.0);
    var q = vec2((dot(xz, dir) - gu.wind2.z * t) / size, dot(xz, perp) / (size * 3.0));
    let warp = wnoise2(q * vec2(0.35, 0.8) + vec2(0.0, t * 0.04), 0x31u) - 0.5;
    q.x += warp * 1.2;
    let n = 0.65 * wnoise2(q, 0x91u) + 0.35 * wnoise2(q * 2.3 + vec2(7.1, 3.7), 0x92u);
    return smoothstep(0.38, 0.78, n);
}

// Wind at world position `xz` for a plant with hash `seed`, stiffness 0..1 (1 = rigid) and height `h` (m).
// Steady lean + rolling waves + spring response (taller plants lag the wave and swing back past rest after it
// passes) + rustle (a per-plant sway that grows inside waves). One field for every plant (ADR-018).
fn wind_at(xz: vec2<f32>, seed: u32, stiffness: f32, h: f32) -> Wind {
    return wind_at_state(xz, seed, stiffness, h, gu.wind);
}

// The wind response for a given world wind state `ws` (direction xy, strength, time).
fn wind_at_state(xz: vec2<f32>, seed: u32, stiffness: f32, h: f32, ws: vec4<f32>) -> Wind {
    var w: Wind;
    let dir = ws.xy;
    let strength = ws.z;
    let t = ws.w;
    let lag = 0.08 + 0.3 * clamp(h, 0.0, 1.5);
    let now = wind_wave(xz, t - lag);
    let before = wind_wave(xz, t - lag - 0.45);
    // Spring: the response overshoots the wave (lags and swings back), slightly negative after a wave has passed.
    let wave = gu.wind2.x * now;
    let resp = max(wave + 0.55 * gu.wind2.x * (now - before), -0.25);
    let phase = f32(seed & 1023u) * 0.37;
    let freq = (2.2 + g01(seed ^ 0x8u)) / (0.6 + h);
    let sway = sin(t * freq * 6.2831853 * 0.35 + phase);
    let rustle = gu.wind2.w * (0.25 + wave) * sway;
    let flick = gu.wind2.w * wave * 0.35 * sin(t * 11.0 + phase * 3.0);
    let perp = vec2(-dir.y, dir.x);
    let soft = 1.0 - 0.7 * clamp(stiffness, 0.0, 1.0);
    let b = (dir * (0.35 + 1.15 * resp + rustle * 0.35) + perp * (rustle * 0.45 + flick)) * strength * soft;
    w.bend = vec3(b.x, 0.0, b.y);
    w.gust = clamp(now * (0.4 + 0.8 * gu.wind2.x), 0.0, 1.0) * min(strength * 2.2, 1.0);
    return w;
}
