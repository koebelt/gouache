//! The Gouache frame graph (fixed order for now):
//! sky SH -> sun shadow map -> G-buffer -> GI probe update -> SSAO -> SSGI trace/temporal/filter (half res)
//! -> lighting -> TAA -> tonemap.

use glam::{Mat4, Vec3};
use gouache_buildings::brick_wall::{BLOCK_TRIS, BOX_TRIS, BrickInstance};
use gouache_math::mesh::{MeshData, Vertex};
use gouache_procgen::water_plants::{MAT_FLOAT, MAT_SWAY};
use gouache_world::{CameraSpec, Look};
use wgpu::util::DeviceExt;

use crate::frame::{FrameUniforms, ViewMode, camera_view_proj, jitter, sun_view_proj_dir, v4};
use crate::profiler::{GpuProfiler, slot};
use crate::quality::Quality;
use crate::volume::{SceneVolume, f32_to_f16};
use crate::{GpuContext, RenderError, ShaderLibrary};

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const SHADOW_RES: u32 = 4096;
/// Bloom pyramid levels (1/2 .. 1/64 resolution). Must match BLOOM_LEVELS in tonemap.wgsl.
const BLOOM_LEVELS: u32 = 6;

/// Renderer settings.
#[derive(Clone, Debug)]
pub struct RenderSettings {
    /// Output width.
    pub width: u32,
    /// Output height.
    pub height: u32,
    /// GI probe spacing (m).
    pub probe_spacing: f32,
    /// Probes updated per frame.
    pub probes_per_frame: u32,
    /// GI hysteresis (0 = no history, 0.97 = slow and stable).
    pub gi_hysteresis: f32,
    /// Debug view.
    pub view: ViewMode,
    /// Primary diffuse GI technique.
    pub gi_mode: GiMode,
    /// Quality trade-offs (ADR-046); change at runtime with `Renderer::set_quality`.
    pub quality: Quality,
    /// Output resolution after TAA when it differs from `width`×`height`: temporal upscaling (ADR-050). `None` = the
    /// internal resolution.
    pub output: Option<(u32, u32)>,
    /// Record per-pass GPU timestamps (read with `Renderer::gpu_timings`; reading stalls).
    pub profile: bool,
}

/// Primary diffuse GI technique (ADR-010).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GiMode {
    /// World-space probe grid only (ADR-003 baseline).
    Probes = 0,
    /// Half-res screen-space rays with SDF fallback, temporal + à-trous denoise; probes feed SDF hits.
    #[default]
    Screen = 1,
}

impl GiMode {
    /// Parse a CLI name.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "probes" => Some(Self::Probes),
            "screen" => Some(Self::Screen),
            _ => None,
        }
    }
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            probe_spacing: 2.0,
            probes_per_frame: 16384,
            gi_hysteresis: 0.9,
            view: ViewMode::Lit,
            gi_mode: GiMode::default(),
            profile: false,
            quality: Quality::from_env(),
            output: None,
        }
    }
}

struct Targets {
    depth: wgpu::TextureView,
    albedo: wgpu::TextureView,
    normal: wgpu::TextureView,
    ao: wgpu::TextureView,
    /// GTAO after the live-frame denoise (ADR-047); lighting reads this.
    ao_filt: wgpu::TextureView,
    /// GTAO temporal history (ping-pong) and its view depth + history length (ADR-048).
    ao_acc: [wgpu::TextureView; 2],
    ao_hd: [wgpu::TextureView; 2],
    /// Screen motion of moving foliage (rg previous − current uv, b previous view depth, a valid), ADR-048.
    velocity: wgpu::TextureView,
    /// The water pass's own depth (ADR-079): its layers (surface, foam clumps, fall bodies) sort among themselves; the
    /// opaque scene's depth is tested in the shader.
    water_depth: wgpu::TextureView,
    /// Reflection requests of the water surface (ADR-094 am. 2): [ray direction, weight], full internal resolution.
    water_req: wgpu::TextureView,
    /// Traced water reflections, one pixel of each 2×2 block: [radiance, which pixel of the block (−1: none)].
    water_refl: wgpu::TextureView,
    /// Sun visibility: raw PCSS and denoised (ADR-045).
    sun_raw: wgpu::TextureView,
    sun: wgpu::TextureView,
    hdr: wgpu::TextureView,
    hist: [wgpu::TextureView; 2],
    /// Lit surface radiance of the last frame (screen-space GI hit source).
    radiance: wgpu::TextureView,
    gi_raw: wgpu::TextureView,
    gi_hist: [wgpu::TextureView; 2],
    gi_hdepth: [wgpu::TextureView; 2],
    gi_filt: [wgpu::TextureView; 2],
    /// Half-res packed normal + view depth written by the SSGI trace (denoiser input).
    gi_geo: wgpu::TextureView,
    /// Bloom pyramid: down[i] is 1/2^(i+1) size; up[i] = down[i] + upsampled up[i+1] (up[5] is down[5]).
    bloom_down: Vec<wgpu::TextureView>,
    bloom_up: Vec<wgpu::TextureView>,
    bloom_sizes: Vec<(u32, u32)>,
    ldr: wgpu::Texture,
    ldr_view: wgpu::TextureView,
    /// Size of the output targets (history, bloom, LDR).
    out_size: (u32, u32),
    /// Occlusion depth pyramid of the G-buffer (ADR-098): all levels (culling) and one view per level (building).
    hzb: wgpu::TextureView,
    hzb_mips: Vec<wgpu::TextureView>,
}

/// The output-resolution targets, kept across internal-resolution changes (dynamic resolution, ADR-053).
struct OutTargets {
    hist: [wgpu::TextureView; 2],
    bloom_down: Vec<wgpu::TextureView>,
    bloom_up: Vec<wgpu::TextureView>,
    bloom_sizes: Vec<(u32, u32)>,
    ldr: wgpu::Texture,
    ldr_view: wgpu::TextureView,
}

struct SceneGpu {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    index_count: u32,
    /// Moving plants (ADR-093, plants.wgsl): vertex + index buffers and index count, apart from the static scene.
    plants: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
    center: Vec3,
    radius: f32,
    /// Typical ground height (median vertex y): the floor ground fog is measured from.
    floor: f32,
    gi: GiVolume,
}

/// Scene SDF/albedo volume + the probe grid spanning it (replaced as a unit when the scene changes).
struct GiVolume {
    probes: wgpu::Buffer,
    probe_dims: [u32; 3],
    probe_origin: Vec3,
    vol_origin: Vec3,
    vol_voxel: f32,
    vol_dims: [u32; 3],
    sdf_view: wgpu::TextureView,
    alb_view: wgpu::TextureView,
}

struct Pipelines {
    sky_sh: wgpu::ComputePipeline,
    shadow: wgpu::RenderPipeline,
    gbuffer: wgpu::RenderPipeline,
    /// Rock surface: same vertex stage, rock material fragment (ADR-015).
    gbuffer_rock: wgpu::RenderPipeline,
    rocks_drape: wgpu::ComputePipeline,
    rocks_normals: wgpu::ComputePipeline,
    /// Grass (ADR-017): blade spawn compute + indirect blade draw into the G-buffer.
    grass_spawn: wgpu::ComputePipeline,
    grass: wgpu::RenderPipeline,
    grass_shadow: wgpu::RenderPipeline,
    grass_far_shadow: wgpu::RenderPipeline,
    /// Vertex LOD: far blades (2 segments) from their own list.
    grass_far: wgpu::RenderPipeline,
    flower_spawn: wgpu::ComputePipeline,
    /// Far grass tufts, 50-400 m (ADR-028).
    tuft_spawn: wgpu::ComputePipeline,
    /// Tree canopies: leaf cards per cluster (ADR-032).
    canopy: wgpu::RenderPipeline,
    /// Leaf litter under trees and falling leaves (ADR-037).
    canopy_litter: wgpu::RenderPipeline,
    /// Per-cluster culling, LOD and wind, once per frame (ADR-037).
    canopy_prep: wgpu::ComputePipeline,
    /// Mid-detail cluster list draw and merged crown masses (ADR-038).
    canopy_mid: wgpu::RenderPipeline,
    canopy_mass: wgpu::RenderPipeline,
    canopy_mass_shadow: wgpu::RenderPipeline,
    canopy_fall: wgpu::RenderPipeline,
    /// Tree bark per tree, scaled about its base (growth animation).
    gbuffer_tree: wgpu::RenderPipeline,
    shadow_tree: wgpu::RenderPipeline,
    /// Instanced wall bricks (bricks.wgsl): near (block) and far (box), and their culling (bricks_cull.wgsl).
    gbuffer_brick: wgpu::RenderPipeline,
    gbuffer_brick_far: wgpu::RenderPipeline,
    shadow_brick: wgpu::RenderPipeline,
    shadow_brick_far: wgpu::RenderPipeline,
    /// Regular near bricks in a cascade, indexed over the corner slots (ADR-098): [unmirrored, mirrored].
    shadow_brick_idx: [wgpu::RenderPipeline; 2],
    /// Occlusion culling (ADR-098): bricks seen last time, then the rest against the view's depth pyramid.
    brick_cull_early: wgpu::ComputePipeline,
    brick_cull_late: wgpu::ComputePipeline,
    hzb: wgpu::ComputePipeline,
    hzb_halve: wgpu::ComputePipeline,
    /// Moving plants (ADR-093): G-buffer with motion vectors, and sun shadow casters.
    gbuffer_plant: wgpu::RenderPipeline,
    shadow_plant: wgpu::RenderPipeline,
    canopy_shadow: wgpu::RenderPipeline,
    flowers: wgpu::RenderPipeline,
    flower_shadow: wgpu::RenderPipeline,
    /// Grass push field spring step (ADR-021).
    grass_push: wgpu::ComputePipeline,
    /// Wind lines over the tonemapped image (ADR-021).
    wind_lines: wgpu::RenderPipeline,
    /// Water over the lit image (ADR-058), one pipeline per kind (ADR-094): surface, foam clumps, debris, fall
    /// bodies ([`WATER_KINDS`]).
    water: [wgpu::RenderPipeline; WATER_KINDS],
    /// Fall splashes (ADR-084): drops blended over the water, no depth or motion writes.
    splash: wgpu::RenderPipeline,
    /// Water reflections traced at half resolution (ADR-094 am. 2), then added back to the image.
    water_refl: wgpu::ComputePipeline,
    water_comp: wgpu::RenderPipeline,
    gi_update: wgpu::ComputePipeline,
    /// Shadow map → min-depth map (ADR-025).
    shadow_reduce: wgpu::ComputePipeline,
    shadow_halve: wgpu::ComputePipeline,
    ssao: wgpu::ComputePipeline,
    /// GTAO denoise (ADR-047) and temporal accumulation (ADR-048).
    ao_filter: wgpu::ComputePipeline,
    ao_temporal: wgpu::ComputePipeline,
    /// Sun visibility (PCSS) and its live-frame denoise (ADR-045).
    sun_shadow: wgpu::ComputePipeline,
    shadow_filter: wgpu::ComputePipeline,
    lighting: wgpu::ComputePipeline,
    accumulate: wgpu::ComputePipeline,
    /// Temporal upscaling entry of accumulate.wgsl (ADR-050).
    accumulate_up: wgpu::ComputePipeline,
    tonemap: wgpu::ComputePipeline,
    ssgi_trace: wgpu::ComputePipeline,
    ssgi_temporal: wgpu::ComputePipeline,
    ssgi_filter: wgpu::ComputePipeline,
    bloom_down: wgpu::ComputePipeline,
    bloom_up: wgpu::ComputePipeline,
    exposure_reduce: wgpu::ComputePipeline,
    half_geo: wgpu::ComputePipeline,
}

/// Views bricks are culled for: the camera (G-buffer), then the two sun cascades (scene, near).
const WALL_VIEWS: usize = 3;
/// Brick cull sets: each view's early set (bricks seen last time), then each view's late set (the others, found
/// visible against the view's depth pyramid), ADR-098.
const WALL_SETS: usize = 2 * WALL_VIEWS;
/// Levels of the sun cascades' occlusion depth pyramid (level 0: half of `SHADOW_RES`).
const SHADOW_HZB_LEVELS: u32 = SHADOW_RES.ilog2();
/// Bricks spanning fewer pixels than this are drawn as plain boxes (camera; texels for the sun cascades).
const BRICK_LOD_PX: f32 = 14.0;
const BRICK_LOD_TEXELS: f32 = 24.0;

/// One cull pass's output for a brick buffer: the visible brick list (near from the front, far from the back), the
/// two indirect draws [near blocks, far boxes], and the pass's cull parameters.
struct WallCull {
    list: wgpu::Buffer,
    args: wgpu::Buffer,
    /// A cascade's regular near bricks drawn indexed (ADR-098): [unmirrored, mirrored] indexed indirect draws.
    args_idx: wgpu::Buffer,
    params: wgpu::Buffer,
}

/// The storage buffer of brick instances (slots; an empty slot has growth 0 and is culled) and its cull sets.
struct WallInst {
    buf: wgpu::Buffer,
    /// Slots in use.
    count: u32,
    /// Slots the buffers hold room for.
    cap: u32,
    cull: [WallCull; WALL_SETS],
    /// Per view, per slot: 1 = drawn and not hidden last time (occlusion culling, ADR-098).
    seen: [wgpu::Buffer; WALL_VIEWS],
}

impl WallInst {
    fn new(ctx: &GpuContext, cap: usize) -> Self {
        let d = &ctx.device;
        let cap = cap.max(64) as u32;
        let buf = |label, size: u64, usage| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let buf_inst = buf(
            "wall_bricks",
            u64::from(cap) * std::mem::size_of::<BrickInstance>() as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let cull = std::array::from_fn(|_| WallCull {
            // Two halves: [near, far], [indexed unmirrored, indexed mirrored] (bricks_cull.wgsl).
            list: buf("wall_list", u64::from(cap) * 8, wgpu::BufferUsages::STORAGE),
            args_idx: buf(
                "wall_args_idx",
                40,
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::INDIRECT
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
            ),
            args: buf(
                "wall_args",
                32,
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::INDIRECT
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
            ),
            params: buf("wall_cull", 32, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST),
        });
        let seen = std::array::from_fn(|_| buf("wall_seen", u64::from(cap) * 4, wgpu::BufferUsages::STORAGE));
        Self { buf: buf_inst, count: 0, cap, cull, seen }
    }
}

/// Owns all GPU resources for rendering one view.
pub struct Renderer {
    settings: RenderSettings,
    shaders: ShaderLibrary,
    pipes: Pipelines,
    targets: Targets,
    uniforms: wgpu::Buffer,
    sky_buf: wgpu::Buffer,
    /// Smoothed mean sunlit fraction (x) for shadow-aware exposure.
    exposure_buf: wgpu::Buffer,
    shadow_view: wgpu::TextureView,
    /// Near cascade: a second shadow map fitted around the camera focus (ADR-019).
    shadow_near_view: wgpu::TextureView,
    /// Min-depth maps of the two cascades (4×4 blocks) for the PCSS blocker search (ADR-025).
    shadow_min_view: [Vec<wgpu::TextureView>; 2],
    /// The same min-depth chains as one mip-mapped view each: the PCSS picks the level its footprint needs (ADR-049).
    shadow_min_full: [wgpu::TextureView; 2],
    /// Shadow cache (ADR-044): per cascade, the static casters (terrain, rocks, bark) rendered once per key and
    /// copied into the live map each frame under the animated casters (grass, canopy).
    shadow_static: [wgpu::TextureView; 2],
    /// Textures behind `shadow_static` and the live maps (scene, near), for the per-frame copy.
    shadow_static_tex: [wgpu::Texture; 2],
    shadow_tex: [wgpu::Texture; 2],
    /// Key each cascade's static layer (with trees: its base layer) was rendered with.
    shadow_key: [Option<ShadowKey>; 2],
    /// With trees, the static casters other than bark (terrain, rocks, walls) are cached one level lower, in these
    /// textures (created with the first trees): the bark LOD follows the camera, and redrawing every wall brick
    /// whenever one tree changed LOD cost ~18 ms on a 220k-brick scene (ADR-098). The static layer is then a copy of
    /// this base plus the bark.
    shadow_base: Option<[(wgpu::Texture, wgpu::TextureView); 2]>,
    /// Base key and bark LOD signature each cascade's static layer was built from (trees only).
    shadow_bark: [Option<(ShadowKey, u64)>; 2],
    /// Occlusion depth pyramid of a cascade's static casters (ADR-098), shared by both cascades: all levels, and one
    /// view per level.
    shadow_hzb: (wgpu::TextureView, Vec<wgpu::TextureView>),
    /// Depth-pyramid parameters (hzb.wgsl): [camera (reversed Z), sun cascade (depth negated)].
    hzb_params: [wgpu::Buffer; 2],
    /// Direction toward the sun each cascade renders with: it follows the real sun in steps of ~half a texel of
    /// shadow motion for an 8 m caster, so a running day does not re-render every frame.
    shadow_sun: [Option<Vec3>; 2],
    /// Bumped whenever static shadow casters change (meshes, rock drape, trees, shaders).
    static_gen: u64,
    /// Inputs `sky_buf` was computed from (sun, sky colours as bits; shader generation).
    sky_key: Option<([u32; 16], u64)>,
    /// Point sampler for gathering depth (a depth texture cannot take the filtering sampler).
    s_point: wgpu::Sampler,
    /// Frame uniforms with the near cascade as `sun_view_proj` (the shadow shaders render it unchanged).
    uniforms_near: wgpu::Buffer,
    s_linear: wgpu::Sampler,
    s_shadow: wgpu::Sampler,
    /// À-trous step sizes (1, 2, 4) as tiny uniform buffers.
    filter_steps: [wgpu::Buffer; 3],
    scene: Option<SceneGpu>,
    profiler: Option<GpuProfiler>,
    brush: Option<[f32; 3]>,
    rocks: Option<RockGpu>,
    /// Boulders (ADR-089): placed rocks and cliff boulders (vertices, indices, index count).
    boulders: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
    /// Brick walls (G7, ADR-097 am. 16-17): instances of the shared block library (`block_lib`), one slot per brick
    /// (the wall tool rewrites only the slots that change).
    walls: Option<WallInst>,
    /// The shared hand-cut block library (`gouache_buildings::brick_wall::block_library`).
    block_lib: wgpu::Buffer,
    /// The indexed block for the shadow passes (ADR-098, `brick_wall::indexed_block`): corner slots and the
    /// [unmirrored, mirrored] index lists.
    block_corners: wgpu::Buffer,
    block_idx: [wgpu::Buffer; 2],
    grass: Option<GrassGpu>,
    /// Rock cover per terrain sample (u32 mm of rock surface above the ground, atomic max), written by the rock drape
    /// and read by the grass spawn: grass grows right up to the visible rock (ADR-023). Sized to the terrain grid.
    rock_cover: wgpu::Buffer,
    rock_cover_n: u32,
    /// Wind clock: advances only while frames are not accumulating (still frames keep the grass still).
    wind_time: f32,
    /// World wind state of the previous frame (dir xy, strength, time) for foliage motion vectors (ADR-048).
    wind_prev: Option<[f32; 4]>,
    /// Grass pushers this frame (x, y, z, radius), at most `MAX_PUSHERS`.
    pushers: Vec<[f32; 4]>,
    /// Time of the last push step (s) for its dt.
    push_time: Option<f32>,
    /// Trees (ADR-032): bark buffers + per-tree draw ranges, leaf clusters, per-tree base/scale.
    trees: Option<TreeGpu>,
    /// Water surfaces (ADR-058): flat planes at each body's level.
    water: Option<WaterGpu>,
    /// Baked leaf mask atlas (leaf_atlas.wgsl, ADR-039).
    leaf_atlas: wgpu::TextureView,
    /// Uniform buffer with the foliage wind, season and push window for canopies, water plants and the water
    /// (written every frame; the grass has its own).
    canopy_uniforms: wgpu::Buffer,
    /// Stand-in push field (one zero texel) for passes that read it when there is no grass.
    push_none: wgpu::TextureView,
    /// Grass disturbances queued for the next frame (x, z, radius, kick), at most `MAX_PUSHERS` (ADR-030).
    impulses: Vec<[f32; 4]>,
    frame_index: u32,
    accum: u32,
    gi_cursor: u32,
    prev_vp: Mat4,
    last_cam: Option<CameraSpec>,
}

fn tex2d(
    device: &wgpu::Device,
    label: &str,
    w: u32,
    h: u32,
    f: wgpu::TextureFormat,
    u: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: f,
        usage: u,
        view_formats: &[],
    })
}

fn view(t: &wgpu::Texture) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor::default())
}

