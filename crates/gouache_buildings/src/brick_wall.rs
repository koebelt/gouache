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

use glam::{Quat, Vec2, Vec3};
use gouache_math::CatmullRom;
use gouache_math::mesh::{MeshData, Vertex, unorm8};
use gouache_math::rng::hash_u32;
use gouache_world::WallIntent;
use rayon::prelude::*;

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
const MORTAR_COLOR: [f32; 3] = [0.66, 0.52, 0.44];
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
    /// Whether the brick's end along -x / +x is open (wall end, merlon flank) rather than against a neighbour.
    pub open: [bool; 2],
    /// Arch clip in the brick's frame (a brick over an arch has its underside follow the arch ring): [opening
    /// centre x, ring outer half-width, spring height, ring outer crown height, brick mid height], heights above the
    /// course base.
    pub arch: Option<[f32; 5]>,
    /// Length of the brick's bottom face relative to its top (1 = a box; < 1 = a wedge, for arch stones whose
    /// bottom is the inside of the ring).
    pub taper: f32,
    /// Mortar box behind the brick, in the brick's frame (centre offset, half extents): it fills the joints to the
    /// neighbours and sits `MORTAR_INSET` back from the wall faces.
    pub mortar: (Vec3, Vec3),
    /// Scale of the block's corner nudges per axis (1 for wall bricks; roof slates are nudged less across their
    /// thickness).
    pub nudge: Vec3,
    /// Ends cut along lines in the brick's x-z plane: x clamped to [a0 + a1 z, b0 + b1 z] (`[a0, a1, b0, b1]`; a roof
    /// tile meeting a hip or valley). Not with `arch`.
    pub trim: Option<[f32; 4]>,
}

/// Instance flag (row 6 `y` bits): the brick's ends are trimmed (`Brick::trim`, in row 5).
pub const FLAG_TRIM: u32 = 16;

/// `l.x` clamped between the two trim lines at `l.z`.
fn trim_x(t: &[f32; 4], l: Vec3) -> f32 {
    l.x.max(t[0] + t[1] * l.z).min(t[2] + t[3] * l.z)
}

