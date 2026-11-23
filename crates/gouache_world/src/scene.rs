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
    /// Default look.
    #[serde(default)]
    pub look: Look,
}

impl SceneDoc {
    /// Building pads (footprint, skirt width) of every primitive that conforms the terrain.
    pub fn pads(&self) -> Vec<(Footprint, f32)> {
        self.primitives.iter().filter_map(Primitive::conform_pad).collect()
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
