//! Terrain brushes (G2). A stroke is stored as intent: the brush, its parameters and the list of dab
//! positions (the path resampled at a fixed spacing, plus repeated dabs while the cursor dwells). Replaying the
//! strokes in order over the procedural base reproduces the terrain bit-for-bit (deterministic: no RNG state,
//! no HashMap, only `libm`-free elementary float ops and `noise::fbm2`).

use serde::{Deserialize, Serialize};

use crate::Heightfield;
use crate::noise::fbm2;

/// What a brush does to the heights under it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrushKind {
    /// Push the ground up.
    Raise,
    /// Push the ground down.
    Lower,
    /// Relax towards the local average (removes bumps, keeps the overall shape).
    Smooth,
    /// Pull towards a fixed height (picked where the stroke starts).
    Flatten {
        /// Target height (m).
        height: f32,
    },
    /// Add fine fBm relief (rocky ground).
    Roughen {
        /// Noise seed.
        seed: u32,
    },
    /// Snap heights to steps: flat treads with steep risers (terraces, cliffs and strata).
    Terrace {
        /// Step height (m).
        step: f32,
    },
    /// Straight slope between two points (world x, height, z): the ground under the stroke is pulled onto the
    /// line from `from` to `to` (a road or a ramp up a terrace). Dabs run along the segment.
    Ramp {
        /// Start (x, h, z).
        from: [f32; 3],
        /// End (x, h, z).
        to: [f32; 3],
    },
    /// Paint a ground material (heights unchanged).
    Paint {
        /// Material.
        material: PaintMaterial,
    },
    /// Set the grass (heights and colours unchanged): pull blade height and density toward these values. The
    /// automatic rules still win (no grass on rock, paths, water, pads, painted ground).
    Grass {
        /// Blade height scale: × the look's blade length (0.2 = mown lawn, 1 = the look, 2.5 = tall meadow).
        height: f32,
        /// Density 0..1: fraction of the blades the rules allow (0 = bare).
        density: f32,
    },
    /// Water (ADR-061, the one water tool): digs a channel along the path (a pit for a click) and fills it; the
    /// surface follows the terrain, its slope sets the current, drops become waterfalls. Applied as a whole
    /// (`water_body::WaterBody::layout`), not dab by dab.
    Water {
        /// Bed below the water surface (m).
        depth: f32,
    },
    /// Plants brush (ADR-096; heights unchanged): pull one plant kind's layer toward `amount` (1 = as dense as the
    /// rules allow, -1 = none, 0 = back to the automatic rules). Where each kind may grow stays automatic.
    Plants {
        /// Which plants.
        plant: PlantKind,
        /// Target -1..1.
        amount: f32,
    },
    /// Carve a flat-bottomed pit down to `floor` (only lowers), and register water at `water` over it: rocky
    /// banks appear automatically from the water feature (ADR-015).
    Pond {
        /// Pit floor height (m).
        floor: f32,
        /// Water surface height (m); no water when not above the floor.
        water: f32,
    },
}

/// Dabs along a straight segment from `a` to `b` (both ends included) at `spacing`.
pub fn segment_dabs(a: [f32; 2], b: [f32; 2], spacing: f32) -> Vec<[f32; 2]> {
    let mut out = vec![a];
    out.extend(resample_path(&[a, b], spacing, 0.0).0);
    if out.last().is_some_and(|l| (l[0] - b[0]).abs() + (l[1] - b[1]).abs() > 1e-4) {
        out.push(b);
    }
    out
}

/// Height of the ramp line at (x, z): the projection onto the segment, clamped to its ends.
fn ramp_height(from: [f32; 3], to: [f32; 3], x: f32, z: f32) -> f32 {
    let (dx, dz) = (to[0] - from[0], to[2] - from[2]);
    let len2 = dx * dx + dz * dz;
    let t =
        if len2 > 1e-8 { (((x - from[0]) * dx + (z - from[2]) * dz) / len2).clamp(0.0, 1.0) } else { 0.0 };
    from[1] + (to[1] - from[1]) * t
}

