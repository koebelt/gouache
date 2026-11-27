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
    /// Brick walls (G7, ADR-097): one instance per brick, drawn from the shared block library (the editor re-lays
    /// them live).
    pub walls: Vec<crate::brick_wall::BrickInstance>,
    /// A box per brick, for the GI volume.
    pub wall_proxy: MeshData,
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
        v.push(self.wall_proxy.clone());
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
    let bricks =
        crate::brick_wall::walls_bricks(&doc.all_walls(), &|x, z| hf.sample(x, z), &|x, z| hf.path_at(x, z));
    let walls = {
        use rayon::prelude::*;
        bricks.par_iter().map(crate::brick_wall::brick_instance).collect()
    };
    let mut wall_proxy = MeshData::default();
    for b in &bricks {
        crate::brick_wall::brick_proxy(b, &mut wall_proxy);
    }
    BuiltScene { heightfield: hf, meshes, trees, rocks, cliff, walls, wall_proxy }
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

/// The rock drape's field over the rock zone, per terrain sample: [warp x, warp z, relief, worn] (empty when rocks are
/// off). Warp (ADR-090): where the drape samples the terrain so steep faces get vertices spread over their real
/// surface. Relief (ADR-091): the height of the cliff a point belongs to — the ground's rise and fall within
/// `RELIEF_REACH` m, smoothed — so rocks stand out in proportion to the cliff they clad. Worn (ADR-092): 1 under and
/// within `WORN_REACH` m of a waterfall's falling face, blurred — water wears its rock smooth, and the drape keeps its
/// thinnest slabs there so the fall clears them. `warp: false` leaves the
/// warp at zero (A/B shots).
pub fn rock_field(doc: &SceneDoc, hf: &Heightfield, warp: bool) -> Vec<[f32; 4]> {
    let Some(r) = rock_rect(doc, hf) else { return Vec::new() };
    // Solved on a ~1 m grid (both fields are smooth; at 0.25 m cells the full-grid warp took 0.6 s) and interpolated.
    let f = ((WARP_CELL / hf.cell).round() as usize).max(1);
    let nc = (hf.n - 1) / f + 1;
    let hc: Vec<f32> = (0..nc * nc).map(|i| hf.h[(i / nc) * f * hf.n + (i % nc) * f]).collect();
    let g = |v: f32, o: f32| (((v - o) / (hf.cell * f as f32)).round().max(0.0) as usize).min(nc - 1);
    let rect = [g(r[0], hf.origin[0]), g(r[1], hf.origin[1]), g(r[2], hf.origin[0]), g(r[3], hf.origin[1])];
    let wc = if warp {
        gouache_procgen::surface_warp::surface_warp(&hc, nc, hf.cell * f as f32, rect, WARP_ITERS)
    } else {
        vec![[0.0; 2]; nc * nc]
    };
    let rc = relief(&hc, nc, ((RELIEF_REACH / (hf.cell * f as f32)).round() as usize).max(1));
    let worn = worn(hf, nc, f);
    let mut out = vec![[0.0f32; 4]; hf.n * hf.n];
    for z in 0..hf.n {
        for x in 0..hf.n {
            let (fx, fz) = (x as f32 / f as f32, z as f32 / f as f32);
            let (ix, iz) = ((fx as usize).min(nc - 2), (fz as usize).min(nc - 2));
            let (tx, tz) = ((fx - ix as f32).min(1.0), (fz - iz as f32).min(1.0));
            let bil = |v: &dyn Fn(usize, usize) -> f32| {
                let a = v(ix, iz) + (v(ix + 1, iz) - v(ix, iz)) * tx;
                let b = v(ix, iz + 1) + (v(ix + 1, iz + 1) - v(ix, iz + 1)) * tx;
                a + (b - a) * tz
            };
            out[z * hf.n + x] = [
                bil(&|x, z| wc[z * nc + x][0]),
                bil(&|x, z| wc[z * nc + x][1]),
                bil(&|x, z| rc[z * nc + x]),
                bil(&|x, z| worn[z * nc + x]),
            ];
        }
    }
    out
}

/// How far around a falling face the rock is worn smooth (m).
const WORN_REACH: f32 = 3.0;

