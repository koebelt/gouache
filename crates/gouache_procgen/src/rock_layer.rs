//! Rock cell layer (G2, ROCKS_ON_SLOPES.md §4 / §8.2): a flat, pre-fractured, watertight tiling of a terrain tile
//! into Voronoi cells, each with an inner top area and an outer border ring. The renderer drapes it onto the
//! heightfield and extrudes it into slabs (ADR-015). Generated (never shipped as data), deterministic by seed:
//! PCG32 + ordered maps only, f64 geometry, vertices welded so neighbouring cells share edges exactly.

use std::collections::BTreeMap;

use gouache_math::{Pcg32, hash_u32, hash_u64};

use crate::RockSpec;

/// Vertex of the flat layer (unindexed: 3 per triangle, each carrying its own cell's attributes).
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct RockVertex {
    /// Rest position (world x, z).
    pub xz: [f32; 2],
    /// Unit horizontal direction to the cell centroid (zero at the centroid itself).
    pub dir: [f32; 2],
    /// Cell id.
    pub cell: u32,
    /// Bit 0: on the outer (border-ring) polygon; bit 1: cell corner (stays sharp).
    pub flags: u32,
}

/// Vertex flag: on the cell's outer polygon (border ring; pulled in/down when draped).
pub const V_RING: u32 = 1;
/// Vertex flag: polygon corner (no surface noise, keeps outlines crisp).
pub const V_CORNER: u32 = 2;
/// Vertex flag: on the mid ring of the top area (dome profile).
pub const V_MID: u32 = 4;
/// Vertex flag: the cell centroid (dome apex).
pub const V_CENTER: u32 = 8;
/// Triangle flag: part of the top area (otherwise the border ring).
pub const T_TOP: u32 = 1;
/// Neighbour index for an edge on the tile border.
pub const NO_NEIGHBOUR: u32 = u32::MAX;

/// Triangle topology.
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct RockTri {
    /// Neighbour triangle across edges (v0v1, v1v2, v2v0), or `NO_NEIGHBOUR` on the tile border.
    pub neighbours: [u32; 3],
    /// `T_TOP` for top-area triangles.
    pub flags: u32,
}

/// The generated layer for one tile.
#[derive(Clone, Debug)]
pub struct RockLayer {
    /// Tile rectangle (x0, z0, x1, z1).
    pub rect: [f32; 4],
    /// Unindexed vertices (3 per triangle).
    pub vertices: Vec<RockVertex>,
    /// Triangles.
    pub tris: Vec<RockTri>,
    /// Number of cells.
    pub cells: u32,
    /// Cell areas (m²), by cell id.
    pub cell_areas: Vec<f32>,
    /// Cell centroids (world x, z), by cell id.
    pub centroids: Vec<[f32; 2]>,
    /// Border-ring width as a fraction of the cell (from the spec).
    pub ring_fraction: f32,
}

type P = [f64; 2];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// Bridson Poisson-disk sampling in `rect`, minimum distance `r`, deterministic for `rng`.
fn poisson(rect: [f64; 4], r: f64, rng: &mut Pcg32) -> Vec<P> {
    let cs = r / std::f64::consts::SQRT_2;
    let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
    let (gw, gh) = ((w / cs).ceil() as usize + 1, (h / cs).ceil() as usize + 1);
    let mut grid = vec![u32::MAX; gw * gh];
    let cell_of = |p: P| (((p[0] - rect[0]) / cs) as usize, ((p[1] - rect[1]) / cs) as usize);
    let mut pts: Vec<P> = Vec::new();
    let mut active: Vec<u32> = Vec::new();
    let first = [rect[0] + w * 0.5, rect[1] + h * 0.5];
    let (fx, fz) = cell_of(first);
    grid[fz * gw + fx] = 0;
    pts.push(first);
    active.push(0);
    while !active.is_empty() {
        let ai = (rng.next_u32() as usize) % active.len();
        let c = pts[active[ai] as usize];
        let mut found = false;
        for _ in 0..30 {
            let a = f64::from(rng.f32()) * std::f64::consts::TAU;
            let d = r * (1.0 + f64::from(rng.f32()));
            let p = [c[0] + d * a.cos(), c[1] + d * a.sin()];
            if p[0] < rect[0] || p[0] >= rect[2] || p[1] < rect[1] || p[1] >= rect[3] {
                continue;
            }
            let (px, pz) = cell_of(p);
            let mut ok = true;
            'n: for z in pz.saturating_sub(2)..(pz + 3).min(gh) {
                for x in px.saturating_sub(2)..(px + 3).min(gw) {
                    let q = grid[z * gw + x];
                    if q != u32::MAX && dot(sub(pts[q as usize], p), sub(pts[q as usize], p)) < r * r {
                        ok = false;
                        break 'n;
                    }
                }
            }
            if ok {
                grid[pz * gw + px] = pts.len() as u32;
                active.push(pts.len() as u32);
                pts.push(p);
                found = true;
                break;
            }
        }
        if !found {
            active.swap_remove(ai);
        }
    }
    pts
}

