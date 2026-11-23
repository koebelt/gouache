//! Boulders (ADR-089): procedural rock meshes with real relief.
//!
//! One generator serves two uses:
//! - **placed rocks** (`RockIntent`, the editor's rock tool): a single rock standing on the ground, moved, resized and
//!   turned like a tree;
//! - **cliff boulders**: on ground too steep for the rock drape (ADR-015) to carry relief — its grid is laid in x/z, so
//!   on an 80° face one grid step spans half a metre of height and every rock edge blurs into a pillow — chunky
//!   boulders are stacked over the face, sunk into it and overlapping, so the cliff reads as a mass of big rocks
//!   with true ledges and crevices. The drape stays underneath as the base mass (the ground never shows).
//!
//! Shape: a rounded convex block (a smooth maximum of jittered planes: a few big facets with chamfered edges), dinged
//! by noise and fracture creases, with chips bitten out of it. The mesh is an icosphere whose vertices are pushed onto
//! that distance field; normals and ambient occlusion come from the field itself, so facets stay crisp at a modest
//! vertex count.

use glam::{Mat3, Vec3};
use gouache_math::mesh::{MeshData, Vertex, unorm8};
use gouache_math::{Pcg32, hash_u32, hash3};
use serde::{Deserialize, Serialize};

use crate::Heightfield;
use crate::rocks::RockSpec;

/// One rock placed by hand (scene intent; meshed deterministically at build time).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RockIntent {
    /// Position (world x, z); the rock sits on the terrain there.
    pub at: [f32; 2],
    /// Size (m): the rock's longest horizontal extent.
    pub size: f32,
    /// Height as a fraction of the size (flat slab 0.3 .. tall block 1.2).
    pub height: f32,
    /// Turn about the vertical (degrees).
    pub yaw_deg: f32,
    /// Shape seed.
    pub seed: u32,
}

impl Default for RockIntent {
    fn default() -> Self {
        Self { at: [0.0; 2], size: 2.5, height: 0.65, yaw_deg: 0.0, seed: 1 }
    }
}

/// Automatic boulders on steep rock (part of the rock mask spec: placement, not look).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoulderSpec {
    /// Boulders on cliffs at all.
    pub enabled: bool,
    /// Slope (degrees) where boulders start to appear, and where every site gets one.
    pub slope_deg: [f32; 2],
    /// Boulder size range (m, across the face).
    pub size: [f32; 2],
    /// How far a boulder stands out of the terrain (m), min..max.
    pub protrude: [f32; 2],
    /// Site lattice (m): across the face, up the face. One boulder per lattice cell the surface crosses.
    pub cell: [f32; 2],
    /// Seed.
    pub seed: u32,
}

impl Default for BoulderSpec {
    fn default() -> Self {
        Self {
            // Off by default (ADR-089 am. 4: the user prefers the drape's rocks with more relief).
            enabled: false,
            slope_deg: [50.0, 60.0],
            size: [8.0, 14.0],
            protrude: [0.25, 1.0],
            cell: [6.0, 5.2],
            seed: 7,
        }
    }
}

/// Colour inputs (the look's rock colour, so boulders and the drape match).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoulderLook {
    /// Base sRGB colour.
    pub color: [f32; 3],
    /// Per-rock colour jitter (fraction).
    pub jitter: f32,
    /// Dust sRGB on upward faces, and its amount.
    pub dust: [f32; 3],
    /// Dust amount on fully upward faces.
    pub dust_amount: f32,
}

impl Default for BoulderLook {
    fn default() -> Self {
        Self { color: [0.6, 0.62, 0.55], jitter: 0.14, dust: [0.82, 0.74, 0.55], dust_amount: 0.1 }
    }
}

/// One boulder in the world: an affine frame (columns = the unit shape's x, y, z axes, scaled) and a centre.
#[derive(Clone, Debug, PartialEq)]
pub struct Boulder {
    /// Centre of the unit shape (m).
    pub center: Vec3,
    /// Unit shape → world (rotation × scale). Its y column points out of the ground.
    pub frame: Mat3,
    /// Shape seed.
    pub seed: u32,
    /// No part rises above this height (m): cliff boulders on a plateau's rim end flush under its top surface.
    pub cap: f32,
    /// Where the boulder sits on the ground (its site).
    pub anchor: Vec3,
    /// Its cell (ADR-089 am. 2): half-spaces (outward normal, offset) the boulder never crosses — the bisectors with
    /// its neighbours, pulled back by half a joint. Cliff boulders tile the face side by side instead of piling up.
    /// The flag marks the joints where this boulder is the prouder one: it reaches past the bisector and rounds its
    /// rim over its neighbour; the other side is cut sharp and tucked under it (am. 3).
    pub clip: Vec<(Vec3, f32, bool)>,
    /// How far it stands out of the face (m): the prouder of two neighbours rests over the other.
    pub proud: f32,
}

