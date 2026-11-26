//! `gouache_cli`: headless tools — shot, contact, match, golden, hash.

mod bench;
mod imageops;
mod matcher;
mod metrics;
mod sculpt;
mod stability;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use gouache_render::{GiMode, GpuContext, RenderSettings, Renderer, ViewMode};
use gouache_world::{Bookmark, CameraSpec, Look, SceneDoc, TimeOfDay, load_json};

#[derive(Parser)]
#[command(name = "gouache_cli", about = "Gouache headless tools")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Render a scene from a camera bookmark to PNG.
    Shot {
        /// Camera bookmark JSON (also names the scene).
        #[arg(long)]
        bookmark: PathBuf,
        /// Override scene JSON.
        #[arg(long)]
        scene: Option<PathBuf>,
        /// Output PNG.
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 1920)]
        width: u32,
        #[arg(long, default_value_t = 1080)]
        height: u32,
        /// Accumulated frames (GI convergence + supersampling).
        #[arg(long, default_value_t = 96)]
        frames: u32,
        /// View mode: lit, indirect, ao, shadow, normals, clay.
        #[arg(long, default_value = "lit")]
        view: String,
        /// Look override JSON (merged over scene look).
        #[arg(long)]
        look: Option<PathBuf>,
        /// Time of day in [0, 1): enables the keyframe sequence + solar sun (keeps the look's other values).
        #[arg(long)]
        tod: Option<f32>,
    },
    /// Grid several PNGs into one contact sheet.
    Contact {
        /// Output PNG.
        #[arg(long)]
        out: PathBuf,
        /// Columns.
        #[arg(long, default_value_t = 3)]
        cols: u32,
        /// Tile width.
        #[arg(long, default_value_t = 640)]
        tile: u32,
        /// Inputs.
        inputs: Vec<PathBuf>,
    },
    /// Reference-match loop: render at the reference camera and compare (docs/MASTER_SPEC.md §11).
    Match {
        /// Reference name (docs/reference/<name>.match.json).
        #[arg(long = "ref")]
        reference: String,
        /// Accumulated frames.
        #[arg(long, default_value_t = 96)]
        frames: u32,
        /// Compare an existing render instead of rendering.
        #[arg(long)]
        ours: Option<PathBuf>,
        /// Iteration label (default: next free iter_NN).
        #[arg(long)]
        iter: Option<u32>,
    },
    /// Compare a render against a golden image with perceptual tolerance.
    Golden {
        /// Candidate PNG.
        #[arg(long)]
        candidate: PathBuf,
        /// Golden PNG.
        #[arg(long)]
        golden: PathBuf,
        /// Max allowed mean ΔE (OKLab×100).
        #[arg(long, default_value_t = 2.0)]
        max_mean_de: f32,
    },
    /// Crop rectangles (x,y,w,h) out of an image: `--rect name:x,y,w,h` (repeatable).
    Crop {
        /// Input image.
        #[arg(long)]
        input: PathBuf,
        /// Output directory.
        #[arg(long)]
        out_dir: PathBuf,
        /// name:x,y,w,h
        #[arg(long = "rect")]
        rects: Vec<String>,
    },
    /// GPU benchmark (§12): per-pass timings and p50/p95/p99 GPU frame time.
    Bench {
        /// Camera bookmark JSON.
        #[arg(long)]
        bookmark: PathBuf,
        #[arg(long, default_value_t = 120)]
        frames: u32,
        #[arg(long, default_value_t = 1920)]
        width: u32,
        #[arg(long, default_value_t = 1080)]
        height: u32,
        /// Drape the rocks once instead of every frame (camera over a finished scene, not sculpting).
        #[arg(long)]
        steady: bool,
        /// Write the markdown report here.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Replay a terrain-brush script into a scene, write the scene and render it (G2).
    Sculpt {
        /// Camera bookmark JSON (names the input scene).
        #[arg(long)]
        bookmark: PathBuf,
        /// Script JSON: {"strokes":[{"brush":{"kind":"raise"},"radius":8,"strength":0.05,"path":[[x,z],..]}]}.
        #[arg(long)]
        script: PathBuf,
        /// Output scene JSON (input scene + appended terrain_edits).
        #[arg(long)]
        out_scene: PathBuf,
        /// Output PNG.
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 1920)]
        width: u32,
        #[arg(long, default_value_t = 1080)]
        height: u32,
    },
    /// Temporal stability (§12): slow orbit with the interactive temporal path; reports flicker.
    Stability {
        /// Camera bookmark JSON.
        #[arg(long)]
        bookmark: PathBuf,
        /// Output directory (report.md + sample frames).
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 60)]
        frames: u32,
        /// Orbit speed (degrees per frame).
        #[arg(long, default_value_t = 0.25)]
        deg_per_frame: f32,
        #[arg(long, default_value_t = 960)]
        width: u32,
        #[arg(long, default_value_t = 540)]
        height: u32,
    },
    /// Print deterministic content hashes of a scene's generated meshes.
    Hash {
        /// Scene JSON.
        #[arg(long)]
        scene: PathBuf,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Shot { bookmark, scene, out, width, height, frames, view, look, tod } => {
            let bm: Bookmark = load_json(&bookmark)?;
            let scene_path = scene.unwrap_or_else(|| PathBuf::from(&bm.scene));
            let view = ViewMode::parse(&view).with_context(|| format!("unknown view {view}"))?;
            let look_override: Option<Look> = look.map(|p| load_json(&p)).transpose()?;
            let img = render_shot(
                &scene_path,
                &bm.camera,
                bm.look.clone(),
                look_override,
                width,
                height,
                frames,
                view,
                tod,
            )?;
            save_png(&out, &img, width, height)?;
            println!("wrote {}", out.display());
        }
        Cmd::Contact { out, cols, tile, inputs } => {
            imageops::contact_sheet(&inputs, &out, cols, tile)?;
            println!("wrote {}", out.display());
        }
        Cmd::Match { reference, frames, ours, iter } => {
            matcher::run(&reference, frames, ours.as_deref(), iter)?
        }
        Cmd::Golden { candidate, golden, max_mean_de } => {
            let de = imageops::mean_delta_e(&candidate, &golden)?;
            println!("mean ΔE = {de:.3} (max {max_mean_de})");
            if de > max_mean_de {
                bail!("golden mismatch");
            }
        }
        Cmd::Crop { input, out_dir, rects } => {
            let img = imageops::load_rgb(&input)?;
            std::fs::create_dir_all(&out_dir)?;
            for r in rects {
                let (name, nums) = r.split_once(':').context("expected name:x,y,w,h")?;
                let v: Vec<u32> = nums.split(',').map(str::parse).collect::<Result<_, _>>()?;
                anyhow::ensure!(v.len() == 4, "expected 4 numbers in {r}");
                let c = image::imageops::crop_imm(&img, v[0], v[1], v[2], v[3]).to_image();
                c.save(out_dir.join(format!("{name}.png")))?;
            }
        }
        Cmd::Bench { bookmark, frames, width, height, steady, out } => {
            bench::run(&bookmark, frames, width, height, steady, out.as_deref())?;
        }
        Cmd::Sculpt { bookmark, script, out_scene, out, width, height } => {
            sculpt::run(&bookmark, &script, &out_scene, &out, width, height)?;
        }
        Cmd::Stability { bookmark, out, frames, deg_per_frame, width, height } => {
            stability::run(&bookmark, &out, frames, deg_per_frame, width, height)?;
        }
        Cmd::Hash { scene } => {
            let doc: SceneDoc = load_json(&scene)?;
            let built = gouache_buildings::scene_build::build(&doc);
            for (i, m) in built.meshes.iter().enumerate() {
                println!("mesh {i}: tris={} hash={:016x}", m.triangles(), m.content_hash());
            }
            if doc.terrain.rocks.enabled {
                let mask = built.heightfield.rock_grid(&doc.terrain.rocks);
                let mut h = 0u64;
                for s in &mask {
                    for v in s {
                        h = gouache_math::hash_u64(h ^ u64::from(v.to_bits()));
                    }
                }
                println!("rock mask: samples={} hash={h:016x}", mask.len());
            }
        }
    }
    Ok(())
}

