//! Water bodies (G5, ADR-061): one water tool. A water stroke is intent — the path the user drew (a click is a
//! single point) with a radius and a depth. Everything else follows from the ground it was drawn over, by rule:
//! - the stroke digs down: a channel (or a round pit for a click) is carved under the water, banks gentle at the rim;
//! - the surface follows the terrain along the path, but water never climbs: it is the higher of the running minima
//!   of the ground from each end, so water flows downhill from both ends toward the lowest point (where it pools);
//! - the inclination sets the current: flat water is still (a pond, a canal), sloping water flows, a drop (a terrace
//!   riser, a cliff) is a waterfall with a plunge pool at its foot;
//! - the surface mesh is the heightfield grid over the body's footprint, each vertex at the surface height of its
//!   nearest course point (bends, ponds and falls alike), carrying flow and foam.
//!
//! Deterministic: plain float ops over the path in order, dense per-rectangle maps, no hash iteration.

use crate::brush::{DirtyRect, pond_bank, resample_path};
use crate::terrain::Heightfield;
use crate::water::WaterMesh;
use rayon::prelude::*;

/// Spacing of the course samples (m).
pub const STEP: f32 = 0.5;
/// Ground slope (rise/run) beyond which the water falls instead of flowing (≈ 31°, ADR-065).
pub const FALL_SLOPE: f32 = 0.6;
/// Slope (rise/run) beyond which flowing water breaks into a cascade of pools and little falls (≈ 14°, ADR-070).
pub const CASCADE_SLOPE: f32 = 0.25;
/// Target height of one cascade step (m).
const CASCADE_STEP: f32 = 0.7;

/// Turn every stretch of the surface steeper than `CASCADE_SLOPE` into a cascade (ADR-070): pools separated by falls
/// of about `CASCADE_STEP`, the run's total drop split evenly, so the cascade starts and ends exactly on the smooth
/// surface around it. Each pool sits at its downstream level (below the sloped surface, dug into the slope, never
/// floating above the ground); the falls are marked as fall edges in `cut` so later smoothing keeps them crisp.
/// `flags` marks the steep samples (stretches touching other water are never flagged: a join is not a cascade).
fn cascade_steps(s: &mut [f32], cut: &mut [bool], flags: &[bool]) {
    let m = s.len();
    if m < 3 {
        return;
    }
    let mut i = 0;
    while i < m {
        if !flags[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < m && flags[i] {
            i += 1;
        }
        let end = i - 1;
        let drop = s[start] - s[end];
        let n = (drop.abs() / CASCADE_STEP).round() as usize;
        if n == 0 || end <= start {
            continue;
        }
        let h = drop / n as f32;
        let top = s[start];
        // Level k (1..=n) below the top; each sample takes the level of the next crossing downstream (in index order
        // when the run descends with the index, the reverse otherwise).
        let level = |v: f32| -> f32 {
            let k = ((top - v) / h).ceil().clamp(1.0, n as f32);
            top - k * h
        };
        let mut prev: Option<f32> = None;
        for k in start..=end {
            let l = if drop > 0.0 { level(s[k]) } else { level(s[k]).max(top - h) };
            if let Some(p) = prev
                && (l - p).abs() > 1e-4
                && k > 0
            {
                cut[k - 1] = true;
            }
            prev = Some(l);
            s[k] = l;
        }
        // The entry into the run is a fall too (from the smooth surface down to the first pool).
        if start > 0 {
            cut[start - 1] = true;
        }
    }
}
/// Surface below the lowest bank (× depth): banks stand above the water.
const FREEBOARD: f32 = 0.3;
/// Water half-width as a fraction of the carve radius (where the bank profile crosses the surface).
pub const WATER_FRACTION: f32 = 0.64;
/// Slope below which water is still (no current).
const STILL_SLOPE: f32 = 0.004;
/// Current speeds (m/s) separating still / slow / fast water (plants, ADR-061).
pub const SLOW_SPEED: f32 = 0.05;
/// Above this the current is fast: no plants.
pub const FAST_SPEED: f32 = 1.2;
/// Segments per acceleration chunk.
const CHUNK: usize = 16;

/// A water body derived from a water stroke. Equality is the course's: the lookup grid is a cache derived from it
/// and the heightfield's grid (comparing it made the editor's per-frame change check ~30 % of a frame, ADR-094).
#[derive(Clone, Debug)]
pub struct WaterBody {
    /// Course samples (x, surface y, z), `STEP` apart (one point for a pond stamped in place).
    pub points: Vec<[f32; 3]>,
    /// Carve radius (m) per point (wider in plunge pools).
    pub radius: Vec<f32>,
    /// Bed below the surface (m) per point (deeper in plunge pools).
    pub depth: Vec<f32>,
    /// Flow direction per point (unit xz; zero where still).
    pub dir: Vec<[f32; 2]>,
    /// Current speed per point (m/s).
    pub speed: Vec<f32>,
    /// Foam per point 0..1 (falls, decaying downstream; rapids).
    pub foam: Vec<f32>,
    /// Number of fall edges before each point (a fall lies between i and j when these differ).
    pub falls: Vec<u16>,
    /// Flat core of the bank profile (× radius).
    pub hardness: f32,
    chunks: Vec<[f32; 4]>,
    /// Lookup grid on the heightfield's samples (`build_lookup`): terrain vertices, masks and grass query the body
    /// at every sample; an array read instead of a segment search.
    lookup: Option<Lookup>,
}

/// A stroke that ends on a drop carries on to its foot (ADR-088: "when I draw a waterfall I draw it to the bottom"):
/// a stroke stopped at the edge of a sloping face, or part way down it, ended the fall in mid-air. From the downstream
/// end (the lower one; water flows downhill whichever way it was drawn), when the ground ahead falls faster than
/// `FALL_SLOPE`, the course follows the way down — mostly straight on, turning toward the steepest descent — until it
/// has run 1.5 radii over gentle ground (the pool), reaches other water or leaves the terrain. Derived at every
/// layout (live while drawing, the same on replay); the stroke intent is unchanged.
fn extend_to_foot(hf: &Heightfield, pts: &mut Vec<[f32; 2]>, radius: f32) {
    let g = |p: [f32; 2]| hf.sample(p[0], p[1]);
    let lo = hf.origin;
    let hi = [hf.origin[0] + (hf.n - 1) as f32 * hf.cell, hf.origin[1] + (hf.n - 1) as f32 * hf.cell];
    let inside =
        |p: [f32; 2]| p[0] > lo[0] + 1.0 && p[1] > lo[1] + 1.0 && p[0] < hi[0] - 1.0 && p[1] < hi[1] - 1.0;
    let n = pts.len();
    // The downstream end: the lower one (ground averaged over a radius, so a dimple at one end does not decide).
    let avg = |p: [f32; 2]| {
        let r = radius * 0.5;
        (g(p) + g([p[0] + r, p[1]]) + g([p[0] - r, p[1]]) + g([p[0], p[1] + r]) + g([p[0], p[1] - r])) / 5.0
    };
    let reversed = avg(pts[0]) < avg(pts[n - 1]);
    if reversed {
        pts.reverse();
    }
    let unit = |v: [f32; 2]| {
        let l = v[0].hypot(v[1]);
        (l > 1e-6).then(|| [v[0] / l, v[1] / l])
    };
    let descent = |p: [f32; 2]| {
        let e = 0.5;
        unit([g([p[0] - e, p[1]]) - g([p[0] + e, p[1]]), g([p[0], p[1] - e]) - g([p[0], p[1] + e])])
    };
    let end = pts[n - 1];
    let Some(mut d) = unit([end[0] - pts[n - 2][0], end[1] - pts[n - 2][1]]) else {
        if reversed {
            pts.reverse();
        }
        return;
    };
    // Only when the stroke ends on or just before a drop (a stroke let go of short of the edge): within 3 m ahead
    // (along the stroke or straight down the slope) the ground falls at least 1 m, faster than a fall on average.
    let drop_ahead = |dir: [f32; 2]| {
        [1.0f32, 1.5, 2.0, 2.5, 3.0]
            .iter()
            .map(|&t| {
                let dz = g(end) - g([end[0] + dir[0] * t, end[1] + dir[1] * t]);
                if dz >= 1.0 && dz / t > FALL_SLOPE { 1.0 } else { 0.0 }
            })
            .fold(0.0, f32::max)
    };
    let ahead = drop_ahead(d).max(descent(end).map_or(0.0, drop_ahead));
    let water_at = |p: [f32; 2]| {
        existing_level(hf, p[0], p[1]).is_some()
            || hf
                .features
                .bodies
                .iter()
                .any(|b| b.nearest(p[0], p[1], 0.0).is_some_and(|h| h.dist < h.radius * 0.6))
    };
    if ahead > 0.5 && inside(end) && !water_at(end) {
        let mut p = end;
        let mut gentle = 0.0f32;
        for _ in 0..240 {
            if let Some(desc) = descent(p) {
                d = unit([d[0] * 0.6 + desc[0] * 0.4, d[1] * 0.6 + desc[1] * 0.4]).unwrap_or(d);
            }
            let next = [p[0] + d[0] * STEP, p[1] + d[1] * STEP];
            if !inside(next) {
                break;
            }
            let slope = (g(p) - g(next)) / STEP;
            pts.push(next);
            p = next;
            if water_at(next) {
                break;
            }
            gentle = if slope < 0.25 { gentle + STEP } else { 0.0 };
            if gentle >= radius * 1.5 {
                break;
            }
        }
    }
    if reversed {
        pts.reverse();
    }
}

/// Where the banks are read, × the carve radius (outside the channel and the plunge pools).
const BANK_REACH: f32 = 1.4;

impl PartialEq for WaterBody {
    fn eq(&self, other: &Self) -> bool {
        self.points == other.points
            && self.radius == other.radius
            && self.depth == other.depth
            && self.dir == other.dir
            && self.speed == other.speed
            && self.foam == other.foam
            && self.falls == other.falls
            && self.hardness == other.hardness
            && self.chunks == other.chunks
    }
}

impl WaterBody {
    /// A copy without the lookup grid (a cache of several MB on a long course): enough to compare against later.
    pub fn without_lookup(&self) -> Self {
        Self {
            points: self.points.clone(),
            radius: self.radius.clone(),
            depth: self.depth.clone(),
            dir: self.dir.clone(),
            speed: self.speed.clone(),
            foam: self.foam.clone(),
            falls: self.falls.clone(),
            hardness: self.hardness,
            chunks: self.chunks.clone(),
            lookup: None,
        }
    }
}

/// Nearest-point answers on a heightfield grid rectangle, up to `reach` beyond the carve radius.
#[derive(Clone, Debug, PartialEq)]
struct Lookup {
    origin: [f32; 2],
    cell: f32,
    rect: DirtyRect,
    reach: f32,
    hits: Vec<Option<WaterHit>>,
}

/// Reach of the lookup grid beyond the carve radius (m): covers the shore band, the bank current query and the grass
/// moisture reach (7 m; beyond the grid a query falls back to a search along the whole course — 40-130 ms/frame of
/// grass refresh next to a long stroke).
pub const LOOKUP_REACH: f32 = 8.0;

/// What a body is like at a query point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterHit {
    /// Horizontal distance to the course (m).
    pub dist: f32,
    /// Surface height (m).
    pub surface: f32,
    /// Carve radius (m).
    pub radius: f32,
    /// Flow direction (unit xz, zero where still).
    pub dir: [f32; 2],
    /// Current speed (m/s).
    pub speed: f32,
    /// Foam 0..1.
    pub foam: f32,
    /// Bed below the surface (m).
    pub depth: f32,
    /// Position along the course (point index + fraction).
    pub along: f32,
    /// Fall edges before this position (see `WaterBody::falls`).
    pub falls: u16,
    /// Which body (index in the scene's bodies; set when bodies are combined for drawing).
    pub body: u16,
    /// How far a falling sheet has left the cliff here (m, horizontal along `dir`): the parabola of water leaving
    /// the lip, `v·√(2·drop/g)` (ADR-078). Zero off falls.
    pub arc: f32,
    /// Progress down a fall: 0 at the lip, 1 at the foot; −1 off falls (ADR-079: strand density along the fall).
    pub prog: f32,
}

