//! Gouache editor: a winit window presenting the Gouache renderer (ADR-001), a `bevy_ecs` world + schedule for the
//! orbit camera, and live terrain sculpting (G2).
//!
//! Usage: `gouache_editor [bookmark.json]` (default `bookmarks/g2_overview.json`).
//! Left drag: sculpt (Shift inverts raise/lower) · right drag or Alt+left: orbit · middle drag: pan · wheel: zoom
//! Keys: 1 raise · 2 lower · 3 smooth · 4 flatten/plateau · 5 roughen · 6 terrace · 7 ramp · 8 pond · 9 paint
//! · 0 grass height/density · [ ] or Shift+wheel: radius
//! A "Terrain" panel (top-left) shows the same tools, sliders, undo/redo/save and frame time.
//! Cmd/Ctrl+Z undo · Cmd/Ctrl+Shift+Z redo · Cmd/Ctrl+S save the scene · R reload shaders · T pause/resume the day.
//! F2: render settings (presets, resolution, every quality trade-off, debug views, GPU timings; ADR-046), saved to
//! `~/.config/gouache/editor_render.json`. `GOUACHE_RENDER_SCALE` / `GOUACHE_EDITOR_VSYNC=0` override them for a run;
//! `GOUACHE_EDITOR_SETTINGS=1` opens the window at start.
//! The time of day runs continuously (ADR-020); the "Time of day" panel section sets the hour, presets, day length,
//! season, latitude and sun compass. `GOUACHE_EDITOR_TOD=t` starts paused at time t (0-1).
//! When the camera stops, frames accumulate (converged GI/AA) and redraws pause after `IDLE_FRAMES`.
//! Smoke test: `GOUACHE_EDITOR_EXIT_AFTER=N` orbits, sculpts a stroke, undoes it, prints timing and exits
//! (`GOUACHE_EDITOR_TOOL=raise|…|ramp|water` picks the tool; `GOUACHE_EDITOR_SHOT` captures before the undo).

mod panel;
mod sculpt;
mod settings;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use bevy::ecs::prelude::{ResMut, Resource, Schedule, World};
use glam::{Vec2, Vec3};
use gouache_render::{GpuContext, RenderSettings, Renderer, ShaderLibrary, ViewMode};
use gouache_world::{Bookmark, CameraSpec, DayClock, Look, SceneDoc, TimeOfDay, load_json};
use panel::{Action, Panel, RenderUi, Stats};
use sculpt::{BuildingHandle, RockMode, Sculptor, Tool, TreeMode};
use settings::{RenderPrefs, Upscale};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Modifiers, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

/// Still frames accumulated before redraws pause.
const IDLE_FRAMES: u32 = 256;

/// Orbit camera state (ECS resource).
#[derive(Resource, Clone, Debug)]
struct OrbitCamera {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    fov_y_deg: f32,
}

impl OrbitCamera {
    fn from_spec(c: &CameraSpec) -> Self {
        let target = Vec3::from(c.target);
        let d = Vec3::from(c.eye) - target;
        let distance = d.length().max(0.5);
        Self {
            target,
            yaw: d.x.atan2(d.z),
            pitch: (d.y / distance).clamp(-1.0, 1.0).asin(),
            distance,
            fov_y_deg: c.fov_y_deg,
        }
    }

    fn spec(&self) -> CameraSpec {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let eye = self.target + Vec3::new(sy * cp, sp, cy * cp) * self.distance;
        CameraSpec { eye: eye.to_array(), target: self.target.to_array(), fov_y_deg: self.fov_y_deg }
    }
}

/// Radius (m) of the body the cursor pushes through the grass (about a character's legs).
const CURSOR_PUSH_RADIUS: f32 = 0.45;
/// Grass disturbance by tools (ADR-030): kick (tip lean per second) when a stroke starts or an undo/redo lands, and
/// the continuous push per second under a dragged brush (balances the spring at a gentle lean).
const STROKE_KICK: f32 = 5.0;
const DRAG_PUSH_PER_S: f32 = 22.0;
const UNDO_KICK: f32 = 5.0;
/// Grass flick around a newly planted tree (ADR-033).
const TREE_KICK: f32 = 6.0;

/// Input accumulated from window events since the last frame (ECS resource).
#[derive(Resource, Default, Debug)]
struct InputState {
    orbit_drag: bool,
    pan_drag: bool,
    sculpt_drag: bool,
    shift: bool,
    cursor: Option<Vec2>,
    delta: Vec2,
    scroll: f32,
}

/// Whether the camera moved this frame (ECS resource, read by the render loop).
#[derive(Resource, Default)]
struct CameraMoved(bool);

/// Orbit/pan/zoom from accumulated input. Pans in the camera's ground plane, scaled with distance.
fn orbit_camera_system(
    mut cam: ResMut<OrbitCamera>,
    mut input: ResMut<InputState>,
    mut moved: ResMut<CameraMoved>,
) {
    let d = std::mem::take(&mut input.delta);
    let scroll = std::mem::take(&mut input.scroll);
    moved.0 = false;
    if input.orbit_drag && d != Vec2::ZERO {
        cam.yaw -= d.x * 0.005;
        cam.pitch = (cam.pitch + d.y * 0.005).clamp(0.05, 1.5);
        moved.0 = true;
    }
    if input.pan_drag && d != Vec2::ZERO {
        let (sy, cy) = cam.yaw.sin_cos();
        let right = Vec3::new(cy, 0.0, -sy);
        let forward = Vec3::new(-sy, 0.0, -cy);
        let k = cam.distance * 0.0015;
        cam.target += (-right * d.x + forward * d.y) * k;
        moved.0 = true;
    }
    if scroll != 0.0 {
        // MASTER_SPEC Phase 1: orbit 2-150 m from focus.
        cam.distance = (cam.distance * (1.0 - scroll * 0.1)).clamp(2.0, 150.0);
        moved.0 = true;
    }
}

/// Everything that exists once the window does.
struct Running {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    ctx: GpuContext,
    renderer: Renderer,
    /// Render settings (ADR-046): scale, upscale, vsync, quality; saved when changed.
    prefs: RenderPrefs,
    /// Settings changed since the last save.
    prefs_dirty: bool,
    /// Dynamic resolution (ADR-053): current scale, consecutive hit/missed frames, the last scale that missed and when.
    dyn_scale: f32,
    dyn_hit: u32,
    dyn_miss: u32,
    dyn_ceiling: Option<(f32, Instant)>,
    /// Render settings window shown (F2).
    settings_open: bool,
    /// Debug view and GPU pass timings (session only).
    view: ViewMode,
    profiling: bool,
    gpu_timings: Vec<(&'static str, f64)>,
    /// GPU frame time (first pass start → last pass end) while profiling.
    gpu_frame_ms: Option<f64>,
    /// Present pipelines: sharp (Catmull-Rom) and soft (bilinear) upscale.
    blit: wgpu::RenderPipeline,
    blit_soft: wgpu::RenderPipeline,
    /// Bilinear sampler for the upscaling present pass.
    blit_sampler: wgpu::Sampler,
    shaders: ShaderLibrary,
    world: World,
    schedule: Schedule,
    /// The pointer went down in tree edit mode (a press selects once; the drag follows).
    edit_pressed: bool,
    /// Wall gizmo drag (G7): cursor when it started, the arrow's unit direction on screen, and metres per pixel
    /// along it.
    wall_lift_drag: Option<(Vec2, Vec2, f32)>,
    /// Where the height gizmo stands (plan position on the wall) while hovering or lifting, and its arrow in window
    /// pixels this frame (base, tip).
    wall_gizmo_at: Option<(usize, Vec2)>,
    wall_gizmo_px: Vec<([f32; 2], [f32; 2])>,
    /// Building tool (G8): the selected building's gizmos (handle and metres per pixel along its arrow, in the order
    /// of `wall_gizmo_px`), a running gizmo drag (cursor at the start, the arrow's unit direction on screen, metres
    /// per pixel), and the timber-frame ghost under the cursor (window-pixel segments).
    building_gizmo: Vec<(BuildingHandle, f32)>,
    building_drag_px: Option<(Vec2, Vec2, f32)>,
    ghost_px: Vec<([f32; 2], [f32; 2])>,
    /// A tree growth animation is running (ADR-033).
    trees_growing: bool,
    look: Look,
    /// Time-of-day clock driving `look.time` (ADR-020).
    clock: DayClock,
    still_frames: u32,
    t0: Instant,
    last_frame: Instant,
    cpu_ms: f32,
    /// Smoke-test mode: remaining frames before exit (auto-orbit).
    exit_after: Option<u32>,
    frames: u32,
    sculptor: Sculptor,
    scene_path: PathBuf,
    /// Seconds since the previous frame (dwell dabs).
    dt: f32,
    sculpt_ms: f32,
    modifiers: Modifiers,
    panel: Panel,
    state_label: &'static str,
}

struct EditorApp {
    bookmark: PathBuf,
    running: Option<Running>,
    error: Option<anyhow::Error>,
}

/// Present mode for the vsync setting.
fn present_mode(vsync: bool) -> wgpu::PresentMode {
    if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync }
}

