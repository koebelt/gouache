// Water surface (G5, ADR-058): a forward pass over the lit HDR image, after deferred lighting and before TAA.
// The surface is a flat plane at the water level (gouache_procgen::water); the ground's depth cuts the shoreline.
// Per pixel:
//   ripples   — a sum of directional deep-water waves (dispersion ω² = g·k), each faded once it is smaller than a few
//               pixels (no shimmer at distance);
//   refraction — the lit ground below (this frame's radiance, unhazed), shifted by the ripple normal, absorbed and
//               scattered along the underwater path (dark, slightly green-blue ponds of ref 02);
//   reflection — screen-space march against the depth buffer (this frame's radiance), then the scene SDF volume
//               (banks, tree crowns as cluster spheres: "cheap software tracing" for what is off screen), then the
//               painted sky;
//   sun glint  — GGX highlight, shadowed by the sun shadow map at the surface;
//   then the same haze / diorama edge as every other surface (haze.wgsl).
// Writes its own motion vector so TAA reprojects the surface, not the ground under it.
#import "common.wgsl"
#import "atmosphere.wgsl"
#import "gi_common.wgsl"
#import "sdf_common.wgsl"
#import "haze.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_normal: texture_2d<f32>;
@group(0) @binding(3) var t_radiance: texture_2d<f32>;
@group(0) @binding(4) var t_sdf: texture_3d<f32>;
@group(0) @binding(5) var t_vol_albedo: texture_3d<f32>;
@group(0) @binding(6) var s_lin: sampler;
@group(0) @binding(7) var t_shadow: texture_depth_2d;
@group(0) @binding(8) var s_shadow: sampler_comparison;
@group(0) @binding(9) var<storage, read> sky: array<vec4<f32>, 10>;
@group(0) @binding(10) var<storage, read> probes: array<Probe>;

// Murky pond water: extinction per metre (red goes first) and the colour of light scattered back out of it.
const SIGMA: vec3<f32> = vec3(2.4, 1.3, 1.1);
const SCATTER: vec3<f32> = vec3(0.012, 0.028, 0.030);
const F0: f32 = 0.02;
// Stylised reflectance floor (Tiny Glade ponds read as mirrors from diorama heights, where physical Fresnel is
// ~3 %): reflectance = mix(REFL_FLOOR, 1, Schlick).
const REFL_FLOOR: f32 = 0.2;
// Glint roughness (GGX alpha): a broad soft highlight on rippled water, not a pinpoint.
const GLINT_ALPHA: f32 = 0.06;
const SSR_STEPS: i32 = 28;
const SSR_MAX_M: f32 = 45.0;
const SDF_MAX_M: f32 = 60.0;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) cur: vec4<f32>,
    @location(2) prev: vec4<f32>,
    @location(3) normal: vec3<f32>,
    // [dir × speed xz (m/s), speed, foam]: zero on ponds (ADR-060).
    @location(4) flow: vec4<f32>,
};

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) flow: vec4<f32>) -> VsOut {
    var o: VsOut;
    o.normal = normal;
    o.flow = flow;
    let clip = frame.view_proj * vec4(pos, 1.0);
    o.cur = clip;
    o.prev = frame.prev_view_proj * vec4(pos, 1.0);
    // Jittered like the G-buffer so the surface lines up with the ground it is composited over.
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.world = pos;
    return o;
}

struct FsOut {
    @location(0) color: vec4<f32>,
    @location(1) motion: vec4<f32>,
};

fn project(p: vec3<f32>, vp: mat4x4<f32>) -> vec3<f32> {
    let c = vp * vec4(p, 1.0);
    return vec3(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5, c.w);
}

