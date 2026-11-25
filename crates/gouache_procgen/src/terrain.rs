//! Diorama heightfield: deterministic base function, smooth normals, slope/curvature colouring.

use glam::Vec3;
use gouache_math::mesh::{MeshData, Vertex, unorm8};
use gouache_math::{lerp, smoothstep};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::noise::fbm2;

/// sRGB colour as 0..1 floats (palette entries).
pub type Srgb = [f32; 3];

/// Parameters of the procedural terrain base.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TerrainSpec {
    /// Generator seed.
    pub seed: u32,
    /// Edge length of the square patch (m), centred on the origin.
    pub size_m: f32,
    /// Sample spacing (m).
    pub cell_m: f32,
    /// Hill amplitude (m).
    pub amplitude_m: f32,
    /// Dominant feature wavelength (m).
    pub feature_m: f32,
    /// Radius of the gently flattened centre (m); 0 disables.
    pub flat_radius_m: f32,
    /// Grass colour.
    pub grass: Srgb,
    /// Dry/warm grass colour (blended by noise).
    pub grass_dry: Srgb,
    /// Dirt colour.
    pub dirt: Srgb,
    /// Rock colour on steep slopes.
    pub rock: Srgb,
    /// Painted sand colour (material brush).
    pub sand: Srgb,
    /// Automatic rock slabs on steep ground (mask + cell layer).
    pub rocks: crate::rocks::RockSpec,
    /// Grass field rules (G3).
    pub grass_field: crate::grass::GrassSpec,
    /// Season of the palette (ADR-031): runtime only, derived from the look's day of year
    /// (`SceneDoc::sync_season`), never saved; summer = the authored colours.
    #[serde(skip)]
    pub season: crate::season::SeasonWeights,
}

impl Default for TerrainSpec {
    fn default() -> Self {
        Self {
            seed: 1,
            size_m: 150.0,
            cell_m: 0.5,
            amplitude_m: 6.0,
            feature_m: 60.0,
            flat_radius_m: 25.0,
            // Meadow green (user, 2026-11-20: "the grass should be greener at daytime"); dry blotches yellow-green.
            grass: [0.52, 0.70, 0.30],
            grass_dry: [0.72, 0.74, 0.40],
            dirt: [0.62, 0.48, 0.34],
            rock: [0.60, 0.57, 0.52],
            sand: [0.90, 0.80, 0.58],
            rocks: crate::rocks::RockSpec::default(),
            grass_field: crate::grass::GrassSpec::default(),
            season: crate::season::SeasonWeights::SUMMER,
        }
    }
}

/// Regular grid of heights.
#[derive(Clone, Debug)]
pub struct Heightfield {
    /// Samples per side.
    pub n: usize,
    /// Spacing (m).
    pub cell: f32,
    /// World x/z of sample (0, 0).
    pub origin: [f32; 2],
    /// Row-major heights (z rows, x columns).
    pub h: Vec<f32>,
    /// Paths and water the masks depend on.
    pub features: crate::rocks::TerrainFeatures,
    /// Painted material weights per sample [dirt, sand, mud] (material brush); empty until something is painted.
    pub paint: Vec<[f32; 3]>,
    /// Grass brush layer per sample: [blade height scale (× the look's length), density 0..1 (fraction of the
    /// blades the automatic rules allow)]; empty until the grass brush is used ([1, 1] everywhere).
    pub grass: Vec<[f32; 2]>,
    /// Canopy shade per sample 0..1 (trees, ADR-037): grass grows thinner and shorter under crowns. Empty = none.
    pub canopy: Vec<f32>,
    /// Plants brush layer per sample (ADR-096, `brush::PlantKind`): [flowers, cattails, lily pads], each
    /// -1..1: 0 leaves the automatic rules alone, 1 plants as densely as the rules allow, -1 none. Empty = all 0.
    pub plants: Vec<[f32; 3]>,
}

