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
#import "grass_common.wgsl"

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
// Foliage wind + push window (ADR-093): gusts ruffle calm water, debris drifts and is shoved by the cursor.
@group(0) @binding(11) var<uniform> gu: GrassUniforms;
@group(0) @binding(12) var t_push: texture_2d<f32>;

// Stylised water (ADR-061/062): clear over the shallows, deepening to a muted green-teal (natural, not saturated
// blue: user); crisp white foam rims where the water meets the ground; little mirror. Albedo-like body colours
// (linear), lit by the sun and the sky like any surface.
const SHALLOW: vec3<f32> = vec3(0.115, 0.26, 0.19);
const DEEP: vec3<f32> = vec3(0.03, 0.075, 0.072);
// Tint on the floor seen through clear water.
const CLEAR_TINT: vec3<f32> = vec3(0.8, 0.92, 0.85);
// Path through the water (m) over which it turns from clear to the deep colour.
const CLEAR_PATH: f32 = 1.8;
// Water depth (m) of the white rim along banks, rocks and stems.
const RIM_DEPTH: f32 = 0.06;
const F0: f32 = 0.02;
// Falling sheets use the water's own colours (user: "the colour of the already made water"): the body between the
// shallow and deep tones, streaks a lighter shallow tone.
const FALL_BLUE: vec3<f32> = (SHALLOW + DEEP) * 0.5;
const FALL_LIGHT: vec3<f32> = SHALLOW * 1.6;
// Reflections are kept but toned down (stylised, not a mirror).
const REFL_SCALE: f32 = 0.6;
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
    // [fall progress (0 lip .. 1 foot, −1 off falls), kind (0 surface, 1 fall body, ≥ 2 foam clump + phase)].
    @location(5) extra: vec2<f32>,
    // Fall bodies (ADR-080): [across the lip (m), time along the fall (s), half thickness (m), rope weight].
    @location(6) aux: vec4<f32>,
};

// Living shape (ADR-078): the foam at the foot of a fall rises into a churning, lumpy mound. Returns the displaced
// position at time `t`. (Falls themselves are bodies, `fall_at`.)
fn shape_at(pos: vec3<f32>, normal: vec3<f32>, foam: f32, t: f32) -> vec3<f32> {
    var p = pos;
    // Only on flat pool water, fading in well away from the fall.
    let calm = smoothstep(0.93, 0.99, normal.y);
    let f = foam * foam * calm;
    if (f > 0.0) {
        let lump = vnoise3(vec3(pos.xz * 0.9, t * 0.6)) * 0.65 + vnoise3(vec3(pos.xz * 2.3 + 7.0, t * 1.1)) * 0.35;
        p.y += f * (0.1 + 0.55 * lump);
    }
    return p;
}

// Fall bodies (ADR-080). The skin of a body moves in and out along its normal by `fall_disp` × its half thickness:
//   ropes  — columns of water across the lip, a 1D function of the across coordinate `s`, so they run straight down
//            the fall and the body is thick and thin across it;
//   bulges — carried with the water: functions of (τ − t), τ the time the water took to get here from the lip, so
//            they travel at the water's own speed and stretch as it accelerates (slow lumps at the lip, long surges
//            near the foot), offset per rope so neighbouring ropes surge out of step.
fn fall_disp(s: f32, tau: f32, t: f32) -> f32 {
    let rope = vnoise3(vec3(s * 2.3, 0.5, 3.0)) * 0.5 + vnoise3(vec3(s * 5.1 + 7.0, 0.5, 5.0)) * 0.33
        + vnoise3(vec3(s * 12.7 + 2.0, 0.5, 7.0)) * 0.17;
    let ph = tau - t;
    let off = vnoise3(vec3(s * 1.9 + 20.0, 0.5, 0.5)) * 7.0;
    let bulge = vnoise3(vec3(ph * 2.6 + off, s * 0.9, 1.0));
    let fine = vnoise3(vec3(ph * 8.0 + off * 1.7, s * 3.4, 2.0));
    return (rope - 0.5) * 1.3 + (bulge - 0.5) * 0.8 + (fine - 0.5) * 0.3;
}

// Rope weight of a skin point: its own (sides are rounder) × the build-up toward the lip (ADR-081: τ counts from the
// stream's departure, negative on the river) — gentle undulation on the river, full ropes just past the lip.
fn fall_weight(aux: vec4<f32>) -> f32 {
    return aux.w * mix(0.06, 1.0, smoothstep(-0.45, 0.1, aux.y));
}

// Skin point of a fall body at time `t` (`aux` = [s, τ, half thickness, rope weight]); never thinner than 30 %.
fn fall_at(pos: vec3<f32>, normal: vec3<f32>, aux: vec4<f32>, t: f32) -> vec3<f32> {
    return pos + normal * aux.z * max(fall_disp(aux.x, aux.y, t), -0.7) * fall_weight(aux);
}

// Foam clumps (ADR-079): each lump churns — its vertices pushed in and out by drifting noise over the sphere (a
// boiling surface), the whole clump breathing and bobbing on its own phase. `size` is the clump radius.
fn clump_at(pos: vec3<f32>, dir: vec3<f32>, size: f32, phase: f32, t: f32) -> vec3<f32> {
    let tt = t * 0.9 + phase * 37.0;
    let boil = vnoise3(dir * 2.2 + vec3(0.0, -tt, phase * 11.0)) * 0.65 + vnoise3(dir * 4.7 + vec3(tt * 0.6, 3.0, phase))
        * 0.35;
    let breathe = 0.85 + 0.15 * sin(tt * 1.3 + phase * 6.28);
    let r = size * (0.7 + 0.6 * boil) * breathe;
    let centre = pos - dir * vec3(size, size * 0.7, size);
    return centre + dir * vec3(r, r * 0.7, r) + vec3(0.0, 0.08 * size * sin(tt * 2.1), 0.0);
}

// Splashes at the foot of a fall (ADR-084). A drop flies its ballistic arc from the launch point (`normal` = launch
// velocity) and starts again when it lands, on its own phase. The quad is stretched along the drop's motion (fast
// drops read as streaks). `aux` out = [corner, speed, 0]; `flow` out = [centre, sun visibility]; lit once per drop.
fn splash_vs(pos: vec3<f32>, normal: vec3<f32>, flow: vec4<f32>, t: f32) -> VsOut {
    var o: VsOut;
    let g = 9.81;
    let air = max(2.0 * normal.y / g, 0.05);
    let u = fract(t / air + flow.w) * air;
    let vel = vec3(normal.x, normal.y - g * u, normal.z);
    let c = pos + vec3(normal.x * u, normal.y * u - 0.5 * g * u * u, normal.z * u);
    let speed = length(vel);
    let along = vel / max(speed, 1e-3);
    let to_cam = normalize(frame.camera_pos.xyz - c);
    var side = cross(along, to_cam);
    side = select(normalize(side), normalize(cross(vec3(0.0, 1.0, 0.0), to_cam)), length(side) < 1e-3);
    let r = flow.z;
    // Teardrop: stretched along the motion, more when fast.
    let p = c + side * flow.x * r + along * flow.y * (r + speed * 0.035);
    let clip = frame.view_proj * vec4(p, 1.0);
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.cur = clip;
    o.prev = clip;
    o.world = p;
    var sh: array<vec4<f32>, 9>;
    for (var k = 0u; k < 9u; k++) { sh[k] = sky[k]; }
    let amb = sh9_irradiance(sh, vec3(0.0, 1.0, 0.0)) * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb;
    o.normal = amb * 1.2 + fill_light(frame, vec3(0.0, 1.0, 0.0));
    o.flow = vec4(c, surface_sun(c, 0.5));
    o.extra = vec2(0.0, 3.0);
    o.aux = vec4(flow.xy, speed, 0.0);
    return o;
}

