//! Wall tool (G7, ADR-097): draw a wall along the cursor, continue one from either end, Shift-drag to erase.
//!
//! The bricks are laid by `gouache_buildings::brick_wall` from the walls in the document. Every change (a drag, an
//! erase, undo/redo, a terrain edit under a wall) re-lays every wall and compares bricks by key (wall seed, course,
//! lattice index): new bricks spring up out of the course below, bottom courses first; removed bricks shrink away;
//! bricks that stay simply follow. One mechanism animates drawing, erasing and history.
//!
//! Settled bricks live in static meshes, one chunk per wall seed (a wall and the pieces cut from it), each built
//! from a per-brick mesh cache and rebuilt only when one of its bricks changes (or enough new ones settled); bricks
//! in motion and dying bricks are meshed every frame into a small live mesh. Walls that did not change keep their
//! laid bricks. A long drag, or dragging one wall's height among many, stays cheap.

use std::collections::{BTreeMap, BTreeSet};

use glam::{Vec2, Vec3};
use gouache_buildings::brick_wall::{Brick, append_grown, brick_mesh, brick_pivot, wall_bricks_on};
use gouache_math::mesh::MeshData;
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
/// Settled bricks of one chunk gathered in the live mesh before that chunk is rebuilt.
const STATIC_BATCH: usize = 48;
/// Bricks closer than this (m; a tenth of a joint) count as unchanged: they keep their mesh, and their chunk is
/// not rebuilt. Re-laying a wall while its end is drawn moves the rest by curve noise of a few tenths of a millimetre.
const SAME_BRICK: f32 = 5e-4;
/// Shrink-out time of a removed brick (s).
const SHRINK_S: f32 = 0.22;

/// A scalar field over the ground plane (height, path raster).
type Field<'a> = &'a dyn Fn(f32, f32) -> f32;

/// Key of a brick across re-lays: (wall seed, course, lattice index). Pieces cut from a wall share its seed but not
/// its lattice positions, so keys stay unique. The seed is also the static chunk the brick is baked into.
type BrickKey = (u32, u32, i32);

/// All keys of chunk (wall seed) `seed`.
fn chunk_range(seed: u32) -> std::ops::RangeInclusive<BrickKey> {
    (seed, 0, i32::MIN)..=(seed, u32::MAX, i32::MAX)
}

/// A brick's fully grown mesh and the point it grows from.
#[derive(Clone, Default)]
struct Grown {
    mesh: MeshData,
    pivot: Vec3,
}

impl Grown {
    fn of(b: &Brick) -> Self {
        let mut mesh = MeshData::default();
        brick_mesh(b, 1.0, &mut mesh);
        Self { mesh, pivot: brick_pivot(b) }
    }
}

#[derive(Clone, Copy, Debug)]
struct Laid {
    brick: Brick,
    born: f32,
}

/// Wall meshes to upload: static chunks that changed (by wall seed; an empty mesh removes the chunk) and the live
/// mesh of bricks in motion.
pub struct WallMeshes {
    /// Drop every chunk first (the first upload of this view: chunks from scene load or an earlier scene go).
    pub reset: bool,
    pub chunks: Vec<(u32, MeshData)>,
    pub live: MeshData,
}

/// The bricks on screen and their animation state.
#[derive(Default)]
pub struct WallView {
    alive: BTreeMap<BrickKey, Laid>,
    /// Removed bricks shrinking away: their grown mesh, pivot, and when they went.
    dying: Vec<(Grown, f32)>,
    /// Bricks baked into each static chunk (settled when it was last rebuilt).
    static_keys: BTreeMap<u32, BTreeSet<BrickKey>>,
    /// Chunks that must be rebuilt.
    static_dirty: BTreeSet<u32>,
    /// Something changed since the last upload.
    dirty: bool,
    /// Fully grown mesh of every brick, reused until the brick itself changes: settled bricks are copied and
    /// bricks in motion scaled instead of re-meshed.
    cache: BTreeMap<BrickKey, (Brick, Grown)>,
    /// Each wall's bricks as last laid (on the current ground and paths): a wall that did not change keeps them.
    laid: Vec<(WallIntent, Vec<Brick>)>,
    /// Something was uploaded since this view was made.
    started: bool,
}

/// Spring with a small overshoot (0 → 1 over about half a second at `SPRING_RATE`).
fn spring(t: f32) -> f32 {
    crate::sculpt::growth(t * SPRING_RATE)
}

impl WallView {
    fn grow(&self, l: &Laid, now: f32) -> f32 {
        if now - l.born >= 1.6 / SPRING_RATE { 1.0 } else { spring(now - l.born) }
    }

    fn moving(&self, l: &Laid, now: f32) -> bool {
        now - l.born < 1.6 / SPRING_RATE
    }

