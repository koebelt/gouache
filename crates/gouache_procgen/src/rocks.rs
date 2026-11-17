//! Rock mask (G2, docs/STUDY/CLEANROOM/ROCKS_ON_SLOPES.md §3, adapted): where the terrain breaks into stone slabs.
//!
//! Channels: **slope** (soft threshold on the height gradient), **cliff** (written by raise/terrace dabs that carry a
//! `rockiness`, kept on the heightfield so stroke replay reproduces it), fBm **breakup**, **paths** (always win: no
//! rock) and a **shore** band around water. This CPU function is the single source of truth: the renderer uploads its
//! samples (ADR-015), so rendered rocks and `is_rock` placement queries agree exactly.

use serde::{Deserialize, Serialize};

use crate::Heightfield;
use crate::noise::fbm2;

/// Rock mask parameters (scene intent: placement queries depend on them, so they live with the terrain, not the look).
/// Ranges follow the guide (§8.7): moderate-to-steep slope thresholds, metre-scale breakup, a metre or two of shore.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RockSpec {
    /// Rocks enabled for this terrain.
    pub enabled: bool,
    /// Gradient magnitude (rise/run) where rock starts (≈ 0.45 → 24°).
    pub slope_start: f32,
    /// Gradient magnitude where rock is full (≈ 1.0 → 45°).
    pub slope_full: f32,
    /// Breakup noise frequency (1/m).
    pub noise_freq: f32,
    /// Breakup noise amplitude (mask units).
    pub noise_amount: f32,
    /// Shore band width around water (m).
    pub shore_width: f32,
    /// Rock amount in the shore band.
    pub shore_amount: f32,
    /// Mask amount above which a point counts as rock for placement queries.
    pub query_threshold: f32,
    /// Voronoi cell size of the rock layer (m, "a few metres").
    pub cell_size: f32,
    /// Border-ring width as a fraction of the cell (small share).
    pub ring_fraction: f32,
    /// Layer seed (combined with the tile id).
    pub seed: u32,
    /// Fraction of cells kept where rock is full (the rest stay grass between slabs).
    pub coverage: f32,
    /// Side of the square rock layer around the terrain centre (m): the glade, not the whole backdrop.
    pub extent: f32,
}

impl Default for RockSpec {
    fn default() -> Self {
        Self {
            enabled: true,
            slope_start: 0.45,
            slope_full: 1.0,
            noise_freq: 0.12,
            noise_amount: 0.35,
            shore_width: 3.0,
            shore_amount: 1.0,
            query_threshold: 0.3,
            cell_size: 1.8,
            ring_fraction: 0.2,
            seed: 1,
            coverage: 0.85,
            extent: 90.0,
        }
    }
}

/// A path (intent): a polyline with a width. Paths always cut rock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathIntent {
    /// Centre line (world x, z).
    pub points: Vec<[f32; 2]>,
    /// Full width (m).
    pub width: f32,
}

/// A body of water (intent, minimal until G5): a disc with a surface level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaterIntent {
    /// Centre (world x, z).
    pub center: [f32; 2],
    /// Radius (m).
    pub radius: f32,
    /// Water surface height (m).
    pub level: f32,
}

/// Scene features the terrain masks depend on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TerrainFeatures {
    /// Paths.
    #[serde(default)]
    pub paths: Vec<PathIntent>,
    /// Water bodies.
    #[serde(default)]
    pub water: Vec<WaterIntent>,
}

/// Mask values at one point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RockSample {
    /// Rock amount 0..1 (slope/cliff + breakup + shore, already zeroed under paths).
    pub amount: f32,
    /// Path coverage 0..1.
    pub path: f32,
    /// Shore band 0..1 (rocky banks sit slightly lower).
    pub shore: f32,
    /// Inside water 0..1.
    pub water: f32,
}