/// The water a pond stroke registers: discs of 70 % of the radius along the stroke (one every half radius, so a
/// dragged pond is a channel, not one big circle around it), at the stroke's water level. Empty for other brushes or
/// a dry pit.
pub fn stroke_water(stroke: &BrushStroke) -> Vec<crate::rocks::WaterIntent> {
    let BrushKind::Pond { floor, water } = stroke.brush else { return Vec::new() };
    if water <= floor {
        return Vec::new();
    }
    let step = stroke.radius * 0.5;
    let mut out: Vec<crate::rocks::WaterIntent> = Vec::new();
    for d in &stroke.dabs {
        let far = out
            .last()
            .is_none_or(|w| ((d[0] - w.center[0]).powi(2) + (d[1] - w.center[1]).powi(2)).sqrt() >= step);
        if far {
            out.push(crate::rocks::WaterIntent { center: *d, radius: stroke.radius * 0.7, level: water });
        }
    }
    out
}

/// Largest blade height scale the grass brush sets (× the look's blade length).
pub const GRASS_HEIGHT_MAX: f32 = 2.5;

/// Paintable ground materials (material brush). Grass erases paint back to the automatic rules; rock is never
/// painted (it follows the 35° rule, ADR-015).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaintMaterial {
    /// Erase paint (back to the automatic grass/dirt rules).
    Grass,
    /// Packed dirt.
    Dirt,
    /// Sand.
    Sand,
    /// Dark wet mud.
    Mud,
}

impl PaintMaterial {
    /// Layer index in [`Heightfield::paint`] (`None` for grass, which erases).
    pub fn layer(self) -> Option<usize> {
        match self {
            PaintMaterial::Grass => None,
            PaintMaterial::Dirt => Some(0),
            PaintMaterial::Sand => Some(1),
            PaintMaterial::Mud => Some(2),
        }
    }
}

/// Plants the plants brush places or removes (ADR-096). Where they may grow stays automatic: flowers where the grass
/// grows (not in winter), lily pads on still water deep enough, cattails in the shallows and on the wet bank edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlantKind {
    /// Meadow flowers (with the clover and ferns that share their list).
    Flowers,
    /// Cattails.
    Cattails,
    /// Lily pads.
    LilyPads,
}

impl PlantKind {
    /// Index in [`Heightfield::plants`].
    pub fn layer(self) -> usize {
        match self {
            PlantKind::Flowers => 0,
            PlantKind::Cattails => 1,
            PlantKind::LilyPads => 2,
        }
    }
}

/// Probability factor of a plants brush layer value `v` (-1..1) over a rule's base probability `p`: 0 keeps `p`,
/// -1 gives none, 1 gives `full` (the most the rule allows).
pub fn plant_bias(p: f32, v: f32, full: f32) -> f32 {
    let v = v.clamp(-1.0, 1.0);
    if v < 0.0 { p * (1.0 + v) } else { p + (full.max(p) - p) * v }
}

/// Terrace profile: flat treads, smooth steep risers taking `RISER` of each step.
pub fn terrace(h: f32, step: f32) -> f32 {
    const RISER: f32 = 0.3;
    let step = step.max(0.05);
    let k = (h / step).floor();
    let f = h / step - k;
    let t = ((f - (1.0 - RISER)) / RISER).clamp(0.0, 1.0);
    step * (k + t * t * (3.0 - 2.0 * t))
}

/// One brush stroke (intent).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrushStroke {
    /// Brush.
    pub brush: BrushKind,
    /// Radius (m).
    pub radius: f32,
    /// Strength per dab at the centre: metres for raise/lower/roughen, blend fraction (0..1) for smooth/flatten.
    pub strength: f32,
    /// Dab centres (world x, z), in application order.
    pub dabs: Vec<[f32; 2]>,
    /// Flat inner core as a fraction of the radius (0 = fully soft; 0.6 = plateau top with soft rim).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub hardness: f32,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// Dab spacing as a fraction of the radius: dense enough that a stroke is a smooth ridge, not beads.
pub const DAB_SPACING: f32 = 0.15;

/// Soft falloff: 1 at the centre, 0 at the rim, zero slope at both ends (smootherstep).
pub fn falloff(d: f32, radius: f32) -> f32 {
    falloff_hard(d, radius, 0.0)
}

