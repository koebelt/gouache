//! Water plants by current (ADR-061): still water gets lily pads (some flowering) and cattails, slow water only
//! cattails, fast water nothing. Cattails stand in the shallows and on the wet bank edge; pads float where the water
//! is deep enough. Deterministic scatter on a jittered 0.6 m lattice (hash of the lattice cell and body index); the
//! result is a mesh drawn with the scene (the water pass leaves pixels where a pad or stem is in front).
//!
//! Plants move (ADR-093, plants.wgsl): stems and blades are material [`MAT_SWAY`] and bend in the shared foliage wind
//! by their height above the foot (`params[3]` = height / [`SWAY_REF`] m); pads and their flowers are [`MAT_FLOAT`]
//! and drift and bob on the water as a unit. `params[0]` (roughness, unused by the G-buffer) holds the plant's
//! phase, so neighbouring clumps do not sway in step.

use gouache_math::mesh::{MeshData, Vertex};
use gouache_math::rng::hash3;

use crate::terrain::Heightfield;
use crate::water_body::{FAST_SPEED, SLOW_SPEED};

const LATTICE: f32 = 0.6;

/// Material id of rooted plants that bend in the wind (stems, leaf blades).
pub const MAT_SWAY: u8 = 6;
/// Material id of floating plants that drift and bob as a unit (lily pads, their flowers).
pub const MAT_FLOAT: u8 = 7;
/// Height (m) above the foot at which `params[3]` reaches 255.
pub const SWAY_REF: f32 = 2.0;

fn h01(h: u32, k: u32) -> f32 {
    (gouache_math::rng::hash_u32(h ^ k.wrapping_mul(0x9e37_79b9)) >> 8) as f32 / 16_777_216.0
}

/// How a plant part moves: its material, phase (0..1) and, for swaying parts, the foot height (m).
#[derive(Clone, Copy)]
struct Motion {
    mat: u8,
    phase: f32,
    foot: f32,
}

fn vtx(p: [f32; 3], n: [f32; 3], c: [u8; 3], translucency: f32, mo: Motion) -> Vertex {
    let w = if mo.mat == MAT_SWAY { ((p[1] - mo.foot) / SWAY_REF).clamp(0.0, 1.0) } else { 1.0 };
    Vertex {
        pos: p,
        normal: n,
        color: [c[0], c[1], c[2], 255],
        params: [(mo.phase * 255.0) as u8, (translucency * 255.0) as u8, mo.mat, (w * 255.0).round() as u8],
    }
}

/// A floating pad: a disc with a notch, at `y`; `flower` adds a small cup of petals.
fn lily_pad(m: &mut MeshData, c: [f32; 2], y: f32, r: f32, turn: f32, shade: f32, flower: Option<[u8; 3]>) {
    const SEG: usize = 12;
    let mo = Motion { mat: MAT_FLOAT, phase: turn / std::f32::consts::TAU, foot: y };
    let green = [(62.0 * shade) as u8, (112.0 * shade) as u8, (44.0 * shade) as u8];
    let rim = [(48.0 * shade) as u8, (92.0 * shade) as u8, (38.0 * shade) as u8];
    let base = m.vertices.len() as u32;
    m.vertices.push(vtx([c[0], y + 0.004, c[1]], [0.0, 1.0, 0.0], green, 0.3, mo));
    for k in 0..=SEG {
        // The notch: the first sector is left open.
        let a = turn + 0.5 + (k as f32 / SEG as f32) * (std::f32::consts::TAU - 0.5);
        let p = [c[0] + a.cos() * r, y, c[1] + a.sin() * r];
        m.vertices.push(vtx(p, [0.0, 1.0, 0.0], rim, 0.3, mo));
    }
    for k in 0..SEG as u32 {
        m.indices.extend_from_slice(&[base, base + 2 + k, base + 1 + k]);
    }
    if let Some(col) = flower {
        // Six petals as a shallow cup (two triangles each), centred on the pad.
        let fy = y + 0.02;
        let centre = m.vertices.len() as u32;
        m.vertices.push(vtx([c[0], fy + 0.03, c[1]], [0.0, 1.0, 0.0], [235, 205, 90], 0.4, mo));
        for k in 0..6 {
            let a = turn + k as f32 * std::f32::consts::TAU / 6.0;
            let (ca, sa) = (a.cos(), a.sin());
            let pr = r * 0.32;
            let tip = [c[0] + ca * pr, fy + 0.07, c[1] + sa * pr];
            let l = [c[0] + (a - 0.45).cos() * pr * 0.45, fy + 0.02, c[1] + (a - 0.45).sin() * pr * 0.45];
            let rr = [c[0] + (a + 0.45).cos() * pr * 0.45, fy + 0.02, c[1] + (a + 0.45).sin() * pr * 0.45];
            let n = [ca * 0.5, 0.85, sa * 0.5];
            let i = m.vertices.len() as u32;
            m.vertices.push(vtx(l, n, col, 0.5, mo));
            m.vertices.push(vtx(tip, n, col, 0.5, mo));
            m.vertices.push(vtx(rr, n, col, 0.5, mo));
            m.indices.extend_from_slice(&[centre, i, i + 1, centre, i + 1, i + 2]);
        }
    }
}

