// Canopy prep (ADR-037): once per leaf cluster per frame, the work every one of its card vertices used to repeat —
// frustum culling, screen-size LOD and the wind sway (wind_at: ~9 noise lookups) — written to `cstate` for canopy.wgsl.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var<storage, read> clusters: array<Cluster>;
@group(0) @binding(3) var<storage, read> tree_anim: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> cstate: array<vec4<f32>>;
// Draw lists (near, mid, shadow; each arrayLength(clusters) long) and their indirect args (instance counts at words 1,
// 5, 9), ADR-038.
@group(0) @binding(5) var<storage, read_write> lists: array<u32>;
@group(0) @binding(6) var<storage, read_write> args: array<atomic<u32>, 12>;
@group(0) @binding(7) var<storage, read> masses: array<Mass>;

struct Mass {
    center: vec3<f32>,
    rx: f32,
    ry: f32,
    base_y: f32,
    species: u32,
    seed: u32,
};

const MASS_PX: vec2<f32> = vec2(110.0, 75.0); // canopy.wgsl MASS_PX
const MID_CARDS: f32 = 18.0;                // mid list draws this many cards

struct Cluster {
    center: vec3<f32>,
    radius: f32,
    stretch: f32,
    base_y: f32,
    species: u32,
    seed: u32,
};

const CARDS: f32 = 90.0;      // canopy.wgsl CARDS
const GROUP_CARDS: u32 = 6u;  // canopy.wgsl GROUP_CARDS
const SHADOW_EVERY: u32 = 3u; // canopy.wgsl SHADOW_EVERY

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&clusters)) { return; }
    let c = clusters[i];
    let anim = tree_anim[c.species >> 8u];
    let center = anim.xyz + (c.center - anim.xyz) * anim.w;
    let radius = c.radius * anim.w * max(c.stretch, 1.0) * 1.6;
    // Screen-size LOD: far crowns collapse to a few big blobs (down to 3 cards per cluster).
    let dist = max(distance(frame.camera_pos.xyz, center), 0.1);
    let px = c.radius * anim.w / dist * frame.resolution.y * 0.9;
    var keep = clamp(floor(px * 1.1), 3.0, CARDS);
    // Shadows need mass, not sprig detail: a third of the camera's cards, enlarged (same LOD in both passes).
    let keep_shadow = f32(max(u32(keep) / SHADOW_EVERY, 2u));
    // Frustum cull (camera pass only: off-screen clusters still cast shadows).
    // Conservative sphere test in NDC (the projection scale is at most ~3 for the editor's fields of view).
    let clip = frame.view_proj * vec4(center, 1.0);
    if (dist > radius) {
        if (clip.w <= 0.0) {
            keep = 0.0;
        } else {
            let r_ndc = 3.0 * radius / dist;
            if (any(abs(clip.xy / clip.w) > vec2(1.0 + r_ndc))) { keep = 0.0; }
        }
    }
    if (anim.w <= 0.001) { keep = 0.0; }
    let height = max(center.y - c.base_y, 0.0);
    let w = wind_at(center.xz, c.seed, 0.9, height);
    cstate[i * 2u] = vec4(w.bend * height * 0.22, keep);
    // Lists: a tree drawn entirely as its merged mass skips its clusters in every pass.
    let tree = c.species >> 8u;
    let m = masses[tree];
    let mdist = max(distance(frame.camera_pos.xyz, m.center), 0.1);
    let mpx = max(m.rx, m.ry) * anim.w / mdist * frame.resolution.y * 0.9;
    let n = arrayLength(&clusters);
    // One entry per group of GROUP_CARDS cards the LOD keeps (canopy.wgsl `group_card`); regions: near (15 groups
    // per cluster), mid (3), shadow (5).
    if (smoothstep(MASS_PX.x, MASS_PX.y, mpx) < 0.999 && anim.w > 0.001) {
        let gs = (max(u32(keep_shadow), 1u) + GROUP_CARDS - 1u) / GROUP_CARDS;
        let bs = atomicAdd(&args[9], gs);
        for (var g = 0u; g < gs; g++) { lists[18u * n + bs + g] = (i << 4u) | g; }
        let gk = (u32(keep) + GROUP_CARDS - 1u) / GROUP_CARDS;
        if (keep > MID_CARDS) {
            let b = atomicAdd(&args[1], gk);
            for (var g = 0u; g < gk; g++) { lists[b + g] = (i << 4u) | g; }
        } else if (keep > 0.0) {
            let b = atomicAdd(&args[5], gk);
            for (var g = 0u; g < gk; g++) { lists[15u * n + b + g] = (i << 4u) | g; }
        }
    }
    cstate[i * 2u + 1u] = vec4(w.gust, select(keep_shadow, 0.0, anim.w <= 0.001), 0.0, 0.0);
}
