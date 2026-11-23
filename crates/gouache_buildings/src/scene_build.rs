//! Turn a [`SceneDoc`] into meshes (derived caches of intent).

use glam::Vec3;
use gouache_math::mesh::MeshData;
use gouache_procgen::Heightfield;
use gouache_world::{Primitive, SceneDoc};

use crate::primitives::{RoundedBox, rounded_box};

/// Generated geometry for a scene.
pub struct BuiltScene {
    /// Terrain heightfield (for queries and conforming).
    pub heightfield: Heightfield,
    /// All meshes (terrain first). Trees are separate (`trees`): the renderer draws and animates them per tree.
    pub meshes: Vec<MeshData>,
    /// Grown trees (bark + leaf clusters, ADR-032).
    pub trees: Vec<gouache_procgen::TreeModel>,
    /// Placed rocks (ADR-089), drawn with the rock material.
    pub rocks: MeshData,
    /// Boulders on cliffs (ADR-089).
    pub cliff: MeshData,
}

impl BuiltScene {
    /// Placed rocks and cliff boulders in one mesh (the renderer's boulder buffer).
    pub fn boulders(&self) -> MeshData {
        let mut m = self.rocks.clone();
        m.append(&self.cliff);
        m
    }

    /// Meshes for the GI volume: the rendered meshes plus a coarse sphere per leaf cluster (canopies occlude and
    /// bounce light; the cards themselves are GPU-only).
    pub fn volume_meshes(&self) -> Vec<MeshData> {
        let mut v = self.meshes.clone();
        v.push(self.boulders());
        for t in &self.trees {
            v.push(t.bark.clone());
            v.push(gouache_procgen::tree::cluster_proxies(&t.clusters));
        }
        v
    }
}

/// The scene's terrain: procedural base + replayed sculpting strokes, then the building pads (conform hooks):
/// each conforming primitive levels its footprint to the mean ground under it, with a soft skirt.
pub fn terrain(doc: &SceneDoc) -> Heightfield {
    let mut hf = Heightfield::generate(&doc.terrain);
    hf.features = doc.features.clone();
    for s in &doc.terrain_edits {
        hf.apply_stroke(s);
    }
    for (fp, margin) in doc.primitives.iter().filter_map(|p| p.conform_pad()) {
        let target = hf.footprint_height(&fp);
        hf.conform(&fp, target, margin);
    }
    stamp_trees(&mut hf, &doc.trees);
    hf
}

/// Re-stamp the canopy shade of `trees` onto the terrain (ADR-037).
pub fn stamp_trees(hf: &mut Heightfield, trees: &[gouache_procgen::TreeIntent]) {
    hf.clear_canopy();
    for t in trees {
        hf.stamp_canopy(t.at[0], t.at[1], gouache_procgen::tree::crown_radius(t));
    }
}

/// Whether any primitive levels the terrain (the editor then replays after each stroke so pads stay on top).
pub fn has_pads(doc: &SceneDoc) -> bool {
    doc.primitives.iter().any(|p| p.conform_pad().is_some())
}

/// The rock zone (x0, z0, x1, z1): the glade (`extent`) centred on the terrain (`None` when rocks are disabled).
pub fn rock_rect(doc: &SceneDoc, hf: &Heightfield) -> Option<[f32; 4]> {
    if !doc.terrain.rocks.enabled {
        return None;
    }
    // Snapped to the terrain grid so rock vertices sit exactly on terrain samples.
    let ext = (hf.n - 1) as f32 * hf.cell;
    let half = (doc.terrain.rocks.extent.min(ext) * 0.5).max(1.0);
    let (cx, cz) = (hf.origin[0] + ext * 0.5, hf.origin[1] + ext * 0.5);
    let snap = |v: f32, o: f32| o + ((v - o) / hf.cell).round() * hf.cell;
    Some([
        snap(cx - half, hf.origin[0]),
        snap(cz - half, hf.origin[1]),
        snap(cx + half, hf.origin[0]),
        snap(cz + half, hf.origin[1]),
    ])
}

/// Build every mesh of a scene deterministically.
pub fn build(doc: &SceneDoc) -> BuiltScene {
    build_with(doc, terrain(doc))
}

