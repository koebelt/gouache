// Rock drape pass 2 of 2 (ADR-015): normals from central differences of the displaced positions written by pass 1
// (the padded apron covers tile borders), then per-rock colour, crack AO and dust. One surface evaluation per vertex
// instead of five.
#import "rocks_common.wgsl"

@group(0) @binding(0) var<uniform> ru: RockUniforms;
@group(0) @binding(1) var<storage, read_write> out_v: array<u32>;
@group(0) @binding(2) var<storage, read_write> out_i: array<u32>;

fn pos(k: u32) -> vec3<f32> {
    let o = k * 8u;
    return vec3(bitcast<f32>(out_v[o]), bitcast<f32>(out_v[o + 1u]), bitcast<f32>(out_v[o + 2u]));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let tv = u32(ru.rgrid.w);
    if (gid.x >= tv || gid.y >= tv) { return; }
    let st = rock_stride();
    let base = gid.z * st * st;
    let k = base + (gid.y + 1u) * st + gid.x + 1u;
    // Cross order gives +Y on flat ground (x: +1 column, z: +1 row).
    var n = cross(pos(k + st) - pos(k - st), pos(k + 1u) - pos(k - 1u));
    let ln = length(n);
    n = select(vec3(0.0, 1.0, 0.0), n / max(ln, 1e-12), ln > 1e-12);
    // Triangulate the quad this vertex starts (positions only, so no race with neighbours' normal writes): take the
    // shorter 3D diagonal, which follows creases and the steep drop at a rock's foot instead of cutting across them
    // (a fixed diagonal turns any crease not aligned with it into a staircase).
    let tq = tv - 1u;
    if (gid.x < tq && gid.y < tq) {
        let a = k - base;
        let b = a + 1u;
        let c = a + st;
        let e = c + 1u;
        let q = gid.z * tq * tq * 6u + (gid.y * tq + gid.x) * 6u;
        // Same winding as the terrain (front faces up) for both choices.
        if (distance(pos(base + b), pos(base + c)) <= distance(pos(base + a), pos(base + e))) {
            out_i[q] = a; out_i[q + 1u] = c; out_i[q + 2u] = b;
            out_i[q + 3u] = b; out_i[q + 4u] = c; out_i[q + 5u] = e;
        } else {
            out_i[q] = a; out_i[q + 1u] = c; out_i[q + 2u] = e;
            out_i[q + 3u] = a; out_i[q + 4u] = e; out_i[q + 5u] = b;
        }
    }
    let o = k * 8u;
    let id = out_v[o + 3u];
    let profile = bitcast<f32>(out_v[o + 4u]);
    let crack = bitcast<f32>(out_v[o + 5u]);
    // Per-rock tone, darker in the cracks (AO), dust on upward faces.
    let j1 = h01(hash_u32(id * 9781u + 17u)) - 0.5;
    let j2 = h01(hash_u32(id * 6271u + 3u)) - 0.5;
    // Per-rock tone fades to the base colour at the joint: both sides of a crack then share one colour, so triangles
    // spanning two rocks do not interpolate two tones into a zigzag (beads along every joint).
    let jw = ru.color.w * smoothstep(0.0, 0.5, profile);
    var albedo = ru.color.rgb * (1.0 + j1 * 2.0 * jw) + vec3(j2 * 0.6, j2 * 0.5, j2 * 0.2) * jw;
    albedo = mix(albedo, ru.dust.rgb, smoothstep(0.75, 0.97, n.y) * ru.dust.w);
    albedo = clamp(albedo, vec3(0.02), vec3(0.98));
    // No painted joint darkness (ADR-089 am. 4): joints read through their geometry, the sun shadow and screen-space
    // AO only. (`crack` stays available from pass 1.)
    let ao = 1.0 + 0.0 * crack;
    out_v[o + 3u] = bitcast<u32>(n.x);
    out_v[o + 4u] = bitcast<u32>(n.y);
    out_v[o + 5u] = bitcast<u32>(n.z);
    out_v[o + 6u] = pack4x8unorm(vec4(albedo, ao));
    out_v[o + 7u] = pack4x8unorm(vec4(0.0, 0.0, 0.0, 1.0));
}
