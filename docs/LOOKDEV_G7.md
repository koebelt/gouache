# LOOKDEV G7 — wall tool

Reference: the local Phase 0.4 capture `docs/reference/captured/tool_drag_wall/frame_007.jpg` (wall region crop;
captures are never committed) — a free-standing crenellated brick garden wall, ~1.5 m, pale salmon bricks. Ref 01/02
`stone_wall_base` regions join at the formal match pass. Scene `g7_walls` (g2_pass terrain + a 6 m-radius curved wall
over a path and a slope, and a straight 1 m wall); bookmarks `g7_wall`, `g7_wall_ref` (≈ the capture's angle),
`g7_wall_close`.

## Stage 1 (2026-11-24, ADR-097): bricks laid in wall space, the wall tool
- iter00 (docs/shots/g7/iter00_wall.png): courses read, toothed ends and crown work. Where the curve climbs the slope
  the bricks were *rolled* to the ground slope one by one → a jumble of tilted bricks.
- iter01: bricks are *sheared* to their seams and the ground (clean-room §18.2: bricks bend with the row wave) →
  continuous courses on slopes.
- iter02: baked darkening on the faces that look into the joints; paler terracotta.
- iter03 (docs/shots/g7/iter03_wall_crop.png, iter03_wall_noon.png): top 5 differences vs the capture, fixed 1-3:
  1. Bricks long and thin (1.7:1), toy-like; capture squarer (≈1.3:1), more varied → course 0.22 m, brick 0.30 m,
     lattice jitter ±21 % (geometry).
  2. Joints open and visible; capture packs bricks tight, edges read by shading → gap 2.2 → 1.0 cm (geometry).
  3. Crown strictly alternating; capture mixes 1- and 2-brick merlons → five-brick pattern on-on-off-on-off turned
     per group (tool logic).
  4. Face relief: capture has more bricks proud/recessed (open).
  5. Colour: ours more saturated, pale outliers too strong (open).
- Critic (blind, iter03 crop vs capture crop): picked ours as the imitation (85 %). Scores: brick shape 3, joints 2,
  crown 2, surface variation 2, grounding 3, overall 2.5. Gives ours away: crown still reads regular and merlons
  look loose; uniform brick size/bevel and perfect bond; joints still too dark and even (bricks look stacked, no
  mortar mass); saturated orange with random outlier bricks, plastic sheen; no wear/chips on faces and corners;
  perfectly even plan, height and base line. Checklist: rounded edges PASS; no two identical FAIL (shape/bevel);
  contact darkening marginal FAIL; programmer art FAIL.
- Next iteration (top 3 from the critic): (a) palette — desaturated salmon, broad low-frequency tonal drift along
  the wall instead of per-brick outliers, matte; (b) per-brick size/bevel variety + worn corners (noise on corner
  nudges and bevel radius; occasional chipped corner), softer joints (less seam darkening); (c) crown merlons
  embedded (share the course seam, some 2 courses high) and the base buried in soil/grass (grass up to the wall,
  dirt skirt).
- iter04 (user: "it misses the 'ciment' between the bricks"; docs/shots/g7/iter04_mortar_crop.png,
  iter04_mortar_close.png): joints 1 → 2.4 cm, filled with pale warm lime mortar set back from the faces. Each brick
  carries a flat mortar box behind it, reaching to its neighbours (sideways only towards a neighbour, down to the
  course below, up only under a course above), so curves, toothed ends, merlons and erased cuts all get mortar.
  First try showed mortar through thin/set-back bricks and on merlon tops/flanks → the box sits behind the thinnest,
  most recessed face, stays 2 cm under open tops and inside the bevel at open ends and merlon flanks. Joint faces of
  the bricks are darkened less (the mortar now carries the joint). Remaining nit: a pale sliver at one end merlon
  of the close view (to check at the next iteration).
- iter05 (user, editor screenshot: gaps in the mortar; mortar closer to the bricks; whole wall sandier; top bricks
  resting on the wall without mortar; docs/shots/g7/iter05_g7_wall_low.png, iter05_g7_wall_close.png): the slits
  came from neighbouring mortar boxes that only overlapped by 8 mm while bricks turn, tilt and follow the curve →
  mortar reaches 2 cm into its neighbours (hidden behind their faces; end bricks of a course still stop mid-joint so
  the toothed end stays clean). Bricks sandier (0.85, 0.63, 0.50) with less warm/cool spread, mortar a pale sandy
  terracotta (0.82, 0.69, 0.57). Merlons have no mortar and drop by the joint to sit on the top course.
- iter06 (user close-up screenshot of the target wall; docs/shots/g7/iter06_g7_wall_low.png, iter06_g7_wall_close.png).
  Target: hand-cut sandstone blocks — flat faces, narrow chamfers of wandering width, chipped corners, slightly
  out-of-square outlines, very thin joints, pale peach with soft blotches. Ours were pillowy rounded bricks.
  → new block mesher: a sharp box on a grid dense near the edges; each of the 12 edges chamfered by a depth that
  wanders along it (6-28 mm), 28 % of corners chipped (25-60 mm facet), outline skewed by per-corner nudges
  (±2 cm along, ±1.5 cm up), faces a few millimetres uneven; normals from the shaped grid (crisp facets). Joints
  2.4 → 1.1 cm; blocks 0.30 → 0.33 m, courses 0.22 → 0.25 m, more length/height jitter; palette peach
  (0.90, 0.67, 0.55), mortar (0.80, 0.66, 0.56); painted mottling (world-space fBm, ±7/16/24 % r/g/b, warmer where
  darker). Open: mottling still faint at mid range; faces flatter than the reference's slight bulge.
- iter07 (new clean-room guide docs/STUDY/CLEANROOM/BRICK_SHAPE.md; docs/shots/g7/iter07_g7_wall_low.png,
  iter07_g7_wall_close.png). Applied: flat-shaded facets (one normal per facet, chamfer facets 6 % lighter — the
  bright worn arris next to the dark joint); chamfer widths from three control points per edge, up to a third of the
  smaller half-size; bricks stretched by a 4 mm overlap with a ≤ 5 mm joint (the joint is the V between chamfers,
  mortar at its bottom); no slivers (a brick at least ~0.62 brick lengths, i.e. never much narrower than tall);
  each brick straight along the chord of its span on curves; a coherent world-space bulge (period ~3 m, ±2.5 cm,
  horizontal only) over bricks and mortar. Kept ours: a unique shape per brick (the original shares one mesh with
  orientation variants). Not yet: wedge arch stones and per-pixel arch/foundation clipping (with arches), the far
  LOD box + SDF march (instancing pass).
- iter08 (user: "the chamfers are the way to go but the current look is not it"; docs/shots/g7/iter08_g7_wall_low.png,
  iter08_g7_wall_close.png, iter08_g7_face.png). What was off at face distance: each chamfer was cut on a fixed grid,
  so it split into two facets with a crease; the "worn arris" lift painted flat stripes; the wall face was one plane;
  the joints showed a mortar band. → blocks are now real chamfered solids (clean room BRICK_SHAPE §8.1): each face is
  a flat polygon inset by its four chamfers, one strip per edge whose width wanders over four control widths
  (1-3.6 cm, ≤ a third of the half-size), a facet at each corner; 14 % of corners chipped (the three chamfers
  widen to 2.5-4.5 cm there); ~150 triangles per block. A quarter of the blocks stand proud or sit back 1-3 cm;
  mortar darker (0.66, 0.52, 0.44) and set behind the deepest face (a block set back 3 cm had vanished behind the
  mortar: fixed; test `every_course_is_covered_without_holes`). Chamfer facets 4 % lighter only.
- iter09 (user, editor screenshot at 08:48: "some bricks look lit through the wall"; docs/shots/g7/iter09_g7_inside.png,
  iter09_g7_face.png, iter09_g7_face_back.png). Cause: with a low sun grazing along the wall from behind, the end
  chamfers (and covered top chamfers) turn towards the sun; the only occluder is the neighbour block's corner a few
  centimetres away, below what the shadow map resolves, and the normal-offset lookup slides into the joint → bright
  slivers on the shaded face. Fix in the geometry: facets that look into a joint (towards a neighbour, or up under
  the course above) get their shading normal leaned towards the open wall face (along-wall component ×0.2, covered
  up component ×0.2); open ends, merlons and the top course keep true normals. Shaded faces at 08:48 now have no lit
  joints.

## Stage 2 (2026-11-25): corners
- iter10 (docs/shots/g7/iter10_g7_corner.png L-shape, iter10_g7_corner_u.png U-shape): a path vertex turning by
  more than 35° is a corner; the wall is laid as runs between corners, each run straight brick by brick along its
  chords. At a corner the courses interlock like quoins: on alternate courses one run passes half a thickness past
  the corner (its end block shows on both faces, open end) and the other butts against it (closed end, mortar
  reaches into the neighbour). The seam wave fades out over 0.9 m towards corners so both runs' courses meet level.
  Runs sit 3 m apart in absolute u so lattice keys never collide; the eraser and start-extension count that gap,
  so pieces keep their bricks across corners. Drawing: the cursor trail is simplified to 15 cm; vertices turning
  > 40° become corners, the stretches between them are smoothed and resampled separately.

## Stage 3 (2026-11-25): height handle, clearance; G7 wrap
- Press on a wall and drag up/down: height 0.5-6 m, courses spring in / shrink. Trees and rocks keep clear.
- Look status: user approved the block look at iter08 ("the looks is great"); joint light leak fixed (iter09);
  corners iter10. Remaining look items: block size variety (some longer/taller stones), slight face bulge, mottling
  strength at mid range; far LOD for long walls.
- Critic (blind, iter08 low view vs the user's close-up of the target wall): picked ours (90 %). Scores: block
  shape/chamfers 2, joints 2.5, courses 2.5, colour/variation 1.5, overall 2. Gives ours away: faceted chamfer
  planes (target: thin soft bevel lip with a fine rim light); lumpy faces; uniform colour (target: per-block hue
  and value shifts, pink/cream blotches); joints dark and deep (target: shallow, lit, separated by the bevel
  highlight); crown merlons perched/oversized; blocks deep and chunky. Checklist: edges partial pass, no two
  identical pass, programmer art fail.
  Conflict: the faceted chamfers are what the user asked for ("the chamfers are the way to go") and approved
  (iter08 "the looks is great"), and follow clean room BRICK_SHAPE §2 (flat-shaded facets) — kept, per the user.
  Open, compatible with that: stronger per-block hue/value variation + mottling; shallower, lighter joints;
  crown seated flush and less oversized; course heights more even. For the user to decide.

## Stage 4 (2026-11-25, user: height editing and path intersections missing; path tool missing)
- Path tool (key H): drag lays a packed-dirt strip of the panel's width (0.8-4 m, firm edge); Shift-drag takes it
  up. It paints the dirt layer, so everything that reads paths (grass, rocks, walls) follows.
- Arches where a path crosses a wall (clean room BUILDING_SYSTEM §7-9: the path raster is sampled along walls;
  holes reserved before bricks): every 10 cm along each run, dirt > 0.5 marks the path; each crossing opens a hole
  a little wider than the path (half-width 0.45-1.6 m). Walls ≥ 1.1 m get an arch — straight jambs (courses
  below the spring cut, open faces), a round head (half-ellipse, crown 0.3 m under the wall top), a ring of an odd
  number of wedge stones turned to the radius on the wall's own curve; bricks over the ring have their undersides
  follow its outer curve, bricks wholly inside are left out; the seam wave fades around the arch. Lower walls get a
  plain gap. Openings appear (animated) when a path stroke ends. docs/shots/g7/iter11_g7_wall.png,
  iter11_g7_wall_close.png (a 3.5 m arch in the curved wall over the dirt path).
- Height: pressing on a wall selects it; the panel's "Selected wall height" slider edits it live (one undo step
  per drag); press-and-drag on the wall still works; "New wall height" is for walls to be drawn.

## Stage 5 (2026-11-25, user: height tool not working, should be a gizmo; arches live while dragging; trapezoid
## arch stones)
- Height did not work: dragging up quickly points the cursor at the sky, and the editor ignored drag input with no
  ground under the cursor. The lift now follows the cursor's vertical motion wherever it points.
- Gizmo instead of the panel slider: hovering a wall with the wall tool shows a white double-headed arrow standing
  on the wall top (constant screen size, warmer while hovered/dragged; drawn on the egui foreground layer from a
  projected world segment). Pressing the arrow (or the wall itself) and dragging up/down sets the height; the
  "Selected wall height" slider is gone. Verified in the editor window (smoke capture).
- Arches open while the path is dragged: every paint/path dab touching a wall's reach re-lays the walls (animated).
- Arch stones are wedges: the inside of the ring shorter than the outside (`Brick::taper`, at least 18 %), joints
  along the radius. docs/shots/g7/iter12_g7_wall_close.png.
- Fix (user: arch stones appear only after ~20 s): new bricks spring in one course after another with a 35 ms
  delay per course key; arch stones carry course keys from 900 → they waited ~31 s. The delay is capped at 12
  courses, so the ring springs in right after the jambs. Also: shrunk-away bricks are dropped before the "still
  animating?" check (one spare re-mesh frame after erasing). Test asserts nothing moves 2 s after a path opens an arch.
- Select tool (key V, user): click picks what is under the cursor — a wall (ray against the walls), else a rock,
  else a tree — or clears the selection. Trees and rocks get their move/resize ring (drag inside to move, the ring to
  resize; the panel shows their settings), walls get the height arrow where they were clicked. Delete removes the
  selection (walls animated and undoable). Verified in the editor window (smoke capture: the clicked wall selected,
  its arrow shown).
- Thickness (user): a second gizmo arrow lies across the wall top, perpendicular to the wall at the hovered/selected
  point; dragging along it sets the thickness 0.25-1.2 m (both faces move: twice the drag), live and animated, one
  undo step, grass re-derived for the new footprint. "New wall thickness" in the panel for drawn walls.
  docs/shots/g7/iter13_thick_wall.png (0.9 m wall); verified both arrows in the editor window.
- Thick walls in layers (user): a wall is laid in ⌈thickness / 0.5 m⌉ layers (wythes, max 4); each layer has its own
  joint lattice so joints do not line up through the wall; the crown shares one lattice (merlons aligned, each a
  pair/trio of blocks across the depth); outer layers jut outwards only, inner layers not at all; one full-depth
  mortar box per span; arch rings layered too. docs/shots/g7/iter14_thick_wall.png, iter14_thick_end.png (0.9 m).
- Layers independent at the top and ends (user): each layer cuts its own merlon blocks over the shared merlon
  stretches (pattern sampled from layer 0's crown lattice at each block's centre), and at a free toothed end each
  extra layer stops up to a third of a block earlier or later. docs/shots/g7/iter15_thick_end.png.
- Instanced bricks (ADR-097 am. 16; clean room BRICK_SHAPE §2-5). Before it (user: "the bricks have been simplified
  too much, it shows"): am. 15 had shaded each face fan and chamfer quad with one averaged normal, which softened
  the hand-cut facets; reverted, every facet is flat-shaded again. Now every brick is an instance of a shared
  library of 32 hand-cut blocks × 8 mirrorings, rebuilt per facet in `bricks.wgsl` exactly as the CPU mesher does
  (nudged corners, wedge, shear, arch clip, joint-leaning normals, bulge, mottling). Full-resolution crops,
  meshed vs instanced: docs/shots/g7/iter16_face_meshed.png / iter16_face_instanced.png, iter16_arch_meshed.png /
  iter16_arch_instanced.png. Golden vs the meshed bricks: mean ΔE 0.19-0.85 on five G7 bookmarks (each brick's
  chamfer pattern now comes from the library, not its own seed). Differences: (1) individual chamfer/chip patterns
  differ brick by brick (same statistics); (2) GI volume uses a box per brick (bounce colour unchanged to the eye);
  (3) small bricks scale their cuts down (≤ 0.4 × the smallest half-size) instead of capping each chamfer;
  (4) growing bricks keep their colours while they spring in; (5) none seen in the arch ring, crown or joints.
- Brick culling and LOD (ADR-097 am. 17, user: g2_base's 2 km of thick walls ran at ~10 fps). Full-resolution crops of
  g2_overview, before / after: docs/shots/g7/iter17_g2_overview_before.png, iter17_g2_overview_culled.png (mean ΔE
  0.54 on the whole frame). Differences: (1) bricks under 14 px are plain boxes — chamfers no longer read at that
  size, the courses, joints and crenellations do; (2) far boxes skip the corner nudges and bulge (≤ 3 cm); (3) buried
  inner-layer bricks are gone (never visible); (4) the GI volume lost those bricks' boxes (no visible change);
  (5) G7 close-ups unchanged (ΔE ≤ 0.004).

