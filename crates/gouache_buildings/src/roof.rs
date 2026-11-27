//! Roofs over closed wall loops (G8, ADR-099; clean room BUILDING_SYSTEM §6, §14).
//!
//! A roof is derived from the loop's footprint, never stored as geometry. The footprint (the wall's centre line,
//! simplified) is grown outward by half the wall and the eave overhang into the *eave outline*. Every eave edge
//! (hip) or the two long sides of the footprint's oriented box (gable) is a *face*: a slope rising inward from its
//! eave line. The roof height at a point is that of the lowest face valid there, a face being valid between the
//! bisectors at its two ends. On a convex footprint this is exactly the straight-skeleton roof (hips, pyramids,
//! cones on round towers); at a reflex corner the bisector test keeps the valley straight instead of letting a far
//! face cut a trench through a wing. The cross-section is a slight bell: a little flatter at the eaves.
//!
//! Tiles are laid face by face in courses that share one jittered spacing (so courses meet at hips), each course a
//! jittered lattice of slate tiles staggered by half a tile, every tile resting on the one below (tilted by its
//! thickness) and trimmed to the part of the course its face owns. Convex creases (ridges and hips) get a cap of
//! two tiles bent over the crease; valleys stay open. Tiles are `Brick`s: the renderer draws them with the walls'
//! instanced hand-cut blocks (thin blocks get proportionally small chamfers), so they cull, cast shadows, enter the
//! GI volume and spring in like bricks.
//!
//! Deterministic: hashes of (seed, face, course, index) only.

use glam::{Mat3, Quat, Vec2, Vec3};
use gouache_math::rng::hash_u32;
use gouache_world::{RoofIntent, RoofKind, WallIntent};

use crate::brick_wall::Brick;

/// Course keys of roof tiles start here (`TILE_KEY + face * 512 + course`); ridge and hip caps use `CAP_KEY + 2 *
/// crease + side`; the finial `FINIAL_KEY`. A wall never has this many courses.
pub const TILE_KEY: u32 = 0x4000;
/// See [`TILE_KEY`].
pub const CAP_KEY: u32 = 0x3000;
/// See [`TILE_KEY`].
pub const FINIAL_KEY: u32 = 0x2fff;

/// Exposed length of a tile course along the slope (m).
const EXPOSURE: f32 = 0.42;
/// Tile length along the slope as a multiple of the exposure (the rest is under the course above).
const TILE_LAP: f32 = 2.15;
/// Typical tile width along the course (m) and its jitter (fraction).
const TILE_W: f32 = 0.34;
const TILE_W_JITTER: f32 = 0.3;
/// Tile thickness (m).
const TILE_TH: f32 = 0.05;
/// Joint between tiles of a course (m).
const TILE_GAP: f32 = 0.012;
/// Bell of the cross-section: the slope at the eave is `1 - BELL` of the full pitch, recovering over `BELL_LEN` m.
const BELL: f32 = 0.3;
const BELL_LEN: f32 = 0.7;
/// The roof underside sits this far above the wall top at the outer wall face (m).
const LIFT: f32 = 0.01;
/// Default pitches (rise per metre): houses, round towers.
const PITCH_HOUSE: f32 = 1.45;
const PITCH_TOWER: f32 = 2.1;
/// Faces whose normals differ by less than this (degrees) meet without a cap (a round roof's facets).
const CAP_MIN_DEG: f32 = 25.0;
/// Side of the square ridge roll (m).
const CAP_W: f32 = 0.13;

fn h01(h: u32) -> f32 {
    (h >> 8) as f32 / 16_777_216.0
}

fn hk(seed: u32, a: u32, b: i32, salt: u32) -> u32 {
    hash_u32(
        seed.wrapping_mul(0x9e37_79b9) ^ hash_u32(a.wrapping_mul(0x85eb_ca6b) ^ hash_u32((b as u32) ^ salt)),
    )
}

fn cross2(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

/// One sloping face: its eave line (a → b, unit direction `t`), inward normal `n`, and for hips the inward
/// bisectors at both ends that bound where it is valid.
#[derive(Clone, Copy, Debug)]
struct Face {
    a: Vec2,
    b: Vec2,
    t: Vec2,
    n: Vec2,
    bis: Option<(Vec2, Vec2)>,
    /// Pitch multiplier (1; the hipped ends of a gable are steeper: 1 / hip).
    k: f32,
}

impl Face {
    /// Distance inward from the eave line.
    fn d(&self, p: Vec2) -> f32 {
        (p - self.a).dot(self.n)
    }

    /// Whether `p` lies between this face's end bisectors (always for gable faces).
    fn valid(&self, p: Vec2) -> bool {
        let Some((ba, bb)) = self.bis else { return true };
        let side =
            |o: Vec2, bis: Vec2, other: Vec2| cross2(bis, p - o) * cross2(bis, other - o).signum() >= -1e-4;
        self.d(p) >= -1e-3 && side(self.a, ba, self.b) && side(self.b, bb, self.a)
    }
}

/// A gable roof's frame: its ridge axis and the eave outline's extents along it (`u`) and across it (`v`).
#[derive(Clone, Copy, Debug)]
struct GableFrame {
    axis: Vec2,
    u: [f32; 2],
    v: [f32; 2],
}

/// A roof derived from a closed wall loop.
pub struct RoofPlan {
    /// Resolved shape (gable or hip).
    pub kind: RoofKind,
    /// Wall top at the eaves (m).
    pub eave_top: f32,
    /// Round footprint (a tower cone).
    pub round: bool,
    eave: Vec<Vec2>,
    faces: Vec<Face>,
    pitch: f32,
    /// Curvature (`RoofIntent::curve`) and the depth of the apex (where the curvature term returns to zero).
    curve: f32,
    dtop: f32,
    /// Depth of the outer wall face (the curvature starts there).
    dwall: f32,
    /// Underside height at the outer wall face (every face meets the wall top there).
    ywall: f32,
    /// A gable's frame (ridge axis, extents along and across it in the eave outline) and how far its ends are hipped.
    gable: Option<GableFrame>,
    hip: f32,
    seed: u32,
    lo: Vec2,
    hi: Vec2,
}

/// Height of the bell profile at depth `d` (per unit pitch).
fn profile(d: f32) -> f32 {
    d - BELL * BELL_LEN * (1.0 - (-d / BELL_LEN).exp())
}

/// Slope of the bell profile at depth `d` (per unit pitch).
fn profile_slope(d: f32) -> f32 {
    1.0 - BELL * (-d / BELL_LEN).exp()
}

/// Signed area (x, z as a plane; positive counter-clockwise).
pub fn signed_area(p: &[Vec2]) -> f32 {
    let n = p.len();
    (0..n).map(|i| cross2(p[i], p[(i + 1) % n])).sum::<f32>() * 0.5
}

/// Ramer-Douglas-Peucker on a closed loop: the two points farthest apart split it into two open chains.
fn simplify_closed(p: &[Vec2], eps: f32) -> Vec<Vec2> {
    let n = p.len();
    if n < 4 {
        return p.to_vec();
    }
    let a = 0;
    let b = (0..n)
        .max_by(|&i, &j| p[i].distance_squared(p[a]).total_cmp(&p[j].distance_squared(p[a])))
        .unwrap_or(0);
    let a = (0..n)
        .max_by(|&i, &j| p[i].distance_squared(p[b]).total_cmp(&p[j].distance_squared(p[b])))
        .unwrap_or(0);
    let (a, b) = (a.min(b), a.max(b));
    fn rdp(p: &[Vec2], eps: f32, keep: &mut Vec<usize>, off: usize) {
        if p.len() < 3 {
            return;
        }
        let (s, e) = (p[0], p[p.len() - 1]);
        let d = (e - s).normalize_or(Vec2::X);
        let (mut best, mut at) = (0.0, 0);
        for (i, q) in p.iter().enumerate().take(p.len() - 1).skip(1) {
            let dist = cross2(d, *q - s).abs();
            if dist > best {
                best = dist;
                at = i;
            }
        }
        if best > eps {
            rdp(&p[..=at], eps, keep, off);
            keep.push(off + at);
            rdp(&p[at..], eps, keep, off + at);
        }
    }
    let chain1: Vec<Vec2> = p[a..=b].to_vec();
    let chain2: Vec<Vec2> = p[b..].iter().chain(p[..=a].iter()).copied().collect();
    let mut k1 = vec![0];
    rdp(&chain1, eps, &mut k1, 0);
    let mut k2 = Vec::new();
    rdp(&chain2, eps, &mut k2, 0);
    let mut out: Vec<Vec2> = k1.iter().map(|&i| chain1[i]).collect();
    out.push(chain1[chain1.len() - 1]);
    out.extend(k2.iter().map(|&i| chain2[i]));
    out
}

/// Vertices turning by more than 35° (corners) on a closed loop.
fn loop_corners(p: &[Vec2]) -> usize {
    let n = p.len();
    (0..n)
        .filter(|&i| {
            let (d0, d1) = (p[i] - p[(i + n - 1) % n], p[(i + 1) % n] - p[i]);
            d0.length() > 1e-4 && d1.length() > 1e-4 && d0.angle_to(d1).abs().to_degrees() > 35.0
        })
        .count()
}

/// The polygon `p` (counter-clockwise) grown outward by `o` (mitred, the mitre capped at 2.5 `o`).
fn offset(p: &[Vec2], o: f32) -> Vec<Vec2> {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (prev, next) = (p[(i + n - 1) % n], p[(i + 1) % n]);
            let n0 = -(p[i] - prev).normalize_or(Vec2::X).perp();
            let n1 = -(next - p[i]).normalize_or(Vec2::X).perp();
            let m = (n0 + n1).normalize_or(n0);
            let c = m.dot(n0).max(0.4);
            p[i] + m * (o / c)
        })
        .collect()
}

