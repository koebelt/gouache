// Temporal accumulation (TAA core). Reprojects history with the previous view-projection,
// clamps it to the current 3x3 neighbourhood in YCoCg, then blends.
// For still headless shots (debug.y = accumulated frame count) it converges to a true average.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_cur: texture_2d<f32>;
@group(0) @binding(2) var t_hist: texture_2d<f32>;
@group(0) @binding(3) var t_depth: texture_depth_2d;
@group(0) @binding(4) var s_lin: sampler;
@group(0) @binding(5) var out_hist: texture_storage_2d<rgba16float, write>;
// Motion vectors of moving foliage (ADR-048): rg previous minus current uv, a = 1 where valid.
@group(0) @binding(6) var t_vel: texture_2d<f32>;

fn to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3(c.x * 0.25 + c.y * 0.5 + c.z * 0.25, c.x * 0.5 - c.z * 0.5, -c.x * 0.25 + c.y * 0.5 - c.z * 0.25);
}

fn from_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

// Catmull-Rom history sample with 5 bilinear taps (corners dropped): keeps the history sharp under motion,
// where repeated bilinear resampling would soften it a little every frame.
fn sample_catmull_rom(uv: vec2<f32>) -> vec3<f32> {
    let size = frame.resolution.xy;
    let pos = uv * size;
    let c = floor(pos - 0.5) + 0.5;
    let f = pos - c;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let o12 = w2 / w12;
    let t0 = (c - 1.0) / size;
    let t3 = (c + 2.0) / size;
    let t12 = (c + o12) / size;
    var r = textureSampleLevel(t_hist, s_lin, vec2(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t12.x, t12.y), 0.0).rgb * (w12.x * w12.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    let wsum = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(r / wsum, vec3(0.0));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let res = vec2<u32>(frame.resolution.xy);
    if (any(gid.xy >= res)) { return; }
    let px = vec2<i32>(gid.xy);
    let cur = textureLoad(t_cur, px, 0).rgb;
    let n = frame.debug.y;
    if (n == 0u) { textureStore(out_hist, px, vec4(cur, 1.0)); return; }

    let uv = (vec2<f32>(gid.xy) + 0.5) * frame.resolution.zw;
    let depth = textureLoad(t_depth, px, 0);
    let world = world_from_depth(uv, max(depth, 1e-7), frame.inv_view_proj);
    let pc = frame.prev_view_proj * vec4(world, 1.0);
    // `world` is this frame's jittered sample, whose unjittered screen position is the pixel centre minus the jitter;
    // the history is unjittered (Halton offsets average out), so shift the lookup back by the jitter. Without this
    // the history was re-sampled at a different sub-pixel offset every frame and the image wandered (ADR-045).
    let jit_uv = vec2(frame.jitter.x, -frame.jitter.y) * 0.5;
    var puv = vec2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5) + jit_uv * frame.quality2.w;
    // Swaying grass and flowers carry their own motion (wind), which the camera reprojection does not know.
    let mv = textureLoad(t_vel, px, 0);
    if (has_motion(mv)) { puv = uv + mv.xy + jit_uv * (frame.quality2.w - 1.0); }
    let still_cam = frame.debug.z == 1u;
    // Still camera: no reprojection (re-sampling every frame would blur cumulatively).
    let hist = select(sample_catmull_rom(puv), textureLoad(t_hist, px, 0).rgb, still_cam);

    // Neighbourhood clamp (variance clipping).
    var m1 = vec3(0.0);
    var m2 = vec3(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(px + vec2(x, y), vec2(0), vec2<i32>(res) - 1);
            let c = to_ycocg(textureLoad(t_cur, q, 0).rgb);
            m1 += c;
            m2 += c * c;
        }
    }
    m1 /= 9.0;
    let sigma = sqrt(max(m2 / 9.0 - m1 * m1, vec3(0.0)));
    // Still camera accumulates freely (true average); moving camera clamps tightly.
    let still = still_cam;
    let k = select(frame.quality2.z, 64.0, still);
    let hc = clamp(to_ycocg(hist), m1 - k * sigma, m1 + k * sigma);
    let off = !still && (any(puv < vec2(0.0)) || any(puv > vec2(1.0)));
    var alpha = select(frame.quality2.y, 1.0 / f32(n + 1u), still);
    if (off) { alpha = 1.0; }
    let outc = mix(from_ycocg(hc), cur, alpha);
    textureStore(out_hist, px, vec4(outc, 1.0));
}

// Temporal upscaling (TAAU, ADR-050): the history, and this pass, run at the output resolution while the scene renders
// at `resolution`. Each output pixel gathers the 3×3 nearest current samples at their true (unjittered) positions,
// weighted by distance in output pixels: the Halton jitter moves the samples over every output pixel across frames,
// so the accumulated image resolves output-resolution detail. The history is reprojected from the closest depth of
// that 3×3 (or the foliage motion vector), clamped to the samples' neighbourhood, and blended by how close the
// nearest sample came (confidence). Still frames accumulate a confidence-weighted average (alpha = total weight).
const TAAU_SIGMA: f32 = 0.47; // output pixels

