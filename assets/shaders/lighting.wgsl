// Deferred lighting: sun (PCSS soft shadows) + diffuse GI (probe grid) * AO + sky backdrop.
#import "common.wgsl"
#import "atmosphere.wgsl"
#import "gi_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_albedo: texture_2d<f32>;
@group(0) @binding(3) var t_normal: texture_2d<f32>;
@group(0) @binding(4) var t_shadow: texture_depth_2d;
@group(0) @binding(5) var s_shadow: sampler_comparison;
@group(0) @binding(6) var t_ao: texture_2d<f32>;
@group(0) @binding(7) var<storage, read> sky: array<vec4<f32>, 10>;
@group(0) @binding(8) var<storage, read> probes: array<Probe>;
@group(0) @binding(9) var out_hdr: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var t_ssgi: texture_2d<f32>;
@group(0) @binding(11) var out_radiance: texture_storage_2d<rgba16float, write>;
@group(0) @binding(12) var t_geo: texture_2d<f32>;
@group(0) @binding(13) var t_shadow_near: texture_depth_2d;
// Min-depth maps of the two cascades (512², the end of the reduce chain) (shadow_reduce.wgsl): the blocker search reads these (ADR-025).
@group(0) @binding(14) var t_shadow_min: texture_2d<f32>;
@group(0) @binding(15) var t_shadow_near_min: texture_2d<f32>;

// Joint-bilateral upsample of a half-res target (SSGI, GTAO): the 4 nearest half-res texels, bilinear x
// relative view-depth x normal weights, using the shared half-res geometry (xyz normal, w view depth).
fn upsample_half(t: texture_2d<f32>, px: vec2<i32>, view_z: f32, n: vec3<f32>, grazing: f32) -> vec4<f32> {
    let half = vec2<i32>(textureDimensions(t));
    let g = vec2<f32>(px) * 0.5;
    let base = vec2<i32>(floor(g));
    let f = g - vec2<f32>(base);
    // Screen-space depth changes faster on surfaces seen edge-on: widen the tolerance by 1 / (n.v).
    let tol = (0.02 * view_z + 0.02) * grazing;
    var sum = vec4(0.0);
    var wsum = 0.0;
    for (var i = 0; i < 4; i++) {
        let o = vec2(i & 1, i >> 1);
        let q = clamp(base + o, vec2(0), half - 1);
        let qg = textureLoad(t_geo, q, 0);
        if (qg.w <= 0.0) { continue; }
        let bl = select(1.0 - f, f, vec2<f32>(o) > vec2(0.5));
        let w = (bl.x * bl.y + 1e-3) * exp(-abs(qg.w - view_z) / tol) * pow(max(dot(n, qg.xyz), 0.0), 8.0) + 1e-6;
        sum += textureLoad(t, q, 0) * w;
        wsum += w;
    }
    // A surface pixel whose four half-res neighbours are all sky (thin silhouettes, e.g. rock slab edges) has no
    // valid sample: fall back to the nearest texel instead of 0/0 (NaN would spread through TAA).
    if (wsum <= 0.0) { return textureLoad(t, clamp(vec2<i32>(round(g)), vec2(0), half - 1), 0); }
    return sum / wsum;
}

// PCSS taps per frame. Taps rotate every frame and TAA accumulates them (TG also accumulates its screen
// shadows temporally), so a few per frame suffice; 12 + 16 cost ~2.2 ms at 1080p on an M5 Pro.
const PCSS_BLOCKER_TAPS: u32 = 8u;
const PCSS_FILTER_TAPS: u32 = 8u;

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
    // The search reads the min-depth map (8×8 blocks): its wide, scattered taps stay in cache (ADR-025).
    let mdims = vec2<f32>(textureDimensions(tmin));
    var blockers = 0.0;
    var bsum = 0.0;
    // Canopy pixels (soft, lifted self-shadow, ADR-040) take half the taps: low-frequency, TAA averages (ADR-042).
    let nb = select(PCSS_BLOCKER_TAPS, PCSS_BLOCKER_TAPS / 2u, canopy_soft);
    let nf = select(PCSS_FILTER_TAPS, PCSS_FILTER_TAPS / 2u, canopy_soft);
    for (var i = 0u; i < nb; i++) {
        let o = vogel(i, nb, rot) * search_uv;
        let c = clamp(vec2<i32>((uv + o) * mdims), vec2(0), vec2<i32>(mdims) - 1);
        let d = textureLoad(tmin, c, 0).r;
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
    var lit = 0.0;
    for (var i = 0u; i < nf; i++) {
        let o = vogel(i, nf, rot + 1.3) * filt_uv;
        lit += textureSampleCompareLevel(tex, s_shadow, uv + o, z - 0.02 / range_m);
    }
    return vec2(lit / f32(nf), weight);
}