/// Whether `q` is inside the polygon `p` (even-odd).
fn inside(p: &[Vec2], q: Vec2) -> bool {
    let n = p.len();
    let mut c = false;
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        if (a.y > q.y) != (b.y > q.y) && q.x < a.x + (q.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            c = !c;
        }
    }
    c
}

/// Oriented bounding box of `p` with an axis along one of its edges: (long axis, min/max along it, min/max across).
fn obb(p: &[Vec2]) -> (Vec2, [f32; 2], [f32; 2]) {
    let n = p.len();
    let mut best = (f32::MAX, Vec2::X, [0.0; 2], [0.0; 2]);
    for i in 0..n {
        let u = (p[(i + 1) % n] - p[i]).normalize_or(Vec2::X);
        let v = u.perp();
        let (mut a, mut b) = ([f32::MAX, f32::MIN], [f32::MAX, f32::MIN]);
        for q in p {
            let (x, y) = (q.dot(u), q.dot(v));
            a = [a[0].min(x), a[1].max(x)];
            b = [b[0].min(y), b[1].max(y)];
        }
        let area = (a[1] - a[0]) * (b[1] - b[0]);
        if area < best.0 - 1e-4 {
            best = if a[1] - a[0] >= b[1] - b[0] { (area, u, a, b) } else { (area, v, b, [-a[1], -a[0]]) };
        }
    }
    (best.1, best.2, best.3)
}

/// The roof over `wall` with its walls' tops at `eave_top`, or `None` (open, roofless, flat, or too small).
pub fn plan(wall: &WallIntent, eave_top: f32) -> Option<RoofPlan> {
    let intent: RoofIntent = wall.roof_intent()?;
    if intent.kind == RoofKind::Flat {
        return None;
    }
    let raw: Vec<Vec2> = wall.path.iter().map(|q| Vec2::new(q[0], q[1])).collect();
    let perim: f32 = (0..raw.len()).map(|i| raw[i].distance(raw[(i + 1) % raw.len()])).sum();
    let area0 = signed_area(&raw).abs();
    let round = loop_corners(&raw) == 0 && 4.0 * std::f32::consts::PI * area0 / (perim * perim) > 0.75;
    // Round towers keep many facets (a smooth cone); polygons keep their corners.
    let mut poly = simplify_closed(&raw, if round { 0.02 } else { 0.12 });
    if poly.len() < 3 {
        return None;
    }
    let area = signed_area(&poly);
    if area.abs() < 3.0 || !area.is_finite() {
        return None;
    }
    if area < 0.0 {
        poly.reverse();
    }
    let (axis, ua, va) = obb(&poly);
    let kind = match intent.kind {
        RoofKind::Auto
            if !round && poly.len() == 4 && area.abs() / ((ua[1] - ua[0]) * (va[1] - va[0])) > 0.88 =>
        {
            RoofKind::Gable
        }
        RoofKind::Auto => RoofKind::Hip,
        k => k,
    };
    let pitch = intent.pitch.unwrap_or(if round { PITCH_TOWER } else { PITCH_HOUSE }).clamp(0.3, 4.0);
    let o = 0.5 * wall.thickness + intent.overhang.clamp(0.0, 1.5);
    let eave = offset(&poly, o);
    let n = eave.len();
    let hip = intent.hip.clamp(0.0, 1.0);
    let mut gable = None;
    let faces: Vec<Face> = if kind == RoofKind::Gable {
        let v = axis.perp();
        let (u0, u1) = (ua[0] - o, ua[1] + o);
        let (v0, v1) = (va[0] - o, va[1] + o);
        let at = |u: f32, w: f32| axis * u + v * w;
        gable = Some(GableFrame { axis, u: [u0, u1], v: [v0, v1] });
        let mut f = vec![
            Face { a: at(u0, v0), b: at(u1, v0), t: axis, n: v, bis: None, k: 1.0 },
            Face { a: at(u1, v1), b: at(u0, v1), t: -axis, n: -v, bis: None, k: 1.0 },
        ];
        // Hipped ends: the gable ends slope back, steeper the less they are hipped (1: a full hip).
        if hip > 0.0 {
            let k = 1.0 / hip;
            f.push(Face { a: at(u0, v1), b: at(u0, v0), t: -v, n: axis, bis: None, k });
            f.push(Face { a: at(u1, v0), b: at(u1, v1), t: v, n: -axis, bis: None, k });
        }
        f
    } else {
        let normal = |i: usize| (eave[(i + 1) % n] - eave[i]).normalize_or(Vec2::X).perp();
        (0..n)
            .map(|i| {
                let (a, b) = (eave[i], eave[(i + 1) % n]);
                let nrm = normal(i);
                let ba = (normal((i + n - 1) % n) + nrm).normalize_or(nrm);
                let bb = (nrm + normal((i + 1) % n)).normalize_or(nrm);
                Face { a, b, t: (b - a).normalize_or(Vec2::X), n: nrm, bis: Some((ba, bb)), k: 1.0 }
            })
            .collect()
    };
    let lo = eave.iter().fold(Vec2::splat(f32::MAX), |m, q| m.min(*q));
    let hi = eave.iter().fold(Vec2::splat(f32::MIN), |m, q| m.max(*q));
    // The underside meets the wall top at the outer wall face (depth = the overhang).
    let curve = intent.curve.clamp(gouache_world::ROOF_CURVE[0], gouache_world::ROOF_CURVE[1]);
    let mut r = RoofPlan {
        curve: 0.0,
        kind,
        eave_top,
        round,
        eave,
        faces,
        pitch,
        dtop: 1.0,
        dwall: o - 0.5 * wall.thickness,
        ywall: eave_top + LIFT,
        gable,
        hip,
        seed: wall.seed,
        lo,
        hi,
    };
    // Depth of the apex: the deepest point under the roof (15 cm grid, then the best cell's neighbourhood at 2 cm).
    let mut best = (0.0f32, (lo + hi) * 0.5);
    let cell = 0.15;
    let (nx, nz) = (
        (((hi.x - lo.x) / cell).ceil() as usize).min(400),
        (((hi.y - lo.y) / cell).ceil() as usize).min(400),
    );
    for z in 0..nz {
        for x in 0..nx {
            let p = lo + Vec2::new(x as f32 + 0.5, z as f32 + 0.5) * cell;
            if let Some((_, d)) = r.owner(p)
                && d > best.0
            {
                best = (d, p);
            }
        }
    }
    for z in -8..=8 {
        for x in -8..=8 {
            let p = best.1 + Vec2::new(x as f32, z as f32) * 0.02;
            if let Some((_, d)) = r.owner(p) {
                best.0 = best.0.max(d);
            }
        }
    }
    // (The apex was found without curvature: the curvature is defined from it.)
    r.dtop = best.0.max(r.dwall + 0.5);
    r.curve = curve;
    Some(r)
}

