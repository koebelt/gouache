//! Terrain conform hooks (G2, used from G7): buildings level the ground under their footprint with a soft skirt,
//! and later systems (grass flattening, scatter) ask how much a point is covered by footprints. Deterministic,
//! GPU-free, applied during terrain replay after the sculpting strokes.

use serde::{Deserialize, Serialize};

use crate::Heightfield;
use crate::brush::{DirtyRect, falloff};

/// An oriented rectangle on the ground (a building or prop footprint).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Footprint {
    /// Centre (world x, z).
    pub center: [f32; 2],
    /// Half extents along the local x and z axes (m).
    pub half: [f32; 2],
    /// Yaw (degrees, rotation about +Y).
    pub yaw_deg: f32,
}

impl Footprint {
    /// Signed distance (m) from (x, z) to the rectangle: negative inside.
    pub fn sdf(&self, x: f32, z: f32) -> f32 {
        let (s, c) = self.yaw_deg.to_radians().sin_cos();
        let (dx, dz) = (x - self.center[0], z - self.center[1]);
        // Into the footprint's frame (inverse rotation).
        let (lx, lz) = (c * dx - s * dz, s * dx + c * dz);
        let (qx, qz) = (lx.abs() - self.half[0], lz.abs() - self.half[1]);
        let outside = (qx.max(0.0).powi(2) + qz.max(0.0).powi(2)).sqrt();
        outside + qx.max(qz).min(0.0)
    }

    /// Coverage 0..1: 1 inside, a smooth falloff to 0 at `margin` outside (grass flattening, scatter exclusion).
    pub fn coverage(&self, x: f32, z: f32, margin: f32) -> f32 {
        // Cheap reject first (walls bring many small footprints to every grass sample).
        let (dx, dz) = (x - self.center[0], z - self.center[1]);
        let r = self.half[0] + self.half[1] + margin;
        if dx.abs() > r || dz.abs() > r {
            return 0.0;
        }
        let d = self.sdf(x, z);
        if d <= 0.0 { 1.0 } else { falloff(d, margin.max(1e-3)) }
    }

    /// Bounding radius (m) around the centre, including `margin`.
    pub fn reach(&self, margin: f32) -> f32 {
        (self.half[0].powi(2) + self.half[1].powi(2)).sqrt() + margin
    }
}

impl Heightfield {
    /// Mean ground height of the samples inside the footprint (the centre sample when it covers none).
    pub fn footprint_height(&self, fp: &Footprint) -> f32 {
        let (mut sum, mut k) = (0.0f64, 0u32);
        self.for_samples_near(fp, 0.0, |hf, i, x, z| {
            if fp.sdf(x, z) <= 0.0 {
                sum += f64::from(hf.h[i]);
                k += 1;
            }
        });
        if k == 0 { self.sample(fp.center[0], fp.center[1]) } else { (sum / f64::from(k)) as f32 }
    }

    /// Level the footprint to `target` with a soft skirt `margin` wide (pad for a building). Returns the touched
    /// rectangle. Inside the footprint the ground is exactly `target`.
    pub fn conform(&mut self, fp: &Footprint, target: f32, margin: f32) -> Option<DirtyRect> {
        let mut touched: Option<DirtyRect> = None;
        let mut edits = Vec::new();
        self.for_samples_near(fp, margin, |hf, i, x, z| {
            let w = fp.coverage(x, z, margin);
            if w > 0.0 {
                edits.push((i, hf.h[i] + (target - hf.h[i]) * w));
            }
        });
        for (i, h) in edits {
            self.h[i] = h;
            let (x, z) = (i % self.n, i / self.n);
            let r = DirtyRect { x0: x, z0: z, x1: x, z1: z };
            touched = Some(touched.map_or(r, |d| d.union(r)));
        }
        touched
    }

    /// Visit grid samples within the footprint's reach (sample index, world x, z), row-major.
    fn for_samples_near(&self, fp: &Footprint, margin: f32, mut f: impl FnMut(&Self, usize, f32, f32)) {
        let r = fp.reach(margin);
        let max = (self.n - 1) as f32;
        let g = |w: f32, o: f32| ((w - o) / self.cell).clamp(0.0, max);
        let (x0, x1) =
            (g(fp.center[0] - r, self.origin[0]).floor(), g(fp.center[0] + r, self.origin[0]).ceil());
        let (z0, z1) =
            (g(fp.center[1] - r, self.origin[1]).floor(), g(fp.center[1] + r, self.origin[1]).ceil());
        for z in z0 as usize..=z1 as usize {
            for x in x0 as usize..=x1 as usize {
                let wx = self.origin[0] + x as f32 * self.cell;
                let wz = self.origin[1] + z as f32 * self.cell;
                f(self, z * self.n + x, wx, wz);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdf_and_coverage_follow_the_rotated_rectangle() {
        let fp = Footprint { center: [0.0, 0.0], half: [4.0, 1.0], yaw_deg: 90.0 };
        assert!(fp.sdf(0.0, 3.5) < 0.0, "long axis now along z");
        assert!((fp.sdf(2.0, 0.0) - 1.0).abs() < 1e-4);
        assert_eq!(fp.coverage(0.0, 0.0, 2.0), 1.0);
        assert_eq!(fp.coverage(3.5, 0.0, 2.0), 0.0);
        let mid = fp.coverage(2.0, 0.0, 2.0);
        assert!(mid > 0.0 && mid < 1.0);
    }

    #[test]
    fn conform_levels_the_pad_and_leaves_far_ground() {
        let mut hf = Heightfield::flat(81, 0.5, [-20.0, -20.0]);
        for (i, h) in hf.h.iter_mut().enumerate() {
            *h = (i % 81) as f32 * 0.05; // a slope along x
        }
        let before = hf.h.clone();
        let fp = Footprint { center: [0.0, 0.0], half: [3.0, 2.0], yaw_deg: 20.0 };
        let target = hf.footprint_height(&fp);
        assert!((target - 2.0).abs() < 0.1, "mean under the pad {target}");
        hf.conform(&fp, target, 2.0).unwrap();
        for (x, z) in [(0.0, 0.0), (1.5, 1.0), (-2.0, -0.5)] {
            assert!((hf.sample(x, z) - target).abs() < 1e-4, "flat inside at ({x}, {z})");
        }
        assert_eq!(hf.sample(12.0, 12.0), before[(64 * 81 + 64) as usize], "far ground untouched");
    }
}
