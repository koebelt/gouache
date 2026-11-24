//! Brick walls (G7, ADR-097): a wall curve becomes courses of small, soft-edged, hand-laid bricks.
//!
//! Laid out in *wall space* (u = arc length along the base curve, y = height above the local ground; clean-room
//! BUILDING_SYSTEM §1, §10): the body height is cut into courses at jittered heights; each course seam follows a
//! gentle wave along u (the bottom seam stays flat); bricks sit on a jittered lattice in u that alternates by half a
//! brick between courses (running bond); open ends are toothed (alternate courses stop short); a crenellated course
//! of single bricks crowns the wall. Courses follow the smoothed ground along the wall and the bottom course reaches
//! into the ground under each brick, so the wall sticks to the terrain.
//!
//! Every brick is keyed by (course, lattice index) in absolute u (`WallIntent::s0` + local arc length): extending a
//! wall only adds bricks at its end, and a piece cut out of a wall keeps its bricks where they were. Each brick is a
//! rounded box with its corners nudged by a few millimetres to a couple of centimetres (hand-made, not machined), a
//! little turn and tilt, an occasional brick jutting out of the face, and its own shade.
//!
//! Deterministic: hashes of (seed, course, index) only, no RNG state, no HashMap.

use glam::{Quat, Vec3};
use gouache_math::CatmullRom;
use gouache_math::mesh::{MeshData, Vertex, unorm8};
use gouache_math::rng::hash_u32;
use gouache_world::WallIntent;

/// Default wall thickness (m).
pub const THICKNESS: f32 = 0.42;
/// Typical course height (m).
pub const COURSE_H: f32 = 0.25;
/// Typical brick length along the wall (m).
pub const BRICK_L: f32 = 0.33;
/// Seam between bricks (m).
const GAP: f32 = 0.005;
/// Bricks are stretched this much past their span so neighbours never open a gap (clean room BRICK_SHAPE §3).
const OVERLAP: f32 = 0.004;
/// How far the mortar sits back from the brick faces (m).
const MORTAR_INSET: f32 = 0.008;
/// Mortar colour (sRGB): pale warm lime.
const MORTAR_COLOR: [f32; 3] = [0.8, 0.66, 0.56];
/// Amplitude of the course seam wave (m).
const WAVE_AMP: f32 = 0.022;
/// How far the bottom course reaches below the lowest ground under a brick (m).
const BURY: f32 = 0.07;
/// Base brick colour (sRGB): warm terracotta.
const BRICK_COLOR: [f32; 3] = [0.9, 0.67, 0.55];
/// Pale (sandy) brick colour mixed into a few bricks.
const PALE_COLOR: [f32; 3] = [0.92, 0.77, 0.66];
/// Ground profile sample spacing along the wall (m) and smoothing half-window (m).
const GROUND_STEP: f32 = 0.25;
const GROUND_SMOOTH: f32 = 0.6;

/// One laid brick (world space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brick {
    /// Course (0 = bottom; `courses` = the crenellations) and lattice index in absolute u.
    pub key: (u32, i32),
    /// Centre (m).
    pub center: Vec3,
    /// Half extents in the brick's frame: along the wall, up, across (m).
    pub half: Vec3,
    /// Orientation.
    pub rot: Quat,
    /// Course slope (dy per m along the wall) of the brick's bottom and top faces: the brick is sheared to follow
    /// its seams and the ground (verticals stay vertical, so neighbours still meet).
    pub shear: [f32; 2],
    /// sRGB albedo.
    pub color: [f32; 3],
    /// Ground height under the brick (baked contact darkening).
    pub ground: f32,
    /// Seed for the shape jitter.
    pub seed: u32,
    /// How much the top face is covered by the course above (1 in the body, 0 for the crown).
    pub seam_top: f32,
    /// Mortar box behind the brick, in the brick's frame (centre offset, half extents): it fills the joints to the
    /// neighbours and sits `MORTAR_INSET` back from the wall faces.
    pub mortar: (Vec3, Vec3),
}

fn h01(h: u32) -> f32 {
    (h >> 8) as f32 / 16_777_216.0
}

/// Hash of (seed, course, index, salt).
fn hk(seed: u32, course: u32, i: i32, salt: u32) -> u32 {
    hash_u32(
        seed.wrapping_mul(0x9e37_79b9)
            ^ hash_u32(
                course.wrapping_mul(0x85eb_ca6b) ^ hash_u32((i as u32).wrapping_mul(0xc2b2_ae35) ^ salt),
            ),
    )
}

/// Whether crown lattice brick `i` is a merlon: groups of five bricks follow on-on-off-on-off, each group turned
/// by its own hash, so merlons are one or two bricks wide and gaps one brick.
fn merlon(seed: u32, i: i32) -> bool {
    const PATTERN: [bool; 5] = [true, true, false, true, false];
    let g = i.div_euclid(5);
    let turn = (hk(seed, 0xc404, g, 0x6e) % 5) as i32;
    PATTERN[(i.rem_euclid(5) + turn).rem_euclid(5) as usize]
}