impl Brick {
    /// Whether `o` is this brick to within `tol` (m; also applied to the unitless fields): re-laying a wall whose
    /// end moved shifts the other bricks by float noise only, and a mesh of either serves for both.
    pub fn nearly_eq(&self, o: &Self, tol: f32) -> bool {
        let v = |a: Vec3, b: Vec3| (a - b).abs().max_element() <= tol;
        let f = |a: f32, b: f32| (a - b).abs() <= tol;
        self.key == o.key
            && self.seed == o.seed
            && self.open == o.open
            && self.color == o.color
            && v(self.center, o.center)
            && v(self.half, o.half)
            && self.rot.abs_diff_eq(o.rot, tol)
            && f(self.shear[0], o.shear[0])
            && f(self.shear[1], o.shear[1])
            && f(self.ground, o.ground)
            && f(self.seam_top, o.seam_top)
            && f(self.taper, o.taper)
            && v(self.mortar.0, o.mortar.0)
            && v(self.mortar.1, o.mortar.1)
            && self.nudge == o.nudge
            && self.trim == o.trim
            && match (self.arch, o.arch) {
                (None, None) => true,
                (Some(a), Some(b)) => a.iter().zip(&b).all(|(a, b)| f(*a, *b)),
                _ => false,
            }
    }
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

/// Whether the crown is a merlon at absolute u: the merlon pattern of the first layer's crown lattice, sampled at
/// u (other layers cut their own blocks over the same stretches).
fn merlon_at(seed: u32, k: u32, u: f32) -> bool {
    let lat = lattice(seed, k, u - BRICK_L, u + BRICK_L);
    let i = lat.iter().rev().find(|&&(_, x)| x <= u).map_or(lat[0].0, |&(i, _)| i);
    merlon(seed, i)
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
    /// Samples every `GROUND_STEP` from the start of the run (the last one at or just past the end, continued
    /// straight): the samples, and so the courses, stay where they are while the wall's end is drawn on.
    fn new(curve: &CatmullRom, len: f32, ground: &(dyn Fn(f32, f32) -> f32 + Sync)) -> Self {
        let n = (len / GROUND_STEP).ceil() as usize + 1;
        let step = GROUND_STEP;
        let raw: Vec<f32> = (0..n)
            .map(|i| {
                let s = i as f32 * step;
                let (p, t) = curve.frame_at_length(s.min(len));
                let p = p + t * (s - len).max(0.0);
                ground(p.x, p.z)
            })
            .collect();
        Self::from_raw(raw, step)
    }

    /// Around a closed loop (`len` long; sampled `extra` past the end, wrapping to the start): the lowest ground
    /// across the wall (centre and both faces, `half_t` out), so a level building wall never leaves a face hanging.
    fn new_loop(
        curve: &CatmullRom,
        len: f32,
        extra: f32,
        half_t: f32,
        ground: &(dyn Fn(f32, f32) -> f32 + Sync),
    ) -> Self {
        let n = ((len + extra) / GROUND_STEP).ceil() as usize + 1;
        let raw: Vec<f32> = (0..n)
            .map(|i| {
                let (p, t) = curve.frame_at_length((i as f32 * GROUND_STEP).rem_euclid(len));
                let nrm = Vec3::new(-t.z, 0.0, t.x).normalize_or(Vec3::Z) * half_t;
                ground(p.x, p.z).min(ground(p.x + nrm.x, p.z + nrm.z)).min(ground(p.x - nrm.x, p.z - nrm.z))
            })
            .collect();
        Self::from_raw(raw, GROUND_STEP)
    }

    fn from_raw(raw: Vec<f32>, step: f32) -> Self {
        let n = raw.len();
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
/// Turning angle (degrees) above which a path vertex is a corner: the wall is laid as straight-ish runs between
/// corners whose courses interlock there.
pub const CORNER_DEG: f32 = 35.0;
/// Gap in absolute u between consecutive runs, so their lattices never share a brick key.
pub const RUN_GAP_U: f32 = 3.0;

/// Indices of the corner vertices of a wall path (interior vertices turning by more than `CORNER_DEG`).
pub fn corner_indices(path: &[[f32; 2]]) -> Vec<usize> {
    let mut out = Vec::new();
    for i in 1..path.len().saturating_sub(1) {
        let d0 = [path[i][0] - path[i - 1][0], path[i][1] - path[i - 1][1]];
        let d1 = [path[i + 1][0] - path[i][0], path[i + 1][1] - path[i][1]];
        let (l0, l1) = (d0[0].hypot(d0[1]), d1[0].hypot(d1[1]));
        if l0 < 1e-4 || l1 < 1e-4 {
            continue;
        }
        let c = ((d0[0] * d1[0] + d0[1] * d1[1]) / (l0 * l1)).clamp(-1.0, 1.0);
        if c.acos().to_degrees() > CORNER_DEG {
            out.push(i);
        }
    }
    out
}

/// Absolute u at which each run starts (one more entry: the end of the last run), for a path starting at `s0`.
pub fn run_starts(path: &[[f32; 2]], s0: f32) -> Vec<(usize, usize, f32)> {
    let corners = corner_indices(path);
    let mut bounds = vec![0];
    bounds.extend(corners);
    bounds.push(path.len().saturating_sub(1));
    let mut out = Vec::new();
    let mut u = s0;
    for w in bounds.windows(2) {
        out.push((w[0], w[1], u));
        let len: f32 =
            path[w[0]..=w[1]].windows(2).map(|q| (q[1][0] - q[0][0]).hypot(q[1][1] - q[0][1])).sum();
        u += len + RUN_GAP_U;
    }
    out
}

/// How a run ends: a free wall end (toothed), a corner (index, for the interlock parity), or the seam of a loop
/// without corners (each course closes at its own point, so the seam never lines up).
#[derive(Clone, Copy, Debug, PartialEq)]
enum RunEnd {
    Free,
    Corner(usize),
    Seam,
}

/// One straight-ish run of a wall between corners.
struct Run {
    curve: CatmullRom,
    len: f32,
    profile: GroundProfile,
    /// Absolute u of the run's start.
    u0: f32,
    /// A whole loop without corners: positions past either end wrap around.
    wrap: bool,
    /// A building's level course base (the lowest ground around the loop, plus its elevation), instead of following
    /// the ground.
    level: Option<f32>,
    /// A building lifted off the ground: its bottom course starts at the base instead of reaching into the ground.
    floating: bool,
}

impl Run {
    /// Course base at local arc length `s`.
    fn base(&self, s: f32) -> f32 {
        self.level.unwrap_or_else(|| self.profile.base(s))
    }

    /// Position and unit tangent at arc length `s`, continued straight past both ends (corner bricks reach a
    /// little beyond the corner), or around the loop.
    fn frame(&self, s: f32) -> (Vec3, Vec3) {
        if self.wrap {
            return self.curve.frame_at_length(s.rem_euclid(self.len));
        }
        if s < 0.0 {
            let (p, t) = self.curve.frame_at_length(0.0);
            (p + t * s, t)
        } else if s > self.len {
            let (p, t) = self.curve.frame_at_length(self.len);
            (p + t * (s - self.len), t)
        } else {
            self.curve.frame_at_length(s)
        }
    }
}

/// Lay the bricks of `wall` on the ground `ground(x, z)`. `None` for a degenerate path (fewer than two points or
/// shorter than a brick). The path is cut into runs at its corners; at each corner the courses interlock: on
/// alternate courses one run passes through the corner (its end stone shows on both faces) and the other butts
/// against it.
pub fn wall_bricks(wall: &WallIntent, ground: &(dyn Fn(f32, f32) -> f32 + Sync)) -> Option<Vec<Brick>> {
    wall_bricks_on(wall, ground, &|_, _| 0.0)
}

/// [`wall_bricks`] with the path raster `path(x, z)` (0..1): where a path crosses the wall it opens — an arch
/// (straight jambs, a round head, a ring of wedge stones, the courses above following the ring) when the wall is
/// tall enough, a plain gap otherwise (clean room BUILDING_SYSTEM §7-9: the path raster is sampled along walls).
pub fn wall_bricks_on(
    wall: &WallIntent,
    ground: &(dyn Fn(f32, f32) -> f32 + Sync),
    path: &(dyn Fn(f32, f32) -> f32 + Sync),
) -> Option<Vec<Brick>> {
    let runs = wall_runs(wall, ground, path)?;
    let laid: Vec<Vec<Brick>> = runs.par_iter().map(|r| r.lay(wall)).collect();
    Some(laid.concat())
}

/// What a building's bricks depend on beyond one run: the whole loop, its level base and eave top, the roof
/// intent and the thickness (the roof and the gable walls under it follow from these).
#[derive(Clone, Debug, PartialEq)]
struct LoopSig {
    points: Vec<[f32; 2]>,
    base: u32,
    eave: u32,
    roof: Option<gouache_world::RoofIntent>,
    thick: u32,
}

/// The highest a run's courses may rise (y above its base) at absolute u: the underside of the roof over the
/// wall, sampled every 5 cm, and where it peaks (a course is cut there, so each brick's top follows one slope).
struct Ceiling {
    u0: f32,
    v: Vec<f32>,
    peaks: Vec<f32>,
}

const CEILING_STEP: f32 = 0.05;

impl Ceiling {
    fn at(&self, u: f32) -> f32 {
        GroundProfile::lerp(&self.v, CEILING_STEP, u - self.u0)
    }

    fn max(&self) -> f32 {
        self.v.iter().copied().fold(f32::MIN, f32::max)
    }
}

/// One run of a wall (corner to corner) ready to lay: what its bricks depend on — the wall's seed, height and
/// thickness, the run's points, place along the wall and place among the runs, the ground sampled under it and the
/// openings the paths cut into it — so a run whose `RunPrep` is unchanged keeps its bricks
/// ([`RunPrep::same_bricks`]). Cheap next to laying it. A building's roof is one more `RunPrep` after its runs.
pub struct RunPrep {
    /// Index among the wall's runs (the roof comes after them).
    pub index: usize,
    ends: (RunEnd, RunEnd),
    seed: u32,
    /// Course height range: the wall body (to the eaves of a building, from its level base).
    height: f32,
    thick: f32,
    points: Vec<[f32; 2]>,
    run: Option<Run>,
    openings: Vec<Opening>,
    /// Buildings: the loop the run belongs to, the roof over it (for the roof prep: its tiles; for a run: the
    /// ceiling its gable courses stop under), and whether the top is crenellated.
    sig: Option<LoopSig>,
    roof: Option<std::sync::Arc<crate::roof::RoofPlan>>,
    ceiling: Option<Ceiling>,
    crown: bool,
}

impl RunPrep {
    /// Which run this is: (wall seed, index among its runs, start along the wall as bits). Pieces cut from one wall
    /// share its seed but start elsewhere.
    pub fn key(&self) -> (u32, usize, u32) {
        (self.seed, self.index, self.run.as_ref().map_or(u32::MAX, |r| r.u0.to_bits()))
    }

    /// Whether laying this run gives exactly the bricks `o` gave.
    pub fn same_bricks(&self, o: &Self) -> bool {
        let op = |a: &Opening, b: &Opening| {
            a.c.to_bits() == b.c.to_bits() && a.hw.to_bits() == b.hw.to_bits() && a.arch == b.arch
        };
        let run = match (&self.run, &o.run) {
            (Some(a), Some(b)) => {
                a.u0.to_bits() == b.u0.to_bits() && a.wrap == b.wrap && a.profile.raw == b.profile.raw
            }
            (None, None) => true,
            _ => false,
        };
        self.index == o.index
            && self.ends == o.ends
            && self.seed == o.seed
            && self.height.to_bits() == o.height.to_bits()
            && self.thick.to_bits() == o.thick.to_bits()
            && self.crown == o.crown
            && run
            && self.points == o.points
            && self.sig == o.sig
            && self.openings.len() == o.openings.len()
            && self.openings.iter().zip(&o.openings).all(|(a, b)| op(a, b))
    }

    /// Lay the run (its arch rings included), or the roof's tiles.
    pub fn lay(&self, wall: &WallIntent) -> Vec<Brick> {
        let Some(run) = &self.run else {
            return self.roof.as_ref().map(|r| r.tiles()).unwrap_or_default();
        };
        let mut bricks = Vec::new();
        let mut ys = course_heights(self.height, self.seed);
        let eave_courses = ys.len() - 1;
        // Gable walls rise in more courses up to the roof.
        if let Some(c) = &self.ceiling {
            let top = c.max();
            let mut k = ys.len() as u32;
            while let Some(&last) = ys.last()
                && last < top - 0.06
            {
                ys.push(last + COURSE_H * (0.9 + 0.2 * h01(hk(self.seed, k, 0, 0x6ab1))));
                k += 1;
            }
        }
        let r = self.index;
        let lay = Lay {
            ys: &ys,
            eave_courses,
            thick: self.thick,
            ceiling: self.ceiling.as_ref(),
            crown: self.crown,
        };
        lay_run(&mut bricks, wall, run, self.ends, &lay, &self.openings);
        for (j, o) in self.openings.iter().enumerate() {
            arch_stones(&mut bricks, wall, run, o, self.thick, 900 + (r as u32) * 16 + j as u32);
        }
        bricks
    }
}

/// Corners of a closed loop: vertices (any, the first included) turning by more than `CORNER_DEG`.
fn loop_corner_indices(path: &[[f32; 2]]) -> Vec<usize> {
    let n = path.len();
    (0..n)
        .filter(|&i| {
            let (a, b, c) = (path[(i + n - 1) % n], path[i], path[(i + 1) % n]);
            let d0 = [b[0] - a[0], b[1] - a[1]];
            let d1 = [c[0] - b[0], c[1] - b[1]];
            let (l0, l1) = (d0[0].hypot(d0[1]), d1[0].hypot(d1[1]));
            l0 > 1e-4
                && l1 > 1e-4
                && ((d0[0] * d1[0] + d0[1] * d1[1]) / (l0 * l1)).clamp(-1.0, 1.0).acos().to_degrees()
                    > CORNER_DEG
        })
        .collect()
}

/// One run's points, its start along the wall (absolute u) and its ends.
type RunSpan = (Vec<[f32; 2]>, f32, (RunEnd, RunEnd));

/// The runs of a closed loop: (points, start along the wall, ends). Corner to corner around the loop (the last
/// run ends at the first corner, with the parity that interlocks it), or one run round a loop without corners.
fn loop_runs(path: &[[f32; 2]], s0: f32) -> Vec<RunSpan> {
    let n = path.len();
    let corners = loop_corner_indices(path);
    let len =
        |p: &[[f32; 2]]| -> f32 { p.windows(2).map(|q| (q[1][0] - q[0][0]).hypot(q[1][1] - q[0][1])).sum() };
    if corners.is_empty() {
        let mut pts = path.to_vec();
        pts.push(path[0]);
        return vec![(pts, s0, (RunEnd::Seam, RunEnd::Seam))];
    }
    let m = corners.len();
    let mut out = Vec::with_capacity(m);
    let mut u = s0;
    for c in 0..m {
        let (a, b) = (corners[c], corners[(c + 1) % m]);
        let steps = if b > a { b - a } else { b + n - a };
        let pts: Vec<[f32; 2]> = (0..=steps).map(|k| path[(a + k) % n]).collect();
        let end = if c + 1 == m { RunEnd::Corner(0) } else { RunEnd::Corner(c + 1) };
        let l = len(&pts);
        out.push((pts, u, (RunEnd::Corner(c), end)));
        u += l + RUN_GAP_U;
    }
    out
}

/// The runs of `wall` on the ground and paths (in parallel). `None` for a degenerate path (fewer than two points or
/// shorter than a brick). A closed loop with a roof is a building: its courses are level from the lowest ground
/// around it, its top is level at the highest ground plus the wall height (the eaves), gable walls rise under the
/// roof, and the roof follows the runs as one more `RunPrep`.
pub fn wall_runs(
    wall: &WallIntent,
    ground: &(dyn Fn(f32, f32) -> f32 + Sync),
    path: &(dyn Fn(f32, f32) -> f32 + Sync),
) -> Option<Vec<RunPrep>> {
    if wall.path.len() < 2 {
        return None;
    }
    let seed = wall.seed;
    let height = wall.height.clamp(COURSE_H * 2.0, 12.0);
    let thick = wall.thickness.clamp(0.15, 2.0);
    let closed = wall.closed && wall.path.len() >= 3;
    let total: f32 = wall.path.windows(2).map(|q| (q[1][0] - q[0][0]).hypot(q[1][1] - q[0][1])).sum();
    if total < BRICK_L * 0.6 || !total.is_finite() {
        return None;
    }
    let runs: Vec<RunSpan> = if closed {
        loop_runs(&wall.path, wall.s0)
    } else {
        let starts = run_starts(&wall.path, wall.s0);
        let last = starts.len() - 1;
        starts
            .iter()
            .enumerate()
            .map(|(r, &(i0, i1, u0))| {
                let start = if r == 0 { RunEnd::Free } else { RunEnd::Corner(r) };
                let end = if r == last { RunEnd::Free } else { RunEnd::Corner(r + 1) };
                (wall.path[i0..=i1].to_vec(), u0, (start, end))
            })
            .collect()
    };
    // A building: level base and eaves from the ground around the loop (centre and both faces).
    let building = closed && wall.roof_intent().is_some();
    let (level, eave) = if building {
        let n = wall.path.len();
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for i in 0..n {
            let (a, b) = (Vec2::from(wall.path[i]), Vec2::from(wall.path[(i + 1) % n]));
            let nrm = (b - a).normalize_or(Vec2::X).perp() * (0.5 * thick);
            let k = ((a.distance(b) / GROUND_STEP).ceil() as usize).max(1);
            for j in 0..k {
                let q = a.lerp(b, j as f32 / k as f32);
                for o in [Vec2::ZERO, nrm, -nrm] {
                    let g = ground(q.x + o.x, q.y + o.y);
                    lo = lo.min(g);
                    hi = hi.max(g);
                }
            }
        }
        let e = wall.elevation.clamp(-20.0, 50.0);
        (Some(lo + e), Some(hi + e + height))
    } else {
        (None, None)
    };
    let roof = eave.and_then(|e| crate::roof::plan(wall, e)).map(std::sync::Arc::new);
    let sig = building.then(|| LoopSig {
        points: wall.path.clone(),
        base: level.unwrap_or(0.0).to_bits(),
        eave: eave.unwrap_or(0.0).to_bits(),
        roof: wall.roof_intent(),
        thick: thick.to_bits(),
    });
    let crown = roof.is_none();
    let body = match (level, eave) {
        (Some(b), Some(e)) => e - b,
        _ => height,
    };
    let nruns = runs.len();
    let preps: Vec<Option<RunPrep>> = runs
        .into_par_iter()
        .enumerate()
        .map(|(r, (points, u0, ends))| {
            let pts: Vec<Vec3> = points.iter().map(|p| Vec3::new(p[0], 0.0, p[1])).collect();
            let curve = CatmullRom::new(&pts)?;
            let len = curve.length();
            if len < 1e-3 || !len.is_finite() {
                return None;
            }
            let wrap = ends.0 == RunEnd::Seam;
            let profile = if level.is_some() {
                GroundProfile::new_loop(
                    &curve,
                    len,
                    if wrap { 1.5 * BRICK_L } else { 0.0 },
                    0.5 * thick,
                    ground,
                )
            } else {
                GroundProfile::new(&curve, len, ground)
            };
            let run = Run {
                curve,
                len,
                profile,
                u0,
                wrap,
                level,
                floating: level.is_some() && wall.elevation > 0.0,
            };
            let openings = find_openings(&run, path, body.min(height));
            let ceiling = match (&roof, level) {
                (Some(rf), Some(base)) => {
                    let half_t = 0.5 * thick;
                    let (s_lo, s_hi) =
                        if wrap { (0.0, len + 1.5 * BRICK_L) } else { (-half_t, len + half_t) };
                    let n = ((s_hi - s_lo) / CEILING_STEP).ceil() as usize + 1;
                    let v: Vec<f32> = (0..n)
                        .map(|i| {
                            let (p, t) = run.frame(s_lo + i as f32 * CEILING_STEP);
                            let nrm = Vec2::new(-t.z, t.x).normalize_or(Vec2::Y);
                            rf.wall_top(Vec2::new(p.x, p.z), nrm, half_t) - base
                        })
                        .collect();
                    let peaks = (1..n.saturating_sub(1))
                        .filter(|&i| v[i] > v[i - 1] + 1e-4 && v[i] >= v[i + 1] && v[i] > body + 0.06)
                        .map(|i| u0 + s_lo + i as f32 * CEILING_STEP)
                        .collect();
                    Some(Ceiling { u0: u0 + s_lo, v, peaks })
                }
                _ => None,
            };
            Some(RunPrep {
                index: r,
                ends,
                seed,
                height: body,
                thick,
                points,
                run: Some(run),
                openings,
                sig: sig.clone(),
                roof: None,
                ceiling,
                crown,
            })
        })
        .collect();
    let mut out: Vec<RunPrep> = preps.into_iter().flatten().collect();
    if let Some(rf) = roof {
        out.push(RunPrep {
            index: nruns,
            ends: (RunEnd::Seam, RunEnd::Seam),
            seed,
            height: body,
            thick,
            points: wall.path.clone(),
            run: None,
            openings: Vec::new(),
            sig,
            roof: Some(rf),
            ceiling: None,
            crown: false,
        });
    }
    Some(out)
}

/// How to lay a run's courses: the seam heights (above the base), how many reach the eaves (the rest rise under a
/// roof's ceiling: gable walls), the thickness, and whether a crenellated crown tops the wall.
struct Lay<'a> {
    ys: &'a [f32],
    eave_courses: usize,
    thick: f32,
    ceiling: Option<&'a Ceiling>,
    crown: bool,
}

/// Lay one run's courses and crown.
fn lay_run(
    out: &mut Vec<Brick>,
    wall: &WallIntent,
    run: &Run,
    (start, end): (RunEnd, RunEnd),
    how: &Lay<'_>,
    openings: &[Opening],
) {
    let (ys, thick) = (how.ys, how.thick);
    let seed = wall.seed;
    let courses = ys.len() - 1;
    let top_course = courses;
    let (u_a, u_b) = (run.u0, run.u0 + run.len);
    // Free ends are toothed: alternate courses stop short by most of half a brick.
    let tooth = |k: usize, e: u32| {
        if k % 2 == 1 && k < courses {
            BRICK_L * (0.38 + 0.14 * h01(hk(seed, k as u32, e as i32, 0x7007)))
        } else {
            0.0
        }
    };
    // Round a loop without corners, each course closes at its own point (the run wraps past its end).
    let seam = |k: usize| BRICK_L * (0.1 + 0.8 * h01(hk(seed, k as u32, 0, 0x5ea)));
    // Extent of course k at each end and whether that end is open (a free end, or the run passing through a corner).
    let ends = |k: usize| -> (f32, bool, f32, bool) {
        let half_t = 0.5 * thick;
        let (a, oa) = match start {
            RunEnd::Free => (u_a + tooth(k, 0), true),
            // This run passes through on courses of one parity, the previous run on the other.
            RunEnd::Corner(c) if (k + c) % 2 == 1 => (u_a - half_t, true),
            RunEnd::Corner(_) => (u_a + half_t, false),
            RunEnd::Seam => (u_a + seam(k), false),
        };
        let (b, ob) = match end {
            RunEnd::Free => (u_b - tooth(k, 1), true),
            RunEnd::Corner(c) if (k + c).is_multiple_of(2) => (u_b + half_t, true),
            RunEnd::Corner(_) => (u_b - half_t, false),
            RunEnd::Seam => (u_b + seam(k), false),
        };
        (a, oa, b, ob)
    };
    let mut lay = |k: usize, y0: &dyn Fn(f32) -> f32, y1: &dyn Fn(f32) -> f32, crown: bool| {
        let (a0, oa0, b0, ob0) = ends(k);
        // Openings cut the course into segments: gaps through every course, arches below their springs. The cut
        // faces are open (the jambs).
        let mut segs = vec![(a0, oa0, b0, ob0)];
        for o in openings {
            let cut = match o.arch {
                None => true,
                Some((spring, _)) => !crown && ys[k] < spring - 0.02,
            };
            if !cut {
                continue;
            }
            let (h0, h1) = (o.c - o.hw, o.c + o.hw);
            segs = segs
                .into_iter()
                .flat_map(|(a, oa, b, ob)| {
                    if h1 <= a || h0 >= b {
                        vec![(a, oa, b, ob)]
                    } else {
                        vec![(a, oa, h0, true), (h1, true, b, ob)]
                    }
                })
                .collect();
        }
        // Gable courses are cut where the roof over them peaks, so each brick's top follows one slope.
        let ceiling = how.ceiling.filter(|_| !crown && k >= how.eave_courses);
        if let Some(c) = ceiling {
            for &pk in &c.peaks {
                segs = segs
                    .into_iter()
                    .flat_map(|(a, oa, b, ob)| {
                        if pk <= a + 0.1 || pk >= b - 0.1 {
                            vec![(a, oa, b, ob)]
                        } else {
                            vec![(a, oa, pk, false), (pk, false, b, ob)]
                        }
                    })
                    .collect();
            }
        }
        // No slivers: a brick is never much narrower than it is tall (clean room BRICK_SHAPE §4).
        let min_len = if crown { 0.6 * BRICK_L } else { 0.62 * BRICK_L };
        for (a, open_a, b, open_b) in segs {
            if b - a < 0.05 {
                continue;
            }
            // Thick walls: several layers across the depth, each with its own joint lattice (joints do not line up
            // through the wall). Merlons and free ends do not match layer to layer either: each layer cuts its own
            // merlon blocks over the shared merlon stretches, and stops at its own point at a toothed end.
            let nl = layers(thick);
            let depth = thick / nl as f32;
            for l in 0..nl {
                let sl = if l == 0 { seed } else { hash_u32(seed ^ 0x1a7e_0000 ^ l as u32) };
                let off = -0.5 * thick + (l as f32 + 0.5) * depth;
                // Each layer's own stopping point at a free (toothed) end: up to a third of a block either way.
                let shift = |e: u32| {
                    if l == 0 { 0.0 } else { (h01(hk(sl, k as u32, e as i32, 0x70e)) - 0.5) * 0.66 * BRICK_L }
                };
                let free_a = open_a && matches!(start, RunEnd::Free) && a < u_a + 0.6 * BRICK_L;
                let free_b = open_b && matches!(end, RunEnd::Free) && b > u_b - 0.6 * BRICK_L;
                let a = if free_a { (a + shift(0)).max(u_a) } else { a };
                let b = if free_b { (b + shift(1)).min(u_b) } else { b };
                if b - a < 0.05 {
                    continue;
                }
                // An inner layer of a thick wall is boxed in under the top course: neither face, nor the top
                // (the course above), nor the bottom shows; only its open ends (wall ends, jambs, corners passed
                // through) and bricks reaching over an arch do. The rest is never laid.
                let inner = l > 0 && l + 1 < nl && !crown && k + 1 < top_course;
                // Under a roof, each brick is trimmed to the room under the ceiling (and split where the ceiling
                // crosses its top): (key course, key index, start, end, top follows the ceiling, start cut, end cut).
                let mut pieces: Vec<(u32, i32, f32, f32, bool, bool, bool)> = Vec::new();
                for (i, ua, ub) in course_spans(sl, k as u32, a, b, min_len) {
                    let Some(c) = ceiling else {
                        pieces.push((k as u32, i, ua, ub, false, false, false));
                        continue;
                    };
                    let room = |u: f32| c.at(u) - y0(u) - 0.06;
                    let (ga, gb) = (room(ua), room(ub));
                    if ga <= 0.0 && gb <= 0.0 {
                        continue;
                    }
                    let cut = |g0: f32, g1: f32| g0 / (g0 - g1);
                    let pa = if ga < 0.0 { ua + (ub - ua) * cut(ga, gb) } else { ua };
                    let pb = if gb < 0.0 { ua + (ub - ua) * cut(ga, gb) } else { ub };
                    if pb - pa < 0.06 {
                        continue;
                    }
                    let over = |u: f32| c.at(u) - y1(u);
                    let (ha, hb) = (over(pa), over(pb));
                    let (ca, cb) = (pa > ua + 1e-4, pb < ub - 1e-4);
                    if (ha >= 0.0) == (hb >= 0.0) {
                        pieces.push((k as u32, i, pa, pb, ha < 0.0, ca, cb));
                        continue;
                    }
                    let x = pa + (pb - pa) * cut(ha, hb);
                    if x - pa < 0.06 || pb - x < 0.06 {
                        // Too short to split: the chord of the lower of the two tops stays under the roof.
                        pieces.push((k as u32, i, pa, pb, true, ca, cb));
                    } else {
                        pieces.push((k as u32, i, pa, x, ha < 0.0, ca, false));
                        pieces.push((k as u32 + 512, i, x, pb, hb < 0.0, false, cb));
                    }
                }
                for (kk, i, ua, ub, under, cut_a, cut_b) in pieces {
                    let y1: &dyn Fn(f32) -> f32 = if under {
                        &move |u: f32| {
                            let c = ceiling.map_or(f32::MAX, |c| c.at(u));
                            y1(u).min(c)
                        }
                    } else {
                        y1
                    };
                    let h = hk(sl, k as u32, i, 0xb1c ^ l as u32);
                    let h = if kk == k as u32 { h } else { hash_u32(h ^ 0x5b17) };
                    // Crenellations: merlons one or two bricks wide with one-brick gaps, the pattern shifting.
                    if crown && (!merlon_at(seed, k as u32, 0.5 * (ua + ub)) || ub - ua < min_len) {
                        continue;
                    }
                    // Over an arch: a brick wholly inside the ring or the opening is left out; one reaching into it has its
                    // underside follow the ring's outer curve.
                    let mut arch = None;
                    if !crown {
                        let um = 0.5 * (ua + ub);
                        let mut skip = false;
                        for o in openings {
                            let Some((spring, top)) = o.arch else { continue };
                            if ys[k] < spring - 0.02 {
                                continue;
                            }
                            let (rx, ry) = (o.hw + RING, top + RING - spring);
                            let out = |u: f32| {
                                let d = (u - o.c) / rx;
                                if d.abs() < 1.0 {
                                    spring + ry * (1.0 - d * d).sqrt()
                                } else {
                                    f32::NEG_INFINITY
                                }
                            };
                            if ub < o.c - rx || ua > o.c + rx {
                                continue;
                            }
                            if [ua, um, ub].iter().all(|&u| y1(u) <= out(u) + 0.04) {
                                skip = true;
                                break;
                            }
                            if [ua, um, ub].iter().any(|&u| y0(u) < out(u)) {
                                arch = Some([o.c - um, rx, spring, top + RING, 0.5 * (y0(um) + y1(um))]);
                            }
                        }
                        if skip {
                            continue;
                        }
                    }
                    let (at_a, at_b) = (ua <= a + 1e-4, ub >= b - 1e-4);
                    let (open_a, open_b) = (open_a || cut_a, open_b || cut_b);
                    let (at_a, at_b) = (at_a || cut_a, at_b || cut_b);
                    if inner && arch.is_none() && !under && !(at_a && open_a) && !(at_b && open_b) {
                        continue;
                    }
                    let (sa, sb) = (ua - run.u0, ub - run.u0);
                    let sm = 0.5 * (sa + sb);
                    // Each brick is straight: centre half way along the curve, axis along the chord between its ends.
                    let (p, t_mid) = run.frame(sm);
                    let (pa, _) = run.frame(sa);
                    let (pb, _) = run.frame(sb);
                    let chord = Vec3::new(pb.x - pa.x, 0.0, pb.z - pa.z);
                    let t = chord.normalize_or(Vec3::new(t_mid.x, 0.0, t_mid.z).normalize_or(Vec3::X));
                    let nrm = Vec3::new(-t.z, 0.0, t.x);
                    let um = 0.5 * (ua + ub);
                    let base = run.base(sm);
                    let lowest = run.profile.lowest(sa, sb);
                    let bottom = if k == 0 && !run.floating { lowest - BURY } else { base + y0(um) };
                    let top = base + y1(um);
                    // A level (building) course passing under higher ground is buried: not laid.
                    if top - bottom < 0.05 || (run.level.is_some() && top < lowest) {
                        continue;
                    }
                    // Bend with the seams and the ground across the brick (sheared, not turned).
                    let slope = |f: &dyn Fn(f32) -> f32| (f(ub) - f(ua)) / (ub - ua);
                    let ground_slope = (run.base(sb) - run.base(sa)) / (sb - sa).max(1e-3);
                    let shear = [
                        if k == 0 { 0.0 } else { (slope(y0) + ground_slope).clamp(-1.5, 1.5) },
                        (slope(y1) + ground_slope).clamp(-1.5, 1.5),
                    ];
                    let roll = (h01(hash_u32(h ^ 3)) - 0.5) * 0.03;
                    let yaw = -t.z.atan2(t.x) + (h01(hash_u32(h ^ 4)) - 0.5) * 0.05;
                    let pitch = (h01(hash_u32(h ^ 5)) - 0.5) * 0.03;
                    let rot = Quat::from_rotation_y(yaw)
                        * Quat::from_rotation_z(roll)
                        * Quat::from_rotation_x(pitch);
                    // An occasional brick juts out of one face; the rest sit a few millimetres in or out.
                    let r = h01(hash_u32(h ^ 6));
                    // Outer layers jut outwards only; inner layers of a thick wall stay put.
                    let side = match (nl, l) {
                        (1, _) => {
                            if h01(hash_u32(h ^ 7)) < 0.5 {
                                -1.0
                            } else {
                                1.0
                            }
                        }
                        (_, 0) => -1.0,
                        (n, l) if l == n - 1 => 1.0,
                        _ => 0.0,
                    };
                    let jut = if r < 0.25 {
                        side * (0.01 + 0.022 * h01(hash_u32(h ^ 8)))
                    } else {
                        (r - 0.6) * 0.014 * side.abs().max(f32::from(u8::from(nl == 1)))
                    };
                    let half = Vec3::new(
                        0.5 * chord.length().max(0.5 * (ub - ua)) + 0.5 * OVERLAP
                            - 0.5 * GAP * h01(hash_u32(h ^ 9)),
                        0.5 * (top - bottom) - 0.5 * GAP,
                        if nl == 1 {
                            0.5 * thick * (0.93 + 0.07 * h01(hash_u32(h ^ 10)))
                        } else {
                            0.5 * depth * (0.95 + 0.05 * h01(hash_u32(h ^ 10))) - 0.5 * GAP
                        },
                    )
                    .max(Vec3::splat(0.02));
                    let center = Vec3::new(p.x, 0.5 * (top + bottom), p.z) + nrm * (off + jut);
                    // Mortar: reaches well past the brick into its neighbours (sideways and down; up only where a
                    // course sits on top), hidden behind their faces, so small turns and tilts never open a slit; it
                    // never juts with the brick. Sideways it reaches only towards a neighbour; at an open end it stays
                    // inside the brick's rounded edge (a square mortar corner would poke through the bevel). End bricks
                    // of a course reach up and down only to the middle of the joint (the toothed end is open there).
                    // Merlons have none: they rest on the top course.
                    let end = (at_a && open_a) || (at_b && open_b);
                    let reach = 0.5 * GAP + if end { 0.004 } else { 0.02 };
                    let joint = 0.5 * (ub - ua) - half.x + 0.02;
                    let inside = -0.04;
                    let left = if crown || (at_a && open_a) { inside } else { joint };
                    let right = if crown || (at_b && open_b) { inside } else { joint };
                    let up = if crown || under || k + 1 == top_course { -0.02 } else { reach };
                    let down = if k == 0 { 0.0 } else { reach };
                    let mortar = (
                        // Centred on the wall, whatever layer carries it.
                        Vec3::new(0.5 * (right - left), 0.5 * (up - down), -(off + jut)),
                        // Behind the thinnest, most set-back brick face (depth ×0.93, up to 3.2 cm recess, 5 mm skew).
                        Vec3::new(
                            half.x + 0.5 * (left + right),
                            half.y + 0.5 * (up + down),
                            0.5 * thick * 0.93 - 0.037 - MORTAR_INSET,
                        ),
                    );
                    // One full-depth mortar box per course span (carried by the first layer).
                    let mortar =
                        if crown || arch.is_some() || l > 0 { (Vec3::ZERO, Vec3::ZERO) } else { mortar };
                    let open = [crown || (at_a && open_a), crown || (at_b && open_b)];
                    out.push(Brick {
                        key: (kk, i * 4 + l as i32),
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
                        } else if under || k + 1 == top_course {
                            0.25
                        } else {
                            0.6
                        },
                        mortar,
                        open,
                        arch,
                        taper: 1.0,
                        nudge: Vec3::ONE,
                        trim: None,
                    });
                }
            }
        }
    };
    // The seam wave fades out towards corners, so both runs' courses meet level there.
    let fade = |u: f32| {
        let f = |d: f32| (d / 0.9).clamp(0.0, 1.0);
        let joined = |e: RunEnd| matches!(e, RunEnd::Corner(_) | RunEnd::Seam);
        let a = if joined(start) { f(u - u_a) } else { 1.0 };
        let b = if joined(end) { f(u_b - u) } else { 1.0 };
        // ... and around openings, so the arch sits in level courses.
        let o = openings.iter().map(|o| f((u - o.c).abs() - o.hw - RING - 0.3)).fold(1.0f32, f32::min);
        a.min(b).min(o)
    };
    let wave = |k: usize, u: f32| seam_wave(seed, k, u) * fade(u);
    for k in 0..courses {
        let y0 = |u: f32| ys[k] + wave(k, u);
        let y1 = |u: f32| ys[k + 1] + wave(k + 1, u);
        lay(k, &y0, &y1, false);
    }
    if !how.crown {
        return;
    }
    // Crown: one course of merlons on the top seam.
    let crown_h = COURSE_H * (0.95 + 0.15 * h01(hk(seed, courses as u32, 0, 0xc0)));
    // Merlons rest directly on the top course (no mortar bed): their bottom drops by the joint.
    let y0 = |u: f32| ys[courses] + wave(courses, u) - GAP;
    let y1 = |u: f32| ys[courses] + wave(courses, u) + crown_h;
    lay(courses, &y0, &y1, true);
}

/// Deepest single block across a wall (m): thicker walls are laid in several layers (wythes).
const MAX_BLOCK_DEPTH: f32 = 0.5;

/// Number of block layers across a wall of thickness `thick`.
fn layers(thick: f32) -> usize {
    ((thick / MAX_BLOCK_DEPTH).ceil() as usize).clamp(1, 4)
}

/// Width of the ring of wedge stones over an arch (m).
const RING: f32 = 0.22;

/// An opening where a path crosses a run: centre (absolute u), half-width, and for an arch its spring and crown
/// heights above the course base (`None`: a plain gap through every course).
#[derive(Clone, Copy, Debug)]
struct Opening {
    c: f32,
    hw: f32,
    arch: Option<(f32, f32)>,
}

/// Where the path raster crosses a run (sampled every 10 cm at the wall's centre line, > 0.5 = path), the
/// openings: each a little wider than the path (half-width 0.45-1.6 m), an arch in walls of 1.1 m or more (crown
/// 0.3 m under the wall top, round head of about the half-width), a gap in lower walls. Openings too close to a run
/// end are skipped.
fn find_openings(run: &Run, path: &(dyn Fn(f32, f32) -> f32 + Sync), height: f32) -> Vec<Opening> {
    let step = 0.1;
    let n = (run.len / step) as usize;
    let mut spans: Vec<(f32, f32)> = Vec::new();
    let mut cur: Option<f32> = None;
    for i in 0..=n {
        let s = i as f32 * step;
        let (p, _) = run.frame(s);
        let on = path(p.x, p.z) > 0.5;
        match (on, cur) {
            (true, None) => cur = Some(s),
            (false, Some(s0)) => {
                spans.push((s0, s));
                cur = None;
            }
            _ => {}
        }
    }
    if let Some(s0) = cur {
        spans.push((s0, run.len));
    }
    let mut merged: Vec<(f32, f32)> = Vec::new();
    for sp in spans {
        match merged.last_mut() {
            Some(last) if sp.0 - last.1 < 0.3 => last.1 = sp.1,
            _ => merged.push(sp),
        }
    }
    merged
        .into_iter()
        .filter_map(|(s0, s1)| {
            let hw = (0.5 * (s1 - s0) + 0.15).clamp(0.45, 1.6);
            let c = 0.5 * (s0 + s1);
            if c - hw - RING < 0.4 || c + hw + RING > run.len - 0.4 {
                return None;
            }
            let arch = (height >= 1.1).then(|| {
                let top = (height - 0.3).min(2.0 * hw + 1.2);
                let spring = (top - 0.95 * hw).max(0.35 * top);
                (spring, top)
            });
            Some(Opening { c: run.u0 + c, hw, arch })
        })
        .collect()
}

/// The ring of wedge stones over an arch opening: an odd number of stones (a keystone at the crown) along the
/// half-ellipse between the inner curve (the opening) and the outer one, each turned to the ring's radius.
fn arch_stones(out: &mut Vec<Brick>, wall: &WallIntent, run: &Run, o: &Opening, thick: f32, course: u32) {
    let Some((spring, top)) = o.arch else { return };
    let (a, b) = (o.hw, top - spring);
    let pt = |th: f32, grow: f32| Vec2::new((a + grow) * th.cos(), spring + (b + grow) * th.sin());
    let mid_len = std::f32::consts::PI * 0.5 * (a + b + RING);
    let mut n = ((mid_len / 0.2).round() as usize).max(5);
    if n.is_multiple_of(2) {
        n += 1;
    }
    let c_local = o.c - run.u0;
    for i in 0..n {
        let (th0, th1) =
            (std::f32::consts::PI * i as f32 / n as f32, std::f32::consts::PI * (i + 1) as f32 / n as f32);
        let thm = 0.5 * (th0 + th1);
        let (pin, pout) = (pt(thm, 0.0), pt(thm, RING));
        let mid = 0.5 * (pin + pout);
        let radial = (pout - pin).normalize_or(Vec2::Y);
        // Wedge (voussoir): as long as the ring's outside, narrower on the inside, joints along the radius.
        let len_out = pt(th0, RING).distance(pt(th1, RING));
        let len_in = pt(th0, 0.0).distance(pt(th1, 0.0));
        let h = hk(wall.seed, course, i as i32, 0xa7c);
        // On the wall's own curve at this stone, turned to the wall there (curved walls keep the ring in the wall).
        let base = run.base(c_local + mid.x);
        let (pw, tw) = run.frame(c_local + mid.x);
        let t = Vec3::new(tw.x, 0.0, tw.z).normalize_or(Vec3::X);
        let nrm = Vec3::new(-t.z, 0.0, t.x);
        let centre = Vec3::new(pw.x, base + mid.y, pw.z);
        let angle = radial.y.atan2(radial.x) - std::f32::consts::FRAC_PI_2;
        let rot = Quat::from_rotation_y(-t.z.atan2(t.x)) * Quat::from_rotation_z(angle);
        let key_stone = i == n / 2;
        let nl = layers(thick);
        let depth = thick / nl as f32;
        for l in 0..nl {
            let off = -0.5 * thick + (l as f32 + 0.5) * depth;
            let half = Vec3::new(
                0.5 * len_out + 0.5 * OVERLAP - 0.5 * GAP,
                0.5 * RING * if key_stone { 1.15 } else { 1.0 } - 0.5 * GAP,
                if nl == 1 { 0.5 * thick * 0.97 } else { 0.5 * depth - 0.5 * GAP },
            );
            let h = if l == 0 { h } else { hash_u32(h ^ l as u32) };
            let c = brick_color(h);
            out.push(Brick {
                key: (course, i as i32 * 4 + l as i32),
                center: centre + nrm * off,
                half,
                rot,
                shear: [0.0, 0.0],
                color: c.map(|v| (v * 1.04).min(1.0)),
                ground: base,
                seed: h,
                seam_top: 0.3,
                mortar: (Vec3::ZERO, Vec3::ZERO),
                open: [false, false],
                arch: None,
                // At least visibly wedge-shaped, even on wide arches (the extra narrowing is a thin inner joint).
                taper: ((len_in - GAP) / (len_out - GAP).max(1e-3)).clamp(0.3, 0.82),
                nudge: Vec3::ONE,
                trim: None,
            });
        }
    }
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

/// Control points of a chamfer along its edge (widths at both ends and evenly between).
const CHAMFER_CTRL: usize = 4;

/// A hand-dressed block (clean room BRICK_SHAPE §2, §8.1) in the brick's frame: a box whose six flat faces are inset
/// by the chamfers, one chamfer strip per edge whose width wanders between `CHAMFER_CTRL` control widths along the
/// edge (up to a third of the smaller half-size), a small facet at each corner; a chipped corner widens the three
/// chamfers that meet there. Then skewed by per-corner nudges. Every facet is flat.
#[derive(Clone)]
struct BlockShape {
    half: [f32; 3],
    /// Chamfer widths per edge (edges indexed by `edge_index`) at its control points, from the negative end of the
    /// edge's running axis to the positive end.
    width: [[f32; CHAMFER_CTRL]; 12],
    corner: [Vec3; 8],
}

/// A block triangle: corners (local), outward direction of its part, chamfer/corner facet, part index.
type ShapeTri = ([[f32; 3]; 3], [f32; 3], bool, u8);

/// Index of the edge between face (a, sa) and face (b, sb), a < b; it runs along the third axis.
fn edge_index(a: usize, sa: f32, b: usize, sb: f32) -> usize {
    let pair = match (a, b) {
        (0, 1) => 0,
        (0, 2) => 1,
        _ => 2,
    };
    pair * 4 + usize::from(sa > 0.0) * 2 + usize::from(sb > 0.0)
}

impl BlockShape {
    fn new(b: &Brick) -> Self {
        let mut s = Self::from_seed(b.seed, [b.half.x, b.half.y, b.half.z]);
        if b.nudge != Vec3::ONE {
            s.corner = s.corner.map(|c| c * b.nudge);
        }
        s
    }

    /// The block cut for `seed` at half-size `half` (chamfers capped by the half-size).
    fn from_seed(seed: u32, half: [f32; 3]) -> Self {
        let r = |k: u32| h01(hash_u32(seed ^ k.wrapping_mul(0x2545_f491)));
        let mut width = [[0.0; CHAMFER_CTRL]; 12];
        for (pair, (a, bb)) in [(0usize, 1usize), (0, 2), (1, 2)].into_iter().enumerate() {
            let cap = 0.33 * half[a].min(half[bb]);
            for k in 0..4 {
                let e = pair * 4 + k;
                for (c, w) in width[e].iter_mut().enumerate() {
                    let v = r(0x100 + (e * CHAMFER_CTRL + c) as u32);
                    *w = (0.01 + 0.026 * v * v).min(cap);
                }
            }
        }
        // Chipped corners: the three chamfers meeting there are cut much wider at that end.
        for c in 0..8u32 {
            if r(0x200 + 2 * c) >= 0.14 {
                continue;
            }
            let s = [c & 1, c >> 1 & 1, c >> 2 & 1].map(|v| if v == 1 { 1.0f32 } else { -1.0 });
            let chip = 0.025 + 0.02 * r(0x201 + 2 * c);
            for (a, bb, run) in [(0usize, 1usize, 2usize), (0, 2, 1), (1, 2, 0)] {
                let e = edge_index(a, s[a], bb, s[bb]);
                let end = if s[run] > 0.0 { CHAMFER_CTRL - 1 } else { 0 };
                let cap = 0.4 * half[a].min(half[bb]);
                width[e][end] = width[e][end].max(chip.min(cap));
            }
        }
        Self { half, width, corner: Self::corner_nudges(seed) }
    }

    /// The nudges of the block's eight corners (corner c: x = bit 0, y = bit 1, z = bit 2).
    fn corner_nudges(seed: u32) -> [Vec3; 8] {
        let r = |k: u32| h01(hash_u32(seed ^ k.wrapping_mul(0x2545_f491)));
        std::array::from_fn(|c| {
            let k = 0x300 + 3 * c as u32;
            Vec3::new((r(k) - 0.5) * 0.03, (r(k + 1) - 0.5) * 0.024, (r(k + 2) - 0.5) * 0.01)
        })
    }

    /// Chamfer width of an edge at parameter t (0..1 along its running axis).
    fn w(&self, e: usize, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0) * (CHAMFER_CTRL - 1) as f32;
        let i = (x as usize).min(CHAMFER_CTRL - 2);
        let f = x - i as f32;
        self.width[e][i] + (self.width[e][i + 1] - self.width[e][i]) * f
    }

    /// Width of the chamfer between faces (a, sa) and (b, sb) at the end where the running axis has sign `end`.
    fn w_end(&self, a: usize, sa: f32, b: usize, sb: f32, end: f32) -> f32 {
        let (a, sa, b, sb) = if a < b { (a, sa, b, sb) } else { (b, sb, a, sa) };
        self.w(edge_index(a, sa, b, sb), if end > 0.0 { 1.0 } else { 0.0 })
    }

    /// Point of face (a, sa) on its side towards face (b, sb), at parameter t along the side.
    fn side_point(&self, a: usize, sa: f32, b: usize, sb: f32, t: f32) -> [f32; 3] {
        let c = 3 - a - b;
        let h = self.half;
        let (lo, hi) = (-(h[c] - self.w_end(a, sa, c, -1.0, sb)), h[c] - self.w_end(a, sa, c, 1.0, sb));
        let (ea, eb) = if a < b { (a, b) } else { (b, a) };
        let (sea, seb) = if a < b { (sa, sb) } else { (sb, sa) };
        let w = self.w(edge_index(ea, sea, eb, seb), t);
        let mut p = [0.0; 3];
        p[a] = sa * h[a];
        p[b] = sb * (h[b] - w);
        p[c] = lo + (hi - lo) * t;
        p
    }

    /// Skew: trilinear blend of the corner nudges.
    fn skew(&self, p: Vec3) -> Vec3 {
        let h = Vec3::from(self.half);
        let f = (p / h * 0.5 + 0.5).clamp(Vec3::ZERO, Vec3::ONE);
        let cn = &self.corner;
        let lx = |a: Vec3, b: Vec3| a + (b - a) * f.x;
        let ly = |a: Vec3, b: Vec3| a + (b - a) * f.y;
        let z0 = ly(lx(cn[0], cn[1]), lx(cn[2], cn[3]));
        let z1 = ly(lx(cn[4], cn[5]), lx(cn[6], cn[7]));
        p + z0 + (z1 - z0) * f.z
    }

    /// The block's triangles (local, before skew), each with the outward direction of the part it belongs to,
    /// whether it is a chamfer/corner facet, and the part (one face, one chamfer quad, one corner facet; a part's
    /// triangles are consecutive and share one normal and their vertices).
    fn triangles(&self) -> Vec<ShapeTri> {
        let n = CHAMFER_CTRL;
        let ts: Vec<f32> = (0..n).map(|k| k as f32 / (n - 1) as f32).collect();
        let mut tris = Vec::with_capacity(160);
        let signs = [-1.0f32, 1.0];
        let mut part = 0u8;
        // Faces: a fan from the centre over the inset outline.
        for a in 0..3 {
            for sa in signs {
                let (b, c) = ((a + 1) % 3, (a + 2) % 3);
                let mut ring: Vec<[f32; 3]> = Vec::with_capacity(4 * n);
                // Around the outline: side b+ (c rising), side c+ (b falling), side b- (c falling), side c- (b rising).
                for &t in &ts[..n - 1] {
                    ring.push(self.side_point(a, sa, b, 1.0, t));
                }
                for &t in ts[1..].iter().rev() {
                    ring.push(self.side_point(a, sa, c, 1.0, t));
                }
                for &t in ts[1..].iter().rev() {
                    ring.push(self.side_point(a, sa, b, -1.0, t));
                }
                for &t in &ts[..n - 1] {
                    ring.push(self.side_point(a, sa, c, -1.0, t));
                }
                let mut centre = [0.0; 3];
                centre[a] = sa * self.half[a];
                let mut out = [0.0; 3];
                out[a] = sa;
                for k in 0..ring.len() {
                    tris.push(([centre, ring[k], ring[(k + 1) % ring.len()]], out, false, part));
                }
                part += 1;
            }
        }
        // Chamfer strips: between the two faces' sides along each edge.
        for (a, b) in [(0usize, 1usize), (0, 2), (1, 2)] {
            for sa in signs {
                for sb in signs {
                    let mut out = [0.0; 3];
                    out[a] = sa;
                    out[b] = sb;
                    for k in 0..n - 1 {
                        let p0 = self.side_point(a, sa, b, sb, ts[k]);
                        let p1 = self.side_point(a, sa, b, sb, ts[k + 1]);
                        let q0 = self.side_point(b, sb, a, sa, ts[k]);
                        let q1 = self.side_point(b, sb, a, sa, ts[k + 1]);
                        tris.push(([p0, p1, q1], out, true, part));
                        tris.push(([p0, q1, q0], out, true, part));
                        part += 1;
                    }
                }
            }
        }
        // Corner facets: the three faces' corner points.
        for c in 0..8u32 {
            let s = [c & 1, c >> 1 & 1, c >> 2 & 1].map(|v| if v == 1 { 1.0f32 } else { -1.0 });
            let t = |v: f32| if v > 0.0 { 1.0 } else { 0.0 };
            let pa = self.side_point(0, s[0], 1, s[1], t(s[2]));
            let pb = self.side_point(1, s[1], 2, s[2], t(s[0]));
            let pc = self.side_point(2, s[2], 0, s[0], t(s[1]));
            tris.push(([pa, pb, pc], s, true, part));
            part += 1;
        }
        tris
    }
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

/// Distinct local points of one block: the bit pattern of an unwarped point → its index in the warped list (a
/// small open-addressing table; a block has under a hundred).
struct PointMemo {
    keys: [[u32; 3]; Self::SLOTS],
    idx: [u16; Self::SLOTS],
}

impl PointMemo {
    const SLOTS: usize = 256;

    fn new() -> Self {
        Self { keys: [[0; 3]; Self::SLOTS], idx: [u16::MAX; Self::SLOTS] }
    }

    /// Index of `p` in `warped`, warping it with `f` the first time it is seen.
    fn id(&mut self, p: [f32; 3], warped: &mut Vec<Vec3>, f: &dyn Fn([f32; 3]) -> Vec3) -> u16 {
        let k = p.map(f32::to_bits);
        let h =
            k[0].wrapping_mul(0x9e37_79b1) ^ k[1].wrapping_mul(0x85eb_ca77) ^ k[2].wrapping_mul(0xc2b2_ae3d);
        let mut s = (h >> 24) as usize;
        for _ in 0..Self::SLOTS {
            if self.idx[s] == u16::MAX {
                self.keys[s] = k;
                self.idx[s] = warped.len() as u16;
                warped.push(f(p));
                return self.idx[s];
            }
            if self.keys[s] == k {
                return self.idx[s];
            }
            s = (s + 1) % Self::SLOTS;
        }
        // Full (never for a block): no sharing for this point.
        warped.push(f(p));
        (warped.len() - 1) as u16
    }
}

// ---- Instanced bricks (clean room BRICK_SHAPE §2-5, ADR-097 am. 16) ----
//
// The renderer draws every brick from one shared library of hand-cut blocks: each library point is stored as
// `k * half + d` (k in [-1, 1] per axis, d the chamfer inset in metres), so a block stretched to any brick keeps its
// chamfers true to size. Per brick only a `BrickInstance` goes to the GPU; the vertex shader (`bricks.wgsl`) picks a
// variant and a mirroring by the brick's seed and repeats `brick_mesh`'s steps: corner nudges, wedge, shear, arch
// clip, a flat normal per facet with the lean into the joints, bulge, mottling and baked darkening.

/// Block variants in the library (each mirrored on three axes in the shader: 256 shapes).
pub const BLOCK_VARIANTS: u32 = 32;
/// Triangles per variant: the block's 152 and the mortar box's 12.
pub const BLOCK_TRIS: u32 = 164;
/// After the variants: a plain box (12 triangles, flag 4), the far level of detail.
pub const BOX_TRIS: u32 = 12;
/// Half-size the library blocks are cut for (a typical brick).
const LIB_HALF: [f32; 3] = [0.165, 0.125, 0.21];
/// Deepest cut in a block (a chipped corner): smaller bricks scale their cuts down to stay a block.
const MAX_CUT: f32 = 0.045;

/// One library triangle: per corner `k` (xyz) and `d` (xyz), and the outward direction of its part with flags in
/// `dir[3]` (1 = chamfer/corner facet, 2 = mortar; a mortar corner is `offset + k * mortar half`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BlockTri {
    /// Per corner: the half-size factors (xyz; w unused).
    pub k: [[f32; 4]; 3],
    /// Per corner: the inset in metres (xyz; w unused).
    pub d: [[f32; 4]; 3],
    /// Outward direction of the part (xyz) and flags (w).
    pub dir: [f32; 4],
}

/// The shared block library: `BLOCK_VARIANTS` × `BLOCK_TRIS` triangles (variant-major), then the far box
/// (`BOX_TRIS`).
pub fn block_library() -> Vec<BlockTri> {
    let mut out = Vec::with_capacity((BLOCK_VARIANTS * BLOCK_TRIS + BOX_TRIS) as usize);
    for v in 0..BLOCK_VARIANTS {
        let a = BlockShape::from_seed(hash_u32(v.wrapping_mul(0x9e37_79b9) ^ 0xb10c), LIB_HALF);
        // Points are linear in the half-size at fixed chamfer widths: two sizes give k and d.
        let mut b = a.clone();
        b.half = LIB_HALF.map(|h| h * 2.0);
        for (t1, t2) in a.triangles().iter().zip(&b.triangles()) {
            let mut t = BlockTri::default();
            for (j, (p1, p2)) in t1.0.iter().zip(&t2.0).enumerate() {
                for (ax, h) in LIB_HALF.iter().enumerate() {
                    let k = (p2[ax] - p1[ax]) / h;
                    t.k[j][ax] = k;
                    t.d[j][ax] = p1[ax] - k * h;
                }
            }
            t.dir = [t1.1[0], t1.1[1], t1.1[2], if t1.2 { 1.0 } else { 0.0 }];
            out.push(t);
        }
        for (n, u, w) in MORTAR_FACES {
            let q = MORTAR_QUAD.map(|(su, sw)| (n + u * su + w * sw).extend(0.0).to_array());
            for [i, j, k] in [[0, 1, 2], [0, 2, 3]] {
                out.push(BlockTri { k: [q[i], q[j], q[k]], d: [[0.0; 4]; 3], dir: [n.x, n.y, n.z, 2.0] });
            }
        }
    }
    for (n, u, w) in MORTAR_FACES {
        let q = MORTAR_QUAD.map(|(su, sw)| (n + u * su + w * sw).extend(0.0).to_array());
        for [i, j, k] in [[0, 1, 2], [0, 2, 3]] {
            out.push(BlockTri { k: [q[i], q[j], q[k]], d: [[0.0; 4]; 3], dir: [n.x, n.y, n.z, 4.0] });
        }
    }
    out
}

/// Corner slots of the shared indexed block (perf, ADR-098): two triangle corners share a slot when they are the same
/// library point in every variant (mortar corners apart). The shadow pass draws regular bricks indexed over these.
pub const BLOCK_SLOTS: u32 = 104;
/// Instance flag (row 6 `y` bits): the brick's deformation turns a triangle against the library winding, makes one
/// nearly edge-on to its part or degenerate; such bricks keep the per-triangle (non-indexed) shadow path.
pub const FLAG_IRREGULAR: u32 = 8;

/// The indexed block (ADR-098): per variant and slot, [k (xyz) + mortar flag (w), d (xyz)], and the index lists
/// (slot per corner, `BLOCK_TRIS` × 3) wound as the GPU winds each triangle of an unmirrored brick (`[0]`) and of a
/// mirrored one (`[1]`, block triangles reversed; the mortar box is never mirrored).
pub struct IndexedBlock {
    /// `BLOCK_VARIANTS` × `BLOCK_SLOTS` corners.
    pub corners: Vec<[[f32; 4]; 2]>,
    /// [unmirrored, mirrored] index lists.
    pub indices: [Vec<u16>; 2],
}

/// The library triangles and, per block-library triangle, its natural winding flip (unmirrored, undeformed).
struct LibraryTables {
    lib: Vec<BlockTri>,
    flip: Vec<bool>,
    slots: Vec<[u16; 3]>,
}

fn library_tables() -> &'static LibraryTables {
    static T: std::sync::OnceLock<LibraryTables> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let lib = block_library();
        let n = BLOCK_TRIS as usize;
        let key = |t: &BlockTri, j: usize| -> [u32; 7] {
            let mut k = [0u32; 7];
            for a in 0..3 {
                k[a] = t.k[j][a].to_bits();
                k[3 + a] = t.d[j][a].to_bits();
            }
            k[6] = u32::from(t.dir[3] > 1.5);
            k
        };
        // Signature of a triangle corner: its point's index among each variant's distinct points.
        let mut sigs: Vec<Vec<u32>> = vec![Vec::with_capacity(BLOCK_VARIANTS as usize); n * 3];
        for v in 0..BLOCK_VARIANTS as usize {
            let mut points: Vec<[u32; 7]> = Vec::new();
            for c in 0..n * 3 {
                let k = key(&lib[v * n + c / 3], c % 3);
                let id = points.iter().position(|p| *p == k).unwrap_or_else(|| {
                    points.push(k);
                    points.len() - 1
                });
                sigs[c].push(id as u32);
            }
        }
        let mut uniq: Vec<&Vec<u32>> = Vec::new();
        let slot_of: Vec<u16> = sigs
            .iter()
            .map(|s| {
                let id = uniq.iter().position(|u| *u == s).unwrap_or_else(|| {
                    uniq.push(s);
                    uniq.len() - 1
                });
                id as u16
            })
            .collect();
        let slots = (0..n).map(|t| [slot_of[t * 3], slot_of[t * 3 + 1], slot_of[t * 3 + 2]]).collect();
        let half = Vec3::from(LIB_HALF);
        let flip = lib[..n]
            .iter()
            .map(|t| {
                let l: [Vec3; 3] = std::array::from_fn(|j| {
                    let k = Vec3::new(t.k[j][0], t.k[j][1], t.k[j][2]);
                    if t.dir[3] > 1.5 { k } else { k * half + Vec3::new(t.d[j][0], t.d[j][1], t.d[j][2]) }
                });
                (l[1] - l[0]).cross(l[2] - l[0]).dot(Vec3::new(t.dir[0], t.dir[1], t.dir[2])) < 0.0
            })
            .collect();
        LibraryTables { lib, flip, slots }
    })
}

