// Aerial perspective, ground fog and the diorama edge fade (MASTER_SPEC Phase 1), shared by deferred lighting and
// forward passes drawn over it (water, ADR-058). The importing shader declares `frame` and imports atmosphere.wgsl.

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

// Haze, ground fog and the diorama edge fade applied to surface radiance `color` seen at `world`.
fn apply_haze(color_in: vec3<f32>, world: vec3<f32>, sun: vec3<f32>, sun_rad: vec3<f32>) -> vec3<f32> {
    var color = color_in;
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
    return color;
}