/// Lowest render scale (panel slider and GOUACHE_RENDER_SCALE).
const MIN_RENDER_SCALE: f32 = 0.25;

/// Internal render size for a window size and render scale.
fn scaled(w: u32, h: u32, scale: f32) -> (u32, u32) {
    ((w as f32 * scale).round().max(1.0) as u32, (h as f32 * scale).round().max(1.0) as u32)
}

fn build_blit(
    device: &wgpu::Device,
    lib: &mut ShaderLibrary,
    format: wgpu::TextureFormat,
    entry: &str,
) -> Result<wgpu::RenderPipeline> {
    let m = lib.module(device, "blit.wgsl")?;
    Ok(device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("blit"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &m,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &m,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    }))
}

/// The editor always runs a day (ADR-020): the look's time of day (a scene authored with a fixed sun starts at the
/// moment that sun is where it was authored) and the clock that moves it on.
fn start_day(mut look: Look) -> (Look, DayClock) {
    let time = look.time.clone().unwrap_or_else(|| {
        let d = TimeOfDay::default();
        TimeOfDay::matching_sun(look.sun_azimuth_deg, look.sun_elevation_deg, d.day_of_year, d.latitude_deg)
    });
    let mut clock = DayClock::new(time.tod);
    // GOUACHE_EDITOR_TOD=t starts paused at time t (smoke tests, screenshots).
    if let Some(t) = std::env::var("GOUACHE_EDITOR_TOD").ok().and_then(|v| v.parse::<f32>().ok()) {
        clock.running = false;
        clock.set(t);
    }
    look.time = Some(TimeOfDay { tod: clock.target, ..time });
    // GOUACHE_EDITOR_DAY=1..365 picks the day of year (season palette, ADR-031).
    if let (Some(d), Some(t)) =
        (std::env::var("GOUACHE_EDITOR_DAY").ok().and_then(|v| v.parse::<u16>().ok()), look.time.as_mut())
    {
        t.day_of_year = d.clamp(1, 365);
    }
    (look, clock)
}

/// Build the scene and install it in the renderer (meshes, SDF volume, trees, rocks, grass); returns the terrain.
fn upload_world(ctx: &GpuContext, renderer: &mut Renderer, doc: &SceneDoc) -> gouache_procgen::Heightfield {
    let hf = gouache_buildings::scene_build::terrain(doc);
    let built = gouache_buildings::scene_build::build_with(doc, hf.clone());
    let vol =
        gouache_render::volume::build_volume(Some(&built.heightfield), &built.volume_meshes(), 0.5, 384);
    renderer.set_scene(ctx, &built.meshes, &vol);
    renderer.set_trees(ctx, &built.trees);
    renderer.set_boulders(ctx, &built.boulders());
    renderer.set_walls(ctx, &built.walls, 0);
    if let Some(rect) = gouache_buildings::scene_build::rock_rect(doc, &hf) {
        let mask = hf.rock_grid(&doc.terrain.rocks);
        renderer.set_rocks(ctx, rect, (hf.origin, hf.cell, hf.n as u32), &hf.h, &mask);
        renderer.set_rock_field(ctx, &gouache_buildings::scene_build::rock_field(doc, &hf, true));
    }
    if doc.terrain.grass_field.enabled {
        let field = hf.grass_grid(&doc.terrain, &doc.pads());
        renderer.set_grass(
            ctx,
            (hf.origin, hf.cell, hf.n as u32),
            &hf.h,
            &field,
            &hf.grass_attrs(&doc.terrain),
            &hf.flower_rect([0, 0, hf.n - 1, hf.n - 1]),
        );
    }
    hf
}

impl EditorApp {
    fn start(&self, event_loop: &ActiveEventLoop) -> Result<Running> {
        let bm: Bookmark = load_json(&self.bookmark)?;
        let mut doc: SceneDoc = load_json(std::path::Path::new(&bm.scene))?;
        let (look, clock) = start_day(bm.look.clone().unwrap_or_else(|| doc.look.clone()));
        doc.sync_season(&look);
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("Gouache")
                        .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0)),
                )
                .context("creating window")?,
        );
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
            Box::new(window.clone()),
        ));
        let surface = instance.create_surface(window.clone()).context("creating surface")?;
        // Render settings (ADR-046), with this run's environment overrides (not saved unless edited).
        let mut prefs = RenderPrefs::load();
        if let Some(s) = std::env::var("GOUACHE_RENDER_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
            prefs.render_scale = s;
        }
        if std::env::var("GOUACHE_EDITOR_VSYNC").is_ok_and(|v| v == "0") {
            prefs.vsync = false;
        }
        // Perf measurement (CLAUDE.md "Performance pass"): pin the render scale (no dynamic resolution).
        if std::env::var("GOUACHE_EDITOR_DYNAMIC").is_ok_and(|v| v == "0") {
            prefs.dynamic = false;
        }
        // Start fullscreen (borderless, the display's native size): the 120 fps target is measured this way.
        if std::env::var("GOUACHE_EDITOR_FULLSCREEN").is_ok_and(|v| v == "1") {
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        prefs.render_scale = prefs.render_scale.clamp(MIN_RENDER_SCALE, 1.0);
        let ctx = GpuContext::from_instance(instance, Some(&surface))?;
        let size = window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        // The renderer's output is already display-encoded: present through a non-sRGB format.
        let caps = surface.get_capabilities(&ctx.adapter);
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
        // COPY_SRC (when supported) lets the smoke test save exactly what the window shows.
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | (caps.usages & wgpu::TextureUsages::COPY_SRC);
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            width: w,
            height: h,
            present_mode: present_mode(prefs.vsync),
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&ctx.device, &config);

        // Render scale (ADR-044): the scene renders at window × scale and the present pass upscales.
        let prefs_scale = prefs.render_scale;
        let (rw, rh) = scaled(w, h, prefs.render_scale);
        let output = (prefs.upscale == Upscale::Temporal && (rw, rh) != (w, h)).then_some((w, h));
        let mut renderer = Renderer::new(
            &ctx,
            RenderSettings { width: rw, height: rh, quality: prefs.quality, output, ..Default::default() },
        )?;
        if std::env::var("GOUACHE_EDITOR_PROFILE").is_ok_and(|v| v == "1") {
            renderer.set_profiling(&ctx, true);
        }
        let hf = upload_world(&ctx, &mut renderer, &doc);
        let mut shaders = ShaderLibrary::new(ShaderLibrary::default_root());
        let blit = build_blit(&ctx.device, &mut shaders, format, "fs")?;
        let blit_soft = build_blit(&ctx.device, &mut shaders, format, "fs_soft")?;
        let blit_sampler = ctx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let panel = Panel::new(&window, &ctx.device, format);

        let mut world = World::new();
        world.insert_resource(OrbitCamera::from_spec(&bm.camera));
        world.insert_resource(InputState::default());
        world.insert_resource(CameraMoved(true));
        let mut schedule = Schedule::default();
        schedule.add_systems(orbit_camera_system);
        let info = ctx.info();
        window.set_title(&format!("Gouache — {} ({})", info.name, info.backend));
        Ok(Running {
            window,
            surface,
            config,
            ctx,
            renderer,
            prefs,
            prefs_dirty: false,
            dyn_scale: prefs_scale,
            dyn_hit: 0,
            dyn_miss: 0,
            dyn_ceiling: None,
            settings_open: std::env::var("GOUACHE_EDITOR_SETTINGS").is_ok_and(|v| v == "1"),
            view: ViewMode::Lit,
            profiling: std::env::var("GOUACHE_EDITOR_PROFILE").is_ok_and(|v| v == "1"),
            gpu_timings: Vec::new(),
            gpu_frame_ms: None,
            blit,
            blit_soft,
            blit_sampler,
            shaders,
            world,
            schedule,
            look,
            clock,
            still_frames: 0,
            t0: Instant::now(),
            last_frame: Instant::now(),
            cpu_ms: 0.0,
            exit_after: std::env::var("GOUACHE_EDITOR_EXIT_AFTER").ok().and_then(|v| v.parse().ok()),
            frames: 0,
            sculptor: {
                let mut s = Sculptor::new(doc, hf);
                if let Some(t) = std::env::var("GOUACHE_EDITOR_TOOL").ok().and_then(|v| Tool::parse(&v)) {
                    s.set_tool(t);
                }
                // GOUACHE_EDITOR_TREE_MODE=place|brush|hedge (smoke tests of the tree tool).
                match std::env::var("GOUACHE_EDITOR_TREE_MODE").as_deref() {
                    Ok("place") => s.tree_mode = TreeMode::Place,
                    Ok("hedge") => s.tree_mode = TreeMode::Hedge,
                    Ok("edit") => s.tree_mode = TreeMode::Edit,
                    _ => {}
                }
                // GOUACHE_EDITOR_ROCK_MODE=place|edit (smoke tests of the rock tool).
                if std::env::var("GOUACHE_EDITOR_ROCK_MODE").as_deref() == Ok("edit") {
                    s.rock_mode = RockMode::Edit;
                }
                s
            },
            scene_path: PathBuf::from(&bm.scene),
            dt: 0.0,
            trees_growing: false,
            edit_pressed: false,
            wall_lift_drag: None,
            wall_gizmo_at: None,
            wall_gizmo_px: Vec::new(),
            building_gizmo: Vec::new(),
            building_drag_px: None,
            ghost_px: Vec::new(),
            sculpt_ms: 0.0,
            modifiers: Modifiers::default(),
            panel,
            state_label: "converging",
        })
    }
}