/// The indexed block for the GPU (see [`IndexedBlock`]).
pub fn indexed_block() -> IndexedBlock {
    let t = library_tables();
    let n = BLOCK_TRIS as usize;
    let mut corners = vec![[[0.0f32; 4]; 2]; (BLOCK_VARIANTS * BLOCK_SLOTS) as usize];
    for v in 0..BLOCK_VARIANTS as usize {
        for (ti, ids) in t.slots.iter().enumerate() {
            let tri = &t.lib[v * n + ti];
            for (j, &id) in ids.iter().enumerate() {
                let mortar = if tri.dir[3] > 1.5 { 1.0 } else { 0.0 };
                corners[v * BLOCK_SLOTS as usize + id as usize] = [
                    [tri.k[j][0], tri.k[j][1], tri.k[j][2], mortar],
                    [tri.d[j][0], tri.d[j][1], tri.d[j][2], 0.0],
                ];
            }
        }
    }
    let indices = [false, true].map(|mirrored| {
        t.slots
            .iter()
            .zip(&t.flip)
            .zip(&t.lib)
            .flat_map(|((s, &flip), tri)| {
                let swap = flip ^ (mirrored && tri.dir[3] <= 1.5);
                if swap { [s[0], s[2], s[1]] } else { *s }
            })
            .collect()
    });
    IndexedBlock { corners, indices }
}

