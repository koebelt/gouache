// Exposure + AgX filmic tonemap (Wrensch's polynomial fit) + gentle grade + vignette + dither.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_hdr: texture_2d<f32>;
@group(0) @binding(2) var out_ldr: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var t_bloom: texture_2d<f32>;
@group(0) @binding(4) var s_lin: sampler;
@group(0) @binding(5) var<storage, read> exposure: array<vec4<f32>, 1>;
@group(0) @binding(6) var t_depth: texture_depth_2d;

// Editor brush cursor, drawn after TAA so it never ghosts: soft ring at the radius + faint lift inside.
// `px` is an output pixel; the depth is at the internal resolution (temporal upscaling, ADR-050).
fn brush_overlay(o: vec3<f32>, opx: vec2<i32>) -> vec3<f32> {
    if (frame.brush.w < 0.5 || (frame.debug.x != 0u && frame.debug.x != 5u)) { return o; }
    let px = min(vec2<i32>((vec2<f32>(opx) + 0.5) * frame.resolution.xy * frame.out_res.zw), vec2<i32>(frame.resolution.xy) - 1);
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let d0 = textureLoad(t_depth, px, 0);
    if (d0 <= 0.0) { return o; }
    let world = world_from_depth(uv, d0, frame.inv_view_proj);
    let r = frame.brush.z;
    let d = length(world.xz - frame.brush.xy);
    let width = 0.06 + r * 0.015;
    let ring = 1.0 - smoothstep(0.0, width, abs(d - r));
    let t = clamp(1.0 - d / max(r, 1e-3), 0.0, 1.0);
    let inner = t * t * (3.0 - 2.0 * t);
    let lifted = o * (1.0 + 0.10 * inner);
    return mix(lifted, vec3(1.0, 0.98, 0.94), ring * 0.65);
}

// Must match BLOOM_LEVELS in renderer.rs: t_bloom holds the sum of that many pyramid levels.
const BLOOM_LEVELS: f32 = 6.0;

fn agx_contrast(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

fn agx(c: vec3<f32>) -> vec3<f32> {
    let m = mat3x3<f32>(
        vec3(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3(0.0792237451477643, 0.0791661274605434, 0.879142973793104));
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    var v = m * c;
    v = clamp(log2(max(v, vec3(1e-10))), vec3(min_ev), vec3(max_ev));
    v = (v - min_ev) / (max_ev - min_ev);
    return agx_contrast(v);
}

fn agx_eotf(c: vec3<f32>) -> vec3<f32> {
    let inv = mat3x3<f32>(
        vec3(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3(-0.0990297440797205, -0.0989611768448433, 1.15107367264116));
    // AgX output is display-encoded (~gamma 2.2); return linear for our sRGB encode.
    return pow(max(inv * c, vec3(0.0)), vec3(2.2));
}

fn grade(c: vec3<f32>) -> vec3<f32> {
    // Look: saturation (params2.z) + contrast pivoting on mid grey in log space (params2.y): shade gets
    // darker and light brighter by the same number of stops, mid grey stays put. Applied to luminance
    // only so contrast does not also push saturation.
    let l = luminance(c);
    let g = mix(vec3(l), c, frame.params2.z);
    let lg = max(luminance(g), 1e-5);
    let lc = 0.18 * pow(lg / 0.18, frame.params2.y);
    return g * (lc / lg);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let res = vec2<u32>(frame.out_res.xy);
    if (any(gid.xy >= res)) { return; }
    let px = vec2<i32>(gid.xy);
    let uv0 = (vec2<f32>(gid.xy) + 0.5) * frame.out_res.zw;
    var c = textureLoad(t_hdr, px, 0).rgb;
    // Energy-conserving bloom (soft highlight roll-off and glow): lerp toward the blur pyramid.
    let bloom = textureSampleLevel(t_bloom, s_lin, uv0, 0.0).rgb / BLOOM_LEVELS;
    // Shadow-aware exposure (CLEANROOM §8): sun-dominated frames pulled down, shaded frames lifted.
    let sunlit = clamp(exposure[0].x, 0.0, 1.0);
    let ev = exp2(frame.post.x * (0.5 - sunlit));
    c = mix(c, bloom, frame.params2.x) * frame.params.x * ev;
    var o = agx_eotf(agx(c));
    // Night vision (TOD scotopic shift): colour fades toward a moonlit-blue luminance as the light falls. Applied after
    // the tonemap (a grade): AgX would desaturate the saturated blue night back to grey.
    if (frame.night.z > 0.0) {
        let blue = vec3(0.12, 0.21, 1.0);
        o = mix(o, blue * (luminance(o) / luminance(blue)), frame.night.z);
    }
    o = grade(o);
    let v = uv0 - 0.5;
    o *= mix(1.0, 1.0 - dot(v, v) * 0.9, 0.5);
    o = brush_overlay(o, px);
    var s = linear_to_srgb(clamp(o, vec3(0.0), vec3(1.0)));
    s += (ign(vec2<f32>(gid.xy)) - 0.5) / 255.0;
    textureStore(out_ldr, px, vec4(s, 1.0));
}