impl Heightfield {
    /// Evaluate the deterministic base function for `spec`.
    pub fn generate(spec: &TerrainSpec) -> Self {
        let n = (spec.size_m / spec.cell_m).round() as usize + 1;
        let half = spec.size_m * 0.5;
        let mut h = vec![0.0; n * n];
        for z in 0..n {
            for x in 0..n {
                let wx = -half + x as f32 * spec.cell_m;
                let wz = -half + z as f32 * spec.cell_m;
                h[z * n + x] = base_height(spec, wx, wz);
            }
        }
        Self {
            n,
            cell: spec.cell_m,
            origin: [-half, -half],
            h,
            features: Default::default(),
            paint: Vec::new(),
            grass: Vec::new(),
            canopy: Vec::new(),
            plants: Vec::new(),
        }
    }

    /// A flat field (tests, tools).
    pub fn flat(n: usize, cell: f32, origin: [f32; 2]) -> Self {
        Self {
            n,
            cell,
            origin,
            h: vec![0.0; n * n],
            features: Default::default(),
            paint: Vec::new(),
            grass: Vec::new(),
            canopy: Vec::new(),
            plants: Vec::new(),
        }
    }

    /// Height at grid sample (clamped).
    pub fn at(&self, x: isize, z: isize) -> f32 {
        let c = |v: isize| v.clamp(0, self.n as isize - 1) as usize;
        self.h[c(z) * self.n + c(x)]
    }

    /// Bilinear height at world (x, z).
    pub fn sample(&self, wx: f32, wz: f32) -> f32 {
        let gx = (wx - self.origin[0]) / self.cell;
        let gz = (wz - self.origin[1]) / self.cell;
        let (fx, fz) = (gx.floor(), gz.floor());
        let (ix, iz) = (fx as isize, fz as isize);
        let (tx, tz) = (gx - fx, gz - fz);
        let a = lerp(self.at(ix, iz), self.at(ix + 1, iz), tx);
        let b = lerp(self.at(ix, iz + 1), self.at(ix + 1, iz + 1), tx);
        lerp(a, b, tz)
    }

    /// Plants brush layer at a world point (bilinear; 0 where nothing was brushed). See [`Heightfield::plants`].
    pub fn plants_at(&self, wx: f32, wz: f32) -> [f32; 3] {
        if self.plants.len() != self.h.len() {
            return [0.0; 3];
        }
        let gx = ((wx - self.origin[0]) / self.cell).clamp(0.0, (self.n - 1) as f32);
        let gz = ((wz - self.origin[1]) / self.cell).clamp(0.0, (self.n - 1) as f32);
        let (ix, iz) = ((gx as usize).min(self.n - 2), (gz as usize).min(self.n - 2));
        let (tx, tz) = (gx - ix as f32, gz - iz as f32);
        let p = |x: usize, z: usize| self.plants[z * self.n + x];
        let (a, b, c, d) = (p(ix, iz), p(ix + 1, iz), p(ix, iz + 1), p(ix + 1, iz + 1));
        std::array::from_fn(|k| lerp(lerp(a[k], b[k], tx), lerp(c[k], d[k], tx), tz))
    }

    /// How much (x, z) is a path, 0..1: painted dirt (the path brush) or a path intent's strip. Walls open an arch
    /// where a path crosses them (G7).
    pub fn path_at(&self, wx: f32, wz: f32) -> f32 {
        let dirt = if self.paint.len() == self.h.len() {
            let gx = ((wx - self.origin[0]) / self.cell).clamp(0.0, (self.n - 1) as f32);
            let gz = ((wz - self.origin[1]) / self.cell).clamp(0.0, (self.n - 1) as f32);
            let (ix, iz) = ((gx as usize).min(self.n - 2), (gz as usize).min(self.n - 2));
            let (tx, tz) = (gx - ix as f32, gz - iz as f32);
            let d = |x: usize, z: usize| self.paint[z * self.n + x][0];
            lerp(lerp(d(ix, iz), d(ix + 1, iz), tx), lerp(d(ix, iz + 1), d(ix + 1, iz + 1), tx), tz)
        } else {
            0.0
        };
        dirt.max(self.features.path_near(wx, wz, 0.0))
    }