/// A tapered square prism from `a` to `b` (stems, the brown seed head).
fn prism(m: &mut MeshData, a: [f32; 3], b: [f32; 3], r0: f32, r1: f32, c: [u8; 3], mo: Motion) {
    let base = m.vertices.len() as u32;
    let off = [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]];
    for (p, r) in [(a, r0), (b, r1)] {
        for o in off {
            m.vertices.push(vtx([p[0] + o[0] * r, p[1], p[2] + o[1] * r], [o[0], 0.0, o[1]], c, 0.2, mo));
        }
    }
    for k in 0..4u32 {
        let (i0, i1) = (base + k, base + (k + 1) % 4);
        m.indices.extend_from_slice(&[i0, i1, i1 + 4, i0, i1 + 4, i0 + 4]);
    }
    // Cap the top.
    m.indices.extend_from_slice(&[base + 4, base + 5, base + 6, base + 4, base + 6, base + 7]);
}

/// A long leaf blade from `foot`, leaning along `lean` (xz) and curving over at the tip.
fn blade(m: &mut MeshData, foot: [f32; 3], lean: [f32; 2], len: f32, w: f32, c: [u8; 3], mo: Motion) {
    const SEGS: usize = 4;
    let side = [-lean[1], lean[0]];
    let base = m.vertices.len() as u32;
    for k in 0..=SEGS {
        let t = k as f32 / SEGS as f32;
        let out = t * t * 0.35 * len;
        let p = [foot[0] + lean[0] * out, foot[1] + t * len * (1.0 - 0.15 * t * t), foot[2] + lean[1] * out];
        let half = w * 0.5 * (1.0 - t * 0.9);
        let n = [lean[0] * 0.6, 0.4, lean[1] * 0.6];
        m.vertices.push(vtx([p[0] - side[0] * half, p[1], p[2] - side[1] * half], n, c, 0.35, mo));
        m.vertices.push(vtx([p[0] + side[0] * half, p[1], p[2] + side[1] * half], n, c, 0.35, mo));
    }
    for k in 0..SEGS as u32 {
        let i = base + 2 * k;
        m.indices.extend_from_slice(&[i, i + 1, i + 3, i, i + 3, i + 2]);
    }
}

