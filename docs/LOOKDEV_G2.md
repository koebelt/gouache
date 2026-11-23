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

## 2026-11-17 — cliffs (terrace brush) and terrain material rules
- `terrace` brush (step height; flat treads, smooth risers taking 30% of each step; weight capped by falloff like
  flatten) → raised ridge + terrace pass gives stepped strata/cliff faces.
- Material rules: drier grass with height, dirt/damp mud collecting in 2-4 m hollows (valley reads as a channel),
  rock on steep slopes with a noise-perturbed threshold (outcrops, not contour bands).
- Evidence: docs/shots/g2/sculpt_landforms.png (script: hill + roughen, valley, plateau, terraced ridge).
- Open for G2: ramp-between-two-points brush, pit/pond carve preset, material paint brush (needs a material layer),
  animated undo, conform hooks for buildings, a clay (white albedo) view to judge form like TG's clay capture
  (docs/reference/captured/clay_golden_overview), and the frame is soft/hazy at overview distance.

## 2026-11-17 — "Terrain" panel (user: brushes could not be tested without an interface)
- egui panel (ADR-014): 6 brushes with hints, radius / strength / plateau core / terrace step sliders, Undo/Redo/Save,
  stroke count, frame time, controls legend; clicks over the panel never sculpt. Evidence: docs/shots/g2/editor_panel.png
  captured from the real swapchain (`GOUACHE_EDITOR_SHOT=path` + smoke test) — also confirms window colours match the
  offline renders.
- Window capture exposed brush-ring ghost trails (ring drawn before TAA) → ring moved into the tonemap pass.

## 2026-11-17 — bug: dragged flatten left washboard ripples (user screenshot)
Cause (tool logic): flatten/terrace weight was capped by the *current* dab's falloff, so as the brush moved on, later
dabs pushed samples back toward the stroke-start height; each sample ended at the last passing dab's falloff,
scalloped at the dab spacing. Holding still (scripts used dwell) never showed it.
Fix: cap by the largest falloff any dab of the stroke gave the sample (weight never decreases). Regression test
`drag_regression`: total variation along rings around a circular drag 6.4 m / 16.7 m before → 0.0 m / 1.6 m after.
Evidence: docs/shots/g2/flatten_drag_bug.png → flatten_drag_fixed.png (same script).

## 2026-11-17 — automatic rock slabs on steep terrain (ADR-015)
Scene `scenes/g2_rocks.json` (from `g2_rocks_base.json` + `scripts/sculpt/g2_rocks.json`): steep hill with rocky
flanks, a path across it, a pond with a bank. Bookmarks `g2_rocks_{hill,path,pond}`. Reference: the only rock
reference available is the background hillside of `captured/sweep_summer_noon_mid` (distant, moderate slope,
noon) — crop `ref_rock_hill`; a close capture of a steep rocky hill is still needed. Clay views via `--view clay`.

| iter | change | result |
|---|---|---|
| v0 | first drape (3.5 m cells, 0.55 m slabs, 12 cm cracks) | rocks only on steep ground; path cuts; shell-like tiling, pale grout gaps |
| v1-v3 | tighter cracks, lower slabs, crevice ground tint, 2.5 m cells, wider shore | flagstone paving; bank stones half-buried |
| critic 1 | blind: 99% WIP; 2 / 1.5 / 2 | paved "turtle shell", grout trenches, proud bevels, torn edges, sharp Voronoi |
| v4-v7 | **per-cell CPU selection**, dome profile, corner fillet, 1.8 m cells on a 90 m glade layer, no crevice tint, outward shore band, kept cells never weaker than a visible minimum | scattered stones with ground between; rocky bank restored |
| critic 2 | blind: 99% WIP; 2 / 1.5 / 2.5 | scales aligned downhill, side walls, slivers at corners, bank stones tiny |
| v8 | **slope squash** (cells compressed along the gradient by cos slope), fillet ≤ 0.45 ring width (no folded slivers), cluster noise in selection, shore drives selection, 2-14 cm slabs, top normals leaning to the terrain | rounded flat stones in proportion, clustered; flat bank stones (docs/shots/g2/rocks/rocks_v8.png, rocks_hill_clay8.png) |

