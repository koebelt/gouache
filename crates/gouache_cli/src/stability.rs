//! Temporal stability test (MASTER_SPEC §12): render a slow camera orbit with the interactive (non-still)
//! temporal path and measure frame-to-frame flicker. A second run with a static camera isolates pure
//! temporal noise (SSGI, shadows, AO) from motion. Writes sample frames + a contact sheet for ghosting review.

use std::path::Path;

use anyhow::{Context, Result};
use glam::{Quat, Vec3};
use gouache_render::{GiMode, GpuContext, RenderSettings, Renderer};
use gouache_world::{Bookmark, CameraSpec, SceneDoc, load_json};

/// Rec.709 luma of display-encoded RGBA8, 0..1.
fn luma(px: &[u8]) -> Vec<f32> {
    px.as_chunks::<4>()
        .0
        .iter()
        .map(|p| (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])) / 255.0)
        .collect()
}

/// Gradient energy (sum of |dY/dx| + |dY/dy|): a sharpness measure.
fn grad_energy(y: &[f32], w: usize) -> f32 {
    let h = y.len() / w.max(1);
    let mut e = 0.0;
    for r in 0..h.saturating_sub(1) {
        for c in 0..w.saturating_sub(1) {
            let i = r * w + c;
            e += (y[i + 1] - y[i]).abs() + (y[i + w] - y[i]).abs();
        }
    }
    e
}

fn orbit(cam: &CameraSpec, deg: f32) -> CameraSpec {
    let target = Vec3::from(cam.target);
    let eye = Quat::from_rotation_y(deg.to_radians()) * (Vec3::from(cam.eye) - target) + target;
    CameraSpec { eye: eye.to_array(), ..cam.clone() }
}

/// Zoom (dolly toward the target) by a factor per frame (GOUACHE_STABILITY_DOLLY, e.g. 1.01 = out 1 %/frame);
/// replaces the orbit when set.
fn dolly(cam: &CameraSpec, frame: f32) -> Option<CameraSpec> {
    let f: f32 = std::env::var("GOUACHE_STABILITY_DOLLY").ok()?.parse().ok()?;
    let target = Vec3::from(cam.target);
    let eye = target + (Vec3::from(cam.eye) - target) * f.powf(frame);
    Some(CameraSpec { eye: eye.to_array(), ..cam.clone() })
}

fn moved(cam: &CameraSpec, deg_per_frame: f32, i: u32) -> CameraSpec {
    if deg_per_frame == 0.0 {
        return cam.clone();
    }
    dolly(cam, i as f32).unwrap_or_else(|| orbit(cam, deg_per_frame * i as f32))
}

/// Flicker statistics of one sequence: mean and 95th percentile (over frames) of the mean absolute luma change.
struct Flicker {
    mean: f32,
    p95: f32,
    /// Luma of the last frame (for the sharpness comparison).
    last: Vec<f32>,
}

