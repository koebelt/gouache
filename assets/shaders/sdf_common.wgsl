// Scene SDF volume + sun shadow helpers shared by GI passes. The importing shader must declare
// `frame`, `t_sdf`, `t_vol_albedo`, `s_lin`, `t_shadow` and `s_shadow`.

fn vol_uvw(p: vec3<f32>) -> vec3<f32> {
    return (p - frame.vol_origin.xyz) / (vec3<f32>(frame.vol_dims.xyz) * frame.vol_origin.w);
}

fn sdf(p: vec3<f32>) -> f32 {
    let uvw = vol_uvw(p);
    if (any(uvw < vec3(0.0)) || any(uvw > vec3(1.0))) { return 4.0; }
    return textureSampleLevel(t_sdf, s_lin, uvw, 0.0).r;
}

fn sdf_normal(p: vec3<f32>) -> vec3<f32> {
    let e = frame.vol_origin.w * 0.75;
    let d = vec3(
        sdf(p + vec3(e, 0.0, 0.0)) - sdf(p - vec3(e, 0.0, 0.0)),
        sdf(p + vec3(0.0, e, 0.0)) - sdf(p - vec3(0.0, e, 0.0)),
        sdf(p + vec3(0.0, 0.0, e)) - sdf(p - vec3(0.0, 0.0, e)));
    return normalize(d + vec3(0.0, 1e-5, 0.0));
}

fn sun_vis(p: vec3<f32>) -> f32 {
    let sp = frame.sun_view_proj * vec4(p, 1.0);
    let uv = vec2(sp.x * 0.5 + 0.5, 0.5 - sp.y * 0.5);
    if (any(uv < vec2(0.0)) || any(uv > vec2(1.0))) { return 1.0; }
    return textureSampleCompareLevel(t_shadow, s_shadow, uv, sp.z - 0.002);
}

// Sphere-trace the SDF volume. Returns the hit distance along `dir`, or -1 on a miss.
fn sdf_march(origin: vec3<f32>, dir: vec3<f32>, t_start: f32, t_max: f32) -> f32 {
    var t = t_start;
    for (var i = 0; i < 96; i++) {
        let d = sdf(origin + dir * t);
        if (d < frame.vol_origin.w * 0.3) { return t; }
        t += max(d, frame.vol_origin.w * 0.4);
        if (t > t_max) { break; }
    }
    return -1.0;
}

fn vol_albedo(p: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(t_vol_albedo, s_lin, vol_uvw(p), 0.0).rgb;
}