### Top 5 differences after v8 (vs ref_rock_hill + guide)
1. Coverage/cluster calibration is untested against a *steep* reference: the guide expects stacked slabs on steep
   flanks, the only reference shows a moderate hill with sparse rocks → need a close steep-hill capture (user).
2. Relief is low and reads mainly through rims: slab tops are almost flush (by critic request); stacked strata on cliffs
   (terrace + rockiness) need a separate check with a cliff reference.
3. Bank stones vary little in size and some are pointed (clipped cells); no water surface yet (G5) to judge the
   waterline.
4. Backlit rocks turn saturated purple-blue (the global violet shade tint), darker than the ground: lighting, not the
   rock palette — revisit with the TOD/grade work.
5. Very steep freshly raised ridges (editor capture `editor_live_rocks.png`) show edge-on slabs like a comb; a
   max-slope cut-off or extrusion clamp on near-vertical normals is needed. Also the known SSGI crease glow rings show
   at the hill base / pond rim in clay views.
Perf: drape 0.10-0.14 ms (129k triangles); shadow/G-buffer pay ~0.5 ms for drawing culled triangles → compaction next.

### User feedback after v8: "steep surfaces should be rocky, automatically, not a parameter"
v9: rock = slope past 35° (±3° edge, ±3° noise on the boundary) + water banks, paths win; no stroke `rockiness`;
every cell on rock is a slab (no random coverage); ground under rock is rock-coloured; squash halved and fillet
0.12 m so slabs tile. Hill flanks, plateau sides and terrace risers turn to stone by themselves; tops and gentle ground
stay grass (docs/shots/g2/rocks/auto_rocks.png, auto_rocks_tiled.png, editor_auto_rocks.png). Note: this
intentionally reverses critic round 2's "sparser, clustered" advice, which was driven by a moderate-slope reference.

### User feedback + close-up reference: "the hill should be a blob of rocks, not sparse rocks on a painted surface"
Reference: user-supplied in-game close-up (docs/reference/captured/rock_hill_closeup, git-ignored): a steep hill is ONE
rock mass of large slabs (~3 m) elongated down the face, narrow dark cracks, chunky faceted plates, grass on the top.
v10-v12: cell 3.2 m; no downhill squash; ring 8 % of the cell + 0.1 m pull (narrow deep joints); slabs 0.25-0.6 m;
faceted normals (0.15 lean); large low-frequency lumps (big facets); sparse veins; softer rim accents; crack ground
dark stone; per-vertex taper so base slabs sink into the ground instead of flaring.
**Bug found:** NaN blackout in the close-up — the half-res bilateral upsample divided 0/0 when all four neighbours of a
surface pixel were sky (thin slab silhouettes); TAA spread it. Fixed with a nearest-texel fallback (any thin
silhouette could have triggered it). Evidence: docs/shots/g2/rocks/rock_mass_vs_ref.png.
Remaining vs the close-up: our slabs still read a little like shingles on a smooth dome (TG's are bulkier, bulging
blocks with deeper relief and more value variation); colour judged under different light (golden hour vs TG's
green-bounced daylight); lower flank cells still show a few edge-on spikes.

### User feedback: "gaps, too geometric, one tall rock on very steep faces, missing base pieces; all brown = rock"
Revision 3 (ADR-015 amendment 3): continuous displaced surface, warped anisotropic 3D Voronoi rocks (more rocks up a
taller face), mask margin + sink so all rock-tinted ground is covered. Iterations (docs/shots/tmp, not committed):
| iter | change | result |
|---|---|---|
| r3 v1-v2 | displaced grid at terrain spacing | continuous mass; round boulders, wide gaps — v2 identical to v1 |
| v3 | **bug:** scene JSON pinned the old `look.rocks`; Look rocks no longer serialized at default | large slabs; sawtooth rims |
| v4-v5 | grid 3× denser; rim 0.55, rocks 5 × 2.6 m, thickness 0.3-0.6 | organic slabs; comb fringes on downhill walls |
| v6-v8 | slope-adaptive rim; cell-space Voronoi distance; continuous terrain normal | fewer teeth, still per-column comb |
| v9 | sparse 4 m tiles at 6 vertices/cell, rim ≥ 5 samples | clean rims at mid range |
| v10 | crack depth 0.06; uniform triangle diagonal | narrow cracks, smooth rims up close |
Evidence: docs/shots/g2/rocks/rock_mass_v3_vs_ref.png (ref | close lit | hill | close clay),
rock_mass_v3_path_pond.png, rock_rim_diagonals.png (alternating vs uniform diagonal), editor_rock_mass_v3.png.

