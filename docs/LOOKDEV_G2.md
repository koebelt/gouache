# Lookdev journal — G2 terrain & brushes

## 2026-11-17 — brush core + scripted sculpt (`gouache_cli sculpt`, scripts/sculpt/g2_landforms.json)
Evidence: docs/shots/g2/sculpt_script_before_after.png (scene g2_base → g2_sculpted, bookmark g2_overview).
1. Flatten with 30 dwell dabs turned a mound into a cylinder with a vertical rim: every dab blended toward the target,
   so even falloff 0.06 at the rim converged. Fix (tool logic): per-stroke weight capped by the falloff profile,
   blending from the stroke-start heights → soft shoulders however long the brush is held.
2. Flatten could not make a plateau (smootherstep has no flat core) → `hardness` (flat core fraction).
3. Overview (100 m from focus) drowned in haze that started 30 m from the eye → aerial perspective starts at
   max(30 m, 0.6 × focus distance) (lighting); ref-01 frame unaffected (focus 57 m → 34 m).
4. Steep flanks showed radial ribbing in AO/indirect: geometric aliasing of 0.5 m cells (teeth = 1 cell at
   15.7 px/m). Spec G2 asks for 0.25 m samples near the camera → g2_base at 0.25 m: ribbing gone
   (docs/shots/g2/rim_0.5m_vs_0.25m.png). Upsample tolerance is now also scaled by 1/(n·v) for grazing surfaces.
5. Open: whole frame soft/hazy at overview distance (bloom 0.12 + edge fade); valley floor reads only by shading
   (no material change yet: dirt/mud in hollows would help); no cliff/terrace/ramp brushes yet.

## 2026-11-17 — live sculpting in the editor
- Left-drag sculpts (picking: CPU heightfield ray march + bisection), Shift inverts raise/lower, keys 1-5 tools,
  [ ] / Shift+wheel radius, Cmd/Ctrl+Z / Shift+Z undo/redo (replay), Cmd/Ctrl+S saves strokes into the scene.
- Dirty rectangles (grown by the vertex stencil reach) regenerate vertex rows identical to `mesh()` and are written
  in place (`Renderer::update_vertices`); edits render on the clamped-TAA path, history restarts at stroke end; the
  GI volume is rebuilt on a worker thread after each stroke (`Renderer::set_volume`).
- Brush ring drawn in lighting after the GI radiance store (docs/shots/g2/brush_ring.png).
- Smoke test (`GOUACHE_EDITOR_EXIT_AFTER=240`): 2560x1440, ~11 ms/frame; a 34-dab stroke costs ~1.1-1.2 ms CPU per
  frame (picking + dabs + rows); undo restores the stroke count. Not yet verified by eye in the window.
