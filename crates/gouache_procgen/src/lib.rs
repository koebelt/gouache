//! Deterministic procedural generation (terrain, noise). No GPU.

pub mod brush;
pub mod noise;
pub mod rocks;
pub mod terrain;

pub use brush::{BrushKind, BrushStroke, DirtyRect, PaintMaterial};
pub use rocks::{PathIntent, RockSample, RockSpec, TerrainFeatures, WaterIntent};
pub use terrain::{Heightfield, TerrainSpec};