impl RoofPlan {
    /// Height of the cross-section at depth `d` per unit pitch: the eave bell, bent between the outer wall face and
    /// the apex by a power curve of the fraction `u` of the rise: concave `u^m` (m = 2^-curve), convex
    /// `1 - (1 - u)^m` (m = 2^curve: a dome, steep at the eaves and flat on top, its eave slope held under ~80° so the
    /// slates stay laid). Monotonic at any curvature; the wall face and the apex stay where they are.
    fn rise(&self, d: f32) -> f32 {
        let (pw, pt) = (profile(self.dwall), profile(self.dtop));
        if self.curve == 0.0 || d <= self.dwall || d >= self.dtop || pt <= pw {
            return profile(d);
        }
        let u = ((profile(d) - pw) / (pt - pw)).clamp(0.0, 1.0);
        let m = self.curve_power();
        let f = if self.curve < 0.0 { u.powf(m) } else { 1.0 - (1.0 - u).powf(m) };
        pw + (pt - pw) * f
    }

    /// Exponent of the curvature (see [`Self::rise`]).
    fn curve_power(&self) -> f32 {
        let m = self.curve.abs().exp2();
        if self.curve > 0.0 {
            // Convex: the eave slope is m × the plain slope there; keep it under about 5 (≈ 80°).
            let (pw, pt) = (profile(self.dwall), profile(self.dtop));
            let plain = self.pitch * (pt - pw) / (self.dtop - self.dwall).max(1e-3);
            m.min((5.0 / plain.max(1e-3)).max(1.0))
        } else {
            m
        }
    }

    /// Slope of [`Self::rise`] at depth `d`.
    fn slope(&self, d: f32) -> f32 {
        let (pw, pt) = (profile(self.dwall), profile(self.dtop));
        if self.curve == 0.0 || d <= self.dwall || d >= self.dtop || pt <= pw {
            return profile_slope(d);
        }
        let u = ((profile(d) - pw) / (pt - pw)).clamp(0.0, 1.0);
        let m = self.curve_power();
        let df = if self.curve < 0.0 {
            m * u.max(1e-3).powf(m - 1.0)
        } else {
            m * (1.0 - u).max(0.0).powf(m - 1.0)
        };
        (df * profile_slope(d)).min(40.0)
    }

    /// Height of face `fi`'s underside at depth `d`.
    fn face_height(&self, fi: usize, d: f32) -> f32 {
        let k = self.faces[fi].k;
        self.ywall + self.pitch * k * (self.rise(d.max(0.0)) - self.rise(self.dwall))
    }

    /// Metres of drag per unit of curvature for the curvature gizmo (a quarter of the roof's rise).
    pub fn curve_scale(&self) -> f32 {
        self.pitch * (profile(self.dtop) - profile(self.dwall)) * 0.25
    }

    /// How far the gable ends are hipped (0 = gable, 1 = full hip); `None` unless this is a gable roof.
    pub fn hip(&self) -> Option<f32> {
        self.gable.map(|_| self.hip)
    }

    /// A gable's ridge end over its first end wall: the point on top, the unit direction along the ridge inward, and
    /// how far the ridge end retreats at a full hip (half the span across) — where the hip gizmo stands.
    pub fn ridge_end(&self) -> Option<(Vec3, Vec3, f32)> {
        let g = self.gable?;
        let half = 0.5 * (g.v[1] - g.v[0]);
        let top = self.apex()?.1;
        let vm = 0.5 * (g.v[0] + g.v[1]);
        let q = g.axis * (g.u[0] + self.dwall + self.hip * (half - self.dwall)) + g.axis.perp() * vm;
        Some((Vec3::new(q.x, top, q.y), Vec3::new(g.axis.x, 0.0, g.axis.y), half - self.dwall))
    }

    /// Curvature of the slopes.
    pub fn curve(&self) -> f32 {
        self.curve
    }

    /// A point half way up the slope of the first face, on the roof's top, and the roof's normal there: where the
    /// curvature gizmo stands.
    pub fn mid_slope(&self) -> Option<(Vec3, Vec3)> {
        let f = self.faces.first()?;
        let q = (f.a + f.b) * 0.5 + f.n * (0.5 * (self.dtop + self.dwall));
        let (_, d) = self.owner(q)?;
        let g = f.n * (self.pitch * f.k * self.slope(d));
        Some((self.surface(0, q, d), Vec3::new(-g.x, 1.0, -g.y).normalize()))
    }

