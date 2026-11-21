// Grass blades (ADR-017): a 9-vertex triangle strip per instance (4 segments + tip), drawn indirect into the G-buffer.
// The blade curves with its lean and the wind (tips bend most), tapers to a point, half-faces the camera so fields
// stay full edge-on, and shades with a normal leaning toward the sky (soft, painterly read); root dark, tip light.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var<storage, read> blades: array<Blade>;

struct VsOut {
    // Invariant: the velocity pass redraws the blades and depth-tests Equal against this pass (ADR-048).
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) t: f32,
};

struct BladePoint {
    p: vec3<f32>,
    side_dir: vec3<f32>,
    bend: vec3<f32>,
    to_cam: vec3<f32>,
    t: f32,
    side: f32,
    gust: f32,
};

// Strip vertex `vid` of blade `b`: curved by lean and wind, tapered, half-facing the camera, never thinner than
// ~1.5 px on screen (shared by the camera and shadow passes so shadows match the blades).
fn blade_point(b: Blade, vid: u32, for_shadow: bool, segs: u32) -> BladePoint {
    return blade_point_w(b, vid, for_shadow, segs, 1.0);
}

// `shadow_widen`: width factor in the shadow map (thinned casters stand in for their dropped neighbours, ADR-044).
fn blade_point_w(b: Blade, vid: u32, for_shadow: bool, segs: u32, shadow_widen: f32) -> BladePoint {
    var o: BladePoint;
    let level = min(vid / 2u, segs);
    let t = f32(level) / f32(segs);
    let side = select(-0.5, 0.5, (vid & 1u) == 1u);
    let facing = vec3(cos(b.yaw), 0.0, sin(b.yaw));
    // Half-face the camera: blades edge-on to the view would vanish into lines.
    let to_cam = frame.camera_pos.xyz - b.pos;
    let cam_side = normalize(vec3(-to_cam.z, 0.0, to_cam.x) + vec3(1e-4, 0.0, 0.0));
    let blade_side = vec3(-facing.z, 0.0, facing.x);
    var side_dir = normalize(mix(blade_side, cam_side * sign(dot(cam_side, blade_side) + 1e-4), 0.5));
    if (for_shadow) {
        // In the shadow map the blade turns broadside to the sun (edge-on blades vanish between shadow texels).
        let s = frame.sun_dir.xyz;
        side_dir = normalize(vec3(-s.z, 0.0, s.x) + vec3(1e-4, 0.0, 0.0));
    }
    // Lean outward from the clump + this frame's wind and push (evaluated per plant in the spawn pass, ADR-021).
    // Reeds (tint alpha = 1, ADR-027) stand nearly upright; meadow blades lean out from their clump.
    let reed = unpack4x8unorm(b.tint).a > 0.5;
    let rest = facing * gu.shape.w * (0.6 + 0.4 * g01(b.seed ^ 0x3u)) * (1.0 - 0.7 * b.pushed) * select(1.0, 0.15, reed);
    let bend = rest + vec3(b.bend.x, 0.0, b.bend.y);
    let lean = bend * t * t * b.height;
    // Keep the blade's length roughly constant: a laid-over blade gets lower, not longer.
    let up = vec3(0.0, b.height * t * inverseSqrt(1.0 + 0.55 * t * dot(bend, bend)), 0.0);
    // Never thinner than ~1.5 px on screen: sub-pixel blades flicker under TAA jitter (stability test: shimmer was
    // ~3.5x the no-grass temporal noise with or without wind).
    var widen = 1.0;
    if (for_shadow) {
        // At least 1.5 shadow texels wide.
        let texel = frame.shadow.x / 4096.0;
        widen = max(1.5 * texel / max(b.width, 1e-4), 1.0) * shadow_widen;
    } else {
        let c0 = frame.view_proj * vec4(b.pos, 1.0);
        let c1 = frame.view_proj * vec4(b.pos + side_dir * b.width, 1.0);
        let px = length((c1.xy / c1.w - c0.xy / c0.w) * frame.resolution.xy * 0.5);
        widen = clamp(1.5 / max(px, 1e-3), 1.0, 4.0);
    }
    let width = b.width * widen * pow(1.0 - t, 0.9);
    o.p = b.pos + up + lean + side_dir * side * width;
    o.side_dir = side_dir;
    o.bend = bend;
    o.gust = b.gust;
    o.to_cam = to_cam;
    o.t = t;
    o.side = side;
    return o;
}

// Vertex LOD (spawn pass sorts blades by on-screen height): near blades are 4 segments (9 strip vertices), far
// blades 2 segments (5 vertices), drawn from their own list with the `_far` entry points.
@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return shade(vid, iid, 4u);
}