/// Falloff with a flat core: 1 within `hardness * radius`, then smootherstep to 0 at the rim.
pub fn falloff_hard(d: f32, radius: f32, hardness: f32) -> f32 {
    let inner = radius * hardness.clamp(0.0, 0.95);
    let t = (1.0 - (d - inner) / (radius - inner).max(1e-4)).clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Pond pit profile (ADR-059): flat floor within `hardness * radius`, then a bank that is gentle at the rim and
/// steepens toward the floor (t², t linear from rim to core). The waterline (≈ 35 % of the depth down) falls on the
/// gentle part, so a default pond has a muddy bank, not a rock wall; the steep part is under water.
pub fn pond_bank(d: f32, radius: f32, hardness: f32) -> f32 {
    let inner = radius * hardness.clamp(0.0, 0.95);
    let t = (1.0 - (d - inner) / (radius - inner).max(1e-4)).clamp(0.0, 1.0);
    t * t
}

/// Resample a polyline at a fixed arc-length `spacing`, carrying `carry` (distance already travelled since the
/// last emitted dab) across calls so an interactive stroke built from many short mouse moves produces exactly the
/// same dabs as one long path. Returns the new dabs and the updated carry.
pub fn resample_path(points: &[[f32; 2]], spacing: f32, carry: f32) -> (Vec<[f32; 2]>, f32) {
    let spacing = spacing.max(1e-3);
    let mut out = Vec::new();
    let mut travelled = carry;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let seg = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        if seg <= 0.0 {
            continue;
        }
        let mut s = spacing - travelled;
        while s <= seg {
            let t = s / seg;
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            s += spacing;
        }
        travelled = seg - (s - spacing);
    }
    (out, travelled)
}

/// Inclusive grid rectangle (x0, z0, x1, z1) touched by an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    /// Min x sample.
    pub x0: usize,
    /// Min z sample.
    pub z0: usize,
    /// Max x sample.
    pub x1: usize,
    /// Max z sample.
    pub z1: usize,
}

impl DirtyRect {
    /// Union of two rectangles.
    pub fn union(self, o: DirtyRect) -> DirtyRect {
        DirtyRect {
            x0: self.x0.min(o.x0),
            z0: self.z0.min(o.z0),
            x1: self.x1.max(o.x1),
            z1: self.z1.max(o.z1),
        }
    }
}

/// Per-stroke state. Flatten/terrace blend from the heights at stroke start with a weight that accumulates per dab
/// but is capped by the largest falloff any dab of the stroke has given that sample. Holding still converges at the
/// centre while the shoulders stay soft, and the weight never decreases: capping by the *current* dab's falloff
/// pushed samples back down as a dragged brush moved on, leaving washboard ripples at the dab spacing.
#[derive(Clone, Debug)]
pub struct StrokeState {
    base: Vec<f32>,
    weight: Vec<f32>,
    reach: Vec<f32>,
}

impl Heightfield {
    /// Start a stroke (snapshot for capped brushes).
    pub fn begin_stroke(&self) -> StrokeState {
        StrokeState { base: self.h.clone(), weight: vec![0.0; self.h.len()], reach: vec![0.0; self.h.len()] }
    }

    /// Grid rectangle covering a disc, clamped to the field; `None` if it misses the field.
    fn disc_rect(&self, c: [f32; 2], r: f32) -> Option<DirtyRect> {
        let to_g = |w: f32, o: f32| (w - o) / self.cell;
        let (gx0, gx1) = (to_g(c[0] - r, self.origin[0]).floor(), to_g(c[0] + r, self.origin[0]).ceil());
        let (gz0, gz1) = (to_g(c[1] - r, self.origin[1]).floor(), to_g(c[1] + r, self.origin[1]).ceil());
        let max = (self.n - 1) as f32;
        if gx1 < 0.0 || gz1 < 0.0 || gx0 > max || gz0 > max {
            return None;
        }
        Some(DirtyRect {
            x0: gx0.max(0.0) as usize,
            z0: gz0.max(0.0) as usize,
            x1: gx1.min(max) as usize,
            z1: gz1.min(max) as usize,
        })
    }

