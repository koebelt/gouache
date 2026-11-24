// Water reflections at half resolution (ADR-094 am. 2). The water pass writes, per surface pixel, its reflection ray
// and the weight the reflection has in its final colour (`water.wgsl`, location 2: [dir, weight]); its depth is in
// the water depth. This pass traces one pixel of each 2×2 block — a different one every frame, so the history
// gathers all four — and stores its radiance with which pixel it traced (`water_comp.wgsl` adds them back).
// Tracing in its own pass also keeps the SSR loop, the SDF march and the probe lookup out of the water shader
// (their registers slowed every water pixel).
#import "common.wgsl"
#import "atmosphere.wgsl"
#import "gi_common.wgsl"
#import "sdf_common.wgsl"
#import "haze.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_normal: texture_2d<f32>;
@group(0) @binding(3) var t_radiance: texture_2d<f32>;
@group(0) @binding(4) var t_sdf: texture_3d<f32>;
@group(0) @binding(5) var t_vol_albedo: texture_3d<f32>;
@group(0) @binding(6) var s_lin: sampler;
@group(0) @binding(7) var t_shadow: texture_depth_2d;
@group(0) @binding(8) var s_shadow: sampler_comparison;
@group(0) @binding(9) var<storage, read> sky: array<vec4<f32>, 10>;
@group(0) @binding(10) var<storage, read> probes: array<Probe>;
@group(0) @binding(11) var t_req: texture_2d<f32>;
@group(0) @binding(12) var t_wdepth: texture_depth_2d;
@group(0) @binding(13) var out_refl: texture_storage_2d<rgba16float, write>;

const SSR_STEPS: i32 = 28;
const SSR_MAX_M: f32 = 45.0;
const SDF_MAX_M: f32 = 60.0;

// Pixel offsets in a 2×2 block, in the order the frames visit them.
fn block_offset(k: u32) -> vec2<i32> {
    return array<vec2<i32>, 4>(vec2(0, 0), vec2(1, 1), vec2(1, 0), vec2(0, 1))[k & 3u];
}

fn project(p: vec3<f32>, vp: mat4x4<f32>) -> vec3<f32> {
    let c = vp * vec4(p, 1.0);
    return vec3(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5, c.w);
}

// Reflected radiance along `dir` from `origin` on the surface.
fn reflection(origin: vec3<f32>, dir: vec3<f32>, noise: f32, sun: vec3<f32>, sun_rad: vec3<f32>) -> vec3<f32> {
    let res = vec2<i32>(frame.resolution.xy);
    // 1. Screen-space march: geometric steps, then a short bisection on the first crossing.
    var t = 0.05 + 0.1 * noise;
    var prev_t = 0.0;
    var hit = false;
    var hit_uv = vec2(0.0);
    for (var i = 0; i < SSR_STEPS; i++) {
        let s = project(origin + dir * t, frame.view_proj);
        if (any(s.xy < vec2(0.0)) || any(s.xy > vec2(1.0)) || s.z <= 0.0) { break; }
        let sd = textureLoad(t_depth, clamp(vec2<i32>(s.xy * frame.resolution.xy), vec2(0), res - 1), 0);
        if (sd > 0.0) {
            let surf = frame.camera_pos.w / sd;
            if (s.z > surf && s.z - surf < 0.3 + t * 0.06) {
                // Refine between the last step in front and this one.
                var lo = prev_t;
                var hi = t;
                for (var b = 0; b < 4; b++) {
                    let m = 0.5 * (lo + hi);
                    let sm = project(origin + dir * m, frame.view_proj);
                    let dm = textureLoad(t_depth, clamp(vec2<i32>(sm.xy * frame.resolution.xy), vec2(0), res - 1), 0);
                    if (dm > 0.0 && sm.z > frame.camera_pos.w / dm) { hi = m; } else { lo = m; }
                }
                let sh = project(origin + dir * hi, frame.view_proj);
                let spx = clamp(vec2<i32>(sh.xy * frame.resolution.xy), vec2(0), res - 1);
                // Surfaces facing away from the ray were seen through a gap: not a hit.
                let sn = gb_unpack(textureLoad(t_normal, spx, 0)).xyz;
                if (dot(sn, dir) < 0.25) {
                    hit = true;
                    hit_uv = sh.xy;
                }
                break;
            }
        }
        prev_t = t;
        t = t * 1.22 + 0.06;
        if (t > SSR_MAX_M) { break; }
    }
    var screen = vec3(0.0);
    var w_screen = 0.0;
    if (hit) {
        screen = textureSampleLevel(t_radiance, s_lin, hit_uv, 0.0).rgb;
        // Fade toward the fallback at the screen border (no hard cut where the march leaves the image).
        let edge = min(min(hit_uv.x, 1.0 - hit_uv.x), min(hit_uv.y, 1.0 - hit_uv.y));
        w_screen = smoothstep(0.0, 0.08, edge);
        if (w_screen >= 1.0) { return screen; }
    }
    // 2. Off screen: the SDF volume (coarse, so it only fills in what the screen does not have), else the sky.
    var fallback: vec3<f32>;
    let st = sdf_march(origin + dir * 0.1, dir, frame.vol_origin.w * 0.5, SDF_MAX_M);
    if (st > 0.0) {
        let p = origin + dir * (st + 0.1);
        let hn = sdf_normal(p);
        let surf = p + hn * frame.vol_origin.w;
        let direct = sun_rad / PI * max(dot(hn, sun), 0.0) * sun_vis(surf);
        let indirect = gi_sample(surf, hn, hn, frame);
        fallback = vol_albedo(p) * (direct + indirect + fill_light(frame, hn));
    } else {
        fallback = sky_seen(dir, sun, sun_rad);
    }
    return mix(fallback, screen, w_screen);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(out_refl);
    if (gid.x >= dims.x || gid.y >= dims.y) { return; }
    let res = vec2<i32>(frame.resolution.xy);
    let q = vec2<i32>(gid.xy);
    // This frame's pixel of the block; another one of it if that one shows no reflecting water.
    let rot = u32(frame.jitter.z);
    var px = vec2(-1);
    var k = 0u;
    for (var j = 0u; j < 4u; j++) {
        let c = q * 2 + block_offset(rot + j);
        if (all(c < res) && textureLoad(t_req, c, 0).w > 0.0) {
            px = c;
            k = (rot + j) & 3u;
            break;
        }
    }
    if (px.x < 0) {
        textureStore(out_refl, q, vec4(0.0, 0.0, 0.0, -1.0));
        return;
    }
    let req = textureLoad(t_req, px, 0);
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let p = world_from_depth(uv, textureLoad(t_wdepth, px, 0), frame.inv_view_proj);
    let noise = ign(vec2<f32>(px) + 0.5 + f32(u32(frame.jitter.z) % 64u) * 5.588238);
    let sun = frame.sun_dir.xyz;
    let sun_rad = sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w;
    let r = reflection(p + vec3(0.0, 0.02, 0.0), normalize(req.xyz), noise, sun, sun_rad);
    textureStore(out_refl, q, vec4(r, f32(k)));
}