/// Packed G-buffer normal + material tag (octahedral 12+12 bits in rgb, tag in a; common.wgsl `gb_pack`, ADR-054).
const GB_NORMAL: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Motion target: previous − current uv; cleared to MOTION_NONE (common.wgsl) = camera reprojection (ADR-054).
const GB_MOTION: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const MOTION_NONE: f64 = 1000.0;

/// G-buffer colour targets: albedo, normal + material, motion (ADR-052). Static geometry leaves the motion target at
/// its clear value (a = 0: camera reprojection); swaying grass and flowers write their motion in the same draw.
const GB_STATIC: [Option<wgpu::ColorTargetState>; 3] = [
    Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    }),
    Some(wgpu::ColorTargetState { format: GB_NORMAL, blend: None, write_mask: wgpu::ColorWrites::ALL }),
    Some(wgpu::ColorTargetState { format: GB_MOTION, blend: None, write_mask: wgpu::ColorWrites::empty() }),
];
const GB_MOVING: [Option<wgpu::ColorTargetState>; 3] = [
    Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    }),
    Some(wgpu::ColorTargetState { format: GB_NORMAL, blend: None, write_mask: wgpu::ColorWrites::ALL }),
    Some(wgpu::ColorTargetState { format: GB_MOTION, blend: None, write_mask: wgpu::ColorWrites::ALL }),
];

/// What a cascade's cached static shadow layer depends on (ADR-044).
#[derive(Clone, Copy, PartialEq)]
struct ShadowKey {
    /// Cascade view-projection (sun direction, centre, extent).
    view_proj: [f32; 16],
    /// `Renderer::static_gen` when rendered.
    generation: u64,
    /// Whether animated casters draw on top: the layer then lives in the static texture, else in the live map.
    layered: bool,
}

/// Rock grid vertices per terrain cell edge: steep faces stretch one XZ step over a lot of surface, and the
/// rounded rim between a slab and its crack needs several samples there (fewer leaves stair-step teeth).
const ROCK_SUBDIV: u32 = 6;
/// Terrain cells per rock tile edge. Only tiles that contain rock get vertices (sparse grid).
const ROCK_TILE_CELLS: u32 = 16;
/// Quads / vertices per rock tile edge.
const ROCK_TILE_QUADS: u32 = ROCK_TILE_CELLS * ROCK_SUBDIV;
const ROCK_TILE_VERTS: u32 = ROCK_TILE_QUADS + 1;
/// Stored vertices per tile side: the tile plus a one-vertex apron (positions only) for the normal pass.
const ROCK_TILE_STRIDE: u32 = ROCK_TILE_VERTS + 2;
/// Mask amount above which a tile carries rock geometry.
const ROCK_TILE_THRESHOLD: f32 = 0.02;

/// Rock drape uniforms (must match `RockUniforms` in rocks_drape.wgsl).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct RockUniforms {
    grid: [f32; 4],
    rgrid: [f32; 4],
    shape: [f32; 4],
    cells: [f32; 4],
    misc: [f32; 4],
    color: [f32; 4],
    dust: [f32; 4],
    form: [f32; 4],
    gap: [f32; 4],
}

/// GPU resources of the rock surface (ADR-015 rev 3): a displaced vertex grid over the rock zone, allocated in
/// tiles only where the mask has rock.
struct RockGpu {
    /// Vertices of the active tiles (`ROCK_TILE_VERTS`² each, tile-major).
    out: wgpu::Buffer,
    /// Active tile coordinates (tx | tz << 16), indexing `out` in order.
    tiles: wgpu::Buffer,
    /// Capacity of `out` / `tiles` in tiles.
    tile_cap: u32,
    /// Active tiles (CPU copy, compared on updates).
    active: Vec<u32>,
    /// Tiles per side over the rock zone.
    tiles_per_side: u32,
    /// Index buffer: one block per active tile (tile-local indices, drawn with a base vertex), written on the GPU.
    index: wgpu::Buffer,
    index_count: u32,
    /// Rock zone origin (x, z) and vertex spacing.
    rgrid: [f32; 3],
    /// Terrain grid sample offset of the rock zone origin.
    zone0: [u32; 2],
    /// CPU mirror of the mask amount (decides the active tiles).
    amount: Vec<f32>,
    /// CPU mirror of the surface warp (ADR-090), in grid samples: tiles activate where their vertices land.
    warp: Vec<[f32; 2]>,
    warp_tex: wgpu::Texture,
    warp_view: wgpu::TextureView,
    n: u32,
    grid: [f32; 3],
    height: wgpu::Texture,
    mask: wgpu::Texture,
    height_view: wgpu::TextureView,
    mask_view: wgpu::TextureView,
    uniforms: wgpu::Buffer,
    /// Inputs changed since the last drape.
    dirty: std::cell::Cell<bool>,
    /// Look used for the last drape (re-drape when it changes).
    last_look: std::cell::Cell<Option<gouache_world::RockLook>>,
}

/// Grass uniforms (must match `GrassUniforms` in grass_common.wgsl).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GrassUniforms {
    grid: [f32; 4],
    area: [f32; 4],
    shape: [f32; 4],
    look: [f32; 4],
    wind: [f32; 4],
    lod: [f32; 4],
    flowers: [f32; 4],
    fsize: [f32; 4],
    wind2: [f32; 4],
    stride: [f32; 4],
    wind3: [f32; 4],
    push: [f32; 4],
    season: [f32; 4],
    /// Quality (ADR-046): x min blade spacing (px, 0 = off), y min shadow caster share, z wind line min width (px).
    quality: [f32; 4],
    /// Last frame's world wind (as `wind`): plants' previous bend for motion vectors (ADR-048).
    wind_prev: [f32; 4],
}

/// Push field uniforms (must match `PushUniforms` in grass_push.wgsl).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PushUniforms {
    area: [f32; 4],
    shift: [f32; 4],
    count: [f32; 4],
    pushers: [[f32; 4]; MAX_PUSHERS],
    impulses: [[f32; 4]; MAX_PUSHERS],
}

/// Shadow min-depth map sizes (texels per side): the 4096² cascades reduce by 4×4 blocks to the first, which halves
/// down the chain; the lighting's blocker search reads the last (ADR-025).
const SHADOW_MIN_CHAIN: [u32; 6] = [1024, 512, 256, 128, 64, 32];

/// Blade capacity (`PLANT_BYTES` each).
const GRASS_CAP: u32 = 400_000;
/// Leaf mask atlas size (leaf_mask.wgsl: 9 × 8 tiles of 64 px).
const LEAF_ATLAS: [u32; 2] = [9 * 64, 8 * 64];

/// Vertices per merged crown mass (canopy.wgsl MASS_CARDS × 6, ADR-038).
const MASS_VERTS: u32 = 26 * 6;
/// Vertices of one draw-list entry: a group of 6 leaf cards (canopy.wgsl `GROUP_CARDS`, ADR-098).
const CANOPY_GROUP_VERTS: u32 = 6 * 6;
/// Far grass tuft capacity (blades; two per tuft).
const TUFT_CAP: u32 = 240_000;
/// Far grass rings and base spacing (grass_spawn.wgsl TUFT_RINGS, TUFT_S0).
const TUFT_RINGS: u32 = 4;
const TUFT_S0: f32 = 0.35;
/// Flower capacity (`PLANT_BYTES` each).
const FLOWER_CAP: u32 = 60_000;
/// Size of one `Blade` / `Flower` record (grass_common.wgsl).
const PLANT_BYTES: u64 = 64;
/// Push field: texels per side and texel size (m): a 64 m window around the focus (ADR-021, ADR-030).
const PUSH_N: u32 = 256;
const PUSH_TEXEL: f32 = 0.25;
/// Maximum pushers per frame (grass_push.wgsl).
pub const MAX_PUSHERS: usize = 8;
/// Wind line slots (wind_lines.wgsl draws `lines × WIND_LINE_SLOTS` instances).
const WIND_LINE_SLOTS: u32 = 16;

/// GPU resources of the grass (ADR-017): the CPU grass field and heights, the per-frame blade list and its indirect
/// draw arguments.
struct GrassGpu {
    n: u32,
    grid: [f32; 3],
    height: wgpu::Texture,
    field: wgpu::Texture,
    height_view: wgpu::TextureView,
    field_view: wgpu::TextureView,
    /// Grass attributes per sample (RGBA8: height scale / GRASS_HEIGHT_MAX, moisture, dryness, path proximity).
    attr: wgpu::Texture,
    attr_view: wgpu::TextureView,
    /// Flowers brush layer per sample (R8: 128 + 127 × layer, ADR-096; `Heightfield::flower_rect`).
    bloom: wgpu::Texture,
    bloom_view: wgpu::TextureView,
    blades: wgpu::Buffer,
    args: wgpu::Buffer,
    /// Far blades (vertex LOD) and their indirect args.
    blades_far: wgpu::Buffer,
    args_far: wgpu::Buffer,
    /// Far grass tufts (crossed wide 2-segment blades, ADR-028) and their indirect args.
    tufts: wgpu::Buffer,
    args_tuft: wgpu::Buffer,
    flowers: wgpu::Buffer,
    fargs: wgpu::Buffer,
    uniforms: wgpu::Buffer,
    /// Push field ping-pong (rgba16float: displacement xy, velocity zw), its uniforms, which one is current, and the
    /// window origin in whole texels (scrolls with the focus).
    push: [wgpu::TextureView; 2],
    push_uniforms: wgpu::Buffer,
    push_cur: std::cell::Cell<usize>,
    push_origin: std::cell::Cell<Option<[i32; 2]>>,
}

/// Rock cover buffer for an `n`×`n` terrain grid (at least one word).
fn cover_buffer(d: &wgpu::Device, n: u32) -> wgpu::Buffer {
    d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rock_cover"),
        size: (u64::from(n) * u64::from(n)).max(1) * 4,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl TreeGpu {
    /// Bark indices to draw for tree `i` (ADR-037): trunk + main limbs when small on screen, + branches when
    /// medium, everything up close. `px_per_rad` = screen pixels per radian (resolution.y / fov).
    fn bark_range(
        &self,
        i: usize,
        full: &std::ops::Range<u32>,
        cam: Vec3,
        px_per_rad: f32,
    ) -> std::ops::Range<u32> {
        let (lod, height) = self.lods[i];
        let b = self.bases[i];
        let dist = (Vec3::new(b[0], b[1] + height * 0.5, b[2]) - cam).length().max(0.1);
        let px = height / dist * px_per_rad;
        let n = if px < 70.0 {
            lod[0]
        } else if px < 260.0 {
            lod[1]
        } else {
            lod[2]
        };
        full.start..full.start + n.min(full.end - full.start)
    }
}

/// GPU resources of the trees (ADR-032).
/// Water kinds with their own pipeline (ADR-094), in the mesh's draw order: surface, foam clumps, debris, fall bodies
/// (`water_body::bodies_mesh`: the translucent chutes first, bodies blended last).
const WATER_KINDS: usize = 4;

/// Pipeline slot of a water vertex's `kind` (`WaterMesh::extra[1]`; splashes are drawn from the overlay).
fn water_kind(kind: f32) -> usize {
    match kind {
        k if k < 0.5 => 0,
        k if k < 1.5 => 3,
        k if k < 3.0 => 1,
        _ => 2,
    }
}

/// Water surface buffers (ADR-058).
struct WaterGpu {
    vbuf: wgpu::Buffer,
    /// Triangles grouped by kind (each group in the mesh's order), drawn per kind.
    ibuf: wgpu::Buffer,
    ranges: [std::ops::Range<u32>; WATER_KINDS],
    /// Splash quads (`WaterMesh::overlay`), drawn with the splash pipeline.
    overlay: Option<(wgpu::Buffer, u32)>,
}

struct TreeGpu {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    /// Per tree: index range and base vertex (instance index = tree id).
    draws: Vec<(std::ops::Range<u32>, i32)>,
    /// Per tree: bark LOD index counts (indices sorted thickest-first) and height (m), ADR-037.
    lods: Vec<([u32; 3], f32)>,
    clusters: wgpu::Buffer,
    n_clusters: u32,
    /// Per-cluster frame state (canopy_prep.wgsl): two vec4 per cluster.
    cstate: wgpu::Buffer,
    /// Draw lists (near, mid, shadow) and their indirect args; merged crown masses (one per tree), ADR-038.
    lists: wgpu::Buffer,
    largs: wgpu::Buffer,
    masses: wgpu::Buffer,
    n_trees: u32,
    /// Fallen leaves (tree id in `species >> 8`).
    litter: wgpu::Buffer,
    n_litter: u32,
    /// Per tree: base xyz + scale (storage), and its CPU copy.
    anim: wgpu::Buffer,
    bases: Vec<[f32; 4]>,
}

/// Vertex and tile-list buffers for `cap` rock tiles.
fn rock_tile_buffers(d: &wgpu::Device, cap: u32) -> (wgpu::Buffer, wgpu::Buffer, wgpu::Buffer) {
    let verts = u64::from(cap) * u64::from(ROCK_TILE_STRIDE * ROCK_TILE_STRIDE);
    let out = d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rock_out"),
        size: verts * std::mem::size_of::<Vertex>() as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    let tiles = d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rock_tiles"),
        size: u64::from(cap) * 4,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // Indices are written by the normal pass: each quad picks its own diagonal (see rocks_normals.wgsl).
    let index = d.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rock_index"),
        size: u64::from(cap) * u64::from(ROCK_TILE_QUADS * ROCK_TILE_QUADS * 6) * 4,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDEX,
        mapped_at_creation: false,
    });
    (out, tiles, index)
}

impl RockGpu {
    /// Tiles whose samples (with a one-sample border) carry any rock, in row-major order.
    fn active_tiles(&self) -> Vec<u32> {
        let (n, c) = (self.n as i64, i64::from(ROCK_TILE_CELLS));
        let mut out = Vec::new();
        for tz in 0..self.tiles_per_side {
            for tx in 0..self.tiles_per_side {
                let x0 = i64::from(self.zone0[0]) + i64::from(tx) * c;
                let z0 = i64::from(self.zone0[1]) + i64::from(tz) * c;
                // Rock where the tile's vertices land (the surface warp moves them, ADR-090).
                let any = ((z0 - 1).max(0)..=(z0 + c + 1).min(n - 1)).any(|z| {
                    ((x0 - 1).max(0)..=(x0 + c + 1).min(n - 1)).any(|x| {
                        let o = self.warp.get((z * n + x) as usize).copied().unwrap_or([0.0; 2]);
                        let wx = (x as f32 + o[0]).round().clamp(0.0, (n - 1) as f32) as i64;
                        let wz = (z as f32 + o[1]).round().clamp(0.0, (n - 1) as f32) as i64;
                        self.amount[(wz * n + wx) as usize] > ROCK_TILE_THRESHOLD
                            || self.amount[(z * n + x) as usize] > ROCK_TILE_THRESHOLD
                    })
                });
                if any {
                    out.push(tx | (tz << 16));
                }
            }
        }
        out
    }
}

fn rows_f16(mask: &[[f32; 4]]) -> Vec<u16> {
    mask.iter().flat_map(|m| m.map(f32_to_f16)).collect()
}

