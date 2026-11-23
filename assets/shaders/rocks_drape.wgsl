// Rock surface (ADR-015, revision 3): steep ground becomes one continuous mass of organic rocks.
// One invocation per vertex of a dense grid over the rock zone, allocated in tiles only where the mask has rock
// (one dispatch layer per active tile). Normals and colour are pass 2 (rocks_normals.wgsl). Each vertex sits on the terrain and is pushed
// along the terrain normal by a rock displacement:
//   - rocks = cells of a 3D Voronoi in world space (hashed jittered seeds; wider horizontally than vertically),
//     so a tall cliff gets proportionally more rocks stacked up its face;
//   - positions are domain-warped by noise before the Voronoi lookup, so rock outlines are wavy, not straight;
//   - each rock bulges by a smooth profile of its distance to the cell boundary (F2 - F1), rounding into narrow
//     dark cracks; per-rock thickness and tone vary by seed;
//   - the displacement follows the CPU rock mask with a margin (covers all rock-tinted ground); outside it the
//     surface sinks under the terrain, so rocks never end in missing pieces.
// Output: the engine `Vertex` layout (8 words), drawn indexed by the shadow pass and the rock G-buffer pass.



#import "rocks_common.wgsl"

@group(0) @binding(0) var<uniform> ru: RockUniforms;
@group(0) @binding(1) var t_height: texture_2d<f32>;
@group(0) @binding(2) var t_mask: texture_2d<f32>;
@group(0) @binding(3) var<storage, read_write> out_v: array<u32>;
@group(0) @binding(4) var<storage, read> tiles: array<u32>; // tx | tz << 16
// Rock cover per terrain sample: mm of rock surface above the ground (atomic max over the rock vertices nearest each
// sample). The grass spawn reads it: grass ends exactly where rock stands, not where the mask merely starts (ADR-023).
@group(0) @binding(5) var<storage, read_write> cover: array<atomic<u32>>;
// Drape field per terrain sample: xy = surface warp (ADR-090: the offset (m) to where the drape samples the terrain,
// so steep faces get vertices spread over their real surface), z = relief (ADR-091: the height (m) of the cliff here).
@group(0) @binding(6) var t_warp: texture_2d<f32>;

fn field_at(xz: vec2<f32>) -> vec4<f32> {
    let c = grid_coords(xz);
    let i = vec2<i32>(c.xy);
    let a = textureLoad(t_warp, i, 0);
    let b = textureLoad(t_warp, i + vec2(1, 0), 0);
    let d = textureLoad(t_warp, i + vec2(0, 1), 0);
    let e = textureLoad(t_warp, i + vec2(1, 1), 0);
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
}

fn warp_at(xz: vec2<f32>) -> vec2<f32> {
    return field_at(xz).xy;
}