/// Icosphere subdivision for placed rocks and cliff boulders (2562 vertices: cell clipping needs the density).
pub const PLACED_LEVEL: u32 = 4;
/// See [`PLACED_LEVEL`].
pub const CLIFF_LEVEL: u32 = 4;
/// Joint width between neighbouring cliff boulders (m).
/// How far the prouder of two neighbouring cliff boulders reaches past their bisector, over the other (m).
const BOULDER_OVERLAP: f32 = 0.3;
/// Rounding of a cliff boulder's rim where its cell cuts it (m): the face rolls over into the joint over this width
/// (wider than the mesh spacing, else the roll lands unevenly and the edge zigzags) ...
const BOULDER_RIM: f32 = 0.7;
/// ... dropping this far at the joint (an elliptical roll).
const BOULDER_RIM_DROP: f32 = 0.25;
/// Distinct shapes shared by the cliff boulders.
const CLIFF_SHAPES: u32 = 32;

/// Bottom of the unit shape (its flat underside).
const BOTTOM: f32 = -0.55;

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b + (a - b) * h - k * h * (1.0 - h)
}

fn smax(a: f32, b: f32, k: f32) -> f32 {
    -smin(-a, -b, k)
}

/// Smooth 3D value noise in [-1, 1].
fn vnoise3(p: Vec3, salt: i32) -> f32 {
    let i = p.floor();
    let f = p - i;
    let u = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (x, y, z) = (i.x as i32, i.y as i32, i.z as i32);
    let h = |dx: i32, dy: i32, dz: i32| {
        (hash3(x + dx, y + dy, (z + dz) ^ salt.wrapping_mul(0x2c1b_3c6d)) >> 8) as f32 / 16_777_216.0
    };
    let x00 = h(0, 0, 0) + (h(1, 0, 0) - h(0, 0, 0)) * u.x;
    let x10 = h(0, 1, 0) + (h(1, 1, 0) - h(0, 1, 0)) * u.x;
    let x01 = h(0, 0, 1) + (h(1, 0, 1) - h(0, 0, 1)) * u.x;
    let x11 = h(0, 1, 1) + (h(1, 1, 1) - h(0, 1, 1)) * u.x;
    let y0 = x00 + (x10 - x00) * u.y;
    let y1 = x01 + (x11 - x01) * u.y;
    (y0 + (y1 - y0) * u.z) * 2.0 - 1.0
}

/// The distance field of one boulder shape (unit space, roughly inside [-1, 1]³, flat underside at `BOTTOM`).
struct Shape {
    planes: Vec<(Vec3, f32)>,
    chips: Vec<(Vec3, f32)>,
    /// Edge rounding.
    k: f32,
    salt: i32,
    dings: f32,
}

impl Shape {
    fn new(seed: u32) -> Self {
        let mut r = Pcg32::new(u64::from(seed), 0xb01d);
        let mut planes = Vec::with_capacity(16);
        // A block: six faces with jittered normals and offsets (no two rocks share proportions or squareness).
        for (axis, lo, hi) in [
            (Vec3::X, 0.78, 1.0),
            (Vec3::NEG_X, 0.78, 1.0),
            (Vec3::Z, 0.72, 1.0),
            (Vec3::NEG_Z, 0.72, 1.0),
            (Vec3::Y, 0.8, 1.0),
        ] {
            let n = (axis + Vec3::new(r.jitter(0.22), r.jitter(0.22), r.jitter(0.22))).normalize();
            planes.push((n, r.range(lo, hi)));
        }
        planes.push((Vec3::NEG_Y, -BOTTOM));
        // Big facets cutting the upper corners and edges: the chunky, broken look of a real block.
        let cuts = 6 + (r.next_u32() % 5) as usize;
        for _ in 0..cuts {
            let mut d;
            loop {
                d = Vec3::new(r.jitter(1.0), r.range(-0.2, 1.0), r.jitter(1.0));
                let l = d.length();
                if l > 0.2 && l <= 1.0 {
                    break;
                }
            }
            let n = d.normalize();
            planes.push((n, r.range(0.55, 0.85)));
        }
        // Chips bitten out of edges and corners.
        let mut chips = Vec::new();
        for _ in 0..(2 + r.next_u32() % 4) {
            let d = Vec3::new(r.jitter(1.0), r.range(0.0, 1.0), r.jitter(1.0)).normalize_or(Vec3::Y);
            chips.push((d * r.range(0.95, 1.15), r.range(0.12, 0.28)));
        }
        Self { planes, chips, k: r.range(0.018, 0.035), salt: (hash_u32(seed) & 0x7fff) as i32, dings: 1.0 }
    }

