// Mean sunlit fraction of the visible (non-sky) surfaces, for shadow-aware exposure (CLEANROOM
// LIGHTING_AND_TIME §8). One workgroup of 256 threads over a strided 160x90 grid of the radiance target
// (alpha = sunlit factor written by lighting); result smoothed over time in a tiny storage buffer.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_radiance: texture_2d<f32>;
@group(0) @binding(2) var t_depth: texture_depth_2d;
@group(0) @binding(3) var<storage, read_write> exposure: array<vec4<f32>, 1>;

const GX: u32 = 160u;
const GY: u32 = 90u;

var<workgroup> sums: array<vec2<f32>, 256>;

@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) li: u32) {
    let res = vec2<f32>(frame.resolution.xy);
    var acc = vec2(0.0);
    for (var i = li; i < GX * GY; i += 256u) {
        let g = vec2<f32>(f32(i % GX) + 0.5, f32(i / GX) + 0.5);
        let px = vec2<i32>(g / vec2(f32(GX), f32(GY)) * res);
        if (textureLoad(t_depth, px, 0) > 0.0) {
            acc += vec2(textureLoad(t_radiance, px, 0).a, 1.0);
        }
    }
    sums[li] = acc;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if (li < s) { sums[li] += sums[li + s]; }
        workgroupBarrier();
    }
    if (li == 0u) {
        let mean = select(0.5, sums[0].x / sums[0].y, sums[0].y > 0.0);
        let prev = exposure[0].x;
        // First frame (or after a reset) takes the value directly; then a short exponential window.
        let first = frame.debug.y == 0u || prev < 0.0;
        exposure[0] = vec4(select(mix(prev, mean, 0.1), mean, first), mean, 0.0, 0.0);
    }
}