impl Running {
    fn wake(&mut self) {
        self.still_frames = 0;
        self.window.request_redraw();
    }

    /// Smoke test script: orbit for the first half, then a sculpt stroke across the view, then undo it.
    fn smoke_input(&mut self, n: u32) {
        let (w, h) = (self.config.width as f32, self.config.height as f32);
        let mut input = self.world.resource_mut::<InputState>();
        if self.frames < n / 2 {
            input.orbit_drag = true;
            input.delta += Vec2::new(4.0, 0.0);
        } else {
            input.orbit_drag = false;
            let t = (self.frames - n / 2) as f32 / (n / 2).max(1) as f32;
            input.sculpt_drag = t < 0.9;
            input.cursor = Some(Vec2::new(w * (0.3 + 0.4 * t), h * 0.6));
        }
    }

    /// World ray through a window pixel.
    fn cursor_ray(&self, cam: &CameraSpec, cursor: Vec2) -> (Vec3, Vec3) {
        let (w, h) = (self.config.width as f32, self.config.height as f32);
        let vp = gouache_render::frame::camera_view_proj(cam, w / h, 0.05);
        let inv = vp.inverse();
        let ndc = Vec2::new(cursor.x / w * 2.0 - 1.0, 1.0 - cursor.y / h * 2.0);
        // Reversed-Z: z = 1 is the near plane; z = 0.5 is farther along the same ray.
        let near = inv.project_point3(ndc.extend(1.0));
        let far = inv.project_point3(ndc.extend(0.5));
        (near, (far - near).normalize_or_zero())
    }

    /// Window pixel of a world point (None behind the camera).
    fn project(&self, cam: &CameraSpec, p: Vec3) -> Option<Vec2> {
        let (w, h) = (self.config.width as f32, self.config.height as f32);
        let vp = gouache_render::frame::camera_view_proj(cam, w / h, 0.05);
        let c = vp * p.extend(1.0);
        if c.w <= 1e-4 {
            return None;
        }
        let ndc = c.truncate() / c.w;
        Some(Vec2::new((ndc.x + 1.0) * 0.5 * w, (1.0 - ndc.y) * 0.5 * h))
    }

    /// The wall height gizmo (G7): a vertical arrow standing on the wall top over the hovered point (or the wall
    /// being lifted), sized to a constant length on screen. Returns its base and tip in window pixels.
    fn wall_gizmo(
        &mut self,
        cam: &CameraSpec,
        cursor: Option<Vec2>,
        hit: Option<Vec3>,
    ) -> Vec<([f32; 2], [f32; 2])> {
        match self.sculptor.tool {
            // Select tool: the gizmo stands where the selected wall was clicked.
            Tool::Select if self.sculptor.wall_selected().is_none() => self.wall_gizmo_at = None,
            Tool::Select | Tool::Wall => {}
            _ => {
                self.wall_gizmo_at = None;
                return Vec::new();
            }
        }
        // Wall tool: while lifting, the gizmo stays where the drag started; otherwise it follows the hovered wall.
        if self.sculptor.tool == Tool::Wall && self.sculptor.wall_lifting().is_none() {
            self.wall_gizmo_at = cursor.and_then(|c| {
                let (o, d) = self.cursor_ray(cam, c);
                let t = hit.map_or(400.0, |p| (p - o).length());
                self.sculptor.wall_pick(o, d, t)
            });
        }
        let Some((i, q)) = self.wall_gizmo_at else { return Vec::new() };
        let Some(w) = self.sculptor.doc.walls.get(i) else { return Vec::new() };
        let top = self.sculptor.hf.sample(q.x, q.y) + w.height + 0.3;
        let base = Vec3::new(q.x, top, q.y);
        let dist = (Vec3::from(cam.eye) - base).length();
        let mut out = Vec::new();
        // Height: upright from the wall top.
        let tip = base + Vec3::Y * (0.09 * dist).clamp(0.4, 6.0);
        if let (Some(a), Some(b)) = (self.project(cam, base), self.project(cam, tip)) {
            out.push((a.to_array(), b.to_array()));
        }
        // Thickness: across the wall top, past both faces.
        if let Some(n) = self.sculptor.wall_normal_at(i, q) {
            let reach = 0.5 * w.thickness + (0.05 * dist).clamp(0.25, 3.0);
            let n = Vec3::new(n.x, 0.0, n.y) * reach;
            let c = base - Vec3::Y * 0.15;
            if let (Some(a), Some(b)) = (self.project(cam, c - n), self.project(cam, c + n)) {
                out.push((a.to_array(), b.to_array()));
            }
        }
        out
    }

    /// The selected building's gizmos (G8) as window-pixel arrows; fills `building_gizmo` in the same order.
    fn building_gizmos(&mut self, cam: &CameraSpec) -> Vec<([f32; 2], [f32; 2])> {
        let Some(i) = self.sculptor.building_selected() else { return Vec::new() };
        let mut out = Vec::new();
        for (h, base, dir) in self.sculptor.building_handles(i) {
            let dist = (Vec3::from(cam.eye) - base).length();
            let len = (0.08 * dist).clamp(0.5, 6.0);
            if let (Some(a), Some(b)) = (self.project(cam, base), self.project(cam, base + dir * len)) {
                let px = a.distance(b).max(4.0);
                out.push((a.to_array(), b.to_array()));
                self.building_gizmo.push((h, len / px));
            }
        }
        out
    }

    /// The timber frame of a building placed at `p` (window-pixel segments): sills and plates round the footprint,
    /// posts at the corners, a brace across each side.
    fn building_ghost(&self, cam: &CameraSpec, p: Vec2) -> Vec<([f32; 2], [f32; 2])> {
        let b = self.sculptor.building_preview(p);
        let (base, eave) = self.sculptor.building_levels(&b);
        let corners = b.corners();
        // A round tower: eight posts round it.
        let posts: Vec<[f32; 2]> = if b.sides <= 1 {
            let step = (corners.len() / 8).max(1);
            corners.iter().step_by(step).copied().collect()
        } else {
            corners
        };
        let mut out = Vec::new();
        let mut seg = |a: Vec3, c: Vec3| {
            if let (Some(a), Some(c)) = (self.project(cam, a), self.project(cam, c)) {
                out.push((a.to_array(), c.to_array()));
            }
        };
        let n = posts.len();
        for k in 0..n {
            let (a, c) = (posts[k], posts[(k + 1) % n]);
            let ga = self.sculptor.hf.sample(a[0], a[1]).max(base);
            let gc = self.sculptor.hf.sample(c[0], c[1]).max(base);
            let (a0, a1) = (Vec3::new(a[0], ga, a[1]), Vec3::new(a[0], eave, a[1]));
            let (c0, c1) = (Vec3::new(c[0], gc, c[1]), Vec3::new(c[0], eave, c[1]));
            seg(a0, a1);
            seg(a0, c0);
            seg(a1, c1);
            seg(a0, c1);
            let mid = |u: Vec3, v: Vec3| u.lerp(v, 0.5);
            seg(mid(a0, a1), mid(c0, c1));
        }
        out
    }

