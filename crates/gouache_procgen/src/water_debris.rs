//! Floating debris on still water (ADR-086): leaves and petals lying on the surface, each wandering slowly in a small
//! loop of its own (so it never drifts ashore) and turning a little. Placed on a jittered 0.9 m grid over water that
//! is calm (current < 0.25 m/s), free of foam, at least 25 cm deep and wet for 0.6 m around; about half the cells
//! hold one (about two thirds). Deterministic (grid hashes).

use crate::brush::DirtyRect;
use crate::terrain::Heightfield;
use crate::water::WaterMesh;
use crate::water_body::WaterHit;

/// Debris `kind` in [`WaterMesh::extra`] (≥ 4: the vertex shader floats it, the fragment cuts its outline).
pub const KIND_DEBRIS: f32 = 4.0;

/// Leaf colours (linear albedo): golden, rust, olive, straw.
const LEAVES: [[f32; 3]; 4] = [[0.42, 0.25, 0.05], [0.33, 0.11, 0.04], [0.2, 0.24, 0.06], [0.48, 0.38, 0.12]];
/// Petal colours: white, pink.
const PETALS: [[f32; 3]; 2] = [[0.8, 0.78, 0.74], [0.75, 0.45, 0.52]];

/// Append floating debris for the merged water grid (`hits` over `r`, `wet` = where the water is). Every piece is a
/// quad of four vertices at its rest point: normal = [half length, variant (0 leaf, 1 petal), angle], flow =
/// [corner x, corner y, wander radius, phase], aux = [albedo, 0].
pub fn debris(hf: &Heightfield, hits: &[Option<WaterHit>], r: DirtyRect, wet: &[bool], mesh: &mut WaterMesh) {
    let (w, h) = (r.x1 - r.x0 + 1, r.z1 - r.z0 + 1);
    let step = (0.9 / hf.cell).round().max(1.0) as usize;
    let reach = (0.6 / hf.cell).round() as isize;
    let h01 = |a: u32, b: u32| {
        (gouache_math::rng::hash_u32(a ^ b.wrapping_mul(0x9e37_79b9)) >> 8) as f32 / 16_777_216.0
    };
    let wet_at = |i: isize, j: isize| {
        i >= 0 && j >= 0 && i < w as isize && j < h as isize && wet[j as usize * w + i as usize]
    };
    for gz in (r.z0..=r.z1).step_by(step) {
        for gx in (r.x0..=r.x1).step_by(step) {
            let seed = gouache_math::rng::hash2(gx as i32 ^ 0x5d1e, gz as i32);
            if h01(seed, 0) > 0.65 {
                continue;
            }
            let x = (gx + ((h01(seed, 1) * step as f32) as usize).min(r.x1 - gx)) - r.x0;
            let z = (gz + ((h01(seed, 2) * step as f32) as usize).min(r.z1 - gz)) - r.z0;
            let k = z * w + x;
            let Some(hit) = hits[k] else { continue };
            let ground = hf.h[(r.z0 + z) * hf.n + (r.x0 + x)];
            if !wet[k] || hit.speed > 0.25 || hit.foam > 0.1 || hit.prog >= 0.0 || hit.surface - ground < 0.25
            {
                continue;
            }
            let (xi, zi) = (x as isize, z as isize);
            if ![(reach, 0), (-reach, 0), (0, reach), (0, -reach)]
                .iter()
                .all(|&(a, b)| wet_at(xi + a, zi + b))
            {
                continue;
            }
            let petal = h01(seed, 3) < 0.25;
            let albedo = if petal {
                PETALS[(h01(seed, 4) * PETALS.len() as f32) as usize % PETALS.len()]
            } else {
                LEAVES[(h01(seed, 4) * LEAVES.len() as f32) as usize % LEAVES.len()]
            };
            let size = if petal { 0.025 + 0.015 * h01(seed, 5) } else { 0.06 + 0.04 * h01(seed, 5) };
            let p = [
                hf.origin[0] + (r.x0 + x) as f32 * hf.cell,
                hit.surface + 0.006,
                hf.origin[1] + (r.z0 + z) as f32 * hf.cell,
            ];
            let angle = h01(seed, 6) * std::f32::consts::TAU;
            let wander = 0.15 + 0.25 * h01(seed, 7);
            let phase = h01(seed, 8);
            let base = mesh.positions.len() as u32;
            for c in [[-1.0f32, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]] {
                let i =
                    mesh.push(p, [size, if petal { 1.0 } else { 0.0 }, angle], [c[0], c[1], wander, phase]);
                mesh.extra[i as usize] = [0.0, KIND_DEBRIS];
                mesh.aux[i as usize] = [albedo[0], albedo[1], albedo[2], 0.0];
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}
