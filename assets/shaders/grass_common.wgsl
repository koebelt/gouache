// Shared by the grass passes (ADR-017): uniforms, blade record, hashing.

struct GrassUniforms {
    grid: vec4<f32>,    // terrain grid: origin x, origin z, cell (m), samples per side
    area: vec4<f32>,    // spawn area: centre x, centre z, radius (m), cell spacing (m)
    shape: vec4<f32>,   // blade height min, max (m), width (m), lean
    look: vec4<f32>,    // tip lightening, tip warmth, per-clump jitter, root darkening
    wind: vec4<f32>,    // direction x, direction z, strength, time (s)
    lod: vec4<f32>,     // full-density distance, end distance (m), cells per side, capacity
    flowers: vec4<f32>, // cell spacing (m), drift coverage 0..1, head size (m), capacity
    fsize: vec4<f32>,   // stem height min, max (m), cells per side, -
};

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
