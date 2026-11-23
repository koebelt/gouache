//! Waterfall bodies (ADR-080). A fall is a volume of water, not a sheet: each fall's lip is found on the water grid,
//! every lip point throws a stream that rolls over the edge, falls freely (or slides where the ground is in the way)
//! and plunges into the pool, and the streams are skinned into one closed body — front, back and rounded sides —
//! whose thickness thins as the water speeds up. The renderer gives the skin its ropes and travelling bulges and
//! shades it by the water it holds (absorption through the local thickness, refraction, aeration).
//!
//! Deterministic: grid scan order, FIFO flood fill, fixed-step integration; no hash iteration.

use crate::brush::DirtyRect;
use crate::terrain::Heightfield;
use crate::water::WaterMesh;
use crate::water_body::{FALL_SLOPE, WaterHit};
use std::collections::VecDeque;

/// Fall bodies' `kind` in [`WaterMesh::extra`].
pub const KIND_FALL: f32 = 1.0;
/// Splash drops' `kind` (ADR-084): camera-facing billboards in [`WaterMesh::overlay`].
pub const KIND_SPLASH: f32 = 3.0;
/// Smallest drop that makes a fall body (m); smaller steps (cascades of pools, ADR-070) stay chutes of the surface.
const MIN_DROP: f32 = 1.2;
/// Spacing of the streams across the lip (m).
const BIN: f32 = 0.2;
/// Arc length between rings down a stream (m).
const ROW: f32 = 0.1;
/// Half thickness at the lip (m).
const H0: f32 = 0.2;
/// Segments of each rounded side (half circle).
const CAP: usize = 6;
/// How far a fall may reach horizontally (m): its pool is looked for and its streams fly this far (a 10-12 m limit
/// cut a 40 m fall down a sloping face in two, ADR-087).
const REACH: f32 = 40.0;
/// How far the rock behind a fall stands out of the terrain (m): the drape keeps its thinnest slabs where a fall wears
/// it (ADR-092: `Look.rocks.thickness[1]` 0.6 × the drape's cap 1.4 × `RELIEF_MIN` 0.5, mirrored from
/// rocks_drape.wgsl) plus room for the dings on the slab tops.
const ROCK_CLEAR: f32 = 0.6 * 1.4 * 0.5 + 0.2;
/// Gravity (m/s²).
const G: f32 = 9.81;
/// How far upstream of the face a stream starts (m, longest first where the river allows): the body lies on the
/// river and its motion builds up toward the lip (ADR-081; 0.6 m started the animation at the edge).
const RUN_IN: [f32; 3] = [2.0, 1.2, 0.6];
/// Distance (m) over which the body fades in at the start of its run-in, over the river surface.
const FADE_IN: f32 = 0.8;
/// The front skin sits this far under the river surface while the water is on it (negative: just above it — the
/// body draws over the surface there and fades in from the start of its run-in).
const UNDER: f32 = -0.015;

/// The highest face sample of a bin across the fall: (x, z), level, sheet direction, speed.
type Top = ([f32; 2], f32, [f32; 2], f32);

/// One stream of a fall, sampled every `ROW` along its path.
struct Stream {
    /// Start (x, z) and direction (unit xz) of the stream.
    start: [f32; 2],
    dir: [f32; 2],
    /// Path in the vertical plane through `start` along `dir`: (outward a, centre y, time s, speed m/s).
    path: Vec<[f32; 4]>,
    /// Lip level (river surface) and pool level.
    lip: f32,
    foot: f32,
    /// Launch speed (m/s).
    v0: f32,
    /// Arc length at which it leaves the river (last point the river surface carried it).
    dep: f32,
}

/// What the falls add besides their bodies.
pub struct Falls {
    /// For every grid sample of a falling face the bodies replace, the pool level below it (see [`fall_bodies`]).
    pub under: Vec<Option<f32>>,
    /// Where the streams enter the pool: (x, z, pool level). Foam belongs there (ADR-081).
    pub impacts: Vec<[f32; 3]>,
    /// River samples the body covers around its lip (the river grid stays flat a cell past where the body starts
    /// to fall and showed through its top): the surface leaves them out.
    pub hidden: Vec<bool>,
}

/// Water level at (x, z) from the merged grid (bilinear where the four samples have water, else the nearest).
fn level_at(hf: &Heightfield, hits: &[Option<WaterHit>], r: DirtyRect, x: f32, z: f32) -> Option<f32> {
    let (w, h) = (r.x1 - r.x0 + 1, r.z1 - r.z0 + 1);
    let fx = (x - hf.origin[0]) / hf.cell - r.x0 as f32;
    let fz = (z - hf.origin[1]) / hf.cell - r.z0 as f32;
    if fx < 0.0 || fz < 0.0 || fx > (w - 1) as f32 || fz > (h - 1) as f32 {
        return None;
    }
    let (i0, j0) = ((fx.floor() as usize).min(w - 1), (fz.floor() as usize).min(h - 1));
    let (i1, j1) = ((i0 + 1).min(w - 1), (j0 + 1).min(h - 1));
    let (tx, tz) = (fx - i0 as f32, fz - j0 as f32);
    let s = |i: usize, j: usize| hits[j * w + i].map(|c| c.surface);
    match (s(i0, j0), s(i1, j0), s(i0, j1), s(i1, j1)) {
        (Some(a), Some(b), Some(c), Some(d)) => {
            Some((a * (1.0 - tx) + b * tx) * (1.0 - tz) + (c * (1.0 - tx) + d * tx) * tz)
        }
        _ => {
            let (i, j) = ((fx.round() as usize).min(w - 1), (fz.round() as usize).min(h - 1));
            s(i, j)
        }
    }
}

