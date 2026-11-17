// Rock drape (ROCKS_ON_SLOPES.md §5, ADR-015): one invocation per triangle of the flat Voronoi rock layer.
// Culls triangles without rock (writes them degenerate), places the rest on the heightfield, extrudes top vertices
// along the terrain normal by a per-cell amount x rock strength, pulls border-ring vertices in/down, lets paths win
// and dips shore rock, adds lumps on non-corner vertices, rebuilds face normals and encodes rim edges for the
// material. Output: the engine `Vertex` layout (8 words), drawn by the shadow pass and the rock G-buffer pass.

struct RockUniforms {
    grid: vec4<f32>,      // origin x, origin z, cell (m), samples per side
    slab: vec4<f32>,      // slab min, slab max, ring pull, keep
    crack: vec4<f32>,     // crack min, crack max, bias at no rock, bias at full rock
    misc: vec4<f32>,      // path sink, shore dip, lump, seed
    color: vec4<f32>,     // rock sRGB, per-cell jitter
    dust: vec4<f32>,      // dust sRGB, amount
    shape: vec4<f32>,     // corner fillet (m), rim height (dome), ring fraction, -
    counts: vec4<u32>,    // triangle count
};

struct RockVertex { xz: vec2<f32>, dir: vec2<f32>, cell: u32, flags: u32 };
struct RockTri { n0: u32, n1: u32, n2: u32, flags: u32 };

@group(0) @binding(0) var<uniform> ru: RockUniforms;
@group(0) @binding(1) var<storage, read> verts: array<RockVertex>;
@group(0) @binding(2) var<storage, read> tris: array<RockTri>;
@group(0) @binding(3) var t_height: texture_2d<f32>;
@group(0) @binding(4) var t_mask: texture_2d<f32>;
@group(0) @binding(5) var<storage, read_write> out_v: array<u32>;
// Per cell: x = rock amount at the centroid, y = kept (CPU-selected, ADR-015), zw = centroid xz.
@group(0) @binding(6) var<storage, read> cells: array<vec4<f32>>;

const V_RING: u32 = 1u;
const V_CORNER: u32 = 2u;
const V_MID: u32 = 4u;
const V_CENTER: u32 = 8u;
const T_TOP: u32 = 1u;
const NO_NEIGHBOUR: u32 = 0xffffffffu;

fn hash_u32(v: u32) -> u32 {
    var x = v * 747796405u + 2891336453u;
    let w = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
    return (w >> 22u) ^ w;
}

fn hash01(v: u32) -> f32 {
    return f32(hash_u32(v) >> 8u) * (1.0 / 16777216.0);
}

// Bilinear fetch of a grid texture at world xz (clamped to the field).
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
    return mix(mix(a, b, c.z), mix(d, e, c.z), c.w);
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

fn terrain_normal(xz: vec2<f32>) -> vec3<f32> {
    let e = ru.grid.z;
    let dx = height_at(xz + vec2(e, 0.0)) - height_at(xz - vec2(e, 0.0));
    let dz = height_at(xz + vec2(0.0, e)) - height_at(xz - vec2(0.0, e));
    return normalize(vec3(-dx, 2.0 * e, -dz));
}