// Ripple height (m) at `xz`: four octaves of drifting, slowly evolving value noise, each octave rotated by an
// irrational angle and scaled by a non-integer factor, so neither the lattice nor any wave train repeats (a sum of
// sines tiled visibly, ADR-059). Octaves smaller than ~3 footprints fade out (no shimmer at distance).
fn ripple_height(xz: vec2<f32>, t: f32, footprint: f32) -> f32 {
    var h = 0.0;
    var freq = 0.9;
    var amp = 0.016;
    for (var i = 0u; i < 4u; i++) {
        let fi = f32(i);
        let ang = 0.7 + fi * 2.39996;
        let c = cos(ang);
        let sn = sin(ang);
        let q = vec2(c * xz.x - sn * xz.y, sn * xz.x + c * xz.y) * freq;
        // Each octave drifts along its own direction and evolves in place (third noise axis).
        let drift = vec2(0.35, 0.12) * t * (0.6 + 0.25 * fi);
        let fade = 1.0 - smoothstep(0.12, 0.35, footprint * freq);
        h += (vnoise3(vec3(q + drift, t * (0.25 + 0.1 * fi) + fi * 17.3)) - 0.5) * amp * fade;
        freq *= 2.13;
        amp *= 0.5;
    }
    return h;
}

// Ripple slope (d height / dx, d height / dz) by central differences.
fn ripple_slope(xz: vec2<f32>, t: f32, footprint: f32) -> vec2<f32> {
    let e = 0.02;
    let hx = ripple_height(xz + vec2(e, 0.0), t, footprint) - ripple_height(xz - vec2(e, 0.0), t, footprint);
    let hz = ripple_height(xz + vec2(0.0, e), t, footprint) - ripple_height(xz - vec2(0.0, e), t, footprint);
    return vec2(hx, hz) / (2.0 * e);
}

// Ripple slope on moving water (ADR-060): the pattern is carried along the flow by two layers that restart half a
// period apart and cross-fade (the standard flow-map trick: no endless stretching), and grows with the speed.
fn flowing_slope(xz: vec2<f32>, flow: vec2<f32>, speed: f32, t: f32, footprint: f32) -> vec2<f32> {
    if (speed < 0.01) { return ripple_slope(xz, t, footprint); }
    let period = 1.6;
    let ph0 = fract(t / period);
    let ph1 = fract(t / period + 0.5);
    let w0 = 1.0 - abs(2.0 * ph0 - 1.0);
    let s0 = ripple_slope(xz - flow * ph0 * period, t, footprint);
    let s1 = ripple_slope(xz - flow * ph1 * period + vec2(7.31, 3.17), t, footprint);
    return (s0 * w0 + s1 * (1.0 - w0)) * (1.0 + 0.9 * min(speed, 3.0));
}

// Foam pattern 0..1 at downstream offset `along` (see `streaks`).
fn foam_pattern(across: f32, along: f32, steep: f32, t: f32) -> f32 {
    // Strands on chutes and falls (fine across the flow, long along it); drifting patches on flat water below them.
    let qs = vec3(across * 7.0, along * 0.6, t * 0.4);
    let strands = vnoise3(qs) * 0.5 + vnoise3(qs * vec3(2.3, 1.4, 1.0) + vec3(5.1, 1.3, 0.0)) * 0.3
        + vnoise3(qs * vec3(4.7, 2.1, 1.0) + vec3(2.7, 8.3, 0.0)) * 0.2;
    let qp = vec3(across * 1.8, along * 1.4, t * 0.4);
    let patches = vnoise3(qp) * 0.6 + vnoise3(qp * 2.2 + vec3(3.3, 7.7, 0.0)) * 0.4;
    return mix(patches, strands, smoothstep(0.1, 0.35, steep));
}

// Whitewater 0..1 on a fall or below it, scrolling downstream. Constant coordinate factors (an interpolated
// steepness scaling them warped the pattern into chevrons) and two layers restarting half a period apart (speed
// varies along the river: a single scroll by speed × t would shear without bound).
fn streaks(p: vec3<f32>, flow: vec2<f32>, speed: f32, steep: f32, t: f32) -> f32 {
    let d = select(vec2(1.0, 0.0), normalize(flow), length(flow) > 1e-3);
    let across = dot(p.xz, vec2(-d.y, d.x));
    // Downstream: horizontal distance plus the height fallen.
    let along = dot(p.xz, d) - p.y * 1.5;
    let period = 2.0;
    let ph0 = fract(t / period);
    let ph1 = fract(t / period + 0.5);
    let w0 = 1.0 - abs(2.0 * ph0 - 1.0);
    let a = foam_pattern(across, along - speed * ph0 * period, steep, t);
    let b = foam_pattern(across + 9.7, along - speed * ph1 * period, steep, t);
    return a * w0 + b * (1.0 - w0);
}

