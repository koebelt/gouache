//! Wall tool (G7, ADR-097): draw a wall along the cursor, continue one from either end, Shift-drag to erase.
//!
//! The bricks are laid by `gouache_buildings::brick_wall` from the walls in the document. Every change (a drag, an
//! erase, undo/redo, a terrain edit under a wall) re-lays every wall and compares bricks by key (wall seed, course,
//! lattice index): new bricks spring up out of the course below, bottom courses first; removed bricks shrink away;
//! bricks that stay simply follow. One mechanism animates drawing, erasing and history.
//!
//! The renderer draws bricks as instances of a shared block library (ADR-097 am. 16-17), one slot per brick in one
//! GPU buffer mirrored here: a new brick takes a free slot, a removed one frees it (growth 0: culled), and only
//! the slots that changed are uploaded. Bricks springing in or shrinking away rewrite their own slot every frame
//! (tracked in a small set, so a still scene costs nothing however many bricks it has). Walls that did not change
//! keep their laid bricks, and each brick's instance is computed once (in parallel).

use std::collections::{BTreeMap, BTreeSet};

use glam::Vec2;
use gouache_buildings::brick_wall::{Brick, BrickInstance, RunPrep, brick_instance, wall_runs};
use gouache_world::WallIntent;
use rayon::prelude::*;

use super::{DirtyRect, Edit, Sculptor};

/// Spacing of the points the cursor leaves while drawing (m).
const DRAW_STEP: f32 = 0.35;
/// Distance from a wall end within which a new stroke continues that wall (m).
const SNAP: f32 = 0.8;
/// Shortest wall kept (m).
const MIN_WALL: f32 = 0.5;
/// Spring-in: seconds per course of delay (bottom courses rise first) and time scale of the spring.
const COURSE_DELAY: f32 = 0.035;
const SPRING_RATE: f32 = 3.6;
/// Course delay cap (arch stones carry course keys from 900 and must not wait for them).
const MAX_DELAY_COURSES: u32 = 12;
/// Bricks closer than this (m; a tenth of a joint) count as unchanged: they keep their instance and slot.
/// Re-laying a wall while its end is drawn moves the rest by curve noise of a few tenths of a millimetre.
const SAME_BRICK: f32 = 5e-4;
/// Shrink-out time of a removed brick (s).
const SHRINK_S: f32 = 0.22;
/// Dirty slots closer than this are uploaded as one range.
const RANGE_GAP: u32 = 16;

/// A scalar field over the ground plane (height, path raster).
type Field<'a> = &'a (dyn Fn(f32, f32) -> f32 + Sync);

/// Key of a brick across re-lays: (wall seed, course, lattice index). Pieces cut from a wall share its seed but not
/// its lattice positions, so keys stay unique.
type BrickKey = (u32, u32, i32);

/// All keys of wall seed `seed`.
fn seed_range(seed: u32) -> std::ops::RangeInclusive<BrickKey> {
    (seed, 0, i32::MIN)..=(seed, u32::MAX, i32::MAX)
}

#[derive(Clone, Copy, Debug)]
struct Laid {
    brick: Brick,
    /// Its instance (fully grown).
    inst: BrickInstance,
    born: f32,
    slot: u32,
}

/// Brick slots to upload.
pub struct WallBricks {
    /// Every slot and the room to make (a new buffer: the first upload, or more slots than it holds).
    pub full: Option<(Vec<BrickInstance>, usize)>,
    /// Changed slots otherwise: (first slot, instances).
    pub ranges: Vec<(u32, Vec<BrickInstance>)>,
    /// Slots in use.
    pub count: u32,
}

/// The bricks on screen and their animation state.
#[derive(Default)]
pub struct WallView {
    alive: BTreeMap<BrickKey, Laid>,
    /// Alive bricks still springing in.
    moving: BTreeSet<BrickKey>,
    /// Removed bricks shrinking away (instance, when they went, slot).
    dying: Vec<(BrickInstance, f32, u32)>,
    /// The GPU buffer's slots (a free slot has growth 0), free slots, slots changed since the last upload.
    slots: Vec<BrickInstance>,
    free: Vec<u32>,
    dirty: BTreeSet<u32>,
    /// Slots the GPU buffer has room for (0: not made yet).
    cap: usize,
    /// Every run's bricks as last laid, by `RunPrep::key`: a run whose inputs (points, ground under it, openings)
    /// did not change keeps them, whatever else was edited.
    runs: BTreeMap<(u32, usize, u32), (RunPrep, Vec<Brick>)>,
}

