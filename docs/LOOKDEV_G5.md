# LOOKDEV G5 — water and cascades

## Stage 1: pond surface (2026-11-21, ADR-058)
Scene `g5_water` (the G2 brush glade: a stamped pond and a dragged pond channel, + 8 trees around them); bookmarks
`g5_pond` (45° overview like ref 02), `g5_pond_low` (eye 2 m above the water). Evidence
docs/shots/g5/stage1_vs_ref02.png (ref 02 water region | g5_pond | g5_pond_low | g2_brushes overview).
Iterations:
- First test on `g2_rocks_pond` drew nothing: that scene's water disc lies 10 cm *below* its pit floor (a dry pit,
  correct). Tested on the pond-brush scene instead.
- First look: a flat muddy-tan surface. The pond floor was dry sand lit by full sun and the absorption was weak, so
  reflections drowned in a bright floor → terrain rule: wet band above the waterline, dark olive silt below it
  (also keeps grass off the floor); stronger extinction; stylised reflectance floor 0.2 (physical Fresnel at 45° is
  ~3 %, the ref's ponds read as mirrors).
- Reflections then read but sparkled: ripples 3× too steep for a calm pond → steepness 0.055 → 0.018, fine noise
  0.012 → 0.004; the waterline foam read as a bright rim → narrower and fainter.
- Not water: the jagged white teeth and smear on the pit walls in `g5_pond_low` are there with `GOUACHE_WATER=0`
  too (rock drape on near-vertical pit walls; G2 known issue).
Top differences vs ref 02's water region:
1. Ref water is slate blue-grey (hazy sky in the reflection); ours is green-black in shade, a little lighter only where
   the sky is reflected.
2. Ref surface is covered in floating orange leaves and lily pads; ours has none (litter falls onto the pond floor).
3. Cattails/reeds stand in the water in the ref; our reeds grow on the banks only.
4. Ref banks are low, muddy and grassy with a few flat stones; ours are bulky rock rims (the shore band rule).
5. No ducks, no visible ripple rings/wakes; shots accumulate 1.6 s of ripple motion, so stills look glassier than live.

## Stage 1b: banks, ripples (2026-11-21, ADR-059)
User: forced rock rims, repeating ripple pattern. Evidence docs/shots/g5/stage1b_banks_ripples.png. Removing the
shore-rock band was not enough: the G2 test ponds (5 m wide, 1.5 m deep) are steep enough to be rock by the slope
rule; `g5_water`'s ponds were widened to natural proportions, and the new t² bank profile keeps the default editor
pond's bank under ~24°. Ripples: sine sum → rotated noise octaves; still shots now freeze the water clock (before,
1.6 s of ripples averaged into a smear).

## Stage 2: rivers and waterfalls (2026-11-21, ADR-060)
A river stroke in `g5_water` from the raised plateau down to the big pond; bookmarks `g5_river`, `g5_falls`,
`g5_river_top`. Evidence docs/shots/g5/stage2_river_falls.png (river | falls close | pond low).
Iterations: the fall appeared by itself at the plateau edge, framed by rock (slope rule), but rendered as a glassy
mirror — debug colours showed foam/steep/speed were right; the foam was uniform (full coverage) and only
ambient-lit with the sun behind → gaps between strands, back-scatter. Stacked stripes below the fall: first
suspected a stepped surface (debug height bands showed it smooth after the step-spreading pass), actually foam
strands on flat water → patches there. Chevrons on the chute: noise coordinates scaled by an interpolated
steepness → two fixed-scale patterns blended. Cow-spots: a 45° chute counted as flat → strands from steep 0.1.
Remaining: lavender cast on the foam in this evening look (ambient-lit), reeds hide the plunge pool from low views,
no mist, river along a hillside can float on the low side.

## Stage 3: one water tool, stylised water, plants by current (2026-11-21, ADR-061)
User references: a clear turquoise stream with white rims around rocks (low view), a top-down clear pool with
caustics, a stylised waterfall (blue sheet, white strands, foam mass at the foot). Evidence
docs/shots/g5/stage3_one_water_tool.png (pond low | pond 45° | stream + falls | falls close).
Iterations: the first stylised pass had a thick continuous white rim (wider noise swing → pinches out); the plateau
chute (~45°) counted as "flat with foam" → a flat white sheet → sheets from 30°; the sheet stood in front of the
cliff at its sides (mesh spanned the whole carve) → 0.8 R; the foam mass at the foot faded within 2 m → 2.5 radii and
near-solid coverage at high foam.
Remaining vs the references: foam rims are uniform width where the bank is uniform; no mist at falls; plants do not
sway; the evening look tints whites lavender (ambient).
