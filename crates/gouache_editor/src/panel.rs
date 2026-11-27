//! Dev panel (egui, ADR-001): terrain brush selection and settings, undo/redo/save, frame time and shortcut help.
//! The player-facing icon bar (procedurally drawn icons, MASTER_SPEC §8) replaces this in G8/G9.

use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use winit::window::Window;

use crate::sculpt::{RockMode, Sculptor, Tool, TreeMode};
use crate::settings::{Preset, RenderPrefs, Upscale};
use gouache_procgen::{PaintMaterial, PlantKind};
use gouache_render::ViewMode;
use gouache_world::{DayClock, TimeOfDay, WindLook};

/// What the user asked for this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Start a new world (scene file name, without extension) next to the current scene.
    NewWorld(String),
    /// Open an existing scene file.
    OpenWorld(std::path::PathBuf),
    /// Undo the last stroke.
    Undo,
    /// Redo.
    Redo,
    /// Save the scene.
    Save,
    /// The render settings screen changed something (ADR-046).
    RenderChanged,
}

/// Numbers shown in the panel.
pub struct Stats {
    /// Internal render size (px).
    pub render_size: (u32, u32),
    /// Render scale in use (dynamic resolution moves it).
    pub scale_now: f32,
    /// Window size (px).
    pub window_size: (u32, u32),
    /// Smoothed frame time (ms).
    pub frame_ms: f32,
    /// Sculpt CPU time per frame (ms).
    pub sculpt_ms: f32,
    /// Accumulation state ("moving", "converging", "idle").
    pub state: &'static str,
    /// Scene file being edited.
    pub scene: String,
    /// Wall gizmos (G7: height, thickness): arrow ends in window pixels, and whether each is hot (hovered or
    /// dragged).
    pub gizmo: Vec<([f32; 2], [f32; 2], bool)>,
    /// Timber-frame ghost of the building the building tool would place (window-pixel segments; G8).
    pub ghost: Vec<([f32; 2], [f32; 2])>,
}

/// egui context + winit input state + wgpu renderer.
pub struct Panel {
    ctx: egui::Context,
    state: egui_winit::State,
    renderer: Renderer,
    paint: Option<(Vec<egui::ClippedPrimitive>, egui::TexturesDelta, f32)>,
    /// Name typed for a new world.
    new_name: String,
}

impl Panel {
    /// Create for a window presenting to `format`.
    pub fn new(window: &Window, device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let ctx = egui::Context::default();
        load_system_font(&ctx);
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        // The default options carry msaa_samples = 0, which draws nothing into a single-sampled swapchain.
        let renderer =
            Renderer::new(device, format, RendererOptions { msaa_samples: 1, ..RendererOptions::default() });
        Self { ctx, state, renderer, paint: None, new_name: String::new() }
    }

    /// Feed a window event; returns true when egui consumed it (e.g. a click on the panel).
    pub fn on_event(&mut self, window: &Window, event: &winit::event::WindowEvent) -> bool {
        self.state.on_window_event(window, event).consumed
    }

    /// Whether the pointer is over the panel (mouse presses there must not sculpt or orbit).
    pub fn pointer_over(&self) -> bool {
        self.ctx.is_pointer_over_egui() || self.ctx.egui_wants_pointer_input()
    }

    /// Whether egui is holding the pointer (a slider being dragged).
    pub fn pointer_busy(&self) -> bool {
        self.ctx.egui_is_using_pointer()
    }

    /// Build the panel for this frame; returns the requested actions. Paint data is kept for `paint`.
    pub fn run(
        &mut self,
        window: &Window,
        sculptor: &mut Sculptor,
        wind: &mut WindLook,
        time: (&mut TimeOfDay, &mut DayClock),
        stats: &Stats,
        mut render: RenderUi<'_>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let input = self.state.take_egui_input(window);
        let new_name = &mut self.new_name;
        let out = self.ctx.run_pass(input, |ctx| {
            egui::Window::new("Terrain")
                .anchor(egui::Align2::LEFT_TOP, [12.0, 12.0])
                .resizable(false)
                .collapsible(true)
                .show(ctx, |ui| {
                    world_ui(ui, stats, new_name, &mut actions);
                    ui.separator();
                    brush_ui(ui, sculptor, stats, &mut actions);
                    ui.separator();
                    time_ui(ui, time.0, time.1);
                    wind_ui(ui, wind);
                });
            render_ui(ctx, &mut render, stats, &mut actions);
            draw_ghost(ctx, &stats.ghost);
            for &(a, b, hot) in &stats.gizmo {
                draw_height_gizmo(ctx, a, b, hot);
            }
        });
        self.state.handle_platform_output(window, out.platform_output);
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        // Texture uploads from a frame that was never painted (e.g. the swapchain was outdated) must not be lost:
        // egui sends the font atlas only once.
        let mut delta = out.textures_delta;
        if let Some((_, mut old, _)) = self.paint.take() {
            old.append(delta);
            delta = old;
        }
        self.paint = Some((prims, delta, out.pixels_per_point));
        actions
    }

