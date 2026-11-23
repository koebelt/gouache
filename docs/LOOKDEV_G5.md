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

## Stage 20: falls as bodies of water (2026-11-23, ADR-080)
User: "the water should feel like a volume, not sheets". Scene `teest` (user's: a 3.75 m and a 6.8 m fall); evidence
docs/shots/g5/stage20_fall_bodies.png (old | new, front ×2 times, lip, side, above). Also checked g5_falls, g5_river,
g5_cascade, g5_slope (old vs new).
Iterations:
- First body: rounded folds, but a glossy fabric: white coverage saturated toward the foot (pale shaded white = flat
  blue-grey regions); a debug view (white | transmittance | band as RGB) showed it, and a body that had slid 12 m out
  of its pool over the grass (it only stopped under the global pool level) → stop in local water / on dry ground.
- Sawtooth crown and a dark gap at the lip: per-stream lips ranged 5.0-6.45 m for a 6.3 m river — the face's edge runs
  diagonally to the flow, so 0.6 m upstream of a bin's top face sample was often still on the face → back up the flow
  while on this face (a first version climbed the previous fall). Streams cut short at ragged sides split the body into
  columns with dark voids → they borrow the nearest full stream's path.
- Cascade steps became grey pipes: the "pool" was the lowest water within 10 m (several steps down) → the water where
  the level flattens; bodies only from 1.2 m drops.
- Noon falls went milky when the light band was narrowed (most of the teal had come from the band) → richer thin
  tone, stronger absorption, base sky reflection 0.06.
- Unit test caught the stream sliding down the cliff (0.16 m out at mid-fall): held on the cliff-edge ramp, its speed
  was redirected straight down; and a shallow river pushed the body's front 20 cm through the surface.
Top differences vs the previous fall (and what is still missing):
1. The body has thickness: the lip rolls out of the river as a mass, the sides are round, the side view shows a body
   arcing off the cliff with a hollow behind (was: a curtain with painted strands).
2. Light comes from the shape: ropes and surges catch light and shadow, thin edges show the cliff through them (was:
   uniform translucency with gaps).
3. Strands follow the body's flow lines and wrap its rounded lip; they fall and stretch with the water.
4. Still flat: the sunlit lip in a low or noon sun is a plain light teal band (glassy by design, but lacks variation).
5. Missing: spray/mist at the foot; the body meets the foam clumps without splash.

## Stage 21: run-in, wet rock behind, foam at the meeting (2026-11-23, ADR-081)
User on stage 20: animation should start earlier in the river; light and texture behind the fall; foam only where
the fall meets the river. Evidence docs/shots/g5/stage21_runin_wetrock_foam.png.
Iterations:
- Grey patches on the run-in near the lip: a layer debug (surface red, body green, rock blue) showed the river surface
  poking through the body's top just before the lip → river grid dropped under the body there.
- The through-body rock light also lit the riverbed under the run-in (bright blobs) → only past the lip.
- Wet rock writing its depth from the fragment: water pass 11 → 26 ms → drawn last at the far depth instead.
- A checker band on rock beside the g5 fall: not shadow acne, not normals — the boxes caught rock jutting in front of
  the fall's side → only rock behind the body's parabola; ends narrowed; fixed-direction light.
- Without water, the cliff behind the teest fall is a black slot (the river's carve cuts a notch into it): that is
  the "blank surface" the decal now lights.
Top differences / still missing:
1. The water gathers speed on the river: streaks thicken and run faster toward the lip (was: motion began at the edge).
2. Foam is a band where the fall enters the pool; the pool downstream shows water (was: a white mass over the pool).
3. The rock behind the fall is wet and lit by moving light, also seen through thin water.
4. The run-in band is a touch darker/greyer than the river it lies on.
5. Still no spray or mist.

## Stage 22: the cliff behind a fall (2026-11-23, ADR-082)
User: light and texture behind the fall should be real — light passing through the water, the cliff continuing
from the sides — not added effects. Evidence docs/shots/g5/stage22_cliff_behind_falls.png.
- Rendering the falls with the water hidden showed the cause: the face under each fall was riverbed by the terrain
  rules (no rock drape, dark silt, wet) — a black slot between the rocks on either side. Steep ground under a falling
  face is now plain ground: the cliff continues behind the water, lit like its sides.
- ADR-081's wet-rock decal removed; the body is clearer so that lit cliff reads through it.
Remaining: the run-in on the river is a touch darker than the river; no spray or mist.

## Stage 23: mist (2026-11-23, ADR-083)
User: mist at the bottom of the waterfall. Evidence docs/shots/g5/stage23_mist.png.
- First pass (two puffs per stream, around the entry point): barely visible — most puffs sat behind the body or the
  foam clumps → three per stream, in front of the entry, larger, rising higher, denser.
- Per-pixel lighting cost +1.8 ms in a close view → per-puff lighting in the vertex shader: +1.05 ms, same look.
Remaining: mist is a loop of puffs per stream (not a simulated spray); small falls in the evening scene get little.

## Stage 24: splashes instead of mist (2026-11-23, ADR-084)
User: cancel the mist, add splashes. Evidence docs/shots/g5/stage24_splashes.png.
- First drops hid behind the foam clumps (thrown too low) and read as flat blue-grey discs; the small ones flew onto
  the grass like confetti → big blobs thrown higher, small drops lower and narrower; glossy sphere shading with a
  top-to-bottom gradient (most drops are in the cliff's shadow, where flat ambient made them discs); smaller drops.
Remaining: drops are a loop per stream, not a simulation; in the evening look they take the lavender ambient tint
like the foam.

## Stage 25: flecks follow the current (2026-11-23, ADR-085)
User: flecks should form stripes with the current and be organic on still water. Evidence
docs/shots/g5/stage25_current_flecks.png.
- A time series on the teest river showed the flow-map cross-fade thinning the flecks every half period → variance-
  preserving blend.
- Fast water below the fall read busy with streaks → threshold a little higher with speed.

## Stage 26: still-water texture (2026-11-23, ADR-086)
User dropped the flecks on still water and chose broken reflections, ripple rings, floating debris and variation from
below. Evidence docs/shots/g5/stage26_still_water.png.
- Broken reflections did nothing visible at first: REFL_SCALE keeps reflections faint, so a sideways shift of a faint
  reflection is invisible → the bands also modulate the reflection strength (strokes). Strokes from the per-pixel view
  direction converged into rays → camera-relative strips.
- Rings were nearly invisible on dark water → stronger crest slope and light.
Remaining: rings are subtle in bright light; debris does not react to the wind or the cursor; no wind gusts on ponds.

## Stage 27: long falls stay whole (2026-11-23, ADR-087)
User scene test2 (a ~45 m mound): the fall broke in two. Evidence docs/shots/g5/stage27_long_falls.png.
- Printing each stream's lip, pool and length showed pools at 6-20 m on a 47 m fall; a water/ground profile along one
  stream showed the pool search ending 10 m out, on the face.
- With the reach fixed the body ran down the face but vanished into the rock (sliding 16 cm above the terrain, the
  rock stands up to 0.85 m proud) and, once falling, passed behind the sloping face.
- Applying rock clearance to every fall's support regressed short falls (bulging, strands lost) → only for streams
  that end up inside a steep face.
Remaining: a slight kink where the water meets the face below the lip.

## Stage 28: a fall drawn to the edge reaches the bottom (2026-11-23, ADR-088)
User: draw a waterfall to the bottom. Evidence docs/shots/g5/stage28_fall_to_the_bottom.png.
- Probe (strokes ending at the lip / mid-face / at the foot, on a sheer cliff and a 3:1 face): only the face cases
  ended in mid-air → strokes ending on a drop run on down the slope to gentle ground.
- At the extended foot: a slab, then a spike sliding out over the grass. Per-stream end points showed one stream
  travelling 26 m along a ledge (re-pushed out of the face every step) → streams slide along a face after contact,
  side walls end a stream.
- Tried and reverted: a stricter "borrow a neighbour's path" rule (changed teest's falls, did not fix the spike).
Remaining: the channel's notch at the foot of the mound reads as a dark slot beside the fall.

## Stage 29: falls clear the new rocks (2026-11-23, ADR-092)
User: after the rock changes (ADR-089-091) some falls don't clear the rocks. Evidence
docs/shots/g5/stage29_falls_clear_rocks.png.
- A relief-scaled clearance alone left test2's fall in strips: the rocks beside its notch stood 3 m proud → worn rock
  near falls (thinnest slabs).
- Dark patches beside falls with the water hidden: not dents (softening them did nothing), not the notch's slope
  threshold; the normals view was smooth across them → terrain showing through: the drape sinks rock along shores,
  and the cliff behind a fall counted as the shore of its water.

## Stage 30: plants sway, the wind and cursor reach the water (2026-11-23, ADR-093)
User: ducks out of scope; plant sway and water reacting to wind/cursor. Evidence docs/shots/g5/stage30_plant_wind.png.
- Gust patches were invisible at first: at the scene's wind (~0.25 strength) the patch weight came out ~0.1, and on
  our low-reflection water a 4 mm ripple alone does not show → wave threshold 0.1-0.6, strength normalised to 0.25,
  and the patch turns the reflection into a pale sky sheen (forcing the weight to 1 confirmed the path first).
- The splash pass shares the water module: it needed the two new bindings.
Remaining: a gust patch is as wide as the meadow's wind wave (14 m), so a small pond is often all in or all out of
one; the cursor dimple is very subtle; pads drift but do not turn.
