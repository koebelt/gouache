// Edge-aware à-trous filter for SSGI (half res), run with steps 1, 2, 4. Weights: B3 spline x
// screen-space plane test on linear view depth (the centre's depth gradient predicts each tap) x normal
// similarity. Filtering fades as the temporal history grows, so converged still shots keep contact detail.
#import "common.wgsl"

struct FilterParams { step: i32, _p0: i32, _p1: i32, _p2: i32 };

@group(0) @binding(0) var t_src: texture_2d<f32>;
@group(0) @binding(1) var t_geo: texture_2d<f32>;   // half-res: xyz normal, w view depth (0 = sky)
@group(0) @binding(2) var out_dst: texture_storage_2d<rgba16float, write>;
@group(0) @binding(3) var<uniform> fp: FilterParams;

// Linear view depth of half-res texel hp (infinite reversed-Z: near / depth); 0 for sky.
fn view_z(hp: vec2<i32>, half: vec2<i32>) -> f32 {
    return textureLoad(t_geo, clamp(hp, vec2(0), half - 1), 0).w;
}

// One-sided depth derivative picking the smaller step (does not straddle silhouettes).
fn dz(zc: f32, zm: f32, zp: f32) -> f32 {
    let a = zc - zm;
    let b = zp - zc;
    return select(b, a, abs(a) < abs(b));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(out_dst));
    let hp = vec2<i32>(gid.xy);
    if (any(hp >= half)) { return; }
    let c = textureLoad(t_src, hp, 0);
    let cg = textureLoad(t_geo, hp, 0);
    let zc = cg.w;
    if (zc <= 0.0) { textureStore(out_dst, hp, c); return; }
    let cn = cg.xyz;
    let gx = dz(zc, view_z(hp - vec2(1, 0), half), view_z(hp + vec2(1, 0), half));
    let gy = dz(zc, view_z(hp - vec2(0, 1), half), view_z(hp + vec2(0, 1), half));
    let tol = 0.01 * zc + 0.02;
    let k = array<f32, 3>(0.375, 0.25, 0.0625);
    var sum = vec3(0.0);
    var wsum = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let o = vec2(x, y) * fp.step;
            let q = clamp(hp + o, vec2(0), half - 1);
            let qg = textureLoad(t_geo, q, 0);
            let zq = qg.w;
            if (zq <= 0.0) { continue; }
            let pred = zc + gx * f32(o.x) + gy * f32(o.y);
            let qn = qg.xyz;
            let wn = pow(max(dot(cn, qn), 0.0), 16.0);
            let w = k[abs(x)] * k[abs(y)] * exp(-abs(zq - pred) / tol) * wn;
            sum += textureLoad(t_src, q, 0).rgb * w;
            wsum += w;
        }
    }
    let filtered = sum / max(wsum, 1e-5);
    // History length in alpha: young history -> full filter, converged -> mostly the centre value.
    let keep = clamp((c.a - 1.0) / 64.0, 0.0, 0.7);
    textureStore(out_dst, hp, vec4(mix(filtered, c.rgb, keep), c.a));
}
