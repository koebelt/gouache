//! Grass field (G3, ADR-017): per terrain sample, how much grass grows (0..1) and its tint. Derived from the same
//! world state as everything else (rock mask, paths, water, painted materials, building pads), CPU-authoritative and
//! deterministic; the renderer uploads it and placement queries read it, so drawn grass and queries agree.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::brush::GRASS_HEIGHT_MAX;
use crate::conform::Footprint;
use crate::terrain::{Heightfield, TerrainSpec};
use gouache_math::smoothstep;

/// Grass rules (scene data: placement depends on them).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrassSpec {
    /// Grass on/off.
    pub enabled: bool,
    /// Rock amount over which grass fades out. Only where rock is certain: at the fringe the renderer culls blades
    /// under the rock surface it actually builds (ADR-023), so the ground between rocks and grass is never bare.
    pub rock_fade: [f32; 2],
    /// How much a water bank (shore band) thins grass.
    pub shore_thin: f32,
    /// Glade extent (m) the renderer covers.
    pub extent: f32,
    /// Distance from water over which the ground is moist (m).
    pub moist_reach: f32,
    /// Distance beyond a path edge where grass is trampled short (m).
    pub path_reach: f32,
}

impl Default for GrassSpec {
    fn default() -> Self {
        // Rock geometry may extend anywhere the mask is above zero (whole rocks, ADR-015 am. 4) but often sinks under
        // the ground there: the grass field removes grass only on certain rock; blades under the built rock surface are
        // culled on the GPU from the rock cover (ADR-023).
        Self {
            enabled: true,
            rock_fade: [0.6, 0.9],
            shore_thin: 0.3,
            extent: 90.0,
            moist_reach: 7.0,
            path_reach: 1.5,
        }
    }
}

/// Grass at one point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GrassSample {
    /// Density 0..1 (fraction of the full blade count).
    pub density: f32,
    /// Ground tint under the grass (sRGB 0..1): blades take it at the root.
    pub tint: [f32; 3],
    /// Blade height scale (× the look's blade length; grass brush, 1 by default).
    pub height: f32,
    /// Moisture 0..1 (water banks within `moist_reach`, hollows): reeds grow where it is high (ADR-027).
    pub moisture: f32,
    /// Dryness 0..1 (convex ridges, steepish slopes): straw-tinted, shorter grass.
    pub dryness: f32,
    /// Path proximity 0..1 (1 at a path's edge): short trampled grass.
    pub path_near: f32,
}

/// Rock dilation (samples): the renderer smooths the rock mask over about ±0.6 m before deciding where rock geometry
/// forms; grass gives way to the rock amount's maximum within this many samples (more leaves a bare apron).
const ROCK_REACH: usize = 1;

impl Heightfield {
    /// Grass at grid sample (x, z). `pads` are building footprints with their skirt width (grass gives way under them).
    pub fn grass_sample(
        &self,
        spec: &TerrainSpec,
        pads: &[(Footprint, f32)],
        x: usize,
        z: usize,
    ) -> GrassSample {
        let [x0, z0, x1, z1] = self.window(x, z, ROCK_REACH);
        let mut rock_max: f32 = 0.0;
        for zz in z0..=z1 {
            for xx in x0..=x1 {
                rock_max = rock_max.max(self.rock_amount(spec, xx, zz));
            }
        }
        self.grass_sample_with(spec, pads, x, z, rock_max)
    }

    fn window(&self, x: usize, z: usize, r: usize) -> [usize; 4] {
        [x.saturating_sub(r), z.saturating_sub(r), (x + r).min(self.n - 1), (z + r).min(self.n - 1)]
    }

    fn rock_amount(&self, spec: &TerrainSpec, x: usize, z: usize) -> f32 {
        let wx = self.origin[0] + x as f32 * self.cell;
        let wz = self.origin[1] + z as f32 * self.cell;
        self.rock_at(&spec.rocks, wx, wz).amount
    }