/// The surface of water already at (x, z) (bodies' water width, legacy pond discs), the lowest if several.
fn existing_level(hf: &Heightfield, x: f32, z: f32) -> Option<f32> {
    existing_level_within(hf, x, z, 0.0)
}

/// The lowest surface of other water whose water width comes within `reach` m of (x, z).
fn existing_level_within(hf: &Heightfield, x: f32, z: f32, reach: f32) -> Option<f32> {
    let mut level: Option<f32> = None;
    // Only water that is still there: ground raised above it since is dry land (ADR-070).
    let g = hf.sample(x, z);
    for b in &hf.features.bodies {
        if let Some(h) = b.nearest(x, z, reach)
            && h.dist <= h.radius * WATER_FRACTION + reach
            && (if reach > 0.0 { b.still_there(hf, h) } else { g < h.surface + 0.05 })
        {
            level = Some(level.map_or(h.surface, |l: f32| l.min(h.surface)));
        }
    }
    for w in &hf.features.water {
        let there =
            if reach > 0.0 { hf.sample(w.center[0], w.center[1]) < w.level } else { g < w.level + 0.05 };
        if (x - w.center[0]).hypot(z - w.center[1]) <= w.radius + reach && there {
            level = Some(level.map_or(w.level, |l: f32| l.min(w.level)));
        }
    }
    level
}

/// The ground a new stroke's water sees at (x, z): the terrain, except ground under or dug by other water that is
/// still there counts at that water's surface + `free` (water does not drain into water; ADR-062/070).
fn seen_ground(hf: &Heightfield, x: f32, z: f32, free: f32) -> f32 {
    let g = hf.sample(x, z);
    let mut level: Option<f32> = None;
    for b in &hf.features.bodies {
        if let Some(h) = b.nearest(x, z, 0.0)
            && h.dist < h.radius
            && g < h.surface + free + 0.15
        {
            level = Some(level.map_or(h.surface, |l: f32| l.min(h.surface)));
        }
    }
    level.or_else(|| existing_level(hf, x, z)).map_or(g, |l| l + free)
}

/// Where bodies overlap, the one the merged surface takes: water inside a footprint beats a margin sample; between
/// two footprints the lower surface (water drains into it), then the faster current.
fn pick(a: Option<WaterHit>, b: Option<WaterHit>) -> Option<WaterHit> {
    let (Some(x), Some(y)) = (a, b) else { return a.or(b) };
    let inside = |h: &WaterHit| h.dist <= h.radius * 0.8;
    Some(match (inside(&x), inside(&y)) {
        (true, false) => x,
        (false, true) => y,
        (true, true) => {
            if (x.surface - y.surface).abs() > 1e-4 {
                if x.surface < y.surface { x } else { y }
            } else if x.speed >= y.speed {
                x
            } else {
                y
            }
        }
        (false, false) => {
            if x.dist - x.radius <= y.dist - y.radius {
                x
            } else {
                y
            }
        }
    })
}