impl Renderer {
    /// Create pipelines and targets.
    pub fn new(ctx: &GpuContext, settings: RenderSettings) -> Result<Self, RenderError> {
        let d = &ctx.device;
        let mut shaders = ShaderLibrary::new(ShaderLibrary::default_root());
        let pipes = Self::build_pipelines(d, &mut shaders)?;
        let (ow, oh) = settings.output.unwrap_or((settings.width, settings.height));
        let targets =
            Self::build_targets(d, settings.width, settings.height, ow, oh, lowres_dims(&settings).0, None);
        let uniforms = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sky_buf = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky_sh"),
            size: 16 * 10,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let exposure_buf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("exposure"),
            contents: bytemuck::cast_slice(&[-1.0f32, 0.0, 0.0, 0.0]),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let shadow = tex2d(
            d,
            "shadow",
            SHADOW_RES,
            SHADOW_RES,
            DEPTH,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
        );
        let shadow_near = tex2d(
            d,
            "shadow_near",
            SHADOW_RES,
            SHADOW_RES,
            DEPTH,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
        );
        // Min-depth chains (ADR-025/049): 1024² → 32², one mip-mapped texture per cascade.
        let shadow_min_tex = ["shadow_min", "shadow_min_near"].map(|label| {
            d.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: SHADOW_MIN_CHAIN[0],
                    height: SHADOW_MIN_CHAIN[0],
                    depth_or_array_layers: 1,
                },
                mip_level_count: SHADOW_MIN_CHAIN.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rg32Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        });
        let shadow_static_tex = ["shadow_static", "shadow_static_near"].map(|label| {
            tex2d(
                d,
                label,
                SHADOW_RES,
                SHADOW_RES,
                DEPTH,
                wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
            )
        });
        let uniforms_near = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame_near"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let s_linear = d.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let s_shadow = d.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow_cmp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let filter_steps = [1i32, 2, 4].map(|st| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("filter_step"),
                contents: bytemuck::cast_slice(&[st, 0, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        });
        let profiler = if settings.profile { GpuProfiler::new(d, &ctx.queue) } else { None };
        // Leaf mask atlas: baked once (ADR-039).
        let leaf_atlas = view(&tex2d(
            d,
            "leaf_atlas",
            LEAF_ATLAS[0],
            LEAF_ATLAS[1],
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        ));
        {
            let m = shaders.module(d, "leaf_atlas.wgsl")?;
            let pipe = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("leaf_atlas"),
                layout: None,
                module: &m,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("leaf_atlas"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&leaf_atlas),
                }],
            });
            let mut enc = d.create_command_encoder(&Default::default());
            {
                let mut p = enc.begin_compute_pass(&Default::default());
                p.set_pipeline(&pipe);
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(LEAF_ATLAS[0].div_ceil(8), LEAF_ATLAS[1].div_ceil(8), 1);
            }
            ctx.queue.submit([enc.finish()]);
        }
        let indexed = gouache_buildings::brick_wall::indexed_block();
        Ok(Self {
            brush: None,
            rocks: None,
            boulders: None,
            walls: None,
            block_lib: d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("block_lib"),
                contents: bytemuck::cast_slice(&gouache_buildings::brick_wall::block_library()),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            block_corners: d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("block_corners"),
                contents: bytemuck::cast_slice(&indexed.corners),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            block_idx: indexed.indices.each_ref().map(|ix| {
                let mut ix = ix.clone();
                // Buffer sizes are multiples of 4 bytes.
                if ix.len() % 2 == 1 {
                    ix.push(0);
                }
                d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("block_idx"),
                    contents: bytemuck::cast_slice(&ix),
                    usage: wgpu::BufferUsages::INDEX,
                })
            }),
            grass: None,
            wind_time: 0.0,
            wind_prev: None,
            pushers: Vec::new(),
            push_time: None,
            impulses: Vec::new(),
            trees: None,
            water: None,
            leaf_atlas,
            canopy_uniforms: d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("canopy_uniforms"),
                size: std::mem::size_of::<GrassUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            push_none: view(&tex2d(
                d,
                "push_none",
                1,
                1,
                wgpu::TextureFormat::Rgba16Float,
                wgpu::TextureUsages::TEXTURE_BINDING,
            )),
            rock_cover: cover_buffer(d, 0),
            rock_cover_n: 0,
            profiler,
            filter_steps,
            settings,
            shaders,
            pipes,
            targets,
            uniforms,
            sky_buf,
            exposure_buf,
            shadow_view: view(&shadow),
            shadow_near_view: view(&shadow_near),
            shadow_static: shadow_static_tex.each_ref().map(view),
            shadow_static_tex,
            shadow_tex: [shadow, shadow_near],
            shadow_key: [None, None],
            shadow_base: None,
            shadow_bark: [None, None],
            shadow_hzb: {
                let t = d.create_texture(&wgpu::TextureDescriptor {
                    label: Some("shadow_hzb"),
                    size: wgpu::Extent3d {
                        width: SHADOW_RES / 2,
                        height: SHADOW_RES / 2,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: SHADOW_HZB_LEVELS,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R32Float,
                    usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let mips = (0..SHADOW_HZB_LEVELS)
                    .map(|k| {
                        t.create_view(&wgpu::TextureViewDescriptor {
                            base_mip_level: k,
                            mip_level_count: Some(1),
                            ..Default::default()
                        })
                    })
                    .collect();
                (view(&t), mips)
            },
            hzb_params: [1.0f32, -1.0].map(|sign| {
                d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("hzb_params"),
                    contents: bytemuck::cast_slice(&[sign, 0.0, 0.0, 0.0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                })
            }),
            shadow_sun: [None, None],
            static_gen: 0,
            sky_key: None,
            s_point: d.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("point"),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                ..Default::default()
            }),
            shadow_min_view: shadow_min_tex.each_ref().map(|t| {
                (0..SHADOW_MIN_CHAIN.len() as u32)
                    .map(|k| {
                        t.create_view(&wgpu::TextureViewDescriptor {
                            base_mip_level: k,
                            mip_level_count: Some(1),
                            ..Default::default()
                        })
                    })
                    .collect()
            }),
            shadow_min_full: shadow_min_tex.each_ref().map(view),
            uniforms_near,
            s_linear,
            s_shadow,
            scene: None,
            frame_index: 0,
            accum: 0,
            gi_cursor: 0,
            prev_vp: Mat4::IDENTITY,
            last_cam: None,
        })
    }

    /// Targets at the internal resolution `w`×`h`, except the TAA history, bloom and LDR output at `ow`×`oh`.
    /// `reuse`: previous targets whose output-resolution part is kept when its size matches (the TAA history then
    /// survives an internal-resolution change).
    fn build_targets(
        d: &wgpu::Device,
        w: u32,
        h: u32,
        ow: u32,
        oh: u32,
        (hw, hh): (u32, u32),
        reuse: Option<Targets>,
    ) -> Targets {
        use wgpu::TextureUsages as U;
        let rt = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let st = U::STORAGE_BINDING | U::TEXTURE_BINDING;
        let out = match reuse.filter(|o| o.out_size == (ow, oh)) {
            Some(o) => OutTargets {
                hist: o.hist,
                bloom_down: o.bloom_down,
                bloom_up: o.bloom_up,
                bloom_sizes: o.bloom_sizes,
                ldr: o.ldr,
                ldr_view: o.ldr_view,
            },
            None => {
                let ldr = tex2d(
                    d,
                    "ldr",
                    ow,
                    oh,
                    wgpu::TextureFormat::Rgba8Unorm,
                    U::STORAGE_BINDING | U::COPY_SRC | U::TEXTURE_BINDING | U::RENDER_ATTACHMENT,
                );
                let bloom_sizes: Vec<(u32, u32)> =
                    (1..=BLOOM_LEVELS).map(|i| ((ow >> i).max(1), (oh >> i).max(1))).collect();
                let bloom_tex = |label: &str, (bw, bh): (u32, u32)| view(&tex2d(d, label, bw, bh, HDR, st));
                OutTargets {
                    bloom_down: bloom_sizes.iter().map(|&s| bloom_tex("bloom_down", s)).collect(),
                    bloom_up: bloom_sizes[..BLOOM_LEVELS as usize - 1]
                        .iter()
                        .map(|&s| bloom_tex("bloom_up", s))
                        .collect(),
                    bloom_sizes,
                    hist: [
                        view(&tex2d(d, "hist0", ow, oh, HDR, st)),
                        view(&tex2d(d, "hist1", ow, oh, HDR, st)),
                    ],
                    ldr_view: view(&ldr),
                    ldr,
                }
            }
        };
        let half = |label: &str, f: wgpu::TextureFormat| view(&tex2d(d, label, hw, hh, f, st));
        let r32 = wgpu::TextureFormat::R32Float;
        let (zw, zh) = (w.div_ceil(2), h.div_ceil(2));
        let hzb_levels = 32 - zw.max(zh).leading_zeros();
        let hzb_tex = d.create_texture(&wgpu::TextureDescriptor {
            label: Some("hzb"),
            size: wgpu::Extent3d { width: zw, height: zh, depth_or_array_layers: 1 },
            mip_level_count: hzb_levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: r32,
            usage: st,
            view_formats: &[],
        });
        Targets {
            hzb: view(&hzb_tex),
            hzb_mips: (0..hzb_levels)
                .map(|k| {
                    hzb_tex.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: k,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect(),
            bloom_down: out.bloom_down,
            bloom_up: out.bloom_up,
            bloom_sizes: out.bloom_sizes,
            radiance: view(&tex2d(d, "radiance", w, h, HDR, st)),
            gi_raw: half("gi_raw", HDR),
            gi_hist: [half("gi_hist0", HDR), half("gi_hist1", HDR)],
            gi_hdepth: [half("gi_hdepth0", r32), half("gi_hdepth1", r32)],
            gi_filt: [half("gi_filt0", HDR), half("gi_filt1", HDR)],
            gi_geo: half("gi_geo", HDR),
            depth: view(&tex2d(d, "depth", w, h, DEPTH, rt)),
            // Sampled by the reflection passes (ADR-094 am. 2).
            water_depth: view(&tex2d(d, "water_depth", w, h, DEPTH, rt)),
            water_req: view(&tex2d(d, "water_req", w, h, HDR, rt)),
            water_refl: view(&tex2d(d, "water_refl", w.div_ceil(2), h.div_ceil(2), HDR, st)),
            albedo: view(&tex2d(d, "albedo", w, h, wgpu::TextureFormat::Rgba8UnormSrgb, rt)),
            normal: view(&tex2d(d, "normal", w, h, GB_NORMAL, rt)),
            ao: half("ao", HDR),
            ao_filt: half("ao_filt", HDR),
            ao_acc: [half("ao_acc0", HDR), half("ao_acc1", HDR)],
            ao_hd: [
                half("ao_hd0", wgpu::TextureFormat::Rg32Float),
                half("ao_hd1", wgpu::TextureFormat::Rg32Float),
            ],
            velocity: view(&tex2d(d, "velocity", w, h, GB_MOTION, rt)),
            sun_raw: view(&tex2d(d, "sun_raw", w, h, r32, st)),
            sun: view(&tex2d(d, "sun", w, h, r32, st)),
            // Render attachment too: the water pass draws over the lit image (ADR-058).
            hdr: view(&tex2d(d, "hdr", w, h, HDR, st | U::RENDER_ATTACHMENT)),
            hist: out.hist,
            ldr_view: out.ldr_view,
            ldr: out.ldr,
            out_size: (ow, oh),
        }
    }

    fn build_pipelines(d: &wgpu::Device, lib: &mut ShaderLibrary) -> Result<Pipelines, RenderError> {
        lib.reset();
        let compute_at = |lib: &mut ShaderLibrary,
                          name: &str,
                          entry: &str|
         -> Result<wgpu::ComputePipeline, RenderError> {
            let m = lib.module(d, name)?;
            Ok(d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: None,
                module: &m,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            }))
        };
        let compute = |lib: &mut ShaderLibrary, name: &str| compute_at(lib, name, "main");
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Unorm8x4, 3 => Unorm8x4],
        };
        let shadow_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        let gm = lib.module(d, "gbuffer.wgsl")?;
        let gbuffer_rock = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer_rock"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &gm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &gm,
                entry_point: Some("fs_rock"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let gbuffer_tree = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer_tree"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &gm,
                entry_point: Some("vs_tree"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &gm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let gbuffer = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &gm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &gm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let sm = lib.module(d, "shadow.wgsl")?;
        let shadow_tree = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_tree"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &sm,
                entry_point: Some("vs_tree"),
                compilation_options: Default::default(),
                buffers: &[Some(shadow_layout.clone())],
            },
            // No culling: thin and open geometry (terrain edges) must still cast.
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let bm = lib.module(d, "bricks.wgsl")?;
        let brick_gbuffer = |label, entry| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &bm,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &bm,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &GB_STATIC,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let gbuffer_brick = brick_gbuffer("gbuffer_brick", "vs");
        let gbuffer_brick_far = brick_gbuffer("gbuffer_brick_far", "vs_far");
        let brick_shadow = |label, entry| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &bm,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                // Bricks are closed: only the faces towards the sun cast.
                primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
                }),
                multisample: Default::default(),
                fragment: None,
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow_brick = brick_shadow("shadow_brick", "vs_shadow");
        let shadow_brick_far = brick_shadow("shadow_brick_far", "vs_shadow_far");
        let shadow_brick_idx = [
            brick_shadow("shadow_brick_idx", "vs_shadow_idx"),
            brick_shadow("shadow_brick_idx_mirrored", "vs_shadow_idx_mirrored"),
        ];
        let brick_cull_early = compute_at(lib, "bricks_cull.wgsl", "main_early")?;
        let brick_cull_late = compute_at(lib, "bricks_cull.wgsl", "main_late")?;
        let shadow = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &sm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(shadow_layout)],
            },
            // No culling: thin and open geometry (terrain edges) must still cast.
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let plm = lib.module(d, "plants.wgsl")?;
        let gbuffer_plant = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer_plant"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &plm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            // Leaf blades are single strips: both faces (the fragment flips the normal).
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &plm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_MOVING,
            }),
            multiview_mask: None,
            cache: None,
        });
        let shadow_plant = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_plant"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &plm,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let grm = lib.module(d, "grass.wgsl")?;
        let grass = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grass"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &grm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            // Blades are thin two-sided strips.
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &grm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_MOVING,
            }),
            multiview_mask: None,
            cache: None,
        });
        let grass_far = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grass_far"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &grm,
                entry_point: Some("vs_far"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            // Blades are thin two-sided strips.
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &grm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_MOVING,
            }),
            multiview_mask: None,
            cache: None,
        });
        let grass_shadow = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grass_shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &grm,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let fm = lib.module(d, "flowers.wgsl")?;
        let gsm = lib.module(d, "grass_spawn.wgsl")?;
        let flower_spawn = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("flower_spawn"),
            layout: None,
            module: &gsm,
            entry_point: Some("spawn_flowers"),
            compilation_options: Default::default(),
            cache: None,
        });
        let tuft_spawn = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("tuft_spawn"),
            layout: None,
            module: &gsm,
            entry_point: Some("spawn_tufts"),
            compilation_options: Default::default(),
            cache: None,
        });
        let flowers = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("flowers"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &fm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_MOVING,
            }),
            multiview_mask: None,
            cache: None,
        });
        let grass_far_shadow = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grass_far_shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &grm,
                entry_point: Some("vs_shadow_far"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let flower_shadow = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("flower_shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &fm,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let wlm = lib.module(d, "wind_lines.wgsl")?;
        let wind_lines = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("wind_lines"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &wlm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &wlm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let wm = lib.module(d, "water.wgsl")?;
        // One explicit layout for every water pipeline (ADR-094): the kinds share a bind group (derived layouts are
        // exclusive to their pipeline). Bindings as in water.wgsl.
        let water_layout = {
            use wgpu::{BindingType as B, TextureSampleType as T, TextureViewDimension as V};
            let tex =
                |sample_type, view_dimension| B::Texture { sample_type, view_dimension, multisampled: false };
            let float = T::Float { filterable: true };
            let uniform = B::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            };
            let storage = B::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            };
            let types = [
                uniform,
                tex(T::Depth, V::D2),
                tex(float, V::D2),
                tex(float, V::D2),
                tex(float, V::D3),
                tex(float, V::D3),
                B::Sampler(wgpu::SamplerBindingType::Filtering),
                tex(T::Depth, V::D2),
                B::Sampler(wgpu::SamplerBindingType::Comparison),
                storage,
                storage,
                uniform,
                tex(float, V::D2),
            ];
            let entries: Vec<wgpu::BindGroupLayoutEntry> = types
                .into_iter()
                .enumerate()
                .map(|(i, ty)| wgpu::BindGroupLayoutEntry {
                    binding: i as u32,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty,
                    count: None,
                })
                .collect();
            d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("water"),
                entries: &entries,
            })
        };
        let water_pl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("water"),
            bind_group_layouts: &[Some(&water_layout)],
            immediate_size: 0,
        });
        // `splash`: drops blended over the water, hidden by water in front of them (a fall body), never hiding anything
        // themselves (no depth or motion writes). The others write the water depth (their layers sort among
        // themselves, reversed Z) and their motion; chutes are translucent over what is behind them (ADR-079), fall
        // bodies composite what they refract themselves (ADR-080).
        let water_pipe = |label: &str, fs: &str, splash: bool| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&water_pl),
                vertex: wgpu::VertexState {
                    module: &wm,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    // Position, normal, flow ([dir × speed xz, speed, foam]), extra ([fall progress, kind]), aux
                    // (fall bodies, ADR-080); `WaterMesh::interleaved`.
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x3,
                            1 => Float32x3,
                            2 => Float32x4,
                            3 => Float32x2,
                            4 => Float32x4
                        ],
                    })],
                },
                primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
                // Depth-tested in the shader against the opaque scene (it also reads that depth).
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!splash),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &wm,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(wgpu::ColorTargetState {
                            format: HDR,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
                        Some(wgpu::ColorTargetState {
                            format: GB_MOTION,
                            blend: None,
                            write_mask: if splash {
                                wgpu::ColorWrites::empty()
                            } else {
                                wgpu::ColorWrites::ALL
                            },
                        }),
                        // Reflection request (ADR-094 am. 2): the nearest water layer's (zero but on the surface).
                        Some(wgpu::ColorTargetState {
                            format: HDR,
                            blend: None,
                            write_mask: if splash {
                                wgpu::ColorWrites::empty()
                            } else {
                                wgpu::ColorWrites::ALL
                            },
                        }),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let water = [
            water_pipe("water", "fs", false),
            water_pipe("water_clump", "fs_clump", false),
            water_pipe("water_debris", "fs_debris", false),
            water_pipe("water_fall", "fs_fall", false),
        ];
        let splash = water_pipe("splash", "fs_splash", true);
        let wcm = lib.module(d, "water_comp.wgsl")?;
        let water_comp = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("water_comp"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &wcm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &wcm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                // Added to the image (the water pass already blended everything else).
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::REPLACE,
                    }),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let cm = lib.module(d, "canopy.wgsl")?;
        let canopy = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let canopy_mid = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy_mid"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs_mid"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let canopy_mass = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy_mass"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs_mass"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let canopy_litter = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy_litter"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs_litter"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let canopy_fall = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy_fall"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs_fall"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cm,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &GB_STATIC,
            }),
            multiview_mask: None,
            cache: None,
        });
        let canopy_shadow = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy_shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            // Depth only: hexagon cards, no alpha test (ADR-042).
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        let canopy_mass_shadow = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("canopy_mass_shadow"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &cm,
                entry_point: Some("vs_mass_shadow"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            // Depth only: hexagon cards, no alpha test (ADR-042).
            fragment: None,
            multiview_mask: None,
            cache: None,
        });
        Ok(Pipelines {
            canopy_mid,
            canopy_mass,
            canopy_mass_shadow,
            canopy_prep: compute(lib, "canopy_prep.wgsl")?,
            canopy_litter,
            canopy_fall,
            gbuffer_tree,
            shadow_tree,
            gbuffer_brick,
            gbuffer_brick_far,
            shadow_brick,
            shadow_brick_far,
            shadow_brick_idx,
            brick_cull_early,
            brick_cull_late,
            hzb: compute(lib, "hzb.wgsl")?,
            hzb_halve: compute(lib, "hzb_halve.wgsl")?,
            gbuffer_plant,
            shadow_plant,
            canopy,
            canopy_shadow,
            tuft_spawn,
            grass_push: compute(lib, "grass_push.wgsl")?,
            wind_lines,
            water,
            splash,
            water_refl: compute(lib, "water_refl.wgsl")?,
            water_comp,
            flower_spawn,
            flowers,
            flower_shadow,
            grass_spawn: compute(lib, "grass_spawn.wgsl")?,
            grass,
            grass_shadow,
            grass_far_shadow,
            grass_far,
            sky_sh: compute(lib, "sky_sh.wgsl")?,
            shadow,
            gbuffer,
            gbuffer_rock,
            rocks_drape: compute(lib, "rocks_drape.wgsl")?,
            rocks_normals: compute(lib, "rocks_normals.wgsl")?,
            gi_update: compute(lib, "gi_update.wgsl")?,
            shadow_reduce: compute(lib, "shadow_reduce.wgsl")?,
            shadow_halve: compute(lib, "shadow_halve.wgsl")?,
            ssao: compute(lib, "ssao.wgsl")?,
            ao_filter: compute(lib, "ao_filter.wgsl")?,
            ao_temporal: compute(lib, "ao_temporal.wgsl")?,
            sun_shadow: compute(lib, "sun_shadow.wgsl")?,
            shadow_filter: compute(lib, "shadow_filter.wgsl")?,
            lighting: compute(lib, "lighting.wgsl")?,
            accumulate: compute(lib, "accumulate.wgsl")?,
            accumulate_up: {
                let m = lib.module(d, "accumulate.wgsl")?;
                d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("accumulate_up"),
                    layout: None,
                    module: &m,
                    entry_point: Some("main_up"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            },
            tonemap: compute(lib, "tonemap.wgsl")?,
            ssgi_trace: compute(lib, "ssgi_trace.wgsl")?,
            ssgi_temporal: compute(lib, "ssgi_temporal.wgsl")?,
            ssgi_filter: compute(lib, "ssgi_filter.wgsl")?,
            bloom_down: compute(lib, "bloom_down.wgsl")?,
            bloom_up: compute(lib, "bloom_up.wgsl")?,
            exposure_reduce: compute(lib, "exposure_reduce.wgsl")?,
            half_geo: compute(lib, "half_geo.wgsl")?,
        })
    }

    /// Rebuild pipelines if any WGSL changed on disk. Errors keep the old pipelines.
    pub fn hot_reload(&mut self, ctx: &GpuContext) -> Result<bool, RenderError> {
        if !self.shaders.changed() {
            return Ok(false);
        }
        let p = Self::build_pipelines(&ctx.device, &mut self.shaders)?;
        self.pipes = p;
        self.static_gen += 1;
        self.accum = 0;
        Ok(true)
    }

    /// Load every shader from `root` instead (perf ablations: `bench` with `GOUACHE_BENCH_VARIANTS`). Errors keep
    /// the old shaders.
    pub fn set_shader_root(&mut self, ctx: &GpuContext, root: &std::path::Path) -> Result<(), RenderError> {
        let mut lib = ShaderLibrary::new(root);
        self.pipes = Self::build_pipelines(&ctx.device, &mut lib)?;
        self.shaders = lib;
        self.static_gen += 1;
        self.accum = 0;
        Ok(())
    }

    /// Current quality settings.
    pub fn quality(&self) -> Quality {
        self.settings.quality
    }

    /// Change the quality settings (takes effect next frame; temporal history keeps running). A new AO/GI
    /// resolution rebuilds the targets.
    pub fn set_quality(&mut self, ctx: &GpuContext, q: Quality) {
        let before = lowres_dims(&self.settings).0;
        self.settings.quality = q;
        if lowres_dims(&self.settings).0 != before {
            let (w, h) = self.size();
            let (ow, oh) = self.output_size();
            self.targets =
                Self::build_targets(&ctx.device, w, h, ow, oh, lowres_dims(&self.settings).0, None);
            self.accum = 0;
        }
    }

    /// Debug view.
    pub fn set_view(&mut self, view: ViewMode) {
        if self.settings.view != view {
            self.settings.view = view;
            self.accum = 0;
        }
    }

    /// Turn per-pass GPU timestamps on or off (read with `gpu_timings`; reading stalls, and profiling splits foliage
    /// and trees into extra passes). Returns false when the device has no timestamp queries.
    pub fn set_profiling(&mut self, ctx: &GpuContext, on: bool) -> bool {
        if on && self.profiler.is_none() {
            self.profiler = GpuProfiler::new(&ctx.device, &ctx.queue);
        } else if !on {
            self.profiler = None;
        }
        self.profiler.is_some() == on
    }

    /// Output size.
    pub fn size(&self) -> (u32, u32) {
        (self.settings.width, self.settings.height)
    }

    /// Resize render targets.
    pub fn resize(&mut self, ctx: &GpuContext, w: u32, h: u32) {
        self.settings.width = w.max(1);
        self.settings.height = h.max(1);
        self.settings.output = None;
        self.targets = Self::build_targets(
            &ctx.device,
            self.settings.width,
            self.settings.height,
            self.settings.width,
            self.settings.height,
            lowres_dims(&self.settings).0,
            None,
        );
        self.accum = 0;
    }

    /// Render at `w`×`h` and upscale temporally to `ow`×`oh` (ADR-050); equal sizes are plain TAA.
    /// When the output size is unchanged (only the render scale moved, e.g. dynamic resolution) the TAA history and
    /// accumulation carry over; the internal targets (and AO/GI histories) are rebuilt.
    pub fn resize_upscaled(&mut self, ctx: &GpuContext, w: u32, h: u32, ow: u32, oh: u32) {
        self.settings.width = w.max(1);
        self.settings.height = h.max(1);
        let out = (ow.max(self.settings.width), oh.max(self.settings.height));
        self.settings.output = (out != (self.settings.width, self.settings.height)).then_some(out);
        let keep = self.targets.out_size == out;
        let old =
            std::mem::replace(&mut self.targets, Self::build_targets(&ctx.device, 1, 1, 1, 1, (1, 1), None));
        self.targets = Self::build_targets(
            &ctx.device,
            self.settings.width,
            self.settings.height,
            out.0,
            out.1,
            lowres_dims(&self.settings).0,
            Some(old),
        );
        if !keep {
            self.accum = 0;
        }
    }

    /// Output size after TAA (the LDR image): the window size when upscaling temporally, else `size()`.
    pub fn output_size(&self) -> (u32, u32) {
        self.settings.output.unwrap_or((self.settings.width, self.settings.height))
    }

    /// Final LDR texture (rgba8unorm, display encoded) for presenting or reading back.
    pub fn output(&self) -> &wgpu::Texture {
        &self.targets.ldr
    }

    /// Final LDR view.
    pub fn output_view(&self) -> &wgpu::TextureView {
        &self.targets.ldr_view
    }

    /// Upload a GI volume and allocate its probe grid.
    fn build_volume_gpu(&self, ctx: &GpuContext, vol: &SceneVolume) -> GiVolume {
        let d = &ctx.device;
        // Probe grid spans the volume.
        let sp = self.settings.probe_spacing;
        let ext = Vec3::new(vol.dims[0] as f32, vol.dims[1] as f32, vol.dims[2] as f32) * vol.voxel;
        let pd = [
            ((ext.x / sp).ceil() as u32 + 1).max(2),
            ((ext.y / sp).ceil() as u32 + 1).max(2),
            ((ext.z / sp).ceil() as u32 + 1).max(2),
        ];
        let count = (pd[0] * pd[1] * pd[2]) as usize;
        let mut init = vec![[0f32; 16]; count];
        for p in &mut init {
            p[3] = -1.0; // uninitialised marker
        }
        let probes = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("probes"),
            contents: bytemuck::cast_slice(&init),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let vol_tex = |label: &str, format: wgpu::TextureFormat, bytes: &[u8], bpp: u32| {
            d.create_texture_with_data(
                &ctx.queue,
                &wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: vol.dims[0],
                        height: vol.dims[1],
                        depth_or_array_layers: vol.dims[2],
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                {
                    debug_assert_eq!(bytes.len() as u32, vol.dims[0] * vol.dims[1] * vol.dims[2] * bpp);
                    bytes
                },
            )
        };
        let sdf16: Vec<u16> = vol.sdf.iter().map(|&x| f32_to_f16(x)).collect();
        let sdf = vol_tex("sdf", wgpu::TextureFormat::R16Float, bytemuck::cast_slice(&sdf16), 2);
        let alb =
            vol_tex("vol_albedo", wgpu::TextureFormat::Rgba8Unorm, bytemuck::cast_slice(&vol.albedo), 4);
        GiVolume {
            probes,
            probe_dims: pd,
            probe_origin: vol.origin,
            vol_origin: vol.origin,
            vol_voxel: vol.voxel,
            vol_dims: vol.dims,
            sdf_view: view(&sdf),
            alb_view: view(&alb),
        }
    }

    /// Replace the GI volume (e.g. after terrain sculpting) without re-uploading meshes. Restarts GI history.
    pub fn set_volume(&mut self, ctx: &GpuContext, vol: &SceneVolume) {
        let gv = self.build_volume_gpu(ctx, vol);
        if let Some(scene) = &mut self.scene {
            scene.gi = gv;
        }
        self.accum = 0;
        self.gi_cursor = 0;
    }

    /// Overwrite vertices in place starting at `first` (index into the merged vertex buffer; the first mesh
    /// passed to `set_scene` starts at 0). Does not reset history: render the edit frames with `still = false`
    /// (TAA clamps the change) and call `reset_history` once the edit ends.
    pub fn update_vertices(&mut self, ctx: &GpuContext, first: u32, vertices: &[Vertex]) {
        self.static_gen += 1;
        if let Some(scene) = &self.scene {
            let offset = u64::from(first) * std::mem::size_of::<Vertex>() as u64;
            ctx.queue.write_buffer(&scene.vbuf, offset, bytemuck::cast_slice(vertices));
        }
    }

    /// Install the rock surface over `rect` (x0, z0, x1, z1) with its inputs: terrain heights and rock mask samples
    /// ([amount, path, shore, water]) on the terrain's `n`×`n` grid (origin, cell). Re-drapes on the next frame.
    pub fn set_rocks(
        &mut self,
        ctx: &GpuContext,
        rect: [f32; 4],
        grid: ([f32; 2], f32, u32),
        heights: &[f32],
        mask: &[[f32; 4]],
    ) {
        self.ensure_rock_cover(ctx, grid.2);
        let d = &ctx.device;
        let (origin, cell, n) = grid;
        let spacing = cell / ROCK_SUBDIV as f32;
        let tile_m = cell * ROCK_TILE_CELLS as f32;
        let tiles_per_side = ((rect[2] - rect[0]) / tile_m).ceil().max(1.0) as u32;
        let zone0 = [
            ((rect[0] - origin[0]) / cell).round().max(0.0) as u32,
            ((rect[1] - origin[1]) / cell).round().max(0.0) as u32,
        ];
        let tex = |label: &str, f: wgpu::TextureFormat| {
            tex2d(d, label, n, n, f, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST)
        };
        let height = tex("rock_height", wgpu::TextureFormat::R32Float);
        let mask_t = tex("rock_mask", wgpu::TextureFormat::Rgba16Float);
        let warp_t = tex("rock_field", wgpu::TextureFormat::Rgba32Float);
        ctx.queue.write_texture(
            warp_t.as_image_copy(),
            bytemuck::cast_slice(&vec![[0.0f32; 4]; (n * n) as usize]),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n * 16), rows_per_image: Some(n) },
            wgpu::Extent3d { width: n, height: n, depth_or_array_layers: 1 },
        );
        let uniforms = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rock_uniforms"),
            size: std::mem::size_of::<RockUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (out, tiles, index) = rock_tile_buffers(d, 1);
        self.rocks = Some(RockGpu {
            out,
            tiles,
            tile_cap: 1,
            active: Vec::new(),
            tiles_per_side,
            index,
            index_count: ROCK_TILE_QUADS * ROCK_TILE_QUADS * 6,
            rgrid: [origin[0] + zone0[0] as f32 * cell, origin[1] + zone0[1] as f32 * cell, spacing],
            zone0,
            amount: vec![0.0; (n * n) as usize],
            warp: vec![[0.0; 2]; (n * n) as usize],
            warp_view: view(&warp_t),
            warp_tex: warp_t,
            n,
            grid: [origin[0], origin[1], cell],
            height_view: view(&height),
            mask_view: view(&mask_t),
            height,
            mask: mask_t,
            uniforms,
            dirty: std::cell::Cell::new(true),
            last_look: std::cell::Cell::new(None),
        });
        self.update_rock_rows(ctx, 0, heights, mask);
    }

    /// Install the drape's field (`scene_build::rock_field`): per terrain sample [warp x, warp z, relief, 0]. The warp
    /// (ADR-090) moves where the drape samples the terrain, so steep faces get as many vertices as their real surface
    /// needs; the relief (ADR-091) is the height of the cliff, which sets how far rocks stand out.
    pub fn set_rock_field(&mut self, ctx: &GpuContext, warp: &[[f32; 4]]) {
        let Some(r) = &mut self.rocks else { return };
        let n = r.n;
        if warp.len() != (n * n) as usize {
            return;
        }
        ctx.queue.write_texture(
            r.warp_tex.as_image_copy(),
            bytemuck::cast_slice(warp),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n * 16), rows_per_image: Some(n) },
            wgpu::Extent3d { width: n, height: n, depth_or_array_layers: 1 },
        );
        let cell = r.grid[2];
        r.warp = warp.iter().map(|o| [o[0] / cell, o[1] / cell]).collect();
        r.dirty.set(true);
        let active = r.active_tiles();
        if active != r.active {
            if active.len() as u32 > r.tile_cap {
                r.tile_cap = (active.len() as u32).next_power_of_two();
                (r.out, r.tiles, r.index) = rock_tile_buffers(&ctx.device, r.tile_cap);
            }
            if !active.is_empty() {
                ctx.queue.write_buffer(&r.tiles, 0, bytemuck::cast_slice(&active));
            }
            r.active = active;
        }
    }

    /// Force a re-drape on the next frame (benchmarks: the worst case of continuous sculpting).
    pub fn touch_rocks(&self) {
        if let Some(r) = &self.rocks {
            r.dirty.set(true);
        }
    }

    /// Overwrite full-width grid rows starting at row `z0` (heights and mask samples, row-major).
    pub fn update_rock_rows(&mut self, ctx: &GpuContext, z0: u32, heights: &[f32], mask: &[[f32; 4]]) {
        let Some(n) = self.rocks.as_ref().map(|r| r.n) else { return };
        let rows = (heights.len() as u32 / n.max(1)).min(n.saturating_sub(z0));
        self.update_rock_rect(ctx, [0, z0, n, rows], heights, mask);
    }

    /// Overwrite a grid sub-rectangle [x0, z0, width, height] (row-major samples within it). Re-drapes next frame.
    pub fn update_rock_rect(&mut self, ctx: &GpuContext, rect: [u32; 4], heights: &[f32], mask: &[[f32; 4]]) {
        let Some(r) = &self.rocks else { return };
        let [x0, z0, w, h] = rect;
        let cells = (w * h) as usize;
        if w == 0 || h == 0 || x0 + w > r.n || z0 + h > r.n || heights.len() < cells || mask.len() < cells {
            return;
        }
        let write = |t: &wgpu::Texture, bytes: &[u8], bpp: u32| {
            ctx.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: t,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: x0, y: z0, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        };
        write(&r.height, bytemuck::cast_slice(&heights[..cells]), 4);
        write(&r.mask, bytemuck::cast_slice(&rows_f16(&mask[..cells])), 8);
        r.dirty.set(true);
        let Some(r) = &mut self.rocks else { return };
        for z in 0..h {
            for x in 0..w {
                r.amount[((z0 + z) * r.n + x0 + x) as usize] = mask[(z * w + x) as usize][0];
            }
        }
        let active = r.active_tiles();
        if active != r.active {
            if active.len() as u32 > r.tile_cap {
                r.tile_cap = (active.len() as u32).next_power_of_two();
                (r.out, r.tiles, r.index) = rock_tile_buffers(&ctx.device, r.tile_cap);
            }
            if !active.is_empty() {
                ctx.queue.write_buffer(&r.tiles, 0, bytemuck::cast_slice(&active));
            }
            r.active = active;
        }
    }

    /// Install the grass: terrain heights, the grass field (sRGB tint + density per sample, from
    /// `Heightfield::grass_grid`), the grass attributes (`Heightfield::grass_attrs`) and the flowers brush layer
    /// (`Heightfield::flower_rect`) on the terrain's `n`×`n` grid (origin, cell).
    pub fn set_grass(
        &mut self,
        ctx: &GpuContext,
        grid: ([f32; 2], f32, u32),
        heights: &[f32],
        field: &[[u8; 4]],
        attrs: &[[u8; 4]],
        bloom: &[u8],
    ) {
        self.ensure_rock_cover(ctx, grid.2);
        let d = &ctx.device;
        let (origin, cell, n) = grid;
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let height = tex2d(d, "grass_height", n, n, wgpu::TextureFormat::R32Float, usage);
        // sRGB format: the shader reads linear tint.
        let field_t = tex2d(d, "grass_field", n, n, wgpu::TextureFormat::Rgba8UnormSrgb, usage);
        let attr_t = tex2d(d, "grass_attr", n, n, wgpu::TextureFormat::Rgba8Unorm, usage);
        let bloom_t = tex2d(d, "grass_bloom", n, n, wgpu::TextureFormat::R8Unorm, usage);
        let blades = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_blades"),
            size: u64::from(GRASS_CAP) * PLANT_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let args = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_args"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let flowers = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("flowers"),
            size: u64::from(FLOWER_CAP) * PLANT_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let blades_far = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_blades_far"),
            size: u64::from(GRASS_CAP) * PLANT_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let args_far = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_args_far"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let tufts = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_tufts"),
            size: u64::from(TUFT_CAP) * PLANT_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let args_tuft = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_args_tuft"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let fargs = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("flower_args"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let uniforms = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_uniforms"),
            size: std::mem::size_of::<GrassUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let push_usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING;
        let push = [0, 1].map(|i| {
            view(&tex2d(
                d,
                if i == 0 { "grass_push_a" } else { "grass_push_b" },
                PUSH_N,
                PUSH_N,
                wgpu::TextureFormat::Rgba16Float,
                push_usage,
            ))
        });
        let push_uniforms = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_push_uniforms"),
            size: std::mem::size_of::<PushUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.grass = Some(GrassGpu {
            push,
            push_uniforms,
            push_cur: std::cell::Cell::new(0),
            push_origin: std::cell::Cell::new(None),
            n,
            grid: [origin[0], origin[1], cell],
            height_view: view(&height),
            field_view: view(&field_t),
            attr_view: view(&attr_t),
            attr: attr_t,
            bloom_view: view(&bloom_t),
            bloom: bloom_t,
            height,
            field: field_t,
            blades,
            args,
            blades_far,
            args_far,
            tufts,
            args_tuft,
            flowers,
            fargs,
            uniforms,
        });
        self.update_grass_rect(ctx, [0, 0, n, n], heights, field, attrs, bloom);
    }

    /// Overwrite a grid sub-rectangle [x0, z0, width, height] of the grass inputs (row-major within it).
    pub fn update_grass_rect(
        &mut self,
        ctx: &GpuContext,
        rect: [u32; 4],
        heights: &[f32],
        field: &[[u8; 4]],
        attrs: &[[u8; 4]],
        bloom: &[u8],
    ) {
        let Some(g) = &self.grass else { return };
        let [x0, z0, w, h] = rect;
        let cells = (w * h) as usize;
        if w == 0
            || h == 0
            || x0 + w > g.n
            || z0 + h > g.n
            || heights.len() < cells
            || field.len() < cells
            || attrs.len() < cells
            || bloom.len() < cells
        {
            return;
        }
        let write = |t: &wgpu::Texture, bytes: &[u8], bpp: u32| {
            ctx.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: t,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: x0, y: z0, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        };
        write(&g.height, bytemuck::cast_slice(&heights[..cells]), 4);
        write(&g.field, bytemuck::cast_slice(&field[..cells]), 4);
        write(&g.attr, bytemuck::cast_slice(&attrs[..cells]), 4);
        write(&g.bloom, &bloom[..cells], 1);
    }

    /// Set the foliage wind clock (s). It advances by itself only on non-still frames; documentation shots set it to
    /// show a moment of the gusts.
    pub fn set_wind_time(&mut self, t: f32) {
        self.wind_time = t;
    }

    /// (Re)create the rock cover buffer for an `n`×`n` terrain grid; a new buffer re-drapes the rocks to fill it.
    fn ensure_rock_cover(&mut self, ctx: &GpuContext, n: u32) {
        if self.rock_cover_n != n {
            self.rock_cover = cover_buffer(&ctx.device, n);
            self.rock_cover_n = n;
            if let Some(r) = &self.rocks {
                r.dirty.set(true);
            }
        }
    }

    /// Bodies that push the grass aside this frame (x, y, z, radius m; at most `MAX_PUSHERS`, extra ones ignored).
    /// The grass springs back once they leave (ADR-021).
    pub fn set_pushers(&mut self, pushers: &[[f32; 4]]) {
        self.pushers = pushers.iter().take(MAX_PUSHERS).copied().collect();
    }

    /// Install the boulders (ADR-089): placed rocks and cliff boulders, drawn with the rock material. Empty removes
    /// them.
    pub fn set_boulders(&mut self, ctx: &GpuContext, mesh: &MeshData) {
        self.static_gen += 1;
        if mesh.indices.is_empty() {
            self.boulders = None;
            return;
        }
        let init = |label, contents: &[u8], usage| {
            ctx.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        self.boulders = Some((
            init("boulder_v", bytemuck::cast_slice(&mesh.vertices), wgpu::BufferUsages::VERTEX),
            init("boulder_i", bytemuck::cast_slice(&mesh.indices), wgpu::BufferUsages::INDEX),
            mesh.indices.len() as u32,
        ));
    }

    /// Install the brick walls (G7, ADR-097; `gouache_buildings::brick_wall`), one slot each, in a buffer with room
    /// for `cap` slots (at least the bricks). Empty removes them.
    pub fn set_walls(&mut self, ctx: &GpuContext, bricks: &[BrickInstance], cap: usize) {
        self.static_gen += 1;
        if bricks.is_empty() {
            self.walls = None;
            return;
        }
        let w = self.walls.insert(WallInst::new(ctx, cap.max(bricks.len())));
        ctx.queue.write_buffer(&w.buf, 0, bytemuck::cast_slice(bricks));
        w.count = bricks.len() as u32;
    }

    /// Rewrite brick slots: each range is (first slot, instances); `count` slots are in use. Returns false (and
    /// changes nothing) when the buffer has no room for them: install with [`Self::set_walls`] then.
    pub fn update_walls(
        &mut self,
        ctx: &GpuContext,
        ranges: &[(u32, Vec<BrickInstance>)],
        count: u32,
    ) -> bool {
        let Some(w) = &mut self.walls else { return ranges.is_empty() && count == 0 };
        if count > w.cap || ranges.iter().any(|(s, b)| *s as usize + b.len() > w.cap as usize) {
            return false;
        }
        for (start, b) in ranges {
            let at = u64::from(*start) * std::mem::size_of::<BrickInstance>() as u64;
            ctx.queue.write_buffer(&w.buf, at, bytemuck::cast_slice(b));
        }
        w.count = count;
        self.static_gen += 1;
        true
    }

    /// Cull the bricks for pass `set` (0 camera, 1-2 sun cascades) whose frame uniforms are `ub`: fills each brick
    /// buffer's visible list and indirect draws (bricks_cull.wgsl). Recorded before that pass.
    fn cull_walls(
        &self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        set: usize,
        ub: &wgpu::BindingResource<'_>,
    ) {
        let walls: Vec<&WallInst> = self.walls.iter().filter(|w| w.count > 0).collect();
        if walls.is_empty() {
            return;
        }
        let (view, late) = (set % WALL_VIEWS, set >= WALL_VIEWS);
        let (mode, (width, height), lod, levels, hzb) = if view == 0 {
            (
                0u32,
                (self.settings.width as f32, self.settings.height as f32),
                BRICK_LOD_PX,
                self.targets.hzb_mips.len() as u32,
                &self.targets.hzb,
            )
        } else {
            (
                1,
                (SHADOW_RES as f32, SHADOW_RES as f32),
                BRICK_LOD_TEXELS,
                SHADOW_HZB_LEVELS,
                &self.shadow_hzb.0,
            )
        };
        for w in &walls {
            let c = &w.cull[set];
            let args: [u32; 8] = [BLOCK_TRIS * 3, 0, 0, 0, BOX_TRIS * 3, 0, 0, 0];
            ctx.queue.write_buffer(&c.args, 0, bytemuck::cast_slice(&args));
            let n = BLOCK_TRIS * 3;
            let args_idx: [u32; 10] = [n, 0, 0, 0, 0, n, 0, 0, 0, 0];
            ctx.queue.write_buffer(&c.args_idx, 0, bytemuck::cast_slice(&args_idx));
            let params: [u32; 8] =
                [mode, height.to_bits(), lod.to_bits(), w.count, width.to_bits(), levels, 0, 0];
            ctx.queue.write_buffer(&c.params, 0, bytemuck::cast_slice(&params));
        }
        let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("brick_cull"),
            timestamp_writes: None,
        });
        let pipe = if late { &self.pipes.brick_cull_late } else { &self.pipes.brick_cull_early };
        p.set_pipeline(pipe);
        for w in walls {
            let c = &w.cull[set];
            let mut res = vec![
                ub.clone(),
                c.params.as_entire_binding(),
                w.buf.as_entire_binding(),
                c.list.as_entire_binding(),
                c.args.as_entire_binding(),
                w.seen[view].as_entire_binding(),
            ];
            if late {
                res.push(wgpu::BindingResource::TextureView(hzb));
            }
            let mut entries: Vec<wgpu::BindGroupEntry<'_>> = res
                .into_iter()
                .enumerate()
                .map(|(i, resource)| wgpu::BindGroupEntry { binding: i as u32, resource })
                .collect();
            entries.push(wgpu::BindGroupEntry { binding: 7, resource: c.args_idx.as_entire_binding() });
            let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("brick_cull"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries,
            });
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(w.count.div_ceil(64), 1, 1);
        }
    }

    /// Build an occlusion depth pyramid (hzb.wgsl, ADR-098) of `depth` (`w`×`h`) into `mips` (level 0 half its
    /// size); `sun`: a cascade's depth (stored negated).
    fn build_hzb(
        &self,
        d: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        (w, h): (u32, u32),
        mips: &[wgpu::TextureView],
        sun: bool,
    ) {
        let mut p = enc
            .begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("hzb"), timestamp_writes: None });
        let (zw, zh) = (w.div_ceil(2), h.div_ceil(2));
        let bg = self.bind(
            d,
            &self.pipes.hzb.get_bind_group_layout(0),
            &[
                wgpu::BindingResource::TextureView(depth),
                wgpu::BindingResource::TextureView(&mips[0]),
                self.hzb_params[usize::from(sun)].as_entire_binding(),
            ],
        );
        p.set_pipeline(&self.pipes.hzb);
        p.set_bind_group(0, &bg, &[]);
        p.dispatch_workgroups(zw.div_ceil(8), zh.div_ceil(8), 1);
        p.set_pipeline(&self.pipes.hzb_halve);
        for k in 1..mips.len() {
            let (lw, lh) = ((zw >> k).max(1), (zh >> k).max(1));
            let bg = self.bind(
                d,
                &self.pipes.hzb_halve.get_bind_group_layout(0),
                &[
                    wgpu::BindingResource::TextureView(&mips[k - 1]),
                    wgpu::BindingResource::TextureView(&mips[k]),
                ],
            );
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(lw.div_ceil(8), lh.div_ceil(8), 1);
        }
    }

    /// Draw the bricks culled for pass `set`: near ones with `pipes[0]` (the block), far ones with `pipes[1]` (the
    /// box); group 0 of both is (frame uniforms `ub`, library, bricks, visible list).
    fn draw_walls<'a>(
        &self,
        d: &wgpu::Device,
        p: &mut wgpu::RenderPass<'a>,
        pipes: [&wgpu::RenderPipeline; 2],
        set: usize,
        ub: &wgpu::BindingResource<'_>,
    ) {
        for w in self.walls.iter().filter(|w| w.count > 0) {
            let c = &w.cull[set];
            for (k, pipe) in pipes.into_iter().enumerate() {
                let bg = self.bind(
                    d,
                    &pipe.get_bind_group_layout(0),
                    &[
                        ub.clone(),
                        self.block_lib.as_entire_binding(),
                        w.buf.as_entire_binding(),
                        c.list.as_entire_binding(),
                    ],
                );
                p.set_pipeline(pipe);
                p.set_bind_group(0, &bg, &[]);
                p.draw_indirect(&c.args, 16 * k as u64);
            }
            // A cascade's regular near bricks, indexed over the block's corner slots (ADR-098).
            if !set.is_multiple_of(WALL_VIEWS) {
                for (k, pipe) in self.pipes.shadow_brick_idx.iter().enumerate() {
                    let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("shadow_brick_idx"),
                        layout: &pipe.get_bind_group_layout(0),
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                            wgpu::BindGroupEntry { binding: 2, resource: w.buf.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 3, resource: c.list.as_entire_binding() },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: self.block_corners.as_entire_binding(),
                            },
                        ],
                    });
                    p.set_pipeline(pipe);
                    p.set_bind_group(0, &bg, &[]);
                    p.set_index_buffer(self.block_idx[k].slice(..), wgpu::IndexFormat::Uint16);
                    p.draw_indexed_indirect(&c.args_idx, 20 * k as u64);
                }
            }
        }
    }

    /// Install the trees (ADR-032): bark meshes (drawn per tree) and leaf clusters; every tree at full scale.
    /// Empty removes them.
    pub fn set_trees(&mut self, ctx: &GpuContext, trees: &[gouache_procgen::TreeModel]) {
        self.static_gen += 1;
        if trees.is_empty() {
            self.trees = None;
            return;
        }
        let d = &ctx.device;
        let mut verts: Vec<Vertex> = Vec::new();
        let mut idx: Vec<u32> = Vec::new();
        let mut draws = Vec::with_capacity(trees.len());
        let mut lods = Vec::with_capacity(trees.len());
        let mut clusters = Vec::new();
        let mut anim = Vec::with_capacity(trees.len());
        let mut litter: Vec<gouache_procgen::LitterLeaf> = Vec::new();
        let masses: Vec<gouache_procgen::TreeMass> = trees.iter().map(|t| t.mass).collect();
        for (i, t) in trees.iter().enumerate() {
            let (v0, i0) = (verts.len() as i32, idx.len() as u32);
            verts.extend_from_slice(&t.bark.vertices);
            idx.extend_from_slice(&t.bark.indices);
            draws.push((i0..idx.len() as u32, v0));
            lods.push((t.bark_lod, t.height));
            for c in &t.clusters {
                let mut c = *c;
                c.species |= (i as u32) << 8;
                clusters.push(c);
            }
            anim.push([t.base[0], t.base[1], t.base[2], 1.0f32]);
            for l in &t.litter {
                let mut l = *l;
                l.species |= (i as u32) << 8;
                litter.push(l);
            }
        }
        let init = |label, contents: &[u8], usage| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
        };
        use wgpu::BufferUsages as U;
        // Never empty (a zero-sized storage binding is invalid).
        if clusters.is_empty() {
            clusters.push(bytemuck::Zeroable::zeroed());
        }
        let n_litter = litter.len() as u32;
        if litter.is_empty() {
            litter.push(bytemuck::Zeroable::zeroed());
        }
        if idx.is_empty() {
            verts.push(Vertex::default());
            idx.extend_from_slice(&[0, 0, 0]);
        }
        self.trees = Some(TreeGpu {
            vbuf: init("tree_bark_v", bytemuck::cast_slice(&verts), U::VERTEX),
            ibuf: init("tree_bark_i", bytemuck::cast_slice(&idx), U::INDEX),
            draws,
            lods,
            clusters: init("canopy_clusters", bytemuck::cast_slice(&clusters), U::STORAGE),
            n_clusters: clusters.len() as u32,
            lists: d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("canopy_lists"),
                // Card groups per cluster: near 15, mid 3, shadow 5 (canopy_prep.wgsl).
                size: clusters.len() as u64 * 23 * 4,
                usage: U::STORAGE,
                mapped_at_creation: false,
            }),
            largs: d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("canopy_list_args"),
                size: 48,
                usage: U::STORAGE | U::INDIRECT | U::COPY_DST,
                mapped_at_creation: false,
            }),
            masses: init("tree_masses", bytemuck::cast_slice(&masses), U::STORAGE),
            n_trees: masses.len() as u32,
            cstate: d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("canopy_state"),
                size: clusters.len() as u64 * 32,
                usage: U::STORAGE,
                mapped_at_creation: false,
            }),
            litter: init("tree_litter", bytemuck::cast_slice(&litter), U::STORAGE),
            n_litter,
            anim: init("tree_anim", bytemuck::cast_slice(&anim), U::STORAGE | U::COPY_DST),
            bases: anim,
        });
    }

    /// Per-tree scale about its base (spring growth animation; 1 = grown, 0 = hidden), in `set_trees` order.
    pub fn set_tree_scales(&mut self, ctx: &GpuContext, scales: &[f32]) {
        self.static_gen += 1;
        let Some(t) = &mut self.trees else { return };
        for (a, s) in t.bases.iter_mut().zip(scales) {
            a[3] = *s;
        }
        ctx.queue.write_buffer(&t.anim, 0, bytemuck::cast_slice(&t.bases));
    }

    /// Disturb the grass once (ADR-030): blades within `radius` m of (x, z) get a velocity kick `kick` (tip lean per
    /// second) outward from the centre, then spring back with a little overshoot. For tools: brush dabs, undo/redo,
    /// placing props and trees. Queued for the next frame; beyond `MAX_PUSHERS` per frame, later ones are dropped.
    pub fn disturb_grass(&mut self, x: f32, z: f32, radius: f32, kick: f32) {
        if self.impulses.len() < MAX_PUSHERS {
            self.impulses.push([x, z, radius, kick]);
        }
    }

    /// Water surfaces (`gouache_procgen::water_mesh`); an empty mesh removes them.
    pub fn set_water(&mut self, ctx: &GpuContext, mesh: &gouache_procgen::WaterMesh) {
        if mesh.is_empty() {
            self.water = None;
            return;
        }
        let d = &ctx.device;
        let vbuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("water_vertices"),
            contents: bytemuck::cast_slice(&mesh.interleaved()),
            usage: wgpu::BufferUsages::VERTEX,
        });
        // Group the triangles by kind, keeping their order within a kind and the kinds in the mesh's order (blending:
        // a fall body still lands on the surface it starts on).
        let mut groups: [Vec<u32>; WATER_KINDS] = Default::default();
        for t in mesh.indices.as_chunks::<3>().0 {
            groups[water_kind(mesh.extra[t[0] as usize][1])].extend_from_slice(t);
        }
        let mut ranges: [std::ops::Range<u32>; WATER_KINDS] = Default::default();
        let mut start = 0;
        for (r, g) in ranges.iter_mut().zip(&groups) {
            *r = start..start + g.len() as u32;
            start = r.end;
        }
        let ibuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("water_indices"),
            contents: bytemuck::cast_slice(&groups.concat()),
            usage: wgpu::BufferUsages::INDEX,
        });
        let overlay = (!mesh.overlay.is_empty()).then(|| {
            let b = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("water_overlay"),
                contents: bytemuck::cast_slice(&mesh.overlay),
                usage: wgpu::BufferUsages::INDEX,
            });
            (b, mesh.overlay.len() as u32)
        });
        self.water = Some(WaterGpu { vbuf, ibuf, ranges, overlay });
    }

    /// Brush cursor ring drawn on surfaces: (world x, z, radius), or `None` to hide it.
    pub fn set_brush(&mut self, brush: Option<[f32; 3]>) {
        self.brush = brush;
    }

    /// Upload scene meshes and the GI volume.
    pub fn set_scene(&mut self, ctx: &GpuContext, meshes: &[MeshData], vol: &SceneVolume) {
        self.static_gen += 1;
        let d = &ctx.device;
        // Moving plants (materials 6/7, ADR-093) go to their own buffers: they sway, so they are not part of the
        // static G-buffer draw or the cached static shadow layer.
        let mut all = MeshData::default();
        let mut plants = MeshData::default();
        for m in meshes {
            let moving = m.vertices.first().is_some_and(|v| matches!(v.params[2], MAT_SWAY | MAT_FLOAT));
            if moving { plants.append(m) } else { all.append(m) }
        }
        let bounds = |m: &MeshData| m.aabb();
        let (lo, hi) = match (bounds(&all), bounds(&plants)) {
            (Some(a), Some(b)) => (a.0.min(b.0), a.1.max(b.1)),
            (a, b) => a.or(b).unwrap_or((Vec3::ZERO, Vec3::ONE)),
        };
        // Median height of a vertex sample: the terrain dominates, so this is the glade floor (ponds and hills aside).
        let mut ys: Vec<f32> = all.vertices.iter().step_by(17).map(|v| v.pos[1]).collect();
        let floor = if ys.is_empty() {
            lo.y
        } else {
            let mid = ys.len() / 2;
            *ys.select_nth_unstable_by(mid, f32::total_cmp).1
        };
        let vbuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents: bytemuck::cast_slice(&all.vertices),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let ibuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("indices"),
            contents: bytemuck::cast_slice(&all.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let gv = self.build_volume_gpu(ctx, vol);
        let plants = (!plants.indices.is_empty()).then(|| {
            let vb = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("plant_vertices"),
                contents: bytemuck::cast_slice(&plants.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ib = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("plant_indices"),
                contents: bytemuck::cast_slice(&plants.indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            (vb, ib, plants.indices.len() as u32)
        });
        self.scene = Some(SceneGpu {
            vbuf,
            ibuf,
            index_count: all.indices.len() as u32,
            plants,
            center: (lo + hi) * 0.5,
            radius: (hi - lo).length() * 0.5,
            floor,
            gi: gv,
        });
        self.accum = 0;
        self.gi_cursor = 0;
    }

    /// The current push field (cursor and tools, ADR-021), or a zero texel without grass.
    fn push_view(&self) -> &wgpu::TextureView {
        self.grass.as_ref().map_or(&self.push_none, |g| &g.push[g.push_cur.get()])
    }

    /// Restart temporal accumulation (call when the scene or look changes).
    pub fn reset_history(&mut self) {
        self.accum = 0;
    }

    fn bind(
        &self,
        d: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        res: &[wgpu::BindingResource<'_>],
    ) -> wgpu::BindGroup {
        let entries: Vec<wgpu::BindGroupEntry<'_>> = res
            .iter()
            .enumerate()
            .map(|(i, r)| wgpu::BindGroupEntry { binding: i as u32, resource: r.clone() })
            .collect();
        d.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
    }

    /// Render one frame. `still` enables unbounded accumulation (headless shots, idle editor).
    pub fn render(&mut self, ctx: &GpuContext, cam: &CameraSpec, look: &Look, still: bool, time_s: f32) {
        let Some(scene) = &self.scene else { return };
        // Night sky (stars, moon disc) from the time of day; static looks have none.
        let night = look.time.as_ref().map_or([0.0; 4], |t| {
            let ns = t.night_sky();
            let snap = t.snapshot();
            [ns.stars, t.primary_light(&snap).moon, snap.scotopic, 0.0]
        });
        // Time of day (keyframes + sun/moon) resolves to concrete sun and sky values here.
        let look = &look.resolved();
        let (w, h) = self.size();
        if self.last_cam.as_ref() != Some(cam) {
            if !still {
                // Moving camera: keep TAA history but clamp; still mode restarts the average.
            }
            self.last_cam = Some(cam.clone());
            if still {
                self.accum = 0;
            }
        }
        let vp = camera_view_proj(cam, w as f32 / h as f32, 0.05);
        let j = jitter(self.frame_index, w, h);
        let jmat = Mat4::from_translation(Vec3::new(j[0], j[1], 0.0));
        let inv = (jmat * vp).inverse();
        // Shadow cache (ADR-044): each cascade renders with its own copy of the sun direction, moved on to the real sun
        // once the change would shift an 8 m caster's shadow by half a texel (a running day then refreshes the scene
        // cascade a few times a second instead of every frame). Lighting samples each map with its own matrix.
        let sun_now = Vec3::from(look.sun_dir());
        let follow_sun = |held: &mut Option<Vec3>, texel: f32| {
            if still || held.is_none_or(|s| s.cross(sun_now).length() > 0.5 * texel / 8.0) {
                *held = Some(sun_now);
            }
            held.unwrap_or(sun_now)
        };
        let sun_scene = follow_sun(&mut self.shadow_sun[0], 2.0 * scene.radius / SHADOW_RES as f32);
        let (svp, sext, srange) = sun_view_proj_dir(sun_scene, scene.center, scene.radius);
        // Near cascade: a tight box around the focus, its centre snapped to whole shadow texels in light space so the
        // map does not crawl as the camera moves.
        let focus = Vec3::from(cam.eye).distance(Vec3::from(cam.target));
        // Size in √2 steps: a continuously resized map re-samples every texel each frame while zooming (shimmer).
        let near_r = (8.0 * 2f32.powf(((focus * 0.75 / 8.0).max(1.0).log2() * 2.0).ceil() * 0.5))
            .clamp(8.0, 45.0)
            .min(scene.radius);
        let sun_near = follow_sun(&mut self.shadow_sun[1], 2.0 * near_r / SHADOW_RES as f32);
        let (nvp, next, nrange) = {
            let (vp0, _, _) = sun_view_proj_dir(sun_near, Vec3::ZERO, near_r);
            let texel = 2.0 * near_r / SHADOW_RES as f32;
            let c = vp0.project_point3(Vec3::from(cam.target));
            // NDC → texels → snapped → NDC; the inverse maps the snapped point back to the world.
            let snap = |v: f32| (v * near_r / texel).round() * texel / near_r;
            let snapped = vp0.inverse().project_point3(Vec3::new(snap(c.x), snap(c.y), c.z));
            sun_view_proj_dir(sun_near, snapped, near_r)
        };
        let sun = Vec3::from(look.sun_dir());
        let probe_count = scene.gi.probe_dims[0] * scene.gi.probe_dims[1] * scene.gi.probe_dims[2];
        // Probes now only feed SSGI's SDF-fallback hits: full rate for still shots, a quarter while moving.
        let budget = if still { self.settings.probes_per_frame } else { self.settings.probes_per_frame / 4 };
        let per_frame = budget.max(1).min(probe_count);
        // Fast convergence during the first sweeps, then steady hysteresis.
        let sweeps = self.frame_index.saturating_mul(per_frame) / probe_count.max(1);
        let hyst = if sweeps < 2 {
            0.0
        } else if still {
            // Still camera (headless shot / idle editor): the lighting is static, so converge to the true
            // average of all sweeps instead of an exponential window that keeps per-probe noise forever.
            (1.0 - 1.0 / (sweeps - 1) as f32).min(0.995)
        } else if sweeps < 8 {
            0.6
        } else {
            self.settings.gi_hysteresis
        };
        let q = &self.settings.quality;
        // Checkerboard SSGI on live frames only (ADR-044).
        let lite = !still && q.ssgi_checkerboard;
        let u = FrameUniforms {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: inv.to_cols_array_2d(),
            prev_view_proj: if self.frame_index == 0 { vp } else { self.prev_vp }.to_cols_array_2d(),
            sun_view_proj: svp.to_cols_array_2d(),
            camera_pos: v4(Vec3::from(cam.eye), 0.05),
            sun_dir: v4(sun, look.sun_radius_deg.to_radians()),
            sun_color: [look.sun_tint[0], look.sun_tint[1], look.sun_tint[2], look.sun_intensity],
            // w: footprint-sized PCSS reads (ADR-049).
            shadow: [sext, srange, look.shadow_softness, if q.pcss_mips { 1.0 } else { 0.0 }],
            resolution: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
            jitter: [j[0], j[1], self.frame_index as f32, hyst],
            params: [look.exposure, look.gi_strength, look.ao_strength, look.sky_intensity],
            // Still frames hold the clock like the foliage wind (a crisp moment of the water ripples, not 1.6 s of them
            // averaged); moving frames run it.
            params2: [
                look.bloom,
                look.contrast,
                look.saturation,
                if still { self.wind_time } else { time_s },
            ],
            gi_origin: v4(scene.gi.probe_origin, self.settings.probe_spacing),
            gi_dims: [scene.gi.probe_dims[0], scene.gi.probe_dims[1], scene.gi.probe_dims[2], self.gi_cursor],
            vol_origin: v4(scene.gi.vol_origin, scene.gi.vol_voxel),
            vol_dims: [scene.gi.vol_dims[0], scene.gi.vol_dims[1], scene.gi.vol_dims[2], per_frame],
            debug: [self.settings.view as u32, self.accum, u32::from(still), self.settings.gi_mode as u32],
            ambient_tint: [look.ambient_tint[0], look.ambient_tint[1], look.ambient_tint[2], 0.0],
            sky_tint: [look.sky_tint[0], look.sky_tint[1], look.sky_tint[2], 0.0],
            shade_tint: [look.shade_tint[0], look.shade_tint[1], look.shade_tint[2], 0.0],
            haze: [look.haze_density, scene.radius * 0.7, scene.center.x, scene.center.z],
            sky_low: v4(srgb_to_linear(look.sky_low), 0.0),
            sky_high: v4(srgb_to_linear(look.sky_high), 0.0),
            fill_dir: look.fill_lights.map(|f| v4(Vec3::from(f.dir()), f.wrap)),
            fill_color: look
                .fill_lights
                .map(|f| v4(srgb_to_linear(f.color) * f.intensity * look.sun_intensity, 0.0)),
            post: [
                look.sunlit_exposure_stops,
                Vec3::from(cam.eye).distance(Vec3::from(cam.target)),
                // Checkerboard SSGI on live frames (ADR-044).
                if lite { 1.0 } else { 0.0 },
                // GTAO denoise on live frames (ADR-047).
                if !still && q.ao_denoise { 1.0 } else { 0.0 },
            ],
            brush: self.brush.map_or([0.0; 4], |b| [b[0], b[1], b[2], 1.0]),
            sun_view_proj_near: nvp.to_cols_array_2d(),
            shadow_near: [next, nrange, 0.0, 1.0],
            night,
            ground_fog: [
                look.ground_fog.thickness,
                scene.floor + look.ground_fog.height,
                look.ground_fog.falloff.max(1e-3),
                0.0,
            ],
            fog_tint: v4(srgb_to_linear(look.fog_tint), 0.0),
            quality: [
                if !still && q.shadow_denoise { 1.0 } else { 0.0 },
                q.pcss_blocker_taps.clamp(1, 32) as f32,
                q.pcss_filter_taps.clamp(1, 32) as f32,
                if still { 3.0 } else { q.gtao_slices_moving.clamp(1, 4) as f32 },
            ],
            lowres: {
                let f = lowres_dims(&self.settings).1;
                [f, 1.0 / f, 0.0, 0.0]
            },
            out_res: {
                let (ow, oh) = self.output_size();
                [ow as f32, oh as f32, 1.0 / ow as f32, 1.0 / oh as f32]
            },
            quality2: [
                q.gtao_steps.clamp(2, 16) as f32,
                q.taa_blend.clamp(0.02, 0.5),
                q.taa_clamp.clamp(0.5, 4.0),
                if q.taa_unjitter { 1.0 } else { 0.0 },
            ],
        };
        ctx.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        // The near cascade renders with the same shaders through a copy of the frame uniforms.
        let un = FrameUniforms {
            sun_view_proj: u.sun_view_proj_near,
            shadow: [next, nrange, look.shadow_softness, 0.0],
            ..u
        };
        ctx.queue.write_buffer(&self.uniforms_near, 0, bytemuck::bytes_of(&un));
        self.prev_vp = vp;

        let d = &ctx.device;
        let ub = self.uniforms.as_entire_binding();
        // Bark LOD inputs (ADR-037).
        let cam_pos = Vec3::from(cam.eye);
        let px_per_rad = h as f32 / cam.fov_y_deg.to_radians().max(0.1);
        let t = &self.targets;
        let mut enc = d.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });

        // Sky SH + sun colour: only when its inputs (sun, sky colours) or the shaders changed (perf, ADR-098).
        let sky_key = {
            let mut k = [0u32; 16];
            for (i, v) in [u.sun_dir, u.sun_color, u.sky_low, u.sky_high].iter().flatten().enumerate() {
                k[i] = v.to_bits();
            }
            (k, self.static_gen)
        };
        if self.sky_key != Some(sky_key) {
            self.sky_key = Some(sky_key);
            let bg = self.bind(
                d,
                &self.pipes.sky_sh.get_bind_group_layout(0),
                &[ub.clone(), self.sky_buf.as_entire_binding()],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sky_sh"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::SKY_SH)),
            });
            p.set_pipeline(&self.pipes.sky_sh);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        // Rock drape (only when inputs or the rock look changed).
        if let Some(r) = &self.rocks
            && !r.active.is_empty()
            && (r.dirty.get() || r.last_look.get() != Some(look.rocks))
        {
            let rl = &look.rocks;
            let u = RockUniforms {
                grid: [r.grid[0], r.grid[1], r.grid[2], r.n as f32],
                rgrid: [r.rgrid[0], r.rgrid[1], r.rgrid[2], ROCK_TILE_VERTS as f32],
                shape: [rl.thickness[0], rl.thickness[1], rl.crack_depth, rl.rim_width],
                cells: [rl.rock_size[0], rl.rock_size[1], rl.warp, rl.lump],
                misc: [rl.path_sink, rl.shore_dip, rl.sink, 7.0],
                color: [rl.color[0], rl.color[1], rl.color[2], rl.jitter],
                dust: [rl.dust[0], rl.dust[1], rl.dust[2], rl.dust_amount],
                form: [rl.tilt, rl.steepen, rl.size_jitter, rl.dings],
                gap: [rl.gap[0], rl.gap[1], rl.edge_chip, 0.0],
            };
            ctx.queue.write_buffer(&r.uniforms, 0, bytemuck::bytes_of(&u));
            let bg = self.bind(
                d,
                &self.pipes.rocks_drape.get_bind_group_layout(0),
                &[
                    r.uniforms.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&r.height_view),
                    wgpu::BindingResource::TextureView(&r.mask_view),
                    r.out.as_entire_binding(),
                    r.tiles.as_entire_binding(),
                    self.rock_cover.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&r.warp_view),
                ],
            );
            // Cover is rebuilt from scratch with each drape (only active tiles write it).
            enc.clear_buffer(&self.rock_cover, 0, None);
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("rocks_drape"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::ROCKS)),
            });
            let nbg = self.bind(
                d,
                &self.pipes.rocks_normals.get_bind_group_layout(0),
                &[r.uniforms.as_entire_binding(), r.out.as_entire_binding(), r.index.as_entire_binding()],
            );
            let tiles = r.active.len() as u32;
            // Pass 1: positions over the padded tiles; pass 2: normals + colour from neighbouring positions.
            p.set_pipeline(&self.pipes.rocks_drape);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(ROCK_TILE_STRIDE.div_ceil(8), ROCK_TILE_STRIDE.div_ceil(8), tiles);
            p.set_pipeline(&self.pipes.rocks_normals);
            p.set_bind_group(0, &nbg, &[]);
            p.dispatch_workgroups(ROCK_TILE_VERTS.div_ceil(8), ROCK_TILE_VERTS.div_ceil(8), tiles);
            r.dirty.set(false);
            r.last_look.set(Some(look.rocks));
        }
        // Grass spawn (ADR-017): rebuilt every frame around the focus; zoomed-out views visit fewer cells of the same
        // world grids and draw bolder blades, so the blade count stays bounded.
        if !still {
            self.wind_time = time_s;
        }
        // The world wind now and last frame (plants' previous bend for motion vectors, ADR-048), shared by the grass,
        // canopies, water plants and the water.
        let wind_now = {
            let wind = gouache_world::WindState::at(&look.wind, self.wind_time);
            [wind.dir[0], wind.dir[1], wind.strength, self.wind_time]
        };
        let wind_prev = self.wind_prev.unwrap_or(wind_now);
        self.wind_prev = Some(wind_now);
        let motion_on = if self.settings.quality.motion_vectors && !still { 1.0 } else { 0.0 };
        // Push field window (origin x, z, texel, texels per side; zero without grass).
        let mut push_area = [0.0f32; 4];
        if let Some(g) = &self.grass {
            let gl = &look.grass;
            let focus = (Vec3::from(cam.target) - Vec3::from(cam.eye)).length();
            let zoom = (focus / 25.0).max(1.0);
            // Zoom LOD in power-of-two strides over fixed world grids (no reshuffle while zooming): level L visits
            // every 2^L-th cell; inside a level the cells the next one drops fade out.
            let lz = zoom.log2();
            let level = lz.floor();
            let fade = lz - level;
            let stride = 2f32.powf(level);
            let radius = gl.lod_end * zoom;
            let side = (2.0 * radius / (gl.spacing * stride)).ceil() as u32 + 1;
            let fside = (2.0 * radius / (gl.flower_spacing * stride)).ceil() as u32 + 1;
            let wl = &look.wind;
            // Screen pixels per metre at 1 m (screen-density cap and shadow casting, ADR-044).
            let px_per_m = h as f32 * 0.5 / (cam.fov_y_deg.to_radians() * 0.5).tan();
            // Push field: a window of whole texels centred on the focus; the spring steps with real time, still
            // frames (shots) jump to the settled state.
            let origin = [
                (cam.target[0] / PUSH_TEXEL).floor() as i32 - PUSH_N as i32 / 2,
                (cam.target[2] / PUSH_TEXEL).floor() as i32 - PUSH_N as i32 / 2,
            ];
            let shift =
                g.push_origin.get().map_or([PUSH_N as i32; 2], |o| [origin[0] - o[0], origin[1] - o[1]]);
            g.push_origin.set(Some(origin));
            let dt = match self.push_time {
                Some(t0) if !still => (time_s - t0).clamp(0.0, 0.1),
                _ => 0.0,
            };
            self.push_time = Some(time_s);
            let mut pushers = [[0.0; 4]; MAX_PUSHERS];
            for (dst, src) in pushers.iter_mut().zip(&self.pushers) {
                *dst = *src;
            }
            let mut impulses = [[0.0; 4]; MAX_PUSHERS];
            for (dst, src) in impulses.iter_mut().zip(&self.impulses) {
                *dst = *src;
            }
            let n_impulses = self.impulses.len();
            self.impulses.clear();
            push_area =
                [origin[0] as f32 * PUSH_TEXEL, origin[1] as f32 * PUSH_TEXEL, PUSH_TEXEL, PUSH_N as f32];
            let pu = PushUniforms {
                area: push_area,
                shift: [shift[0] as f32, shift[1] as f32, dt, if still { 1.0 } else { 0.0 }],
                count: [self.pushers.len() as f32, n_impulses as f32, 0.0, 0.0],
                pushers,
                impulses,
            };
            ctx.queue.write_buffer(&g.push_uniforms, 0, bytemuck::bytes_of(&pu));
            let (prev, cur) = (g.push_cur.get(), 1 - g.push_cur.get());
            g.push_cur.set(cur);
            {
                let bg = self.bind(
                    d,
                    &self.pipes.grass_push.get_bind_group_layout(0),
                    &[
                        g.push_uniforms.as_entire_binding(),
                        wgpu::BindingResource::TextureView(&g.push[prev]),
                        wgpu::BindingResource::TextureView(&g.push[cur]),
                    ],
                );
                let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("grass_push"),
                    timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::GRASS_PUSH)),
                });
                p.set_pipeline(&self.pipes.grass_push);
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(PUSH_N.div_ceil(8), PUSH_N.div_ceil(8), 1);
            }
            // Wind lines fade out at night (they are drawn after tonemapping, unlit).
            let lines_light = 1.0 - 0.85 * night[0].clamp(0.0, 1.0);
            let u = GrassUniforms {
                grid: [g.grid[0], g.grid[1], g.grid[2], g.n as f32],
                area: [cam.target[0], cam.target[2], radius, gl.spacing],
                shape: [gl.height[0], gl.height[1], gl.width * zoom, gl.lean],
                look: [gl.tip_light, gl.tip_warm, gl.jitter, gl.root_dark],
                wind: wind_now,
                wind2: [wl.gust, wl.gust_size, wl.gust_speed, wl.flutter],
                wind3: [
                    wl.lines,
                    lines_light,
                    (wl.lines.clamp(0.0, 1.0) * WIND_LINE_SLOTS as f32).ceil(),
                    0.0,
                ],
                push: push_area,
                season: {
                    let s = look.season();
                    [s.spring, s.summer, s.autumn, s.winter]
                },
                stride: [stride, stride, fade, TUFT_CAP as f32],
                lod: [gl.lod_full * zoom, gl.lod_end * zoom, side as f32, GRASS_CAP as f32],
                flowers: [gl.flower_spacing, gl.flowers, gl.flower_size * zoom.sqrt(), FLOWER_CAP as f32],
                fsize: [gl.flower_stem[0], gl.flower_stem[1], fside as f32, px_per_m],
                quality: [
                    self.settings.quality.grass_spacing_px.max(0.0),
                    self.settings.quality.grass_shadow_share.clamp(0.05, 1.0),
                    self.settings.quality.wind_line_min_px.max(0.0),
                    motion_on,
                ],
                wind_prev,
            };
            ctx.queue.write_buffer(&g.uniforms, 0, bytemuck::bytes_of(&u));
            // Indirect args: 9 strip vertices per near blade, 5 per far blade, 138 per flower (flowers.wgsl); the spawn
            // pass counts instances.
            ctx.queue.write_buffer(&g.args, 0, bytemuck::cast_slice(&[9u32, 0, 0, 0]));
            ctx.queue.write_buffer(&g.args_far, 0, bytemuck::cast_slice(&[5u32, 0, 0, 0]));
            ctx.queue.write_buffer(&g.args_tuft, 0, bytemuck::cast_slice(&[5u32, 0, 0, 0]));
            ctx.queue.write_buffer(&g.fargs, 0, bytemuck::cast_slice(&[138u32, 0, 0, 0]));
            let tv = |v| wgpu::BindingResource::TextureView(v);
            let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("grass_spawn"),
                layout: &self.pipes.grass_spawn.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                    wgpu::BindGroupEntry { binding: 1, resource: g.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: tv(&g.height_view) },
                    wgpu::BindGroupEntry { binding: 3, resource: tv(&g.field_view) },
                    wgpu::BindGroupEntry { binding: 4, resource: g.blades.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: g.args.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 11, resource: g.blades_far.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 12, resource: g.args_far.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 8, resource: tv(&g.push[cur]) },
                    wgpu::BindGroupEntry { binding: 9, resource: tv(&g.attr_view) },
                    wgpu::BindGroupEntry { binding: 10, resource: self.rock_cover.as_entire_binding() },
                ],
            });
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("grass_spawn"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::GRASS_SPAWN)),
            });
            p.set_pipeline(&self.pipes.grass_spawn);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(side.div_ceil(8), side.div_ceil(8), 1);
            // Far grass tufts (ADR-028): every ring's grid has the same cell count (radius and spacing both double).
            {
                let tside = (2.0 * gl.lod_end * zoom / (TUFT_S0 * stride)).ceil() as u32 + 1;
                let tbg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tuft_spawn"),
                    layout: &self.pipes.tuft_spawn.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry { binding: 1, resource: g.uniforms.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 2, resource: tv(&g.height_view) },
                        wgpu::BindGroupEntry { binding: 3, resource: tv(&g.field_view) },
                        wgpu::BindGroupEntry { binding: 9, resource: tv(&g.attr_view) },
                        wgpu::BindGroupEntry { binding: 10, resource: self.rock_cover.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 13, resource: g.tufts.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 14, resource: g.args_tuft.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 15, resource: tv(&g.bloom_view) },
                    ],
                });
                p.set_pipeline(&self.pipes.tuft_spawn);
                p.set_bind_group(0, &tbg, &[]);
                p.dispatch_workgroups(tside.div_ceil(8), tside.div_ceil(8), TUFT_RINGS);
            }
            // Flowers: same inputs, own list (explicit binding numbers: the entry uses 0-3 and 6-7).
            let fbg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("flower_spawn"),
                layout: &self.pipes.flower_spawn.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                    wgpu::BindGroupEntry { binding: 1, resource: g.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&g.height_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&g.field_view),
                    },
                    wgpu::BindGroupEntry { binding: 6, resource: g.flowers.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 7, resource: g.fargs.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 8, resource: tv(&g.push[cur]) },
                    wgpu::BindGroupEntry { binding: 9, resource: tv(&g.attr_view) },
                    wgpu::BindGroupEntry { binding: 10, resource: self.rock_cover.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 15, resource: tv(&g.bloom_view) },
                ],
            });
            p.set_pipeline(&self.pipes.flower_spawn);
            p.set_bind_group(0, &fbg, &[]);
            p.dispatch_workgroups(fside.div_ceil(8), fside.div_ceil(8), 1);
        }
        // Foliage uniforms for canopies, water plants and the water: the wind (now and last frame), season, push
        // window (same fields as the grass's; ADR-032, ADR-093).
        {
            let wl = &look.wind;
            let s = look.season();
            let u = GrassUniforms {
                wind: wind_now,
                wind2: [wl.gust, wl.gust_size, wl.gust_speed, wl.flutter],
                season: [s.spring, s.summer, s.autumn, s.winter],
                // Camera focus (see-through cone, ADR-035).
                lod: [cam.target[0], cam.target[1], cam.target[2], 0.0],
                push: push_area,
                quality: [0.0, 0.0, 0.0, motion_on],
                wind_prev,
                ..bytemuck::Zeroable::zeroed()
            };
            ctx.queue.write_buffer(&self.canopy_uniforms, 0, bytemuck::bytes_of(&u));
            if let Some(tr) = &self.trees {
                // Indirect args, one instance per group of 6 cards (ADR-098): 6 cards × 6 vertices (near, mid), 6
                // shadow hexagons × 12; the prep pass counts instances.
                ctx.queue.write_buffer(
                    &tr.largs,
                    0,
                    bytemuck::cast_slice(&[
                        CANOPY_GROUP_VERTS,
                        0,
                        0,
                        0,
                        CANOPY_GROUP_VERTS,
                        0,
                        0,
                        0,
                        6 * 12,
                        0,
                        0,
                        0u32,
                    ]),
                );
                let bg = self.bind(
                    d,
                    &self.pipes.canopy_prep.get_bind_group_layout(0),
                    &[
                        ub.clone(),
                        self.canopy_uniforms.as_entire_binding(),
                        tr.clusters.as_entire_binding(),
                        tr.anim.as_entire_binding(),
                        tr.cstate.as_entire_binding(),
                        tr.lists.as_entire_binding(),
                        tr.largs.as_entire_binding(),
                        tr.masses.as_entire_binding(),
                    ],
                );
                let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("canopy_prep"),
                    timestamp_writes: None,
                });
                p.set_pipeline(&self.pipes.canopy_prep);
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(tr.n_clusters.div_ceil(64), 1, 1);
            }
        }
        // Shadow maps: the whole scene, then the near cascade around the focus (ADR-019). The static casters (terrain,
        // rocks, bark) render into a cached layer only when the cascade's key changes; each frame the animated casters
        // (grass in the near cascade, canopies in both) draw over a copy of it (ADR-044). Without animated casters the
        // static layer is the live map itself.
        let bark_lod: Vec<std::ops::Range<u32>> = self.trees.as_ref().map_or_else(Vec::new, |tr| {
            tr.draws
                .iter()
                .enumerate()
                .map(|(i, (range, _))| tr.bark_range(i, range, cam_pos, px_per_rad))
                .collect()
        });
        let bark_sig = bark_lod.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, r| {
            (h ^ (u64::from(r.start) << 32 | u64::from(r.end))).wrapping_mul(0x100_0000_01b3)
        });
        if self.trees.is_some() && self.shadow_base.is_none() {
            self.shadow_base = Some(["shadow_base", "shadow_base_near"].map(|label| {
                let t = tex2d(
                    d,
                    label,
                    SHADOW_RES,
                    SHADOW_RES,
                    DEPTH,
                    wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                );
                let v = view(&t);
                (t, v)
            }));
        }
        let mut refreshed = [false; 2];
        for (cascade, refreshed) in refreshed.iter_mut().enumerate() {
            let (live, fbuf, cvp) = if cascade == 0 {
                (&self.shadow_view, &self.uniforms, svp)
            } else {
                (&self.shadow_near_view, &self.uniforms_near, nvp)
            };
            let layered =
                self.trees.is_some() || scene.plants.is_some() || (cascade == 1 && self.grass.is_some());
            let key = ShadowKey { view_proj: cvp.to_cols_array(), generation: self.static_gen, layered };
            // With trees the layers are: base (cached on `key`) → static (base + bark, cached on the bark LOD too)
            // → live (static + animated casters, every frame).
            let base = self.shadow_base.as_ref().filter(|_| self.trees.is_some()).map(|b| &b[cascade]);
            let ub = fbuf.as_entire_binding();
            let base_dirty = self.shadow_key[cascade] != Some(key) || !self.settings.quality.shadow_cache;
            if base_dirty {
                self.shadow_key[cascade] = Some(key);
                *refreshed = true;
                let target = match base {
                    Some((_, v)) => v,
                    None if layered => &self.shadow_static[cascade],
                    None => live,
                };
                self.cull_walls(ctx, &mut enc, 1 + cascade, &ub);
                let bg = self.bind(d, &self.pipes.shadow.get_bind_group_layout(0), std::slice::from_ref(&ub));
                let mut p = depth_pass(
                    &mut enc,
                    target,
                    wgpu::LoadOp::Clear(1.0),
                    self.profiler
                        .as_ref()
                        .map(|p| p.render(if cascade == 0 { slot::SHADOW } else { slot::SHADOW_NEAR })),
                );
                p.set_pipeline(&self.pipes.shadow);
                p.set_bind_group(0, &bg, &[]);
                p.set_vertex_buffer(0, scene.vbuf.slice(..));
                p.set_index_buffer(scene.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                p.draw_indexed(0..scene.index_count, 0, 0..1);
                if let Some(r) = &self.rocks {
                    p.set_vertex_buffer(0, r.out.slice(..));
                    p.set_index_buffer(r.index.slice(..), wgpu::IndexFormat::Uint32);
                    for k in 0..r.active.len() as i32 {
                        let i0 = k as u32 * r.index_count;
                        p.draw_indexed(
                            i0..i0 + r.index_count,
                            k * (ROCK_TILE_STRIDE * ROCK_TILE_STRIDE) as i32,
                            0..1,
                        );
                    }
                }
                if let Some((vb, ib, n)) = &self.boulders {
                    p.set_vertex_buffer(0, vb.slice(..));
                    p.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    p.draw_indexed(0..*n, 0, 0..1);
                }
                self.draw_walls(
                    d,
                    &mut p,
                    [&self.pipes.shadow_brick, &self.pipes.shadow_brick_far],
                    1 + cascade,
                    &ub,
                );
                drop(p);
                // Bricks the early set missed, against a depth pyramid of the casters so far (ADR-098).
                if self.walls.as_ref().is_some_and(|w| w.count > 0) {
                    self.build_hzb(d, &mut enc, target, (SHADOW_RES, SHADOW_RES), &self.shadow_hzb.1, true);
                    self.cull_walls(ctx, &mut enc, WALL_VIEWS + 1 + cascade, &ub);
                    let mut p = depth_pass(&mut enc, target, wgpu::LoadOp::Load, None);
                    self.draw_walls(
                        d,
                        &mut p,
                        [&self.pipes.shadow_brick, &self.pipes.shadow_brick_far],
                        WALL_VIEWS + 1 + cascade,
                        &ub,
                    );
                }
            }
            // Bark: static apart from the growth animation (set_tree_scales bumps the generation) and its LOD.
            if let (Some(tr), Some((base_tex, _))) = (&self.trees, base)
                && (base_dirty || self.shadow_bark[cascade] != Some((key, bark_sig)))
            {
                self.shadow_bark[cascade] = Some((key, bark_sig));
                *refreshed = true;
                enc.copy_texture_to_texture(
                    base_tex.as_image_copy(),
                    self.shadow_static_tex[cascade].as_image_copy(),
                    wgpu::Extent3d { width: SHADOW_RES, height: SHADOW_RES, depth_or_array_layers: 1 },
                );
                let mut p = depth_pass(&mut enc, &self.shadow_static[cascade], wgpu::LoadOp::Load, None);
                let bg = self.bind(
                    d,
                    &self.pipes.shadow_tree.get_bind_group_layout(0),
                    &[ub.clone(), tr.anim.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.shadow_tree);
                p.set_bind_group(0, &bg, &[]);
                p.set_vertex_buffer(0, tr.vbuf.slice(..));
                p.set_index_buffer(tr.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                for (i, (lod, (_, base))) in bark_lod.iter().zip(&tr.draws).enumerate() {
                    p.draw_indexed(lod.clone(), *base, i as u32..i as u32 + 1);
                }
            }
            if !layered {
                continue;
            }
            *refreshed = true;
            // A texture copy (a fullscreen pass writing frag_depth cost 0.8-1.1 ms per 4096² cascade on Apple GPUs:
            // depth output defeats their hidden-surface removal).
            enc.copy_texture_to_texture(
                self.shadow_static_tex[cascade].as_image_copy(),
                self.shadow_tex[cascade].as_image_copy(),
                wgpu::Extent3d { width: SHADOW_RES, height: SHADOW_RES, depth_or_array_layers: 1 },
            );
            let mut p = depth_pass(&mut enc, live, wgpu::LoadOp::Load, None);
            // Swaying water plants (ADR-093), into both cascades.
            if let Some((vb, ib, n)) = &scene.plants {
                let pbg = self.bind(
                    d,
                    &self.pipes.shadow_plant.get_bind_group_layout(0),
                    &[
                        ub.clone(),
                        self.canopy_uniforms.as_entire_binding(),
                        wgpu::BindingResource::TextureView(self.push_view()),
                    ],
                );
                p.set_pipeline(&self.pipes.shadow_plant);
                p.set_bind_group(0, &pbg, &[]);
                p.set_vertex_buffer(0, vb.slice(..));
                p.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                p.draw_indexed(0..*n, 0, 0..1);
            }
            // Grass casts too (same blades as the camera pass, from the sun), into the near cascade only: in the
            // scene-wide map a texel (~5 cm) is wider than a blade seen from the sun, so it bought little shading for
            // 0.6-1.3 ms (docs/BENCH.md). While profiling it gets its own pass (timestamps only at pass boundaries).
            if let Some(g) = &self.grass
                && cascade == 1
            {
                if let Some(prof) = &self.profiler {
                    drop(p);
                    p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("grass_shadow"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: live,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: Some(prof.render(if cascade == 0 {
                            slot::GRASS_SHADOW
                        } else {
                            slot::GRASS_SHADOW_NEAR
                        })),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                }
                let gbg = self.bind(
                    d,
                    &self.pipes.grass_shadow.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.blades.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.grass_shadow);
                p.set_bind_group(0, &gbg, &[]);
                p.draw_indirect(&g.args, 0);
                // Blades and flowers small on screen cast thinned and widened (cast_share in grass_common.wgsl); far
                // tufts (beyond the near cascade) do not cast (ADR-044).
                let gbg = self.bind(
                    d,
                    &self.pipes.grass_far_shadow.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.blades_far.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.grass_far_shadow);
                p.set_bind_group(0, &gbg, &[]);
                p.draw_indirect(&g.args_far, 0);
                let fbg = self.bind(
                    d,
                    &self.pipes.flower_shadow.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.flowers.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.flower_shadow);
                p.set_bind_group(0, &fbg, &[]);
                p.draw_indirect(&g.fargs, 0);
            }
            // Tree canopies cast (after the opaque casters: alpha-tested draws disable hidden-surface removal on
            // tile-based GPUs for whatever follows them), into both cascades.
            if let Some(tr) = &self.trees {
                if let Some(prof) = &self.profiler {
                    drop(p);
                    p = depth_pass(
                        &mut enc,
                        live,
                        wgpu::LoadOp::Load,
                        Some(prof.render(if cascade == 0 {
                            slot::TREES_SHADOW
                        } else {
                            slot::TREES_SHADOW_NEAR
                        })),
                    );
                }
                // Explicit binding numbers: canopy.wgsl uses 0-3 and 5 here (4 is the litter's).
                let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canopy_shadow"),
                    layout: &self.pipes.canopy_shadow.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.canopy_uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry { binding: 2, resource: tr.clusters.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: tr.cstate.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 6, resource: tr.lists.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 7, resource: tr.masses.as_entire_binding() },
                    ],
                });
                p.set_pipeline(&self.pipes.canopy_shadow);
                p.set_bind_group(0, &bg, &[]);
                p.draw_indirect(&tr.largs, 32);
                // Explicit binding numbers: the mass entry points use 0, 1, 3 and 7.
                let mbg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canopy_mass_shadow"),
                    layout: &self.pipes.canopy_mass_shadow.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.canopy_uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 7, resource: tr.masses.as_entire_binding() },
                    ],
                });
                p.set_pipeline(&self.pipes.canopy_mass_shadow);
                p.set_bind_group(0, &mbg, &[]);
                p.draw(0..MASS_VERTS * 2, 0..tr.n_trees);
            }
        }
        // Min-depth maps of both cascades for the lighting's blocker search (ADR-025).
        {
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("shadow_reduce"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::SHADOW_REDUCE)),
            });
            for (src, chain) in [
                (&self.shadow_view, &self.shadow_min_view[0]),
                (&self.shadow_near_view, &self.shadow_min_view[1]),
            ]
            .into_iter()
            .zip(refreshed)
            .filter_map(|(c, r)| r.then_some(c))
            {
                let bg = self.bind(
                    d,
                    &self.pipes.shadow_reduce.get_bind_group_layout(0),
                    &[
                        wgpu::BindingResource::TextureView(src),
                        wgpu::BindingResource::Sampler(&self.s_point),
                        wgpu::BindingResource::TextureView(&chain[0]),
                    ],
                );
                p.set_pipeline(&self.pipes.shadow_reduce);
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(SHADOW_MIN_CHAIN[0].div_ceil(8), SHADOW_MIN_CHAIN[0].div_ceil(8), 1);
                p.set_pipeline(&self.pipes.shadow_halve);
                for (k, &n) in SHADOW_MIN_CHAIN.iter().enumerate().skip(1) {
                    let bg = self.bind(
                        d,
                        &self.pipes.shadow_halve.get_bind_group_layout(0),
                        &[
                            wgpu::BindingResource::TextureView(&chain[k - 1]),
                            wgpu::BindingResource::TextureView(&chain[k]),
                        ],
                    );
                    p.set_bind_group(0, &bg, &[]);
                    p.dispatch_workgroups(n.div_ceil(8), n.div_ceil(8), 1);
                }
            }
        }
        // G-buffer.
        self.cull_walls(ctx, &mut enc, 0, &ub);
        {
            let bg = self.bind(d, &self.pipes.gbuffer.get_bind_group_layout(0), std::slice::from_ref(&ub));
            let clear = wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            };
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.albedo,
                        depth_slice: None,
                        resolve_target: None,
                        ops: clear,
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.normal,
                        depth_slice: None,
                        resolve_target: None,
                        ops: clear,
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.velocity,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: motion_clear(), store: wgpu::StoreOp::Store },
                    }),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: self.profiler.as_ref().map(|p| p.render(slot::GBUFFER)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&self.pipes.gbuffer);
            p.set_bind_group(0, &bg, &[]);
            p.set_vertex_buffer(0, scene.vbuf.slice(..));
            p.set_index_buffer(scene.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            p.draw_indexed(0..scene.index_count, 0, 0..1);
            // Bricks (instanced; every later draw sets its own pipeline).
            self.draw_walls(d, &mut p, [&self.pipes.gbuffer_brick, &self.pipes.gbuffer_brick_far], 0, &ub);
            if let Some(r) = &self.rocks {
                let rbg = self.bind(
                    d,
                    &self.pipes.gbuffer_rock.get_bind_group_layout(0),
                    std::slice::from_ref(&ub),
                );
                p.set_pipeline(&self.pipes.gbuffer_rock);
                p.set_bind_group(0, &rbg, &[]);
                p.set_vertex_buffer(0, r.out.slice(..));
                p.set_index_buffer(r.index.slice(..), wgpu::IndexFormat::Uint32);
                for k in 0..r.active.len() as i32 {
                    let i0 = k as u32 * r.index_count;
                    p.draw_indexed(
                        i0..i0 + r.index_count,
                        k * (ROCK_TILE_STRIDE * ROCK_TILE_STRIDE) as i32,
                        0..1,
                    );
                }
            }
            if let Some((vb, ib, n)) = &self.boulders {
                let rbg = self.bind(
                    d,
                    &self.pipes.gbuffer_rock.get_bind_group_layout(0),
                    std::slice::from_ref(&ub),
                );
                p.set_pipeline(&self.pipes.gbuffer_rock);
                p.set_bind_group(0, &rbg, &[]);
                p.set_vertex_buffer(0, vb.slice(..));
                p.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                p.draw_indexed(0..*n, 0, 0..1);
            }
            // Swaying water plants (ADR-093): opaque, with their own motion vectors.
            if let Some((vb, ib, n)) = &scene.plants {
                let pbg = self.bind(
                    d,
                    &self.pipes.gbuffer_plant.get_bind_group_layout(0),
                    &[
                        ub.clone(),
                        self.canopy_uniforms.as_entire_binding(),
                        wgpu::BindingResource::TextureView(self.push_view()),
                    ],
                );
                p.set_pipeline(&self.pipes.gbuffer_plant);
                p.set_bind_group(0, &pbg, &[]);
                p.set_vertex_buffer(0, vb.slice(..));
                p.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                p.draw_indexed(0..*n, 0, 0..1);
            }
            if let Some(g) = &self.grass {
                if let Some(prof) = &self.profiler {
                    drop(p);
                    let keep = wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store };
                    p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("grass_gbuffer"),
                        color_attachments: &[
                            Some(wgpu::RenderPassColorAttachment {
                                view: &t.albedo,
                                depth_slice: None,
                                resolve_target: None,
                                ops: keep,
                            }),
                            Some(wgpu::RenderPassColorAttachment {
                                view: &t.normal,
                                depth_slice: None,
                                resolve_target: None,
                                ops: keep,
                            }),
                            Some(wgpu::RenderPassColorAttachment {
                                view: &t.velocity,
                                depth_slice: None,
                                resolve_target: None,
                                ops: keep,
                            }),
                        ],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &t.depth,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: Some(prof.render(slot::GRASS_GBUFFER)),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                }
                let gbg = self.bind(
                    d,
                    &self.pipes.grass.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.blades.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.grass);
                p.set_bind_group(0, &gbg, &[]);
                p.draw_indirect(&g.args, 0);
                let gbg = self.bind(
                    d,
                    &self.pipes.grass_far.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.blades_far.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.grass_far);
                p.set_bind_group(0, &gbg, &[]);
                p.draw_indirect(&g.args_far, 0);
                let gbg = self.bind(
                    d,
                    &self.pipes.grass_far.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.tufts.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.grass_far);
                p.set_bind_group(0, &gbg, &[]);
                p.draw_indirect(&g.args_tuft, 0);
                let fbg = self.bind(
                    d,
                    &self.pipes.flowers.get_bind_group_layout(0),
                    &[ub.clone(), g.uniforms.as_entire_binding(), g.flowers.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.flowers);
                p.set_bind_group(0, &fbg, &[]);
                p.draw_indirect(&g.fargs, 0);
            }
            // Tree canopies last: alpha-tested (discard) draws disable hidden-surface removal on tile-based GPUs for
            // whatever follows them, so all opaque geometry goes first.
            if let Some(tr) = &self.trees {
                if let Some(prof) = &self.profiler {
                    drop(p);
                    p = gbuffer_pass(
                        &mut enc,
                        t,
                        "trees_gbuffer",
                        wgpu::LoadOp::Load,
                        Some(prof.render(slot::TREES_GBUFFER)),
                    );
                }
                // Bark is opaque: before the canopy cards.
                let bg = self.bind(
                    d,
                    &self.pipes.gbuffer_tree.get_bind_group_layout(0),
                    &[ub.clone(), tr.anim.as_entire_binding()],
                );
                p.set_pipeline(&self.pipes.gbuffer_tree);
                p.set_bind_group(0, &bg, &[]);
                p.set_vertex_buffer(0, tr.vbuf.slice(..));
                p.set_index_buffer(tr.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                for (i, (range, base)) in tr.draws.iter().enumerate() {
                    p.draw_indexed(
                        tr.bark_range(i, range, cam_pos, px_per_rad),
                        *base,
                        i as u32..i as u32 + 1,
                    );
                }
                // Explicit binding numbers: canopy.wgsl uses 0-3 and 5 here (4 is the litter's).
                let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canopy"),
                    layout: &self.pipes.canopy.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.canopy_uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry { binding: 2, resource: tr.clusters.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: tr.cstate.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 6, resource: tr.lists.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 7, resource: tr.masses.as_entire_binding() },
                        wgpu::BindGroupEntry {
                            binding: 8,
                            resource: wgpu::BindingResource::TextureView(&self.leaf_atlas),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::Sampler(&self.s_linear),
                        },
                    ],
                });
                p.set_pipeline(&self.pipes.canopy);
                p.set_bind_group(0, &bg, &[]);
                p.draw_indirect(&tr.largs, 0);
                let mid_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canopy_mid"),
                    layout: &self.pipes.canopy_mid.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.canopy_uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry { binding: 2, resource: tr.clusters.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: tr.cstate.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 6, resource: tr.lists.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 7, resource: tr.masses.as_entire_binding() },
                        wgpu::BindGroupEntry {
                            binding: 8,
                            resource: wgpu::BindingResource::TextureView(&self.leaf_atlas),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::Sampler(&self.s_linear),
                        },
                    ],
                });
                p.set_pipeline(&self.pipes.canopy_mid);
                p.set_bind_group(0, &mid_bg, &[]);
                p.draw_indirect(&tr.largs, 16);
                // Explicit binding numbers: the mass entry points use 0, 1, 3 and 7.
                let mbg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canopy_mass"),
                    layout: &self.pipes.canopy_mass.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.canopy_uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 7, resource: tr.masses.as_entire_binding() },
                        wgpu::BindGroupEntry {
                            binding: 8,
                            resource: wgpu::BindingResource::TextureView(&self.leaf_atlas),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::Sampler(&self.s_linear),
                        },
                    ],
                });
                p.set_pipeline(&self.pipes.canopy_mass);
                p.set_bind_group(0, &mbg, &[]);
                p.draw(0..MASS_VERTS, 0..tr.n_trees);
                // Falling leaves (same bindings as the canopy) and the litter on the ground (ADR-037).
                let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canopy_fall"),
                    layout: &self.pipes.canopy_fall.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.canopy_uniforms.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry { binding: 2, resource: tr.clusters.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                        wgpu::BindGroupEntry {
                            binding: 8,
                            resource: wgpu::BindingResource::TextureView(&self.leaf_atlas),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: wgpu::BindingResource::Sampler(&self.s_linear),
                        },
                    ],
                });
                p.set_pipeline(&self.pipes.canopy_fall);
                p.set_bind_group(0, &bg, &[]);
                p.draw(0..12, 0..tr.n_clusters);
                if tr.n_litter > 0 {
                    let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("canopy_litter"),
                        layout: &self.pipes.canopy_litter.get_bind_group_layout(0),
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: ub.clone() },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: self.canopy_uniforms.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry { binding: 3, resource: tr.anim.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 4, resource: tr.litter.as_entire_binding() },
                            wgpu::BindGroupEntry {
                                binding: 8,
                                resource: wgpu::BindingResource::TextureView(&self.leaf_atlas),
                            },
                            wgpu::BindGroupEntry {
                                binding: 9,
                                resource: wgpu::BindingResource::Sampler(&self.s_linear),
                            },
                        ],
                    });
                    p.set_pipeline(&self.pipes.canopy_litter);
                    p.set_bind_group(0, &bg, &[]);
                    p.draw(0..6, 0..tr.n_litter);
                }
            }
        }
        // Bricks the early set missed (ADR-098): a depth pyramid of the G-buffer so far, the rest of the bricks
        // tested against it, the visible ones drawn on top.
        if self.walls.as_ref().is_some_and(|w| w.count > 0) {
            self.build_hzb(d, &mut enc, &t.depth, (w, h), &t.hzb_mips, false);
            self.cull_walls(ctx, &mut enc, WALL_VIEWS, &ub);
            let mut p = gbuffer_pass(&mut enc, t, "bricks_late", wgpu::LoadOp::Load, None);
            self.draw_walls(
                d,
                &mut p,
                [&self.pipes.gbuffer_brick, &self.pipes.gbuffer_brick_far],
                WALL_VIEWS,
                &ub,
            );
        }
        let groups = (w.div_ceil(8), h.div_ceil(8));
        let low = lowres_dims(&self.settings).0;
        // Post-TAA passes run at the output resolution (temporal upscaling, ADR-050).
        let out_groups = {
            let (ow, oh) = self.output_size();
            (ow.div_ceil(8), oh.div_ceil(8))
        };
        // GI probe update.
        if look.gi_strength > 0.0 {
            let bg = self.bind(
                d,
                &self.pipes.gi_update.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&scene.gi.sdf_view),
                    wgpu::BindingResource::TextureView(&scene.gi.alb_view),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    wgpu::BindingResource::TextureView(&self.shadow_view),
                    wgpu::BindingResource::Sampler(&self.s_shadow),
                    self.sky_buf.as_entire_binding(),
                    scene.gi.probes.as_entire_binding(),
                ],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gi_update"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::GI_PROBES)),
            });
            p.set_pipeline(&self.pipes.gi_update);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(per_frame, 1, 1);
        }
        // Half-res geometry extraction + GTAO (both half res; timed together in the GTAO slot).
        {
            let geo = self.bind(
                d,
                &self.pipes.half_geo.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.depth),
                    wgpu::BindingResource::TextureView(&t.normal),
                    wgpu::BindingResource::TextureView(&t.gi_geo),
                ],
            );
            let bg = self.bind(
                d,
                &self.pipes.ssao.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.depth),
                    wgpu::BindingResource::TextureView(&t.normal),
                    wgpu::BindingResource::TextureView(&t.ao),
                ],
            );
            let (ao_src, ao_dst) = ((self.frame_index as usize + 1) % 2, self.frame_index as usize % 2);
            let afbg = self.bind(
                d,
                &self.pipes.ao_filter.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.ao_acc[ao_dst]),
                    wgpu::BindingResource::TextureView(&t.gi_geo),
                    wgpu::BindingResource::TextureView(&t.ao_filt),
                ],
            );
            let atbg = self.bind(
                d,
                &self.pipes.ao_temporal.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.ao),
                    wgpu::BindingResource::TextureView(&t.depth),
                    wgpu::BindingResource::TextureView(&t.ao_acc[ao_src]),
                    wgpu::BindingResource::TextureView(&t.ao_hd[ao_src]),
                    wgpu::BindingResource::TextureView(&t.ao_acc[ao_dst]),
                    wgpu::BindingResource::TextureView(&t.ao_hd[ao_dst]),
                    wgpu::BindingResource::TextureView(&t.velocity),
                ],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ssao"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::GTAO)),
            });
            p.set_pipeline(&self.pipes.half_geo);
            p.set_bind_group(0, &geo, &[]);
            p.dispatch_workgroups(low.0.div_ceil(8), low.1.div_ceil(8), 1);
            p.set_pipeline(&self.pipes.ssao);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(low.0.div_ceil(8), low.1.div_ceil(8), 1);
            p.set_pipeline(&self.pipes.ao_temporal);
            p.set_bind_group(0, &atbg, &[]);
            p.dispatch_workgroups(low.0.div_ceil(8), low.1.div_ceil(8), 1);
            p.set_pipeline(&self.pipes.ao_filter);
            p.set_bind_group(0, &afbg, &[]);
            p.dispatch_workgroups(low.0.div_ceil(8), low.1.div_ceil(8), 1);
        }
        // Screen-space GI (half res): trace -> temporal -> 3x à-trous. Result in gi_filt[1].
        let ssgi_on = self.settings.gi_mode == GiMode::Screen && look.gi_strength > 0.0;
        let half_groups = (low.0.div_ceil(8), low.1.div_ceil(8));
        let (gsrc, gdst) = ((self.frame_index as usize + 1) % 2, self.frame_index as usize % 2);
        if ssgi_on {
            let tv = wgpu::BindingResource::TextureView;
            let trace = self.bind(
                d,
                &self.pipes.ssgi_trace.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    tv(&t.depth),
                    tv(&t.normal),
                    tv(&t.radiance),
                    tv(&scene.gi.sdf_view),
                    tv(&scene.gi.alb_view),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    tv(&self.shadow_view),
                    wgpu::BindingResource::Sampler(&self.s_shadow),
                    self.sky_buf.as_entire_binding(),
                    scene.gi.probes.as_entire_binding(),
                    tv(&t.gi_raw),
                ],
            );
            let temporal = self.bind(
                d,
                &self.pipes.ssgi_temporal.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    tv(&t.gi_raw),
                    tv(&t.depth),
                    tv(&t.gi_hist[gsrc]),
                    tv(&t.gi_hdepth[gsrc]),
                    tv(&t.gi_hist[gdst]),
                    tv(&t.gi_hdepth[gdst]),
                    tv(&t.velocity),
                ],
            );
            // à-trous chain: hist[gdst] -> filt0 -> filt1 -> filt0 ... ending in filt[1].
            let chain = [
                (&t.gi_hist[gdst], &t.gi_filt[1]),
                (&t.gi_filt[1], &t.gi_filt[0]),
                (&t.gi_filt[0], &t.gi_filt[1]),
            ];
            let filters: Vec<wgpu::BindGroup> = chain
                .iter()
                .zip(&self.filter_steps)
                .map(|((src, dst), step)| {
                    self.bind(
                        d,
                        &self.pipes.ssgi_filter.get_bind_group_layout(0),
                        &[tv(src), tv(&t.gi_geo), tv(dst), step.as_entire_binding()],
                    )
                })
                .collect();
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ssgi"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::SSGI)),
            });
            p.set_pipeline(&self.pipes.ssgi_trace);
            p.set_bind_group(0, &trace, &[]);
            // Moving: a checkerboard half of the pixels, packed two per row pair (ssgi_trace.wgsl, ADR-044).
            let trace_x = if !lite { half_groups.0 } else { low.0.div_ceil(2).div_ceil(8) };
            p.dispatch_workgroups(trace_x, half_groups.1, 1);
            p.set_pipeline(&self.pipes.ssgi_temporal);
            p.set_bind_group(0, &temporal, &[]);
            p.dispatch_workgroups(half_groups.0, half_groups.1, 1);
            p.set_pipeline(&self.pipes.ssgi_filter);
            for bg in &filters {
                p.set_bind_group(0, bg, &[]);
                p.dispatch_workgroups(half_groups.0, half_groups.1, 1);
            }
        }
        // Sun visibility (PCSS) → live-frame denoise → lighting (ADR-045); timed together in the lighting slot.
        {
            let tv = wgpu::BindingResource::TextureView;
            let sbg = self.bind(
                d,
                &self.pipes.sun_shadow.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    tv(&t.depth),
                    tv(&t.normal),
                    tv(&self.shadow_view),
                    wgpu::BindingResource::Sampler(&self.s_shadow),
                    tv(&self.shadow_near_view),
                    tv(&self.shadow_min_full[0]),
                    tv(&self.shadow_min_full[1]),
                    tv(&t.sun_raw),
                ],
            );
            let fbg = self.bind(
                d,
                &self.pipes.shadow_filter.get_bind_group_layout(0),
                &[ub.clone(), tv(&t.sun_raw), tv(&t.depth), tv(&t.normal), tv(&t.sun)],
            );
            let bg = self.bind(
                d,
                &self.pipes.lighting.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    tv(&t.depth),
                    tv(&t.albedo),
                    tv(&t.normal),
                    tv(&t.sun),
                    tv(&t.ao_filt),
                    self.sky_buf.as_entire_binding(),
                    scene.gi.probes.as_entire_binding(),
                    tv(&t.hdr),
                    tv(&t.gi_filt[1]),
                    tv(&t.radiance),
                    tv(&t.gi_geo),
                ],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("lighting"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::LIGHTING)),
            });
            p.set_pipeline(&self.pipes.sun_shadow);
            p.set_bind_group(0, &sbg, &[]);
            p.dispatch_workgroups(groups.0, groups.1, 1);
            p.set_pipeline(&self.pipes.shadow_filter);
            p.set_bind_group(0, &fbg, &[]);
            p.dispatch_workgroups(groups.0, groups.1, 1);
            p.set_pipeline(&self.pipes.lighting);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(groups.0, groups.1, 1);
        }
        // Water over the lit image (ADR-058): reads this frame's radiance and depth, writes colour + its motion.
        if let Some(wg) = &self.water {
            let tv = wgpu::BindingResource::TextureView;
            let bg = self.bind(
                d,
                &self.pipes.water[0].get_bind_group_layout(0),
                &[
                    self.uniforms.as_entire_binding(),
                    tv(&t.depth),
                    tv(&t.normal),
                    tv(&t.radiance),
                    tv(&scene.gi.sdf_view),
                    tv(&scene.gi.alb_view),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    tv(&self.shadow_view),
                    wgpu::BindingResource::Sampler(&self.s_shadow),
                    self.sky_buf.as_entire_binding(),
                    scene.gi.probes.as_entire_binding(),
                    self.canopy_uniforms.as_entire_binding(),
                    tv(self.push_view()),
                ],
            );
            let att = |view| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })
            };
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("water"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.render(slot::WATER)),
                color_attachments: &[
                    att(&t.hdr),
                    att(&t.velocity),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &t.water_req,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.water_depth,
                    // Kept for the reflection passes (ADR-094 am. 2).
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_bind_group(0, &bg, &[]);
            p.set_vertex_buffer(0, wg.vbuf.slice(..));
            p.set_index_buffer(wg.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            // One pipeline per kind (ADR-094), in the mesh's order: surface, clumps, debris, falls.
            for (pipe, range) in self.pipes.water.iter().zip(&wg.ranges) {
                if !range.is_empty() {
                    p.set_pipeline(pipe);
                    p.draw_indexed(range.clone(), 0, 0..1);
                }
            }
            // Splashes last, blended over the water (ADR-084); same layout and bind group.
            if let Some((ob, oc)) = &wg.overlay {
                p.set_pipeline(&self.pipes.splash);
                p.set_index_buffer(ob.slice(..), wgpu::IndexFormat::Uint32);
                p.draw_indexed(0..*oc, 0, 0..1);
            }
            drop(p);
            // Reflections (ADR-094 am. 2): traced at half resolution, then added to the image.
            let tv = wgpu::BindingResource::TextureView;
            let rbg = self.bind(
                d,
                &self.pipes.water_refl.get_bind_group_layout(0),
                &[
                    self.uniforms.as_entire_binding(),
                    tv(&t.depth),
                    tv(&t.normal),
                    tv(&t.radiance),
                    tv(&scene.gi.sdf_view),
                    tv(&scene.gi.alb_view),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    tv(&self.shadow_view),
                    wgpu::BindingResource::Sampler(&self.s_shadow),
                    self.sky_buf.as_entire_binding(),
                    scene.gi.probes.as_entire_binding(),
                    tv(&t.water_req),
                    tv(&t.water_depth),
                    tv(&t.water_refl),
                ],
            );
            {
                let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("water_refl"),
                    timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::WATER_REFL)),
                });
                p.set_pipeline(&self.pipes.water_refl);
                p.set_bind_group(0, &rbg, &[]);
                p.dispatch_workgroups(w.div_ceil(2).div_ceil(8), h.div_ceil(2).div_ceil(8), 1);
            }
            let cbg = self.bind(
                d,
                &self.pipes.water_comp.get_bind_group_layout(0),
                &[
                    self.uniforms.as_entire_binding(),
                    tv(&t.water_req),
                    tv(&t.water_depth),
                    tv(&t.water_refl),
                    self.sky_buf.as_entire_binding(),
                ],
            );
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("water_comp"),
                timestamp_writes: None,
                color_attachments: &[att(&t.hdr)],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&self.pipes.water_comp);
            p.set_bind_group(0, &cbg, &[]);
            p.draw(0..3, 0..1);
        }
        // Temporal accumulation.
        let (src, dst) = ((self.frame_index as usize + 1) % 2, self.frame_index as usize % 2);
        {
            let bg = self.bind(
                d,
                &self.pipes.accumulate.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.hdr),
                    wgpu::BindingResource::TextureView(&t.hist[src]),
                    wgpu::BindingResource::TextureView(&t.depth),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    wgpu::BindingResource::TextureView(&t.hist[dst]),
                    wgpu::BindingResource::TextureView(&t.velocity),
                ],
            );
            let bg_up = self.bind(
                d,
                &self.pipes.accumulate_up.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.hdr),
                    wgpu::BindingResource::TextureView(&t.hist[src]),
                    wgpu::BindingResource::TextureView(&t.depth),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    wgpu::BindingResource::TextureView(&t.hist[dst]),
                    wgpu::BindingResource::TextureView(&t.velocity),
                ],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("accumulate"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::TAA)),
            });
            if self.settings.output.is_some() {
                p.set_pipeline(&self.pipes.accumulate_up);
                p.set_bind_group(0, &bg_up, &[]);
                p.dispatch_workgroups(out_groups.0, out_groups.1, 1);
            } else {
                p.set_pipeline(&self.pipes.accumulate);
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(groups.0, groups.1, 1);
            }
        }
        // Shadow-aware exposure: mean sunlit fraction of the frame.
        {
            let bg = self.bind(
                d,
                &self.pipes.exposure_reduce.get_bind_group_layout(0),
                &[
                    ub.clone(),
                    wgpu::BindingResource::TextureView(&t.radiance),
                    wgpu::BindingResource::TextureView(&t.depth),
                    self.exposure_buf.as_entire_binding(),
                ],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("exposure_reduce"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::EXPOSURE)),
            });
            p.set_pipeline(&self.pipes.exposure_reduce);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        // Bloom pyramid from the accumulated HDR image.
        {
            let tv = wgpu::BindingResource::TextureView;
            let lin = wgpu::BindingResource::Sampler(&self.s_linear);
            let n = BLOOM_LEVELS as usize;
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("bloom"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::BLOOM)),
            });
            p.set_pipeline(&self.pipes.bloom_down);
            for i in 0..n {
                let src = if i == 0 { &t.hist[dst] } else { &t.bloom_down[i - 1] };
                let bg = self.bind(
                    d,
                    &self.pipes.bloom_down.get_bind_group_layout(0),
                    &[tv(src), lin.clone(), tv(&t.bloom_down[i])],
                );
                let (bw, bh) = t.bloom_sizes[i];
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(bw.div_ceil(8), bh.div_ceil(8), 1);
            }
            p.set_pipeline(&self.pipes.bloom_up);
            for i in (0..n - 1).rev() {
                let up = if i == n - 2 { &t.bloom_down[n - 1] } else { &t.bloom_up[i + 1] };
                let bg = self.bind(
                    d,
                    &self.pipes.bloom_up.get_bind_group_layout(0),
                    &[tv(&t.bloom_down[i]), tv(up), lin.clone(), tv(&t.bloom_up[i])],
                );
                let (bw, bh) = t.bloom_sizes[i];
                p.set_bind_group(0, &bg, &[]);
                p.dispatch_workgroups(bw.div_ceil(8), bh.div_ceil(8), 1);
            }
        }
        // Tonemap.
        {
            let bg = self.bind(
                d,
                &self.pipes.tonemap.get_bind_group_layout(0),
                &[
                    ub,
                    wgpu::BindingResource::TextureView(&t.hist[dst]),
                    wgpu::BindingResource::TextureView(&t.ldr_view),
                    wgpu::BindingResource::TextureView(&t.bloom_up[0]),
                    wgpu::BindingResource::Sampler(&self.s_linear),
                    self.exposure_buf.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&t.depth),
                ],
            );
            let mut p = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("tonemap"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.compute(slot::TONEMAP)),
            });
            p.set_pipeline(&self.pipes.tonemap);
            p.set_bind_group(0, &bg, &[]);
            p.dispatch_workgroups(out_groups.0, out_groups.1, 1);
        }
        // Wind lines over the tonemapped image, depth-tested against the scene (ADR-021).
        if let Some(g) = &self.grass
            && look.wind.lines > 0.0
            && look.wind.strength > 0.0
        {
            let bg = self.bind(
                d,
                &self.pipes.wind_lines.get_bind_group_layout(0),
                &[
                    self.uniforms.as_entire_binding(),
                    g.uniforms.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&g.height_view),
                    wgpu::BindingResource::TextureView(&t.depth),
                ],
            );
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("wind_lines"),
                timestamp_writes: self.profiler.as_ref().map(|p| p.render(slot::WIND_LINES)),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.ldr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                // Depth-tested in the shader: the internal depth can be smaller than this output (ADR-050).
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&self.pipes.wind_lines);
            p.set_bind_group(0, &bg, &[]);
            p.draw(0..114, 0..WIND_LINE_SLOTS);
        }
        if let Some(p) = &self.profiler {
            p.resolve(&mut enc);
        }
        ctx.queue.submit([enc.finish()]);
        self.frame_index += 1;
        self.accum += 1;
        self.gi_cursor = (self.gi_cursor + per_frame) % probe_count.max(1);
    }

    /// Per-pass GPU durations (ms) of the last rendered frame; empty unless `profile` is on and supported.
    pub fn gpu_timings(&self, ctx: &GpuContext) -> Vec<(&'static str, f64)> {
        self.profiler.as_ref().map(|p| p.read(&ctx.device)).unwrap_or_default()
    }

    /// Instances drawn last frame: [near blades, far blades, far tufts, flowers] (benchmarks; stalls). `None`
    /// without grass.
    pub fn grass_counts(&self, ctx: &GpuContext) -> Option<[u32; 4]> {
        let g = self.grass.as_ref()?;
        let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grass_counts"),
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        for (k, a) in [&g.args, &g.args_far, &g.args_tuft, &g.fargs].into_iter().enumerate() {
            enc.copy_buffer_to_buffer(a, 4, &buf, k as u64 * 4, 4);
        }
        ctx.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        ctx.wait_idle();
        let data = slice.get_mapped_range().ok()?;
        let v: &[u32] = bytemuck::cast_slice(&data);
        Some([v[0], v[1], v[2], v[3]])
    }

    /// Bricks drawn last frame per cull set (camera, near cascade, far cascade): [hand-cut blocks, boxes], summed
    /// over the wall buffers. Diagnostics (bench); waits for the GPU.
    pub fn wall_counts(&self, ctx: &GpuContext) -> [[u32; 2]; WALL_VIEWS] {
        let walls: Vec<&WallInst> = self.walls.iter().filter(|w| w.count > 0).collect();
        let mut out = [[0; 2]; WALL_VIEWS];
        if walls.is_empty() {
            return out;
        }
        let n = (walls.len() * WALL_SETS) as u64;
        let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wall_counts"),
            size: n * 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        let mut at = 0;
        for w in &walls {
            for c in &w.cull {
                enc.copy_buffer_to_buffer(&c.args, 4, &buf, at, 4);
                enc.copy_buffer_to_buffer(&c.args, 20, &buf, at + 4, 4);
                enc.copy_buffer_to_buffer(&c.args_idx, 4, &buf, at + 8, 4);
                enc.copy_buffer_to_buffer(&c.args_idx, 24, &buf, at + 12, 4);
                at += 16;
            }
        }
        ctx.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        ctx.wait_idle();
        if let Ok(data) = slice.get_mapped_range() {
            let v: &[u32] = bytemuck::cast_slice(&data);
            // Early and late sets (ADR-098) count together per view.
            // Blocks drawn indexed (ADR-098) count as blocks.
            for (k, q) in v.as_chunks::<4>().0.iter().enumerate() {
                let view = k % WALL_SETS % WALL_VIEWS;
                out[view][0] += q[0] + q[2] + q[3];
                out[view][1] += q[1];
            }
        }
        out
    }

    /// GPU time of the frame last read by `gpu_timings` (first pass start to last pass end, ms); `None` unless
    /// profiling. Unlike the pass sum it counts overlapping passes once.
    pub fn gpu_frame_ms(&self) -> Option<f64> {
        self.profiler.as_ref().map(GpuProfiler::span_ms)
    }

    /// Copy the LDR output to CPU memory as tightly packed RGBA8.
    pub fn read_output(&self, ctx: &GpuContext) -> Vec<u8> {
        let (w, h) = self.output_size();
        let row = (w * 4).div_ceil(256) * 256;
        let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = ctx.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.targets.ldr.as_image_copy(),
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
        ctx.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        ctx.wait_idle();
        let data = slice.get_mapped_range().expect("readback buffer mapped");
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let s = (y * row) as usize;
            out.extend_from_slice(&data[s..s + (w * 4) as usize]);
        }
        out
    }
}

