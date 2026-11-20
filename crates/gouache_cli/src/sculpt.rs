//! `gouache_cli sculpt`: replay a recorded terrain-brush script (MASTER_SPEC §11.1/§12 "recorded tool-input
//! scripts") into a scene's `terrain_edits`, write the resulting scene and render it.

use std::path::Path;

use anyhow::{Context, Result};
use gouache_procgen::brush::{DAB_SPACING, resample_path};
use gouache_procgen::{BrushKind, BrushStroke};
use gouache_world::{Bookmark, SceneDoc, load_json};
use serde::Deserialize;

/// One scripted stroke: what a user drag would produce.
#[derive(Deserialize)]
struct ScriptStroke {
    brush: BrushKind,
    radius: f32,
    strength: f32,
    /// Cursor path (world x, z).
    path: Vec<[f32; 2]>,
    /// Passes back and forth over the path (scrubbing).
    #[serde(default = "one")]
    repeat: u32,
    /// Extra dabs while holding still at the end of the path.
    #[serde(default)]
    dwell: u32,
    /// Flat core fraction (plateaus).
    #[serde(default)]
    hardness: f32,
}

fn one() -> u32 {
    1
}

#[derive(Deserialize)]
struct Script {
    strokes: Vec<ScriptStroke>,
}

/// Turn a scripted drag into the dabs the editor would record.
fn to_stroke(s: &ScriptStroke) -> BrushStroke {
    let mut dabs = Vec::new();
    if let Some(&first) = s.path.first() {
        let spacing = s.radius * DAB_SPACING;
        for pass in 0..s.repeat.max(1) {
            let mut path = s.path.clone();
            if pass % 2 == 1 {
                path.reverse();
            }
            dabs.push(path[0]);
            dabs.extend(resample_path(&path, spacing, 0.0).0);
        }
        let last = *s.path.last().unwrap_or(&first);
        dabs.extend(std::iter::repeat_n(last, s.dwell as usize));
    }
    BrushStroke { brush: s.brush, radius: s.radius, strength: s.strength, dabs, hardness: s.hardness }
}

/// Apply `script` to the bookmark's scene, write `out_scene`, render `out_png`.
pub fn run(bookmark: &Path, script: &Path, out_scene: &Path, out_png: &Path, w: u32, h: u32) -> Result<()> {
    let bm: Bookmark = load_json(bookmark)?;
    let mut doc: SceneDoc = load_json(Path::new(&bm.scene))?;
    doc.sync_season(&bm.look.clone().unwrap_or_else(|| doc.look.clone()));
    let script: Script = load_json(script)?;
    let before = doc.terrain_edits.len();
    // Tool-input semantics: like the editor, a ramp takes its end heights from the terrain as sculpted so far
    // (the script gives only the drag; any heights it carries are ignored).
    let mut hf = gouache_buildings::scene_build::terrain(&doc);
    for s in &script.strokes {
        let mut stroke = to_stroke(s);
        if let (BrushKind::Ramp { .. }, Some(a), Some(b)) = (stroke.brush, s.path.first(), s.path.last()) {
            let from = [a[0], hf.sample(a[0], a[1]), a[1]];
            let to = [b[0], hf.sample(b[0], b[1]), b[1]];
            stroke.brush = BrushKind::Ramp { from, to };
            stroke.dabs = gouache_procgen::brush::segment_dabs(*a, *b, s.radius * DAB_SPACING);
        }
        hf.apply_stroke(&stroke);
        doc.terrain_edits.push(stroke);
    }
    let dabs: usize = doc.terrain_edits[before..].iter().map(|s| s.dabs.len()).sum();
    // Interaction time the script stands for (G2 pass: "under 2 minutes"): drags at a brisk 8 m/s, held dabs at the
    // editor's 30/s dwell rate, 2 s per stroke to pick the tool and aim.
    let secs: f32 = script
        .strokes
        .iter()
        .map(|s| {
            let len: f32 = s
                .path
                .windows(2)
                .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
                .sum();
            2.0 + len * s.repeat.max(1) as f32 / 8.0 + s.dwell as f32 / 30.0
        })
        .sum();
    println!("estimated interaction time: {secs:.0} s ({} strokes)", script.strokes.len());
    let json = serde_json::to_string_pretty(&doc)?;
    std::fs::write(out_scene, json).with_context(|| format!("writing {}", out_scene.display()))?;
    println!("{} strokes ({dabs} dabs) -> {}", doc.terrain_edits.len() - before, out_scene.display());
    let img = crate::render_shot(
        out_scene,
        &bm.camera,
        bm.look.clone(),
        None,
        w,
        h,
        96,
        gouache_render::ViewMode::Lit,
        None,
    )?;
    crate::save_png(out_png, &img, w, h)?;
    println!("wrote {}", out_png.display());
    Ok(())
}