// Sun visibility: the near cascade (fine detail around the focus) blended into the scene cascade at its border.
// Inside the near cascade (weight 1) the scene cascade is not evaluated at all (ADR-025).
// Canopy pixels (translucency tag 0.75, canopy.wgsl): soft and lifted self-shadow (ADR-040).
const CANOPY_MIN_PEN: f32 = 0.9;
const CANOPY_SHADOW_FLOOR: f32 = 0.45;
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

// Aerial haze colour along view direction `vdir`: the sky's horizon colour + sun in-scattering
// (isotropic part + forward Mie lobe), luminous and warm. Also the backdrop the diorama edge fades into.
fn haze_color(vdir: vec3<f32>, sun: vec3<f32>, sun_rad: vec3<f32>) -> vec3<f32> {
    let hd = normalize(vec3(vdir.x, 0.12, vdir.z));
    let horizon = sky_gradient(hd, sun, frame.sky_low.rgb, frame.sky_high.rgb, frame.sun_color.rgb);
    let glow = 0.35 + pow(max(dot(vdir, sun), 0.0), 6.0) * 0.8;
    return (horizon * frame.sun_color.w * frame.params.w * 0.6 + sun_rad * glow / PI) * frame.sky_tint.rgb
        * frame.fog_tint.rgb;
}

