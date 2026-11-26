// One level of the occlusion depth pyramid (hzb.wgsl) from the previous: 2×2 minimum, edge texels repeated.
@group(0) @binding(0) var t_in: texture_2d<f32>;
@group(0) @binding(1) var t_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (any(gid.xy >= textureDimensions(t_out))) { return; }
    let last = vec2<i32>(textureDimensions(t_in)) - 1;
    let p = vec2<i32>(gid.xy * 2u);
    let m = min(
        min(textureLoad(t_in, min(p, last), 0).r, textureLoad(t_in, min(p + vec2(1, 0), last), 0).r),
        min(textureLoad(t_in, min(p + vec2(0, 1), last), 0).r, textureLoad(t_in, min(p + vec2(1, 1), last), 0).r),
    );
    textureStore(t_out, vec2<i32>(gid.xy), vec4(m, 0.0, 0.0, 0.0));
}
