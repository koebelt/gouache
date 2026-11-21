// SSGI temporal accumulation (half res). Reprojects the history with prev_view_proj and accepts it only
// where the stored clip-space depth of the previous frame agrees (disocclusion test). The history
// length lives in alpha: a still camera converges to a true average, a moving one keeps a short window.
// Pixels the checkerboard trace skipped this frame (moving only, ADR-044; their raw texel is stale) keep their history
// unchanged, or without history take the mean of their traced 4-neighbours as a first sample.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_raw: texture_2d<f32>;
@group(0) @binding(2) var t_depth: texture_depth_2d;
@group(0) @binding(3) var t_hist: texture_2d<f32>;
@group(0) @binding(4) var t_hist_depth: texture_2d<f32>;
@group(0) @binding(5) var out_hist: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var out_depth: texture_storage_2d<r32float, write>;
// Motion vectors of moving foliage (ADR-048).
@group(0) @binding(7) var t_vel: texture_2d<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(out_hist));
    let hp = vec2<i32>(gid.xy);
    if (any(hp >= half)) { return; }
    let res = vec2<i32>(frame.resolution.xy);
    let px = lowres_px(hp, frame.lowres.x, frame.resolution.xy);
    let depth = textureLoad(t_depth, px, 0);
    var raw = textureLoad(t_raw, hp, 0).rgb;
    let skipped = frame.post.z > 0.5 && ((u32(hp.x + hp.y) + u32(frame.jitter.z)) & 1u) == 1u;
    if (depth <= 0.0) {
        textureStore(out_hist, hp, vec4(0.0));
        textureStore(out_depth, hp, vec4(0.0));
        return;
    }
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    let cur_w = (frame.view_proj * vec4(world, 1.0)).w;

    var n_hist = 0.0;
    var hist = vec3(0.0);
    if (frame.debug.y > 0u) {
        let pc = frame.prev_view_proj * vec4(world, 1.0);
        var puv = vec2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
        var prev_w_expected = pc.w;
        let mv = textureLoad(t_vel, px, 0);
        if (has_motion(mv)) { puv = uv + mv.xy; prev_w_expected = cur_w; }
        // Nearest half-res history texel (history is smooth; bilinear would mix across edges).
        let php = vec2<i32>(floor(puv * vec2<f32>(half)));
        if (all(php >= vec2(0)) && all(php < half)) {
            let prev_w = textureLoad(t_hist_depth, php, 0).r;
            if (prev_w > 0.0 && abs(prev_w - prev_w_expected) < 0.03 * prev_w_expected + 0.05) {
                let h = textureLoad(t_hist, php, 0);
                hist = h.rgb;
                n_hist = h.a;
            }
        }
    }
    let still = frame.debug.z == 1u;
    let max_n = select(24.0, 4096.0, still);
    if (skipped) {
        if (n_hist > 0.0) {
            textureStore(out_hist, hp, vec4(hist, min(n_hist, max_n)));
            textureStore(out_depth, hp, vec4(cur_w, 0.0, 0.0, 0.0));
            return;
        }
        var sum = vec3(0.0);
        var cnt = 0.0;
        for (var k = 0; k < 4; k++) {
            let q = hp + array<vec2<i32>, 4>(vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1))[k];
            if (any(q < vec2(0)) || any(q >= half)) { continue; }
            if (textureLoad(t_depth, lowres_px(q, frame.lowres.x, frame.resolution.xy), 0) <= 0.0) { continue; }
            sum += textureLoad(t_raw, q, 0).rgb;
            cnt += 1.0;
        }
        raw = sum / max(cnt, 1.0);
        n_hist = 0.0;
    }
    let n = min(n_hist + 1.0, max_n);
    let outc = mix(hist, raw, 1.0 / n);
    textureStore(out_hist, hp, vec4(outc, n));
    textureStore(out_depth, hp, vec4(cur_w, 0.0, 0.0, 0.0));
}
