// Depth pyramid for occlusion culling (perf, ADR-098): level 0 holds, per 2×2 block of a depth target, the farthest
// depth; each further level halves the previous one the same way (hzb_halve.wgsl). Depth is stored "nearer =
// larger" (`sign`: 1 for the camera's reversed Z, -1 for a sun cascade), so farthest is always the minimum. A texel
// past the source edge repeats the edge texel, which stays inside the block's footprint: every level is conservative.
@group(0) @binding(0) var t_depth: texture_depth_2d;
@group(0) @binding(1) var t_out: texture_storage_2d<r32float, write>;
// x: sign.
@group(0) @binding(2) var<uniform> hp: vec4<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (any(gid.xy >= textureDimensions(t_out))) { return; }
    let last = vec2<i32>(textureDimensions(t_depth)) - 1;
    let p = vec2<i32>(gid.xy * 2u);
    let k = hp.x;
    let m = min(
        min(k * textureLoad(t_depth, min(p, last), 0), k * textureLoad(t_depth, min(p + vec2(1, 0), last), 0)),
        min(k * textureLoad(t_depth, min(p + vec2(0, 1), last), 0), k * textureLoad(t_depth, min(p + vec2(1, 1), last), 0)),
    );
    textureStore(t_out, vec2<i32>(gid.xy), vec4(m, 0.0, 0.0, 0.0));
}
