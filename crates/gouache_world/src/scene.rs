//! Scene documents (JSON) and camera bookmarks.

use gouache_procgen::{BrushStroke, Footprint, TerrainFeatures, TerrainSpec};
use serde::{Deserialize, Serialize};

use crate::Look;

/// A parametric primitive placed in a test scene. Phase 1 replaces these with tool intents.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Primitive {
    /// Beveled box resting on the terrain (centre x/z, base offset from ground).
    RoundedBox {
        /// Centre x, z (m).
        at: [f32; 2],
        /// Lift above the terrain at the centre (m).
        #[serde(default)]
        lift: f32,
        /// Full size x, y, z (m).
        size: [f32; 3],
        /// Bevel radius (m).
        #[serde(default = "default_radius")]
        radius: f32,
        /// Yaw (degrees).
        #[serde(default)]
        yaw_deg: f32,
        /// sRGB colour.
        color: [f32; 3],
        /// Level the ground under the box (terrain conform hook, G7): skirt width (m). `None` = sit on the
        /// lowest ground under the footprint without editing the terrain.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conform: Option<f32>,
    },
    /// Stone wall along a curve (experiment b; becomes the G7 wall tool intent).
    StoneWall {
        /// Control points x, z (m).
        path: Vec<[f32; 2]>,
        /// Wall parameters.
        #[serde(default)]
        spec: WallSpec,
    },
}

impl Primitive {
    /// The ground pad this primitive levels: (footprint, skirt width), if it conforms the terrain.
    pub fn conform_pad(&self) -> Option<(Footprint, f32)> {
        match self {
            Primitive::RoundedBox { at, size, yaw_deg, conform: Some(margin), .. } => Some((
                Footprint { center: *at, half: [size[0] * 0.5, size[2] * 0.5], yaw_deg: *yaw_deg },
                *margin,
            )),
            _ => None,
        }
    }
}

fn default_radius() -> f32 {
    0.08
}

/// Wall parameters (intent).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WallSpec {
    /// Wall height above local ground (m).
    pub height: f32,
    /// Thickness (m).
    pub thickness: f32,
    /// Course height range (m).
    pub course_h: [f32; 2],
    /// Stone length range (m).
    pub stone_len: [f32; 2],
    /// Mortar gap (m).
    pub gap: f32,
    /// Base stone colour (sRGB).
    pub color: [f32; 3],
    /// Colour jitter (fraction).
    pub color_jitter: f32,
    /// Generator seed.
    pub seed: u64,
}

impl Default for WallSpec {
    fn default() -> Self {
        Self {
            height: 2.4,
            thickness: 0.7,
            course_h: [0.24, 0.36],
            stone_len: [0.35, 0.8],
            gap: 0.035,
            color: [0.86, 0.78, 0.60],
            color_jitter: 0.09,
            seed: 1,
        }
    }
}

/// A wall drawn with the wall tool (G7, ADR-097; intent: the bricks are laid deterministically at build time).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WallIntent {
    /// Base curve: world x, z control points (smoothed, about half a metre apart).
    pub path: Vec<[f32; 2]>,
    /// Height of the wall body above the local ground (m); the crenellations stand on top.
    #[serde(default = "default_wall_height")]
    pub height: f32,
    /// Thickness (m).
    #[serde(default = "default_wall_thickness")]
    pub thickness: f32,
    /// Brick seed.
    #[serde(default)]
    pub seed: u32,
    /// Arc length of the path's first point along the wall it was cut from (m; 0 for a drawn wall): the bricks
    /// of a cut piece stay where they were.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub s0: f32,
    /// The path is a closed loop (its last point joins its first; the first point is not repeated). Buildings are
    /// laid as closed walls (G8, [`BuildingIntent::wall`]); the wall tool draws open walls.
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Roof over a closed loop (G8, ADR-099): the loop is a building — its courses are level and the roof is
    /// derived from the footprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roof: Option<RoofIntent>,
    /// A building's lift off the ground (m; negative sinks it): its level base sits this far above the lowest ground
    /// around it.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub elevation: f32,
}

