//! Trees and bushes (G4, ADR-032). A tree is intent (`TreeIntent`: species, position, seed, age, size, lean, health);
//! everything else is derived deterministically: a branch skeleton grown by space colonization inside the species'
//! crown envelope (pines: a straight leader with whorls), a bark mesh (tapered rings, pipe-model radii, smooth forks,
//! root flare), and *leaf clusters* at the branch tips. The renderer turns each cluster into a soft ball of
//! procedural leaf cards (canopy.wgsl): the "fluffy, clumped" canopy of the references.

use glam::{Quat, Vec3};
use gouache_math::Pcg32;
use gouache_math::mesh::{MeshData, Vertex};
use serde::{Deserialize, Serialize};

/// Tree species.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Species {
    /// Broad rounded oak.
    Oak,
    /// Tall narrow birch, white bark.
    Birch,
    /// Conical pine / fir (evergreen).
    Pine,
    /// Small blossom / fruit tree (pink in spring).
    Blossom,
    /// Shrub: several stems from the ground, a leafy dome.
    Shrub,
    /// Maple: broad crown, palmate leaves, red in autumn.
    Maple,
    /// Lombardy poplar: tall narrow column, yellow in autumn.
    Poplar,
    /// Spruce: dense dark cone, branches to the ground (evergreen).
    Spruce,
    /// Apple: small gnarled tree, white blossom in spring, red fruit in summer and autumn.
    Apple,
    /// Linden (lime tree, clear-stem form): a tall bare trunk carrying a heaped crown, wide at the bottom and
    /// narrowing to the top. Loads the old name "pile".
    #[serde(alias = "pile")]
    Linden,
    /// Scots pine: a long bare reddish trunk with needles only in a flattish crown near the top.
    ScotsPine,
}

impl Species {
    /// All species (editor order).
    pub const ALL: [Species; 11] = [
        Species::Oak,
        Species::Maple,
        Species::Birch,
        Species::Poplar,
        Species::Pine,
        Species::Spruce,
        Species::Blossom,
        Species::Apple,
        Species::Linden,
        Species::ScotsPine,
        Species::Shrub,
    ];

    /// GPU index (canopy.wgsl). Stable: 3 was the retired willow (ADR-035).
    pub fn index(self) -> u32 {
        match self {
            Species::Oak => 0,
            Species::Birch => 1,
            Species::Pine => 2,
            Species::Blossom => 4,
            Species::Shrub => 5,
            Species::Maple => 6,
            Species::Poplar => 7,
            Species::Spruce => 8,
            Species::Apple => 9,
            Species::Linden => 10,
            Species::ScotsPine => 11,
        }
    }

    /// Conifers grow a straight leader with whorls instead of colonising a crown.
    pub fn is_conifer(self) -> bool {
        matches!(self, Species::Pine | Species::Spruce | Species::ScotsPine)
    }

    /// Display name.
    pub fn label(self) -> &'static str {
        match self {
            Species::Oak => "Oak",
            Species::Birch => "Birch",
            Species::Pine => "Pine",
            Species::Blossom => "Blossom",
            Species::Shrub => "Shrub",
            Species::Maple => "Maple",
            Species::Poplar => "Poplar",
            Species::Spruce => "Spruce",
            Species::Apple => "Apple",
            Species::Linden => "Linden",
            Species::ScotsPine => "Scots pine",
        }
    }
}

/// One tree (scene intent).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TreeIntent {
    /// Species.
    pub species: Species,
    /// Position (world x, z); the trunk stands on the terrain there.
    pub at: [f32; 2],
    /// Variation seed.
    pub seed: u32,
    /// Age 0..1 (young trees are smaller and sparser).
    pub age: f32,
    /// Size multiplier.
    pub size: f32,
    /// Lean (degrees, direction from the seed).
    pub lean_deg: f32,
    /// Health 0..1 (sparser canopy below 1).
    pub health: f32,
}

impl Default for TreeIntent {
    fn default() -> Self {
        Self { species: Species::Oak, at: [0.0; 2], seed: 1, age: 1.0, size: 1.0, lean_deg: 0.0, health: 1.0 }
    }
}

/// A leaf cluster (GPU record, 32 bytes; canopy.wgsl `Cluster`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LeafCluster {
    /// Centre (world).
    pub center: [f32; 3],
    /// Radius (m).
    pub radius: f32,
    /// Vertical scale of the ball (pine pads < 1, poplar columns > 1).
    pub stretch: f32,
    /// Ground height under the tree (wind: sway grows with height above it).
    pub base_y: f32,
    /// Species index.
    pub species: u32,
    /// Hash seed.
    pub seed: u32,
}

