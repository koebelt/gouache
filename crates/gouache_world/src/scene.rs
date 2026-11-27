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
    /// The path is a closed loop (its last point joins its first; the first point is not repeated) (G8).
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Roof over a closed loop (G8, ADR-099): the loop is a building — its top is level and the roof is derived
    /// from the footprint. `None`: an enclosure (terrain-following, crenellated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roof: Option<RoofIntent>,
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
}

impl Default for RoofIntent {
    fn default() -> Self {
        Self { kind: RoofKind::Auto, pitch: None, overhang: default_overhang() }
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

/// A closed loop at least this tall (m) is a building and gets a roof (unless its roof intent is `Flat`).
pub const BUILDING_MIN_HEIGHT: f32 = 2.2;

impl WallIntent {
    /// The path's segments, the closing one of a loop included.
    pub fn segments(&self) -> impl Iterator<Item = ([f32; 2], [f32; 2])> + '_ {
        let closing = match (self.closed && self.path.len() > 2, self.path.first(), self.path.last()) {
            (true, Some(a), Some(b)) => Some((*b, *a)),
            _ => None,
        };
        self.path.windows(2).map(|w| (w[0], w[1])).chain(closing)
    }

    /// The roof over this wall, by rule: only a closed loop has one; its own intent if it has one, otherwise the
    /// default roof when the loop is tall enough to be a building (G8, ADR-099). `Flat` means no slopes (a level,
    /// crenellated top).
    pub fn roof_intent(&self) -> Option<RoofIntent> {
        if !self.closed || self.path.len() < 3 {
            return None;
        }
        self.roof.or_else(|| (self.height >= BUILDING_MIN_HEIGHT).then(RoofIntent::default))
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
        pads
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