/// Half thickness of a stream moving at `speed` after leaving the lip at `v0` down a fall of `drop` m: continuity
/// thins it as it accelerates (∝ v0 / v), held back to a stylised ≥ 55 % so the body keeps its volume to the foot;
/// small steps (cascades) carry thinner water than a cliff (a full-size body on a 0.8 m step read as a pipe).
fn half_thickness(v0: f32, speed: f32, drop: f32) -> f32 {
    H0 * (0.3 + drop / 4.0).clamp(0.45, 1.0) * (v0 / speed.max(v0)).sqrt().max(0.55)
}

/// Throw one stream from `start` along `dir`: the centre rides `UNDER + h` below the river surface while the water
/// is on it, then falls freely; the ground (and the water profile near the lip) holds it up where it would sink
/// into them — it slides down slopes and rolls over a rounded lip, and leaves a cliff in a parabola.
fn throw(
    hf: &Heightfield,
    hits: &[Option<WaterHit>],
    wet: &[bool],
    r: DirtyRect,
    start: [f32; 2],
    dir: [f32; 2],
    v0: f32,
) -> Option<Stream> {
    let at = |a: f32| [start[0] + dir[0] * a, start[1] + dir[1] * a];
    let lip = level_at(hf, hits, r, start[0], start[1])?;
    // Pool level: the water below this fall — where the level ahead, having dropped, stays flat for 0.6 m (not the
    // lowest water ahead: on a cascade that is several steps down).
    let mut foot = lip;
    let mut flat = 0.0f32;
    for k in 1..=(REACH * 10.0) as usize {
        let [x, z] = at(k as f32 * 0.1);
        let Some(l) = level_at(hf, hits, r, x, z) else { continue };
        if l < foot - 0.02 {
            foot = l;
            flat = 0.0;
        } else {
            flat += 0.1;
        }
        if lip - foot > 0.3 && flat >= 0.6 {
            break;
        }
    }
    if lip - foot < MIN_DROP {
        return None;
    }
    let drop = lip - foot;
    let support = |a: f32, h: f32, y: f32| -> (f32, bool) {
        let [x, z] = at(a);
        // On the river above the fall the body rides with its front at the surface (the bed may cut through it out
        // of sight: a shallow river under a thick body pushed its front up through the surface). Below, the ground
        // holds it.
        match level_at(hf, hits, r, x, z) {
            Some(l) if y > foot + 0.5 && l > foot + 0.4 => (l - h - UNDER, true),
            _ => (hf.sample(x, z) + h * 0.9, false),
        }
    };
    // The surface of a steep face a stream must stay in front of (ADR-087/092): the terrain profile in the stream's
    // plane pushed out by the rock on it — rock stands out of the wall *behind* the stream (on a vertical cliff the
    // ground under the stream is the pool), so it is the highest steep ground within `ROCK_CLEAR` behind it.
    let face_at = |a: f32, h: f32| -> f32 {
        let gr = |a: f32| {
            let [x, z] = at(a);
            hf.sample(x, z)
        };
        let mut f = gr(a);
        for k in 1..=8 {
            let b = a - ROCK_CLEAR * k as f32 / 8.0;
            let sl = (gr(b - 0.15) - gr(b + 0.15)) / 0.3;
            if sl > 0.6 {
                f = f.max(gr(b));
            }
        }
        f + h * 0.9
    };
    let dt = 0.004;
    let h_lip = half_thickness(v0, v0, drop);
    let (mut a, mut y, mut va, mut vy, mut t) = (0.0f32, lip - h_lip - UNDER, v0, 0.0f32, 0.0f32);
    let mut path = vec![[a, y, t, v0]];
    let mut since = 0.0f32;
    let (mut len, mut dep) = (0.0f32, 0.0f32);
    for _ in 0..4000 {
        let speed = va.hypot(vy);
        let h = half_thickness(v0, speed, drop);
        vy -= G * dt;
        let (na, ny) = (a + va * dt, y + vy * dt);
        let (s, river) = support(na, h, ny);
        let e = 0.05;
        let slope = (support(na + e, h, s).0 - support(na - e, h, s).0) / (2.0 * e);
        // Held up where the support is above the next step, unless it drops away steeper than 45°: there the water
        // leaves it and falls freely (redirecting the speed down a cliff-edge ramp made it slide down the rock).
        let held = ny < s && slope > -1.0;
        // Inside a steep face (the support drops away faster than 45° but the stream is under it — it reached a
        // sloping face below the lip): the face is a wall. The stream moves out to its surface, in front of the rock,
        // keeping its fall (it passed through the face and was hidden by the rock, ADR-087).
        // Only on the face, well above the pool: at the foot a channel's dug banks are steep too, and an edge stream
        // pushed along them slid out over the grass as a slab; there the stream has arrived.
        if ny < s && !held && ny < foot + 1.0 {
            break;
        }
        // Past the lip, a falling stream that reaches the rock standing out of the face (not only the bare ground
        // behind it) is on the face (ADR-092: the drape's rocks grew with the cliff's height and the falls passed
        // through them).
        let in_rock = !held && !river && ny < lip - h - 0.3 && ny > foot + 1.0 && ny < face_at(na, h);
        let (na, ny) = if (ny < s && !held) || in_rock {
            // A face falls away along the stream; a channel's side wall falls away across it — there the stream ends
            // (pushed on along its way it drew a spike out over the grass).
            let [x, z] = at(na);
            let e = 0.4;
            let gd = [hf.sample(x - e, z) - hf.sample(x + e, z), hf.sample(x, z - e) - hf.sample(x, z + e)];
            let gl = gd[0].hypot(gd[1]);
            if gl > 1e-4 && (gd[0] * dir[0] + gd[1] * dir[1]) / gl < 0.6 {
                break;
            }
            let mut a2 = na;
            let reach = ROCK_CLEAR * 1.6 + 0.5;
            while face_at(a2, h) > ny && a2 < na + reach {
                a2 += 0.02;
            }
            // Further than the rock clearance: a side wall of its channel — it ends here
            // (and borrows a neighbour's path).
            if face_at(a2, h) > ny {
                break;
            }
            // It slides on down the face: the speed turned along it (it kept falling freely and was pushed out again
            // every step — along a ledge that shot it 26 m out as a spike).
            let e = 0.05;
            let fs = (face_at(a2 + e, h) - face_at(a2 - e, h)) / (2.0 * e);
            let l = (1.0 + fs * fs).sqrt();
            let sp = va.hypot(vy);
            va = sp / l;
            vy = sp * fs / l;
            (a2, ny)
        } else if held {
            // Held up: move along the support's slope at the same speed.
            let l = (1.0 + slope * slope).sqrt();
            let sp = va.hypot(vy);
            va = sp / l;
            vy = sp * slope / l;
            (na, s)
        } else {
            (na, ny)
        };
        let step = (na - a).hypot(ny - y);
        since += step;
        len += step;
        if held && river {
            dep = len;
        }
        a = na;
        y = ny;
        t += dt;
        if since >= ROW * 0.25 {
            path.push([a, y, t, va.hypot(vy)]);
            since = 0.0;
        }
        // Done once the body is in the water below (its centre under the local surface), sliding on dry ground (it
        // left the water: never slide on over the grass; in the air it may cross the face's ragged wet edge), or
        // under the pool level.
        if lip - y > 0.5 {
            let [x, z] = at(a);
            let fx = ((x - hf.origin[0]) / hf.cell).round() as isize - r.x0 as isize;
            let fz = ((z - hf.origin[1]) / hf.cell).round() as isize - r.z0 as isize;
            let (w, hh) = ((r.x1 - r.x0 + 1) as isize, (r.z1 - r.z0 + 1) as isize);
            let dry = held && (fx < 0 || fz < 0 || fx >= w || fz >= hh || !wet[(fz * w + fx) as usize]);
            // In the pool only where the water is flat: a stream sliding down a sloping face runs under that face's
            // own water level and stopped there, half way down (ADR-087).
            let [x2, z2] = at(a + 0.3);
            let flat = level_at(hf, hits, r, x, z)
                .zip(level_at(hf, hits, r, x2, z2))
                .is_some_and(|(l, l2)| (l - l2).abs() < 0.12);
            let submerged =
                flat && level_at(hf, hits, r, x, z).is_some_and(|l| l < lip - 0.5 && y < l - h * 0.5);
            if dry || submerged {
                break;
            }
        }
        if y + h < foot - 0.1 || a > REACH {
            break;
        }
    }
    path.push([a, y, t, va.hypot(vy)]);
    (path.len() > 3).then_some(Stream { start, dir, path, lip, foot, v0, dep })
}

