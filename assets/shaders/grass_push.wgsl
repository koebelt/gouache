// Grass push field (ADR-021): a world-anchored window around the focus storing, per texel, the horizontal
// displacement of a plant's top per unit height (xy) and its velocity (zw). Pushers (spheres: the editor cursor now,
// characters and objects later) lay the grass over, outward from their centre, at once; when they leave, each texel
// springs back with a little overshoot. The window scrolls in whole texels: `shift` re-addresses the previous state.

struct PushUniforms {
    area: vec4<f32>,          // origin x, origin z, texel (m), texels per side
    shift: vec4<f32>,         // previous-state offset in texels (x, z), dt (s), settle (1 = jump to the goal)
    count: vec4<f32>,         // x number of pushers, y number of impulses
    pushers: array<vec4<f32>, 8>, // x, y, z, radius (m)
    // Disturbances (ADR-030): x, z, radius (m), kick (velocity of the tip lean, 1/s) outward from the centre this
    // frame. Tools (brush strokes, undo/redo, placing props) flick the grass away; the spring brings it back.
    impulses: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> pu: PushUniforms;
@group(0) @binding(1) var t_prev: texture_2d<f32>;
@group(0) @binding(2) var t_out: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let n = u32(pu.area.w);
    if (gid.x >= n || gid.y >= n) { return; }
    let src = vec2<i32>(gid.xy) + vec2<i32>(pu.shift.xy);
    var prev = vec4(0.0);
    if (all(src >= vec2(0)) && all(src < vec2(i32(n)))) {
        prev = textureLoad(t_prev, src, 0);
    }
    let xz = pu.area.xy + (vec2<f32>(gid.xy) + 0.5) * pu.area.z;
    // Target: outward from each pusher, strongest at its rim (grass parts around a body), fading past 1.6 r.
    var goal = vec2(0.0);
    for (var k = 0u; k < u32(pu.count.x); k++) {
        let p = pu.pushers[k];
        let d = xz - p.xz;
        let dist = length(d);
        let r = max(p.w, 0.05);
        let f = 1.0 - smoothstep(r * 0.6, r * 1.6, dist);
        let out = select(vec2(0.0), d / max(dist, 1e-4), dist > 1e-4);
        // Inside the body the grass is pressed flat in the outward direction (strongest), outside it leans away.
        let amount = mix(1.6, 1.0, smoothstep(0.0, r, dist)) * f;
        let v = out * amount;
        if (dot(v, v) > dot(goal, goal)) { goal = v; }
    }
    var disp = prev.xy;
    var vel = prev.zw;
    let dt = min(pu.shift.z, 1.0 / 20.0);
    if (pu.shift.w > 0.5) {
        disp = goal;
        vel = vec2(0.0);
    } else if (dot(goal, goal) > dot(disp, disp) + 1e-4) {
        // Pressed: follow the pusher almost at once.
        let a = 1.0 - exp(-dt * 30.0);
        let next = mix(disp, goal, a);
        vel = (next - disp) / max(dt, 1e-4);
        disp = next;
    } else {
        // Released: damped spring back toward the goal (ζ ≈ 0.4: one small overshoot), substepped for stability.
        let k = 36.0;
        let c = 4.8;
        let h = dt / 2.0;
        for (var i = 0; i < 2; i++) {
            vel += ((goal - disp) * k - vel * c) * h;
            disp += vel * h;
        }
    }
    // Tool disturbances: a velocity kick outward from each centre, strongest over the inner disc, fading at the rim
    // (and toward the very centre, where "outward" has no direction). Still frames ignore them (they settle).
    if (pu.shift.w < 0.5) {
        for (var k = 0u; k < u32(pu.count.y); k++) {
            let im = pu.impulses[k];
            let d = xz - im.xy;
            let dist = length(d);
            let r = max(im.z, 0.1);
            let f = (1.0 - smoothstep(0.6 * r, 1.15 * r, dist)) * smoothstep(0.0, 0.25 * r, dist);
            vel += d / max(dist, 1e-4) * im.w * f;
        }
    }
    // Never lay a blade past flat.
    let dl = length(disp);
    if (dl > 1.6) { disp *= 1.6 / dl; }
    if (dot(disp, disp) < 1e-6 && dot(vel, vel) < 1e-6) {
        disp = vec2(0.0);
        vel = vec2(0.0);
    }
    textureStore(t_out, vec2<i32>(gid.xy), vec4(disp, vel));
}