    /// Picking, brush ring, stroke dabs and vertex uploads. Returns whether terrain changed this frame.
    fn sculpt(&mut self, cam: &CameraSpec) -> bool {
        let t0 = Instant::now();
        let (cursor, dragging, invert) = {
            let i = self.world.resource::<InputState>();
            (i.cursor, i.sculpt_drag, i.shift)
        };
        let hit = cursor.and_then(|c| {
            let (o, d) = self.cursor_ray(cam, c);
            self.sculptor.hf.raycast(o, d, 600.0)
        });
        // Wall height gizmo (G7).
        let mut gizmo = self.wall_gizmo(cam, cursor, hit);
        let building_tool = self.sculptor.tool == Tool::Building;
        // The select tool edits a selected building with the same gizmos.
        let building_gizmos = building_tool
            || (self.sculptor.tool == Tool::Select && self.sculptor.building_selected().is_some());
        self.building_gizmo.clear();
        self.ghost_px.clear();
        if building_gizmos {
            gizmo = self.building_gizmos(cam);
        }
        if building_tool {
            // The timber frame of the building a click would place (not over a gizmo or a building).
            let over_gizmo = cursor.is_some_and(|c| gizmo.iter().any(|&(a, b)| near_segment(c, a, b, 26.0)));
            let over_building = cursor.is_some_and(|c| {
                let (o, d) = self.cursor_ray(cam, c);
                self.sculptor.building_pick(o, d, hit.map_or(400.0, |p| (p - o).length())).is_some()
            });
            if let Some(p) = hit.filter(|_| !over_gizmo && !over_building && self.building_drag_px.is_none())
            {
                self.ghost_px = self.building_ghost(cam, Vec2::new(p.x, p.z));
            }
        }
        self.wall_gizmo_px = gizmo.clone();
        // The ring shows the brush, or (placing single trees) roughly the crown a tree will have.
        // Edit mode: the ring is the selected tree's gizmo (drag inside to move, drag the ring to resize).
        let edit_mode = self.sculptor.tool == Tool::Tree && self.sculptor.tree_mode == TreeMode::Edit;
        let rock_tool = self.sculptor.tool == Tool::Rock;
        let rock_edit = rock_tool && self.sculptor.rock_mode == RockMode::Edit;
        if building_tool {
            // The building tool shows its timber frame and gizmos instead of a ring.
            self.renderer.set_brush(None);
        } else if self.sculptor.tool == Tool::Select {
            // The selected tree's or rock's ring (walls show their arrow instead).
            self.renderer.set_brush(self.sculptor.selected_ring().or(self.sculptor.rock_ring()));
        } else if edit_mode {
            self.renderer.set_brush(self.sculptor.selected_ring());
        } else if rock_edit {
            self.renderer.set_brush(self.sculptor.rock_ring());
        } else if rock_tool {
            self.renderer.set_brush(hit.map(|p| [p.x, p.z, 0.5 * self.sculptor.rock_size]));
        } else {
            let ring = if self.sculptor.tool == Tool::Tree && self.sculptor.tree_mode == TreeMode::Place {
                2.5 * self.sculptor.tree_size
            } else if self.sculptor.tool == Tool::Path {
                0.5 * self.sculptor.path_width
            } else if self.sculptor.tool == Tool::Wall {
                // Drawing: a wall's width; Shift: the eraser.
                if invert { self.sculptor.radius.min(4.0) * 0.5 } else { 0.3 }
            } else {
                self.sculptor.radius
            };
            self.renderer.set_brush(hit.map(|p| [p.x, p.z, ring]));
        }
        // The cursor walks through the grass like a character: it parts around the hit point and springs back once
        // the cursor moves on (ADR-021).
        let pushers: Vec<[f32; 4]> = hit.map(|p| [p.x, p.y, p.z, CURSOR_PUSH_RADIUS]).into_iter().collect();
        self.renderer.set_pushers(&pushers);
        let mut rows = Vec::new();
        let mut changed = false;
        let tree_tool = self.sculptor.tool == Tool::Tree;
        let wall_tool = self.sculptor.tool == Tool::Wall;
        let select_tool = self.sculptor.tool == Tool::Select;
        match (dragging, hit) {
            // Wall height drag (G7): follows the cursor's vertical motion wherever it points (even at the sky).
            (true, _) if self.wall_lift_drag.is_some() => {
                if let (Some((c0, dir, k)), Some(c), Some(v0)) =
                    (self.wall_lift_drag, cursor, self.sculptor.wall_lift_start())
                {
                    self.sculptor.wall_lift_to(v0 + (c - c0).dot(dir) * k);
                }
            }
            // Pressing the gizmo arrow starts a height drag even where the ray misses the wall.
            (true, _)
                if (wall_tool || select_tool)
                    && self.building_gizmo.is_empty()
                    && !self.edit_pressed
                    && !self.sculptor.wall_active()
                    && cursor.is_some_and(|c| gizmo.iter().any(|&(a, b)| near_segment(c, a, b, 26.0))) =>
            {
                if let (Some((i, q)), Some(c)) = (self.wall_gizmo_at, cursor) {
                    // The nearest arrow: [0] height (upright), [1] thickness (across the top).
                    let k = gizmo
                        .iter()
                        .enumerate()
                        .filter(|(_, (a, b))| near_segment(c, *a, *b, 26.0))
                        .min_by(|x, y| seg_dist(c, x.1.0, x.1.1).total_cmp(&seg_dist(c, y.1.0, y.1.1)))
                        .map_or(0, |(k, _)| k);
                    if k == 1 {
                        let (a, b) = (Vec2::from(gizmo[1].0), Vec2::from(gizmo[1].1));
                        let w = &self.sculptor.doc.walls[i];
                        let dist = (Vec3::from(cam.eye)
                            - Vec3::new(q.x, self.sculptor.hf.sample(q.x, q.y), q.y))
                        .length();
                        let world = w.thickness + 2.0 * (0.05 * dist).clamp(0.25, 3.0);
                        self.sculptor.wall_thick_begin(i);
                        // Both faces move: twice the drag along the arrow.
                        self.wall_lift_drag =
                            Some((c, (b - a).normalize_or(Vec2::X), 2.0 * world / (b - a).length().max(1.0)));
                    } else {
                        self.sculptor.wall_lift_begin(i);
                        let dist = (Vec3::from(cam.eye)
                            - Vec3::new(q.x, self.sculptor.hf.sample(q.x, q.y), q.y))
                        .length();
                        self.wall_lift_drag = Some((c, Vec2::new(0.0, -1.0), 0.0011 * dist.max(2.0)));
                    }
                }
            }
            // Building tool (G8): a gizmo drag follows the cursor along its arrow.
            (true, _) if self.building_drag_px.is_some() => {
                if let (Some((c0, dir, k)), Some(c), Some(v0)) =
                    (self.building_drag_px, cursor, self.sculptor.building_drag_start())
                {
                    self.sculptor.building_drag_to(v0 + (c - c0).dot(dir) * k);
                }
            }
            // A press on a gizmo starts a drag; on a building selects it; on the ground places a building.
            (true, _) if building_tool && !self.edit_pressed => {
                self.edit_pressed = true;
                let on_gizmo = cursor.and_then(|c| {
                    gizmo
                        .iter()
                        .enumerate()
                        .filter(|(_, (a, b))| near_segment(c, *a, *b, 26.0))
                        .min_by(|x, y| seg_dist(c, x.1.0, x.1.1).total_cmp(&seg_dist(c, y.1.0, y.1.1)))
                        .map(|(k, &(a, b))| (k, c, a, b))
                });
                let picked = cursor.and_then(|c| {
                    let (o, d) = self.cursor_ray(cam, c);
                    self.sculptor.building_pick(o, d, hit.map_or(400.0, |p| (p - o).length()))
                });
                match (on_gizmo, self.sculptor.building_selected()) {
                    (Some((k, c, a, b)), Some(i)) if k < self.building_gizmo.len() => {
                        let (h, mpp) = self.building_gizmo[k];
                        self.sculptor.building_drag_begin(i, h);
                        self.building_drag_px =
                            Some((c, (Vec2::from(b) - Vec2::from(a)).normalize_or(Vec2::Y), mpp));
                    }
                    _ => match (picked, hit) {
                        (Some(i), _) => self.sculptor.select_building(Some(i)),
                        (None, Some(p)) => self.sculptor.building_place(Vec2::new(p.x, p.z)),
                        _ => {}
                    },
                }
            }
            (true, _) if building_tool => {}
            // Select tool: a press on the selected building's gizmo starts a drag.
            (true, _)
                if select_tool
                    && !self.edit_pressed
                    && cursor.is_some_and(|c| gizmo.iter().any(|&(a, b)| near_segment(c, a, b, 26.0))) =>
            {
                self.edit_pressed = true;
                if let (Some(c), Some(i)) = (cursor, self.sculptor.building_selected()) {
                    let k = gizmo
                        .iter()
                        .enumerate()
                        .filter(|(_, (a, b))| near_segment(c, *a, *b, 26.0))
                        .min_by(|x, y| seg_dist(c, x.1.0, x.1.1).total_cmp(&seg_dist(c, y.1.0, y.1.1)))
                        .map(|(k, _)| k);
                    if let Some(k) = k.filter(|&k| k < self.building_gizmo.len()) {
                        let (h, mpp) = self.building_gizmo[k];
                        let (a, b) = (Vec2::from(gizmo[k].0), Vec2::from(gizmo[k].1));
                        self.sculptor.building_drag_begin(i, h);
                        self.building_drag_px = Some((c, (b - a).normalize_or(Vec2::Y), mpp));
                    }
                }
            }
            // Select tool: a press grabs the current selection's ring (trees, rocks), else picks what is under the
            // cursor — a wall (the ray meets it first), a rock, a tree — or clears the selection.
            (true, Some(p)) if select_tool => {
                let q = Vec2::new(p.x, p.z);
                if !self.edit_pressed {
                    self.edit_pressed = true;
                    let in_ring = |r: Option<[f32; 3]>| {
                        r.is_some_and(|[x, z, r]| Vec2::new(x, z).distance(q) < r * 1.25)
                    };
                    if in_ring(self.sculptor.selected_ring()) {
                        self.sculptor.edit_press(q);
                    } else if in_ring(self.sculptor.rock_ring()) {
                        self.sculptor.rock_press(q);
                    } else {
                        let building = cursor.and_then(|c| {
                            let (o, d) = self.cursor_ray(cam, c);
                            self.sculptor.building_pick(o, d, (p - o).length())
                        });
                        let wall = cursor.filter(|_| building.is_none()).and_then(|c| {
                            let (o, d) = self.cursor_ray(cam, c);
                            self.sculptor.wall_pick(o, d, (p - o).length())
                        });
                        self.sculptor.select(None);
                        self.sculptor.rock_select(None);
                        self.sculptor.select_building(building);
                        self.sculptor.select_wall(wall.map(|w| w.0));
                        self.wall_gizmo_at = wall;
                        if wall.is_none() && building.is_none() {
                            if self.sculptor.rock_at(q).is_some() {
                                self.sculptor.rock_press(q);
                            } else if self.sculptor.tree_at(q).is_some() {
                                self.sculptor.edit_press(q);
                            }
                        }
                    }
                } else if self.sculptor.edit_active() {
                    self.sculptor.edit_drag(q);
                } else if self.sculptor.rock_drag_active() {
                    self.sculptor.rock_drag_to(q);
                }
            }
            // Tree edit (ADR-041): select / move / resize with the gizmo.
            (true, Some(p)) if edit_mode => {
                let p = Vec2::new(p.x, p.z);
                if self.sculptor.edit_active() {
                    self.sculptor.edit_drag(p);
                } else if !self.edit_pressed {
                    self.sculptor.edit_press(p);
                }
                self.edit_pressed = true;
            }
            // Rock tool (ADR-089): edit with the same gizmo as trees; place one rock per click.
            (true, Some(p)) if rock_edit => {
                let p = Vec2::new(p.x, p.z);
                if self.sculptor.rock_drag_active() {
                    self.sculptor.rock_drag_to(p);
                } else if !self.edit_pressed {
                    self.sculptor.rock_press(p);
                }
                self.edit_pressed = true;
            }
            (true, Some(p)) if rock_tool => {
                if !self.edit_pressed {
                    self.sculptor.rock_place(Vec2::new(p.x, p.z));
                }
                self.edit_pressed = true;
            }
            (false, _) if self.edit_pressed || self.wall_lift_drag.is_some() => {
                self.edit_pressed = false;
                self.sculptor.building_drag_end();
                self.building_drag_px = None;
                self.sculptor.edit_release();
                self.sculptor.rock_release();
                self.sculptor.wall_end();
                self.wall_lift_drag = None;
            }
            // Tree tool (ADR-033): plant or scatter; trees grow in with a spring.
            (true, Some(p)) if tree_tool => {
                let p = Vec2::new(p.x, p.z);
                if self.sculptor.tree_active() {
                    self.sculptor.tree_drag(p, self.dt);
                } else {
                    self.sculptor.tree_begin(p);
                }
            }
            (false, _) if self.sculptor.tree_active() => {
                self.sculptor.tree_end();
            }
            // Wall tool (G7, ADR-097): draw / continue a wall, press on a wall and drag up/down for its height,
            // Shift erases.
            (true, Some(p)) if wall_tool => {
                let p2 = Vec2::new(p.x, p.z);
                if self.sculptor.wall_active() {
                    self.sculptor.wall_drag(p2);
                } else {
                    let pick = cursor.filter(|_| !invert).and_then(|c| {
                        let (o, d) = self.cursor_ray(cam, c);
                        self.sculptor.wall_pick(o, d, (p - o).length())
                    });
                    match (pick, cursor) {
                        (Some((i, q)), Some(c)) if !self.sculptor.near_wall_end(i, q) => {
                            self.sculptor.wall_lift_begin(i);
                            // Height per pixel scales with the distance to the wall.
                            let dist = (Vec3::from(cam.eye) - Vec3::new(q.x, p.y, q.y)).length();
                            self.wall_lift_drag = Some((c, Vec2::new(0.0, -1.0), 0.0011 * dist.max(2.0)));
                        }
                        _ => self.sculptor.wall_begin(p2, invert),
                    }
                }
            }
            (false, _) if self.sculptor.wall_active() => {
                self.sculptor.wall_end();
                self.wall_lift_drag = None;
            }
            (true, Some(p)) => {
                let p = Vec2::new(p.x, p.z);
                // Tools disturb the grass (ADR-030): a flick outward when the stroke starts, then a gentle push
                // under the brush while it moves; the grass springs back after.
                let radius = self.sculptor.radius;
                rows = if self.sculptor.is_active() {
                    self.renderer.disturb_grass(p.x, p.y, radius, DRAG_PUSH_PER_S * self.dt.min(0.05));
                    self.sculptor.drag(p, self.dt)
                } else {
                    self.renderer.disturb_grass(p.x, p.y, radius, STROKE_KICK);
                    self.sculptor.begin(p, invert)
                };
                changed = true;
            }
            (false, _) if self.sculptor.is_active() => {
                self.sculptor.end();
                self.renderer.reset_history();
                changed = true;
            }
            _ => {}
        }
        for (first, verts) in &rows {
            self.renderer.update_vertices(&self.ctx, *first, verts);
        }
        // Trees: re-upload when the set changed; animate growth; flick the grass where one was planted.
        self.sculptor.tick(self.dt);
        if self.sculptor.take_trees_dirty() {
            self.renderer.set_trees(&self.ctx, &self.sculptor.trees);
            self.trees_growing = true;
        }
        if self.trees_growing {
            let (scales, growing) = self.sculptor.tree_scales();
            self.renderer.set_tree_scales(&self.ctx, &scales);
            self.trees_growing = growing;
            changed = true;
        }
        // Walls (G7): only the brick slots that changed (every slot when the buffer is new or out of room).
        if let Some(w) = self.sculptor.take_walls() {
            let fits = w.full.is_none() && self.renderer.update_walls(&self.ctx, &w.ranges, w.count);
            if !fits {
                let (all, cap) = w.full.unwrap_or_else(|| self.sculptor.wall_slots());
                self.renderer.set_walls(&self.ctx, &all, cap);
            }
            changed = true;
        }
        // Placed rocks and cliff boulders (ADR-089): re-placed live while a rock is moved or resized.
        if let Some(m) = self.sculptor.take_boulders() {
            self.renderer.set_boulders(&self.ctx, &m);
            changed = true;
        }
        for (first, verts) in &self.sculptor.take_shade_rows() {
            self.renderer.update_vertices(&self.ctx, *first, verts);
        }
        for [x, z, r] in self.sculptor.take_placed() {
            self.renderer.disturb_grass(x, z, r, TREE_KICK);
        }
        // Rocks follow the sculpt live: upload the edited part of the heights + rock mask (re-drapes next frame).
        if let Some((rect, heights, field, attrs, bloom)) = self.sculptor.take_grass_rect() {
            self.renderer.update_grass_rect(&self.ctx, rect, &heights, &field, &attrs, &bloom);
        }
        if let Some((rect, heights, mask)) = self.sculptor.take_rock_rect() {
            self.renderer.update_rock_rect(&self.ctx, rect, &heights, &mask);
        }
        // Water surfaces follow the terrain and the pond strokes (ADR-058).
        if let Some(w) = self.sculptor.take_water() {
            self.renderer.set_water(&self.ctx, &w);
            changed = true;
        }
        if let Some(rb) = self.sculptor.poll_rebuild() {
            // The drape's warp and relief follow the new terrain (ADR-090/091; computed on the rebuild thread).
            if !rb.warp.is_empty() {
                self.renderer.set_rock_field(&self.ctx, &rb.warp);
            }
            match rb.meshes {
                Some(m) => {
                    self.renderer.set_scene(&self.ctx, &m, &rb.volume);
                    self.renderer.set_trees(&self.ctx, &rb.trees);
                }
                None => self.renderer.set_volume(&self.ctx, &rb.volume),
            }
            changed = true;
        }
        if !rows.is_empty() {
            self.sculpt_ms = self.sculpt_ms * 0.8 + t0.elapsed().as_secs_f32() * 1000.0 * 0.2;
        }
        changed
    }

