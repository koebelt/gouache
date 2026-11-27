// Instanced wall bricks (G7, ADR-097 am. 16; clean room BRICK_SHAPE §2-5): every brick is drawn from one shared
// library of hand-cut blocks (`gouache_buildings::brick_wall::block_library`), one instance per brick
// (`BrickInstance`). Each vertex rebuilds its whole triangle as `brick_mesh` does on the CPU: corner nudges, wedge,
// shear, arch clip; the flat facet normal (leaning into the joints), the bulge, the mottling and the baked
// darkening. Drawn indirectly from the cull pass (bricks_cull.wgsl): near bricks as the hand-cut block
// (vertex count BLOCK_TRIS * 3) from the front of `list`, far bricks as a plain box (BOX_TRIS * 3) from its back.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;

struct BlockTri {
    k: array<vec4<f32>, 3>,
    d: array<vec4<f32>, 3>,
    dir: vec4<f32>,
};
@group(0) @binding(1) var<storage, read> block: array<BlockTri>;
// INSTANCE_ROWS rows per brick; see `BrickInstance`.
@group(0) @binding(2) var<storage, read> bricks: array<array<vec4<f32>, 22>>;
// Visible bricks (bricks_cull.wgsl), two halves: [near (front), far (back)], then for a sun cascade the regular
// near bricks drawn indexed: [unmirrored (front), mirrored (back)].
@group(0) @binding(3) var<storage, read> list: array<u32>;
// The indexed block (ADR-098, `brick_wall::indexed_block`): per variant and corner slot, [k + mortar flag, d].
@group(0) @binding(4) var<storage, read> corners: array<array<vec4<f32>, 2>>;

const BLOCK_VARIANTS: u32 = 32u;
const BLOCK_TRIS: u32 = 164u;
const BLOCK_SLOTS: u32 = 104u;
// The far box after the variants.
const BOX_BASE: u32 = BLOCK_VARIANTS * BLOCK_TRIS;
const MORTAR_COLOR: vec3<f32> = vec3(0.66, 0.52, 0.44);

// ---- Exact ports of gouache_math::rng::{hash_u32, hash2, hash3} and gouache_procgen::noise::{gradient2, fbm2} ----

fn rs_hash(v: u32) -> u32 {
    var x = v;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    x ^= x >> 16u;
    return x;
}

// hash3(a, b, c) = H(a ^ (H(b ^ H(c + K1)) + K2)): `hc` = H(c + K1) and `hb` = H(b ^ hc) + K2 are shared by the
// lattice corners of one gradient2 evaluation.
fn rs_hash3_tail(a: i32, hb: u32) -> u32 {
    return rs_hash(bitcast<u32>(a) ^ hb);
}

var<private> GRAD: array<vec2<f32>, 16> = array<vec2<f32>, 16>(
    vec2(1.0, 0.0), vec2(0.92388, 0.38268), vec2(0.70710677, 0.70710677), vec2(0.38268, 0.92388),
    vec2(0.0, 1.0), vec2(-0.38268, 0.92388), vec2(-0.70710677, 0.70710677), vec2(-0.92388, 0.38268),
    vec2(-1.0, 0.0), vec2(-0.92388, -0.38268), vec2(-0.70710677, -0.70710677), vec2(-0.38268, -0.92388),
    vec2(0.0, -1.0), vec2(0.38268, -0.92388), vec2(0.70710677, -0.70710677), vec2(0.92388, -0.38268),
);

fn quintic(t: f32) -> f32 {
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}

fn gdot(ix: i32, hb: u32, o: vec2<f32>, t: vec2<f32>) -> f32 {
    return dot(GRAD[rs_hash3_tail(ix, hb) & 15u], t - o);
}

// gradient2(x, z, seed); `hc` = H(seed + K1).
fn gradient2(x: f32, z: f32, hc: u32) -> f32 {
    let f = floor(vec2(x, z));
    let i = vec2<i32>(f);
    let t = vec2(x, z) - f;
    let u = quintic(t.x);
    let v = quintic(t.y);
    let hb0 = rs_hash(bitcast<u32>(i.y) ^ hc) + 0x85ebca6bu;
    let hb1 = rs_hash(bitcast<u32>(i.y + 1) ^ hc) + 0x85ebca6bu;
    let d00 = gdot(i.x, hb0, vec2(0.0, 0.0), t);
    let a = d00 + (gdot(i.x + 1, hb0, vec2(1.0, 0.0), t) - d00) * u;
    let d01 = gdot(i.x, hb1, vec2(0.0, 1.0), t);
    let b = d01 + (gdot(i.x + 1, hb1, vec2(1.0, 1.0), t) - d01) * u;
    return a + (b - a) * v;
}

