// Flowers (G3): a curved stem with a leaf and a head of five petals, 66 vertices per instance (triangle list), drawn
// indirect into the G-buffer. The stem is an S-curved Bézier that leans and bends in the shared wind; the head faces
// along the stem's end (nodding). Colour runs from the species' centre colour to its petal colour. Lavender
// (species 3) is a purple spike: its buds stack along the top of the stem.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var<storage, read> flowers: array<Flower>;

struct VsOut {
    // Invariant: the velocity pass redraws the flowers and depth-tests Equal against this pass (ADR-048).
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
};

// Species (flowers v2, ref 03: broad soft cup-shaped heads in pastel pink, peach, orange, white):
// 0 daisy · 1 buttercup · 2 poppy · 3 lavender spike · 4 wild rose · 5 pink anemone · 6 bluebell (nodding) ·
// 7 orange cup poppy. Ground plants (ADR-027, chosen by rules, not drifts): 8 clover · 9 fern. Linear colours.
const SPECIES: u32 = 10u;

// petal_color: grass_common.wgsl (shared with the far speckles, ADR-029).

fn centre_color(s: u32) -> vec3<f32> {
    switch s {
        case 0u: { return vec3(0.95, 0.66, 0.08); }
        case 1u: { return vec3(0.82, 0.52, 0.05); }
        case 2u: { return vec3(0.06, 0.05, 0.04); }
        case 3u: { return vec3(0.3, 0.2, 0.55); }
        case 4u: { return vec3(0.95, 0.8, 0.25); }
        case 5u: { return vec3(0.98, 0.95, 0.9); }
        case 6u: { return vec3(0.2, 0.2, 0.6); }
        case 8u: { return vec3(0.2, 0.36, 0.1); }
        case 9u: { return vec3(0.07, 0.17, 0.03); }
        default: { return vec3(0.95, 0.3, 0.05); }
    }
}

// Head shape per species: petal count, radius scale (× flower size), cup (lift of the rim along the head normal,
// × radius), petal width (× the even share of the circle; > 1 overlaps), nodding (head turns down: bells), arch
// (a petal rises through its shoulders and falls to its tip: fern fronds).
struct HeadShape {
    petals: u32,
    scale: f32,
    cup: f32,
    width: f32,
    nod: f32,
    arch: f32,
};

fn head_shape(s: u32) -> HeadShape {
    switch s {
        case 0u: { return HeadShape(8u, 1.0, 0.12, 0.85, 0.0, 0.0); }
        case 1u: { return HeadShape(5u, 0.75, 0.55, 1.15, 0.0, 0.0); }
        case 2u: { return HeadShape(4u, 1.45, 0.45, 1.35, 0.0, 0.0); }
        case 3u: { return HeadShape(8u, 0.4, 1.2, 0.6, 0.0, 0.0); }
        case 4u: { return HeadShape(5u, 1.3, 0.3, 1.3, 0.0, 0.0); }
        case 5u: { return HeadShape(6u, 1.2, 0.35, 1.15, 0.0, 0.0); }
        case 6u: { return HeadShape(6u, 0.6, 1.4, 1.1, 1.0, 0.0); }
        case 8u: { return HeadShape(3u, 0.9, 0.1, 1.1, 0.0, 0.0); }
        case 9u: { return HeadShape(7u, 6.5, -0.3, 0.4, 0.0, 0.9); }
        default: { return HeadShape(4u, 1.25, 0.65, 1.3, 0.0, 0.0); }
    }
}

struct FlowerPoint {
    p: vec3<f32>,
    n: vec3<f32>,
    c: vec3<f32>,
};

const STEM_SEGS: u32 = 5u;
const STEM_VERTS: u32 = 30u; // 5 segments × 2 triangles
const LEAF_VERTS: u32 = 12u; // two broad basal leaves × 2 triangles
const HEAD_START: u32 = 42u; // stem + leaves
const PETAL_TRIS: u32 = 4u;  // a rounded fan per petal
const MAX_PETALS: u32 = 8u;
// 42 + 8 petals × 4 triangles × 3 = 138 vertices per flower (FLOWER_VERTS in renderer.rs).

struct Stem {
    p0: vec3<f32>,
    p1: vec3<f32>,
    p2: vec3<f32>,
    p3: vec3<f32>,
};