    fn undo_redo(&mut self, redo: bool) {
        let verts = if redo { self.sculptor.redo() } else { self.sculptor.undo() };
        if let Some((c, r)) = self.sculptor.anim_area() {
            self.renderer.disturb_grass(c[0], c[1], r, UNDO_KICK);
        }
        if let Some(v) = verts {
            self.renderer.update_vertices(&self.ctx, 0, &v);
            let (heights, mask) = self.sculptor.full_rock_inputs();
            self.renderer.update_rock_rows(&self.ctx, 0, &heights, &mask);
        }
        // Height changes ease in over the next frames (`Sculptor::anim_step` in `frame`).
        self.renderer.reset_history();
        self.wake();
    }

    fn save(&self) -> Result<()> {
        // The wind and time of day set in the panel are part of the scene's look.
        let mut doc = self.sculptor.doc.clone();
        doc.look.wind = self.look.wind;
        doc.look.time = self.look.time.clone().map(|t| TimeOfDay { tod: self.clock.target, ..t });
        let json = serde_json::to_string_pretty(&doc)?;
        std::fs::write(&self.scene_path, json)
            .with_context(|| format!("saving {}", self.scene_path.display()))?;
        println!("saved {} ({} strokes)", self.scene_path.display(), self.sculptor.doc.terrain_edits.len());
        Ok(())
    }