    /// Apply one dab of `stroke`'s brush at `c` (stroke state from [`Heightfield::begin_stroke`]).
    /// Returns the touched rectangle.
    pub fn apply_dab(
        &mut self,
        state: &mut StrokeState,
        stroke: &BrushStroke,
        c: [f32; 2],
    ) -> Option<DirtyRect> {
        if matches!(stroke.brush, BrushKind::Water { .. }) {
            return None; // whole-path brush: `apply_water`
        }
        let r = stroke.radius.max(self.cell);
        let rect = self.disc_rect(c, r)?;
        let n = self.n;
        // Smooth reads the pre-dab heights: a 5x5 box blur scaled to the radius (at least one cell).
        let blur_step = ((r * 0.2) / self.cell).round().max(1.0) as isize;
        let before = if matches!(stroke.brush, BrushKind::Smooth) { Some(self.h.clone()) } else { None };
        for z in rect.z0..=rect.z1 {
            for x in rect.x0..=rect.x1 {
                let wx = self.origin[0] + x as f32 * self.cell;
                let wz = self.origin[1] + z as f32 * self.cell;
                let d = ((wx - c[0]).powi(2) + (wz - c[1]).powi(2)).sqrt();
                let f = match stroke.brush {
                    BrushKind::Pond { .. } => pond_bank(d, r, stroke.hardness),
                    _ => falloff_hard(d, r, stroke.hardness),
                };
                if f <= 0.0 {
                    continue;
                }
                let i = z * n + x;
                if let BrushKind::Paint { material } = stroke.brush {
                    // Painted weight rises towards 1 for the material; the others fade by the same amount, so layers
                    // never sum past 1 and repainting replaces cleanly.
                    if self.paint.len() != self.h.len() {
                        self.paint = vec![[0.0; 3]; self.h.len()];
                    }
                    let a = (stroke.strength * f).clamp(0.0, 1.0);
                    let p = &mut self.paint[i];
                    for (k, w) in p.iter_mut().enumerate() {
                        *w = if material.layer() == Some(k) { *w + (1.0 - *w) * a } else { *w * (1.0 - a) };
                    }
                    continue;
                }
                if let BrushKind::Plants { plant, amount } = stroke.brush {
                    if self.plants.len() != self.h.len() {
                        self.plants = vec![[0.0; 3]; self.h.len()];
                    }
                    let a = (stroke.strength * f).clamp(0.0, 1.0);
                    let v = &mut self.plants[i][plant.layer()];
                    *v += (amount.clamp(-1.0, 1.0) - *v) * a;
                    continue;
                }
                if let BrushKind::Grass { height, density } = stroke.brush {
                    // Like paint: each dab moves the layer toward the target by strength × falloff.
                    if self.grass.len() != self.h.len() {
                        self.grass = vec![[1.0, 1.0]; self.h.len()];
                    }
                    let a = (stroke.strength * f).clamp(0.0, 1.0);
                    let g = &mut self.grass[i];
                    g[0] += (height.clamp(0.0, GRASS_HEIGHT_MAX) - g[0]) * a;
                    g[1] += (density.clamp(0.0, 1.0) - g[1]) * a;
                    continue;
                }
                let h = self.h[i];
                self.h[i] = match stroke.brush {
                    BrushKind::Raise => h + stroke.strength * f,
                    BrushKind::Lower => h - stroke.strength * f,
                    BrushKind::Flatten { height } => {
                        let cap = &mut state.reach[i];
                        *cap = cap.max(f);
                        let w = &mut state.weight[i];
                        *w = (*w + (1.0 - *w) * (stroke.strength * f).clamp(0.0, 1.0)).min(*cap);
                        state.base[i] + (height - state.base[i]) * *w
                    }
                    BrushKind::Terrace { step } => {
                        let cap = &mut state.reach[i];
                        *cap = cap.max(f);
                        let w = &mut state.weight[i];
                        *w = (*w + (1.0 - *w) * (stroke.strength * f).clamp(0.0, 1.0)).min(*cap);
                        let b = state.base[i];
                        b + (terrace(b, step) - b) * *w
                    }
                    BrushKind::Ramp { from, to } => {
                        let cap = &mut state.reach[i];
                        *cap = cap.max(f);
                        let w = &mut state.weight[i];
                        *w = (*w + (1.0 - *w) * (stroke.strength * f).clamp(0.0, 1.0)).min(*cap);
                        let b = state.base[i];
                        b + (ramp_height(from, to, wx, wz) - b) * *w
                    }
                    BrushKind::Pond { floor, .. } => {
                        let cap = &mut state.reach[i];
                        *cap = cap.max(f);
                        let w = &mut state.weight[i];
                        *w = (*w + (1.0 - *w) * (stroke.strength * f).clamp(0.0, 1.0)).min(*cap);
                        let b = state.base[i];
                        b + (floor.min(b) - b) * *w
                    }
                    BrushKind::Paint { .. }
                    | BrushKind::Grass { .. }
                    | BrushKind::Plants { .. }
                    | BrushKind::Water { .. } => h,
                    BrushKind::Roughen { seed } => {
                        let k = 1.0 / (r * 0.35).max(self.cell * 2.0);
                        h + stroke.strength * f * fbm2(wx * k, wz * k, seed, 3, 2.0, 0.5)
                    }
                    BrushKind::Smooth => {
                        let src = before.as_deref().unwrap_or(&self.h);
                        let at = |dx: isize, dz: isize| {
                            let cx = (x as isize + dx).clamp(0, n as isize - 1) as usize;
                            let cz = (z as isize + dz).clamp(0, n as isize - 1) as usize;
                            src[cz * n + cx]
                        };
                        let mut sum = 0.0;
                        for dz in -2..=2 {
                            for dx in -2..=2 {
                                sum += at(dx * blur_step, dz * blur_step);
                            }
                        }
                        h + (sum / 25.0 - h) * (stroke.strength * f).clamp(0.0, 1.0)
                    }
                };
            }
        }
        Some(rect)
    }

