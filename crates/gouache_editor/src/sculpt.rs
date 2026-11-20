//! Live terrain sculpting (G2): owns the scene document and the live heightfield, records strokes as intent
//! (`SceneDoc::terrain_edits`, the same dab format `gouache_cli sculpt` writes), produces vertex-row updates for
//! dirty rectangles, and rebuilds the GI volume on a worker thread when a stroke ends.

use std::sync::mpsc::{Receiver, channel};

use glam::Vec2;
use gouache_math::mesh::Vertex;
use gouache_procgen::brush::{DAB_SPACING, StrokeState, resample_path, segment_dabs, stroke_water};
use gouache_procgen::{BrushKind, BrushStroke, DirtyRect, Heightfield, PaintMaterial};
use gouache_render::volume::SceneVolume;
use gouache_world::SceneDoc;

/// Brush presets (keys 1-9, 0 or the panel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Raise (Shift inverts to lower).
    Raise,
    /// Lower.
    Lower,
    /// Smooth.
    Smooth,
    /// Flatten / plateau to the height under the first dab.
    Flatten,
    /// Roughen.
    Roughen,
    /// Terrace: steps with steep risers (cliffs, strata).
    Terrace,
    /// Ramp: a straight slope from where the drag starts to where it ends.
    Ramp,
    /// Pond: carve a flat-bottomed pit and fill it with water (rocky banks follow).
    Pond,
    /// Paint a ground material (dirt, sand, mud; grass erases).
    Paint,
    /// Set grass blade height and density (key 0).
    Grass,
}

impl Tool {
    /// All tools in panel/key order.
    pub const ALL: [Tool; 10] = [
        Tool::Raise,
        Tool::Lower,
        Tool::Smooth,
        Tool::Flatten,
        Tool::Roughen,
        Tool::Terrace,
        Tool::Ramp,
        Tool::Pond,
        Tool::Paint,
        Tool::Grass,
    ];

    /// Default strength per dab and flat-core hardness.
    fn defaults(self) -> (f32, f32) {
        match self {
            Tool::Raise | Tool::Lower => (0.035, 0.0),
            Tool::Smooth => (0.35, 0.0),
            Tool::Flatten => (0.3, 0.55),
            Tool::Roughen => (0.06, 0.0),
            Tool::Terrace => (0.4, 0.0),
            Tool::Ramp => (0.6, 0.5),
            Tool::Pond => (0.3, 0.5),
            Tool::Paint | Tool::Grass => (0.25, 0.4),
        }
    }

    /// Tool from its first label word, case-insensitive ("ramp", "pond", ...).
    pub fn parse(name: &str) -> Option<Tool> {
        let name = name.trim().to_ascii_lowercase();
        Tool::ALL
            .into_iter()
            .find(|t| t.label().split_whitespace().next().is_some_and(|w| w.to_ascii_lowercase() == name))
    }

    /// Panel label.
    pub fn label(self) -> &'static str {
        match self {
            Tool::Raise => "Raise",
            Tool::Lower => "Lower",
            Tool::Smooth => "Smooth",
            Tool::Flatten => "Flatten / plateau",
            Tool::Roughen => "Roughen",
            Tool::Terrace => "Terrace / cliff",
            Tool::Ramp => "Ramp / slope",
            Tool::Pond => "Pond",
            Tool::Paint => "Paint material",
            Tool::Grass => "Grass height / density",
        }
    }

    /// One-line description for the panel.
    pub fn hint(self) -> &'static str {
        match self {
            Tool::Raise => "Push the ground up. Hold still to keep building; Shift lowers.",
            Tool::Lower => "Dig down: valleys, ponds. Shift raises.",
            Tool::Smooth => "Relax bumps while keeping the overall shape.",
            Tool::Flatten => {
                "Level to the height where the stroke starts. Raise 'Plateau core' for a flat top."
            }
            Tool::Roughen => "Add rocky relief.",
            Tool::Terrace => "Cut steps into slopes; risers past the rock angle turn to stone automatically.",
            Tool::Ramp => "Drag from one point to another: the ground between them becomes a straight slope.",
            Tool::Pond => "Carve a pit and fill it with water; its banks turn rocky by themselves.",
            Tool::Paint => "Paint dirt, sand or mud; grass erases. Steep ground stays rock.",
            Tool::Grass => {
                "Brush blade height and density: mow a lawn, grow a tall meadow, thin a patch. Rock, \
                            paths and water still have no grass."
            }
        }
    }
}