// fbm2(x, z, seed, 2 octaves, lacunarity 2.2, gain 0.5): the brick mottling.
fn mottle(x: f32, z: f32, seed: u32) -> f32 {
    var f = 1.0;
    var a = 1.0;
    var sum = 0.0;
    var norm = 0.0;
    for (var o = 0u; o < 2u; o++) {
        let rx = x * f + z * f * 0.13;
        let rz = z * f - x * f * 0.13;
        sum += a * gradient2(rx + f32(o) * 17.3, rz - f32(o) * 9.1, rs_hash(seed + o + 0x9e3779b9u));
        norm += a;
        f *= 2.2;
        a *= 0.5;
    }
    return sum / norm;
}

// ---- The brick ----

fn qrot(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// Trilinear blend of eight corner values (corner c: x = bit 0, y = bit 1, z = bit 2) at f in [0, 1]^3.
fn tri8(c: array<vec3<f32>, 8>, f: vec3<f32>) -> vec3<f32> {
    let z0 = mix(mix(c[0], c[1], f.x), mix(c[2], c[3], f.x), f.y);
    let z1 = mix(mix(c[4], c[5], f.x), mix(c[6], c[7], f.x), f.y);
    return mix(z0, z1, f.z);
}

struct Brick {
    center: vec3<f32>,
    grow: f32,
    rot: vec4<f32>,
    half: vec3<f32>,
    taper: f32,
    shear: vec2<f32>,
    ground: f32,
    seam_top: f32,
    color: vec3<f32>,
    seed: u32,
    arch: vec4<f32>,
    arch_mid: f32,
    flags: u32,
    mortar_shade: f32,
    cut: f32,
    mortar_off: vec3<f32>,
    mortar_half: vec3<f32>,
    bulge: array<vec3<f32>, 8>,
    pivot: vec3<f32>,
    nudge: array<vec3<f32>, 8>,
};

// Eight vec3 packed in six vec4.
fn unpack8(a: vec4<f32>, b: vec4<f32>, c: vec4<f32>, d: vec4<f32>, e: vec4<f32>, f: vec4<f32>) -> array<vec3<f32>, 8> {
    return array<vec3<f32>, 8>(
        a.xyz, vec3(a.w, b.xy), vec3(b.zw, c.x), c.yzw, d.xyz, vec3(d.w, e.xy), vec3(e.zw, f.x), f.yzw,
    );
}

fn load_brick(i: u32) -> Brick {
    let r = bricks[i];
    var b: Brick;
    b.center = r[0].xyz;
    b.grow = r[0].w;
    b.rot = r[1];
    b.half = r[2].xyz;
    b.taper = r[2].w;
    b.shear = r[3].xy;
    b.ground = r[3].z;
    b.seam_top = r[3].w;
    b.color = r[4].xyz;
    b.seed = bitcast<u32>(r[4].w);
    b.arch = r[5];
    b.arch_mid = r[6].x;
    b.flags = bitcast<u32>(r[6].y);
    b.mortar_shade = r[6].z;
    b.cut = r[6].w;
    b.mortar_off = r[7].xyz;
    b.mortar_half = r[8].xyz;
    b.bulge = unpack8(r[9], r[10], r[11], r[12], r[13], r[14]);
    b.pivot = r[15].xyz;
    // Corner nudges (BlockShape::corner_nudges): a hand-made block, not a machined one.
    b.nudge = unpack8(r[16], r[17], r[18], r[19], r[20], r[21]);
    return b;
}

// A block point in the brick's frame (`brick_mesh`'s `local`): nudged, wedged, sheared, clipped over an arch.
fn block_local(b: Brick, p: vec3<f32>) -> vec3<f32> {
    let f = clamp(p / b.half * 0.5 + 0.5, vec3(0.0), vec3(1.0));
    var l = p + tri8(b.nudge, f);
    let fy = clamp(l.y / b.half.y * 0.5 + 0.5, 0.0, 1.0);
    l.x *= b.taper + (1.0 - b.taper) * fy;
    l.y += (b.shear.x + (b.shear.y - b.shear.x) * fy) * l.x;
    if ((b.flags & 1u) != 0u) {
        let d = (l.x - b.arch.x) / b.arch.y;
        if (abs(d) < 1.0) {
            let floor_y = b.arch.z + (b.arch.w - b.arch.z) * sqrt(1.0 - d * d) - b.arch_mid;
            l.y = max(l.y, floor_y);
        }
    }
    // A roof tile meeting a hip or valley: its ends cut along lines in its x-z plane (`Brick::trim`).
    if ((b.flags & 16u) != 0u) {
        l.x = min(max(l.x, b.arch.x + b.arch.y * l.z), b.arch.z + b.arch.w * l.z);
    }
    return l;
}

// A mortar box corner in the brick's frame (`mortar_mesh`).
fn mortar_local(b: Brick, k: vec3<f32>) -> vec3<f32> {
    var l = b.mortar_off + k * b.mortar_half;
    let fy = clamp((l.y + b.half.y) / (2.0 * b.half.y), 0.0, 1.0);
    l.y += (b.shear.x + (b.shear.y - b.shear.x) * fy) * l.x;
    return l;
}

struct BrickVertex {
    ok: bool,
    world: vec3<f32>,
    normal: vec3<f32>,
    color: vec4<f32>,
};

// `shade_it`: also the normal and colour (the shadow pass needs the position only).
// Brick `bi`, corner `vid` of its hand-cut block.
fn brick_vertex(bi: u32, vid: u32, shade_it: bool) -> BrickVertex {
    var o: BrickVertex;
    o.ok = false;
    let b = load_brick(bi);
    if (b.grow <= 0.0) {
        return o;
    }
    // Variant and mirroring by seed (the same brick always gets the same block).
    let vh = rs_hash(b.seed ^ 0x7a11u);
    let t = block[(vh % BLOCK_VARIANTS) * BLOCK_TRIS + vid / 3u];
    let m = vec3(
        select(1.0, -1.0, ((vh >> 8u) & 1u) != 0u),
        select(1.0, -1.0, ((vh >> 9u) & 1u) != 0u),
        select(1.0, -1.0, ((vh >> 10u) & 1u) != 0u),
    );
    let is_mortar = t.dir.w > 1.5;
    if (is_mortar && min(b.mortar_half.x, min(b.mortar_half.y, b.mortar_half.z)) <= 0.0) {
        return o;
    }
    var l: array<vec3<f32>, 3>;
    for (var j = 0u; j < 3u; j++) {
        if (is_mortar) {
            l[j] = mortar_local(b, t.k[j].xyz);
        } else {
            l[j] = block_local(b, (t.k[j].xyz * b.half + t.d[j].xyz * b.cut) * m);
        }
    }
    var dir = t.dir.xyz;
    if (!is_mortar) {
        dir *= m;
    }
    var nrm = cross(l[1] - l[0], l[2] - l[0]);
    if (dot(nrm, nrm) < 1e-14) {
        return o;
    }
    // Wound to face outwards: a flipped facet swaps its last two corners.
    let flip = dot(nrm, dir) < 0.0;
    if (flip) {
        nrm = -nrm;
    }
    nrm = normalize(nrm);
    let c = vid % 3u;
    let lp = l[select(c, (3u - c) % 3u, flip)];
    let fb = clamp(lp / b.half * 0.5 + 0.5, vec3(0.0), vec3(1.0));
    let full = b.center + qrot(b.rot, lp) + tri8(b.bulge, fb);
    o.world = b.pivot + (full - b.pivot) * b.grow;
    o.ok = true;
    if (!shade_it) {
        return o;
    }
    let rise = sqrt(clamp((full.y - b.ground) / 0.6, 0.0, 1.0));
    if (is_mortar) {
        o.normal = qrot(b.rot, dir);
        o.color = vec4(MORTAR_COLOR * b.mortar_shade, 0.55 + 0.25 * rise);
    } else {
        // Facets looking into a joint only ever see light from the open wall face: their normal leans to it.
        var shade = nrm;
        if ((shade.x < 0.0 && (b.flags & 2u) == 0u) || (shade.x > 0.0 && (b.flags & 4u) == 0u)) {
            shade.x *= 0.2;
        }
        if (shade.y > 0.0) {
            shade.y *= 1.0 - 0.8 * clamp(b.seam_top / 0.6, 0.0, 1.0);
        }
        let sl = length(shade);
        shade = select(nrm, shade / sl, sl > 1e-6);
        o.normal = qrot(b.rot, shade);
        let face_ao = 1.0 - 0.3 * clamp(max(max(abs(dir.x), -dir.y), dir.y * b.seam_top), 0.0, 1.0);
        let lift = select(1.0, 1.04, t.dir.w > 0.5);
        let mt = mottle(full.x * 1.3 + full.z * 1.1, full.y * 1.7 - full.z * 0.6, b.seed & 0xffffu);
        o.color = vec4(
            clamp(b.color * (1.0 + vec3(0.07, 0.16, 0.24) * mt) * lift, vec3(0.0), vec3(1.0)),
            (0.6 + 0.4 * rise) * face_ao,
        );
    }
    return o;
}

// The far box (BOX_TRIS): the brick's frame, size, wedge, shear and arch clip, flat faces; no corner nudges or
// bulge (a few centimetres, under a pixel this far). Reads 7 of the brick's rows.
fn box_vertex(bi: u32, vid: u32, shade_it: bool) -> BrickVertex {
    var o: BrickVertex;
    o.ok = false;
    let r0 = bricks[bi][0];
    let grow = r0.w;
    if (grow <= 0.0) {
        return o;
    }
    let rot = bricks[bi][1];
    let r2 = bricks[bi][2];
    let r3 = bricks[bi][3];
    let r6 = bricks[bi][6];
    let half = r2.xyz;
    let flags = bitcast<u32>(r6.y);
    let t = block[BOX_BASE + vid / 3u];
    var l: array<vec3<f32>, 3>;
    for (var j = 0u; j < 3u; j++) {
        var q = t.k[j].xyz * half;
        let fy = clamp(q.y / half.y * 0.5 + 0.5, 0.0, 1.0);
        q.x *= r2.w + (1.0 - r2.w) * fy;
        q.y += (r3.x + (r3.y - r3.x) * fy) * q.x;
        if ((flags & 1u) != 0u) {
            let a = bricks[bi][5];
            let d = (q.x - a.x) / a.y;
            if (abs(d) < 1.0) {
                q.y = max(q.y, a.z + (a.w - a.z) * sqrt(1.0 - d * d) - r6.x);
            }
        }
        if ((flags & 16u) != 0u) {
            let a = bricks[bi][5];
            q.x = min(max(q.x, a.x + a.y * q.z), a.z + a.w * q.z);
        }
        l[j] = q;
    }
    var nrm = cross(l[1] - l[0], l[2] - l[0]);
    if (dot(nrm, nrm) < 1e-14) {
        return o;
    }
    let dir = t.dir.xyz;
    let flip = dot(nrm, dir) < 0.0;
    let c = vid % 3u;
    let lp = l[select(c, (3u - c) % 3u, flip)];
    // Grows about the middle of its bottom face.
    let foot = vec3(0.0, -half.y, 0.0);
    o.world = r0.xyz + qrot(rot, foot + (lp - foot) * grow);
    o.ok = true;
    if (!shade_it) {
        return o;
    }
    let r4 = bricks[bi][4];
    let ground = r3.z;
    let seam_top = r3.w;
    // The block's shading at its face centres: the face normal leaning into the joints, the baked darkening.
    var shade = dir;
    if ((shade.x < 0.0 && (flags & 2u) == 0u) || (shade.x > 0.0 && (flags & 4u) == 0u)) {
        shade.x *= 0.2;
    }
    if (shade.y > 0.0) {
        shade.y *= 1.0 - 0.8 * clamp(seam_top / 0.6, 0.0, 1.0);
    }
    o.normal = qrot(rot, normalize(shade));
    let face_ao = 1.0 - 0.3 * clamp(max(max(abs(dir.x), -dir.y), dir.y * seam_top), 0.0, 1.0);
    let rise = sqrt(clamp((o.world.y - ground) / 0.6, 0.0, 1.0));
    let mt = mottle(o.world.x * 1.3 + o.world.z * 1.1, o.world.y * 1.7 - o.world.z * 0.6, bitcast<u32>(r4.w) & 0xffffu);
    o.color = vec4(
        clamp(r4.xyz * (1.0 + vec3(0.07, 0.16, 0.24) * mt) * 1.02 /* the block's lifted chamfers, averaged */, vec3(0.0), vec3(1.0)),
        (0.6 + 0.4 * rise) * face_ao,
    );
    return o;
}

// Outside every clip volume: a dropped triangle has all three corners here.
const DROPPED: vec4<f32> = vec4(2.0, 2.0, 2.0, 1.0);

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
};

