// Rock surface (ADR-015, revision 3): steep ground becomes one continuous mass of organic rocks.
// One invocation per vertex of a dense grid over the rock zone, allocated in tiles only where the mask has rock
// (one dispatch layer per active tile). Each vertex sits on the terrain and is pushed
// along the terrain normal by a rock displacement:
//   - rocks = cells of a 3D Voronoi in world space (hashed jittered seeds; wider horizontally than vertically),
//     so a tall cliff gets proportionally more rocks stacked up its face;
//   - positions are domain-warped by noise before the Voronoi lookup, so rock outlines are wavy, not straight;
//   - each rock bulges by a smooth profile of its distance to the cell boundary (F2 - F1), rounding into narrow
//     dark cracks; per-rock thickness and tone vary by seed;
//   - the displacement follows the CPU rock mask with a margin (covers all rock-tinted ground); outside it the
//     surface sinks under the terrain, so rocks never end in missing pieces.
// Normals come from finite differences of the displaced surface (smooth, organic shading).
// Output: the engine `Vertex` layout (8 words), drawn indexed by the shadow pass and the rock G-buffer pass.

struct RockUniforms {
    grid: vec4<f32>,      // terrain grid: origin x, origin z, cell (m), samples per side
    rgrid: vec4<f32>,     // rock zone: origin x, origin z, vertex spacing (m), vertices per tile side
    shape: vec4<f32>,     // thickness min, thickness max, crack depth, rim width (m)
    cells: vec4<f32>,     // horizontal rock size, vertical rock size, warp amount (m), lump (m)
    misc: vec4<f32>,      // path sink, shore dip, sink outside rock, seed
    color: vec4<f32>,     // rock sRGB, per-rock jitter
    dust: vec4<f32>,      // dust sRGB, amount
    form: vec4<f32>,      // slab tilt, steepen, size jitter, -
    gap: vec4<f32>,       // joint width min, max (m), -, -
};

@group(0) @binding(0) var<uniform> ru: RockUniforms;
@group(0) @binding(1) var t_height: texture_2d<f32>;
@group(0) @binding(2) var t_mask: texture_2d<f32>;
@group(0) @binding(3) var<storage, read_write> out_v: array<u32>;
@group(0) @binding(4) var<storage, read> tiles: array<u32>; // tx | tz << 16

fn hash_u32(v: u32) -> u32 {
    var x = v * 747796405u + 2891336453u;
    let w = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (w >> 22u) ^ w;
}

fn hash3(c: vec3<i32>, salt: u32) -> u32 {
    return hash_u32(u32(c.x) * 73856093u ^ u32(c.y) * 19349663u ^ u32(c.z) * 83492791u ^ salt);
}

fn h01(v: u32) -> f32 {
    return f32(v >> 8u) * (1.0 / 16777216.0);
}

fn grid_coords(xz: vec2<f32>) -> vec4<f32> {
    let n = ru.grid.w;
    let g = clamp((xz - ru.grid.xy) / ru.grid.z, vec2(0.0), vec2(n - 1.001));
    return vec4(floor(g), fract(g));
}

fn height_at(xz: vec2<f32>) -> f32 {
    let c = grid_coords(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_height, i, 0).r;
    let b = textureLoad(t_height, i + vec2(1, 0), 0).r;
    let d = textureLoad(t_height, i + vec2(0, 1), 0).r;
    let e = textureLoad(t_height, i + vec2(1, 1), 0).r;
    // Same triangles as the terrain mesh (alternating diagonals), so the rock surface meets the rendered ground
    // exactly where it dives under it (bilinear differs by a per-cell saddle: a zigzag at grazing intersections).
    let fx = c.z;
    let fz = c.w;
    if ((i.x + i.y) % 2 == 0) {
        if (fx + fz <= 1.0) { return a + (b - a) * fx + (d - a) * fz; }
        return e + (d - e) * (1.0 - fx) + (b - e) * (1.0 - fz);
    }
    if (fx >= fz) { return a + (b - a) * fx + (e - b) * fz; }
    return a + (d - a) * fz + (e - d) * fx;
}