/// Whether instance `v` must keep the per-triangle shadow path ([`FLAG_IRREGULAR`]): replays `bricks.wgsl`'s
/// `brick_vertex` winding for every triangle of its block and compares it with the indexed block's static winding,
/// with a margin for GPU rounding (edge-on and near-degenerate triangles count as irregular).
fn winding_irregular(v: &[[f32; 4]; INSTANCE_ROWS]) -> bool {
    let t = library_tables();
    let half = Vec3::new(v[2][0], v[2][1], v[2][2]);
    let taper = v[2][3];
    let shear = [v[3][0], v[3][1]];
    let seed = v[4][3].to_bits();
    let arch = v[5];
    let arch_mid = v[6][0];
    let flags = v[6][1].to_bits();
    let cut = v[6][3];
    let mortar_off = Vec3::new(v[7][0], v[7][1], v[7][2]);
    let mortar_half = Vec3::new(v[8][0], v[8][1], v[8][2]);
    let flat: Vec<f32> = v[16..22].iter().flatten().copied().collect();
    let nudge: [Vec3; 8] = std::array::from_fn(|i| Vec3::new(flat[i * 3], flat[i * 3 + 1], flat[i * 3 + 2]));
    let tri8 = |f: Vec3| {
        let z0 = nudge[0].lerp(nudge[1], f.x).lerp(nudge[2].lerp(nudge[3], f.x), f.y);
        let z1 = nudge[4].lerp(nudge[5], f.x).lerp(nudge[6].lerp(nudge[7], f.x), f.y);
        z0.lerp(z1, f.z)
    };
    // `rs_hash` in bricks.wgsl.
    let vh = hash_u32(seed ^ 0x7a11);
    let m = Vec3::new(
        if (vh >> 8) & 1 != 0 { -1.0 } else { 1.0 },
        if (vh >> 9) & 1 != 0 { -1.0 } else { 1.0 },
        if (vh >> 10) & 1 != 0 { -1.0 } else { 1.0 },
    );
    let mirrored = m.x * m.y * m.z < 0.0;
    let variant = (vh % BLOCK_VARIANTS) as usize;
    let n = BLOCK_TRIS as usize;
    let block_local = |p: Vec3| {
        let f = (p / half * 0.5 + 0.5).clamp(Vec3::ZERO, Vec3::ONE);
        let mut l = p + tri8(f);
        let fy = (l.y / half.y * 0.5 + 0.5).clamp(0.0, 1.0);
        l.x *= taper + (1.0 - taper) * fy;
        l.y += (shear[0] + (shear[1] - shear[0]) * fy) * l.x;
        if flags & 1 != 0 {
            let d = (l.x - arch[0]) / arch[1];
            if d.abs() < 1.0 {
                l.y = l.y.max(arch[2] + (arch[3] - arch[2]) * (1.0 - d * d).sqrt() - arch_mid);
            }
        }
        if flags & FLAG_TRIM != 0 {
            l.x = trim_x(&arch, l);
        }
        l
    };
    let mortar_local = |k: Vec3| {
        let mut l = mortar_off + k * mortar_half;
        let fy = ((l.y + half.y) / (2.0 * half.y)).clamp(0.0, 1.0);
        l.y += (shear[0] + (shear[1] - shear[0]) * fy) * l.x;
        l
    };
    let has_mortar = mortar_half.min_element() > 0.0;
    for ti in 0..n {
        let tri = &t.lib[variant * n + ti];
        let mortar = tri.dir[3] > 1.5;
        if mortar && !has_mortar {
            continue;
        }
        let l: [Vec3; 3] = std::array::from_fn(|j| {
            let k = Vec3::new(tri.k[j][0], tri.k[j][1], tri.k[j][2]);
            let d = Vec3::new(tri.d[j][0], tri.d[j][1], tri.d[j][2]);
            if mortar { mortar_local(k) } else { block_local((k * half + d * cut) * m) }
        });
        let mut dir = Vec3::new(tri.dir[0], tri.dir[1], tri.dir[2]);
        if !mortar {
            dir *= m;
        }
        let nrm = (l[1] - l[0]).cross(l[2] - l[0]);
        let dot = nrm.dot(dir);
        if nrm.length_squared() < 1e-10 || dot.abs() < 1e-3 * nrm.length() * dir.length() {
            return true;
        }
        if (dot < 0.0) != (t.flip[ti] ^ (mirrored && !mortar)) {
            return true;
        }
    }
    false
}