/// Course boundaries (heights above the ground, m): 0, jittered interior seams, `height`.
fn course_heights(height: f32, seed: u32) -> Vec<f32> {
    let n = ((height / COURSE_H).round() as usize).max(2);
    let gap = height / n as f32;
    let mut ys = vec![0.0];
    for k in 1..n {
        let j = (h01(hk(seed, k as u32, 0, 0x5eed)) - 0.5) * 0.45 * gap;
        ys.push(k as f32 * gap + j);
    }
    ys.push(height);
    ys
}

/// Vertical offset of seam `k` at absolute arc length `u` (a slow, frequency-drifting sine; seam 0 is flat).
fn seam_wave(seed: u32, k: usize, u: f32) -> f32 {
    if k == 0 {
        return 0.0;
    }
    let h = hk(seed, k as u32, 0, 0x3a7e);
    let phase = h01(h) * std::f32::consts::TAU;
    let freq = std::f32::consts::TAU / (2.2 + 1.8 * h01(hash_u32(h ^ 1)));
    let drift = 1.0 + 0.3 * (u * 0.37 + h01(hash_u32(h ^ 2)) * 6.0).sin();
    WAVE_AMP * (phase + u * freq * drift).sin()
}

/// Brick boundaries of course `k` in absolute u: a lattice offset by half a brick on alternate courses, each
/// boundary jittered; `[lo, hi]` is covered.
fn lattice(seed: u32, k: u32, lo: f32, hi: f32) -> Vec<(i32, f32)> {
    let off = if k % 2 == 1 { 0.5 } else { 0.0 } + (h01(hk(seed, k, 0, 0x0ff5)) - 0.5) * 0.2;
    let at = |i: i32| (i as f32 + off) * BRICK_L + (h01(hk(seed, k, i, 0xb0d)) - 0.5) * 0.55 * BRICK_L;
    let i0 = (lo / BRICK_L - off).floor() as i32 - 2;
    let i1 = (hi / BRICK_L - off).ceil() as i32 + 2;
    (i0..=i1).map(|i| (i, at(i))).collect()
}

/// Bricks of `[a, b]` (absolute u) in course `k`: lattice boundaries strictly inside, cut at a and b; a sliver
/// shorter than `min_len` at either cut is merged into its neighbour. Returns (key index, start, end).
fn course_spans(seed: u32, k: u32, a: f32, b: f32, min_len: f32) -> Vec<(i32, f32, f32)> {
    let lat = lattice(seed, k, a, b);
    let inner: Vec<(i32, f32)> =
        lat.iter().copied().filter(|&(_, u)| u > a + min_len && u < b - min_len).collect();
    let mut out = Vec::with_capacity(inner.len() + 1);
    // The brick before the first inner boundary takes the lattice index of the boundary that starts it.
    let first_idx = lat.iter().rev().find(|&&(_, u)| u <= a + min_len).map_or(i32::MIN, |&(i, _)| i);
    let mut prev = (first_idx, a);
    for &(i, u) in &inner {
        out.push((prev.0, prev.1, u));
        prev = (i, u);
    }
    if b - prev.1 > 1e-3 {
        out.push((prev.0, prev.1, b));
    }
    out
}

/// Ground under the wall: sampled along the curve and smoothed, so courses do not kink over every bump.
struct GroundProfile {
    smooth: Vec<f32>,
    raw: Vec<f32>,
    step: f32,
}

impl GroundProfile {
    fn new(curve: &CatmullRom, len: f32, ground: &dyn Fn(f32, f32) -> f32) -> Self {
        let n = (len / GROUND_STEP).ceil() as usize + 1;
        let step = len / (n - 1).max(1) as f32;
        let raw: Vec<f32> = (0..n)
            .map(|i| {
                let (p, _) = curve.frame_at_length(i as f32 * step);
                ground(p.x, p.z)
            })
            .collect();
        let r = (GROUND_SMOOTH / step).round() as isize;
        let smooth = (0..n as isize)
            .map(|i| {
                let (mut s, mut w) = (0.0, 0.0);
                for d in -r..=r {
                    let j = (i + d).clamp(0, n as isize - 1) as usize;
                    let k = 1.0 - (d.abs() as f32) / (r as f32 + 1.0);
                    s += raw[j] * k;
                    w += k;
                }
                s / w
            })
            .collect();
        Self { smooth, raw, step }
    }

    fn lerp(v: &[f32], step: f32, s: f32) -> f32 {
        let x = (s / step).clamp(0.0, (v.len() - 1) as f32);
        let i = (x as usize).min(v.len().saturating_sub(2));
        let f = x - i as f32;
        if v.len() < 2 { v[0] } else { v[i] + (v[i + 1] - v[i]) * f }
    }