    /// The face that owns `p` (the lowest valid one) and its depth, if `p` is under the roof.
    fn owner(&self, p: Vec2) -> Option<(usize, f32)> {
        if !inside(&self.eave, p) {
            return None;
        }
        // The lowest face (faces of one pitch: the nearest eave line).
        let rw = self.rise(self.dwall);
        let pick = |valid: &dyn Fn(&Face) -> bool| {
            self.faces
                .iter()
                .enumerate()
                .filter(|(_, f)| valid(f))
                .map(|(i, f)| (i, f.d(p), f.k * (self.rise(f.d(p)) - rw)))
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(i, d, _)| (i, d))
        };
        pick(&|f: &Face| f.valid(p)).or_else(|| pick(&|f: &Face| f.d(p) >= -1e-3))
    }

    /// Height of the roof's underside at `p` (m), if `p` is under the roof.
    pub fn height(&self, p: Vec2) -> Option<f32> {
        self.owner(p).map(|(fi, d)| self.face_height(fi, d))
    }

    /// The highest a wall may rise at `p` (centre line) with unit normal `nrm` and half-thickness `ht`: under the
    /// roof on both faces, never below the eaves.
    pub fn wall_top(&self, p: Vec2, nrm: Vec2, ht: f32) -> f32 {
        let h = |q: Vec2| self.height(q).unwrap_or(self.eave_top);
        (h(p + nrm * ht).min(h(p - nrm * ht)) - 0.012).max(self.eave_top)
    }

    /// Depth (plan distance from the eave line) of course k's lower edge, for every course: courses are spaced by
    /// `EXPOSURE` along the bell slope, jittered alike on every face so they meet at the hips.
    fn courses(&self, face_k: f32, dmax: f32) -> Vec<f32> {
        let mut out = Vec::new();
        let (mut d, mut len) = (0.0f32, 0.0f32);
        let step = 0.005;
        let mut k = 0u32;
        let mut next = 0.0;
        while d <= dmax + 0.2 {
            if len >= next {
                out.push(d);
                k += 1;
                let j = (h01(hk(self.seed, 0xc0, k as i32, 0x7c)) - 0.5) * 0.24 * EXPOSURE;
                next = k as f32 * EXPOSURE + j;
            }
            // Steps of at most 5 mm along the slope (a convex roof stands nearly upright at its eaves).
            let m = self.pitch * face_k * self.slope(d);
            let w = (1.0 + m * m).sqrt();
            let st = (step / w).max(0.0002);
            len += st * w;
            d += st;
        }
        out
    }

    /// Surface point (underside) at plan point `q` on face `fi` (depth `d`).
    fn surface(&self, fi: usize, q: Vec2, d: f32) -> Vec3 {
        Vec3::new(q.x, self.face_height(fi, d), q.y)
    }

    /// Every tile, cap and finial of the roof.
    pub fn tiles(&self) -> Vec<Brick> {
        let mut out = Vec::new();
        let dmax = self
            .faces
            .iter()
            .map(|f| self.eave.iter().map(|q| f.d(*q)).fold(0.0, f32::max))
            .fold(0.0, f32::max);
        for (fi, f) in self.faces.iter().enumerate() {
            let ds = self.courses(f.k, dmax);
            self.face_tiles(fi, f, &ds, &mut out);
        }
        self.caps(&mut out);
        if self.round {
            self.finial(&mut out);
        }
        out
    }

    fn face_tiles(&self, fi: usize, f: &Face, ds: &[f32], out: &mut Vec<Brick>) {
        let (smin, smax) = self
            .eave
            .iter()
            .map(|q| (*q - f.a).dot(f.t))
            .fold((f32::MAX, f32::MIN), |m, s| (m.0.min(s), m.1.max(s)));
        let plan = |s: f32, d: f32| f.a + f.t * s + f.n * d;
        let owns = |s: f32, d: f32| self.owner(plan(s, d)).is_some_and(|(o, _)| o == fi);
        // Where ownership flips between `s_in` (owned) and `s_out` along the course at depth `d`.
        let edge = |mut s_in: f32, mut s_out: f32, d: f32| {
            for _ in 0..10 {
                let m = 0.5 * (s_in + s_out);
                if owns(m, d) {
                    s_in = m;
                } else {
                    s_out = m;
                }
            }
            0.5 * (s_in + s_out)
        };
        // Course 0 is laid twice: a thin starter course under it, joints offset, so its joints never open onto the
        // deck (every course above has the one below under its joints).
        for kk in 0..ds.len() {
            let (k, starter) = if kk == 0 { (0, true) } else { (kk - 1, false) };
            if k + 1 >= ds.len() {
                break;
            }
            let (d0, d1) = (ds[k], ds[k + 1]);
            let dm = 0.5 * (d0 + d1);
            // Plan depth a tile's length reaches up the (possibly curved) slope from the course's lower edge.
            let lap_plan = {
                let (mut d, mut len) = (d0, 0.0f32);
                while len < EXPOSURE * TILE_LAP && d < d0 + EXPOSURE * TILE_LAP {
                    let m = self.pitch * f.k * self.slope(d);
                    let w = (1.0 + m * m).sqrt();
                    let step = (0.02 / w).max(0.0005);
                    len += step * w;
                    d += step;
                }
                d - d0
            };
            let _ = dm;
            let off = if k % 2 == 1 || starter { 0.5 } else { 0.0 }
                + (h01(hk(self.seed, k as u32 + u32::from(starter) * 0x100, 0, 0x0ff)) - 0.5) * 0.3;
            let at = |i: i32| {
                (i as f32 + off) * TILE_W
                    + (h01(hk(self.seed ^ fi as u32, k as u32 + u32::from(starter) * 0x100, i, 0xb0d)) - 0.5)
                        * TILE_W_JITTER
                        * TILE_W
            };
            let i0 = (smin / TILE_W - off).floor() as i32 - 1;
            let i1 = (smax / TILE_W - off).ceil() as i32 + 1;
            for i in i0..i1 {
                let (sa, sb) = (at(i), at(i + 1));
                // Owned stretch of the tile's width at its lower edge and at the top of its exposed part: (left,
                // right, cut on the left, cut on the right), by samples then bisection.
                const N: usize = 13;
                let step = (sb - sa) / (N - 1) as f32;
                let span = |d: f32| -> Option<(f32, f32, bool, bool)> {
                    let own: [bool; N] = std::array::from_fn(|j| owns(sa + step * j as f32, d));
                    let first = own.iter().position(|&o| o)?;
                    let last = own.iter().rposition(|&o| o)?;
                    let s_j = |j: usize| sa + step * j as f32;
                    let l = if first > 0 { edge(s_j(first), s_j(first - 1), d) } else { sa };
                    let r = if last < N - 1 { edge(s_j(last), s_j(last + 1), d) } else { sb };
                    Some((l, r, first > 0, last < N - 1))
                };
                let (lo_d, hi_d) = (d0 + 0.01, d1.max(d0 + 0.02));
                let (lo, hi) = (span(lo_d), span(hi_d));
                // Mid-band too: at a valley the owned stretch need not grow or shrink steadily up the course.
                let mid = span(0.5 * (lo_d + hi_d));
                if lo.is_none() && hi.is_none() && mid.is_none() {
                    continue;
                }
                let (lo, hi) = match (lo, hi, mid) {
                    (None, None, Some(m)) => (Some(m), Some(m)),
                    (l, h, _) => (l, h),
                };
                // A depth with nothing owned is cut across its whole width (towards the other depth's stretch).
                let (lo, hi) = match (lo, hi) {
                    (Some(l), Some(h)) => (l, h),
                    (Some(l), None) => (l, (l.1, l.0, true, true)),
                    (None, Some(h)) => ((h.1, h.0, true, true), h),
                    (None, None) => continue,
                };
                let (ma, mb) = mid.map_or((f32::MAX, f32::MIN), |m| (m.0, m.1));
                let a = lo.0.min(hi.0).min(ma).max(sa);
                let b = lo.1.max(hi.1).max(mb).min(sb);
                // Slivers cut at a valley or hip stay (a cut slate), or the crease would open there.
                if b - a < 0.02 {
                    continue;
                }
                let sm = 0.5 * (a + b);
                // Up the slope until the face ends (ridge or hip), a tile's lap at most.
                // (Any of three points across: at a valley the owned stretch widens going up, at a hip it narrows;
                // the trims cut the rest.)
                let across = [a + 0.01, a + 0.25 * (b - a), sm, b - 0.25 * (b - a), b - 0.01];
                let step = (lap_plan / 24.0).clamp(0.001, 0.02);
                let mut top = d0;
                let mut d = d0 + step.min(0.01);
                while d < d0 + lap_plan && across.iter().any(|&x| owns(x, d)) {
                    top = d;
                    d += step;
                }
                let top = (top + step).min(d0 + lap_plan);
                if self.surface(fi, plan(sm, d0), d0).distance(self.surface(fi, plan(sm, top), top)) < 0.06 {
                    continue;
                }
                let h = hk(self.seed ^ (fi as u32).wrapping_mul(0x51ed), kk as u32, i, 0x711e);
                let th = TILE_TH * if starter { 0.55 } else { 0.85 + 0.3 * h01(hash_u32(h ^ 1)) };
                // Rests on the course below at its lower edge, on the roof at its upper one (the starter lies flat,
                // the eave course on it).
                let below = if starter {
                    0.0
                } else if k == 0 {
                    0.6 * TILE_TH
                } else {
                    th
                };
                let lo3 = self.surface(fi, plan(sm, d0), d0);
                let hi3 = self.surface(fi, plan(sm, top), top);
                let up = (hi3 - lo3).normalize_or(Vec3::Y);
                let x3 = Vec3::new(f.t.x, 0.0, f.t.y);
                let nrm = {
                    let c = x3.cross(up);
                    if c.y < 0.0 { -c } else { c }
                };
                let lo3 = lo3 + nrm * below;
                let hi3 = hi3 + nrm * (0.25 * th);
                let (rx, ry, rz) = (
                    (h01(hash_u32(h ^ 2)) - 0.5) * 0.06,
                    (h01(hash_u32(h ^ 3)) - 0.5) * 0.07,
                    (h01(hash_u32(h ^ 4)) - 0.5) * 0.05,
                );
                let rot = frame(x3, hi3 - lo3)
                    * Quat::from_rotation_y(ry)
                    * Quat::from_rotation_x(rx)
                    * Quat::from_rotation_z(rz);
                let centre = 0.5 * (lo3 + hi3) + (rot * Vec3::Y) * (0.5 * th);
                // Cut ends: each a line in the tile's own x-z plane through the cut at both depths, a centimetre
                // past the crease so neighbouring faces close.
                let (ax, az) = (rot * Vec3::X, rot * Vec3::Z);
                let local = |s: f32, d: f32| {
                    let p = self.surface(fi, plan(s, d), d) - centre;
                    (p.dot(ax), p.dot(az))
                };
                let line = |(x1, z1): (f32, f32), (x2, z2): (f32, f32)| {
                    let c1 =
                        if (z2 - z1).abs() > 1e-4 { ((x2 - x1) / (z2 - z1)).clamp(-6.0, 6.0) } else { 0.0 };
                    (x1 - c1 * z1, c1)
                };
                let flip = ax.dot(x3) < 0.0;
                let mut trim = [-1e3, 0.0, 1e3, 0.0];
                let mut cut_end = |s_lo: f32, s_hi: f32, left: bool| {
                    let (c0, c1) = line(local(s_lo, lo_d), local(s_hi, hi_d));
                    // Left in s is −x in the tile unless its frame turned it round.
                    if left != flip {
                        trim[0] = c0 - 0.01;
                        trim[1] = c1;
                    } else {
                        trim[2] = c0 + 0.01;
                        trim[3] = c1;
                    }
                };
                if lo.2 || hi.2 {
                    cut_end(if lo.2 { lo.0 } else { a }, if hi.2 { hi.0 } else { a }, true);
                }
                if lo.3 || hi.3 {
                    cut_end(if lo.3 { lo.1 } else { b }, if hi.3 { hi.1 } else { b }, false);
                }
                let along = 0.5 * (b - a) - 0.5 * TILE_GAP * (0.6 + 0.8 * h01(hash_u32(h ^ 5)));
                let mut tile = tile_brick(
                    (TILE_KEY + (fi as u32) * 512 + kk as u32, i),
                    centre,
                    Vec3::new(along.max(0.03), 0.5 * th, 0.5 * lo3.distance(hi3)),
                    rot,
                    tile_color(self.seed, h, centre, kk),
                    h,
                );
                tile.trim = (trim != [-1e3, 0.0, 1e3, 0.0]).then_some(trim);
                out.push(tile);
            }
        }
    }

    /// Caps over convex creases (ridges, hips): two tiles bent over the crease, along its whole length.
    fn caps(&self, out: &mut Vec<Brick>) {
        // Sample ownership on a 10 cm grid; record each pair of faces that meet over a convex crease.
        let cell = 0.1;
        let nx = (((self.hi.x - self.lo.x) / cell).ceil() as usize).min(600);
        let nz = (((self.hi.y - self.lo.y) / cell).ceil() as usize).min(600);
        let at = |x: usize, z: usize| self.lo + Vec2::new(x as f32 + 0.5, z as f32 + 0.5) * cell;
        let mut owner = vec![usize::MAX; nx * nz];
        for z in 0..nz {
            for x in 0..nx {
                if let Some((o, _)) = self.owner(at(x, z)) {
                    owner[z * nx + x] = o;
                }
            }
        }
        // (i, j) → plan points on the crease (BTreeMap: deterministic order).
        let mut creases: std::collections::BTreeMap<(usize, usize), Vec<Vec2>> = Default::default();
        let mut valleys: std::collections::BTreeMap<(usize, usize), Vec<Vec2>> = Default::default();
        for z in 0..nz {
            for x in 0..nx {
                let a = owner[z * nx + x];
                if a == usize::MAX {
                    continue;
                }
                for (x2, z2) in [(x + 1, z), (x, z + 1)] {
                    if x2 >= nx || z2 >= nz {
                        continue;
                    }
                    let b = owner[z2 * nx + x2];
                    if b == usize::MAX || b == a {
                        continue;
                    }
                    let (p, q) = (at(x, z), at(x2, z2));
                    let (fa, fb) = (&self.faces[a], &self.faces[b]);
                    // Convex (ridge, hip): each face's plane carried across the crease runs above the other face;
                    // at a valley it runs below.
                    // (Equal on the crease itself: grid points can sit exactly on a hip.)
                    if fa.n.dot(fb.n) > CAP_MIN_DEG.to_radians().cos() {
                        continue;
                    }
                    let (ha, hb) =
                        (|x: Vec2| self.face_height(a, fa.d(x)), |x: Vec2| self.face_height(b, fb.d(x)));
                    if !(ha(q) >= hb(q) - 1e-4 && hb(p) >= ha(p) - 1e-4) {
                        valleys.entry((a.min(b), a.max(b))).or_default().push(0.5 * (p + q));
                        continue;
                    }
                    creases.entry((a.min(b), a.max(b))).or_default().push(0.5 * (p + q));
                }
            }
        }
        // Valleys: a liner of thin flat stones along the crease under the slates (as a real valley has), so the
        // slates cut on either side never open onto the roof's inside.
        for (vi, pts) in valleys.values().enumerate() {
            if pts.len() < 3 {
                continue;
            }
            let c = pts.iter().copied().sum::<Vec2>() / pts.len() as f32;
            let (mut sxx, mut sxy, mut syy) = (0.0f32, 0.0f32, 0.0f32);
            for q in pts {
                let d = *q - c;
                sxx += d.x * d.x;
                sxy += d.x * d.y;
                syy += d.y * d.y;
            }
            let ang = 0.5 * (2.0 * sxy).atan2(sxx - syy);
            let dir = Vec2::new(ang.cos(), ang.sin());
            let (p0, p1) = pts
                .iter()
                .map(|q| (*q - c).dot(dir))
                .fold((f32::MAX, f32::MIN), |m, s| (m.0.min(s), m.1.max(s)));
            let len = p1 - p0 + 0.1;
            let n = ((len / 0.5).round() as usize).max(1);
            let at = |s: f32| {
                let q = c + dir * s;
                Vec3::new(q.x, self.height(q).unwrap_or(self.eave_top), q.y)
            };
            for k in 0..n {
                let (a, b) =
                    (p0 - 0.05 + len * k as f32 / n as f32, p0 - 0.05 + len * (k + 1) as f32 / n as f32);
                let (pa, pb) = (at(a), at(b));
                let along = (pb - pa).normalize_or(Vec3::X);
                let side = Vec3::new(-dir.y, 0.0, dir.x);
                let rot = frame(along, side);
                let h = hk(self.seed ^ 0x7a11e7, vi as u32, k as i32, 0x7a1);
                let centre = 0.5 * (pa + pb) + (rot * Vec3::Y) * 0.012;
                out.push(tile_brick(
                    (CAP_KEY + 0x400 + vi as u32, k as i32),
                    centre,
                    Vec3::new(0.5 * (b - a) + 0.02, 0.012, 0.2),
                    rot,
                    tile_color(self.seed, h, centre, 0).map(|v| v * 0.8),
                    h,
                ));
            }
        }
        // Ends of every cap run (plan, height, crease): where several meet, a capstone closes the junction.
        let mut ends: Vec<(Vec2, f32, usize)> = Vec::new();
        for (ci, ((i, j), pts)) in creases.into_iter().enumerate() {
            let (fi, fj) = (self.faces[i], self.faces[j]);
            // Where both faces are equally high (exact for equal pitches; faces of different pitch weighted).
            let dn = fi.n * fi.k - fj.n * fj.k;
            if dn.length() < 1e-3 || pts.len() < 2 {
                continue;
            }
            let c = fi.k * fi.a.dot(fi.n) - fj.k * fj.a.dot(fj.n);
            let x0 = dn * (c / dn.length_squared());
            let dir = dn.perp().normalize_or(Vec2::X);
            let (p0, p1) = pts
                .iter()
                .map(|q| (*q - x0).dot(dir))
                .fold((f32::MAX, f32::MIN), |m, s| (m.0.min(s), m.1.max(s)));
            let (p0, p1) = (p0 - 0.05, p1 + 0.05);
            let len = p1 - p0;
            let n = ((len / 0.26).round() as usize).max(1);
            for e in [p0, p1] {
                let q = x0 + dir * e;
                ends.push((q, self.surface(i, q, fi.d(q)).y, ci));
            }
            // 3D normal of face f at plan point q.
            let normal = |f: &Face, q: Vec2| {
                let g = f.n * (self.pitch * f.k * self.slope(f.d(q).max(0.0)));
                Vec3::new(-g.x, 1.0, -g.y).normalize()
            };
            for k in 0..n {
                let (a, b) = (p0 + len * k as f32 / n as f32, p0 + len * (k + 1) as f32 / n as f32);
                let (qa, qb) = (x0 + dir * a, x0 + dir * b);
                let (pa, pb) = (self.surface(i, qa, fi.d(qa)), self.surface(i, qb, fi.d(qb)));
                let along = (pb - pa).normalize_or(Vec3::X);
                let mid = 0.5 * (qa + qb);
                // A ridge roll: a square bar along the crease, turned 45° so it straddles both faces.
                let nb = (normal(&fi, mid) + normal(&fj, mid)).normalize_or(Vec3::Y);
                let y0 = (nb - along * nb.dot(along)).normalize_or(Vec3::Y);
                let z0 = along.cross(y0);
                let s2 = std::f32::consts::FRAC_1_SQRT_2;
                let y = (y0 + z0) * s2;
                let rot = Quat::from_mat3(&Mat3::from_cols(along, y, along.cross(y)));
                let h = hk(self.seed ^ 0xca95, ci as u32, k as i32, 0xcab);
                let centre = 0.5 * (pa + pb) + y0 * (TILE_TH * 0.8);
                out.push(tile_brick(
                    (CAP_KEY + ci as u32, k as i32),
                    centre,
                    Vec3::new(0.5 * (b - a) + 0.012, 0.5 * CAP_W, 0.5 * CAP_W),
                    rot,
                    tile_color(self.seed, h, centre, 0).map(|v| v * 0.88),
                    h,
                ));
            }
        }
        let mut bosses: Vec<Vec2> = Vec::new();
        for &(q, y, ci) in &ends {
            let near: Vec<&(Vec2, f32, usize)> =
                ends.iter().filter(|e| e.2 != ci && e.0.distance(q) < 0.25).collect();
            if near.len() < 2 || bosses.iter().any(|b| b.distance(q) < 0.3) {
                continue;
            }
            let n = near.len() as f32 + 1.0;
            let c = (near.iter().map(|e| e.0).sum::<Vec2>() + q) / n;
            let top = (near.iter().map(|e| e.1).sum::<f32>() + y) / n;
            let h = hk(self.seed ^ 0xb055, bosses.len() as u32, 0, 0xb0);
            let centre = Vec3::new(c.x, top + 0.07, c.y);
            out.push(tile_brick(
                (CAP_KEY + 0x800 + bosses.len() as u32, 0),
                centre,
                Vec3::new(0.11, 0.09, 0.11),
                Quat::from_rotation_y(h01(h) * std::f32::consts::FRAC_PI_2),
                tile_color(self.seed, h, centre, 0).map(|v| v * 0.86),
                h,
            ));
            bosses.push(c);
        }
    }

    /// The top of the roof: the middle of its highest points (a cone's tip, the middle of a ridge) and its height.
    pub fn apex(&self) -> Option<(Vec2, f32)> {
        let cell = 0.1;
        let nx = (((self.hi.x - self.lo.x) / cell).ceil() as usize).min(600);
        let nz = (((self.hi.y - self.lo.y) / cell).ceil() as usize).min(600);
        let pts: Vec<(Vec2, f32)> = (0..nz)
            .flat_map(|z| (0..nx).map(move |x| (x, z)))
            .filter_map(|(x, z)| {
                let p = self.lo + Vec2::new(x as f32 + 0.5, z as f32 + 0.5) * cell;
                self.height(p).map(|h| (p, h))
            })
            .collect();
        let top = pts.iter().map(|q| q.1).fold(f32::MIN, f32::max);
        let near: Vec<Vec2> = pts.iter().filter(|q| q.1 > top - 0.02).map(|q| q.0).collect();
        if near.is_empty() {
            return None;
        }
        let at = near.iter().copied().sum::<Vec2>() / near.len() as f32;
        // Refined at 1 cm around it (a strongly concave roof rises to a sharp point).
        let mut best = (top, at);
        for z in -12..=12 {
            for x in -12..=12 {
                let p = at + Vec2::new(x as f32, z as f32) * 0.01;
                if let Some(h) = self.height(p)
                    && h > best.0
                {
                    best = (h, p);
                }
            }
        }
        Some((at, best.0))
    }

    /// Rise per metre inward from the eaves.
    pub fn pitch(&self) -> f32 {
        self.pitch
    }

    /// A stone finial on the apex of a round roof.
    fn finial(&self, out: &mut Vec<Brick>) {
        let Some((at, top)) = self.apex() else { return };
        let best = (top, at);
        // A broad capstone over the apex and a slim spike on it.
        let h = hk(self.seed, 0xf1, 0, 0xf1);
        let turn = Quat::from_rotation_y(h01(h) * 1.5);
        let c = |v: f32| tile_color(self.seed, h, Vec3::new(best.1.x, best.0, best.1.y), 0).map(|x| x * v);
        let base = Vec3::new(best.1.x, best.0 + 0.02, best.1.y);
        out.push(tile_brick((FINIAL_KEY, 0), base, Vec3::new(0.2, 0.13, 0.2), turn, c(0.85), h));
        out.push(tile_brick(
            (FINIAL_KEY, 1),
            base + Vec3::Y * 0.4,
            Vec3::new(0.06, 0.3, 0.06),
            turn,
            c(0.8),
            hash_u32(h ^ 1),
        ));
    }
}