/// A building placed with the building tool (G8, ADR-099): a footprint of `sides` sides (1 = a round tower), each
/// side at its own distance from the centre, walls of `height` on a level base `elevation` above the ground, and a
/// roof. Bricks, tiles and roof are derived (laid as a closed [`WallIntent`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuildingIntent {
    /// Centre x, z (m).
    pub center: [f32; 2],
    /// Number of sides: 1 = round, otherwise 3..=8.
    pub sides: u32,
    /// Distance from the centre to each side's wall centre line (m); the radius of a round tower.
    pub extents: Vec<f32>,
    /// Turn of the first side's normal from +x (degrees).
    #[serde(default)]
    pub yaw_deg: f32,
    /// Wall height above the base (m).
    pub height: f32,
    /// Base above the lowest ground around the footprint (m; negative sinks the building).
    #[serde(default)]
    pub elevation: f32,
    /// Wall thickness (m).
    #[serde(default = "default_wall_thickness")]
    pub thickness: f32,
    /// Roof.
    #[serde(default)]
    pub roof: RoofIntent,
    /// Brick and tile seed.
    pub seed: u32,
}

/// Sides a building may have (besides 1, round).
pub const BUILDING_SIDES: [u32; 2] = [3, 8];

impl BuildingIntent {
    /// A new building: a round tower (`sides` = 1, radius 2.2 m, 5 m tall) or a regular polygon (3 m tall; a
    /// rectangle 8 × 6 m for four sides).
    pub fn new(center: [f32; 2], sides: u32, yaw_deg: f32, seed: u32) -> Self {
        let sides = Self::clamp_sides(sides);
        let (extents, height, thickness) = match sides {
            1 => (vec![2.2], 5.0, 0.5),
            4 => (vec![4.0, 3.0, 4.0, 3.0], 3.0, 0.42),
            n => (vec![3.2; n as usize], 3.0, 0.42),
        };
        Self {
            center,
            sides,
            extents,
            yaw_deg,
            height,
            elevation: 0.0,
            thickness,
            roof: RoofIntent::default(),
            seed,
        }
    }

    /// 1, or within [`BUILDING_SIDES`] (2 becomes 3).
    pub fn clamp_sides(sides: u32) -> u32 {
        if sides <= 1 { 1 } else { sides.clamp(BUILDING_SIDES[0], BUILDING_SIDES[1]) }
    }

    /// Outward unit normal (x, z) of side `i`.
    pub fn side_normal(&self, i: usize) -> [f32; 2] {
        let n = self.sides.max(1) as f32;
        let a = self.yaw_deg.to_radians() + std::f32::consts::TAU * i as f32 / n;
        [a.cos(), a.sin()]
    }

    /// Extent of side `i` (the first for a round tower), at least 1 m.
    pub fn extent(&self, i: usize) -> f32 {
        self.extents.get(i).or(self.extents.first()).copied().unwrap_or(3.0).max(1.0)
    }

    /// The corners of the footprint (wall centre line), counter-clockwise; for a round tower, points every ~0.5 m.
    pub fn corners(&self) -> Vec<[f32; 2]> {
        let [cx, cz] = self.center;
        if self.sides <= 1 {
            let r = self.extent(0);
            let n = ((std::f32::consts::TAU * r / 0.5).round() as usize).max(12);
            return (0..n)
                .map(|k| {
                    let a = self.yaw_deg.to_radians() + std::f32::consts::TAU * k as f32 / n as f32;
                    [cx + r * a.cos(), cz + r * a.sin()]
                })
                .collect();
        }
        let n = self.sides as usize;
        (0..n)
            .map(|i| {
                // Where side i meets side i + 1: p·n_i = e_i and p·n_j = e_j.
                let j = (i + 1) % n;
                let (a, b) = (self.side_normal(i), self.side_normal(j));
                let (ea, eb) = (self.extent(i), self.extent(j));
                let det = a[0] * b[1] - a[1] * b[0];
                let x = (ea * b[1] - eb * a[1]) / det;
                let z = (a[0] * eb - b[0] * ea) / det;
                [cx + x, cz + z]
            })
            .collect()
    }