/// One brick on the GPU (`INSTANCE_ROWS` × vec4, mirrored by `bricks.wgsl`):
/// 0 centre, grow · 1 rotation (quaternion) · 2 half-size, taper · 3 shear (bottom, top), ground, seam_top ·
/// 4 sRGB colour, seed (bits) · 5 arch [centre x, half-width, spring, crown] or trim [a0, a1, b0, b1] · 6 arch mid,
/// flags (bits: 1 arch, 2 open −x, 4 open +x, 8 irregular winding, 16 trim), mortar shade, cut scale · 7 mortar
/// offset · 8 mortar half-size · 9-14 bulge at the eight
/// box corners (xyz packed) · 15 pivot (the grown-from point) · 16-21 corner nudges of the block (xyz packed).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BrickInstance {
    /// The rows above.
    pub v: [[f32; 4]; INSTANCE_ROWS],
}

/// vec4 rows per [`BrickInstance`].
pub const INSTANCE_ROWS: usize = 22;

impl Default for BrickInstance {
    fn default() -> Self {
        Self { v: [[0.0; 4]; INSTANCE_ROWS] }
    }
}

impl BrickInstance {
    /// This brick at growth `grow` (0..~1.1; spring-in about the middle of its bottom face).
    pub fn grown(mut self, grow: f32) -> Self {
        self.v[0][3] = grow;
        self
    }
}