    /// Smoothed course base at local arc length `s`.
    fn base(&self, s: f32) -> f32 {
        Self::lerp(&self.smooth, self.step, s)
    }

    /// Lowest raw ground over `[a, b]`.
    fn lowest(&self, a: f32, b: f32) -> f32 {
        let n = ((b - a) / (self.step * 0.5)).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| Self::lerp(&self.raw, self.step, a + (b - a) * i as f32 / n as f32))
            .fold(f32::MAX, f32::min)
    }
}

/// Lay the bricks of `wall` on the ground `ground(x, z)`. `None` for a degenerate path (fewer than two points or
/// shorter than a brick).
pub fn wall_bricks(wall: &WallIntent, ground: &dyn Fn(f32, f32) -> f32) -> Option<Vec<Brick>> {
    let pts: Vec<Vec3> = wall.path.iter().map(|p| Vec3::new(p[0], 0.0, p[1])).collect();
    let curve = CatmullRom::new(&pts)?;
    let len = curve.length();
    if len < BRICK_L * 0.6 || !len.is_finite() {
        return None;
    }
    let seed = wall.seed;
    let height = wall.height.clamp(COURSE_H * 2.0, 12.0);
    let thick = wall.thickness.clamp(0.15, 2.0);
    let profile = GroundProfile::new(&curve, len, ground);
    let ys = course_heights(height, seed);
    let courses = ys.len() - 1;
    let top_course = courses;
    let (u_a, u_b) = (wall.s0, wall.s0 + len);
    let mut bricks = Vec::new();
    // Toothed ends: alternate courses stop short by most of half a brick.
    let tooth = |k: usize, end: u32| {
        if k % 2 == 1 { BRICK_L * (0.38 + 0.14 * h01(hk(seed, k as u32, end as i32, 0x7007))) } else { 0.0 }
    };
    let mut lay =
        |k: usize, a: f32, b: f32, y0: &dyn Fn(f32) -> f32, y1: &dyn Fn(f32) -> f32, crown: bool| {
            // No slivers: a brick is never much narrower than it is tall (clean room BRICK_SHAPE §4).
            let min_len = if crown { 0.6 * BRICK_L } else { 0.62 * BRICK_L };
            for (i, ua, ub) in course_spans(seed, k as u32, a, b, min_len) {
                let h = hk(seed, k as u32, i, 0xb1c);
                // Crenellations: merlons one or two bricks wide with one-brick gaps, the pattern shifting.
                if crown && (!merlon(seed, i) || ub - ua < min_len) {
                    continue;
                }
                let (sa, sb) = (ua - wall.s0, ub - wall.s0);
                let sm = 0.5 * (sa + sb);
                // Each brick is straight: centre half way along the curve, axis along the chord between its ends.
                let (p, t_mid) = curve.frame_at_length(sm);
                let (pa, _) = curve.frame_at_length(sa);
                let (pb, _) = curve.frame_at_length(sb);
                let chord = Vec3::new(pb.x - pa.x, 0.0, pb.z - pa.z);
                let t = chord.normalize_or(Vec3::new(t_mid.x, 0.0, t_mid.z).normalize_or(Vec3::X));
                let nrm = Vec3::new(-t.z, 0.0, t.x);
                let um = 0.5 * (ua + ub);
                let base = profile.base(sm);
                let lowest = profile.lowest(sa, sb);
                let bottom = if k == 0 { lowest - BURY } else { base + y0(um) };
                let top = base + y1(um);
                if top - bottom < 0.05 {
                    continue;
                }
                // Bend with the seams and the ground across the brick (sheared, not turned).
                let slope = |f: &dyn Fn(f32) -> f32| (f(ub) - f(ua)) / (ub - ua);
                let ground_slope = (profile.base(sb) - profile.base(sa)) / (sb - sa).max(1e-3);
                let shear = [
                    if k == 0 { 0.0 } else { (slope(y0) + ground_slope).clamp(-1.5, 1.5) },
                    (slope(y1) + ground_slope).clamp(-1.5, 1.5),
                ];
                let roll = (h01(hash_u32(h ^ 3)) - 0.5) * 0.03;
                let yaw = -t.z.atan2(t.x) + (h01(hash_u32(h ^ 4)) - 0.5) * 0.05;
                let pitch = (h01(hash_u32(h ^ 5)) - 0.5) * 0.03;
                let rot =
                    Quat::from_rotation_y(yaw) * Quat::from_rotation_z(roll) * Quat::from_rotation_x(pitch);
                // An occasional brick juts out of one face; the rest sit a few millimetres in or out.
                let r = h01(hash_u32(h ^ 6));
                let side = if h01(hash_u32(h ^ 7)) < 0.5 { -1.0 } else { 1.0 };
                let jut =
                    if r < 0.1 { side * (0.012 + 0.02 * h01(hash_u32(h ^ 8))) } else { (r - 0.55) * 0.012 };
                let half = Vec3::new(
                    0.5 * chord.length().max(0.5 * (ub - ua)) + 0.5 * OVERLAP
                        - 0.5 * GAP * h01(hash_u32(h ^ 9)),
                    0.5 * (top - bottom) - 0.5 * GAP,
                    0.5 * thick * (0.93 + 0.07 * h01(hash_u32(h ^ 10))),
                )
                .max(Vec3::splat(0.02));
                let center = Vec3::new(p.x, 0.5 * (top + bottom), p.z) + nrm * jut;
                // Mortar: reaches well past the brick into its neighbours (sideways and down; up only where a
                // course sits on top), hidden behind their faces, so small turns and tilts never open a slit; it
                // never juts with the brick. Sideways it reaches only towards a neighbour; at an open end it stays
                // inside the brick's rounded edge (a square mortar corner would poke through the bevel). End bricks
                // of a course reach up and down only to the middle of the joint (the toothed end is open there).
                // Merlons have none: they rest on the top course.
                let end = ua <= a + 1e-4 || ub >= b - 1e-4;
                let reach = 0.5 * GAP + if end { 0.004 } else { 0.02 };
                let joint = 0.5 * (ub - ua) - half.x + 0.02;
                let inside = -0.04;
                let left = if crown || ua <= a + 1e-4 { inside } else { joint };
                let right = if crown || ub >= b - 1e-4 { inside } else { joint };
                let up = if crown || k + 1 == top_course { -0.02 } else { reach };
                let down = if k == 0 { 0.0 } else { reach };
                let mortar = (
                    Vec3::new(0.5 * (right - left), 0.5 * (up - down), -jut),
                    // Behind the thinnest, most set-back brick face (depth ×0.93, 7 mm recess, 8 mm corner nudge).
                    Vec3::new(
                        half.x + 0.5 * (left + right),
                        half.y + 0.5 * (up + down),
                        0.5 * thick * 0.93 - 0.015 - MORTAR_INSET,
                    ),
                );
                let mortar = if crown { (Vec3::ZERO, Vec3::ZERO) } else { mortar };
                bricks.push(Brick {
                    key: (k as u32, i),
                    center,
                    half,
                    rot,
                    shear,
                    color: brick_color(h),
                    ground: lowest,
                    seed: h,
                    // The top course is half covered by the merlons; the crown is open.
                    seam_top: if crown {
                        0.0
                    } else if k + 1 == top_course {
                        0.25
                    } else {
                        0.6
                    },
                    mortar,
                });
            }
        };
    for k in 0..courses {
        let (a, b) = (u_a + tooth(k, 0), u_b - tooth(k, 1));
        let y0 = |u: f32| ys[k] + seam_wave(seed, k, u);
        let y1 = |u: f32| ys[k + 1] + seam_wave(seed, k + 1, u);
        lay(k, a, b, &y0, &y1, false);
    }
    // Crown: one course of merlons on the top seam.
    let crown_h = COURSE_H * (0.95 + 0.15 * h01(hk(seed, courses as u32, 0, 0xc0)));
    // Merlons rest directly on the top course (no mortar bed): their bottom drops by the joint.
    let y0 = |u: f32| ys[courses] + seam_wave(seed, courses, u) - GAP;
    let y1 = |u: f32| ys[courses] + seam_wave(seed, courses, u) + crown_h;
    lay(courses, u_a, u_b, &y0, &y1, true);
    Some(bricks)
}

