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
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
};

// Linear colours: petal, centre (daisy, buttercup, poppy, lavender).
fn petal_color(s: u32) -> vec3<f32> {
    switch s {
        case 0u: { return vec3(0.92, 0.9, 0.86); }
        case 1u: { return vec3(0.95, 0.72, 0.08); }
        case 2u: { return vec3(0.82, 0.12, 0.06); }
        default: { return vec3(0.42, 0.28, 0.72); }
    }
}

fn centre_color(s: u32) -> vec3<f32> {
    switch s {
        case 0u: { return vec3(0.95, 0.68, 0.1); }
        case 1u: { return vec3(0.8, 0.5, 0.05); }
        case 2u: { return vec3(0.08, 0.06, 0.05); }
        default: { return vec3(0.3, 0.2, 0.55); }
    }
}

struct FlowerPoint {
    p: vec3<f32>,
    n: vec3<f32>,
    c: vec3<f32>,
};

const STEM_SEGS: u32 = 5u;
const STEM_VERTS: u32 = 30u; // 5 segments × 2 triangles
const LEAF_VERTS: u32 = 6u;
const HEAD_START: u32 = 36u;  // stem + leaf; head: 5 petals × 6 = 30 → 66 vertices per flower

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
    let wind = wind_at(f.pos.xz, f.seed, 0.25).bend;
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

fn flower_point(f: Flower, vid: u32, for_shadow: bool) -> FlowerPoint {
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
    // One leaf low on the stem, arching outward.
    if (vid < HEAD_START) {
        let j = vid - STEM_VERTS;
        let lt = mix(0.18, 0.4, g01(f.seed ^ 0x61u));
        let base = bez(st, lt);
        let a = f.yaw + 2.2 + g01(f.seed ^ 0x62u) * 1.8;
        let out = vec3(cos(a), 0.0, sin(a));
        let len = f.height * 0.28;
        let tip = base + out * len + vec3(0.0, len * 0.15, 0.0);
        let mid = base + out * len * 0.5 + vec3(0.0, len * 0.3, 0.0);
        let perp = vec3(-out.z, 0.0, out.x) * len * 0.12;
        let k = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u)[j];
        switch k {
            case 0u: { o.p = base; }
            case 1u: { o.p = mid - perp; }
            case 2u: { o.p = tip; }
            default: { o.p = mid + perp; }
        }
        o.n = normalize(vec3(0.0, 1.0, 0.0) + out * 0.3);
        o.c = green * 1.15;
        return o;
    }
    // Head: 5 petals × 2 triangles (centre, left base, tip / centre, tip, right base), facing along the stem's end
    // tangent (heads nod with the curve and the wind).
    let k = (vid - HEAD_START) / 6u;
    let j = (vid - HEAD_START) % 6u;
    let r = f.size;
    var centre = st.p3;
    var hn = normalize(bez_tangent(st, 1.0) + vec3(0.0, 0.6, 0.0));
    var half_w = r * 0.32;
    var cup = 0.35;
    var radius = r;
    if (f.species == 3u) {
        // Lavender: small buds stacked along the top of the curved stem.
        let bt = 1.0 - f32(k) * 0.07;
        centre = bez(st, bt);
        hn = bez_tangent(st, bt);
        radius = r * 0.4;
        half_w = r * 0.2;
        cup = 1.2;
    }
    let bs = head_basis(hn);
    let a = f.yaw + f32(k) * 1.2566371;
    let dir = bs[0] * cos(a) + bs[1] * sin(a);
    let perp = cross(hn, dir);
    let tip = centre + dir * radius + hn * radius * cup;
    let mid = mix(centre, tip, 0.45);
    let corner = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    switch corner[j] {
        case 0u: { o.p = centre; }
        case 1u: { o.p = mid - perp * half_w; }
        case 2u: { o.p = tip; }
        default: { o.p = mid + perp * half_w; }
    }
    let t = select(1.0, 0.0, corner[j] == 0u);
    o.n = normalize(hn + dir * 0.25);
    o.c = mix(centre_color(f.species), petal_color(f.species), smoothstep(0.0, 0.6, t));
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

@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    if (iid >= u32(gu.flowers.w)) {
        return vec4(0.0, 0.0, -1.0, 1.0);
    }
    return frame.sun_view_proj * vec4(flower_point(flowers[iid], vid, true).p, 1.0);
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