    /// Open a scene file as the world being edited.
    fn open_world(&mut self, path: PathBuf) -> Result<()> {
        let doc: SceneDoc = load_json(&path)?;
        self.switch_world(doc, path);
        Ok(())
    }

    /// Start a new world `name`: the current world's terrain settings on a fresh seed with nothing sculpted, planted
    /// or built, saved next to the current scene so it can be reopened.
    fn new_world(&mut self, name: &str) -> Result<()> {
        let dir = self.scene_path.parent().map(PathBuf::from).unwrap_or_default();
        let path = dir.join(format!("{name}.json"));
        if path.exists() {
            anyhow::bail!("{} already exists", path.display());
        }
        let cur = &self.sculptor.doc;
        let seed = name
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        let mut doc = SceneDoc {
            name: name.to_string(),
            terrain: cur.terrain.clone(),
            terrain_edits: Vec::new(),
            features: Default::default(),
            primitives: Vec::new(),
            trees: Vec::new(),
            rocks: Vec::new(),
            walls: Vec::new(),
            buildings: Vec::new(),
            look: cur.look.clone(),
        };
        doc.terrain.seed = (gouache_math::rng::hash_u64(seed) >> 32) as u32;
        doc.look.wind = self.look.wind;
        doc.look.time = self.look.time.clone();
        std::fs::write(&path, serde_json::to_string_pretty(&doc)?)
            .with_context(|| format!("saving {}", path.display()))?;
        println!("new world {}", path.display());
        self.switch_world(doc, path);
        Ok(())
    }