/// Seconds between dabs while the cursor dwells (pressure feel independent of frame rate).
const DWELL_INTERVAL: f32 = 1.0 / 30.0;

/// Undo/redo height animation length (s).
const UNDO_ANIM_S: f32 = 0.3;

/// An undo/redo easing the changed area from the old heights to the replayed ones.
struct UndoAnim {
    rect: DirtyRect,
    from: Vec<f32>,
    to: Vec<f32>,
    t: f32,
}

struct Active {
    stroke: BrushStroke,
    state: StrokeState,
    last: Vec2,
    carry: f32,
    dwell: f32,
    /// Area touched so far (the ramp restores it before re-applying itself).
    touched: Option<DirtyRect>,
}

/// Rows of vertices to write: (first vertex index, vertices).
pub type VertexRows = Vec<(u32, Vec<Vertex>)>;

/// Rock inputs to upload after an edit: ([x0, z0, w, h], heights, mask samples).
pub type RockRect = ([u32; 4], Vec<f32>, Vec<[f32; 4]>);

/// Grass inputs to upload after an edit: ([x0, z0, w, h], heights, grass field texels, grass attributes).
pub type GrassRect = ([u32; 4], Vec<f32>, Vec<[u8; 4]>, Vec<[u8; 4]>);

/// Result of the background rebuild after a stroke: the GI volume for the new terrain.
pub struct Rebuilt {
    /// New volume.
    pub volume: SceneVolume,
    /// Full meshes (only when the scene has primitives or trees that must re-conform to the terrain).
    pub meshes: Option<Vec<gouache_math::mesh::MeshData>>,
    /// Tree leaf clusters regrown on the new terrain (with `meshes`).
    pub canopy: Vec<gouache_procgen::LeafCluster>,
}

/// Sculpting state.
pub struct Sculptor {
    /// Scene document (terrain_edits grows with each stroke).
    pub doc: SceneDoc,
    /// Live terrain.
    pub hf: Heightfield,
    /// Current tool and radius.
    pub tool: Tool,
    /// Brush radius (m).
    pub radius: f32,
    /// Multiplier on the tool's default strength.
    pub strength_scale: f32,
    /// Flat core fraction (plateau top); reset to the tool default when the tool changes.
    pub hardness: f32,
    /// Terrace step height (m).
    pub terrace_step: f32,
    /// Pond depth below the ground where the stroke starts (m).
    pub pond_depth: f32,
    /// Material for the paint tool.
    pub paint_material: PaintMaterial,
    /// Grass tool target: blade height scale (× the look's blade length).
    pub grass_height: f32,
    /// Grass tool target: density 0..1.
    pub grass_density: f32,
    active: Option<Active>,
    redo: Vec<BrushStroke>,
    worker: Option<Receiver<Rebuilt>>,
    /// Union of grid rectangles edited since the last `take_rock_rect`.
    rock_dirty: Option<DirtyRect>,
    /// Same for the grass field (`take_grass_rect`).
    grass_dirty: Option<DirtyRect>,
    /// Set when another rebuild was requested while one was running.
    rebuild_pending: bool,
    anim: Option<UndoAnim>,
}