/// Install the scene's rock slabs (layer + heights + mask) into a renderer, if rocks are enabled.
pub(crate) fn install_rocks(
    r: &mut Renderer,
    ctx: &GpuContext,
    doc: &SceneDoc,
    hf: &gouache_procgen::Heightfield,
) {
    if let Some(rect) = gouache_buildings::scene_build::rock_rect(doc, hf) {
        let mask = hf.rock_grid(&doc.terrain.rocks);
        r.set_rocks(ctx, rect, (hf.origin, hf.cell, hf.n as u32), &hf.h, &mask);
        // GOUACHE_ROCK_WARP=0 leaves the drape unwarped (A/B shots).
        let warp = std::env::var("GOUACHE_ROCK_WARP").map_or(true, |v| v != "0");
        r.set_rock_field(ctx, &gouache_buildings::scene_build::rock_field(doc, hf, warp));
    }
    // Grass (ADR-017): the CPU grass field (rock, paths, water, paint, building pads) + heights.
    if doc.terrain.grass_field.enabled {
        let field = hf.grass_grid(&doc.terrain, &doc.pads());
        let all = [0, 0, hf.n - 1, hf.n - 1];
        let (attrs, bloom) = (hf.grass_attrs(&doc.terrain), hf.flower_rect(all));
        r.set_grass(ctx, (hf.origin, hf.cell, hf.n as u32), &hf.h, &field, &attrs, &bloom);
    }
    // Water surfaces filled from the scene's water intent (ADR-058).
    // GOUACHE_WATER=0 leaves it out (A/B shots).
    if std::env::var("GOUACHE_WATER").map_or(true, |v| v != "0") {
        r.set_water(ctx, &gouache_procgen::water_mesh(hf));
    }
}

