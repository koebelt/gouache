// SSGI temporal accumulation (half res). Reprojects the history with prev_view_proj and accepts it only
// where the stored clip-space depth of the previous frame agrees (disocclusion test). The history
// length lives in alpha: a still camera converges to a true average, a moving one keeps a short window.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_raw: texture_2d<f32>;
@group(0) @binding(2) var t_depth: texture_depth_2d;
@group(0) @binding(3) var t_hist: texture_2d<f32>;
@group(0) @binding(4) var t_hist_depth: texture_2d<f32>;
@group(0) @binding(5) var out_hist: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var out_depth: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(out_hist));
    let hp = vec2<i32>(gid.xy);
    if (any(hp >= half)) { return; }
    let res = vec2<i32>(frame.resolution.xy);
    let px = min(hp * 2, res - 1);
    let depth = textureLoad(t_depth, px, 0);
    let raw = textureLoad(t_raw, hp, 0).rgb;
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
        let puv = vec2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
        // Nearest half-res history texel (history is smooth; bilinear would mix across edges).
        let php = vec2<i32>(floor(puv * vec2<f32>(half)));
        if (all(php >= vec2(0)) && all(php < half)) {
            let prev_w = textureLoad(t_hist_depth, php, 0).r;
            if (prev_w > 0.0 && abs(prev_w - pc.w) < 0.03 * pc.w + 0.05) {
                let h = textureLoad(t_hist, php, 0);
                hist = h.rgb;
                n_hist = h.a;
            }
        }
    }
    let still = frame.debug.z == 1u;
    let max_n = select(24.0, 4096.0, still);
    let n = min(n_hist + 1.0, max_n);
    let outc = mix(hist, raw, 1.0 / n);
    textureStore(out_hist, hp, vec4(outc, n));
    textureStore(out_depth, hp, vec4(cur_w, 0.0, 0.0, 0.0));
}