    /// Apply every dab of a stroke (and register a pond's water). Returns the union of touched rectangles.
    pub fn apply_stroke(&mut self, stroke: &BrushStroke) -> Option<DirtyRect> {
        if let BrushKind::Water { .. } = stroke.brush {
            return self.apply_water(stroke);
        }
        let mut state = self.begin_stroke();
        let mut dirty: Option<DirtyRect> = None;
        for &c in &stroke.dabs {
            if let Some(r) = self.apply_dab(&mut state, stroke, c) {
                dirty = Some(dirty.map_or(r, |d| d.union(r)));
            }
        }
        self.features.water.extend(stroke_water(stroke));
        dirty
    }

    /// Lay out a water stroke over the current ground, dig it and register the body (ADR-061). Returns the touched
    /// rectangle. The editor calls this again from the restored heights while the path grows.
    pub fn apply_water(&mut self, stroke: &BrushStroke) -> Option<DirtyRect> {
        let BrushKind::Water { depth } = stroke.brush else { return None };
        let body =
            crate::water_body::WaterBody::layout(self, &stroke.dabs, stroke.radius, depth, stroke.hardness)?;
        let dirty = self.carve_body(&body);
        let mut body = body;
        body.build_lookup(self);
        self.features.bodies.push(body);
        dirty
    }

