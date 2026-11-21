// Halve a min-depth map: r = 2×2 min (blocker search), g = the near-centre texel's point depth (coarse filtering,
// ADR-049). Builds the mip chain 1024² → 32².
@group(0) @binding(0) var t_in: texture_2d<f32>;
@group(0) @binding(1) var t_half: texture_storage_2d<rg32float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (any(gid.xy >= textureDimensions(t_half))) { return; }
    let p = vec2<i32>(gid.xy * 2u);
    let m = min(min(textureLoad(t_in, p, 0).r, textureLoad(t_in, p + vec2(1, 0), 0).r),
                min(textureLoad(t_in, p + vec2(0, 1), 0).r, textureLoad(t_in, p + vec2(1, 1), 0).r));
    textureStore(t_half, vec2<i32>(gid.xy), vec4(m, textureLoad(t_in, p + vec2(1, 1), 0).g, 0.0, 0.0));
}