    fn grass_sample_with(
        &self,
        spec: &TerrainSpec,
        pads: &[(Footprint, f32)],
        x: usize,
        z: usize,
        rock_max: f32,
    ) -> GrassSample {
        let wx = self.origin[0] + x as f32 * self.cell;
        let wz = self.origin[1] + z as f32 * self.cell;
        let g = &spec.grass_field;
        if !g.enabled {
            return GrassSample { height: 1.0, ..GrassSample::default() };
        }
        let (moisture, dryness, path_near) = self.grass_climate(g, x, z, wx, wz);
        let rock = self.rock_at(&spec.rocks, wx, wz);
        let paint: f32 = self.paint.get(z * self.n + x).map_or(0.0, |p| p.iter().sum());
        let pad = pads.iter().map(|(fp, m)| fp.coverage(wx, wz, *m)).fold(0.0, f32::max);
        let [height, brushed] = self.grass.get(z * self.n + x).copied().unwrap_or([1.0, 1.0]);
        // Under crowns the grass stays, thinner and a little shorter where the leaf-mould patches are (ADR-043).
        let shade =
            self.canopy.get(z * self.n + x).copied().unwrap_or(0.0) * crate::tree::floor_patch(wx, wz);
        let height = height * (1.0 - 0.82 * shade);
        let keep = [
            1.0 - smoothstep(g.rock_fade[0], g.rock_fade[1], rock_max),
            1.0 - rock.path,
            1.0 - rock.water.max(rock.submerged),
            1.0 - rock.shore * g.shore_thin,
            1.0 - paint.min(1.0),
            1.0 - pad,
            brushed,
            1.0 - 0.85 * shade,
        ];
        let density = keep.iter().map(|k| k.clamp(0.0, 1.0)).product();
        let c = self.vertex(spec, x, z).color;
        let tint = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
        GrassSample { density, tint, height, moisture, dryness, path_near }
    }

