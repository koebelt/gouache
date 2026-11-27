// Brick culling and level of detail (G7, ADR-097 am. 17): one thread per brick instance. A brick outside the
// pass's frustum (the camera, or a sun cascade) is dropped; the rest go to one index list, near bricks (the full
// hand-cut block) from the front and far bricks (a plain box) from the back, counted straight into the two
// indirect draws' instance counts. Far = the brick spans fewer than `lod_px` pixels (texels for a sun cascade).
//
// Every view (the camera and each sun cascade) is culled in two phases (occlusion culling, ADR-098), so hidden
// bricks cost nothing yet the image is exactly the same: `main_early` lists the bricks seen last time (`seen`),
// drawn with the view's other geometry; `main_late` then tests every other brick against a depth pyramid of that
// (hzb.wgsl) and lists those not behind it, drawn after. A brick is only skipped when it lies entirely behind what
// is already drawn. `main_late` also refreshes `seen` for the next time.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;

struct CullParams {
    // 0: frame.view_proj (camera), 1: frame.sun_view_proj (a cascade).
    mode: u32,
    // Target height in pixels (texels).
    viewport: f32,
    lod_px: f32,
    count: u32,
    // Target width in pixels (texels).
    width: f32,
    // Levels in the depth pyramid.
    hzb_levels: u32,
    _pad: vec2<u32>,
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

struct DrawIndexedArgs {
    index_count: u32,
    instance_count: atomic<u32>,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};
// A cascade's regular near bricks, drawn indexed (ADR-098): [unmirrored, mirrored].
@group(0) @binding(7) var<storage, read_write> args_idx: array<DrawIndexedArgs, 2>;

// `brick_wall::FLAG_IRREGULAR`: keeps the per-triangle path.
const FLAG_IRREGULAR: u32 = 8u;

fn rs_hash(v: u32) -> u32 {
    var x = v;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    x ^= x >> 16u;
    return x;
}

fn row(m: mat4x4<f32>, r: u32) -> vec4<f32> {
    return vec4(m[0][r], m[1][r], m[2][r], m[3][r]);
}

fn outside(p: vec4<f32>, c: vec3<f32>, r: f32) -> bool {
    return dot(p.xyz, c) + p.w < -r * length(p.xyz);
}

fn view_matrix() -> mat4x4<f32> {
    if (cp.mode == 1u) {
        return frame.sun_view_proj;
    }
    return frame.view_proj;
}

// Bounding sphere radius of brick `i` (0: an empty slot): the box, its nudges, bulge and jut (a few cm), the
// spring-in overshoot.
fn radius(i: u32) -> f32 {
    let grow = bricks[i][0].w;
    if (grow <= 0.0) {
        return 0.0;
    }
    return length(bricks[i][2].xyz) * max(grow, 1.0) + 0.08;
}

// Inside the pass's frustum: the side planes; for a cascade also its depth range, outside which the shadow pass
// clips (no unclipped depth). The camera's far plane is beyond the scene, and its near plane needs no test.
fn in_frustum(c: vec3<f32>, r: f32) -> bool {
    let m = view_matrix();
    let r0 = row(m, 0u);
    let r1 = row(m, 1u);
    let r3 = row(m, 3u);
    if (outside(r3 + r0, c, r) || outside(r3 - r0, c, r) || outside(r3 + r1, c, r) || outside(r3 - r1, c, r)) {
        return false;
    }
    if (cp.mode == 1u) {
        let r2 = row(m, 2u);
        return !(outside(r2, c, r) || outside(r3 - r2, c, r));
    }
    return true;
}

// Append brick `i` to the near (block) or far (box) list.
fn emit(i: u32) {
    let c = bricks[i][0].xyz;
    let grow = bricks[i][0].w;
    let half = bricks[i][2].xyz;
    let m = view_matrix();
    let w = max(dot(row(m, 3u), vec4(c, 1.0)), 1e-3);
    let px = 2.0 * max(half.x, half.y) * grow * length(row(m, 1u).xyz) * 0.5 * cp.viewport / w;
    // `list` holds two halves: [near (front), far (back)], [indexed unmirrored (front), indexed mirrored (back)].
    let half_len = arrayLength(&list) / 2u;
    if (px >= cp.lod_px) {
        if (cp.mode == 1u && (bitcast<u32>(bricks[i][6].y) & FLAG_IRREGULAR) == 0u) {
            // Mirrored = an odd number of the block's axes flipped (bricks.wgsl `brick_vertex`).
            let vh = rs_hash(bitcast<u32>(bricks[i][4].w) ^ 0x7a11u);
            if ((countOneBits((vh >> 8u) & 7u) & 1u) == 0u) {
                let j = atomicAdd(&args_idx[0].instance_count, 1u);
                list[half_len + j] = i;
            } else {
                let j = atomicAdd(&args_idx[1].instance_count, 1u);
                list[arrayLength(&list) - 1u - j] = i;
            }
            return;
        }
        let j = atomicAdd(&args[0].instance_count, 1u);
        list[j] = i;
    } else {
        let j = atomicAdd(&args[1].instance_count, 1u);
        list[half_len - 1u - j] = i;
    }
}

// ---- Occlusion culling (ADR-098) ----

// 1 = the brick was drawn and not hidden last frame (one word per brick slot).
@group(0) @binding(5) var<storage, read_write> seen: array<u32>;
// Depth pyramid of the view drawn so far (hzb.wgsl): level 0 is half its resolution. It holds depth with
// "nearer = larger" (the camera's reversed Z as is, a cascade's depth negated), reduced to the farthest.
@group(0) @binding(6) var hzb: texture_2d<f32>;

@compute @workgroup_size(64)
fn main_early(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= cp.count || seen[i] == 0u) {
        return;
    }
    let r = radius(i);
    if (r > 0.0 && in_frustum(bricks[i][0].xyz, r)) {
        emit(i);
    }
}

