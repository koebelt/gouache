//! Live terrain sculpting (G2): owns the scene document and the live heightfield, records strokes as intent
//! (`SceneDoc::terrain_edits`, the same dab format `gouache_cli sculpt` writes), produces vertex-row updates for
//! dirty rectangles, and rebuilds the GI volume on a worker thread when a stroke ends.

use std::sync::mpsc::{Receiver, channel};

use glam::Vec2;
use gouache_math::mesh::Vertex;
use gouache_procgen::brush::{DAB_SPACING, StrokeState, resample_path};
use gouache_procgen::{BrushKind, BrushStroke, DirtyRect, Heightfield};
use gouache_render::volume::SceneVolume;
use gouache_world::SceneDoc;

/// Brush presets (keys 1-6 or the panel).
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
}

impl Tool {
    /// All tools in panel/key order.
    pub const ALL: [Tool; 6] =
        [Tool::Raise, Tool::Lower, Tool::Smooth, Tool::Flatten, Tool::Roughen, Tool::Terrace];

    /// Default strength per dab and flat-core hardness.
    fn defaults(self) -> (f32, f32) {
        match self {
            Tool::Raise | Tool::Lower => (0.035, 0.0),
            Tool::Smooth => (0.35, 0.0),
            Tool::Flatten => (0.3, 0.55),
            Tool::Roughen => (0.06, 0.0),
            Tool::Terrace => (0.4, 0.0),
        }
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
            Tool::Terrace => "Cut steps with steep risers (cliffs, strata) into existing slopes.",
        }
    }
}

/// Seconds between dabs while the cursor dwells (pressure feel independent of frame rate).
const DWELL_INTERVAL: f32 = 1.0 / 30.0;

struct Active {
    stroke: BrushStroke,
    state: StrokeState,
    last: Vec2,
    carry: f32,
    dwell: f32,
}

/// Rows of vertices to write: (first vertex index, vertices).
pub type VertexRows = Vec<(u32, Vec<Vertex>)>;

/// Rock inputs to upload after an edit: ([x0, z0, w, h], heights, mask samples, all cell weights).
pub type RockRect = ([u32; 4], Vec<f32>, Vec<[f32; 4]>, Vec<[f32; 4]>);

/// Result of the background rebuild after a stroke: the GI volume for the new terrain.
pub struct Rebuilt {
    /// New volume.
    pub volume: SceneVolume,
    /// Full meshes (only when the scene has primitives that must re-conform to the terrain).
    pub meshes: Option<Vec<gouache_math::mesh::MeshData>>,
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
    /// Force rock on the flanks of raise/flatten/terrace strokes (0 = rock only where steep).
    pub rockiness: f32,
    active: Option<Active>,
    redo: Vec<BrushStroke>,
    worker: Option<Receiver<Rebuilt>>,
    /// Union of grid rectangles edited since the last `take_rock_rect`.
    rock_dirty: Option<DirtyRect>,
    /// Rock cell layer (per-cell weights are recomputed after edits).
    pub rock_layer: Option<gouache_procgen::RockLayer>,
    /// Set when another rebuild was requested while one was running.
    rebuild_pending: bool,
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
            rockiness: 0.0,
            active: None,
            redo: Vec::new(),
            worker: None,
            rock_dirty: None,
            rock_layer: None,
            rebuild_pending: false,
        }
    }

    /// Select a tool (resets the plateau core to the tool's default).
    pub fn set_tool(&mut self, tool: Tool) {
        if tool != self.tool {
            self.tool = tool;
            self.hardness = tool.defaults().1;
            // Terraces read as cliffs: rocky flanks by default.
            self.rockiness = if tool == Tool::Terrace { 0.8 } else { 0.0 };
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

    /// Whether a stroke is in progress.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Begin a stroke at `p` (world x, z). `invert` turns raise into lower.
    pub fn begin(&mut self, p: Vec2, invert: bool) -> VertexRows {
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
        };
        let rockiness =
            if matches!(tool, Tool::Raise | Tool::Flatten | Tool::Terrace) { self.rockiness } else { 0.0 };
        let stroke =
            BrushStroke { brush, radius: self.radius, strength, dabs: Vec::new(), hardness, rockiness };
        self.active = Some(Active { stroke, state: self.hf.begin_stroke(), last: p, carry: 0.0, dwell: 0.0 });
        self.redo.clear();
        self.dab(&[p.to_array()])
    }

    /// Continue the stroke to `p`; `dt` (s) drives dwell dabs when the cursor is still.
    pub fn drag(&mut self, p: Vec2, dt: f32) -> VertexRows {
        let Some(a) = self.active.as_mut() else { return Vec::new() };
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
            self.rock_dirty = Some(self.rock_dirty.map_or(d, |r| r.union(d)));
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
        let cells = self.cell_weights();
        Some(([x0 as u32, z0 as u32, (x1 - x0 + 1) as u32, (z1 - z0 + 1) as u32], heights, mask, cells))
    }

    /// Per-cell rock weights for the current terrain (empty without a rock layer).
    pub fn cell_weights(&self) -> Vec<[f32; 4]> {
        self.rock_layer
            .as_ref()
            .map(|l| l.cell_weights(&self.hf, &self.doc.terrain.rocks))
            .unwrap_or_default()
    }

    /// Full heights + mask (after undo/redo replays).
    pub fn full_rock_inputs(&self) -> (Vec<f32>, Vec<[f32; 4]>) {
        (self.hf.h.clone(), self.hf.rock_grid(&self.doc.terrain.rocks))
    }

    /// End the stroke: record it as intent and start a GI volume rebuild.
    pub fn end(&mut self) {
        if let Some(a) = self.active.take()
            && !a.stroke.dabs.is_empty()
        {
            self.doc.terrain_edits.push(a.stroke);
            self.request_rebuild();
        }
    }

    /// Undo the last stroke (replays the rest). Returns the full terrain vertex buffer to upload.
    pub fn undo(&mut self) -> Option<Vec<Vertex>> {
        self.end();
        let s = self.doc.terrain_edits.pop()?;
        self.redo.push(s);
        Some(self.replay())
    }

    /// Redo the last undone stroke.
    pub fn redo(&mut self) -> Option<Vec<Vertex>> {
        let s = self.redo.pop()?;
        self.doc.terrain_edits.push(s);
        Some(self.replay())
    }

    fn replay(&mut self) -> Vec<Vertex> {
        self.hf = gouache_buildings::scene_build::terrain(&self.doc);
        self.request_rebuild();
        self.hf.mesh(&self.doc.terrain).vertices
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
            let volume =
                gouache_render::volume::build_volume(Some(&built.heightfield), &built.meshes, 0.5, 384);
            let meshes = (!doc.primitives.is_empty()).then_some(built.meshes);
            // The receiver may be gone if the editor closed; nothing to do then.
            let _ = tx.send(Rebuilt { volume, meshes });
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