// Sun visibility at the surface: four compare taps on the scene cascade (soft enough for a glint and the water's
// own shading; the ground's PCSS visibility belongs to the pond floor, not the surface).
fn surface_sun(p: vec3<f32>, noise: f32) -> f32 {
    let sp = frame.sun_view_proj * vec4(p, 1.0);
    let uv = vec2(sp.x * 0.5 + 0.5, 0.5 - sp.y * 0.5);
    if (any(uv < vec2(0.0)) || any(uv > vec2(1.0))) { return 1.0; }
    let texel = 1.0 / f32(textureDimensions(t_shadow).x);
    var v = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let a = (f32(i) + noise) * 1.5708;
        let o = vec2(cos(a), sin(a)) * texel * 1.5;
        v += textureSampleCompareLevel(t_shadow, s_shadow, uv + o, sp.z - 0.002);
    }
    return v * 0.25;
}

// What the visible sky shows in direction `d` (lighting.wgsl's backdrop: haze below the horizon, gradient above).
fn sky_seen(d: vec3<f32>, sun: vec3<f32>, sun_rad: vec3<f32>) -> vec3<f32> {
    let grad = sky_gradient(d, sun, frame.sky_low.rgb, frame.sky_high.rgb, frame.sun_color.rgb)
        * frame.params.w * frame.sun_color.w * frame.sky_tint.rgb;
    return mix(haze_color(d, sun, sun_rad), grad, smoothstep(0.0, 0.3, d.y));
}

// Reflected radiance along `dir` from `origin` on the surface.
fn reflection(origin: vec3<f32>, dir: vec3<f32>, noise: f32, sun: vec3<f32>, sun_rad: vec3<f32>) -> vec3<f32> {
    let res = vec2<i32>(frame.resolution.xy);
    // 1. Screen-space march: geometric steps, then a short bisection on the first crossing.
    var t = 0.05 + 0.1 * noise;
    var prev_t = 0.0;
    var hit = false;
    var hit_uv = vec2(0.0);
    for (var i = 0; i < SSR_STEPS; i++) {
        let s = project(origin + dir * t, frame.view_proj);
        if (any(s.xy < vec2(0.0)) || any(s.xy > vec2(1.0)) || s.z <= 0.0) { break; }
        let sd = textureLoad(t_depth, clamp(vec2<i32>(s.xy * frame.resolution.xy), vec2(0), res - 1), 0);
        if (sd > 0.0) {
            let surf = frame.camera_pos.w / sd;
            if (s.z > surf && s.z - surf < 0.3 + t * 0.06) {
                // Refine between the last step in front and this one.
                var lo = prev_t;
                var hi = t;
                for (var b = 0; b < 4; b++) {
                    let m = 0.5 * (lo + hi);
                    let sm = project(origin + dir * m, frame.view_proj);
                    let dm = textureLoad(t_depth, clamp(vec2<i32>(sm.xy * frame.resolution.xy), vec2(0), res - 1), 0);
                    if (dm > 0.0 && sm.z > frame.camera_pos.w / dm) { hi = m; } else { lo = m; }
                }
                let sh = project(origin + dir * hi, frame.view_proj);
                let spx = clamp(vec2<i32>(sh.xy * frame.resolution.xy), vec2(0), res - 1);
                // Surfaces facing away from the ray were seen through a gap: not a hit.
                let sn = gb_unpack(textureLoad(t_normal, spx, 0)).xyz;
                if (dot(sn, dir) < 0.25) {
                    hit = true;
                    hit_uv = sh.xy;
                }
                break;
            }
        }
        prev_t = t;
        t = t * 1.22 + 0.06;
        if (t > SSR_MAX_M) { break; }
    }
    var screen = vec3(0.0);
    var w_screen = 0.0;
    if (hit) {
        screen = textureSampleLevel(t_radiance, s_lin, hit_uv, 0.0).rgb;
        // Fade toward the fallback at the screen border (no hard cut where the march leaves the image).
        let edge = min(min(hit_uv.x, 1.0 - hit_uv.x), min(hit_uv.y, 1.0 - hit_uv.y));
        w_screen = smoothstep(0.0, 0.08, edge);
        if (w_screen >= 1.0) { return screen; }
    }
    // 2. Off screen: the SDF volume (coarse, so it only fills in what the screen does not have), else the sky.
    var fallback: vec3<f32>;
    let st = sdf_march(origin + dir * 0.1, dir, frame.vol_origin.w * 0.5, SDF_MAX_M);
    if (st > 0.0) {
        let p = origin + dir * (st + 0.1);
        let hn = sdf_normal(p);
        let surf = p + hn * frame.vol_origin.w;
        let direct = sun_rad / PI * max(dot(hn, sun), 0.0) * sun_vis(surf);
        let indirect = gi_sample(surf, hn, hn, frame);
        fallback = vol_albedo(p) * (direct + indirect + fill_light(frame, hn));
    } else {
        fallback = sky_seen(dir, sun, sun_rad);
    }
    return mix(fallback, screen, w_screen);
}