/// A cattail clump at `c` standing on ground `g`: 3-6 stems with brown heads and leaf blades.
fn cattails(m: &mut MeshData, c: [f32; 2], g: f32, h: u32) {
    let stems = 3 + (h01(h, 1) * 4.0) as u32;
    for s in 0..stems {
        let a = h01(h, 10 + s) * std::f32::consts::TAU;
        let d = 0.05 + h01(h, 20 + s) * 0.3;
        let p = [c[0] + a.cos() * d, c[1] + a.sin() * d];
        let height = 0.9 + h01(h, 30 + s) * 0.7;
        let tilt = [a.cos() * 0.06, a.sin() * 0.06];
        let top = [p[0] + tilt[0] * height, g + height, p[1] + tilt[1] * height];
        let foot = [p[0], g - 0.1, p[1]];
        // One phase per stem (its blades move with it); the clump's stems differ a little.
        let mo = Motion { mat: MAT_SWAY, phase: h01(h, 70 + s), foot: foot[1] };
        prism(m, foot, top, 0.012, 0.007, [96, 122, 54], mo);
        // The seed head sits a little below the tip.
        let at = |t: f32| {
            [
                foot[0] + (top[0] - foot[0]) * t,
                foot[1] + (top[1] - foot[1]) * t,
                foot[2] + (top[2] - foot[2]) * t,
            ]
        };
        prism(m, at(0.72), at(0.86), 0.032, 0.03, [104, 66, 38], mo);
        // Two blades per stem, leaning out.
        for b in 0..2 {
            let la = a + (b as f32 - 0.5) * 1.6 + h01(h, 40 + s * 2 + b) * 0.6;
            blade(
                m,
                foot,
                [la.cos(), la.sin()],
                height * (0.75 + h01(h, 60 + s) * 0.3),
                0.045,
                [84, 128, 56],
                mo,
            );
        }
    }
}

