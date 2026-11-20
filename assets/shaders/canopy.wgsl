// Tree canopies (G4, ADR-032): each leaf cluster (gouache_procgen::tree) becomes a soft ball of procedural leaf-sprig
// cards. Instance = cluster, CARDS × 6 vertices. Cards sit mostly on the ball's shell (some inside), face the camera
// (the sun in the shadow pass) with a random in-plane turn, and are alpha-tested to a sprig of leaves, so the outline is
// feathery and the mass reads as one clumped volume. Shading uses the ball's spherized normal (soft volumetric light,
// "fluffy" read), inner cards darker (AO between clusters), strong translucency. Wind sways each cluster with its
// height above the ground; cards flutter. Seasons (ADR-031): autumn golds/oranges/reds per cluster, deciduous
// species drop their leaves in winter, blossom trees flower pink in spring. LOD: far clusters draw fewer, larger cards.
#import "common.wgsl"
#import "grass_common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> gu: GrassUniforms;
@group(0) @binding(2) var<storage, read> clusters: array<Cluster>;
// Per-tree base and scale (growth animation, ADR-032 stage 2); a cluster's tree is `species >> 8`.
@group(0) @binding(3) var<storage, read> tree_anim: array<vec4<f32>>;

struct Cluster {
    center: vec3<f32>,
    radius: f32,
    stretch: f32,
    base_y: f32,
    species: u32,
    seed: u32,
};

const CARDS: u32 = 90u;
// Willow strands: cards per strand (90 / 6 = 15 strands per cluster).
const WILLOW_SEGS: u32 = 6u;
// Willow dome cards per cluster (the rest: (90 - 24) / 6 = 11 strands).
const WILLOW_DOME: u32 = 24u;
// Shadow pass: every SHADOW_EVERY-th card, enlarged (shadows need mass, not sprig detail).
const SHADOW_EVERY: u32 = 3u;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) @interpolate(flat) kind: u32, // species | blossom flag << 8
    @location(4) ao: f32,
};

// Leaf colours (linear) per species: summer green, a little variation per cluster.
fn leaf_color(species: u32, h: u32) -> vec3<f32> {
    var c = vec3(0.13, 0.25, 0.045);
    switch species {
        case 1u: { c = vec3(0.2, 0.33, 0.06); }    // birch: light yellow-green
        case 2u: { c = vec3(0.05, 0.14, 0.06); }   // pine: dark blue-green
        case 3u: { c = vec3(0.3, 0.44, 0.1); }     // willow: light yellow-green
        case 4u: { c = vec3(0.15, 0.27, 0.06); }   // blossom
        case 5u: { c = vec3(0.1, 0.22, 0.045); }   // shrub
        case 6u: { c = vec3(0.13, 0.26, 0.05); }   // maple
        case 7u: { c = vec3(0.18, 0.31, 0.07); }   // poplar: fresh light green
        case 8u: { c = vec3(0.03, 0.09, 0.055); }  // spruce: very dark blue-green
        case 9u: { c = vec3(0.12, 0.25, 0.06); }   // apple
        default: {}
    }
    let v = g01(ghash(h ^ 0x1u));
    return c * mix(0.82, 1.18, v) * vec3(1.0 + (g01(ghash(h ^ 0x2u)) - 0.5) * 0.2, 1.0, 1.0);
}

// Autumn palette (ref 01: gold, amber, orange, a few reds), picked per cluster.
fn autumn_color(species: u32, h: u32) -> vec3<f32> {
    let r = g01(ghash(h ^ 0x3u));
    if (species == 1u || species == 7u) { return mix(vec3(0.75, 0.55, 0.08), vec3(0.88, 0.7, 0.12), r); } // yellow
    if (species == 6u) {
        // Maple: crimson to scarlet to orange.
        if (r < 0.4) { return vec3(0.62, 0.06, 0.04); }
        if (r < 0.75) { return vec3(0.82, 0.18, 0.05); }
        return vec3(0.88, 0.42, 0.07);
    }
    if (r < 0.4) { return vec3(0.82, 0.5, 0.08); }
    if (r < 0.7) { return vec3(0.86, 0.36, 0.06); }
    if (r < 0.9) { return vec3(0.75, 0.62, 0.12); }
    return vec3(0.6, 0.12, 0.05);
}

fn evergreen(species: u32) -> bool {
    return species == 2u || species == 8u;
}