/// The instance of brick `b`, fully grown.
pub fn brick_instance(b: &Brick) -> BrickInstance {
    let to_world = |l: Vec3| b.center + b.rot * l;
    let bulge = BulgeBox::new(b, &to_world);
    let foot = Vec3::new(0.0, -b.half.y, 0.0);
    let pivot = to_world(foot) + bulge.at(foot);
    let arch = b.arch.map(|a| [a[0], a[1], a[2], a[3]]).or(b.trim).unwrap_or_default();
    let arch_mid = b.arch.map_or(0.0, |a| a[4]);
    let flags = u32::from(b.arch.is_some())
        | u32::from(b.open[0]) << 1
        | u32::from(b.open[1]) << 2
        | if b.arch.is_none() && b.trim.is_some() { FLAG_TRIM } else { 0 };
    let mortar_shade = 0.94 + 0.1 * h01(hash_u32(b.seed ^ 0x3077));
    let cut = (0.4 * b.half.min_element() / MAX_CUT).min(1.0);
    let pack = |c: &[Vec3; 8]| -> Vec<f32> { c.iter().flat_map(|d| d.to_array()).collect() };
    let mut v = [[0.0f32; 4]; INSTANCE_ROWS];
    v[0] = b.center.extend(1.0).to_array();
    v[1] = b.rot.to_array();
    v[2] = b.half.extend(b.taper).to_array();
    v[3] = [b.shear[0], b.shear[1], b.ground, b.seam_top];
    v[4] = [b.color[0], b.color[1], b.color[2], f32::from_bits(b.seed)];
    v[5] = arch;
    v[6] = [arch_mid, f32::from_bits(flags), mortar_shade, cut];
    v[7] = b.mortar.0.extend(0.0).to_array();
    v[8] = b.mortar.1.extend(0.0).to_array();
    for (i, c) in pack(&bulge.d).chunks(4).enumerate() {
        v[9 + i].copy_from_slice(c);
    }
    v[15] = pivot.extend(0.0).to_array();
    let nudges = BlockShape::corner_nudges(b.seed).map(|c| c * b.nudge);
    for (i, c) in pack(&nudges).chunks(4).enumerate() {
        v[16 + i].copy_from_slice(c);
    }
    if winding_irregular(&v) {
        v[6][1] = f32::from_bits(flags | FLAG_IRREGULAR);
    }
    BrickInstance { v }
}

