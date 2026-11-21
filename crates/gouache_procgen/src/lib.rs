//! Deterministic procedural generation (terrain, noise). No GPU.

pub mod brush;
pub mod conform;
pub mod grass;
pub mod noise;
pub mod river;
pub mod rocks;
pub mod season;
pub mod terrain;
pub mod tree;
pub mod water;

pub use brush::{BrushKind, BrushStroke, DirtyRect, GRASS_HEIGHT_MAX, PaintMaterial};
pub use conform::Footprint;
pub use grass::{GrassSample, GrassSpec};
pub use river::RiverIntent;
pub use rocks::{PathIntent, RockSample, RockSpec, TerrainFeatures, WaterIntent};
pub use season::SeasonWeights;
pub use terrain::{Heightfield, TerrainSpec};
pub use tree::{LeafCluster, LitterLeaf, Species, TreeIntent, TreeMass, TreeModel, grow_tree};
pub use water::{WaterMesh, water_mesh};