// Optical depth of the height fog density a·exp(-b·(y - h0)) on the segment c → p (analytic integral).
fn ground_fog_depth(c: vec3<f32>, p: vec3<f32>) -> f32 {
    let a = frame.ground_fog.x;
    if (a <= 0.0) { return 0.0; }
    let b = frame.ground_fog.z;
    let h0 = frame.ground_fog.y;
    let len = length(p - c);
    let ec = exp(min(-b * (c.y - h0), 30.0));
    let ep = exp(min(-b * (p.y - h0), 30.0));
    let dy = b * (p.y - c.y);
    // ∫ exp(-b(y - h0)) dt over the segment = len · (ec - ep) / (b·Δy); level rays use the mean of the two ends.
    let k = select((ec - ep) / dy, 0.5 * (ec + ep), abs(dy) < 1e-3);
    return a * len * k;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let res = vec2<u32>(frame.resolution.xy);
    if (any(gid.xy >= res)) { return; }
    let px = vec2<i32>(gid.xy);
    let uv = (vec2<f32>(gid.xy) + 0.5) * frame.resolution.zw;
    let depth = textureLoad(t_depth, px, 0);
    let sun = frame.sun_dir.xyz;
    let sun_rad = sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w;

    if (depth <= 0.0) {
        // Sky (reversed Z: far plane at 0).
        let far = world_from_depth(uv, 1e-7, frame.inv_view_proj);
        let dir = normalize(far - frame.camera_pos.xyz);
        let grad = sky_gradient(dir, sun, frame.sky_low.rgb, frame.sky_high.rgb, frame.sun_color.rgb)
            * frame.params.w * frame.sun_color.w * frame.sky_tint.rgb;
        // Painted backdrop: at and below the horizon the sky is the haze colour, so the diorama edge fade
        // has no seam; it blends up into the gradient sky.
        var c = mix(haze_color(dir, sun, sun_rad), grad, smoothstep(0.0, 0.3, dir.y));
        let cs = dot(dir, sun);
        let moon = frame.night.y;
        let disk = smoothstep(cos(frame.sun_dir.w * 1.6), cos(frame.sun_dir.w), cs);
        c += sun_rad * disk * 40.0 * (1.0 - moon);
        // Night: the primary light is the moon (a pale disc) and stars fade in through twilight (TOD).
        let sky_k = frame.params.w * frame.sun_color.w;
        c += vec3(0.92, 0.95, 1.0) * moon_disc(cs, frame.sun_dir.w * 3.5) * moon * sky_k * 0.6;
        if (frame.night.x > 0.0) {
            // Angular size of one pixel, from the neighbouring pixel's view ray.
            let up = world_from_depth(uv + vec2(0.0, frame.resolution.w), 1e-7, frame.inv_view_proj);
            let px_ang = length(normalize(up - frame.camera_pos.xyz) - dir);
            let s = star_field(dir, px_ang, frame.params2.w) * frame.night.x * smoothstep(0.0, 0.12, dir.y);
            c += vec3(0.85, 0.9, 1.0) * s * sky_k * 0.25;
        }
        textureStore(out_hdr, px, vec4(c, 1.0));
        return;
    }

    let world = world_from_depth(uv, depth, frame.inv_view_proj);
    let a = textureLoad(t_albedo, px, 0);
    let nt = textureLoad(t_normal, px, 0);
    let n = normalize(nt.xyz);
    let view_z = frame.camera_pos.w / depth;
    let grazing = 1.0 / max(dot(n, normalize(frame.camera_pos.xyz - world)), 0.12);
    // Clay view (debug 5): the full lit pipeline with a neutral white-ish albedo, like TG's clay render style.
    let clay = frame.debug.x == 5u;
    let albedo = select(a.rgb, vec3(0.72), clay);
    let baked_ao = a.a;
    let translucency = nt.a;
    let noise = fract(ign(vec2<f32>(gid.xy)) + frame.jitter.z * 0.618034);

    let ndl = dot(n, sun);
    canopy_soft = is_canopy(translucency);
    var shadow = sun_shadow(world, n, noise, translucency > 0.5);
    // Leaves in their own crown's shade still get scattered sunlight: a floor instead of full darkness.
    if (canopy_soft) { shadow = mix(CANOPY_SHADOW_FLOOR, 1.0, shadow); }
    let direct = sun_rad / PI * max(ndl, 0.0) * shadow;
    let back = sun_rad / PI * max(-ndl, 0.0) * shadow * translucency * select(0.8, 1.0, canopy_soft);

    // GTAO runs at half resolution (as in TG); bilateral upsample.
    let ao_s = upsample_half(t_ao, px, view_z, n, grazing);
    // ao_strength is an exponent: 0 = off, 1 = physical GTAO, >1 = stylised contact darkening.
    let ssao = pow(max(ao_s.r, 1e-4), frame.params.z);
    let bent = normalize(mix(n, ao_s.gba, 0.5));
    var indirect: vec3<f32>;
    if (frame.params.y > 0.0 && frame.debug.w == 1u) {
        // Screen-space-first GI (ADR-010): already includes occlusion by nearby geometry.
        indirect = upsample_half(t_ssgi, px, view_z, n, grazing).rgb * frame.params.y;
    } else if (frame.params.y > 0.0) {
        indirect = gi_sample(world, n, bent, frame) * frame.params.y;
    } else {
        var sh: array<vec4<f32>, 9>;
        for (var k = 0u; k < 9u; k++) { sh[k] = sky[k]; }
        indirect = sh9_irradiance(sh, bent) * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb;
    }
    let occl = ssao * baked_ao;
    // Warm sun / cool shade: ambient reaching surfaces the sun does not light is cooled (stylised, Tiny Glade).
    let sunlit = shadow * smoothstep(0.0, 0.25, ndl);
    indirect *= mix(frame.shade_tint.rgb, vec3(1.0), sunlit);
    let fill = fill_light(frame, n) * occl;
    var color = albedo * (direct + back + indirect * occl + fill);

    // Lit surface radiance for next frame's screen-space GI hits (before haze and debug views).
    // a = sunlit factor, reduced to a frame mean for shadow-aware exposure.
    textureStore(out_radiance, px, vec4(color, sunlit));

    // Aerial perspective + diorama edge fade into a soft painted backdrop (MASTER_SPEC Phase 1).
    if (frame.debug.x == 0u || clay) {
        let to_cam = world - frame.camera_pos.xyz;
        let dist = length(to_cam);
        let vdir = to_cam / max(dist, 1e-3);
        let haze_col = haze_color(vdir, sun, sun_rad);
        let edge_r = length(world.xz - frame.haze.zw);
        // Diorama edge: fade only at the rim of the play area (an earlier start fogged most of the glade in
        // overviews).
        let edge = smoothstep(frame.haze.y * 0.75, frame.haze.y, edge_r);
        // Aerial perspective starts behind the camera's focus (diorama: the subject stays clear at any zoom).
        let haze_start = max(30.0, frame.post.y * 0.6);
        let fog = 1.0 - exp(-max(dist - haze_start, 0.0) * frame.haze.x);
        color = mix(color, haze_col, clamp(fog, 0.0, 1.0));
        // Ground fog (TOD keyframes: morning mist): exponential height fog integrated along the view ray.
        let gf = 1.0 - exp(-ground_fog_depth(frame.camera_pos.xyz, world));
        color = mix(color, haze_col, gf);
        // Past the rim the ground dissolves into exactly the backdrop the sky shows in that direction (the haze colour
        // below the horizon, the gradient above), so terrain beyond the play area leaves no ghost silhouette.
        let grad = sky_gradient(vdir, sun, frame.sky_low.rgb, frame.sky_high.rgb, frame.sun_color.rgb)
            * frame.params.w * frame.sun_color.w * frame.sky_tint.rgb;
        let backdrop = mix(haze_col, grad, smoothstep(0.0, 0.3, vdir.y));
        color = mix(color, backdrop, edge);
    }

    if (frame.debug.x == 1u) { color = indirect * occl; }
    else if (frame.debug.x == 2u) { color = vec3(occl); }
    else if (frame.debug.x == 3u) { color = vec3(shadow); }
    else if (frame.debug.x == 4u) { color = n * 0.5 + 0.5; }
    textureStore(out_hdr, px, vec4(color, 1.0));
}