    /// Draw the panel over `view` (after the scene blit).
    pub fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: [u32; 2],
    ) {
        let Some((prims, delta, ppp)) = self.paint.take() else { return };
        for (id, deltas) in &delta.set {
            for d in deltas {
                self.renderer.update_texture(device, queue, *id, d);
            }
        }
        let screen = ScreenDescriptor { size_in_pixels: size, pixels_per_point: ppp };
        self.renderer.update_buffers(device, queue, enc, &prims, &screen);
        {
            let mut p = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.renderer.render(&mut p, &prims, &screen);
        }
        for id in &delta.free {
            self.renderer.free_texture(id);
        }
    }
}

/// The building tool's ghost: timber beams (warm brown, with a soft dark edge) of the building a click places.
fn draw_ghost(ctx: &egui::Context, segs: &[([f32; 2], [f32; 2])]) {
    if segs.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let painter =
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("building_ghost")));
    let p = |v: [f32; 2]| egui::pos2(v[0] / ppp, v[1] / ppp);
    for &(a, b) in segs {
        painter.line_segment([p(a), p(b)], egui::Stroke::new(5.0, egui::Color32::from_black_alpha(60)));
    }
    for &(a, b) in segs {
        painter.line_segment([p(a), p(b)], egui::Stroke::new(3.0, egui::Color32::from_rgb(196, 150, 98)));
    }
}

/// The wall height gizmo: a white double-headed arrow standing on the wall top (in-world gizmo, ref 02 UX),
/// warmer while hovered or dragged.
fn draw_height_gizmo(ctx: &egui::Context, a: [f32; 2], b: [f32; 2], hot: bool) {
    let ppp = ctx.pixels_per_point();
    let (a, b) = (egui::pos2(a[0] / ppp, a[1] / ppp), egui::pos2(b[0] / ppp, b[1] / ppp));
    let painter =
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("wall_gizmo")));
    let col =
        if hot { egui::Color32::from_rgb(255, 236, 180) } else { egui::Color32::from_rgb(250, 250, 245) };
    let shadow = egui::Color32::from_black_alpha(70);
    let dir = (b - a).normalized();
    let side = egui::vec2(-dir.y, dir.x);
    let head = 11.0;
    let arrow = |p: egui::Pos2, d: egui::Vec2, c: egui::Color32, off: egui::Vec2| {
        let tip = p + d * head + off;
        let base = p + off;
        painter.add(egui::Shape::convex_polygon(
            vec![tip, base + side * head * 0.8, base - side * head * 0.8],
            c,
            egui::Stroke::NONE,
        ));
    };
    for (c, off) in [(shadow, egui::vec2(1.5, 2.0)), (col, egui::Vec2::ZERO)] {
        painter.line_segment([a + off, b + off], egui::Stroke::new(5.0, c));
        arrow(b, dir, c, off);
        arrow(a, -dir, c, off);
        painter.circle_filled(a + (b - a) * 0.5 + off, 5.0, c);
    }
}

/// World menu: start a new world or open an existing scene from the current scene's folder.
fn world_ui(ui: &mut egui::Ui, stats: &Stats, new_name: &mut String, actions: &mut Vec<Action>) {
    let current = std::path::Path::new(&stats.scene);
    let dir = current.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    ui.horizontal(|ui| {
        ui.label("World");
        egui::ComboBox::from_id_salt("open_world")
            .selected_text(current.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned()))
            .show_ui(ui, |ui| {
                let mut scenes: Vec<_> = std::fs::read_dir(dir)
                    .map(|rd| {
                        rd.filter_map(|e| e.ok().map(|e| e.path()))
                            .filter(|p| p.extension().is_some_and(|x| x == "json"))
                            .collect()
                    })
                    .unwrap_or_default();
                scenes.sort();
                for p in scenes {
                    let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let selected = p.file_name() == current.file_name();
                    if ui.selectable_label(selected, name).clicked() && !selected {
                        actions.push(Action::OpenWorld(p));
                    }
                }
            });
    });
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(new_name).hint_text("new world name").desired_width(140.0));
        let name = new_name.trim();
        let valid = !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && !dir.join(format!("{name}.json")).exists();
        if ui.add_enabled(valid, egui::Button::new("New")).clicked() {
            actions.push(Action::NewWorld(name.to_string()));
            new_name.clear();
        }
    });
    ui.small("Switching worlds does not save the current one (Cmd/Ctrl+S).");
}

