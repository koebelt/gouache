//! Rivers and waterfalls (G5, ADR-060). A river stroke is intent: the path the user dragged. Everything else is
//! derived from the ground under it, by rule:
//! - water runs downhill: the path is flipped when it was dragged uphill;
//! - the surface along the path is a running minimum of the ground (minus a freeboard), so it never rises; where the
//!   ground falls away (a terrace riser, a cliff) the surface drops with it — that drop is the waterfall;
//! - a channel is carved under the surface (only lowering), with banks gentle at the rim (`brush::pond_bank`) and a
//!   plunge pool, wider and deeper, at the foot of every fall;
//! - the surface mesh is a ribbon along the path carrying flow (direction, speed from the slope) and foam (on falls,
//!   decaying downstream). The ground's depth cuts its edges at the banks, as with ponds.
//!
//! Deterministic: plain float ops over the path in order and a dense per-rectangle nearest-segment map.

use crate::brush::{DirtyRect, pond_bank, resample_path};
use crate::terrain::Heightfield;
use crate::water::WaterMesh;

/// Spacing of the river's centreline samples (m).
pub const RIVER_STEP: f32 = 0.5;
/// Largest drop between two samples that is smoothed into a slope rather than kept as a fall (m).
const FALL_STEP: f32 = 0.25;
/// Steepest smoothed slope (drop per metre): beyond it the water is rapids, then falls.
const RAPID_SLOPE: f32 = 0.08;
/// Surface below the ground along the centreline (× channel depth): banks stand above the water.
const FREEBOARD: f32 = 0.35;
/// Water half-width as a fraction of the carve radius (where the bank profile crosses the surface, ≈ 0.64 for the
/// default core; used by the terrain masks).
pub const WATER_FRACTION: f32 = 0.64;
/// Segments per acceleration chunk (nearest-point queries skip whole chunks by their box).
const CHUNK: usize = 16;

/// A river derived from a river stroke: its centreline in flow order with the water surface height.
#[derive(Clone, Debug, PartialEq)]
pub struct RiverIntent {
    /// Centreline samples (x, surface y, z), `RIVER_STEP` apart, upstream first.
    pub points: Vec<[f32; 3]>,
    /// Carve radius of the channel (m) at each point (wider in plunge pools).
    pub radius: Vec<f32>,
    /// Channel bed below the surface (m) at each point (deeper in plunge pools).
    pub depth: Vec<f32>,
    /// Flat core of the bank profile (× radius).
    pub hardness: f32,
    /// xz boxes [x0, z0, x1, z1] of each run of `CHUNK` segments, grown by the radius.
    chunks: Vec<[f32; 4]>,
}