fn sample_catmull_rom_out(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(t_hist));
    let pos = uv * size;
    let c = floor(pos - 0.5) + 0.5;
    let f = pos - c;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (c - 1.0) / size;
    let t3 = (c + 2.0) / size;
    let t12 = (c + w2 / w12) / size;
    var r = textureSampleLevel(t_hist, s_lin, vec2(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t12.x, t12.y), 0.0).rgb * (w12.x * w12.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y);
    r += textureSampleLevel(t_hist, s_lin, vec2(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    let wsum = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(r / wsum, vec3(0.0));
}

@compute @workgroup_size(8, 8)
fn main_up(@builtin(global_invocation_id) gid: vec3<u32>) {
    let ores = vec2<u32>(frame.out_res.xy);
    if (any(gid.xy >= ores)) { return; }
    let opx = vec2<i32>(gid.xy);
    let uv_o = (vec2<f32>(gid.xy) + 0.5) * frame.out_res.zw;
    let ires = vec2<i32>(frame.resolution.xy);
    // Jitter in internal pixels (y down): the raster pixel q holds the point whose unjittered position is q - jpx.
    let jpx = vec2(frame.jitter.x, -frame.jitter.y) * 0.5 * frame.resolution.xy;
    let p = uv_o * frame.resolution.xy - 0.5;
    let base = vec2<i32>(round(p + jpx));
    let ratio = frame.out_res.xy * frame.resolution.zw;
    var csum = vec3(0.0);
    var wsum = 0.0;
    var wmax = 0.0;
    var m1 = vec3(0.0);
    var m2 = vec3(0.0);
    var best_d = 0.0;
    var best_q = clamp(base, vec2(0), ires - 1);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(base + vec2(x, y), vec2(0), ires - 1);
            let c = textureLoad(t_cur, q, 0).rgb;
            let yc = to_ycocg(c);
            m1 += yc;
            m2 += yc * yc;
            let d = (vec2<f32>(q) - jpx - p) * ratio;
            let w = exp(-0.5 * dot(d, d) / (TAAU_SIGMA * TAAU_SIGMA));
            csum += c * w;
            wsum += w;
            wmax = max(wmax, w);
            let dq = textureLoad(t_depth, q, 0);
            if (dq > best_d) { best_d = dq; best_q = q; }
        }
    }
    let cur = select(textureLoad(t_cur, best_q, 0).rgb, csum / wsum, wsum > 1e-5);
    let n = frame.debug.y;
    if (n == 0u) { textureStore(out_hist, opx, vec4(cur, wmax)); return; }
    let still_cam = frame.debug.z == 1u;
    var hist4 = textureLoad(t_hist, opx, 0);
    var off = false;
    var mv_out = vec2(0.0);
    if (!still_cam) {
        // Reproject from the closest surface of the 3×3 (thin foreground edges keep their own motion).
        let uvq = (vec2<f32>(best_q) + 0.5) * frame.resolution.zw;
        let world = world_from_depth(uvq, max(best_d, 1e-7), frame.inv_view_proj);
        let pc = frame.prev_view_proj * vec4(world, 1.0);
        let j_uv = vec2(frame.jitter.x, -frame.jitter.y) * 0.5;
        var mv = vec2(pc.x / pc.w * 0.5 + 0.5, 0.5 - pc.y / pc.w * 0.5) - (uvq - j_uv);
        let vel = textureLoad(t_vel, best_q, 0);
        if (has_motion(vel)) { mv = vel.xy; }
        let huv = uv_o + mv;
        mv_out = mv * frame.out_res.xy;
        off = any(huv < vec2(0.0)) || any(huv > vec2(1.0));
        hist4 = vec4(sample_catmull_rom_out(huv), hist4.a);
    }
    m1 /= 9.0;
    let sigma = sqrt(max(m2 / 9.0 - m1 * m1, vec3(0.0)));
    let k = select(frame.quality2.z, 64.0, still_cam);
    let hc = from_ycocg(clamp(to_ycocg(hist4.rgb), m1 - k * sigma, m1 + k * sigma));
    if (still_cam) {
        let wh = hist4.a;
        let outc = (hc * wh + cur * wmax) / max(wh + wmax, 1e-5);
        textureStore(out_hist, opx, vec4(outc, min(wh + wmax, 4096.0)));
        return;
    }
    // More of the new frame the faster the image moves (output px/frame): resampling the history every frame softens
    // it, and with sparse samples per output pixel the base blend alone kept motion ~25 % soft (stability: sharpness
    // 0.745 → 0.871 at 50 %).
    var alpha = (frame.quality2.y + min(length(mv_out) * 0.1, 0.45)) * wmax;
    if (off) { alpha = 1.0; }
    // Live frames keep a moderate confidence so a following still accumulation starts from this image.
    textureStore(out_hist, opx, vec4(mix(hc, cur, alpha), 8.0));
}