// True when the cube around the brick's bounding sphere lies entirely behind the depth pyramid: its nearest point
// is farther than the farthest depth drawn over every pixel (texel) it could cover.
fn hidden(c: vec3<f32>, r: f32) -> bool {
    let sun = cp.mode == 1u;
    let m = view_matrix();
    var lo = vec2(1e9);
    var hi = vec2(-1e9);
    var near = -1e9;
    for (var k = 0u; k < 8u; k++) {
        let o = vec3(select(-r, r, (k & 1u) != 0u), select(-r, r, (k & 2u) != 0u), select(-r, r, (k & 4u) != 0u));
        let clip = m * vec4(c + o, 1.0);
        if (clip.w <= 1e-4) {
            // Reaches the camera plane: never hidden.
            return false;
        }
        var ndc = clip.xy / clip.w;
        var z = clip.z / clip.w;
        if (sun) {
            // A cascade clamps depth to its range; nearer is smaller there.
            z = -clamp(z, 0.0, 1.0);
        } else {
            // The G-buffer is drawn jittered (bricks.wgsl): the same offset in NDC.
            ndc += frame.jitter.xy;
        }
        lo = min(lo, ndc);
        hi = max(hi, ndc);
        near = max(near, z);
    }
    let size = vec2(cp.width, cp.viewport);
    // Pixel rectangle (y down), one pixel of margin, clamped to the target.
    let p0 = clamp(vec2(lo.x * 0.5 + 0.5, 0.5 - hi.y * 0.5) * size - 1.0, vec2(0.0), size - 1.0);
    let p1 = clamp(vec2(hi.x * 0.5 + 0.5, 0.5 - lo.y * 0.5) * size + 1.0, vec2(0.0), size - 1.0);
    // Level-0 texels (2×2 pixels each).
    let t0 = vec2<u32>(p0) / 2u;
    let t1 = vec2<u32>(p1) / 2u;
    // The finest level where the rectangle spans at most 4×4 texels.
    var level = 0u;
    loop {
        let span = (t1 >> vec2(level)) - (t0 >> vec2(level));
        if (max(span.x, span.y) <= 3u) {
            break;
        }
        level++;
        if (level >= cp.hzb_levels) {
            return false;
        }
    }
    let a = t0 >> vec2(level);
    let b = t1 >> vec2(level);
    let last = textureDimensions(hzb, level) - 1u;
    var far = 1e9;
    for (var y = a.y; y <= b.y; y++) {
        for (var x = a.x; x <= b.x; x++) {
            far = min(far, textureLoad(hzb, min(vec2(x, y), last), level).r);
        }
    }
    return near < far;
}

@compute @workgroup_size(64)
fn main_late(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= cp.count) {
        return;
    }
    let r = radius(i);
    let c = bricks[i][0].xyz;
    if (r <= 0.0 || !in_frustum(c, r)) {
        seen[i] = 0u;
        return;
    }
    let was = seen[i] != 0u;
    let vis = !hidden(c, r);
    seen[i] = select(0u, 1u, vis);
    // Drawn early already, or hidden behind what is drawn.
    if (!was && vis) {
        emit(i);
    }
}
