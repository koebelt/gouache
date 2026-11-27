//! Building tool (G8, ADR-099): one tool, a number of sides (1 = a round tower, 3 a triangle, 4 a rectangle, …). A
//! timber frame of the building follows the cursor; a click places it. A placed building is edited with gizmos: one
//! arrow per side (drag it in or out), one for the wall height, one for its level (up into the air or down into the
//! ground), one on the roof's apex for the roof height, one out of the slope for its curvature (convex/concave) and,
//! on a gable, one on the ridge end to hip its ends back (the roof then slopes every way). Buildings are laid like walls (`BuildingIntent::wall`): the same bricks, roof tiles and spring-in.

use glam::{Vec2, Vec3};
use gouache_world::BuildingIntent;

use super::{Edit, Sculptor};

/// A building gizmo: which value an arrow drags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// Side `i`: in or out.
    Side(usize),
    /// Wall height.
    Height,
    /// Level of the base (elevation).
    Level,
    /// Roof height (its rise above the eaves; stored as the roof's pitch).
    Roof,
    /// Roof curvature: out of the slope half way up, out = convex, in = concave (stored as `RoofIntent::curve`).
    Curve,
    /// A gable's ends sloping back (in along the ridge from its end: 0 = gable, 1 = the roof slopes every way).
    Hip,
}

/// Range of a side's distance from the centre (m).
pub const EXTENT: [f32; 2] = [1.0, 12.0];
/// Range of a building's wall height (m).
pub const HEIGHT: [f32; 2] = [1.0, 14.0];
/// Range of a building's elevation (m).
pub const ELEVATION: [f32; 2] = [-6.0, 12.0];

/// A running gizmo drag: the building, the handle, its value when the drag started, and the buildings before it.
pub struct BuildingDrag {
    idx: usize,
    handle: Handle,
    v0: f32,
    /// Roof drags: the rise is `c + pitch * k` (linear in the pitch), so a rise maps back to a pitch.
    roof_line: (f32, f32),
    before: Vec<BuildingIntent>,
}

/// Pitch range of a roof dragged by its gizmo (rise per metre).
pub const PITCH: [f32; 2] = [0.3, 4.0];

/// Whether `q` is inside polygon `p` (even-odd).
fn inside(p: &[[f32; 2]], q: Vec2) -> bool {
    let mut c = false;
    for i in 0..p.len() {
        let (a, b) = (Vec2::from(p[i]), Vec2::from(p[(i + 1) % p.len()]));
        if (a.y > q.y) != (b.y > q.y) && q.x < a.x + (q.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            c = !c;
        }
    }
    c
}

impl Sculptor {
    /// The roof over building `b` (none for a flat top) and its eave height.
    fn building_roof(&self, b: &BuildingIntent) -> Option<(gouache_buildings::roof::RoofPlan, f32)> {
        let (_, eave) = self.building_levels(b);
        gouache_buildings::roof::plan(&b.wall(), eave).map(|r| (r, eave))
    }

    /// Rise of building `b`'s roof above its eaves at `pitch` (None: no sloped roof).
    fn roof_rise(&self, b: &BuildingIntent, pitch: Option<f32>) -> Option<f32> {
        let mut b = b.clone();
        if pitch.is_some() {
            b.roof.pitch = pitch;
        }
        let (r, eave) = self.building_roof(&b)?;
        r.apex().map(|(_, top)| top - eave)
    }

    /// A new building at `p` with the tool's number of sides (not placed).
    pub fn building_preview(&self, p: Vec2) -> BuildingIntent {
        BuildingIntent::new([p.x, p.y], self.building_sides, self.building_yaw, 0)
    }

    /// Lowest and highest ground around building `b`'s footprint.
    pub fn building_ground(&self, b: &BuildingIntent) -> (f32, f32) {
        b.path().iter().fold((f32::MAX, f32::MIN), |(lo, hi), q| {
            let g = self.hf.sample(q[0], q[1]);
            (lo.min(g), hi.max(g))
        })
    }

    /// Base (level) and eave heights of building `b`.
    pub fn building_levels(&self, b: &BuildingIntent) -> (f32, f32) {
        let (lo, hi) = self.building_ground(b);
        (lo + b.elevation, hi + b.elevation + b.height)
    }

    /// Place a building at `p` (animated, undoable); it becomes the selected one.
    pub fn building_place(&mut self, p: Vec2) {
        self.anim_step(f32::INFINITY);
        let before = self.doc.buildings.clone();
        let seed = gouache_math::rng::hash_u32(
            (self.clock * 1000.0) as u32
                ^ 0xb11d
                ^ (self.doc.buildings.len() as u32).wrapping_mul(0x9e37_79b9),
        );
        let mut b = self.building_preview(p);
        b.seed = seed;
        self.doc.buildings.push(b);
        self.building_selected = Some(self.doc.buildings.len() - 1);
        self.buildings_changed(&before);
        self.redo.clear();
        self.history.push(Edit::Buildings(before));
        self.request_rebuild();
    }