impl Sculptor {
    /// Start from a scene (its strokes already replayed into `hf`).
    pub fn new(doc: SceneDoc, hf: Heightfield) -> Self {
        Self {
            doc,
            hf,
            tool: Tool::Raise,
            radius: 8.0,
            strength_scale: 1.0,
            hardness: 0.0,
            terrace_step: 1.5,
            pond_depth: 1.5,
            paint_material: PaintMaterial::Dirt,
            grass_height: 1.0,
            grass_density: 1.0,
            active: None,
            redo: Vec::new(),
            worker: None,
            rock_dirty: None,
            grass_dirty: None,
            rebuild_pending: false,
            anim: None,
        }
    }

    /// Select a tool (resets the plateau core to the tool's default).
    pub fn set_tool(&mut self, tool: Tool) {
        if tool != self.tool {
            self.tool = tool;
            self.hardness = tool.defaults().1;
        }
    }

    /// Strokes recorded so far.
    pub fn stroke_count(&self) -> usize {
        self.doc.terrain_edits.len()
    }

    /// Whether redo has something to reapply.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Follow the look's season (ADR-031): when it changed, the terrain colours are re-derived (all vertices returned
    /// for upload), the grass field is marked dirty (taken by `take_grass_rect`) and the GI volume rebuilds.
    pub fn set_season(&mut self, look: &gouache_world::Look) -> Option<Vec<Vertex>> {
        if !self.doc.sync_season(look) {
            return None;
        }
        let n = self.hf.n - 1;
        self.mark_dirty(DirtyRect { x0: 0, z0: 0, x1: n, z1: n });
        self.request_rebuild();
        Some(self.hf.mesh(&self.doc.terrain).vertices)
    }

    /// World area (centre x, z and radius, m) that the running undo/redo ease changes, if any (grass is disturbed
    /// over it, ADR-030).
    pub fn anim_area(&self) -> Option<([f32; 2], f32)> {
        let a = self.anim.as_ref()?;
        let c = self.hf.cell;
        let x0 = self.hf.origin[0] + a.rect.x0 as f32 * c;
        let z0 = self.hf.origin[1] + a.rect.z0 as f32 * c;
        let x1 = self.hf.origin[0] + a.rect.x1 as f32 * c;
        let z1 = self.hf.origin[1] + a.rect.z1 as f32 * c;
        let r = 0.5 * ((x1 - x0).powi(2) + (z1 - z0).powi(2)).sqrt();
        Some(([0.5 * (x0 + x1), 0.5 * (z0 + z1)], r))
    }

    /// Whether a stroke is in progress.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Begin a stroke at `p` (world x, z). `invert` turns raise into lower.
    pub fn begin(&mut self, p: Vec2, invert: bool) -> VertexRows {
        // A running undo animation lands first, so the stroke starts from the replayed terrain.
        let mut rows = self.anim_step(f32::INFINITY).unwrap_or_default();
        rows.extend(self.begin_stroke(p, invert));
        rows
    }

    fn begin_stroke(&mut self, p: Vec2, invert: bool) -> VertexRows {
        let tool = match (self.tool, invert) {
            (Tool::Raise, true) => Tool::Lower,
            (Tool::Lower, true) => Tool::Raise,
            (t, _) => t,
        };
        let strength = tool.defaults().0 * self.strength_scale;
        let hardness = self.hardness;
        let brush = match tool {
            Tool::Raise => BrushKind::Raise,
            Tool::Lower => BrushKind::Lower,
            Tool::Smooth => BrushKind::Smooth,
            Tool::Flatten => BrushKind::Flatten { height: self.hf.sample(p.x, p.y) },
            // Seed from the stroke count: deterministic and different per stroke.
            Tool::Roughen => BrushKind::Roughen { seed: 0x5eed ^ self.doc.terrain_edits.len() as u32 },
            Tool::Terrace => BrushKind::Terrace { step: self.terrace_step },
            Tool::Ramp => {
                let at = [p.x, self.hf.sample(p.x, p.y), p.y];
                BrushKind::Ramp { from: at, to: at }
            }
            Tool::Paint => BrushKind::Paint { material: self.paint_material },
            Tool::Grass => BrushKind::Grass { height: self.grass_height, density: self.grass_density },
            Tool::Pond => {
                // Water fills 65 % of the pit: a visible bank above the waterline.
                let floor = self.hf.sample(p.x, p.y) - self.pond_depth.max(0.1);
                BrushKind::Pond { floor, water: floor + 0.65 * self.pond_depth.max(0.1) }
            }
        };
        let stroke = BrushStroke { brush, radius: self.radius, strength, dabs: Vec::new(), hardness };
        let state = self.hf.begin_stroke();
        self.active = Some(Active { stroke, state, last: p, carry: 0.0, dwell: 0.0, touched: None });
        self.redo.clear();
        if tool == Tool::Ramp {
            return self.ramp_to(p);
        }
        self.dab(&[p.to_array()])
    }