fn brush_ui(ui: &mut egui::Ui, s: &mut Sculptor, stats: &Stats, actions: &mut Vec<Action>) {
    ui.label("Brush (keys 1-9, 0, G, B, P, K, H, V, U)");
    for tool in Tool::ALL.iter() {
        let selected = s.tool == *tool;
        if ui.selectable_label(selected, format!("{}  {}", tool.key(), tool.label())).clicked() {
            s.set_tool(*tool);
        }
    }
    ui.small(s.tool.hint());
    ui.separator();
    ui.add(egui::Slider::new(&mut s.radius, 1.0..=40.0).logarithmic(true).text("Radius").suffix(" m"));
    ui.add(
        egui::Slider::new(&mut s.strength_scale, 0.25..=4.0).logarithmic(true).text("Strength").suffix("×"),
    );
    if matches!(s.tool, Tool::Flatten | Tool::Raise | Tool::Lower | Tool::Terrace | Tool::Ramp | Tool::Water)
    {
        ui.add(egui::Slider::new(&mut s.hardness, 0.0..=0.9).text("Plateau core"));
    }
    if s.tool == Tool::Terrace {
        ui.add(egui::Slider::new(&mut s.terrace_step, 0.3..=4.0).text("Step height").suffix(" m"));
    }
    if s.tool == Tool::Paint {
        ui.horizontal(|ui| {
            for (m, name) in [
                (PaintMaterial::Dirt, "Dirt"),
                (PaintMaterial::Sand, "Sand"),
                (PaintMaterial::Mud, "Mud"),
                (PaintMaterial::Grass, "Grass (erase)"),
            ] {
                ui.radio_value(&mut s.paint_material, m, name);
            }
        });
    }
    if s.tool == Tool::Select {
        if s.selected.is_some() {
            tree_edit_ui(ui, s);
        } else if s.rock_selected.is_some() {
            rock_edit_ui(ui, s);
        } else if s.wall_selected().is_some() {
            ui.small("Wall selected: drag the upright arrow for the height, the arrow across the top for the thickness; Delete removes it.");
        } else {
            ui.small("Nothing selected.");
        }
    }
    if s.tool == Tool::Building {
        ui.add(egui::Slider::new(&mut s.building_sides, 1..=8).text("Sides"));
        ui.small(match s.building_sides {
            1 => "1: a round tower",
            2 => "2 is read as 3: a triangle",
            3 => "3: a triangular house",
            4 => "4: a rectangular house",
            _ => "a polygonal tower",
        });
        ui.add(egui::Slider::new(&mut s.building_yaw, -180.0..=180.0).text("Turn").suffix("°"));
        ui.small(format!("{} buildings · Delete removes the selected one", s.doc.buildings.len()));
    }
    if s.tool == Tool::Path {
        ui.add(egui::Slider::new(&mut s.path_width, 0.8..=4.0).text("Path width").suffix(" m"));
    }
    if s.tool == Tool::Wall {
        ui.small("Hover a wall: drag the upright arrow (or the wall itself) for its height, the arrow across its top for its thickness.");
        ui.add(egui::Slider::new(&mut s.wall_height, 0.6..=4.0).text("New wall height").suffix(" m"));
        ui.add(egui::Slider::new(&mut s.wall_thickness, 0.25..=1.2).text("New wall thickness").suffix(" m"));
        ui.small("Radius sets the eraser (Shift-drag).");
    }
    if s.tool == Tool::Plants {
        ui.horizontal(|ui| {
            for (k, name) in [
                (PlantKind::Flowers, "Flowers"),
                (PlantKind::Cattails, "Cattails"),
                (PlantKind::LilyPads, "Lily pads"),
            ] {
                ui.radio_value(&mut s.plant_kind, k, name);
            }
        });
        ui.small("Drag to add, Shift-drag to remove.");
    }
    if s.tool == Tool::Grass {
        // Lengths shown at the engine's default blade length (scenes may override it in Look.grass).
        let [lo, hi] = gouache_world::GrassLook::default().height;
        ui.add(
            egui::Slider::new(&mut s.grass_height, 0.0..=gouache_procgen::GRASS_HEIGHT_MAX)
                .text("Height")
                .suffix("×"),
        );
        ui.small(format!(
            "≈ {:.0}-{:.0} cm blades",
            lo * s.grass_height * 100.0,
            hi * s.grass_height * 100.0
        ));
        ui.add(egui::Slider::new(&mut s.grass_density, 0.0..=1.0).text("Density"));
        ui.horizontal_wrapped(|ui| {
            for (name, h, d) in [
                ("Mow", 0.25, 1.0),
                ("Default", 1.0, 1.0),
                ("Tall meadow", 2.0, 1.0),
                ("Sparse", 0.8, 0.35),
                ("Bare", 1.0, 0.0),
            ] {
                if ui.button(name).clicked() {
                    s.grass_height = h;
                    s.grass_density = d;
                }
            }
        });
    }
    if s.tool == Tool::Tree {
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.tree_mode, TreeMode::Brush, "Brush (grove)");
            ui.radio_value(&mut s.tree_mode, TreeMode::Place, "Place one");
            ui.radio_value(&mut s.tree_mode, TreeMode::Hedge, "Hedge");
            ui.radio_value(&mut s.tree_mode, TreeMode::Edit, "Edit");
        });
        egui::ComboBox::from_label("Species")
            .selected_text(s.tree_species.map_or("Mixed (by the ground)", |sp| sp.label()))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.tree_species, None, "Mixed (by the ground)");
                for sp in gouache_procgen::Species::ALL {
                    ui.selectable_value(&mut s.tree_species, Some(sp), sp.label());
                }
            });
        ui.add(egui::Slider::new(&mut s.tree_size, 0.4..=2.0).text("Size").suffix("×"));
        if s.tree_mode == TreeMode::Brush {
            ui.add(egui::Slider::new(&mut s.tree_spacing, 2.0..=15.0).text("Spacing").suffix(" m"));
        }
        if s.tree_mode == TreeMode::Edit {
            tree_edit_ui(ui, s);
        }
        ui.small(format!("{} trees · undo removes the last stroke's trees", s.trees.len()));
    }
    if s.tool == Tool::Rock {
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.rock_mode, RockMode::Place, "Place");
            ui.radio_value(&mut s.rock_mode, RockMode::Edit, "Edit");
        });
        if s.rock_mode == RockMode::Place {
            ui.add(
                egui::Slider::new(&mut s.rock_size, 0.5..=12.0).logarithmic(true).text("Size").suffix(" m"),
            );
            ui.add(egui::Slider::new(&mut s.rock_height, 0.25..=1.2).text("Height").suffix("× size"));
        } else {
            rock_edit_ui(ui, s);
        }
        ui.small(format!("{} rocks", s.doc.rocks.len()));
    }
    if s.tool == Tool::Water {
        ui.add(egui::Slider::new(&mut s.water_depth, 0.2..=3.0).text("Depth").suffix(" m"));
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.add_enabled(s.can_undo(), egui::Button::new("Undo")).clicked() {
            actions.push(Action::Undo);
        }
        if ui.add_enabled(s.can_redo(), egui::Button::new("Redo")).clicked() {
            actions.push(Action::Redo);
        }
        if ui.button("Save").clicked() {
            actions.push(Action::Save);
        }
    });
    ui.small(format!("{} strokes · {}", s.stroke_count(), stats.scene));
    ui.small(format!("{:.1} ms/frame ({}) · sculpt {:.2} ms", stats.frame_ms, stats.state, stats.sculpt_ms));
    ui.small(format!(
        "rendering {}×{} of {}×{}",
        stats.render_size.0, stats.render_size.1, stats.window_size.0, stats.window_size.1
    ));
    ui.collapsing("Controls", |ui| {
        ui.small("Left drag: sculpt · Shift: invert raise/lower");
        ui.small("Right drag or Alt+left: orbit · Middle drag: pan");
        ui.small("Wheel: zoom · Shift+wheel or [ ]: radius");
        ui.small("Cmd/Ctrl+Z undo · +Shift redo · Cmd/Ctrl+S save");
        ui.small("T: pause/resume the time of day");
        ui.small("F2: render settings");
    });
}