// Smooth value noise for lumps.
fn vnoise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let ix = vec2<i32>(i);
    let s = u32(ru.misc.w);
    let a = hash01(u32(ix.x) * 73856093u ^ u32(ix.y) * 19349663u ^ s);
    let b = hash01(u32(ix.x + 1) * 73856093u ^ u32(ix.y) * 19349663u ^ s);
    let c = hash01(u32(ix.x) * 73856093u ^ u32(ix.y + 1) * 19349663u ^ s);
    let d = hash01(u32(ix.x + 1) * 73856093u ^ u32(ix.y + 1) * 19349663u ^ s);
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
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

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let t = gid.x;
    if (t >= ru.counts.x) { return; }
    let tri = tris[t];
    var pos: array<vec3<f32>, 3>;
    var tn = vec3(0.0);
    let cw = cells[verts[t * 3u].cell];
    // Draping a flat XZ layer on a steep slope stretches each cell along the fall line by 1/cos(slope): compress the
    // cell toward its centroid along the gradient by cos(slope) so slabs keep their proportions on the hill.
    let c = cw.zw;
    let e = ru.grid.z;
    let grad = vec2(height_at(c + vec2(e, 0.0)) - height_at(c - vec2(e, 0.0)),
                    height_at(c + vec2(0.0, e)) - height_at(c - vec2(0.0, e))) / (2.0 * e);
    let gl = length(grad);
    let gdir = select(vec2(1.0, 0.0), grad / max(gl, 1e-6), gl > 1e-4);
    // Disabled (0): steep ground is one rock mass; slabs elongated down the face are the intended look (TG close-up).
    let squash = (inverseSqrt(1.0 + gl * gl) - 1.0) * 0.0;
    // One strength per cell: slabs rise as units (no torn edges); only paths act per vertex. A kept cell is a stone,
    // so it never drops below a visible strength (weak-mask cells, e.g. on banks, would otherwise sink underground).
    let cell_rock = mix(0.6, 1.0, clamp(cw.x, 0.0, 1.0));
    for (var i = 0u; i < 3u; i++) {
        let v = verts[t * 3u + i];
        let r = hash01(v.cell * 2654435761u ^ u32(ru.misc.w));
        let r2 = hash01(v.cell * 40503u + 977u);
        // Cracks: each cell shrinks toward its centroid; corners round off (fillet) so cells read as stones.
        let rel = v.xz - c;
        var xz = c + rel + gdir * dot(rel, gdir) * squash;
        xz += v.dir * mix(ru.crack.x, ru.crack.y, r);
        // Fillet: never further than ~half the ring width (beyond that, ring triangles fold into dark slivers).
        if ((v.flags & V_CORNER) != 0u) { xz += v.dir * min(ru.shape.x, 0.45 * ru.shape.z * length(rel)); }
        let m = mask_at(xz);
        // Taper by the mask at this vertex: where a boundary cell runs onto gentle ground its edge sinks into the
        // ground instead of flaring out like a petal (TG close-up: base slabs dive into the grass).
        let taper = smoothstep(0.05, 0.55, m.x + m.z);
        let rock = cell_rock * taper * (1.0 - clamp(m.y, 0.0, 1.0));
        let n = terrain_normal(xz);
        tn += n;
        var p = vec3(xz.x, height_at(xz), xz.y);
        // Vertical bias: rock rises a little; paths always win; shore rock dips toward the waterline.
        p.y += mix(ru.crack.z, ru.crack.w, rock) - ru.misc.y * m.z - ru.misc.x * m.y;
        // Dome profile along the terrain normal: apex, mid ring, rim (top) and the border ring pulled in/down.
        let ring = (v.flags & V_RING) != 0u;
        var profile = ru.shape.y;
        if ((v.flags & V_MID) != 0u) { profile = mix(ru.shape.y, 1.0, 0.75); }
        if ((v.flags & V_CENTER) != 0u) { profile = 1.0; }
        let push = select(mix(ru.slab.x, ru.slab.y, r2) * profile, -ru.slab.z, ring);
        p += n * push * rock;
        if ((v.flags & V_CORNER) == 0u) {
            // Large, low-frequency lumps: slab faces break into a few big planar facets.
            p += n * ru.misc.z * rock * (vnoise2(xz * 0.65) - 0.5) * 2.0;
        }
        pos[i] = p;
    }
    let amount = select(0.0, 1.0, cw.y > 0.5);
    let base = t * 3u;
    if (amount < ru.slab.w) {
        // Culled: degenerate triangle (no fragments, no NaNs).
        for (var i = 0u; i < 3u; i++) {
            write_vertex(base + i, pos[0], vec3(0.0, 1.0, 0.0), vec4(0.0), vec4(0.0));
        }
        return;
    }
    // Face normal, oriented to the terrain side; fix winding so back-face culling keeps the outside.
    var fnrm = cross(pos[1] - pos[0], pos[2] - pos[0]);
    let flen = length(fnrm);
    fnrm = select(normalize(tn), fnrm / max(flen, 1e-12), flen > 1e-10);
    var order = array<u32, 3>(0u, 1u, 2u);
    if (dot(fnrm, tn) < 0.0) {
        fnrm = -fnrm;
        order = array<u32, 3>(0u, 2u, 1u);
    }
    // Top faces shade with a normal leaning to the terrain (soft domes); facet breaks stay at the rims.
    var snrm = fnrm;
    // Mostly faceted: chunky plates read through their facets (TG close-up); a slight lean softens noise.
    if ((tri.flags & T_TOP) != 0u) { snrm = normalize(mix(fnrm, normalize(tn), 0.15)); }
    // Rim edges: top meets border ring across the edge (slab outline). Edge e joins vertices e and e+1.
    let top = (tri.flags & T_TOP) != 0u;
    let nb = array<u32, 3>(tri.n0, tri.n1, tri.n2);
    var rim_orig = array<bool, 3>(false, false, false);
    for (var e = 0u; e < 3u; e++) {
        if (nb[e] != NO_NEIGHBOUR) {
            rim_orig[e] = ((tris[nb[e]].flags & T_TOP) != 0u) != top;
        }
    }
    // Map original edges to output edges after a possible swap: output edge j joins order[j], order[j+1].
    var bits = 0u;
    for (var j = 0u; j < 3u; j++) {
        let a = order[j];
        let b = order[(j + 1u) % 3u];
        var e = 0u;
        if ((a == 1u && b == 2u) || (a == 2u && b == 1u)) { e = 1u; }
        if ((a == 2u && b == 0u) || (a == 0u && b == 2u)) { e = 2u; }
        if (rim_orig[e]) { bits |= 1u << j; }
    }
    // Per-cell albedo (sRGB) with brightness/hue jitter; dust on upward faces; ring bottoms darker (AO).
    let cell = verts[base].cell;
    let j1 = hash01(cell * 9781u + 17u) - 0.5;
    let j2 = hash01(cell * 6271u + 3u) - 0.5;
    var albedo = ru.color.rgb * (1.0 + j1 * 2.0 * ru.color.w) + vec3(j2, j2 * 0.4, -j2) * ru.color.w * 0.35;
    albedo = mix(albedo, ru.dust.rgb, smoothstep(0.72, 0.95, fnrm.y) * ru.dust.w);
    albedo = clamp(albedo, vec3(0.02), vec3(0.98));
    for (var j = 0u; j < 3u; j++) {
        let i = order[j];
        let ring = (verts[base + i].flags & V_RING) != 0u;
        let ao = select(1.0, 0.72, ring);
        let bary = vec2(select(0.0, 1.0, j == 0u), select(0.0, 1.0, j == 1u));
        let params = vec4(bary, f32(bits * 36u) / 255.0, select(0.0, 1.0, top));
        write_vertex(base + j, pos[i], snrm, vec4(albedo, ao), params);
    }
}
