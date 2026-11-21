// GTAO temporal accumulation (ADR-048), half resolution, live frames only. GTAO samples few directions per frame and
// TAA alone keeps ~10 % of each frame, so on thin grass blades (where the spatial denoise finds few same-surface
// neighbours) the AO noise still showed as streaky grain. History is reprojected with the camera, or with the foliage
// motion vectors where present, accepted when the stored view depth agrees, and averaged over up to 16 frames.
// Still frames (and the denoise off) pass through: full accumulation averages them exactly (shots unchanged).
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_raw: texture_2d<f32>;
@group(0) @binding(2) var t_depth: texture_depth_2d;
@group(0) @binding(3) var t_hist: texture_2d<f32>;
@group(0) @binding(4) var t_hdepth: texture_2d<f32>;   // r previous view depth (clip w), g history length
@group(0) @binding(5) var out_hist: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var out_hdepth: texture_storage_2d<rg32float, write>;
@group(0) @binding(7) var t_vel: texture_2d<f32>;

const MAX_N: f32 = 16.0;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(out_hist));
    let hp = vec2<i32>(gid.xy);
    if (any(hp >= half)) { return; }
    let res = vec2<i32>(frame.resolution.xy);
    let px = lowres_px(hp, frame.lowres.x, frame.resolution.xy);
    let raw = textureLoad(t_raw, hp, 0);
    let depth = textureLoad(t_depth, px, 0);
    if (depth <= 0.0) {
        textureStore(out_hist, hp, raw);
        textureStore(out_hdepth, hp, vec4(0.0));
        return;
    }
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    let cur_w = (frame.view_proj * vec4(world, 1.0)).w;
    if (frame.post.w < 0.5) {
        textureStore(out_hist, hp, raw);
        textureStore(out_hdepth, hp, vec4(cur_w, 1.0, 0.0, 0.0));
        return;
    }
    let pc = frame.prev_view_proj * vec4(world, 1.0);
    var puv = vec2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5);
    var expect_w = pc.w;
    let mv = textureLoad(t_vel, px, 0);
    if (has_motion(mv)) { puv = uv + mv.xy; expect_w = cur_w; }
    var hist = raw;
    var n_hist = 0.0;
    let php = vec2<i32>(floor(puv * vec2<f32>(half)));
    if (all(php >= vec2(0)) && all(php < half)) {
        let hd = textureLoad(t_hdepth, php, 0);
        if (hd.x > 0.0 && abs(hd.x - expect_w) < 0.03 * expect_w + 0.05) {
            hist = textureLoad(t_hist, php, 0);
            n_hist = hd.y;
        }
    }
    let n = min(n_hist + 1.0, MAX_N);
    let a = 1.0 / n;
    let ao = mix(hist.r, raw.r, a);
    let bent = mix(hist.gba, raw.gba, a);
    textureStore(out_hist, hp, vec4(ao, select(raw.gba, normalize(bent), dot(bent, bent) > 1e-8)));
    textureStore(out_hdepth, hp, vec4(cur_w, n, 0.0, 0.0));
}
