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

// Per-cluster state for this frame (canopy_prep.wgsl, ADR-037): xyz wind sway, w camera-pass card count (0 = culled);
// second vec4: x gust, y shadow card count.
@group(0) @binding(5) var<storage, read> cstate: array<vec4<f32>>;
// Draw lists from the prep pass (ADR-038): near clusters, mid clusters, shadow clusters, each `arrayLength(clusters)`
// long; the indirect draws' instance index reads through them, so culled and merged clusters cost nothing.
@group(0) @binding(6) var<storage, read> lists: array<u32>;
// One merged crown mass per tree (far trees draw this instead of their clusters, ADR-038).
@group(0) @binding(7) var<storage, read> masses: array<Mass>;

struct Mass {
    center: vec3<f32>,
    rx: f32,
    ry: f32,
    base_y: f32,
    species: u32,
    seed: u32,
};

// Crown radius on screen (px) → how much of a tree is drawn as its merged mass (1) vs its clusters (0). The swap is
// dithered card by card over the band, so trees never pop. Shared formula with canopy_prep.wgsl.
const MASS_PX: vec2<f32> = vec2(110.0, 75.0);

fn mass_fade(tree: u32) -> f32 {
    let m = masses[tree];
    let a = tree_anim[tree];
    let dist = max(distance(frame.camera_pos.xyz, m.center), 0.1);
    let px = max(m.rx, m.ry) * a.w / dist * frame.resolution.y * 0.9;
    return smoothstep(MASS_PX.x, MASS_PX.y, px);
}

struct Cluster {
    center: vec3<f32>,
    radius: f32,
    stretch: f32,
    base_y: f32,
    species: u32,
    seed: u32,
};

const CARDS: u32 = 90u;
// See-through (ADR-035): leaves between the camera and its focus, near the view axis, dissolve; so do leaves within a
// few metres of the lens. Cone radius at the camera and at the focus (m), and the near fade range (m).
const SEE_R0: f32 = 2.0;
const SEE_R1: f32 = 3.0;
const NEAR_FADE: vec2<f32> = vec2(2.0, 5.0);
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
        case 10u: { c = vec3(0.12, 0.25, 0.055); } // linden
        case 11u: { c = vec3(0.06, 0.15, 0.06); }  // scots pine: grey-blue-green needles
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
    return species == 2u || species == 8u || species == 11u;
}

// Leaf colour of a card: species green → season (autumn per `cseed`, spring fresher, winter brown), blossom and fruit
// (w: bit 0 blossom, bit 1 fruit), per-card brightness. Shared by cluster cards and merged masses.
fn card_color(species: u32, cseed: u32, h: u32) -> vec4<f32> {
    let s = gu.season;
    var col = leaf_color(species, cseed);
    var flags = 0u;
    if (!evergreen(species)) {
        let turn = smoothstep(0.0, 1.0, s.z * 1.4 - g01(ghash(cseed ^ 0x9u)) * 0.4);
        col = mix(col, autumn_color(species, cseed), clamp(turn, 0.0, 1.0));
        col = mix(col, col * vec3(1.15, 1.25, 0.9), s.x);
        col = mix(col, vec3(0.32, 0.2, 0.09), s.w);
        if (species == 4u && g01(ghash(h ^ 0x30u)) < 0.85 * (s.x + 0.25 * s.y)) {
            col = mix(vec3(0.95, 0.62, 0.72), vec3(0.98, 0.9, 0.92), g01(ghash(h ^ 0x31u)));
            flags = 1u;
        }
        if (species == 9u) {
            if (g01(ghash(h ^ 0x30u)) < 0.7 * s.x) {
                col = mix(vec3(0.98, 0.92, 0.92), vec3(0.95, 0.72, 0.78), g01(ghash(h ^ 0x31u)) * 0.5);
                flags = 1u;
            } else if (g01(ghash(h ^ 0x32u)) < 0.09 * (0.6 * s.y + s.z)) {
                col = mix(vec3(0.62, 0.05, 0.03), vec3(0.75, 0.25, 0.04), g01(ghash(h ^ 0x33u)));
                flags = 2u;
            }
        }
    }
    col *= mix(0.93, 1.07, g01(ghash(h ^ 0x16u)));
    return vec4(col, f32(flags));
}

