//! Water surfaces (G5, ADR-058). A body of water is intent (`WaterIntent` discs at a level, registered by the pond
//! brush); its surface is derived here: a flood fill over the heightfield from each disc, through every sample whose
//! ground lies below the level, kept within a reach of the discs so a pond on a slope does not spill down the hill.
//! The mesh is a flat plane at the level covering the filled samples plus one cell of margin, so the terrain's depth
//! cuts the true shoreline (the renderer depth-tests the plane against the ground).
//!
//! Deterministic: discs are processed in order, the fill is a FIFO over grid indices (no hash iteration).

use crate::rocks::WaterIntent;
use crate::terrain::Heightfield;
use std::collections::VecDeque;

/// How far past a disc's radius the fill may reach (× radius). The pond brush registers discs at 0.7 × the pit
/// radius, so the bank's waterline is at ≈ 1.43 × the disc radius; a little more absorbs dab overlap.
pub const FILL_REACH: f32 = 1.7;

/// Water surfaces ready to draw: ponds (flat, still) and rivers (ribbons with flow, falls where they drop).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WaterMesh {
    /// Vertex positions (world).
    pub positions: Vec<[f32; 3]>,
    /// Surface normals (up on ponds; tilted on rapids and falls).
    pub normals: Vec<[f32; 3]>,
    /// Flow: [dir x × speed, dir z × speed (m/s, horizontal), speed (m/s), foam 0..1]. Zero on ponds.
    pub flow: Vec<[f32; 4]>,
    /// [fall progress 0 (lip) .. 1 (foot), −1 off falls; kind: 0 surface, 1 fall body, 2 foam clump (+ phase)].
    pub extra: Vec<[f32; 2]>,
    /// Fall bodies (ADR-080): [across the lip (m), time along the fall (s), half thickness (m), rope weight];
    /// zero elsewhere.
    pub aux: Vec<[f32; 4]>,
    /// Triangle list.
    pub indices: Vec<u32>,
    /// Translucent overlay triangles drawn after the rest without writing depth (fall splashes, ADR-084).
    pub overlay: Vec<u32>,
}

impl WaterMesh {
    /// Whether there is anything to draw.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Append a vertex; returns its index.
    pub fn push(&mut self, p: [f32; 3], n: [f32; 3], flow: [f32; 4]) -> u32 {
        self.positions.push(p);
        self.normals.push(n);
        self.flow.push(flow);
        self.extra.push([-1.0, 0.0]);
        self.aux.push([0.0; 4]);
        (self.positions.len() - 1) as u32
    }

    /// Append another mesh (its indices shifted past this one's vertices).
    pub fn append(&mut self, other: &WaterMesh) {
        let base = self.positions.len() as u32;
        self.positions.extend_from_slice(&other.positions);
        self.normals.extend_from_slice(&other.normals);
        self.flow.extend_from_slice(&other.flow);
        self.extra.extend_from_slice(&other.extra);
        self.aux.extend_from_slice(&other.aux);
        self.indices.extend(other.indices.iter().map(|i| i + base));
        self.overlay.extend(other.overlay.iter().map(|i| i + base));
    }

    /// Interleaved vertex data for upload: position, normal, flow, extra, aux (16 floats per vertex).
    pub fn interleaved(&self) -> Vec<f32> {
        let mut v = Vec::with_capacity(self.positions.len() * 16);
        for i in 0..self.positions.len() {
            v.extend_from_slice(&self.positions[i]);
            v.extend_from_slice(&self.normals[i]);
            v.extend_from_slice(&self.flow[i]);
            v.extend_from_slice(&self.extra[i]);
            v.extend_from_slice(&self.aux[i]);
        }
        v
    }
}