// The stem is a cubic Bézier: it rises, leans to one side and curls back a little (S-curve), bent further by the wind
// at the top. Flexible: the wind bends the upper stem most.
fn stem_of(f: Flower) -> Stem {
    let lean_dir = vec3(cos(f.yaw), 0.0, sin(f.yaw));
    let lean = mix(0.12, 0.38, g01(f.seed ^ 0x41u));
    let curl = (g01(f.seed ^ 0x42u) - 0.5) * 0.25;
    let side = vec3(-lean_dir.z, 0.0, lean_dir.x);
    let h = f.height;
    let wind = vec3(f.bend.x, 0.0, f.bend.y);
    var st: Stem;
    st.p0 = f.pos;
    st.p1 = f.pos + vec3(0.0, h * 0.4, 0.0) + lean_dir * h * lean * 0.15 + side * h * curl;
    st.p2 = f.pos + vec3(0.0, h * 0.75, 0.0) + lean_dir * h * lean * 0.7 + wind * h * 0.35;
    st.p3 = f.pos + vec3(0.0, h, 0.0) + lean_dir * h * lean + wind * h;
    // Keep the length roughly constant when bent (tops dip instead of stretching).
    let bentness = length((st.p3 - st.p0).xz) / max(h, 1e-3);
    st.p3.y -= h * 0.25 * bentness * bentness;
    st.p2.y -= h * 0.12 * bentness * bentness;
    return st;
}

fn bez(s: Stem, t: f32) -> vec3<f32> {
    let u = 1.0 - t;
    return s.p0 * (u * u * u) + s.p1 * (3.0 * u * u * t) + s.p2 * (3.0 * u * t * t) + s.p3 * (t * t * t);
}

fn bez_tangent(s: Stem, t: f32) -> vec3<f32> {
    let u = 1.0 - t;
    let d = (s.p1 - s.p0) * (3.0 * u * u) + (s.p2 - s.p1) * (6.0 * u * t) + (s.p3 - s.p2) * (3.0 * t * t);
    return normalize(d + vec3(0.0, 1e-5, 0.0));
}

// Orthonormal basis around `n`.
fn head_basis(n: vec3<f32>) -> mat2x3<f32> {
    let a = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0), abs(n.x) > 0.9);
    let b1 = normalize(cross(n, a));
    return mat2x3<f32>(b1, cross(n, b1));
}

// Fern (species 9, ADR-027): 6 fronds from the ground, each an arching spine (rises, curves over, droops at the tip)
// carrying 3 leaflet triangles per side and a tip triangle: a comb outline, the fern's signature. Uses all 138
// vertices of the flower draw (6 × 7 triangles = 126; the rest collapse).
fn fern_point(f: Flower, vid: u32) -> FlowerPoint {
    var o: FlowerPoint;
    let frond = vid / 21u;
    if (frond >= 6u) {
        o.p = vec3(0.0);
        o.n = vec3(0.0, 1.0, 0.0);
        o.c = vec3(0.0);
        return o;
    }
    let tri = (vid % 21u) / 3u;
    let corner = vid % 3u;
    let a = f.yaw + f32(frond) * 1.0471976 + (g01(f.seed ^ (0x90u + frond)) - 0.5) * 0.5;
    let out = vec3(cos(a), 0.0, sin(a));
    let perp = vec3(-out.z, 0.0, out.x);
    let len = f.size * mix(5.5, 7.5, g01(f.seed ^ (0x98u + frond)));
    let rise = mix(0.55, 0.9, g01(f.seed ^ (0xa0u + frond)));
    let wind = vec3(f.bend.x, 0.0, f.bend.y);
    // Spine point at u ∈ [0, 1]: out and up, the top arching over and the tip drooping.
    var u = 0.0;
    var side = 0.0;
    switch tri {
        case 6u: {
            // Tip: a narrow triangle beyond the last leaflet pair.
            u = select(select(0.78, 0.78, corner == 0u), 1.0, corner == 1u);
            side = select(select(0.5, -0.5, corner == 0u), 0.0, corner == 1u);
        }
        default: {
            let seg = tri / 2u;
            let s = select(1.0, -1.0, (tri & 1u) == 1u);
            let u0 = f32(seg) / 3.0 * 0.78;
            let u1 = f32(seg + 1u) / 3.0 * 0.78;
            switch corner {
                case 0u: { u = u0; }
                case 1u: { u = u1; }
                default: { u = mix(u0, u1, 0.75); side = s * 1.6; }
            }
        }
    }
    let spine = f.pos + out * len * u + vec3(0.0, len * rise * sin(3.14159 * u * 0.85) - len * 0.15 * u * u, 0.0)
        + wind * len * u * u;
    // Leaflets shorten toward the tip.
    let w = len * 0.13 * (1.0 - 0.6 * u);
    o.p = spine + perp * side * w;
    o.n = normalize(vec3(0.0, 1.0, 0.0) + out * (u - 0.45) * 1.2);
    let base_c = centre_color(9u);
    o.c = mix(base_c, petal_color(9u), smoothstep(0.0, 0.6, u)) * mix(0.9, 1.1, g01(f.seed ^ 0x9fu));
    return o;
}