/// Build every mesh of a scene over an already-evaluated terrain (the editor keeps one live while sculpting).
pub fn build_with(doc: &SceneDoc, hf: Heightfield) -> BuiltScene {
    let mut meshes = vec![hf.mesh(&doc.terrain)];
    for p in &doc.primitives {
        match p {
            Primitive::RoundedBox { at, lift, size, radius, yaw_deg, color, .. } => {
                // Sit on the lowest terrain point under the footprint so it never floats.
                let hx = size[0] * 0.5;
                let hz = size[2] * 0.5;
                let mut ground = f32::MAX;
                for (dx, dz) in [(-hx, -hz), (hx, -hz), (-hx, hz), (hx, hz), (0.0, 0.0)] {
                    ground = ground.min(hf.sample(at[0] + dx, at[1] + dz));
                }
                let base = ground - 0.15 + lift;
                meshes.push(rounded_box(
                    &RoundedBox {
                        center: Vec3::new(at[0], base + size[1] * 0.5, at[1]),
                        half: Vec3::from(*size) * 0.5,
                        radius: *radius,
                        yaw: yaw_deg.to_radians(),
                        color: *color,
                        ground_y: ground,
                    },
                    3,
                ));
            }
            Primitive::StoneWall { path, spec } => {
                let pts: Vec<glam::Vec2> = path.iter().map(|p| glam::Vec2::new(p[0], p[1])).collect();
                if let Some(w) = crate::wall::build_wall(&pts, spec, &|x, z| hf.sample(x, z)) {
                    meshes.push(w.mesh);
                }
            }
        }
    }
    let trees = doc.trees.iter().map(|t| gouache_procgen::grow_tree(t, &|x, z| hf.sample(x, z))).collect();
    // Lily pads and cattails by current (ADR-061).
    let plants = gouache_procgen::water_plants::water_plants(&hf);
    if !plants.indices.is_empty() {
        meshes.push(plants);
    }
    let look = boulder_look(doc);
    let rocks = gouache_procgen::boulder::placed_rocks_mesh(&doc.rocks, &|x, z| hf.sample(x, z), &look);
    let cliff = cliff_boulders(doc, &hf);
    BuiltScene { heightfield: hf, meshes, trees, rocks, cliff }
}

/// The boulder colours: the look's rock colour, so boulders and the rock drape match.
pub fn boulder_look(doc: &SceneDoc) -> gouache_procgen::BoulderLook {
    let r = &doc.look.rocks;
    gouache_procgen::BoulderLook {
        color: r.color,
        jitter: r.jitter,
        dust: r.dust,
        dust_amount: r.dust_amount,
    }
}

/// The cliff boulders of a scene over its rock zone (ADR-089).
pub fn cliff_boulders(doc: &SceneDoc, hf: &Heightfield) -> MeshData {
    match rock_rect(doc, hf) {
        Some(rect) => gouache_procgen::boulder::boulders_mesh(
            &hf.cliff_boulders(&doc.terrain.rocks, rect),
            &boulder_look(doc),
        ),
        None => MeshData::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(conform: bool) -> SceneDoc {
        let pad = if conform { r#", "conform": 2.0"# } else { "" };
        let json = format!(
            r#"{{"name": "t", "terrain": {{"size_m": 60.0, "cell_m": 0.5, "flat_radius_m": 0.0, "amplitude_m": 4.0,
                "feature_m": 20.0}},
               "primitives": [{{"kind": "rounded_box", "at": [3.0, -2.0], "size": [6.0, 3.0, 4.0], "yaw_deg": 30.0,
                "color": [0.8, 0.8, 0.8]{pad}}}]}}"#
        );
        serde_json::from_str(&json).expect("scene")
    }

    #[test]
    fn conforming_box_levels_its_pad_and_plain_box_does_not() {
        let (flat, plain) = (terrain(&doc(true)), terrain(&doc(false)));
        let (fp, _) = doc(true).primitives[0].conform_pad().expect("pad");
        let samples = [(3.0, -2.0), (5.0, -1.0), (1.5, -3.0)];
        let h0 = flat.sample(samples[0].0, samples[0].1);
        for (x, z) in samples {
            assert!(fp.sdf(x, z) < 0.0);
            assert!((flat.sample(x, z) - h0).abs() < 1e-3, "pad is level at ({x}, {z})");
        }
        let spread = samples
            .iter()
            .map(|(x, z)| plain.sample(*x, *z))
            .fold((f32::MAX, f32::MIN), |m, h| (m.0.min(h), m.1.max(h)));
        assert!(spread.1 - spread.0 > 0.05, "the base terrain is not level there ({spread:?})");
        assert!(doc(false).primitives[0].conform_pad().is_none());
    }
}
