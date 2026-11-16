// Present: copy the renderer's display-encoded LDR output to the swapchain (non-sRGB view) with a
// fullscreen triangle. Nearest sampling: the output already matches the window size.
@group(0) @binding(0) var t_src: texture_2d<f32>;

struct VsOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let uv = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VsOut;
    o.pos = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs(i: VsOut) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(t_src));
    let px = clamp(vec2<i32>(i.pos.xy), vec2(0), dims - 1);
    return vec4(textureLoad(t_src, px, 0).rgb, 1.0);
}