fn flower_point(f: Flower, vid: u32, for_shadow: bool) -> FlowerPoint {
    if (f.species == 9u) { return fern_point(f, vid); }
    var o: FlowerPoint;
    let st = stem_of(f);
    // Ribbons face the camera, or the sun when drawn into the shadow map (and are at least 1.5 shadow texels wide).
    var to_cam = normalize(frame.camera_pos.xyz - f.pos);
    var stem_w = 0.0065;
    if (for_shadow) {
        to_cam = frame.sun_dir.xyz;
        stem_w = max(stem_w, 0.75 * frame.shadow.x / 4096.0);
    }
    let green = vec3(0.16, 0.3, 0.08);
    // Stem: a camera-facing ribbon along the curve, tapering.
    if (vid < STEM_VERTS) {
        let seg = vid / 6u;
        let corner = array<vec2<f32>, 6>(vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
                                         vec2(-1.0, 0.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
        let c = corner[vid % 6u];
        let t = (f32(seg) + c.y) / f32(STEM_SEGS);
        let p = bez(st, t);
        let tan = bez_tangent(st, t);
        let side = normalize(cross(tan, to_cam) + vec3(1e-4, 0.0, 0.0));
        o.p = p + side * c.x * stem_w * (1.0 - 0.4 * t);
        o.n = normalize(vec3(0.0, 1.0, 0.0) + cross(side, tan) * 0.3);
        o.c = green * (0.8 + 0.3 * t);
        return o;
    }
    // Two broad basal leaves arching out from the foot of the stem (ovate: a diamond with a raised midrib).
    if (vid < HEAD_START) {
        if (f.species >= 8u) {
            // Clover and ferns have no basal leaves (their heads are the leaves).
            o.p = vec3(0.0);
            o.n = vec3(0.0, 1.0, 0.0);
            o.c = vec3(0.0);
            return o;
        }
        let j = vid - STEM_VERTS;
        let leaf = j / 6u;
        let base = bez(st, 0.03 + 0.05 * f32(leaf));
        let a = f.yaw + 2.0 + f32(leaf) * 2.6 + g01(f.seed ^ (0x62u + leaf)) * 1.2;
        let out = vec3(cos(a), 0.0, sin(a));
        let len = clamp(f.height * 0.32, 0.1, 0.3) * mix(0.8, 1.2, g01(f.seed ^ (0x64u + leaf)));
        let tip = base + out * len + vec3(0.0, len * 0.1, 0.0);
        let mid = base + out * len * 0.45 + vec3(0.0, len * 0.35, 0.0);
        let perp = vec3(-out.z, 0.0, out.x) * len * 0.3;
        let k = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u)[j % 6u];
        switch k {
            case 0u: { o.p = base; }
            case 1u: { o.p = mid - perp; }
            case 2u: { o.p = tip; }
            default: { o.p = mid + perp; }
        }
        o.n = normalize(vec3(0.0, 1.0, 0.0) + out * 0.35);
        o.c = green * mix(1.05, 1.3, g01(f.seed ^ 0x66u));
        return o;
    }
    // Head (flowers v2): up to 8 petals, each a rounded fan of 4 triangles from the centre through five rim points
    // (a soft round petal), cupped by lifting the rim along the head normal; petals overlap their neighbours.
    // Colour runs from the species' centre colour to its petal colour, with a per-flower tint.
    let hs = head_shape(f.species);
    let hv = vid - HEAD_START;
    let k = hv / (PETAL_TRIS * 3u);
    if (k >= hs.petals) {
        o.p = vec3(0.0); // unused petal slots collapse (degenerate)
        o.n = vec3(0.0, 1.0, 0.0);
        o.c = vec3(0.0);
        return o;
    }
    let tri = (hv / 3u) % PETAL_TRIS;
    let corner = hv % 3u;
    let r = f.size * hs.scale;
    var centre = st.p3;
    var hn = normalize(bez_tangent(st, 1.0) + vec3(0.0, 0.6, 0.0));
    hn = normalize(mix(hn, vec3(0.0, -1.0, 0.0) + bez_tangent(st, 1.0) * 0.6, hs.nod));
    var radius = r;
    var cup = hs.cup;
    if (f.species == 3u) {
        // Lavender: small buds stacked along the top of the curved stem.
        let bt = 1.0 - f32(k) * 0.07;
        centre = bez(st, bt);
        hn = bez_tangent(st, bt);
        radius = r * 0.5;
    }
    let bs = head_basis(hn);
    let share = 6.2831853 / f32(hs.petals);
    let half = share * 0.5 * hs.width;
    let axis = f.yaw + f32(k) * share + (g01(f.seed ^ (0x70u + k)) - 0.5) * 0.25;
    // Rim point i of 5: angle offset and radius fraction (rounded outline).
    let rim_a = array<f32, 5>(-1.0, -0.6, 0.0, 0.6, 1.0);
    let rim_r = array<f32, 5>(0.55, 0.9, 1.0, 0.9, 0.55);
    let i = tri + corner - 1u; // corner 1 → rim tri, corner 2 → rim tri+1
    var t = 0.0;
    // Smooth petals: each vertex takes the normal of the cup surface under it (the head normal at the centre, tilted
    // inward by the cup's slope 2·cup·t toward the rim), so a petal shades as one curved surface, not a folded card.
    o.n = hn;
    if (corner == 0u) {
        o.p = centre + hn * radius * 0.08;
    } else {
        let ang = axis + rim_a[i] * half;
        let dir = bs[0] * cos(ang) + bs[1] * sin(ang);
        let rr = rim_r[i] * radius * mix(0.9, 1.1, g01(f.seed ^ (0x80u + k)));
        t = rim_r[i];
        o.p = centre + dir * rr + hn * radius * (cup * t * t + hs.arch * 4.0 * t * (1.0 - t));
        o.n = normalize(hn - dir * 2.0 * cup * t * 0.6);
    }
    let tint = 1.0 + (g01(f.seed ^ 0x91u) - 0.5) * 0.18;
    o.c = mix(centre_color(f.species), petal_color(f.species) * tint, smoothstep(0.0, 0.45, t));
    return o;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var o: VsOut;
    if (iid >= u32(gu.flowers.w)) {
        o.clip = vec4(0.0, 0.0, -1.0, 1.0);
        return o;
    }
    let fp = flower_point(flowers[iid], vid, false);
    var clip = frame.view_proj * vec4(fp.p, 1.0);
    clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.clip = clip;
    o.normal = fp.n;
    o.color = fp.c;
    return o;
}

// Motion vectors (ADR-048), as grass.wgsl's.
struct VelOut {
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) cur: vec4<f32>,
    @location(1) prev: vec4<f32>,
};

