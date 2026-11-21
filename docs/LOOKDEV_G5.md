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
