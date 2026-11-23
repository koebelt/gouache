//! Rock mask (G2, ADR-015): **any ground steeper than the rock angle is rock**, automatically (no per-stroke setting).
//!
//! The surface turns to stone past `rock_angle_deg`, with a narrow soft edge whose position is wobbled by noise so the
//! boundary never follows a contour line exactly. Paths always win (no rock); water banks are rocky. This CPU function
//! is the single source of truth: the renderer uploads its samples, so the visible slabs and `is_rock` queries agree.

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
    /// Ground steeper than this angle (degrees from horizontal) is rock.
    pub rock_angle_deg: f32,
    /// Half-width of the soft transition around the rock angle (degrees).
    pub edge_deg: f32,
    /// Noise wobble of the rock boundary (degrees) and its frequency (1/m).
    pub edge_noise_deg: f32,
    /// Boundary noise frequency (1/m).
    pub noise_freq: f32,
    /// Shore band width around water (m): muddy, thinner grass (not rock: banks are rock only where steep, ADR-059).
    pub shore_width: f32,
    /// Mask amount above which a point counts as rock for placement queries.
    pub query_threshold: f32,
    /// Noise seed (rock boundary wobble).
    pub seed: u32,
    /// Side of the square rock zone around the terrain centre (m): the glade, not the whole backdrop.
    pub extent: f32,
    /// Boulders stacked on cliffs (ADR-089).
    pub boulders: crate::boulder::BoulderSpec,
}

