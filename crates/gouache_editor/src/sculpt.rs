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

/// Brush presets selectable with keys 1-5.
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
}

impl Tool {
    /// Default strength per dab and flat-core hardness.
    fn defaults(self) -> (f32, f32) {
        match self {
            Tool::Raise | Tool::Lower => (0.035, 0.0),
            Tool::Smooth => (0.35, 0.0),
            Tool::Flatten => (0.3, 0.55),
            Tool::Roughen => (0.06, 0.0),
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
    active: Option<Active>,
    redo: Vec<BrushStroke>,
    worker: Option<Receiver<Rebuilt>>,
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
            active: None,
            redo: Vec::new(),
            worker: None,
            rebuild_pending: false,
        }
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
        let (strength, hardness) = tool.defaults();
        let brush = match tool {
            Tool::Raise => BrushKind::Raise,
            Tool::Lower => BrushKind::Lower,
            Tool::Smooth => BrushKind::Smooth,
            Tool::Flatten => BrushKind::Flatten { height: self.hf.sample(p.x, p.y) },
            // Seed from the stroke count: deterministic and different per stroke.
            Tool::Roughen => BrushKind::Roughen { seed: 0x5eed ^ self.doc.terrain_edits.len() as u32 },
        };
        let stroke = BrushStroke { brush, radius: self.radius, strength, dabs: Vec::new(), hardness };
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