    /// Flowers brush layer for an inclusive grid rectangle, row-major, packed for upload (R8: 128 + 127 × layer, so
    /// untouched ground is exactly 0 to the shader).
    pub fn flower_rect(&self, [x0, z0, x1, z1]: [usize; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity((x1 - x0 + 1) * (z1 - z0 + 1));
        for z in z0..=z1 {
            for x in x0..=x1 {
                let v = self.plants.get(z * self.n + x).map_or(0.0, |p| p[0]);
                out.push((128.0 + 127.0 * v.clamp(-1.0, 1.0)).round() as u8);
            }
        }
        out
    }

    /// Smooth normal from central differences.
    pub fn normal(&self, x: isize, z: isize) -> Vec3 {
        let dx = self.at(x + 1, z) - self.at(x - 1, z);
        let dz = self.at(x, z + 1) - self.at(x, z - 1);
        Vec3::new(-dx, 2.0 * self.cell, -dz).normalize()
    }

    /// Laplacian (positive in valleys/concave areas).
    pub fn curvature(&self, x: isize, z: isize) -> f32 {
        self.curvature_at(x, z, 1)
    }

    /// Laplacian with a stencil of `r` cells: curvature at the scale of hollows, not of individual bumps.
    pub fn curvature_at(&self, x: isize, z: isize, r: isize) -> f32 {
        let c = self.at(x, z);
        let d = self.cell * r as f32;
        (self.at(x + r, z) + self.at(x - r, z) + self.at(x, z + r) + self.at(x, z - r) - 4.0 * c) / (d * d)
    }

    /// Stencil reach (cells) of a vertex's derived attributes (curvature AO): a height edit at sample s
    /// changes vertices up to this many cells away. Dirty rectangles must be grown by it before re-meshing.
    pub fn vertex_reach(&self) -> usize {
        2 * (2.0 / self.cell).round().max(1.0) as usize + 1
    }

    /// The render vertex at grid sample (x, z). `mesh()` is made of exactly these, so partial updates match.
    pub fn vertex(&self, spec: &TerrainSpec, x: usize, z: usize) -> Vertex {
        let (xi, zi) = (x as isize, z as isize);
        let wx = self.origin[0] + x as f32 * self.cell;
        let wz = self.origin[1] + z as f32 * self.cell;
        let nrm = self.normal(xi, zi);
        let slope = 1.0 - nrm.y;
        // Painted AO follows hollows (~2-4 m), not per-sample bumps (which read as mottling).
        let r = (2.0 / self.cell).round().max(1.0) as isize;
        let curv = 0.5 * (self.curvature_at(xi, zi, r) + self.curvature_at(xi, zi, 2 * r));
        let rock = self.rock_at(&spec.rocks, wx, wz);
        let paint = self.paint.get(z * self.n + x).copied().unwrap_or_default();
        let mut c = terrain_color(spec, [wx, wz], slope, curv, self.h[z * self.n + x], rock, paint);
        // Forest floor under crowns (ADR-037): leaf mould, darker and browner than the meadow (rock and paths keep
        // their own colours: they are already in `c` and the mould only tints).
        let shade = self.canopy.get(z * self.n + x).copied().unwrap_or(0.0)
            * (1.0 - rock.amount)
            * crate::tree::floor_patch(wx, wz);
        if shade > 0.0 {
            let mould = [spec.dirt[0] * 0.62, spec.dirt[1] * 0.56, spec.dirt[2] * 0.44];
            let k = 0.7 * shade;
            c = [c[0] + (mould[0] - c[0]) * k, c[1] + (mould[1] - c[1]) * k, c[2] + (mould[2] - c[2]) * k];
        }
        // Concave areas collect a little painted-in occlusion.
        let ao = (1.0 - (curv * 2.0).clamp(0.0, 0.35)).clamp(0.0, 1.0);
        Vertex {
            pos: [wx, self.h[z * self.n + x], wz],
            normal: nrm.to_array(),
            color: [unorm8(c[0]), unorm8(c[1]), unorm8(c[2]), unorm8(ao)],
            params: [230, 40, 1, 0],
        }
    }

    /// First hit of a ray with the terrain surface (world space), by marching half-cell steps and bisecting the
    /// crossing. `None` if the ray leaves the field or exceeds `max_t` without hitting.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_t: f32) -> Option<Vec3> {
        let dir = dir.normalize_or_zero();
        if dir == Vec3::ZERO {
            return None;
        }
        let step = self.cell * 0.5;
        let above = |p: Vec3| p.y - self.sample(p.x, p.z);
        let (mut t0, mut t) = (0.0, step);
        let mut prev = above(origin);
        while t <= max_t {
            let p = origin + dir * t;
            let d = above(p);
            if d <= 0.0 && prev > 0.0 {
                let (mut a, mut b) = (t0, t);
                for _ in 0..20 {
                    let m = 0.5 * (a + b);
                    if above(origin + dir * m) > 0.0 { a = m } else { b = m }
                }
                return Some(origin + dir * b);
            }
            prev = d;
            t0 = t;
            t += step;
        }
        None
    }