#[allow(clippy::too_many_arguments)]
fn run_sequence(
    ctx: &GpuContext,
    r: &mut Renderer,
    bm: &Bookmark,
    look: &gouache_world::Look,
    frames: u32,
    deg_per_frame: f32,
    warmup: u32,
    save: Option<(&Path, u32, u32)>,
) -> Result<Flicker> {
    r.reset_history();
    let mut prev: Option<Vec<f32>> = None;
    let mut diffs = Vec::new();
    // GOUACHE_STABILITY_TOD_STEP=x moves the time of day by x per frame (a running day: moving sun shadows).
    let tod_step: f32 =
        std::env::var("GOUACHE_STABILITY_TOD_STEP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let mut look = look.clone();
    for i in 0..frames {
        let cam = moved(&bm.camera, deg_per_frame, i);
        if tod_step != 0.0
            && let Some(t) = look.time.as_mut()
        {
            t.tod = (t.tod + tod_step).rem_euclid(1.0);
        }
        let look = &look;
        r.render(ctx, &cam, look, false, i as f32 / 60.0);
        let px = r.read_output(ctx);
        let y = luma(&px);
        if let Some(p) = &prev
            && i >= warmup
        {
            let d: f32 = y.iter().zip(p).map(|(a, b)| (a - b).abs()).sum::<f32>() / y.len() as f32;
            diffs.push(d);
        }
        if let Some((dir, w, h)) = save
            && i % (frames / 4).max(1) == frames / 4 - 1
        {
            crate::save_png(&dir.join(format!("frame_{i:03}.png")), &px, w, h)?;
        }
        prev = Some(y);
    }
    let mean = diffs.iter().sum::<f32>() / diffs.len().max(1) as f32;
    let mut sorted = diffs.clone();
    sorted.sort_by(f32::total_cmp);
    let p95 = sorted.get((sorted.len() as f32 * 0.95) as usize).copied().unwrap_or(mean);
    Ok(Flicker { mean, p95, last: prev.unwrap_or_default() })
}

/// Run the stability test and print a report.
pub fn run(bookmark: &Path, out_dir: &Path, frames: u32, deg_per_frame: f32, w: u32, h: u32) -> Result<()> {
    let bm: Bookmark = load_json(bookmark)?;
    let mut doc: SceneDoc = load_json(Path::new(&bm.scene))?;
    doc.sync_season(&bm.look.clone().unwrap_or_else(|| doc.look.clone()));
    let mut look = bm.look.clone().unwrap_or_else(|| doc.look.clone());
    // GOUACHE_STABILITY_TOD=t: run at time of day t (the editor's sun-matched day for static looks).
    if let Some(t) = std::env::var("GOUACHE_STABILITY_TOD").ok().and_then(|v| v.parse::<f32>().ok()) {
        let d = gouache_world::TimeOfDay::default();
        let time = look.time.clone().unwrap_or_else(|| {
            gouache_world::TimeOfDay::matching_sun(
                look.sun_azimuth_deg,
                look.sun_elevation_deg,
                d.day_of_year,
                d.latitude_deg,
            )
        });
        look.time = Some(gouache_world::TimeOfDay { tod: t, ..time });
    }
    let built = gouache_buildings::scene_build::build(&doc);
    let vol =
        gouache_render::volume::build_volume(Some(&built.heightfield), &built.volume_meshes(), 0.5, 384);
    let ctx = GpuContext::headless()?;
    let gi_mode = match std::env::var("GOUACHE_GI") {
        Ok(v) => GiMode::parse(&v).with_context(|| format!("GOUACHE_GI must be probes|screen, got {v}"))?,
        Err(_) => GiMode::default(),
    };
    let mut r = Renderer::new(&ctx, RenderSettings { gi_mode, ..crate::output_settings(w, h) })?;
    r.set_scene(&ctx, &built.meshes, &vol);
    r.set_trees(&ctx, &built.trees);
    r.set_boulders(&ctx, &built.boulders());
    r.set_walls(&ctx, &built.walls, 0);
    crate::install_rocks(&mut r, &ctx, &doc, &built.heightfield);
    std::fs::create_dir_all(out_dir)?;
    // Probes/GI warm-up so both runs start from converged world-space lighting.
    for i in 0..32 {
        r.render(&ctx, &bm.camera, &look, true, i as f32 / 60.0);
    }
    let warmup = 8;
    let still = run_sequence(&ctx, &mut r, &bm, &look, frames, 0.0, warmup, None)?;
    let moving =
        run_sequence(&ctx, &mut r, &bm, &look, frames, deg_per_frame, warmup, Some((out_dir, w, h)))?;
    // Motion softness/ghosting: last moving frame vs a converged still render from the same camera.
    let last_cam = moved(&bm.camera, deg_per_frame, frames - 1);
    for i in 0..64 {
        r.render(&ctx, &last_cam, &look, true, i as f32 / 60.0);
    }
    let reference = luma(&r.read_output(&ctx));
    crate::save_png(&out_dir.join("still_reference.png"), &r.read_output(&ctx), w, h)?;
    let motion_err: f32 = moving.last.iter().zip(&reference).map(|(a, b)| (a - b).abs()).sum::<f32>()
        / reference.len().max(1) as f32;
    let sharp = grad_energy(&moving.last, w as usize) / grad_energy(&reference, w as usize).max(1e-6);
    let report = format!(
        "# Temporal stability ({frames} frames, {w}x{h}, GI {gi_mode:?})\n\n\
         | run | mean abs ΔY per frame | p95 |\n|---|---|---|\n\
         | static camera (temporal noise) | {:.4} | {:.4} |\n\
         | orbit {deg_per_frame}°/frame | {:.4} | {:.4} |\n\n\
         Motion error (last orbit frame vs converged still, mean abs ΔY): {motion_err:.4}\n\
         Sharpness in motion (gradient energy moving / still, 1 = no softening): {sharp:.3}\n",
        still.mean, still.p95, moving.mean, moving.p95
    );
    std::fs::write(out_dir.join("report.md"), &report)?;
    print!("{report}");
    Ok(())
}
