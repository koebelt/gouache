//! Live terrain sculpting (G2): owns the scene document and the live heightfield, records strokes as intent
//! (`SceneDoc::terrain_edits`, the same dab format `gouache_cli sculpt` writes), produces vertex-row updates for
//! dirty rectangles, and rebuilds the GI volume on a worker thread when a stroke ends.

use rayon::prelude::*;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use glam::Vec2;
use gouache_math::mesh::Vertex;
use gouache_procgen::boulder::{PLACED_LEVEL, UnitRock};
use gouache_procgen::brush::{DAB_SPACING, StrokeState, resample_path, segment_dabs, stroke_water};
use gouache_procgen::{
    BrushKind, BrushStroke, DirtyRect, Heightfield, PaintMaterial, PlantKind, RockIntent, Species,
    TreeIntent, TreeModel,
};
use gouache_render::volume::SceneVolume;
use gouache_world::{SceneDoc, WallIntent};

mod buildings;
mod walls;

pub use buildings::Handle as BuildingHandle;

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
    /// Water (ADR-061): click for a pond, drag for water that follows the terrain; it digs its own bed, its slope
    /// sets the current and drops become waterfalls.
    Water,
    /// Paint a ground material (dirt, sand, mud; grass erases).
    Paint,
    /// Set grass blade height and density (key 0).
    Grass,
    /// Place trees and bushes, one by one or scattered by a brush (key G; ADR-033).
    Tree,
    /// Place single rocks; select, move, resize and turn them (key B; ADR-089).
    Rock,
    /// Brush flowers, cattails or lily pads in or out (key P; ADR-096); where they may grow stays automatic.
    Plants,
    /// Draw brick walls; continue one from its end; Shift-drag erases (key K; G7, ADR-097).
    Wall,
    /// Draw a packed-dirt path of a set width; Shift-drag removes it; walls open an arch where it crosses (key H).
    Path,
    /// Select a tree, rock or wall by clicking it and edit it with its gizmo; Delete removes it (key V).
    Select,
    /// Place a building of N sides (1 = a round tower); its gizmos push sides in or out, set the wall height and
    /// raise or sink it (key U; G8, ADR-099).
    Building,
}

/// Rock tool mode (ADR-089).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RockMode {
    /// One rock per click.
    Place,
    /// Select a rock: drag inside its ring to move it, drag the ring to resize it, Delete removes it.
    Edit,
}

/// A running gizmo drag on the selected rock.
#[derive(Clone, Copy, Debug)]
struct RockDrag {
    idx: usize,
    before: RockIntent,
    /// Move: offset from the cursor to the rock. Resize: `None`.
    offset: Option<Vec2>,
    r0: f32,
}

/// Tree tool mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeMode {
    /// One tree per click.
    Place,
    /// Scatter while dragging, keeping the spacing rules.
    Brush,
    /// A hedge: shrubs packed shoulder to shoulder along the stroke (ADR-037).
    Hedge,
    /// Select a tree: drag inside its ring to move it, drag the ring to resize it, Delete removes it (ADR-041).
    Edit,
}

/// A running gizmo drag on the selected tree.
#[derive(Clone, Copy, Debug)]
struct TreeDrag {
    idx: usize,
    before: TreeIntent,
    /// Move: offset from the cursor to the trunk. Resize: `None` (scale by distance to the trunk).
    offset: Option<Vec2>,
    /// Cursor distance from the trunk when a resize started.
    r0: f32,
}

/// One undoable edit (ADR-033: strokes and tree placements share one history).
#[derive(Clone, Debug)]
enum Edit {
    Stroke,
    Trees(usize),
    /// A tree changed (index, its intent before).
    Modify(usize, TreeIntent),
    /// A tree was removed (index, its intent).
    Remove(usize, TreeIntent),
    /// A rock was placed (appended).
    RockAdd,
    /// A rock changed (index, its intent before).
    RockModify(usize, RockIntent),
    /// A rock was removed (index, its intent).
    RockRemove(usize, RockIntent),
    /// The walls changed (all walls before the edit; G7).
    Walls(Vec<WallIntent>),
    /// The buildings changed (all buildings before the edit; G8).
    Buildings(Vec<gouache_world::BuildingIntent>),
}

/// One redoable edit.
#[derive(Clone, Debug)]
enum Redo {
    Stroke(BrushStroke),
    Trees(Vec<TreeIntent>),
    Modify(usize, TreeIntent),
    Remove(usize),
    RockAdd(RockIntent),
    RockModify(usize, RockIntent),
    RockRemove(usize),
    Walls(Vec<WallIntent>),
    Buildings(Vec<gouache_world::BuildingIntent>),
}

/// Spring growth of a newly placed tree (scale over seconds since placement): overshoots a little and settles.
pub fn growth(t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.6 {
        return 1.0;
    }
    (1.0 - (-4.5 * t).exp() * (7.0 * t).cos()).max(0.0)
}

/// Spacing footprint of a species (× the tool's spacing): shrubs pack closer than oaks and willows.
fn spacing_factor(s: Species) -> f32 {
    match s {
        Species::Shrub => 0.45,
        Species::Poplar => 0.55,
        Species::Birch => 0.7,
        Species::Pine | Species::Spruce | Species::ScotsPine | Species::Blossom | Species::Apple => 0.8,
        Species::Oak | Species::Maple | Species::Linden => 1.0,
    }
}