// Splash fragment (ADR-084): a glossy little sphere of white water — lit side, the sky reflected toward its rim, a
// sun glint — with a soft edge (flat-shaded discs read as confetti); blended, writes neither depth nor motion;
// depth-tested against the opaque scene by hand (it drew through the ground without).
@fragment
fn fs_splash(i: VsOut) -> FsOut {
    let q = i.aux.xy;
    let r2 = dot(q, q);
    if (r2 > 1.0) { discard; }
    // Hidden by the opaque scene (reversed Z: larger is nearer); the pass's own depth is the water's only.
    if (textureLoad(t_depth, vec2<i32>(i.clip.xy), 0) > i.clip.z) { discard; }
    let sun = frame.sun_dir.xyz;
    let sun_rad = sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w;
    // A sphere normal from the quad corner (screen-facing frame: good enough for a drop).
    let to_cam = normalize(frame.camera_pos.xyz - i.world);
    let right = normalize(cross(vec3(0.0, 1.0, 0.0), to_cam));
    let up = cross(to_cam, right);
    let n = normalize(right * q.x + up * q.y + to_cam * sqrt(max(1.0 - r2, 0.0)));
    let wrap = max((dot(n, sun) + 0.3) / 1.3, 0.0);
    // Lit from above, darker underneath, even in shade (a flat ambient made discs).
    let sky_shade = 0.55 + 0.45 * (n.y * 0.5 + 0.5);
    var col = vec3(0.9, 0.94, 0.96) * (i.normal * sky_shade + sun_rad / PI * wrap * i.flow.w);
    let fres = pow(1.0 - max(dot(n, to_cam), 0.0), 3.0);
    let rr = reflect(-to_cam, n);
    col = mix(col, sky_seen(normalize(vec3(rr.x, max(rr.y, 0.02), rr.z)), sun, sun_rad), fres * 0.5);
    let h = normalize(sun + to_cam);
    col += sun_rad * pow(max(dot(n, h), 0.0), 80.0) * i.flow.w * 0.35;
    if (frame.debug.x == 0u || frame.debug.x == 5u) { col = apply_haze(col, i.world, sun, sun_rad); }
    var o: FsOut;
    o.color = vec4(col, 1.0 - smoothstep(0.85, 1.0, r2));
    o.motion = vec4(0.0);
    return o;
}