/// The merged water of several bodies at (x, z) (see [`pick`]).
pub fn merged_hit(bodies: &[WaterBody], x: f32, z: f32, reach: f32) -> Option<WaterHit> {
    bodies.iter().fold(None, |acc, b| pick(acc, b.nearest(x, z, reach)))
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn seg_dist(p: [f32; 2], a: [f32; 3], b: [f32; 3]) -> (f32, f32) {
    let (abx, abz) = (b[0] - a[0], b[2] - a[2]);
    let (apx, apz) = (p[0] - a[0], p[1] - a[2]);
    let len2 = abx * abx + abz * abz;
    let t = if len2 > 0.0 { ((apx * abx + apz * abz) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dz) = (apx - abx * t, apz - abz * t);
    ((dx * dx + dz * dz).sqrt(), t)
}

impl WaterBody {
    /// Lay a body along `path` (world xz as drawn) over the current ground. A path shorter than half the radius is a
    /// pond stamped at its centre. `None` for an empty path.
    pub fn layout(
        hf: &Heightfield,
        path: &[[f32; 2]],
        radius: f32,
        depth: f32,
        hardness: f32,
    ) -> Option<Self> {
        let first = *path.first()?;
        let mut pts = vec![first];
        pts.extend(resample_path(path, STEP, 0.0).0);
        let span = pts.iter().map(|p| (p[0] - first[0]).hypot(p[1] - first[1])).fold(0.0, f32::max);
        if span < radius * 0.5 {
            let n = path.len() as f32;
            let c = path.iter().fold([0.0, 0.0], |a, p| [a[0] + p[0] / n, a[1] + p[1] / n]);
            pts = vec![c];
        }
        if pts.len() > 1 {
            extend_to_foot(hf, &mut pts, radius);
        }
        let m = pts.len();
        let tangent = |i: usize| {
            let a = pts[i.saturating_sub(1)];
            let b = pts[(i + 1).min(m - 1)];
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let l = dx.hypot(dz);
            if l > 1e-6 { [dx / l, dz / l] } else { [1.0, 0.0] }
        };
        // Ground the water sees: the terrain, except that ground already under or dug by other water (within its
        // carve radius) counts at that water's surface + freeboard — water does not drain into water, and a stroke
        // painted over earlier water reads its level, not that water's dug slopes (no digging deeper).
        let free = FREEBOARD * depth;
        // Other water's ground counts at its level only while the ground there is no higher than that water dug it
        // (its bank slopes): ground painted up above it since is dry land with its own height (ADR-070).
        let others = |x: f32, z: f32| {
            let g = hf.sample(x, z);
            hf.features.bodies.iter().any(|b| {
                b.nearest(x, z, 0.0).is_some_and(|h| h.dist < h.radius && g < h.surface + free + 0.15)
            }) || existing_level(hf, x, z).is_some()
        };
        let bank = |x: f32, z: f32| {
            let g = hf.sample(x, z);
            let mut level: Option<f32> = None;
            for b in &hf.features.bodies {
                if let Some(h) = b.nearest(x, z, 0.0)
                    && h.dist < h.radius
                    && g < h.surface + free + 0.15
                {
                    level = Some(level.map_or(h.surface, |l: f32| l.min(h.surface)));
                }
            }
            let level = level.or_else(|| existing_level(hf, x, z));
            level.map_or(hf.sample(x, z), |l| l + free)
        };
        // Along the course (ADR-066): the centreline ground sets the slope, the current and the falls; the banks at
        // the water's edge (0.75 R across) only cap the level so it never stands above a low side. (ADR-065 took
        // the falls from the lowest bank 1.4 R out: on a hillside that sample swings across the slope wherever the
        // course bends, and every swing became a false cliff — staircases on gentle ground with wide strokes.)
        // A stamped pond (one point) reads its banks all round at BANK_REACH × R.
        let (centre, side): (Vec<f32>, Vec<f32>) = (0..m)
            .map(|i| {
                let p = pts[i];
                if m == 1 {
                    let r = radius * BANK_REACH;
                    let ring = (0..8).map(|k| {
                        let a = k as f32 * std::f32::consts::FRAC_PI_4;
                        bank(p[0] + a.cos() * r, p[1] + a.sin() * r)
                    });
                    let g = ring.fold(f32::INFINITY, f32::min);
                    return (g, g);
                }
                let t = tangent(i);
                let r = radius * 0.75;
                let (px, pz) = (-t[1] * r, t[0] * r);
                (bank(p[0], p[1]), bank(p[0] + px, p[1] + pz).min(bank(p[0] - px, p[1] - pz)))
            })
            .unzip();
        // Merging (ADR-062): where the course runs into other water, that water's surface is the level; where other
        // water comes within this water's width, the course may drain into it.
        let mut ground = centre;
        let own = radius * WATER_FRACTION;
        for (i, g) in ground.iter_mut().enumerate() {
            if let Some(level) = existing_level(hf, pts[i][0], pts[i][1]) {
                *g = level + free;
            } else if let Some(level) = existing_level_within(hf, pts[i][0], pts[i][1], own) {
                *g = g.min(level + free);
            }
        }
        // Falls: where the (3-tap median) centreline ground drops steeper than FALL_SLOPE between two samples. The
        // course is split there and each side smoothed alone, so a fall stays a crisp drop and nothing else becomes
        // one.
        let med: Vec<f32> = (0..m)
            .map(|i| {
                let (a, b, c) = (ground[i.saturating_sub(1)], ground[i], ground[(i + 1).min(m - 1)]);
                a.max(b).min(a.min(b).max(c))
            })
            .collect();
        // Meeting other water is never a fall (ADR-069): a step where the course enters or leaves other water is a
        // level difference between bodies, not steep terrain; it is smoothed into the join like any slope.
        let near_water: Vec<bool> = (0..m)
            .map(|i| {
                let (x, z) = (pts[i][0], pts[i][1]);
                // Within another body's dug footprint at all (its carved banks are steep by construction): no falls
                // or cascades detected there, whatever the ground's height.
                hf.features.bodies.iter().any(|b| b.nearest(x, z, 0.0).is_some_and(|h| h.dist < h.radius))
                    || existing_level(hf, x, z).is_some()
                    || others(x, z)
            })
            .collect();
        let mut cut: Vec<bool> = (0..m.saturating_sub(1))
            .map(|i| (med[i] - med[i + 1]).abs() > FALL_SLOPE * STEP && !near_water[i] && !near_water[i + 1])
            .collect();
        // Wide enough that bumps a few metres long vanish (they made pools behind them).
        // Steep stretches (ADR-070), from the unsmoothed ground: their ends bound the smoothing (an 8 m blur spread
        // any steep stretch below the threshold) and inside them the surface follows the ground before it is cut
        // into a cascade.
        let steep: Vec<bool> = (0..m)
            .map(|i| {
                let (a, b) = (i.saturating_sub(2), (i + 2).min(m - 1));
                b > a && (med[a] - med[b]).abs() / (STEP * (b - a) as f32) > CASCADE_SLOPE && !near_water[i]
            })
            .collect();
        let barrier: Vec<bool> =
            (0..m.saturating_sub(1)).map(|i| cut[i] || steep[i] != steep[i + 1]).collect();
        let sigma = radius.max(2.0) / STEP;
        let reach = (2.5 * sigma).ceil() as usize;
        let smooth_seg = |v: &[f32]| -> Vec<f32> {
            (0..m)
                .map(|i| {
                    let (mut sum, mut wsum) = (v[i], 1.0f32);
                    for dir in [-1isize, 1] {
                        let mut j = i as isize;
                        for k in 1..=reach {
                            let next = j + dir;
                            if next < 0 || next >= m as isize || barrier[j.min(next) as usize] {
                                break;
                            }
                            j = next;
                            let w = (-0.5 * (k as f32 / sigma).powi(2)).exp();
                            sum += v[j as usize] * w;
                            wsum += w;
                        }
                    }
                    sum / wsum
                })
                .collect()
        };
        let sc = smooth_seg(&med);
        let ss = smooth_seg(&side);
        // Parallel to the ground, a freeboard below it, and at least half a freeboard below the lower side bank.
        let smooth: Vec<f32> = (0..m).map(|i| (sc[i] - free).min(ss[i] - 0.5 * free)).collect();
        // No "water never climbs" pass (ADR-067): it held the level flat behind every gentle hump and released it
        // downstream — still pools (lily pads) and sloped steps, a staircase. The surface stays parallel to the
        // smoothed ground; small humps vanish in the smoothing, and the local angle sets the current.
        let mut s = smooth;
        for i in 0..m {
            if steep[i] {
                s[i] = (med[i] - free).min(side[i] - 0.5 * free);
            }
        }
        cascade_steps(&mut s, &mut cut, &steep);
        // Flow: toward the lower neighbour; speed from the slope (still below STILL_SLOPE).
        let mut dir = vec![[0.0f32; 2]; m];
        let mut speed = vec![0.0f32; m];
        let mut slope = vec![0.0f32; m];
        for i in 0..m {
            let (a, b) = (i.saturating_sub(1), (i + 1).min(m - 1));
            if a == b {
                continue;
            }
            let ds = (s[a] - s[b]) / (STEP * (b - a) as f32);
            slope[i] = ds.abs();
            if slope[i] < STILL_SLOPE {
                continue;
            }
            let t = tangent(i);
            dir[i] = if ds > 0.0 { t } else { [-t[0], -t[1]] };
            speed[i] = (5.0 * slope[i].sqrt()).min(4.0);
        }
        // Falls and their foam, carried downstream along the flow (forward for points flowing toward higher
        // indices, backward otherwise); plunge pools where the surface fell over the last ~2 m.
        let fall: Vec<f32> =
            slope.iter().map(|&k| smoothstep(FALL_SLOPE * 0.8, FALL_SLOPE * 1.5, k)).collect();
        let flows_fwd = |i: usize| i + 1 < m && s[i] > s[i + 1];
        let flows_bwd = |i: usize| i > 0 && s[i] > s[i - 1];
        let mut foam = vec![0.0f32; m];
        // The foam mass below a fall reaches ~2.5 channel radii before breaking up into flecks.
        let decay = (-STEP / (2.5 * radius).max(0.5)).exp();
        let mut carry = 0.0f32;
        for i in 0..m {
            carry = if i > 0 && flows_fwd(i - 1) { carry * decay } else { 0.0 };
            carry = carry.max(fall[i]);
            foam[i] = carry;
        }
        carry = 0.0;
        for i in (0..m).rev() {
            carry = if i + 1 < m && flows_bwd(i + 1) { carry * decay } else { 0.0 };
            carry = carry.max(fall[i]);
            // Rapids: a little foam well below the fall threshold, none on gentle water.
            foam[i] = foam[i].max(carry).max(smoothstep(0.2, FALL_SLOPE, slope[i]) * 0.4);
        }
        let back = (2.0 / STEP).ceil() as usize;
        let mut rad = Vec::with_capacity(m);
        let mut dep = Vec::with_capacity(m);
        for i in 0..m {
            let up = s[i.saturating_sub(back)].max(s[(i + back).min(m - 1)]);
            let pool = smoothstep(0.6, 2.0, up - s[i]);
            rad.push(radius * (1.0 + 0.35 * pool));
            dep.push(depth * (1.0 + 0.6 * pool));
        }
        let points = pts.iter().zip(&s).map(|(p, &y)| [p[0], y, p[1]]).collect();
        let _ = (rad, dep, cut);
        // The course only gives the footprint and the stroke's radius/depth; the level, current, falls and foam are
        // derived from the ground in space (ADR-071), so the order the stroke was painted in never matters.
        let mut body = Self::new(points, vec![radius; m], vec![depth; m], dir, speed, foam, hardness);
        body.derive_spatial(hf, free);
        Some(body)
    }

    /// A body from its course and per-point attributes (builds the query chunks).
    pub fn new(
        points: Vec<[f32; 3]>,
        radius: Vec<f32>,
        depth: Vec<f32>,
        dir: Vec<[f32; 2]>,
        speed: Vec<f32>,
        foam: Vec<f32>,
        hardness: f32,
    ) -> Self {
        let mut chunks = Vec::new();
        let last = points.len().saturating_sub(1);
        let mut c = 0;
        loop {
            let end = (c + CHUNK).min(last);
            let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            for i in c..=end {
                let r = radius[i];
                b = [
                    b[0].min(points[i][0] - r),
                    b[1].min(points[i][2] - r),
                    b[2].max(points[i][0] + r),
                    b[3].max(points[i][2] + r),
                ];
            }
            chunks.push(b);
            if end >= last {
                break;
            }
            c = end;
        }
        let falls = vec![0; points.len()];
        Self { points, radius, depth, dir, speed, foam, falls, hardness, chunks, lookup: None }
    }

    /// Derive the water from the ground in space (ADR-071), over the body's lookup rectangle on `hf` (the ground
    /// before this body digs): per sample, the ground, smoothed
    /// over the footprint without crossing cliffs, a freeboard below; slopes past `CASCADE_SLOPE` terrace into
    /// pools; current from the level's gradient; falls where it drops past `FALL_SLOPE`, their foam carried downhill;
    /// plunge pools (deeper bed) at their foot. Stores the lookup grid and resamples the per-point attributes.
    fn derive_spatial(&mut self, hf: &Heightfield, free: f32) {
        let r0 = self.radius.iter().copied().fold(0.0, f32::max);
        let Some(rect) = hf.box_rect(self.bounds(), LOOKUP_REACH) else { return };
        let (w, h) = (rect.x1 - rect.x0 + 1, rect.z1 - rect.z0 + 1);
        let cell = hf.cell;
        let hits = self.nearest_map(hf, rect, LOOKUP_REACH);
        let inf = |k: usize| hits[k].is_some_and(|c| c.dist < c.radius);
        let wx = |i: usize| hf.origin[0] + (rect.x0 + i) as f32 * cell;
        let wz = |j: usize| hf.origin[1] + (rect.z0 + j) as f32 * cell;
        // Ground as the water sees it (other water counts at its level + freeboard: water does not drain into water).
        let mut g = vec![0.0f32; w * h];
        for j in 0..h {
            for i in 0..w {
                g[j * w + i] = seen_ground(hf, wx(i), wz(j), free);
            }
        }
        // The ground under the footprint (a lowest-bank filter smeared drops along the flow: dropped, ADR-071).
        let lo: Vec<f32> = (0..w * h).map(|k| if inf(k) { g[k] } else { f32::NAN }).collect();
        // Smooth over the footprint, never across a cliff (separable, two rounds).
        let sig = (0.4 * r0).clamp(1.0, 2.5) / cell;
        let reach = (2.0 * sig).ceil() as isize;
        let kernel: Vec<f32> = (0..=reach).map(|t| (-0.5 * (t as f32 / sig).powi(2)).exp()).collect();
        let mut lv = lo.clone();
        for round in 0..4 {
            let horizontal = round % 2 == 0;
            let src = lv.clone();
            for j in 0..h {
                for i in 0..w {
                    let k = j * w + i;
                    if src[k].is_nan() {
                        continue;
                    }
                    let (mut sum, mut ws) = (src[k], 1.0f32);
                    for dir in [-1isize, 1] {
                        for (t, &kw) in kernel.iter().enumerate().skip(1) {
                            let o = dir * t as isize;
                            let (ii, jj) = if horizontal {
                                (i as isize + o, j as isize)
                            } else {
                                (i as isize, j as isize + o)
                            };
                            if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                                break;
                            }
                            let v = src[jj as usize * w + ii as usize];
                            if v.is_nan() || (v - src[k]).abs() > FALL_SLOPE * t as f32 * cell {
                                break;
                            }
                            sum += v * kw;
                            ws += kw;
                        }
                    }
                    lv[k] = sum / ws;
                }
            }
        }
        let mut level: Vec<f32> = lv.iter().map(|v| v - free).collect();
        // Gradient over ±2 cells within the footprint.
        let grad = |lev: &[f32], i: usize, j: usize| -> [f32; 2] {
            let at = |ii: isize, jj: isize| -> Option<f32> {
                (ii >= 0 && jj >= 0 && ii < w as isize && jj < h as isize)
                    .then(|| lev[jj as usize * w + ii as usize])
                    .filter(|v| !v.is_nan())
            };
            let (i, j) = (i as isize, j as isize);
            let c = lev[j as usize * w + i as usize];
            let d = |a: Option<f32>, b: Option<f32>, n: f32| match (a, b) {
                (Some(a), Some(b)) => (b - a) / (2.0 * n * cell),
                (Some(a), None) => (c - a) / (n * cell),
                (None, Some(b)) => (b - c) / (n * cell),
                _ => 0.0,
            };
            [d(at(i - 2, j), at(i + 2, j), 2.0), d(at(i, j - 2), at(i, j + 2), 2.0)]
        };
        // Cascades: terrace steep water into pools (blended in from the threshold: no edge of its own).
        let snapshot = level.clone();
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                if snapshot[k].is_nan() {
                    continue;
                }
                let gr = grad(&snapshot, i, j);
                let slope = gr[0].hypot(gr[1]);
                let t = smoothstep(CASCADE_SLOPE, CASCADE_SLOPE * 1.3, slope)
                    * (1.0 - smoothstep(FALL_SLOPE, FALL_SLOPE * 1.3, slope));
                if t > 0.0 {
                    // Soft staircase: continuous for any t (no step appears at the edge of the cascade zone); the
                    // riser narrows from the whole step (t = 0, the plain slope) to 15 % of it (t = 1: pools and
                    // near-vertical falls).
                    let u = snapshot[k] / CASCADE_STEP;
                    let (fl, fr) = (u.floor(), u - u.floor());
                    let r = 1.0 - 0.85 * t;
                    let rise = ((fr - (1.0 - r)) / r).clamp(0.0, 1.0);
                    level[k] = (fl + rise) * CASCADE_STEP;
                }
            }
        }
        // Current and falls from the final level.
        let mut dirv = vec![[0.0f32; 2]; w * h];
        let mut speed = vec![0.0f32; w * h];
        let mut slope = vec![0.0f32; w * h];
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                if level[k].is_nan() {
                    continue;
                }
                // Local slope of the smooth level (cascade terraces are flat pools, but the water still runs down).
                let gs = grad(&snapshot, i, j);
                let gl = grad(&level, i, j);
                let sl = gl[0].hypot(gl[1]).max(gs[0].hypot(gs[1]));
                slope[k] = gl[0].hypot(gl[1]);
                let gg = if gs[0].hypot(gs[1]) > 1e-6 { gs } else { gl };
                let l = gg[0].hypot(gg[1]);
                if sl >= STILL_SLOPE && l > 1e-6 {
                    dirv[k] = [-gg[0] / l, -gg[1] / l];
                    speed[k] = (5.0 * sl.sqrt()).min(4.0);
                }
            }
        }
        // Plunge pools: how far the water fell within 2 m (max filter of the level over the footprint).
        let rp = (2.0 / cell).ceil() as isize;
        let mut up = level.clone();
        for horizontal in [true, false] {
            let src = up.clone();
            for j in 0..h {
                for i in 0..w {
                    let k = j * w + i;
                    if src[k].is_nan() {
                        continue;
                    }
                    let mut v = src[k];
                    for o in -rp..=rp {
                        let (ii, jj) = if horizontal {
                            (i as isize + o, j as isize)
                        } else {
                            (i as isize, j as isize + o)
                        };
                        if ii >= 0 && jj >= 0 && ii < w as isize && jj < h as isize {
                            let s2 = src[jj as usize * w + ii as usize];
                            if !s2.is_nan() {
                                v = v.max(s2);
                            }
                        }
                    }
                    up[k] = v;
                }
            }
        }
        // Foam (ADR-075): born at the foot of a fall — where the level fell more than 0.6 m within 2 m and the water
        // is no longer steep (the plunge pool) — plus a little on rapids; never on the lip or the falling face (the
        // sheet's own strands draw that). Carried downhill and along pools with a decay over ~1.2 R.
        let mut foam: Vec<f32> = (0..w * h)
            .map(|k| {
                if level[k].is_nan() {
                    return 0.0;
                }
                let foot =
                    smoothstep(0.6, 2.0, up[k] - level[k]) * (1.0 - smoothstep(0.3, FALL_SLOPE, slope[k]));
                foot.max(
                    smoothstep(0.2, FALL_SLOPE, slope[k])
                        * 0.4
                        * (1.0 - smoothstep(FALL_SLOPE, 0.9, slope[k])),
                )
            })
            .collect();
        let decay1 = (-cell / (1.2 * r0).max(0.5)).exp();
        let decay2 = decay1.powf(std::f32::consts::SQRT_2);
        for _ in 0..2 {
            for pass in 0..2 {
                let rows: Vec<usize> = if pass == 0 { (0..h).collect() } else { (0..h).rev().collect() };
                let cols: Vec<usize> = if pass == 0 { (0..w).collect() } else { (0..w).rev().collect() };
                let s = if pass == 0 { -1isize } else { 1 };
                for &j in &rows {
                    for &i in &cols {
                        let k = j * w + i;
                        if level[k].is_nan() {
                            continue;
                        }
                        for (di, dj, dec) in [(s, 0, decay1), (0, s, decay1), (s, s, decay2), (-s, s, decay2)]
                        {
                            let (ii, jj) = (i as isize + di, j as isize + dj);
                            if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                                continue;
                            }
                            let kk = jj as usize * w + ii as usize;
                            // Only from upstream (its level at least ours): foam runs downhill and across pools.
                            if !level[kk].is_nan() && level[kk] >= level[k] - 0.02 {
                                foam[k] = foam[k].max(foam[kk] * dec);
                            }
                        }
                    }
                }
            }
        }
        // Outside the footprint (bank margin, masks): the level of the nearest footprint sample (chamfer copy).
        let mut near = level.clone();
        let mut nd = vec![f32::MAX; w * h];
        for k in 0..w * h {
            if !near[k].is_nan() {
                nd[k] = 0.0;
            }
        }
        for pass in 0..2 {
            let rows: Vec<usize> = if pass == 0 { (0..h).collect() } else { (0..h).rev().collect() };
            let cols: Vec<usize> = if pass == 0 { (0..w).collect() } else { (0..w).rev().collect() };
            let s = if pass == 0 { -1isize } else { 1 };
            for &j in &rows {
                for &i in &cols {
                    let k = j * w + i;
                    for (di, dj, d) in [
                        (s, 0, 1.0),
                        (0, s, 1.0),
                        (s, s, std::f32::consts::SQRT_2),
                        (-s, s, std::f32::consts::SQRT_2),
                    ] {
                        let (ii, jj) = (i as isize + di, j as isize + dj);
                        if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                            continue;
                        }
                        let kk = jj as usize * w + ii as usize;
                        if nd[kk] + d < nd[k] {
                            nd[k] = nd[kk] + d;
                            near[k] = near[kk];
                        }
                    }
                }
            }
        }
        // The arc of falling sheets (ADR-078): v·√(2·drop/g) along the flow on the falling face; both the offset and
        // its direction smoothed over the face (σ ≈ 1 m) so neighbouring vertices move together (raw per-sample
        // values folded the sheet like cloth and fanned it past the cliff walls).
        let mut arc_raw = vec![0.0f32; w * h];
        let mut dir_raw = vec![[0.0f32; 2]; w * h];
        for k in 0..w * h {
            if level[k].is_nan() {
                continue;
            }
            let on_face = smoothstep(FALL_SLOPE * 0.8, FALL_SLOPE * 1.5, slope[k]);
            let drop = (up[k] - level[k]).max(0.0);
            // Fall time over the height fallen so far, times a launch speed of ~2 m/s: ~1 m out at the foot of a
            // 2.5 m fall, so the sheet clears the cliff in a visible curve (a slow 1.2 m/s barely left the rock).
            arc_raw[k] = 2.0 * (2.0 * drop / 9.81).sqrt() * on_face;
            dir_raw[k] = [dirv[k][0] * on_face, dirv[k][1] * on_face];
        }
        let rs = (1.0 / cell).ceil() as isize;
        let mut arc_s = vec![0.0f32; w * h];
        let mut arc_d = vec![[0.0f32; 2]; w * h];
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                if arc_raw[k] <= 0.0 {
                    continue;
                }
                let (mut a, mut d, mut ws) = (0.0f32, [0.0f32; 2], 0.0f32);
                for dj in -rs..=rs {
                    for di in -rs..=rs {
                        let (ii, jj) = (i as isize + di, j as isize + dj);
                        if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                            continue;
                        }
                        let kk = jj as usize * w + ii as usize;
                        if level[kk].is_nan() {
                            continue;
                        }
                        let g = (-((di * di + dj * dj) as f32) * cell * cell / 2.0).exp();
                        a += arc_raw[kk] * g;
                        d = [d[0] + dir_raw[kk][0] * g, d[1] + dir_raw[kk][1] * g];
                        ws += g;
                    }
                }
                let l = d[0].hypot(d[1]);
                arc_s[k] = a / ws;
                arc_d[k] = if l > 1e-4 { [d[0] / l, d[1] / l] } else { dirv[k] };
            }
        }
        // Progress down each fall (ADR-079): the level between the highest and lowest water within 5 m (the lip and
        // the pool of a cliff are a few metres apart horizontally), on the falling face only.
        let r5 = (5.0 / cell).ceil() as isize;
        let filt = |src: &[f32], hi: bool| -> Vec<f32> {
            let mut cur = src.to_vec();
            for horizontal in [true, false] {
                let prev = cur.clone();
                for j in 0..h {
                    for i in 0..w {
                        let k = j * w + i;
                        if prev[k].is_nan() {
                            continue;
                        }
                        let mut v = prev[k];
                        for o in -r5..=r5 {
                            let (ii, jj) = if horizontal {
                                (i as isize + o, j as isize)
                            } else {
                                (i as isize, j as isize + o)
                            };
                            if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                                continue;
                            }
                            let q = prev[jj as usize * w + ii as usize];
                            if !q.is_nan() {
                                v = if hi { v.max(q) } else { v.min(q) };
                            }
                        }
                        cur[k] = v;
                    }
                }
            }
            cur
        };
        let (top, bot) = (filt(&level, true), filt(&level, false));
        let prog: Vec<f32> = (0..w * h)
            .map(|k| {
                let span = top[k] - bot[k];
                if level[k].is_nan() || arc_s[k] <= 0.0 || span < 0.6 {
                    -1.0
                } else {
                    ((top[k] - level[k]) / span).clamp(0.0, 1.0)
                }
            })
            .collect();
        let base_depth = self.depth.iter().copied().fold(0.0, f32::max);
        let out: Vec<Option<WaterHit>> = (0..w * h)
            .map(|k| {
                let mut hit = hits[k]?;
                let lvl = if level[k].is_nan() { near[k] } else { level[k] };
                if lvl.is_nan() {
                    return None;
                }
                let pool = if level[k].is_nan() { 0.0 } else { smoothstep(0.6, 2.0, up[k] - level[k]) };
                hit.surface = lvl;
                hit.dir = dirv[k];
                hit.speed = speed[k];
                hit.foam = foam[k].min(1.0);
                hit.depth = base_depth * (1.0 + 0.6 * pool);
                hit.falls = 0;
                // The sheet leaves the lip with the current's speed (at least 1.4 m/s) and falls freely: offset
                // along the flow by v·√(2·drop/g) on the falling face (not on the lip nor the pool below it).
                hit.arc = arc_s[k];
                hit.prog = prog[k];
                if arc_s[k] > 0.0 {
                    hit.dir = arc_d[k];
                }
                Some(hit)
            })
            .collect();
        self.lookup = Some(Lookup { origin: hf.origin, cell, rect, reach: LOOKUP_REACH, hits: out });
        // Per-point attributes from the grid; fall edges along the course where the level drops sharply.
        let mut n = 0u16;
        let mut prev: Option<f32> = None;
        for p in 0..self.points.len() {
            let q = self.points[p];
            if let Some(hit) = self.nearest(q[0], q[2], 0.0) {
                self.points[p][1] = hit.surface;
                self.dir[p] = hit.dir;
                self.speed[p] = hit.speed;
                self.foam[p] = hit.foam;
                self.depth[p] = hit.depth;
                if prev.is_some_and(|y| (y - hit.surface).abs() > 0.25) {
                    n += 1;
                }
                prev = Some(hit.surface);
            }
            self.falls[p] = n;
        }
    }

    /// Whether the water of `hit` is still there: the ground at its course point is below its surface (not painted
    /// over since).
    fn still_there(&self, hf: &Heightfield, hit: WaterHit) -> bool {
        let i = (hit.along.round() as usize).min(self.points.len() - 1);
        let p = self.points[i];
        hf.sample(p[0], p[2]) < hit.surface
    }

    /// Bounding box [x0, z0, x1, z1] of the carved footprint.
    pub fn bounds(&self) -> [f32; 4] {
        self.chunks.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |a, b| {
            [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
        })
    }

    /// Build the lookup grid on `hf`'s samples (after carving; the answers do not depend on the heights).
    /// The levels are blurred once here (`blur_levels`), so the drawn surface, the masks, the plants and later
    /// strokes all read the same smooth level, and redrawing the water does not redo it for unchanged bodies.
    /// Since ADR-071 the lookup is derived with the layout (from the ground before digging) and kept; this only
    /// builds a plain one for bodies made without a layout.
    pub fn build_lookup(&mut self, hf: &Heightfield) {
        if self.lookup.as_ref().is_some_and(|l| l.origin == hf.origin && l.cell == hf.cell) {
            return;
        }
        self.lookup = hf.box_rect(self.bounds(), LOOKUP_REACH).map(|rect| Lookup {
            origin: hf.origin,
            cell: hf.cell,
            rect,
            reach: LOOKUP_REACH,
            hits: self.nearest_map(hf, rect, LOOKUP_REACH),
        });
    }

    /// The body's (blurred) answers over its own grid rectangle on `hf`: the lookup grid when it matches `hf`, else
    /// computed now.
    fn level_map(&self, hf: &Heightfield) -> Option<(DirtyRect, std::borrow::Cow<'_, [Option<WaterHit>]>)> {
        if let Some(l) = &self.lookup
            && l.origin == hf.origin
            && l.cell == hf.cell
        {
            return Some((l.rect, std::borrow::Cow::Borrowed(&l.hits)));
        }
        let rect = hf.box_rect(self.bounds(), LOOKUP_REACH)?;
        Some((rect, std::borrow::Cow::Owned(self.nearest_map(hf, rect, LOOKUP_REACH))))
    }

    /// The body at (x, z): nearest course point within `reach` m beyond the carve radius, or `None`. With a lookup
    /// grid (and `reach` within it) the answer is the nearest grid sample's.
    pub fn nearest(&self, x: f32, z: f32, reach: f32) -> Option<WaterHit> {
        if let Some(l) = &self.lookup
            && reach <= l.reach
        {
            let gx = ((x - l.origin[0]) / l.cell).round();
            let gz = ((z - l.origin[1]) / l.cell).round();
            if gx < l.rect.x0 as f32
                || gz < l.rect.z0 as f32
                || gx > l.rect.x1 as f32
                || gz > l.rect.z1 as f32
            {
                return None;
            }
            let w = l.rect.x1 - l.rect.x0 + 1;
            let hit = l.hits[(gz as usize - l.rect.z0) * w + (gx as usize - l.rect.x0)]?;
            return (hit.dist <= hit.radius + reach).then_some(hit);
        }
        let m = self.points.len();
        let mut best: Option<(f32, usize, f32)> = None;
        for (k, b) in self.chunks.iter().enumerate() {
            if x < b[0] - reach || x > b[2] + reach || z < b[1] - reach || z > b[3] + reach {
                continue;
            }
            if m == 1 {
                best = Some((seg_dist([x, z], self.points[0], self.points[0]).0, 0, 0.0));
                break;
            }
            for i in k * CHUNK..((k + 1) * CHUNK).min(m - 1) {
                let (d, t) = seg_dist([x, z], self.points[i], self.points[i + 1]);
                if best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, i, t));
                }
            }
        }
        let (dist, i, t) = best?;
        let hit = self.hit_at(dist, i, t);
        (dist <= hit.radius + reach).then_some(hit)
    }
}