    /// Build the render mesh with procedural vertex colouring.
    pub fn mesh(&self, spec: &TerrainSpec) -> MeshData {
        let n = self.n;
        // Vertices in parallel (each a function of the heightfield alone; ADR-094: ~50 ms serial at 0.25 m cells).
        let vertices = (0..n * n).into_par_iter().map(|k| self.vertex(spec, k % n, k / n)).collect();
        let mut m = MeshData { vertices, indices: Vec::new() };
        for z in 0..n - 1 {
            for x in 0..n - 1 {
                let i = (z * n + x) as u32;
                let (a, b, c, d) = (i, i + 1, i + n as u32, i + n as u32 + 1);
                // Alternate diagonals to avoid directional faceting.
                if (x + z) % 2 == 0 {
                    m.indices.extend_from_slice(&[a, c, b, b, c, d]);
                } else {
                    m.indices.extend_from_slice(&[a, c, d, a, d, b]);
                }
            }
        }
        m
    }
}

fn base_height(spec: &TerrainSpec, x: f32, z: f32) -> f32 {
    let f = 1.0 / spec.feature_m;
    let mut h = fbm2(x * f, z * f, spec.seed, 5, 2.0, 0.45) * spec.amplitude_m * 2.0;
    // Soft swell so the diorama reads as a raised island of land.
    let r = (x * x + z * z).sqrt();
    let half = spec.size_m * 0.5;
    h -= smoothstep(half * 0.55, half, r) * spec.amplitude_m * 0.8;
    if spec.flat_radius_m > 0.0 {
        let t = smoothstep(spec.flat_radius_m, spec.flat_radius_m * 1.8, r);
        let centre = fbm2(0.0, 0.0, spec.seed, 5, 2.0, 0.45) * spec.amplitude_m * 2.0;
        h = lerp(centre + (h - centre) * 0.08, h, t);
    }
    h
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

/// Procedural albedo: soft low-frequency blotches of fresh/dry grass, dirt in patches, rock on slopes.
/// Material rules (G2): fresh/dry grass blotches, drier on higher ground, dirt patches and dirt/mud collecting in
/// hollows (2-4 m curvature), rock on steep slopes with a noise-broken threshold so edges never follow contours.
fn terrain_color(
    spec: &TerrainSpec,
    [x, z]: [f32; 2],
    slope: f32,
    curv: f32,
    height: f32,
    rock: crate::rocks::RockSample,
    paint: [f32; 3],
) -> [f32; 3] {
    let blotch = fbm2(x * 0.045, z * 0.045, spec.seed ^ 0xabc, 4, 2.0, 0.5) * 0.5 + 0.5;
    let fine = fbm2(x * 0.35, z * 0.35, spec.seed ^ 0x123, 3, 2.0, 0.5) * 0.5 + 0.5;
    let dry = ((smoothstep(0.35, 0.75, blotch) + smoothstep(1.5, 6.0, height) * 0.5) * spec.season.dryness())
        .min(1.0);
    let (grass, grass_dry) = spec.season.grass_colors(spec.grass, spec.grass_dry);
    let mut c = mix3(grass, grass_dry, dry);
    let dirt_mask =
        smoothstep(0.62, 0.78, fbm2(x * 0.03, z * 0.03, spec.seed ^ 0x77, 3, 2.0, 0.5) * 0.5 + 0.5);
    c = mix3(c, spec.dirt, dirt_mask * 0.7);
    // Hollows: dirt washes in, a little darker (damp) at the bottom.
    // Only real hollows (valley floors, pond rims, hill feet stay grassy): a low threshold traced every crease of the
    // base noise as a network of bright lines and drew a ring at the foot of every raised hill (G2 pass critic).
    let hollow = smoothstep(0.08, 0.2, curv) * (0.6 + 0.4 * fine) * 0.6;
    let damp = [spec.dirt[0] * 0.8, spec.dirt[1] * 0.78, spec.dirt[2] * 0.8];
    c = mix3(c, mix3(spec.dirt, damp, smoothstep(0.12, 0.25, curv)), hollow);
    // Painted materials (explicit intent) over the automatic grass/dirt rules; rock and paths still win below.
    let mud = [spec.dirt[0] * 0.62, spec.dirt[1] * 0.58, spec.dirt[2] * 0.55];
    // Painted dirt is trodden earth: darker and a little redder than the pale dirt of the automatic patches, so a
    // painted track reads as a path, not a pale stripe.
    let earth = [spec.dirt[0] * 0.8, spec.dirt[1] * 0.68, spec.dirt[2] * 0.56];
    c = mix3(c, earth, paint[0]);
    c = mix3(c, spec.sand, paint[1]);
    c = mix3(c, mud, paint[2]);
    // Ground under the rock slabs (same mask as the slabs, so they agree): gravelly rock colour. With rocks disabled,
    // the old slope rule (noise-broken threshold) still gives steep ground a rocky tone.
    if spec.rocks.enabled {
        // Steep ground *is* rock: the surface itself takes the (slightly shaded) rock colour, so joints between slabs
        // read as stone, not grass. Banks keep some mud.
        let under = smoothstep(0.3, 0.7, rock.amount) * (1.0 - 0.5 * rock.shore);
        // Only the cracks between slabs show this: deep, shadowed stone (a lighter tone reads as grout: critic 5).
        let stone = [spec.rock[0] * 0.42, spec.rock[1] * 0.42, spec.rock[2] * 0.40];
        c = mix3(c, stone, under);
        c = mix3(c, mud, rock.shore * 0.35);
    } else {
        let jag = fbm2(x * 0.12, z * 0.12, spec.seed ^ 0x2b, 3, 2.0, 0.5) * 0.08;
        c = mix3(c, spec.rock, smoothstep(0.22 + jag, 0.38 + jag, slope));
    }
    // Paths: packed dirt (paths always win over rock).
    let packed = [spec.dirt[0] * 0.92, spec.dirt[1] * 0.88, spec.dirt[2] * 0.85];
    c = mix3(c, packed, rock.path * 0.9);
    // Water (ADR-058): ground darkens where it is wet (a band above the waterline), and the floor is dark olive silt.
    c = mix3(c, [c[0] * 0.55, c[1] * 0.55, c[2] * 0.52], rock.wet * 0.85);
    let silt = [spec.dirt[0] * 0.36, spec.dirt[1] * 0.37, spec.dirt[2] * 0.30];
    c = mix3(c, silt, rock.submerged);
    let v = 0.92 + fine * 0.16;
    [c[0] * v, c[1] * v, c[2] * v]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raycast_hits_surface() {
        let spec = TerrainSpec { size_m: 40.0, cell_m: 0.5, ..Default::default() };
        let hf = Heightfield::generate(&spec);
        let hit = hf.raycast(Vec3::new(3.0, 50.0, -2.0), Vec3::new(0.1, -1.0, 0.05), 200.0).unwrap();
        assert!((hit.y - hf.sample(hit.x, hit.z)).abs() < 1e-3);
        assert!(hf.raycast(Vec3::new(0.0, 50.0, 0.0), Vec3::Y, 200.0).is_none());
    }

    #[test]
    fn mesh_valid_and_deterministic() {
        let spec = TerrainSpec { size_m: 20.0, cell_m: 1.0, ..Default::default() };
        let hf = Heightfield::generate(&spec);
        let m = hf.mesh(&spec);
        m.validate().unwrap();
        assert_eq!(m.triangles(), 20 * 20 * 2);
        assert_eq!(m.content_hash(), Heightfield::generate(&spec).mesh(&spec).content_hash());
    }

    #[test]
    fn sample_matches_grid() {
        let spec = TerrainSpec { size_m: 10.0, cell_m: 1.0, ..Default::default() };
        let hf = Heightfield::generate(&spec);
        assert!((hf.sample(-5.0, -5.0) - hf.at(0, 0)).abs() < 1e-5);
    }
}
