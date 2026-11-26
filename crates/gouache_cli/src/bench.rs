//! `gouache_cli bench` (MASTER_SPEC §12): per-pass GPU timings and p50/p95/p99 GPU frame time on the
//! interactive temporal path (slow orbit), from pass-boundary timestamp queries.

use std::path::Path;

use anyhow::{Context, Result, bail};
use glam::{Quat, Vec3};
use gouache_render::profiler::PASSES;
use gouache_render::{GiMode, GpuContext, RenderSettings, Renderer};
use gouache_world::{Bookmark, CameraSpec, SceneDoc, load_json};

fn pct(sorted: &[f64], p: f64) -> f64 {
    sorted.get(((sorted.len() as f64 - 1.0) * p).round() as usize).copied().unwrap_or(0.0)
}

/// Run the benchmark; prints a markdown report and optionally writes it to `out`.
/// `steady`: the rock layer drapes once (a camera moving over a finished scene); otherwise it re-drapes every frame
/// (worst case, as while sculpting continuously).
pub fn run(bookmark: &Path, frames: u32, w: u32, h: u32, steady: bool, out: Option<&Path>) -> Result<()> {
    let bm: Bookmark = load_json(bookmark)?;
    let mut doc: SceneDoc = load_json(Path::new(&bm.scene))?;
    doc.sync_season(&bm.look.clone().unwrap_or_else(|| doc.look.clone()));
    let mut look = bm.look.clone().unwrap_or_else(|| doc.look.clone());
    // GOUACHE_BENCH_TOD_STEP=x: a running day, the time of day moving by x per frame from the bookmark's sun (the
    // editor runs a 12-minute day: 1.16e-5 per frame at 120 fps); the sun shadow cascades re-render as it moves.
    let tod_step: f32 =
        std::env::var("GOUACHE_BENCH_TOD_STEP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    if tod_step != 0.0 && look.time.is_none() {
        let d = gouache_world::TimeOfDay::default();
        look.time = Some(gouache_world::TimeOfDay::matching_sun(
            look.sun_azimuth_deg,
            look.sun_elevation_deg,
            d.day_of_year,
            d.latitude_deg,
        ));
    }
    let built = gouache_buildings::scene_build::build(&doc);
    let vol =
        gouache_render::volume::build_volume(Some(&built.heightfield), &built.volume_meshes(), 0.5, 384);
    let ctx = GpuContext::headless()?;
    let info = ctx.info();
    let gi_mode = match std::env::var("GOUACHE_GI") {
        Ok(v) => GiMode::parse(&v).with_context(|| format!("GOUACHE_GI must be probes|screen, got {v}"))?,
        Err(_) => GiMode::default(),
    };
    // GOUACHE_BENCH_WALL=1: no timestamp queries (profiling splits foliage into extra passes), wall time only.
    let wall_only = std::env::var_os("GOUACHE_BENCH_WALL").is_some();
    let mut r =
        Renderer::new(&ctx, RenderSettings { gi_mode, profile: !wall_only, ..crate::output_settings(w, h) })?;
    r.set_scene(&ctx, &built.meshes, &vol);
    r.set_trees(&ctx, &built.trees);
    r.set_boulders(&ctx, &built.boulders());
    r.set_walls(&ctx, &built.walls, 0);
    crate::install_rocks(&mut r, &ctx, &doc, &built.heightfield);
    let warmup = 16;
    let mut per_pass = vec![Vec::new(); PASSES.len()];
    let mut totals = Vec::new();
    // Wall time per frame (encode + GPU, the timestamp readback waits for the GPU): includes work outside the timed
    // passes (copies, pass gaps).
    let mut walls = Vec::new();
    let mut cpus = Vec::new();
    for i in 0..frames + warmup {
        let target = Vec3::from(bm.camera.target);
        let eye = Quat::from_rotation_y((0.1 * i as f32).to_radians()) * (Vec3::from(bm.camera.eye) - target)
            + target;
        let cam = CameraSpec { eye: eye.to_array(), ..bm.camera.clone() };
        if !steady {
            r.touch_rocks();
        }
        if let Some(t) = look.time.as_mut().filter(|_| tod_step != 0.0) {
            t.tod = (t.tod + tod_step).rem_euclid(1.0);
        }
        let t0 = std::time::Instant::now();
        r.render(&ctx, &cam, &look, false, i as f32 / 60.0);
        let cpu = t0.elapsed().as_secs_f64() * 1e3;
        if wall_only {
            ctx.wait_idle();
        }
        let t = r.gpu_timings(&ctx);
        let wall = t0.elapsed().as_secs_f64() * 1e3;
        if t.is_empty() && !wall_only {
            bail!("timestamp queries unsupported on {} ({})", info.name, info.backend);
        }
        // GOUACHE_BENCH_SERIES=1: every frame's wall time (finding periodic hitches).
        if std::env::var_os("GOUACHE_BENCH_SERIES").is_some() {
            eprintln!("frame {i}: wall {wall:.2} ms, encode {cpu:.2} ms");
        }
        if i >= warmup {
            totals.push(t.iter().map(|(_, ms)| ms).sum::<f64>());
            walls.push(wall);
            cpus.push(cpu);
            for (k, (_, ms)) in t.iter().enumerate() {
                per_pass[k].push(*ms);
            }
        }
    }
    let mut sorted = totals.clone();
    sorted.sort_by(f64::total_cmp);
    walls.sort_by(f64::total_cmp);
    cpus.sort_by(f64::total_cmp);
    let mut rep = format!(
        "# GPU bench: {} ({}) — {}x{}, {frames} frames, GI {gi_mode:?}, scene {}\n\n\
         GPU frame time: p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms ({}); wall p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms (CPU encode p50 {:.2} ms)\n\n\
         | pass | mean ms |\n|---|---|\n",
        info.name,
        info.backend,
        w,
        h,
        doc.name,
        pct(&sorted, 0.5),
        pct(&sorted, 0.95),
        pct(&sorted, 0.99),
        if steady { "steady: rocks draped once" } else { "worst case: rocks re-draped every frame" },
        pct(&walls, 0.5),
        pct(&walls, 0.95),
        pct(&walls, 0.99),
        pct(&cpus, 0.5)
    );
    for (name, v) in PASSES.iter().zip(&per_pass) {
        rep += &format!("| {name} | {:.3} |\n", v.iter().sum::<f64>() / v.len().max(1) as f64);
    }
    if let Some([near, far, tufts, flowers]) = r.grass_counts(&ctx) {
        rep += &format!(
            "\nFoliage instances (last frame): {near} near blades, {far} far blades, {tufts} tufts, {flowers} flowers\n"
        );
    }
    if !built.walls.is_empty() {
        let [cam, scene, near] = r.wall_counts(&ctx);
        rep += &format!(
            "Bricks (last frame, of {}): camera {} blocks + {} boxes; scene cascade {} + {}; near cascade {} + {}\n",
            built.walls.len(),
            cam[0],
            cam[1],
            scene[0],
            scene[1],
            near[0],
            near[1]
        );
    }
    // GOUACHE_BENCH_VARIANTS="name=dir,…": the same frames again with each shader directory in turn (wall time;
    // ablations: a pass emptied in a copy of the shaders shows its cost), in this one process and scene.
    if let Ok(list) = std::env::var("GOUACHE_BENCH_VARIANTS") {
        for item in list.split(',').filter(|v| !v.is_empty()) {
            let (name, dir) = item.split_once('=').unwrap_or((item, item));
            r.set_shader_root(&ctx, Path::new(dir)).with_context(|| format!("shaders of variant {name}"))?;
            let mut v = Vec::new();
            for i in 0..frames + warmup {
                let target = Vec3::from(bm.camera.target);
                let eye = Quat::from_rotation_y((0.1 * i as f32).to_radians())
                    * (Vec3::from(bm.camera.eye) - target)
                    + target;
                let cam = CameraSpec { eye: eye.to_array(), ..bm.camera.clone() };
                if !steady {
                    r.touch_rocks();
                }
                if let Some(t) = look.time.as_mut().filter(|_| tod_step != 0.0) {
                    t.tod = (t.tod + tod_step).rem_euclid(1.0);
                }
                let t0 = std::time::Instant::now();
                r.render(&ctx, &cam, &look, false, i as f32 / 60.0);
                ctx.wait_idle();
                let _ = r.gpu_timings(&ctx);
                if i >= warmup {
                    v.push(t0.elapsed().as_secs_f64() * 1e3);
                }
            }
            v.sort_by(f64::total_cmp);
            rep += &format!("variant {name}: wall p50 {:.2} ms, p95 {:.2} ms\n", pct(&v, 0.5), pct(&v, 0.95));
        }
    }
    print!("{rep}");
    if let Some(p) = out {
        std::fs::write(p, &rep).with_context(|| format!("writing {}", p.display()))?;
    }
    Ok(())
}