/// Nearest point of a river to a query.
#[derive(Clone, Copy, Debug)]
pub struct RiverHit {
    /// Horizontal distance to the centreline (m).
    pub dist: f32,
    /// Surface height there (m).
    pub surface: f32,
    /// Carve radius there (m).
    pub radius: f32,
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// (distance, t along the segment) from `p` to segment a→b in xz.
fn seg_dist(p: [f32; 2], a: [f32; 3], b: [f32; 3]) -> (f32, f32) {
    let (abx, abz) = (b[0] - a[0], b[2] - a[2]);
    let (apx, apz) = (p[0] - a[0], p[1] - a[2]);
    let len2 = abx * abx + abz * abz;
    let t = if len2 > 0.0 { ((apx * abx + apz * abz) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dz) = (apx - abx * t, apz - abz * t);
    ((dx * dx + dz * dz).sqrt(), t)
}

impl RiverIntent {
    /// Lay a river along `path` (world xz, as dragged) over the current ground: flow direction, surface profile,
    /// plunge pools. `radius` is the channel's carve radius, `depth` its bed below the surface. `None` for a path
    /// shorter than two samples.
    pub fn layout(
        hf: &Heightfield,
        path: &[[f32; 2]],
        radius: f32,
        depth: f32,
        hardness: f32,
    ) -> Option<Self> {
        let first = *path.first()?;
        let mut pts = vec![first];
        pts.extend(resample_path(path, RIVER_STEP, 0.0).0);
        if pts.len() < 2 {
            return None;
        }
        // Ground along the path: the lowest of the centre and both sides at half the radius (a river along a
        // hillside sits below its lower bank).
        let ground = |p: [f32; 2], dir: [f32; 2]| {
            let (px, pz) = (-dir[1] * radius * 0.5, dir[0] * radius * 0.5);
            hf.sample(p[0], p[1]).min(hf.sample(p[0] + px, p[1] + pz)).min(hf.sample(p[0] - px, p[1] - pz))
        };
        let dir_at = |pts: &[[f32; 2]], i: usize| {
            let a = pts[i.saturating_sub(1)];
            let b = pts[(i + 1).min(pts.len() - 1)];
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let l = (dx * dx + dz * dz).sqrt().max(1e-6);
            [dx / l, dz / l]
        };
        let mut g: Vec<f32> = (0..pts.len()).map(|i| ground(pts[i], dir_at(&pts, i))).collect();
        // Water runs downhill: dragged uphill, the river flows back toward where the drag started.
        if g[g.len() - 1] > g[0] {
            pts.reverse();
            g.reverse();
        }
        let free = FREEBOARD * depth;
        let mut s = Vec::with_capacity(pts.len());
        let mut run = f32::INFINITY;
        for &gi in &g {
            run = run.min(gi - free);
            s.push(run);
        }
        // The running minimum is a staircase of tiny steps on bumpy ground (each would foam like a fall): a backward
        // pass spreads every small step upstream into a slope of at most RAPID_SLOPE. Real falls (a drop of more than
        // FALL_STEP in one sample) stay crisp. Only ever lowers, so the profile stays monotone and under the ground.
        for i in (0..s.len() - 1).rev() {
            if s[i] - s[i + 1] <= FALL_STEP {
                s[i] = s[i].min(s[i + 1] + RAPID_SLOPE * RIVER_STEP);
            }
        }
        // Plunge pools: how far the surface fell over the last ~2 m.
        let back = (2.0 / RIVER_STEP).ceil() as usize;
        let mut rad = Vec::with_capacity(s.len());
        let mut dep = Vec::with_capacity(s.len());
        for i in 0..s.len() {
            let drop = s[i.saturating_sub(back)] - s[i];
            let pool = smoothstep(0.6, 2.0, drop);
            rad.push(radius * (1.0 + 0.35 * pool));
            dep.push(depth * (1.0 + 0.6 * pool));
        }
        let points = pts.iter().zip(&s).map(|(p, &y)| [p[0], y, p[1]]).collect();
        Some(Self::new(points, rad, dep, hardness))
    }

    /// A river from its centreline and per-point radius/depth (builds the query chunks).
    pub fn new(points: Vec<[f32; 3]>, radius: Vec<f32>, depth: Vec<f32>, hardness: f32) -> Self {
        let mut chunks = Vec::new();
        let segs = points.len().saturating_sub(1);
        let mut c = 0;
        while c < segs {
            let end = (c + CHUNK).min(segs);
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
            c = end;
        }
        Self { points, radius, depth, hardness, chunks }
    }

    /// The nearest centreline point to (x, z) within `reach` m beyond the channel radius, or `None`.
    pub fn nearest(&self, x: f32, z: f32, reach: f32) -> Option<RiverHit> {
        let segs = self.points.len().saturating_sub(1);
        let mut best: Option<(f32, usize, f32)> = None;
        for (k, b) in self.chunks.iter().enumerate() {
            if x < b[0] - reach || x > b[2] + reach || z < b[1] - reach || z > b[3] + reach {
                continue;
            }
            for i in k * CHUNK..((k + 1) * CHUNK).min(segs) {
                let (d, t) = seg_dist([x, z], self.points[i], self.points[i + 1]);
                if best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, i, t));
                }
            }
        }
        let (dist, i, t) = best?;
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let radius = lerp(self.radius[i], self.radius[i + 1]);
        if dist > radius + reach {
            return None;
        }
        Some(RiverHit { dist, surface: lerp(self.points[i][1], self.points[i + 1][1]), radius })
    }
}

