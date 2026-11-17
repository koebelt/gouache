//! Headless terrain queries for placement rules and the editor (no GPU; server-reusable, MASTER_SPEC §9).

use gouache_procgen::{Heightfield, RockSample};

use crate::SceneDoc;

/// Queries against a scene's evaluated terrain.
pub struct TerrainQuery<'a> {
    doc: &'a SceneDoc,
    hf: &'a Heightfield,
}

impl<'a> TerrainQuery<'a> {
    /// Wrap a scene and its evaluated heightfield (strokes replayed, features installed).
    pub fn new(doc: &'a SceneDoc, hf: &'a Heightfield) -> Self {
        Self { doc, hf }
    }

    /// Ground height at world (x, z).
    pub fn height(&self, x: f32, z: f32) -> f32 {
        self.hf.sample(x, z)
    }

    /// Rock mask at world (x, z): the same function the renderer uploads, so queries match the visible slabs.
    pub fn rock(&self, x: f32, z: f32) -> RockSample {
        self.hf.rock_at(&self.doc.terrain.rocks, x, z)
    }

    /// Whether (x, z) is rock: trees, plants, pebbles, gardens and props must avoid it (ROCKS_ON_SLOPES.md §8.6).
    pub fn is_rock(&self, x: f32, z: f32) -> bool {
        self.hf.is_rock(&self.doc.terrain.rocks, x, z)
    }

    /// How much (x, z) is covered by building pads (0..1, soft over each skirt): grass flattens and scatter thins
    /// where this is high (terrain conform hook for G3/G7).
    pub fn pad_coverage(&self, x: f32, z: f32) -> f32 {
        self.doc
            .primitives
            .iter()
            .filter_map(|p| p.conform_pad())
            .map(|(fp, margin)| fp.coverage(x, z, margin))
            .fold(0.0, f32::max)
    }
}