fn hash3(c: vec3<i32>, salt: u32) -> u32 {
    return hash_u32(u32(c.x) * 73856093u ^ u32(c.y) * 19349663u ^ u32(c.z) * 83492791u ^ salt);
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

// Mask filtered by a separable (1, 2, 1) kernel of bilinear taps 1.25 cells apart: a smooth (B-spline-like) field.
// Bilinear alone kinks at every cell edge, and the rock foot built on it wobbles along the terrain grid.
fn mask_smooth(xz: vec2<f32>) -> vec4<f32> {
    let e = 1.25 * ru.grid.z;
    var acc = vec4(0.0);
    for (var z = -1; z <= 1; z++) {
        for (var x = -1; x <= 1; x++) {
            let w = f32((2 - abs(x)) * (2 - abs(z)));
            acc += w * mask_at(xz + vec2(f32(x), f32(z)) * e);
        }
    }
    return acc / 16.0;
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

struct Cell { edge: f32, id: u32, seed: vec3<f32> };

fn seed_of(g: vec3<i32>, salt: u32) -> vec4<f32> {
    let h = hash3(g, salt);
    let j = vec3(h01(h), h01(hash_u32(h ^ 0x68e31da4u)), h01(hash_u32(h ^ 0xb5297a4du)));
    return vec4(vec3<f32>(g) + 0.1 + 0.8 * j, h01(hash_u32(h ^ 0x1b873593u)));
}

// Anisotropic, additively weighted 3D Voronoi: the nearest seed (id, position in m) and the distance to the nearest
// cell boundary (m). Distances are taken in cell space (where a 3x3x3 search is exact for unweighted cells) and scaled
// back to approximate metres. The boundary distance is measured to the bisector of each neighbour pair (two passes),
// not as F2 - F1: F2 - F1 never exceeds the distance between two seeds, so a pair of close seeds turned the whole
// region between them into a wide joint. A per-seed weight (≤ 0.25 cell) varies rock sizes; it shifts each bisector.
fn voronoi(p: vec3<f32>) -> Cell {
    let scale = vec3(ru.cells.x, ru.cells.y, ru.cells.x);
    let q = p / scale;
    let base = vec3<i32>(floor(q));
    let salt = u32(ru.misc.w);
    let metres = pow(scale.x * scale.y * scale.z, 1.0 / 3.0);
    let wmax = clamp(ru.form.z, 0.0, 1.0) * 0.25;
    var best = 1e9;
    var g1 = base;
    var s1 = vec4(0.0);
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let g = base + vec3(x, y, z);
                let sd = seed_of(g, salt);
                let d = distance(q, sd.xyz) - wmax * sd.w;
                if (d < best) {
                    best = d;
                    g1 = g;
                    s1 = sd;
                }
            }
        }
    }
    var edge = 1e9;
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let g = base + vec3(x, y, z);
                if (all(g == g1)) { continue; }
                let sd = seed_of(g, salt);
                let ab = sd.xyz - s1.xyz;
                let l = length(ab);
                if (l < 1e-5) { continue; }
                let dir = ab / l;
                let e = dot(0.5 * (s1.xyz + sd.xyz) - q, dir) + 0.5 * wmax * (s1.w - sd.w);
                edge = min(edge, e);
            }
        }
    }
    var c: Cell;
    c.edge = edge * metres;
    c.id = hash3(g1, salt);
    c.seed = s1.xyz * scale;
    return c;
}

// Polynomial smooth minimum (softened break between a slab face and its chamfer).
/// Height of a rock's lip over the ground where it ends at the top of a face (m).
const ROCK_LIP: f32 = 0.07;
/// Cliff height (m) at which rocks have the look's thickness; thickness scales linearly with the height ...
const RELIEF_REF: f32 = 10.0;
/// ... between these multiples.
const RELIEF_MIN: f32 = 0.5;
const RELIEF_MAX: f32 = 4.0;
/// Height over which a rock face rounds into its top (m).
const ROCK_ROUND: f32 = 1.5;

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

