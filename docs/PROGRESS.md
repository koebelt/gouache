# Progress

_Last updated: 2026-11-27 (G8 stage 1: loops → buildings, roofs, ADR-099). Next: G8 stage 2._ Resume: read this, then DECISIONS.md and LOOKDEV.md.

## Current phase: PHASE 1A — G2 terrain & brushes (G1 approved and tagged `g1`, 2026-11-17)

### Done
- Workspace (8 crates per §9), toolchain pinned 1.98.1, rustfmt/clippy clean, lints in workspace.
- `gouache_math`: PCG32 (golden-tested), integer hashes, f64 `WorldPos`, `TileCoord` quadtree, Catmull-Rom with
  arc-length, `MeshData` (validate, content hash).
- `gouache_procgen`: deterministic gradient noise/fBm, `Heightfield` (smooth normals, curvature AO, slope colouring).
- `gouache_world`: `SceneDoc`, `Look`, `Bookmark` JSON. `gouache_buildings`: rounded beveled boxes, scene builder.
- `gouache_render`: headless wgpu (Metal verified on M5 Pro), WGSL lib with `#import` + naga validation + mtime
  hot reload, CPU SDF/albedo voxeliser, frame graph: sky SH, PCSS shadows, G-buffer, GI probes (SDF ray march,
  multi-bounce), SSAO+bent normals, deferred lighting, TAA/accumulation, AgX tonemap. Debug views.
- `gouache_cli`: `shot`, `contact`, `match` (full §11.2 metrics + images), `golden`, `hash`.
- First lit test scene renders: docs/shots/g0/g0_debug_sheet.png.

### In progress — G1 lighting sandbox: **USER STOP reached (awaiting review)**
- Match loop on ref 01: 10 iterations (00-09), critic run once (iter 07). Evidence: docs/shots/g1/
  (side_by_side_iter09.png, regions_iter09.png, report_iter09.md, progress.png). Gated regions do NOT all pass yet.
- G0 status: done except CI 3-OS verification (no remote), GPU timestamps/overlay, editor surface spike.
- Experiments: (a) GI ✔, (b) stone courses ✔ docs/shots/g0/exp_b_vs_ref02.png, (d) PCSS+AO ✔ (AO weak-ish).

### Phase 0.3-0.5 follow-up (2026-11-16)
- GPC 2024 talk studied → docs/STUDY/TALK_GPC2024.md, ADR-010 (GI direction change, proposed).
- 0.5 pass 1 done (shipped plaintext only) → docs/STUDY/CLEANROOM/. Pass 2 (static binary analysis) is for a separate
  Analyst session started by the user: docs/STUDY/ANALYST_PROMPT.md. Implementer must not read its raw output.
- 0.4 observation: run docs/STUDY/OBSERVATION_PROMPT.md in the Claude desktop app with Computer use; captures go to
  docs/reference/captured/ (git-ignored) via scripts/capture.sh; prose to docs/STUDY/OBSERVED.md.
- 0.4 observation PARTIAL (2026-11-16): settings, time dial, clay/painterly styles, wall/tower/path/arch behaviour,
  summer mid-height 4-time sweep + night high → docs/STUDY/OBSERVED.md; captures private in docs/reference/captured/.
- Spec instruction from user: finish 0.4 and 0.5 before going further.

### G1 iterations 10-23 (session 2, after clean-room 0.5 completed)
- Art-directed sky gradient (sky low/high + sun halo) replaced the physical atmosphere (ADR-013); haze and
  below-horizon sky share the horizon colour → seamless painted backdrop, grey sky void fixed.
- Grade bug fixed: contrast now pivots on mid grey in log space (was `pow` on display values).
- Two art-directed fill lights in Look/Frame/lighting/GI hits (CLEANROOM LIGHTING_AND_TIME).
- Evidence: docs/shots/g1/side_by_side_iter23.png, report_iter23.md, progress.png. Critic (iter 21): 2/2/3.
- 23 of 25 iterations used on ref 01: next step is a technique change (ADR-010 GI), not more tuning.

