// Moving scene plants (ADR-093): water plants from gouache_procgen::water_plants, drawn from their own vertex buffer
// into the G-buffer (with motion vectors) and into the animated layer of both shadow cascades.
//   material 6 (sway)  — cattail stems, seed heads and leaf blades bend in the shared foliage wind (grass_common.wgsl,
//                        ADR-018/021) by their height above the foot (params.w × SWAY_REF), and lean away from the
//                        push field (the editor cursor, ADR-021) like the grass around them;
//   material 7 (float) — lily pads and their flowers drift downwind in gusts, wander and bob as a unit, and are
//                        shoved aside by the push field.
// params.x holds the plant's phase (0..1): neighbouring clumps do not move in step.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var t_push: texture_2d<f32>;

// Must match gouache_procgen::water_plants::SWAY_REF.
const SWAY_REF: f32 = 2.0;
// Typical cattail height (m): the wind's spring lag and the bend profile.
const PLANT_H: f32 = 1.3;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) translucency: f32,
    @location(3) cur: vec4<f32>,
    @location(4) prev: vec4<f32>,
};

// Push field lean (tip lean per unit height) at `xz`, bilinear; zero outside the window (grass_spawn.wgsl).
fn push_at(xz: vec2<f32>) -> vec2<f32> {
    let n = gu.push.w;
    if (n < 1.0) { return vec2(0.0); }
    let g = (xz - gu.push.xy) / gu.push.z - 0.5;
    if (any(g < vec2(0.0)) || any(g > vec2(n - 1.001))) { return vec2(0.0); }
    let i = vec2<i32>(floor(g));
    let f = fract(g);
    let a = textureLoad(t_push, i, 0).xy;
    let b = textureLoad(t_push, i + vec2(1, 0), 0).xy;
    let c = textureLoad(t_push, i + vec2(0, 1), 0).xy;
    let d = textureLoad(t_push, i + vec2(1, 1), 0).xy;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// Where the vertex is under world wind state `ws` (direction xy, strength, time).
fn moved(v: VsIn, ws: vec4<f32>) -> vec3<f32> {
    let mat = u32(round(v.params.z * 255.0));
    let phase = v.params.x;
    let seed = u32(phase * 255.0) * 2654435761u + 0x51u;
    let xz = v.pos.xz;
    let push = push_at(xz);
    if (mat == 7u) {
        // Floating: downwind in the gusts (the spring overshoots back a little after one passes), a slow wander of its
        // own, a bob; the cursor shoves pads aside. Small: pads sit among others and near the bank.
        let w = wind_at_state(xz, seed, 0.0, 0.2, ws);
        let t = ws.w;
        let wander = vec2(sin(t * 0.21 + phase * 6.283), sin(t * 0.17 + phase * 13.0)) * 0.025;
        let d = w.bend.xz * 0.12 + wander + push * 0.22;
        let bob = sin(t * 1.15 + phase * 6.283) * 0.005 + w.gust * 0.004 * sin(t * 3.1 + phase * 20.0);
        return v.pos + vec3(d.x, bob, d.y);
    }
    // Rooted: bend grows with the square of the height above the foot (a stiff base, a supple top); cattails are
    // stiffer than grass. The vertex drops a little as it swings out so the stem keeps its length.
    let hh = v.params.w * SWAY_REF;
    let w = wind_at_state(xz, seed, 0.65, PLANT_H, ws);
    let k = hh * hh / PLANT_H;
    let d = (w.bend.xz * 0.8 + push * 0.7) * k;
    let drop = 0.5 * dot(d, d) / max(hh, 0.05);
    return v.pos + vec3(d.x, -drop, d.y);
}

@vertex
fn vs(v: VsIn) -> VsOut {
    var o: VsOut;
    let p = moved(v, gu.wind);
    let clip = frame.view_proj * vec4(p, 1.0);
    o.cur = clip;
    o.prev = frame.prev_view_proj * vec4(moved(v, gu.wind_prev), 1.0);
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.normal = v.normal;
    o.color = v.color;
    o.translucency = v.params.y;
    return o;
}

@vertex
fn vs_shadow(v: VsIn) -> @builtin(position) vec4<f32> {
    return frame.sun_view_proj * vec4(moved(v, gu.wind), 1.0);
}

struct GOut {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) vel: vec4<f32>,
};

@fragment
fn fs(i: VsOut, @builtin(front_facing) ff: bool) -> GOut {
    var n = normalize(i.normal);
    if (!ff) { n = -n; }
    var o: GOut;
    o.albedo = vec4(srgb_to_linear(i.color.rgb), i.color.a);
    o.normal = gb_pack(n, i.translucency);
    o.vel = select(vec4(MOTION_NONE, MOTION_NONE, 0.0, 0.0), motion(i.cur, i.prev), gu.quality.w > 0.5);
    return o;
}
