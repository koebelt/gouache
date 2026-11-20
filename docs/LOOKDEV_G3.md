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
**Resolved (2026-11-20, user: "the grass should be greener at daytime").** Meadow green adopted in the engine default and
all G2/G3 scenes: grass [0.52, 0.70, 0.30], dry [0.72, 0.74, 0.40] (B's hue with less chroma; candidates A lime, B
neon). G1 gate scene and exp_b keep their approved ochre. Evidence: docs/shots/tod/day_sweep.png,
editor_noon_green.png; candidates vs the noon reference in docs/shots/tmp/tod/ (local).

## Temporal stability and shadows
`gouache_cli stability` on g2_pass_low (mean abs ΔY per frame; static camera | orbit 0.25°/frame):
| state | static | orbit |
|---|---|---|
| no grass | 0.0019 | 0.0039 |
| grass v2 | 0.0068 | 0.0230 |
| grass v2, wind off | 0.0069 | 0.0239 |
| + blades ≥ 1.5 px on screen, detail prefilter 6-30 m | 0.0035 | 0.0104 |
| prefilter 10-45 m, ≥ 50 % contrast kept (adopted) | 0.0042 | 0.0146 |
Shimmer was aliasing (identical with wind off), not wind. The adopted setting keeps blade texture near the camera
(docs/shots/g3/grass_prefilter.png: v2 | adopted). Blades now cast sun shadows (shared blade geometry,
`vs_shadow`). Bench numbers from this session's end are not usable: a user-launched editor was rendering at the
same time (the G1 reference bench read 18 ms instead of 7) — re-bench later.

## Flowers v1 (2026-11-17)
Four species (daisy, buttercup, poppy, lavender spikes): a stem + five-petal head (36 vertices), spawned on a 0.3 m
world grid only in full meadow (field density ≥ 0.85), in drifts (2-octave noise over ~12 m, one species per 9 m
lattice cell, 12 % strays); petals translucent; they sway and cast shadows. Bug on the way: the drift threshold sat
above the noise's real range (0.3-0.7), so no flower ever spawned; found with a forced-coverage render.
Rock fringe: grass and flowers poked through the edge of the rock surface (rock geometry forms wherever the smoothed
mask is above zero) → grass ends at any rock amount (`rock_fade` 0..0.08) dilated by one sample; three samples left a
bare 1 m apron. Evidence: docs/shots/g3/grass_flowers_v1.png (noon reference | meadow noon | meadow golden | low view).
Notes: flowers are small at mid range (the 6 px heads read as specks beyond ~15 m); lavender spikes are thin. The
palette question (yellow vs green) still stands — at noon the reference meadow is clearly green.
Timing: another editor window was running during these runs; bench later.

## User feedback: "blades too short, flowers stand straight up (stems should be organic), add a wind system"
- Grass 0.32-0.62 m (was 0.18-0.38), 0.05 m wide, 4 segments per blade (smoother curve at the new height).
- Flowers: stems are S-curved cubic Béziers (random lean 0.12-0.38 of the height, sideways curl), tapering ribbons in
  5 segments, one arched leaf low on the stem; heads face along the stem's end tangent (nodding); lavender buds follow
  the curve; stems 0.5-0.8 m so they stand just above the grass; bent stems dip instead of stretching.
- Wind system (ADR-018): steady lean + travelling gust fronts + flutter, shared by grass and flowers; gusts brighten
  the grass; editor Wind panel (strength, direction, gusts, speed, size, flutter, Calm), saved with the scene.
Evidence: docs/shots/g3/grass_tall_flower_stems.png (meadow | close | low), wind_gusts.png (the same view at wind
times 0, 0.6, 1.2, 1.8 s: lighter laid-over patches travel), editor_wind.png.