### Top 5 differences after r3 v10 (vs rock_hill_closeup)
1. Reference slabs are bigger monoliths with fewer, longer cracks that run down the face; ours are a regular
   5 m mosaic with cracks in every direction (Voronoi cells are isotropic in XZ; no fracture direction).
2. Reference rocks have flat facets and crisp edges; ours are pillowy (smoothstep profile, rim widened on steep faces
   for sampling).
3. Cracks in the reference are thin dark lines with visible depth; ours read as dark bands where the terrain shows
   through (crack band width tied to the rim width).
4. Palette/light: reference grey-green stone under daylight; ours is warm beige under golden-hour light and turns
   violet in shadow (global shade tint, see v8 note).
5. A faint comb remains on the steepest downhill walls/silhouettes at close range, and the in-editor 1440p capture
   shows slab undersides darkening sharply (AO + violet shade).

Critic round 3 (blind, images only): mass read 3, slab shape 2.5, cracks 2, artefacts 2.5. Agrees with 1-3 above
(too many similar cells vs 6-10 huge planar faces; pillow domes → want planar, per-slab tilted tops with a small
chamfer; even-width "grout" joints → want varied, mostly hairline joints shaded by depth, not colour). Adds: no vertical
stepping/undercuts (silhouette stays a smooth cone → per-slab outward offsets); ragged slivers along the base and spikes
at the editor capture's lower-right base; the path slices slabs with no transition rocks; residual rim serration at
1440p in the editor. Next rock iteration: planar slab tops (per-cell plane instead of a dome profile), larger and more
varied cells, per-slab outward offset (ledges), hairline joints, clean base cut-off.

### Critic round 3 → flat slabs (ADR-015 amendment 4)
| iter | change | result |
|---|---|---|
| s1 | per-rock tilted plane + chamfer, steepen 0.3, 6.5 × 3.2 m weighted cells, varied joints, whole rocks by anchor | faceted blocks and ledges; dark holes (plane under ground) and fins at the foot |
| s2 | plane clamped to 0.4·min .. 1.4·max thickness | holes and fins gone; thin skirts spread onto flat ground |
| s3-s4 | whole-rock extension stops where the mask is 0 | rocks dive into the ground; stair teeth at the foot |
| s5-s7 | mask filtered (±1.25 cells), rock heights on the terrain mesh's own triangles | foot steps and spikes gone |
| s8 | steepen 0.15, chamfer ≥ 7 samples | close-range comb mostly gone (rock_slabs_chamfer.png) |
Evidence: docs/shots/g2/rocks/rock_slabs_vs_ref.png, rock_slabs_path_pond_overview.png, editor_rock_slabs.png.

Critic round 4 (blind): mass 3, slab shape 2, cracks 2, artefacts 2 (round 3: 3 / 2.5 / 2 / 2.5). My read of the
same images is kinder on shape (clay view shows flat tilted faces and ledges, not domes), but its points stand:

### Top 5 differences after slabs s8 (vs rock_hill_closeup)
1. Joints run in horizontal rows around the hill (dry-stone wall / turtle shell); reference joints are long, straight,
   mostly vertical/diagonal (columnar). Cause: 3D cells are shorter vertically (3.2 m) than wide (6.5 m) → rows.
   Next: cells elongated *down* the slope (vertical ≥ horizontal) or a fracture direction field.