    /// Re-apply the ramp from its start to `p`: restore what the previous preview touched, then lay the slope.
    fn ramp_to(&mut self, p: Vec2) -> VertexRows {
        let Some(a) = self.active.as_mut() else { return Vec::new() };
        let BrushKind::Ramp { from, .. } = a.stroke.brush else { return Vec::new() };
        if let Some(t) = a.touched {
            self.hf.restore_stroke(&mut a.state, t);
        }
        let to = [p.x, self.hf.sample(p.x, p.y), p.y];
        a.stroke.brush = BrushKind::Ramp { from, to };
        a.stroke.dabs = segment_dabs([from[0], from[2]], [to[0], to[2]], a.stroke.radius * DAB_SPACING);
        let mut dirty = a.touched;
        for i in 0..a.stroke.dabs.len() {
            let c = a.stroke.dabs[i];
            if let Some(r) = self.hf.apply_dab(&mut a.state, &a.stroke, c) {
                dirty = Some(dirty.map_or(r, |d| d.union(r)));
            }
        }
        a.touched = dirty;
        a.last = p;
        if let Some(d) = dirty {
            self.mark_dirty(d);
        }
        dirty.map(|d| self.rows(d)).unwrap_or_default()
    }

    /// Continue the stroke to `p`; `dt` (s) drives dwell dabs when the cursor is still.
    pub fn drag(&mut self, p: Vec2, dt: f32) -> VertexRows {
        let Some(a) = self.active.as_mut() else { return Vec::new() };
        if matches!(a.stroke.brush, BrushKind::Ramp { .. }) {
            return if p.distance(a.last) > 1e-3 { self.ramp_to(p) } else { Vec::new() };
        }
        let spacing = a.stroke.radius * DAB_SPACING;
        let (mut dabs, carry) = resample_path(&[a.last.to_array(), p.to_array()], spacing, a.carry);
        a.carry = carry;
        if p.distance(a.last) < spacing * 0.25 {
            a.dwell += dt;
            while a.dwell >= DWELL_INTERVAL {
                a.dwell -= DWELL_INTERVAL;
                dabs.push(p.to_array());
            }
        } else {
            a.dwell = 0.0;
        }
        a.last = p;
        self.dab(&dabs)
    }

    fn dab(&mut self, dabs: &[[f32; 2]]) -> VertexRows {
        let Some(a) = self.active.as_mut() else { return Vec::new() };
        let mut dirty: Option<DirtyRect> = None;
        for &c in dabs {
            a.stroke.dabs.push(c);
            if let Some(r) = self.hf.apply_dab(&mut a.state, &a.stroke, c) {
                dirty = Some(dirty.map_or(r, |d| d.union(r)));
            }
        }
        if let Some(d) = dirty {
            self.mark_dirty(d);
        }
        dirty.map(|d| self.rows(d)).unwrap_or_default()
    }