/// When a new brick springs in, in course delays: walls bottom course first (arch stones, course keys 900+, right
/// after the wall's courses); a roof after its walls, a wave up from the eaves, then its caps and finial.
fn spring_order(course_key: u32) -> f32 {
    use gouache_buildings::roof::{FINIAL_KEY, TILE_KEY};
    let walls = MAX_DELAY_COURSES as f32;
    if course_key >= TILE_KEY {
        walls + 2.0 + 0.6 * ((course_key - TILE_KEY) % 512) as f32
    } else if course_key >= FINIAL_KEY {
        walls + 2.0 + 0.6 * 40.0 + if course_key == FINIAL_KEY { 4.0 } else { 0.0 }
    } else {
        (course_key % 512).min(MAX_DELAY_COURSES) as f32
    }
}

/// Spring with a small overshoot (0 → 1 over about half a second at `SPRING_RATE`).
fn spring(t: f32) -> f32 {
    crate::sculpt::growth(t * SPRING_RATE)
}

impl WallView {
    fn settled(born: f32, now: f32) -> bool {
        now - born >= 1.6 / SPRING_RATE
    }

    fn grow(born: f32, now: f32) -> f32 {
        if Self::settled(born, now) { 1.0 } else { spring(now - born) }
    }

    fn put(&mut self, slot: u32, inst: BrickInstance) {
        self.slots[slot as usize] = inst;
        self.dirty.insert(slot);
    }

    fn alloc(&mut self, inst: BrickInstance) -> u32 {
        let slot = self.free.pop().unwrap_or_else(|| {
            self.slots.push(BrickInstance::default());
            (self.slots.len() - 1) as u32
        });
        self.put(slot, inst);
        slot
    }

    fn release(&mut self, slot: u32) {
        self.put(slot, BrickInstance::default());
        self.free.push(slot);
    }

    /// Re-lay from `walls` on the ground and paths: only runs whose inputs changed are laid again (in parallel); new
    /// keys spring in from `now` (`animate`), missing keys shrink away.
    fn sync(
        &mut self,
        walls: &[WallIntent],
        (ground, path): (Field<'_>, Field<'_>),
        now: f32,
        animate: bool,
    ) {
        let preps: Vec<(usize, RunPrep)> = walls
            .par_iter()
            .enumerate()
            .flat_map_iter(|(i, w)| {
                wall_runs(w, ground, path).unwrap_or_default().into_iter().map(move |r| (i, r))
            })
            .collect();
        let mut old = std::mem::take(&mut self.runs);
        let mut keep = Vec::new();
        let mut redo = Vec::new();
        for (i, r) in preps {
            match old.remove(&r.key()) {
                Some((o, b)) if o.same_bricks(&r) => keep.push((r, b)),
                _ => redo.push((i, r)),
            }
        }
        // Seeds whose bricks may have changed: runs laid anew, runs that went.
        let mut changed: BTreeSet<u32> = old.keys().map(|k| k.0).collect();
        changed.extend(redo.iter().map(|(_, r)| r.key().0));
        let laid: Vec<(RunPrep, Vec<Brick>)> =
            redo.into_par_iter().map(|(i, r)| (r.lay(&walls[i]), r)).map(|(b, r)| (r, b)).collect();
        self.runs = keep.into_iter().chain(laid).map(|(r, b)| (r.key(), (r, b))).collect();
        if changed.is_empty() {
            return;
        }
        // New or moved bricks of the changed seeds; their instances in parallel.
        let mut next: BTreeMap<BrickKey, Brick> = BTreeMap::new();
        for (&(seed, ..), (_, bricks)) in &self.runs {
            if changed.contains(&seed) {
                for b in bricks {
                    next.insert((seed, b.key.0, b.key.1), *b);
                }
            }
        }
        let fresh: Vec<(BrickKey, Brick)> = next
            .iter()
            .filter(|(k, b)| !self.alive.get(k).is_some_and(|l| l.brick.nearly_eq(b, SAME_BRICK)))
            .map(|(k, b)| (*k, *b))
            .collect();
        let insts: BTreeMap<BrickKey, BrickInstance> =
            fresh.par_iter().map(|(k, b)| (*k, brick_instance(b))).collect();
        // Bricks that went.
        for &seed in &changed {
            let gone: Vec<BrickKey> = self
                .alive
                .range(seed_range(seed))
                .map(|(k, _)| *k)
                .filter(|k| !next.contains_key(k))
                .collect();
            for k in gone {
                let Some(l) = self.alive.remove(&k) else { continue };
                self.moving.remove(&k);
                if animate {
                    self.dying.push((l.inst, now, l.slot));
                } else {
                    self.release(l.slot);
                }
            }
        }
        // Bricks that changed or came.
        for (k, b) in fresh {
            let inst = insts[&k];
            match self.alive.get(&k).copied() {
                Some(l) => {
                    let g = Self::grow(l.born, now);
                    self.put(l.slot, inst.grown(g));
                    self.alive.insert(k, Laid { brick: b, inst, ..l });
                }
                None => {
                    // Bottom courses first; arch stones (course keys 900+) right after the wall's courses.
                    let born =
                        if animate { now + COURSE_DELAY * spring_order(b.key.0) } else { f32::NEG_INFINITY };
                    let slot = self.alloc(inst.grown(Self::grow(born, now).max(0.0)));
                    if !Self::settled(born, now) {
                        self.moving.insert(k);
                    }
                    self.alive.insert(k, Laid { brick: b, inst, born, slot });
                }
            }
        }
    }