    /// Replace the edited world: a fresh renderer (same settings) and sculptor; camera and render prefs stay.
    fn switch_world(&mut self, mut doc: SceneDoc, path: PathBuf) {
        let (look, clock) = start_day(doc.look.clone());
        doc.sync_season(&look);
        let (w, h) = (self.config.width, self.config.height);
        let (rw, rh) = scaled(w, h, self.scale_now());
        let output = (self.prefs.upscale == Upscale::Temporal && (rw, rh) != (w, h)).then_some((w, h));
        let settings = RenderSettings {
            width: rw,
            height: rh,
            quality: self.prefs.quality,
            output,
            ..Default::default()
        };
        let mut renderer = match Renderer::new(&self.ctx, settings) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("opening {}: {e:#}", path.display());
                return;
            }
        };
        renderer.set_view(self.view);
        if self.profiling && !renderer.set_profiling(&self.ctx, true) {
            self.profiling = false;
        }
        let hf = upload_world(&self.ctx, &mut renderer, &doc);
        self.renderer = renderer;
        let tool = self.sculptor.tool;
        self.sculptor = Sculptor::new(doc, hf);
        self.sculptor.set_tool(tool);
        self.look = look;
        self.clock = clock;
        self.scene_path = path;
        self.trees_growing = false;
        self.edit_pressed = false;
        self.window.set_title(&format!("Gouache — {}", self.scene_path.display()));
        self.wake();
    }

    /// Returns false when the smoke test is done.
    fn frame(&mut self) -> Result<bool> {
        if self.exit_after == Some(0) {
            return Ok(false);
        }
        // GOUACHE_EDITOR_IDLE=1: smoke run without scripted input (camera still; noise and timing checks).
        if let Some(n) = self.exit_after
            && !std::env::var("GOUACHE_EDITOR_IDLE").is_ok_and(|v| v == "1")
        {
            self.smoke_input(n);
        }
        if self.renderer.hot_reload(&self.ctx)? {
            self.still_frames = 0;
        }
        self.schedule.run(&mut self.world);
        let moved = self.world.resource::<CameraMoved>().0;
        let cam = self.world.resource::<OrbitCamera>().spec();
        let stats = Stats {
            render_size: self.renderer.size(),
            scale_now: self.scale_now(),
            window_size: (self.config.width, self.config.height),
            frame_ms: self.cpu_ms,
            sculpt_ms: self.sculpt_ms,
            state: self.state_label,
            scene: self.scene_path.display().to_string(),
            gizmo: self
                .wall_gizmo_px
                .iter()
                .map(|&(a, b)| {
                    let hot = self
                        .world
                        .resource::<InputState>()
                        .cursor
                        .is_some_and(|c| near_segment(c, a, b, 26.0));
                    (a, b, hot)
                })
                .collect(),
            ghost: self.ghost_px.clone(),
        };
        let wind_before = self.look.wind;
        let time_before = self.look.time.clone();
        let time = self.look.time.get_or_insert_with(TimeOfDay::default);
        let actions = self.panel.run(
            &self.window,
            &mut self.sculptor,
            &mut self.look.wind,
            (time, &mut self.clock),
            &stats,
            RenderUi {
                prefs: &mut self.prefs,
                open: &mut self.settings_open,
                view: &mut self.view,
                profiling: &mut self.profiling,
                timings: &self.gpu_timings,
                gpu_frame_ms: self.gpu_frame_ms,
            },
        );
        // Selected tree's settings edited in the panel apply live; the undo step lands when the slider is let go.
        let busy = self.panel.pointer_busy();
        self.sculptor.sync_panel(busy);
        self.sculptor.sync_rock_panel(busy);
        // The day moves on (eased after jumps); any change in light keeps the frames coming.
        let day_moved = self.clock.tick(time, self.dt);
        if self.look.wind != wind_before || self.look.time != time_before || day_moved {
            self.still_frames = 0;
        }
        // A new season recolours the ground and the grass (ADR-031).
        if let Some(verts) = self.sculptor.set_season(&self.look) {
            self.renderer.update_vertices(&self.ctx, 0, &verts);
            self.renderer.reset_history();
        }
        for a in actions {
            match a {
                Action::Undo => self.undo_redo(false),
                Action::Redo => self.undo_redo(true),
                Action::Save => {
                    if let Err(e) = self.save() {
                        eprintln!("{e:#}");
                    }
                }
                Action::RenderChanged => self.apply_render_prefs(),
                Action::NewWorld(name) => {
                    if let Err(e) = self.new_world(&name) {
                        eprintln!("{e:#}");
                    }
                }
                Action::OpenWorld(path) => {
                    if let Err(e) = self.open_world(path) {
                        eprintln!("{e:#}");
                    }
                }
            }
        }
        // Animated undo/redo: ease the changed heights in (rock inputs follow through `take_rock_rect`).
        let animating = match self.sculptor.anim_step(self.dt) {
            Some(rows) => {
                for (first, verts) in &rows {
                    self.renderer.update_vertices(&self.ctx, *first, verts);
                }
                true
            }
            None => false,
        };
        let sculpting = self.sculpt(&cam) || animating;
        if moved || sculpting {
            self.still_frames = 0;
        }
        // Edits render on the moving (clamped TAA) path; the history restarts when the stroke ends. Foliage in the wind
        // keeps moving: the editor animates continuously while there is wind and grass.
        let windy = self.look.wind.strength > 0.0 && self.sculptor.doc.terrain.grass_field.enabled;
        if windy {
            self.still_frames = 0;
        }
        // A running day relights every frame: render on the moving (clamped TAA) path like the wind.
        let lighting_moves = self.look.time != time_before || day_moved;
        let still = !moved
            && !self.sculptor.is_active()
            && !self.sculptor.tree_active()
            && !self.trees_growing
            && !windy
            && !lighting_moves;
        self.renderer.render(&self.ctx, &cam, &self.look, still, self.t0.elapsed().as_secs_f32());

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                self.surface.configure(&self.ctx.device, &self.config);
                f
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.ctx.device, &self.config);
                self.window.request_redraw();
                return Ok(true);
            }
            // Timeout / occluded: skip this frame; the next redraw retries.
            _ => {
                self.window.request_redraw();
                return Ok(true);
            }
        };
        let view = frame.texture.create_view(&Default::default());
        // Each auto-layout pipeline has its own bind group layout: bind with the one that draws.
        let blit = match self.prefs.upscale {
            // Temporal: the renderer already outputs at the window size (a 1:1 copy).
            Upscale::Temporal | Upscale::CatmullRom => &self.blit,
            Upscale::Bilinear => &self.blit_soft,
        };
        let bg = self.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit"),
            layout: &blit.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(self.renderer.output_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blit_sampler),
                },
            ],
        });
        let mut enc = self.ctx.device.create_command_encoder(&Default::default());
        {
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(blit);
            p.set_bind_group(0, &bg, &[]);
            p.draw(0..3, 0..1);
        }
        let size = [self.config.width, self.config.height];
        self.panel.paint(&self.ctx.device, &self.ctx.queue, &mut enc, &view, size);
        // GOUACHE_EDITOR_SHOT_FRAMES=k captures the last k frames (path_0.png … path_{k-1}.png) instead of the last.
        let shot_frames: u32 =
            std::env::var("GOUACHE_EDITOR_SHOT_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let last_smoke_frame = self.exit_after.is_some_and(|n| self.frames + shot_frames >= n);
        let capture = match std::env::var("GOUACHE_EDITOR_SHOT").map(|p| {
            if shot_frames > 1 {
                let k = self.frames + shot_frames - self.exit_after.unwrap_or(0);
                p.replace(".png", &format!("_{k}.png"))
            } else {
                p
            }
        }) {
            Ok(path) if last_smoke_frame && self.config.usage.contains(wgpu::TextureUsages::COPY_SRC) => {
                Some((path, self.copy_frame(&mut enc, &frame.texture)))
            }
            _ => None,
        };
        self.ctx.queue.submit([enc.finish()]);
        if let Some((path, buf)) = capture {
            self.save_capture(&path, &buf)?;
        }
        self.window.pre_present_notify();
        self.ctx.queue.present(frame);
        // GPU pass timings for the settings screen (reading stalls: a few times a second only).
        if self.profiling && self.frames.is_multiple_of(15) {
            self.gpu_timings = self.renderer.gpu_timings(&self.ctx);
            self.gpu_frame_ms = self.renderer.gpu_frame_ms();
        }
        // Save edited render settings once no slider is held (not from smoke tests).
        if self.prefs_dirty && !self.panel.pointer_busy() && self.exit_after.is_none() {
            self.prefs_dirty = false;
            if let Err(e) = self.prefs.save() {
                eprintln!("{e:#}");
            }
        }

        let now = Instant::now();
        self.dt = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        self.cpu_ms = self.cpu_ms * 0.9 + self.dt * 1000.0 * 0.1;
        self.dynamic_resolution();
        self.still_frames += 1;
        if self.still_frames % 30 == 1 || self.still_frames == IDLE_FRAMES {
            let state = if self.still_frames >= IDLE_FRAMES {
                "idle"
            } else if moved {
                "moving"
            } else {
                "converging"
            };
            self.state_label = state;
            self.window.set_title(&format!(
                "Gouache — {:?} r={:.1} m — {:.1} ms/frame ({state})",
                self.sculptor.tool, self.sculptor.radius, self.cpu_ms
            ));
        }
        self.frames += 1;
        if let Some(n) = self.exit_after {
            if self.frames >= n {
                let strokes = self.sculptor.doc.terrain_edits.len();
                let dabs = self.sculptor.doc.terrain_edits.last().map_or(0, |s| s.dabs.len());
                let water = self.sculptor.hf.features.water.len() + self.sculptor.hf.features.bodies.len();
                self.undo_redo(false);
                if let Some(g) = self.gpu_frame_ms {
                    println!("GPU frame {g:.2} ms (first pass start to last pass end)");
                }
                println!(
                    "editor smoke test: {} frames at {}x{} (rendered {}x{}), {:.2} ms/frame (wall, vsync {}), {:.1} s total; \
                     sculpt {strokes} stroke(s), last {dabs} dabs, {water} water body(ies), {:.2} ms/frame sculpt CPU; \
                     after undo {} stroke(s), {} water",
                    self.frames,
                    self.config.width,
                    self.config.height,
                    self.renderer.size().0,
                    self.renderer.size().1,
                    self.cpu_ms,
                    if self.prefs.vsync { "on" } else { "off" },
                    self.t0.elapsed().as_secs_f32(),
                    self.sculpt_ms,
                    self.sculptor.doc.terrain_edits.len(),
                    self.sculptor.hf.features.water.len() + self.sculptor.hf.features.bodies.len()
                );
                self.exit_after = Some(0);
                return Ok(false);
            }
            self.window.request_redraw();
        } else if self.still_frames < IDLE_FRAMES {
            self.window.request_redraw();
        }
        Ok(true)
    }

    /// Copy the swapchain texture into a mappable buffer (rows padded to 256 bytes).
    fn copy_frame(&self, enc: &mut wgpu::CommandEncoder, tex: &wgpu::Texture) -> wgpu::Buffer {
        let (w, h) = (self.config.width, self.config.height);
        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("window_capture"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        buf
    }

    /// Write a captured window frame as PNG (swizzling BGRA formats to RGBA).
    fn save_capture(&self, path: &str, buf: &wgpu::Buffer) -> Result<()> {
        let (w, h) = (self.config.width, self.config.height);
        let row = (w * 4).div_ceil(256) * 256;
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.ctx.wait_idle();
        let data = slice.get_mapped_range().context("mapping window capture")?;
        let bgra = matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let r = &data[(y * row) as usize..(y * row + w * 4) as usize];
            for p in r.as_chunks::<4>().0 {
                if bgra {
                    px.extend_from_slice(&[p[2], p[1], p[0], 255]);
                } else {
                    px.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
        }
        image::save_buffer(path, &px, w, h, image::ExtendedColorType::Rgba8)
            .with_context(|| format!("writing {path}"))?;
        println!("captured window frame ({:?}) -> {path}", self.config.format);
        Ok(())
    }

    fn resize(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.ctx.device, &self.config);
        self.resize_renderer();
        self.wake();
    }

    /// Internal size from the render scale; with temporal upscaling the renderer outputs at the window size.
    fn resize_renderer(&mut self) {
        let (w, h) = (self.config.width, self.config.height);
        let (rw, rh) = scaled(w, h, self.scale_now());
        if self.prefs.upscale == Upscale::Temporal {
            self.renderer.resize_upscaled(&self.ctx, rw, rh, w, h);
        } else {
            self.renderer.resize(&self.ctx, rw, rh);
        }
    }

    /// Render scale in use: the dynamic one (ADR-053) with temporal upscaling, else the slider's.
    fn scale_now(&self) -> f32 {
        if self.dynamic_on() { self.dyn_scale } else { self.prefs.render_scale }
    }

    fn dynamic_on(&self) -> bool {
        self.prefs.dynamic && self.prefs.upscale == Upscale::Temporal
    }

    /// Dynamic resolution (ADR-053): hold the target frame rate by moving the render scale. Judged on the
    /// present-to-present interval (what the display shows): three missed frames step down 10 %; ~0.75 s of hits
    /// probe up 5 %, staying below the last scale that missed for 4 s. 2.5 % steps; only the internal targets are
    /// rebuilt (the TAA history at window size carries over). Frames after an idle gap or with heavy sculpting CPU
    /// work are not judged.
    fn dynamic_resolution(&mut self) {
        if !self.dynamic_on() {
            return;
        }
        let ms = self.dt * 1000.0;
        if !(0.5..100.0).contains(&ms) || self.sculpt_ms > 2.0 {
            return;
        }
        let fps = self.prefs.target_fps.max(30);
        let target = 1000.0 / fps as f32;
        if ms > target * 1.3 {
            self.dyn_miss += 1;
            self.dyn_hit = 0;
        } else if ms < target * 1.15 {
            self.dyn_hit += 1;
            self.dyn_miss = 0;
        }
        let hi = self.prefs.render_scale;
        let lo = self.prefs.min_scale.clamp(MIN_RENDER_SCALE, hi);
        let mut s = self.dyn_scale;
        if self.dyn_miss >= 3 {
            self.dyn_ceiling = Some((s, Instant::now()));
            s *= 0.9;
            self.dyn_miss = 0;
        } else if self.dyn_hit >= fps * 3 / 4 {
            let cap = match self.dyn_ceiling {
                Some((c, t)) if t.elapsed().as_secs_f32() < 4.0 => c * 0.97,
                _ => hi,
            };
            s = (s * 1.05).min(cap.max(s));
            self.dyn_hit = 0;
        }
        let s = ((s.clamp(lo, hi) * 40.0).round() / 40.0).clamp(lo, hi);
        if (s - self.dyn_scale).abs() > 1e-4 {
            self.dyn_scale = s;
            self.resize_renderer();
        }
    }

    /// Apply the render settings screen (ADR-046): scale (new targets, history restarts), vsync, quality, debug view,
    /// GPU timings. Saving waits until no slider is held.
    fn apply_render_prefs(&mut self) {
        self.prefs.render_scale = self.prefs.render_scale.clamp(MIN_RENDER_SCALE, 1.0);
        self.prefs.min_scale = self.prefs.min_scale.clamp(MIN_RENDER_SCALE, self.prefs.render_scale);
        self.dyn_scale = if self.prefs.dynamic {
            self.dyn_scale.clamp(self.prefs.min_scale, self.prefs.render_scale)
        } else {
            self.prefs.render_scale
        };
        let (rw, rh) = scaled(self.config.width, self.config.height, self.scale_now());
        let out = if self.prefs.upscale == Upscale::Temporal {
            (self.config.width, self.config.height)
        } else {
            (rw, rh)
        };
        if (rw, rh) != self.renderer.size() || out != self.renderer.output_size() {
            self.resize_renderer();
            self.renderer.reset_history();
        }
        let mode = present_mode(self.prefs.vsync);
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.ctx.device, &self.config);
        }
        self.renderer.set_quality(&self.ctx, self.prefs.quality);
        self.renderer.set_view(self.view);
        if !self.renderer.set_profiling(&self.ctx, self.profiling) {
            self.profiling = false;
        }
        if !self.profiling {
            self.gpu_timings.clear();
            self.gpu_frame_ms = None;
        }
        self.prefs_dirty = true;
        self.wake();
    }
}