    /// The footprint as a closed wall path: corners kept, sides resampled every ~0.5 m.
    pub fn path(&self) -> Vec<[f32; 2]> {
        let c = self.corners();
        if self.sides <= 1 {
            return c;
        }
        let mut out = Vec::new();
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            let k = (((b[0] - a[0]).hypot(b[1] - a[1]) / 0.5).round() as usize).max(1);
            for s in 0..k {
                let t = s as f32 / k as f32;
                out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            }
        }
        out
    }

    /// The closed wall the building is laid as.
    pub fn wall(&self) -> WallIntent {
        WallIntent {
            path: self.path(),
            height: self.height,
            thickness: self.thickness,
            seed: self.seed,
            s0: 0.0,
            closed: true,
            roof: Some(self.roof),
            elevation: self.elevation,
        }
    }
}

/// Shape family of a roof (G8, ADR-099).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoofKind {
    /// Chosen from the footprint: gable on rectangles, a steep cone on round towers, hips otherwise.
    #[default]
    Auto,
    /// Two slopes along the footprint's long axis; the end walls rise to the ridge.
    Gable,
    /// Every eave slopes (hip, pyramid, cone: straight-skeleton faces).
    Hip,
    /// No slopes: a crenellated parapet.
    Flat,
}

/// Roof intent over a closed wall loop (G8, ADR-099). Tiles, ridge caps and gable walls are derived.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoofIntent {
    /// Shape family.
    #[serde(default)]
    pub kind: RoofKind,
    /// Rise per metre inward from the eaves; `None` = from the footprint (steeper on towers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f32>,
    /// Eave overhang past the wall face (m).
    #[serde(default = "default_overhang")]
    pub overhang: f32,
    /// Curvature of the slopes, -4..4: negative sags them (concave, flaring eaves), positive bulges them (convex, up to
    /// a dome); eaves and apex stay where they are.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub curve: f32,
    /// A gable's ends sloping back (0 = upright gable ends, 1 = a full hip: the roof slopes every way).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub hip: f32,
}

/// Curvature range of a roof (`RoofIntent::curve`).
pub const ROOF_CURVE: [f32; 2] = [-4.0, 4.0];

impl Default for RoofIntent {
    fn default() -> Self {
        Self { kind: RoofKind::Auto, pitch: None, overhang: default_overhang(), curve: 0.0, hip: 0.0 }
    }
}

fn default_overhang() -> f32 {
    0.3
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_wall_height() -> f32 {
    1.4
}

fn default_wall_thickness() -> f32 {
    0.42
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

impl WallIntent {
    /// The path's segments, the closing one of a loop included.
    pub fn segments(&self) -> impl Iterator<Item = ([f32; 2], [f32; 2])> + '_ {
        let closing = match (self.closed && self.path.len() > 2, self.path.first(), self.path.last()) {
            (true, Some(a), Some(b)) => Some((*b, *a)),
            _ => None,
        };
        self.path.windows(2).map(|w| (w[0], w[1])).chain(closing)
    }

    /// The roof over this wall: only a closed loop (a building) has one. `Flat` means no slopes (a level,
    /// crenellated top).
    pub fn roof_intent(&self) -> Option<RoofIntent> {
        if !self.closed || self.path.len() < 3 { None } else { self.roof }
    }

    /// Ground footprints of the wall (one oriented rectangle per path segment, `margin` m wider on each side).
    pub fn footprints(&self, margin: f32) -> Vec<Footprint> {
        self.segments()
            .map(|(a, b)| [a, b])
            .filter_map(|w| {
                let (a, b) = (w[0], w[1]);
                let d = [b[0] - a[0], b[1] - a[1]];
                let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
                (len > 1e-4).then(|| Footprint {
                    center: [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5],
                    // Segments overlap a little so the footprint has no seams at bends.
                    half: [len * 0.5 + self.thickness * 0.25, self.thickness * 0.5 + margin],
                    yaw_deg: -d[1].atan2(d[0]).to_degrees(),
                })
            })
            .collect()
    }
}

/// A camera.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraSpec {
    /// Eye position (m).
    pub eye: [f32; 3],
    /// Look-at target (m).
    pub target: [f32; 3],
    /// Vertical field of view (degrees).
    pub fov_y_deg: f32,
}