fn card(vid: u32, iid: u32, for_shadow: bool) -> VsOut {
    var o: VsOut;
    o.clip = vec4(0.0, 0.0, -1.0, 1.0);
    var c = clusters[iid];
    let anim = tree_anim[c.species >> 8u];
    c.species = c.species & 255u;
    c.center = anim.xyz + (c.center - anim.xyz) * anim.w;
    c.radius *= anim.w;
    if (anim.w <= 0.001) { return o; }
    let k = vid / 6u;
    let corner = vid % 6u;
    let h = ghash(c.seed ^ (k * 0x9e3779b9u));
    // Winter: deciduous trees are bare (a few dead leaves hang on); autumn thins a little.
    let s = gu.season;
    if (!evergreen(c.species)) {
        let bare = s.w * 0.985 + s.z * 0.15;
        if (g01(ghash(h ^ 0x77u)) < bare) { return o; }
    }
    // LOD: clusters small on screen draw fewer, larger cards (coverage kept).
    let to_c = frame.camera_pos.xyz - c.center;
    let dist = max(length(to_c), 0.1);
    let px = c.radius / dist * frame.resolution.y * 0.9;
    var keep = u32(clamp(px * 1.1, 10.0, f32(CARDS)));
    if (for_shadow) {
        if (k % SHADOW_EVERY != 0u) { return o; }
        keep = CARDS;
    }
    // Willow: the strands are the tree's identity, so distance thins only the dome.
    if (c.species == 3u && !for_shadow) {
        if (k < WILLOW_DOME && k >= keep * WILLOW_DOME / CARDS) { return o; }
    } else if (k >= keep) {
        return o;
    }
    var grow = sqrt(f32(CARDS) / f32(keep));
    if (c.species == 3u && k >= WILLOW_DOME) { grow = 1.0; }
    if (for_shadow) { grow = sqrt(f32(SHADOW_EVERY)) * 1.1; }
    // Card position in the ball: 88 % on the shell, 12 % inside.
    let z = g01(ghash(h ^ 0x10u)) * 2.0 - 1.0;
    let ph = g01(ghash(h ^ 0x11u)) * 6.2831853;
    var dir = vec3(sqrt(1.0 - z * z) * cos(ph), z, sqrt(1.0 - z * z) * sin(ph));
    let inner = g01(ghash(h ^ 0x12u)) < 0.12;
    var rr = select(mix(0.82, 1.0, g01(ghash(h ^ 0x13u))), mix(0.3, 0.75, g01(ghash(h ^ 0x13u))), inner);
    var local = dir * rr * c.radius;
    local.y *= c.stretch;
    // Willow (ADR-034): the cards form hanging strands — WILLOW_SEGS cards each, from anchors on the upper half of
    // the ball down about twice its radius, flaring out a little; strands swing more toward their tips.
    var hang = 0.0;
    var strand_len = 0.0;
    // The first WILLOW_DOME cards make the crown's dome (upper shell); the rest hang as strands.
    if (c.species == 3u && k < WILLOW_DOME) {
        dir.y = abs(dir.y) * 0.9 + 0.1;
        dir = normalize(dir);
        local = dir * rr * c.radius;
    }
    if (c.species == 3u && k >= WILLOW_DOME) {
        let strand = (k - WILLOW_DOME) / WILLOW_SEGS;
        let j = (k - WILLOW_DOME) % WILLOW_SEGS;
        let hs = ghash(c.seed ^ (strand * 0x9e3779b9u) ^ 0x5157u);
        let sz = mix(0.1, 1.0, g01(ghash(hs ^ 0x10u)));
        let sph = g01(ghash(hs ^ 0x11u)) * 6.2831853;
        dir = vec3(sqrt(1.0 - sz * sz) * cos(sph), sz, sqrt(1.0 - sz * sz) * sin(sph));
        let len = c.radius * mix(2.0, 3.2, g01(ghash(hs ^ 0x12u)));
        strand_len = len;
        hang = (f32(j) + 0.5) / f32(WILLOW_SEGS);
        let out = normalize(vec3(dir.x, 0.0, dir.z) + vec3(1e-4, 0.0, 0.0));
        local = dir * c.radius * 0.95 + vec3(0.0, -len * hang, 0.0) + out * c.radius * 0.3 * hang;
        rr = 1.0;
    }
    // Wind: the cluster sways with its height above the ground (trees are stiff), cards flutter.
    let height = max(c.center.y - c.base_y, 0.0);
    let w = wind_at(c.center.xz, c.seed, 0.9, height);
    let sway = w.bend * height * 0.22 * (1.0 + 2.5 * hang * hang);
    var p = c.center + local + sway;
    // Card frame: facing the camera (or the sun), turned in-plane at random (+ flutter).
    var facing = normalize(frame.camera_pos.xyz - p);
    if (for_shadow) { facing = frame.sun_dir.xyz; }
    var right = normalize(cross(vec3(0.0, 1.0, 0.0), facing) + vec3(1e-4, 0.0, 0.0));
    var up = cross(facing, right);
    var a = g01(ghash(h ^ 0x14u)) * 6.2831853;
    a += sin(gu.wind.w * (5.0 + 3.0 * g01(h)) + f32(h & 255u)) * 0.18 * gu.wind.z * (0.5 + w.gust);
    let ca = cos(a);
    let sa = sin(a);
    var r2 = right * ca + up * sa;
    var u2 = -right * sa + up * ca;
    var size = c.radius * 0.43 * mix(0.8, 1.2, g01(ghash(h ^ 0x15u))) * grow;
    var aspect = vec2(1.0, 1.0);
    if (c.species == 3u && strand_len > 0.0) {
        // Willow strand: upright cards (leaves point down), a little tilt; tall enough that consecutive cards
        // overlap into a continuous strand.
        let tilt = (g01(ghash(h ^ 0x17u)) - 0.5) * 0.3 + sway.x * 0.2;
        r2 = right * cos(tilt) + vec3(0.0, 1.0, 0.0) * sin(tilt);
        u2 = cross(facing, r2);
        size = max(c.radius * 0.4, strand_len / f32(WILLOW_SEGS) * 1.5) * mix(0.9, 1.1, g01(ghash(h ^ 0x15u)));
        if (for_shadow) { size *= grow; }
        aspect = vec2(0.7, 1.2);
    }
    let cs = array<vec2<f32>, 6>(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
                                 vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    let q = cs[corner];
    // Shadow cards are at least ~1.5 shadow texels (the scene cascade is coarse).
    if (for_shadow) { size = max(size, 3.0 * frame.shadow.x / 4096.0); }
    let pos = p + (r2 * q.x * aspect.x + u2 * q.y * aspect.y) * size * 0.5;
    if (for_shadow) {
        o.clip = frame.sun_view_proj * vec4(pos, 1.0);
    } else {
        var clip = frame.view_proj * vec4(pos, 1.0);
        o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    }
    o.uv = q;
    // Spherized normal (the ball's), a little toward the viewer: soft volumetric shading.
    var sn = normalize(vec3(local.x, local.y / max(c.stretch * c.stretch, 0.2), local.z) + vec3(0.0, 1e-4, 0.0));
    o.normal = normalize(sn * 0.85 + facing * 0.15);
    // Colour: species green → seasonal; per-card brightness; inner and lower cards darker (AO inside the crown).
    var col = leaf_color(c.species, c.seed);
    var blossom = 0u;
    var fruit = 0u;
    if (!evergreen(c.species)) {
        // Autumn per cluster (some clusters turn earlier); spring fresher; winter's last leaves brown.
        let turn = smoothstep(0.0, 1.0, s.z * 1.4 - g01(ghash(c.seed ^ 0x9u)) * 0.4);
        col = mix(col, autumn_color(c.species, c.seed), clamp(turn, 0.0, 1.0));
        col = mix(col, col * vec3(1.15, 1.25, 0.9), s.x);
        col = mix(col, vec3(0.32, 0.2, 0.09), s.w);
        if (c.species == 4u && g01(ghash(h ^ 0x30u)) < 0.85 * (s.x + 0.25 * s.y)) {
            col = mix(vec3(0.95, 0.62, 0.72), vec3(0.98, 0.9, 0.92), g01(ghash(h ^ 0x31u)));
            blossom = 1u;
        }
        if (c.species == 9u) {
            // Apple: white-pink blossom in spring, red apples in summer and autumn.
            if (g01(ghash(h ^ 0x30u)) < 0.7 * s.x) {
                col = mix(vec3(0.98, 0.92, 0.92), vec3(0.95, 0.72, 0.78), g01(ghash(h ^ 0x31u)) * 0.5);
                blossom = 1u;
            } else if (g01(ghash(h ^ 0x32u)) < 0.09 * (0.6 * s.y + s.z)) {
                col = mix(vec3(0.62, 0.05, 0.03), vec3(0.75, 0.25, 0.04), g01(ghash(h ^ 0x33u)));
                fruit = 1u;
            }
        }
    }
    col *= mix(0.93, 1.07, g01(ghash(h ^ 0x16u)));
    // Willow strands lighten toward their tips.
    if (c.species == 3u) { col *= mix(0.95, 1.3, hang); }
    o.color = col;
    o.ao = mix(0.5, 1.0, rr) * mix(0.72, 1.0, 0.5 + 0.5 * dir.y);
    o.kind = c.species | (blossom << 8u) | ((h & 3u) << 9u) | (fruit << 11u);
    if (fruit == 1u) { o.normal = normalize(o.normal + facing * 0.6); }
    return o;
}

// Leaf sprig mask in the card (uv in [-1, 1]²): a few lanceolate leaves from a shared stalk at the bottom, so the
// canopy outline is feathery (no noise cards). Pines: a fan of needles; willow: one long strand; blossom: a round
// five-petal flower.
fn leaf(uv: vec2<f32>, l: vec2<f32>, ang: f32, len: f32, w: f32) -> bool {
    let d = vec2(sin(ang), cos(ang));
    let q = uv - l;
    let along = dot(q, d);
    let across = dot(q, vec2(d.y, -d.x));
    if (along < 0.0 || along > len) { return false; }
    // Lanceolate: widest a little below the middle (cheap polynomial: no sin/pow per fragment).
    let t = along / len;
    let u = t * (1.0 - t);
    return abs(across) < w * 4.0 * u * (1.2 - 0.4 * t);
}

fn mask(uv: vec2<f32>, kind: u32) -> bool {
    let species = kind & 255u;
    let blossom = (kind >> 8u) & 1u;
    let variant = f32((kind >> 9u) & 3u);
    if (((kind >> 11u) & 1u) == 1u) {
        // Fruit: a small round apple.
        return dot(uv, uv) < 0.16;
    }
    if (blossom == 1u) {
        let r = length(uv);
        let a = atan2(uv.y, uv.x) * 5.0 / 2.0;
        return r < 0.62 + 0.3 * abs(cos(a));
    }
    if (species == 2u || species == 8u) {
        // Needles: thin spikes fanning up from the bottom centre.
        for (var i = 0; i < 7; i++) {
            let ang = (f32(i) - 3.0) * 0.3 + variant * 0.05;
            if (leaf(uv, vec2(0.0, -0.95), ang, 1.85, 0.07)) { return true; }
        }
        return false;
    }
    if (species == 3u) {
        // Willow: a sprig of narrow leaves hanging from the top of the card, fanning a little downward (dome
        // cards use it too: the crown reads as one weeping mass).
        let top = vec2(0.0, 0.95);
        for (var i = 0; i < 5; i++) {
            let ang = 3.14159265 + (f32(i) - 2.0) * 0.2 + (variant - 1.5) * 0.06;
            let len = 1.85 - abs(f32(i) - 2.0) * 0.25;
            if (leaf(uv, top + vec2((f32(i) - 2.0) * 0.12, 0.0), ang, len, 0.13)) { return true; }
        }
        return false;
    }
    if (species == 6u) {
        // Maple: one palmate leaf, five pointed lobes from the stalk.
        let base = vec2(0.0, -0.55);
        if (dot(uv - base, uv - base) < 0.06) { return true; }
        for (var i = 0; i < 5; i++) {
            let ang = (f32(i) - 2.0) * 0.68 + (variant - 1.5) * 0.08;
            let len = 1.55 - abs(f32(i) - 2.0) * 0.28;
            if (leaf(uv, base, ang, len, 0.36)) { return true; }
        }
        return false;
    }
    let base = vec2(0.0, -0.95);
    let tilt = (variant - 1.5) * 0.12;
    if (leaf(uv, base, tilt, 1.9, 0.42)) { return true; }
    if (leaf(uv, base + vec2(0.0, 0.25), tilt - 0.75, 1.3, 0.34)) { return true; }
    if (leaf(uv, base + vec2(0.0, 0.25), tilt + 0.75, 1.3, 0.34)) { return true; }
    if (leaf(uv, base + vec2(0.0, 0.6), tilt - 1.25, 0.95, 0.28)) { return true; }
    return leaf(uv, base + vec2(0.0, 0.6), tilt + 1.25, 0.95, 0.28);
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return card(vid, iid, false);
}

@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return card(vid, iid, true);
}

struct GOut {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
};

@fragment
fn fs(i: VsOut) -> GOut {
    if (!mask(i.uv, i.kind)) { discard; }
    var o: GOut;
    o.albedo = vec4(clamp(i.color, vec3(0.0), vec3(1.0)), i.ao);
    o.normal = vec4(normalize(i.normal), 0.75);
    return o;
}

@fragment
fn fs_shadow(i: VsOut) {
    // A soft-edged blob is enough for shadows (cheap; leaf detail is invisible in the penumbra).
    let q = i.uv * select(vec2(1.0), vec2(1.0, 0.6), (i.kind & 255u) == 3u);
    if (dot(q, q) > 0.8) { discard; }
}