    /// Re-lay from `walls`: new keys spring in from `now` (`animate`), missing keys shrink away. Walls equal to one
    /// already laid keep its bricks unless `ground_changed` (the ground or the path raster moved under them).
    fn sync(
        &mut self,
        walls: &[WallIntent],
        (ground, path): (Field<'_>, Field<'_>),
        now: f32,
        (animate, ground_changed): (bool, bool),
    ) {
        let mut old = std::mem::take(&mut self.laid);
        if ground_changed {
            old.clear();
        }
        // Seeds whose bricks may differ: walls laid anew, and walls that went.
        let mut changed = BTreeSet::new();
        for w in walls {
            let bricks = match old.iter().position(|(o, _)| o == w) {
                Some(i) => old.swap_remove(i).1,
                None => {
                    changed.insert(w.seed);
                    wall_bricks_on(w, ground, path).unwrap_or_default()
                }
            };
            self.laid.push((w.clone(), bricks));
        }
        changed.extend(old.iter().map(|(w, _)| w.seed));
        if ground_changed {
            changed.extend(self.static_keys.keys().copied());
        }
        if changed.is_empty() {
            return;
        }
        // Unchanged seeds keep their alive bricks as they are; changed seeds are re-keyed.
        let mut next: BTreeMap<BrickKey, Laid> = BTreeMap::new();
        for (w, bricks) in &self.laid {
            if !changed.contains(&w.seed) {
                continue;
            }
            for b in bricks {
                let key = (w.seed, b.key.0, b.key.1);
                let born = match self.alive.get(&key) {
                    Some(old) => old.born,
                    // Bottom courses first; arch stones (course keys 900+) right after the wall's courses.
                    None if animate => now + COURSE_DELAY * (b.key.0.min(MAX_DELAY_COURSES)) as f32,
                    None => f32::NEG_INFINITY,
                };
                next.insert(key, Laid { brick: *b, born });
            }
        }
        for &seed in &changed {
            let gone: Vec<BrickKey> = self.alive.range(chunk_range(seed)).map(|(k, _)| *k).collect();
            for k in gone {
                let Some(l) = self.alive.remove(&k) else { continue };
                if animate && !next.contains_key(&k) {
                    let g = match self.cache.remove(&k) {
                        Some((b, g)) if b.nearly_eq(&l.brick, SAME_BRICK) => g,
                        _ => Grown::of(&l.brick),
                    };
                    self.dying.push((g, now));
                }
                // The chunk is stale if one of its baked bricks moved or went.
                if self.static_keys.get(&seed).is_some_and(|s| s.contains(&k))
                    && !next.get(&k).is_some_and(|n| n.brick.nearly_eq(&l.brick, SAME_BRICK))
                {
                    self.static_dirty.insert(seed);
                }
            }
            self.cache.retain(|k, (b, _)| {
                k.0 != seed || next.get(k).is_some_and(|l| l.brick.nearly_eq(b, SAME_BRICK))
            });
        }
        self.alive.extend(next);
        self.dirty = true;
    }

    /// The fully grown mesh of an alive brick (meshed once, then cached).
    fn grown(&mut self, k: BrickKey) -> &Grown {
        let b = self.alive[&k].brick;
        let e = self.cache.entry(k).or_insert_with(|| (b, Grown::default()));
        if !e.0.nearly_eq(&b, SAME_BRICK) || e.1.mesh.indices.is_empty() {
            *e = (b, Grown::of(&b));
        }
        &e.1
    }

    /// Mesh every alive brick whose mesh is missing or stale, in parallel (a height drag changes every brick of
    /// the wall).
    fn warm_cache(&mut self) {
        let todo: Vec<(BrickKey, Brick)> = self
            .alive
            .iter()
            .filter(|(k, l)| !self.cache.get(k).is_some_and(|(b, _)| b.nearly_eq(&l.brick, SAME_BRICK)))
            .map(|(k, l)| (*k, l.brick))
            .collect();
        let meshed: Vec<(BrickKey, Brick, Grown)> =
            todo.into_par_iter().map(|(k, b)| (k, b, Grown::of(&b))).collect();
        for (k, b, g) in meshed {
            self.cache.insert(k, (b, g));
        }
    }

    /// Whether anything is still moving.
    fn animating(&self, now: f32) -> bool {
        !self.dying.is_empty() || self.alive.values().any(|l| self.moving(l, now))
    }