@fragment
fn fs(i: VsOut) -> FsOut {
    let px = vec2<i32>(i.clip.xy);
    let res = vec2<i32>(frame.resolution.xy);
    // Derivatives first (uniform control flow, before any discard).
    let footprint = max(length(fwidth(i.world.xz)), 1e-4);
    // Manual depth test against the opaque scene (reversed Z: larger is nearer); the bank hides the plane.
    let ground_d = textureLoad(t_depth, px, 0);
    if (ground_d > i.clip.z) { discard; }
    // Analysis views: the ground under the water (indirect, AO, shadow) or the water normal.
    let dbg = frame.debug.x;
    if (dbg == 1u || dbg == 2u || dbg == 3u) { discard; }

    let p = i.world;
    let to_eye = frame.camera_pos.xyz - p;
    let dist = length(to_eye);
    let v = to_eye / max(dist, 1e-4);
    let t = frame.params2.w;
    let n_geo = normalize(i.normal);
    let speed = i.flow.z;
    let steep = 1.0 - n_geo.y;
    let slope = flowing_slope(p.xz, i.flow.xy, speed, t, footprint) * (1.0 - smoothstep(0.3, 0.7, steep));
    // Ripple normals flatten toward grazing views (a real surface's slopes hide each other there).
    // Ripples tilt the surface normal in its own frame (up on ponds; tilted on rapids and falls).
    let tx = normalize(vec3(1.0, 0.0, 0.0) - n_geo * n_geo.x);
    let tz = cross(tx, n_geo);
    let n = normalize(n_geo - tx * slope.x - tz * slope.y);
    let noise = ign(i.clip.xy + f32(u32(frame.jitter.z) % 64u) * 5.588238);
    let sun = frame.sun_dir.xyz;
    let sun_rad = sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w;

    // ---- Refraction: the ground below, along the (bent) view ray.
    let uv = i.clip.xy * frame.resolution.zw;
    let ground_ok = ground_d > 0.0;
    var ground_w = p - v * 4.0;
    if (ground_ok) { ground_w = world_from_depth(uv, ground_d, frame.inv_view_proj); }
    let path0 = distance(p, ground_w);
    // Screen offset grows with the water under the pixel (none at the waterline: no shifted shoreline).
    let shift = slope * min(path0, 1.5) * 0.06 / max(dist * 0.05, 0.25);
    var ruv = uv + vec2(shift.x, shift.y);
    let rpx = clamp(vec2<i32>(ruv * frame.resolution.xy), vec2(0), res - 1);
    let rd = textureLoad(t_depth, rpx, 0);
    // A shifted sample that lands on something above the water (a reed, the bank) falls back to the straight one.
    var refr_d = ground_d;
    if (rd > 0.0 && rd < i.clip.z) {
        refr_d = rd;
    } else {
        ruv = uv;
    }
    var floor_w = ground_w;
    if (refr_d > 0.0) { floor_w = world_from_depth(ruv, refr_d, frame.inv_view_proj); }
    let path = max(distance(p, floor_w), 0.0);
    let floor_rad = textureSampleLevel(t_radiance, s_lin, ruv, 0.0).rgb;
    let trans = exp(-SIGMA * path);
    // Light scattered back out of the water column: sky ambient from above + sun where the surface is lit.
    var sh: array<vec4<f32>, 9>;
    for (var k = 0u; k < 9u; k++) { sh[k] = sky[k]; }
    let ambient = sh9_irradiance(sh, vec3(0.0, 1.0, 0.0)) * frame.params.w * frame.sun_color.w
        * frame.ambient_tint.rgb;
    let vis = surface_sun(p + vec3(0.0, 0.02, 0.0), noise);
    let in_light = ambient + sun_rad / PI * max(sun.y, 0.0) * vis;
    let below = floor_rad * trans + SCATTER * in_light * (1.0 - trans);

    // ---- Reflection.
    var r = reflect(-v, n);
    r = normalize(vec3(r.x, max(r.y, 0.02), r.z));
    let refl = reflection(p + n * 0.02, r, noise, sun, sun_rad);
    let ndv = max(dot(n, v), 1e-3);
    // The stylised floor fades in over the first 5 cm of depth: a waterline without a bright reflective halo.
    let depth_v = max(p.y - floor_w.y, 0.0);
    let floor_k = REFL_FLOOR * smoothstep(0.0, 0.05, depth_v);
    let fres = mix(floor_k, 1.0, F0 + (1.0 - F0) * pow(1.0 - ndv, 5.0));

    // ---- Sun glint (GGX, Schlick Fresnel; the sun disc is not in the reflected sky).
    let h = normalize(sun + v);
    let ndh = max(dot(n, h), 0.0);
    let ndl = max(dot(n, sun), 0.0);
    let a2 = GLINT_ALPHA * GLINT_ALPHA;
    let dd = ndh * ndh * (a2 - 1.0) + 1.0;
    let d_ggx = a2 / (PI * dd * dd);
    let fh = F0 + (1.0 - F0) * pow(1.0 - max(dot(h, v), 0.0), 5.0);
    // L = D·F·G / (4 n·l n·v) · E · n·l with G ≈ 1: the n·l cancels.
    let glint = sun_rad * d_ggx * fh / (4.0 * ndv) * step(1e-4, ndl) * vis * (1.0 - frame.night.y * 0.7);

    var color = below * (1.0 - fres) + refl * fres + glint;

    // ---- Whitewater (ADR-060): falls and the water below them break into streaky foam, lit like a matte surface.
    let foam_amt = clamp(max(i.flow.w, smoothstep(0.35, 0.8, steep)), 0.0, 1.0);
    if (foam_amt > 0.0) {
        let st = streaks(p, i.flow.xy, speed, steep, t);
        // Coverage grows with the foam amount but always leaves gaps between strands (water shows through).
        let thr = mix(0.7, 0.36, foam_amt);
        let fm = smoothstep(thr, thr + 0.22, st) * min(foam_amt * 1.5, 1.0);
        // Aerated water scatters: lit from the front (wrapped) and glowing when the sun is behind it.
        let wrap = (dot(n_geo, sun) + 0.5) / 1.5;
        let back = max(-dot(n_geo, sun), 0.0) * 0.6;
        let foam_col = vec3(0.9, 0.92, 0.9) * (sun_rad / PI * (max(wrap, 0.0) + back) * vis + ambient * 1.3
            + fill_light(frame, n_geo));
        color = mix(color, foam_col, fm);
    }

    if (dbg == 0u || dbg == 5u) {
        color = apply_haze(color, p, sun, sun_rad);
    } else if (dbg == 4u) {
        color = n * 0.5 + 0.5;
    }
    var o: FsOut;
    o.color = vec4(color, 1.0);
    let cu = vec2(i.cur.x / i.cur.w * 0.5 + 0.5, 0.5 - i.cur.y / i.cur.w * 0.5);
    let pu = vec2(i.prev.x / i.prev.w * 0.5 + 0.5, 0.5 - i.prev.y / i.prev.w * 0.5);
    o.motion = vec4(pu - cu, 0.0, 0.0);
    return o;
}
