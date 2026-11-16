// Edge-aware à-trous filter for SSGI (half res), run with steps 1, 2, 4. Weights: B3 spline x
// relative depth (plane distance along the centre normal) x normal similarity. Filtering fades as the
// temporal history grows, so converged still shots keep contact detail.
#import "common.wgsl"

struct FilterParams { step: i32, _p0: i32, _p1: i32, _p2: i32 };

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_src: texture_2d<f32>;
@group(0) @binding(2) var t_depth: texture_depth_2d;
@group(0) @binding(3) var t_normal: texture_2d<f32>;
@group(0) @binding(4) var out_dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var<uniform> fp: FilterParams;

fn world_at(hp: vec2<i32>, res: vec2<i32>) -> vec4<f32> {
    let px = min(hp * 2, res - 1);
    let d = textureLoad(t_depth, px, 0);
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    return vec4(world_from_depth(uv, max(d, 1e-7), frame.inv_view_proj), d);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(out_dst));
    let hp = vec2<i32>(gid.xy);
    if (any(hp >= half)) { return; }
    let res = vec2<i32>(frame.resolution.xy);
    let c = textureLoad(t_src, hp, 0);
    let cw = world_at(hp, res);
    if (cw.w <= 0.0) { textureStore(out_dst, hp, c); return; }
    let cn = normalize(textureLoad(t_normal, min(hp * 2, res - 1), 0).xyz);
    let dist = distance(cw.xyz, frame.camera_pos.xyz);
    let k = array<f32, 3>(0.375, 0.25, 0.0625);
    var sum = vec3(0.0);
    var wsum = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = clamp(hp + vec2(x, y) * fp.step, vec2(0), half - 1);
            let s = textureLoad(t_src, q, 0);
            let qw = world_at(q, res);
            if (qw.w <= 0.0) { continue; }
            let qn = normalize(textureLoad(t_normal, min(q * 2, res - 1), 0).xyz);
            let plane = abs(dot(qw.xyz - cw.xyz, cn)) / (0.01 * dist + 0.02);
            let wn = pow(max(dot(cn, qn), 0.0), 16.0);
            let w = k[abs(x)] * k[abs(y)] * exp(-plane) * wn;
            sum += s.rgb * w;
            wsum += w;
        }
    }
    let filtered = sum / max(wsum, 1e-5);
    // History length in alpha: young history -> full filter, converged -> mostly the centre value.
    let keep = clamp((c.a - 1.0) / 64.0, 0.0, 0.7);
    textureStore(out_dst, hp, vec4(mix(filtered, c.rgb, keep), c.a));
}