    fn sdf(&self, p: Vec3) -> f32 {
        let mut d = f32::MIN;
        for (n, o) in &self.planes {
            let v = p.dot(*n) - o;
            d = if d == f32::MIN { v } else { smax(d, v, self.k) };
        }
        // No spikes where many cuts miss a corner.
        d = smax(d, p.length() - 1.4, 0.1);
        for (c, r) in &self.chips {
            d = smax(d, r - (p - *c).length(), 0.05);
        }
        // Dings: dents and bumps at two scales plus sharp fracture creases.
        let s = self.salt;
        let dent = 0.012 * vnoise3(p * 3.3, s) + 0.006 * vnoise3(p * 7.9, s + 1);
        let crease = (1.0 - vnoise3(p * 1.9 + Vec3::splat(4.1), s + 2).abs()).powi(10);
        d + self.dings * (dent + 0.018 * crease)
    }

    fn gradient(&self, p: Vec3) -> Vec3 {
        let e = 0.004;
        Vec3::new(
            self.sdf(p + Vec3::X * e) - self.sdf(p - Vec3::X * e),
            self.sdf(p + Vec3::Y * e) - self.sdf(p - Vec3::Y * e),
            self.sdf(p + Vec3::Z * e) - self.sdf(p - Vec3::Z * e),
        )
    }
}