impl WaterBody {
    /// The attributes at course position (segment `i`, fraction `t`) at horizontal distance `dist`.
    fn hit_at(&self, dist: f32, i: usize, t: f32) -> WaterHit {
        let j = (i + 1).min(self.points.len() - 1);
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let (a, b) = (self.dir[i], self.dir[j]);
        let d = [lerp(a[0], b[0]), lerp(a[1], b[1])];
        let l = d[0].hypot(d[1]);
        WaterHit {
            dist,
            surface: lerp(self.points[i][1], self.points[j][1]),
            radius: lerp(self.radius[i], self.radius[j]),
            dir: if l > 1e-4 { [d[0] / l, d[1] / l] } else { [0.0, 0.0] },
            speed: lerp(self.speed[i], self.speed[j]),
            foam: lerp(self.foam[i], self.foam[j]),
            depth: lerp(self.depth[i], self.depth[j]),
            along: i as f32 + t,
            falls: if t < 0.5 { self.falls[i] } else { self.falls[j] },
            body: 0,
            arc: 0.0,
            prog: -1.0,
        }
    }

    /// The body at every grid sample of `rect` within the carve radius + `reach` (dense, row-major; `None` beyond).
    /// Rasterised segment by segment over each segment's own box: a long diagonal stroke costs its length, not its
    /// bounding box × its length (per-sample queries cost 43 ms/frame while dragging).
    pub fn nearest_map(&self, hf: &Heightfield, rect: DirtyRect, reach: f32) -> Vec<Option<WaterHit>> {
        let (w, h) = (rect.x1 - rect.x0 + 1, rect.z1 - rect.z0 + 1);
        let mut best: Vec<(f32, u32, f32)> = vec![(f32::MAX, 0, 0.0); w * h];
        let m = self.points.len();
        for i in 0..m.saturating_sub(1).max(1) {
            let (a, b) = (self.points[i], self.points[(i + 1).min(m - 1)]);
            let r = self.radius[i].max(self.radius[(i + 1).min(m - 1)]) + reach;
            let Some(sr) = hf.box_rect([a[0].min(b[0]), a[2].min(b[2]), a[0].max(b[0]), a[2].max(b[2])], r)
            else {
                continue;
            };
            for z in sr.z0.max(rect.z0)..=sr.z1.min(rect.z1) {
                for x in sr.x0.max(rect.x0)..=sr.x1.min(rect.x1) {
                    let wx = hf.origin[0] + x as f32 * hf.cell;
                    let wz = hf.origin[1] + z as f32 * hf.cell;
                    let (d, t) = seg_dist([wx, wz], a, b);
                    let e = &mut best[(z - rect.z0) * w + (x - rect.x0)];
                    if d < e.0 {
                        *e = (d, i as u32, t);
                    }
                }
            }
        }
        best.into_iter()
            .map(|(d, i, t)| {
                if d == f32::MAX {
                    return None;
                }
                let hit = self.hit_at(d, i as usize, t);
                (d <= hit.radius + reach).then_some(hit)
            })
            .collect()
    }
}