/// A tree's merged crown mass (GPU record, 32 bytes; canopy.wgsl `Mass`, ADR-038): the ellipsoid around its leaf
/// clusters, drawn instead of them when the tree is small on screen.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TreeMass {
    /// Crown centre (world).
    pub center: [f32; 3],
    /// Horizontal radius (m); 0 = no leaves.
    pub rx: f32,
    /// Vertical radius (m).
    pub ry: f32,
    /// Ground height under the tree.
    pub base_y: f32,
    /// Species index.
    pub species: u32,
    /// Hash seed.
    pub seed: u32,
}

/// A fallen leaf on the ground under a tree (GPU record, 16 bytes; canopy.wgsl `Litter`, ADR-037).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LitterLeaf {
    /// Position on the ground (world).
    pub pos: [f32; 3],
    /// Species index (low 8 bits); the renderer adds the tree id above.
    pub species: u32,
}

/// A grown tree.
#[derive(Clone)]
pub struct TreeModel {
    /// Trunk and branches.
    pub bark: MeshData,
    /// Leaf clusters.
    pub clusters: Vec<LeafCluster>,
    /// Trunk radius at the base (m).
    pub trunk_radius: f32,
    /// Height (m).
    pub height: f32,
    /// Base of the trunk (world): the tree scales about it (growth animation).
    pub base: [f32; 3],
    /// Fallen leaves under the crown (how many show depends on the season, canopy.wgsl).
    pub litter: Vec<LitterLeaf>,
    /// Bark index counts per LOD (trunk + main limbs, + branches, all); the indices are sorted thickest-first.
    pub bark_lod: [u32; 3],
    /// Merged crown mass (far LOD).
    pub mass: TreeMass,
}

/// Species growth parameters.
struct Params {
    height: f32,
    crown_base: f32, // fraction of height
    crown_r: f32,    // fraction of height (horizontal radius)
    trunk_r: f32,
    attractors: u32,
    cluster_r: f32,
    stretch: f32,
    up: f32, // upward tropism
    bark: [f32; 3],
}

fn params(s: Species) -> Params {
    match s {
        Species::Oak => Params {
            height: 9.0,
            crown_base: 0.32,
            crown_r: 0.55,
            trunk_r: 0.34,
            attractors: 520,
            cluster_r: 1.35,
            stretch: 0.9,
            up: 0.05,
            bark: [0.40, 0.34, 0.28],
        },
        Species::Birch => Params {
            height: 11.0,
            crown_base: 0.36,
            crown_r: 0.27,
            trunk_r: 0.17,
            attractors: 360,
            cluster_r: 0.8,
            stretch: 1.1,
            up: 0.35,
            bark: [0.86, 0.84, 0.79],
        },
        Species::Pine => Params {
            height: 12.0,
            crown_base: 0.14,
            crown_r: 0.3,
            trunk_r: 0.26,
            attractors: 0,
            cluster_r: 0.95,
            stretch: 0.45,
            up: 0.0,
            bark: [0.44, 0.30, 0.22],
        },
        Species::ScotsPine => Params {
            height: 15.0,
            crown_base: 0.42,
            crown_r: 0.27,
            trunk_r: 0.25,
            attractors: 0,
            cluster_r: 1.05,
            stretch: 0.5,
            up: 0.0,
            bark: [0.62, 0.38, 0.24],
        },
        Species::Linden => Params {
            height: 10.5,
            crown_base: 0.5,
            crown_r: 0.38,
            trunk_r: 0.26,
            attractors: 420,
            cluster_r: 1.1,
            stretch: 0.85,
            up: 0.15,
            bark: [0.44, 0.38, 0.31],
        },
        Species::Blossom => Params {
            height: 5.5,
            crown_base: 0.35,
            crown_r: 0.5,
            trunk_r: 0.16,
            attractors: 300,
            cluster_r: 0.9,
            stretch: 0.9,
            up: 0.1,
            bark: [0.34, 0.27, 0.24],
        },
        Species::Maple => Params {
            height: 8.0,
            crown_base: 0.3,
            crown_r: 0.62,
            trunk_r: 0.3,
            attractors: 500,
            cluster_r: 1.25,
            stretch: 0.8,
            up: 0.06,
            bark: [0.46, 0.43, 0.39],
        },
        Species::Poplar => Params {
            height: 14.0,
            crown_base: 0.1,
            crown_r: 0.13,
            trunk_r: 0.24,
            attractors: 380,
            cluster_r: 0.8,
            stretch: 1.35,
            up: 0.3,
            bark: [0.42, 0.40, 0.36],
        },
        Species::Spruce => Params {
            height: 13.0,
            crown_base: 0.05,
            crown_r: 0.3,
            trunk_r: 0.28,
            attractors: 0,
            cluster_r: 1.05,
            stretch: 0.6,
            up: 0.0,
            bark: [0.36, 0.26, 0.2],
        },
        Species::Apple => Params {
            height: 4.8,
            crown_base: 0.32,
            crown_r: 0.62,
            trunk_r: 0.17,
            attractors: 280,
            cluster_r: 0.85,
            stretch: 0.85,
            up: 0.0,
            bark: [0.36, 0.29, 0.25],
        },
        Species::Shrub => Params {
            height: 1.5,
            crown_base: 0.0,
            crown_r: 0.85,
            trunk_r: 0.05,
            attractors: 160,
            cluster_r: 0.55,
            stretch: 0.85,
            up: 0.15,
            bark: [0.38, 0.31, 0.24],
        },
    }
}

