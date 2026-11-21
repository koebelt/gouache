// Present: the renderer's display-encoded LDR output to the swapchain (non-sRGB view) with a fullscreen triangle.
// The scene may render below the window resolution (render scale, ADR-044): Catmull-Rom upscale from 5 bilinear taps
// (sharper than bilinear, no extra pass), or bilinear (`fs_soft`, ADR-046: softer, hides grain). At scale 1 every
// sample lands on a texel centre and both are an exact copy.
@group(0) @binding(0) var t_src: texture_2d<f32>;
@group(0) @binding(1) var s_lin: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let uv = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VsOut;
    o.pos = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2(uv.x, 1.0 - uv.y);
    return o;
}

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(t_src, s_lin, uv, 0.0).rgb;
}

@fragment
fn fs(i: VsOut) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(t_src));
    let pos = i.uv * dims;
    let c = floor(pos - 0.5) + 0.5;
    let f = pos - c;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (c - 1.0) / dims;
    let t3 = (c + 2.0) / dims;
    let t12 = (c + w2 / w12) / dims;
    let k = array<f32, 5>(w12.x * w0.y, w0.x * w12.y, w12.x * w12.y, w3.x * w12.y, w12.x * w3.y);
    let rgb = tap(vec2(t12.x, t0.y)) * k[0] + tap(vec2(t0.x, t12.y)) * k[1] + tap(t12) * k[2]
        + tap(vec2(t3.x, t12.y)) * k[3] + tap(vec2(t12.x, t3.y)) * k[4];
    return vec4(max(rgb / (k[0] + k[1] + k[2] + k[3] + k[4]), vec3(0.0)), 1.0);
}

@fragment
fn fs_soft(i: VsOut) -> @location(0) vec4<f32> {
    return vec4(tap(i.uv), 1.0);
}