impl ApplicationHandler for EditorApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        match self.start(event_loop) {
            Ok(r) => {
                r.window.request_redraw();
                self.running = Some(r);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(r) = self.running.as_mut() else { return };
        // The panel sees every event first; presses/wheel over it never reach the terrain or camera.
        let consumed = r.panel.on_event(&r.window, &event);
        if consumed {
            r.wake();
        }
        let over_panel = r.panel.pointer_over();
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(s) => r.resize(s.width, s.height),
            WindowEvent::RedrawRequested => {
                match r.frame() {
                    Ok(true) => {}
                    Ok(false) => event_loop.exit(),
                    // Shader compile errors etc. keep the editor alive; report and continue.
                    Err(e) => eprintln!("frame error: {e:#}"),
                }
            }
            WindowEvent::ModifiersChanged(m) => r.modifiers = m,
            WindowEvent::MouseInput { state, .. } if state == ElementState::Pressed && over_panel => {}
            WindowEvent::MouseWheel { .. } if over_panel => {}
            WindowEvent::KeyboardInput { .. } if consumed => {}
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let alt = r.modifiers.state().alt_key();
                let shift = r.modifiers.state().shift_key();
                let mut input = r.world.resource_mut::<InputState>();
                input.shift = shift;
                match button {
                    MouseButton::Left if alt || !pressed && input.orbit_drag => input.orbit_drag = pressed,
                    MouseButton::Left => input.sculpt_drag = pressed,
                    MouseButton::Right => input.orbit_drag = pressed,
                    MouseButton::Middle => input.pan_drag = pressed,
                    _ => {}
                }
                r.wake();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = Vec2::new(position.x as f32, position.y as f32);
                let mut input = r.world.resource_mut::<InputState>();
                if let Some(prev) = input.cursor {
                    input.delta += p - prev;
                }
                input.cursor = Some(p);
                // Redraw on any motion: the brush ring follows the cursor.
                r.wake();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let s = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                if r.modifiers.state().shift_key() {
                    r.sculptor.radius = (r.sculptor.radius * (1.0 + s * 0.1)).clamp(1.0, 40.0);
                } else {
                    r.world.resource_mut::<InputState>().scroll += s;
                }
                r.wake();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                let cmd = r.modifiers.state().super_key() || r.modifiers.state().control_key();
                let shift = r.modifiers.state().shift_key();
                let PhysicalKey::Code(code) = event.physical_key else { return };
                match code {
                    KeyCode::KeyZ if cmd => r.undo_redo(shift),
                    KeyCode::KeyS if cmd => {
                        if let Err(e) = r.save() {
                            eprintln!("{e:#}");
                        }
                    }
                    KeyCode::Digit1 => r.sculptor.set_tool(Tool::Raise),
                    KeyCode::Digit2 => r.sculptor.set_tool(Tool::Lower),
                    KeyCode::Digit3 => r.sculptor.set_tool(Tool::Smooth),
                    KeyCode::Digit4 => r.sculptor.set_tool(Tool::Flatten),
                    KeyCode::Digit5 => r.sculptor.set_tool(Tool::Roughen),
                    KeyCode::Digit6 => r.sculptor.set_tool(Tool::Terrace),
                    KeyCode::Digit7 => r.sculptor.set_tool(Tool::Ramp),
                    KeyCode::Digit8 | KeyCode::KeyW => r.sculptor.set_tool(Tool::Water),
                    KeyCode::Digit9 => r.sculptor.set_tool(Tool::Paint),
                    KeyCode::Digit0 => r.sculptor.set_tool(Tool::Grass),
                    KeyCode::KeyG => r.sculptor.set_tool(Tool::Tree),
                    KeyCode::KeyB => r.sculptor.set_tool(Tool::Rock),
                    KeyCode::KeyP => r.sculptor.set_tool(Tool::Plants),
                    KeyCode::KeyK => r.sculptor.set_tool(Tool::Wall),
                    KeyCode::KeyH => r.sculptor.set_tool(Tool::Path),
                    KeyCode::KeyV => r.sculptor.set_tool(Tool::Select),
                    KeyCode::KeyU => r.sculptor.set_tool(Tool::Building),
                    KeyCode::Delete | KeyCode::Backspace if r.sculptor.tool == Tool::Building => {
                        r.sculptor.delete_selected_building();
                    }
                    KeyCode::Delete | KeyCode::Backspace if r.sculptor.tool == Tool::Select => {
                        r.sculptor.delete_selected_building();
                        r.sculptor.delete_selected_wall();
                        r.sculptor.rock_delete_selected();
                        r.sculptor.delete_selected();
                    }
                    KeyCode::Delete | KeyCode::Backspace if r.sculptor.tool == Tool::Rock => {
                        r.sculptor.rock_delete_selected();
                    }
                    KeyCode::Delete | KeyCode::Backspace => r.sculptor.delete_selected(),
                    KeyCode::KeyT => r.clock.running = !r.clock.running,
                    KeyCode::F2 => r.settings_open = !r.settings_open,
                    KeyCode::BracketLeft => r.sculptor.radius = (r.sculptor.radius / 1.15).max(1.0),
                    KeyCode::BracketRight => r.sculptor.radius = (r.sculptor.radius * 1.15).min(40.0),
                    KeyCode::KeyR => {
                        r.shaders.reset();
                        let fmt = r.config.format;
                        match (
                            build_blit(&r.ctx.device, &mut r.shaders, fmt, "fs"),
                            build_blit(&r.ctx.device, &mut r.shaders, fmt, "fs_soft"),
                        ) {
                            (Ok(a), Ok(b)) => (r.blit, r.blit_soft) = (a, b),
                            (Err(e), _) | (_, Err(e)) => eprintln!("blit reload failed: {e:#}"),
                        }
                    }
                    _ => {}
                }
                r.still_frames = 0;
                r.wake();
            }
            _ => {}
        }
    }
}

/// Distance (px) from window point `c` to the segment a-b.
fn seg_dist(c: Vec2, a: [f32; 2], b: [f32; 2]) -> f32 {
    let (a, b) = (Vec2::from(a), Vec2::from(b));
    let ab = b - a;
    let t = ((c - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    c.distance(a + ab * t)
}

/// Whether window point `c` is within `r` pixels of the segment a-b.
fn near_segment(c: Vec2, a: [f32; 2], b: [f32; 2], r: f32) -> bool {
    seg_dist(c, a, b) < r
}

fn main() -> Result<()> {
    let bookmark =
        std::env::args().nth(1).map_or_else(|| PathBuf::from("bookmarks/g2_overview.json"), PathBuf::from);
    let event_loop = EventLoop::new().context("creating event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = EditorApp { bookmark, running: None, error: None };
    event_loop.run_app(&mut app).context("event loop")?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