struct RockPoint { pos: vec3<f32>, id: u32, profile: f32, rock: f32, crack: f32 };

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
    let whole = mask_at(a_xz).x * smoothstep(0.0, 0.15, m.x);
    // Paths cut rock only where the path itself is (its soft falloff, widened by the mask filter, used to sink
    // rocks well beyond the trodden strip and leave dark holes beside it).
    let path = smoothstep(0.35, 0.75, m.y);
    let rock = smoothstep(0.08, 0.35, max(m.x, whole)) * (1.0 - path);
    // Slab plane.
    let horiz = vec3(na.x, 0.0, na.z);
    var face = na + horiz * ru.form.y;
    let tj = vec3(h01(hash_u32(c.id ^ 0x85ebca6bu)), h01(hash_u32(c.id ^ 0xc2b2ae35u)), h01(hash_u32(c.id ^ 0x27d4eb2fu)));
    face = normalize(face + (tj - 0.5) * 2.0 * ru.form.x);
    // How far rocks stand out is proportional to the height of the cliff they clad (ADR-091; was steepness, ADR-089
    // am. 4): × relief / RELIEF_REF, clamped. A low bank gets thin slabs, a tall cliff big proud rocks; joints are real
    // grooves that catch shadow (no painted joint darkness).
    // Worn smooth behind and beside a waterfall (ADR-092, field.w): the thinnest slabs, so the fall clears them.
    let fld = field_at(xz);
    let steep = mix(clamp(fld.z / RELIEF_REF, RELIEF_MIN, RELIEF_MAX), RELIEF_MIN, clamp(fld.w, 0.0, 1.0));
    let thick = mix(ru.shape.x, ru.shape.y, r) * steep;
    let plane = dot(a + na * thick - p, face) / max(dot(n, face), 0.35);
    // Kept between a floor (never dips under the ground: no holes) and a cap (no fins where the hill flattens).
    let top = clamp(plane + ru.cells.w * vnoise3(p * 0.6, 51u), 0.4 * ru.shape.x * steep, 1.4 * ru.shape.y * steep);
    // Chamfer: distance to the rock boundary minus half the joint. On steep ground one grid
    // step spans 1/n.y metres of surface: the chamfer never gets narrower than ~5 samples (no stair-step rims).
    let rim = 0.5 * max(ru.shape.w, 8.0 * ru.rgrid.z / max(n.y, 0.15));
    let cleft = max(vnoise3(p * 0.12, 61u), 0.0);
    let gap = mix(ru.gap.x, ru.gap.y, cleft * cleft);
    // Chipped outlines: the boundary distance wobbles at two scales, so edges are irregular rather than smooth curves.
    let chip = ru.gap.z * (0.65 * vnoise3(p * 0.9, 71u) + 0.35 * vnoise3(p * 1.6, 73u));
    let edge = c.edge - 0.5 * gap + chip;
    // The V at the bottom of a joint is rounded over ~3 samples (a sharp kink between grid samples zigzags: beads
    // along joints): smooth max(edge, 0).
    let kv = 3.0 * ru.rgrid.z / max(n.y, 0.15);
    let e_pos = 0.5 * (edge + sqrt(edge * edge + kv * kv)) - 0.5 * kv;
    let chamfer = -ru.shape.z + max(e_pos, 0.0) / rim * (ru.shape.y * steep + ru.shape.z);
    // Dings on the faces: dents and bumps at two scales plus sharp fracture creases (ridged noise), fading out
    // toward the chamfer so they never cut through a joint.
    let dent = 0.6 * vnoise3(p * 0.8, 81u) + 0.4 * vnoise3(p * 1.9, 83u);
    let crease = pow(1.0 - abs(vnoise3(p * 0.45, 87u)), 8.0);
    let ding = ru.form.w * (dent - 1.2 * crease) * smoothstep(0.0, rim, edge);
    // Water-worn rock (ADR-092) is smooth and never dips under the ground: thin slabs with full dents and joints let
    // the bare terrain show through in patches beside the falls.
    let worn = clamp(fld.w, 0.0, 1.0);
    let disp_rock = mix(smin(top + ding, chamfer, 0.04), max(smin(top + ding * 0.3, chamfer, 0.04), 0.05), worn);
    // The highest ground just uphill (within 2.5 m): the top of whatever this rock clads.
    var ceil_h = h;
    for (var k = 0; k < 8; k++) {
        let a = f32(k) * 0.7853982;
        let d = vec2(cos(a), sin(a));
        ceil_h = max(ceil_h, max(height_at(xz + d * 1.0), height_at(xz + d * 2.5)));
    }
    // Bullnose (ADR-090 am. 1): over the last ROCK_ROUND metres below a top the rock thins on a quarter circle, so a
    // face rounds back into its rim. At full thickness it jutted out as a shelf whose sharp front edge ran across the
    // face, where the grid's rows are coarsest: saw teeth however the edge was smoothed.
    let tb = clamp((ceil_h - h) / ROCK_ROUND, 0.0, 1.0);
    let bull = sqrt(tb * (2.0 - tb));
    var disp = mix(-ru.misc.z, disp_rock * bull, rock) - ru.misc.y * m.z - ru.misc.x * path;
    // Lip (ADR-089 am. 6): at the top of a rock face, where the rock thins out onto gentle ground, it ends as a slab
    // standing ROCK_LIP above the ground with a short steep edge, out to where the rock zone ends (the grass rule clears
    // that far). Sinking it under the ground there left a band of bare ground and a jagged grazing intersection.
    // Only at tops (ground uphill within 0.5 m): at a cliff's foot rocks keep diving into the ground.
    let at_top = 1.0 - smoothstep(0.3, 0.6, ceil_h - h);
    let lip_w = smoothstep(0.0, 0.05, max(m.x, whole)) * (1.0 - path) * (1.0 - smoothstep(0.0, 0.1, m.w)) * at_top;
    disp = max(disp, mix(-ru.misc.z, ROCK_LIP, lip_w));
    var rp: RockPoint;
    // Displaced along a smoothed normal (ADR-090 am. 1): at a convex rim the terrain normal swings from horizontal to
    // vertical within half a metre, and up to ~2 m of displacement fanned neighbouring vertices metres apart around the
    // corner — the crease between a rim's top and its face came out as saw teeth. Averaged over ~1.5 m, the swing is
    // spread over many samples.
    var ns = vec3(0.0);
    for (var k = 0; k < 9; k++) {
        let o = vec2(f32(k % 3) - 1.0, f32(k / 3) - 1.0) * 0.75;
        ns += terrain_normal(xz + o);
    }
    rp.pos = p + normalize(ns) * disp;
    // Meet the top surface smoothly (ADR-089 am. 5): the rock never rises above that ground plus the lip, eased in by
    // a smooth minimum. At a plateau's rim the rocks roll over into the lip instead of sticking up past the top;
    // lower on a face the ground uphill is far above, so nothing changes.
    rp.pos.y = smin(rp.pos.y, ceil_h + ROCK_LIP, 0.4);
    rp.id = c.id;
    rp.profile = clamp(edge / rim, 0.0, 1.0);
    // Crack shading band (ADR-089): a narrow strip in metres (never narrower than two samples along the surface),
    // not the whole chamfer. Measured over the chamfer it smeared a wide dark band along every joint — worst on steep
    // faces, where the chamfer widens to metres — and where two rocks merge it drew a dark line on a smooth surface.
    rp.crack = smoothstep(0.0, max(0.22, 2.0 * ru.rgrid.z / max(n.y, 0.15)), edge);
    rp.rock = rock;
    return rp;
}

