//! Gouache editor (Phase 0 spike, ADR-001): a winit window presenting the Gouache renderer, with a
//! `bevy_ecs` world + schedule driving an orbit camera from window input.
//!
//! Usage: `gouache_editor [bookmark.json]` (default `bookmarks/g1_ref01.json`).
//! Left drag: orbit · right/middle drag: pan · wheel: zoom · R: reload shaders now.
//! When the camera stops, frames accumulate (converged GI/AA) and redraws pause after `IDLE_FRAMES`.
//! Smoke test: `GOUACHE_EDITOR_EXIT_AFTER=N` orbits automatically for N frames, prints timing and exits.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use bevy::ecs::prelude::{ResMut, Resource, Schedule, World};
use glam::{Vec2, Vec3};
use gouache_render::{GpuContext, RenderSettings, Renderer, ShaderLibrary};
use gouache_world::{Bookmark, CameraSpec, Look, SceneDoc, load_json};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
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

/// Input accumulated from window events since the last frame (ECS resource).
#[derive(Resource, Default, Debug)]
struct InputState {
    orbit_drag: bool,
    pan_drag: bool,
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
    blit: wgpu::RenderPipeline,
    shaders: ShaderLibrary,
    world: World,
    schedule: Schedule,
    look: Look,
    still_frames: u32,
    t0: Instant,
    last_frame: Instant,
    cpu_ms: f32,
    /// Smoke-test mode: remaining frames before exit (auto-orbit).
    exit_after: Option<u32>,
    frames: u32,
}

struct EditorApp {
    bookmark: PathBuf,
    running: Option<Running>,
    error: Option<anyhow::Error>,
}

fn build_blit(
    device: &wgpu::Device,
    lib: &mut ShaderLibrary,
    format: wgpu::TextureFormat,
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
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    }))
}

impl EditorApp {
    fn start(&self, event_loop: &ActiveEventLoop) -> Result<Running> {
        let bm: Bookmark = load_json(&self.bookmark)?;
        let doc: SceneDoc = load_json(std::path::Path::new(&bm.scene))?;
        let look = bm.look.clone().unwrap_or_else(|| doc.look.clone());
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
        let ctx = GpuContext::from_instance(instance, Some(&surface))?;
        let size = window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        // The renderer's output is already display-encoded: present through a non-sRGB format.
        let caps = surface.get_capabilities(&ctx.adapter);
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: w,
            height: h,
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&ctx.device, &config);

        let built = gouache_buildings::scene_build::build(&doc);
        let vol = gouache_render::volume::build_volume(Some(&built.heightfield), &built.meshes, 0.5, 384);
        let mut renderer = Renderer::new(&ctx, RenderSettings { width: w, height: h, ..Default::default() })?;
        renderer.set_scene(&ctx, &built.meshes, &vol);
        let mut shaders = ShaderLibrary::new(ShaderLibrary::default_root());
        let blit = build_blit(&ctx.device, &mut shaders, format)?;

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
            blit,
            shaders,
            world,
            schedule,
            look,
            still_frames: 0,
            t0: Instant::now(),
            last_frame: Instant::now(),
            cpu_ms: 0.0,
            exit_after: std::env::var("GOUACHE_EDITOR_EXIT_AFTER").ok().and_then(|v| v.parse().ok()),
            frames: 0,
        })
    }
}

impl Running {
    fn wake(&mut self) {
        self.still_frames = 0;
        self.window.request_redraw();
    }

    /// Returns false when the smoke test is done.
    fn frame(&mut self) -> Result<bool> {
        if self.exit_after.is_some() {
            // Auto-orbit as if the user dragged the mouse.
            let mut input = self.world.resource_mut::<InputState>();
            input.orbit_drag = true;
            input.delta += Vec2::new(4.0, 0.0);
        }
        if self.renderer.hot_reload(&self.ctx)? {
            self.still_frames = 0;
        }
        self.schedule.run(&mut self.world);
        let moved = self.world.resource::<CameraMoved>().0;
        if moved {
            self.still_frames = 0;
        }
        let cam = self.world.resource::<OrbitCamera>().spec();
        let still = !moved;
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
        let bg = self.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit"),
            layout: &self.blit.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(self.renderer.output_view()),
            }],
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
            p.set_pipeline(&self.blit);
            p.set_bind_group(0, &bg, &[]);
            p.draw(0..3, 0..1);
        }
        self.ctx.queue.submit([enc.finish()]);
        self.window.pre_present_notify();
        self.ctx.queue.present(frame);

        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32() * 1000.0;
        self.last_frame = now;
        self.cpu_ms = self.cpu_ms * 0.9 + dt * 0.1;
        self.still_frames += 1;
        if self.still_frames % 30 == 1 || self.still_frames == IDLE_FRAMES {
            let state = if self.still_frames >= IDLE_FRAMES {
                "idle"
            } else if moved {
                "moving"
            } else {
                "converging"
            };
            self.window.set_title(&format!("Gouache — {:.1} ms/frame ({state})", self.cpu_ms));
        }
        self.frames += 1;
        if let Some(n) = self.exit_after {
            if self.frames >= n {
                println!(
                    "editor smoke test: {} frames at {}x{}, {:.2} ms/frame (CPU wall, vsync), {:.1} s total",
                    self.frames,
                    self.config.width,
                    self.config.height,
                    self.cpu_ms,
                    self.t0.elapsed().as_secs_f32()
                );
                return Ok(false);
            }
            self.window.request_redraw();
        } else if self.still_frames < IDLE_FRAMES {
            self.window.request_redraw();
        }
        Ok(true)
    }

    fn resize(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.ctx.device, &self.config);
        self.renderer.resize(&self.ctx, w, h);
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
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let mut input = r.world.resource_mut::<InputState>();
                match button {
                    MouseButton::Left => input.orbit_drag = pressed,
                    MouseButton::Right | MouseButton::Middle => input.pan_drag = pressed,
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
                if input.orbit_drag || input.pan_drag {
                    r.wake();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let s = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                r.world.resource_mut::<InputState>().scroll += s;
                r.wake();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::KeyR) =>
            {
                r.shaders.reset();
                match build_blit(&r.ctx.device, &mut r.shaders, r.config.format) {
                    Ok(b) => r.blit = b,
                    Err(e) => eprintln!("blit reload failed: {e:#}"),
                }
                r.wake();
            }
            _ => {}
        }
    }
}

fn main() -> Result<()> {
    let bookmark =
        std::env::args().nth(1).map_or_else(|| PathBuf::from("bookmarks/g1_ref01.json"), PathBuf::from);
    let event_loop = EventLoop::new().context("creating event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = EditorApp { bookmark, running: None, error: None };
    event_loop.run_app(&mut app).context("event loop")?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