/// A brick's colour: terracotta varied in value and warmth; a few pale, sandy bricks.
fn brick_color(h: u32) -> [f32; 3] {
    let v = 0.9 + 0.16 * h01(hash_u32(h ^ 11));
    let warm = (h01(hash_u32(h ^ 12)) - 0.5) * 0.08;
    let pale = if h01(hash_u32(h ^ 13)) < 0.09 { 0.55 + 0.3 * h01(hash_u32(h ^ 14)) } else { 0.0 };
    let c = [
        BRICK_COLOR[0] * (1.0 + warm * 0.4),
        BRICK_COLOR[1] * (1.0 - warm * 0.2),
        BRICK_COLOR[2] * (1.0 - warm),
    ];
    std::array::from_fn(|i| ((c[i] + (PALE_COLOR[i] - c[i]) * pale) * v).clamp(0.0, 1.0))
}

/// Grid stations along one face axis (local, -half..half): dense near the edges (the chamfers and chips are cut
/// there), one in the middle (face unevenness).
fn stations(half: f32) -> Vec<f32> {
    let mut v = Vec::with_capacity(7);
    for e in EDGE_STATIONS {
        if e < half * 0.45 {
            v.push(-half + e);
        }
    }
    v.push(0.0);
    for e in EDGE_STATIONS.iter().rev() {
        if *e < half * 0.45 {
            v.push(half - e);
        }
    }
    v
}

/// Distances from a box edge at which grid stations sit (m).
const EDGE_STATIONS: [f32; 3] = [0.0, 0.014, 0.04];