/// Blend the combined levels of several bodies where they meet (ADR-069; separable Gaussian, σ = 3 m, two rounds),
/// limited to the samples where `mask` is set (all when `None`). Never across a fall: within a body a drop steeper
/// than `FALL_SLOPE`, between bodies a level difference over 1 m (ADR-071). `buried` marks samples whose water is
/// under ground painted up since: they never blend with another body.
fn blur_levels_masked(
    hits: &mut [Option<WaterHit>],
    w: usize,
    h: usize,
    cell: f32,
    mask: Option<&[bool]>,
    buried: Option<&[bool]>,
) {
    let sig = 3.0 / cell;
    let reach = (2.0 * sig).ceil() as isize;
    let kernel: Vec<f32> = (0..=reach).map(|k| (-0.5 * (k as f32 / sig).powi(2)).exp()).collect();
    // The blur reads only each sample's level and body: compact copies of those (a `WaterHit` is ~56 bytes, and
    // copying and striding through the full samples took ~30 ms on a 15-body scene, ADR-094). Same arithmetic in
    // the same order as on the full samples: bit-identical levels.
    const DRY: u32 = u32::MAX;
    let body: Vec<u32> = hits.iter().map(|c| c.map_or(DRY, |c| u32::from(c.body))).collect();
    let mut level: Vec<f32> = hits.iter().map(|c| c.map_or(0.0, |c| c.surface)).collect();
    let mut src = level.clone();
    // Horizontal, vertical, twice: close to an isotropic Gaussian, no axis-aligned creases.
    for round in 0..4 {
        let horizontal = round % 2 == 0;
        src.copy_from_slice(&level);
        // Rows in parallel: every output reads only `src`, so the result does not depend on the schedule.
        level.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
            for (i, out) in row.iter_mut().enumerate() {
                let k = j * w + i;
                if mask.is_some_and(|m| !m[k]) {
                    continue;
                }
                let cb = body[k];
                if cb == DRY {
                    continue;
                }
                let cs = src[k];
                let (mut sum, mut wsum) = (cs, 1.0f32);
                for dir in [-1isize, 1] {
                    for (t, &kw) in kernel.iter().enumerate().skip(1) {
                        let o = dir * t as isize;
                        let (ii, jj) = if horizontal {
                            (i as isize + o, j as isize)
                        } else {
                            (i as isize, j as isize + o)
                        };
                        if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                            break;
                        }
                        let kk = jj as usize * w + ii as usize;
                        let vb = body[kk];
                        if vb == DRY {
                            break;
                        }
                        if vb != cb && buried.is_some_and(|b| b[kk] || b[k]) {
                            break;
                        }
                        // Samples far apart along the course are other passes of a stroke that doubles back: those
                        // blend. Close along the course with a fall edge between them: a fall, keep it.
                        // Never across a fall: within a body any drop steeper than FALL_SLOPE; between bodies a join
                        // is blended, but not a level difference of more than 1 m (water above a cliff meeting water
                        // below it is a waterfall, not a join).
                        let allow = FALL_SLOPE * t as f32 * cell + if vb == cb { 0.0 } else { 1.0 };
                        let vs = src[kk];
                        if (vs - cs).abs() > allow {
                            break;
                        }
                        sum += vs * kw;
                        wsum += kw;
                    }
                }
                *out = sum / wsum;
            }
        });
    }
    for (hit, &l) in hits.iter_mut().zip(&level) {
        if let Some(hit) = hit.as_mut() {
            hit.surface = l;
        }
    }
}

impl Heightfield {
    /// Grid rectangle (x0, z0, x1, z1) covering world box `b` grown by `grow` m, clamped; `None` off the field.
    fn box_rect(&self, b: [f32; 4], grow: f32) -> Option<DirtyRect> {
        let max = (self.n - 1) as f32;
        let g = |v: f32, o: f32| (v - o) / self.cell;
        let (x0, x1) = (g(b[0] - grow, self.origin[0]).floor(), g(b[2] + grow, self.origin[0]).ceil());
        let (z0, z1) = (g(b[1] - grow, self.origin[1]).floor(), g(b[3] + grow, self.origin[1]).ceil());
        if x1 < 0.0 || z1 < 0.0 || x0 > max || z0 > max {
            return None;
        }
        Some(DirtyRect {
            x0: x0.max(0.0) as usize,
            z0: z0.max(0.0) as usize,
            x1: x1.min(max) as usize,
            z1: z1.min(max) as usize,
        })
    }