/// Keep the part of `poly` with (p - m)·d <= 0 (Sutherland–Hodgman against one half-plane).
fn clip(poly: &[P], m: P, d: P) -> Vec<P> {
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (da, db) = (dot(sub(a, m), d), dot(sub(b, m), d));
        if da <= 0.0 {
            out.push(a);
        }
        if (da < 0.0 && db > 0.0) || (da > 0.0 && db < 0.0) {
            let t = da / (da - db);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    out
}

/// Welds positions closer than `WELD` so cells sharing a Voronoi edge share vertex ids exactly.
struct Welder {
    pos: Vec<P>,
    keys: BTreeMap<(i64, i64), u32>,
}

const WELD: f64 = 1e-3;

impl Welder {
    fn id(&mut self, p: P) -> u32 {
        let k = ((p[0] / WELD).round() as i64, (p[1] / WELD).round() as i64);
        for dz in -1..=1 {
            for dx in -1..=1 {
                if let Some(&i) = self.keys.get(&(k.0 + dx, k.1 + dz)) {
                    let q = self.pos[i as usize];
                    if (q[0] - p[0]).abs() <= WELD && (q[1] - p[1]).abs() <= WELD {
                        return i;
                    }
                }
            }
        }
        let i = self.pos.len() as u32;
        self.pos.push(p);
        self.keys.insert(k, i);
        i
    }

    /// A vertex that is never shared (cell-interior).
    fn private(&mut self, p: P) -> u32 {
        self.pos.push(p);
        (self.pos.len() - 1) as u32
    }
}

impl RockLayer {
    /// Generate the layer for tile `tile` covering `rect` (x0, z0, x1, z1).
    pub fn build(rect: [f32; 4], tile: [i32; 2], spec: &RockSpec) -> Self {
        let r64 = [f64::from(rect[0]), f64::from(rect[1]), f64::from(rect[2]), f64::from(rect[3])];
        // Seed: hash(tile, "rocks") combined with the spec seed.
        let tag = u64::from(hash_u32(u32::from_le_bytes(*b"rock")));
        let seed = hash_u64(
            tag ^ (u64::from(tile[0] as u32) << 32 | u64::from(tile[1] as u32)) ^ u64::from(spec.seed),
        );
        let mut rng = Pcg32::new(seed, 0x726f_636b);
        let spacing = f64::from(spec.cell_size.max(0.5)) * 0.85;
        let sites = poisson(r64, spacing, &mut rng);

        // Bucket sites for neighbour lookup.
        let bs = spacing * 2.0;
        let bw = ((r64[2] - r64[0]) / bs).ceil() as usize + 1;
        let bh = ((r64[3] - r64[1]) / bs).ceil() as usize + 1;
        let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); bw * bh];
        let bucket = |p: P| (((p[0] - r64[0]) / bs) as usize, ((p[1] - r64[1]) / bs) as usize);
        for (i, &s) in sites.iter().enumerate() {
            let (bx, bz) = bucket(s);
            buckets[bz * bw + bx].push(i as u32);
        }

        let mut welder = Welder { pos: Vec::new(), keys: BTreeMap::new() };
        let mut edge_mid: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        // Per-cell output in vertex-id form: (cell, centroid, triangles [(ids, top)], ids that are corners, ring ids).
        let mut tri_ids: Vec<([u32; 3], bool, u32)> = Vec::new();
        let mut is_ring: BTreeMap<u32, bool> = BTreeMap::new();
        let mut is_corner: BTreeMap<u32, bool> = BTreeMap::new();
        let mut is_mid: BTreeMap<u32, bool> = BTreeMap::new();
        let mut is_center: BTreeMap<u32, bool> = BTreeMap::new();
        let mut centroids: Vec<P> = Vec::new();
        let mut cell_areas = Vec::new();
        let rf = f64::from(spec.ring_fraction.clamp(0.02, 0.6));

        for (i, &s) in sites.iter().enumerate() {
            let mut poly = vec![[r64[0], r64[1]], [r64[2], r64[1]], [r64[2], r64[3]], [r64[0], r64[3]]];
            let (bx, bz) = bucket(s);
            for z in bz.saturating_sub(2)..(bz + 3).min(bh) {
                for x in bx.saturating_sub(2)..(bx + 3).min(bw) {
                    for &j in &buckets[z * bw + x] {
                        if j as usize == i {
                            continue;
                        }
                        let o = sites[j as usize];
                        poly = clip(&poly, [(s[0] + o[0]) * 0.5, (s[1] + o[1]) * 0.5], sub(o, s));
                    }
                }
            }
            // Weld, drop repeated ids.
            let mut ids: Vec<u32> = Vec::with_capacity(poly.len());
            for p in poly {
                let id = welder.id(p);
                if ids.last() != Some(&id) {
                    ids.push(id);
                }
            }
            while ids.len() > 1 && ids.first() == ids.last() {
                ids.pop();
            }
            if ids.len() < 3 {
                continue;
            }
            // Area centroid of the welded polygon.
            let (mut a2, mut cx, mut cz) = (0.0, 0.0, 0.0);
            for k in 0..ids.len() {
                let (p, q) = (welder.pos[ids[k] as usize], welder.pos[ids[(k + 1) % ids.len()] as usize]);
                let c = p[0] * q[1] - q[0] * p[1];
                a2 += c;
                cx += (p[0] + q[0]) * c;
                cz += (p[1] + q[1]) * c;
            }
            if a2.abs() < 1e-6 {
                continue;
            }
            let cell = centroids.len() as u32;
            let c = [cx / (3.0 * a2), cz / (3.0 * a2)];
            centroids.push(c);
            cell_areas.push((a2.abs() * 0.5) as f32);
            // Outer ring: corners + one welded midpoint per edge (shared edges get the same midpoint id).
            let mut outer: Vec<u32> = Vec::with_capacity(ids.len() * 2);
            for k in 0..ids.len() {
                let (a, b) = (ids[k], ids[(k + 1) % ids.len()]);
                outer.push(a);
                is_corner.insert(a, true);
                is_ring.insert(a, true);
                let key = (a.min(b), a.max(b));
                let mid = match edge_mid.get(&key) {
                    Some(&m) => m,
                    None => {
                        let (pa, pb) = (welder.pos[key.0 as usize], welder.pos[key.1 as usize]);
                        let m = welder.private([(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5]);
                        edge_mid.insert(key, m);
                        m
                    }
                };
                is_ring.insert(mid, true);
                outer.push(mid);
            }
            let center = welder.private(c);
            is_center.insert(center, true);
            let towards = |p: P, t: f64| [c[0] + (p[0] - c[0]) * t, c[1] + (p[1] - c[1]) * t];
            let inset: Vec<u32> = outer
                .iter()
                .map(|&o| {
                    let id = welder.private(towards(welder.pos[o as usize], 1.0 - rf));
                    if is_corner.contains_key(&o) {
                        is_corner.insert(id, true);
                    }
                    id
                })
                .collect();
            let mid: Vec<u32> = outer
                .iter()
                .map(|&o| {
                    let id = welder.private(towards(welder.pos[o as usize], (1.0 - rf) * 0.5));
                    is_mid.insert(id, true);
                    id
                })
                .collect();
            let m = outer.len();
            for k in 0..m {
                let k1 = (k + 1) % m;
                tri_ids.push(([center, mid[k], mid[k1]], true, cell));
                tri_ids.push(([mid[k], inset[k], inset[k1]], true, cell));
                tri_ids.push(([mid[k], inset[k1], mid[k1]], true, cell));
                tri_ids.push(([inset[k], outer[k], outer[k1]], false, cell));
                tri_ids.push(([inset[k], outer[k1], inset[k1]], false, cell));
            }
        }

        // Orient every triangle to face +Y (front-facing from above with our CCW convention).
        let pos = &welder.pos;
        for (t, _, _) in &mut tri_ids {
            let (p0, p1, p2) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
            let (e1, e2) = (sub(p1, p0), sub(p2, p0));
            if e1[1] * e2[0] - e1[0] * e2[1] < 0.0 {
                t.swap(1, 2);
            }
        }
        // Neighbours via an ordered edge map.
        let mut edges: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        let mut tris: Vec<RockTri> = tri_ids
            .iter()
            .map(|(_, top, _)| RockTri { neighbours: [NO_NEIGHBOUR; 3], flags: if *top { T_TOP } else { 0 } })
            .collect();
        for (ti, (t, _, _)) in tri_ids.iter().enumerate() {
            for e in 0..3 {
                let (a, b) = (t[e], t[(e + 1) % 3]);
                let key = (a.min(b), a.max(b));
                if let Some((oti, oe)) = edges.remove(&key) {
                    tris[ti].neighbours[e] = oti;
                    tris[oti as usize].neighbours[oe as usize] = ti as u32;
                } else {
                    edges.insert(key, (ti as u32, e as u32));
                }
            }
        }
        // Expand to unindexed vertices with per-cell attributes.
        let mut vertices = Vec::with_capacity(tri_ids.len() * 3);
        for (t, _, cell) in &tri_ids {
            let c = centroids[*cell as usize];
            for &id in t {
                let p = pos[id as usize];
                let d = sub(c, p);
                let len = dot(d, d).sqrt();
                let dir = if len > 1e-9 { [(d[0] / len) as f32, (d[1] / len) as f32] } else { [0.0, 0.0] };
                let mut flags = 0;
                if is_ring.contains_key(&id) {
                    flags |= V_RING;
                }
                if is_corner.contains_key(&id) {
                    flags |= V_CORNER;
                }
                if is_mid.contains_key(&id) {
                    flags |= V_MID;
                }
                if is_center.contains_key(&id) {
                    flags |= V_CENTER;
                }
                vertices.push(RockVertex { xz: [p[0] as f32, p[1] as f32], dir, cell: *cell, flags });
            }
        }
        let centroids = centroids.iter().map(|c| [c[0] as f32, c[1] as f32]).collect();
        Self {
            rect,
            vertices,
            tris,
            cells: cell_areas.len() as u32,
            cell_areas,
            centroids,
            ring_fraction: rf as f32,
        }
    }

    /// Per-cell rock weights [amount, kept, centroid x, centroid z] from the mask at each centroid. A cell is kept
    /// with probability `coverage × smoothstep(amount) × cluster` (deterministic per cell): low-frequency cluster noise
    /// groups slabs with grass between groups, partly rocky slopes get scattered stones, cliffs stay dense. The shore
    /// band drives selection directly (rocky banks). Paths over the centroid drop the cell.
    pub fn cell_weights(&self, hf: &crate::Heightfield, spec: &RockSpec) -> Vec<[f32; 4]> {
        self.centroids
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let s = hf.rock_at(spec, c[0], c[1]);
                let a = s.amount.max(s.shore * spec.shore_amount * (1.0 - s.water));
                let t = ((a - 0.15) / 0.7).clamp(0.0, 1.0);
                let n = crate::noise::fbm2(c[0] * 0.07, c[1] * 0.07, spec.seed ^ 0xc1_u32, 2, 2.0, 0.5);
                let cluster = ((n + 0.35) / 0.6).clamp(0.0, 1.0);
                let p = spec.coverage * t * t * (3.0 - 2.0 * t) * cluster.max(s.shore);
                let r =
                    f64::from(hash_u32((i as u32).wrapping_mul(0x9e37_79b9) ^ spec.seed) >> 8) / 16_777_216.0;
                let kept = f64::from(p) > r && s.path < 0.3;
                [a, if kept { 1.0 } else { 0.0 }, c[0], c[1]]
            })
            .collect()
    }

    /// Deterministic content hash (cross-OS determinism checks).
    pub fn content_hash(&self) -> u64 {
        let mut h = 0x524f_434b_u64;
        for w in bytemuck::cast_slice::<RockVertex, u32>(&self.vertices) {
            h = hash_u64(h ^ u64::from(*w));
        }
        for w in bytemuck::cast_slice::<RockTri, u32>(&self.tris) {
            h = hash_u64(h ^ u64::from(*w).rotate_left(17));
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(seed: u32) -> RockLayer {
        RockLayer::build([-30.0, -30.0, 30.0, 30.0], [0, 0], &RockSpec { seed, ..Default::default() })
    }

    #[test]
    fn watertight() {
        let l = layer(1);
        let on_border = |p: [f32; 2]| {
            let e = 1e-3;
            (p[0] - l.rect[0]).abs() < e
                || (p[0] - l.rect[2]).abs() < e
                || (p[1] - l.rect[1]).abs() < e
                || (p[1] - l.rect[3]).abs() < e
        };
        let mut border_edges = 0;
        for (ti, t) in l.tris.iter().enumerate() {
            for e in 0..3 {
                let n = t.neighbours[e];
                if n == NO_NEIGHBOUR {
                    // Only allowed on the tile border.
                    let a = l.vertices[ti * 3 + e].xz;
                    let b = l.vertices[ti * 3 + (e + 1) % 3].xz;
                    assert!(on_border(a) && on_border(b), "open interior edge {a:?}-{b:?}");
                    border_edges += 1;
                } else {
                    assert!(l.tris[n as usize].neighbours.contains(&(ti as u32)), "asymmetric neighbour");
                }
            }
        }
        assert!(border_edges > 0);
        // Every triangle faces up (positive area with our orientation).
        for t in l.vertices.as_chunks::<3>().0 {
            let (e1, e2) = (
                [t[1].xz[0] - t[0].xz[0], t[1].xz[1] - t[0].xz[1]],
                [t[2].xz[0] - t[0].xz[0], t[2].xz[1] - t[0].xz[1]],
            );
            assert!(e1[1] * e2[0] - e1[0] * e2[1] > 0.0, "degenerate or flipped triangle");
        }
    }

    #[test]
    fn deterministic_by_seed() {
        assert_eq!(layer(1).content_hash(), layer(1).content_hash());
        assert_ne!(layer(1).content_hash(), layer(2).content_hash());
    }

    #[test]
    fn cell_selection_follows_the_mask() {
        let spec = RockSpec::default();
        let l = layer(1);
        // Flat ground: no cell kept. Steep ramp: a clustered share of cells kept. A path drops the cells under it.
        let flat = crate::Heightfield::flat(121, 0.5, [-30.0, -30.0]);
        assert!(l.cell_weights(&flat, &spec).iter().all(|w| w[1] == 0.0));
        let mut steep = crate::Heightfield::flat(121, 0.5, [-30.0, -30.0]);
        for z in 0..121 {
            for x in 0..121 {
                steep.h[z * 121 + x] = x as f32 * 0.5 * 1.6;
            }
        }
        let kept =
            |hf: &crate::Heightfield| l.cell_weights(hf, &spec).iter().filter(|w| w[1] > 0.0).count() as f32;
        let share = kept(&steep) / l.cells as f32;
        // Cluster noise leaves grass between slab groups even on fully steep ground.
        assert!((0.3..=spec.coverage + 0.1).contains(&share), "kept share {share}");
        steep.features.paths.push(crate::PathIntent { points: vec![[0.0, -40.0], [0.0, 40.0]], width: 6.0 });
        let on_path = l
            .centroids
            .iter()
            .zip(l.cell_weights(&steep, &spec))
            .filter(|(c, w)| c[0].abs() < 2.0 && w[1] > 0.0)
            .count();
        assert_eq!(on_path, 0, "cells under a path must not be kept");
    }

    #[test]
    fn cell_size_in_range() {
        let l = layer(3);
        let spec = RockSpec::default();
        let mean_area = l.cell_areas.iter().sum::<f32>() / l.cells as f32;
        let diameter = 2.0 * (mean_area / std::f32::consts::PI).sqrt();
        assert!(
            diameter > spec.cell_size * 0.6 && diameter < spec.cell_size * 1.6,
            "mean cell diameter {diameter} vs {}",
            spec.cell_size
        );
        // Top area ≈ half the triangles; corners a minority of vertices.
        let top = l.tris.iter().filter(|t| t.flags & T_TOP != 0).count() as f32 / l.tris.len() as f32;
        assert!((0.4..0.8).contains(&top), "top share {top}");
        let corners =
            l.vertices.iter().filter(|v| v.flags & V_CORNER != 0).count() as f32 / l.vertices.len() as f32;
        assert!((0.08..0.4).contains(&corners), "corner share {corners}");
    }
}
