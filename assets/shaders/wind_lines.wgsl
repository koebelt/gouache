// Wind lines (ADR-021): thin white streaks that ride the wind near the focus, drawn over the tonemapped image (they
// are a readable sign of the wind, not lit geometry) and depth-tested against the scene. Stateless: each of up to
// `gu.wind3.z` slots lives a few seconds, re-spawning at a hashed place upwind of the focus each cycle. A line draws
// on from its head, travels downwind with a gentle meander, some curl through one vertical loop, then it erases from
// its tail. Count follows the wind's strength and the look's `lines` amount.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var t_height: texture_2d<f32>;
// Scene depth at the internal resolution: the lines draw on the output image (temporal upscaling may make it larger),
// so the depth test is manual (ADR-050).
@group(0) @binding(3) var t_depth: texture_depth_2d;

const SEGS: u32 = 56u;

fn ground_at(xz: vec2<f32>) -> f32 {
    let n = gu.grid.w;
    let g = clamp((xz - gu.grid.xy) / gu.grid.z, vec2(0.0), vec2(n - 1.001));
    let i = vec2<i32>(floor(g));
    let f = fract(g);
    let a = textureLoad(t_height, i, 0).r;
    let b = textureLoad(t_height, i + vec2(1, 0), 0).r;
    let c = textureLoad(t_height, i + vec2(0, 1), 0).r;
    let d = textureLoad(t_height, i + vec2(1, 1), 0).r;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

struct Line {
    start: vec3<f32>,
    dir: vec3<f32>,
    perp: vec3<f32>,
    travel: f32,
    meander: f32,
    phase: f32,
    loop_at: f32,   // distance along the path where the loop starts (< 0: no loop)
    loop_r: f32,
};

// Path position at distance `s` along the line.
fn path(l: Line, s: f32) -> vec3<f32> {
    var p = l.start + l.dir * s;
    p += l.perp * l.meander * sin(s * 0.45 + l.phase);
    p += vec3(0.0, 0.25 * l.meander * sin(s * 0.7 + l.phase * 1.7), 0.0);
    if (l.loop_at >= 0.0) {
        // Prolate cycloid: the forward speed over the loop is below the circle's, so the line curls back over itself.
        let len = 6.2831853 * l.loop_r * 0.45;
        let a = clamp((s - l.loop_at) / len, 0.0, 1.0);
        let ang = 6.2831853 * a;
        p += l.dir * (-l.loop_r * sin(ang)) + vec3(0.0, l.loop_r * (1.0 - cos(ang)), 0.0);
    }
    return p;
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) alpha: f32,
    @location(1) across: f32,
};