fn mask_at(xz: vec2<f32>) -> vec4<f32> {
    let c = grid_coords(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_mask, i, 0);
    let b = textureLoad(t_mask, i + vec2(1, 0), 0);
    let d = textureLoad(t_mask, i + vec2(0, 1), 0);
    let e = textureLoad(t_mask, i + vec2(1, 1), 0);
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
}

// Mask filtered over one cell (four bilinear taps half a cell apart): bilinear alone kinks at every cell edge, and
// the rock edge built on it stair-steps along the terrain grid.
fn mask_smooth(xz: vec2<f32>) -> vec4<f32> {
    let e = 1.25 * ru.grid.z;
    return 0.25 * (mask_at(xz + vec2(-e, -e)) + mask_at(xz + vec2(e, -e)) + mask_at(xz + vec2(-e, e)) + mask_at(xz + vec2(e, e)));
}

// Central-difference normal at a terrain texel.
fn texel_normal(i: vec2<i32>) -> vec3<f32> {
    let hi = i32(ru.grid.w) - 1;
    let l = textureLoad(t_height, clamp(i - vec2(1, 0), vec2(0), vec2(hi)), 0).r;
    let r = textureLoad(t_height, clamp(i + vec2(1, 0), vec2(0), vec2(hi)), 0).r;
    let d = textureLoad(t_height, clamp(i - vec2(0, 1), vec2(0), vec2(hi)), 0).r;
    let u = textureLoad(t_height, clamp(i + vec2(0, 1), vec2(0), vec2(hi)), 0).r;
    return vec3(l - r, 2.0 * ru.grid.z, d - u);
}

// Terrain normal, bilinearly interpolated between texel normals: continuous across cells. (Differencing the
// bilinear height jumps at every cell edge; scaled by the rock displacement that tears steep faces into teeth.)
fn terrain_normal(xz: vec2<f32>) -> vec3<f32> {
    let c = grid_coords(xz);
    let i = vec2<i32>(c.xy);
    let a = texel_normal(i);
    let b = texel_normal(i + vec2(1, 0));
    let d = texel_normal(i + vec2(0, 1));
    let e = texel_normal(i + vec2(1, 1));
    return normalize(mix(mix(a, b, c.z), mix(d, e, c.z), c.w));
}

// Smooth 3D value noise in [-1, 1] (domain warp, lumps).
fn vnoise3(p: vec3<f32>, salt: u32) -> f32 {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let n000 = h01(hash3(i, salt));
    let n100 = h01(hash3(i + vec3(1, 0, 0), salt));
    let n010 = h01(hash3(i + vec3(0, 1, 0), salt));
    let n110 = h01(hash3(i + vec3(1, 1, 0), salt));
    let n001 = h01(hash3(i + vec3(0, 0, 1), salt));
    let n101 = h01(hash3(i + vec3(1, 0, 1), salt));
    let n011 = h01(hash3(i + vec3(0, 1, 1), salt));
    let n111 = h01(hash3(i + vec3(1, 1, 1), salt));
    let x0 = mix(mix(n000, n100, u.x), mix(n010, n110, u.x), u.y);
    let x1 = mix(mix(n001, n101, u.x), mix(n011, n111, u.x), u.y);
    return mix(x0, x1, u.z) * 2.0 - 1.0;
}

struct Cell { f1: f32, f2: f32, id: u32, seed: vec3<f32> };

