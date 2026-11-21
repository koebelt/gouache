// Ground-truth-based ambient occlusion (GTAO, Jimenez et al. 2016) + bent normal, in world space with
// screen-space slices. Per pixel: slice directions (rotated per frame, accumulated by TAA), steps
// samples per side finding the maximum horizon within a world radius, then the analytic cosine-weighted
// visibility of the slice against the projected normal. Half resolution. Output: r = AO, gba = bent normal.
// While the camera or the light moves (not still) it takes fewer slices (frame.quality.w, ADR-044/046): TAA averages
// the rotating slices anyway.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_normal: texture_2d<f32>;
@group(0) @binding(3) var out_ao: texture_storage_2d<rgba16float, write>;

// Slices and steps come from frame.quality.w / quality2.x (ADR-046): 3 slices on still frames, the live setting
// (default 2) otherwise; 8 steps by default.

fn project_uv(p: vec3<f32>) -> vec2<f32> {
    let c = frame.view_proj * vec4(p, 1.0);
    return vec2(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5);
}

fn world_at(uv: vec2<f32>) -> vec4<f32> {
    let px = clamp(vec2<i32>(uv * frame.resolution.xy), vec2(0), vec2<i32>(frame.resolution.xy) - 1);
    let d = textureLoad(t_depth, px, 0);
    let suv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    return vec4(world_from_depth(suv, max(d, 1e-7), frame.inv_view_proj), d);
}

// Integral of cos(theta - n) |sin theta| / 2 from 0 to h (one side of the slice), Jimenez eq. 10.
fn arc(h: f32, n: f32) -> f32 {
    return 0.25 * (-cos(2.0 * h - n) + cos(n) + 2.0 * h * sin(n));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    // Half resolution: texel hp evaluates full-res pixel 2*hp (same convention as SSGI).
    let half = vec2<u32>(textureDimensions(out_ao));
    if (any(gid.xy >= half)) { return; }
    let hp = vec2<i32>(gid.xy);
    let px = lowres_px(hp, frame.lowres.x, frame.resolution.xy);
    let depth = textureLoad(t_depth, px, 0);
    if (depth <= 0.0) { textureStore(out_ao, hp, vec4(1.0, 0.0, 1.0, 0.0)); return; }
    let uv = (vec2<f32>(px) + 0.5) * frame.resolution.zw;
    let p = world_from_depth(uv, depth, frame.inv_view_proj);
    let n = normalize(gb_unpack(textureLoad(t_normal, px, 0)).xyz);
    let gid2 = vec2<u32>(px);
    let to_cam = frame.camera_pos.xyz - p;
    let dist = length(to_cam);
    let v = to_cam / dist;
    // World radius: ~1.2 m near the camera, growing slowly so distant objects keep contact AO.
    let radius = 1.2 + dist * 0.01;
    var noise = ign(vec2<f32>(gid2) + frame.jitter.z * 5.588238);
    var jit = hash_f(gid2.x * 73856093u ^ gid2.y * 19349663u ^ u32(frame.jitter.z) * 83492791u);
    if (frame.post.w > 0.5) {
        // Live frames with the AO denoise (ADR-047): interleaved-gradient noise on the half-res grid for both the slice
        // rotation and the step offset, so ao_filter.wgsl's 5×5 window sees every value evenly (white noise did not
        // average out). Still frames keep their sequence (shots unchanged).
        let hq = vec2<f32>(hp) + frame.jitter.z * 5.588238;
        noise = ign(hq);
        jit = ign(hq + vec2(37.0, 17.0));
    }

    let slices = u32(frame.quality.w);
    let steps = u32(frame.quality2.x);
    var vis = 0.0;
    var bent = vec3(0.0);
    for (var s = 0u; s < slices; s++) {
        let phi = (f32(s) + noise) / f32(slices) * PI;
        let d2 = vec2(cos(phi), sin(phi));
        // World tangent T of this slice: a world point offset along the screen direction, made orthogonal to V.
        let off = world_from_depth(uv + d2 * frame.resolution.zw * 4.0, depth, frame.inv_view_proj) - p;
        var t = off - v * dot(off, v);
        if (dot(t, t) < 1e-10) { continue; }
        t = normalize(t);
        let axis = cross(t, v);
        // Normal projected into the slice plane: its angle n from V toward +T.
        let np = n - axis * dot(n, axis);
        let np_len = length(np);
        if (np_len < 1e-4) { continue; }
        let ang_n = atan2(dot(np, t), dot(np, v));
        // Screen step length for the world radius at this depth.
        let r_uv = length(project_uv(p + t * radius) - uv);
        var best = array<f32, 2>(-1.0, -1.0);
        for (var side = 0u; side < 2u; side++) {
            let sgn = select(-1.0, 1.0, side == 1u);
            for (var k = 0u; k < steps; k++) {
                let f = (f32(k) + jit) / f32(steps);
                let suv = uv + d2 * sgn * r_uv * max(f * f, 1.5 / max(r_uv * frame.resolution.y, 1.0));
                if (any(suv < vec2(0.0)) || any(suv > vec2(1.0))) { break; }
                let sw = world_at(suv);
                if (sw.w <= 0.0) { continue; }
                let h = sw.xyz - p;
                let hl = length(h);
                if (hl < 1e-4) { continue; }
                let c = dot(h / hl, v);
                // Distance falloff: occluders beyond the radius fade back to the unoccluded horizon (-1).
                let fall = clamp((radius - hl) / (radius * 0.4), 0.0, 1.0);
                best[side] = max(best[side], mix(-1.0, c, fall));
            }
        }
        // Horizon angles from V: side 0 is -T (negative), side 1 is +T (positive); clamp to the hemisphere.
        var h0 = -acos(clamp(best[0], -1.0, 1.0));
        var h1 = acos(clamp(best[1], -1.0, 1.0));
        h0 = ang_n + max(h0 - ang_n, -0.5 * PI);
        h1 = ang_n + min(h1 - ang_n, 0.5 * PI);
        vis += np_len * (arc(h0, ang_n) + arc(h1, ang_n));
        let hb = 0.5 * (h0 + h1);
        bent += (v * cos(hb) + t * sin(hb)) * np_len;
    }
    let ao = clamp(vis / f32(slices), 0.0, 1.0);
    let bn = select(n, normalize(bent), dot(bent, bent) > 1e-8);
    textureStore(out_ao, hp, vec4(ao, bn));
}