impl Default for RockSpec {
    fn default() -> Self {
        Self {
            enabled: true,
            rock_angle_deg: 35.0,
            edge_deg: 3.0,
            edge_noise_deg: 3.0,
            noise_freq: 0.15,
            shore_width: 3.0,
            query_threshold: 0.3,
            seed: 1,
            extent: 90.0,
            boulders: Default::default(),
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
    /// Water bodies of the water tool (ADR-061): derived from water strokes on replay, never saved.
    #[serde(skip)]
    pub bodies: Vec<crate::water_body::WaterBody>,
}

/// Mask values at one point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RockSample {
    /// Rock amount 0..1 (steepness past the rock angle, or a water bank; already zeroed under paths and water).
    pub amount: f32,
    /// Path coverage 0..1.
    pub path: f32,
    /// Shore band 0..1 (rocky banks sit slightly lower).
    pub shore: f32,
    /// Inside water 0..1.
    pub water: f32,
    /// Ground below a nearby water level 0..1 (full 5 cm under it): the pond floor, wherever the fill reaches
    /// (ADR-058), not just inside the intent discs.
    pub submerged: f32,
    /// Wet ground 0..1: under water and a band up to 15 cm above the waterline.
    pub wet: f32,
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

    /// Proximity to a path edge: 1 at the edge (and on the path), falling to 0 `reach` metres beyond it.
    pub fn path_near(&self, x: f32, z: f32, reach: f32) -> f32 {
        let mut m: f32 = 0.0;
        for p in &self.paths {
            let half = p.width * 0.5;
            let d = match p.points.as_slice() {
                [] => continue,
                [a] => dist_to_segment([x, z], *a, *a),
                pts => pts.windows(2).map(|w| dist_to_segment([x, z], w[0], w[1])).fold(f32::MAX, f32::min),
            };
            m = m.max(1.0 - smooth(half, half + reach, d));
        }
        m
    }

    /// Current speed (m/s) of the water body at or beside (x, z) (within 2 m of its carve radius: banks count); 0 for
    /// still water, ponds and dry ground.
    pub fn current_at(&self, x: f32, z: f32) -> f32 {
        self.bodies.iter().filter_map(|b| b.nearest(x, z, 2.0)).map(|h| h.speed).fold(0.0, f32::max)
    }

    /// How much (x, z) lies under the falling face of a fall 0..1 (ADR-082): the water there falls past the ground in
    /// front of it, it does not cover it.
    ///
    /// Also within ~1.5 m of that face (ADR-092): the walls of the notch a river carves into its cliff lie under the
    /// falling water's level too and were shaded as riverbed — dark silt beside the fall, once the rock over them was
    /// worn thin.
    pub fn falling_at(&self, x: f32, z: f32) -> f32 {
        if self.bodies.is_empty() {
            return 0.0;
        }
        let at = |x: f32, z: f32| {
            self.bodies
                .iter()
                .filter_map(|b| b.nearest(x, z, 0.0))
                .filter(|h| h.prog >= 0.0)
                .map(|h| smooth(0.05, 0.3, h.arc))
                .fold(0.0, f32::max)
        };
        let d = 1.5;
        [(0.0, 0.0), (d, 0.0), (-d, 0.0), (0.0, d), (0.0, -d)]
            .iter()
            .map(|&(a, b)| at(x + a, z + b))
            .fold(0.0, f32::max)
    }

    /// (inside water, shore band, depth below the water level) at (x, z) for ground height `h`. The depth is that of
    /// the highest level whose fill can reach (x, z) (m; negative above it, `f32::NEG_INFINITY` with no body near;
    /// same reach as the surface fill, `water::FILL_REACH`). One pass over the bodies: this runs for every terrain
    /// vertex and grass cell while sculpting.
    pub fn water_at(&self, x: f32, z: f32, h: f32, shore_width: f32) -> (f32, f32, f32) {
        let (mut inside, mut shore, mut depth): (f32, f32, f32) = (0.0, 0.0, f32::NEG_INFINITY);
        for w in &self.water {
            let d2 = (x - w.center[0]).powi(2) + (z - w.center[1]).powi(2);
            let fill = w.radius * crate::water::FILL_REACH;
            let far = (w.radius + shore_width).max(fill);
            if d2 > far * far {
                continue;
            }
            if d2 <= fill * fill {
                depth = depth.max(w.level - h);
            }
            let d = d2.sqrt() - w.radius;
            // Only where the ground is actually below the water (raised ground in a pond is dry land: ADR-070).
            let below = 1.0 - smooth(-0.05, 0.05, h - w.level);
            inside = inside.max((1.0 - smooth(-0.3, 0.3, d)) * below);
            // Shore: a band just outside the edge, only where the bank is near the water level (not hilltops).
            let near_level = 1.0 - smooth(0.5, 2.0, h - w.level);
            // Outward from the edge (the inside is water), full strength at the waterline.
            shore = shore.max((1.0 - smooth(0.0, shore_width, d.max(0.0))) * near_level);
        }
        for r in &self.bodies {
            let Some(hit) = r.nearest(x, z, shore_width) else { continue };
            // Inside the banks only (the course's side banks are read at 0.75 R): ground below the level beyond them,
            // down a hillside, is not under this water (ADR-067).
            if hit.dist < hit.radius * 0.75 {
                depth = depth.max(hit.surface - h);
            }
            let d = hit.dist - hit.radius * crate::water_body::WATER_FRACTION;
            let below = 1.0 - smooth(-0.05, 0.05, h - hit.surface);
            inside = inside.max((1.0 - smooth(-0.3, 0.3, d)) * below);
            let near_level = 1.0 - smooth(0.5, 2.0, h - hit.surface);
            shore = shore.max((1.0 - smooth(0.0, shore_width, d.max(0.0))) * near_level);
        }
        (inside, shore, depth)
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

    /// Ground slope at world (x, z) in degrees from horizontal.
    pub fn slope_deg_at(&self, x: f32, z: f32) -> f32 {
        self.gradient_at(x, z).atan().to_degrees()
    }

    /// The rock mask at world (x, z) (MASTER source of truth for rendering and placement).
    pub fn rock_at(&self, spec: &RockSpec, x: f32, z: f32) -> RockSample {
        let path = self.features.path_at(x, z);
        let h = self.sample(x, z);
        let (water, shore, depth) = self.features.water_at(x, z, h, spec.shore_width);
        // A cliff behind a waterfall is not under water (ADR-082): the falling water's level lies above the ground
        // there, which made it riverbed — no rock, dark silt, wet — between the rock on either side. It stays
        // whatever the ground around it is.
        let falls = self.features.falling_at(x, z);
        let cliff = if falls > 0.0 { falls * smooth(30.0, 45.0, self.slope_deg_at(x, z)) } else { 0.0 };
        let water = water * (1.0 - cliff);
        let submerged = smooth(0.0, 0.05, depth) * (1.0 - cliff);
        let wet = smooth(-0.15, 0.0, depth) * (1.0 - cliff);
        // Nor a shore: the drape sinks rock along shores, and the thin worn rock beside a fall sank under the ground in
        // patches (ADR-092).
        let shore = shore * (1.0 - cliff);
        if !spec.enabled {
            return RockSample { amount: 0.0, path, shore: 0.0, water, submerged, wet };
        }
        // Steeper than the rock angle → rock. Noise only shifts *where* the boundary falls (by a few degrees), so
        // ground well below the angle is exactly zero and ground well above it is fully rock.
        let n = fbm2(x * spec.noise_freq, z * spec.noise_freq, spec.seed ^ 0x0c0c, 3, 2.0, 0.5);
        let a = self.slope_deg_at(x, z) + n * spec.edge_noise_deg;
        let steep = smooth(spec.rock_angle_deg - spec.edge_deg, spec.rock_angle_deg + spec.edge_deg, a);
        // Banks are rock only where they are steep, like any ground (ADR-059); the pond floor never is.
        let amount = steep * (1.0 - path) * (1.0 - water.max(submerged));
        RockSample { amount, path, shore: shore * (1.0 - path), water, submerged, wet }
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
        let spec = RockSpec { edge_noise_deg: 0.0, ..Default::default() };
        let mean = |s: f32| {
            let hf = ramp(s);
            (0..20).map(|i| hf.rock_at(&spec, -5.0 + i as f32 * 0.5, 0.0).amount).sum::<f32>() / 20.0
        };
        // Gradients 0.5 (27°), 0.7 (35°), 0.75 (37°), 1.5 (56°): zero below the angle, full above it.
        let (a, b, c, d) = (mean(0.5), mean(0.7), mean(0.75), mean(1.5));
        assert_eq!(a, 0.0);
        assert!(a < b && b < c && c <= d, "{a} {b} {c} {d}");
        assert!((0.3..0.7).contains(&b), "at the rock angle the mask is mid-transition: {b}");
        assert_eq!(d, 1.0);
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
    fn gentle_banks_are_not_rock() {
        let mut hf = Heightfield::flat(81, 0.5, [-20.0, -20.0]);
        hf.features.water.push(WaterIntent { center: [0.0, 0.0], radius: 5.0, level: 0.2 });
        let spec = RockSpec { edge_noise_deg: 0.0, ..Default::default() };
        let bank = hf.rock_at(&spec, 5.5, 0.0);
        assert_eq!(bank.amount, 0.0, "a flat bank is mud, not rock");
        assert!(bank.shore > 0.5);
        assert_eq!(hf.rock_at(&spec, 0.0, 0.0).amount, 0.0, "inside water");
        assert_eq!(hf.rock_at(&spec, 12.0, 0.0).amount, 0.0, "far from water");
    }
}