/// A named camera + optional look overrides, committed as JSON under `bookmarks/`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bookmark {
    /// Name.
    pub name: String,
    /// Scene it belongs to.
    pub scene: String,
    /// Camera.
    pub camera: CameraSpec,
    /// Look overrides (falls back to the scene's look).
    #[serde(default)]
    pub look: Option<Look>,
}

/// A scene document.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SceneDoc {
    /// Scene name.
    pub name: String,
    /// Terrain base parameters.
    #[serde(default)]
    pub terrain: TerrainSpec,
    /// Sculpting strokes replayed in order over the procedural base (G2; intent, not heights).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terrain_edits: Vec<BrushStroke>,
    /// Paths and water (intent) that shape the terrain masks (rocks, ground material).
    #[serde(default)]
    pub features: TerrainFeatures,
    /// Placed primitives.
    #[serde(default)]
    pub primitives: Vec<Primitive>,
    /// Trees and bushes (G4, intent; grown deterministically at build time).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trees: Vec<gouache_procgen::TreeIntent>,
    /// Rocks placed one by one (ADR-089, intent; meshed deterministically at build time).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rocks: Vec<gouache_procgen::RockIntent>,
    /// Walls (G7, ADR-097).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub walls: Vec<WallIntent>,
    /// Buildings placed with the building tool (G8).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buildings: Vec<BuildingIntent>,
    /// Default look.
    #[serde(default)]
    pub look: Look,
}

/// Soft grass skirt around a wall's footprint (m).
pub const WALL_GRASS_SKIRT: f32 = 0.3;

impl SceneDoc {
    /// Building pads (footprint, skirt width) of every primitive that conforms the terrain.
    pub fn pads(&self) -> Vec<(Footprint, f32)> {
        let mut pads: Vec<(Footprint, f32)> =
            self.primitives.iter().filter_map(Primitive::conform_pad).collect();
        // Walls clear the grass under them with a short soft skirt (they do not level the ground).
        for w in &self.walls {
            pads.extend(w.footprints(0.04).into_iter().map(|f| (f, WALL_GRASS_SKIRT)));
        }
        for b in &self.buildings {
            pads.extend(b.wall().footprints(0.04).into_iter().map(|f| (f, WALL_GRASS_SKIRT)));
        }
        pads
    }

    /// Every wall to lay: the drawn walls, then the buildings' (G8).
    pub fn all_walls(&self) -> Vec<WallIntent> {
        self.walls.iter().cloned().chain(self.buildings.iter().map(BuildingIntent::wall)).collect()
    }

    /// Set the terrain palette's season from `look` (the effective look: a bookmark or CLI may override the scene's;
    /// ADR-031). Returns whether it changed (callers then recolour terrain and grass).
    pub fn sync_season(&mut self, look: &Look) -> bool {
        let w = look.season();
        let changed = self.terrain.season != w;
        self.terrain.season = w;
        changed
    }
}

#[cfg(test)]
mod building_tests {
    use super::*;

    #[test]
    fn building_footprints_follow_their_sides() {
        let b = BuildingIntent::new([10.0, -5.0], 4, 0.0, 1);
        let c = b.corners();
        assert_eq!(c.len(), 4);
        // 8 × 6 m about the centre.
        let (xs, zs): (Vec<f32>, Vec<f32>) = c.iter().map(|p| (p[0] - 10.0, p[1] + 5.0)).unzip();
        assert!((xs.iter().copied().fold(f32::MIN, f32::max) - 4.0).abs() < 1e-4);
        assert!((zs.iter().copied().fold(f32::MIN, f32::max) - 3.0).abs() < 1e-4);
        let t = BuildingIntent::new([0.0, 0.0], 3, 0.0, 1);
        assert_eq!(t.corners().len(), 3);
        // Every corner of a regular triangle is twice the side distance from the centre.
        for p in t.corners() {
            assert!((p[0].hypot(p[1]) - 2.0 * 3.2).abs() < 1e-3);
        }
        assert_eq!(BuildingIntent::clamp_sides(2), 3);
        assert_eq!(BuildingIntent::clamp_sides(40), 8);
        let w = b.wall();
        assert!(w.closed && w.roof_intent().is_some() && w.path.len() > 20);
    }
}