/// Hand-cut block shape in the brick's frame (before shear, growth and rotation): a box whose twelve edges are
/// chamfered by a depth that wanders along each edge, a few corners knocked off, the outline skewed by per-corner
/// nudges and the faces gently uneven.
struct BlockShape {
    half: Vec3,
    /// Chamfer depth at both ends of each edge: edges indexed by (axis pair, sign a, sign b).
    chamfer: [[f32; 3]; 12],
    /// Chipped corners: depth per corner (0 = intact).
    chip: [f32; 8],
    corner: [Vec3; 8],
}

impl BlockShape {
    fn new(b: &Brick) -> Self {
        let r = |k: u32| h01(hash_u32(b.seed ^ k.wrapping_mul(0x2545_f491)));
        let chamfer = std::array::from_fn(|e| {
            let k = 0x100 + e as u32;
            std::array::from_fn(|c| 0.008 + 0.032 * r(k * 3 + c as u32).powi(2))
        });
        let chip = std::array::from_fn(|c| {
            let k = 0x200 + 2 * c as u32;
            if r(k) < 0.28 { 0.025 + 0.035 * r(k + 1) } else { 0.0 }
        });
        let corner = std::array::from_fn(|c| {
            let k = 0x300 + 3 * c as u32;
            Vec3::new((r(k) - 0.5) * 0.04, (r(k + 1) - 0.5) * 0.03, (r(k + 2) - 0.5) * 0.012)
        });
        Self { half: b.half, chamfer, chip, corner }
    }

    /// Deform a point of the sharp box (local) into the block.
    fn shape(&self, mut p: Vec3) -> Vec3 {
        let h = self.half;
        let sgn = |v: f32| if v < 0.0 { -1.0 } else { 1.0 };
        let axis = |v: Vec3, a: usize| [v.x, v.y, v.z][a];
        let set = |v: &mut Vec3, a: usize, x: f32| match a {
            0 => v.x = x,
            1 => v.y = x,
            _ => v.z = x,
        };
        // Edge chamfers: inside distance to the two faces of an edge summed below the depth → onto the chamfer
        // plane (both faces' grids map the shared edge identically, so the block stays closed).
        for (pi, (a, bx, c)) in [(0usize, 1usize, 2usize), (0, 2, 1), (1, 2, 0)].into_iter().enumerate() {
            let (pa, pb) = (axis(p, a), axis(p, bx));
            let (ha, hb, hc) = (axis(h, a), axis(h, bx), axis(h, c));
            let (sa, sb) = (sgn(pa), sgn(pb));
            let e = pi * 4 + usize::from(sa > 0.0) * 2 + usize::from(sb > 0.0);
            let t = (axis(p, c) / hc.max(1e-4) * 0.5 + 0.5).clamp(0.0, 1.0);
            // Three control widths along the edge (ends and middle), smoothly blended; never past a third of the
            // smaller half-size.
            let cw = self.chamfer[e];
            let depth = if t < 0.5 {
                cw[0] + (cw[1] - cw[0]) * smooth(t * 2.0)
            } else {
                cw[1] + (cw[2] - cw[1]) * smooth(t * 2.0 - 1.0)
            }
            .min(0.33 * ha.min(hb));
            let (da, db) = (ha - pa.abs(), hb - pb.abs());
            if da + db < depth {
                let d = 0.5 * (depth - da - db);
                set(&mut p, a, pa - sa * d);
                set(&mut p, bx, pb - sb * d);
            }
        }
        // Chipped corners: a flat facet across the corner.
        let ci = usize::from(p.x > 0.0) | usize::from(p.y > 0.0) << 1 | usize::from(p.z > 0.0) << 2;
        let chip = self.chip[ci];
        if chip > 0.0 {
            let d = h - p.abs();
            let sum = d.x + d.y + d.z;
            if sum < chip {
                let k = (chip - sum) / 3.0;
                p -= Vec3::new(sgn(p.x), sgn(p.y), sgn(p.z)) * k;
            }
        }
        // Skewed outline: trilinear blend of the corner nudges.
        let f = (p / h * 0.5 + 0.5).clamp(Vec3::ZERO, Vec3::ONE);
        let cn = &self.corner;
        let lx = |a: Vec3, b: Vec3| a + (b - a) * f.x;
        let ly = |a: Vec3, b: Vec3| a + (b - a) * f.y;
        let z0 = ly(lx(cn[0], cn[1]), lx(cn[2], cn[3]));
        let z1 = ly(lx(cn[4], cn[5]), lx(cn[6], cn[7]));
        p += z0 + (z1 - z0) * f.z;
        p
    }
}

/// Smoothstep.
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Period (m) and amplitude (m) of the wall bulge.
const BULGE_PERIOD: f32 = 3.2;
const BULGE_AMP: f32 = 0.025;