fn vs_main(bi: u32, vid: u32, far: bool) -> VsOut {
    var v: BrickVertex;
    if (far) {
        v = box_vertex(bi, vid, true);
    } else {
        v = brick_vertex(bi, vid, true);
    }
    var o: VsOut;
    if (!v.ok) {
        o.clip = DROPPED;
        return o;
    }
    var clip = frame.view_proj * vec4(v.world, 1.0);
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.normal = v.normal;
    o.color = v.color;
    return o;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return vs_main(list[iid], vid, false);
}

// Length of one half of `list`.
fn half_list() -> u32 {
    return arrayLength(&list) / 2u;
}

@vertex
fn vs_far(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return vs_main(list[half_list() - 1u - iid], vid, true);
}

struct GOut {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
};

@fragment
fn fs(i: VsOut) -> GOut {
    var o: GOut;
    o.albedo = vec4(srgb_to_linear(i.color.rgb), i.color.a);
    o.normal = gb_pack(normalize(i.normal), 0.0);
    return o;
}

fn shadow_main(bi: u32, vid: u32, far: bool) -> vec4<f32> {
    var v: BrickVertex;
    if (far) {
        v = box_vertex(bi, vid, false);
    } else {
        v = brick_vertex(bi, vid, false);
    }
    if (!v.ok) {
        return DROPPED;
    }
    return frame.sun_view_proj * vec4(v.world, 1.0);
}

