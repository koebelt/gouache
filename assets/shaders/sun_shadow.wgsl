// Sun visibility (ADR-045): contact-hardening PCSS in the near cascade blended into the scene cascade, per pixel, into
// an r32float mask that shadow_filter.wgsl denoises on live frames and lighting.wgsl reads. Split out of the lighting
// pass: with few rotated taps per frame the interleaved-gradient rotation left a screen-door pattern under TAA's
// short live window (10 % per frame), doubled in size by a reduced render scale.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_normal: texture_2d<f32>;
@group(0) @binding(3) var t_shadow: texture_depth_2d;
@group(0) @binding(4) var s_shadow: sampler_comparison;
@group(0) @binding(5) var t_shadow_near: texture_depth_2d;
// Min-depth maps of the two cascades (512², the end of the reduce chain) (shadow_reduce.wgsl): the blocker search reads these (ADR-025).
@group(0) @binding(6) var t_shadow_min: texture_2d<f32>;
@group(0) @binding(7) var t_shadow_near_min: texture_2d<f32>;
@group(0) @binding(8) var out_sun: texture_storage_2d<r32float, write>;

// PCSS taps per frame (frame.quality.yz, ADR-046; default 8 + 8). Taps rotate every frame and TAA accumulates them,
// so a few per frame suffice; 12 + 16 cost ~2.2 ms at 1080p on an M5 Pro.

fn vogel(i: u32, n: u32, rot: f32) -> vec2<f32> {
    let r = sqrt((f32(i) + 0.5) / f32(n));
    let th = f32(i) * 2.39996323 + rot;
    return r * vec2(cos(th), sin(th));
}

// Contact-hardening soft shadow in one cascade. Shadow space is orthographic, so depth is linear in metres.
// Returns (lit, weight): weight fades to 0 near the cascade border (and is 0 outside it).
fn pcss(tex: texture_depth_2d, tmin: texture_2d<f32>, vp: mat4x4<f32>, size: f32, range_m: f32, world: vec3<f32>,
        n: vec3<f32>, noise: f32, foliage: bool) -> vec2<f32> {
    let dims = vec2<f32>(textureDimensions(tex));
    let texel = size / dims.x;
    let ndl = dot(n, frame.sun_dir.xyz);
    // Normal offset against acne on solid surfaces. Foliage normals are mostly "up" (soft field shading), so that
    // offset lifted every blade above its neighbours and grass never shadowed itself: foliage steps toward the sun.
    var offset = n * texel * (1.5 + 2.0 * (1.0 - abs(ndl)));
    if (foliage) { offset = frame.sun_dir.xyz * texel * 1.5; }
    let sp = vp * vec4(world + offset, 1.0);
    let uv = vec2(sp.x * 0.5 + 0.5, 0.5 - sp.y * 0.5);
    if (any(uv < vec2(0.0)) || any(uv > vec2(1.0)) || sp.z > 1.0 || sp.z < 0.0) { return vec2(1.0, 0.0); }
    let border = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    let weight = smoothstep(0.02, 0.1, border);
    let z = sp.z;
    let rot = noise * 2.0 * PI;
    // Blocker search as wide as the largest penumbra, so wide soft shadows find their blockers (same in both
    // cascades: the near one only adds detail, it must not sharpen the art-directed soft shadows).
    let max_pen_m = 4.0;
    let search_uv = max_pen_m / size;
    // The search reads a min-depth map (ADR-025): level 1 (8×8 blocks), or with footprint-sized reads (ADR-049) the
    // level where the search disc spans ~16 texels, so its scattered taps stay in cache (a 4 m disc in a 16 m near
    // cascade covered 128 texels of level 1 and missed the cache on nearly every tap).
    let nlev = f32(textureNumLevels(tmin));
    let fit = ceil(log2(max(search_uv * f32(textureDimensions(tmin, 0).x) / 16.0, 1.0)));
    let blev = i32(select(1.0, clamp(fit, 1.0, nlev - 1.0), frame.shadow.w > 0.5));
    let mdims = vec2<f32>(textureDimensions(tmin, blev));
    var blockers = 0.0;
    var bsum = 0.0;
    // Canopy pixels (soft, lifted self-shadow, ADR-040) take half the taps: low-frequency, TAA averages (ADR-042).
    let bt = u32(frame.quality.y);
    let ft = u32(frame.quality.z);
    let nb = select(bt, max(bt / 2u, 1u), canopy_soft);
    let nf = select(ft, max(ft / 2u, 1u), canopy_soft);
    for (var i = 0u; i < nb; i++) {
        let o = vogel(i, nb, rot) * search_uv;
        let c = clamp(vec2<i32>((uv + o) * mdims), vec2(0), vec2<i32>(mdims) - 1);
        let d = textureLoad(tmin, c, blev).r;
        // Depth tolerances in metres (the range is ~4× the cascade radius: a fixed fraction was 20 cm in the scene
        // cascade, too coarse for grass and flowers to count as blockers).
        if (d < z - 0.04 / range_m) { blockers += 1.0; bsum += d; }
    }
    if (blockers < 0.5) { return vec2(1.0, weight); }
    let avg = bsum / blockers;
    let dist_m = (z - avg) * range_m;
    // Penumbra grows with blocker distance (sun angular radius scaled by artistic softness).
    // Contact hardening: near the contact point dist_m -> 0 and the penumbra shrinks to a few texels.
    // Tree canopies (ADR-040): light scatters through a crown, so its self-shadow has a wide minimum penumbra (soft
    // gradients, not leaf-shaped blotches).
    var min_pen = texel * 2.0;
    if (canopy_soft) { min_pen = max(min_pen, CANOPY_MIN_PEN); }
    let pen_m = clamp(dist_m * tan(frame.sun_dir.w) * frame.shadow.z, min_pen, max_pen_m);
    let filt_uv = pen_m / size;
    let zref = z - 0.02 / range_m;
    // Footprint-sized filtering (ADR-049): soft edges wider than 16 full-res texels compare against the coarse level
    // where the kernel spans ~16 texels — its point-sampled depth (g), not the block min, which darkened dense grass —
    // with a manual bilinear compare, blended in over 16-32 texels; contact shadows keep the exact full-res compare.
    let r_full = filt_uv * dims.x;
    let coarse_t = select(0.0, smoothstep(16.0, 32.0, r_full), frame.shadow.w > 0.5);
    var lit = 0.0;
    if (coarse_t < 1.0) {
        for (var i = 0u; i < nf; i++) {
            let o = vogel(i, nf, rot + 1.3) * filt_uv;
            lit += textureSampleCompareLevel(tex, s_shadow, uv + o, zref);
        }
        lit /= f32(nf);
    }
    if (coarse_t > 0.0) {
        let flev = i32(clamp(ceil(log2(max(filt_uv * f32(textureDimensions(tmin, 0).x) / 16.0, 1.0))), 0.0, nlev - 1.0));
        let fd = vec2<f32>(textureDimensions(tmin, flev));
        let hi = vec2<i32>(fd) - 1;
        var cl = 0.0;
        for (var i = 0u; i < nf; i++) {
            let p = (uv + vogel(i, nf, rot + 1.3) * filt_uv) * fd - 0.5;
            let b = vec2<i32>(floor(p));
            let f = fract(p);
            let s00 = select(0.0, 1.0, zref <= textureLoad(tmin, clamp(b, vec2(0), hi), flev).g);
            let s10 = select(0.0, 1.0, zref <= textureLoad(tmin, clamp(b + vec2(1, 0), vec2(0), hi), flev).g);
            let s01 = select(0.0, 1.0, zref <= textureLoad(tmin, clamp(b + vec2(0, 1), vec2(0), hi), flev).g);
            let s11 = select(0.0, 1.0, zref <= textureLoad(tmin, clamp(b + vec2(1, 1), vec2(0), hi), flev).g);
            cl += mix(mix(s00, s10, f.x), mix(s01, s11, f.x), f.y);
        }
        lit = mix(lit, cl / f32(nf), coarse_t);
    }
    return vec2(lit, weight);
}