### Session 2 continued (user: "proceed to the next steps")
- Sun az 115 / el 22 and softer PCSS (user review); DDGI probe relocation; terrain AO from 2-4 m curvature.
- ADR-010 implemented: half-res SSGI is the default GI (GOUACHE_GI=probes for A/B). Evidence docs/shots/g1/*iter28*.
- Bloom pyramid (Look.bloom, default 0.05; G1 scene 0.12). Evidence docs/shots/g1/bloom_strengths.png.
- Session 3 (2026-11-16/17, autonomous): exposure 1.2 + low-sun ground analysis (G3 content); time of day (ADR-013:
  keyframes, solar sun, moon swap; `shot --tod`; docs/shots/g1/tod_sweep.png); shadow-aware exposure; GTAO (half res);
  `gouache_cli stability` (§12) + Catmull-Rom TAA history; GPU profiler + `gouache_cli bench` (18.9 → 6.85 ms at 1080p,
  docs/BENCH.md); editor window spike done (ADR-001 fallback: winit-owned surface + bevy_ecs).

### G2 in progress (docs/LOOKDEV_G2.md)
- Done: deterministic brushes (raise, lower, smooth, flatten/plateau via hardness, roughen, terrace) stored as dab intent
  in `SceneDoc.terrain_edits`; `gouache_cli sculpt` replays tool-input scripts (scripts/sculpt/); editor live
  sculpting (picking, brush ring, dirty-row vertex uploads ~1.2 ms/frame CPU, undo/redo, save, async GI volume);
  0.25 m cells for G2 scenes; focus-relative haze; material rules (hollow dirt, rock outcrops, height drying).
- Done (2026-11-17): ramp brush (two points: drag start → end, heights from the terrain; re-applied live from the
  stroke snapshot) and pond brush (flat-bottomed pit + water discs along the stroke → rocky banks automatically,
  undo removes the water); editor keys 7/8 + Depth slider; `GOUACHE_EDITOR_TOOL` for smoke tests; CLI scripts sample
  ramp heights like the editor. Scene `g2_brushes` + bookmark; evidence docs/shots/g2/brushes_ramp_pond.png.
- Done: material paint brush (key 9: dirt, sand, mud; grass erases) — a per-sample paint layer replayed from stroke
  intent (`Heightfield::paint`, layers never sum past 1); colouring blends it over the automatic rules, rock and paths
  still win. Evidence docs/shots/g2/brushes_paint.png.
- Done: animated undo/redo — the changed rectangle eases from the old to the replayed heights over 0.3 s (only its rows
  upload; rocks follow); colour-only changes (paint) apply at once; a new stroke lands a running ease first. Unit test
  `undo_eases_from_the_old_heights_to_the_replay`.
- Done: terrain conform hooks (ADR-016): `Footprint`, `Heightfield::footprint_height`/`conform`, primitives opt in with
  `conform: <skirt m>`, pads applied after strokes in replay (editor re-replays when pads exist),
  `TerrainQuery::pad_coverage` for G3 grass/scatter. Scene `g2_conform`; evidence docs/shots/g2/conform_pads.png.
- Done: sharper overview — the diorama edge fade started 36 m from the centre (inside the 150 m play area) and fogged
  most of the glade at 90 m; it now fades over 75-100 % of 0.7 × the scene radius (≈ 56-74 m). Bloom and density were
  not the cause (isolated renders). Remaining softness is content (colour variation ≥ 3 m; G3 grass adds the fine
  detail). Evidence docs/shots/g2/overview_edge_fade.png (before | after | brushes | hill).

### G2 rocks (2026-11-17, ADR-015, docs/LOOKDEV_G2.md)
- Done: automatic rock mask (ground steeper than 35° is rock, banks rocky, paths win; no per-stroke parameter) + `TerrainQuery::is_rock`;
  rock surface revision 3 (ADR-015 am. 3): continuous displaced grid with warped anisotropic 3D Voronoi rocks, sparse
  4 m tiles at 6 vertices/cell, live updates while sculpting; flat tilted slabs with chamfers, ledges, hairline/varied
  joints, whole rocks with a clean foot (am. 4); columnar cells, two-pass drape (am. 5); bisector joints, no sliver cells (am. 6); larger merged rocks with dings and chipped edges, no ground between rocks (am. 7); clay view; scene `g2_rocks` + bookmarks; bench rows.
- Done (2026-11-23, ADR-089, user on test2): cliff relief from boulder meshes (`gouache_procgen::boulder`: chunky
  faceted blocks stacked over faces steeper than 50-60°, drape underneath), narrow metre-wide drape joints (no dark
  band where rocks merge), rock tool (key B: place, edit gizmo, size/height/turn/new shape, undo; `SceneDoc.rocks`).
  Amendment 4 (user): cliff boulders off by default; the drape's rocks get steepness-scaled relief and no painted
  joint darkness (docs/shots/g2/rocks/drape_relief_adr089_am4.png). Next: smeared low cliff faces (x/z grid
  resolution on near-vertical faces → ADR-090 surface warp done), rocks in grass cover / tree site rules.
  Rims: rocks roll into plateau tops with a 7 cm lip (am. 5-6).
- Not yet: spawner exclusions (no grass/plant/pebble/tree spawners exist: G3/G4 must call `is_rock`); drape cost
  (tile LOD); LOOKDEV top-5 after columns (deep narrow joints, crisp planar faces, two-scale cells).

### Time of day — running day (2026-11-20, ADR-020)
- Done: the editor runs a day instead of the static sun: `DayClock` (speed bias, eased jumps), Time panel (hour,
  presets Dawn…Night, day length, season, latitude, sun compass, moonlight), T pauses, saved with the scene; scenes
  without `look.time` start where their authored sun is (`TimeOfDay::matching_sun`). Keys remapped to the real
  sunrise/sunset; per-key fog tint, ground fog, scotopic night shift; stars + moon disc. Evidence docs/shots/tod/.
- Done: brighter, golden evening (golden hour gold + brighter, sunset and dusk readable; LOOKDEV evening pass).
- Done: green meadow palette (user choice; closes the G3 yellow-vs-green question; G1 scene unchanged).
- Next: clouds, fireflies/lit windows, lavender-white morning mist, re-bench (3 new uniforms, sky-only star cost).

### Next
**Perf (standing rule, CLAUDE.md "Performance pass"; ADR-098, docs/BENCH.md last section): 120 fps target NOT met.**
Heavy scene `scenes/perf_heavy.json` at 3600×2260 (0.75 pinned): p50 19-21 ms, running-day p95 21-27 ms, editor
21-23 ms/frame, wall tool 31 ms. Pass 1 (after G7): brick occlusion culling in all views, two-level shadow cache
(close 34 → 21 ms, orbit hitches gone), no visual change. Round 2: indexed brick shadows, leaf cards in LOD groups,
sky SH cache (−0.6-0.9 ms p50, running-day p95 close 27.4 → 24.3). Still ~11-12 ms over budget at p50: no single
pass above 2 ms; next: partial shadow refresh (edits / running day), the per-pixel passes (PCSS 1.9, TAAU 1.7, SSGI
1.55, GTAO 1.5), terrain/canopy vertex work — see docs/BENCH.md.
0. **PHASE 1B starts: G7 wall tool** (MASTER_SPEC §G7). G6 waived by the user, nature G1-G5 approved, tags `g5`
   `g6` (ADR-095). Birds and drifting leaves moved to G10; next whole-frame check is G9 (USER STOP).
   Before G7 (user): Plants brush, key P — flowers, cattails, lily pads in (drag) or out (Shift), rules still decide
   where each may grow (ADR-096).
   **G7 in progress (docs/LOOKDEV_G7.md).** Stage 1 (ADR-097): `SceneDoc.walls`, bricks laid in wall space
   (`gouache_buildings::brick_wall`: jittered courses, seam wave, running bond, toothed ends, crenellated crown,
   sheared to the ground), wall tool key K (draw, continue from an end, Shift-erase, animated spring-in/shrink,
   undo/redo), grass clears under walls, walls in shadows and GI. Critic 2.5/5 (before the block rework). Since: mortar, hand-cut chamfered blocks per clean room
   BRICK_SHAPE.md (user approved the look), no light leaking into joints, interlocking corners, height handle, trees/rocks keep clear (am. 1-8), path tool + arches where paths cross + panel
   height edit (am. 9). G7 optimisation pass (am. 15-16): bricks drawn instanced from a shared library of 32 hand-cut
   blocks (`bricks.wgsl`, 352 B per brick on the GPU, flat facets kept), laid-brick cache in the editor (no meshing).
   Big walls (am. 17, g2_base: 2.1 km, 220k bricks): buried inner-layer bricks not laid, GPU frustum culling + box LOD
   per brick (indirect draws), editor slot buffer with partial uploads and a per-run cache (frame 104 → 14 ms). **G7 done (tag g7, moved to include am. 9).** Next: G8 buildings (closed loops → rooms/towers, openings, roofs, …; arches where paths cross).
   Later perf: far-LOD SDF march for distant bricks (clean room BRICK_SHAPE §7).
   **G8 in progress (docs/LOOKDEV_G8.md).** Stage 1 done (ADR-099 + am. 1): a separate Building tool (key U; Sides
   1 = round tower, 3, 4, …): timber-frame ghost on the cursor, click to place, gizmos per side (in/out), wall height
   and elevation (into the air / the ground); `SceneDoc.buildings` laid as closed walls (level courses, gable walls
   rising under the roof). The wall tool is unchanged from G7. Roofs derived from any footprint (gable on rectangles, steep cones on round towers, straight-skeleton hips
   with straight valleys otherwise; `Flat` = crenellated top): instanced slate `Brick`s trimmed exactly at hips and
   valleys (new instance trim), starter course, ridge rolls, capstones, valley liners, finials; roof closure tests.
   Scene `g8_buildings`. Critic 2/2/1/2/2 before the last slate/palette pass.
   Next (G8): roof look (row shadows, ragged eaves, rake ends, sag), plaster + timber framing, openings (doors,
   windows: holes in wall space, frames, shutters, flower boxes), dormers, chimneys + smoke, crow-step gables, a
   roof gizmos (kind, pitch), glue buildings (L/T shapes), balconies/stairs, ivy, bunting,
   icon bar; buildings into `perf_heavy` before the gate perf pass.
1. G2 done (tag g2; docs/LOOKDEV_G2.md "G2 pass"): 87 s scripted sculpt, landforms read, SSGI contour lines fixed
   (G1 shifts ΔE 1.4: wrong bounce removed), critic 3/2.5/1/3. Carried to G3: grass palette vs the noon reference,
   fine ground detail, grass over rock feet; open nits: dotted seam at a wall foot, ramp end lip, cliff banding.
   G3 in progress (docs/LOOKDEV_G3.md, ADR-017): research note; CPU grass field + `TerrainQuery::grass`; GPU blade
   spawn + indirect draw (clumps, wind, LOD by focus); live editing; anti-shimmer (stability 0.0230 → 0.0146);
   blade + flower shadows; flowers v1 (4 species in drifts); taller grass, organic flower stems, shared foliage wind
   + editor Wind panel (ADR-018); near shadow cascade + foliage shadows, zoom LOD without reshuffle (ADR-019);
   BotW-style wind rework (ADR-021: wandering wind state, rolling waves + spring response, push field — the editor
   cursor parts the grass —, sheen, wind lines; LOOKDEV_G3 last section). Grass brush (ADR-022: key 0, height × / density
   layer replayed like paint; scene g3_grass_brush). Grass to the rock foot from a GPU rock-cover buffer;
   blades 0.6-0.7 m, 8 cm wide on a 0.12 m grid (ADR-023 + amendments). Profiler foliage slots +
   `bench --steady`; foliage shadows near cascade only + blade vertex LOD (ADR-024: −0.6/−1.7 ms). Lighting: PCSS blocker
   search on a 512² min-depth map, scene cascade skipped inside the near one (ADR-025: lighting 5.4 → 2.3-4.1 ms,
   +0.9-1.0 ms reduce). Next perf: shadow reduce bandwidth, near-cascade filter, SSGI ~2 ms, GTAO.
   Flowers v2 (ADR-026): cup-shaped 8-petal heads, 8 species, mixed drifts, basal leaves. Grass variants by rule
   (ADR-027): reeds on banks, dry straw on ridges, trampled path edges, clover patches, ferns at rock feet. Far grass tufts to
   ~400 m on nested rings (ADR-028); far flowers as speckle (ADR-029); tools disturb the grass (ADR-030: brush strokes,
   undo/redo; `disturb_grass` for props). Butterflies/bees out of scope (user). Seasonal palettes follow the day
   of year (ADR-031). G3 closed by the user (match pass waived, 2026-11-20).
   **G4 in progress (docs/LOOKDEV_G4.md):** stage 1 done — tree generator (6 species), bark meshes, leaf-card
   canopies with seasons, wind, shadows, LOD by screen size (ADR-032). Stage 2 done: tree brush + place tool (key G),
   spacing/site rules, spring growth, shared undo (ADR-033). Maple, poplar, spruce, apple added (ADR-034);
   willow retired by the user, Linden (ex "pile") added, leaves near the camera / on the view axis dissolve
   (ADR-035); Scots pine (ADR-036). 11 species. Stage 3 (ADR-037): canopy shade + leaf-mould floor, leaf
   litter and falling leaves by season, bark fissures, hedge mode, canopy prep pass + shadow/bark LOD (400 trees 79 →
   34 ms). Merged far crown masses + compacted indirect
   canopy draws (ADR-038): 400 trees 34 → 25 ms;
   leaf mask atlas + far-side card cull (ADR-039): → 20.7 ms. Softer canopy self-shadow (ADR-040). Tree Edit mode: select, move/
   resize gizmo, per-tree species/size/age/lean/health, delete, undo (ADR-041). Depth-only hexagon canopy shadows + half
   PCSS taps on canopy (ADR-042): 400 trees → 16.9 ms. Ref 01 canopy match waived by the
   user (looks approved). **G4 closed (ADR-057, tag g4)**: far trees in terrain colour moved to G13.
   **G5 water & cascades in progress (docs/LOOKDEV_G5.md).** Stage 1 done (ADR-058): pond surfaces filled from
   the water intent, forward water pass (refraction + absorption, SSR → SDF → sky reflections, glint, ripples, haze,
   motion vectors), wet banks and silt floor, live in the editor; scene `g5_water`, bookmarks `g5_pond(_low)`.
   ADR-059 (user): banks rock only where steep, gentle pond pits, non-repeating noise ripples. ADR-060: rivers +
   waterfalls — River tool (key W): runs downhill, never rises, falls where the ground drops, plunge pools, carved
   channel, flowing ripples, whitewater strands; bookmarks `g5_river`, `g5_falls`, `g5_river_top`.
   ADR-061 (user): ONE water tool (key 8/W) — click = pond, drag = water that digs its bed and follows the terrain;
   slope = current, drops = waterfalls (blue sheet, white strands, foam mass); plants by current (still: lily pads +
   cattails, slow: cattails, fast: none); stylised water (clear turquoise → deep blue, caustics, white rims, flecks,
   little mirror). ADR-062 (user): plants now reach the editor (mesh upload bug), strokes merge into one surface,
   natural green-teal, no caustics. ADR-063/064 (user): the water level is fixed by its stroke; other terrain tools only update
   the shoreline, wet ground and plants (no relayout: it drained the water down after a lowering brush). ADR-065 (user): surface
   parallel to the ground (smoothed bank profile), current from its angle, falls only past slope 0.6. ADR-066 (user): falls/slope from the course's centreline ground,
   banks only cap the level (wide hand-drawn rivers made false-fall staircases). ADR-067 (user): no "never climbs"
   pools (still pools behind humps read as stairs); water drawn only where it reaches from the course. ADR-068 (user):
   one smooth level per place (strokes painted back and forth jumped between passes), blurred once per body. ADR-069
   (user): strokes join without a step; meeting water is never a fall. ADR-070 (user): ground painted over water is
   dry land (grass/rocks back, new water at the new height); slopes > 14° become cascades of pools. ADR-071 (user):
   water derived from the ground in space, not along the painted path (scribbled strokes over cliffs). ADR-072-079 (user):
   waterfall styling (vertical falling strands, three tones in the water's colours, translucent sheet, arc and sway,
   foam clumps). ADR-080 (user: "a volume, not sheets"): falls are closed bodies — streams thrown from the lip, skinned
   front/back/rounded sides, ropes and surges that travel with the water, shaded by thickness (stage 20). ADR-081 (user):
   the body starts 2 m up the river and gathers speed, foam only where a fall meets its pool (stage 21). ADR-082 (user):
   the cliff behind a fall is the cliff (was riverbed: a black slot), seen through clearer water; ADR-081's wet-rock
   decal removed (stage 22). ADR-083 (user): mist at the foot of falls (stage 23), replaced by
   splashes — ballistic drops thrown from where a fall meets its pool (ADR-084, stage 24). ADR-085 (user):
   white flecks streak along the current (stage 25), only on a current; still water gets broken reflections, ripple
   rings, floating leaves/petals and a weedy floor (ADR-086, stage 26). Long falls down sloping faces stay one body
   (ADR-087, stage 27); a stroke ending on a drop runs on to the bottom (ADR-088, stage 28); falls clear the taller rocks:
   worn rock behind falls, clearance from the wall behind (ADR-092, stage 29). Water plants sway in the wind and the cursor, pads drift and bob,
   debris drifts with gusts and is shoved by the cursor, gust patches run over calm water (ADR-093, stage 30); ducks
   dropped from G5 (user: out of scope). G5 cost pass (ADR-094, docs/BENCH.md): same pixels, water shading −1.3 to −2.2 ms
   wall at 1080p (analytic noise gradients, masked layers skipped, one pipeline per water kind), water rebuild 47 → 20 ms on
   g2_base (compact parallel level blur); am. 1: water surface rebuilt off the frame, grass/terrain rows in parallel —
   editor water drag on g2_base 29 → 15 ms/frame, raise brush sculpt CPU 46 → 7.5 ms. Am. 2: reflections at half resolution —
   water 0.42-0.99 ms at the editor's 50 % scale, 0.8-2.0 ms at native 1080p. Next: ref 02 match (pond + reeds + small fall), uphill-drag editor cost. Carried from G3/G4: BotW reference frames for a match
   pass (user), stronger mid-range waves, cloud shadows, foliage motion vectors, flower read at mid range.
2. Perf (ADR-044 done 2026-11-21: editor render scale, shadow cache, screen-density grass, cheaper GI/AO in motion;
   Retina editor 18 → 8-9 ms/frame; ADR-045: TAA un-jitter + denoised sun visibility; ADR-046: F2 render settings screen with presets, every knob live; ADR-047: live GTAO denoise removed the crawling grain in shade; ADR-048: foliage motion vectors + temporal AO, GPU frame time in F2; ADR-049: footprint-sized PCSS, close views 15.7 → 9.9 ms; ADR-050: temporal upscaling, Balanced = 50 % TAAU; ADR-051: AO/GI pixel budget; ADR-052-055: motion vectors in the G-buffer draw, dynamic resolution, packed G-buffer, trees measured cheap). 1080p wall 8.5-11.4 ms vs ≤4 ms working budget (docs/BENCH.md). Next: tree
   canopies (forest 1080p: G-buffer 2.3 ms, shadows 2.6 ms), shadow copy bandwidth (~0.3 ms/cascade), TAAU, sculpt CPU
   ~5 ms/frame; 0.25 m terrain mesh gen 53 ms (full rebuilds only on undo/redo).
3. Editor: egui dev panel (look/TOD/brush sliders), in-window frame-time overlay.
4. SSGI quality: ReSTIR-style reuse, variance-guided filter, sky-visibility volume.
5. G0 leftovers: CI once a remote exists. 0.4 observation still PARTIAL (terrain-brush sequence would help G2).

### Known issues
- Editor: dragging water on g2_base (15 bodies) 15 ms/frame after ADR-094 am. 1 (was 29; water surface off the frame,
  grass/vertex rows parallel); what is left is the stroke itself (`apply_water`, sequential) and GPU time.
- Rock drape on near-vertical pond pit walls: jagged white teeth and smears seen from low cameras (g5_pond_low).
- Low-sun sunlit ground too dark vs walls (needs G3 grass blades); faint warm crease lines on far terrain (SSGI).
- Editor window colour (non-sRGB present) verified by reasoning + smoke test only, not by eye.
- No git remote: CI unverified.
- Tiny Glade GPC 2024 talk (youtube jusWW2pPnA0) has no reachable transcript; content unknown beyond titles.
