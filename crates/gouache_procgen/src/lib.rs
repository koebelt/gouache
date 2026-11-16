//! Deterministic procedural generation (terrain, noise). No GPU.

pub mod brush;
pub mod noise;
pub mod terrain;

pub use brush::{BrushKind, BrushStroke, DirtyRect};
pub use terrain::{Heightfield, TerrainSpec};