@vertex
fn vs(
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) flow: vec4<f32>,
    @location(3) extra: vec2<f32>,
    @location(4) aux: vec4<f32>,
) -> VsOut {
    var o: VsOut;
    o.extra = extra;
    o.aux = aux;
    let t = frame.params2.w;
    if (extra.y > 0.5 && extra.y < 1.5) {
        // Fall body: ropes and bulges on the skin (shaded per pixel from the same function).
        let p = fall_at(pos, normal, aux, t);
        o.normal = normal;
        o.flow = flow;
        let clip = frame.view_proj * vec4(p, 1.0);
        o.cur = clip;
        o.prev = frame.prev_view_proj * vec4(fall_at(pos, normal, aux, t - 1.0 / 60.0), 1.0);
        o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
        o.world = p;
        return o;
    }
    if (extra.y >= 4.0) {
        let p = debris_at(pos, normal, flow, t, gu.wind);
        o.normal = vec3(0.0, 1.0, 0.0);
        o.flow = flow;
        o.aux = vec4(aux.rgb, normal.y);
        let clip = frame.view_proj * vec4(p, 1.0);
        o.cur = clip;
        o.prev = frame.prev_view_proj * vec4(debris_at(pos, normal, flow, t - 1.0 / 60.0, gu.wind_prev), 1.0);
        o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
        o.world = p;
        return o;
    }
    if (extra.y >= 3.0) {
        return splash_vs(pos, normal, flow, t);
    }
    if (extra.y >= 2.0) {
        let phase = fract(extra.y);
        let p = clump_at(pos, normal, extra.x, phase, t);
        // Normal from the boiled neighbours along two tangents.
        let tb = basis(normal);
        let e = 0.25;
        let pa = clump_at(pos, normalize(normal + tb[0] * e), extra.x, phase, t);
        let pb = clump_at(pos, normalize(normal + tb[1] * e), extra.x, phase, t);
        var nn = normalize(cross(pa - p, pb - p));
        if (dot(nn, normal) < 0.0) { nn = -nn; }
        o.normal = nn;
        o.flow = flow;
        let clip = frame.view_proj * vec4(p, 1.0);
        o.cur = clip;
        o.prev = frame.prev_view_proj * vec4(clump_at(pos, normal, extra.x, phase, t - 1.0 / 60.0), 1.0);
        o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
        o.world = p;
        return o;
    }
    let p = shape_at(pos, normal, flow.w, t);
    // Normal of the displaced shape (finite differences on the foam mound; sheets keep their own normal).
    var n = normal;
    if (flow.w > 0.05) {
        let e = 0.2;
        let px = shape_at(pos + vec3(e, 0.0, 0.0), normal, flow.w, t).y - shape_at(pos - vec3(e, 0.0, 0.0), normal, flow.w, t).y;
        let pz = shape_at(pos + vec3(0.0, 0.0, e), normal, flow.w, t).y - shape_at(pos - vec3(0.0, 0.0, e), normal, flow.w, t).y;
        n = normalize(normal + vec3(-px, 0.0, -pz) / (2.0 * e) * normal.y);
    }
    o.normal = n;
    o.flow = flow;
    let clip = frame.view_proj * vec4(p, 1.0);
    o.cur = clip;
    // Motion vectors: where this point was a frame ago (camera and shape).
    o.prev = frame.prev_view_proj * vec4(shape_at(pos, normal, flow.w, t - 1.0 / 60.0), 1.0);
    // Jittered like the G-buffer so the surface lines up with the ground it is composited over.
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.world = p;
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

// Ripple slope (d height / dx, d height / dz) at `xz`. The height (m) is four octaves of drifting, slowly evolving
// value noise, each octave rotated by an irrational angle and scaled by a non-integer factor, so neither the lattice
// nor any wave train repeats (a sum of sines tiled visibly, ADR-059). Octaves smaller than ~3 footprints fade out (no
// shimmer at distance). The slope comes from the noise's analytic gradient (ADR-094: one noise evaluation per
// octave; central differences of the height took four).
fn ripple_slope(xz: vec2<f32>, t: f32, footprint: f32) -> vec2<f32> {
    var s = vec2(0.0);
    var freq = 0.9;
    var amp = 0.016;
    for (var i = 0u; i < 4u; i++) {
        let fi = f32(i);
        let ang = 0.7 + fi * 2.39996;
        let c = cos(ang);
        let sn = sin(ang);
        let q = vec2(c * xz.x - sn * xz.y, sn * xz.x + c * xz.y) * freq;
        let drift = vec2(0.35, 0.12) * t * (0.6 + 0.25 * fi);
        let fade = 1.0 - smoothstep(0.12, 0.35, footprint * freq);
        let g = vnoise3_d(vec3(q + drift, t * (0.25 + 0.1 * fi) + fi * 17.3)).yz;
        // Back through the rotation: d/dx = (c, s)·g, d/dz = (−s, c)·g.
        s += vec2(c * g.x + sn * g.y, c * g.y - sn * g.x) * (freq * amp * fade);
        freq *= 2.13;
        amp *= 0.5;
    }
    return s;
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

// ---- Still-water texture (ADR-086) ----

// Ripple rings: now and then a ring expands and fades at a random spot, as if something touched the water. Cells of
// 3 m; each cell runs its own 5-8 s cycle and holds a ring in ~45 % of cycles, at a random centre; a ring grows at
// 0.35 m/s for 3 s (two crests). Returns [slope x, slope z, line]: the slope tilts the normal (it shows in the
// reflection), the line is a faint light along the crest.
fn ripple_rings(xz: vec2<f32>, t: f32, footprint: f32) -> vec3<f32> {
    let cell = 3.0;
    let c0 = floor(xz / cell);
    var out = vec3(0.0);
    for (var dj = -1; dj <= 1; dj++) {
        for (var di = -1; di <= 1; di++) {
            let c = c0 + vec2(f32(di), f32(dj));
            let hc = fract(sin(dot(c, vec2(127.1, 311.7))) * 43758.5453);
            let period = 5.0 + 3.0 * hc;
            let cyc = floor(t / period + hc * 13.0);
            let age = fract(t / period + hc * 13.0) * period;
            let hk = fract(sin(dot(vec3(c, cyc), vec3(12.9898, 78.233, 37.719))) * 43758.5453);
            if (hk > 0.45 || age > 3.0) { continue; }
            let hx = fract(hk * 91.7);
            let hy = fract(hk * 53.3 + 0.37);
            let centre = (c + vec2(hx, hy)) * cell;
            let d = xz - centre;
            let dist = length(d);
            let fade = (1.0 - age / 3.0) * (1.0 - age / 3.0) * smoothstep(0.0, 0.15, age);
            for (var k = 0; k < 2; k++) {
                let rad = 0.35 * age - f32(k) * 0.14;
                if (rad <= 0.0) { continue; }
                let x = (dist - rad) / 0.05;
                let g = exp(-x * x);
                let amp = fade * select(1.0, 0.55, k == 1);
                // Radial slope of a gaussian crest (d/dr of exp(-x²) = −2x/w · exp(-x²)).
                let dr = -2.0 * x * g * amp * 0.09;
                out += vec3(d / max(dist, 1e-3) * dr, g * amp);
            }
        }
    }
    // Thin features fade before they alias.
    return out * (1.0 - smoothstep(0.03, 0.08, footprint));
}

// Gust patches ("cat's paws", ADR-093): where a wind wave (grass_common.wgsl, the same bands that sweep the meadow)
// passes over calm water, fine ripples roughen the surface and run downwind with it. Returns [slope x, slope z,
// amount]; zero in a lull, so calm stretches cost one wave lookup.
fn gust_slope(xz: vec2<f32>, t: f32, footprint: f32) -> vec3<f32> {
    let strength = gu.wind.z;
    if (strength < 0.02) { return vec3(0.0); }
    let wave = wind_wave(xz, t);
    let amount = smoothstep(0.1, 0.6, wave) * min(strength / 0.25, 1.5);
    // Fine ripples fade before they alias.
    let fade = 1.0 - smoothstep(0.03, 0.1, footprint);
    if (amount * fade < 0.01) { return vec3(0.0); }
    let dir = gu.wind.xy;
    let perp = vec2(-dir.y, dir.x);
    // Crests run across the wind (noise squeezed along it), carried downwind at ~1.2 m/s.
    let q = vec2(dot(xz, dir) - t * 1.2, dot(xz, perp));
    // Gradient of the gust height (0.65 × noise(q × (9, 5)) + 0.35 × noise(q × (19, 11) + 3.7), evolving in t) in the
    // wind frame, analytic (ADR-094).
    let g1 = vnoise3_d(vec3(q * vec2(9.0, 5.0), t * 0.9)).yz;
    let g2 = vnoise3_d(vec3(q * vec2(19.0, 11.0) + 3.7, t * 1.4)).yz;
    let ga = 0.65 * 9.0 * g1.x + 0.35 * 19.0 * g2.x;
    let gb = 0.65 * 5.0 * g1.y + 0.35 * 11.0 * g2.y;
    // Back from the wind frame to world xz; heights of ~4 mm.
    let s = (dir * ga + perp * gb) * 0.006 * amount * fade;
    return vec3(s, amount * fade);
}

// Broken reflections: the reflection is split into wobbling horizontal bands (each a strip across the view, a little
// wider far away), each shifted sideways by its own amount — reflected trunks, reeds and banks break into staggered
// segments, the painterly look of a pond. The bands also carry horizontal strokes (long across the view, one band
// thick) that reflect more or less of the sky: on our low-reflection water the shift alone did not show (ADR-086).
// Returns [sideways tilt for the reflection normal, reflection strength × (0.45-1.8)].
fn reflection_bands(p: vec3<f32>, v: vec3<f32>, dist: f32, t: f32) -> vec2<f32> {
    // Bands are rings of equal horizontal distance from the camera (strips across the view); strokes run along them
    // (noise long around the ring, thin across it). Built from the position relative to the camera: per-pixel view
    // directions turned the strokes into rays toward the vanishing point.
    let rel = p.xz - frame.camera_pos.xz;
    let rh = length(rel);
    let freq = 3.5 / (1.0 + dist * 0.06);
    let bc = rh * freq + (vnoise3(vec3(p.xz * 0.4, t * 0.05)) - 0.5) * 1.4;
    let bi = floor(bc);
    let f = fract(bc);
    let off = fract(sin(bi * 12.9898) * 43758.5453) - 0.5 + 0.35 * sin(t * 0.9 + bi * 1.7);
    let off2 = fract(sin((bi + 1.0) * 12.9898) * 43758.5453) - 0.5 + 0.35 * sin(t * 0.9 + (bi + 1.0) * 1.7);
    let stroke = smoothstep(0.42, 0.72, vnoise3(vec3(rel * (0.6 / (1.0 + rh * 0.08)), bc * 0.9 + t * 0.04)));
    let edge = 1.0 - abs(2.0 * f - 1.0);
    return vec2(mix(off, off2, smoothstep(0.8, 1.0, f)), mix(0.45, 1.8, stroke * smoothstep(0.0, 0.35, edge)));
}

// Push field lean (tip lean per unit height, ADR-021) at `xz`, bilinear; zero outside the window or without grass.
fn push_at(xz: vec2<f32>) -> vec2<f32> {
    let n = gu.push.w;
    if (n < 1.0) { return vec2(0.0); }
    let g = (xz - gu.push.xy) / gu.push.z - 0.5;
    if (any(g < vec2(0.0)) || any(g > vec2(n - 1.001))) { return vec2(0.0); }
    let i = vec2<i32>(floor(g));
    let f = fract(g);
    let a = textureLoad(t_push, i, 0).xy;
    let b = textureLoad(t_push, i + vec2(1, 0), 0).xy;
    let c = textureLoad(t_push, i + vec2(0, 1), 0).xy;
    let d = textureLoad(t_push, i + vec2(1, 1), 0).xy;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// Slope of the dimple the push field presses into calm water: depth ∝ how far the grass there is laid over (the
// cursor, ADR-021), springing back with it.
fn cursor_slope(xz: vec2<f32>) -> vec2<f32> {
    if (gu.push.w < 1.0) { return vec2(0.0); }
    let e = 0.15;
    let hx = length(push_at(xz + vec2(e, 0.0))) - length(push_at(xz - vec2(e, 0.0)));
    let hz = length(push_at(xz + vec2(0.0, e))) - length(push_at(xz - vec2(0.0, e)));
    return -vec2(hx, hz) / (2.0 * e) * 0.03;
}

// Floating debris (ADR-086): a leaf or petal lying on the water, wandering in its own small loop, turning slowly and
// bobbing with the ripples. `normal` = [half length, variant, angle], `flow` = [corner, wander, phase].
// ADR-093: gusts carry it downwind and it springs back after them (the same wind as the plants, state `ws`), and the
// push field (the editor cursor) shoves it aside — both bounded, so it stays on the water.
fn debris_at(pos: vec3<f32>, normal: vec3<f32>, flow: vec4<f32>, t: f32, ws: vec4<f32>) -> vec3<f32> {
    let ph = flow.w;
    let w = wind_at_state(pos.xz, u32(ph * 1023.0) * 2654435761u, 0.0, 0.1, ws);
    var shove = w.bend.xz * 0.3 + push_at(pos.xz) * 0.25;
    shove *= min(1.0, 0.3 / max(length(shove), 1e-4));
    let o = vec2(sin(t * 0.07 + ph * 6.28), sin(t * 0.053 + ph * 11.0)) * flow.z + shove;
    let ang = normal.z + t * 0.06 * (ph - 0.5);
    let ca = cos(ang);
    let sa = sin(ang);
    let size = normal.x;
    // Leaves are long and narrow, petals round.
    let l = vec2(flow.x * size * select(0.45, 1.0, normal.y > 0.5), flow.y * size);
    let rot = vec2(l.x * ca - l.y * sa, l.x * sa + l.y * ca);
    let bob = sin(t * 1.3 + ph * 20.0) * 0.003;
    return pos + vec3(o.x + rot.x, bob, o.y + rot.y);
}

// Fleck field in a frame aligned with the current (ADR-085): stretched along it by the speed (dots on still water,
// streaks on a current), domain-warped and built from two octaves at an irrational scale and angle (one lattice octave
// drew repeating grids). Evolves only slowly in place: the motion is the current carrying it.
fn fleck_field(q: vec2<f32>, d: vec2<f32>, stretch: f32, t: f32) -> f32 {
    var x = vec2(dot(q, vec2(-d.y, d.x)), dot(q, d) / stretch) * 6.5;
    let wv = vec2(vnoise3(vec3(x * 0.29, t * 0.04)), vnoise3(vec3(x * 0.29 + 17.3, t * 0.04 + 4.1))) - 0.5;
    x += wv * 2.6;
    let r = vec2(0.7374 * x.x - 0.6755 * x.y, 0.6755 * x.x + 0.7374 * x.y) * 2.31;
    return vnoise3(vec3(x, t * 0.1)) * 0.62 + vnoise3(vec3(r + 5.1, t * 0.13 + 2.0)) * 0.38;
}

// White flecks on the water, carried by the current (ADR-085): two copies of the field advected along the flow and
// restarted half a period apart, cross-faded before the threshold (the flow-map trick: no endless shearing where the
// speed varies). Still water keeps round, slowly drifting specks.
fn flecks(xz: vec2<f32>, flow: vec2<f32>, speed: f32, t: f32) -> f32 {
    let d = select(vec2(1.0, 0.0), flow / max(length(flow), 1e-4), length(flow) > 1e-3);
    let stretch = 1.0 + min(speed, 1.5) * 5.0;
    if (speed < 0.02) {
        return fleck_field(xz + vec2(0.11, 0.07) * t, d, 1.0, t);
    }
    let period = 3.0;
    let ph0 = fract(t / period);
    let ph1 = fract(t / period + 0.5);
    let w0 = 1.0 - abs(2.0 * ph0 - 1.0);
    let a = fleck_field(xz - flow * ph0 * period, d, stretch, t);
    let b = fleck_field(xz - flow * ph1 * period + vec2(7.31, 2.93), d, stretch, t);
    // Keep the contrast through the cross-fade (an average of two noises is flatter: the flecks thinned out and
    // came back every half period).
    let wb = 1.0 - w0;
    return 0.5 + (a * w0 + b * wb - 0.5) / sqrt(w0 * w0 + wb * wb);
}

// Strands on a falling sheet (ADR-072): oriented by gravity, not by the flow vector (which is noisy on a cliff and
// bent the strands into shapes). `across` runs horizontally along the face, the pattern scrolls straight down and is
// stretched ~25× along the fall, so every strand is a vertical line to the bottom.
fn fall_strands(p: vec3<f32>, n: vec3<f32>, t: f32) -> f32 {
    // Across-coordinate along the face from one of 16 fixed horizontal axes (ADR-073): the face's own tangent
    // wobbles with the mesh normal, and multiplied by world coordinates that wobble bent the strands; a single x/z
    // pair slanted them on faces between the axes. The face orientation picks the two nearest axes and cross-fades
    // their (independent) patterns, so strands stay within ~6° of the true fall line on any face.
    let nh = select(vec2(1.0, 0.0), normalize(n.xz), length(n.xz) > 1e-3);
    let ang = atan2(nh.y, nh.x);
    let steps = 16.0;
    let f = ang / (2.0 * PI) * steps;
    let k0 = floor(f);
    let wk = f - k0;
    let a0 = strand_on_axis(p, k0, steps, t);
    let a1 = strand_on_axis(p, k0 + 1.0, steps, t);
    return mix(a0, a1, smoothstep(0.0, 1.0, wk));
}

// Strands across axis `k` of `steps` (the across direction is perpendicular to that face orientation): a 1D
// function of the across coordinate only, so every edge runs straight down; octaves at unrelated frequencies and
// a per-axis seed (no period, no shared pattern between neighbouring axes). Strands slowly widen and narrow.
fn strand_on_axis(p: vec3<f32>, k: f32, steps: f32, t: f32) -> f32 {
    let ka = ((k % steps) + steps) % steps;
    let ang = ka / steps * 2.0 * PI;
    let u = dot(p.xz, vec2(-sin(ang), cos(ang)));
    let seed = ka * 17.31;
    // Across: strand widths and spacing (1D in u: straight vertical edges).
    let a = vnoise3(vec3(u * 3.7 + seed, 0.0, t * 0.13));
    let b = vnoise3(vec3(u * 8.3 + 3.1 + seed, 0.0, t * 0.17 + 1.7));
    let c = vnoise3(vec3(u * 17.9 + 7.3 + seed, 0.0, 4.1));
    let across = a * 0.5 + b * 0.3 + c * 0.2;
    // Falling: breaks and bright streaks sliding down each strand at ~4 m/s. A 1D noise along the fall, offset per
    // strand by a 1D noise of u, so the moving ends are smooth curves (never 2D-lattice polygons) and neighbouring
    // strands fall out of step. Two scales: long slow surges and short fast flecks.
    let down = p.y + 4.0 * t;
    let off = vnoise3(vec3(u * 2.3 + seed + 40.0, 0.0, 0.0)) * 9.0;
    let off2 = vnoise3(vec3(u * 6.1 + seed + 70.0, 0.0, 0.0)) * 9.0;
    let surge = vnoise3(vec3(down * 0.45 + off, seed + 3.0, 0.0)) - 0.5;
    let fleck = vnoise3(vec3(down * 1.6 + off2, seed + 9.0, 0.0)) - 0.5;
    return across + surge * 0.32 + fleck * 0.16;
}

// Whitewater 0..1 on a fall or below it, scrolling downstream. Constant coordinate factors (an interpolated
// steepness scaling them warped the pattern into chevrons) and two layers restarting half a period apart (speed
// varies along the river: a single scroll by speed × t would shear without bound). Falling sheets use
// `fall_strands`.
fn streaks(p: vec3<f32>, flow: vec2<f32>, speed: f32, steep: f32, t: f32, n: vec3<f32>) -> f32 {
    let d = select(vec2(1.0, 0.0), normalize(flow), length(flow) > 1e-3);
    let across = dot(p.xz, vec2(-d.y, d.x));
    let along = dot(p.xz, d);
    let period = 2.0;
    let ph0 = fract(t / period);
    let ph1 = fract(t / period + 0.5);
    let w0 = 1.0 - abs(2.0 * ph0 - 1.0);
    let a = foam_pattern(across, along - speed * ph0 * period, 0.0, t);
    let b = foam_pattern(across + 9.7, along - speed * ph1 * period, 0.0, t);
    let flat = a * w0 + b * (1.0 - w0);
    return mix(flat, fall_strands(p, n, t), smoothstep(0.1, 0.3, steep));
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

// A fall body (ADR-080), shaded by the water it holds: per-pixel normal from the rope/bulge field, the local
// thickness along the view (thinnest at its rounded edges) absorbs the refracted cliff behind it and scatters the
// water's own colour; aerated water (white) gathers on rope crests and surges, a little at the lip, more and more
// toward the foot; sky Fresnel and a soft glint on the bulges; the sun glows through the thin parts from behind.
fn shade_fall(i: VsOut, nb: vec3<f32>, v: vec3<f32>, noise: f32, ground_d: f32, sun: vec3<f32>, sun_rad: vec3<f32>)
    -> FsOut {
    let t = frame.params2.w;
    let p = i.world;
    let s = i.aux.x;
    let tau = i.aux.y;
    let hh = i.aux.z;
    let wgt = fall_weight(i.aux);
    let speed = max(i.flow.z, 0.5);
    let d3 = vec3(i.flow.x, 0.0, i.flow.y);
    let t3 = vec3(-d3.z, 0.0, d3.x);
    // Down the body (direction of travel): perpendicular to the skin normal and the lip.
    var fd = cross(nb, t3);
    fd = select(normalize(fd), vec3(0.0, -1.0, 0.0), length(fd) < 1e-3);
    if (dot(fd, d3 - vec3(0.0, 1.0, 0.0)) < 0.0) { fd = -fd; }
    let disp = fall_disp(s, tau, t);
    let es = 0.03;
    let et = 0.01;
    // Forward differences (three evaluations, not five: the fall's pixels are the water pass's dearest).
    let gs = (fall_disp(s + es, tau, t) - disp) / es * hh * wgt;
    let gt = (fall_disp(s, tau + et, t) - disp) / et * hh * wgt / speed;
    let n = normalize(nb - t3 * gs - fd * gt);
    let ndv = abs(dot(n, v));

    // Water along the view: a rounded body is thickest face-on and thins toward its silhouette.
    let hl = hh * (1.0 + max(disp, -0.7) * wgt);
    let path = 2.0 * hl * (0.35 + 0.65 * ndv);
    // Clear water (ADR-082): ~40 % of what is behind shows through a typical 0.4 m path (was ~20 %).
    let trans = exp(-path * 2.2);

    // What is behind, bent by the water (only what lies behind the body; else straight through).
    let res = vec2<i32>(frame.resolution.xy);
    let uv = i.clip.xy * frame.resolution.zw;
    var ground_w = p - v * 3.0;
    if (ground_d > 0.0) { ground_w = world_from_depth(uv, ground_d, frame.inv_view_proj); }
    let behind = clamp(distance(p, ground_w), 0.2, 3.0);
    let q = project(p + refract(-v, n, 0.75) * behind, frame.view_proj);
    var quv = q.xy;
    let qd = textureLoad(t_depth, clamp(vec2<i32>(quv * frame.resolution.xy), vec2(0), res - 1), 0);
    if (any(quv < vec2(0.0)) || any(quv > vec2(1.0)) || qd > i.clip.z) { quv = uv; }
    // What lies behind, lit by the world as it is (ADR-082: the water lets the light through, nothing is added).
    let bg = textureSampleLevel(t_radiance, s_lin, quv, 0.0).rgb;

    // Light on the water: form-shaded (wrap), the sun partly carried into the water rather than lit off its skin.
    var sh: array<vec4<f32>, 9>;
    for (var k = 0u; k < 9u; k++) { sh[k] = sky[k]; }
    let amb = sh9_irradiance(sh, n) * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb;
    let vis = surface_sun(p + nb * 0.05, noise);
    let ndl = dot(n, sun);
    let crest = clamp((disp + 0.6) / 1.2, 0.0, 1.0);
    // Troughs between ropes are occluded (the body's own folds).
    let occl = mix(0.7, 1.0, smoothstep(0.2, 0.7, crest));
    let lit = (amb * occl + sun_rad / PI * max((ndl + 0.15) / 1.15, 0.0) * vis * 0.3) + fill_light(frame, n);

    // Three tones in the water's own colours (ADR-075/076) on a body: thin water lighter, thick water deep; a light
    // band beside each white strand; white strands. Strands run along the flow (functions of the across coordinate
    // and of τ − t: they fall and stretch with the water), dense at the lip, sparse mid-fall, dense at the foot,
    // gathered on rope crests and on the rounded sides.
    let prog = max(i.extra.x, 0.0);
    let ph = tau - t;
    let streak = vnoise3(vec3(s * 8.0, ph * 1.2, 4.0)) * 0.55 + vnoise3(vec3(s * 19.0 + 3.0, ph * 2.5, 6.0)) * 0.3
        + vnoise3(vec3(s * 41.0 + 9.0, ph * 5.0, 8.0)) * 0.15;
    // On the river before the lip (τ < 0) a few streaks only, gathering toward the edge.
    let cover = mix(0.06, mix(mix(0.55, 0.22, smoothstep(0.03, 0.35, prog)), 0.6, smoothstep(0.6, 0.95, prog)),
        smoothstep(-0.5, 0.02, tau)) + (crest - 0.5) * 0.35 + (1.0 - i.aux.w) * 0.2;
    let thr = 1.0 - clamp(cover, 0.02, 0.95);
    let white_amt = smoothstep(thr, thr + 0.025, streak);
    let band = smoothstep(thr - 0.06, thr - 0.045, streak);
    let tone = mix(FALL_BLUE * 1.3, DEEP * 1.2, smoothstep(0.15, 0.6, path));
    let body = mix(tone, FALL_LIGHT, band * 0.6) * lit;
    var col = bg * CLEAR_TINT * trans + body * (1.0 - trans);
    // Sun behind the fall: the thin water glows.
    let back = pow(max(dot(-v, sun), 0.0), 4.0);
    col += SHALLOW * 3.0 * sun_rad / PI * back * vis * (0.25 + trans);
    let white = vec3(0.92, 0.95, 0.96) * (sun_rad / PI * max((ndl + 0.6) / 1.6, 0.0) * vis + amb * 1.25 * occl
        + fill_light(frame, n));
    col = mix(col, white, white_amt);

    // Sky reflection (Fresnel: brightest along the rounded edges) and a soft glint on the bulges.
    let fres = F0 + (1.0 - F0) * pow(1.0 - ndv, 5.0);
    let rr = reflect(-v, n);
    let refl = sky_seen(normalize(vec3(rr.x, max(rr.y, 0.02), rr.z)), sun, sun_rad);
    // A body of water is glassy: some sky on every part of it, most on the rounded edges and the lip's roll.
    col = mix(col, refl, (0.06 + fres * 0.55) * (1.0 - white_amt));
    let hv = normalize(sun + v);
    let ndh = max(dot(n, hv), 0.0);
    let a2 = 0.2 * 0.2;
    let dd = ndh * ndh * (a2 - 1.0) + 1.0;
    let fh = F0 + (1.0 - F0) * pow(1.0 - max(dot(hv, v), 0.0), 5.0);
    col += sun_rad * a2 / (PI * dd * dd) * fh / (4.0 * max(ndv, 0.05)) * step(0.0, ndl) * vis * 0.5
        * (1.0 - white_amt) * (1.0 - frame.night.y * 0.7);

    let dbg = frame.debug.x;
    if (dbg == 0u || dbg == 5u) {
        col = apply_haze(col, p, sun, sun_rad);
    } else if (dbg == 4u) {
        col = n * 0.5 + 0.5;
    }
    var o: FsOut;
    // Fades in over the river at the start of its run-in (flow.w).
    o.color = vec4(col, i.flow.w);
    o.motion = water_motion(i);
    return o;
}

// Each kind has its own pipeline and entry point (ADR-094): the surface's ripples, rings and gusts are not paid by
// fall, clump and debris pixels, and those paths' registers are not held by every surface pixel. `WaterGpu` draws
// the kinds in the mesh's order: surface, clumps, debris, falls.

// Hidden by the opaque scene (manual depth test, reversed Z: larger is nearer; the bank hides the plane), or an
// analysis view of the ground under the water (indirect, AO, shadow).
fn hidden(i: VsOut, ground_d: f32) -> bool {
    let dbg = frame.debug.x;
    return ground_d > i.clip.z || dbg == 1u || dbg == 2u || dbg == 3u;
}

// Screen-space motion of a water fragment (its own: TAA reprojects the water, not the ground under it).
fn water_motion(i: VsOut) -> vec4<f32> {
    let cu = vec2(i.cur.x / i.cur.w * 0.5 + 0.5, 0.5 - i.cur.y / i.cur.w * 0.5);
    let pu = vec2(i.prev.x / i.prev.w * 0.5 + 0.5, 0.5 - i.prev.y / i.prev.w * 0.5);
    return vec4(pu - cu, 0.0, 0.0);
}

fn frag_noise(i: VsOut) -> f32 {
    return ign(i.clip.xy + f32(u32(frame.jitter.z) % 64u) * 5.588238);
}

fn sun_radiance() -> vec3<f32> {
    return sky[9].rgb * frame.sun_color.rgb * frame.sun_color.w;
}

// Floating leaf or petal (ADR-086): cut to its outline (a leaf narrows to both tips, a petal is round), a darker
// midrib on leaves, lit like the water's surface.
@fragment
fn fs_debris(i: VsOut) -> FsOut {
    if (hidden(i, textureLoad(t_depth, vec2<i32>(i.clip.xy), 0))) { discard; }
    let q = i.flow.xy;
    let petal = i.aux.w > 0.5;
    if (petal) {
        if (dot(q, q) > 1.0) { discard; }
    } else {
        // Pointed at both ends, widest a little toward the stem.
        if (abs(q.x) > pow(max(1.0 - q.y * q.y, 0.0), 1.2) * (1.0 - 0.25 * q.y)) { discard; }
    }
    let p = i.world;
    let sun = frame.sun_dir.xyz;
    let sun_rad = sun_radiance();
    var shd: array<vec4<f32>, 9>;
    for (var k = 0u; k < 9u; k++) { shd[k] = sky[k]; }
    let amb_d = sh9_irradiance(shd, vec3(0.0, 1.0, 0.0)) * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb;
    let vis_d = surface_sun(p + vec3(0.0, 0.02, 0.0), frag_noise(i));
    let rib = select(1.0 - 0.3 * exp(-pow(q.x / 0.08, 2.0)), 1.0, petal);
    var cd = i.aux.rgb * rib * (amb_d + sun_rad / PI * max(sun.y, 0.0) * vis_d + fill_light(frame, vec3(0.0, 1.0,
        0.0)));
    let dbg = frame.debug.x;
    if (dbg == 0u || dbg == 5u) { cd = apply_haze(cd, p, sun, sun_rad); }
    var od: FsOut;
    od.color = vec4(cd, 1.0);
    od.motion = water_motion(i);
    return od;
}

@fragment
fn fs_fall(i: VsOut) -> FsOut {
    let ground_d = textureLoad(t_depth, vec2<i32>(i.clip.xy), 0);
    if (hidden(i, ground_d)) { discard; }
    let v = normalize(frame.camera_pos.xyz - i.world);
    return shade_fall(i, normalize(i.normal), v, frag_noise(i), ground_d, frame.sun_dir.xyz, sun_radiance());
}

// Foam clumps (ADR-079): solid white lumps, wrap-lit with soft cel steps, darker toward their underside and the
// water (occlusion), cool in shade.
@fragment
fn fs_clump(i: VsOut) -> FsOut {
    if (hidden(i, textureLoad(t_depth, vec2<i32>(i.clip.xy), 0))) { discard; }
    let p = i.world;
    let t = frame.params2.w;
    let n_geo = normalize(i.normal);
    let sun = frame.sun_dir.xyz;
    let sun_rad = sun_radiance();
    var shc: array<vec4<f32>, 9>;
    for (var k = 0u; k < 9u; k++) { shc[k] = sky[k]; }
    let amb = sh9_irradiance(shc, n_geo) * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb;
    let vis_c = surface_sun(p + n_geo * 0.05, frag_noise(i));
    let wrap = max((dot(n_geo, sun) + 0.45) / 1.45, 0.0);
    let cel = mix(0.55, 1.0, smoothstep(0.35, 0.55, wrap));
    let occl = mix(0.55, 1.0, smoothstep(-0.6, 0.5, n_geo.y));
    let lump = vnoise3(p * 3.0 + vec3(0.0, -t * 0.7, 0.0));
    var cc = vec3(0.93, 0.96, 0.97) * (sun_rad / PI * cel * vis_c + amb * 1.4 + fill_light(frame, n_geo)) * occl
        * mix(0.88, 1.0, smoothstep(0.4, 0.6, lump));
    let dbg = frame.debug.x;
    if (dbg == 0u || dbg == 5u) { cc = apply_haze(cc, p, sun, sun_rad); }
    var oc: FsOut;
    oc.color = vec4(cc, 1.0);
    oc.motion = water_motion(i);
    return oc;
}

// The water surface: ponds, rivers, chutes and the foam at the foot of falls.
@fragment
fn fs(i: VsOut) -> FsOut {
    let px = vec2<i32>(i.clip.xy);
    let res = vec2<i32>(frame.resolution.xy);
    // Derivatives first (uniform control flow, before any discard).
    let footprint = max(length(fwidth(i.world.xz)), 1e-4);
    let ground_d = textureLoad(t_depth, px, 0);
    if (hidden(i, ground_d)) { discard; }
    let dbg = frame.debug.x;

    let p = i.world;
    let to_eye = frame.camera_pos.xyz - p;
    let dist = length(to_eye);
    let v = to_eye / max(dist, 1e-4);
    let t = frame.params2.w;
    let n_geo = normalize(i.normal);
    let speed = i.flow.z;
    let steep = 1.0 - n_geo.y;
    // Still-water texture weight (ADR-086): rings, banded reflections and debris belong to calm water.
    let still = (1.0 - smoothstep(0.05, 0.3, speed)) * (1.0 - smoothstep(0.02, 0.08, steep));
    var rings = vec3(0.0);
    if (still > 0.001) { rings = ripple_rings(p.xz, t, footprint) * still; }
    // Gusts ruffle flat water that is calm enough for the wind to show (ADR-093); the cursor (push field) presses a
    // shallow dimple that springs back with the grass.
    let lull = (1.0 - smoothstep(0.3, 1.0, speed)) * (1.0 - smoothstep(0.02, 0.08, steep));
    var gust = vec3(0.0);
    if (lull > 0.001) { gust = gust_slope(p.xz, t, footprint) * lull; }
    let slope = flowing_slope(p.xz, i.flow.xy, speed, t, footprint) * (1.0 - smoothstep(0.3, 0.7, steep)) + rings.xy
        + gust.xy + cursor_slope(p.xz) * lull;
    // Ripples tilt the surface normal in its own frame (up on ponds; tilted on rapids and falls).
    let tx = normalize(vec3(1.0, 0.0, 0.0) - n_geo * n_geo.x);
    let tz = cross(tx, n_geo);
    let n = normalize(n_geo - tx * slope.x - tz * slope.y);
    let noise = frag_noise(i);
    let sun = frame.sun_dir.xyz;
    let sun_rad = sun_radiance();

    var out_alpha = 1.0;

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
    // Light on the water: sky ambient from above + sun where the surface is lit (as an albedo-lit surface).
    var sh: array<vec4<f32>, 9>;
    for (var k = 0u; k < 9u; k++) { sh[k] = sky[k]; }
    let ambient = sh9_irradiance(sh, vec3(0.0, 1.0, 0.0)) * frame.params.w * frame.sun_color.w
        * frame.ambient_tint.rgb;
    let vis = surface_sun(p + vec3(0.0, 0.02, 0.0), noise);
    let in_light = ambient + sun_rad / PI * max(dot(n_geo, sun), 0.0) * vis;
    // Vertical water depth at this pixel (the ground straight behind it): the rim and the shallows.
    let depth_v = max(p.y - ground_w.y, 0.0) + select(4.0, 0.0, ground_ok);

    // ---- Body: clear over the shallows (floor visible, tinted), deepening to green-teal. Moving water is more
    // opaque (stirred up), falls most. (Caustics removed: user, ADR-062.)
    // Variation from below (ADR-086): darker weedy patches and uneven silt on the floor (anchored to the floor), and
    // the body's colour drifting a little over the water's extent.
    let fw = floor_w.xz;
    let weeds = smoothstep(0.5, 0.72, vnoise3(vec3(fw * 0.35, 1.3)) * 0.65 + vnoise3(vec3(fw * 1.1, 7.7)) * 0.35);
    let silt = 0.82 + 0.3 * vnoise3(vec3(fw * 1.4, 4.2));
    let floor_col = mix(floor_rad, floor_rad * vec3(0.42, 0.58, 0.36), weeds * 0.75 * smoothstep(0.05, 0.3, path))
        * silt * CLEAR_TINT;
    let body_col = mix(SHALLOW, DEEP, smoothstep(0.15, 2.2, path)) * in_light
        * (0.88 + 0.22 * vnoise3(vec3(p.xz * 0.15, 9.1)));
    let opacity = max(smoothstep(0.0, CLEAR_PATH, path) * 0.92, smoothstep(0.3, 2.5, speed) * 0.85);
    let below = mix(floor_col, body_col, opacity);

    // ---- Reflection (toned down).
    let side = normalize(vec3(-v.z, 0.0, v.x) + vec3(1e-5, 0.0, 0.0));
    let bands = reflection_bands(p, v, dist, t);
    let n_refl = normalize(n + side * bands.x * 0.13 * still);
    var r = reflect(-v, n_refl);
    r = normalize(vec3(r.x, max(r.y, 0.02), r.z));
    let refl = reflection(p + n * 0.02, r, noise, sun, sun_rad);
    let ndv = max(dot(n, v), 1e-3);
    // Gust patches (ADR-093) break the mirror: the reflection there turns to a soft, brighter sheen of the sky (many
    // small facets each catching a piece of it), so a passing gust reads as a pale, ruffled patch running downwind.
    let gw = min(gust.z, 1.0);
    let fres = (F0 + (1.0 - F0) * pow(1.0 - ndv, 5.0)) * REFL_SCALE * smoothstep(0.0, 0.04, depth_v)
        * mix(1.0, bands.y, still * (1.0 - gw));

    // ---- Sun glint (GGX, Schlick Fresnel).
    let h = normalize(sun + v);
    let ndh = max(dot(n, h), 0.0);
    let ndl = max(dot(n, sun), 0.0);
    let a2 = GLINT_ALPHA * GLINT_ALPHA;
    let dd = ndh * ndh * (a2 - 1.0) + 1.0;
    let d_ggx = a2 / (PI * dd * dd);
    let fh = F0 + (1.0 - F0) * pow(1.0 - max(dot(h, v), 0.0), 5.0);
    let glint = sun_rad * d_ggx * fh / (4.0 * ndv) * step(1e-4, ndl) * vis * (1.0 - frame.night.y * 0.7) * 0.5;

    var color = below * (1.0 - fres) + refl * fres + glint;
    if (gw > 0.001) {
        var shg: array<vec4<f32>, 9>;
        for (var k = 0u; k < 9u; k++) { shg[k] = sky[k]; }
        let sheen = sh9_irradiance(shg, vec3(0.0, 1.0, 0.0)) * frame.params.w * frame.sun_color.w * frame.ambient_tint.rgb
            / PI;
        let facets = 0.6 + 0.8 * smoothstep(0.0, 0.05, length(gust.xy));
        color = mix(color, color * 0.85 + sheen * 0.22 * facets, gw * 0.55 * smoothstep(0.03, 0.1, depth_v));
    }
    // The rings' crests catch a little light.
    color += (ambient + sun_rad / PI * vis * 0.3) * 0.4 * min(rings.z, 1.0) * smoothstep(0.03, 0.1, depth_v);

    // ---- White: rims along the waterline, sparkle flecks, whitewater on falls and below them. One crisp, flat-lit
    // white (cel edge), like the references.
    let wrap = (dot(n_geo, sun) + 0.6) / 1.6;
    let foam_light = sun_rad / PI * (max(wrap, 0.0) + max(-dot(n_geo, sun), 0.0) * 0.5) * vis + ambient * 1.25
        + fill_light(frame, n_geo);
    let white = vec3(0.92, 0.95, 0.96) * foam_light;
    // Rim: a band of water shallower than RIM_DEPTH, its inner edge broken by drifting noise.
    // Not on sloping or falling water (ADR-075): there the ground right behind a pixel (the cliff edge seen past the
    // lip) says nothing about depth, and the rim lit the top of every fall depending on the camera.
    let calm = 1.0 - smoothstep(0.02, 0.08, steep);
    // Each white layer is evaluated only where it can show (ADR-094: most water pixels pay for none of them).
    var w = 0.0;
    // The rim edge never lies deeper than RIM_DEPTH × 1.3 (+ its 8 mm smoothing).
    if (calm > 0.0 && depth_v < RIM_DEPTH * 1.3 + 0.008) {
        let rim_n = vnoise3(vec3(p.xz * 2.6, t * 0.35)) * 0.6 + vnoise3(vec3(p.xz * 7.0, t * 0.6)) * 0.4;
        // Wide swings (0.1-1.3 ×) so the rim pinches out in places instead of a continuous band.
        let rim_edge = RIM_DEPTH * max(1.6 * rim_n - 0.3, 0.0);
        w = (1.0 - smoothstep(rim_edge - 0.008, rim_edge + 0.008, depth_v)) * calm;
    }
    // Flecks: sparse specks, denser near the rim; only on a current (user: no flecks on still water, ADR-086).
    let fleck_w = smoothstep(0.15, 0.45, speed) * (1.0 - smoothstep(0.08, 0.3, footprint)) * calm;
    if (fleck_w > 0.0) {
        let near_rim = 1.0 - smoothstep(RIM_DEPTH, RIM_DEPTH * 5.0, depth_v);
        let fleck_n = flecks(p.xz, i.flow.xy, speed, t);
        // Streaks cover more water than dots: a little sparser on a fast current.
        let fleck_thr = mix(0.8, 0.68, near_rim) + min(speed, 1.5) * 0.03;
        w = max(w, smoothstep(fleck_thr, fleck_thr + 0.01, fleck_n) * fleck_w);
    }
    // Whitewater (ADR-060/061): strands on falls, a solid foam mass at their foot, flecks drifting downstream.
    let foam_amt = clamp(max(i.flow.w, smoothstep(0.35, 0.8, steep)), 0.0, 1.0);
    if (foam_amt > 0.0) {
        let st = streaks(p, i.flow.xy, speed, steep, t, n_geo);
        // Falling sheet from ~30° (a chute) up; flatter water with foam is the foot or the flecks downstream.
        let fall = smoothstep(0.1, 0.3, steep);
        // Coverage: about half on a falling sheet (blue between the strands), almost all at the foot (foam ~1),
        // a few flecks where the foam has decayed downstream.
        // Strand density down the fall (ADR-079): dense at the lip (water breaking over the edge), sparse in the
        // middle, dense again at the foot (where it hits the pool).
        let pg = i.extra.x;
        var fall_cover = 0.47;
        if (pg >= 0.0) {
            fall_cover = mix(mix(0.62, 0.22, smoothstep(0.02, 0.35, pg)), 0.7, smoothstep(0.6, 0.95, pg));
        }
        let cover = mix(clamp(pow(foam_amt, 0.9) * 1.05, 0.0, 1.0), fall_cover, fall);
        let thr = 1.0 - cover;
        // Falling sheet (ADR-075/076): three tones in the water's own colours — body, lighter streaks just below the
        // white strands, white strands.
        let band = smoothstep(thr - 0.13, thr - 0.11, st);
        let sheet_col = mix(FALL_BLUE, FALL_LIGHT, band) * in_light * 1.15;
        // Chutes are translucent (ADR-077/079): thinnest parts open into gaps; lighter streaks denser; white strands
        // opaque.
        let gap = 1.0 - smoothstep(thr - 0.42, thr - 0.36, st);
        let alpha = mix(mix(0.45, 0.88, band), 0.1, gap);
        var sheet = sheet_col;
        // Light on moving water: the sky reflected (view-dependent) and a sheen sliding down the strands.
        sheet = mix(sheet, refl, fres * 0.8 * (1.0 - gap));
        let down = p.y + 5.0 * t;
        let sheen = smoothstep(0.62, 0.7, vnoise3(vec3(p.x * 4.0 + p.z * 4.0, down * 0.5, t * 0.2)))
            * smoothstep(thr - 0.2, thr - 0.05, st);
        sheet += white * 0.25 * sheen;
        color = mix(color, sheet, fall);
        out_alpha = mix(1.0, alpha, fall);
        w = max(w, smoothstep(thr, thr + 0.025, st));
    }
    // Lumpy shading on the foam (soft cel steps), so a foam mass reads as churned water, not a flat sheet.
    let wf = clamp(w, 0.0, 1.0) * f32(ground_ok || foam_amt > 0.0);
    if (wf > 0.0) {
        let lump = vnoise3(p * 2.2 + vec3(0.0, -t * 0.8, 0.0)) * 0.6 + vnoise3(p * 5.1) * 0.4;
        let white_lit = white * mix(0.8, 1.0, smoothstep(0.42, 0.58, lump));
        color = mix(color, white_lit, wf);
        out_alpha = mix(out_alpha, 1.0, wf);
    }

    if (dbg == 0u || dbg == 5u) {
        color = apply_haze(color, p, sun, sun_rad);
    } else if (dbg == 4u) {
        color = n * 0.5 + 0.5;
    }
    var o: FsOut;
    o.color = vec4(color, out_alpha);
    o.motion = water_motion(i);
    return o;
}