/// AO/GI resolution (ADR-051) and its factor below the internal resolution: half, or lower so its pixel count stays
/// within `Quality::gi_budget_mp` (factor rounded to 1/8 so small window changes do not rebuild for nothing).
fn lowres_dims(s: &RenderSettings) -> ((u32, u32), f32) {
    let (w, h) = (s.width.max(1), s.height.max(1));
    let budget = s.quality.gi_budget_mp;
    let mut f = 2.0f32;
    if budget > 0.0 {
        f = f.max(((w as f32 * h as f32) / (budget * 1e6)).sqrt());
        f = (f * 8.0).ceil() / 8.0;
    }
    (((w as f32 / f).ceil() as u32, (h as f32 / f).ceil() as u32), f)
}

/// Clear value of the motion target: "no motion vector" (camera reprojection), ADR-054.
fn motion_clear() -> wgpu::LoadOp<wgpu::Color> {
    wgpu::LoadOp::Clear(wgpu::Color { r: MOTION_NONE, g: MOTION_NONE, b: 0.0, a: 0.0 })
}

/// Depth-only render pass into a shadow map.
fn depth_pass<'e>(
    enc: &'e mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<f32>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("shadow"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: target,
            depth_ops: Some(wgpu::Operations { load, store: wgpu::StoreOp::Store }),
            stencil_ops: None,
        }),
        timestamp_writes: timestamps,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// G-buffer render pass (albedo, normal, depth); `load` applies to all three (`Clear` clears to empty sky).
fn gbuffer_pass<'e>(
    enc: &'e mut wgpu::CommandEncoder,
    t: &Targets,
    label: &str,
    load: wgpu::LoadOp<()>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    let (color, depth) = match load {
        wgpu::LoadOp::Clear(()) => (wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), wgpu::LoadOp::Clear(0.0)),
        _ => (wgpu::LoadOp::Load, wgpu::LoadOp::Load),
    };
    let ops = wgpu::Operations { load: color, store: wgpu::StoreOp::Store };
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &t.albedo,
                depth_slice: None,
                resolve_target: None,
                ops,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &t.normal,
                depth_slice: None,
                resolve_target: None,
                ops,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &t.velocity,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if matches!(load, wgpu::LoadOp::Clear(())) {
                        motion_clear()
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                },
            }),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &t.depth,
            depth_ops: Some(wgpu::Operations { load: depth, store: wgpu::StoreOp::Store }),
            stencil_ops: None,
        }),
        timestamp_writes: timestamps,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// sRGB-encoded colour to linear (look colours are authored in sRGB).
fn srgb_to_linear(c: [f32; 3]) -> Vec3 {
    let f = |x: f32| {
        if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
    };
    Vec3::new(f(c[0]), f(c[1]), f(c[2]))
}