@vertex
fn vs_vel(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VelOut {
    var o: VelOut;
    if (iid >= u32(gu.flowers.w)) {
        o.clip = vec4(0.0, 0.0, -1.0, 1.0);
        return o;
    }
    let f = flowers[iid];
    let fp = flower_point(f, vid, false);
    var clip = frame.view_proj * vec4(fp.p, 1.0);
    o.cur = clip;
    clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.clip = clip;
    var pf = f;
    pf.bend = f.prev_bend;
    o.prev = frame.prev_view_proj * vec4(flower_point(pf, vid, false).p, 1.0);
    return o;
}

@fragment
fn fs_vel(i: VelOut) -> @location(0) vec4<f32> {
    return motion(i.cur, i.prev);
}

@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    if (iid >= u32(gu.flowers.w)) {
        return vec4(0.0, 0.0, -1.0, 1.0);
    }
    let fl = flowers[iid];
    // Thinned like the blades (ADR-044); flowers are sparse, so no widening.
    if (cast_share(fl.pos, fl.height, fl.seed) <= 0.0) {
        return vec4(0.0, 0.0, -1.0, 1.0);
    }
    return frame.sun_view_proj * vec4(flower_point(fl, vid, true).p, 1.0);
}

struct GOut {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
};

@fragment
fn fs(i: VsOut) -> GOut {
    var o: GOut;
    o.albedo = vec4(clamp(i.color, vec3(0.0), vec3(1.0)), 1.0);
    // Petals are thin: strong translucency (backlit glow).
    o.normal = vec4(normalize(i.normal), 0.8);
    return o;
}