@vertex
fn vs_far(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return shade(vid, iid, 2u);
}

fn shade(vid: u32, iid: u32, segs: u32) -> VsOut {
    var o: VsOut;
    if (iid >= u32(gu.lod.w)) {
        o.clip = vec4(0.0, 0.0, -1.0, 1.0);
        return o;
    }
    let b = blades[iid];
    let bp = blade_point(b, vid, false, segs);
    let t = bp.t;
    var clip = frame.view_proj * vec4(bp.p, 1.0);
    clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.clip = clip;
    // Shading normal: mostly up (the field reads as one soft surface), tilted with the blade and rounded across it.
    // Detail fades with distance (prefilter): per-blade normal rounding and root/tip contrast average out, so far
    // grass reads as a stable textured surface instead of sub-pixel stripes.
    let near = 1.0 - smoothstep(10.0, 45.0, length(bp.to_cam));
    let blade_n = normalize(cross(bp.side_dir, normalize(vec3(0.0, 1.0, 0.0) + bp.bend * t)));
    // Laid-over grass (wind waves, push) tilts the field's normal downwind at every distance: waves change the
    // shading, not only the colour.
    o.normal = normalize(vec3(0.0, 1.0, 0.0) * 0.75 + bp.bend * 0.3 + (blade_n * 0.25 + bp.side_dir * bp.side * 0.15) * near);
    let tint = unpack4x8unorm(b.tint).rgb;
    let tip = tint * gu.look.x * vec3(1.0 + gu.look.y, 1.0 + gu.look.y * 0.6, 1.0);
    let root = tint * gu.look.w;
    let avg = mix(root, tip, 0.6);
    o.color = mix(avg, mix(root, tip, smoothstep(0.0, 1.0, t)), 0.5 + 0.5 * near);
    // Waves lay the blades over and show their lighter, silvery sides: bright waves roll across the field (stronger
    // looking downwind, where the bent blades' backs face the camera). Pushed grass shows the same sheen.
    let down = 0.75 + 0.25 * clamp(dot(normalize(vec2(gu.wind.x, gu.wind.y)), -normalize(bp.to_cam.xz + vec2(1e-4))), -1.0, 1.0);
    let sheen = max(bp.gust * down, b.pushed * 0.6) * mix(0.6, smoothstep(0.1, 1.0, t), near);
    o.color = mix(o.color, o.color * vec3(1.42, 1.4, 1.15) + vec3(0.03, 0.035, 0.012), sheen);
    o.t = mix(0.6, t, 0.5 + 0.5 * near);
    return o;
}

// Motion vectors (ADR-048): the same blades again, depth-tested Equal against the G-buffer, writing the screen motion
// from last frame (previous bend, previous camera) to this one; TAA and the SSGI history follow it instead of the
// camera alone, so swaying grass keeps its history (without it every moving blade showed its raw per-frame noise).
struct VelOut {
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) cur: vec4<f32>,
    @location(1) prev: vec4<f32>,
};

@vertex
fn vs_vel(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VelOut {
    return vel(vid, iid, 4u);
}

@vertex
fn vs_vel_far(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VelOut {
    return vel(vid, iid, 2u);
}

fn vel(vid: u32, iid: u32, segs: u32) -> VelOut {
    var o: VelOut;
    if (iid >= u32(gu.lod.w)) {
        o.clip = vec4(0.0, 0.0, -1.0, 1.0);
        return o;
    }
    let b = blades[iid];
    let bp = blade_point(b, vid, false, segs);
    var clip = frame.view_proj * vec4(bp.p, 1.0);
    o.cur = clip;
    clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.clip = clip;
    var pb = b;
    pb.bend = b.prev_bend;
    o.prev = frame.prev_view_proj * vec4(blade_point(pb, vid, false, segs).p, 1.0);
    return o;
}

@fragment
fn fs_vel(i: VelOut) -> @location(0) vec4<f32> {
    return motion(i.cur, i.prev);
}

// Sun shadow depth (blades cast onto the ground and each other).
@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    return shadow_point(vid, iid, 4u);
}

@vertex
fn vs_shadow_far(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    return shadow_point(vid, iid, 2u);
}

fn shadow_point(vid: u32, iid: u32, segs: u32) -> vec4<f32> {
    if (iid >= u32(gu.lod.w)) {
        return vec4(0.0, 0.0, -1.0, 1.0);
    }
    let b = blades[iid];
    let p = cast_share(b.pos, b.height, b.seed);
    if (p <= 0.0) {
        return vec4(0.0, 0.0, -1.0, 1.0);
    }
    return frame.sun_view_proj * vec4(blade_point_w(b, vid, true, segs, 1.0 / p).p, 1.0);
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