/// What the render settings screen edits: the saved prefs plus session-only debug state.
pub struct RenderUi<'a> {
    /// Saved settings (presets, scale, quality).
    pub prefs: &'a mut RenderPrefs,
    /// Whether the window is shown (F2).
    pub open: &'a mut bool,
    /// Debug view.
    pub view: &'a mut ViewMode,
    /// Per-pass GPU timings on.
    pub profiling: &'a mut bool,
    /// Last per-pass GPU timings (ms).
    pub timings: &'a [(&'static str, f64)],
    /// GPU frame time (ms) while profiling.
    pub gpu_frame_ms: Option<f64>,
}

/// Render settings screen (ADR-046): presets and every speed/quality trade-off, with what each costs or buys.
fn render_ui(ctx: &egui::Context, r: &mut RenderUi<'_>, stats: &Stats, actions: &mut Vec<Action>) {
    let before = (r.prefs.clone(), *r.view, *r.profiling);
    let (prefs, open, view, profiling) = (&mut *r.prefs, &mut *r.open, &mut *r.view, &mut *r.profiling);
    let timings = r.timings;
    let gpu_ms = r.gpu_frame_ms;
    let mut shown = *open;
    egui::Window::new("Render settings")
        .open(&mut shown)
        .anchor(egui::Align2::RIGHT_TOP, [-12.0, 12.0])
        .resizable(false)
        .default_width(330.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(ctx.content_rect().height() - 80.0).show(ui, |ui| {
                settings_body(ui, prefs, view, profiling, timings, gpu_ms, stats);
            });
        });
    *open = shown;
    if (prefs.clone(), *view, *profiling) != before {
        actions.push(Action::RenderChanged);
    }
}