/// Grid sample rectangle [x0, z0, x1, z1] (inclusive) a level's fill can reach, plus `margin` samples.
fn reach_rect(hf: &Heightfield, discs: &[&WaterIntent], margin: usize) -> [usize; 4] {
    let n = hf.n as f32;
    let g = |v: f32, o: f32| ((v - o) / hf.cell).clamp(0.0, n - 1.0);
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for d in discs {
        let r = d.radius * FILL_REACH;
        lo = [lo[0].min(g(d.center[0] - r, hf.origin[0])), lo[1].min(g(d.center[1] - r, hf.origin[1]))];
        hi = [hi[0].max(g(d.center[0] + r, hf.origin[0])), hi[1].max(g(d.center[1] + r, hf.origin[1]))];
    }
    let m = margin as f32;
    let c = |v: f32| v.clamp(0.0, n - 1.0) as usize;
    [c(lo[0].floor() - m), c(lo[1].floor() - m), c(hi[0].ceil() + m), c(hi[1].ceil() + m)]
}

/// Grid samples covered by water at each distinct level (with the rectangle that bounds them), in the order the
/// levels first appear.
fn fill_levels(hf: &Heightfield, water: &[WaterIntent]) -> Vec<(f32, Vec<bool>, [usize; 4])> {
    let n = hf.n;
    let mut out: Vec<(f32, Vec<bool>, [usize; 4])> = Vec::new();
    for (i, w) in water.iter().enumerate() {
        if out.iter().any(|(l, _, _)| *l == w.level) {
            continue;
        }
        // Every disc at this level (a dragged pond is a chain of discs) bounds and seeds the same fill.
        let discs: Vec<&WaterIntent> = water[i..].iter().filter(|d| d.level == w.level).collect();
        let reach = |x: usize, z: usize| {
            let (wx, wz) = (hf.origin[0] + x as f32 * hf.cell, hf.origin[1] + z as f32 * hf.cell);
            discs.iter().any(|d| {
                let r = d.radius * FILL_REACH;
                (wx - d.center[0]).powi(2) + (wz - d.center[1]).powi(2) <= r * r
            })
        };
        let mut wet = vec![false; n * n];
        let mut queue = VecDeque::new();
        for d in &discs {
            let gx = ((d.center[0] - hf.origin[0]) / hf.cell).round();
            let gz = ((d.center[1] - hf.origin[1]) / hf.cell).round();
            if gx < 0.0 || gz < 0.0 || gx >= n as f32 || gz >= n as f32 {
                continue;
            }
            let (x, z) = (gx as usize, gz as usize);
            if hf.h[z * n + x] < w.level && !wet[z * n + x] {
                wet[z * n + x] = true;
                queue.push_back((x, z));
            }
        }
        while let Some((x, z)) = queue.pop_front() {
            let nb = [(x.wrapping_sub(1), z), (x + 1, z), (x, z.wrapping_sub(1)), (x, z + 1)];
            for (cx, cz) in nb {
                if cx >= n || cz >= n {
                    continue;
                }
                let k = cz * n + cx;
                if !wet[k] && hf.h[k] < w.level && reach(cx, cz) {
                    wet[k] = true;
                    queue.push_back((cx, cz));
                }
            }
        }
        out.push((w.level, wet, reach_rect(hf, &discs, 2)));
    }
    out
}

/// Every water surface of `hf`'s features: the ponds (level fills, see the module docs) and the rivers
/// (`water_body::bodies_mesh`, merged).
pub fn water_mesh(hf: &Heightfield) -> WaterMesh {
    let mut mesh = pond_mesh(hf, &hf.features.water);
    crate::water_body::bodies_mesh(hf, &hf.features.bodies, &mut mesh);
    mesh
}