2. Faces still read soft at mid range: wide chamfers (needed for sampling) and smooth-min round every edge; the
   reference has crisp bevels. Next: shade crispness in `fs_rock` (edge accent from the drape's profile channel)
   rather than in geometry.
3. Cracks read as even-width painted lines: the crack band shows the dark rock-tinted terrain underneath. Next: lighter
   crack ground + rely on AO/shadow for depth; more width variation.
4. Little size hierarchy: no huge central face with smaller broken pieces at edges and foot. Next: two-scale cells
   (large cells, split near the mask edge).
5. Foot: the lowest front rock is a wide thin flat plate (plane clamped at the thickness floor on gentle ground) with a
   toothed rim; pond ring stones are thin crescents with gaps. Next: thicken/raise slabs near the mask edge, size bank
   stones to the shore band.
Also noted: lens-shaped slivers near the summit beside the path (small cells cut by the path), and the overview tile was
a scene without rocks (not an artefact).

### Columns (ADR-015 amendment 5)
c1: cells 4 × 6 m (taller than wide) → long down-face joints, columnar faces like the reference (path view especially);
crack ground lightened to 0.62 × rock. c2: clefts ≤ 0.15 m, crack ground 0.5 ×. Evidence:
docs/shots/g2/rocks/rock_columns_vs_ref.png (ref | close lit | hill | clay | path | pond), editor_rock_columns.png.
Critic round 5 (blind): mass 2, shape 2, cracks 1.5, artefacts 2 — the lighter crack ground read as wide lit grout
channels → reverted to the dark tone (0.42 ×). The critic's remaining points:
1. Grout, not cracks: joints should be narrow V-cuts that fall into shadow/AO, not flat bands showing the ground.
   Next: deepen the joint (crack depth ↑ with a narrow gap) and darken joint AO.
2. Faces still soft/pillowy at mid range (wide chamfers + smooth-min); want planar faces with crisp chamfers.
3. No hierarchy: want 2-3 huge faces + smaller blocks at the foot (two-scale cells).
4. Silhouette is the smooth hill cone; the reference is a flat-topped block with near-vertical sides and ledges —
   that is the *terrain shape* (sculpt), but rocks could add more outward ledges.
5. Artefacts: sawtooth on lower slab edges (clay base, editor ledge), a floating sliver and a serrated cut on the pond
   ring, a brown teardrop where joints meet, sheer cut faces along the path.
Scores have not improved over rounds 3-5 (critic sees the same "mosaic" read); the structural change that matters
next is fewer, larger faces with crisp breaks.


### Bisector joints (ADR-015 amendment 6)
k1: deeper crack (0.2) + smaller chamfer → joints *wider* (the visible joint is where the rock dips under the ground)
and teeth return → reverted. k2: path cuts only past path mask 0.35. k3: lump before clamp. k4: joints measured to
the nearest bisector (F2 − F1 blew up between close seed pairs). k5: size weighting off (it made squeezed sliver cells:
the dark "blob" was a whole cell inside its own chamfer; found by elimination: lifting non-rock, removing the path,
removing weights). Evidence: docs/shots/g2/rocks/rock_crisp_vs_ref.png (ref | close | hill | clay | path | pond),
editor_rock_crisp.png.
Critic round 6 (blind): mass 3, shape 2, cracks 2, artefacts 2 (round 5: 2 / 2 / 1.5 / 2).

### Top 5 differences after k5 (vs rock_hill_closeup)
1. Too many similar cells (25+) vs 5-8 huge faces in the reference. Tension with the user's earlier requirement that
   taller hills get more rocks — needs a size hierarchy (few huge faces, finer splitting near the foot/edges), not
   simply bigger cells. Open question for the user.
2. Joints still read as a constant-width rounded groove; the reference's are mostly a shadowed *step* between offset
   planes. Next: per-rock outward offsets so neighbours meet at a step, joint only where planes meet at equal height.
3. Faces still a little domed at their borders (chamfer ≥ 7 samples on steep ground for anti-aliasing).
4. Silhouette is the smooth sculpted cone; the reference is a flat-topped block with near-vertical walls. That is mostly
   terrain shape (a terrace/plateau sculpt), but rocks could snap faces toward vertical on very steep ground.
5. Artefacts: residual teeth along some horizontal joints and slab feet at close range; faint isoline banding on faces
   (the `fs_rock` vein/strata pattern) in the 1440p editor capture; thin slivers at the pond ring and one hill edge.

### User feedback: "larger rocks, more dings, rocks closer together / merging so the ground never shows"
m1: cells 7 × 10 m, joint floor 5 cm above the ground (rocks merge), dents + creases + chipped outlines → large merged
rocks, no ground between them; joints too faint. m2: joint darkening in albedo + AO, 5-14 cm flat joint floor (the
V-crease zipper calmed). m3: narrower dark band. Evidence: docs/shots/g2/rocks/rock_merged_vs_ref.png (ref | close |
hill | clay | path | pond | mid crop), editor_rock_merged.png.
Critic round 7 (blind): mass 3, shape 2, cracks 2, artefacts 2.

### Top 5 differences after m3 (vs rock_hill_closeup)
1. Faces read soft: the dings are low-frequency dents/lumps (clay view: "blobby"); the reference has flat facets with
   crisp sub-facets. Next: dings as small planar chips (cellular, flat) rather than smooth noise.
2. Closed honeycomb joint network; reference joints run down the slope, taper and sometimes end open. Next: let some
   cell boundaries fade out (no joint where two neighbours' planes nearly agree).
3. Joints uniformly dark with soft halos; reference: thin, varying, with a lit bevel lip.
4. Silhouette still the smooth sculpted cone (offsets small vs the hill).
5. Artefacts: teeth along ledge rims and at the foot skirt, thin flaps on the shadowed left side and a small dark
   puncture in the 1440p editor capture, a notch in the pond ring.

**User choice: m1 + AO-only joints ("big_v2", docs/shots/g2/rocks/rock_merged_user_pick.png) is the preferred look.**
The m2/m3 albedo-darkened joints and the wider flat joint floor were reverted (render verified equal to big_v2, mean
ΔE 0.000). This is the rock baseline; later rock work starts from it.

### User: "staircase effect on the edges of some rocks" (ADR-015 amendment 8)
Zoomed 1440p crops: joint "zipper" beads were lit-only (normals smooth) → per-rock albedo interpolation across joints;
wavy rock foot → per-cell mask kinks; residual beads → sharp V at the joint bottom. Fixed (tone fades at joints,
smooth mask filter, rounded V, per-quad shortest diagonal). Evidence: docs/shots/g2/rocks/rock_stairs_before_after.png
(joint and foot crops, before | after), rock_stairs_vs_pick.png (user pick | now: same look), editor_rock_stairs.png.
Remaining: faint ribs on the steepest foot faces; the dings' fracture creases read as small dark slits up close.

## Ramp and pond brushes (2026-11-17)
Scene `g2_brushes` (script scripts/sculpt/g2_brushes.json): raised mound flattened to a 4 m plateau (rocky sides by the
35° rule), a ramp from the ground up onto it, a stamped pond and a dragged channel pond. Evidence:
docs/shots/g2/brushes_ramp_pond.png (lit | clay), editor_pond_channel.png. Findings: (1) one water disc around a
dragged pond put the rocky ring far from the carved channel → discs every half radius along the stroke; (2) scripted
ramp heights must come from the terrain like the editor's, or the ramp digs a pit at a mis-guessed end. Water is not
rendered yet (G5): the pond floor shows as mud.
Paint brush: sand along the ponds, a dirt track to the ramp, a mud patch (docs/shots/g2/brushes_paint.png, scene left;
editor dirt stroke right). Painted dirt reads a little grey against the warm golden-hour grass — palette, revisit with
G3 grass.


## G2 pass (2026-11-17)
Scripted sculpt `scripts/sculpt/g2_pass.json` → scene `g2_pass`: hill, plateau (+ ramp), stepped cliff ridge, winding
valley, dirt path, roughened hill flank — 11 strokes, **estimated 87 s of interaction** (`gouache_cli sculpt` prints it:
drags at 8 m/s, dwell at 30 dabs/s, 2 s per stroke). Iteration 1: the 6.4 m hill on a 10 m radius was steeper than 35°
and turned to a rock dome → 15 m radius. Evidence: docs/shots/g2/g2_pass_views.png (overview lit | clay, low lit |
clay), g2_pass_vs_refs.png (clay_golden_overview | ours clay, sweep_summer_noon_mid | ours noon, ours golden | low).
Critic (blind): landforms 3, clay form 2.5, ground colour 1, artefacts 2.

### Top 5 differences (terrain only)
1. Ground colour: saturated mustard/orange at every time of day vs the reference's light yellow-green (the scene's
   G1-approved grass palette + no grass blades; the noon keyframe does not cool it). Palette per season is G3 work.
2. Rock walls read as a separate ring of boulders with a seam at the grass (the 35° switch; the user-approved rock
   look) — a soft grass-over-rock lip would help (G3 grass at the rock edge).
3. The hill has a crease/lip at its base: the raise falloff (smootherstep over the radius) ends abruptly at low
   heights → wider soft shoulder needed for big raises.
4. The valley is too shallow to read (3 passes ≈ 1.5 m over 12 m width).
5. Haze/horizon: beige backdrop, no crisp distant hills; a ghost peak (base terrain beyond the glade) shows through
   the haze.
Artefacts: a vein-like network of bright lines over the ground (the hollow-dirt curvature rule tracing the base noise
creases), the painted dirt path reads as a pale stripe, dark slits at the plateau foot (rock fracture creases), cliff
texture stretched vertically on the plateau walls (fs_rock grain).
**Verdict: PARTIAL.** Sculpting speed and landform readability pass; the colour/value structure does not match the
references and several artefacts remain. G2 is not a stop gate: reported to the user, follow-ups listed in PROGRESS.

### G2 pass fixes (after critic round 1)
- **Bright contour lines** were SSGI, not colour or geometry (indirect view shows them; GOUACHE_GI=probes does not):
  the world-space fallback marches the 0.5 m voxel SDF, a staircase along height contours, and grazing rays from gently
  rolling ground hit the step next to their origin. Fix: a hit within 3 m on a surface parallel to the origin's
  (normals > 0.9 aligned) is skipped and the march continues; wall-to-ground bounce stays. Evidence
  docs/shots/g2/ssgi_contour_fix.png (G1 before | after; G2 indirect before | after). **G1 shifts by mean ΔE 1.4**:
  part of the old warmth on the shadowed walls was that wrong ground light bouncing on — reported to the user.
- Hollow dirt only in real hollows (curvature 0.08-0.2, weight 0.6): no more ring at every hill foot.
- Painted dirt is trodden earth (darker, redder) instead of a pale stripe.
- Diorama edge fade dissolves into the exact backdrop colour of the view direction (haze below the horizon, sky
  gradient above): no ghost peak from terrain beyond the play area.
- Valley stroke: wider (10 m) and 3 passes — a 6-pass version passed 35° and became a rocky gorge.
Final: 11 strokes, estimated 87 s.
Critic round 2 (blind): landforms 3, clay form 2.5, ground colour 1, artefacts 3 (was 2). Remaining: ochre ground vs
green (palette, G3), no fine ground detail (G3 grass), rock walls without a blended foot, weak valley/track,
a dotted seam at one plateau wall foot, violet tint on rock tops (global shade tint), banding on ridge cliffs, the
ramp's end lip. **G2 verdict: pass on sculpting (speed, forms, brushes, live rocks); colour/detail carried to G3.**

## Cliff boulders + rock tool (2026-11-23, ADR-089)
User on test2: flat rocks, dark line where rocks merge, wants a single-rock tool. Evidence:
docs/shots/g2/rocks/cliff_boulders_adr089.png, docs/shots/g2/rocks/rock_tool_adr089.png.
Iterations: (1) 3-6 m boulders, cut near their caps → a dry-stone wall of cobbles, drape showing between them;
(2) cut below the middle, 5-9 m → continuous mass but soft pebbles; (3) crisper facets (rounding 0.05-0.09), 6.5-12 m,
protrusion 0.5-2.4 m → chunky blocks with ledges (kept).
### Top 5 differences remaining (vs the user's rock direction: large, merged, dinged)
1. On a perfectly round plateau the contour-aligned blocks read a little like coursed masonry (horizontal rows).
2. Boulders along the cliff top stick up above the rim (crenellated silhouette from far views).
3. Faces show small dark mottles (grain + field AO in chips/creases) — reads as lichen up close, noise from afar.
4. While sculpting a cliff the boulders keep their old place until the stroke's rebuild lands.
5. Drape slabs on 35-50° slopes and boulders on steeper faces are two scales of rock; the hand-off band (50-60°) is
   not yet checked on a real gradual slope.
Critic sub-agent not run for this pass (no reference match iteration).