/// A plain box per brick in its colour (the GI volume's stand-in for the instanced bricks).
pub fn brick_proxy(b: &Brick, out: &mut MeshData) {
    let col = b.color.map(unorm8);
    for (n, u, w) in MORTAR_FACES {
        let base = out.vertices.len() as u32;
        for (su, sw) in MORTAR_QUAD {
            let l = (n + u * su + w * sw) * b.half;
            out.vertices.push(Vertex {
                pos: (b.center + b.rot * l).to_array(),
                normal: (b.rot * n).to_array(),
                color: [col[0], col[1], col[2], 255],
                params: [225, 0, 2, 0],
            });
        }
        out.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Every brick of `walls` (opening where the path raster crosses them).
pub fn walls_bricks(
    walls: &[WallIntent],
    ground: &(dyn Fn(f32, f32) -> f32 + Sync),
    path: &(dyn Fn(f32, f32) -> f32 + Sync),
) -> Vec<Brick> {
    let per: Vec<Vec<Brick>> =
        walls.par_iter().map(|w| wall_bricks_on(w, ground, path).unwrap_or_default()).collect();
    per.concat()
}

/// Append brick `b` to `out`, scaled by `grow` (0..~1.1) about the middle of its bottom face (spring-in).
pub fn brick_mesh(b: &Brick, grow: f32, out: &mut MeshData) {
    if grow <= 0.0 {
        return;
    }
    let half = b.half;
    let shape = BlockShape::new(b);
    // Spring-in: scale about the bottom of the brick (it rises out of the course below).
    let foot = Vec3::new(0.0, -half.y, 0.0);
    let mottle_seed = b.seed & 0xffff;
    let to_world = |l: Vec3| b.center + b.rot * (foot + (l - foot) * grow);
    let bulge = BulgeBox::new(b, &to_world);
    let local = |p: [f32; 3]| {
        let mut l = shape.skew(Vec3::from(p));
        let fy = (l.y / half.y * 0.5 + 0.5).clamp(0.0, 1.0);
        // Wedge: the bottom face shrinks along the brick by `taper`.
        l.x *= b.taper + (1.0 - b.taper) * fy;
        l.y += (b.shear[0] + (b.shear[1] - b.shear[0]) * fy) * l.x;
        // Over an arch: the underside follows the ring's outer curve.
        if let Some([cx, rx, spring, crown, mid]) = b.arch {
            let d = (l.x - cx) / rx;
            if d.abs() < 1.0 {
                let floor = spring + (crown - spring) * (1.0 - d * d).sqrt() - mid;
                l.y = l.y.max(floor);
            }
        }
        if let Some(t) = &b.trim {
            l.x = trim_x(t, l);
        }
        l
    };
    // A block has ~80 distinct corner points, each shared by about six triangles: warp each once (`PointMemo`),
    // and find its world position and mottling once. Every facet keeps its own normal (flat-shaded: each facet
    // catches the light on its own).
    let tris = shape.triangles();
    let mut memo = PointMemo::new();
    let mut warped: Vec<Vec3> = Vec::with_capacity(96);
    let ids: Vec<[u16; 3]> =
        tris.iter().map(|(tri, ..)| tri.map(|p| memo.id(p, &mut warped, &local))).collect();
    let mut point: Vec<Option<(Vec3, f32, f32)>> = vec![None; warped.len()];
    out.vertices.reserve(tris.len() * 3);
    out.indices.reserve(tris.len() * 3);
    for ((_, dir, bevel, _), id) in tris.iter().zip(&ids) {
        let l = id.map(|i| warped[i as usize]);
        let mut nrm = (l[1] - l[0]).cross(l[2] - l[0]);
        if nrm.length_squared() < 1e-14 {
            continue;
        }
        let dir = Vec3::from(*dir);
        let flip = nrm.dot(dir) < 0.0;
        if flip {
            nrm = -nrm;
        }
        let nrm = nrm.normalize();
        // Facets looking into a joint (towards a neighbour, or up under the course above) only ever see light
        // from the open wall face: their shading normal leans towards it. Otherwise a low sun grazing along the
        // wall lights them through the neighbour's corner, a few centimetres the shadow map cannot resolve.
        let mut shade = nrm;
        if (shade.x < 0.0 && !b.open[0]) || (shade.x > 0.0 && !b.open[1]) {
            shade.x *= 0.2;
        }
        if shade.y > 0.0 {
            shade.y *= 1.0 - 0.8 * (b.seam_top / 0.6).clamp(0.0, 1.0);
        }
        let shade = shade.normalize_or(nrm);
        let normal = (b.rot * shade).to_array();
        // Baked darkening on faces that look into the joints (ends, bottoms; covered tops).
        let face_ao = 1.0 - 0.3 * dir.x.abs().max(-dir.y).max(dir.y * b.seam_top).clamp(0.0, 1.0);
        let lift = if *bevel { 1.04 } else { 1.0 };
        let base = out.vertices.len() as u32;
        for &i in id {
            let (w, m, ground_ao) = *point[i as usize].get_or_insert_with(|| {
                let l = warped[i as usize];
                let w = to_world(l) + bulge.at(l);
                // Painted mottling: soft blotches a hand across, warmer where darker.
                let m = gouache_procgen::noise::fbm2(
                    w.x * 1.3 + w.z * 1.1,
                    w.y * 1.7 - w.z * 0.6,
                    mottle_seed,
                    2,
                    2.2,
                    0.5,
                );
                (w, m, 0.6 + 0.4 * ((w.y - b.ground) / 0.6).clamp(0.0, 1.0).sqrt())
            });
            out.vertices.push(Vertex {
                pos: w.to_array(),
                normal,
                color: [
                    unorm8(b.color[0] * (1.0 + 0.07 * m) * lift),
                    unorm8(b.color[1] * (1.0 + 0.16 * m) * lift),
                    unorm8(b.color[2] * (1.0 + 0.24 * m) * lift),
                    unorm8(ground_ao * face_ao),
                ],
                params: [225, 0, 2, 0],
            });
        }
        if flip {
            out.indices.extend_from_slice(&[base, base + 2, base + 1]);
        } else {
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
    }
    mortar_mesh(b, grow, &bulge, out);
}

/// Faces of the mortar box: (outward normal, u, w), each a quad (−u−w, +u−w, +u+w, −u+w) wound outward.
const MORTAR_FACES: [(Vec3, Vec3, Vec3); 6] = [
    (Vec3::X, Vec3::NEG_Z, Vec3::Y),
    (Vec3::NEG_X, Vec3::Z, Vec3::Y),
    (Vec3::Y, Vec3::X, Vec3::NEG_Z),
    (Vec3::NEG_Y, Vec3::X, Vec3::Z),
    (Vec3::Z, Vec3::X, Vec3::Y),
    (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
];
const MORTAR_QUAD: [(f32, f32); 4] = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];

/// The mortar box behind a brick (flat faces: only its joint strips show), sheared and grown with the brick.
/// `mb`: the brick's bulge (the mortar moves with it).
fn mortar_mesh(b: &Brick, grow: f32, mb: &BulgeBox, out: &mut MeshData) {
    let (off, mh) = b.mortar;
    if mh.min_element() <= 0.0 {
        return;
    }
    let foot = Vec3::new(0.0, -b.half.y, 0.0);
    let v = 0.94 + 0.1 * h01(hash_u32(b.seed ^ 0x3077));
    let col = MORTAR_COLOR.map(|c| unorm8(c * v));
    for (n, u, w) in MORTAR_FACES {
        let base = out.vertices.len() as u32;
        for (su, sw) in MORTAR_QUAD {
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

/// Bricks meshed in parallel, appended in order (deterministic).
fn bricks_mesh(bricks: &[Brick]) -> MeshData {
    let parts: Vec<MeshData> = bricks
        .par_chunks(64)
        .map(|c| {
            let mut m = MeshData::default();
            for b in c {
                brick_mesh(b, 1.0, &mut m);
            }
            m
        })
        .collect();
    let mut m = MeshData::default();
    for p in &parts {
        m.append(p);
    }
    m
}

/// The whole wall as one mesh (every brick fully grown); empty for a degenerate path.
pub fn wall_mesh(wall: &WallIntent, ground: &(dyn Fn(f32, f32) -> f32 + Sync)) -> MeshData {
    bricks_mesh(&wall_bricks(wall, ground).unwrap_or_default())
}

/// Walls of a scene in one mesh, opening where the path raster `path(x, z)` crosses them.
pub fn walls_mesh(
    walls: &[WallIntent],
    ground: &(dyn Fn(f32, f32) -> f32 + Sync),
    path: &(dyn Fn(f32, f32) -> f32 + Sync),
) -> MeshData {
    bricks_mesh(&walls_bricks(walls, ground, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall(path: &[[f32; 2]]) -> WallIntent {
        WallIntent {
            path: path.to_vec(),
            height: 1.4,
            thickness: 0.42,
            seed: 7,
            s0: 0.0,
            closed: false,
            roof: None,
            elevation: 0.0,
        }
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
        let mesh = t.elapsed().as_secs_f64() * 50.0;
        let t = std::time::Instant::now();
        for _ in 0..20 {
            for br in &b {
                std::hint::black_box(BlockShape::new(br).triangles());
            }
        }
        let shape = t.elapsed().as_secs_f64() * 50.0;
        let mut m = MeshData::default();
        for br in &b {
            brick_mesh(br, 1.0, &mut m);
        }
        println!(
            "10 m wall: {} bricks, lay {lay:.2} ms, mesh {mesh:.2} ms (block shapes {shape:.2} ms), {} vertices, {} \
             triangles",
            b.len(),
            m.vertices.len(),
            m.triangles()
        );
    }

    #[test]
    fn a_path_across_a_wall_opens_an_arch_or_a_gap() {
        let g = |_: f32, _: f32| 0.0;
        let path = |x: f32, _: f32| if (x - 6.0).abs() < 0.8 { 1.0 } else { 0.0 };
        let mut w = straight(12.0);
        w.height = 1.6;
        let b = wall_bricks_on(&w, &g, &path).unwrap();
        let ring: Vec<_> = b.iter().filter(|b| b.key.0 >= 900).collect();
        assert!(
            ring.len() >= 5 && ring.len() % 2 == 1,
            "a ring of wedge stones with a keystone: {}",
            ring.len()
        );
        // The opening is clear: no wall brick's centre inside it below the ring, and jambs stand on both sides.
        let hw = 0.95;
        for br in b.iter().filter(|b| b.key.0 < 900) {
            let inside = (br.center.x - 6.0).abs() < hw - 0.05 && br.center.y < 0.6;
            assert!(!inside, "brick in the opening at {:?}", br.center);
        }
        let low = |left: bool| {
            b.iter()
                .any(|br| br.key.0 == 1 && if left { br.center.x < 6.0 - hw } else { br.center.x > 6.0 + hw })
        };
        assert!(low(true) && low(false));
        // A low wall gets a plain gap through every course.
        let mut low_wall = straight(12.0);
        low_wall.height = 0.8;
        let b = wall_bricks_on(&low_wall, &g, &path).unwrap();
        assert!(b.iter().all(|br| br.key.0 < 900));
        assert!(b.iter().all(|br| (br.center.x - 6.0).abs() > hw - 0.3), "gap through every course");
        // No path: no opening, same bricks as without the raster.
        assert_eq!(wall_bricks_on(&w, &g, &|_, _| 0.0).unwrap(), wall_bricks(&w, &g).unwrap());
    }

    #[test]
    fn thick_walls_are_laid_in_layers_with_staggered_joints() {
        let g = |_: f32, _: f32| 0.0;
        let mut w = straight(8.0);
        w.thickness = 1.0;
        let b = wall_bricks(&w, &g).unwrap();
        let crown = b.iter().map(|b| b.key.0).max().unwrap();
        // Every body block is at most half a metre deep, and both faces are covered.
        assert!(b.iter().all(|b| b.half.z * 2.0 <= MAX_BLOCK_DEPTH + 1e-3));
        let course = |k: u32, side: f32| {
            let mut v: Vec<f32> = b
                .iter()
                .filter(|b| b.key.0 == k && b.center.z * side > 0.0)
                .map(|b| b.center.x - b.half.x)
                .collect();
            v.sort_by(f32::total_cmp);
            v
        };
        let (front, back) = (course(2, -1.0), course(2, 1.0));
        assert!(front.len() > 10 && back.len() > 10);
        // Joints of the two layers do not line up.
        let shared = front.iter().filter(|x| back.iter().any(|y| (*x - y).abs() < 0.03)).count();
        assert!(shared < front.len() / 3, "{shared} of {} joints aligned", front.len());
        // Both layers carry merlons, cut independently (their block edges do not all match).
        let (cf, cb) = (course(crown, -1.0), course(crown, 1.0));
        assert!(cf.len() >= 4 && cb.len() >= 4);
        assert!(cf.iter().filter(|x| cb.iter().any(|y| (*x - y).abs() < 0.03)).count() < cf.len());
        // Free ends: the layers stop at different points on some courses.
        let start = |k: u32, side: f32| course(k, side)[0];
        assert!((0..crown).any(|k| (start(k, -1.0) - start(k, 1.0)).abs() > 0.03));
        let mut keys: Vec<_> = b.iter().map(|b| b.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), b.len());
    }

    #[test]
    fn corners_interlock_course_by_course() {
        let g = |_: f32, _: f32| 0.0;
        let mut path: Vec<[f32; 2]> = (0..=8).map(|i| [i as f32 * 0.5, 0.0]).collect();
        path.extend((1..=8).map(|i| [4.0, i as f32 * 0.5]));
        assert_eq!(corner_indices(&path), vec![8]);
        let b = wall_bricks(&wall(&path), &g).unwrap();
        let mut keys: Vec<_> = b.iter().map(|b| b.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), b.len(), "brick keys are unique across runs");
        let crown = b.iter().map(|b| b.key.0).max().unwrap();
        let corner = Vec3::new(4.0, 0.0, 0.0);
        let mut along_x = Vec::new();
        for k in 0..crown {
            // The brick covering the corner column: nearest centre in plan.
            let near = b
                .iter()
                .filter(|b| b.key.0 == k)
                .min_by(|p, q| {
                    let d =
                        |b: &&Brick| Vec3::new(b.center.x - corner.x, 0.0, b.center.z - corner.z).length();
                    d(p).total_cmp(&d(q))
                })
                .unwrap();
            let axis = near.rot * Vec3::X;
            along_x.push(axis.x.abs() > axis.z.abs());
        }
        for w in along_x.windows(2) {
            assert_ne!(w[0], w[1], "the run passing through the corner alternates: {along_x:?}");
        }
    }

    #[test]
    fn every_course_is_covered_without_holes() {
        let g = |_: f32, _: f32| 0.0;
        for seed in 0..40u32 {
            let mut w = straight(12.0);
            w.seed = seed;
            let b = wall_bricks(&w, &g).unwrap();
            let crown = b.iter().map(|b| b.key.0).max().unwrap();
            for k in 0..crown {
                let mut spans: Vec<(f32, f32)> = b
                    .iter()
                    .filter(|b| b.key.0 == k)
                    .map(|b| (b.center.x - b.half.x, b.center.x + b.half.x))
                    .collect();
                spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                for p in spans.windows(2) {
                    assert!(p[1].0 - p[0].1 < 0.02, "seed {seed} course {k}: hole {:?} -> {:?}", p[0], p[1]);
                }
            }
        }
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
    fn the_block_library_rebuilds_its_blocks_at_any_size() {
        let lib = block_library();
        assert_eq!(lib.len(), (BLOCK_VARIANTS * BLOCK_TRIS + BOX_TRIS) as usize);
        assert_eq!(std::mem::size_of::<BrickInstance>(), INSTANCE_ROWS * 16);
        // k * half + d reproduces the block cut at another half-size with the same chamfers.
        let half = [0.2, 0.11, 0.3];
        for v in [0, 7, BLOCK_VARIANTS - 1] {
            let mut shape = BlockShape::from_seed(hash_u32(v.wrapping_mul(0x9e37_79b9) ^ 0xb10c), LIB_HALF);
            shape.half = half;
            let tris = &lib[(v * BLOCK_TRIS) as usize..][..BLOCK_TRIS as usize];
            for (t, (pts, dir, bevel, _)) in tris.iter().zip(shape.triangles()) {
                assert_eq!(t.dir[3], if bevel { 1.0 } else { 0.0 });
                assert_eq!(&t.dir[..3], &dir);
                for (j, pt) in pts.iter().enumerate() {
                    for (ax, h) in half.iter().enumerate() {
                        assert!(t.k[j][ax].abs() <= 1.0 + 1e-5, "{:?}", t.k[j]);
                        let p = t.k[j][ax] * h + t.d[j][ax];
                        assert!((p - pt[ax]).abs() < 1e-5, "{p} vs {}", pt[ax]);
                    }
                }
            }
            // Then the mortar box, flagged.
            assert!(tris[152..].iter().all(|t| t.dir[3] == 2.0));
        }
        // Variants differ.
        assert_ne!(lib[0].d, lib[BLOCK_TRIS as usize].d);
    }

    #[test]
    fn instances_carry_the_brick() {
        let g = |_: f32, _: f32| 0.0;
        let b = wall_bricks(&straight(4.0), &g).unwrap();
        for br in &b {
            let i = brick_instance(br);
            assert_eq!(&i.v[0][..3], &br.center.to_array());
            assert_eq!(i.v[0][3], 1.0);
            assert_eq!(i.v[4][3].to_bits(), br.seed);
            assert_eq!(i.grown(0.5).v[0][3], 0.5);
            assert!(i.v[6][3] > 0.0 && i.v[6][3] <= 1.0);
        }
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
