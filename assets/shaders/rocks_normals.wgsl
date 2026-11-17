// Rock drape pass 2 of 2 (ADR-015): normals from central differences of the displaced positions written by pass 1
// (the padded apron covers tile borders), then per-rock colour, crack AO and dust. One surface evaluation per vertex
// instead of five.
#import "rocks_common.wgsl"

@group(0) @binding(0) var<uniform> ru: RockUniforms;
@group(0) @binding(1) var<storage, read_write> out_v: array<u32>;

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
    let o = k * 8u;
    let id = out_v[o + 3u];
    let profile = bitcast<f32>(out_v[o + 4u]);
    // Per-rock tone, darker in the cracks (AO), dust on upward faces.
    let j1 = h01(hash_u32(id * 9781u + 17u)) - 0.5;
    let j2 = h01(hash_u32(id * 6271u + 3u)) - 0.5;
    var albedo = ru.color.rgb * (1.0 + j1 * 2.0 * ru.color.w) + vec3(j2 * 0.6, j2 * 0.5, j2 * 0.2) * ru.color.w;
    albedo = mix(albedo, ru.dust.rgb, smoothstep(0.75, 0.97, n.y) * ru.dust.w);
    // Joint shading in the albedo too (the AO channel alone is subtle): a narrow dark crack between merged rocks.
    albedo *= mix(0.3, 1.0, smoothstep(0.0, 0.25, profile));
    albedo = clamp(albedo, vec3(0.02), vec3(0.98));
    // Dark, narrow joints: the rocks merge (no ground between them), so the crack reads through AO.
    let ao = mix(0.3, 1.0, smoothstep(0.0, 0.35, profile));
    out_v[o + 3u] = bitcast<u32>(n.x);
    out_v[o + 4u] = bitcast<u32>(n.y);
    out_v[o + 5u] = bitcast<u32>(n.z);
    out_v[o + 6u] = pack4x8unorm(vec4(albedo, ao));
    out_v[o + 7u] = pack4x8unorm(vec4(0.0, 0.0, 0.0, 1.0));
}