    /// Carve `body` (only lowers): the ground is pulled toward the bed by the bank profile across the course.
    pub fn carve_body(&mut self, body: &WaterBody) -> Option<DirtyRect> {
        let rect = self.box_rect(body.bounds(), 0.0)?;
        let n = self.n;
        let mut touched = false;
        for z in rect.z0..=rect.z1 {
            for x in rect.x0..=rect.x1 {
                let (wx, wz) = (self.origin[0] + x as f32 * self.cell, self.origin[1] + z as f32 * self.cell);
                let Some(hit) = body.nearest(wx, wz, 0.0) else { continue };
                if hit.dist >= hit.radius {
                    continue;
                }
                // The bed follows the nearest point's depth (plunge pools are deeper).
                let bed = hit.surface - hit.depth;
                let f = pond_bank(hit.dist, hit.radius, body.hardness);
                let k = z * n + x;
                let target = bed + (self.h[k] - bed) * (1.0 - f);
                if target < self.h[k] {
                    self.h[k] = target;
                    touched = true;
                }
            }
        }
        touched.then_some(rect)
    }
}

/// Append the merged surface of `bodies` to `mesh` (ADR-061/062): the heightfield grid over their footprints,
/// each vertex at the surface of its nearest course point — of the body [`pick`] chooses where they overlap, so
/// joined strokes are one continuous surface (no double rims or z-fighting). Ponds, bends and falls need no special
/// case; flow and foam per vertex; normals from the grid. Cells cover 0.8 × the carve radius (the water reaches
/// ≈ 0.64 ×); the ground's depth cuts the true waterline.
pub fn bodies_mesh(hf: &Heightfield, bodies: &[WaterBody], mesh: &mut WaterMesh) {
    let maps: Vec<_> = bodies.iter().filter_map(|b| b.level_map(hf)).collect();
    let Some(r) = maps.iter().map(|(r, _)| *r).reduce(|a, b| a.union(b)) else { return };
    let (w, h) = (r.x1 - r.x0 + 1, r.z1 - r.z0 + 1);
    let mut hits: Vec<Option<WaterHit>> = vec![None; w * h];
    for (bi, (br, map)) in maps.iter().enumerate() {
        let bw = br.x1 - br.x0 + 1;
        for z in br.z0..=br.z1 {
            for x in br.x0..=br.x1 {
                let k = (z - r.z0) * w + (x - r.x0);
                let cand = map[(z - br.z0) * bw + (x - br.x0)].map(|mut c| {
                    c.body = bi as u16;
                    c
                });
                // Water buried under ground painted up since loses to water that is there (ADR-070).
                let g = hf.h[z * hf.n + x];
                let buried = |c: &Option<WaterHit>| c.is_some_and(|c| g > c.surface + 0.6);
                hits[k] = match (buried(&hits[k]), buried(&cand)) {
                    (true, false) if cand.is_some() => cand,
                    (false, true) if hits[k].is_some() => hits[k],
                    _ => pick(hits[k], cand),
                };
            }
        }
    }
    // Where strokes meet (ADR-069): `pick` switches to the lower body abruptly, a step wherever two strokes' levels
    // differ. Blend the combined levels in a band around every boundary between bodies (the per-body blur already
    // smoothed each interior), so overlapping and joining strokes are one continuous surface.
    if maps.len() > 1 {
        // Distance (cells) to the nearest boundary between bodies, within the band.
        let band = (10.0 / hf.cell).ceil() as isize;
        let mut dist = vec![f32::MAX; w * h];
        for j in 0..h {
            for i in 0..w {
                let Some(c) = hits[j * w + i] else { continue };
                let other = |ii: usize, jj: usize| hits[jj * w + ii].is_some_and(|v| v.body != c.body);
                if (i + 1 < w && other(i + 1, j)) || (j + 1 < h && other(i, j + 1)) {
                    dist[j * w + i] = 0.0;
                }
            }
        }
        // Two-pass chamfer distance transform (1, √2): one sweep each way instead of a square per boundary sample.
        let d2 = std::f32::consts::SQRT_2;
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                let mut d = dist[k];
                if i > 0 {
                    d = d.min(dist[k - 1] + 1.0);
                }
                if j > 0 {
                    d = d.min(dist[k - w] + 1.0);
                    if i > 0 {
                        d = d.min(dist[k - w - 1] + d2);
                    }
                    if i + 1 < w {
                        d = d.min(dist[k - w + 1] + d2);
                    }
                }
                dist[k] = d;
            }
        }
        for j in (0..h).rev() {
            for i in (0..w).rev() {
                let k = j * w + i;
                let mut d = dist[k];
                if i + 1 < w {
                    d = d.min(dist[k + 1] + 1.0);
                }
                if j + 1 < h {
                    d = d.min(dist[k + w] + 1.0);
                    if i + 1 < w {
                        d = d.min(dist[k + w + 1] + d2);
                    }
                    if i > 0 {
                        d = d.min(dist[k + w - 1] + d2);
                    }
                }
                dist[k] = d;
            }
        }
        let mask: Vec<bool> = dist.iter().map(|&d| d < band as f32).collect();
        let before = hits.clone();
        let buried: Vec<bool> = (0..w * h)
            .map(|k| {
                let (i, j) = (k % w, k / w);
                // Well under ground (not a bank margin just above the waterline).
                hits[k].is_some_and(|c| hf.h[(r.z0 + j) * hf.n + (r.x0 + i)] > c.surface + 0.6)
            })
            .collect();
        blur_levels_masked(&mut hits, w, h, hf.cell, Some(&mask), Some(&buried));
        // Fade the blend out toward the band's edge: full at the join, none at the edge (a hard band edge left a
        // small step of its own).
        for k in 0..w * h {
            if let (Some(b), Some(hit)) = (before[k], hits[k].as_mut())
                && mask[k]
            {
                let t = (dist[k] / band as f32).clamp(0.0, 1.0);
                let fade = 1.0 - t * t * (3.0 - 2.0 * t);
                hit.surface = b.surface + (hit.surface - b.surface) * fade;
            }
        }
    }
    // Where the water actually is (ADR-067): flood outward from the course through samples whose ground is below the
    // surface, within 0.8 R. Water never jumps a bank: a wide river along a hillside does not reappear on the slope
    // beyond its downhill bank (the fixed-width footprint drew a flat sheet there, cut by straight edges — the
    // "staircase" seen from above).
    let wet = {
        let mut wet = vec![false; w * h];
        let mut queue = std::collections::VecDeque::new();
        let ground = |i: usize, j: usize| hf.h[(r.z0 + j) * hf.n + (r.x0 + i)];
        let floodable = |k: usize, i: usize, j: usize| {
            hits[k].is_some_and(|hit| hit.dist <= hit.radius * 0.8 && ground(i, j) < hit.surface + 0.02)
        };
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                // Seeds: samples on (or beside) the course itself.
                if hits[k].is_some_and(|hit| hit.dist <= hf.cell * 1.5) && floodable(k, i, j) {
                    wet[k] = true;
                    queue.push_back((i, j));
                }
            }
        }
        while let Some((i, j)) = queue.pop_front() {
            for (di, dj) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)] {
                let (ni, nj) = (i as isize + di, j as isize + dj);
                if ni < 0 || nj < 0 || ni >= w as isize || nj >= h as isize {
                    continue;
                }
                let (ni, nj) = (ni as usize, nj as usize);
                let k = nj * w + ni;
                if !wet[k] && floodable(k, ni, nj) {
                    wet[k] = true;
                    queue.push_back((ni, nj));
                }
            }
        }
        wet
    };
    let inside = |k: usize| wet[k];
    // Falls are closed bodies of their own (ADR-080); the surface lays their face at the pool below.
    let mut falls = WaterMesh::default();
    let found = crate::waterfall::fall_bodies(hf, &hits, r, &wet, &mut falls);
    // Foam below a fall belongs where it meets the pool (ADR-081): within ~1.5 m of the streams' entry points; the
    // foam the water carries on downstream is cut to faint flecks (it covered the whole pool in a white mass).
    if !found.impacts.is_empty() {
        let (lo, hi) = found.impacts.iter().fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), p| {
            ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])
        });
        for j in 0..h {
            for i in 0..w {
                let Some(hit) = hits[j * w + i].as_mut() else { continue };
                let (x, z) =
                    (hf.origin[0] + (r.x0 + i) as f32 * hf.cell, hf.origin[1] + (r.z0 + j) as f32 * hf.cell);
                if x < lo[0] - 10.0 || x > hi[0] + 10.0 || z < lo[1] - 10.0 || z > hi[1] + 10.0 {
                    continue;
                }
                // Only the water of these pools (not a cascade or a river elsewhere in the box).
                let d = found
                    .impacts
                    .iter()
                    .filter(|p| (p[2] - hit.surface).abs() < 0.35)
                    .map(|p| (p[0] - x).hypot(p[1] - z))
                    .fold(f32::MAX, f32::min);
                if d < 10.0 {
                    let near = 1.0 - smoothstep(0.5, 1.6, d);
                    hit.foam = near.max(hit.foam * 0.2);
                }
            }
        }
    }
    // Opaque layers sort in the water depth; the translucent chutes of the surface draw first.
    emit_surface(hf, &hits, r, &inside, &found.under, &found.hidden, mesh);
    foam_clumps(hf, &hits, r, &inside, mesh);
    // Leaves and petals floating on still water (ADR-086).
    crate::water_debris::debris(hf, &hits, r, &wet, mesh);
    mesh.append(&falls);
}