struct Node {
    pos: Vec3,
    parent: Option<usize>,
}

/// Space colonization: grow `nodes` toward `attractors` (segment `d`, influence `di`, kill `dk`, upward tropism).
fn colonize(nodes: &mut Vec<Node>, mut attractors: Vec<Vec3>, d: f32, di: f32, dk: f32, up: f32) {
    // Closest node per attractor, updated only against new nodes each iteration.
    let mut closest: Vec<(usize, f32)> = attractors
        .iter()
        .map(|a| {
            nodes
                .iter()
                .enumerate()
                .map(|(i, n)| (i, n.pos.distance(*a)))
                .fold((0, f32::MAX), |b, c| if c.1 < b.1 { c } else { b })
        })
        .collect();
    for _ in 0..120 {
        if attractors.is_empty() {
            break;
        }
        let mut pull: Vec<(Vec3, u32)> = vec![(Vec3::ZERO, 0); nodes.len()];
        for (a, (ni, dist)) in attractors.iter().zip(&closest) {
            if *dist < di {
                let v = (*a - nodes[*ni].pos).normalize_or_zero();
                pull[*ni].0 += v;
                pull[*ni].1 += 1;
            }
        }
        let first_new = nodes.len();
        for (i, (v, n)) in pull.iter().enumerate() {
            if *n == 0 {
                continue;
            }
            let dir = (*v / *n as f32 + Vec3::Y * up).normalize_or_zero();
            if dir == Vec3::ZERO {
                continue;
            }
            nodes.push(Node { pos: nodes[i].pos + dir * d, parent: Some(i) });
        }
        if nodes.len() == first_new {
            break;
        }
        // Update closest + kill reached attractors.
        let mut keep_a = Vec::with_capacity(attractors.len());
        let mut keep_c = Vec::with_capacity(attractors.len());
        for (a, mut c) in attractors.into_iter().zip(closest) {
            for (k, n) in nodes.iter().enumerate().skip(first_new) {
                let dist = n.pos.distance(a);
                if dist < c.1 {
                    c = (k, dist);
                }
            }
            if c.1 > dk {
                keep_a.push(a);
                keep_c.push(c);
            }
        }
        attractors = keep_a;
        closest = keep_c;
    }
}