/// Coherent wall bulge (clean room BRICK_SHAPE §5): a slow world-space noise moves every vertex of every brick
/// (and the mortar) horizontally, so a long wall face breathes in and out across many bricks. A function of the
/// world position only, so neighbouring bricks move together and never open a joint.
fn bulge(w: Vec3) -> Vec3 {
    let f = 1.0 / BULGE_PERIOD;
    let (a, b) = (w.x * f + w.y * 0.37 * f, w.z * f - w.y * 0.23 * f);
    let dx = gouache_procgen::noise::fbm2(a, b, 0xb01e, 2, 2.0, 0.5);
    let dz = gouache_procgen::noise::fbm2(a + 17.3, b - 9.1, 0xb01f, 2, 2.0, 0.5);
    w + Vec3::new(dx, 0.0, dz) * BULGE_AMP
}

/// The bulge over one brick: evaluated at the eight corners of its box (world) and blended trilinearly — the bulge
/// varies over metres, so this matches the per-vertex value to well under a millimetre at a fraction of the cost.
struct BulgeBox {
    half: Vec3,
    d: [Vec3; 8],
}

impl BulgeBox {
    fn new(b: &Brick, to_world: &dyn Fn(Vec3) -> Vec3) -> Self {
        let half = b.half;
        let d = std::array::from_fn(|c| {
            let l = Vec3::new(
                if c & 1 == 0 { -half.x } else { half.x },
                if c & 2 == 0 { -half.y } else { half.y },
                if c & 4 == 0 { -half.z } else { half.z },
            );
            let w = to_world(l);
            bulge(w) - w
        });
        Self { half, d }
    }

    fn at(&self, l: Vec3) -> Vec3 {
        let f = (l / self.half * 0.5 + 0.5).clamp(Vec3::ZERO, Vec3::ONE);
        let d = &self.d;
        let lx = |a: Vec3, b: Vec3| a + (b - a) * f.x;
        let ly = |a: Vec3, b: Vec3| a + (b - a) * f.y;
        let z0 = ly(lx(d[0], d[1]), lx(d[2], d[3]));
        let z1 = ly(lx(d[4], d[5]), lx(d[6], d[7]));
        z0 + (z1 - z0) * f.z
    }
}