impl Heightfield {
    /// Carve `river`'s channel (only lowers): at lateral distance d from the centreline the ground is pulled toward
    /// the bed by the bank profile. Returns the touched rectangle.
    pub fn carve_river(&mut self, river: &RiverIntent) -> Option<DirtyRect> {
        let p = &river.points;
        if p.len() < 2 {
            return None;
        }
        let rmax = river.radius.iter().copied().fold(0.0, f32::max);
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for q in p {
            lo = [lo[0].min(q[0]), lo[1].min(q[2])];
            hi = [hi[0].max(q[0]), hi[1].max(q[2])];
        }
        let n = self.n;
        let max = (n - 1) as f32;
        let g = |v: f32, o: f32| ((v - o) / self.cell).clamp(0.0, max);
        let x0 = g(lo[0] - rmax, self.origin[0]).floor() as usize;
        let z0 = g(lo[1] - rmax, self.origin[1]).floor() as usize;
        let x1 = g(hi[0] + rmax, self.origin[0]).ceil() as usize;
        let z1 = g(hi[1] + rmax, self.origin[1]).ceil() as usize;
        if x1 <= x0 || z1 <= z0 {
            return None;
        }
        let (w, h) = (x1 - x0 + 1, z1 - z0 + 1);
        // Nearest segment per sample, rasterised segment by segment over its own box (cheap for long rivers).
        let mut best: Vec<(f32, u32, f32)> = vec![(f32::MAX, 0, 0.0); w * h];
        for i in 0..p.len() - 1 {
            let r = river.radius[i].max(river.radius[i + 1]);
            let bx0 = g(p[i][0].min(p[i + 1][0]) - r, self.origin[0]).floor() as usize;
            let bz0 = g(p[i][2].min(p[i + 1][2]) - r, self.origin[1]).floor() as usize;
            let bx1 = g(p[i][0].max(p[i + 1][0]) + r, self.origin[0]).ceil() as usize;
            let bz1 = g(p[i][2].max(p[i + 1][2]) + r, self.origin[1]).ceil() as usize;
            for z in bz0.max(z0)..=bz1.min(z1) {
                for x in bx0.max(x0)..=bx1.min(x1) {
                    let wx = self.origin[0] + x as f32 * self.cell;
                    let wz = self.origin[1] + z as f32 * self.cell;
                    let (d, t) = seg_dist([wx, wz], p[i], p[i + 1]);
                    let b = &mut best[(z - z0) * w + (x - x0)];
                    if d < b.0 {
                        *b = (d, i as u32, t);
                    }
                }
            }
        }
        let mut touched = false;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let (d, i, t) = best[(z - z0) * w + (x - x0)];
                if d == f32::MAX {
                    continue;
                }
                let i = i as usize;
                let lerp = |a: f32, b: f32| a + (b - a) * t;
                let r = lerp(river.radius[i], river.radius[i + 1]);
                if d >= r {
                    continue;
                }
                let bed = lerp(p[i][1], p[i + 1][1]) - lerp(river.depth[i], river.depth[i + 1]);
                let f = pond_bank(d, r, river.hardness);
                let k = z * n + x;
                let cur = self.h[k];
                let target = bed + (cur - bed) * (1.0 - f);
                if target < cur {
                    self.h[k] = target;
                    touched = true;
                }
            }
        }
        touched.then_some(DirtyRect { x0, z0, x1, z1 })
    }
}

