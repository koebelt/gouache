// Water reflections back into the image (ADR-094 am. 2): for each water pixel, the half-resolution reflections
// (`water_refl.wgsl`) of the four nearest blocks, each weighted by its distance and by how close the ray it traced is
// to this pixel's own ray (direction, then distance along the view): blocks whose traced pixel looked elsewhere (a
// ripple, the shore) do not bleed in. Added to the HDR image with the weight the water pass wrote (its Fresnel,
// blend and haze factors), so the result is the water pass's colour as if it had traced the reflection itself.
#import "common.wgsl"
#import "atmosphere.wgsl"
#import "haze.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_req: texture_2d<f32>;
@group(0) @binding(2) var t_wdepth: texture_depth_2d;
@group(0) @binding(3) var t_refl: texture_2d<f32>;
@group(0) @binding(4) var<storage, read> sky: array<vec4<f32>, 10>;

fn block_offset(k: u32) -> vec2<i32> {
    return array<vec2<i32>, 4>(vec2(0, 0), vec2(1, 1), vec2(1, 0), vec2(0, 1))[k & 3u];
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(pos.xy);
    let req = textureLoad(t_req, px, 0);
    if (req.w <= 0.0) { discard; }
    let r = normalize(req.xyz);
    // View depth (reversed Z: near / depth).
    let z = frame.camera_pos.w / max(textureLoad(t_wdepth, px, 0), 1e-9);
    let hd = vec2<i32>(textureDimensions(t_refl));
    let res = vec2<i32>(frame.resolution.xy);
    let hq = (vec2<f32>(px) + 0.5) * 0.5 - 0.5;
    let base = vec2<i32>(floor(hq));
    let f = hq - floor(hq);
    var sum = vec3(0.0);
    var wsum = 0.0;
    for (var j = 0; j < 4; j++) {
        let o = vec2(j & 1, j >> 1u);
        let c = clamp(base + o, vec2(0), hd - 1);
        let s = textureLoad(t_refl, c, 0);
        if (s.w < 0.0) { continue; }
        let tp = min(c * 2 + block_offset(u32(s.w)), res - 1);
        let tr = normalize(textureLoad(t_req, tp, 0).xyz);
        let tz = frame.camera_pos.w / max(textureLoad(t_wdepth, tp, 0), 1e-9);
        let bw = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
        let dw = pow(max(dot(r, tr), 0.0), 32.0);
        let zw = exp(-abs(tz - z) / (0.02 * z + 0.05));
        let w = (bw + 1e-3) * dw * zw;
        sum += s.rgb * w;
        wsum += w;
    }
    var refl: vec3<f32>;
    if (wsum > 1e-4) {
        refl = sum / wsum;
    } else {
        // No block traced a ray like this one (a sliver of water): the sky it points at.
        let sun = frame.sun_dir.xyz;
        refl = sky_seen(r, sun, sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w);
    }
    return vec4(refl * req.w, 0.0);
}