@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var o: VsOut;
    o.clip = vec4(0.0, 0.0, -1.0, 1.0);
    o.alpha = 0.0;
    o.across = 0.0;
    let strength = gu.wind.z;
    if (gu.wind3.x <= 0.0 || strength < 0.05 || f32(iid) >= gu.wind3.z) { return o; }
    let h = ghash(iid * 0x9e3779b9u + 0x51u);
    let life = 3.4 + 1.8 * g01(h);
    let clock = gu.wind.w / life + g01(ghash(h ^ 0x2u));
    let cycle = u32(floor(clock));
    let u = fract(clock);
    let hk = ghash(h ^ (cycle * 0x85ebca6bu));
    // Not every slot is alive each cycle: fewer lines in light wind.
    if (g01(hk ^ 0x3u) > clamp(strength * 1.6, 0.0, 1.0) * 0.85) { return o; }
    let dir2 = normalize(vec2(gu.wind.x, gu.wind.y));
    let focus = gu.area.xy;
    let fdist = frame.post.y;
    let spread = clamp(3.0 + 0.5 * fdist, 5.0, 40.0);
    var l: Line;
    l.dir = vec3(dir2.x, 0.0, dir2.y);
    l.perp = vec3(-dir2.y, 0.0, dir2.x);
    let speed = 2.5 + 4.0 * strength;
    l.travel = speed * life;
    let r = sqrt(g01(hk ^ 0x4u)) * spread;
    let a = g01(hk ^ 0x5u) * 6.2831853;
    let sxz = focus + vec2(cos(a), sin(a)) * r - dir2 * l.travel * 0.5;
    let lift = mix(0.3, 2.2, g01(hk ^ 0x6u)) * clamp(fdist / 15.0, 1.0, 4.0);
    // Ride above the ground under the middle of the path (lines don't follow every bump).
    let mid = sxz + dir2 * l.travel * 0.5;
    let y = max(ground_at(sxz), ground_at(mid)) + lift;
    l.start = vec3(sxz.x, y, sxz.y);
    l.meander = mix(0.15, 0.6, g01(hk ^ 0x7u)) * clamp(fdist / 15.0, 1.0, 3.0);
    l.phase = g01(hk ^ 0x8u) * 6.2831853;
    l.loop_r = mix(0.25, 0.55, g01(hk ^ 0x9u)) * clamp(fdist / 15.0, 1.0, 3.0);
    l.loop_at = select(-1.0, l.travel * mix(0.35, 0.6, g01(hk ^ 0xau)), g01(hk ^ 0xbu) < 0.4);
    // Draw on from the head, erase from the tail: the trail is ~1/6 of the travel at most (2-3 m).
    let head = l.travel * clamp(u / 0.85, 0.0, 1.0);
    let tail = l.travel * clamp((u - 0.15) / 0.85, 0.0, 1.0);
    let j = vid / 2u;
    let v = f32(j) / f32(SEGS);
    let s = mix(tail, head, v);
    let p = path(l, s);
    let tng = normalize(path(l, s + 0.05) - p + vec3(1e-5, 0.0, 0.0));
    let to_cam = normalize(frame.camera_pos.xyz - p);
    let side = normalize(cross(tng, to_cam) + vec3(0.0, 1e-5, 0.0));
    let taper = sin(3.14159265 * v);
    // ~1 cm wide near, ~1.3 px at most distances: a fine pen stroke.
    let c0 = frame.view_proj * vec4(p, 1.0);
    let c1 = frame.view_proj * vec4(p + side * 0.01, 1.0);
    let px = length((c1.xy / c1.w - c0.xy / c0.w) * frame.resolution.xy * 0.5);
    let want_px = px * clamp(1.3 / max(px, 1e-3), 1.0, 8.0);
    // Rasterised at least 2 px wide with the ink spread thinner (coverage as alpha): thinner aliased strokes break into
    // dashes, worst when a reduced render scale upscales them (ADR-044).
    let draw_px = max(want_px, gu.quality.z);
    let width = 0.01 * draw_px / max(px, 1e-3) * (0.3 + 0.7 * taper);
    let sgn = select(-1.0, 1.0, (vid & 1u) == 1u);
    o.clip = frame.view_proj * vec4(p + side * sgn * width, 1.0);
    // Lines keep away from the lens (a streak across the screen reads as a scratch, not wind).
    let fade_cam = smoothstep(0.35, 0.7, distance(frame.camera_pos.xyz, p) / max(fdist, 1.0));
    o.alpha = 0.6 * pow(taper, 0.6) * gu.wind3.y * fade_cam * smoothstep(0.05, 0.25, strength) * want_px / draw_px;
    o.across = sgn;
    return o;
}

@fragment
fn fs(i: VsOut) -> @location(0) vec4<f32> {
    let ip = min(vec2<i32>(i.clip.xy * frame.resolution.xy * frame.out_res.zw), vec2<i32>(frame.resolution.xy) - 1);
    if (i.clip.z <= textureLoad(t_depth, ip, 0)) { discard; }
    let a = i.alpha * (1.0 - i.across * i.across * 0.6);
    // Premultiplied, display-referred white (drawn after tonemapping).
    return vec4(vec3(0.97, 0.98, 1.0) * a, a);
}
