# LOOKDEV G3 — grass and flowers

## Grass v1 (2026-11-17, ADR-017)
Scene `g2_pass` (the G2 landscape) with grass on. v1: 0.14 m spacing, 0.06 m blades → stiff, sparse "stubble" with
dark root specks between blades. v2: 0.1 m spacing (~100 candidates/m²), 0.045 m blades, lean 0.55, roots at the
ground tint (AO 0.75) → a soft field near the camera and a fine texture from above. Evidence:
docs/shots/g3/grass_v1.png (low | overview), editor_grass_paint.png (live paint stroke clears the grass).
Cost (1080p, g2_pass_low): frame p50 9.56 ms, G-buffer 1.79 ms (was ~1.3 without grass).

**Open question for the user — palette.** Blades take the scene's ground colour, which is the yellow/ochre G1
palette: the field reads as wheat. docs/shots/g3/palette_question.png compares it with a yellow-green variant (scene
grass [0.60, 0.72, 0.30], dry [0.80, 0.78, 0.42]) at golden hour and noon; the green variant is much closer to the
noon reference (sweep_summer_noon_mid). Kept unchanged pending the user's choice (it changes the approved G1 colours).