// Pass 1 of 2: positions over the padded tile (apron included), plus the rock id and crack profile for pass 2.
// Layout per vertex (8 words, the engine `Vertex`): pos.xyz | id, profile, crack (overwritten by pass 2) | -.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let st = rock_stride();
    if (gid.x >= st || gid.y >= st) { return; }
    let t = tiles[gid.z];
    let tile = vec2<i32>(i32(t & 0xffffu), i32(t >> 16u));
    let tq = i32(ru.rgrid.w) - 1;
    let local = vec2<i32>(gid.xy) - 1;
    let xu = ru.rgrid.xy + vec2<f32>(tile * tq + local) * ru.rgrid.z;
    let c = rock_point(xu + warp_at(xu));
    // Height of the rock surface over the terrain where the surface actually lands (displacement follows the
    // terrain normal, so on slopes it moves outward); sunk rock is negative: no cover.
    let lift = c.pos.y - height_at(c.pos.xz);
    let n = u32(ru.grid.w);
    let g = vec2<i32>(round((c.pos.xz - ru.grid.xy) / ru.grid.z));
    if (lift > 0.0 && all(g >= vec2(0)) && all(g < vec2(i32(n))) && arrayLength(&cover) >= n * n) {
        atomicMax(&cover[u32(g.y) * n + u32(g.x)], u32(min(lift, 4.0) * 1000.0));
    }
    let o = ((gid.z * st + gid.y) * st + gid.x) * 8u;
    out_v[o] = bitcast<u32>(c.pos.x);
    out_v[o + 1u] = bitcast<u32>(c.pos.y);
    out_v[o + 2u] = bitcast<u32>(c.pos.z);
    out_v[o + 3u] = c.id;
    out_v[o + 4u] = bitcast<u32>(c.profile);
    out_v[o + 5u] = bitcast<u32>(c.crack);
}