// Sun visibility: the near cascade (fine detail around the focus) blended into the scene cascade at its border.
// Inside the near cascade (weight 1) the scene cascade is not evaluated at all (ADR-025).
// Canopy pixels (translucency tag 0.75, canopy.wgsl): soft and lifted self-shadow (ADR-040).
const CANOPY_MIN_PEN: f32 = 0.9;
var<private> canopy_soft: bool = false;

fn is_canopy(translucency: f32) -> bool {
    return abs(translucency - 0.75) < 0.02;
}

fn sun_shadow(world: vec3<f32>, n: vec3<f32>, noise: f32, foliage: bool) -> f32 {
    var near = vec2(1.0, 0.0);
    if (frame.shadow_near.w >= 0.5) {
        near = pcss(t_shadow_near, t_shadow_near_min, frame.sun_view_proj_near, frame.shadow_near.x,
                    frame.shadow_near.y, world, n, noise, foliage);
        if (near.y >= 1.0) { return near.x; }
    }
    let far = pcss(t_shadow, t_shadow_min, frame.sun_view_proj, frame.shadow.x, frame.shadow.y, world, n, noise,
                   foliage);
    return mix(far.x, near.x, near.y);
}


@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let res = vec2<u32>(frame.resolution.xy);
    if (any(gid.xy >= res)) { return; }
    let px = vec2<i32>(gid.xy);
    let depth = textureLoad(t_depth, px, 0);
    if (depth <= 0.0) { textureStore(out_sun, px, vec4(1.0)); return; }
    let uv = (vec2<f32>(gid.xy) + 0.5) * frame.resolution.zw;
    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    let nt = gb_unpack(textureLoad(t_normal, px, 0));
    let noise = fract(ign(vec2<f32>(gid.xy)) + frame.jitter.z * 0.618034);
    canopy_soft = is_canopy(nt.a);
    textureStore(out_sun, px, vec4(sun_shadow(world, normalize(nt.xyz), noise, nt.a > 0.5)));
}