    /// The building the ray from `o` along unit `d` meets first (before `max_t`): inside its footprint, between the
    /// ground and about the top of its roof.
    pub fn building_pick(&self, o: Vec3, d: Vec3, max_t: f32) -> Option<usize> {
        if self.doc.buildings.is_empty() {
            return None;
        }
        let shapes: Vec<(Vec<[f32; 2]>, f32, f32)> = self
            .doc
            .buildings
            .iter()
            .map(|b| {
                let (base, eave) = self.building_levels(b);
                let span = (0..b.sides.max(1) as usize).map(|i| b.extent(i)).fold(0.0, f32::max);
                (b.corners(), base - 0.3, eave + span * 2.2 + 0.5)
            })
            .collect();
        let mut t = 0.0;
        while t < max_t.min(400.0) {
            let p = o + d * t;
            let q = Vec2::new(p.x, p.z);
            for (i, (poly, lo, hi)) in shapes.iter().enumerate() {
                if p.y > *lo && p.y < *hi && inside(poly, q) {
                    return Some(i);
                }
            }
            t += 0.05;
        }
        None
    }

    /// The selected building.
    pub fn building_selected(&self) -> Option<usize> {
        self.building_selected.filter(|&i| i < self.doc.buildings.len())
    }

    /// Select a building (or none).
    pub fn select_building(&mut self, i: Option<usize>) {
        self.building_selected = i.filter(|&i| i < self.doc.buildings.len());
    }

    /// The gizmos of building `i`: (handle, where the arrow starts, its world direction). Side arrows stand out of
    /// each side half way up, the height arrow on top of the first side, the level arrow at the first corner's foot.
    pub fn building_handles(&self, i: usize) -> Vec<(Handle, Vec3, Vec3)> {
        let Some(b) = self.doc.buildings.get(i) else { return Vec::new() };
        let (base, eave) = self.building_levels(b);
        let c = Vec2::from(b.center);
        let mut out = Vec::new();
        let n = b.sides.max(1) as usize;
        let rings = if n == 1 { 4 } else { n };
        for k in 0..rings {
            let nrm = if n == 1 {
                let a = b.yaw_deg.to_radians() + std::f32::consts::TAU * k as f32 / 4.0;
                Vec2::new(a.cos(), a.sin())
            } else {
                Vec2::from(b.side_normal(k))
            };
            let side = if n == 1 { 0 } else { k };
            let q = c + nrm * (b.extent(side) + 0.5 * b.thickness + 0.1);
            out.push((
                Handle::Side(side),
                Vec3::new(q.x, 0.5 * (base + eave), q.y),
                Vec3::new(nrm.x, 0.0, nrm.y),
            ));
        }
        let n0 = Vec2::from(b.side_normal(0));
        let q = c + n0 * (b.extent(0) + 0.5 * b.thickness + 0.45);
        out.push((Handle::Height, Vec3::new(q.x, eave + 0.2, q.y), Vec3::Y));
        // The level arrow stands at the first corner, just outside, from the foot of the wall.
        let c0 = Vec2::from(b.corners()[0]);
        let q = c0 + (c0 - c).normalize_or(n0) * (0.5 * b.thickness + 0.45);
        let g = self.hf.sample(q.x, q.y).max(base);
        out.push((Handle::Level, Vec3::new(q.x, g + 0.1, q.y), Vec3::Y));
        // The roof arrow stands on the apex (the middle of a ridge, the tip of a cone).
        if let Some((at, top)) = self.building_roof(b).and_then(|(r, _)| r.apex()) {
            out.push((Handle::Roof, Vec3::new(at.x, top + 0.45, at.y), Vec3::Y));
        }
        // The curvature arrow stands out of the first slope half way up, square to it.
        if let Some((p, n)) = self.building_roof(b).and_then(|(r, _)| r.mid_slope()) {
            out.push((Handle::Curve, p + n * 0.25, n));
        }
        // Gables: the hip arrow lies on the ridge at its end, pointing in along it.
        if let Some((p, dir, _)) = self.building_roof(b).and_then(|(r, _)| r.ridge_end()) {
            out.push((Handle::Hip, p + Vec3::Y * 0.35, dir));
        }
        out
    }