/// Append brick `b` to `out`, scaled by `grow` (0..~1.1) about the middle of its bottom face (spring-in).
pub fn brick_mesh(b: &Brick, grow: f32, out: &mut MeshData) {
    if grow <= 0.0 {
        return;
    }
    let half = b.half;
    let shape = BlockShape::new(b);
    let faces: [(Vec3, Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ];
    // Spring-in: scale about the bottom of the brick (it rises out of the course below).
    let foot = Vec3::new(0.0, -half.y, 0.0);
    let mottle_seed = b.seed & 0xffff;
    let to_world = |l: Vec3| b.center + b.rot * (foot + (l - foot) * grow);
    let bulge = BulgeBox::new(b, &to_world);
    let seam_ao = |n: Vec3| 1.0 - 0.3 * n.x.abs().max(-n.y).max(n.y * b.seam_top).clamp(0.0, 1.0);
    for (n, u, v) in faces {
        let hu = (u.abs() * half).element_sum();
        let hv = (v.abs() * half).element_sum();
        let hn = (n.abs() * half).element_sum();
        let su = stations(hu);
        let sv = stations(hv);
        let w = su.len();
        // Per grid point (shared by up to four facets): shaped and sheared local position, world position with
        // the bulge, and the painted colour.
        let mut loc = Vec::with_capacity(w * sv.len());
        let mut pos = Vec::with_capacity(w * sv.len());
        let mut col = Vec::with_capacity(w * sv.len());
        let face_ao = seam_ao(n);
        for &cv in &sv {
            for &cu in &su {
                let mut l = shape.shape(n * hn + u * cu + v * cv);
                let fy = (l.y / half.y * 0.5 + 0.5).clamp(0.0, 1.0);
                l.y += (b.shear[0] + (b.shear[1] - b.shear[0]) * fy) * l.x;
                let p = to_world(l) + bulge.at(l);
                // Painted mottling: soft blotches a hand across, warmer where darker.
                let m = gouache_procgen::noise::fbm2(
                    p.x * 1.3 + p.z * 1.1,
                    p.y * 1.7 - p.z * 0.6,
                    mottle_seed,
                    2,
                    2.2,
                    0.5,
                );
                // Baked darkening: contact near the ground, and faces that look into the joints.
                let ao = (0.6 + 0.4 * ((p.y - b.ground) / 0.6).clamp(0.0, 1.0).sqrt()) * face_ao;
                col.push([
                    b.color[0] * (1.0 + 0.07 * m),
                    b.color[1] * (1.0 + 0.16 * m),
                    b.color[2] * (1.0 + 0.24 * m),
                    ao,
                ]);
                loc.push(l);
                pos.push(p);
            }
        }
        // Flat-shaded facets (clean room BRICK_SHAPE §2): one quad per grid cell with its own normal, so each chamfer
        // facet catches the light; chamfer facets (normal off the face axis) are a touch lighter — worn arrises.
        for j in 0..sv.len() - 1 {
            for i in 0..w - 1 {
                let k = [j * w + i, j * w + i + 1, (j + 1) * w + i + 1, (j + 1) * w + i];
                let cross = (loc[k[2]] - loc[k[0]]).cross(loc[k[3]] - loc[k[1]]);
                if cross.length_squared() < 1e-12 {
                    continue;
                }
                let mut nrm = cross.normalize();
                if nrm.dot(n) < 0.0 {
                    nrm = -nrm;
                }
                let lift = if nrm.dot(n) < 0.985 { 1.06 } else { 1.0 };
                let normal = (b.rot * nrm).to_array();
                let base = out.vertices.len() as u32;
                for &g in &k {
                    let c = col[g];
                    out.vertices.push(Vertex {
                        pos: pos[g].to_array(),
                        normal,
                        color: [unorm8(c[0] * lift), unorm8(c[1] * lift), unorm8(c[2] * lift), unorm8(c[3])],
                        params: [225, 0, 2, 0],
                    });
                }
                out.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        }
    }
    mortar_mesh(b, grow, out);
}

/// The mortar box behind a brick (flat faces: only its joint strips show), sheared and grown with the brick.
fn mortar_mesh(b: &Brick, grow: f32, out: &mut MeshData) {
    let (off, mh) = b.mortar;
    if mh.min_element() <= 0.0 {
        return;
    }
    let foot = Vec3::new(0.0, -b.half.y, 0.0);
    let to_world = |l: Vec3| b.center + b.rot * (foot + (l - foot) * grow);
    let mb = BulgeBox::new(b, &to_world);
    let v = 0.94 + 0.1 * h01(hash_u32(b.seed ^ 0x3077));
    let col = MORTAR_COLOR.map(|c| unorm8(c * v));
    let faces: [(Vec3, Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ];
    for (n, u, w) in faces {
        let base = out.vertices.len() as u32;
        for (su, sw) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let mut l = off + (n + u * su + w * sw) * mh;
            let fy = ((l.y + b.half.y) / (2.0 * b.half.y)).clamp(0.0, 1.0);
            l.y += (b.shear[0] + (b.shear[1] - b.shear[0]) * fy) * l.x;
            let l = foot + (l - foot) * grow;
            let world = b.center + b.rot * l;
            // The bulge at this point of the ungrown brick (the same blend as the brick's own vertices).
            let world = world + mb.at(foot + (l - foot) / grow.max(1e-3));
            let ao = 0.55 + 0.25 * ((world.y - b.ground) / 0.6).clamp(0.0, 1.0).sqrt();
            out.vertices.push(Vertex {
                pos: world.to_array(),
                normal: (b.rot * n).to_array(),
                color: [col[0], col[1], col[2], unorm8(ao)],
                params: [235, 0, 2, 0],
            });
        }
        out.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// The whole wall as one mesh (every brick fully grown); empty for a degenerate path.
pub fn wall_mesh(wall: &WallIntent, ground: &dyn Fn(f32, f32) -> f32) -> MeshData {
    let mut m = MeshData::default();
    for b in wall_bricks(wall, ground).unwrap_or_default() {
        brick_mesh(&b, 1.0, &mut m);
    }
    m
}

/// Walls of a scene in one mesh.
pub fn walls_mesh(walls: &[WallIntent], ground: &dyn Fn(f32, f32) -> f32) -> MeshData {
    let mut m = MeshData::default();
    for w in walls {
        m.append(&wall_mesh(w, ground));
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall(path: &[[f32; 2]]) -> WallIntent {
        WallIntent { path: path.to_vec(), height: 1.4, thickness: 0.42, seed: 7, s0: 0.0 }
    }

    fn straight(len: f32) -> WallIntent {
        let n = (len / 0.5).ceil() as usize;
        wall(&(0..=n).map(|i| [i as f32 * len / n as f32, 0.0]).collect::<Vec<_>>())
    }

    #[test]
    fn a_wall_is_valid_deterministic_and_sized_like_the_references() {
        let ground = |x: f32, z: f32| (x * 0.3).sin() * 0.4 + z * 0.05;
        let w = straight(10.0);
        let b = wall_bricks(&w, &ground).unwrap();
        // ~7 courses × ~30 bricks + ~15 merlons.
        assert!((180..320).contains(&b.len()), "{}", b.len());
        let m = wall_mesh(&w, &ground);
        m.validate().unwrap();
        assert_eq!(m.content_hash(), wall_mesh(&w, &ground).content_hash());
        assert!(m.triangles() < 120_000, "{}", m.triangles());
        // Bricks are about 34 × 20 cm and the crown stands about a course above the body.
        let crown = b.iter().map(|b| b.key.0).max().unwrap();
        let body: Vec<_> = b.iter().filter(|b| b.key.0 < crown).collect();
        let mean_len = body.iter().map(|b| b.half.x * 2.0).sum::<f32>() / body.len() as f32;
        assert!((0.22..0.36).contains(&mean_len), "{mean_len}");
        let top = b.iter().map(|b| b.center.y + b.half.y).fold(f32::MIN, f32::max);
        assert!(top > 1.4 && top < 2.2, "{top}");
    }

    #[test]
    #[ignore = "timing; run with --ignored --nocapture"]
    fn timing_of_a_ten_metre_wall() {
        let g = |x: f32, z: f32| (x * 0.3).sin() * 0.4 + z * 0.05;
        let w = straight(10.0);
        let t = std::time::Instant::now();
        for _ in 0..20 {
            std::hint::black_box(wall_bricks(&w, &g));
        }
        let lay = t.elapsed().as_secs_f64() * 50.0;
        let b = wall_bricks(&w, &g).unwrap();
        let t = std::time::Instant::now();
        for _ in 0..20 {
            let mut m = MeshData::default();
            for br in &b {
                brick_mesh(br, 1.0, &mut m);
            }
            std::hint::black_box(m);
        }
        println!(
            "10 m wall: {} bricks, lay {lay:.2} ms, mesh {:.2} ms",
            b.len(),
            t.elapsed().as_secs_f64() * 50.0
        );
    }

    #[test]
    fn the_wall_sticks_to_the_ground() {
        let ground = |x: f32, _z: f32| (x * 0.5).sin() * 0.6;
        let b = wall_bricks(&straight(12.0), &ground).unwrap();
        for br in b.iter().filter(|b| b.key.0 == 0) {
            let lo = br.center.y - br.half.y;
            assert!(lo < br.ground, "bottom course reaches into the ground: {lo} vs {}", br.ground);
        }
    }

    #[test]
    fn extending_a_wall_keeps_its_bricks() {
        let g = |_: f32, _: f32| 0.0;
        let short = wall_bricks(&straight(6.0), &g).unwrap();
        let long = wall_bricks(&straight(9.0), &g).unwrap();
        // Bricks well away from the old free end are the same bricks in the same place.
        let inner: Vec<_> = short.iter().filter(|b| b.center.x < 5.0).collect();
        assert!(inner.len() > 80, "{}", inner.len());
        for b in inner {
            let same = long.iter().find(|o| o.key == b.key).expect("brick kept");
            assert!((same.center - b.center).length() < 1e-4 && (same.half - b.half).length() < 1e-4);
        }
    }

    #[test]
    fn a_cut_piece_keeps_its_bricks_where_they_were() {
        let g = |_: f32, _: f32| 0.0;
        let whole = wall_bricks(&straight(10.0), &g).unwrap();
        let mut piece = wall(&[[6.0, 0.0], [10.0, 0.0]]);
        piece.s0 = 6.0;
        let cut = wall_bricks(&piece, &g).unwrap();
        let inner: Vec<_> = cut.iter().filter(|b| b.center.x > 6.6 && b.center.x < 9.4).collect();
        assert!(inner.len() > 50);
        for b in inner {
            let same = whole.iter().find(|o| o.key == b.key).expect("same brick");
            assert!((same.center - b.center).length() < 1e-3, "{:?} vs {:?}", same.center, b.center);
        }
    }

    #[test]
    fn open_ends_are_toothed_and_the_top_is_crenellated() {
        let g = |_: f32, _: f32| 0.0;
        let b = wall_bricks(&straight(8.0), &g).unwrap();
        let start = |k: u32| {
            b.iter().filter(|b| b.key.0 == k).map(|b| b.center.x - b.half.x).fold(f32::MAX, f32::min)
        };
        assert!(start(1) - start(0) > 0.1 && start(3) - start(2) > 0.1, "odd courses stop short");
        let top = b.iter().map(|b| b.key.0).max().unwrap();
        let crown: Vec<_> = b.iter().filter(|b| b.key.0 == top).collect();
        let span: f32 = crown.iter().map(|b| b.half.x * 2.0).sum();
        assert!(crown.len() >= 6 && span < 6.0, "merlons with gaps: {} covering {span}", crown.len());
    }

    #[test]
    fn degenerate_and_random_paths_never_panic() {
        let g = |_: f32, _: f32| 0.0;
        assert!(wall_bricks(&wall(&[[0.0, 0.0]]), &g).is_none());
        assert!(wall_bricks(&wall(&[[0.0, 0.0], [0.05, 0.0]]), &g).is_none());
        let mut s = 1u32;
        for _ in 0..40 {
            let n = 2 + (hash_u32(s) % 6) as usize;
            let p: Vec<[f32; 2]> = (0..n)
                .map(|i| {
                    s = hash_u32(s ^ i as u32);
                    [h01(s) * 12.0 - 6.0, h01(hash_u32(s ^ 9)) * 12.0 - 6.0]
                })
                .collect();
            wall_mesh(&wall(&p), &g).validate().unwrap();
        }
    }
}