/// Append `river`'s surface ribbon to `mesh`: `ACROSS` vertices per centreline sample (plus a cap row past each
/// end, hidden by the channel's rounded ends), flow and foam per vertex.
pub fn river_mesh(river: &RiverIntent, mesh: &mut WaterMesh) {
    const ACROSS: usize = 9;
    let p = &river.points;
    let m = p.len();
    if m < 2 {
        return;
    }
    let dir = |i: usize| {
        let a = p[i.saturating_sub(1)];
        let b = p[(i + 1).min(m - 1)];
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        let l = (dx * dx + dz * dz).sqrt().max(1e-6);
        [dx / l, dz / l]
    };
    // Slope (drop per metre) and its falls / rapids.
    let slope: Vec<f32> = (0..m)
        .map(|i| {
            let (a, b) = (i.saturating_sub(1), (i + 1).min(m - 1));
            (p[a][1] - p[b][1]) / (RIVER_STEP * (b - a).max(1) as f32)
        })
        .collect();
    let fall: Vec<f32> = slope.iter().map(|&s| smoothstep(0.35, 1.2, s)).collect();
    // Foam: on falls, decaying downstream over ~1.5 channel radii; a little on rapids.
    let mut foam = vec![0.0f32; m];
    let mut carry = 0.0f32;
    for i in 0..m {
        carry *= (-RIVER_STEP / (1.5 * river.radius[i]).max(0.5)).exp();
        carry = carry.max(fall[i]);
        foam[i] = carry.max(smoothstep(0.06, 0.25, slope[i]) * 0.5);
    }
    // Rows: a cap before the first sample, the samples, a cap after the last.
    let mut rows: Vec<([f32; 3], [f32; 2], usize)> = Vec::with_capacity(m + 2);
    let d0 = dir(0);
    let cap0 = river.radius[0];
    rows.push(([p[0][0] - d0[0] * cap0, p[0][1], p[0][2] - d0[1] * cap0], d0, 0));
    for (i, q) in p.iter().enumerate() {
        rows.push((*q, dir(i), i));
    }
    let dl = dir(m - 1);
    let capl = river.radius[m - 1];
    rows.push(([p[m - 1][0] + dl[0] * capl, p[m - 1][1], p[m - 1][2] + dl[1] * capl], dl, m - 1));
    let pos = |r: &([f32; 3], [f32; 2], usize), k: usize| {
        let o = (k as f32 / (ACROSS - 1) as f32 * 2.0 - 1.0) * river.radius[r.2] * 0.95;
        [r.0[0] - r.1[1] * o, r.0[1], r.0[2] + r.1[0] * o]
    };
    let base = mesh.positions.len() as u32;
    for (ri, r) in rows.iter().enumerate() {
        let i = r.2;
        let speed = (0.4 + 5.0 * slope[i].clamp(0.0, 0.7)).min(4.0);
        for k in 0..ACROSS {
            // Normal from the neighbouring rows and columns (falls tilt toward downstream).
            let up = pos(&rows[ri.saturating_sub(1)], k);
            let dn = pos(&rows[(ri + 1).min(rows.len() - 1)], k);
            let lf = pos(r, k.saturating_sub(1));
            let rt = pos(r, (k + 1).min(ACROSS - 1));
            let a = [dn[0] - up[0], dn[1] - up[1], dn[2] - up[2]];
            let b = [rt[0] - lf[0], rt[1] - lf[1], rt[2] - lf[2]];
            let mut nrm = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            if nrm[1] < 0.0 {
                nrm = [-nrm[0], -nrm[1], -nrm[2]];
            }
            let l = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2]).sqrt().max(1e-6);
            let nrm = [nrm[0] / l, nrm[1] / l, nrm[2] / l];
            mesh.push(pos(r, k), nrm, [r.1[0] * speed, r.1[1] * speed, speed, foam[i]]);
        }
    }
    let a = ACROSS as u32;
    for ri in 0..rows.len() as u32 - 1 {
        for k in 0..a - 1 {
            let v = base + ri * a + k;
            // Two-sided draw: winding does not matter.
            mesh.indices.extend_from_slice(&[v, v + a, v + a + 1, v, v + a + 1, v + 1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slope_field() -> Heightfield {
        // Ground falling toward +x at 5 %, with a 3 m cliff at x = 0.
        let mut hf = Heightfield::flat(161, 0.25, [-20.0, -20.0]);
        let n = hf.n;
        for z in 0..n {
            for x in 0..n {
                let wx = hf.origin[0] + x as f32 * hf.cell;
                hf.h[z * n + x] = -0.05 * wx - if wx > 0.0 { 3.0 } else { 0.0 };
            }
        }
        hf
    }

    #[test]
    fn rivers_run_downhill_and_never_rise() {
        let hf = slope_field();
        // Dragged uphill (from +x to −x): flipped to flow toward +x.
        let r = RiverIntent::layout(&hf, &[[15.0, 0.0], [-15.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        assert!(r.points[0][0] < r.points[r.points.len() - 1][0], "flows downhill");
        assert!(r.points.windows(2).all(|w| w[1][1] <= w[0][1]), "surface never rises");
        // The cliff is a fall: ~3 m of drop within a metre or two, and a deeper, wider pool below it.
        let at = |x: f32| r.points.iter().position(|p| p[0] >= x).unwrap();
        assert!(r.points[at(-1.0)][1] - r.points[at(1.0)][1] > 2.5);
        assert!(r.depth[at(1.5)] > 0.9 && r.radius[at(1.5)] > 2.3, "plunge pool");
    }

    #[test]
    fn carving_only_lowers_and_puts_the_bed_under_the_surface() {
        let mut hf = slope_field();
        let before = hf.h.clone();
        let r = RiverIntent::layout(&hf, &[[-15.0, 0.0], [15.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        hf.carve_river(&r).unwrap();
        assert!(hf.h.iter().zip(&before).all(|(a, b)| a <= b));
        let hit = r.nearest(-8.0, 0.0, 0.0).unwrap();
        assert!(hf.sample(-8.0, 0.0) < hit.surface - 0.5, "bed below the water");
        assert!(r.nearest(-8.0, 9.0, 0.5).is_none(), "far from the river");
        // Deterministic.
        let mut hf2 = slope_field();
        hf2.carve_river(
            &RiverIntent::layout(&hf2.clone(), &[[-15.0, 0.0], [15.0, 0.0]], 2.0, 0.8, 0.3).unwrap(),
        );
        assert_eq!(hf.h, hf2.h);
    }

    #[test]
    fn the_ribbon_foams_below_falls() {
        let hf = slope_field();
        let r = RiverIntent::layout(&hf, &[[-15.0, 0.0], [15.0, 0.0]], 2.0, 0.8, 0.3).unwrap();
        let mut m = WaterMesh::default();
        river_mesh(&r, &mut m);
        assert!(!m.is_empty());
        let foam_near = |x: f32| {
            m.positions
                .iter()
                .zip(&m.flow)
                .filter(|(p, _)| (p[0] - x).abs() < 0.3)
                .map(|(_, f)| f[3])
                .fold(0.0, f32::max)
        };
        assert!(foam_near(0.5) > 0.8, "fall");
        assert!(foam_near(-10.0) < 0.6, "calm upstream");
        assert!(m.normals.iter().all(|n| n[1] > 0.0));
    }
}