    /// Vertex rows covering `d` grown by the vertex stencil reach.
    fn rows(&self, d: DirtyRect) -> VertexRows {
        let reach = self.hf.vertex_reach();
        let n = self.hf.n;
        let (x0, x1) = (d.x0.saturating_sub(reach), (d.x1 + reach).min(n - 1));
        let (z0, z1) = (d.z0.saturating_sub(reach), (d.z1 + reach).min(n - 1));
        (z0..=z1)
            .map(|z| {
                let verts = (x0..=x1).map(|x| self.hf.vertex(&self.doc.terrain, x, z)).collect();
                ((z * n + x0) as u32, verts)
            })
            .collect()
    }

    /// Heights + rock mask for the area edited since the last call (grown by one cell: the mask uses the gradient).
    pub fn take_rock_rect(&mut self) -> Option<RockRect> {
        let d = self.rock_dirty.take()?;
        let n = self.hf.n;
        let (x0, z0) = (d.x0.saturating_sub(1), d.z0.saturating_sub(1));
        let (x1, z1) = ((d.x1 + 1).min(n - 1), (d.z1 + 1).min(n - 1));
        let mask = self.hf.rock_grid_rect(&self.doc.terrain.rocks, x0, z0, x1, z1);
        let mut heights = Vec::with_capacity(mask.len());
        for z in z0..=z1 {
            heights.extend_from_slice(&self.hf.h[z * n + x0..=z * n + x1]);
        }
        Some(([x0 as u32, z0 as u32, (x1 - x0 + 1) as u32, (z1 - z0 + 1) as u32], heights, mask))
    }

    /// Full heights + mask (after undo/redo replays).
    pub fn full_rock_inputs(&self) -> (Vec<f32>, Vec<[f32; 4]>) {
        (self.hf.h.clone(), self.hf.rock_grid(&self.doc.terrain.rocks))
    }

    /// Mark a grid rectangle edited (rocks and grass re-derive it).
    fn mark_dirty(&mut self, d: DirtyRect) {
        self.rock_dirty = Some(self.rock_dirty.map_or(d, |r| r.union(d)));
        self.grass_dirty = Some(self.grass_dirty.map_or(d, |r| r.union(d)));
    }

    /// Grass field for the area edited since the last call (grown by the vertex stencil reach: the tint is the
    /// terrain colour, which depends on curvature). Separate from the rock rectangle so both can be taken per frame.
    pub fn take_grass_rect(&mut self) -> Option<GrassRect> {
        let d = self.grass_dirty.take()?;
        let (n, reach) = (self.hf.n, self.hf.vertex_reach() + 1);
        let (x0, z0) = (d.x0.saturating_sub(reach), d.z0.saturating_sub(reach));
        let (x1, z1) = ((d.x1 + reach).min(n - 1), (d.z1 + reach).min(n - 1));
        let field = self.hf.grass_grid_rect(&self.doc.terrain, &self.doc.pads(), [x0, z0, x1, z1]);
        let mut heights = Vec::with_capacity(field.len());
        for z in z0..=z1 {
            heights.extend_from_slice(&self.hf.h[z * n + x0..=z * n + x1]);
        }
        let attrs = self.hf.grass_attr_rect(&self.doc.terrain, [x0, z0, x1, z1]);
        Some(([x0 as u32, z0 as u32, (x1 - x0 + 1) as u32, (z1 - z0 + 1) as u32], heights, field, attrs))
    }