    /// Every slot and the room for them (a new GPU buffer).
    pub fn slots(&mut self) -> (Vec<BrickInstance>, usize) {
        self.cap = (self.slots.len() * 3 / 2).max(1024);
        self.dirty.clear();
        (self.slots.clone(), self.cap)
    }

    /// The slots to upload now, or `None` when nothing changed since the last call.
    fn take(&mut self, now: f32) -> Option<WallBricks> {
        // Springing in: rewrite each moving brick's slot at its growth; settled ones leave the set.
        let moving: Vec<BrickKey> = self.moving.iter().copied().collect();
        for k in moving {
            let Some(l) = self.alive.get(&k).copied() else {
                self.moving.remove(&k);
                continue;
            };
            self.put(l.slot, l.inst.grown(Self::grow(l.born, now).max(0.0)));
            if Self::settled(l.born, now) {
                self.moving.remove(&k);
            }
        }
        // Shrinking away: rewrite, then free the slot.
        let dying = std::mem::take(&mut self.dying);
        for (inst, d, slot) in dying {
            let t = ((now - d) / SHRINK_S).clamp(0.0, 1.0);
            if t >= 1.0 {
                self.release(slot);
            } else {
                self.put(slot, inst.grown(1.0 - t * t * (3.0 - 2.0 * t)));
                self.dying.push((inst, d, slot));
            }
        }
        let count = self.slots.len() as u32;
        if self.cap == 0 || self.slots.len() > self.cap {
            return Some(WallBricks { full: Some(self.slots()), ranges: Vec::new(), count });
        }
        if self.dirty.is_empty() {
            return None;
        }
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for &s in &self.dirty {
            match ranges.last_mut() {
                Some((_, end)) if s <= *end + RANGE_GAP => *end = s,
                _ => ranges.push((s, s)),
            }
        }
        self.dirty.clear();
        let ranges =
            ranges.into_iter().map(|(a, b)| (a, self.slots[a as usize..=b as usize].to_vec())).collect();
        Some(WallBricks { full: None, ranges, count })
    }

    /// Whether anything is still moving.
    #[cfg(test)]
    pub(crate) fn animating(&self) -> bool {
        !self.moving.is_empty() || !self.dying.is_empty()
    }
}

/// A wall being drawn: its index in `doc.walls`, the raw cursor points, and the walls before the stroke.
pub struct WallDraw {
    idx: usize,
    raw: Vec<Vec2>,
    /// Points kept from the wall it continues (prepended or appended), and whether the stroke extends its start.
    kept: Vec<Vec2>,
    at_start: bool,
    s0_kept: f32,
    before: Vec<WallIntent>,
}

/// A running erase stroke: the walls before it.
pub struct WallErase {
    before: Vec<WallIntent>,
}

/// A running height drag on one wall: its index, its height when the drag started, and the walls before it.
pub struct WallLift {
    idx: usize,
    h0: f32,
    /// Dragging the thickness rather than the height.
    thick: bool,
    before: Vec<WallIntent>,
}

/// Thickness range of a wall (m).
pub const WALL_THICKNESS: [f32; 2] = [0.25, 1.2];

/// Height range of a wall body (m).
pub const WALL_HEIGHT: [f32; 2] = [0.5, 6.0];

/// Shortest loop a stroke closes into (m of path).
const MIN_LOOP: f32 = 5.0;

/// If `path` comes back to within `SNAP` of its start after at least `MIN_LOOP` of wall, drop the points at its end
/// that are still within reach of the start (the overlap) and return true: the path is a loop.
pub fn close_loop(path: &mut Vec<Vec2>) -> bool {
    if path.len() < 4 || poly_len(path) < MIN_LOOP {
        return false;
    }
    let start = path[0];
    if path[path.len() - 1].distance(start) >= SNAP {
        return false;
    }
    // Not just hovering near the start: the stroke went away first.
    if !path.iter().any(|q| q.distance(start) > 2.0 * SNAP) {
        return false;
    }
    while path.len() > 3 && path[path.len() - 1].distance(start) < 0.6 * SNAP {
        path.pop();
    }
    path.len() >= 3
}