/// Rotation whose local x is `x` exactly (or its reverse), local y up-ish and square to `z` (local z = x × y).
fn frame(x: Vec3, z: Vec3) -> Quat {
    let mut x = x.normalize_or(Vec3::X);
    let mut y = z.cross(x).normalize_or(Vec3::Y);
    if y.y < 0.0 {
        x = -x;
        y = -y;
    }
    Quat::from_mat3(&Mat3::from_cols(x, y, x.cross(y)))
}

fn tile_brick(key: (u32, i32), center: Vec3, half: Vec3, rot: Quat, color: [f32; 3], seed: u32) -> Brick {
    Brick {
        key,
        center,
        half,
        rot,
        shear: [0.0, 0.0],
        color,
        // No contact darkening on the roof.
        ground: center.y - 10.0,
        seed,
        seam_top: 0.0,
        open: [true, true],
        arch: None,
        taper: 1.0,
        mortar: (Vec3::ZERO, Vec3::ZERO),
        // Thin slates: corners nudged a little, mostly in plan.
        nudge: Vec3::new(0.6, 0.3, 0.7),
        trim: None,
    }
}

/// Slate colour: the roof's own blue-grey family, each tile varied, broad patches drifting to teal or grey, and
/// moss on some lower courses.
fn tile_color(seed: u32, h: u32, w: Vec3, course: usize) -> [f32; 3] {
    const FAMILIES: [[f32; 3]; 3] = [[0.45, 0.58, 0.61], [0.43, 0.57, 0.58], [0.48, 0.58, 0.58]];
    const TEAL: [f32; 3] = [0.4, 0.6, 0.58];
    let base = FAMILIES[(hash_u32(seed ^ 0x5a7e) % 3) as usize];
    // Broad patches drift to teal; each tile also leans its own way (some clearly teal, some greyer).
    let patch = gouache_procgen::noise::fbm2(w.x * 0.35, w.z * 0.35 + w.y * 0.2, seed ^ 0x9a7c, 2, 2.0, 0.5);
    let lean = 0.6 * (patch * 1.2).clamp(0.0, 1.0) + 0.3 * h01(hash_u32(h ^ 14)) * h01(hash_u32(h ^ 15));
    let mut c: [f32; 3] = std::array::from_fn(|i| base[i] + (TEAL[i] - base[i]) * lean.min(1.0));
    let v = 0.9 + 0.13 * h01(hash_u32(h ^ 11));
    let odd = h01(hash_u32(h ^ 12));
    let v = if odd < 0.05 {
        v * 0.88
    } else if odd > 0.96 {
        v * 1.06
    } else {
        v
    };
    for x in &mut c {
        *x *= v;
    }
    // Moss: patchy, likelier near the eaves.
    let moss =
        gouache_procgen::noise::fbm2(w.x * 0.9 + 3.1, w.z * 0.9 - w.y * 0.4, seed ^ 0x3055, 3, 2.1, 0.5);
    let near_eave = (1.0 - course as f32 / 14.0).clamp(0.0, 1.0);
    let m = ((moss + 0.15 * near_eave - 0.25) * 2.5).clamp(0.0, 0.6) * (0.6 + 0.4 * h01(hash_u32(h ^ 13)));
    let moss_c = [0.52, 0.56, 0.32];
    std::array::from_fn(|i| (c[i] + (moss_c[i] - c[i]) * m).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loop_wall(path: Vec<[f32; 2]>, kind: RoofKind) -> WallIntent {
        WallIntent {
            path,
            height: 3.0,
            thickness: 0.42,
            seed: 11,
            s0: 0.0,
            closed: true,
            roof: Some(RoofIntent { kind, ..Default::default() }),
            elevation: 0.0,
        }
    }

    fn rect(w: f32, d: f32) -> Vec<[f32; 2]> {
        let mut p = Vec::new();
        let corners = [[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]];
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            let n = ((b[0] - a[0]).hypot(b[1] - a[1]) / 0.5).round() as usize;
            for k in 0..n {
                let t = k as f32 / n as f32;
                p.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            }
        }
        p
    }

    #[test]
    fn a_rectangle_gets_a_gable_and_a_circle_a_steep_cone() {
        let r = plan(&loop_wall(rect(8.0, 5.0), RoofKind::Auto), 3.0).unwrap();
        assert_eq!(r.kind, RoofKind::Gable);
        assert!(!r.round);
        // Ridge along the long axis, at mid depth: higher than near either long side.
        let ridge = r.height(Vec2::new(4.0, 2.5)).unwrap();
        assert!(ridge > r.height(Vec2::new(4.0, 0.5)).unwrap() + 2.0);
        // Along the ridge it stays level (a gable, not a hip).
        assert!((r.height(Vec2::new(0.5, 2.5)).unwrap() - ridge).abs() < 1e-3);
        let circle: Vec<[f32; 2]> = (0..40)
            .map(|i| {
                let a = i as f32 / 40.0 * std::f32::consts::TAU;
                [2.5 * a.cos(), 2.5 * a.sin()]
            })
            .collect();
        let c = plan(&loop_wall(circle, RoofKind::Auto), 3.0).unwrap();
        assert!(c.round && c.kind == RoofKind::Hip);
        let apex = c.height(Vec2::ZERO).unwrap();
        assert!(apex - 3.0 > 2.5 * 1.6, "a tower cone is steep: {apex}");
    }

    #[test]
    fn the_roof_meets_the_wall_top_at_the_outer_face() {
        for kind in [RoofKind::Gable, RoofKind::Hip] {
            let r = plan(&loop_wall(rect(8.0, 5.0), kind), 3.0).unwrap();
            // Outer face of the long wall at z = 0 is z = -0.21.
            let h = r.height(Vec2::new(4.0, -0.21)).unwrap();
            assert!((h - 3.0 - LIFT).abs() < 0.02, "{kind:?}: {h}");
        }
    }

    #[test]
    fn hips_on_an_l_keep_a_straight_valley() {
        // L: 8 × 4 base with a 4 × 8 wing.
        let corners = [[0.0, 0.0], [8.0, 0.0], [8.0, 4.0], [4.0, 4.0], [4.0, 8.0], [0.0, 8.0]];
        let mut p = Vec::new();
        for i in 0..6 {
            let (a, b): ([f32; 2], [f32; 2]) = (corners[i], corners[(i + 1) % 6]);
            let n = ((b[0] - a[0]).hypot(b[1] - a[1]) / 0.5).round() as usize;
            for k in 0..n {
                let t = k as f32 / n as f32;
                p.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            }
        }
        let r = plan(&loop_wall(p, RoofKind::Auto), 3.0).unwrap();
        assert_eq!(r.kind, RoofKind::Hip);
        // The wing's ridge (x = 2) is as high as the base's ridge (z = 2): both are 4 m wide.
        let wing = r.height(Vec2::new(2.0, 6.5)).unwrap();
        let base = r.height(Vec2::new(6.5, 2.0)).unwrap();
        assert!((wing - base).abs() < 0.05, "{wing} vs {base}");
        // No trench across the wing from the base's inner eave line extended.
        let probe = r.height(Vec2::new(2.0, 4.4)).unwrap();
        assert!(probe > base - 0.05, "trench: {probe} vs {base}");
        let tiles = r.tiles();
        assert!(tiles.len() > 800, "{}", tiles.len());
    }

    /// Plan points under the eave outline (on a grid of `cell`) that no tile covers (its trimmed outline in the
    /// tile's plane, projected along the roof's height).
    pub(super) fn uncovered(r: &RoofPlan, cell: f32) -> (Vec<Vec2>, usize) {
        let tiles = r.tiles();
        let mut holes = Vec::new();
        let mut n = 0;
        let (nx, nz) = (((r.hi.x - r.lo.x) / cell) as usize, ((r.hi.y - r.lo.y) / cell) as usize);
        for z in 0..nz {
            for x in 0..nx {
                let p = r.lo + Vec2::new(x as f32 + 0.5, z as f32 + 0.5) * cell;
                // Keep off the outline itself (eaves and rakes end there by design).
                if r.height(p).is_none()
                    || (0..8).any(|k| {
                        let a = k as f32 * std::f32::consts::FRAC_PI_4;
                        r.height(p + Vec2::new(a.cos(), a.sin()) * 0.08).is_none()
                    })
                {
                    continue;
                }
                n += 1;
                let covered = tiles.iter().any(|t| {
                    // Ray straight down through the tile's box (slabs), its trim checked where the ray is inside.
                    let inv = t.rot.inverse();
                    let o = inv * (Vec3::new(p.x, t.center.y + 5.0, p.y) - t.center);
                    let d = inv * Vec3::NEG_Y;
                    let (mut t0, mut t1) = (f32::MIN, f32::MAX);
                    for ax in 0..3 {
                        let (oa, da, h) = (o[ax], d[ax], t.half[ax] + 0.003);
                        if da.abs() < 1e-6 {
                            if oa.abs() > h {
                                return false;
                            }
                            continue;
                        }
                        let (a, b) = ((-h - oa) / da, (h - oa) / da);
                        t0 = t0.max(a.min(b));
                        t1 = t1.min(a.max(b));
                    }
                    if t0 > t1 {
                        return false;
                    }
                    let l = o + d * (0.5 * (t0 + t1));
                    t.trim.is_none_or(|tr| {
                        l.x >= tr[0] + tr[1] * l.z - 0.003 && l.x <= tr[2] + tr[3] * l.z + 0.003
                    })
                });
                if !covered {
                    holes.push(p);
                }
            }
        }
        (holes, n)
    }

    #[test]
    fn every_roof_is_closed() {
        let corners = [[0.0, 0.0], [9.0, 0.0], [9.0, 4.5], [4.5, 4.5], [4.5, 9.0], [0.0, 9.0]];
        let mut l = Vec::new();
        for i in 0..6 {
            let (a, b): ([f32; 2], [f32; 2]) = (corners[i], corners[(i + 1) % 6]);
            let n = ((b[0] - a[0]).hypot(b[1] - a[1]) / 0.5).round() as usize;
            for k in 0..n {
                let t = k as f32 / n as f32;
                l.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            }
        }
        let mut bad = Vec::new();
        for (name, path, kind) in [
            ("gable", rect(8.0, 5.0), RoofKind::Auto),
            ("hip", rect(8.0, 5.0), RoofKind::Hip),
            ("l", l, RoofKind::Auto),
        ] {
            let r = plan(&loop_wall(path, kind), 3.0).unwrap();
            let (holes, n) = uncovered(&r, 0.05);
            let show: Vec<String> =
                holes.iter().take(16).map(|p| format!("({:.2},{:.2})", p.x, p.y)).collect();
            if holes.len() * 1000 > n {
                bad.push(format!("{name}: {} of {n} uncovered: {}", holes.len(), show.join(" ")));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn curvature_bends_the_slopes_but_keeps_eaves_and_apex() {
        let with = |c: f32, kind: RoofKind| {
            let mut w = loop_wall(rect(8.0, 5.0), kind);
            w.roof = Some(RoofIntent { kind, curve: c, ..Default::default() });
            plan(&w, 3.0).unwrap()
        };
        for kind in [RoofKind::Gable, RoofKind::Hip] {
            let flat = with(0.0, kind);
            let (_, top) = flat.apex().unwrap();
            for c in [-4.0, -1.2, 1.2, 4.0] {
                let r = with(c, kind);
                assert!((r.apex().unwrap().1 - top).abs() < 0.1, "{kind:?} {c}: apex moved");
                let eave = Vec2::new(4.0, -0.21);
                assert!((r.height(eave).unwrap() - flat.height(eave).unwrap()).abs() < 0.02);
                // Mid-slope rises (convex) or sinks (concave), more the stronger the curve.
                let mid = Vec2::new(4.0, 1.25);
                let dh = r.height(mid).unwrap() - flat.height(mid).unwrap();
                assert!(dh * c > 0.1, "{kind:?} {c}: {dh}");
                let (holes, n) = uncovered(&r, 0.05);
                assert!(holes.len() * 1000 <= 2 * n, "{kind:?} {c}: {} of {n} uncovered", holes.len());
            }
        }
    }

    #[test]
    fn a_gable_hips_back_to_slope_every_way() {
        let with = |hip: f32| {
            let mut w = loop_wall(rect(8.0, 5.0), RoofKind::Gable);
            w.roof = Some(RoofIntent { kind: RoofKind::Gable, hip, ..Default::default() });
            plan(&w, 3.0).unwrap()
        };
        let full = plan(&loop_wall(rect(8.0, 5.0), RoofKind::Hip), 3.0).unwrap();
        let gable = with(0.0);
        // Over the end wall, a gable stands at its ridge; a hip is down at the eaves; half-hips in between.
        let end = Vec2::new(0.5, 2.5);
        let (g, h5, h1) =
            (gable.height(end).unwrap(), with(0.5).height(end).unwrap(), with(1.0).height(end).unwrap());
        assert!(g > h5 + 0.5 && h5 > h1 + 0.5, "{g} {h5} {h1}");
        assert!((h1 - full.height(end).unwrap()).abs() < 0.02, "a full hip is the hip roof");
        for hip in [0.25, 0.5, 1.0] {
            let r = with(hip);
            assert!(r.ridge_end().is_some());
            let (holes, n) = uncovered(&r, 0.05);
            assert!(holes.len() * 1000 <= n, "hip {hip}: {} of {n} uncovered", holes.len());
        }
    }

    #[test]
    fn tiles_are_deterministic_and_finite() {
        let r = plan(&loop_wall(rect(7.0, 5.0), RoofKind::Auto), 2.8).unwrap();
        let a = r.tiles();
        let b = r.tiles();
        assert_eq!(a, b);
        assert!(a.iter().all(|t| t.center.is_finite() && t.rot.is_finite() && t.half.min_element() > 0.0));
        let keys: std::collections::BTreeSet<(u32, i32)> = a.iter().map(|t| t.key).collect();
        assert_eq!(keys.len(), a.len(), "tile keys are unique");
    }
}

#[cfg(test)]
mod scene_probe {
    /// The G8 scene's roofs (every building) have no holes.
    #[test]
    fn scene_roofs_are_closed() {
        let doc: gouache_world::SceneDoc =
            gouache_world::load_json(std::path::Path::new("../../scenes/g8_buildings.json")).unwrap();
        for w in &doc.all_walls() {
            if let Some(r) = super::plan(w, 3.0) {
                let (holes, n) = super::tests::uncovered(&r, 0.05);
                let show: Vec<String> =
                    holes.iter().take(20).map(|p| format!("({:.2},{:.2})", p.x, p.y)).collect();
                assert!(
                    holes.len() * 2000 <= n,
                    "seed {} {:?}: {} of {n}: {}",
                    w.seed,
                    r.kind,
                    holes.len(),
                    show.join(" ")
                );
            }
        }
    }
}