fn hash01(x: u32) -> f32 {
    (gouache_math::hash_u32(x) >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Forest-floor patchiness 0..1 at world (x, z) (ADR-043): leaf-mould patches, litter drifts and thinner grass
/// share it, so the ground under a crown is a mix of grassy and leafy spots instead of a uniform disc.
pub fn floor_patch(x: f32, z: f32) -> f32 {
    let n = crate::noise::fbm2(x * 0.55, z * 0.55, 0xf100, 3, 2.1, 0.5) * 0.5 + 0.5;
    gouache_math::smoothstep(0.42, 0.6, n)
}

/// Approximate crown radius (m) of a tree from its intent, without growing it (canopy shade, ADR-037).
pub fn crown_radius(t: &TreeIntent) -> f32 {
    let p = params(t.species);
    let scale = t.size.max(0.05) * (0.35 + 0.65 * t.age.clamp(0.05, 1.0));
    let r = p.height * scale * p.crown_r;
    match t.species {
        Species::Linden => r * 1.3,
        Species::Shrub => r * 0.9,
        _ => r + p.cluster_r * scale * 0.5,
    }
}

/// Grow a tree standing on `ground(x, z)`.
pub fn grow_tree(t: &TreeIntent, ground: &dyn Fn(f32, f32) -> f32) -> TreeModel {
    let p = params(t.species);
    let mut rng = Pcg32::new(u64::from(t.seed), 0x7ee);
    let age = t.age.clamp(0.05, 1.0);
    let scale = t.size.max(0.05) * (0.35 + 0.65 * age) * rng.range(0.88, 1.12);
    let h = p.height * scale;
    let trunk_r = p.trunk_r * scale.powf(1.2);
    // Stand on the lowest ground under the trunk (never floats on a slope).
    let mut base_y = f32::MAX;
    for (dx, dz) in [(0.0, 0.0), (trunk_r, 0.0), (-trunk_r, 0.0), (0.0, trunk_r), (0.0, -trunk_r)] {
        base_y = base_y.min(ground(t.at[0] + dx, t.at[1] + dz));
    }
    let crown_base = h * p.crown_base;
    let rx = h * p.crown_r;
    let d = (h * 0.04).max(0.06);

    // Skeleton in tree space (base at the origin).
    let mut nodes: Vec<Node> = Vec::new();
    let mut extra_clusters: Vec<(Vec3, f32, f32)> = Vec::new(); // (centre, radius scale, stretch) for pines
    // Conifer whorls: step range (m), branches per whorl, droop, length jitter, pads per branch.
    let (step, base_count, droop, len_jit, pads) = match t.species {
        Species::Spruce => ((0.42, 0.55), 6usize, 0.42, 0.12, 2usize),
        // Scots pine: near-horizontal whorls a little sparser than the pine's, irregular lengths (a tall, ragged cone).
        Species::ScotsPine => ((0.55, 0.8), 5usize, 0.1, 0.3, 2usize),
        _ => ((0.55, 0.8), 5usize, 0.22, 0.3, 2usize),
    };
    match t.species {
        Species::Pine | Species::Spruce | Species::ScotsPine => {
            // Straight leader with gentle wobble; whorls of drooping branches, shorter toward the top.
            let segs = (h / 0.6).ceil() as usize;
            nodes.push(Node { pos: Vec3::new(0.0, -0.3, 0.0), parent: None });
            for i in 1..=segs {
                let y = h * i as f32 / segs as f32;
                let w = Vec3::new(rng.jitter(0.04), 0.0, rng.jitter(0.04));
                let parent = nodes.len() - 1;
                nodes.push(Node { pos: Vec3::new(0.0, y, 0.0) + w * y * 0.1, parent: Some(parent) });
            }
            let mut y = crown_base;
            let mut phase = rng.range(0.0, std::f32::consts::TAU);
            while y < h * 0.92 {
                let trunk_i = ((y / h) * segs as f32).round() as usize + 1;
                let trunk_i = trunk_i.min(nodes.len() - 1);
                let mut frac = (h - y) / (h - crown_base);
                // Scots pine: a tall cone, a touch fuller in the middle than a straight line.
                if t.species == Species::ScotsPine {
                    frac = frac.powf(0.85);
                }
                let count = base_count + (rng.f32() * 2.0) as usize;
                for k in 0..count {
                    let a = phase + k as f32 * std::f32::consts::TAU / count as f32 + rng.jitter(0.25);
                    let dir = Vec3::new(a.cos(), 0.0, a.sin());
                    let len = rx * frac * rng.range(1.0 - len_jit, 1.0 + len_jit * 0.4) + 0.3;
                    let start = nodes[trunk_i].pos;
                    let mut prev = trunk_i;
                    for s in 1..=3 {
                        let f = s as f32 / 3.0;
                        let pos = start
                            + dir * len * f
                            + Vec3::new(0.0, -len * droop * f * f + len * 0.08 * f, 0.0);
                        nodes.push(Node { pos, parent: Some(prev) });
                        prev = nodes.len() - 1;
                    }
                    let tip = nodes[prev].pos;
                    let rs = 0.55 + 0.45 * frac;
                    // Pads along the branch (spruce: three, overlapping into a closed cone).
                    for q in 0..pads {
                        let f = 1.0 - (q as f32 + 0.5) / pads as f32 * 0.85;
                        let at = start + (tip - start) * f;
                        extra_clusters.push((at + Vec3::Y * 0.05, rs * (0.85 + 0.15 * f), p.stretch));
                    }
                }
                y += rng.range(step.0, step.1) * scale.sqrt();
                phase += 0.7;
            }
            extra_clusters.push((Vec3::new(0.0, h - 0.5 * scale, 0.0), 0.6, 1.4));
        }
        _ => {
            let roots: Vec<usize> = if t.species == Species::Shrub {
                // Several stems fanning out from the ground.
                let n = 5 + (rng.f32() * 3.0) as usize;
                (0..n)
                    .map(|k| {
                        let a = k as f32 * std::f32::consts::TAU / n as f32 + rng.jitter(0.4);
                        nodes.push(Node {
                            pos: Vec3::new(a.cos() * 0.05, -0.1, a.sin() * 0.05),
                            parent: None,
                        });
                        nodes.len() - 1
                    })
                    .collect()
            } else {
                // Trunk to the crown base (slight wander).
                nodes.push(Node { pos: Vec3::new(0.0, -0.3, 0.0), parent: None });
                let segs = ((crown_base + 0.3) / d).ceil().max(1.0) as usize;
                let mut pos = Vec3::new(0.0, -0.3, 0.0);
                for _ in 0..segs {
                    let wander = if t.species == Species::Apple { 0.45 } else { 0.15 };
                    pos += Vec3::new(rng.jitter(wander), 1.0, rng.jitter(wander)).normalize() * d;
                    let parent = nodes.len() - 1;
                    nodes.push(Node { pos, parent: Some(parent) });
                }
                vec![nodes.len() - 1]
            };
            let _ = roots;
            // Attractors: an ellipsoid crown (shrubs: a dome from the ground; lindens: a heap, wide at the bottom and
            // narrowing to the top).
            let n = ((p.attractors as f32) * (0.4 + 0.6 * age)) as usize;
            let cy = 0.5 * (crown_base + h);
            let ry = 0.5 * (h - crown_base);
            let mut attractors = Vec::with_capacity(n);
            while attractors.len() < n {
                let v = Vec3::new(rng.jitter(1.0), rng.jitter(1.0), rng.jitter(1.0));
                if v.length_squared() > 1.0 {
                    continue;
                }
                let mut a = Vec3::new(v.x * rx, cy + v.y * ry, v.z * rx);
                if t.species == Species::Linden {
                    let up = 0.5 + 0.5 * v.y;
                    let taper = 1.35 - 1.05 * up;
                    a = Vec3::new(
                        v.x * rx * taper,
                        crown_base + (h - crown_base) * up.powf(0.85),
                        v.z * rx * taper,
                    );
                }
                if t.species == Species::Shrub {
                    a.y = a.y.abs().max(0.15);
                }
                attractors.push(a);
            }
            colonize(&mut nodes, attractors, d, (rx * 0.9).max(1.6), d * 2.2, p.up);
        }
    }

    // Lean: rotate the whole tree about its base (direction from the seed).
    let lean_az = hash01(t.seed ^ 0x1ea) * std::f32::consts::TAU;
    let lean = Quat::from_axis_angle(Vec3::new(lean_az.cos(), 0.0, lean_az.sin()), t.lean_deg.to_radians());

    // Radii: pipe model from the tips down, normalised so the base is the species trunk radius.
    let n = nodes.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, nd) in nodes.iter().enumerate() {
        if let Some(pi) = nd.parent {
            children[pi].push(i);
        }
    }
    let mut r = vec![1.0f32; n];
    for i in (0..n).rev() {
        if !children[i].is_empty() {
            let s: f32 = children[i].iter().map(|c| r[*c].powf(2.5)).sum();
            r[i] = s.powf(1.0 / 2.5);
        }
    }
    let rmax = (0..n).filter(|i| nodes[*i].parent.is_none()).map(|i| r[i]).fold(0.0f32, f32::max).max(1e-3);
    let roots_n = (0..n).filter(|i| nodes[*i].parent.is_none()).count().max(1) as f32;
    let base_r = trunk_r / roots_n.sqrt();
    for v in &mut r {
        *v = (*v / rmax * base_r).max(0.012 * scale.sqrt());
    }

    let origin = Vec3::new(t.at[0], base_y, t.at[1]);
    let world = |v: Vec3| origin + lean * v;

    // Bark mesh: a ring per node along its incoming direction; the main child continues the parent's ring, other
    // children start from a ring inside the parent (overlapping fork blend).
    let mut bark = MeshData::default();
    const SIDES: usize = 7;
    let bark_c = p.bark;
    let ring_at = |bark: &mut MeshData, c: Vec3, dir: Vec3, rad: f32, flare: f32, seed: u32| -> u32 {
        let dir = dir.normalize_or(Vec3::Y);
        let refv = if dir.x.abs() < 0.9 { Vec3::X } else { Vec3::Z };
        let t1 = dir.cross(refv).normalize();
        let t2 = dir.cross(t1);
        let start = bark.vertices.len() as u32;
        for s in 0..SIDES {
            let a = s as f32 * std::f32::consts::TAU / SIDES as f32;
            let nrm = t1 * a.cos() + t2 * a.sin();
            let buttress = 1.0 + flare * (0.75 + 0.25 * (5.0 * a + hash01(seed) * 6.0).cos());
            let pos = c + nrm * rad * buttress;
            let wp = world(pos);
            let wn = lean * nrm;
            // Bark tone: vertical streaks + per-ring noise; birch gets dark bands.
            let streak = 0.85 + 0.15 * hash01(seed ^ (s as u32 * 977));
            let mut col = [bark_c[0] * streak, bark_c[1] * streak, bark_c[2] * streak];
            if t.species == Species::Birch && hash01(seed ^ 0xb1 ^ (s as u32 / 2)) < 0.22 {
                col = [0.18, 0.17, 0.16];
            }
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
            bark.vertices.push(Vertex {
                pos: wp.to_array(),
                normal: wn.to_array(),
                color: [q(col[0]), q(col[1]), q(col[2]), 235],
                // Material 5 = bark (procedural fissures in the G-buffer, ADR-037).
                params: [200, 0, 5, 0],
            });
        }
        start
    };
    let connect = |bark: &mut MeshData, a: u32, b: u32| {
        for s in 0..SIDES as u32 {
            let s1 = (s + 1) % SIDES as u32;
            // Counter-clockwise seen from outside (the G-buffer flips back-facing normals).
            bark.indices.extend_from_slice(&[a + s, b + s1, b + s, a + s, a + s1, b + s1]);
        }
    };
    let dir_of = |i: usize| -> Vec3 {
        match nodes[i].parent {
            Some(pi) => nodes[i].pos - nodes[pi].pos,
            None => children[i].first().map_or(Vec3::Y, |c| nodes[*c].pos - nodes[i].pos),
        }
    };
    let mut ring = vec![u32::MAX; n];
    // Each connection's index range and radius: re-ordered thickest-first below (bark LOD by prefix).
    let mut spans: Vec<(f32, usize, usize)> = Vec::with_capacity(n);
    let min_r = 0.014 * scale.sqrt();
    for i in 0..n {
        if r[i] < min_r && nodes[i].parent.is_some_and(|pi| r[pi] < min_r) {
            continue;
        }
        let y = nodes[i].pos.y;
        let flare = if nodes[i].parent.is_none() || y < 0.6 * scale {
            0.9 * (1.0 - (y.max(0.0) / (0.6 * scale)).min(1.0)).powi(2)
        } else {
            0.0
        };
        let flare = if t.species == Species::Shrub { 0.0 } else { flare };
        ring[i] = ring_at(&mut bark, nodes[i].pos, dir_of(i), r[i], flare, t.seed ^ (i as u32 * 31));
        if let Some(pi) = nodes[i].parent {
            if ring[pi] == u32::MAX {
                continue;
            }
            let main = children[pi].iter().copied().max_by(|a, b| r[*a].total_cmp(&r[*b])) == Some(i);
            if main {
                let s0 = bark.indices.len();
                connect(&mut bark, ring[pi], ring[i]);
                spans.push((r[i], s0, bark.indices.len()));
            } else {
                let fork = ring_at(
                    &mut bark,
                    nodes[pi].pos,
                    dir_of(i),
                    r[i].min(r[pi]) * 1.05,
                    0.0,
                    t.seed ^ i as u32,
                );
                let s0 = bark.indices.len();
                connect(&mut bark, fork, ring[i]);
                spans.push((r[i], s0, bark.indices.len()));
            }
        }
    }

    // Bark LOD (ADR-037): triangles thickest-first, so a prefix draws the trunk and main limbs only. `bark_lod`
    // holds the index counts of the segments thicker than 12 cm and 5 cm (then everything).
    spans.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut sorted = Vec::with_capacity(bark.indices.len());
    let mut bark_lod = [0u32; 2];
    for (rad, a, b) in &spans {
        sorted.extend_from_slice(&bark.indices[*a..*b]);
        if *rad > 0.12 * scale.max(0.3) {
            bark_lod[0] = sorted.len() as u32;
        }
        if *rad > 0.05 * scale.max(0.3) {
            bark_lod[1] = sorted.len() as u32;
        }
    }
    bark.indices = sorted;
    let bark_lod =
        [bark_lod[0].max(bark_lod[1].min(SIDES as u32 * 6)), bark_lod[1], bark.indices.len() as u32];

    // Leaf clusters.
    let cr = p.cluster_r * scale.powf(0.8).max(0.3);
    let mut centres: Vec<(Vec3, f32, f32)> = Vec::new();
    if t.species == Species::Linden {
        // A heap of puffs on top of the bare trunk: stacked rings, wide at the bottom and narrowing tier by tier to a
        // single rounded top, bigger puffs low; a jittered spiral so rings don't line up.
        let tiers = 5;
        let span = h - crown_base;
        for i in 0..tiers {
            let f = i as f32 / (tiers - 1) as f32;
            let y = crown_base + span * (0.12 + 0.8 * f.powf(0.9));
            let ring = rx * 1.3 * (1.0 - f).powf(0.85);
            let rad = cr * (1.3 - 0.5 * f);
            let count = if ring < rad * 0.5 {
                1
            } else {
                ((std::f32::consts::TAU * ring) / (rad * 1.25)).round().max(3.0) as usize
            };
            let phase = rng.range(0.0, std::f32::consts::TAU);
            if count == 1 {
                centres.push((Vec3::new(rng.jitter(0.2), y, rng.jitter(0.2)), rad, p.stretch));
            }
            for k in 0..count.max(2) - if count == 1 { 2 } else { 0 } {
                let a = phase + k as f32 * std::f32::consts::TAU / count as f32 + rng.jitter(0.2);
                let r = ring * rng.range(0.85, 1.05);
                centres.push((
                    Vec3::new(a.cos() * r, y + rng.jitter(0.2 * rad), a.sin() * r),
                    rad * rng.range(0.85, 1.1),
                    p.stretch,
                ));
            }
            // Fill the inside of each tier so the heap reads solid from above.
            if ring > rad * 1.5 {
                centres.push((Vec3::new(rng.jitter(0.3), y + rad * 0.3, rng.jitter(0.3)), rad, p.stretch));
            }
        }
    } else if t.species.is_conifer() {
        for (c, rs, st) in extra_clusters {
            centres.push((c, cr * rs, st));
        }
    } else {
        // Candidate twig nodes (thin, in the crown), visited in a seeded order; accept when far from accepted ones.
        let mut cand: Vec<usize> = (0..n)
            .filter(|i| {
                (children[*i].is_empty()
                    || children[*i].len() <= 1 && r[*i] < (base_r * 0.35).max(min_r * 1.5))
                    && nodes[*i].pos.y > (crown_base * 0.75).max(h * 0.2)
            })
            .collect();
        for k in (1..cand.len()).rev() {
            let j = (rng.next_u32() as usize) % (k + 1);
            cand.swap(k, j);
        }
        // Tips first (they define the silhouette).
        cand.sort_by_key(|i| !children[*i].is_empty());
        let spacing = cr * 0.95;
        for i in cand {
            let c = nodes[i].pos;
            if centres.iter().all(|(o, _, _)| o.distance(c) > spacing) {
                // Pile: big clusters at the bottom of the heap, smaller toward the top.
                let heap = if t.species == Species::Linden {
                    1.25 - 0.55 * ((c.y - crown_base) / (h - crown_base)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                centres.push((c, cr * heap * rng.range(0.8, 1.2), p.stretch));
            }
        }
    }
    let health = t.health.clamp(0.0, 1.0);
    let mut clusters = Vec::with_capacity(centres.len());
    for (k, (c, rad, st)) in centres.into_iter().enumerate() {
        let seed = gouache_math::hash_u32(t.seed.wrapping_mul(0x9e37_79b9) ^ k as u32);
        if hash01(seed ^ 0x4ea1) > 0.3 + 0.7 * health {
            continue;
        }
        let w = world(c);
        clusters.push(LeafCluster {
            center: w.to_array(),
            radius: rad,
            stretch: st,
            base_y,
            species: t.species.index(),
            seed,
        });
    }
    // Litter (ADR-037, patchy since ADR-043): drifts where the floor patches are, a sprinkle elsewhere, thinning
    // toward the crown's rim and gathering in small clumps; on the actual ground.
    let lr = crown_radius(t) * 1.05;
    let count = ((std::f32::consts::PI * lr * lr) * 16.0 * health).min(2200.0) as usize;
    let mut litter = Vec::with_capacity(count);
    let lean_off = lean * Vec3::new(0.0, h * 0.5, 0.0) - Vec3::new(0.0, h * 0.5, 0.0);
    let mut tries = 0;
    while litter.len() < count && tries < count * 4 {
        tries += 1;
        let a = rng.range(0.0, std::f32::consts::TAU);
        let r = rng.f32().sqrt() * lr;
        let (mut x, mut z) = (t.at[0] + lean_off.x + a.cos() * r, t.at[1] + lean_off.z + a.sin() * r);
        let keep = (0.12 + 0.88 * floor_patch(x, z)) * (1.0 - 0.6 * (r / lr).powi(2));
        if rng.f32() >= keep {
            continue;
        }
        // Clumps: a few leaves land together.
        let clump = 1 + (rng.f32() * 3.0) as usize;
        for _ in 0..clump {
            // Resting on the short grass of the leafy patches.
            let lift = 0.025 + 0.05 * floor_patch(x, z) * rng.f32();
            litter.push(LitterLeaf { pos: [x, ground(x, z) + lift, z], species: t.species.index() });
            x += rng.jitter(0.12);
            z += rng.jitter(0.12);
        }
    }
    litter.truncate(count);
    // Merged crown mass: the clusters' bounding ellipsoid (centre = box centre, radii include the cluster radii).
    let mut mass =
        TreeMass { base_y, species: t.species.index(), seed: t.seed ^ 0x3a55, ..TreeMass::default() };
    if !clusters.is_empty() {
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for c in &clusters {
            let r = Vec3::new(c.radius, c.radius * c.stretch, c.radius);
            lo = lo.min(Vec3::from(c.center) - r);
            hi = hi.max(Vec3::from(c.center) + r);
        }
        let ctr = (lo + hi) * 0.5;
        mass.center = ctr.to_array();
        mass.rx = 0.5 * (hi.x - lo.x).max(hi.z - lo.z);
        mass.ry = 0.5 * (hi.y - lo.y);
    }
    TreeModel {
        bark,
        clusters,
        trunk_radius: trunk_r,
        height: h,
        base: origin.to_array(),
        litter,
        bark_lod,
        mass,
    }
}

/// A coarse sphere mesh per cluster (GI volume proxy: canopies occlude and bounce light), leaf-green albedo.
pub fn cluster_proxies(clusters: &[LeafCluster]) -> MeshData {
    let mut m = MeshData::default();
    const RINGS: usize = 4;
    const SEGS: usize = 6;
    for c in clusters {
        let start = m.vertices.len() as u32;
        let ctr = Vec3::from(c.center);
        for i in 0..=RINGS {
            let th = std::f32::consts::PI * i as f32 / RINGS as f32;
            for j in 0..SEGS {
                let ph = std::f32::consts::TAU * j as f32 / SEGS as f32;
                let n = Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin());
                let pos = ctr + Vec3::new(n.x, n.y * c.stretch, n.z) * c.radius * 0.75;
                m.vertices.push(Vertex {
                    pos: pos.to_array(),
                    normal: n.to_array(),
                    color: [70, 100, 40, 255],
                    params: [230, 180, 0, 0],
                });
            }
        }
        for i in 0..RINGS as u32 {
            for j in 0..SEGS as u32 {
                let j1 = (j + 1) % SEGS as u32;
                let a = start + i * SEGS as u32;
                let b = a + SEGS as u32;
                m.indices.extend_from_slice(&[a + j, b + j, b + j1, a + j, b + j1, a + j1]);
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_species_grows_a_valid_deterministic_tree() {
        for s in Species::ALL {
            let t = TreeIntent { species: s, at: [3.0, -2.0], seed: 7, ..TreeIntent::default() };
            let a = grow_tree(&t, &|_, _| 1.0);
            let b = grow_tree(&t, &|_, _| 1.0);
            a.bark.validate().expect("valid bark");
            assert!(!a.bark.indices.is_empty(), "{s:?} has bark");
            assert!(a.clusters.len() >= 4, "{s:?} has {} clusters", a.clusters.len());
            assert_eq!(a.bark.content_hash(), b.bark.content_hash(), "{s:?} deterministic");
            assert_eq!(a.clusters, b.clusters);
            for c in &a.clusters {
                assert!(c.center[1] > 1.0 - 0.5 && c.center[1] < 1.0 + a.height * 1.3, "{s:?} {c:?}");
            }
        }
    }

    #[test]
    fn linden_and_scots_pine_keep_a_bare_trunk() {
        for species in [Species::Linden, Species::ScotsPine] {
            let t = TreeIntent { species, seed: 3, ..TreeIntent::default() };
            let m = grow_tree(&t, &|_, _| 0.0);
            let lowest =
                m.clusters.iter().map(|c| c.center[1] - c.radius * c.stretch).fold(f32::MAX, f32::min);
            assert!(lowest > 3.5, "{species:?}: no leaves for the first metres, lowest at {lowest} m");
        }
        let old: TreeIntent = serde_json::from_str(r#"{"species": "pile"}"#).expect("old name loads");
        assert_eq!(old.species, Species::Linden);
    }

    #[test]
    #[ignore]
    fn print_tree_sizes() {
        for sp in Species::ALL {
            let m = grow_tree(&TreeIntent { species: sp, seed: 5, ..TreeIntent::default() }, &|_, _| 0.0);
            println!(
                "{sp:?}: bark tris {} clusters {} litter {}",
                m.bark.indices.len() / 3,
                m.clusters.len(),
                m.litter.len()
            );
        }
    }

    #[test]
    fn age_and_health_shrink_and_thin() {
        let full = grow_tree(&TreeIntent::default(), &|_, _| 0.0);
        let young = grow_tree(&TreeIntent { age: 0.3, ..TreeIntent::default() }, &|_, _| 0.0);
        let sick = grow_tree(&TreeIntent { health: 0.2, ..TreeIntent::default() }, &|_, _| 0.0);
        assert!(young.height < full.height * 0.7);
        assert!(sick.clusters.len() < full.clusters.len());
    }
}