/// Arc length of a polyline.
fn poly_len(p: &[Vec2]) -> f32 {
    p.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Turning angle (degrees) of the simplified cursor trail above which the drawn wall gets a corner.
const DRAW_CORNER_DEG: f32 = 40.0;

/// Ramer-Douglas-Peucker: indices of the trail points kept at tolerance `eps` (m).
fn simplify(p: &[Vec2], eps: f32) -> Vec<usize> {
    let mut keep = vec![false; p.len()];
    keep[0] = true;
    keep[p.len() - 1] = true;
    let mut stack = vec![(0usize, p.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (pa, pb) = (p[a], p[b]);
        let ab = pb - pa;
        let (mut far, mut fi) = (0.0, a);
        for (k, &q) in p.iter().enumerate().take(b).skip(a + 1) {
            // Distance to the segment (a stroke that comes back to its start has both ends at one point).
            let t = ((q - pa).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
            let d = q.distance(pa + ab * t);
            if d > far {
                far = d;
                fi = k;
            }
        }
        if far > eps {
            keep[fi] = true;
            stack.push((a, fi));
            stack.push((fi, b));
        }
    }
    (0..p.len()).filter(|&k| keep[k]).collect()
}

/// Smooth one stretch of trail between corners (moving average, ends fixed) and resample it every half metre.
fn smooth_resample(raw: &[Vec2]) -> Vec<Vec2> {
    let n = raw.len();
    if n < 2 {
        return raw.to_vec();
    }
    let smooth: Vec<Vec2> = (0..n)
        .map(|i| {
            if i == 0 || i == n - 1 {
                return raw[i];
            }
            let r = 2.min(i).min(n - 1 - i);
            let s: Vec2 = raw[i - r..=i + r].iter().copied().sum();
            s / (2 * r + 1) as f32
        })
        .collect();
    let len = poly_len(&smooth);
    let k = ((len / 0.5).round() as usize).max(1);
    let step = len / k as f32;
    let mut out = vec![smooth[0]];
    let (mut seg, mut acc) = (0usize, 0.0f32);
    for j in 1..k {
        let target = j as f32 * step;
        while seg + 1 < n && acc + smooth[seg].distance(smooth[seg + 1]) < target {
            acc += smooth[seg].distance(smooth[seg + 1]);
            seg += 1;
        }
        if seg + 1 >= n {
            break;
        }
        let d = smooth[seg].distance(smooth[seg + 1]).max(1e-6);
        out.push(smooth[seg].lerp(smooth[seg + 1], (target - acc) / d));
    }
    out.push(smooth[n - 1]);
    out
}

/// The cursor trail as a wall path: sharp turns (on the trail simplified to 15 cm) stay corners; the stretches
/// between them are smoothed by a moving average and resampled every half metre. Depends only on nearby points, so
/// the start of a wall does not shift while its end is drawn.
pub fn wall_path(raw: &[Vec2]) -> Vec<[f32; 2]> {
    if raw.len() < 2 {
        return raw.iter().map(|p| [p.x, p.y]).collect();
    }
    let keep = simplify(raw, 0.15);
    let mut breaks = vec![0];
    for w in keep.windows(3) {
        let (d0, d1) = (raw[w[1]] - raw[w[0]], raw[w[2]] - raw[w[1]]);
        if d0.length() > 1e-4 && d1.length() > 1e-4 && d0.angle_to(d1).abs().to_degrees() > DRAW_CORNER_DEG {
            breaks.push(w[1]);
        }
    }
    breaks.push(raw.len() - 1);
    let mut out: Vec<[f32; 2]> = Vec::new();
    for w in breaks.windows(2) {
        let part = smooth_resample(&raw[w[0]..=w[1]]);
        let skip = usize::from(!out.is_empty());
        out.extend(part.iter().skip(skip).map(|p| [p.x, p.y]));
    }
    out
}

/// Cut the parts of `w` within `r` of `c` away. Returns the remaining pieces (bricks keep their places: each
/// piece's `s0` is where it started along the original wall, counting the run gaps at corners; corners are kept).
pub fn erase_wall(w: &WallIntent, c: Vec2, r: f32) -> Option<Vec<WallIntent>> {
    if w.closed {
        // A loop opens: erase along it as an open wall from its first point round to it again, then join the
        // pieces on either side of that point (one wall unless the stroke cut it more than once).
        let mut path = w.path.clone();
        path.push(w.path[0]);
        let open = WallIntent { path, closed: false, roof: None, s0: 0.0, ..w.clone() };
        let mut pieces = erase_wall(&open, c, r)?;
        let start = Vec2::from(w.path[0]);
        let joins = pieces.len() >= 2
            && pieces.first().is_some_and(|p| Vec2::from(p.path[0]).distance(start) < 1e-4)
            && pieces
                .last()
                .and_then(|p| p.path.last())
                .is_some_and(|q| Vec2::from(*q).distance(start) < 1e-4);
        if joins {
            let first = pieces.remove(0);
            if let Some(last) = pieces.last_mut() {
                last.path.extend(first.path.into_iter().skip(1));
            }
        }
        return Some(pieces);
    }
    let pts: Vec<Vec2> = w.path.iter().map(|p| Vec2::new(p[0], p[1])).collect();
    let corners = gouache_buildings::brick_wall::corner_indices(&w.path);
    // Dense polyline with absolute u (runs separated by the corner gap), corner points flagged.
    let mut dense: Vec<(Vec2, f32, bool)> = Vec::new();
    let mut s = w.s0;
    for (k, seg) in pts.windows(2).enumerate() {
        let corner = corners.contains(&k);
        if corner {
            s += gouache_buildings::brick_wall::RUN_GAP_U;
        }
        let d = seg[0].distance(seg[1]);
        let n = (d / 0.1).ceil().max(1.0) as usize;
        for i in 0..n {
            dense.push((
                seg[0].lerp(seg[1], i as f32 / n as f32),
                s + d * i as f32 / n as f32,
                i == 0 && corner,
            ));
        }
        s += d;
    }
    if let Some(&last) = pts.last() {
        dense.push((last, s, false));
    }
    let reach = r + w.thickness * 0.5;
    if !dense.iter().any(|(p, _, _)| p.distance(c) < reach) {
        return None;
    }
    let mut pieces = Vec::new();
    let mut run: Vec<(Vec2, f32, bool)> = Vec::new();
    let mut flush = |run: &mut Vec<(Vec2, f32, bool)>| {
        let length: f32 = run.windows(2).map(|q| q[0].0.distance(q[1].0)).sum();
        if run.len() >= 2 && length >= MIN_WALL {
            // Back to half-metre control points, corners kept. A piece starting just after a corner starts its own u.
            let mut path = vec![[run[0].0.x, run[0].0.y]];
            let mut since = 0.0;
            for q in run[1..run.len() - 1].windows(2) {
                since += q[0].0.distance(q[1].0);
                let (p, _, corner) = q[1];
                if corner || since >= 0.5 {
                    path.push([p.x, p.y]);
                    since = 0.0;
                }
            }
            let (pe, _, _) = run[run.len() - 1];
            path.push([pe.x, pe.y]);
            // u of the first point as the piece's own run layout will count it (its corners add the gap again).
            let s0 = run[0].1;
            pieces.push(WallIntent { path, s0, ..w.clone() });
        }
        run.clear();
    };
    for &q in &dense {
        if q.0.distance(c) < reach {
            flush(&mut run);
        } else {
            run.push(q);
        }
    }
    flush(&mut run);
    Some(pieces)
}

impl Sculptor {
    /// Whether a wall stroke (draw or erase) is running.
    pub fn wall_active(&self) -> bool {
        self.wall_draw.is_some() || self.wall_erase.is_some() || self.wall_lift.is_some()
    }

    /// The wall the ray from `o` along unit `d` meets first (before `max_t`, e.g. where it meets the ground), if
    /// any: marched in 5 cm steps against each wall's plan (within half its thickness of the path) and height.
    pub fn wall_pick(&self, o: glam::Vec3, d: glam::Vec3, max_t: f32) -> Option<(usize, Vec2)> {
        if self.doc.walls.is_empty() {
            return None;
        }
        let near_path = |w: &WallIntent, q: Vec2| {
            w.segments().any(|s| {
                let (a, b) = (Vec2::from(s.0), Vec2::from(s.1));
                let ab = b - a;
                let t = ((q - a).dot(ab) / ab.length_squared().max(1e-8)).clamp(0.0, 1.0);
                q.distance(a + ab * t) < 0.5 * w.thickness + 0.08
            })
        };
        // Buildings: their whole footprint up to about the roof's height picks them.
        let roofs: Vec<Option<f32>> = self
            .doc
            .walls
            .iter()
            .map(|w| {
                w.roof_intent().map(|_| {
                    let (lo, hi) =
                        w.path.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |m, q| {
                            (m.0.min(Vec2::from(*q)), m.1.max(Vec2::from(*q)))
                        });
                    w.height + 0.5 * (hi - lo).min_element() * 2.2
                })
            })
            .collect();
        let inside = |w: &WallIntent, q: Vec2| {
            let mut c = false;
            for (a, b) in w.segments() {
                let (a, b) = (Vec2::from(a), Vec2::from(b));
                if (a.y > q.y) != (b.y > q.y) && q.x < a.x + (q.y - a.y) / (b.y - a.y) * (b.x - a.x) {
                    c = !c;
                }
            }
            c
        };
        let mut t = 0.0;
        while t < max_t.min(400.0) {
            let p = o + d * t;
            let q = Vec2::new(p.x, p.z);
            let g = self.hf.sample(p.x, p.z);
            for (i, w) in self.doc.walls.iter().enumerate() {
                // Body plus the crown.
                if p.y > g - 0.2 && p.y < g + w.height + 0.35 && near_path(w, q) {
                    return Some((i, q));
                }
                if let Some(top) = roofs[i]
                    && p.y > g - 0.2
                    && p.y < g + top
                    && inside(w, q)
                {
                    return Some((i, q));
                }
            }
            t += 0.05;
        }
        None
    }

    /// Distance (m) from `q` to the nearest wall face in plan (negative inside a wall; infinite without walls).
    pub fn wall_clearance(&self, q: Vec2) -> f32 {
        self.doc
            .walls
            .iter()
            .flat_map(|w| {
                w.segments().map(move |s| {
                    let (a, b) = (Vec2::from(s.0), Vec2::from(s.1));
                    let ab = b - a;
                    let t = ((q - a).dot(ab) / ab.length_squared().max(1e-8)).clamp(0.0, 1.0);
                    q.distance(a + ab * t) - 0.5 * w.thickness
                })
            })
            .fold(f32::INFINITY, f32::min)
    }

    /// Whether `q` is within reach of one of wall `idx`'s ends (a stroke there continues the wall).
    pub fn near_wall_end(&self, idx: usize, q: Vec2) -> bool {
        self.doc.walls.get(idx).is_some_and(|w| {
            !w.closed
                && [w.path.first(), w.path.last()]
                    .into_iter()
                    .flatten()
                    .any(|e| Vec2::from(*e).distance(q) < SNAP)
        })
    }

    /// The wall selected with the select tool.
    pub fn wall_selected(&self) -> Option<usize> {
        self.wall_selected.filter(|&i| i < self.doc.walls.len())
    }

    /// Select a wall (or none).
    pub fn select_wall(&mut self, i: Option<usize>) {
        self.wall_selected = i.filter(|&i| i < self.doc.walls.len());
    }

    /// Delete the selected wall (animated, undoable).
    pub fn delete_selected_wall(&mut self) {
        let Some(i) = self.wall_selected() else { return };
        self.anim_step(f32::INFINITY);
        let before = self.doc.walls.clone();
        let mut walls = before.clone();
        walls.remove(i);
        self.set_walls(walls, true);
        self.wall_selected = None;
        self.redo.clear();
        self.wall_commit(before);
    }

    /// Whether any wall (with its reach) overlaps grid rectangle `d`.
    pub(super) fn walls_touch(&self, d: DirtyRect) -> bool {
        let (o, c) = (self.hf.origin, self.hf.cell);
        let r =
            [o[0] + d.x0 as f32 * c, o[1] + d.z0 as f32 * c, o[0] + d.x1 as f32 * c, o[1] + d.z1 as f32 * c];
        walls_rect(&self.doc.walls)
            .iter()
            .any(|w| w[0] <= r[2] && w[2] >= r[0] && w[1] <= r[3] && w[3] >= r[1])
    }

    /// The wall whose height is being dragged.
    pub fn wall_lifting(&self) -> Option<usize> {
        self.wall_lift.as_ref().map(|l| l.idx)
    }

    /// Start dragging the height of wall `idx`.
    pub fn wall_lift_begin(&mut self, idx: usize) {
        self.wall_gizmo_begin(idx, false);
    }

    /// Start dragging the thickness of wall `idx`.
    pub fn wall_thick_begin(&mut self, idx: usize) {
        self.wall_gizmo_begin(idx, true);
    }

    fn wall_gizmo_begin(&mut self, idx: usize, thick: bool) {
        self.anim_step(f32::INFINITY);
        let Some(w) = self.doc.walls.get(idx) else { return };
        let h0 = if thick { w.thickness } else { w.height };
        self.redo.clear();
        self.wall_lift = Some(WallLift { idx, h0, thick, before: self.doc.walls.clone() });
    }

    /// Unit normal (plan) of wall `idx` at the point of its path nearest to `q`.
    pub fn wall_normal_at(&self, idx: usize, q: Vec2) -> Option<Vec2> {
        let w = self.doc.walls.get(idx)?;
        w.segments()
            .map(|s| {
                let (a, b) = (Vec2::from(s.0), Vec2::from(s.1));
                let ab = b - a;
                let t = ((q - a).dot(ab) / ab.length_squared().max(1e-8)).clamp(0.0, 1.0);
                (q.distance(a + ab * t), ab)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, ab)| ab.perp().normalize_or(Vec2::Y))
    }

    /// Height the running drag started from.
    pub fn wall_lift_start(&self) -> Option<f32> {
        self.wall_lift.as_ref().map(|l| l.h0)
    }

    /// Set the height (or, for a thickness drag, the thickness) of the wall being dragged (clamped; courses spring
    /// in or shrink away).
    pub fn wall_lift_to(&mut self, v: f32) {
        let Some(l) = &self.wall_lift else { return };
        let w = &mut self.doc.walls[l.idx];
        if l.thick {
            let t = v.clamp(WALL_THICKNESS[0], WALL_THICKNESS[1]);
            if (w.thickness - t).abs() > 1e-3 {
                w.thickness = t;
                self.wall_thickness = t;
                self.walls_sync(true);
            }
        } else {
            let h = v.clamp(WALL_HEIGHT[0], WALL_HEIGHT[1]);
            if (w.height - h).abs() > 1e-3 {
                w.height = h;
                self.wall_height = h;
                self.walls_sync(true);
            }
        }
    }

    /// Re-lay the walls (only the runs whose inputs changed).
    fn walls_sync(&mut self, animate: bool) {
        let hf = &self.hf;
        self.wall_view.sync(
            &self.doc.walls,
            (&|x, z| hf.sample(x, z), &|x, z| hf.path_at(x, z)),
            self.clock,
            animate,
        );
    }

    /// Re-lay the walls after the ground or the paths changed: bricks follow the ground; arches open where a path
    /// now crosses (springing in when `animate`).
    pub(super) fn walls_follow_terrain(&mut self, animate: bool) {
        if !self.doc.walls.is_empty() {
            self.walls_sync(animate);
        }
    }

    /// Start a wall stroke at `p`: draw (continuing a wall whose end is within reach), or erase with `erase`.
    pub fn wall_begin(&mut self, p: Vec2, erase: bool) {
        self.anim_step(f32::INFINITY);
        let before = self.doc.walls.clone();
        if erase {
            self.wall_erase = Some(WallErase { before });
            self.wall_erase_at(p);
            return;
        }
        // Continue the nearest wall end within reach.
        let end = self
            .doc
            .walls
            .iter()
            .enumerate()
            .filter(|(_, w)| !w.closed)
            .flat_map(|(i, w)| {
                let a = w.path.first().map(|q| (i, true, Vec2::new(q[0], q[1])));
                let b = w.path.last().map(|q| (i, false, Vec2::new(q[0], q[1])));
                [a, b].into_iter().flatten()
            })
            .map(|(i, start, q)| (q.distance(p), i, start, q))
            .filter(|e| e.0 < SNAP)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let (idx, kept, at_start, s0_kept, start) = match end {
            Some((_, i, at_start, q)) => {
                let w = &self.doc.walls[i];
                let mut kept: Vec<Vec2> = w.path.iter().map(|q| Vec2::new(q[0], q[1])).collect();
                if at_start {
                    kept.reverse();
                }
                (i, kept, at_start, w.s0, q)
            }
            None => {
                let seed = gouache_math::rng::hash_u32(
                    (self.clock * 1000.0) as u32 ^ (self.doc.walls.len() as u32).wrapping_mul(0x9e37_79b9),
                );
                self.doc.walls.push(WallIntent {
                    path: vec![[p.x, p.y], [p.x, p.y]],
                    height: self.wall_height,
                    thickness: self.wall_thickness,
                    seed,
                    s0: 0.0,
                    closed: false,
                    roof: None,
                });
                (self.doc.walls.len() - 1, Vec::new(), false, 0.0, p)
            }
        };
        self.redo.clear();
        self.wall_draw = Some(WallDraw { idx, raw: vec![start], kept, at_start, s0_kept, before });
        self.wall_draw_to(p);
    }

    /// Continue the running wall stroke to `p`.
    pub fn wall_drag(&mut self, p: Vec2) {
        if self.wall_erase.is_some() {
            self.wall_erase_at(p);
        } else {
            self.wall_draw_to(p);
        }
    }

    fn wall_draw_to(&mut self, p: Vec2) {
        let Some(d) = self.wall_draw.as_mut() else { return };
        let last = *d.raw.last().unwrap_or(&p);
        if last.distance(p) >= DRAW_STEP {
            d.raw.push(p);
        }
        // The trail to the cursor (the cursor point itself is provisional until it is a step away).
        let mut trail = d.raw.clone();
        if last.distance(p) > 0.05 && trail.last() != Some(&p) {
            trail.push(p);
        }
        let drawn = wall_path(&trail);
        let mut path: Vec<Vec2> = d.kept.clone();
        path.extend(drawn.iter().skip(usize::from(!d.kept.is_empty())).map(|q| Vec2::new(q[0], q[1])));
        let mut s0 = d.s0_kept;
        if d.at_start {
            // Extending the start: the path runs backwards; flip it and move s0 back by what was added, so the
            // bricks already laid keep their lattice places.
            path.reverse();
            let pts = |p: &[Vec2]| p.iter().map(|q| [q.x, q.y]).collect::<Vec<_>>();
            let corners = |p: &[Vec2]| gouache_buildings::brick_wall::corner_indices(&pts(p)).len() as f32;
            s0 -= poly_len(&path) - poly_len(&d.kept)
                + gouache_buildings::brick_wall::RUN_GAP_U * (corners(&path) - corners(&d.kept));
        }
        // Back at its start after going round: the wall closes into a loop (a building when tall enough). The
        // points still within reach of the start are the overlap and go.
        let closed = close_loop(&mut path);
        let w = &mut self.doc.walls[d.idx];
        w.path = path.iter().map(|q| [q.x, q.y]).collect();
        w.s0 = if closed { 0.0 } else { s0 };
        w.closed = closed;
        self.walls_sync(true);
        // The grass gives way live around the growing end (the rest of the wall is unchanged).
        let m = 1.5 + gouache_world::WALL_GRASS_SKIRT;
        self.grass_world_dirty([p.x - m, p.y - m, p.x + m, p.y + m]);
    }

    fn grass_world_dirty(&mut self, r: [f32; 4]) {
        if let Some(d) = self.world_rect(r) {
            self.grass_dirty = Some(self.grass_dirty.map_or(d, |g| g.union(d)));
        }
    }

    fn wall_erase_at(&mut self, p: Vec2) {
        let r = self.radius.min(4.0) * 0.5;
        let mut out = Vec::with_capacity(self.doc.walls.len());
        let mut changed = false;
        for w in &self.doc.walls {
            match erase_wall(w, p, r) {
                Some(pieces) => {
                    out.extend(pieces);
                    changed = true;
                }
                None => out.push(w.clone()),
            }
        }
        if changed {
            self.doc.walls = out;
            self.walls_sync(true);
            let m = r + 1.0 + gouache_world::WALL_GRASS_SKIRT;
            self.grass_world_dirty([p.x - m, p.y - m, p.x + m, p.y + m]);
        }
    }

    /// Replace the walls (grass and GI follow; bricks animate when `animate`).
    fn set_walls(&mut self, walls: Vec<WallIntent>, animate: bool) {
        let touched = walls_rect(&self.doc.walls).into_iter().chain(walls_rect(&walls));
        self.doc.walls = walls;
        self.walls_sync(animate);
        for r in touched {
            self.grass_world_dirty(r);
        }
    }

    /// End the wall stroke: a short wall is dropped; the edit joins the history.
    pub fn wall_end(&mut self) {
        if let Some(l) = self.wall_lift.take()
            && l.before != self.doc.walls
        {
            if l.thick {
                // The footprint changed: the grass around the wall re-derives.
                for r in walls_rect(&self.doc.walls[l.idx..=l.idx]) {
                    self.grass_world_dirty(r);
                }
            }
            self.wall_commit(l.before);
        }
        if let Some(d) = self.wall_draw.take() {
            let too_short = self.doc.walls.get(d.idx).is_none_or(|w| {
                poly_len(&w.path.iter().map(|q| Vec2::new(q[0], q[1])).collect::<Vec<_>>()) < MIN_WALL
            });
            if too_short && d.kept.is_empty() {
                self.doc.walls.remove(d.idx);
                self.walls_sync(true);
                return;
            }
            self.wall_commit(d.before);
        }
        if let Some(e) = self.wall_erase.take()
            && e.before != self.doc.walls
        {
            self.wall_commit(e.before);
        }
    }

    fn wall_commit(&mut self, before: Vec<WallIntent>) {
        // The grass already followed the stroke; the GI volume rebuilds.
        self.history.push(Edit::Walls(before));
        self.request_rebuild();
    }

    /// Undo/redo of a wall edit: swap the walls back (animated).
    pub(super) fn walls_swap(&mut self, walls: Vec<WallIntent>) -> Vec<WallIntent> {
        let now = self.doc.walls.clone();
        self.set_walls(walls, true);
        self.request_rebuild();
        now
    }

    /// Brick slots to upload, or `None` when nothing changed.
    pub fn take_walls(&mut self) -> Option<WallBricks> {
        self.wall_view.take(self.clock)
    }

    /// Every brick slot and the room to make for them (a new GPU buffer).
    pub fn wall_slots(&mut self) -> (Vec<BrickInstance>, usize) {
        self.wall_view.slots()
    }

    /// Grid rectangle of a world rectangle [x0, z0, x1, z1] (clamped), if it overlaps the terrain.
    fn world_rect(&self, [x0, z0, x1, z1]: [f32; 4]) -> Option<DirtyRect> {
        let (o, c, n) = (self.hf.origin, self.hf.cell, self.hf.n as f32 - 1.0);
        let g = |v: f32, o: f32| (v - o) / c;
        let (gx0, gx1) = (g(x0, o[0]).floor(), g(x1, o[0]).ceil());
        let (gz0, gz1) = (g(z0, o[1]).floor(), g(z1, o[1]).ceil());
        if gx1 < 0.0 || gz1 < 0.0 || gx0 > n || gz0 > n {
            return None;
        }
        Some(DirtyRect {
            x0: gx0.max(0.0) as usize,
            z0: gz0.max(0.0) as usize,
            x1: gx1.min(n) as usize,
            z1: gz1.min(n) as usize,
        })
    }
}

/// World rectangles around each wall (its path grown by its footprint and the grass skirt).
fn walls_rect(walls: &[WallIntent]) -> Vec<[f32; 4]> {
    walls
        .iter()
        .filter_map(|w| {
            let m = w.thickness + gouache_world::WALL_GRASS_SKIRT + 0.5;
            let xs = w.path.iter().map(|p| p[0]);
            let zs = w.path.iter().map(|p| p[1]);
            let (x0, x1) = xs.fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
            let (z0, z1) = zs.fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
            (x0 <= x1).then_some([x0 - m, z0 - m, x1 + m, z1 + m])
        })
        .collect()
}