@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    return shadow_main(list[iid], vid, false);
}

@vertex
fn vs_shadow_far(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    return shadow_main(list[half_list() - 1u - iid], vid, true);
}

// Indexed shadow block (ADR-098): one invocation per corner slot (the index buffer winds each triangle as
// `brick_vertex` would for a brick without FLAG_IRREGULAR). The same corner arithmetic as `brick_vertex`.
fn slot_shadow(bi: u32, slot: u32) -> vec4<f32> {
    let b = load_brick(bi);
    if (b.grow <= 0.0) {
        return DROPPED;
    }
    let vh = rs_hash(b.seed ^ 0x7a11u);
    let c = corners[(vh % BLOCK_VARIANTS) * BLOCK_SLOTS + slot];
    let m = vec3(
        select(1.0, -1.0, ((vh >> 8u) & 1u) != 0u),
        select(1.0, -1.0, ((vh >> 9u) & 1u) != 0u),
        select(1.0, -1.0, ((vh >> 10u) & 1u) != 0u),
    );
    var lp: vec3<f32>;
    if (c[0].w > 0.5) {
        if (min(b.mortar_half.x, min(b.mortar_half.y, b.mortar_half.z)) <= 0.0) {
            return DROPPED;
        }
        lp = mortar_local(b, c[0].xyz);
    } else {
        lp = block_local(b, (c[0].xyz * b.half + c[1].xyz * b.cut) * m);
    }
    let fb = clamp(lp / b.half * 0.5 + 0.5, vec3(0.0), vec3(1.0));
    let full = b.center + qrot(b.rot, lp) + tri8(b.bulge, fb);
    let world = b.pivot + (full - b.pivot) * b.grow;
    return frame.sun_view_proj * vec4(world, 1.0);
}

@vertex
fn vs_shadow_idx(@builtin(vertex_index) slot: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    return slot_shadow(list[half_list() + iid], slot);
}

@vertex
fn vs_shadow_idx_mirrored(@builtin(vertex_index) slot: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    return slot_shadow(list[arrayLength(&list) - 1u - iid], slot);
}
