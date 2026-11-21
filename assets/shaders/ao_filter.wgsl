// GTAO denoise (ADR-047), half resolution, after the temporal accumulation (ao_temporal.wgsl, ADR-048). Live frames: 5×5 B-spline-weighted blur of AO + bent normal, rejecting taps
// across depth discontinuities (relative view depth) and creases (normal similarity), using the shared half-res
// geometry. GTAO on live frames samples with interleaved-gradient noise on the half-res grid, which a 5×5 window
// averages evenly; without this the raw per-pixel AO noise survived TAA wherever the wind keeps grass moving and
// showed as crawling grain in shade. Still frames pass through (full accumulation averages the noise exactly).
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_ao: texture_2d<f32>;
@group(0) @binding(2) var t_geo: texture_2d<f32>;   // half-res: xyz normal, w view depth (0 = sky)
@group(0) @binding(3) var out_ao: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(out_ao));
    let hp = vec2<i32>(gid.xy);
    if (any(hp >= half)) { return; }
    let c = textureLoad(t_ao, hp, 0);
    let g = textureLoad(t_geo, hp, 0);
    if (frame.post.w < 0.5 || g.w <= 0.0) { textureStore(out_ao, hp, c); return; }
    let tol = 0.03 * g.w + 0.02;
    let k = array<f32, 5>(1.0, 4.0, 6.0, 4.0, 1.0);
    var ao = 0.0;
    var bent = vec3(0.0);
    var wsum = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = clamp(hp + vec2(x, y), vec2(0), half - 1);
            let gq = textureLoad(t_geo, q, 0);
            if (gq.w <= 0.0) { continue; }
            let w = k[x + 2] * k[y + 2] * exp(-abs(gq.w - g.w) / tol) * pow(max(dot(gq.xyz, g.xyz), 0.0), 8.0);
            let s = textureLoad(t_ao, q, 0);
            ao += s.r * w;
            bent += s.gba * w;
            wsum += w;
        }
    }
    if (wsum < 1e-4) { textureStore(out_ao, hp, c); return; }
    let bn = select(c.gba, normalize(bent), dot(bent, bent) > 1e-8);
    textureStore(out_ao, hp, vec4(ao / wsum, bn));
}
