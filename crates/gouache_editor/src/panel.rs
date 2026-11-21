//! Dev panel (egui, ADR-001): terrain brush selection and settings, undo/redo/save, frame time and shortcut help.
//! The player-facing icon bar (procedurally drawn icons, MASTER_SPEC §8) replaces this in G8/G9.

use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use winit::window::Window;

use crate::sculpt::{Sculptor, Tool, TreeMode};
use gouache_procgen::PaintMaterial;
use gouache_world::{DayClock, TimeOfDay, WindLook};

/// What the user asked for this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Undo the last stroke.
    Undo,
    /// Redo.
    Redo,
    /// Save the scene.
    Save,
    /// Set the render scale (percent of the window resolution, ADR-044).
    RenderScale(u32),
}

/// Numbers shown in the panel.
pub struct Stats {
    /// Internal render resolution / window resolution.
    pub render_scale: f32,
    /// Internal render size (px).
    pub render_size: (u32, u32),
    /// Smoothed frame time (ms).
    pub frame_ms: f32,
    /// Sculpt CPU time per frame (ms).
    pub sculpt_ms: f32,
    /// Accumulation state ("moving", "converging", "idle").
    pub state: &'static str,
    /// Scene file being edited.
    pub scene: String,
}

/// egui context + winit input state + wgpu renderer.
pub struct Panel {
    ctx: egui::Context,
    state: egui_winit::State,
    renderer: Renderer,
    paint: Option<(Vec<egui::ClippedPrimitive>, egui::TexturesDelta, f32)>,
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
        Self { ctx, state, renderer, paint: None }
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
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let input = self.state.take_egui_input(window);
        let out = self.ctx.run_pass(input, |ctx| {
            egui::Window::new("Terrain")
                .anchor(egui::Align2::LEFT_TOP, [12.0, 12.0])
                .resizable(false)
                .collapsible(true)
                .show(ctx, |ui| {
                    brush_ui(ui, sculptor, stats, &mut actions);
                    ui.separator();
                    time_ui(ui, time.0, time.1);
                    wind_ui(ui, wind);
                });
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

fn brush_ui(ui: &mut egui::Ui, s: &mut Sculptor, stats: &Stats, actions: &mut Vec<Action>) {
    ui.label("Brush (keys 1-9, 0, G)");
    for (i, tool) in Tool::ALL.iter().enumerate() {
        let selected = s.tool == *tool;
        let key = if i < 10 { ((i + 1) % 10).to_string() } else { "G".to_string() };
        if ui.selectable_label(selected, format!("{key}  {}", tool.label())).clicked() {
            s.set_tool(*tool);
        }
    }
    ui.small(s.tool.hint());
    ui.separator();
    ui.add(egui::Slider::new(&mut s.radius, 1.0..=40.0).logarithmic(true).text("Radius").suffix(" m"));
    ui.add(
        egui::Slider::new(&mut s.strength_scale, 0.25..=4.0).logarithmic(true).text("Strength").suffix("×"),
    );
    if matches!(s.tool, Tool::Flatten | Tool::Raise | Tool::Lower | Tool::Terrace | Tool::Ramp | Tool::Pond) {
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
    if s.tool == Tool::Pond {
        ui.add(egui::Slider::new(&mut s.pond_depth, 0.3..=5.0).text("Depth").suffix(" m"));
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
    let mut pct = (stats.render_scale * 100.0).round() as u32;
    let slider = egui::Slider::new(&mut pct, 25..=100).text("Render scale").suffix(" %");
    if ui.add(slider).changed() {
        actions.push(Action::RenderScale(pct));
    }
    ui.small(format!("rendering {}×{}, upscaled to the window", stats.render_size.0, stats.render_size.1));
    ui.collapsing("Controls", |ui| {
        ui.small("Left drag: sculpt · Shift: invert raise/lower");
        ui.small("Right drag or Alt+left: orbit · Middle drag: pan");
        ui.small("Wheel: zoom · Shift+wheel or [ ]: radius");
        ui.small("Cmd/Ctrl+Z undo · +Shift redo · Cmd/Ctrl+S save");
        ui.small("T: pause/resume the time of day");
    });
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