    /// Start dragging handle `h` of building `i`.
    pub fn building_drag_begin(&mut self, i: usize, h: Handle) {
        self.anim_step(f32::INFINITY);
        let Some(b) = self.doc.buildings.get(i) else { return };
        let mut roof_line = (0.0, 1.0);
        let v0 = match h {
            Handle::Side(k) => b.extent(k),
            Handle::Height => b.height,
            Handle::Level => b.elevation,
            Handle::Roof => {
                let Some((r, _)) = self.building_roof(b) else { return };
                let p0 = r.pitch();
                let p1 = p0 + 0.5;
                let (Some(r0), Some(r1)) = (self.roof_rise(b, Some(p0)), self.roof_rise(b, Some(p1))) else {
                    return;
                };
                let k = ((r1 - r0) / (p1 - p0)).max(1e-3);
                roof_line = (r0 - p0 * k, k);
                r0
            }
            Handle::Curve => {
                // Dragged as the bend at mid-slope (m): curve × the roof's curvature scale.
                let Some((r, _)) = self.building_roof(b) else { return };
                let k = r.curve_scale().max(1e-3);
                roof_line = (0.0, k);
                r.curve() * k
            }
            Handle::Hip => {
                // Dragged as how far the ridge end moves in (m): the hip × its full retreat.
                let Some((r, _)) = self.building_roof(b) else { return };
                let (Some(hip), Some((_, _, full))) = (r.hip(), r.ridge_end()) else { return };
                roof_line = (0.0, full.max(0.1));
                hip * full.max(0.1)
            }
        };
        self.redo.clear();
        self.building_drag =
            Some(BuildingDrag { idx: i, handle: h, v0, roof_line, before: self.doc.buildings.clone() });
    }

    /// The dragged value when the drag started.
    pub fn building_drag_start(&self) -> Option<f32> {
        self.building_drag.as_ref().map(|d| d.v0)
    }

    /// Set the dragged value (clamped); bricks spring in or shrink away.
    pub fn building_drag_to(&mut self, v: f32) {
        let Some(d) = &self.building_drag else { return };
        let (i, h, (c, k)) = (d.idx, d.handle, d.roof_line);
        let before = self.doc.buildings.clone();
        let Some(b) = self.doc.buildings.get_mut(i) else { return };
        match h {
            Handle::Side(k) => {
                let n = b.sides.max(1) as usize;
                b.extents.resize(n, b.extent(0));
                b.extents[k.min(n - 1)] = v.clamp(EXTENT[0], EXTENT[1]);
            }
            Handle::Height => b.height = v.clamp(HEIGHT[0], HEIGHT[1]),
            Handle::Level => b.elevation = v.clamp(ELEVATION[0], ELEVATION[1]),
            Handle::Roof => b.roof.pitch = Some(((v - c) / k).clamp(PITCH[0], PITCH[1])),
            Handle::Curve => {
                b.roof.curve = (v / k).clamp(gouache_world::ROOF_CURVE[0], gouache_world::ROOF_CURVE[1]);
            }
            Handle::Hip => b.roof.hip = (v / k).clamp(0.0, 1.0),
        }
        if self.doc.buildings != before {
            self.buildings_changed(&before);
        }
    }

    /// End the gizmo drag: one history entry.
    pub fn building_drag_end(&mut self) {
        if let Some(d) = self.building_drag.take()
            && d.before != self.doc.buildings
        {
            self.history.push(Edit::Buildings(d.before));
            self.request_rebuild();
        }
    }

    /// Delete the selected building (animated, undoable).
    pub fn delete_selected_building(&mut self) {
        let Some(i) = self.building_selected() else { return };
        self.anim_step(f32::INFINITY);
        let before = self.doc.buildings.clone();
        self.doc.buildings.remove(i);
        self.building_selected = None;
        self.buildings_changed(&before);
        self.redo.clear();
        self.history.push(Edit::Buildings(before));
        self.request_rebuild();
    }

    /// Undo/redo of a building edit: swap the buildings back (animated).
    pub(super) fn buildings_swap(&mut self, buildings: Vec<BuildingIntent>) -> Vec<BuildingIntent> {
        let now = std::mem::replace(&mut self.doc.buildings, buildings);
        self.buildings_changed(&now);
        self.building_selected = self.building_selected();
        self.request_rebuild();
        now
    }

    /// Re-lay after the buildings changed from `before` (animated); the grass around old and new footprints follows.
    fn buildings_changed(&mut self, before: &[BuildingIntent]) {
        self.walls_sync_all(true);
        let rects: Vec<[f32; 4]> = before
            .iter()
            .chain(self.doc.buildings.iter())
            .map(|b| {
                let m = b.thickness + gouache_world::WALL_GRASS_SKIRT + 0.5;
                let c = b.corners();
                let (lo, hi) = c.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |m, q| {
                    (m.0.min(Vec2::from(*q)), m.1.max(Vec2::from(*q)))
                });
                [lo.x - m, lo.y - m, hi.x + m, hi.y + m]
            })
            .collect();
        for r in rects {
            self.grass_world_dirty(r);
        }
    }
}