/// Render a scene file from a camera; returns tightly packed RGBA8.
/// Renderer settings for an output of `w`×`h`: `GOUACHE_RENDER_SCALE=s` (0.25-1) renders at `s`× and upscales
/// temporally to `w`×`h` (ADR-050), as the editor does.
pub(crate) fn output_settings(w: u32, h: u32) -> RenderSettings {
    let s = std::env::var("GOUACHE_RENDER_SCALE")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(1.0)
        .clamp(0.25, 1.0);
    let (iw, ih) = ((w as f32 * s).round().max(1.0) as u32, (h as f32 * s).round().max(1.0) as u32);
    RenderSettings {
        width: iw,
        height: ih,
        output: ((iw, ih) != (w, h)).then_some((w, h)),
        ..Default::default()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_shot(
    scene_path: &Path,
    camera: &CameraSpec,
    bookmark_look: Option<Look>,
    look_override: Option<Look>,
    width: u32,
    height: u32,
    frames: u32,
    view: ViewMode,
    tod: Option<f32>,
) -> Result<Vec<u8>> {
    let t0 = Instant::now();
    let mut doc: SceneDoc = load_json(scene_path)?;
    let mut look = look_override.or(bookmark_look).unwrap_or_else(|| doc.look.clone());
    if let Some(t) = tod {
        // A static look gets the editor's time of day: oriented so its authored sun is where the day starts.
        let start = || {
            let d = TimeOfDay::default();
            TimeOfDay::matching_sun(
                look.sun_azimuth_deg,
                look.sun_elevation_deg,
                d.day_of_year,
                d.latitude_deg,
            )
        };
        let time = look.time.clone().unwrap_or_else(start);
        look.time = Some(TimeOfDay { tod: t, ..time });
    }
    // GOUACHE_DAY=1..365 picks the day of year (season, ADR-031) of a look that has a time of day.
    if let (Some(d), Some(t)) =
        (std::env::var("GOUACHE_DAY").ok().and_then(|v| v.parse::<u16>().ok()), look.time.as_mut())
    {
        t.day_of_year = d.clamp(1, 365);
    }
    doc.sync_season(&look);
    let built = gouache_buildings::scene_build::build(&doc);
    for m in &built.meshes {
        m.validate().context("generated mesh invalid")?;
    }
    let t_gen = t0.elapsed();
    let vol =
        gouache_render::volume::build_volume(Some(&built.heightfield), &built.volume_meshes(), 0.5, 384);
    let t_vol = t0.elapsed();
    let ctx = GpuContext::headless()?;
    let info = ctx.info();
    // GOUACHE_GI=probes|screen selects the primary GI technique (A/B comparisons, ADR-010).
    let gi_mode = match std::env::var("GOUACHE_GI") {
        Ok(v) => GiMode::parse(&v).with_context(|| format!("GOUACHE_GI must be probes|screen, got {v}"))?,
        Err(_) => GiMode::default(),
    };
    let mut r = Renderer::new(&ctx, RenderSettings { view, gi_mode, ..output_settings(width, height) })?;
    r.set_scene(&ctx, &built.meshes, &vol);
    r.set_trees(&ctx, &built.trees);
    r.set_boulders(&ctx, &built.boulders());
    r.set_walls(&ctx, &built.walls, 0);
    install_rocks(&mut r, &ctx, &doc, &built.heightfield);
    // GOUACHE_WIND_TIME=seconds freezes the foliage wind at that moment (documentation shots of gusts).
    if let Some(t) = std::env::var("GOUACHE_WIND_TIME").ok().and_then(|v| v.parse().ok()) {
        r.set_wind_time(t);
    }
    // GOUACHE_PUSH="x,y,z,r;x,y,z,r" pushes the grass aside (ADR-021; shots show the settled state).
    if let Ok(v) = std::env::var("GOUACHE_PUSH") {
        let mut pushers = Vec::new();
        for item in v.split(';').filter(|s| !s.trim().is_empty()) {
            let p: Vec<f32> = item
                .split(',')
                .map(|x| x.trim().parse())
                .collect::<Result<_, _>>()
                .context("GOUACHE_PUSH")?;
            anyhow::ensure!(p.len() == 4, "GOUACHE_PUSH needs x,y,z,r per pusher");
            pushers.push([p[0], p[1], p[2], p[3]]);
        }
        r.set_pushers(&pushers);
    }
    // GOUACHE_BRUSH="x,z,radius" draws the editor's brush ring (documentation shots).
    if let Ok(b) = std::env::var("GOUACHE_BRUSH") {
        let v: Vec<f32> =
            b.split(',').map(str::parse).collect::<Result<_, _>>().context("GOUACHE_BRUSH=x,z,r")?;
        anyhow::ensure!(v.len() == 3, "GOUACHE_BRUSH needs x,z,r");
        r.set_brush(Some([v[0], v[1], v[2]]));
    }
    // GOUACHE_DISTURB="x,z,radius,kick" + GOUACHE_DISTURB_AT=seconds: a tool disturbance (ADR-030) at t = 0 and a
    // live (non-still) 60 fps sequence up to that moment, captured mid-motion (still frames would settle the grass).
    let disturb = match std::env::var("GOUACHE_DISTURB") {
        Ok(v) => {
            let p: Vec<f32> = v
                .split(',')
                .map(|x| x.trim().parse())
                .collect::<Result<_, _>>()
                .context("GOUACHE_DISTURB")?;
            anyhow::ensure!(p.len() == 4, "GOUACHE_DISTURB needs x,z,radius,kick");
            let at: f32 =
                std::env::var("GOUACHE_DISTURB_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.25);
            Some((p, at))
        }
        Err(_) => None,
    };
    if let Some((p, at)) = disturb {
        let t0 = std::env::var("GOUACHE_WIND_TIME").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0f32);
        let n = (at * 60.0).round() as u32;
        r.render(&ctx, camera, &look, false, t0);
        r.disturb_grass(p[0], p[1], p[2], p[3]);
        // Live frames only (a still frame settles the push field); the static camera still accumulates under TAA.
        for i in 1..=n.max(1) {
            r.render(&ctx, camera, &look, false, t0 + i as f32 / 60.0);
        }
    } else {
        for i in 0..frames.max(1) {
            r.render(&ctx, camera, &look, true, i as f32 / 60.0);
        }
    }
    ctx.wait_idle();
    let t_render = t0.elapsed();
    let px = r.read_output(&ctx);
    eprintln!(
        "[shot] {} on {} ({}) | gen {:.0} ms, volume {:?}@{:.2}m {:.0} ms, {} frames {:.0} ms",
        doc.name,
        info.name,
        info.backend,
        t_gen.as_secs_f64() * 1e3,
        vol.dims,
        vol.voxel,
        (t_vol - t_gen).as_secs_f64() * 1e3,
        frames,
        (t_render - t_vol).as_secs_f64() * 1e3
    );
    Ok(px)
}

pub(crate) fn save_png(path: &Path, rgba: &[u8], w: u32, h: u32) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    image::save_buffer(path, rgba, w, h, image::ExtendedColorType::Rgba8)
        .with_context(|| format!("writing {}", path.display()))
}