// Anisotropic, additively weighted 3D Voronoi: F1, F2, the nearest seed id and position (m). Distances are taken in
// cell space (where the 3x3x3 search is exact for unweighted cells) and scaled back to approximate metres; measuring
// in metres would make the true nearest seed of a squashed cell lie outside the search and break F1/F2 continuity.
// A per-seed weight (bounded by `size_jitter`, ≤ 0.25 cell so the search stays valid) varies rock sizes.
fn voronoi(p: vec3<f32>) -> Cell {
    let scale = vec3(ru.cells.x, ru.cells.y, ru.cells.x);
    let q = p / scale;
    let base = vec3<i32>(floor(q));
    let salt = u32(ru.misc.w);
    let metres = pow(scale.x * scale.y * scale.z, 1.0 / 3.0);
    let wmax = clamp(ru.form.z, 0.0, 1.0) * 0.25;
    var c: Cell;
    c.f1 = 1e9;
    c.f2 = 1e9;
    c.id = 0u;
    c.seed = p;
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let g = base + vec3(x, y, z);
                let h = hash3(g, salt);
                let j = vec3(h01(h), h01(hash_u32(h ^ 0x68e31da4u)), h01(hash_u32(h ^ 0xb5297a4du)));
                let sq = vec3<f32>(g) + 0.1 + 0.8 * j;
                let d = (distance(q, sq) - wmax * h01(hash_u32(h ^ 0x1b873593u))) * metres;
                if (d < c.f1) {
                    c.f2 = c.f1;
                    c.f1 = d;
                    c.id = h;
                    c.seed = sq * scale;
                } else if (d < c.f2) {
                    c.f2 = d;
                }
            }
        }
    }
    return c;
}

// Polynomial smooth minimum (softened break between a slab face and its chamfer).
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

struct RockPoint { pos: vec3<f32>, id: u32, profile: f32, rock: f32 };

// The displaced rock surface at terrain position xz. Each rock is a flat slab: a plane through a point `thick` above
// the terrain at the rock's anchor, facing the terrain normal there, tilted per rock and steepened (upper edges
// stand proud as ledges). Its edges chamfer down into a joint of varying width.
fn rock_point(xz: vec2<f32>) -> RockPoint {
    let h = height_at(xz);
    let n = terrain_normal(xz);
    let p = vec3(xz.x, h, xz.y);
    let m = mask_smooth(xz);
    // Domain warp: wavy, organic rock outlines.
    let w = ru.cells.z;
    let warp = vec3(vnoise3(p * 0.35, 11u), vnoise3(p * 0.35, 23u), vnoise3(p * 0.35, 37u)) * w;
    let c = voronoi(p + warp);
    let r = h01(hash_u32(c.id ^ 0x2545f491u));
    // Anchor: the seed slid onto the terrain along the local tangent plane (stays near this rock's face even when the
    // 3D seed is inside the hill), then dropped onto the actual terrain.
    let sd = c.seed - warp - p;
    let a_xz = (p + sd - n * dot(sd, n)).xz;
    let a = vec3(a_xz.x, height_at(a_xz), a_xz.y);
    let na = terrain_normal(a_xz);
    // Whole rocks: a rock is on when its anchor or this point is on rock ground (no slivers cut by the mask edge,
    // every rock-tinted patch still covered).
    // The extension stops where the mask is exactly zero (gentle ground): rocks dive into the ground at the foot
    // instead of spreading thin skirts onto the flat.
    let whole = mask_smooth(a_xz).x * smoothstep(0.0, 0.15, m.x);
    let rock = smoothstep(0.08, 0.35, max(m.x, whole)) * (1.0 - clamp(m.y, 0.0, 1.0));
    // Slab plane.
    let horiz = vec3(na.x, 0.0, na.z);
    var face = na + horiz * ru.form.y;
    let tj = vec3(h01(hash_u32(c.id ^ 0x85ebca6bu)), h01(hash_u32(c.id ^ 0xc2b2ae35u)), h01(hash_u32(c.id ^ 0x27d4eb2fu)));
    face = normalize(face + (tj - 0.5) * 2.0 * ru.form.x);
    let thick = mix(ru.shape.x, ru.shape.y, r);
    let plane = dot(a + na * thick - p, face) / max(dot(n, face), 0.35);
    // Kept between a floor (never dips under the ground: no holes) and a cap (no fins where the hill flattens).
    let top = clamp(plane, 0.4 * ru.shape.x, 1.4 * ru.shape.y) + ru.cells.w * vnoise3(p * 0.6, 51u);
    // Chamfer: distance to the rock boundary (F2 - F1 ~ 2 per metre) minus half the joint. On steep ground one grid
    // step spans 1/n.y metres of surface: the chamfer never gets narrower than ~5 samples (no stair-step rims).
    let rim = 0.5 * max(ru.shape.w, 14.0 * ru.rgrid.z / max(n.y, 0.15));
    let cleft = max(vnoise3(p * 0.12, 61u), 0.0);
    let gap = mix(ru.gap.x, ru.gap.y, cleft * cleft);
    let edge = 0.5 * (c.f2 - c.f1) - 0.5 * gap;
    let chamfer = -ru.shape.z + max(edge, 0.0) / rim * (ru.shape.y + ru.shape.z);
    let disp_rock = smin(top, chamfer, 0.08);
    let disp = mix(-ru.misc.z, disp_rock, rock) - ru.misc.y * m.z - ru.misc.x * m.y;
    var rp: RockPoint;
    rp.pos = p + n * disp;
    rp.id = c.id;
    rp.profile = clamp(edge / rim, 0.0, 1.0);
    rp.rock = rock;
    return rp;
}