/// Cumulative arc length along a stream's path.
fn arc_lengths(path: &[[f32; 4]]) -> Vec<f32> {
    let mut len = vec![0.0f32; path.len()];
    for i in 1..path.len() {
        len[i] = len[i - 1] + (path[i][0] - path[i - 1][0]).hypot(path[i][1] - path[i - 1][1]);
    }
    len
}

/// Point at arc length `target` along a stream (clamped to its ends): (a, y, time, speed).
fn along(path: &[[f32; 4]], len: &[f32], target: f32) -> [f32; 4] {
    let target = target.clamp(0.0, len[len.len() - 1]);
    let i = len.partition_point(|&l| l < target).clamp(1, path.len() - 1);
    let span = (len[i] - len[i - 1]).max(1e-6);
    let t = ((target - len[i - 1]) / span).clamp(0.0, 1.0);
    let (p, q) = (path[i - 1], path[i]);
    [0, 1, 2, 3].map(|c| p[c] + (q[c] - p[c]) * t)
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Smooth a run across the lip ([1 2 1], twice; ends keep their own weight).
fn smooth_run<T: Copy>(v: &mut [T], get: impl Fn(&T) -> [f32; 3], set: impl Fn(&mut T, [f32; 3])) {
    for _ in 0..2 {
        let src: Vec<[f32; 3]> = v.iter().map(&get).collect();
        for i in 0..v.len() {
            let a = src[i.saturating_sub(1)];
            let b = src[i];
            let c = src[(i + 1).min(src.len() - 1)];
            set(&mut v[i], [0, 1, 2].map(|k| (a[k] + 2.0 * b[k] + c[k]) * 0.25));
        }
    }
}

/// Fall bodies for the merged water grid (`hits` over `r`, `wet` = where the water is). Appends closed bodies to
/// `mesh` and returns, for every grid sample of a falling face the bodies replace, the pool level below it: the
/// surface lays those samples at the pool (water behind and under the fall, the upper ones buried in the cliff)
/// and drops its quads that would climb from the pool to the river (the old sheet).
pub fn fall_bodies(
    hf: &Heightfield,
    hits: &[Option<WaterHit>],
    r: DirtyRect,
    wet: &[bool],
    mesh: &mut WaterMesh,
) -> Falls {
    let (w, h) = (r.x1 - r.x0 + 1, r.z1 - r.z0 + 1);
    let cell = hf.cell;
    let lvl = |i: usize, j: usize| hits[j * w + i].map(|c| c.surface);
    // The falling face: water whose level drops faster than FALL_SLOPE, on a fall (ADR-079 progress).
    let mut face = vec![false; w * h];
    for j in 0..h {
        for i in 0..w {
            let k = j * w + i;
            let Some(c) = hits[k] else { continue };
            if !wet[k] || c.prog < 0.0 {
                continue;
            }
            let d = |a: Option<f32>, b: Option<f32>, span: f32| match (a, b) {
                (Some(a), Some(b)) => (b - a) / span,
                _ => 0.0,
            };
            let (il, ir) = (i.saturating_sub(1), (i + 1).min(w - 1));
            let (jl, jr) = (j.saturating_sub(1), (j + 1).min(h - 1));
            let gx = d(lvl(il, j), lvl(ir, j), (ir - il).max(1) as f32 * cell);
            let gz = d(lvl(i, jl), lvl(i, jr), (jr - jl).max(1) as f32 * cell);
            face[k] = gx.hypot(gz) > FALL_SLOPE;
        }
    }
    // Faces: 8-connected groups, in scan order.
    let mut group = vec![u32::MAX; w * h];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for k0 in 0..w * h {
        if !face[k0] || group[k0] != u32::MAX {
            continue;
        }
        let id = groups.len() as u32;
        let mut members = Vec::new();
        let mut q = VecDeque::from([k0]);
        group[k0] = id;
        while let Some(k) = q.pop_front() {
            members.push(k);
            let (i, j) = ((k % w) as isize, (k / w) as isize);
            for dj in -1..=1 {
                for di in -1..=1 {
                    let (ii, jj) = (i + di, j + dj);
                    if ii < 0 || jj < 0 || ii >= w as isize || jj >= h as isize {
                        continue;
                    }
                    let kk = jj as usize * w + ii as usize;
                    if face[kk] && group[kk] == u32::MAX {
                        group[kk] = id;
                        q.push_back(kk);
                    }
                }
            }
        }
        groups.push(members);
    }
    let mut covered: Vec<Option<f32>> = vec![None; w * h];
    let mut impacts = Vec::new();
    let mut hidden = vec![false; w * h];
    let wpos =
        |k: usize| [hf.origin[0] + (r.x0 + k % w) as f32 * cell, hf.origin[1] + (r.z0 + k / w) as f32 * cell];
    for members in &groups {
        if members.len() < 3 {
            continue;
        }
        // The fall's direction: the sheet direction of its face (smoothed on the grid, ADR-078).
        let mut dm = [0.0f32; 2];
        for c in members.iter().filter_map(|&k| hits[k]) {
            dm = [dm[0] + c.dir[0], dm[1] + c.dir[1]];
        }
        let l = dm[0].hypot(dm[1]);
        if l < 1e-3 {
            continue;
        }
        let dm = [dm[0] / l, dm[1] / l];
        let tm = [-dm[1], dm[0]];
        // Bin the face across the fall; each bin's stream starts from its highest face sample.
        let us: Vec<f32> = members
            .iter()
            .map(|&k| {
                let p = wpos(k);
                p[0] * tm[0] + p[1] * tm[1]
            })
            .collect();
        let umin = us.iter().copied().fold(f32::MAX, f32::min);
        let umax = us.iter().copied().fold(f32::MIN, f32::max);
        let nb = ((umax - umin) / BIN).floor() as usize + 1;
        // Per bin: (top xz, level, dir, speed).
        let mut bins: Vec<Option<Top>> = vec![None; nb];
        for (m, &k) in members.iter().enumerate() {
            let Some(c) = hits[k] else { continue };
            let b = (((us[m] - umin) / BIN) as usize).min(nb - 1);
            if bins[b].is_none_or(|t| c.surface > t.1) {
                bins[b] = Some((wpos(k), c.surface, c.dir, c.speed));
            }
        }
        // Bridge single empty bins (the face's jagged grid edge).
        for b in 1..nb.saturating_sub(1) {
            if let (None, Some(p), Some(q)) = (bins[b], bins[b - 1], bins[b + 1]) {
                let mid = |a: [f32; 2], c: [f32; 2]| [(a[0] + c[0]) * 0.5, (a[1] + c[1]) * 0.5];
                bins[b] = Some((mid(p.0, q.0), (p.1 + q.1) * 0.5, mid(p.2, q.2), (p.3 + q.3) * 0.5));
            }
        }
        // Runs of consecutive bins are one body each.
        let mut b = 0;
        while b < nb {
            if bins[b].is_none() {
                b += 1;
                continue;
            }
            let mut run = Vec::new();
            while b < nb
                && let Some(v) = bins[b]
            {
                run.push(v);
                b += 1;
            }
            // Smooth the lip across the fall (positions and directions), then throw the streams.
            let mut lip: Vec<([f32; 3], [f32; 3], f32)> =
                run.iter().map(|&(p, _, d, s)| ([p[0], 0.0, p[1]], [d[0], 0.0, d[1]], s)).collect();
            smooth_run(&mut lip, |v| v.0, |v, p| v.0 = p);
            smooth_run(&mut lip, |v| v.1, |v, d| v.1 = d);
            let streams: Vec<Option<Stream>> = lip
                .iter()
                .map(|&(p, d, s)| {
                    let l = d[0].hypot(d[2]);
                    let dir = if l > 1e-3 { [d[0] / l, d[2] / l] } else { dm };
                    // Back up the flow off this face onto the river above it: the face's edge runs across the grid
                    // at any angle, so its top sample can lie part-way down (only this face: never up the fall
                    // above).
                    let on_face = |q: [f32; 2]| {
                        let i = ((q[0] - hf.origin[0]) / cell).round() as isize - r.x0 as isize;
                        let j = ((q[1] - hf.origin[1]) / cell).round() as isize - r.z0 as isize;
                        i >= 0 && j >= 0 && i < w as isize && j < h as isize && {
                            let k = j as usize * w + i as usize;
                            face[k] && group[k] == group[members[0]]
                        }
                    };
                    let mut q = [p[0], p[2]];
                    for _ in 0..60 {
                        if !on_face(q) {
                            break;
                        }
                        q = [q[0] - dir[0] * 0.05, q[1] - dir[1] * 0.05];
                    }
                    // The longest run-in that still starts on this river's water.
                    let wet_at = |p: [f32; 2]| {
                        let i = ((p[0] - hf.origin[0]) / cell).round() as isize - r.x0 as isize;
                        let j = ((p[1] - hf.origin[1]) / cell).round() as isize - r.z0 as isize;
                        i >= 0
                            && j >= 0
                            && i < w as isize
                            && j < h as isize
                            && wet[j as usize * w + i as usize]
                    };
                    let lip_here = level_at(hf, hits, r, q[0], q[1]);
                    RUN_IN.iter().find_map(|&run| {
                        let start = [q[0] - dir[0] * run, q[1] - dir[1] * run];
                        let ok = wet_at(start)
                            && level_at(hf, hits, r, start[0], start[1])
                                .zip(lip_here)
                                .is_some_and(|(l, k)| (l - k).abs() < 0.3);
                        if ok { throw(hf, hits, wet, r, start, dir, s.clamp(1.6, 3.0)) } else { None }
                    })
                })
                .collect();
            // Streams cut short (they ran off the water at the fall's ragged sides) take the path of the nearest
            // full stream, shifted to their own lip, so the body stays whole; very long ones (sliding on down the
            // river below) are cut back to the others' length.
            let lens: Vec<f32> = streams
                .iter()
                .map(|s| s.as_ref().map_or(0.0, |s| arc_lengths(&s.path)[s.path.len() - 1]))
                .collect();
            let mut sorted: Vec<f32> = lens.iter().copied().filter(|&l| l > 0.0).collect();
            sorted.sort_by(f32::total_cmp);
            let Some(&median) = sorted.get(sorted.len() / 2) else { continue };
            let full = |i: usize| streams[i].is_some() && lens[i] >= median * 0.5;
            let mut part: Vec<Stream> = Vec::new();
            for i in 0..streams.len() {
                let Some(st) = &streams[i] else { continue };
                let donor = (0..streams.len())
                    .filter(|&j| full(j))
                    .min_by_key(|&j| (j as isize - i as isize).unsigned_abs());
                let Some(src) = donor.and_then(|j| streams[j].as_ref()) else { continue };
                let dy = st.lip - src.lip;
                let cap = median * 1.3;
                let lens_src = arc_lengths(&src.path);
                let path: Vec<[f32; 4]> = src
                    .path
                    .iter()
                    .zip(&lens_src)
                    .take_while(|(_, l)| **l <= cap)
                    .map(|(p, _)| [p[0], p[1] + dy, p[2], p[3]])
                    .collect();
                let path = if full(i) {
                    let own = arc_lengths(&st.path);
                    st.path.iter().zip(&own).take_while(|(_, l)| **l <= cap).map(|(p, _)| *p).collect()
                } else {
                    path
                };
                if path.len() > 3 {
                    let dep = if full(i) { st.dep } else { src.dep };
                    part.push(Stream { path, foot: st.foot.min(src.foot + dy), dep, ..*st });
                }
            }
            // At least three streams (0.6 m): two made shards.
            if part.len() >= 3 {
                let pool = part.iter().map(|s| s.foot).fold(f32::MAX, f32::min);
                for &k in members {
                    covered[k] = Some(covered[k].map_or(pool, |p| p.min(pool)));
                }
                // Hide the river under the body around its lip (inner streams: the rounded sides sink into the
                // river and need it there).
                for st in &part[1..part.len() - 1] {
                    let lens = arc_lengths(&st.path);
                    let a_dep = along(&st.path, &lens, st.dep)[0];
                    let mut a = a_dep - 0.5;
                    while a <= a_dep + 0.5 {
                        let x = st.start[0] + st.dir[0] * a;
                        let z = st.start[1] + st.dir[1] * a;
                        let i = ((x - hf.origin[0]) / cell).round() as isize - r.x0 as isize;
                        let j = ((z - hf.origin[1]) / cell).round() as isize - r.z0 as isize;
                        if i >= 0 && j >= 0 && i < w as isize && j < h as isize {
                            hidden[j as usize * w + i as usize] = true;
                        }
                        a += cell * 0.5;
                    }
                }
                skin(&part, mesh, &mut impacts);
            }
        }
    }
    Falls { under: covered, impacts, hidden }
}

/// Skin a run of streams into one closed body: rings (front across, rounded side, back across, rounded side)
/// every `ROW` down the fall, joined ring to ring. Rings line up where the streams leave the river (each ring is
/// the same distance past every stream's lip: sampling each stream by its own fraction folded the lip into humps).
fn skin(streams: &[Stream], mesh: &mut WaterMesh, impacts: &mut Vec<[f32; 3]>) {
    let n = streams.len();
    let lens: Vec<Vec<f32>> = streams.iter().map(|s| arc_lengths(&s.path)).collect();
    let deps: Vec<f32> = streams.iter().zip(&lens).map(|(s, l)| s.dep.min(l[l.len() - 1])).collect();
    // Time is counted from each stream's departure (negative on the river): the shader builds the motion up toward
    // the lip from it.
    let t_dep: Vec<f32> =
        streams.iter().zip(&lens).zip(&deps).map(|((s, l), &d)| along(&s.path, l, d)[2]).collect();
    let pre = deps.iter().copied().fold(0.0, f32::max);
    let post = lens.iter().zip(&deps).map(|(l, d)| l[l.len() - 1] - d).fold(0.0, f32::max);
    let rows_pre = (pre / ROW).ceil() as usize;
    let rows = (rows_pre + (post / ROW).ceil() as usize).max(4);
    // Centres (smoothed across the fall per row), time, speed, half thickness.
    let mut c = vec![[0.0f32; 3]; n * (rows + 1)];
    let mut tsv = vec![[0.0f32; 3]; n * (rows + 1)];
    let mut fade = vec![0.0f32; n * (rows + 1)];
    // Edge streams are thinner (the body rounds off at its sides).
    let width = (n as f32 - 1.0) * BIN;
    for (b, s) in streams.iter().enumerate() {
        let from_end = (b as f32).min((n - 1 - b) as f32) * BIN;
        let taper = if width < 0.8 { 0.8 } else { 0.5 + 0.5 * (from_end / 0.6).min(1.0) };
        for row in 0..=rows {
            let target = deps[b] + (row as f32 - rows_pre as f32) * ROW;
            let [a, y, t, v] = along(&s.path, &lens[b], target);
            c[row * n + b] = [s.start[0] + s.dir[0] * a, y, s.start[1] + s.dir[1] * a];
            tsv[row * n + b] = [t - t_dep[b], v, half_thickness(s.v0, v, s.lip - s.foot) * taper];
            fade[row * n + b] = (target / FADE_IN).clamp(0.0, 1.0);
        }
    }
    for row in 0..=rows {
        smooth_run(&mut c[row * n..(row + 1) * n], |v| *v, |v, p| *v = p);
    }
    // Across-the-lip coordinate (m) along the first ring, plus a per-fall offset so falls differ.
    let seed = {
        let p = c[0];
        (gouache_math::rng::hash2((p[0] * 4.0) as i32, (p[2] * 4.0) as i32) >> 8) as f32 / 16_777_216.0 * 97.0
    };
    let mut across = vec![seed; n];
    for b in 1..n {
        let (p, q) = (c[b - 1], c[b]);
        across[b] = across[b - 1] + (q[0] - p[0]).hypot(q[2] - p[2]);
    }
    let ring = 2 * n + 2 * (CAP - 1);
    let base = mesh.positions.len() as u32;
    for row in 0..=rows {
        let at = |b: usize, rr: usize| c[rr.min(rows) * n + b];
        for side in 0..2 {
            // Front (outward) skin across the fall, then the back skin returning; each followed by a rounded side.
            let order: Vec<usize> = if side == 0 { (0..n).collect() } else { (0..n).rev().collect() };
            for &b in &order {
                let s = &streams[b];
                let dir3 = [s.dir[0], 0.0, s.dir[1]];
                let cc = at(b, row);
                let down = {
                    let (p, q) = (at(b, row.saturating_sub(1)), at(b, row + 1));
                    norm3([q[0] - p[0], q[1] - p[1], q[2] - p[2]])
                };
                let tan = if n > 1 {
                    let (p, q) = (at(b.saturating_sub(1), row), at((b + 1).min(n - 1), row));
                    norm3([q[0] - p[0], 0.0, q[2] - p[2]])
                } else {
                    [-s.dir[1], 0.0, s.dir[0]]
                };
                // Front normal: perpendicular to the path and the lip, facing up at the lip and out on the fall.
                let mut nf = norm3(cross(down, tan));
                if nf[1] + nf[0] * dir3[0] + nf[2] * dir3[2] < 0.0 {
                    nf = [-nf[0], -nf[1], -nf[2]];
                }
                let [t, v, hh] = tsv[row * n + b];
                let prog = ((s.lip - cc[1]) / (s.lip - s.foot)).clamp(0.0, 1.0);
                let emit = |mesh: &mut WaterMesh, nrm: [f32; 3], u: f32, wgt: f32| {
                    let p = [cc[0] + nrm[0] * hh, cc[1] + nrm[1] * hh, cc[2] + nrm[2] * hh];
                    let i = mesh.push(p, nrm, [s.dir[0], s.dir[1], v, fade[row * n + b]]) as usize;
                    mesh.extra[i] = [prog, KIND_FALL];
                    mesh.aux[i] = [u, t, hh, wgt];
                };
                let sign = if side == 0 { 1.0 } else { -1.0 };
                emit(mesh, nf.map(|x| x * sign), across[b], 1.0);
                // Rounded side after the last stream of this pass.
                if Some(&b) == order.last() {
                    let out = if side == 0 { tan } else { tan.map(|x| -x) };
                    for k in 1..CAP {
                        let th = k as f32 / CAP as f32 * std::f32::consts::PI;
                        let nrm = norm3([0, 1, 2].map(|i| nf[i] * sign * th.cos() + out[i] * th.sin()));
                        emit(mesh, nrm, across[b] + sign * hh * th.sin(), 0.6);
                    }
                }
            }
        }
    }
    for row in 0..rows {
        let r0 = base + (row * ring) as u32;
        let r1 = r0 + ring as u32;
        for k in 0..ring as u32 {
            let k1 = (k + 1) % ring as u32;
            mesh.indices.extend_from_slice(&[r0 + k, r1 + k, r1 + k1, r0 + k, r1 + k1, r0 + k1]);
        }
    }
    // Where the streams enter the pool (the last ring).
    for (b, s) in streams.iter().enumerate() {
        let e = c[rows * n + b];
        impacts.push([e[0], e[2], s.foot]);
    }
    splashes(streams, &c[rows * n..], mesh);
}

/// Splashes where a body meets its pool (ADR-084): per stream, three big blobs thrown up from the plunge (3-4 m/s,
/// clear of the foam clumps) and eight small drops thrown out low (2-3.5 m/s: further, and they
/// landed on the grass like confetti), launched around and in front of the entry point, up and away from
/// the fall at random angles, scaled by the drop. The vertex shader flies each one on its ballistic arc and starts it
/// again (own phase) when it lands. Every drop is a quad of four vertices at its launch point: normal = launch
/// velocity (m/s), flow = [corner x, corner y, radius, phase].
fn splashes(streams: &[Stream], ends: &[[f32; 3]], mesh: &mut WaterMesh) {
    let h01 = |a: u32, b: u32| {
        (gouache_math::rng::hash_u32(a ^ b.wrapping_mul(0x9e37_79b9)) >> 8) as f32 / 16_777_216.0
    };
    for (b, (s, e)) in streams.iter().zip(ends).enumerate() {
        let drop = (s.lip - s.foot).max(0.0);
        let scale = (drop / 4.0).clamp(0.4, 1.2).sqrt();
        let seed = gouache_math::rng::hash2((e[0] * 8.0) as i32, (e[2] * 8.0) as i32) ^ b as u32;
        let t = [-s.dir[1], s.dir[0]];
        for k in 0..11u32 {
            let j = |m: u32| h01(seed, k * 8 + m);
            let big = k < 3;
            let (u, a) = ((j(1) - 0.5) * 0.4, -0.1 + j(2) * 0.5);
            let p = [e[0] + t[0] * u + s.dir[0] * a, s.foot + 0.03, e[2] + t[1] * u + s.dir[1] * a];
            // Launch: mostly away from the fall, spread ±70° around it, steeper for the big blobs.
            let ang = (j(3) - 0.5) * 1.8;
            let (ca, sa) = (ang.cos(), ang.sin());
            let hd = [s.dir[0] * ca - s.dir[1] * sa, s.dir[0] * sa + s.dir[1] * ca];
            let speed = if big { 3.0 + j(4) } else { 2.0 + 1.5 * j(4) } * scale;
            let elev: f32 = if big { 1.05 + 0.35 * j(5) } else { 0.55 + 0.5 * j(5) };
            let v = [hd[0] * speed * elev.cos(), speed * elev.sin(), hd[1] * speed * elev.cos()];
            let radius = if big { 0.04 + 0.04 * j(6) } else { 0.015 + 0.02 * j(6) } * scale;
            let phase = j(7);
            let base = mesh.positions.len() as u32;
            for corner in [[-1.0f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
                let i = mesh.push(p, v, [corner[0], corner[1], radius, phase]) as usize;
                mesh.extra[i] = [0.0, KIND_SPLASH];
            }
            mesh.overlay.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::water_body::{WaterBody, bodies_mesh};

    /// A stream over a 3 m cliff at x = 0 (plateau falling 5 % toward +x).
    fn fall() -> (Heightfield, WaterMesh) {
        let mut hf = Heightfield::flat(161, 0.25, [-20.0, -20.0]);
        let n = hf.n;
        for z in 0..n {
            for x in 0..n {
                let wx = hf.origin[0] + x as f32 * hf.cell;
                hf.h[z * n + x] = -0.05 * wx - if wx > 0.0 { 3.0 } else { 0.0 };
            }
        }
        let mut b = WaterBody::layout(&hf, &[[-15.0, 0.0], [15.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        hf.carve_body(&b);
        b.build_lookup(&hf);
        hf.features.bodies.push(b);
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, &hf.features.bodies, &mut m);
        (hf, m)
    }

    #[test]
    fn a_cliff_makes_one_closed_body_that_arcs_out_and_the_surface_no_longer_climbs() {
        let (_, m) = fall();
        let body: Vec<usize> = (0..m.positions.len()).filter(|&i| m.extra[i][1] == KIND_FALL).collect();
        assert!(!body.is_empty(), "a fall body");
        // Closed across: every edge inside the body is shared by two triangles; only the first and last rings
        // (under the river surface, under the pool) are open.
        let mut edges = std::collections::BTreeMap::new();
        for t in m.indices.chunks(3).filter(|t| m.extra[t[0] as usize][1] == KIND_FALL) {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
            }
        }
        // Rings: the first body triangle joins vertex k of one ring to vertex k of the next.
        let lo = body[0] as u32;
        let first = m.indices.chunks(3).find(|t| m.extra[t[0] as usize][1] == KIND_FALL).unwrap();
        let ring_len = first[1] - first[0];
        let rings = body.len() as u32 / ring_len;
        assert!(ring_len >= 2 * 3 + 2 * (CAP as u32 - 1) && body.len() as u32 == rings * ring_len);
        let ring_of = |v: u32| (v - lo) / ring_len;
        for ((a, b), c) in &edges {
            if *c != 2 {
                assert_eq!(*c, 1);
                assert!(
                    [0, rings - 1].contains(&ring_of(*a)) && ring_of(*a) == ring_of(*b),
                    "open edge {a}-{b} inside the body"
                );
            }
        }
        // It leaves the cliff in a curve: halfway down the centre is out past the edge, further at the foot.
        let out_at = |p0: f32, p1: f32| {
            let xs: Vec<f32> = body
                .iter()
                .filter(|&&i| (p0..p1).contains(&m.extra[i][0]))
                .map(|&i| m.positions[i][0])
                .collect();
            xs.iter().sum::<f32>() / xs.len().max(1) as f32
        };
        let (mid, foot) = (out_at(0.4, 0.6), out_at(0.85, 1.01));
        assert!(mid > 0.2 && foot > mid, "arc: mid {mid}, foot {foot}");
        // It has thickness: front and back skins are apart.
        assert!(body.iter().any(|&i| m.aux[i][2] > 0.1), "half thickness");
        // The surface no longer hangs a sheet down the cliff: no surface triangle spans more than 1 m of height.
        for t in m.indices.chunks(3).filter(|t| m.extra[t[0] as usize][1] == 0.0) {
            let ys = t.iter().map(|&v| m.positions[v as usize][1]);
            let (a, b) = ys.fold((f32::MAX, f32::MIN), |(a, b), y| (a.min(y), b.max(y)));
            assert!(b - a < 1.0, "surface triangle spans {a}..{b}");
        }
    }

    #[test]
    fn a_tall_sloping_face_is_one_body_to_its_foot() {
        // A 30 m mound whose face slopes 3:1 (spans 10 m horizontally): the pool was looked for only 10 m ahead and
        // a sliding stream stopped under the face's own water, so the fall broke in two (ADR-087).
        let mut hf = Heightfield::flat(241, 0.25, [-30.0, -30.0]);
        let n = hf.n;
        for z in 0..n {
            for x in 0..n {
                let wx = hf.origin[0] + x as f32 * hf.cell;
                hf.h[z * n + x] = (30.0 - 3.0 * wx.max(0.0)).max(0.0) - 0.02 * wx;
            }
        }
        let mut b = WaterBody::layout(&hf, &[[-15.0, 0.0], [25.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        hf.carve_body(&b);
        b.build_lookup(&hf);
        hf.features.bodies.push(b);
        let mut m = WaterMesh::default();
        bodies_mesh(&hf, &hf.features.bodies, &mut m);
        let ys: Vec<f32> = (0..m.positions.len())
            .filter(|&i| m.extra[i][1] == KIND_FALL)
            .map(|i| m.positions[i][1])
            .collect();
        let (lo, hi) = ys.iter().fold((f32::MAX, f32::MIN), |(a, b), &y| (a.min(y), b.max(y)));
        assert!(hi > 28.0 && lo < 3.0, "one body from the lip to the foot: {lo}..{hi}");
        // Only one body: its rings are contiguous in height (no gap of more than 2 m between successive vertices).
        let mut sorted = ys.clone();
        sorted.sort_by(f32::total_cmp);
        let gap = sorted.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max);
        assert!(gap < 2.0, "a gap of {gap} m in the fall");
    }

    #[test]
    fn a_stroke_stopped_at_the_edge_falls_to_the_bottom() {
        // A 10 m mound with a 3:1 face (and a sheer cliff): strokes ending at the lip or part way down reach the
        // foot and a pool forms there; drawn uphill too (ADR-088).
        for (slope, path) in [
            (3.0f32, vec![[-15.0f32, 0.0f32], [0.0, 0.0]]),
            (3.0, vec![[-15.0, 0.0], [1.0, 0.0]]),
            (3.0, vec![[0.0, 0.0], [-15.0, 0.0]]),
            (30.0, vec![[-15.0, 0.0], [-0.5, 0.0]]),
        ] {
            let mut hf = Heightfield::flat(241, 0.25, [-30.0, -30.0]);
            let n = hf.n;
            for z in 0..n {
                for x in 0..n {
                    let wx = hf.origin[0] + x as f32 * hf.cell;
                    hf.h[z * n + x] = (10.0 - slope * wx.max(0.0)).max(0.0) - 0.02 * wx;
                }
            }
            let mut b = WaterBody::layout(&hf, &path, 2.0, 0.8, 0.3).unwrap();
            let far = b.points.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
            assert!(far > 10.0 / slope + 2.0, "slope {slope} {path:?}: course ends at x = {far}");
            hf.carve_body(&b);
            b.build_lookup(&hf);
            hf.features.bodies.push(b);
            let mut m = WaterMesh::default();
            bodies_mesh(&hf, &hf.features.bodies, &mut m);
            let lo = (0..m.positions.len())
                .filter(|&i| m.extra[i][1] == KIND_FALL)
                .map(|i| m.positions[i][1])
                .fold(f32::MAX, f32::min);
            assert!(lo < 0.5, "slope {slope} {path:?}: the fall ends at {lo} m");
        }
        // A stroke ending on gentle ground is not extended.
        let flat = Heightfield::flat(161, 0.25, [-20.0, -20.0]);
        let b = WaterBody::layout(&flat, &[[-10.0, 0.0], [5.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        assert!(b.points.iter().all(|p| p[0] <= 5.01));
    }

    #[test]
    fn fall_bodies_are_deterministic() {
        assert_eq!(fall().1, fall().1);
    }
}