    /// End the stroke: record it as intent and start a GI volume rebuild.
    pub fn end(&mut self) {
        if let Some(a) = self.active.take()
            && !a.stroke.dabs.is_empty()
        {
            // A pond's water is part of the stroke (replay registers it too); its shore band changes the rock mask.
            for w in stroke_water(&a.stroke) {
                let reach = w.radius + self.doc.terrain.rocks.shore_width + self.hf.cell;
                let g = |v: f32, o: f32| ((v - o) / self.hf.cell).clamp(0.0, (self.hf.n - 1) as f32) as usize;
                let d = DirtyRect {
                    x0: g(w.center[0] - reach, self.hf.origin[0]),
                    z0: g(w.center[1] - reach, self.hf.origin[1]),
                    x1: g(w.center[0] + reach, self.hf.origin[0]),
                    z1: g(w.center[1] + reach, self.hf.origin[1]),
                };
                self.mark_dirty(d);
                self.hf.features.water.push(w);
            }
            self.doc.terrain_edits.push(a.stroke);
            // Building pads are applied after the strokes in replay: re-run it so they stay level on top of the
            // new sculpting (the rebuild then uploads the terrain mesh with the primitives).
            if gouache_buildings::scene_build::has_pads(&self.doc) {
                self.hf = gouache_buildings::scene_build::terrain(&self.doc);
                let n = self.hf.n - 1;
                self.mark_dirty(DirtyRect { x0: 0, z0: 0, x1: n, z1: n });
            }
            self.request_rebuild();
        }
    }

    /// Undo the last stroke (replays the rest). Returns the full terrain vertex buffer to upload now, or `None`
    /// when nothing was undone or the change animates (drive it with [`Sculptor::anim_step`]).
    pub fn undo(&mut self) -> Option<Vec<Vertex>> {
        self.end();
        self.anim_step(f32::INFINITY);
        let s = self.doc.terrain_edits.pop()?;
        self.redo.push(s);
        self.replay()
    }

    /// Redo the last undone stroke (same return convention as [`Sculptor::undo`]).
    pub fn redo(&mut self) -> Option<Vec<Vertex>> {
        self.anim_step(f32::INFINITY);
        let s = self.redo.pop()?;
        self.doc.terrain_edits.push(s);
        self.replay()
    }

    /// Replay the strokes. Height changes animate (the old heights stay in place and ease to the new ones);
    /// colour-only changes (paint) upload at once.
    fn replay(&mut self) -> Option<Vec<Vertex>> {
        let old = std::mem::replace(&mut self.hf, gouache_buildings::scene_build::terrain(&self.doc));
        self.request_rebuild();
        let n = self.hf.n;
        let mut rect: Option<DirtyRect> = None;
        for (i, (a, b)) in old.h.iter().zip(&self.hf.h).enumerate() {
            if a.to_bits() != b.to_bits() {
                let (x, z) = (i % n, i / n);
                let r = DirtyRect { x0: x, z0: z, x1: x, z1: z };
                rect = Some(rect.map_or(r, |d| d.union(r)));
            }
        }
        let Some(rect) = rect else {
            // Colour-only change (paint): the grass field follows too.
            let n = self.hf.n - 1;
            self.mark_dirty(DirtyRect { x0: 0, z0: 0, x1: n, z1: n });
            return Some(self.hf.mesh(&self.doc.terrain).vertices);
        };
        let (mut from, mut to) = (Vec::new(), Vec::new());
        for z in rect.z0..=rect.z1 {
            let row = z * n;
            from.extend_from_slice(&old.h[row + rect.x0..=row + rect.x1]);
            to.extend_from_slice(&self.hf.h[row + rect.x0..=row + rect.x1]);
        }
        self.anim = Some(UndoAnim { rect, from, to, t: 0.0 });
        // Start from what is on screen.
        self.set_rect_heights(0.0);
        // Water and paint may differ outside the height change: their colours are refreshed when the ease lands.
        None
    }

    /// Write the animation's rectangle at ease parameter `k` (0 = old heights, 1 = replayed).
    fn set_rect_heights(&mut self, k: f32) {
        let Some(a) = &self.anim else { return };
        let (n, w) = (self.hf.n, a.rect.x1 - a.rect.x0 + 1);
        for (j, (f, t)) in a.from.iter().zip(&a.to).enumerate() {
            let (x, z) = (a.rect.x0 + j % w, a.rect.z0 + j / w);
            self.hf.h[z * n + x] = if k >= 1.0 { *t } else { f + (t - f) * k };
        }
    }