/// The surface grid: a vertex at every sample of a cell that touches the water, at its level — at the pool level
/// under a fall body (`under`), whose face the body replaces; quads climbing from that pool to the river above
/// are left out, and so are quads touching river the body covers around its lip (`hidden`).
fn emit_surface(
    hf: &Heightfield,
    hits: &[Option<WaterHit>],
    r: DirtyRect,
    inside: &dyn Fn(usize) -> bool,
    under: &[Option<f32>],
    hidden: &[bool],
    mesh: &mut WaterMesh,
) {
    let (w, h) = (r.x1 - r.x0 + 1, r.z1 - r.z0 + 1);
    let at = |x: usize, z: usize| [hf.origin[0] + x as f32 * hf.cell, hf.origin[1] + z as f32 * hf.cell];
    let mut vid = vec![u32::MAX; w * h];
    let pos = |i: usize, j: usize| -> Option<[f32; 3]> {
        let k = j * w + i;
        let h = hits[k]?;
        let [wx, wz] = at(r.x0 + i, r.z0 + j);
        Some([wx, under[k].unwrap_or(h.surface), wz])
    };
    for j in 0..h {
        for i in 0..w {
            let Some(hit) = hits[j * w + i] else { continue };
            // Only vertices of cells that touch the footprint.
            let near = (j.saturating_sub(1)..=(j + 1).min(h - 1))
                .any(|jj| (i.saturating_sub(1)..=(i + 1).min(w - 1)).any(|ii| inside(jj * w + ii)));
            if !near {
                continue;
            }
            let c = pos(i, j).unwrap_or([0.0; 3]);
            let pick_or = |ii: usize, jj: usize| pos(ii, jj).unwrap_or(c);
            let ex = {
                let (a, b) = (pick_or(i.saturating_sub(1), j), pick_or((i + 1).min(w - 1), j));
                [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
            };
            let ez = {
                let (a, b) = (pick_or(i, j.saturating_sub(1)), pick_or(i, (j + 1).min(h - 1)));
                [b[0] - a[0], b[1] - a[1], b[2] - a[2]]
            };
            // n = ez × ex (up for a flat grid).
            let mut nrm =
                [ez[1] * ex[2] - ez[2] * ex[1], ez[2] * ex[0] - ez[0] * ex[2], ez[0] * ex[1] - ez[1] * ex[0]];
            if nrm[1] < 0.0 {
                nrm = [-nrm[0], -nrm[1], -nrm[2]];
            }
            let l = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2]).sqrt().max(1e-6);
            let v = mesh.push(
                c,
                [nrm[0] / l, nrm[1] / l, nrm[2] / l],
                [hit.dir[0] * hit.speed, hit.dir[1] * hit.speed, hit.speed, hit.foam],
            );
            mesh.extra[v as usize] = [hit.prog, 0.0];
            vid[j * w + i] = v;
        }
    }
    for j in 0..h - 1 {
        for i in 0..w - 1 {
            let q = [vid[j * w + i], vid[j * w + i + 1], vid[(j + 1) * w + i + 1], vid[(j + 1) * w + i]];
            if q.contains(&u32::MAX) {
                continue;
            }
            let cells = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)].map(|(a, b)| b * w + a);
            if !cells.iter().any(|&k| inside(k)) || cells.iter().any(|&k| hidden[k]) {
                continue;
            }
            // From a fall's pool up to the river above it: the body is there instead.
            let pool = cells.iter().filter_map(|&k| under[k]).fold(f32::MAX, f32::min);
            let climbs =
                cells.iter().any(|&k| under[k].is_none() && hits[k].is_some_and(|c| c.surface > pool + 0.3));
            if !climbs {
                mesh.indices.extend_from_slice(&[q[0], q[3], q[2], q[0], q[2], q[1]]);
            }
        }
    }
}

/// Foam clumps at the foot of falls (ADR-079): real 3D lumps (subdivided icospheres, 42 vertices) on a jittered 0.6 m
/// lattice where the foam is thick and the water flat, sized by the foam; `kind` = 2 + a random phase (the vertex
/// shader churns them).
fn foam_clumps(
    hf: &Heightfield,
    hits: &[Option<WaterHit>],
    r: DirtyRect,
    inside: &dyn Fn(usize) -> bool,
    mesh: &mut WaterMesh,
) {
    let (verts, tris) = icosphere();
    let w = r.x1 - r.x0 + 1;
    let step = (0.6 / hf.cell).round().max(1.0) as usize;
    let h01 = |a: u32, b: u32| {
        (gouache_math::rng::hash_u32(a ^ b.wrapping_mul(0x9e37_79b9)) >> 8) as f32 / 16_777_216.0
    };
    for gz in (r.z0..=r.z1).step_by(step) {
        for gx in (r.x0..=r.x1).step_by(step) {
            let seed = gouache_math::rng::hash2(gx as i32, gz as i32);
            let jx = ((h01(seed, 1) * step as f32) as usize).min(r.x1 - gx);
            let jz = ((h01(seed, 2) * step as f32) as usize).min(r.z1 - gz);
            let (x, z) = (gx + jx, gz + jz);
            let k = (z - r.z0) * w + (x - r.x0);
            let Some(hit) = hits[k] else { continue };
            if !inside(k) || hit.foam < 0.45 || hit.prog >= 0.0 || hit.arc > 0.05 {
                continue;
            }
            let ground = hf.h[z * hf.n + x];
            if hit.surface - ground < 0.15 {
                continue;
            }
            let size = (0.25 + 0.55 * h01(seed, 3)) * (0.6 + 0.6 * hit.foam);
            let c = [
                hf.origin[0] + x as f32 * hf.cell,
                hit.surface + size * (0.05 + 0.25 * h01(seed, 4)),
                hf.origin[1] + z as f32 * hf.cell,
            ];
            let phase = h01(seed, 5);
            let base = mesh.positions.len() as u32;
            for v in &verts {
                // Squashed a little (foam heaps, not balls).
                let p = [c[0] + v[0] * size, c[1] + v[1] * size * 0.7, c[2] + v[2] * size];
                let i = mesh.push(p, *v, [0.0, 0.0, 0.0, hit.foam]);
                mesh.extra[i as usize] = [size, 2.0 + phase];
            }
            mesh.indices.extend(tris.iter().map(|t| base + t));
        }
    }
}