fn settings_body(
    ui: &mut egui::Ui,
    p: &mut RenderPrefs,
    view: &mut ViewMode,
    profiling: &mut bool,
    timings: &[(&'static str, f64)],
    gpu_ms: Option<f64>,
    stats: &Stats,
) {
    let fps = 1000.0 / stats.frame_ms.max(0.1);
    ui.label(format!(
        "Frame {:.1} ms · {fps:.0} fps · rendering {}×{} of {}×{}",
        stats.frame_ms, stats.render_size.0, stats.render_size.1, stats.window_size.0, stats.window_size.1
    ))
    .on_hover_text(
        "Wall time per frame, including waiting for the display: a macOS window hands out a new frame buffer \
         only at the display refresh (120 Hz on ProMotion), with or without VSync. GPU time is below.",
    );
    match gpu_ms {
        Some(g) if g > 0.0 => {
            ui.label(format!("GPU {g:.1} ms per frame (at the current GPU clock)")).on_hover_text(
                "When frames wait for the display, macOS lowers the GPU clock until the work just fits the refresh \
                 interval, so this rises toward 8.3 ms at 120 Hz. Full-speed cost: `gouache_cli bench`.",
            );
        }
        _ => {
            ui.weak("GPU time: turn on Debug ▸ GPU pass timings");
        }
    }
    ui.separator();
    let current = p.preset();
    ui.horizontal_wrapped(|ui| {
        ui.label("Preset");
        for preset in Preset::ALL {
            if ui
                .selectable_label(current == Some(preset), preset.label())
                .on_hover_text(preset.hint())
                .clicked()
            {
                *p = preset.prefs();
            }
        }
        if current.is_none() {
            ui.weak("Custom");
        }
    });
    if let Some(c) = current {
        ui.small(c.hint());
    }
    let q = &mut p.quality;

    egui::CollapsingHeader::new("Resolution").default_open(true).show(ui, |ui| {
        let dynamic = p.dynamic && p.upscale == Upscale::Temporal;
        let mut pct = (p.render_scale * 100.0).round() as u32;
        let label = if dynamic { "Max scale" } else { "Render scale" };
        if ui
            .add(egui::Slider::new(&mut pct, 25..=100).text(label).suffix(" %"))
            .on_hover_text(
                "Internal resolution as a share of the window. Cost scales with the pixel count \
                (50 % = a quarter of the pixels); below 100 % every pixel of noise or aliasing is magnified.",
            )
            .changed()
        {
            p.render_scale = pct as f32 / 100.0;
        }
        ui.horizontal(|ui| {
            ui.label("Upscale");
            ui.radio_value(&mut p.upscale, Upscale::Temporal, "Temporal").on_hover_text(
                "TAAU: anti-aliasing accumulates the jittered samples at the window resolution, so 50 % rendering \
                 keeps near-native detail (slightly softer in fast motion). Post passes run at window size (~1 ms).",
            );
            ui.radio_value(&mut p.upscale, Upscale::CatmullRom, "Sharp")
                .on_hover_text("Catmull-Rom: crisp edges, but also sharpens grain.");
            ui.radio_value(&mut p.upscale, Upscale::Bilinear, "Soft")
                .on_hover_text("Bilinear: softer image, hides grain at reduced scales.");
        });
        ui.add_enabled_ui(p.upscale == Upscale::Temporal, |ui| {
            ui.checkbox(&mut p.dynamic, "Dynamic resolution").on_hover_text(
                "Moves the render scale between the min and max to hold the target frame rate (judged on what the \
                 display shows: macOS presents on refresh ticks, so a frame just over 8.3 ms shows at 60 fps). \
                 Temporal upscaling only: the window-size history survives scale changes.",
            );
            if p.dynamic {
                ui.horizontal(|ui| {
                    ui.label("Target");
                    ui.radio_value(&mut p.target_fps, 120, "120 fps");
                    ui.radio_value(&mut p.target_fps, 60, "60 fps");
                });
                let mut lo = (p.min_scale * 100.0).round() as u32;
                if ui.add(egui::Slider::new(&mut lo, 25..=100).text("Min scale").suffix(" %")).changed() {
                    p.min_scale = lo as f32 / 100.0;
                }
                ui.small(format!("now {:.0} %", stats.scale_now * 100.0));
            }
        });
        ui.checkbox(&mut p.vsync, "VSync")
            .on_hover_text("Wait for the display refresh. Off shows the real frame time (may tear).");
    });

    egui::CollapsingHeader::new("Sun shadows").default_open(true).show(ui, |ui| {
        ui.checkbox(&mut q.shadow_denoise, "Denoise while moving").on_hover_text(
            "3×3 depth/normal-aware blur of the soft-shadow mask on live frames. Off: the PCSS noise pattern shows \
             as a screen-door grain. ~0.5 ms at 1080p.",
        );
        ui.add(egui::Slider::new(&mut q.pcss_blocker_taps, 1..=32).text("Blocker taps"))
            .on_hover_text("Samples finding what casts the shadow (penumbra size). More = less noise, slower.");
        ui.add(egui::Slider::new(&mut q.pcss_filter_taps, 1..=32).text("Filter taps"))
            .on_hover_text("Samples averaging the soft edge. More = smoother shadow edges, slower.");
        ui.checkbox(&mut q.pcss_mips, "Footprint-sized shadow reads").on_hover_text(
            "Wide soft shadows read a coarser min-depth map that stays in cache: ~4× cheaper sun shadows in close \
             views (close view: lighting 7.9 → 2.3 ms at 2088×1296). Off = always the full-resolution maps.",
        );
        ui.checkbox(&mut q.shadow_cache, "Cache static casters").on_hover_text(
            "Terrain, rocks and trunks render into the shadow map only when they or the sun change. Same image; \
             saves ~2 ms in heavy scenes, costs ~0.3 ms per cascade in light ones.",
        );
    });

    egui::CollapsingHeader::new("Ambient occlusion & indirect light").default_open(true).show(ui, |ui| {
        ui.add(egui::Slider::new(&mut q.gi_budget_mp, 0.0..=2.0).text("AO/GI pixel budget").suffix(" MP"))
            .on_hover_text(
                "AO and GI run at half the render resolution, or lower so they stay within this many megapixels \
                 (large windows, high scales). Lower = faster, softer contact shade and bounce light. 0 = always half.",
            );
        ui.checkbox(&mut q.ao_denoise, "Denoise AO while moving").on_hover_text(
            "5×5 depth/normal-aware blur of the ambient occlusion on live frames. Off: crawling grain in shaded \
             grass and ground while the wind moves the blades.",
        );
        ui.add(egui::Slider::new(&mut q.gtao_slices_moving, 1..=4).text("AO directions while moving"))
            .on_hover_text(
                "GTAO slice directions on live frames (still frames use 3). Fewer = noisier contact shade.",
            );
        ui.add(egui::Slider::new(&mut q.gtao_steps, 2..=16).text("AO steps"))
            .on_hover_text("Horizon samples per direction. More = smoother, slower.");
        ui.checkbox(&mut q.ssgi_checkerboard, "Half GI rays while moving").on_hover_text(
            "Screen-space GI traces a checkerboard (alternating) on live frames. ~0.5 ms saved; bounce light \
             converges a little slower.",
        );
    });

    egui::CollapsingHeader::new("Anti-aliasing (TAA)").default_open(true).show(ui, |ui| {
        ui.add(egui::Slider::new(&mut q.taa_blend, 0.02..=0.5).logarithmic(true).text("New-frame weight"))
            .on_hover_text(
                "Share of each new frame in the history while moving. Lower = calmer image and less \
                grain, but trails behind moving grass.",
            );
        ui.add(egui::Slider::new(&mut q.taa_clamp, 0.5..=4.0).text("History clamp (σ)")).on_hover_text(
            "How far the history may differ from the current frame. Higher = less flicker and \
                grain, more ghosting.",
        );
        ui.checkbox(&mut q.motion_vectors, "Foliage motion vectors").on_hover_text(
            "Swaying grass and flowers tell TAA and GI where they were last frame. Off: every moving blade drops \
             its history and shows its raw noise (crawling grain in wind, even with a still camera).",
        );
        ui.checkbox(&mut q.taa_unjitter, "Jitter compensation").on_hover_text(
            "Reproject the history without the sub-pixel jitter. Off = the old behaviour: the image wanders \
             by up to half a pixel (visible shaking at reduced scales).",
        );
    });

    egui::CollapsingHeader::new("Grass").default_open(true).show(ui, |ui| {
        ui.add(
            egui::Slider::new(&mut q.grass_spacing_px, 0.0..=12.0).text("Thin far grass below").suffix(" px"),
        )
        .on_hover_text(
            "Far blades thin out (and widen) once neighbours come closer than this on screen. \
                0 = never thin (most blades, slowest).",
        );
        ui.add(egui::Slider::new(&mut q.grass_shadow_share, 0.05..=1.0).text("Min shadow casters"))
            .on_hover_text(
                "Plants small on screen cast shadows with this share at least (widened to keep the \
                shadowed area). 1 = every plant casts.",
            );
        ui.add(
            egui::Slider::new(&mut q.wind_line_min_px, 0.0..=4.0).text("Wind line min width").suffix(" px"),
        )
        .on_hover_text(
            "Thin wind lines are drawn this wide with lower opacity (no broken dashes). 0 = old \
                1.3 px strokes.",
        );
    });

    egui::CollapsingHeader::new("Debug").default_open(false).show(ui, |ui| {
        egui::ComboBox::from_label("View").selected_text(view.label()).show_ui(ui, |ui| {
            for m in ViewMode::ALL {
                ui.selectable_value(view, m, m.label());
            }
        });
        ui.checkbox(profiling, "GPU pass timings").on_hover_text(
            "Per-pass GPU time (reading it stalls the GPU a little, and foliage draws in extra passes).",
        );
        if *profiling {
            let total: f64 = timings.iter().map(|(_, ms)| ms).sum();
            egui::Grid::new("gpu_timings").striped(true).show(ui, |ui| {
                for (name, ms) in timings.iter().filter(|(_, ms)| *ms > 0.005) {
                    ui.label(*name);
                    ui.label(format!("{ms:.2} ms"));
                    ui.end_row();
                }
                ui.strong("sum (passes overlap)");
                ui.strong(format!("{total:.2} ms"));
                ui.end_row();
            });
        }
    });
    ui.separator();
    ui.small("Saved automatically to ~/.config/gouache/editor_render.json.");
}

/// Presets on the keyframe axis (sunrise 0.25, sunset 0.75), so each lands on the same light in any season.
const TIME_PRESETS: [(&str, f32); 6] =
    [("Dawn", 0.255), ("Morning", 0.31), ("Noon", 0.5), ("Golden", 0.70), ("Dusk", 0.78), ("Night", 0.95)];

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Time of day (ADR-020): the clock, presets and where/when the glade is. Saved with the scene (Cmd/Ctrl+S).
fn time_ui(ui: &mut egui::Ui, time: &mut TimeOfDay, clock: &mut DayClock) {
    ui.horizontal(|ui| {
        ui.label(format!("Time of day  {}", time.clock_label()));
        let label = if clock.running { "Pause (T)" } else { "Play (T)" };
        if ui.button(label).clicked() {
            clock.running = !clock.running;
        }
    });
    let mut hours = clock.target * 24.0;
    if ui.add(egui::Slider::new(&mut hours, 0.0..=24.0).text("Hour").fixed_decimals(1)).changed() {
        clock.set(hours / 24.0);
    }
    ui.horizontal_wrapped(|ui| {
        for (name, key) in TIME_PRESETS {
            if ui.small_button(name).clicked() {
                clock.set(time.tod_at_key_time(key));
            }
        }
    });
    ui.collapsing("Day settings", |ui| {
        let mut minutes = clock.seconds_per_day / 60.0;
        if ui
            .add(
                egui::Slider::new(&mut minutes, 1.0..=60.0)
                    .logarithmic(true)
                    .text("Day length")
                    .suffix(" min"),
            )
            .changed()
        {
            clock.seconds_per_day = minutes * 60.0;
        }
        let month = MONTHS[((f32::from(time.day_of_year) - 1.0) / 30.44).clamp(0.0, 11.0) as usize];
        ui.add(egui::Slider::new(&mut time.day_of_year, 1..=365).text(format!("Season ({month})")));
        ui.add(egui::Slider::new(&mut time.latitude_deg, -60.0..=70.0).text("Latitude").suffix("°"));
        ui.add(egui::Slider::new(&mut time.north_offset_deg, 0.0..=360.0).text("Sun compass").suffix("°"));
        ui.add(egui::Slider::new(&mut time.moon_intensity, 0.0..=1.0).text("Moonlight"));
    });
}

/// The selected tree's settings (ADR-041): applied live, one undo step per slider drag.
fn tree_edit_ui(ui: &mut egui::Ui, s: &mut Sculptor) {
    let mut delete = false;
    match &mut s.tree_panel {
        None => {
            ui.small(
                "Click a tree to select it · drag inside its ring to move it · drag the ring to resize it",
            );
        }
        Some(t) => {
            egui::ComboBox::from_label("Tree species").selected_text(t.species.label()).show_ui(ui, |ui| {
                for sp in gouache_procgen::Species::ALL {
                    ui.selectable_value(&mut t.species, sp, sp.label());
                }
            });
            ui.add(egui::Slider::new(&mut t.size, 0.2..=3.0).text("Tree size").suffix("×"));
            ui.add(egui::Slider::new(&mut t.age, 0.05..=1.0).text("Age"));
            ui.add(egui::Slider::new(&mut t.lean_deg, 0.0..=25.0).text("Lean").suffix("°"));
            ui.add(egui::Slider::new(&mut t.health, 0.0..=1.0).text("Health"));
            ui.horizontal(|ui| {
                if ui.button("New shape").clicked() {
                    t.seed = gouache_math::hash_u32(t.seed ^ 0x0005_eed1);
                }
                delete = ui.button("Delete (Del)").clicked();
            });
        }
    }
    if delete {
        s.delete_selected();
    }
}

/// The selected rock's settings (ADR-089): applied live, one undo step per slider drag.
fn rock_edit_ui(ui: &mut egui::Ui, s: &mut Sculptor) {
    let mut delete = false;
    match &mut s.rock_panel {
        None => {
            ui.small(
                "Click a rock to select it · drag inside its ring to move it · drag the ring to resize it",
            );
        }
        Some(r) => {
            ui.add(
                egui::Slider::new(&mut r.size, 0.3..=30.0).logarithmic(true).text("Rock size").suffix(" m"),
            );
            ui.add(egui::Slider::new(&mut r.height, 0.15..=2.0).text("Rock height").suffix("× size"));
            ui.add(egui::Slider::new(&mut r.yaw_deg, 0.0..=360.0).text("Turn").suffix("°"));
            ui.horizontal(|ui| {
                if ui.button("New shape").clicked() {
                    r.seed = gouache_math::hash_u32(r.seed ^ 0x0005_eed1);
                }
                delete = ui.button("Delete (Del)").clicked();
            });
        }
    }
    if delete {
        s.rock_delete_selected();
    }
}

/// World wind (ADR-018, ADR-021): live, saved with the scene (Cmd/Ctrl+S).
fn wind_ui(ui: &mut egui::Ui, w: &mut WindLook) {
    ui.collapsing("Wind", |ui| {
        ui.add(egui::Slider::new(&mut w.strength, 0.0..=1.5).text("Strength"));
        ui.add(egui::Slider::new(&mut w.dir_deg, 0.0..=360.0).text("Direction").suffix("°"));
        ui.add(egui::Slider::new(&mut w.wander, 0.0..=90.0).text("Wander").suffix("°"));
        ui.add(egui::Slider::new(&mut w.gust, 0.0..=1.0).text("Waves"));
        ui.add(egui::Slider::new(&mut w.gust_speed, 0.5..=12.0).text("Wave speed").suffix(" m/s"));
        ui.add(egui::Slider::new(&mut w.gust_size, 3.0..=40.0).text("Wavelength").suffix(" m"));
        ui.add(egui::Slider::new(&mut w.flutter, 0.0..=1.0).text("Rustle"));
        ui.add(egui::Slider::new(&mut w.lines, 0.0..=1.0).text("Wind lines"));
        if ui.button("Calm").clicked() {
            w.strength = 0.0;
        }
    });
}

/// The dev panel uses a font already installed on the machine (loaded at runtime, never bundled or shipped), so
/// the repo carries no font assets or font licences. Without one, text renders as boxes.
fn load_system_font(ctx: &egui::Context) {
    const CANDIDATES: [&str; 8] = [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Supplemental/Verdana.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
    ];
    let Some(bytes) = CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        eprintln!("panel: no system font found; text will not render");
        return;
    };
    let mut fonts = egui::FontDefinitions::empty();
    fonts.font_data.insert("system".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.insert(family, vec!["system".to_owned()]);
    }
    ctx.set_fonts(fonts);
}