    /// The meshes to draw now, or `None` when nothing changed since the last call.
    fn take(&mut self, now: f32) -> Option<WallMeshes> {
        self.dying.retain(|(_, d)| now - d < SHRINK_S);
        let anim = self.animating(now);
        let reset = !self.started;
        if !self.dirty && !anim && !reset {
            return None;
        }
        self.started = true;
        self.warm_cache();
        // Bricks in motion are meshed at their growth every frame; settled bricks not yet in their chunk ride in
        // the live mesh from the cache until enough have gathered (or nothing moves), then the chunk is rebuilt
        // once from the cache.
        let mut moving = Vec::new();
        let mut fresh: BTreeMap<u32, Vec<BrickKey>> = BTreeMap::new();
        for (k, l) in &self.alive {
            if self.moving(l, now) {
                moving.push((*k, self.grow(l, now)));
            } else if !self.static_keys.get(&k.0).is_some_and(|s| s.contains(k)) {
                fresh.entry(k.0).or_default().push(*k);
            }
        }
        // Chunks whose wall went entirely are removed.
        let alive_seeds: BTreeSet<u32> = self.alive.keys().map(|k| k.0).collect();
        let gone: Vec<u32> = self.static_keys.keys().filter(|s| !alive_seeds.contains(s)).copied().collect();
        let mut chunks = Vec::new();
        for seed in gone {
            self.static_keys.remove(&seed);
            self.static_dirty.remove(&seed);
            chunks.push((seed, MeshData::default()));
        }
        let rebuild: Vec<u32> = alive_seeds
            .iter()
            .copied()
            .filter(|s| {
                let n = fresh.get(s).map_or(0, Vec::len);
                self.static_dirty.contains(s) || n > STATIC_BATCH || (moving.is_empty() && n > 0)
            })
            .collect();
        for seed in rebuild {
            let keys: Vec<BrickKey> = self
                .alive
                .range(chunk_range(seed))
                .filter(|(_, l)| !self.moving(l, now))
                .map(|(k, _)| *k)
                .collect();
            let mut m = MeshData::default();
            for &k in &keys {
                m.append(&self.grown(k).mesh);
            }
            self.static_keys.insert(seed, keys.into_iter().collect());
            self.static_dirty.remove(&seed);
            fresh.remove(&seed);
            chunks.push((seed, m));
        }
        let mut live = MeshData::default();
        for (k, g) in moving {
            let b = self.grown(k);
            append_grown(&b.mesh, b.pivot, g, &mut live);
        }
        for k in fresh.into_values().flatten() {
            live.append(&self.grown(k).mesh);
        }
        for (b, d) in &self.dying {
            let t = ((now - d) / SHRINK_S).clamp(0.0, 1.0);
            append_grown(&b.mesh, b.pivot, 1.0 - t * t * (3.0 - 2.0 * t), &mut live);
        }
        self.dirty = anim;
        Some(WallMeshes { reset, chunks, live })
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
        let len = ab.length().max(1e-6);
        let (mut far, mut fi) = (0.0, a);
        for (k, &q) in p.iter().enumerate().take(b).skip(a + 1) {
            let d = (ab.perp_dot(q - pa) / len).abs();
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
            w.path.windows(2).any(|s| {
                let (a, b) = (Vec2::from(s[0]), Vec2::from(s[1]));
                let ab = b - a;
                let t = ((q - a).dot(ab) / ab.length_squared().max(1e-8)).clamp(0.0, 1.0);
                q.distance(a + ab * t) < 0.5 * w.thickness + 0.08
            })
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
                w.path.windows(2).map(move |s| {
                    let (a, b) = (Vec2::from(s[0]), Vec2::from(s[1]));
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
            [w.path.first(), w.path.last()].into_iter().flatten().any(|e| Vec2::from(*e).distance(q) < SNAP)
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
        w.path
            .windows(2)
            .map(|s| {
                let (a, b) = (Vec2::from(s[0]), Vec2::from(s[1]));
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

    fn walls_sync(&mut self, animate: bool) {
        self.walls_relay(animate, false);
    }

    /// Re-lay the walls (only those that changed, unless `ground_changed`).
    fn walls_relay(&mut self, animate: bool, ground_changed: bool) {
        let hf = &self.hf;
        self.wall_view.sync(
            &self.doc.walls,
            (&|x, z| hf.sample(x, z), &|x, z| hf.path_at(x, z)),
            self.clock,
            (animate, ground_changed),
        );
    }

    /// Re-lay the walls after the ground or the paths changed: bricks follow the ground; arches open where a path
    /// now crosses (springing in when `animate`).
    pub(super) fn walls_follow_terrain(&mut self, animate: bool) {
        if !self.doc.walls.is_empty() {
            self.walls_relay(animate, true);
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
        let w = &mut self.doc.walls[d.idx];
        w.path = path.iter().map(|q| [q.x, q.y]).collect();
        w.s0 = s0;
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

    /// Wall meshes to upload (changed static chunks, live mesh), or `None` when nothing changed.
    pub fn take_walls(&mut self) -> Option<WallMeshes> {
        self.wall_view.take(self.clock)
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
