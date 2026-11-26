// Brick culling and level of detail (G7, ADR-097 am. 17): one thread per brick instance. A brick outside the
// pass's frustum (the camera, or a sun cascade) is dropped; the rest go to one index list, near bricks (the full
// hand-cut block) from the front and far bricks (a plain box) from the back, counted straight into the two
// indirect draws' instance counts. Far = the brick spans fewer than `lod_px` pixels (texels for a sun cascade).
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;

struct CullParams {
    // 0: frame.view_proj (camera), 1: frame.sun_view_proj (a cascade).
    mode: u32,
    // Target height in pixels (texels).
    viewport: f32,
    lod_px: f32,
    count: u32,
};
@group(0) @binding(1) var<uniform> cp: CullParams;
@group(0) @binding(2) var<storage, read> bricks: array<array<vec4<f32>, 22>>;
@group(0) @binding(3) var<storage, read_write> list: array<u32>;

struct DrawArgs {
    vertex_count: u32,
    instance_count: atomic<u32>,
    first_vertex: u32,
    first_instance: u32,
};
// [near (blocks), far (boxes)].
@group(0) @binding(4) var<storage, read_write> args: array<DrawArgs, 2>;

fn row(m: mat4x4<f32>, r: u32) -> vec4<f32> {
    return vec4(m[0][r], m[1][r], m[2][r], m[3][r]);
}

fn outside(p: vec4<f32>, c: vec3<f32>, r: f32) -> bool {
    return dot(p.xyz, c) + p.w < -r * length(p.xyz);
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= cp.count) {
        return;
    }
    let row0 = bricks[i][0];
    let grow = row0.w;
    if (grow <= 0.0) {
        return;
    }
    let c = row0.xyz;
    let half = bricks[i][2].xyz;
    // Bounding sphere: the box, its nudges, bulge and jut (a few cm), the spring-in overshoot.
    let r = length(half) * max(grow, 1.0) + 0.08;
    var m = frame.view_proj;
    if (cp.mode == 1u) {
        m = frame.sun_view_proj;
    }
    let r0 = row(m, 0u);
    let r1 = row(m, 1u);
    let r3 = row(m, 3u);
    // Side planes only (the camera's are behind it, a cascade's depth range clamps anyway).
    if (outside(r3 + r0, c, r) || outside(r3 - r0, c, r) || outside(r3 + r1, c, r) || outside(r3 - r1, c, r)) {
        return;
    }
    let w = max(dot(r3, vec4(c, 1.0)), 1e-3);
    let px = 2.0 * max(half.x, half.y) * grow * length(r1.xyz) * 0.5 * cp.viewport / w;
    if (px >= cp.lod_px) {
        let j = atomicAdd(&args[0].instance_count, 1u);
        list[j] = i;
    } else {
        let j = atomicAdd(&args[1].instance_count, 1u);
        list[arrayLength(&list) - 1u - j] = i;
    }
}