    /// Put a rectangle back to the stroke's starting heights and clear its accumulated weights (a stroke that is
    /// re-applied from scratch while it is being edited, like the ramp whose end follows the cursor).
    pub fn restore_stroke(&mut self, state: &mut StrokeState, rect: DirtyRect) {
        for z in rect.z0..=rect.z1 {
            let row = z * self.n;
            for i in row + rect.x0..=row + rect.x1 {
                self.h[i] = state.base[i];
                state.weight[i] = 0.0;
                state.reach[i] = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plants_layer_is_untouched_ground_until_brushed() {
        let mut hf = Heightfield::flat(41, 0.5, [-10.0, -10.0]);
        assert_eq!(hf.plants_at(0.0, 0.0), [0.0; 3]);
        assert!(hf.flower_rect([0, 0, 40, 40]).iter().all(|&b| b == 128), "0 encodes exactly");
        let stroke = |amount| BrushStroke {
            brush: BrushKind::Plants { plant: PlantKind::Flowers, amount },
            radius: 3.0,
            strength: 1.0,
            dabs: vec![[0.0, 0.0]; 4],
            hardness: 0.5,
        };
        hf.apply_stroke(&stroke(1.0));
        let p = hf.plants_at(0.0, 0.0);
        assert!(p[0] > 0.99 && p[1] == 0.0 && p[2] == 0.0, "{p:?}");
        assert_eq!(hf.plants_at(8.0, 8.0), [0.0; 3], "outside the brush");
        assert_eq!(hf.flower_rect([20, 20, 20, 20]), vec![255]);
        hf.apply_stroke(&stroke(-1.0));
        assert!(hf.plants_at(0.0, 0.0)[0] < -0.99);
        assert_eq!(hf.flower_rect([20, 20, 20, 20]), vec![1]);
        assert!(hf.h.iter().all(|&h| h == 0.0), "heights unchanged");
        assert_eq!(plant_bias(0.2, 0.0, 0.7), 0.2);
        assert_eq!(plant_bias(0.2, -1.0, 0.7), 0.0);
        assert!((plant_bias(0.2, 1.0, 0.7) - 0.7).abs() < 1e-6);
    }
    use crate::TerrainSpec;

    fn flat() -> Heightfield {
        Heightfield::flat(81, 0.5, [-20.0, -20.0])
    }

    fn stroke(brush: BrushKind, dabs: Vec<[f32; 2]>) -> BrushStroke {
        BrushStroke { brush, radius: 4.0, strength: 0.2, dabs, hardness: 0.0 }
    }

    #[test]
    fn resample_is_independent_of_event_chunking() {
        let path = [[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [10.0, 4.0]];
        let (whole, _) = resample_path(&path, 0.6, 0.0);
        // Same path fed as many short segments with carry, like mouse events.
        let mut chunked = Vec::new();
        let mut carry = 0.0;
        for w in path.windows(2) {
            let (d, c) = resample_path(w, 0.6, carry);
            chunked.extend(d);
            carry = c;
        }
        assert_eq!(whole.len(), chunked.len());
        for (a, b) in whole.iter().zip(&chunked) {
            assert!((a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4);
        }
        // Spacing is uniform along the path (total length 14).
        assert_eq!(whole.len(), (14.0f32 / 0.6) as usize);
    }

    #[test]
    fn raise_is_soft_and_bounded() {
        let mut hf = flat();
        hf.apply_stroke(&stroke(BrushKind::Raise, vec![[0.0, 0.0]])).unwrap();
        assert!((hf.sample(0.0, 0.0) - 0.2).abs() < 1e-5);
        assert!(hf.sample(4.5, 0.0).abs() < 1e-6, "outside the radius untouched");
        let mid = hf.sample(2.0, 0.0);
        assert!(mid > 0.0 && mid < 0.2, "soft falloff {mid}");
    }

    #[test]
    fn lower_undoes_raise_and_smooth_reduces_relief() {
        let mut hf = flat();
        hf.apply_stroke(&stroke(BrushKind::Raise, vec![[0.0, 0.0]; 5])).unwrap();
        let peak = hf.sample(0.0, 0.0);
        hf.apply_stroke(&stroke(BrushKind::Smooth, vec![[0.0, 0.0]; 3])).unwrap();
        assert!(hf.sample(0.0, 0.0) < peak, "smooth lowers a peak");
        let mut hf2 = flat();
        hf2.apply_stroke(&stroke(BrushKind::Raise, vec![[1.0, 1.0]; 3])).unwrap();
        hf2.apply_stroke(&stroke(BrushKind::Lower, vec![[1.0, 1.0]; 3])).unwrap();
        assert!(hf2.h.iter().all(|v| v.abs() < 1e-5));
    }

    #[test]
    fn flatten_converges_to_target() {
        let spec = TerrainSpec { size_m: 40.0, cell_m: 0.5, flat_radius_m: 0.0, ..Default::default() };
        let mut hf = Heightfield::generate(&spec);
        let s = BrushStroke {
            brush: BrushKind::Flatten { height: 1.5 },
            radius: 5.0,
            strength: 0.5,
            dabs: vec![[0.0, 0.0]; 40],
            hardness: 0.0,
        };
        hf.apply_stroke(&s).unwrap();
        assert!((hf.sample(0.0, 0.0) - 1.5).abs() < 0.01);
    }

    #[test]
    fn flatten_never_makes_a_rim_cliff() {
        let mut hf = flat();
        let s = BrushStroke {
            brush: BrushKind::Flatten { height: 3.0 },
            radius: 8.0,
            strength: 0.5,
            dabs: vec![[0.0, 0.0]; 200],
            hardness: 0.0,
        };
        hf.apply_stroke(&s).unwrap();
        // Weight is capped by the falloff: height at 0.75 R stays at falloff(0.75 R) * 3, not 3.
        let expect = falloff(6.0, 8.0) * 3.0;
        assert!((hf.sample(6.0, 0.0) - expect).abs() < 0.05, "{} vs {expect}", hf.sample(6.0, 0.0));
        assert!((hf.sample(0.0, 0.0) - 3.0).abs() < 1e-3);
    }

    #[test]
    fn ramp_follows_the_line_between_its_ends() {
        let mut hf = flat();
        let (from, to) = ([-10.0, 0.0, 0.0], [10.0, 4.0, 0.0]);
        let s = BrushStroke {
            brush: BrushKind::Ramp { from, to },
            radius: 4.0,
            strength: 0.6,
            dabs: segment_dabs([-10.0, 0.0], [10.0, 0.0], 0.6),
            hardness: 0.5,
        };
        hf.apply_stroke(&s).unwrap();
        for x in [-6.0f32, 0.0, 6.0] {
            let want = (x + 10.0) / 20.0 * 4.0;
            assert!((hf.sample(x, 0.0) - want).abs() < 0.05, "x {x}: {} vs {want}", hf.sample(x, 0.0));
        }
        assert!(hf.sample(0.0, 4.5).abs() < 1e-6, "outside the ramp untouched");
    }

    #[test]
    fn pond_only_lowers_and_registers_water() {
        let mut hf = flat();
        hf.apply_stroke(&stroke(BrushKind::Raise, vec![[6.0, 0.0]; 10])).unwrap();
        let bump = hf.sample(6.0, 0.0);
        let s = BrushStroke {
            brush: BrushKind::Pond { floor: -1.0, water: -0.4 },
            radius: 5.0,
            strength: 0.5,
            dabs: vec![[0.0, 0.0]; 30],
            hardness: 0.5,
        };
        hf.apply_stroke(&s).unwrap();
        assert!((hf.sample(0.0, 0.0) + 1.0).abs() < 0.01, "flat floor");
        assert!(hf.h.iter().all(|&v| v <= bump + 1e-6), "never raises");
        assert_eq!(hf.features.water.len(), 1, "a pond stamped in place is one disc");
        assert!((hf.features.water[0].level + 0.4).abs() < 1e-6);
    }

    #[test]
    fn dragged_pond_water_follows_the_stroke() {
        let s = BrushStroke {
            brush: BrushKind::Pond { floor: -1.0, water: -0.4 },
            radius: 4.0,
            strength: 0.5,
            dabs: segment_dabs([-10.0, 0.0], [10.0, 0.0], 0.6),
            hardness: 0.5,
        };
        let w = stroke_water(&s);
        assert!(w.len() >= 8, "{} discs", w.len()); // one per ~half radius of travel (dab-aligned)
        assert!(w.iter().all(|d| d.center[1] == 0.0 && (d.radius - 2.8).abs() < 1e-6));
    }

    #[test]
    fn paint_replaces_layers_and_grass_erases() {
        let mut hf = flat();
        let paint = |m| BrushStroke {
            brush: BrushKind::Paint { material: m },
            radius: 4.0,
            strength: 0.5,
            dabs: vec![[0.0, 0.0]; 20],
            hardness: 0.5,
        };
        hf.apply_stroke(&paint(PaintMaterial::Sand)).unwrap();
        let i = 40 * hf.n + 40; // the centre sample
        assert!(hf.paint[i][1] > 0.99 && hf.h.iter().all(|v| *v == 0.0), "sand painted, heights untouched");
        hf.apply_stroke(&paint(PaintMaterial::Mud)).unwrap();
        assert!(hf.paint[i][2] > 0.99 && hf.paint[i][1] < 0.01, "repaint replaces");
        assert!(hf.paint.iter().all(|p| p.iter().sum::<f32>() <= 1.0 + 1e-4));
        hf.apply_stroke(&paint(PaintMaterial::Grass)).unwrap();
        assert!(hf.paint[i].iter().all(|w| *w < 0.01), "grass erases");
    }

    #[test]
    fn restore_resets_a_stroke() {
        let mut hf = flat();
        let s = stroke(BrushKind::Flatten { height: 2.0 }, Vec::new());
        let mut st = hf.begin_stroke();
        let r = hf.apply_dab(&mut st, &s, [0.0, 0.0]).unwrap();
        assert!(hf.sample(0.0, 0.0) > 0.0);
        hf.restore_stroke(&mut st, r);
        assert!(hf.h.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn terrace_has_flat_treads_and_is_monotonic() {
        let mut prev = f32::MIN;
        for i in 0..400 {
            let h = -4.0 + i as f32 * 0.02;
            let t = terrace(h, 1.0);
            assert!(t >= prev - 1e-6, "monotonic at {h}");
            prev = t;
        }
        // Treads: most of each step maps to its floor.
        assert!((terrace(2.3, 1.0) - 2.0).abs() < 1e-6 && (terrace(2.65, 1.0) - 2.0).abs() < 1e-6);
        assert!((terrace(3.0, 1.0) - 3.0).abs() < 1e-5);
    }

    #[test]
    fn replay_is_bit_identical_and_misses_are_harmless() {
        let spec = TerrainSpec { size_m: 40.0, ..Default::default() };
        let strokes = [
            stroke(BrushKind::Roughen { seed: 7 }, vec![[2.0, 3.0], [3.0, 3.0]]),
            stroke(BrushKind::Raise, vec![[-5.0, 0.0], [-4.0, 0.5]]),
            stroke(BrushKind::Raise, vec![[500.0, 500.0]]), // off the field
        ];
        let run = || {
            let mut hf = Heightfield::generate(&spec);
            for s in &strokes {
                hf.apply_stroke(s);
            }
            hf.h
        };
        let (a, b) = (run(), run());
        assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
        assert!(a.iter().all(|v| v.is_finite()));
    }
}

#[cfg(test)]
mod drag_regression {
    use super::*;

    /// Total variation of height along a circle around the (rotationally symmetric) test mound. A circular drag
    /// should leave it near zero; scallops at the dab spacing make it large.
    fn ring_variation(hf: &Heightfield, r: f32) -> f32 {
        let k = 720;
        let at = |i: usize| {
            let a = i as f32 / k as f32 * std::f32::consts::TAU;
            hf.sample(r * a.cos(), r * a.sin())
        };
        (0..k).map(|i| (at(i + 1) - at(i)).abs()).sum()
    }

    fn drag(brush: BrushKind) -> (f32, f32) {
        let mut hf = Heightfield::flat(241, 0.25, [-30.0, -30.0]);
        let raise = BrushStroke {
            brush: BrushKind::Raise,
            radius: 8.0,
            strength: 0.14,
            dabs: vec![[0.0, 0.0]; 40],
            hardness: 0.0,
        };
        hf.apply_stroke(&raise);
        let path: Vec<[f32; 2]> = (0..=40)
            .map(|i| {
                let a = i as f32 / 40.0 * std::f32::consts::TAU;
                [6.0 * a.cos(), 6.0 * a.sin()]
            })
            .collect();
        let mut dabs = vec![path[0]];
        dabs.extend(resample_path(&path, 8.0 * DAB_SPACING, 0.0).0);
        hf.apply_stroke(&BrushStroke { brush, radius: 8.0, strength: 1.2, dabs, hardness: 0.55 });
        (ring_variation(&hf, 6.0), ring_variation(&hf, 11.0))
    }

    #[test]
    fn dragged_flatten_and_terrace_stay_smooth() {
        // A dragged stroke must not leave washboard ripples (user report 2026-11-17). The old per-dab cap measured
        // 6.4 m (path) / 16.7 m (rim) of total variation along these 720-sample rings; the fix 0.0 / 1.6 m (the rim
        // keeps ~2.5 cm scallops from the discrete dab envelope).
        for brush in [BrushKind::Flatten { height: 2.0 }, BrushKind::Terrace { step: 1.0 }] {
            let (path, rim) = drag(brush);
            println!("{brush:?}: ring variation path {path:.3} m, rim {rim:.3} m");
            assert!(path < 3.0 && rim < 3.0, "{brush:?} ripples: path {path}, rim {rim}");
        }
    }
}