fn card(vid: u32, iid: u32, for_shadow: bool) -> VsOut {
    var o: VsOut;
    o.clip = vec4(0.0, 0.0, -1.0, 1.0);
    var c = clusters[iid];
    let tree = c.species >> 8u;
    let anim = tree_anim[tree];
    c.species = c.species & 255u;
    c.center = anim.xyz + (c.center - anim.xyz) * anim.w;
    c.radius *= anim.w;
    if (anim.w <= 0.001) { return o; }
    let k = vid / 6u;
    let corner = vid % 6u;
    let h = ghash(c.seed ^ (k * 0x9e3779b9u));
    // Handing over to the merged mass (dithered per card).
    if (g01(ghash(h ^ 0x6a55u)) < mass_fade(tree)) { return o; }
    // Winter: deciduous trees are bare (a few dead leaves hang on); autumn thins a little.
    let s = gu.season;
    if (!evergreen(c.species)) {
        let bare = s.w * 0.985 + s.z * 0.15;
        if (g01(ghash(h ^ 0x77u)) < bare) { return o; }
    }
    // LOD and culling from the per-cluster prep pass (canopy_prep.wgsl).
    let st0 = cstate[iid * 2u];
    let st1 = cstate[iid * 2u + 1u];
    let keep = u32(select(st0.w, st1.y, for_shadow));
    if (k >= keep) { return o; }
    var grow = sqrt(f32(CARDS) / f32(keep));
    var see_scale = 1.0;
    if (for_shadow) { grow *= 1.1; }
    // Card position in the ball: 88 % on the shell, 12 % inside.
    let z = g01(ghash(h ^ 0x10u)) * 2.0 - 1.0;
    let ph = g01(ghash(h ^ 0x11u)) * 6.2831853;
    let dir = vec3(sqrt(1.0 - z * z) * cos(ph), z, sqrt(1.0 - z * z) * sin(ph));
    let inner = g01(ghash(h ^ 0x12u)) < 0.12;
    let rr = select(mix(0.82, 1.0, g01(ghash(h ^ 0x13u))), mix(0.3, 0.75, g01(ghash(h ^ 0x13u))), inner);
    var local = dir * rr * c.radius;
    local.y *= c.stretch;
    // Wind: the cluster sways with its height above the ground (trees are stiff), cards flutter.
    let sway = st0.xyz;
    let gust = st1.x;
    let p = c.center + local + sway;
    // See-through cone and near fade (camera pass only; shadows keep every leaf).
    if (!for_shadow) {
        let cam = frame.camera_pos.xyz;
        let axis = gu.lod.xyz - cam;
        let len2 = max(dot(axis, axis), 1e-4);
        let along = dot(p - cam, axis) / len2;
        let t = clamp(along, 0.0, 1.0);
        let off = length(p - (cam + axis * t));
        var keep_f = smoothstep(0.75, 1.0, off / mix(SEE_R0, SEE_R1, t));
        // Only in front of the focus: leaves at and behind it are what the camera looks at.
        keep_f = max(keep_f, smoothstep(0.5, 0.75, along));
        keep_f *= smoothstep(NEAR_FADE.x, NEAR_FADE.y, distance(p, cam));
        // Dissolve card by card, shrinking as they go: no hard cut-out edge.
        if (g01(ghash(h ^ 0x5eeu)) > keep_f * 1.15) { return o; }
        see_scale = clamp(keep_f * 1.3, 0.0, 1.0);
    }
    // Card frame: facing the camera (or the sun), turned in-plane at random (+ flutter).
    var facing = normalize(frame.camera_pos.xyz - p);
    if (for_shadow) { facing = frame.sun_dir.xyz; }
    var right = normalize(cross(vec3(0.0, 1.0, 0.0), facing) + vec3(1e-4, 0.0, 0.0));
    var up = cross(facing, right);
    var a = g01(ghash(h ^ 0x14u)) * 6.2831853;
    a += sin(gu.wind.w * (5.0 + 3.0 * g01(h)) + f32(h & 255u)) * 0.18 * gu.wind.z * (0.5 + gust);
    let ca = cos(a);
    let sa = sin(a);
    var r2 = right * ca + up * sa;
    var u2 = -right * sa + up * ca;
    var size = c.radius * 0.43 * mix(0.8, 1.2, g01(ghash(h ^ 0x15u))) * grow;
    var aspect = vec2(1.0, 1.0);
    let cs = array<vec2<f32>, 6>(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
                                 vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    let q = cs[corner];
    // Shadow cards are at least ~1.5 shadow texels (the scene cascade is coarse).
    if (for_shadow) { size = max(size, 3.0 * frame.shadow.x / 4096.0); }
    let pos = p + (r2 * q.x * aspect.x + u2 * q.y * aspect.y) * size * 0.5 * see_scale;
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
    let lc = card_color(c.species, c.seed, h);
    let col = lc.rgb;
    let blossom = u32(lc.w) & 1u;
    let fruit = (u32(lc.w) >> 1u) & 1u;
    o.color = col;
    o.ao = mix(0.5, 1.0, rr) * mix(0.72, 1.0, 0.5 + 0.5 * dir.y);
    o.kind = c.species | (blossom << 8u) | ((h & 3u) << 9u) | (fruit << 11u);
    if (fruit == 1u) { o.normal = normalize(o.normal + facing * 0.6); }
    return o;
}

// Leaf sprig mask in the card (uv in [-1, 1]²): a few lanceolate leaves from a shared stalk at the bottom, so the
// canopy outline is feathery (no noise cards). Pines: a fan of needles; maple: a palmate leaf; blossom: a round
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
    if (((kind >> 13u) & 1u) == 1u) {
        // Merged mass lump: a round blob with a scalloped, leafy edge.
        let r = length(uv);
        let a = atan2(uv.y, uv.x);
        return r < 0.82 + 0.1 * sin(a * 7.0 + variant * 1.7) + 0.06 * sin(a * 13.0);
    }
    if (((kind >> 12u) & 1u) == 1u) {
        // A single fallen leaf (litter, falling leaves): one broad leaf filling the card; needles: a short bundle.
        if (species == 2u || species == 8u || species == 11u) {
            return leaf(uv, vec2(0.0, -0.9), 0.3 * (variant - 1.5), 1.8, 0.12);
        }
        if (species == 6u) {
            for (var i = 0; i < 3; i++) {
                if (leaf(uv, vec2(0.0, -0.7), (f32(i) - 1.0) * 0.7, 1.6, 0.5)) { return true; }
            }
            return false;
        }
        return leaf(uv, vec2(0.0, -0.95), 0.0, 1.9, 0.62);
    }
    if (((kind >> 11u) & 1u) == 1u) {
        // Fruit: a small round apple.
        return dot(uv, uv) < 0.16;
    }
    if (blossom == 1u) {
        let r = length(uv);
        let a = atan2(uv.y, uv.x) * 5.0 / 2.0;
        return r < 0.62 + 0.3 * abs(cos(a));
    }
    if (species == 2u || species == 8u || species == 11u) {
        // Needles: thin spikes fanning up from the bottom centre.
        for (var i = 0; i < 7; i++) {
            let ang = (f32(i) - 3.0) * 0.3 + variant * 0.05;
            if (leaf(uv, vec2(0.0, -0.95), ang, 1.85, 0.07)) { return true; }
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

// Cluster draws read through the prep pass's lists: region 0 near (all cards), 1 mid (≤ MID_CARDS), 2 shadow.
fn listed(region: u32, iid: u32) -> u32 {
    return lists[region * arrayLength(&clusters) + iid];
}

@vertex
fn vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return card(vid, listed(0u, iid), false);
}

@vertex
fn vs_mid(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return card(vid, listed(1u, iid), false);
}

@vertex
fn vs_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return card(vid, listed(2u, iid), true);
}

// ---- Merged crown masses (ADR-038): a far tree is MASS_CARDS big soft lumps spread over its crown's ellipsoid,
// coloured and shaded like its leaves (same seasons, sphere-ish normals), swaying as one.
const MASS_CARDS: u32 = 26u;

fn mass_card(vid: u32, tree: u32, for_shadow: bool) -> VsOut {
    var o: VsOut;
    o.clip = vec4(0.0, 0.0, -1.0, 1.0);
    let m = masses[tree];
    let anim = tree_anim[tree];
    if (m.rx <= 0.0 || anim.w <= 0.001) { return o; }
    let k = vid / 6u;
    let corner = vid % 6u;
    let h = ghash(m.seed ^ (k * 0x9e3779b9u) ^ 0x3a55u);
    if (g01(ghash(h ^ 0x6a55u)) >= mass_fade(tree)) { return o; }
    let species = m.species;
    let s = gu.season;
    if (!evergreen(species) && g01(ghash(h ^ 0x77u)) < s.w * 0.985 + s.z * 0.15) { return o; }
    // Fibonacci points on the crown ellipsoid (a little inside its shell), jittered.
    let fk = (f32(k) + 0.5) / f32(MASS_CARDS);
    let zz = 1.0 - 2.0 * fk;
    let ph = f32(k) * 2.39996323 + g01(ghash(h ^ 0x1u)) * 0.6;
    let dir = vec3(sqrt(1.0 - zz * zz) * cos(ph), zz, sqrt(1.0 - zz * zz) * sin(ph));
    let center = anim.xyz + (m.center - anim.xyz) * anim.w;
    var local = dir * vec3(m.rx, m.ry, m.rx) * 0.7 * anim.w;
    // Conifers: lumps on a cone (wide at the bottom, a point at the top), not a ball.
    let conifer = species == 2u || species == 8u || species == 11u;
    if (conifer) { local = vec3(local.x * (1.15 - dir.y) * 0.9, local.y, local.z * (1.15 - dir.y) * 0.9); }
    let height = max(center.y - m.base_y, 0.0);
    let w = wind_at(center.xz, m.seed, 0.9, height);
    let p = center + local + w.bend * height * 0.22;
    var facing = normalize(frame.camera_pos.xyz - p);
    if (for_shadow) { facing = frame.sun_dir.xyz; }
    let right = normalize(cross(vec3(0.0, 1.0, 0.0), facing) + vec3(1e-4, 0.0, 0.0));
    let up = cross(facing, right);
    let a = g01(ghash(h ^ 0x14u)) * 6.2831853;
    let r2 = right * cos(a) + up * sin(a);
    let u2 = -right * sin(a) + up * cos(a);
    var size = sqrt(m.rx * m.ry) * 0.8 * mix(0.85, 1.15, g01(ghash(h ^ 0x15u))) * anim.w;
    if (conifer) { size *= mix(1.0, 0.45, 0.5 + 0.5 * dir.y); }
    let cs = array<vec2<f32>, 6>(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
                                 vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    let q = cs[corner];
    let pos = p + (r2 * q.x + u2 * q.y) * size * 0.5;
    if (for_shadow) {
        o.clip = frame.sun_view_proj * vec4(pos, 1.0);
    } else {
        let clip = frame.view_proj * vec4(pos, 1.0);
        o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    }
    o.uv = q;
    o.normal = normalize(normalize(local / vec3(m.rx, m.ry, m.rx) + vec3(0.0, 1e-4, 0.0)) * 0.85 + facing * 0.15);
    let lc = card_color(species, m.seed ^ k, h);
    o.color = lc.rgb;
    o.ao = mix(0.72, 1.0, 0.5 + 0.5 * dir.y);
    // Bit 13: a soft lumpy blob instead of a leaf sprig.
    o.kind = species | ((h & 3u) << 9u) | (1u << 13u);
    return o;
}

@vertex
fn vs_mass(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return mass_card(vid, iid, false);
}

@vertex
fn vs_mass_shadow(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    return mass_card(vid, iid, true);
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

// ---- Leaf litter and falling leaves (ADR-037) ----

struct Litter {
    pos: vec3<f32>,
    species: u32, // species | tree id << 8
};

@group(0) @binding(4) var<storage, read> litter: array<Litter>;

// How much of the litter shows: a little in spring and summer, a carpet in autumn, brown leftovers in winter.
fn litter_amount(species: u32) -> f32 {
    let s = gu.season;
    if (evergreen(species)) { return 0.35; }
    return 0.1 * s.x + 0.25 * s.y + 1.0 * s.z + 0.7 * s.w;
}

// Ground and falling leaf colour: the species' autumn colours, browning with age (more in winter).
fn fallen_color(species: u32, h: u32) -> vec3<f32> {
    if (evergreen(species)) { return vec3(0.32, 0.2, 0.1) * mix(0.8, 1.2, g01(ghash(h ^ 0x1u))); }
    let brown = vec3(0.36, 0.22, 0.1) * mix(0.8, 1.2, g01(ghash(h ^ 0x2u)));
    let fresh = autumn_color(species, h);
    return mix(fresh, brown, clamp(0.1 + 0.7 * gu.season.w + 0.35 * g01(ghash(h ^ 0x3u)), 0.0, 1.0));
}

@vertex
fn vs_litter(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var o: VsOut;
    o.clip = vec4(0.0, 0.0, -1.0, 1.0);
    let l = litter[iid];
    let species = l.species & 255u;
    let anim = tree_anim[l.species >> 8u];
    let h = ghash(bitcast<u32>(l.pos.x) ^ (bitcast<u32>(l.pos.z) * 0x9e3779b9u));
    if (g01(ghash(h ^ 0x10u)) >= litter_amount(species) * min(anim.w, 1.0)) { return o; }
    let to_cam = distance(frame.camera_pos.xyz, l.pos);
    if (to_cam > 60.0) { return o; }
    let corner = vid % 6u;
    let cs = array<vec2<f32>, 6>(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
                                 vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    let q = cs[corner];
    let a = g01(ghash(h ^ 0x11u)) * 6.2831853;
    let size = mix(0.16, 0.26, g01(ghash(h ^ 0x12u))) * select(1.0, 0.6, evergreen(species));
    let r = vec3(cos(a), 0.0, sin(a));
    let f = vec3(-sin(a), 0.0, cos(a));
    // A slight curl: corners lift a little, so leaves don't read as decals.
    let lift = 0.015 * (q.x * q.x) * g01(ghash(h ^ 0x13u));
    let pos = l.pos + (r * q.x + f * q.y) * size * 0.5 + vec3(0.0, lift, 0.0);
    var clip = frame.view_proj * vec4(pos, 1.0);
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.uv = q;
    o.normal = normalize(vec3(0.0, 1.0, 0.0) + r * 0.15 * (g01(ghash(h ^ 0x14u)) - 0.5));
    o.color = fallen_color(species, h);
    o.ao = 0.8;
    o.kind = species | ((h & 3u) << 9u) | (1u << 12u);
    return o;
}

// Falling leaves: per cluster FALL_PER_CLUSTER stateless leaves, each a few-second fall from the cluster's shell to the
// ground, drifting downwind and fluttering; mostly in autumn (deciduous only).
const FALL_PER_CLUSTER: u32 = 2u;

@vertex
fn vs_fall(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    var o: VsOut;
    o.clip = vec4(0.0, 0.0, -1.0, 1.0);
    var c = clusters[iid];
    let anim = tree_anim[c.species >> 8u];
    c.species = c.species & 255u;
    if (evergreen(c.species) || anim.w < 0.99) { return o; }
    let s = gu.season;
    let rate = 0.03 * s.x + 0.08 * s.y + 1.0 * s.z + 0.04 * s.w;
    let k = vid / 6u;
    let corner = vid % 6u;
    let hk = ghash(c.seed ^ (k * 0x85ebca6bu) ^ 0xfa11u);
    let period = mix(5.0, 9.0, g01(hk));
    let clock = gu.wind.w / period + g01(ghash(hk ^ 0x1u));
    let cycle = u32(floor(clock));
    let u = fract(clock);
    let h = ghash(hk ^ (cycle * 0x9e3779b9u));
    if (g01(ghash(h ^ 0x2u)) >= rate) { return o; }
    // Start on the cluster's lower shell; fall to the ground under it.
    let a0 = g01(ghash(h ^ 0x3u)) * 6.2831853;
    let start = c.center + vec3(cos(a0), -0.4, sin(a0)) * c.radius * 0.9;
    let drop = max(start.y - c.base_y, 0.5);
    let dir = vec2(gu.wind.x, gu.wind.y);
    let drift = dir * gu.wind.z * drop * 1.2 * u;
    let flutter = vec3(sin(u * 17.0 + a0), 0.0, cos(u * 13.0 + a0)) * 0.35;
    let p = start + vec3(drift.x, -drop * u, drift.y) + flutter * u;
    let to_cam = distance(frame.camera_pos.xyz, p);
    if (to_cam < 2.0 || to_cam > 70.0) { return o; }
    // A spinning card (tumbling leaf), fading in and out at the ends of the fall.
    let cs = array<vec2<f32>, 6>(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
                                 vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    let q = cs[corner];
    let spin = gu.wind.w * mix(2.0, 4.0, g01(ghash(h ^ 0x4u))) + a0;
    let ax = normalize(vec3(cos(spin), 0.4, sin(spin)));
    let ay = normalize(cross(ax, vec3(sin(spin * 0.7), 0.3, cos(spin * 0.7))) + vec3(0.0, 1e-4, 0.0));
    let size = 0.14 * smoothstep(0.0, 0.08, u) * (1.0 - smoothstep(0.92, 1.0, u));
    let pos = p + (ax * q.x + ay * q.y) * size * 0.5;
    var clip = frame.view_proj * vec4(pos, 1.0);
    o.clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.uv = q;
    o.normal = normalize(cross(ax, ay) + vec3(0.0, 0.5, 0.0));
    o.color = mix(autumn_color(c.species, h), fallen_color(c.species, h), 0.3);
    o.ao = 1.0;
    o.kind = c.species | ((h & 3u) << 9u) | (1u << 12u);
    return o;
}