fn write_vertex(k: u32, p: vec3<f32>, n: vec3<f32>, color: vec4<f32>, params: vec4<f32>) {
    let o = k * 8u;
    out_v[o] = bitcast<u32>(p.x);
    out_v[o + 1u] = bitcast<u32>(p.y);
    out_v[o + 2u] = bitcast<u32>(p.z);
    out_v[o + 3u] = bitcast<u32>(n.x);
    out_v[o + 4u] = bitcast<u32>(n.y);
    out_v[o + 5u] = bitcast<u32>(n.z);
    out_v[o + 6u] = pack4x8unorm(color);
    out_v[o + 7u] = pack4x8unorm(params);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let tv = u32(ru.rgrid.w);
    if (gid.x >= tv || gid.y >= tv) { return; }
    let t = tiles[gid.z];
    let tile = vec2(t & 0xffffu, t >> 16u);
    let s = ru.rgrid.z;
    let xz = ru.rgrid.xy + vec2<f32>(tile * (tv - 1u) + gid.xy) * s;
    let c = rock_point(xz);
    // Smooth normal from the displaced neighbours (cross order gives +Y on flat ground).
    let px = rock_point(xz + vec2(s, 0.0)).pos;
    let mx = rock_point(xz - vec2(s, 0.0)).pos;
    let pz = rock_point(xz + vec2(0.0, s)).pos;
    let mz = rock_point(xz - vec2(0.0, s)).pos;
    var n = cross(pz - mz, px - mx);
    let ln = length(n);
    n = select(terrain_normal(xz), n / max(ln, 1e-12), ln > 1e-12);
    // Per-rock tone, darker in the cracks (AO), dust on upward faces.
    let j1 = h01(hash_u32(c.id * 9781u + 17u)) - 0.5;
    let j2 = h01(hash_u32(c.id * 6271u + 3u)) - 0.5;
    var albedo = ru.color.rgb * (1.0 + j1 * 2.0 * ru.color.w) + vec3(j2 * 0.6, j2 * 0.5, j2 * 0.2) * ru.color.w;
    albedo = mix(albedo, ru.dust.rgb, smoothstep(0.75, 0.97, n.y) * ru.dust.w);
    albedo = clamp(albedo, vec3(0.02), vec3(0.98));
    let ao = mix(0.45, 1.0, c.profile);
    write_vertex((gid.z * tv + gid.y) * tv + gid.x, c.pos, n, vec4(albedo, ao), vec4(0.0, 0.0, 0.0, 1.0));
}