## User feedback: "grass and flowers don't have shadows; weird artefacts when zooming"
Shadows: near cascade + sun-facing foliage casters + metric PCSS tolerances + foliage offset toward the sun (ADR-019).
Evidence docs/shots/g3/near_cascade_shadows.png (top-down lit | shadow view: crisp blade and flower shadows; meadow;
G1), near_cascade_g1_check.png (G1 shadow view and lit: before | after — soft box shadows kept).
Zoom: nested world grids; docs/shots/g3/zoom_reshuffle_fix.png (two zooms 0.5 m apart, 40 m from the origin; old: the
flowers and spikes rearrange | new: everything stays put).
Remaining: in the lit image blade shadows stay subtle at golden hour (strong warm ambient fill) — the shadow view shows
them clearly; judge with the user.


## User request: "rework the grass and wind system, as close as possible to BotW" (2026-11-20, ADR-021)
What changed: world wind state (wandering direction, breathing strength); rolling waves (stretched, warped, advected
noise) with spring lag/overshoot and rustle; per-plant motion computed once in the spawn pass; push field (grass parts
around the editor cursor and springs back); silvery sheen + normal tilt on laid-over grass; wind lines.
Evidence (g2_pass, ochre-pink evening sky of the scene's authored time):
- docs/shots/g3/wind_waves_botw.png — overview at wind times 0, 1, 2 s: lighter bands sweep across the field.
- docs/shots/g3/grass_push.png — no push | a 0.6 m pusher in the near grass: blades part outward, ground shows inside.
- docs/shots/g3/wind_lines.png — meadow at 0 s and 3 s: thin streaks riding the wind (first try was 20 thick lines
  crossing the lens; now ≤ 8, ~1.3 px, kept away from the camera).
Top differences vs the BotW look as we understand it (no reference frames on disk — judge with the user):
1. Waves are still subtle from the overview (≈ 15-20 % brightening); BotW's bands read more strongly at mid range.
2. Blades are long and individually drawn; BotW's field reads as a shorter, softer mass of colour.
3. No cloud shadows rolling with the wind (BotW's fields get large moving dark patches too).
4. Wind lines are pure white strokes; BotW's have a soft glow and are a little thicker near the player.
5. No motion vectors: under TAA fast rustle softens.

## User: "grass blades should be 40-50 cm" (2026-11-20)
`GrassLook.height` 0.32-0.62 → 0.4-0.5 m; clump/centre multipliers narrowed (0.75-1.2 × 0.8-1.1 → 0.94-1.06 ×
0.97-1.03) so blades stay ≈ 0.38-0.55 m instead of 0.19-0.82 m. The mean barely moves (it was ≈ 0.43 m), so the
change reads as a more even field: no short stubble patches, no tall outliers. Standing height is lower than blade
length where the lean and wind lay blades over. Evidence: docs/shots/g3/blade_length_40_50.png (before | after).

## User: "create a new brush to set grass height and density" (2026-11-20, ADR-022)
Script scripts/sculpt/g3_grass_brush.json → scene `g3_grass_brush` + bookmark: a mown strip (0.25×), a tall meadow
(2.2×), a sparse patch (density 0.3) and a bare spot (density 0). Evidence: docs/shots/g3/grass_brush.png (raised view
before | after | the g3_meadow view after). Reads: the lawn is short and flowerless, the meadow a darker shaggy band,
the bare spot shows the ground colour. Note: a bare or mown patch shows the terrain's lime ground colour (bright next
to grass shaded by its own blades); a mown-lawn ground tint may be wanted later.

## User: "grass 60-70 cm; no bare patches when raising terrain (a little clipping is fine); more density" (ADR-023)
docs/shots/g3/grass_to_rock_foot.png: raised mound before (bare ring at the foot and inside the rim) | no rock cull at
all (blades through the rock faces) | adopted: grass to the rock foot, slight clipping at thin edges | rock hill (no
blades through cliff faces). Grass 0.6-0.7 m on a 0.07 m grid. Note: flowers read less from overviews now that they
sit among taller, denser grass (stems raised to 0.75-1.0 m so heads stay above).
Follow-up (user: "not as dense, instead thicker"): 0.1 m grid, 8 cm blades. docs/shots/g3/grass_thick_blades.png
(dense 0.07 m × 5 cm | 0.1 m × 8 cm | meadow close-up): same cover from above, broader leafy blades up close.
Follow-up 2 (user: "bit less dense"): 0.12 m grid. docs/shots/g3/grass_less_dense.png (0.1 m | 0.12 m | meadow):
airier up close, still full cover from above.

## Flowers v2 vs ref 03 (2026-11-20, ADR-026)
Bookmarks `g3_ref03` (low meadow view, ref 03's framing on our glade) and `g3_flowers_close`, `--tod 0.5`.
Evidence: docs/shots/g3/flowers_v2.png (v1 star heads | v2 | v2 close). Local only (reference pixels):
docs/shots/tmp/fl/ref03_side_by_side.png.
Top differences remaining vs ref 03:
1. Foreground density and scale: ref 03's camera sits at flower height with a packed bank of hand-sized heads; ours
   reads as scattered heads over tall grass (grass 0.6-0.7 m is the user's choice; a flower-bank brush or a denser
   "foreground meadow" drift would close it).
2. Palette balance: ref is pink/white dominant with orange accents; ours leans orange (two orange species).
3. Petals: ref petals are translucent with painted veins and soft edges; ours are smooth flat-coloured cups.
4. Midground: ref has a continuous white/pink speckle receding; ours is patchy (9 m drifts, coverage 0.35).
5. Grass: ref is short, bright yellow-green under the flowers; ours tall and yellower (user-approved height/palette).

## Grass variants by rule (2026-11-20, ADR-027)
Evidence: docs/shots/g3/grass_variants.png — pond (reeds on the bank, clover-free moist ring), rock foot (ferns),
clover patch (bookmark `g3_clover`: rosettes in short grass; straw-coloured dry ridge on the right), meadow (ferns by the
slab, trampled path edges), overview (dry ridge on the hill top, patches read at 60 m). Found on the way (debug views
in docs/shots/tmp/fl/dbg_*): reeds first spread into every hollow (hollows reached 0.5 moisture) → reeds need > 0.55;
the first fern was a 7-petal "flower" lying flat (read as a green star) → real fronds; clover at 4.5 cm read as specks
and shaded pale teal under sky light → 9 cm, darker green.
Top differences / next: reeds want seed heads; dry patches could carry seed-head grass; clover flowers (white balls);
ferns in G4 woodland shade; far LOD 50-400 m (cards/patches) still missing.

## Far grass (2026-11-20, ADR-028)
Bookmarks `g3_far_grass` (eye 1.8 m, near focus, looking across the glade) and `g3_far_grass_high` (7 m).
docs/shots/g3/far_grass.png: high view before | after | tufts tinted magenta; low view before | after | magenta.
The bald, smooth far hill becomes grass; the blade→tuft handoff is not visible. Found: v1 cards up to 1.3 m wide read
as triangles on the hill silhouette → width capped at 0.5 m, more pairs per cell; cards overhung the path → footprint
density. Next: far flowers as speckle, so drifts don't end at 48 m.

## Far flowers as speckle (2026-11-20, ADR-029)
docs/shots/g3/far_flowers.png: g3_far_grass_high before | after (drifts continue as speckle over the far ridges) | low
view (speckle lines the horizon). First try (rate 9, size 0.35) read thinner than the near drifts it continues →
rate 16, size 0.42.

## Tools disturb the grass (2026-11-20, ADR-030)
docs/shots/g3/grass_disturb.png (bookmark `g3_disturb`, a kick of 5 over 2.5 m at (1, 9)): none | 0.05 | 0.25 | 0.5 |
0.9 | 1.6 s — the grass fans outward (flowers tip away), swings back past rest, settles. Reads more strongly moving (in
the editor) than in stills; kicks raised 3.5 → 5 after the first look.

## Seasonal palettes (2026-11-20, ADR-031)
docs/shots/g3/seasons.png: g3_far_grass_high and the overview at days 115 (spring), 200 (summer), 320 (autumn),
15 (winter), `--tod 0.45`. First pass: spring neon-lime (blade tip lightening amplifies a green shift) and autumn
uniformly orange → milder spring shift, less saturated autumn, dry multiplier 1.5 → 1.25. Winter reads dark-brown:
dormant straw under a low January sun; snow is not in scope yet.
