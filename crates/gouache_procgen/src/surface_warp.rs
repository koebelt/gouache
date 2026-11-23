//! Surface warp for the rock drape (ADR-090): where to sample a steep surface so its vertices are spread evenly over
//! the real 3D surface, not over its x/z footprint.
//!
//! The drape is a grid laid in x/z: on an 80° face one grid step spans half a metre of height, so ledge edges and the
//! shadows they cast follow the grid rows in steps (a staircase). Adding vertices everywhere would cost 4-25×; instead
//! the grid points are moved. Every terrain sample is a node joined to its four neighbours by springs whose stiffness
//! is the local surface stretch `sqrt(1 + |∇h|²)` (measured where the node currently is); at equilibrium the springs
//! are short where the ground is steep, so nodes gather on cliffs and the flats around them — sampled far more densely
//! than they need — thin out (a Winslow-type moving mesh). The border of the region is held fixed, the solve is
//! Gauss-Seidel over-relaxation in row order (deterministic), and the warp is a smooth field, so neighbouring drape
//! vertices stay neighbours (no cracks).

/// Offsets (m, x and z) per terrain sample of an `n`×`n` grid (spacing `cell`) moving it to where the drape should
/// sample; zero outside `rect` = [x0, z0, x1, z1] (inclusive sample indices) and on its border.
pub fn surface_warp(h: &[f32], n: usize, cell: f32, rect: [usize; 4], iters: usize) -> Vec<[f32; 2]> {
    let mut out = vec![[0.0f32; 2]; n * n];
    let [x0, z0, x1, z1] = [rect[0], rect[1], rect[2].min(n - 1), rect[3].min(n - 1)];
    if n < 3 || h.len() < n * n || x1 < x0 + 2 || z1 < z0 + 2 {
        return out;
    }
    let (w, d) = (x1 - x0 + 1, z1 - z0 + 1);
    // Stretch per sample, clamped and blurred (the raw slope is noisy; a smooth stiffness gives a smooth warp).
    let at = |x: usize, z: usize| h[z * n + x];
    let mut k = vec![1.0f32; w * d];
    for z in 0..d {
        for x in 0..w {
            let (gx, gz) = (x + x0, z + z0);
            let dx = (at((gx + 1).min(n - 1), gz) - at(gx.saturating_sub(1), gz)) / (2.0 * cell);
            let dz = (at(gx, (gz + 1).min(n - 1)) - at(gx, gz.saturating_sub(1))) / (2.0 * cell);
            k[z * w + x] = (1.0 + dx * dx + dz * dz).sqrt().clamp(1.0, 8.0);
        }
    }
    for _ in 0..3 {
        let src = k.clone();
        for z in 0..d {
            for x in 0..w {
                let (mut s, mut c) = (0.0, 0.0);
                for (ox, oz) in [(0i64, 0i64), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (xx, zz) = (x as i64 + ox, z as i64 + oz);
                    if xx >= 0 && zz >= 0 && (xx as usize) < w && (zz as usize) < d {
                        s += src[zz as usize * w + xx as usize];
                        c += 1.0;
                    }
                }
                k[z * w + x] = s / c;
            }
        }
    }
    // Stiffness at a (fractional) node position, bilinear.
    let stiff = |p: [f32; 2]| -> f32 {
        let fx = p[0].clamp(0.0, (w - 1) as f32 - 1e-3);
        let fz = p[1].clamp(0.0, (d - 1) as f32 - 1e-3);
        let (ix, iz) = (fx as usize, fz as usize);
        let (tx, tz) = (fx - ix as f32, fz - iz as f32);
        let a = k[iz * w + ix] + (k[iz * w + ix + 1] - k[iz * w + ix]) * tx;
        let b = k[(iz + 1) * w + ix] + (k[(iz + 1) * w + ix + 1] - k[(iz + 1) * w + ix]) * tx;
        a + (b - a) * tz
    };
    // Positions in rect-local grid units.
    let mut pos: Vec<[f32; 2]> = (0..w * d).map(|i| [(i % w) as f32, (i / w) as f32]).collect();
    let mut kp: Vec<f32> = k.clone();
    let omega = 1.6;
    for _ in 0..iters {
        for z in 1..d - 1 {
            for x in 1..w - 1 {
                let i = z * w + x;
                let (mut sx, mut sz, mut sk) = (0.0, 0.0, 0.0);
                for j in [i - 1, i + 1, i - w, i + w] {
                    let kk = 0.5 * (kp[i] + kp[j]);
                    sx += kk * pos[j][0];
                    sz += kk * pos[j][1];
                    sk += kk;
                }
                let p = &mut pos[i];
                p[0] += omega * (sx / sk - p[0]);
                p[1] += omega * (sz / sk - p[1]);
                kp[i] = stiff(*p);
            }
        }
    }
    for z in 0..d {
        for x in 0..w {
            let p = pos[z * w + x];
            out[(z + z0) * n + x + x0] = [(p[0] - x as f32) * cell, (p[1] - z as f32) * cell];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A straight cliff along z: 20 m high over 4 m, flat on both sides.
    fn cliff(n: usize, cell: f32) -> Vec<f32> {
        (0..n * n)
            .map(|i| {
                let x = (i % n) as f32 * cell - 20.0;
                20.0 * (x / 4.0).clamp(-0.5, 0.5) + 10.0
            })
            .collect()
    }

    #[test]
    fn warp_gathers_samples_on_the_cliff_and_leaves_flat_ground_alone() {
        let (n, cell) = (81, 0.5);
        let h = cliff(n, cell);
        let w = surface_warp(&h, n, cell, [0, 0, n - 1, n - 1], 300);
        // The largest height step between neighbouring samples along x on the middle row, before and after.
        let row = n / 2;
        let height = |x: f32| 20.0 * ((x - 20.0) / 4.0).clamp(-0.5, 0.5) + 10.0;
        let steps = |warped: bool| {
            (0..n - 1)
                .map(|x| {
                    let p = |x: usize| x as f32 * cell + if warped { w[row * n + x][0] } else { 0.0 };
                    (height(p(x + 1)) - height(p(x))).abs()
                })
                .fold(0.0, f32::max)
        };
        assert!(steps(true) < 0.6 * steps(false), "staircase step {} -> {}", steps(false), steps(true));
        // Flat terrain: no warp.
        let flat = vec![3.0; n * n];
        assert!(
            surface_warp(&flat, n, cell, [0, 0, n - 1, n - 1], 50).iter().all(|o| o[0] == 0.0 && o[1] == 0.0)
        );
        // Deterministic.
        assert_eq!(w, surface_warp(&h, n, cell, [0, 0, n - 1, n - 1], 300));
    }
}