/// Unit icosphere (directions + CCW outward triangles), subdivided `level` times.
fn icosphere(level: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let t = (1.0 + 5f32.sqrt()) * 0.5;
    let mut v: Vec<Vec3> = [
        (-1.0, t, 0.0),
        (1.0, t, 0.0),
        (-1.0, -t, 0.0),
        (1.0, -t, 0.0),
        (0.0, -1.0, t),
        (0.0, 1.0, t),
        (0.0, -1.0, -t),
        (0.0, 1.0, -t),
        (t, 0.0, -1.0),
        (t, 0.0, 1.0),
        (-t, 0.0, -1.0),
        (-t, 0.0, 1.0),
    ]
    .iter()
    .map(|&(x, y, z)| Vec3::new(x, y, z).normalize())
    .collect();
    let mut f: Vec<[u32; 3]> = vec![
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    for _ in 0..level {
        let mut mid = std::collections::BTreeMap::new();
        let mut nf = Vec::with_capacity(f.len() * 4);
        let mut m = |a: u32, b: u32, v: &mut Vec<Vec3>| -> u32 {
            *mid.entry((a.min(b), a.max(b))).or_insert_with(|| {
                v.push(((v[a as usize] + v[b as usize]) * 0.5).normalize());
                v.len() as u32 - 1
            })
        };
        for [a, b, c] in f {
            let ab = m(a, b, &mut v);
            let bc = m(b, c, &mut v);
            let ca = m(c, a, &mut v);
            nf.extend_from_slice(&[[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
        }
        f = nf;
    }
    for t in &mut f {
        let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
        if (b - a).cross(c - a).dot(a + b + c) < 0.0 {
            t.swap(1, 2);
        }
    }
    (v, f)
}

/// The unit boulder of `seed`: surface points, field gradients (unit space) and ambient occlusion per icosphere vertex.
/// Shapes are cached by callers that re-place the same rock often (the editor's rock gizmo): meshing a shape costs a
/// few milliseconds, placing it is cheap.
#[derive(Clone, Debug)]
pub struct UnitRock {
    pos: Vec<Vec3>,
    grad: Vec<Vec3>,
    ao: Vec<f32>,
    tris: Vec<[u32; 3]>,
}

/// The unit shape of `seed` meshed at icosphere `level`.
pub fn unit_rock(seed: u32, level: u32) -> UnitRock {
    let shape = Shape::new(seed);
    let (dirs, tris) = icosphere(level);
    let mut pos = Vec::with_capacity(dirs.len());
    let mut grad = Vec::with_capacity(dirs.len());
    let mut ao = Vec::with_capacity(dirs.len());
    for d in &dirs {
        // The surface along this direction (the shape is star-shaped about the origin): bisection.
        let (mut lo, mut hi) = (0.0f32, 1.6f32);
        for _ in 0..15 {
            let m = 0.5 * (lo + hi);
            if shape.sdf(*d * m) < 0.0 {
                lo = m;
            } else {
                hi = m;
            }
        }
        let p = *d * (0.5 * (lo + hi));
        let g = shape.gradient(p);
        let n = g.normalize_or(*d);
        // Field ambient occlusion: how much of the shape lies close above the surface (creases, chips, the inside of
        // a broken corner).
        let mut occ = 0.0;
        for (k, h) in [0.06f32, 0.14, 0.26].iter().enumerate() {
            occ += (h - shape.sdf(p + n * *h)).max(0.0) / (1 << k) as f32;
        }
        pos.push(p);
        grad.push(g);
        ao.push((1.0 - 1.6 * occ).clamp(0.6, 1.0));
    }
    UnitRock { pos, grad, ao, tris }
}

/// Mesh one boulder into `out` (world space, the engine vertex layout used by the rock G-buffer pipeline).
pub fn mesh_boulder(b: &Boulder, look: &BoulderLook, level: u32, out: &mut MeshData) {
    place_unit_rock(&unit_rock(b.seed, level), b, look, out);
}

/// Place an already meshed unit shape as boulder `b` (its seed only picks the colour here).
pub fn place_unit_rock(u: &UnitRock, b: &Boulder, look: &BoulderLook, out: &mut MeshData) {
    // Normals transform by the inverse transpose of the frame.
    let nm = b.frame.inverse().transpose();
    let h = hash_u32(b.seed ^ 0x51ed_270b);
    let j1 = (h >> 8) as f32 / 16_777_216.0 - 0.5;
    let j2 = (hash_u32(h) >> 8) as f32 / 16_777_216.0 - 0.5;
    let base = Vec3::from(look.color) * (1.0 + j1 * 2.0 * look.jitter)
        + Vec3::new(j2 * 0.6, j2 * 0.5, j2 * 0.2) * look.jitter;
    let v0 = out.vertices.len() as u32;
    for i in 0..u.pos.len() {
        let mut p = b.center + b.frame * u.pos[i];
        let mut n = (nm * u.grad[i]).normalize_or(Vec3::Y);
        if p.y > b.cap {
            p.y = b.cap;
            n = Vec3::Y;
        }
        let dust = smooth(0.75, 0.97, n.y) * look.dust_amount;
        let c = base.lerp(Vec3::from(look.dust), dust).clamp(Vec3::splat(0.02), Vec3::splat(0.98));
        out.vertices.push(Vertex {
            pos: p.to_array(),
            normal: n.to_array(),
            color: [unorm8(c.x), unorm8(c.y), unorm8(c.z), unorm8(u.ao[i])],
            params: [0, 0, 0, 255],
        });
    }
    // Clip to the cell (ADR-089 am. 2): triangles are cut by the bisectors with the neighbours (Sutherland-Hodgman),
    // so a joint is a straight cut between two rocks. Pulling vertices onto the bisector instead zigzagged along every
    // joint. The cut side stays open: it faces the neighbour across a few centimetres of joint.
    let side = |v: &Vertex, (cn, cd, _): &(Vec3, f32, bool)| Vec3::from(v.pos).dot(*cn) - cd;
    let planes: Vec<(Vec3, f32, bool)> = b
        .clip
        .iter()
        .copied()
        .filter(|pl| out.vertices[v0 as usize..].iter().any(|v| side(v, pl) > 0.0))
        .collect();
    // Cut edges (two points on a bisector, its normal): each gets a side wall back into the cliff, so a rock standing
    // prouder than its neighbour shows a stone edge, not a paper-thin plate.
    let mut walls: Vec<(Vertex, Vertex, Vec3)> = Vec::new();
    // Rounded rims (reference: rocks meet flush; the only dark seam is the shadow a prouder rock's rounded edge casts
    // on its neighbour): near a bisector the surface drops along the boulder's out axis on a quarter circle and its
    // normal turns toward the joint. Vertices past the bisector take the full drop, so the cut lands on the rounded
    // edge.
    if !planes.is_empty() {
        let out_axis = (b.frame * Vec3::Y).normalize_or(Vec3::Y);
        for v in &mut out.vertices[v0 as usize..] {
            let (mut t, mut dir) = (0.0f32, Vec3::ZERO);
            for pl in planes.iter().filter(|pl| pl.2) {
                let k = (1.0 + side(v, pl) / BOULDER_RIM).clamp(0.0, 1.0);
                if k > t {
                    t = k;
                    dir = pl.0;
                }
            }
            if t <= 0.0 {
                continue;
            }
            let c = (1.0 - t * t).max(0.0).sqrt();
            let p = Vec3::from(v.pos) - out_axis * (BOULDER_RIM_DROP * (1.0 - c));
            let n =
                (Vec3::from(v.normal) * (c / BOULDER_RIM_DROP) + dir * (t / BOULDER_RIM)).normalize_or(dir);
            v.pos = p.to_array();
            v.normal = n.to_array();
        }
    }
    for t in &u.tris {
        let tri = [v0 + t[0], v0 + t[1], v0 + t[2]];
        let vs = tri.map(|i| out.vertices[i as usize]);
        let cut: Vec<&(Vec3, f32, bool)> =
            planes.iter().filter(|pl| vs.iter().any(|v| side(v, pl) > 0.0)).collect();
        if cut.is_empty() {
            out.indices.extend_from_slice(&tri);
            continue;
        }
        let mut poly: Vec<Vertex> = vs.to_vec();
        for pl in cut {
            let mut next = Vec::with_capacity(poly.len() + 1);
            let mut seg = Vec::with_capacity(2);
            for k in 0..poly.len() {
                let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
                let (da, db) = (side(&a, pl), side(&b, pl));
                if da <= 0.0 {
                    next.push(a);
                }
                if (da <= 0.0) != (db <= 0.0) {
                    let v = lerp_vertex(&a, &b, da / (da - db));
                    seg.push(v);
                    next.push(v);
                }
            }
            if let [a, b] = seg[..] {
                walls.push((a, b, pl.0));
            }
            poly = next;
            if poly.len() < 3 {
                break;
            }
        }
        if poly.len() < 3 {
            continue;
        }
        let f = out.vertices.len() as u32;
        out.vertices.extend_from_slice(&poly);
        for k in 1..poly.len() as u32 - 1 {
            out.indices.extend_from_slice(&[f, f + k, f + k + 1]);
        }
    }
    // Walls run along the boulder's own depth axis (into the face), as deep as the boulder is thick.
    let back = -(b.frame * Vec3::Y);
    for (a, bv, cn) in walls {
        // Only the part of a cut that faces out of the cliff (cuts on the boulder's underside are inside the hill).
        let (pa, pb) = (Vec3::from(a.pos), Vec3::from(bv.pos));
        if (pa - b.anchor).dot(-back) < -0.05 && (pb - b.anchor).dot(-back) < -0.05 {
            continue;
        }
        let wall = |v: &Vertex, deep: bool| {
            let mut w = *v;
            // Lit like any face: the joint's darkness comes from shadows and screen-space AO only.
            if deep {
                w.pos = (Vec3::from(v.pos) + back).to_array();
            }
            w.normal = cn.to_array();
            w
        };
        let mut q = vec![wall(&a, false), wall(&bv, false), wall(&bv, true), wall(&a, true)];
        let face =
            (Vec3::from(q[1].pos) - Vec3::from(q[0].pos)).cross(Vec3::from(q[3].pos) - Vec3::from(q[0].pos));
        if face.dot(cn) < 0.0 {
            q.reverse();
        }
        // The wall stays inside the cell too: cut by the other bisectors (else its ends stick out as dark spikes
        // across the neighbouring rocks).
        for pl in planes.iter().filter(|pl| pl.0.dot(cn) < 0.999) {
            q = clip_poly(&q, |v| side(v, pl));
            if q.len() < 3 {
                break;
            }
        }
        if q.len() < 3 {
            continue;
        }
        let f = out.vertices.len() as u32;
        out.vertices.extend_from_slice(&q);
        for k in 1..q.len() as u32 - 1 {
            out.indices.extend_from_slice(&[f, f + k, f + k + 1]);
        }
    }
}

/// Sutherland-Hodgman: the part of convex polygon `poly` where `side(v) <= 0`.
fn clip_poly(poly: &[Vertex], side: impl Fn(&Vertex) -> f32) -> Vec<Vertex> {
    let mut next = Vec::with_capacity(poly.len() + 1);
    for k in 0..poly.len() {
        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
        let (da, db) = (side(&a), side(&b));
        if da <= 0.0 {
            next.push(a);
        }
        if (da <= 0.0) != (db <= 0.0) {
            next.push(lerp_vertex(&a, &b, da / (da - db)));
        }
    }
    next
}

fn lerp_vertex(a: &Vertex, b: &Vertex, t: f32) -> Vertex {
    let l = |x: f32, y: f32| x + (y - x) * t;
    let pos = [l(a.pos[0], b.pos[0]), l(a.pos[1], b.pos[1]), l(a.pos[2], b.pos[2])];
    let n = Vec3::new(l(a.normal[0], b.normal[0]), l(a.normal[1], b.normal[1]), l(a.normal[2], b.normal[2]))
        .normalize_or(Vec3::Y);
    let c = |i: usize| {
        (f32::from(a.color[i]) + (f32::from(b.color[i]) - f32::from(a.color[i])) * t).round() as u8
    };
    Vertex { pos, normal: n.to_array(), color: [c(0), c(1), c(2), c(3)], params: a.params }
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Turn the unit y axis onto `up`, then about it by `yaw` (radians).
fn frame_on(up: Vec3, yaw: f32, scale: Vec3) -> Mat3 {
    let up = up.normalize_or(Vec3::Y);
    let side = if up.y.abs() > 0.99 { Vec3::X } else { Vec3::Y.cross(up).normalize() };
    let fwd = side.cross(up);
    let (s, c) = yaw.sin_cos();
    let x = side * c + fwd * s;
    let z = x.cross(up);
    Mat3::from_cols(x * scale.x, up * scale.y, z * scale.z)
}

/// The placed rock of `r` on the ground `ground(x, z)`: stands on its lowest footprint point, sunk a little so it
/// never floats, leaning a third of the way with the slope.
pub fn placed_boulder(r: &RockIntent, ground: &dyn Fn(f32, f32) -> f32) -> Boulder {
    let mut rng = Pcg32::new(u64::from(r.seed), 0x0ac);
    let half = r.size.max(0.1) * 0.5;
    // Unit height 1.5 (underside -0.55 to top ~0.95), a quarter of it sunk: the visible height is size × height.
    let scale = Vec3::new(half, r.size * r.height.clamp(0.15, 2.0) / 1.25, half * rng.range(0.7, 0.95));
    let (x, z) = (r.at[0], r.at[1]);
    let e = (half * 0.6).max(0.25);
    let (hx0, hx1, hz0, hz1) = (ground(x - e, z), ground(x + e, z), ground(x, z - e), ground(x, z + e));
    let low = hx0.min(hx1).min(hz0).min(hz1).min(ground(x, z));
    let n = Vec3::new(hx0 - hx1, 2.0 * e, hz0 - hz1).normalize();
    let up = Vec3::Y.lerp(n, 0.35).normalize();
    let frame = frame_on(up, r.yaw_deg.to_radians(), scale);
    let center = Vec3::new(x, low, z) - frame * Vec3::new(0.0, BOTTOM, 0.0) - up * (0.25 * scale.y);
    Boulder { center, frame, seed: r.seed, cap: f32::INFINITY, anchor: center, clip: Vec::new(), proud: 0.0 }
}

/// Mesh every placed rock.
pub fn placed_rocks_mesh(
    rocks: &[RockIntent],
    ground: &dyn Fn(f32, f32) -> f32,
    look: &BoulderLook,
) -> MeshData {
    let mut m = MeshData::default();
    for r in rocks {
        mesh_boulder(&placed_boulder(r, ground), look, PLACED_LEVEL, &mut m);
    }
    m
}

/// Rough horizontal footprint radius of a placed rock (m; picking and the editor ring).
pub fn rock_radius(r: &RockIntent) -> f32 {
    r.size.max(0.1) * 0.5
}

impl Heightfield {
    fn grad_at(&self, x: f32, z: f32) -> (f32, f32) {
        let e = self.cell;
        (
            (self.sample(x + e, z) - self.sample(x - e, z)) / (2.0 * e),
            (self.sample(x, z + e) - self.sample(x, z - e)) / (2.0 * e),
        )
    }

    /// Boulders over the steep rock inside `rect` (x0, z0, x1, z1). Sites are one per cell of a world lattice (wide
    /// across the face, shorter up it) that the terrain surface passes through: each lattice point is projected onto
    /// the surface and kept only if it lands in its own cell, so a tall cliff gets boulders stacked all the way up,
    /// independent of how the heightfield samples it. Deterministic and local: a lattice cell's boulder depends only
    /// on the terrain near it.
    pub fn cliff_boulders(&self, spec: &RockSpec, rect: [f32; 4]) -> Vec<Boulder> {
        let b = &spec.boulders;
        let mut out = Vec::new();
        if !spec.enabled || !b.enabled {
            return out;
        }
        let (cw, ch) = (b.cell[0].max(0.5), b.cell[1].max(0.5));
        let gx0 = (rect[0] / cw).floor() as i32;
        let gx1 = (rect[2] / cw).ceil() as i32;
        let gz0 = (rect[1] / cw).floor() as i32;
        let gz1 = (rect[3] / cw).ceil() as i32;
        for gz in gz0..gz1 {
            for gx in gx0..gx1 {
                // Height span of this column (the cells the surface can cross).
                let (mut lo, mut hi) = (f32::MAX, f32::MIN);
                let mut steep = false;
                for k in 0..=4 {
                    for l in 0..=4 {
                        let x = (gx as f32 + k as f32 * 0.25) * cw;
                        let z = (gz as f32 + l as f32 * 0.25) * cw;
                        let y = self.sample(x, z);
                        lo = lo.min(y);
                        hi = hi.max(y);
                        steep |= self.slope_deg_at(x, z) > b.slope_deg[0] - 5.0;
                    }
                }
                if !steep {
                    continue;
                }
                for gy in ((lo / ch).floor() as i32 - 1)..=((hi / ch).ceil() as i32) {
                    if let Some(bo) = self.cliff_site(spec, [gx, gy, gz], [cw, ch]) {
                        out.push(bo);
                    }
                }
            }
        }
        // Each boulder keeps to its Voronoi cell among the sites: neighbours meet along a joint instead of one
        // lying on top of the other (an organic tiling of the face, like the drape's rocks).
        let reach = 1.9 * cw.max(ch);
        let anchors: Vec<Vec3> = out.iter().map(|b| b.anchor).collect();
        let prouds: Vec<f32> = out.iter().map(|b| b.proud).collect();
        for (i, bo) in out.iter_mut().enumerate() {
            for (j, a) in anchors.iter().enumerate() {
                let d = *a - anchors[i];
                let l = d.length();
                if j == i || l > reach || l < 1e-3 {
                    continue;
                }
                let n = d / l;
                // The prouder rock (ties: the lower index) reaches past the bisector and rounds over its neighbour.
                let over = prouds[i] > prouds[j] || (prouds[i] == prouds[j] && i < j);
                let shift = if over { BOULDER_OVERLAP } else { 0.0 };
                bo.clip.push((n, n.dot(anchors[i] + d * 0.5) + shift, over));
            }
        }
        out
    }

    fn cliff_site(&self, spec: &RockSpec, g: [i32; 3], cell: [f32; 2]) -> Option<Boulder> {
        let b = &spec.boulders;
        let h = hash3(g[0], g[1], g[2] ^ (b.seed as i32).wrapping_mul(0x632b_e5ab));
        let mut r = Pcg32::new(u64::from(h), 0xc1f);
        let s0 = Vec3::new(
            (g[0] as f32 + r.range(0.15, 0.85)) * cell[0],
            (g[1] as f32 + r.range(0.15, 0.85)) * cell[1],
            (g[2] as f32 + r.range(0.15, 0.85)) * cell[0],
        );
        // Nearest point of the surface y = h(x, z): Newton steps on f = y - h along its gradient.
        let mut p = s0;
        for _ in 0..6 {
            let (hx, hz) = self.grad_at(p.x, p.z);
            let gr = Vec3::new(-hx, 1.0, -hz);
            let f = p.y - self.sample(p.x, p.z);
            p -= gr * (f / gr.length_squared());
        }
        p.y = self.sample(p.x, p.z);
        let own = |v: f32, c: f32, gi: i32| (v / c).floor() as i32 == gi;
        if !(own(p.x, cell[0], g[0]) && own(p.y, cell[1], g[1]) && own(p.z, cell[0], g[2])) {
            return None;
        }
        let slope = self.slope_deg_at(p.x, p.z);
        let m = self.rock_at(spec, p.x, p.z);
        // Not in front of a waterfall (the water falls past the cliff face) nor in water or on paths.
        let keep = smooth(b.slope_deg[0], b.slope_deg[1].max(b.slope_deg[0] + 0.1), slope)
            * smooth(0.3, 0.7, m.amount)
            * (1.0 - smooth(0.2, 0.4, m.path))
            * (1.0 - smooth(0.0, 0.1, m.water))
            * (1.0 - smooth(0.0, 0.05, self.features.falling_at(p.x, p.z)));
        if r.f32() >= keep {
            return None;
        }
        let (hx, hz) = self.grad_at(p.x, p.z);
        let n = Vec3::new(-hx, 1.0, -hz).normalize();
        // Blocks wider along the contour than up the face (ledges and strata, not round cobbles), a little tilt so
        // the faces catch the light differently. The long axis stays in the face: tipped out of it, the end of a long
        // block stands off the cliff as a thin fin.
        let size = r.range(b.size[0], b.size[1].max(b.size[0]));
        let across = size * 0.5 * r.range(0.8, 1.05);
        let up_face = size * 0.5 * r.range(0.75, 1.0);
        // The terrain cuts the boulder at unit height -cut .. below its middle, where the block is widest: the face
        // shows a big rock, not its rounded cap.
        let protrude = r.range(b.protrude[0], b.protrude[1].max(b.protrude[0]));
        let cut = r.range(0.0, 0.35);
        let thick = protrude / (0.95 + cut);
        let side = if n.y.abs() > 0.99 { Vec3::X } else { Vec3::Y.cross(n).normalize() };
        let tilt = Vec3::new(r.jitter(0.1), r.range(0.0, 0.08), r.jitter(0.1));
        let up = (n + tilt).normalize();
        let along = side;
        let x = (along - up * along.dot(up)).normalize();
        let z = x.cross(up);
        let frame = Mat3::from_cols(x * across, up * thick, z * up_face);
        let center = p + n * (cut * thick);
        // Cap at the highest ground across the boulder's reach, a few centimetres under it: along a plateau's rim the
        // block ends in a flat top just below the grass (the cliff meets the top surface instead of a row of rocks
        // sticking up); lower on the face the ground within reach is far above the boulder, so nothing changes.
        let reach = across.max(up_face);
        let mut top = p.y;
        for ring in 1..=3 {
            let rr = reach * ring as f32 / 3.0;
            for k in 0..8 {
                let a = (k as f32 + 0.5 * ring as f32) * std::f32::consts::FRAC_PI_4;
                top = top.max(self.sample(p.x + rr * a.cos(), p.z + rr * a.sin()));
            }
        }
        Some(Boulder {
            center,
            frame,
            seed: h,
            cap: top - 0.04,
            anchor: p,
            clip: Vec::new(),
            proud: protrude,
        })
    }
}

/// Mesh cliff boulders.
pub fn boulders_mesh(boulders: &[Boulder], look: &BoulderLook) -> MeshData {
    // Shapes come from a pool (meshing a shape is ~2.5 ms; a cliff has hundreds of boulders). Each boulder still
    // has its own stretch, turn, tilt and tone, so repeats do not read.
    let mut pool: std::collections::BTreeMap<u32, UnitRock> = std::collections::BTreeMap::new();
    let mut m = MeshData::default();
    for b in boulders {
        let key = hash_u32(b.seed) % CLIFF_SHAPES;
        let u = pool.entry(key).or_insert_with(|| unit_rock(hash_u32(key ^ 0x00c1_1ff5), CLIFF_LEVEL));
        place_unit_rock(u, b, look, &mut m);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_boulder_is_closed_outward_and_deterministic() {
        let r = RockIntent { at: [1.0, 2.0], size: 3.0, ..Default::default() };
        let ground = |_: f32, _: f32| 0.5;
        let a = placed_rocks_mesh(&[r], &ground, &BoulderLook::default());
        let b = placed_rocks_mesh(&[r], &ground, &BoulderLook::default());
        assert_eq!(a.content_hash(), b.content_hash());
        a.validate().expect("valid mesh");
        // Outward winding: the signed volume is positive.
        let vol: f32 = a
            .indices
            .chunks(3)
            .map(|t| {
                let p = |i: u32| Vec3::from(a.vertices[i as usize].pos);
                p(t[0]).dot(p(t[1]).cross(p(t[2]))) / 6.0
            })
            .sum();
        assert!(vol > 0.5, "volume {vol}");
        // Stands on the ground: some of it below, most above, about the requested width.
        let (lo, hi) = a.aabb().expect("aabb");
        assert!(lo.y < 0.5 && hi.y > 1.0, "{lo} {hi}");
        assert!((hi.x - lo.x) > 2.0 && (hi.x - lo.x) < 3.6, "{lo} {hi}");
    }

    #[test]
    fn different_seeds_give_different_rocks() {
        let ground = |_: f32, _: f32| 0.0;
        let a = placed_rocks_mesh(
            &[RockIntent { seed: 1, ..Default::default() }],
            &ground,
            &BoulderLook::default(),
        );
        let b = placed_rocks_mesh(
            &[RockIntent { seed: 2, ..Default::default() }],
            &ground,
            &BoulderLook::default(),
        );
        assert_ne!(a.content_hash(), b.content_hash());
    }
}