/// Worn weight per sample of the coarse `nc`×`nc` grid (every `f`-th terrain sample): the falling faces
/// (`TerrainFeatures::falling_at`), grown by `WORN_REACH` (max filter) and box-blurred over half of it.
fn worn(hf: &Heightfield, nc: usize, f: usize) -> Vec<f32> {
    let step = hf.cell * f as f32;
    let mut w: Vec<f32> = (0..nc * nc)
        .map(|i| {
            let (x, z) = (hf.origin[0] + (i % nc) as f32 * step, hf.origin[1] + (i / nc) as f32 * step);
            hf.features.falling_at(x, z)
        })
        .collect();
    if w.iter().all(|&v| v == 0.0) {
        return w;
    }
    let r = ((WORN_REACH / step).round() as usize).max(1);
    let pass = |src: &[f32], horiz: bool, r: usize, op: &dyn Fn(&mut f32, f32, &mut f32)| -> Vec<f32> {
        let mut out = vec![0.0; nc * nc];
        for z in 0..nc {
            for x in 0..nc {
                let (mut v, mut c) = (0.0, 0.0);
                for k in 0..=2 * r {
                    let o = (k as i64 - r as i64) + if horiz { x } else { z } as i64;
                    if o < 0 || o >= nc as i64 {
                        continue;
                    }
                    let o = o as usize;
                    op(&mut v, if horiz { src[z * nc + o] } else { src[o * nc + x] }, &mut c);
                }
                out[z * nc + x] = if c > 0.0 { v / c } else { v };
            }
        }
        out
    };
    let max = |v: &mut f32, s: f32, _: &mut f32| *v = v.max(s);
    let sum = |v: &mut f32, s: f32, c: &mut f32| {
        *v += s;
        *c += 1.0;
    };
    w = pass(&pass(&w, true, r, &max), false, r, &max);
    let b = (r / 2).max(1);
    w = pass(&pass(&w, true, b, &sum), false, b, &sum);
    w
}

/// Ground relief per sample of an `n`×`n` grid: max − min height in a (2r+1)² window (separable), blurred twice.
fn relief(h: &[f32], n: usize, r: usize) -> Vec<f32> {
    let pass = |src: &[f32], horiz: bool, op: fn(f32, f32) -> f32, init: f32| -> Vec<f32> {
        let mut out = vec![0.0; n * n];
        for z in 0..n {
            for x in 0..n {
                let mut v = init;
                for k in 0..=2 * r {
                    let o = (k as i64 - r as i64) + if horiz { x } else { z } as i64;
                    if o < 0 || o >= n as i64 {
                        continue;
                    }
                    let o = o as usize;
                    v = op(v, if horiz { src[z * n + o] } else { src[o * n + x] });
                }
                out[z * n + x] = v;
            }
        }
        out
    };
    let hi = pass(&pass(h, true, f32::max, f32::MIN), false, f32::max, f32::MIN);
    let lo = pass(&pass(h, true, f32::min, f32::MAX), false, f32::min, f32::MAX);
    let mut d: Vec<f32> = hi.iter().zip(&lo).map(|(a, b)| a - b).collect();
    // Smooth (box r/2, twice): a continuous field, no edges where the window starts to see a cliff.
    let b = (r / 2).max(1);
    let avg = |src: &[f32], horiz: bool| -> Vec<f32> {
        let mut out = vec![0.0; n * n];
        for z in 0..n {
            for x in 0..n {
                let (mut s, mut c) = (0.0, 0.0);
                for k in 0..=2 * b {
                    let o = (k as i64 - b as i64) + if horiz { x } else { z } as i64;
                    if o < 0 || o >= n as i64 {
                        continue;
                    }
                    let o = o as usize;
                    s += if horiz { src[z * n + o] } else { src[o * n + x] };
                    c += 1.0;
                }
                out[z * n + x] = s / c;
            }
        }
        out
    };
    for _ in 0..2 {
        d = avg(&avg(&d, true), false);
    }
    d
}

/// Window half-size (m) over which a point's cliff height is measured.
const RELIEF_REACH: f32 = 10.0;

/// Grid spacing (m) the surface warp is solved on.
const WARP_CELL: f32 = 1.0;

/// Relaxation sweeps of the surface warp (on the 1 m grid): enough to pull samples from ~15-20 m of flats onto a cliff.
const WARP_ITERS: usize = 300;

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
