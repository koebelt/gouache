// Bloom pyramid upsample: dst = down[i] + tent3x3(up[i+1]). The chain therefore sums every level; the
// tonemap divides by the level count so bloom is an energy-conserving blur, mixed in by strength.
#import "common.wgsl"

@group(0) @binding(0) var t_down: texture_2d<f32>;
@group(0) @binding(1) var t_up: texture_2d<f32>;
@group(0) @binding(2) var s_lin: sampler;
@group(0) @binding(3) var out_dst: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(out_dst);
    if (any(gid.xy >= dims)) { return; }
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(dims);
    let s = 1.0 / vec2<f32>(textureDimensions(t_up));
    var u = textureSampleLevel(t_up, s_lin, uv, 0.0).rgb * 4.0;
    u += (textureSampleLevel(t_up, s_lin, uv + vec2(s.x, 0.0), 0.0).rgb
        + textureSampleLevel(t_up, s_lin, uv - vec2(s.x, 0.0), 0.0).rgb
        + textureSampleLevel(t_up, s_lin, uv + vec2(0.0, s.y), 0.0).rgb
        + textureSampleLevel(t_up, s_lin, uv - vec2(0.0, s.y), 0.0).rgb) * 2.0;
    u += textureSampleLevel(t_up, s_lin, uv + s, 0.0).rgb + textureSampleLevel(t_up, s_lin, uv - s, 0.0).rgb
        + textureSampleLevel(t_up, s_lin, uv + vec2(s.x, -s.y), 0.0).rgb
        + textureSampleLevel(t_up, s_lin, uv + vec2(-s.x, s.y), 0.0).rgb;
    let d = textureLoad(t_down, vec2<i32>(gid.xy), 0).rgb;
    textureStore(out_dst, vec2<i32>(gid.xy), vec4(d + u / 16.0, 1.0));
}
