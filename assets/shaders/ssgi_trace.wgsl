// Screen-space-first diffuse GI trace (ADR-010; CLEANROOM LIGHTING_AND_TIME §5). Half resolution, one
// cosine-distributed ray per pixel per frame:
//   1. march in screen space against the depth buffer; a hit takes last frame's lit radiance there
//      (reprojected with prev_view_proj), which also gives infinite bounces over time;
//   2. otherwise sphere-trace the scene SDF volume; hits are shaded with sun (shadow map) + probe
//      irradiance + fill lights;
//   3. misses take the art-directed sky radiance in the ray direction.
// Output rgb = incoming radiance along the ray (its average over cosine samples is irradiance / pi),
// a = hit distance (m), or -1 for sky. While not still, only a checkerboard (alternating each frame) traces, from a
// dispatch half as wide (no idle lanes); the temporal pass keeps the other pixels' history or borrows traced
// neighbours (ADR-044).
#import "common.wgsl"
#import "atmosphere.wgsl"
#import "gi_common.wgsl"
#import "sdf_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_normal: texture_2d<f32>;
@group(0) @binding(3) var t_prev_radiance: texture_2d<f32>;
@group(0) @binding(4) var t_sdf: texture_3d<f32>;
@group(0) @binding(5) var t_vol_albedo: texture_3d<f32>;
@group(0) @binding(6) var s_lin: sampler;
@group(0) @binding(7) var t_shadow: texture_depth_2d;
@group(0) @binding(8) var s_shadow: sampler_comparison;
@group(0) @binding(9) var<storage, read> sky: array<vec4<f32>, 10>;
@group(0) @binding(10) var<storage, read> probes: array<Probe>;
@group(0) @binding(11) var out_raw: texture_storage_2d<rgba16float, write>;

const SCREEN_STEPS: i32 = 20;
const SCREEN_MAX_M: f32 = 14.0;
const SDF_MAX_M: f32 = 60.0;

fn project(p: vec3<f32>, vp: mat4x4<f32>) -> vec3<f32> {
    let c = vp * vec4(p, 1.0);
    return vec3(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5, c.w);
}

fn sky_radiance_dir(d: vec3<f32>) -> vec3<f32> {
    let sun = frame.sun_dir.xyz;
    return sky_gradient(d, sun, frame.sky_low.rgb, frame.sky_high.rgb, frame.sun_color.rgb)
        * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<u32>(textureDimensions(out_raw));
    var hp = gid.xy;
    if (frame.post.z > 0.5) {
        hp.x = gid.x * 2u + ((gid.y + u32(frame.jitter.z)) & 1u);
    }
    if (any(hp >= half)) { return; }
    let res = vec2<i32>(frame.resolution.xy);
    let px = lowres_px(vec2<i32>(hp), frame.lowres.x, frame.resolution.xy);
    let depth = textureLoad(t_depth, px, 0);
    if (depth <= 0.0) {
        textureStore(out_raw, vec2<i32>(hp), vec4(0.0, 0.0, 0.0, -1.0));
        return;
    }
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    let n = normalize(gb_unpack(textureLoad(t_normal, px, 0)).xyz);
    let cam_dist = distance(world, frame.camera_pos.xyz);

    // Per-pixel, per-frame decorrelated direction (R2 sequence offset by a pixel hash).
    let fi = u32(frame.jitter.z);
    let seed = hash_u32(hp.x * 1973u + hp.y * 9277u);
    let u = fract(r2(fi) + vec2(hash_f(seed), hash_f(seed ^ 0x9e3779b9u)));
    let dir = cosine_dir(n, u);
    let origin = world + n * (0.03 + cam_dist * 0.002);

    // 1. Screen-space march (exponentially growing steps, jittered start).
    var radiance = vec3(0.0);
    var hit_t = -1.0;
    var screen_hit = false;
    var t = 0.08 * (0.5 + hash_f(seed ^ fi));
    for (var i = 0; i < SCREEN_STEPS; i++) {
        let p = origin + dir * t;
        let s = project(p, frame.view_proj);
        if (any(s.xy < vec2(0.0)) || any(s.xy > vec2(1.0)) || s.z <= 0.0) { break; }
        let spx = clamp(vec2<i32>(s.xy * frame.resolution.xy), vec2(0), res - 1);
        let sd = textureLoad(t_depth, spx, 0);
        if (sd > 0.0) {
            // Infinite reversed-Z: view depth = near / depth; the ray's view depth is its clip w (s.z).
            let surf = frame.camera_pos.w / sd;
            let ray = s.z;
            let thickness = 0.25 + t * 0.08;
            if (ray > surf && ray - surf < thickness) {
                // Reject hits on surfaces facing away from the ray (back side seen through a gap).
                let sn = gb_unpack(textureLoad(t_normal, spx, 0)).xyz;
                if (dot(sn, dir) < 0.2) {
                    let sw = world_from_depth((vec2<f32>(spx) + 0.5) * frame.resolution.zw, sd, frame.inv_view_proj);
                    let ps = project(sw, frame.prev_view_proj);
                    if (all(ps.xy >= vec2(0.0)) && all(ps.xy <= vec2(1.0))) {
                        radiance = textureSampleLevel(t_prev_radiance, s_lin, ps.xy, 0.0).rgb;
                        hit_t = t;
                        screen_hit = true;
                    }
                }
                break;
            }
        }
        t = min(t * 1.35 + 0.05, SCREEN_MAX_M);
        if (t >= SCREEN_MAX_M) { break; }
    }

    // 2. World-space fallback against the SDF volume.
    if (!screen_hit) {
        var st = sdf_march(origin, dir, frame.vol_origin.w * 0.6, SDF_MAX_M);
        // The voxelised terrain is a staircase along height contours: grazing rays from gently rolling ground hit the
        // step next to their origin and painted warm bounce lines along every contour (G2 pass critic). A nearby hit
        // on a surface parallel to the origin's is that self-hit: march on past it. (Hits on other surfaces, like
        // the ground seen from the foot of a wall, are real bounce and stay.)
        if (st > 0.0 && st < 3.0 && dot(sdf_normal(origin + dir * st), n) > 0.9) {
            let skip = st + frame.vol_origin.w * 2.0;
            let st2 = sdf_march(origin + dir * skip, dir, 0.0, SDF_MAX_M - skip);
            st = select(-1.0, skip + st2, st2 > 0.0);
        }
        if (st > 0.0) {
            let p = origin + dir * st;
            let hn = sdf_normal(p);
            let surf = p + hn * frame.vol_origin.w;
            let sun = frame.sun_dir.xyz;
            let sun_rad = sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w;
            let direct = sun_rad / PI * max(dot(hn, sun), 0.0) * sun_vis(surf);
            let indirect = gi_sample(surf, hn, hn, frame);
            radiance = vol_albedo(p) * (direct + indirect + fill_light(frame, hn));
            hit_t = st;
        } else {
            radiance = sky_radiance_dir(dir);
        }
    }
    textureStore(out_raw, vec2<i32>(hp), vec4(radiance, hit_t));
}