    /// Grass field for an inclusive grid rectangle, row-major, packed for upload: sRGB tint in rgb, density in a.
    pub fn grass_grid_rect(
        &self,
        spec: &TerrainSpec,
        pads: &[(Footprint, f32)],
        [x0, z0, x1, z1]: [usize; 4],
    ) -> Vec<[u8; 4]> {
        // Rock amounts once over the rectangle grown by the dilation reach, then a windowed max per sample.
        let [gx0, gz0, gx1, gz1] = [
            x0.saturating_sub(ROCK_REACH),
            z0.saturating_sub(ROCK_REACH),
            (x1 + ROCK_REACH).min(self.n - 1),
            (z1 + ROCK_REACH).min(self.n - 1),
        ];
        // Rows in parallel (ADR-094: ~20 ms per frame next to a long water stroke): every sample is a function of
        // the heightfield alone, so the result does not depend on the schedule.
        let gw = gx1 - gx0 + 1;
        let mut rock = vec![0.0f32; gw * (gz1 - gz0 + 1)];
        rock.par_chunks_mut(gw).enumerate().for_each(|(j, row)| {
            for (i, r) in row.iter_mut().enumerate() {
                *r = self.rock_amount(spec, gx0 + i, gz0 + j);
            }
        });
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let w = x1 - x0 + 1;
        let mut out = vec![[0u8; 4]; w * (z1 - z0 + 1)];
        out.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
            let z = z0 + j;
            for (i, o) in row.iter_mut().enumerate() {
                let x = x0 + i;
                let [wx0, wz0, wx1, wz1] = self.window(x, z, ROCK_REACH);
                let mut rock_max: f32 = 0.0;
                for zz in wz0..=wz1 {
                    let row = (zz - gz0) * gw;
                    for xx in wx0..=wx1 {
                        rock_max = rock_max.max(rock[row + xx - gx0]);
                    }
                }
                let s = self.grass_sample_with(spec, pads, x, z, rock_max);
                *o = [q(s.tint[0]), q(s.tint[1]), q(s.tint[2]), q(s.density)];
            }
        });
        out
    }

    /// Moisture, dryness and path proximity at grid sample (x, z) (ADR-027). Rules only, no parameters per stroke:
    /// water banks and hollows are moist, convex ridges and steepish slopes are dry, grass beside paths is trampled.
    fn grass_climate(&self, g: &GrassSpec, x: usize, z: usize, wx: f32, wz: f32) -> (f32, f32, f32) {
        let h = self.h[z * self.n + x];
        let (_, bank, _) = self.features.water_at(wx, wz, h, g.moist_reach);
        // Fast water keeps its banks bare of reeds (plants by current, ADR-061).
        let bank = if bank > 0.0 {
            let cur = self.features.current_at(wx, wz);
            bank * (1.0 - smoothstep(0.5, crate::water_body::FAST_SPEED, cur))
        } else {
            bank
        };
        // Curvature at the scale of hollows and ridges (~2 m), as the terrain colouring uses.
        let r = (2.0 / self.cell).round().max(1.0) as isize;
        let curv = self.curvature_at(x as isize, z as isize, r);
        let moisture = bank.max(0.5 * smoothstep(0.03, 0.2, curv));
        let slope = self.slope_deg_at(wx, wz);
        let dryness = (0.7 * smoothstep(0.03, 0.2, -curv) + 0.5 * smoothstep(15.0, 32.0, slope)).min(1.0)
            * (1.0 - moisture);
        let path_near = self.features.path_near(wx, wz, g.path_reach);
        (moisture.clamp(0.0, 1.0), dryness.clamp(0.0, 1.0), path_near)
    }

    /// Per-sample grass attributes for an inclusive grid rectangle, row-major, packed for upload (RGBA8):
    /// r = blade height scale / `GRASS_HEIGHT_MAX` (grass brush), g = moisture, b = dryness, a = path proximity.
    pub fn grass_attr_rect(&self, spec: &TerrainSpec, [x0, z0, x1, z1]: [usize; 4]) -> Vec<[u8; 4]> {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let w = x1 - x0 + 1;
        let mut out = vec![[0u8; 4]; w * (z1 - z0 + 1)];
        // Rows in parallel, like `grass_grid_rect`.
        out.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
            let z = z0 + j;
            for (i, o) in row.iter_mut().enumerate() {
                let x = x0 + i;
                let wx = self.origin[0] + x as f32 * self.cell;
                let wz = self.origin[1] + z as f32 * self.cell;
                let shade = self.canopy.get(z * self.n + x).copied().unwrap_or(0.0)
                    * crate::tree::floor_patch(wx, wz);
                let h = self.grass.get(z * self.n + x).map_or(1.0, |g| g[0]) * (1.0 - 0.82 * shade);
                let wx = self.origin[0] + x as f32 * self.cell;
                let wz = self.origin[1] + z as f32 * self.cell;
                let (m, d, p) = self.grass_climate(&spec.grass_field, x, z, wx, wz);
                *o = [q(h / GRASS_HEIGHT_MAX), q(m), q(d), q(p)];
            }
        });
        out
    }

    /// Clear the canopy shade (ADR-037).
    pub fn clear_canopy(&mut self) {
        self.canopy.clear();
    }

    /// Stamp a crown's shade: a disc at (x, z) of radius `r` m, full inside 60 % of it, fading to its rim (max with
    /// what is there). Returns the touched grid rectangle (for re-deriving the grass field).
    pub fn stamp_canopy(&mut self, x: f32, z: f32, r: f32) -> Option<crate::DirtyRect> {
        if r <= 0.0 {
            return None;
        }
        if self.canopy.len() != self.h.len() {
            self.canopy = vec![0.0; self.h.len()];
        }
        let n = self.n as isize;
        let g = |w: f32, o: f32| ((w - o) / self.cell).floor() as isize;
        let (x0, x1) = (g(x - r, self.origin[0]).max(0), (g(x + r, self.origin[0]) + 1).min(n - 1));
        let (z0, z1) = (g(z - r, self.origin[1]).max(0), (g(z + r, self.origin[1]) + 1).min(n - 1));
        if x0 > x1 || z0 > z1 {
            return None;
        }
        for gz in z0..=z1 {
            for gx in x0..=x1 {
                let wx = self.origin[0] + gx as f32 * self.cell;
                let wz = self.origin[1] + gz as f32 * self.cell;
                let d = ((wx - x).powi(2) + (wz - z).powi(2)).sqrt() / r;
                let v = 1.0 - smoothstep(0.6, 1.0, d);
                let c = &mut self.canopy[gz as usize * self.n + gx as usize];
                *c = c.max(v);
            }
        }
        Some(crate::DirtyRect { x0: x0 as usize, z0: z0 as usize, x1: x1 as usize, z1: z1 as usize })
    }

    /// Grass attributes of the whole field.
    pub fn grass_attrs(&self, spec: &TerrainSpec) -> Vec<[u8; 4]> {
        self.grass_attr_rect(spec, [0, 0, self.n - 1, self.n - 1])
    }

    /// The whole grass field.
    pub fn grass_grid(&self, spec: &TerrainSpec, pads: &[(Footprint, f32)]) -> Vec<[u8; 4]> {
        self.grass_grid_rect(spec, pads, [0, 0, self.n - 1, self.n - 1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{BrushKind, BrushStroke, PaintMaterial};
    use crate::rocks::PathIntent;

    fn field() -> (Heightfield, TerrainSpec) {
        let spec = TerrainSpec { size_m: 40.0, cell_m: 0.5, flat_radius_m: 30.0, ..Default::default() };
        (Heightfield::generate(&spec), spec)
    }

    fn density(hf: &Heightfield, spec: &TerrainSpec, pads: &[(Footprint, f32)], x: f32, z: f32) -> f32 {
        let g = |w: f32, o: f32| ((w - o) / hf.cell).round() as usize;
        hf.grass_sample(spec, pads, g(x, hf.origin[0]), g(z, hf.origin[1])).density
    }

    #[test]
    fn grass_grows_on_open_ground_and_gives_way_to_everything_else() {
        let (mut hf, spec) = field();
        assert!(density(&hf, &spec, &[], 5.0, 5.0) > 0.99, "open flat ground is full grass");
        hf.features.paths.push(PathIntent { points: vec![[-10.0, 0.0], [10.0, 0.0]], width: 3.0 });
        assert!(density(&hf, &spec, &[], 0.0, 0.0) < 0.01, "paths remove grass");
        hf.apply_stroke(&BrushStroke {
            brush: BrushKind::Paint { material: PaintMaterial::Sand },
            radius: 3.0,
            strength: 0.6,
            dabs: vec![[8.0, 8.0]; 20],
            hardness: 0.5,
        });
        assert!(density(&hf, &spec, &[], 8.0, 8.0) < 0.01, "painted sand has no grass");
        let pad = [(Footprint { center: [-8.0, 8.0], half: [2.0, 2.0], yaw_deg: 0.0 }, 1.0)];
        assert!(density(&hf, &spec, &pad, -8.0, 8.0) < 0.01, "building pads remove grass");
        // A steep raise turns to rock: no grass on it.
        hf.apply_stroke(&BrushStroke {
            brush: BrushKind::Raise,
            radius: 4.0,
            strength: 0.4,
            dabs: vec![[-8.0, -8.0]; 20],
            hardness: 0.0,
        });
        assert!(density(&hf, &spec, &[], -8.0 + 2.0, -8.0) < 0.05, "steep rock flank has no grass");
        let g = hf.grass_grid(&spec, &pad);
        assert_eq!(g.len(), hf.n * hf.n);
    }

    #[test]
    fn grass_brush_sets_height_and_density_but_rules_still_win() {
        let (mut hf, spec) = field();
        let at = |hf: &Heightfield, x: f32, z: f32| {
            let g = |w: f32, o: f32| ((w - o) / hf.cell).round() as usize;
            hf.grass_sample(&spec, &[], g(x, hf.origin[0]), g(z, hf.origin[1]))
        };
        assert_eq!(at(&hf, 5.0, 5.0).height, 1.0, "unbrushed grass has the look's length");
        let stroke = |height, density, c: [f32; 2]| BrushStroke {
            brush: BrushKind::Grass { height, density },
            radius: 3.0,
            strength: 0.5,
            dabs: vec![c; 30],
            hardness: 0.5,
        };
        let before = hf.h.clone();
        hf.apply_stroke(&stroke(2.0, 0.3, [5.0, 5.0]));
        let s = at(&hf, 5.0, 5.0);
        assert!((s.height - 2.0).abs() < 0.01 && (s.density - 0.3).abs() < 0.01, "{s:?}");
        assert_eq!(hf.h, before, "the grass brush never moves the ground");
        let packed: Vec<u8> = hf.grass_attrs(&spec).iter().map(|a| a[0]).collect();
        let i = {
            let g = |w: f32, o: f32| ((w - o) / hf.cell).round() as usize;
            g(5.0, hf.origin[1]) * hf.n + g(5.0, hf.origin[0])
        };
        assert_eq!(packed[i], ((2.0 / GRASS_HEIGHT_MAX) * 255.0 + 0.5) as u8);
        assert_eq!(packed[0], ((1.0 / GRASS_HEIGHT_MAX) * 255.0 + 0.5) as u8, "outside the stroke: 1×");
        // A path through the brushed patch still removes the grass.
        hf.features.paths.push(PathIntent { points: vec![[0.0, 5.0], [10.0, 5.0]], width: 3.0 });
        assert!(at(&hf, 5.0, 5.0).density < 0.01);
        // Density 1 with height 1 restores the default.
        hf.features.paths.clear();
        hf.apply_stroke(&stroke(1.0, 1.0, [5.0, 5.0]));
        let s = at(&hf, 5.0, 5.0);
        assert!((s.height - 1.0).abs() < 0.01 && s.density > 0.99, "{s:?}");
    }

    #[test]
    fn water_banks_are_moist_paths_trample_ridges_are_dry() {
        let (mut hf, spec) = field();
        let at = |hf: &Heightfield, x: f32, z: f32| {
            let g = |w: f32, o: f32| ((w - o) / hf.cell).round() as usize;
            hf.grass_sample(&spec, &[], g(x, hf.origin[0]), g(z, hf.origin[1]))
        };
        let open = at(&hf, 12.0, -12.0);
        assert!(open.moisture < 0.05 && open.path_near < 0.01, "{open:?}");
        hf.features.water.push(crate::rocks::WaterIntent { center: [-10.0, -10.0], radius: 3.0, level: 0.5 });
        assert!(at(&hf, -10.0, -5.5).moisture > 0.4, "a water bank is moist");
        assert!(at(&hf, -10.0, 2.0).moisture < 0.05, "moisture ends past the reach");
        hf.features.paths.push(PathIntent { points: vec![[0.0, 10.0], [10.0, 10.0]], width: 2.0 });
        assert!(at(&hf, 5.0, 11.5).path_near > 0.5, "beside a path the grass is trampled");
        // A sharp ridge is dry.
        for z in 0..hf.n {
            let x = hf.n / 2 + 20;
            hf.h[z * hf.n + x] += 1.0;
        }
        let ridge_x = hf.origin[0] + (hf.n / 2 + 20) as f32 * hf.cell;
        assert!(at(&hf, ridge_x, 0.0).dryness > 0.3, "{:?}", at(&hf, ridge_x, 0.0));
    }
}