impl Tool {
    /// All tools in panel/key order.
    pub const ALL: [Tool; 17] = [
        Tool::Raise,
        Tool::Lower,
        Tool::Smooth,
        Tool::Flatten,
        Tool::Roughen,
        Tool::Terrace,
        Tool::Ramp,
        Tool::Water,
        Tool::Paint,
        Tool::Grass,
        Tool::Tree,
        Tool::Rock,
        Tool::Plants,
        Tool::Wall,
        Tool::Path,
        Tool::Select,
        Tool::Building,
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
            Tool::Water => (1.0, 0.3),
            Tool::Paint | Tool::Grass | Tool::Plants => (0.25, 0.4),
            Tool::Path => (0.6, 0.7),
            Tool::Tree | Tool::Rock | Tool::Wall | Tool::Select | Tool::Building => (1.0, 0.0),
        }
    }

    /// Keyboard shortcut shown in the panel (digits in panel order, then letters).
    pub fn key(self) -> &'static str {
        match self {
            Tool::Raise => "1",
            Tool::Lower => "2",
            Tool::Smooth => "3",
            Tool::Flatten => "4",
            Tool::Roughen => "5",
            Tool::Terrace => "6",
            Tool::Ramp => "7",
            Tool::Water => "8",
            Tool::Paint => "9",
            Tool::Grass => "0",
            Tool::Tree => "G",
            Tool::Rock => "B",
            Tool::Plants => "P",
            Tool::Wall => "K",
            Tool::Path => "H",
            Tool::Select => "V",
            Tool::Building => "U",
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
            Tool::Water => "Water",
            Tool::Paint => "Paint material",
            Tool::Grass => "Grass height / density",
            Tool::Tree => "Tree / bush",
            Tool::Rock => "Rock",
            Tool::Plants => "Plants",
            Tool::Wall => "Wall",
            Tool::Path => "Path",
            Tool::Select => "Select",
            Tool::Building => "Building",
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
            Tool::Water => {
                "Click for a pond, drag for a stream. Water digs its own bed and follows the ground: flat water is \
                 still (lily pads), slopes flow, drops become waterfalls."
            }
            Tool::Paint => "Paint dirt, sand or mud; grass erases. Steep ground stays rock.",
            Tool::Tree => {
                "Click to plant a tree, or brush to scatter a grove. Trees keep their distance and avoid rock, \
                 water and paths; they grow in with a spring."
            }
            Tool::Rock => {
                "Click to place a rock. Edit: click a rock, drag inside its ring to move it, drag the ring to \
                 resize it; turn and reshape it in the panel."
            }
            Tool::Select => {
                "Click a tree, rock, wall or building to select it. Buildings: drag their arrows (sides, height, \
                 level, roof height, curve, hip). Trees and rocks: drag inside the ring to move, drag the ring \
                 to resize. Walls: drag the arrow up or down for the height. Delete removes the selection."
            }
            Tool::Path => {
                "Drag to lay a packed-dirt path; Shift-drag takes it up. Where a path crosses a wall, the wall opens \
                 an arch (a gap in low walls)."
            }
            Tool::Wall => {
                "Drag to build a brick wall; start at a wall's end to continue it, press on a wall and drag up or \
                 down to change its height. Shift-drag erases (the ring). Walls sit on the ground and follow it."
            }
            Tool::Plants => {
                "Brush flowers, cattails or lily pads in; Shift brushes them out. They still only grow where they \
                 belong: flowers in grass (none in winter), pads on still water, cattails in the shallows."
            }
            Tool::Building => {
                "Choose the number of sides (1 = round tower) and click to place a building. Click a building to \
                 select it; drag its arrows: the sides in or out, the wall height, up or down into the ground, \
                 the roof's height (the arrow on its top) and its curve (the arrow out of the slope: out = convex, in = \
                 concave)."
            }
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
pub type GrassRect = ([u32; 4], Vec<f32>, Vec<[u8; 4]>, Vec<[u8; 4]>, Vec<u8>);

/// Result of the background rebuild after a stroke: the GI volume for the new terrain.
pub struct Rebuilt {
    /// New volume.
    pub volume: SceneVolume,
    /// Full meshes (only when the scene has primitives or trees that must re-conform to the terrain).
    pub meshes: Option<Vec<gouache_math::mesh::MeshData>>,
    /// Trees regrown on the new terrain (with `meshes`).
    pub trees: Vec<gouache_procgen::TreeModel>,
    /// Cliff boulders on the new terrain (ADR-089).
    pub cliff: gouache_math::mesh::MeshData,
    /// The rock drape's field (warp + relief) on the new terrain (ADR-090/091).
    pub warp: Vec<[f32; 4]>,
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
    /// Water tool: bed below the water surface (m).
    pub water_depth: f32,
    /// Material for the paint tool.
    pub paint_material: PaintMaterial,
    /// Grass tool target: blade height scale (× the look's blade length).
    pub grass_height: f32,
    /// Grass tool target: density 0..1.
    pub grass_density: f32,
    /// Plants tool: which plants it brushes (ADR-096).
    pub plant_kind: PlantKind,
    /// Path tool: width of the path (m).
    pub path_width: f32,
    active: Option<Active>,
    redo: Vec<Redo>,
    /// Undo history (strokes and tree placements, newest last).
    history: Vec<Edit>,
    /// Tree tool mode.
    pub tree_mode: TreeMode,
    /// Tree tool species (`None` = mixed, chosen by the ground).
    pub tree_species: Option<Species>,
    /// Tree tool size multiplier.
    pub tree_size: f32,
    /// Tree brush spacing between oaks (m; other species scale it).
    pub tree_spacing: f32,
    /// Grown trees, parallel to `doc.trees`.
    pub trees: Vec<TreeModel>,
    /// When each tree was placed (editor clock, s; growth animation).
    born: Vec<f32>,
    clock: f32,
    /// Trees changed since the last `take_trees_dirty` (the renderer re-uploads them).
    trees_dirty: bool,
    /// Terrain area whose colours changed with the canopy shade (forest floor), not yet re-uploaded.
    shade_dirty: Option<DirtyRect>,
    /// Trees placed since the last `take_placed` (x, z, crown radius): the grass is disturbed there.
    placed: Vec<[f32; 3]>,
    /// Trees added by the running tree stroke.
    tree_stroke: Option<usize>,
    scatter_carry: f32,
    /// Where the running hedge stroke planted last.
    hedge_last: Option<Vec2>,
    /// Edit mode: the selected tree, a running gizmo drag, and the panel's copy of the selected tree's settings
    /// (edited live; one undo step when the pointer is released).
    pub selected: Option<usize>,
    drag: Option<TreeDrag>,
    pub tree_panel: Option<TreeIntent>,
    panel_before: Option<TreeIntent>,
    /// Rock tool (ADR-089): mode, size and height of new rocks, the selection and its panel copy.
    pub rock_mode: RockMode,
    pub rock_size: f32,
    pub rock_height: f32,
    pub rock_selected: Option<usize>,
    rock_drag: Option<RockDrag>,
    pub rock_panel: Option<RockIntent>,
    rock_panel_before: Option<RockIntent>,
    /// Meshed unit shapes, parallel to `doc.rocks` (re-placing a rock is cheap, re-meshing its shape is not).
    rock_shapes: Vec<UnitRock>,
    /// Boulders on cliffs (from the last rebuild).
    cliff: gouache_math::mesh::MeshData,
    /// Placed rocks or cliff boulders changed since the last `take_boulders`.
    boulders_dirty: bool,
    worker: Option<Receiver<Rebuilt>>,
    /// Union of grid rectangles edited since the last `take_rock_rect`.
    rock_dirty: Option<DirtyRect>,
    /// Terrain changed since the water surface was last derived (ADR-058).
    water_dirty: bool,
    /// The last mesh rebuild included water plants (so the next one must replace them even if no water is left).
    water_meshes_shown: bool,
    /// The water intent the current surface was derived from (undo/redo replays can change it).
    water_seen: (Vec<gouache_procgen::WaterIntent>, Vec<gouache_procgen::WaterBody>),
    /// Water surface being rebuilt on a worker thread (ADR-094: ~20 ms on a 15-body scene, off the frame).
    water_worker: Option<Receiver<gouache_procgen::WaterMesh>>,
    /// The water changed again while the worker ran: rebuild once more when it lands (latest wins).
    water_pending: bool,
    /// Same for the grass field (`take_grass_rect`).
    grass_dirty: Option<DirtyRect>,
    /// Set when another rebuild was requested while one was running.
    rebuild_pending: bool,
    anim: Option<UndoAnim>,
    /// Wall tool (G7, ADR-097): height of new walls, the bricks on screen, and a running draw or erase stroke.
    pub wall_height: f32,
    /// Thickness of new walls (m).
    pub wall_thickness: f32,
    wall_view: walls::WallView,
    wall_draw: Option<walls::WallDraw>,
    wall_erase: Option<walls::WallErase>,
    wall_lift: Option<walls::WallLift>,
    /// The wall selected with the select tool (its height gizmo shows).
    wall_selected: Option<usize>,
    /// Building tool (G8): sides of new buildings (1 = round), their turn (degrees), the selected building and a
    /// running gizmo drag.
    pub building_sides: u32,
    pub building_yaw: f32,
    building_selected: Option<usize>,
    building_drag: Option<buildings::BuildingDrag>,
}

impl Sculptor {
    /// Start from a scene (its strokes already replayed into `hf`).
    pub fn new(doc: SceneDoc, hf: Heightfield) -> Self {
        let water_meshes_shown = !hf.features.bodies.is_empty();
        let mut history = vec![Edit::Stroke; doc.terrain_edits.len()];
        if !doc.trees.is_empty() {
            history.push(Edit::Trees(doc.trees.len()));
        }
        let trees: Vec<TreeModel> =
            doc.trees.iter().map(|t| gouache_procgen::grow_tree(t, &|x, z| hf.sample(x, z))).collect();
        let born = vec![-10.0; doc.trees.len()];
        if !doc.rocks.is_empty() {
            history.extend(std::iter::repeat_n(Edit::RockAdd, doc.rocks.len()));
        }
        let rock_shapes =
            doc.rocks.iter().map(|r| gouache_procgen::boulder::unit_rock(r.seed, PLACED_LEVEL)).collect();
        let cliff = gouache_buildings::scene_build::cliff_boulders(&doc, &hf);
        let mut s = Self {
            doc,
            hf,
            tool: Tool::Raise,
            radius: 8.0,
            strength_scale: 1.0,
            hardness: 0.0,
            terrace_step: 1.5,
            water_depth: 1.0,
            paint_material: PaintMaterial::Dirt,
            grass_height: 1.0,
            grass_density: 1.0,
            plant_kind: PlantKind::Flowers,
            path_width: 1.6,
            active: None,
            redo: Vec::new(),
            history,
            tree_mode: TreeMode::Brush,
            tree_species: None,
            tree_size: 1.0,
            tree_spacing: 5.0,
            trees,
            born,
            clock: 0.0,
            trees_dirty: false,
            shade_dirty: None,
            placed: Vec::new(),
            tree_stroke: None,
            scatter_carry: 0.0,
            hedge_last: None,
            selected: None,
            drag: None,
            tree_panel: None,
            panel_before: None,
            rock_mode: RockMode::Place,
            rock_size: 2.5,
            rock_height: 0.65,
            rock_selected: None,
            rock_drag: None,
            rock_panel: None,
            rock_panel_before: None,
            rock_shapes,
            cliff,
            boulders_dirty: false,
            worker: None,
            rock_dirty: None,
            water_dirty: false,
            water_meshes_shown,
            water_seen: (Vec::new(), Vec::new()),
            water_worker: None,
            water_pending: false,
            grass_dirty: None,
            rebuild_pending: false,
            anim: None,
            wall_height: 1.4,
            wall_thickness: gouache_buildings::brick_wall::THICKNESS,
            wall_view: walls::WallView::default(),
            wall_draw: None,
            wall_erase: None,
            wall_lift: None,
            wall_selected: None,
            building_sides: 4,
            building_yaw: 0.0,
            building_selected: None,
            building_drag: None,
        };
        s.walls_follow_terrain(false);
        s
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
            Tool::Path => {
                BrushKind::Paint { material: if invert { PaintMaterial::Grass } else { PaintMaterial::Dirt } }
            }
            Tool::Plants => {
                BrushKind::Plants { plant: self.plant_kind, amount: if invert { -1.0 } else { 1.0 } }
            }
            // Routed to `tree_begin` / the rock tool by the editor; a neutral grass stroke if called anyway.
            Tool::Tree | Tool::Rock | Tool::Wall | Tool::Select | Tool::Building => {
                BrushKind::Grass { height: 1.0, density: 1.0 }
            }
            Tool::Water => BrushKind::Water { depth: self.water_depth.max(0.2) },
        };
        // The path tool lays a strip of its own width (the radius slider stays the terrain brushes').
        let radius = if tool == Tool::Path { 0.5 * self.path_width } else { self.radius };
        let stroke = BrushStroke { brush, radius, strength, dabs: Vec::new(), hardness };
        let state = self.hf.begin_stroke();
        self.active = Some(Active { stroke, state, last: p, carry: 0.0, dwell: 0.0, touched: None });
        self.redo.clear();
        if tool == Tool::Ramp {
            return self.ramp_to(p);
        }
        if tool == Tool::Water {
            return self.water_to(p);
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

    /// Extend the water's course to `p` and re-lay it from the stroke's starting heights: restore what the previous
    /// preview carved, drop its body, then lay out and carve the whole path again (the profile depends on all of it).
    fn water_to(&mut self, p: Vec2) -> VertexRows {
        let Some(a) = self.active.as_mut() else { return Vec::new() };
        // Heights of the previous preview, to find what the new layout actually changes.
        let prev: Option<(DirtyRect, Vec<f32>)> = a.touched.map(|t| {
            let n = self.hf.n;
            let mut v = Vec::with_capacity((t.x1 - t.x0 + 1) * (t.z1 - t.z0 + 1));
            for z in t.z0..=t.z1 {
                v.extend_from_slice(&self.hf.h[z * n + t.x0..=z * n + t.x1]);
            }
            (t, v)
        });
        if let Some(t) = a.touched {
            self.hf.restore_stroke(&mut a.state, t);
            self.hf.features.bodies.pop();
        }
        a.stroke.dabs.push(p.to_array());
        a.last = p;
        let mut touched = a.touched;
        let before = self.hf.features.bodies.len();
        let carved = self.hf.apply_water(&a.stroke);
        if self.hf.features.bodies.len() > before {
            // Registered: remember a touched rect even if nothing was lowered, so the next preview pops it.
            let r = carved.or(a.touched).unwrap_or(DirtyRect { x0: 0, z0: 0, x1: 0, z1: 0 });
            touched = Some(touched.map_or(r, |d| d.union(r)));
        }
        a.touched = touched;
        // Re-derive only what changed (the whole course is re-laid every move, but mostly its new end differs):
        // samples whose height changed, plus the area around the newest dab (its masks and bank band).
        let n = self.hf.n;
        let mut changed: Option<DirtyRect> = None;
        let mut grow = |x: usize, z: usize| {
            let r = DirtyRect { x0: x, z0: z, x1: x, z1: z };
            changed = Some(changed.map_or(r, |d| d.union(r)));
        };
        if let Some(t) = touched {
            for z in t.z0..=t.z1 {
                for x in t.x0..=t.x1 {
                    let old = prev.as_ref().and_then(|(pr, v)| {
                        (x >= pr.x0 && x <= pr.x1 && z >= pr.z0 && z <= pr.z1)
                            .then(|| v[(z - pr.z0) * (pr.x1 - pr.x0 + 1) + (x - pr.x0)])
                    });
                    if old.is_none_or(|o| o != self.hf.h[z * n + x]) {
                        grow(x, z);
                    }
                }
            }
        }
        let reach = a.stroke.radius * 1.4 + self.doc.terrain.rocks.shore_width;
        let g = |v: f32, o: f32| ((v - o) / self.hf.cell).clamp(0.0, (n - 1) as f32);
        let end = DirtyRect {
            x0: g(p.x - reach, self.hf.origin[0]).floor() as usize,
            z0: g(p.y - reach, self.hf.origin[1]).floor() as usize,
            x1: g(p.x + reach, self.hf.origin[0]).ceil() as usize,
            z1: g(p.y + reach, self.hf.origin[1]).ceil() as usize,
        };
        let dirty = Some(changed.map_or(end, |d| d.union(end)));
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
        if matches!(a.stroke.brush, BrushKind::Water { .. }) {
            // Course points every ~0.6 m (the layout resamples them to its own spacing).
            return if p.distance(a.last) > 0.6 { self.water_to(p) } else { Vec::new() };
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
        let painting = matches!(a.stroke.brush, BrushKind::Paint { .. });
        let mut dirty: Option<DirtyRect> = None;
        for &c in dabs {
            a.stroke.dabs.push(c);
            if let Some(r) = self.hf.apply_dab(&mut a.state, &a.stroke, c) {
                dirty = Some(dirty.map_or(r, |d| d.union(r)));
            }
        }
        if let Some(d) = dirty {
            self.mark_dirty(d);
            // Painting a path across a wall opens it as the stroke goes (not when it ends).
            if painting && self.walls_touch(d) {
                self.walls_follow_terrain(true);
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
        // Rows in parallel (ADR-094: half a frame next to a long water stroke); the order is kept.
        let (hf, spec) = (&self.hf, &self.doc.terrain);
        (z0..=z1)
            .into_par_iter()
            .map(|z| {
                let verts = (x0..=x1).map(|x| hf.vertex(spec, x, z)).collect();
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

    /// A fresh water surface when one finished building; `None` otherwise. A change of the terrain or the water
    /// intent (while there is, or was, water) starts a rebuild on a worker thread from a copy of the heightfield
    /// (ADR-094): the frame never waits for it, and the surface lands a frame or two later. Changes made while a
    /// rebuild runs start one more when it lands (latest wins, never two at once).
    pub fn take_water(&mut self) -> Option<gouache_procgen::WaterMesh> {
        let mut out = None;
        if let Some(rx) = &self.water_worker {
            match rx.try_recv() {
                Ok(mesh) => {
                    out = Some(mesh);
                    self.water_worker = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.water_worker = None,
            }
        }
        let f = &self.hf.features;
        let changed = self.water_seen.0 != f.water || self.water_seen.1 != f.bodies;
        let any = !self.water_seen.0.is_empty() || !self.water_seen.1.is_empty();
        if changed || (self.water_dirty && any) {
            self.water_seen = (f.water.clone(), f.bodies.iter().map(|b| b.without_lookup()).collect());
            self.water_pending = true;
        }
        self.water_dirty = false;
        if self.water_pending && self.water_worker.is_none() {
            self.water_pending = false;
            let (tx, rx) = channel();
            let hf = self.hf.clone();
            std::thread::spawn(move || {
                // The receiver may be gone if the editor closed; nothing to do then.
                let _ = tx.send(gouache_procgen::water_mesh(&hf));
            });
            self.water_worker = Some(rx);
        }
        out
    }

    /// Full heights + mask (after undo/redo replays).
    pub fn full_rock_inputs(&self) -> (Vec<f32>, Vec<[f32; 4]>) {
        (self.hf.h.clone(), self.hf.rock_grid(&self.doc.terrain.rocks))
    }

    /// Mark a grid rectangle edited (rocks and grass re-derive it).
    fn mark_dirty(&mut self, d: DirtyRect) {
        self.rock_dirty = Some(self.rock_dirty.map_or(d, |r| r.union(d)));
        // Only edits within a water body's fill reach can change its surface.
        let (o, c) = (self.hf.origin, self.hf.cell);
        let (x0, z0) = (o[0] + d.x0 as f32 * c, o[1] + d.z0 as f32 * c);
        let (x1, z1) = (o[0] + d.x1 as f32 * c, o[1] + d.z1 as f32 * c);
        self.water_dirty |= self.hf.features.bodies.iter().any(|b| {
            let r = b.bounds();
            let g = gouache_procgen::water_body::LOOKUP_REACH;
            r[0] - g <= x1 && r[2] + g >= x0 && r[1] - g <= z1 && r[3] + g >= z0
        });
        self.water_dirty |= self.hf.features.water.iter().any(|w| {
            let r = w.radius * gouache_procgen::water::FILL_REACH + c;
            w.center[0] + r >= x0 && w.center[0] - r <= x1 && w.center[1] + r >= z0 && w.center[1] - r <= z1
        });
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
        let bloom = self.hf.flower_rect([x0, z0, x1, z1]);
        Some((
            [x0 as u32, z0 as u32, (x1 - x0 + 1) as u32, (z1 - z0 + 1) as u32],
            heights,
            field,
            attrs,
            bloom,
        ))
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
            self.history.push(Edit::Stroke);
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
        self.tree_end();
        self.wall_end();
        self.anim_step(f32::INFINITY);
        match self.history.pop()? {
            Edit::Stroke => {
                let s = self.doc.terrain_edits.pop()?;
                self.redo.push(Redo::Stroke(s));
                self.replay()
            }
            Edit::Modify(i, before) => {
                let now = self.doc.trees[i];
                self.replace_tree(i, before);
                self.redo.push(Redo::Modify(i, now));
                self.request_rebuild();
                None
            }
            Edit::Remove(i, t) => {
                self.insert_tree(i, t);
                self.redo.push(Redo::Remove(i));
                self.request_rebuild();
                None
            }
            Edit::RockAdd => {
                let r = self.remove_rock(self.doc.rocks.len().checked_sub(1)?);
                self.redo.push(Redo::RockAdd(r));
                None
            }
            Edit::RockModify(i, before) => {
                let now = self.doc.rocks[i];
                self.replace_rock(i, before);
                self.redo.push(Redo::RockModify(i, now));
                None
            }
            Edit::RockRemove(i, r) => {
                self.insert_rock(i, r);
                self.redo.push(Redo::RockRemove(i));
                None
            }
            Edit::Buildings(before) => {
                let now = self.buildings_swap(before);
                self.redo.push(Redo::Buildings(now));
                None
            }
            Edit::Walls(before) => {
                let now = self.walls_swap(before);
                self.redo.push(Redo::Walls(now));
                None
            }
            Edit::Trees(n) => {
                self.select(None);
                let k = self.doc.trees.len().saturating_sub(n);
                let removed = self.doc.trees.split_off(k);
                self.trees.truncate(k);
                self.born.truncate(k);
                self.redo.push(Redo::Trees(removed));
                self.trees_dirty = true;
                gouache_buildings::scene_build::stamp_trees(&mut self.hf, &self.doc.trees);
                let n = self.hf.n - 1;
                self.grass_dirty = Some(DirtyRect { x0: 0, z0: 0, x1: n, z1: n });
                self.shade_dirty = Some(DirtyRect { x0: 0, z0: 0, x1: n, z1: n });
                self.request_rebuild();
                None
            }
        }
    }

    /// Redo the last undone stroke (same return convention as [`Sculptor::undo`]).
    pub fn redo(&mut self) -> Option<Vec<Vertex>> {
        self.anim_step(f32::INFINITY);
        match self.redo.pop()? {
            Redo::Stroke(s) => {
                self.history.push(Edit::Stroke);
                self.doc.terrain_edits.push(s);
                self.replay()
            }
            Redo::Modify(i, t) => {
                let before = self.doc.trees[i];
                self.replace_tree(i, t);
                self.history.push(Edit::Modify(i, before));
                self.request_rebuild();
                None
            }
            Redo::Remove(i) => {
                let t = self.remove_tree(i);
                self.history.push(Edit::Remove(i, t));
                self.request_rebuild();
                None
            }
            Redo::RockAdd(r) => {
                self.insert_rock(self.doc.rocks.len(), r);
                self.history.push(Edit::RockAdd);
                None
            }
            Redo::RockModify(i, r) => {
                let before = self.doc.rocks[i];
                self.replace_rock(i, r);
                self.history.push(Edit::RockModify(i, before));
                None
            }
            Redo::RockRemove(i) => {
                let r = self.remove_rock(i);
                self.history.push(Edit::RockRemove(i, r));
                None
            }
            Redo::Buildings(b) => {
                let before = self.buildings_swap(b);
                self.history.push(Edit::Buildings(before));
                None
            }
            Redo::Walls(w) => {
                let before = self.walls_swap(w);
                self.history.push(Edit::Walls(before));
                None
            }
            Redo::Trees(v) => {
                let n = v.len();
                for t in v {
                    self.add_tree(t);
                }
                self.history.push(Edit::Trees(n));
                self.request_rebuild();
                None
            }
        }
    }

    /// Whether undo has something to take back.
    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    /// Advance the editor clock (tree growth animations).
    pub fn tick(&mut self, dt: f32) {
        self.clock += dt;
    }

    /// Per-tree growth scales now, and whether any tree is still growing.
    pub fn tree_scales(&self) -> (Vec<f32>, bool) {
        let s: Vec<f32> = self.born.iter().map(|b| growth(self.clock - b)).collect();
        let growing = self.born.iter().any(|b| self.clock - b < 1.6);
        (s, growing)
    }

    /// Whether the trees changed since the last call (re-upload them).
    pub fn take_trees_dirty(&mut self) -> bool {
        std::mem::take(&mut self.trees_dirty)
    }

    /// Terrain vertex rows recoloured by canopy shade since the last call (forest floor under new trees).
    pub fn take_shade_rows(&mut self) -> VertexRows {
        self.shade_dirty.take().map(|d| self.rows(d)).unwrap_or_default()
    }

    /// Trees placed since the last call: (x, z, crown radius).
    pub fn take_placed(&mut self) -> Vec<[f32; 3]> {
        std::mem::take(&mut self.placed)
    }

    /// Whether a tree of `species` (spacing scaled by `size`) may stand at (x, z): not on rock, water or paths, not
    /// on steep ground or the terrain's edge, and keeping its distance from the other trees (`min_gap` overrides the
    /// spacing: placing by hand only keeps the trunks apart).
    fn tree_site_ok(&self, x: f32, z: f32, species: Species, size: f32, min_gap: Option<f32>) -> bool {
        let r = self.hf.rock_at(&self.doc.terrain.rocks, x, z);
        if r.amount > 0.2 || r.path > 0.3 || r.water > 0.05 || self.hf.slope_deg_at(x, z) > 32.0 {
            return false;
        }
        let half = (self.hf.n - 1) as f32 * self.hf.cell * 0.5;
        let c = [self.hf.origin[0] + half, self.hf.origin[1] + half];
        if (x - c[0]).abs() > half - 2.0 || (z - c[1]).abs() > half - 2.0 {
            return false;
        }
        // Trunks keep clear of walls (G7).
        if self.wall_clearance(Vec2::new(x, z)) < 0.45 * size.max(0.6) {
            return false;
        }
        self.doc.trees.iter().all(|t| {
            let d = ((t.at[0] - x).powi(2) + (t.at[1] - z).powi(2)).sqrt();
            let need = min_gap.unwrap_or(
                self.tree_spacing
                    * 0.5
                    * (spacing_factor(species) * size + spacing_factor(t.species) * t.size),
            );
            d >= need
        })
    }

    /// The species for a site: the tool's choice, or a mix (birches and poplars like water banks).
    fn pick_species(&self, x: f32, z: f32, h: u32) -> Species {
        if let Some(s) = self.tree_species {
            return s;
        }
        let r = self.hf.rock_at(&self.doc.terrain.rocks, x, z);
        let u = (gouache_math::hash_u32(h ^ 0x5bec) >> 8) as f32 / 16_777_216.0;
        if r.shore > 0.2 && u < 0.6 {
            return if u < 0.35 { Species::Birch } else { Species::Poplar };
        }
        match (u * 100.0) as u32 {
            0..18 => Species::Oak,
            18..30 => Species::Maple,
            30..48 => Species::Birch,
            48..54 => Species::Poplar,
            54..63 => Species::Pine,
            63..70 => Species::Spruce,
            70..76 => Species::Blossom,
            76..82 => Species::Apple,
            82..86 => Species::Linden,
            86..90 => Species::ScotsPine,
            _ => Species::Shrub,
        }
    }

    /// Grid rectangle of a tree's crown shade (for re-deriving grass and terrain colours).
    fn crown_rect(&self, t: &TreeIntent) -> DirtyRect {
        let r = gouache_procgen::tree::crown_radius(t) + self.hf.cell;
        let max = (self.hf.n - 1) as f32;
        let g = |v: f32, o: f32| ((v - o) / self.hf.cell).clamp(0.0, max) as usize;
        DirtyRect {
            x0: g(t.at[0] - r, self.hf.origin[0]),
            z0: g(t.at[1] - r, self.hf.origin[1]),
            x1: (g(t.at[0] + r, self.hf.origin[0]) + 1).min(self.hf.n - 1),
            z1: (g(t.at[1] + r, self.hf.origin[1]) + 1).min(self.hf.n - 1),
        }
    }

    /// Restamp all crown shade and mark the areas of `a` and `b` dirty (a tree changed, moved or went away).
    fn restamp(&mut self, a: &TreeIntent, b: Option<&TreeIntent>) {
        gouache_buildings::scene_build::stamp_trees(&mut self.hf, &self.doc.trees);
        let mut d = self.crown_rect(a);
        if let Some(b) = b {
            d = d.union(self.crown_rect(b));
        }
        self.grass_dirty = Some(self.grass_dirty.map_or(d, |r| r.union(d)));
        self.shade_dirty = Some(self.shade_dirty.map_or(d, |r| r.union(d)));
        self.trees_dirty = true;
    }

    /// Replace tree `i` (regrown at once, no growth animation).
    fn replace_tree(&mut self, i: usize, t: TreeIntent) {
        let old = self.doc.trees[i];
        self.doc.trees[i] = t;
        self.trees[i] = gouache_procgen::grow_tree(&t, &|x, z| self.hf.sample(x, z));
        self.restamp(&old, Some(&t));
        if self.selected == Some(i) {
            self.tree_panel = Some(t);
        }
    }

    fn remove_tree(&mut self, i: usize) -> TreeIntent {
        let t = self.doc.trees.remove(i);
        self.trees.remove(i);
        self.born.remove(i);
        self.select(None);
        self.restamp(&t, None);
        t
    }

    fn insert_tree(&mut self, i: usize, t: TreeIntent) {
        self.doc.trees.insert(i, t);
        self.trees.insert(i, gouache_procgen::grow_tree(&t, &|x, z| self.hf.sample(x, z)));
        self.born.insert(i, self.clock);
        self.restamp(&t, None);
        self.select(Some(i));
    }

    /// Select a tree (or none): the panel shows its settings.
    pub fn select(&mut self, i: Option<usize>) {
        self.commit_panel();
        self.selected = i.filter(|i| *i < self.doc.trees.len());
        self.tree_panel = self.selected.map(|i| self.doc.trees[i]);
    }

    /// The tree under the ground point `p`: the nearest trunk within its crown footprint.
    fn pick_tree(&self, p: Vec2) -> Option<usize> {
        self.doc
            .trees
            .iter()
            .enumerate()
            .map(|(i, t)| (i, Vec2::from(t.at).distance(p), gouache_procgen::tree::crown_radius(t).max(1.0)))
            .filter(|(_, d, r)| d < r)
            .min_by(|a, b| (a.1 / a.2).total_cmp(&(b.1 / b.2)))
            .map(|(i, _, _)| i)
    }

    /// The selected tree's ring (x, z, crown radius): the gizmo the renderer draws.
    pub fn selected_ring(&self) -> Option<[f32; 3]> {
        let t = self.doc.trees.get(self.selected?)?;
        Some([t.at[0], t.at[1], gouache_procgen::tree::crown_radius(t).max(1.0)])
    }

    /// Edit mode press at ground point `p`: grab the selected tree's ring (resize) or crown (move), else select the
    /// tree under the cursor and start moving it, else deselect.
    pub fn edit_press(&mut self, p: Vec2) {
        if let Some([x, z, r]) = self.selected_ring() {
            let d = Vec2::new(x, z).distance(p);
            let i = self.selected.unwrap_or(0);
            let before = self.doc.trees[i];
            if (d - r).abs() < (0.25 * r).max(0.5) {
                self.drag = Some(TreeDrag { idx: i, before, offset: None, r0: d.max(0.3) });
                return;
            }
            if d < r {
                self.drag = Some(TreeDrag { idx: i, before, offset: Some(Vec2::new(x, z) - p), r0: d });
                return;
            }
        }
        let hit = self.pick_tree(p);
        self.select(hit);
        if let Some(i) = hit {
            let t = self.doc.trees[i];
            self.drag = Some(TreeDrag { idx: i, before: t, offset: Some(Vec2::from(t.at) - p), r0: 0.0 });
        }
    }

    /// Continue a gizmo drag to `p` (applied live).
    pub fn edit_drag(&mut self, p: Vec2) {
        let Some(g) = self.drag else { return };
        let mut t = self.doc.trees[g.idx];
        match g.offset {
            Some(off) => {
                let at = p + off;
                if Vec2::from(t.at).distance(at) < 0.05 {
                    return;
                }
                t.at = at.to_array();
            }
            None => {
                let d = Vec2::from(g.before.at).distance(p).max(0.1);
                let size = (g.before.size * d / g.r0).clamp(0.2, 3.0);
                if (size - t.size).abs() < 0.01 {
                    return;
                }
                t.size = size;
            }
        }
        self.replace_tree(g.idx, t);
    }

    /// End a gizmo drag: one undo step if the tree changed; the GI volume rebuilds.
    pub fn edit_release(&mut self) {
        if let Some(g) = self.drag.take()
            && self.doc.trees[g.idx] != g.before
        {
            self.history.push(Edit::Modify(g.idx, g.before));
            self.redo.clear();
            self.request_rebuild();
        }
    }

    /// Whether a gizmo drag is running.
    pub fn edit_active(&self) -> bool {
        self.drag.is_some()
    }

    /// Delete the selected tree (undoable).
    pub fn delete_selected(&mut self) {
        if let Some(i) = self.selected {
            self.commit_panel();
            let t = self.remove_tree(i);
            self.history.push(Edit::Remove(i, t));
            self.redo.clear();
            self.request_rebuild();
        }
    }

    /// Apply the panel's edits of the selected tree live; `pointer_busy` (a slider held) defers the undo step until
    /// it is released.
    pub fn sync_panel(&mut self, pointer_busy: bool) {
        if let (Some(i), Some(t)) = (self.selected, self.tree_panel)
            && self.doc.trees.get(i) != Some(&t)
        {
            if self.panel_before.is_none() {
                self.panel_before = Some(self.doc.trees[i]);
            }
            self.replace_tree(i, t);
        }
        if !pointer_busy {
            self.commit_panel();
        }
    }

    fn commit_panel(&mut self) {
        if let (Some(before), Some(i)) = (self.panel_before.take(), self.selected)
            && self.doc.trees.get(i) != Some(&before)
        {
            self.history.push(Edit::Modify(i, before));
            self.redo.clear();
            self.request_rebuild();
        }
    }

    fn add_tree(&mut self, t: TreeIntent) {
        // Shade under the new crown (ADR-037): the grass there re-derives.
        if let Some(d) = self.hf.stamp_canopy(t.at[0], t.at[1], gouache_procgen::tree::crown_radius(&t)) {
            self.grass_dirty = Some(self.grass_dirty.map_or(d, |r| r.union(d)));
            self.shade_dirty = Some(self.shade_dirty.map_or(d, |r| r.union(d)));
        }
        let m = gouache_procgen::grow_tree(&t, &|x, z| self.hf.sample(x, z));
        let crown = (m.height * 0.45).max(1.0);
        self.placed.push([t.at[0], t.at[1], crown]);
        self.doc.trees.push(t);
        self.trees.push(m);
        self.born.push(self.clock);
        self.trees_dirty = true;
    }

    /// Try to plant a tree at (x, z) (`h`: variation hash). Returns whether it was planted.
    fn try_plant(&mut self, x: f32, z: f32, h: u32, by_hand: bool) -> bool {
        let species = self.pick_species(x, z, h);
        let u = |k: u32| (gouache_math::hash_u32(h ^ k) >> 8) as f32 / 16_777_216.0;
        let size = self.tree_size * (0.82 + 0.36 * u(0x51));
        let gap = by_hand.then_some(1.2 * self.tree_size);
        if !self.tree_site_ok(x, z, species, size, gap) {
            return false;
        }
        let t = TreeIntent {
            species,
            at: [x, z],
            seed: h,
            age: if by_hand { 1.0 } else { 0.6 + 0.4 * u(0x52) },
            size,
            lean_deg: 6.0 * u(0x53),
            health: 1.0,
        };
        self.add_tree(t);
        if let Some(n) = &mut self.tree_stroke {
            *n += 1;
        }
        true
    }

    /// Start a tree stroke at `p` (place mode plants here; brush mode starts scattering).
    pub fn tree_begin(&mut self, p: Vec2) {
        self.redo.clear();
        self.tree_stroke = Some(0);
        self.scatter_carry = 0.0;
        let h = gouache_math::hash_u32(
            p.x.to_bits() ^ p.y.to_bits().rotate_left(16) ^ self.doc.trees.len() as u32,
        );
        match self.tree_mode {
            TreeMode::Place => {
                self.try_plant(p.x, p.y, h, true);
            }
            TreeMode::Brush => self.tree_drag(p, 0.1),
            TreeMode::Hedge => {
                self.hedge_last = None;
                self.hedge_to(p);
            }
            // Routed to `edit_press` by the editor.
            TreeMode::Edit => {}
        }
    }

    /// Continue a brush stroke at `p` (`dt` s): scatter attempts inside the brush disc, a few per second.
    pub fn tree_drag(&mut self, p: Vec2, dt: f32) {
        if self.tree_mode == TreeMode::Hedge && self.tree_stroke.is_some() {
            self.hedge_to(p);
            return;
        }
        if self.tree_mode != TreeMode::Brush || self.tree_stroke.is_none() {
            return;
        }
        self.scatter_carry += dt * (6.0 + self.radius * 1.5);
        let mut k = 0u32;
        while self.scatter_carry >= 1.0 {
            self.scatter_carry -= 1.0;
            let h = gouache_math::hash_u32(
                (self.clock * 1000.0) as u32 ^ k.wrapping_mul(0x9e37_79b9) ^ self.doc.trees.len() as u32,
            );
            k += 1;
            let u = |s: u32| (gouache_math::hash_u32(h ^ s) >> 8) as f32 / 16_777_216.0;
            let (a, r) = (u(1) * std::f32::consts::TAU, u(2).sqrt() * self.radius);
            self.try_plant(p.x + a.cos() * r, p.y + a.sin() * r, h, false);
        }
    }

    /// Extend the running hedge to `p`: shrubs every ~0.75 m (× size) along the stroke, slightly jittered, all of a
    /// similar size so the row reads as one clipped mass. Site rules apply; only trunks keep apart.
    fn hedge_to(&mut self, p: Vec2) {
        let step = 0.75 * self.tree_size;
        let mut from = match self.hedge_last {
            Some(l) => l,
            None => {
                self.plant_hedge_shrub(p);
                self.hedge_last = Some(p);
                return;
            }
        };
        while from.distance(p) >= step {
            from += (p - from).normalize() * step;
            self.plant_hedge_shrub(from);
            self.hedge_last = Some(from);
        }
    }

    fn plant_hedge_shrub(&mut self, at: Vec2) {
        let h = gouache_math::hash_u32(at.x.to_bits() ^ at.y.to_bits().rotate_left(13) ^ 0x4ed9e);
        let u = |k: u32| (gouache_math::hash_u32(h ^ k) >> 8) as f32 / 16_777_216.0;
        let (x, z) = (at.x + (u(1) - 0.5) * 0.15, at.y + (u(2) - 0.5) * 0.15);
        if !self.tree_site_ok(x, z, Species::Shrub, self.tree_size, Some(0.45 * self.tree_size)) {
            return;
        }
        self.add_tree(TreeIntent {
            species: Species::Shrub,
            at: [x, z],
            seed: h,
            age: 1.0,
            size: self.tree_size * (0.95 + 0.1 * u(3)),
            lean_deg: 0.0,
            health: 1.0,
        });
        if let Some(n) = &mut self.tree_stroke {
            *n += 1;
        }
    }

    /// End a tree stroke: its trees are one undo step; the GI volume rebuilds.
    pub fn tree_end(&mut self) {
        if let Some(n) = self.tree_stroke.take()
            && n > 0
        {
            self.history.push(Edit::Trees(n));
            self.request_rebuild();
        }
    }

    /// Whether a tree stroke is running.
    pub fn tree_active(&self) -> bool {
        self.tree_stroke.is_some()
    }

    /// Placed rocks + cliff boulders to upload, when they changed since the last call (ADR-089).
    pub fn take_boulders(&mut self) -> Option<gouache_math::mesh::MeshData> {
        if !std::mem::take(&mut self.boulders_dirty) {
            return None;
        }
        let look = gouache_buildings::scene_build::boulder_look(&self.doc);
        let mut m = gouache_math::mesh::MeshData::default();
        for (r, u) in self.doc.rocks.iter().zip(&self.rock_shapes) {
            let b = gouache_procgen::boulder::placed_boulder(r, &|x, z| self.hf.sample(x, z));
            gouache_procgen::boulder::place_unit_rock(u, &b, &look, &mut m);
        }
        m.append(&self.cliff);
        Some(m)
    }

    /// Rocks placed since the last call disturb the grass like trees: (x, z, radius) via `take_placed`.
    fn rock_changed(&mut self) {
        self.boulders_dirty = true;
    }

    fn replace_rock(&mut self, i: usize, r: RockIntent) {
        if self.doc.rocks[i].seed != r.seed {
            self.rock_shapes[i] = gouache_procgen::boulder::unit_rock(r.seed, PLACED_LEVEL);
        }
        self.doc.rocks[i] = r;
        if self.rock_selected == Some(i) {
            self.rock_panel = Some(r);
        }
        self.rock_changed();
    }

    fn remove_rock(&mut self, i: usize) -> RockIntent {
        self.rock_select(None);
        self.rock_shapes.remove(i);
        let r = self.doc.rocks.remove(i);
        self.rock_changed();
        self.request_rebuild();
        r
    }

    fn insert_rock(&mut self, i: usize, r: RockIntent) {
        self.doc.rocks.insert(i, r);
        self.rock_shapes.insert(i, gouache_procgen::boulder::unit_rock(r.seed, PLACED_LEVEL));
        self.placed.push([r.at[0], r.at[1], gouache_procgen::boulder::rock_radius(&r) + 0.5]);
        self.rock_changed();
        self.request_rebuild();
    }

    /// Place a rock at `p` (rock tool, place mode): random shape and turn, the tool's size ± 15 %.
    pub fn rock_place(&mut self, p: Vec2) {
        // Not inside a wall (G7).
        if self.wall_clearance(p) < 0.05 {
            return;
        }
        let h = gouache_math::hash_u32(
            p.x.to_bits() ^ p.y.to_bits().rotate_left(16) ^ self.doc.rocks.len() as u32,
        );
        let u = |k: u32| (gouache_math::hash_u32(h ^ k) >> 8) as f32 / 16_777_216.0;
        let r = RockIntent {
            at: p.to_array(),
            size: self.rock_size * (0.85 + 0.3 * u(1)),
            height: self.rock_height * (0.85 + 0.3 * u(2)),
            yaw_deg: 360.0 * u(3),
            seed: h,
        };
        self.redo.clear();
        self.insert_rock(self.doc.rocks.len(), r);
        self.history.push(Edit::RockAdd);
    }

    /// Select a rock (or none): the panel shows its settings.
    pub fn rock_select(&mut self, i: Option<usize>) {
        self.commit_rock_panel();
        self.rock_selected = i.filter(|i| *i < self.doc.rocks.len());
        self.rock_panel = self.rock_selected.map(|i| self.doc.rocks[i]);
    }

    /// The selected rock's ring (x, z, radius): the gizmo the renderer draws.
    pub fn rock_ring(&self) -> Option<[f32; 3]> {
        let r = self.doc.rocks.get(self.rock_selected?)?;
        Some([r.at[0], r.at[1], gouache_procgen::boulder::rock_radius(r).max(0.5)])
    }

    /// Edit mode press at ground point `p`: grab the selected rock's ring (resize) or body (move), else select the
    /// rock under the cursor and start moving it, else deselect.
    pub fn rock_press(&mut self, p: Vec2) {
        if let (Some([x, z, r]), Some(i)) = (self.rock_ring(), self.rock_selected) {
            let d = Vec2::new(x, z).distance(p);
            let before = self.doc.rocks[i];
            if (d - r).abs() < (0.25 * r).max(0.4) {
                self.rock_drag = Some(RockDrag { idx: i, before, offset: None, r0: d.max(0.2) });
                return;
            }
            if d < r {
                self.rock_drag = Some(RockDrag { idx: i, before, offset: Some(Vec2::new(x, z) - p), r0: d });
                return;
            }
        }
        let hit = self
            .doc
            .rocks
            .iter()
            .enumerate()
            .map(|(i, r)| {
                (i, Vec2::from(r.at).distance(p) / gouache_procgen::boulder::rock_radius(r).max(0.5))
            })
            .filter(|(_, d)| *d < 1.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        self.rock_select(hit);
        if let Some(i) = hit {
            let r = self.doc.rocks[i];
            self.rock_drag =
                Some(RockDrag { idx: i, before: r, offset: Some(Vec2::from(r.at) - p), r0: 0.0 });
        }
    }

    /// The rock under ground point `p`, if any.
    pub fn rock_at(&self, p: Vec2) -> Option<usize> {
        self.doc
            .rocks
            .iter()
            .enumerate()
            .map(|(i, r)| {
                (i, Vec2::from(r.at).distance(p) / gouache_procgen::boulder::rock_radius(r).max(0.5))
            })
            .filter(|(_, d)| *d < 1.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// The tree under ground point `p`, if any.
    pub fn tree_at(&self, p: Vec2) -> Option<usize> {
        self.pick_tree(p)
    }

    /// Continue a rock gizmo drag to `p` (applied live).
    pub fn rock_drag_to(&mut self, p: Vec2) {
        let Some(g) = self.rock_drag else { return };
        let mut r = self.doc.rocks[g.idx];
        match g.offset {
            Some(off) => {
                let at = p + off;
                if Vec2::from(r.at).distance(at) < 0.02 {
                    return;
                }
                r.at = at.to_array();
            }
            None => {
                let d = Vec2::from(g.before.at).distance(p).max(0.05);
                let size = (g.before.size * d / g.r0).clamp(0.3, 30.0);
                if (size - r.size).abs() < 0.01 {
                    return;
                }
                r.size = size;
            }
        }
        self.replace_rock(g.idx, r);
    }

    /// End a rock gizmo drag: one undo step if the rock changed; the GI volume rebuilds.
    pub fn rock_release(&mut self) {
        if let Some(g) = self.rock_drag.take()
            && self.doc.rocks[g.idx] != g.before
        {
            self.history.push(Edit::RockModify(g.idx, g.before));
            self.redo.clear();
            self.request_rebuild();
        }
    }

    /// Whether a rock gizmo drag is running.
    pub fn rock_drag_active(&self) -> bool {
        self.rock_drag.is_some()
    }

    /// Delete the selected rock (undoable).
    pub fn rock_delete_selected(&mut self) {
        if let Some(i) = self.rock_selected {
            self.commit_rock_panel();
            let r = self.remove_rock(i);
            self.history.push(Edit::RockRemove(i, r));
            self.redo.clear();
        }
    }

    /// Apply the panel's edits of the selected rock live; one undo step when the slider is let go.
    pub fn sync_rock_panel(&mut self, pointer_busy: bool) {
        if let (Some(i), Some(r)) = (self.rock_selected, self.rock_panel)
            && self.doc.rocks.get(i) != Some(&r)
        {
            if self.rock_panel_before.is_none() {
                self.rock_panel_before = Some(self.doc.rocks[i]);
            }
            self.replace_rock(i, r);
        }
        if !pointer_busy {
            self.commit_rock_panel();
        }
    }

    fn commit_rock_panel(&mut self) {
        if let (Some(before), Some(i)) = (self.rock_panel_before.take(), self.rock_selected)
            && self.doc.rocks.get(i) != Some(&before)
        {
            self.history.push(Edit::RockModify(i, before));
            self.redo.clear();
            self.request_rebuild();
        }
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
        // Walls re-lay on the edited ground (same bricks, new heights) and open where a path now crosses them.
        self.walls_follow_terrain(true);
        if self.worker.is_some() {
            self.rebuild_pending = true;
            return;
        }
        let (tx, rx) = channel();
        let doc = self.doc.clone();
        let hf = self.hf.clone();
        // Water plants are scene meshes (ADR-061): upload the meshes while there is water, and once more after the
        // last body goes (its plants must disappear). Without this a scene with no trees or buildings never showed them.
        let water = !hf.features.bodies.is_empty();
        let send_water = water || self.water_meshes_shown;
        self.water_meshes_shown = water;
        std::thread::spawn(move || {
            let built = gouache_buildings::scene_build::build_with(&doc, hf);
            let volume = gouache_render::volume::build_volume(
                Some(&built.heightfield),
                &built.volume_meshes(),
                0.5,
                384,
            );
            let meshes =
                (!doc.primitives.is_empty() || !doc.trees.is_empty() || send_water).then_some(built.meshes);
            // The receiver may be gone if the editor closed; nothing to do then.
            let warp = gouache_buildings::scene_build::rock_field(&doc, &built.heightfield, true);
            let _ = tx.send(Rebuilt { volume, meshes, trees: built.trees, cliff: built.cliff, warp });
        });
        self.worker = Some(rx);
    }

    /// A finished background rebuild, if any (starts the pending one).
    pub fn poll_rebuild(&mut self) -> Option<Rebuilt> {
        let r = self.worker.as_ref()?.try_recv().ok()?;
        self.worker = None;
        // Trees regrown on the new ground (only if no tree was added or removed meanwhile).
        if r.meshes.is_some() && r.trees.len() == self.trees.len() {
            self.trees.clone_from(&r.trees);
            self.trees_dirty = true;
        }
        if self.cliff.content_hash() != r.cliff.content_hash() {
            self.cliff.clone_from(&r.cliff);
            self.boulders_dirty = true;
        }
        // Placed rocks settle onto the new ground.
        if !self.doc.rocks.is_empty() {
            self.boulders_dirty = true;
        }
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

    fn draw_wall(s: &mut Sculptor, from: Vec2, to: Vec2, erase: bool) {
        s.wall_begin(from, erase);
        for i in 1..=40 {
            s.wall_drag(from.lerp(to, i as f32 / 40.0));
            s.tick(1.0 / 60.0);
            s.take_walls();
        }
        s.wall_end();
    }

    #[test]
    #[ignore = "timing; run with --ignored --nocapture"]
    fn timing_of_drawing_a_long_wall() {
        let mut s = sculptor();
        s.set_tool(Tool::Wall);
        let (a, b) = (Vec2::new(-15.0, 0.0), Vec2::new(15.0, 5.0));
        s.wall_begin(a, false);
        let (mut drag, mut take) = (0.0, 0.0);
        let n = 120;
        for i in 1..=n {
            let t = std::time::Instant::now();
            s.wall_drag(a.lerp(b, i as f32 / n as f32));
            drag += t.elapsed().as_secs_f64();
            s.tick(1.0 / 60.0);
            let t = std::time::Instant::now();
            let m = s.take_walls();
            take += t.elapsed().as_secs_f64();
            std::hint::black_box(m);
        }
        s.wall_end();
        println!(
            "30 m wall drawn in {n} frames: drag {:.2} ms/frame, take {:.2} ms/frame",
            drag * 1e3 / n as f64,
            take * 1e3 / n as f64
        );
    }

    #[test]
    fn a_sharp_turn_drawn_stays_a_corner_and_cut_pieces_keep_their_bricks() {
        let mut s = sculptor();
        s.set_tool(Tool::Wall);
        let (a, c, e) = (Vec2::new(-6.0, -2.0), Vec2::new(0.0, -2.0), Vec2::new(0.0, 5.0));
        s.wall_begin(a, false);
        for i in 1..=60 {
            let t = i as f32 / 60.0;
            let p = if t < 0.5 { a.lerp(c, t * 2.0) } else { c.lerp(e, t * 2.0 - 1.0) };
            s.wall_drag(p);
        }
        s.wall_end();
        let w = s.doc.walls[0].clone();
        assert_eq!(gouache_buildings::brick_wall::corner_indices(&w.path).len(), 1, "{:?}", w.path);
        // Cut the first leg near its start: the piece with the corner keeps every brick away from the cut.
        let ground = |x: f32, z: f32| s.hf.sample(x, z);
        let before = gouache_buildings::brick_wall::wall_bricks(&w, &ground).unwrap();
        let pieces = super::walls::erase_wall(&w, Vec2::new(-4.5, -2.0), 0.5).expect("cut");
        let piece = pieces.iter().max_by(|p, q| p.path.len().cmp(&q.path.len())).unwrap();
        let after = gouache_buildings::brick_wall::wall_bricks(piece, &ground).unwrap();
        let far: Vec<_> = after.iter().filter(|b| b.center.x > -2.5).collect();
        assert!(far.len() > 50);
        for b in far {
            let same = before.iter().find(|o| o.key == b.key).expect("same brick");
            assert!((same.center - b.center).length() < 0.02, "{:?} vs {:?}", same.center, b.center);
        }
    }

    #[test]
    fn the_building_tool_places_and_its_gizmos_edit_with_undo() {
        let mut s = sculptor();
        s.set_tool(Tool::Building);
        s.building_sides = 4;
        s.building_place(Vec2::new(0.0, 0.0));
        assert_eq!(s.doc.buildings.len(), 1);
        assert_eq!(s.building_selected(), Some(0));
        assert!(s.doc.walls.is_empty(), "a building is not a wall");
        let tiles = |s: &Sculptor| {
            let hf = &s.hf;
            let w = s.doc.buildings[0].wall();
            let b = gouache_buildings::brick_wall::wall_bricks(&w, &|x, z| hf.sample(x, z)).expect("laid");
            b.iter().filter(|b| b.key.0 >= gouache_buildings::roof::TILE_KEY).count()
        };
        assert!(tiles(&s) > 200, "a roof");
        // Handles: one per side, height, level, roof, curvature, hip (a gable).
        let h = s.building_handles(0);
        assert_eq!(h.len(), 9);
        // The hip arrow tilts the gable ends back to a full hip (and is clamped there).
        s.building_drag_begin(0, BuildingHandle::Hip);
        s.building_drag_to(100.0);
        s.building_drag_end();
        assert_eq!(s.doc.buildings[0].roof.hip, 1.0);
        s.undo();
        assert_eq!(s.doc.buildings[0].roof.hip, 0.0);
        // The curvature arrow bends the slope out (convex) and back; the roof's height stays.
        let top0 = s.building_handles(0).into_iter().find(|h| h.0 == BuildingHandle::Roof).unwrap().1.y;
        s.building_drag_begin(0, BuildingHandle::Curve);
        s.building_drag_to(0.6);
        s.building_drag_end();
        assert!(s.doc.buildings[0].roof.curve > 0.3, "{}", s.doc.buildings[0].roof.curve);
        let top1 = s.building_handles(0).into_iter().find(|h| h.0 == BuildingHandle::Roof).unwrap().1.y;
        assert!((top1 - top0).abs() < 0.1);
        s.building_drag_begin(0, BuildingHandle::Curve);
        s.building_drag_to(-50.0);
        s.building_drag_end();
        assert_eq!(s.doc.buildings[0].roof.curve, gouache_world::ROOF_CURVE[0], "clamped");
        s.undo();
        s.undo();
        assert_eq!(s.doc.buildings[0].roof.curve, 0.0);
        // The roof arrow raises the roof by what it is dragged (the rise above the eaves).
        let apex = |s: &Sculptor| {
            let b = &s.doc.buildings[0];
            s.building_handles(0).into_iter().find(|h| h.0 == BuildingHandle::Roof).map(|h| h.1.y).unwrap()
                - s.building_levels(b).1
        };
        let rise0 = apex(&s);
        s.building_drag_begin(0, BuildingHandle::Roof);
        let v0 = s.building_drag_start().unwrap();
        s.building_drag_to(v0 + 1.5);
        s.building_drag_end();
        assert!((apex(&s) - rise0 - 1.5).abs() < 0.08, "{rise0} -> {}", apex(&s));
        s.undo();
        assert!((apex(&s) - rise0).abs() < 1e-3);
        // Push side 0 out, raise the walls, lift the building: three history entries.
        for (handle, v) in
            [(BuildingHandle::Side(0), 6.0), (BuildingHandle::Height, 4.5), (BuildingHandle::Level, 1.5)]
        {
            s.building_drag_begin(0, handle);
            s.building_drag_to(v);
            s.building_drag_end();
        }
        let b = s.doc.buildings[0].clone();
        assert_eq!((b.extent(0), b.height, b.elevation), (6.0, 4.5, 1.5));
        assert_eq!(b.extent(2), 4.0, "the opposite side stays");
        s.undo();
        s.undo();
        assert_eq!((s.doc.buildings[0].height, s.doc.buildings[0].elevation), (3.0, 0.0));
        s.redo();
        assert_eq!(s.doc.buildings[0].height, 4.5);
        // Picking from above lands inside the footprint; Delete removes it, undo brings it back.
        let g = s.hf.sample(0.0, 0.0);
        let o = glam::Vec3::new(0.5, g + 30.0, 0.5);
        assert_eq!(s.building_pick(o, glam::Vec3::NEG_Y, 60.0), Some(0));
        s.delete_selected_building();
        assert!(s.doc.buildings.is_empty());
        s.undo();
        assert_eq!(s.doc.buildings.len(), 1);
        // A round tower and a triangle.
        s.building_sides = 1;
        s.building_place(Vec2::new(20.0, 0.0));
        s.building_sides = 3;
        s.building_place(Vec2::new(-20.0, 0.0));
        assert!(s.doc.buildings[1].corners().len() >= 12);
        assert_eq!(s.doc.buildings[2].corners().len(), 3);
    }

    #[test]
    fn pressing_on_a_wall_drags_its_height_with_undo() {
        let mut s = sculptor();
        s.set_tool(Tool::Wall);
        draw_wall(&mut s, Vec2::new(-5.0, 0.0), Vec2::new(5.0, 0.0), false);
        let g = s.hf.sample(0.0, 0.0);
        let o = glam::Vec3::new(0.0, g + 0.8, 8.0);
        let d = (glam::Vec3::new(0.0, g + 0.6, 0.0) - o).normalize();
        let (i, q) = s.wall_pick(o, d, 20.0).expect("the ray meets the wall");
        assert_eq!(i, 0);
        assert!(q.y.abs() < 0.4 && !s.near_wall_end(i, q));
        // A ray over the wall misses it.
        let up = (glam::Vec3::new(0.0, g + 4.0, 0.0) - o).normalize();
        assert!(s.wall_pick(o, up, 20.0).is_none());
        let courses = |s: &Sculptor| {
            let hf = &s.hf;
            let b =
                gouache_buildings::brick_wall::wall_bricks(&s.doc.walls[0], &|x, z| hf.sample(x, z)).unwrap();
            b.iter().map(|b| b.key.0).max().unwrap()
        };
        let before = courses(&s);
        s.wall_lift_begin(i);
        s.wall_lift_to(2.6);
        assert!(s.wall_active());
        s.wall_end();
        assert!((s.doc.walls[0].height - 2.6).abs() < 1e-3);
        assert!(courses(&s) > before + 3, "more courses");
        s.undo();
        assert!((s.doc.walls[0].height - 1.4).abs() < 1e-3);
        assert_eq!(courses(&s), before);
        // Thickness: the arrow across the top (same drag mechanics), one undo step, grass re-derived.
        s.take_grass_rect();
        let n = s.wall_normal_at(0, Vec2::new(0.0, 0.0)).unwrap();
        assert!(n.x.abs() < 1e-3 && (n.y.abs() - 1.0).abs() < 1e-3, "{n:?}");
        s.wall_thick_begin(0);
        s.wall_lift_to(0.9);
        s.wall_end();
        assert!((s.doc.walls[0].thickness - 0.9).abs() < 1e-3);
        assert!((s.doc.walls[0].height - 1.4).abs() < 1e-3, "height untouched");
        assert!(s.take_grass_rect().is_some(), "grass follows the wider footprint");
        s.undo();
        assert!((s.doc.walls[0].thickness - 0.42).abs() < 1e-3);
        // Trees and rocks keep clear of the wall.
        assert!(s.wall_clearance(Vec2::new(0.0, 0.0)) < 0.0 && s.wall_clearance(Vec2::new(0.0, 3.0)) > 2.0);
        let n = s.doc.rocks.len();
        s.rock_place(Vec2::new(1.0, 0.05));
        assert_eq!(s.doc.rocks.len(), n, "no rock inside a wall");
        assert!(!s.tree_site_ok(1.0, 0.3, Species::Oak, 1.0, Some(0.1)));
    }

    #[test]
    fn a_path_drawn_across_a_wall_opens_it() {
        let mut s = sculptor();
        s.set_tool(Tool::Wall);
        draw_wall(&mut s, Vec2::new(-6.0, 0.0), Vec2::new(6.0, 0.0), false);
        let ring = |s: &Sculptor| {
            let hf = &s.hf;
            let b = gouache_buildings::brick_wall::wall_bricks_on(
                &s.doc.walls[0],
                &|x, z| hf.sample(x, z),
                &|x, z| hf.path_at(x, z),
            )
            .unwrap();
            b.iter().filter(|b| b.key.0 >= 900).count()
        };
        assert_eq!(ring(&s), 0);
        s.set_tool(Tool::Path);
        s.begin(Vec2::new(0.0, -4.0), false);
        for i in 1..=30 {
            s.drag(Vec2::new(0.0, -4.0 + 8.0 * i as f32 / 30.0), 1.0 / 60.0);
        }
        s.end();
        assert!(s.hf.path_at(0.0, 0.0) > 0.5, "the path is painted");
        assert!(ring(&s) >= 5, "the wall opens an arch");
        // Everything, arch stones included, has sprung in within two seconds.
        s.tick(2.0);
        s.take_walls();
        assert!(s.take_walls().is_none(), "nothing still moving after 2 s");
        // Select the wall and delete it; undo brings it back.
        s.select_wall(Some(0));
        s.delete_selected_wall();
        assert!(s.doc.walls.is_empty());
        s.undo();
        assert_eq!(s.doc.walls.len(), 1);
        // The path painted during the stroke already opened the wall (before the stroke ended): checked above via
        // the raster; the live re-lay is covered by `walls_touch`.
        assert!(s.walls_touch(DirtyRect { x0: 0, z0: 0, x1: s.hf.n - 1, z1: s.hf.n - 1 }));
    }

    #[test]
    #[ignore = "timing on scenes/g2_base.json; run with --ignored --nocapture"]
    fn timing_of_g2_base_walls() {
        let Ok(text) = std::fs::read_to_string("../../scenes/g2_base.json") else { return };
        let doc: SceneDoc = serde_json::from_str(&text).expect("scene");
        let hf = gouache_buildings::scene_build::terrain(&doc);
        let t = std::time::Instant::now();
        let mut s = Sculptor::new(doc, hf);
        let new = t.elapsed();
        let t = std::time::Instant::now();
        let first = s.take_walls().map(|w| w.count);
        let take0 = t.elapsed();
        let t = std::time::Instant::now();
        let still = s.take_walls().is_none();
        let take_still = t.elapsed();
        let t = std::time::Instant::now();
        s.walls_follow_terrain(false);
        let relay = t.elapsed();
        let t = std::time::Instant::now();
        let up = s.take_walls().map_or(0, |w| w.ranges.iter().map(|r| r.1.len()).sum::<usize>());
        let take1 = t.elapsed();
        s.wall_lift_begin(0);
        let h0 = s.doc.walls[0].height;
        let t = std::time::Instant::now();
        s.wall_lift_to(h0 - 0.5);
        let lift = t.elapsed();
        let t = std::time::Instant::now();
        let n = s.take_walls().map_or(0, |w| w.ranges.iter().map(|r| r.1.len()).sum::<usize>());
        let take2 = t.elapsed();
        s.tick(1.0 / 60.0);
        let t = std::time::Instant::now();
        s.take_walls();
        let take3 = t.elapsed();
        println!(
            "g2_base: new {new:?}, first take {take0:?} ({first:?} slots), still take {take_still:?} (none: {still}); \
             ground re-lay {relay:?} + take {take1:?} ({up} slots); height drag {lift:?} + take {take2:?} ({n} \
             slots), next frame take {take3:?}"
        );
    }

    #[test]
    #[ignore = "timing; run with --ignored --nocapture"]
    fn timing_of_a_height_drag_among_walls() {
        let mut s = sculptor();
        s.set_tool(Tool::Wall);
        for k in 0..8 {
            let z = -14.0 + 4.0 * k as f32;
            draw_wall(&mut s, Vec2::new(-15.0, z), Vec2::new(15.0, z + 1.0), false);
        }
        s.tick(3.0);
        s.take_walls();
        s.wall_lift_begin(3);
        let h0 = s.doc.walls[3].height;
        let (mut drag, mut take) = (0.0, 0.0);
        let n = 60;
        for i in 1..=n {
            let t = std::time::Instant::now();
            s.wall_lift_to(h0 + 1.5 * i as f32 / n as f32);
            drag += t.elapsed().as_secs_f64();
            s.tick(1.0 / 60.0);
            let t = std::time::Instant::now();
            let m = s.take_walls();
            take += t.elapsed().as_secs_f64();
            std::hint::black_box(m);
        }
        s.wall_end();
        println!(
            "height drag on 1 of 8 30 m walls, {n} frames: drag {:.2} ms/frame, take {:.2} ms/frame",
            drag * 1e3 / n as f64,
            take * 1e3 / n as f64
        );
    }

    #[test]
    fn walls_draw_continue_erase_and_undo() {
        let mut s = sculptor();
        s.set_tool(Tool::Wall);
        draw_wall(&mut s, Vec2::new(-6.0, 0.0), Vec2::new(2.0, 0.0), false);
        assert_eq!(s.doc.walls.len(), 1);
        let len = |w: &WallIntent| {
            w.path.windows(2).map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1])).sum::<f32>()
        };
        assert!((len(&s.doc.walls[0]) - 8.0).abs() < 0.3, "{}", len(&s.doc.walls[0]));
        // New bricks are moving; once settled everything is in the static mesh.
        assert!(s.wall_view.animating(), "bricks spring in");
        assert!(s.take_walls().is_some_and(|w| !w.ranges.is_empty() || w.full.is_some()));
        s.tick(3.0);
        let w = s.take_walls().expect("last frame of the animation");
        assert!(w.count > 0 && !s.wall_view.animating(), "the wall settles");
        assert!(s.take_walls().is_none(), "nothing to upload once still");
        // Starting at its end continues the same wall.
        draw_wall(&mut s, Vec2::new(2.2, 0.0), Vec2::new(6.0, 0.0), false);
        assert_eq!(s.doc.walls.len(), 1);
        assert!(len(&s.doc.walls[0]) > 11.5, "{}", len(&s.doc.walls[0]));
        // Shift-drag across the middle cuts it in two; the right piece keeps its place along the wall.
        s.radius = 2.0;
        draw_wall(&mut s, Vec2::new(0.0, -2.0), Vec2::new(0.0, 2.0), true);
        assert_eq!(s.doc.walls.len(), 2);
        assert!(s.doc.walls[1].s0 > 6.0, "{}", s.doc.walls[1].s0);
        // The grass under the walls re-derives.
        assert!(s.take_grass_rect().is_some());
        s.undo();
        assert_eq!(s.doc.walls.len(), 1);
        s.undo();
        assert!(len(&s.doc.walls[0]) < 8.5);
        s.undo();
        assert!(s.doc.walls.is_empty());
        s.redo();
        assert_eq!(s.doc.walls.len(), 1);
        // A click without a drag leaves no wall.
        draw_wall(&mut s, Vec2::new(10.0, 10.0), Vec2::new(10.1, 10.0), false);
        assert_eq!(s.doc.walls.len(), 1);
    }

    #[test]
    fn painting_water_over_water_does_not_dig_deeper() {
        let mut s = sculptor();
        s.set_tool(Tool::Water);
        s.radius = 3.0;
        let minh = |s: &Sculptor| s.hf.h.iter().copied().fold(f32::MAX, f32::min);
        let mut levels = Vec::new();
        let mut mins = Vec::new();
        // The same stream painted five times, shifted a little each pass (brushing over existing water).
        for k in 0..5 {
            let o = k as f32 * 0.8;
            s.begin(Vec2::new(-8.0, o), false);
            for i in 1..16 {
                s.drag(Vec2::new(-8.0 + i as f32, o + 0.3 * (i as f32 * 0.7).sin()), 0.016);
            }
            s.end();
            let b = s.hf.features.bodies.last().unwrap();
            levels.push(b.points.iter().map(|p| p[1]).fold(f32::MAX, f32::min));
            mins.push(minh(&s));
        }
        for k in 1..5 {
            assert!(levels[k] >= levels[0] - 0.05, "pass {k} sank the water: {levels:?}");
            assert!(mins[k] >= mins[0] - 0.35, "pass {k} dug deeper: {mins:?}");
        }
    }

    #[test]
    fn the_water_surface_is_built_off_the_frame_and_the_latest_edit_wins() {
        let mut s = sculptor();
        s.set_tool(Tool::Water);
        s.radius = 4.0;
        let wait = |s: &mut Sculptor| {
            for _ in 0..2000 {
                if let Some(m) = s.take_water() {
                    return m;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the water surface never landed");
        };
        s.begin(Vec2::new(0.0, 0.0), false);
        s.end();
        let first = wait(&mut s);
        assert!(!first.is_empty(), "a pond has a surface");
        // A second pond while nothing runs, then a third before the second lands: the last surface holds all three.
        s.begin(Vec2::new(10.0, 0.0), false);
        s.end();
        // The call that starts a rebuild returns at once, without a surface: the frame does not wait for it.
        assert!(s.take_water().is_none() && s.water_worker.is_some());
        s.begin(Vec2::new(-10.0, 0.0), false);
        s.end();
        let mut last = wait(&mut s);
        while s.water_worker.is_some() || s.water_pending {
            last = wait(&mut s);
        }
        assert_eq!(last.positions.len(), gouache_procgen::water_mesh(&s.hf).positions.len());
        assert!(s.take_water().is_none(), "nothing left to build");
    }

    #[test]
    fn a_water_stroke_uploads_its_plants_without_trees_or_buildings() {
        let mut s = sculptor();
        s.set_tool(Tool::Water);
        s.radius = 4.0;
        // A click: a still pond (lily pads + cattails).
        s.begin(Vec2::new(0.0, 0.0), false);
        s.end();
        let rb = loop {
            if let Some(rb) = s.poll_rebuild() {
                break rb;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let meshes = rb.meshes.expect("meshes are uploaded when there is water");
        assert!(meshes.len() >= 2, "terrain + water plants");
    }

    #[test]
    fn the_plants_tool_brushes_flowers_in_and_out_with_undo() {
        let mut s = sculptor();
        s.set_tool(Tool::Plants);
        s.plant_kind = PlantKind::Flowers;
        s.radius = 3.0;
        s.begin(Vec2::new(0.0, 0.0), false);
        s.end();
        assert!(s.hf.plants_at(0.0, 0.0)[0] > 0.0, "drag adds");
        let (.., bloom) = s.take_grass_rect().expect("the flowers upload live with the grass");
        assert!(bloom.iter().any(|&b| b > 128));
        s.begin(Vec2::new(0.0, 0.0), true);
        s.end();
        assert!(s.hf.plants_at(0.0, 0.0)[0] < 0.0, "Shift removes");
        let n = s.doc.terrain_edits.len();
        assert!(matches!(s.doc.terrain_edits[n - 1].brush, BrushKind::Plants { amount, .. } if amount < 0.0));
        s.undo();
        s.undo();
        assert_eq!(s.hf.plants_at(0.0, 0.0), [0.0; 3], "undo takes both strokes back");
    }

    #[test]
    fn tree_edit_select_move_resize_delete_and_undo() {
        let mut s = sculptor();
        s.set_tool(Tool::Tree);
        s.tree_mode = TreeMode::Place;
        s.tree_species = Some(Species::Oak);
        s.tree_begin(Vec2::new(2.0, 3.0));
        s.tree_end();
        assert_eq!(s.doc.trees.len(), 1);
        let planted = s.doc.trees[0];
        // Select by clicking under the crown, move by dragging inside the ring.
        s.tree_mode = TreeMode::Edit;
        s.edit_press(Vec2::new(2.5, 3.0));
        assert_eq!(s.selected, Some(0));
        s.edit_drag(Vec2::new(6.5, 3.0));
        s.edit_release();
        assert!((s.doc.trees[0].at[0] - 6.0).abs() < 1e-4, "moved: {:?}", s.doc.trees[0].at);
        // Resize by dragging the ring outward to twice its radius.
        let [x, z, r] = s.selected_ring().expect("ring");
        s.edit_press(Vec2::new(x + r, z));
        s.edit_drag(Vec2::new(x + 2.0 * r, z));
        s.edit_release();
        assert!((s.doc.trees[0].size - 2.0 * planted.size).abs() < 0.05, "size {}", s.doc.trees[0].size);
        // Panel edit (live, one undo step on release).
        if let Some(t) = &mut s.tree_panel {
            t.age = 0.5;
        }
        s.sync_panel(true);
        assert_eq!(s.doc.trees[0].age, 0.5);
        s.sync_panel(false);
        s.delete_selected();
        assert!(s.doc.trees.is_empty() && s.trees.is_empty());
        // Undo each step back to the planted tree, then redo all.
        s.undo();
        assert_eq!(s.doc.trees.len(), 1);
        s.undo();
        assert_eq!(s.doc.trees[0].age, planted.age);
        s.undo();
        s.undo();
        assert_eq!(s.doc.trees[0], planted, "back to the planted tree");
        for _ in 0..4 {
            s.redo();
        }
        assert!(s.doc.trees.is_empty(), "redo reapplies the deletion");
        assert_eq!(s.trees.len(), s.doc.trees.len());
    }

    #[test]
    fn rock_place_select_move_resize_delete_and_undo() {
        let mut s = sculptor();
        s.set_tool(Tool::Rock);
        s.rock_place(Vec2::new(2.0, 3.0));
        assert_eq!(s.doc.rocks.len(), 1);
        assert!(s.take_boulders().is_some_and(|m| !m.indices.is_empty()), "the rock is uploaded");
        let placed = s.doc.rocks[0];
        s.rock_mode = RockMode::Edit;
        s.rock_press(Vec2::new(2.2, 3.0));
        assert_eq!(s.rock_selected, Some(0));
        s.rock_drag_to(Vec2::new(6.2, 3.0));
        s.rock_release();
        assert!((s.doc.rocks[0].at[0] - 6.0).abs() < 1e-4, "moved: {:?}", s.doc.rocks[0].at);
        let [x, z, r] = s.rock_ring().expect("ring");
        s.rock_press(Vec2::new(x + r, z));
        s.rock_drag_to(Vec2::new(x + 2.0 * r, z));
        s.rock_release();
        assert!((s.doc.rocks[0].size - 2.0 * placed.size).abs() < 0.05, "size {}", s.doc.rocks[0].size);
        if let Some(r) = &mut s.rock_panel {
            r.yaw_deg = 45.0;
        }
        s.sync_rock_panel(false);
        assert_eq!(s.doc.rocks[0].yaw_deg, 45.0);
        s.rock_delete_selected();
        assert!(s.doc.rocks.is_empty());
        for _ in 0..4 {
            s.undo();
        }
        assert_eq!(s.doc.rocks, vec![placed], "back to the placed rock");
        s.undo();
        assert!(s.doc.rocks.is_empty());
        for _ in 0..5 {
            s.redo();
        }
        assert!(s.doc.rocks.is_empty(), "redo reapplies the deletion");
        assert_eq!(s.rock_shapes.len(), s.doc.rocks.len());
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
