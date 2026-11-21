// Shadow min-depth map (lighting optimisation, ADR-025): each texel holds the nearest depth (min, light space) of a
// 4×4 block of a 4096² sun shadow map. The PCSS blocker search reads this 1024² map: its taps spread over a disc up to
// 4 m wide (hundreds of full-res texels), which missed the cache on nearly every tap; the small map stays in cache.
// Min is conservative for "is there a blocker": a block containing any blocker reports it.
// Four gathers per thread (2×2 texels each); neighbouring threads read neighbouring blocks (coherent memory access).

@group(0) @binding(0) var t_src: texture_depth_2d;
@group(0) @binding(1) var s_point: sampler;
// r = block min (blocker search), g = the depth at the block centre: a plain coarser shadow map for filtering wide
// penumbrae without the min's darkening (ADR-049).
@group(0) @binding(2) var t_out: texture_storage_2d<rg32float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let out_dims = textureDimensions(t_out);
    if (any(gid.xy >= out_dims)) { return; }
    let inv = 1.0 / vec2<f32>(textureDimensions(t_src));
    // Block origin in source texels; each gather centre sits on the shared corner of a 2×2 quad.
    let o = vec2<f32>(gid.xy * 4u);
    let a = textureGather(t_src, s_point, (o + vec2(1.0, 1.0)) * inv);
    let b = textureGather(t_src, s_point, (o + vec2(3.0, 1.0)) * inv);
    let c = textureGather(t_src, s_point, (o + vec2(1.0, 3.0)) * inv);
    let d = textureGather(t_src, s_point, (o + vec2(3.0, 3.0)) * inv);
    let m4 = min(min(a, b), min(c, d));
    let m = min(min(m4.x, m4.y), min(m4.z, m4.w));
    let centre = textureLoad(t_src, vec2<i32>(gid.xy * 4u + 2u), 0);
    textureStore(t_out, vec2<i32>(gid.xy), vec4(m, centre, 0.0, 0.0));
}
