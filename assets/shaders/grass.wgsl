// Grass blades (ADR-017): a 7-vertex triangle strip per instance (3 segments + tip), drawn indirect into the G-buffer.
// The blade curves with its lean and the wind (tips bend most), tapers to a point, half-faces the camera so fields
// stay full edge-on, and shades with a normal leaning toward the sky (soft, painterly read); root dark, tip light.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var<storage, read> blades: array<Blade>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) t: f32,
};

// Smooth 2D value noise in [-1, 1] (wind gusts).
fn vnoise2(p: vec2<f32>) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = g01(ghash2(i, 0xabcu));
    let b = g01(ghash2(i + vec2(1, 0), 0xabcu));
    let c = g01(ghash2(i + vec2(0, 1), 0xabcu));
    let d = g01(ghash2(i + vec2(1, 1), 0xabcu));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 2.0 - 1.0;
}

struct BladePoint {
    p: vec3<f32>,
    side_dir: vec3<f32>,
    bend: vec3<f32>,
    to_cam: vec3<f32>,
    t: f32,
    side: f32,
};

// Strip vertex `vid` of blade `b`: curved by lean and wind, tapered, half-facing the camera, never thinner than
// ~1.5 px on screen (shared by the camera and shadow passes so shadows match the blades).
fn blade_point(b: Blade, vid: u32) -> BladePoint {
    var o: BladePoint;
    let level = min(vid / 2u, 3u);
    let t = f32(level) / 3.0;
    let side = select(-0.5, 0.5, (vid & 1u) == 1u);
    let facing = vec3(cos(b.yaw), 0.0, sin(b.yaw));
    // Half-face the camera: blades edge-on to the view would vanish into lines.
    let to_cam = frame.camera_pos.xyz - b.pos;
    let cam_side = normalize(vec3(-to_cam.z, 0.0, to_cam.x) + vec3(1e-4, 0.0, 0.0));
    let blade_side = vec3(-facing.z, 0.0, facing.x);
    let side_dir = normalize(mix(blade_side, cam_side * sign(dot(cam_side, blade_side) + 1e-4), 0.5));
    // Wind: slow travelling gusts + per-blade flutter along the wind direction; lean outward from the clump.
    let wdir = vec3(gu.wind.x, 0.0, gu.wind.y);
    let tm = gu.wind.w;
    let gust = vnoise2(b.pos.xz * 0.06 - gu.wind.xy * tm * 0.35) * 0.5 + 0.5;
    let flutter = sin(tm * 3.1 + f32(b.seed & 1023u) * 0.37) * 0.15;
    let bend = (facing * gu.shape.w * (0.6 + 0.4 * g01(b.seed ^ 0x3u))) + wdir * gu.wind.z * (gust + flutter);
    let lean = bend * t * t * b.height;
    let up = vec3(0.0, b.height * t * (1.0 - 0.25 * t * dot(bend, bend)), 0.0);
    // Never thinner than ~1.5 px on screen: sub-pixel blades flicker under TAA jitter (stability test: shimmer was
    // ~3.5x the no-grass temporal noise with or without wind).
    let c0 = frame.view_proj * vec4(b.pos, 1.0);
    let c1 = frame.view_proj * vec4(b.pos + side_dir * b.width, 1.0);
    let px = length((c1.xy / c1.w - c0.xy / c0.w) * frame.resolution.xy * 0.5);
    let widen = clamp(1.5 / max(px, 1e-3), 1.0, 4.0);
    let width = b.width * widen * pow(1.0 - t, 0.9);
    o.p = b.pos + up + lean + side_dir * side * width;
    o.side_dir = side_dir;
    o.bend = bend;
    o.to_cam = to_cam;
    o.t = t;
    o.side = side;
    return o;
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var o: VsOut;
    if (iid >= u32(gu.lod.w)) {
        o.clip = vec4(0.0, 0.0, -1.0, 1.0);
        return o;
    }
    let b = blades[iid];
    let bp = blade_point(b, vid);
    let t = bp.t;
    var clip = frame.view_proj * vec4(bp.p, 1.0);
    clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.clip = clip;
    // Shading normal: mostly up (the field reads as one soft surface), tilted with the blade and rounded across it.
    // Detail fades with distance (prefilter): per-blade normal rounding and root/tip contrast average out, so far
    // grass reads as a stable textured surface instead of sub-pixel stripes.
    let near = 1.0 - smoothstep(10.0, 45.0, length(bp.to_cam));
    let blade_n = normalize(cross(bp.side_dir, normalize(vec3(0.0, 1.0, 0.0) + bp.bend * t)));
    o.normal = normalize(vec3(0.0, 1.0, 0.0) * 0.75 + (blade_n * 0.25 + bp.side_dir * bp.side * 0.15) * near);
    let tint = unpack4x8unorm(b.tint).rgb;
    let tip = tint * gu.look.x * vec3(1.0 + gu.look.y, 1.0 + gu.look.y * 0.6, 1.0);
    let root = tint * gu.look.w;
    let avg = mix(root, tip, 0.6);
    o.color = mix(avg, mix(root, tip, smoothstep(0.0, 1.0, t)), 0.5 + 0.5 * near);
    o.t = mix(0.6, t, 0.5 + 0.5 * near);
    return o;
}

// Sun shadow depth (blades cast onto the ground and each other).
@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    if (iid >= u32(gu.lod.w)) {
        return vec4(0.0, 0.0, -1.0, 1.0);
    }
    return frame.sun_view_proj * vec4(blade_point(blades[iid], vid).p, 1.0);
}

struct GOut {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
};

@fragment
fn fs(i: VsOut) -> GOut {
    var o: GOut;
    // Albedo is linear here (the field texture decodes sRGB); baked AO darkens toward the root.
    o.albedo = vec4(clamp(i.color, vec3(0.0), vec3(1.0)), mix(0.75, 1.0, i.t));
    o.normal = vec4(normalize(i.normal), 0.6);
    return o;
}
