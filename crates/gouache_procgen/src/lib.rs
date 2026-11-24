//! Deterministic procedural generation (terrain, noise). No GPU.

pub mod boulder;
pub mod brush;
pub mod conform;
pub mod grass;
pub mod noise;
pub mod rocks;
pub mod season;
pub mod surface_warp;
pub mod terrain;
pub mod tree;
pub mod water;
pub mod water_body;
pub mod water_debris;
pub mod water_plants;
pub mod waterfall;

pub use boulder::{Boulder, BoulderLook, BoulderSpec, RockIntent};
pub use brush::{BrushKind, BrushStroke, DirtyRect, GRASS_HEIGHT_MAX, PaintMaterial, PlantKind};
pub use conform::Footprint;
pub use grass::{GrassSample, GrassSpec};
pub use rocks::{PathIntent, RockSample, RockSpec, TerrainFeatures, WaterIntent};
pub use season::SeasonWeights;
pub use terrain::{Heightfield, TerrainSpec};
pub use tree::{LeafCluster, LitterLeaf, Species, TreeIntent, TreeMass, TreeModel, grow_tree};
pub use water::{WaterMesh, water_mesh};
pub use water_body::{WaterBody, WaterHit};
