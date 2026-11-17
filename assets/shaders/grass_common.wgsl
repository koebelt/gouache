// Shared by the grass passes (ADR-017): uniforms, blade record, hashing.

struct GrassUniforms {
    grid: vec4<f32>,    // terrain grid: origin x, origin z, cell (m), samples per side
    area: vec4<f32>,    // spawn area: centre x, centre z, radius (m), cell spacing (m)
    shape: vec4<f32>,   // blade height min, max (m), width (m), lean
    look: vec4<f32>,    // tip lightening, tip warmth, per-clump jitter, root darkening
    wind: vec4<f32>,    // direction x, direction z, strength, time (s) — shared foliage wind (Look.wind)
    lod: vec4<f32>,     // full-density distance, end distance (m), cells per side, capacity
    flowers: vec4<f32>, // cell spacing (m), drift coverage 0..1, head size (m), capacity
    fsize: vec4<f32>,   // stem height min, max (m), cells per side, -
    wind2: vec4<f32>,   // gustiness 0..1, gust size (m), gust speed (m/s), flutter
    stride: vec4<f32>,  // zoom LOD: x grass cell stride, y flower cell stride (powers of 2), z fade 0..1 of the cells
                        // that the next level drops, w unused
};

// Zoom LOD on a fixed world grid: a level visits every `stride`-th cell, so coarser levels keep exactly the blades
// of finer ones (no reshuffle while zooming); cells dropped by the next level fade out by `fade`.
// Returns a growth factor 0..1: cells kept by the next level are always 1; the others shrink into the ground over a
// window around their own hash threshold instead of popping out (a sparkle while zooming).
fn level_keep(cell: vec2<i32>, stride: i32, fade: f32, h: u32) -> f32 {
    let s2 = stride * 2;
    if (cell.x % s2 == 0 && cell.y % s2 == 0) { return 1.0; }
    let t = g01(ghash(h ^ 0x6d2bu));
    return clamp((1.0 - fade - t * 0.75) / 0.25, 0.0, 1.0);
}

// One blade: base position + height, then yaw, width, packed linear tint (rgba8), seed.
struct Blade {
    pos: vec3<f32>,
    height: f32,
    yaw: f32,
    width: f32,
    tint: u32,
    seed: u32,
};

// One flower: base position + stem height, yaw, head size, species index, seed.
struct Flower {
    pos: vec3<f32>,
    height: f32,
    yaw: f32,
    size: f32,
    species: u32,
    seed: u32,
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
    // Gust intensity 0..1 here and now (grass brightens under gusts: rolling waves read across a field).
    gust: f32,
};

// Wind at world position `xz` for a plant with hash `seed` and stiffness 0..1 (1 = rigid).
// Steady lean + gust fronts that travel downwind (wavy, patchy: a travelling sine pulse broken up by drifting noise)
// + per-plant flutter, stronger inside gusts.
fn wind_at(xz: vec2<f32>, seed: u32, stiffness: f32) -> Wind {
    var w: Wind;
    let dir = vec2(gu.wind.x, gu.wind.y);
    let strength = gu.wind.z;
    let t = gu.wind.w;
    let size = max(gu.wind2.y, 1.0);
    let speed = gu.wind2.z;
    let drift = xz - dir * speed * t;
    let patchy = wnoise2(drift / (size * 1.7), 0x91u);
    let along = dot(xz, dir) / size - speed * t / size + patchy * 1.5;
    let front = pow(0.5 + 0.5 * sin(along * 6.2831853), 3.0);
    let gust = clamp(gu.wind2.x * front * smoothstep(0.25, 0.75, patchy) * 1.6, 0.0, 1.0);
    let phase = f32(seed & 1023u) * 0.37;
    let flutter = gu.wind2.w * (0.3 + gust) * sin(t * (2.6 + g01(seed ^ 0x8u)) + phase);
    let perp = vec2(-dir.y, dir.x);
    let soft = 1.0 - 0.7 * clamp(stiffness, 0.0, 1.0);
    let b = (dir * (0.3 + 1.1 * gust + flutter * 0.4) + perp * flutter * 0.5) * strength * soft;
    w.bend = vec3(b.x, 0.0, b.y);
    w.gust = gust * strength;
    return w;
}

