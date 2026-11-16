// Bloom pyramid downsample (13-tap, Jimenez 2014 "next-gen post" pattern): src level -> next level at half size.
// The 13 taps are bilinear fetches of the source, which suppresses fireflies and aliasing in the pyramid.
#import "common.wgsl"

@group(0) @binding(0) var t_src: texture_2d<f32>;
@group(0) @binding(1) var s_lin: sampler;
@group(0) @binding(2) var out_dst: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(out_dst);
    if (any(gid.xy >= dims)) { return; }
    let texel = 1.0 / vec2<f32>(textureDimensions(t_src));
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(dims);
    let s = texel;
    let a = textureSampleLevel(t_src, s_lin, uv + s * vec2(-2.0, -2.0), 0.0).rgb;
    let b = textureSampleLevel(t_src, s_lin, uv + s * vec2(0.0, -2.0), 0.0).rgb;
    let c = textureSampleLevel(t_src, s_lin, uv + s * vec2(2.0, -2.0), 0.0).rgb;
    let d = textureSampleLevel(t_src, s_lin, uv + s * vec2(-2.0, 0.0), 0.0).rgb;
    let e = textureSampleLevel(t_src, s_lin, uv, 0.0).rgb;
    let f = textureSampleLevel(t_src, s_lin, uv + s * vec2(2.0, 0.0), 0.0).rgb;
    let g = textureSampleLevel(t_src, s_lin, uv + s * vec2(-2.0, 2.0), 0.0).rgb;
    let h = textureSampleLevel(t_src, s_lin, uv + s * vec2(0.0, 2.0), 0.0).rgb;
    let i = textureSampleLevel(t_src, s_lin, uv + s * vec2(2.0, 2.0), 0.0).rgb;
    let j = textureSampleLevel(t_src, s_lin, uv + s * vec2(-1.0, -1.0), 0.0).rgb;
    let k = textureSampleLevel(t_src, s_lin, uv + s * vec2(1.0, -1.0), 0.0).rgb;
    let l = textureSampleLevel(t_src, s_lin, uv + s * vec2(-1.0, 1.0), 0.0).rgb;
    let m = textureSampleLevel(t_src, s_lin, uv + s * vec2(1.0, 1.0), 0.0).rgb;
    var o = e * 0.125 + (a + c + g + i) * 0.03125 + (b + d + f + h) * 0.0625 + (j + k + l + m) * 0.125;
    textureStore(out_dst, vec2<i32>(gid.xy), vec4(max(o, vec3(0.0)), 1.0));
}