/// The level-fill surfaces of `water` over `hf`.
pub fn pond_mesh(hf: &Heightfield, water: &[WaterIntent]) -> WaterMesh {
    let n = hf.n;
    let mut mesh = WaterMesh::default();
    if n < 2 {
        return mesh;
    }
    for (level, wet, [rx0, rz0, rx1, rz1]) in fill_levels(hf, water) {
        // A cell is drawn when any of its four corners (or a neighbour's, one cell of margin) is wet: the plane
        // reaches past the waterline into the bank, where the ground hides it.
        let wet_at = |x: isize, z: isize| {
            x >= 0 && z >= 0 && (x as usize) < n && (z as usize) < n && wet[z as usize * n + x as usize]
        };
        let mut vid = vec![u32::MAX; n * n];
        // Only the rectangle the fill can reach (cheap enough to redo while sculpting).
        for cz in rz0..rz1.min(n - 1) {
            for cx in rx0..rx1.min(n - 1) {
                let (x, z) = (cx as isize, cz as isize);
                let mut any = false;
                for dz in -1..=2 {
                    for dx in -1..=2 {
                        any |= wet_at(x + dx, z + dz);
                    }
                }
                if !any {
                    continue;
                }
                let mut corner = |gx: usize, gz: usize| -> u32 {
                    let k = gz * n + gx;
                    if vid[k] == u32::MAX {
                        let p =
                            [hf.origin[0] + gx as f32 * hf.cell, level, hf.origin[1] + gz as f32 * hf.cell];
                        vid[k] = mesh.push(p, [0.0, 1.0, 0.0], [0.0; 4]);
                    }
                    vid[k]
                };
                let a = corner(cx, cz);
                let b = corner(cx + 1, cz);
                let c = corner(cx + 1, cz + 1);
                let d = corner(cx, cz + 1);
                // Counter-clockwise seen from above (+y).
                mesh.indices.extend_from_slice(&[a, d, c, a, c, b]);
            }
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{BrushKind, BrushStroke};

    fn pond(level_above_floor: f32) -> Heightfield {
        let mut hf = Heightfield::flat(81, 0.25, [-10.0, -10.0]);
        let s = BrushStroke {
            brush: BrushKind::Pond { floor: -1.0, water: -1.0 + level_above_floor },
            radius: 5.0,
            strength: 0.5,
            dabs: vec![[0.0, 0.0]; 30],
            hardness: 0.5,
        };
        hf.apply_stroke(&s).unwrap();
        hf
    }

    #[test]
    fn a_pond_fills_its_pit_and_stays_inside_the_bank() {
        let hf = pond(0.6);
        let m = pond_mesh(&hf, &hf.features.water);
        assert!(!m.is_empty());
        assert!(m.positions.iter().all(|p| (p[1] + 0.4).abs() < 1e-6), "flat at the level");
        // Every vertex is within one cell (+ margin) of ground below the level, and never far outside the pit.
        let r_max = m.positions.iter().map(|p| (p[0] * p[0] + p[2] * p[2]).sqrt()).fold(0.0, f32::max);
        assert!(r_max > 3.5 && r_max < 6.5, "surface reaches the bank, not beyond: {r_max}");
    }

    #[test]
    fn a_dry_pit_has_no_water_and_the_fill_is_deterministic() {
        let mut hf = pond(0.6);
        let a = pond_mesh(&hf, &hf.features.water);
        assert_eq!(a, pond_mesh(&hf, &hf.features.water));
        hf.features.water[0].level = -1.5; // below the floor
        assert!(pond_mesh(&hf, &hf.features.water).is_empty());
    }

    #[test]
    fn the_fill_does_not_spill_down_a_slope() {
        // A plane sloping down toward +x, with water registered at a level above most of it.
        let mut hf = Heightfield::flat(81, 0.25, [-10.0, -10.0]);
        let n = hf.n;
        for z in 0..n {
            for x in 0..n {
                hf.h[z * n + x] = -(hf.origin[0] + x as f32 * hf.cell) * 0.2;
            }
        }
        let w = [WaterIntent { center: [0.0, 0.0], radius: 3.0, level: 0.5 }];
        let m = pond_mesh(&hf, &w);
        let x_max = m.positions.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
        assert!(x_max <= 3.0 * FILL_REACH + 2.0 * hf.cell, "capped at the reach: {x_max}");
    }
}