/// Lily pads and cattails over the merged water of `hf` (one lattice over all bodies: overlapping strokes do not
/// double their plants; empty mesh when there is no water).
pub fn water_plants(hf: &Heightfield) -> MeshData {
    let mut m = MeshData::default();
    let bodies = &hf.features.bodies;
    let Some(b) = bodies
        .iter()
        .map(|b| b.bounds())
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
    else {
        return m;
    };
    let (i0, i1) = ((b[0] / LATTICE).floor() as i32, (b[2] / LATTICE).ceil() as i32);
    let (j0, j1) = ((b[1] / LATTICE).floor() as i32, (b[3] / LATTICE).ceil() as i32);
    for j in j0..=j1 {
        for i in i0..=i1 {
            let h = hash3(i, j, 0x5157);
            let x = (i as f32 + h01(h, 2)) * LATTICE;
            let z = (j as f32 + h01(h, 3)) * LATTICE;
            let Some(hit) = crate::water_body::merged_hit(bodies, x, z, 0.0) else { continue };
            if hit.dist > hit.radius * 0.75 || hit.speed >= FAST_SPEED || hit.foam > 0.3 {
                continue;
            }
            let g = hf.sample(x, z);
            let depth = hit.surface - g;
            let still = hit.speed < SLOW_SPEED;
            let roll = h01(h, 4);
            // Plants brush (ADR-096): more or fewer of each where the rules let it grow. Brushed-in pads crowd, so each
            // floats a few mm apart from its neighbours (none where unbrushed: same mesh as before).
            let brushed = hf.plants_at(x, z);
            let p_pad = crate::brush::plant_bias(0.2, brushed[2], 0.55);
            let p_cat = crate::brush::plant_bias(0.2, brushed[1], 0.7);
            if still && depth > 0.3 && roll < p_pad {
                let r = 0.2 + h01(h, 5) * 0.22;
                let flower = (h01(h, 6) < 0.18)
                    .then(|| if h01(h, 7) < 0.6 { [236, 150, 178] } else { [240, 236, 226] });
                let turn = h01(h, 8) * std::f32::consts::TAU;
                lily_pad(
                    &mut m,
                    [x, z],
                    hit.surface + 0.012 + h01(h, 10) * 0.004 * brushed[2].max(0.0),
                    r,
                    turn,
                    0.85 + h01(h, 9) * 0.3,
                    flower,
                );
            } else if (-0.12..0.45).contains(&depth) && roll >= 1.0 - p_cat {
                cattails(&mut m, [x, z], g, h);
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::water_body::WaterBody;

    fn with_body(slope: f32) -> Heightfield {
        let mut hf = Heightfield::flat(161, 0.25, [-20.0, -20.0]);
        let n = hf.n;
        for z in 0..n {
            for x in 0..n {
                hf.h[z * n + x] = -slope * (hf.origin[0] + x as f32 * hf.cell);
            }
        }
        let b = WaterBody::layout(&hf.clone(), &[[-15.0, 0.0], [15.0, 0.0]], 4.0, 1.0, 0.3).unwrap();
        hf.carve_body(&b);
        hf.features.bodies.push(b);
        hf
    }

    #[test]
    fn plants_follow_the_current() {
        let count = |m: &MeshData, above: f32| m.vertices.iter().filter(|v| v.pos[1] > above).count();
        let still = water_plants(&with_body(0.0));
        let slow = water_plants(&with_body(0.03));
        let fast = water_plants(&with_body(0.15));
        assert!(!still.vertices.is_empty() && !slow.vertices.is_empty());
        assert!(fast.vertices.is_empty(), "fast water has no plants");
        // Pads are flat discs at the surface: still water has some, flowing water none.
        let pads = |m: &MeshData| {
            m.vertices.iter().filter(|v| v.params[1] == 76 && v.normal == [0.0, 1.0, 0.0]).count()
        };
        assert!(pads(&still) > 0 && pads(&slow) == 0);
        assert!(count(&slow, 0.5) > 0, "cattails stand up");
        assert_eq!(still.vertices, water_plants(&with_body(0.0)).vertices, "deterministic");
    }

    #[test]
    fn the_plants_brush_adds_and_removes_pads_and_cattails() {
        use crate::brush::{BrushKind, BrushStroke, PlantKind};
        let pads = |m: &MeshData| m.vertices.iter().filter(|v| v.params[2] == MAT_FLOAT).count();
        let stems = |m: &MeshData| m.vertices.iter().filter(|v| v.params[2] == MAT_SWAY).count();
        let brushed = |plant: PlantKind, amount: f32| {
            let mut hf = with_body(0.0);
            let dabs = (-24..=24).map(|x| [x as f32, 0.0]).collect();
            let stroke = BrushStroke {
                brush: BrushKind::Plants { plant, amount },
                radius: 9.0,
                strength: 1.0,
                dabs,
                hardness: 0.9,
            };
            hf.apply_stroke(&stroke);
            water_plants(&hf)
        };
        let base = water_plants(&with_body(0.0));
        // Brushing to 0 is the automatic rules, bit for bit.
        assert_eq!(brushed(PlantKind::LilyPads, 0.0).vertices, base.vertices);
        assert!(pads(&brushed(PlantKind::LilyPads, 1.0)) > pads(&base) * 2);
        assert_eq!(pads(&brushed(PlantKind::LilyPads, -1.0)), 0);
        assert!(stems(&brushed(PlantKind::Cattails, 1.0)) > stems(&base) * 2);
        assert_eq!(stems(&brushed(PlantKind::Cattails, -1.0)), 0);
        // Where they may grow stays automatic: fast water gets nothing however much it is brushed.
        let mut fast = with_body(0.15);
        let n = fast.h.len();
        fast.plants = vec![[1.0; 3]; n];
        assert!(water_plants(&fast).vertices.is_empty());
    }

    #[test]
    fn stems_bend_by_height_and_pads_float() {
        let m = water_plants(&with_body(0.0));
        let sway: Vec<_> = m.vertices.iter().filter(|v| v.params[2] == MAT_SWAY).collect();
        let float: Vec<_> = m.vertices.iter().filter(|v| v.params[2] == MAT_FLOAT).collect();
        assert!(!sway.is_empty() && !float.is_empty());
        assert_eq!(sway.len() + float.len(), m.vertices.len(), "every plant vertex moves");
        // Feet do not move, tops do; higher vertices bend more.
        assert!(sway.iter().any(|v| v.params[3] <= 13) && sway.iter().any(|v| v.params[3] > 100));
        let low = sway.iter().filter(|v| v.pos[1] < 0.0).map(|v| v.params[3]).max().unwrap_or(0);
        let high = sway.iter().filter(|v| v.pos[1] > 0.8).map(|v| v.params[3]).min().unwrap_or(255);
        assert!(low < high);
        assert!(float.iter().all(|v| v.params[3] == 255));
    }
}
