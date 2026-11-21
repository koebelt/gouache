// Sun-visibility denoise (ADR-045). Live frames: 3×3 tent over the PCSS mask, weighted by view depth (relative, wider
// on grazing surfaces), normal similarity and material (canopy vs not), so penumbrae stay where they are and blades
// keep their own shadow; interleaved-gradient noise spreads the rotations evenly over any 3×3, so this removes most
// of the per-pixel pattern before TAA. Still frames (shots, idle editor) pass through: full accumulation averages
// the noise exactly.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_raw: texture_2d<f32>;
@group(0) @binding(2) var t_depth: texture_depth_2d;
@group(0) @binding(3) var t_normal: texture_2d<f32>;
@group(0) @binding(4) var out_sun: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let res = vec2<i32>(frame.resolution.xy);
    let px = vec2<i32>(gid.xy);
    if (any(px >= res)) { return; }
    let c = textureLoad(t_raw, px, 0).r;
    let depth = textureLoad(t_depth, px, 0);
    if (frame.quality.x < 0.5 || depth <= 0.0) { textureStore(out_sun, px, vec4(c)); return; }
    let zc = frame.camera_pos.w / depth;
    let nt = gb_unpack(textureLoad(t_normal, px, 0));
    let n = normalize(nt.xyz);
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let v = normalize(frame.camera_pos.xyz - world_from_depth(uv, depth, frame.inv_view_proj));
    let tol = (0.015 * zc + 0.01) / max(abs(dot(n, v)), 0.15);
    var sum = 0.0;
    var wsum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(px + vec2(x, y), vec2(0), res - 1);
            let dq = textureLoad(t_depth, q, 0);
            if (dq <= 0.0) { continue; }
            let nq = gb_unpack(textureLoad(t_normal, q, 0));
            let k = f32((2 - abs(x)) * (2 - abs(y)));
            let same = select(0.0, 1.0, abs(nq.a - nt.a) < 0.05);
            let w = k * same * exp(-abs(frame.camera_pos.w / dq - zc) / tol)
                * pow(max(dot(normalize(nq.xyz), n), 0.0), 8.0);
            sum += textureLoad(t_raw, q, 0).r * w;
            wsum += w;
        }
    }
    textureStore(out_sun, px, vec4(select(c, sum / wsum, wsum > 1e-4)));
}