fn dist_to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (abx, abz) = (b[0] - a[0], b[1] - a[1]);
    let (apx, apz) = (p[0] - a[0], p[1] - a[1]);
    let len2 = abx * abx + abz * abz;
    let t = if len2 > 0.0 { ((apx * abx + apz * abz) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dz) = (apx - abx * t, apz - abz * t);
    (dx * dx + dz * dz).sqrt()
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl TerrainFeatures {
    /// Path coverage at (x, z): 1 on the path, soft half-metre edge.
    pub fn path_at(&self, x: f32, z: f32) -> f32 {
        let mut m: f32 = 0.0;
        for p in &self.paths {
            let half = p.width * 0.5;
            let d = match p.points.as_slice() {
                [] => continue,
                [a] => dist_to_segment([x, z], *a, *a),
                pts => pts.windows(2).map(|w| dist_to_segment([x, z], w[0], w[1])).fold(f32::MAX, f32::min),
            };
            m = m.max(1.0 - smooth(half - 0.25, half + 0.5, d));
        }
        m
    }

    /// (inside water, shore band) at (x, z) for ground height `h`.
    pub fn water_at(&self, x: f32, z: f32, h: f32, shore_width: f32) -> (f32, f32) {
        let (mut inside, mut shore): (f32, f32) = (0.0, 0.0);
        for w in &self.water {
            let d = ((x - w.center[0]).powi(2) + (z - w.center[1]).powi(2)).sqrt() - w.radius;
            inside = inside.max(1.0 - smooth(-0.3, 0.3, d));
            // Shore: a band just outside the edge, only where the bank is near the water level (not hilltops).
            let near_level = 1.0 - smooth(0.5, 2.0, h - w.level);
            // Outward from the edge (the inside is water), full strength at the waterline.
            shore = shore.max((1.0 - smooth(0.0, shore_width, d.max(0.0))) * near_level);
        }
        (inside, shore)
    }
}

impl Heightfield {
    /// Height gradient magnitude (rise/run) at world (x, z), central differences over one cell.
    pub fn gradient_at(&self, x: f32, z: f32) -> f32 {
        let e = self.cell;
        let dx = (self.sample(x + e, z) - self.sample(x - e, z)) / (2.0 * e);
        let dz = (self.sample(x, z + e) - self.sample(x, z - e)) / (2.0 * e);
        (dx * dx + dz * dz).sqrt()
    }

    /// Cliff channel (bilinear) at world (x, z).
    pub fn cliff_at(&self, x: f32, z: f32) -> f32 {
        if self.cliff.is_empty() {
            return 0.0;
        }
        let gx = ((x - self.origin[0]) / self.cell).clamp(0.0, (self.n - 1) as f32);
        let gz = ((z - self.origin[1]) / self.cell).clamp(0.0, (self.n - 1) as f32);
        let (x0, z0) = (gx.floor() as usize, gz.floor() as usize);
        let (x1, z1) = ((x0 + 1).min(self.n - 1), (z0 + 1).min(self.n - 1));
        let (tx, tz) = (gx - x0 as f32, gz - z0 as f32);
        let c = |x: usize, z: usize| self.cliff[z * self.n + x];
        let a = c(x0, z0) + (c(x1, z0) - c(x0, z0)) * tx;
        let b = c(x0, z1) + (c(x1, z1) - c(x0, z1)) * tx;
        a + (b - a) * tz
    }

    /// The rock mask at world (x, z) (MASTER source of truth for rendering and placement).
    pub fn rock_at(&self, spec: &RockSpec, x: f32, z: f32) -> RockSample {
        let path = self.features.path_at(x, z);
        let h = self.sample(x, z);
        let (water, shore) = self.features.water_at(x, z, h, spec.shore_width);
        if !spec.enabled {
            return RockSample { amount: 0.0, path, shore: 0.0, water };
        }
        let slope = smooth(spec.slope_start, spec.slope_full, self.gradient_at(x, z));
        let base = slope.max(self.cliff_at(x, z)).max(shore * spec.shore_amount);
        // Breakup: noise only modulates existing rock, so flat ground stays exactly zero.
        let n = fbm2(x * spec.noise_freq, z * spec.noise_freq, spec.seed ^ 0x0c0c, 3, 2.0, 0.5);
        let gate = smooth(0.02, 0.15, base);
        let amount = ((base + n * spec.noise_amount) * gate).clamp(0.0, 1.0) * (1.0 - path) * (1.0 - water);
        RockSample { amount, path, shore: shore * (1.0 - path), water }
    }

    /// Whether (x, z) is rock for placement rules (trees, plants, pebbles, gardens).
    pub fn is_rock(&self, spec: &RockSpec, x: f32, z: f32) -> bool {
        self.rock_at(spec, x, z).amount > spec.query_threshold
    }

    /// Mask samples at every grid point, row-major (for upload): [amount, path, shore, water].
    pub fn rock_grid(&self, spec: &RockSpec) -> Vec<[f32; 4]> {
        self.rock_grid_rect(spec, 0, 0, self.n - 1, self.n - 1)
    }

    /// Mask samples for an inclusive grid rectangle, row-major within it.
    pub fn rock_grid_rect(
        &self,
        spec: &RockSpec,
        x0: usize,
        z0: usize,
        x1: usize,
        z1: usize,
    ) -> Vec<[f32; 4]> {
        let mut out = Vec::with_capacity((x1 - x0 + 1) * (z1 - z0 + 1));
        for z in z0..=z1 {
            for x in x0..=x1 {
                let wx = self.origin[0] + x as f32 * self.cell;
                let wz = self.origin[1] + z as f32 * self.cell;
                let s = self.rock_at(spec, wx, wz);
                out.push([s.amount, s.path, s.shore, s.water]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(slope: f32) -> Heightfield {
        let mut hf = Heightfield::flat(81, 0.5, [-20.0, -20.0]);
        for z in 0..81 {
            for x in 0..81 {
                hf.h[z * 81 + x] = x as f32 * 0.5 * slope;
            }
        }
        hf
    }

    #[test]
    fn zero_on_flat_ground() {
        let hf = Heightfield::flat(81, 0.5, [-20.0, -20.0]);
        let spec = RockSpec::default();
        for i in 0..50 {
            let (x, z) = (-15.0 + i as f32 * 0.6, 7.0 - i as f32 * 0.3);
            assert_eq!(hf.rock_at(&spec, x, z).amount, 0.0);
        }
    }

    #[test]
    fn rises_with_slope() {
        let spec = RockSpec { noise_amount: 0.0, ..Default::default() };
        let mean = |s: f32| {
            let hf = ramp(s);
            (0..20).map(|i| hf.rock_at(&spec, -5.0 + i as f32 * 0.5, 0.0).amount).sum::<f32>() / 20.0
        };
        let (a, b, c, d) = (mean(0.2), mean(0.6), mean(0.8), mean(1.5));
        assert_eq!(a, 0.0);
        assert!(a < b && b < c && c < d, "{a} {b} {c} {d}");
        assert!(d > 0.95);
    }

    #[test]
    fn paths_zero_it() {
        let mut hf = ramp(1.5);
        hf.features.paths.push(PathIntent { points: vec![[0.0, -10.0], [0.0, 10.0]], width: 3.0 });
        let spec = RockSpec::default();
        assert_eq!(hf.rock_at(&spec, 0.0, 0.0).amount, 0.0);
        assert!(!hf.is_rock(&spec, 0.3, 2.0));
        assert!(hf.rock_at(&spec, 6.0, 0.0).amount > 0.5, "steep ground off the path stays rock");
    }

    #[test]
    fn shore_band_is_rocky_near_level_only() {
        let mut hf = Heightfield::flat(81, 0.5, [-20.0, -20.0]);
        hf.features.water.push(WaterIntent { center: [0.0, 0.0], radius: 5.0, level: 0.2 });
        let spec = RockSpec { noise_amount: 0.0, ..Default::default() };
        assert!(hf.rock_at(&spec, 5.5, 0.0).amount > 0.5, "bank");
        assert_eq!(hf.rock_at(&spec, 0.0, 0.0).amount, 0.0, "inside water");
        assert_eq!(hf.rock_at(&spec, 12.0, 0.0).amount, 0.0, "far from water");
    }
}