/// A unit icosphere subdivided once (42 vertices, 80 triangles).
fn icosphere() -> (Vec<[f32; 3]>, Vec<u32>) {
    let t = (1.0 + 5f32.sqrt()) / 2.0;
    let mut v: Vec<[f32; 3]> = vec![
        [-1.0, t, 0.0],
        [1.0, t, 0.0],
        [-1.0, -t, 0.0],
        [1.0, -t, 0.0],
        [0.0, -1.0, t],
        [0.0, 1.0, t],
        [0.0, -1.0, -t],
        [0.0, 1.0, -t],
        [t, 0.0, -1.0],
        [t, 0.0, 1.0],
        [-t, 0.0, -1.0],
        [-t, 0.0, 1.0],
    ];
    let norm = |p: [f32; 3]| {
        let l = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        [p[0] / l, p[1] / l, p[2] / l]
    };
    for p in v.iter_mut() {
        *p = norm(*p);
    }
    let faces: [[u32; 3]; 20] = [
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
    let mut mid = std::collections::BTreeMap::new();
    let mut tris = Vec::with_capacity(80 * 3);
    let mut midpoint = |a: u32, b: u32, v: &mut Vec<[f32; 3]>| -> u32 {
        let key = (a.min(b), a.max(b));
        *mid.entry(key).or_insert_with(|| {
            let (p, q) = (v[a as usize], v[b as usize]);
            v.push(norm([(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0, (p[2] + q[2]) / 2.0]));
            (v.len() - 1) as u32
        })
    };
    for f in faces {
        let (a, b, c) = (f[0], f[1], f[2]);
        let ab = midpoint(a, b, &mut v);
        let bc = midpoint(b, c, &mut v);
        let ca = midpoint(c, a, &mut v);
        tris.extend_from_slice(&[a, ab, ca, b, bc, ab, c, ca, bc, ab, bc, ca]);
    }
    (v, tris)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(f: impl Fn(f32, f32) -> f32) -> Heightfield {
        let mut hf = Heightfield::flat(161, 0.25, [-20.0, -20.0]);
        let n = hf.n;
        for z in 0..n {
            for x in 0..n {
                let (wx, wz) = (hf.origin[0] + x as f32 * hf.cell, hf.origin[1] + z as f32 * hf.cell);
                hf.h[z * n + x] = f(wx, wz);
            }
        }
        hf
    }

    /// Ground falling toward +x at 5 %, with a 3 m cliff at x = 0.
    fn cliff() -> Heightfield {
        field(|x, _| -0.05 * x - if x > 0.0 { 3.0 } else { 0.0 })
    }

    #[test]
    fn water_follows_the_terrain_and_never_climbs() {
        let hf = cliff();
        // Drawn uphill: still flows toward +x (downhill).
        let b = WaterBody::layout(&hf, &[[15.0, 0.0], [-15.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        let at = |x: f32| b.nearest(x, 0.0, 0.0).unwrap();
        assert!(at(-10.0).dir[0] > 0.9 && at(10.0).dir[0] > 0.9, "flows toward +x");
        assert!(at(-10.0).surface > at(-5.0).surface, "follows the slope");
        assert!(at(-1.0).surface - at(1.5).surface > 2.5, "the cliff is a fall");
        assert!(at(1.0).foam > 0.8 && at(-10.0).foam < 0.3, "foam at the fall, calm upstream");
        assert!(
            at(-10.0).speed > SLOW_SPEED && at(-10.0).speed < FAST_SPEED,
            "a 5 % slope is a slow current"
        );
    }

    #[test]
    fn a_bumpy_slope_is_one_sloping_sheet_not_stairs() {
        // 15 % slope with 10 cm bumps every ~1.3 m (the noise that made stairs).
        let hf = field(|x, z| -0.15 * x + 0.1 * (x * 4.7).sin() * (z * 0.3 + 1.0).cos());
        let b = WaterBody::layout(&hf, &[[-15.0, 0.0], [15.0, 0.0]], 2.5, 0.8, 0.3).unwrap();
        let s: Vec<f32> = b.points.iter().map(|p| p[1]).collect();
        let max_step = s.windows(2).map(|w| w[0] - w[1]).fold(0.0, f32::max);
        assert!(max_step < 0.15, "no fall-sized step: {max_step}");
        assert!(b.foam.iter().all(|&f| f < 0.3), "no foam on a gentle slope");
        let mid = b.nearest(0.0, 0.0, 0.0).unwrap();
        assert!(mid.speed > SLOW_SPEED && mid.dir[0] > 0.9, "it flows");
        // Parallel to the ground: the mean slope matches the terrain's.
        let span = b.points[0][0] - b.points[b.points.len() - 1][0];
        let mean = (s[0] - s[s.len() - 1]) / span.abs();
        assert!((mean - 0.15).abs() < 0.04, "mean slope {mean}");
    }

    #[test]
    fn a_wide_meandering_river_on_a_hillside_has_no_false_falls() {
        // 4 % down the course, 8 % across it, 10 cm bumps; a hand-drawn course (0.6 m points, jitter, meanders) with
        // an 8 m radius — the case where banks sampled far out swung across the slope and made staircases.
        let hf = field(|x, z| -0.04 * x - 0.08 * z + 0.1 * (x * 1.3).sin() * (z * 0.9).cos());
        let path: Vec<[f32; 2]> = (0..=50)
            .map(|i| {
                let x = -15.0 + i as f32 * 0.6;
                let j = ((i * 7919) % 13) as f32 / 13.0 - 0.5;
                [x, 2.5 * (x * 0.3).sin() + 0.4 * j]
            })
            .collect();
        let b = WaterBody::layout(&hf, &path, 8.0, 1.0, 0.3).unwrap();
        let s: Vec<f32> = b.points.iter().map(|p| p[1]).collect();
        let max_step = s.windows(2).map(|w| (w[0] - w[1]).abs()).fold(0.0, f32::max);
        assert!(max_step < 0.12, "false fall: {max_step}");
        assert!(b.foam.iter().all(|&f| f < 0.3));
    }

    #[test]
    fn gentle_humps_do_not_make_still_pools() {
        // 3 % slope with 0.25 m humps ~6 m long: the running minimum held still pools behind each one.
        let hf = field(|x, _| -0.03 * x + 0.25 * (x * 1.05).sin().max(0.0));
        let b = WaterBody::layout(&hf, &[[-15.0, 0.0], [15.0, 0.0]], 4.0, 1.0, 0.3).unwrap();
        let still = b.speed.iter().filter(|&&v| v < SLOW_SPEED).count();
        assert!(still * 10 < b.speed.len(), "{still} of {} still", b.speed.len());
        let max_step = b.points.windows(2).map(|w| (w[0][1] - w[1][1]).abs()).fold(0.0, f32::max);
        assert!(max_step < 0.1, "{max_step}");
    }

    #[test]
    fn a_stroke_painted_back_and_forth_is_one_continuous_surface() {
        // Three passes 2.5 m apart over ground sloping across them: each pass's own level differs, and the surface
        // used to jump wherever the nearest pass changed.
        let hf = field(|x, z| -0.05 * x - 0.06 * z);
        let mut path = Vec::new();
        for (k, z) in [-2.5f32, 0.0, 2.5].iter().enumerate() {
            let xs: Vec<f32> = (0..=40).map(|i| -12.0 + i as f32 * 0.6).collect();
            let xs: Vec<f32> = if k % 2 == 0 { xs } else { xs.into_iter().rev().collect() };
            path.extend(xs.into_iter().map(|x| [x, *z]));
        }
        let b = WaterBody::layout(&hf, &path, 6.0, 1.0, 0.3).unwrap();
        let mut hf = hf;
        hf.carve_body(&b);
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, std::slice::from_ref(&b), &mut m);
        let worst = m
            .indices
            .chunks(3)
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .map(|(a, c)| (m.positions[a as usize][1] - m.positions[c as usize][1]).abs())
            .fold(0.0, f32::max);
        assert!(worst < 0.035, "surface jumps {worst} m between neighbouring vertices");
    }

    #[test]
    fn crossing_strokes_at_different_levels_join_without_a_step() {
        // Ground sloping 4 % along x and 3 % along z; a stream along x, then one along z crossing it: at the crossing
        // their own levels differ (the second used to treat the first's lower water as a fall).
        let mut hf = field(|x, z| -0.04 * x - 0.03 * z);
        for path in [[[-15.0f32, 0.0f32], [15.0, 0.0]], [[0.0, -15.0], [0.0, 15.0]]] {
            let mut b = WaterBody::layout(&hf, &path, 5.0, 1.0, 0.3).unwrap();
            hf.carve_body(&b);
            b.build_lookup(&hf);
            hf.features.bodies.push(b);
        }
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, &hf.features.bodies, &mut m);
        let worst = m
            .indices
            .chunks(3)
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .map(|(a, c)| (m.positions[a as usize][1] - m.positions[c as usize][1]).abs())
            .fold(0.0, f32::max);
        assert!(worst < 0.035, "step of {worst} m");
    }

    #[test]
    fn a_steep_slope_becomes_a_cascade_of_pools() {
        use crate::brush::{BrushKind, BrushStroke};
        // 3 % slope, then a 3 m drop over 6 m (50 %, ~27°: steep but not a cliff), then 3 % again.
        let mut hf = field(|x, _| -0.03 * x - 0.5 * (x + 3.0).clamp(0.0, 6.0));
        hf.apply_stroke(&BrushStroke {
            brush: BrushKind::Water { depth: 1.0 },
            radius: 8.0,
            strength: 1.0,
            dabs: (0..50).map(|i| [-15.0 + i as f32 * 0.6, 0.0]).collect(),
            hardness: 0.3,
        });
        let b = &hf.features.bodies[0];
        assert!(b.falls.last().copied().unwrap_or(0) >= 3, "several steps: {}", b.falls.last().unwrap());
        // Gentle parts stay smooth (no cascade outside the steep stretch).
        let gentle = b.points.windows(2).filter(|w| w[0][0] < -6.0 || w[0][0] > 6.0);
        assert!(gentle.map(|w| (w[0][1] - w[1][1]).abs()).fold(0.0, f32::max) < 0.1);
    }

    #[test]
    fn ground_raised_out_of_water_is_dry_land_and_new_water_takes_its_height() {
        use crate::brush::{BrushKind, BrushStroke};
        let mut hf = field(|_, _| 0.0);
        let water = |hf: &mut Heightfield| {
            hf.apply_stroke(&BrushStroke {
                brush: BrushKind::Water { depth: 1.0 },
                radius: 5.0,
                strength: 1.0,
                dabs: vec![[0.0, 0.0]],
                hardness: 0.3,
            });
        };
        water(&mut hf);
        let level0 = hf.features.bodies[0].points[0][1];
        // Flatten the pond area 2 m above the old level (terrain painted over water).
        hf.apply_stroke(&BrushStroke {
            brush: BrushKind::Flatten { height: level0 + 2.0 },
            radius: 9.0,
            strength: 1.0,
            dabs: vec![[0.0, 0.0]; 80],
            hardness: 0.8,
        });
        let h = hf.sample(0.0, 0.0);
        let (inside, _, depth) = hf.features.water_at(0.0, 0.0, h, 3.0);
        assert!(inside < 0.01 && depth < 0.0, "dry land: inside {inside} depth {depth}");
        // Grass and rock rules see dry ground again (no submerged/wet mask, grass density back).
        let r = hf.rock_at(&crate::rocks::RockSpec::default(), 0.0, 0.0);
        assert!(r.submerged < 0.01 && r.wet < 0.01, "masks: {r:?}");
        let g = crate::grass::GrassSpec::default();
        let field = hf.grass_grid(&crate::TerrainSpec { grass_field: g, ..Default::default() }, &[]);
        let k = ((0.0 - hf.origin[1]) / hf.cell) as usize * hf.n + ((0.0 - hf.origin[0]) / hf.cell) as usize;
        assert!(field[k][3] > 128, "grass back: {:?}", field[k]);
        // New water painted there sits below the new ground, not at the old level.
        water(&mut hf);
        let level1 = hf.features.bodies[1].points[0][1];
        assert!(level1 > level0 + 1.5, "new water at {level1}, old level {level0}, ground {h}");
        // And that is the water drawn there (the buried old surface does not win the overlap).
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, &hf.features.bodies, &mut m);
        let centre =
            m.positions.iter().filter(|p| p[0].hypot(p[2]) < 1.0).map(|p| p[1]).fold(f32::MIN, f32::max);
        assert!((centre - level1).abs() < 0.1, "drawn {centre} vs {level1}");
    }

    #[test]
    fn a_stroke_scribbled_across_a_cliff_is_one_fall_whatever_the_order() {
        // Flat plateau at 6 m, a cliff at x = 0, flat ground at 0 below; the path crosses the edge back and forth.
        let hf = field(|x, _| if x < 0.0 { 6.0 } else { 0.0 });
        let mut path = vec![[-10.0f32, 0.0f32]];
        for k in 0..6 {
            let x = if k % 2 == 0 { 2.0 } else { -2.0 };
            path.push([x, k as f32 * 0.4]);
        }
        path.push([10.0, 2.0]);
        let b = WaterBody::layout(&hf, &path, 3.0, 1.0, 0.3).unwrap();
        for p in &b.points {
            if p[0] < -1.5 {
                assert!(p[1] > 5.0, "top water at {p:?}");
            } else if p[0] > 1.5 {
                assert!(p[1] < 1.0, "bottom water at {p:?}");
            }
        }
    }

    #[test]
    fn flows_meet_and_pool_in_a_valley_and_a_click_is_a_still_pond() {
        let valley = field(|x, _| 0.08 * x.abs());
        let b = WaterBody::layout(&valley, &[[-15.0, 0.0], [15.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        let at = |x: f32| b.nearest(x, 0.0, 0.0).unwrap();
        assert!(at(-8.0).dir[0] > 0.9 && at(8.0).dir[0] < -0.9, "both sides flow to the bottom");
        let flat = field(|_, _| 0.0);
        let p = WaterBody::layout(&flat, &[[2.0, 3.0], [2.1, 3.0]], 4.0, 1.0, 0.3).unwrap();
        assert_eq!(p.points.len(), 1, "a click is a pond");
        assert_eq!(p.speed[0], 0.0, "still");
        let mut hf = flat.clone();
        hf.carve_body(&p).unwrap();
        assert!(hf.sample(2.05, 3.0) < p.points[0][1] - 0.5, "dug down under the water");
        assert_eq!(hf.sample(8.0, 3.0), 0.0, "outside untouched");
    }

    #[test]
    fn a_stream_into_a_pond_merges_into_one_surface() {
        // Ground falling toward +x at 5 %; a pond stamped at x = 8, then a stream from uphill running into it.
        let mut hf = field(|x, _| -0.05 * x);
        let stroke = |hf: &mut Heightfield, path: &[[f32; 2]], r: f32| {
            let mut b = WaterBody::layout(hf, path, r, 1.0, 0.3).unwrap();
            hf.carve_body(&b);
            b.build_lookup(hf);
            hf.features.bodies.push(b);
        };
        stroke(&mut hf, &[[8.0, 0.0]], 5.0);
        let pond = hf.features.bodies[0].points[0][1];
        stroke(&mut hf, &[[-15.0, 0.0], [8.0, 0.0]], 2.0);
        let stream = &hf.features.bodies[1];
        let end = stream.points.last().unwrap()[1];
        assert!((end - pond).abs() < 0.02, "the stream ends at the pond's level: {end} vs {pond}");
        // One surface over the pond: every merged vertex within the pond's water is at the pond's level.
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, &hf.features.bodies, &mut m);
        // One continuous surface (ADR-069: the join is blended, no step) and the pond's far side stays at its level.
        let worst = m
            .indices
            .chunks(3)
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .map(|(a, c)| (m.positions[a as usize][1] - m.positions[c as usize][1]).abs())
            .fold(0.0, f32::max);
        assert!(worst < 0.035, "step of {worst} m at the join");
        for p in &m.positions {
            if p[0] > 10.0 && (p[0] - 8.0).hypot(p[2]) < 2.5 {
                assert!((p[1] - pond).abs() < 0.05, "{p:?}");
            }
        }
    }

    #[test]
    fn carving_only_lowers_is_deterministic_and_the_mesh_covers_the_footprint() {
        let make = || {
            let mut hf = cliff();
            let b = WaterBody::layout(&hf.clone(), &[[-15.0, 0.0], [0.0, 4.0], [15.0, 0.0]], 2.0, 0.8, 0.3)
                .unwrap();
            hf.carve_body(&b);
            (hf, b)
        };
        let (hf, b) = make();
        let before = cliff();
        assert!(hf.h.iter().zip(&before.h).all(|(a, b)| a <= b));
        assert_eq!(hf.h, make().0.h);
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, std::slice::from_ref(&b), &mut m);
        assert!(!m.is_empty());
        // The surface faces up (fall bodies, kind 1, and foam clumps, kind ≥ 2, are closed volumes).
        assert!(m.normals.iter().zip(&m.extra).filter(|(_, e)| e[1] == 0.0).all(|(n, _)| n[1] > 0.0));
        assert!(m.positions.iter().all(|p| b.nearest(p[0], p[2], 1.0).is_some()));
    }
}