    /// Advance the undo animation by `dt` seconds: vertex rows to upload (and rock inputs marked dirty), or
    /// `None` when nothing animates. `f32::INFINITY` lands it immediately.
    pub fn anim_step(&mut self, dt: f32) -> Option<VertexRows> {
        let a = self.anim.as_mut()?;
        a.t = (a.t + dt / UNDO_ANIM_S).min(1.0);
        let (t, rect) = (a.t, a.rect);
        self.set_rect_heights(t * t * (3.0 - 2.0 * t));
        self.mark_dirty(rect);
        let mut rows = self.rows(rect);
        if t >= 1.0 {
            self.anim = None;
            // Landed: refresh every vertex (paint/water of the replay may reach beyond the height change).
            rows = vec![(0, self.hf.mesh(&self.doc.terrain).vertices)];
            let n = self.hf.n - 1;
            self.mark_dirty(DirtyRect { x0: 0, z0: 0, x1: n, z1: n });
        }
        Some(rows)
    }

    fn request_rebuild(&mut self) {
        if self.worker.is_some() {
            self.rebuild_pending = true;
            return;
        }
        let (tx, rx) = channel();
        let doc = self.doc.clone();
        let hf = self.hf.clone();
        std::thread::spawn(move || {
            let built = gouache_buildings::scene_build::build_with(&doc, hf);
            let volume = gouache_render::volume::build_volume(
                Some(&built.heightfield),
                &built.volume_meshes(),
                0.5,
                384,
            );
            let meshes = (!doc.primitives.is_empty() || !doc.trees.is_empty()).then_some(built.meshes);
            // The receiver may be gone if the editor closed; nothing to do then.
            let _ = tx.send(Rebuilt { volume, meshes, canopy: built.canopy });
        });
        self.worker = Some(rx);
    }

    /// A finished background rebuild, if any (starts the pending one).
    pub fn poll_rebuild(&mut self) -> Option<Rebuilt> {
        let r = self.worker.as_ref()?.try_recv().ok()?;
        self.worker = None;
        if std::mem::take(&mut self.rebuild_pending) {
            self.request_rebuild();
        }
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sculptor() -> Sculptor {
        let mut doc: SceneDoc = serde_json::from_str(r#"{"name": "test"}"#).expect("minimal scene");
        doc.terrain.size_m = 40.0;
        doc.terrain.cell_m = 0.5;
        let hf = gouache_buildings::scene_build::terrain(&doc);
        Sculptor::new(doc, hf)
    }

    #[test]
    fn undo_eases_from_the_old_heights_to_the_replay() {
        let mut s = sculptor();
        let base = s.hf.h.clone();
        s.begin(Vec2::ZERO, false);
        for _ in 0..30 {
            s.drag(Vec2::ZERO, DWELL_INTERVAL);
        }
        s.end();
        let raised = s.hf.h.clone();
        let i = raised
            .iter()
            .zip(&base)
            .map(|(a, b)| a - b)
            .enumerate()
            .fold((0, 0.0), |m, (i, d)| if d > m.1 { (i, d) } else { m });
        assert!(i.1 > 0.5, "the stroke raised the ground ({})", i.1);
        assert!(s.undo().is_none(), "a height change animates");
        assert_eq!(s.hf.h[i.0], raised[i.0], "starts from what is on screen");
        s.anim_step(UNDO_ANIM_S * 0.5).expect("animating");
        let mid = s.hf.h[i.0];
        assert!(mid < raised[i.0] && mid > base[i.0], "eases in between ({mid})");
        s.anim_step(f32::INFINITY).expect("lands");
        assert!(s.anim_step(0.1).is_none(), "done");
        assert!(
            s.hf.h.iter().zip(&base).all(|(a, b)| a.to_bits() == b.to_bits()),
            "lands exactly on the replay"
        );
    }
}
