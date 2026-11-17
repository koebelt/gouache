// Flowers (G3): a thin stem and a head of five petals, 36 vertices per instance (triangle list), drawn indirect into
// the G-buffer. Petals tilt up from the centre; colour runs from the species' centre colour to its petal colour, so a
// head reads as a soft star with a disc. Lavender (species 3) is a purple spike: its petals stack along the stem.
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

fn flower_point(f: Flower, vid: u32) -> FlowerPoint {
    var o: FlowerPoint;
    let sway = vec3(gu.wind.x, 0.0, gu.wind.y) * gu.wind.z * 0.15 *
        sin(gu.wind.w * 1.7 + f32(f.seed & 255u) * 0.1);
    let top = f.pos + vec3(0.0, f.height, 0.0) + sway * f.height;
    // Stem: a thin camera-facing quad (6 vertices).
    if (vid < 6u) {
        let to_cam = normalize(frame.camera_pos.xyz - f.pos);
        let side = normalize(vec3(-to_cam.z, 0.0, to_cam.x) + vec3(1e-4, 0.0, 0.0)) * 0.006;
        let corner = array<vec2<f32>, 6>(vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
                                         vec2(-1.0, 0.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
        let c = corner[vid];
        o.p = mix(f.pos, top, c.y) + side * c.x;
        o.n = vec3(0.0, 1.0, 0.0);
        o.c = vec3(0.16, 0.3, 0.08);
        return o;
    }
    // Head: 5 petals × 2 triangles (centre, left base, tip / centre, tip, right base).
    let k = (vid - 6u) / 6u;
    let j = (vid - 6u) % 6u;
    let a = f.yaw + f32(k) * 1.2566371;
    let dir = vec3(cos(a), 0.0, sin(a));
    let perp = vec3(-dir.z, 0.0, dir.x);
    let r = f.size;
    var centre = top;
    var tip = top + dir * r + vec3(0.0, r * 0.35, 0.0);
    var half_w = r * 0.32;
    if (f.species == 3u) {
        // Lavender: small buds stacked up the stem.
        centre = top - vec3(0.0, f32(k) * r * 0.45, 0.0);
        tip = centre + dir * r * 0.35 + vec3(0.0, r * 0.5, 0.0);
        half_w = r * 0.18;
    }
    let mid = mix(centre, tip, 0.45);
    let corner = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    switch corner[j] {
        case 0u: { o.p = centre; }
        case 1u: { o.p = mid - perp * half_w; }
        case 2u: { o.p = tip; }
        default: { o.p = mid + perp * half_w; }
    }
    let t = select(1.0, 0.0, corner[j] == 0u);
    o.n = normalize(vec3(0.0, 1.0, 0.0) + dir * 0.25);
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
    let fp = flower_point(flowers[iid], vid);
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
    return frame.sun_view_proj * vec4(flower_point(flowers[iid], vid).p, 1.0);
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
