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
