// Shared by the rock drape passes (ADR-015): uniforms, tile layout, hashing.

struct RockUniforms {
    grid: vec4<f32>,      // terrain grid: origin x, origin z, cell (m), samples per side
    rgrid: vec4<f32>,     // rock zone: origin x, origin z, vertex spacing (m), vertices per tile side
    shape: vec4<f32>,     // thickness min, thickness max, crack depth, rim width (m)
    cells: vec4<f32>,     // horizontal rock size, vertical rock size, warp amount (m), lump (m)
    misc: vec4<f32>,      // path sink, shore dip, sink outside rock, seed
    color: vec4<f32>,     // rock sRGB, per-rock jitter
    dust: vec4<f32>,      // dust sRGB, amount
    form: vec4<f32>,      // slab tilt, steepen, size jitter, dings (m)
    gap: vec4<f32>,       // joint width min, max (m), edge chip (m), -
};

// Vertices per padded tile side: the tile's vertices plus a one-vertex apron on every side (positions only), so the
// normal pass can take central differences at tile borders.
fn rock_stride() -> u32 {
    return u32(ru.rgrid.w) + 2u;
}

fn hash_u32(v: u32) -> u32 {
    var x = v * 747796405u + 2891336453u;
    let w = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (w >> 22u) ^ w;
}

fn h01(v: u32) -> f32 {
    return f32(v >> 8u) * (1.0 / 16777216.0);
}
