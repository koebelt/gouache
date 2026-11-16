# Tiny Glade: building system

Clean-room Analyst report on how Tiny Glade models, generates and regenerates buildings
(walls, roofs, decorators, stairs). Written for the Gouache Implementer: everything here is a
design description; nothing is transcribed from the binary.

---

## 0. Provenance, method, conventions

**Target.** `TinyGlade.app/Contents/MacOS/tiny-glade`, arm64 Mach-O, 80.7 MB, SHA-256 prefix
`4b3c8437…`, the owner's purchased Steam copy, analysed locally and read-only.

**Evidence used (passes 3-5).**
- Symbol table (165k symbols; the binary is not stripped) and Rust panic source paths, which
  give the crate/module/function inventory.
- Type, enum and serde field names in read-only data, which give the saved data model.
- Call order (which named functions a function calls) from `otool` symbolication.
- ECS system signatures: each system's type name lists the resources it reads and writes and
  the messages it receives and sends. This gives the regeneration data-flow graph (§5).
- REA + Ghidra 12.1.4 decompilation of about 30 functions (segmentation, wall heights, row
  layout, random splits, row warp, row ends, arch profile, skirts, decorator subtype, roof tile
  simulation, rank merging, arch walker and arch eligibility, roof tile layout, plaster sides,
  half-timber braces). Read by the Analyst only.
- Shipped shaders (ADR-012): the roof-tile gravity compute shader and the instanced-roof and
  plaster vertex/fragment shaders, unpacked from `compiled-shaders/` and disassembled with
  `spirv-dis`/`spirv-cross` in the workspace; pass 8 added all other building-part shaders
  (bricks and LODs, brick draw lists, planks, gable planks, half-timber, gothic window bricks,
  windows, roof floors, spires, flags, smoke, footprint masks, generic culling). Read by the
  Analyst only.

**Where raw material lives.** Symbol lists, strings, call lists and pseudocode are only in
`~/gouache_re_workspace/building/`, outside the repo (ADR-007, ADR-011).

**Tags.**
- `[CS]` confirmed static: a name, type, call relationship or decompiled control flow shows it.
- `[I]` inferred: an interpretation, a likely purpose, or a gap filled by reasoning.
- `[SKETCH]` Analyst-written pseudocode under ADR-011. It uses its own structure and names and
  contains no constants, addresses or decompiler text. Tunables are named parameters with at
  most a rough range. A sketch describes *what* the algorithm achieves, in a form convenient
  for us; it is not the original control flow.

**Units.** Tiny Glade works in metres, Y up. "About a metre" etc. are rough ranges only.

---

## 1. Mental model

- `[CS]` **A building is not a mesh.** It is a wall curve (open or closed) plus a small set of
  parameters (style, material, height, roof sliders, decorators in wall coordinates). Every
  brick, plank, beam, plaster patch, roof tile, arch, pillar and stair piece is regenerated from
  that description and written into GPU instance buffers.
- `[CS]` **Generation is split by feature.** Heights, segmentation, arches, holes, bricks,
  plaster, half-timber, boards, supports and roof tiles are separate systems connected by
  messages. Each owns its GPU buffer.
- `[CS]` **Everything is laid out in "wall space"**: a flat strip with x = distance along the
  curve and y = height. Curved walls, circles and rectangles all reduce to this strip.
- `[CS]` **Openings are holes reserved first.** Windows, doors, corner stones, skirts, shape
  intersections and stair openings register rectangles in wall space before bricks or planks
  are laid, and the fill avoids them.
- `[CS]` **Randomness is seeded and cheap.** Jittered stratified splits drive rows, bricks and
  tiles, and per-row hash noise drives the row warp. Rebuilding the same wall gives the same
  result `[I]`.

```
input stroke / shape tool
      │  (simplify + smooth, snapping)
      ▼
InnerWalls (editable store) ──history──► History (compound edits, replay)
      │ publish (immutable snapshot)
      ▼
PublicWalls ──► OnWallChanged / OnWallDeleted ──► per-feature constructors
                                                    │
     heights → segmentation → arches → holes → bricks → plaster / boards / half-timber
                                   └──► roof tiles, supports, gates, stairs
                                                    ▼
                                    sparse GPU instance buffers → GPU cull + draw
```

---

## 2. Persistent data model (what a save file holds) `[CS from serde names]`

### 2.1 Wall
| Field (meaning) | Notes |
|---|---|
| curve | 2D/3D points along the wall base |
| height | wall height above its reference (§6) |
| enclosed flag | closed shapes can carry a roof |
| elevation | the shape is raised off the ground (§13) |
| arch height, arch type | arch type: *follow terrain* or *constant at max height* |
| style | stone, stone with skirts, half-timbered, wattle-and-daub |
| material | stone or wood |
| structure type | wall or fence |
| freehand height type | level-top vs terrain-following (§6) |
| plaster peel | how much plaster is worn away (animated) |
| board layout | wooden walls: horizontal or vertical planks |
| removed supports | supports the player deleted under raised shapes |
| stone foundation offset | user-adjustable foundation height |
| clutter version | lets auto-clutter be regenerated after content updates `[I]` |

### 2.2 Roof (one per enclosed shape)
- Type: **gable** or **flat**.
- Gable style: variants include an overhanging and a stepped (crow-step) gable.
- Flat roof style: matching the walls, stone only, or an override material. Rim: present or
  absent.
- Shape parameters, all **normalised 0-1 sliders**: profile (curvature), height, tip offset,
  ridge length, eave length. Plus the ridge direction (along the width or the length).

### 2.3 Decorators
- A decorator id, type, rotation (yaw with an undo copy), extra per-type info (chimney smoke,
  lantern brightness, window light colour, stair colours/railing/roofed/supports), a **rank**
  (size class) and a clutter version.
- Attachment, one of:
  - **wall**: a wall-space coordinate, anchor, side (inner/outer), height relative to the wall,
    and flags for corner, platform and bottom door;
  - **roof**: mesh UV plus a yaw relative to the roof;
  - **terrain**: an XZ position;
  - **stair**: a graph edge and a parameter along it.

### 2.4 Colours and glade settings
- Every part family stores a **palette id**, not a colour: wall, roof, half-timber, wooden wall,
  stone foundation, gate, decorator. The glade stores default building, roof and freeform-wall
  colours. Recolouring changes ids only (§18).
- Glade settings that touch buildings: vegetation around buildings on/off, ivy leaves and
  flowers.

### 2.5 History
- Edits are stored as typed records per domain (wall compound edits, decorators, roofs,
  terrain strokes, trees, paint) with periodic snapshots. Undo/redo and save loading replay
  them (§19).

---

## 3. Curves and wall space `[CS]`

- A generic **curve** type over 2D or 3D points: position and tangent at parameter u,
  approximate u from a world position, resampling (by count, per segment, with remapping),
  slicing (including wrap-around slices on closed loops), extension, plain and weighted
  smoothing, projection of a point, side test, and conversion between 2D and 3D.
- Closed loops are indexed with **loop ranges** (index arithmetic modulo the point count).
- **Wall space** = (distance along the curve, height). It converts to world space via the
  curve's position and tangent. A wall-space distance metric is used for spacing decisions
  (decorator neighbours, holes).
- `[I]` For Gouache: one `WallStrip` abstraction (u ↔ arc length ↔ world) removes most of
  the special cases between straight, curved, rectangular and circular walls.

---

## 4. Input and editing `[CS]`

- **Freehand walls.** Raw cursor points are collected into an in-progress curve. On release
  they are simplified with Ramer-Douglas-Peucker, stitched, and smoothed with weighted
  smoothing.
- **Shapes.** Rectangle and circle tools have their own create, resize (dimension arrows),
  rotate and edit systems. Placement can snap a new shape's ridge to an existing roof ridge.
- **Snapping.** To wall ends and to wall segments, through a uniform-grid **wall spatial
  hash** that can be queried by AABB, circle, rectangle or segment. A dashed preview line shows
  that two walls will merge.
- **Edits.** Continue a wall from its end, merge walls, split (splitter), erase (bulldozer
  shrinks or splits walls and animates the removed part), delete, drag height, and move,
  rotate or elevate a **wall group** (a building's walls plus its roof).
- **Creating a shape** also sends: create roof, per-part colour ids from the glade defaults,
  hide trees inside the footprint, and a check for sheep trapped inside.
- **Shape height and foundation.** The outline is resampled and terrain sampled along it to
  compute shape height and the stone-foundation height.

---

## 5. Regeneration architecture

### 5.1 Publish then react `[CS]`
- Tools edit an **inner** wall store. A system then publishes an **immutable public wall
  state** and sends *wall changed* / *wall deleted* messages. Constructors only read the public
  state, so they never see half-applied edits.
- A wall↔roof map sends *recalculate wall bricks* and *roof invalid*. Gable roofs feed back
  into wall heights (*recalculate gable-roof wall heights*).
- Each derived feature has its own recalculate command and GPU-buffer owner: plaster,
  half-timber mesh, wooden turret, stone foundation surface, wooden arch frames, wooden
  boards, wooden platform stairs, wooden gate steps, rectangle/circle supports.
- A small publish/subscribe utility distributes **dirty tiles** (terrain) and **collider
  diffs** to subscribers such as supports and stairs.
- History recording is deferred until an edit settles (roof, wall-changed, adjust-height).

### 5.2 Dependency order of the building systems `[CS from system signatures]`
| Step | System (role) | Triggered by | Produces |
|---|---|---|---|
| 1 | wall heights | wall changed | per-point top heights in the public state (§6) |
| 2 | platform-stair split | wall changed, roof create/switch | segmentation masks with and without stairs |
| 3 | arches | wall changed, roof create/switch | arch segments; sends gate, roof and arch-frame rebuilds |
| 4 | decorator generators → blueprints | decorator storage changes | blueprints per decorator type |
| 5 | instantiate blueprints | blueprints | **wall holes**, window-cut records, colliders, window clutter candidates |
| 5' | shape intersections, roof merlons | any wall change | more **wall holes**, stitch/merlon bricks |
| 6 | wall constructor | wall changed, recalc bricks | brick instances, trigger volumes, RT world; sends plaster/foundation/half-timber/board rebuilds |
| 7 | overhang detection | wall changed, recalc bricks, session load | rectangle/circle/turret support rebuilds |
| 8 | roof tiles | recalc roof | tile instances (also reads arch segments) |
| 9 | floors, gates, gate steps, platform stairs | wall changed / their commands | their own buffers |

**Frame order (pass 6).** The binary has no named system sets: schedule registration is inlined
into the game loop and uses only Bevy's anonymous sets, i.e. systems are added as **chained
tuples** whose registration order is their run order `[CS: only anonymous/system-type sets
present]`. Message-driven steps that miss a frame simply run on the next one (Bevy messages
persist for two frames). The order above is therefore the one to reproduce: deterministic
chaining within a frame, with "rebuild X" commands consumed by X's system later in the same
chain or on the next frame `[I]`. Finer ordering cannot be recovered statically.

[SKETCH] Change propagation, as we would implement it:
```
on_frame():
    edits = drain(edit_commands)
    if edits: apply_to(inner_walls); record_pending_history(edits)
    changed = publish_snapshot(inner_walls)          # immutable; diff vs last frame
    for w in changed: emit(WallChanged(w))
    for w in changed: heights[w] = compute_heights(w)                       # §6
    for w in changed: segments[w] = segment_wall(w)                         # §7
    for w in changed: arches[w] = build_arches(w, segments[w])              # §8
    holes = collect_holes(decorator_blueprints, intersections, corners, skirts)  # §9
    for w in changed ∪ walls_touched_by(holes): bricks[w] = lay_bricks(w, holes[w])  # §10
    queue(rebuild_plaster, rebuild_boards, rebuild_halftimber, rebuild_supports, rebuild_roof)
    flush_dirty_gpu_buffers()
```

---

## 6. Wall heights `[CS]`

Two modes, matching the saved height type and the arch type:
- **Level top.** The whole top sits at the highest ground point along the wall plus the wall
  height, with a minimum. Used by closed shapes and "constant max height" walls.
- **Follow terrain.** Each point's top = local ground height + wall height, with a minimum.
- **Gable ends.** On a closed rectangle with a gable roof, the two gable walls rise towards
  their middle with a peaked profile. A roof shape slider sets how sharp the peak is and the
  roof height sets its size. Overhang/stepped gable styles change the profile.
- Arch segment heights are stored in the same per-point arrays.

[SKETCH]
```
compute_heights(wall):
    ground[i] = terrain_height(wall.base[i])
    if wall.height_mode == LevelTop:
        top = max(ground) + wall.height
        tops = [max(top, MIN_TOP)] * len(ground)
    else:
        tops = [max(g + wall.height, MIN_TOP) for g in ground]
    if wall is a gable side of a rectangle with a gable roof:
        for i: t = position_along_side(i)                  # 0..1
               peak = 1 - |2t - 1|                          # tent
               tops[i] += roof.height * shape_curve(peak, roof.profile)
    return tops
```

---

## 7. Wall-path segmentation `[CS]`

Purpose: decide where a long wall breaks into spans. Spans become arches (§8), platform stairs,
or plain wall.

- Every point on the wall's terrain-following base gets a **dip score**: take a short stretch
  of base line on each side, draw the chord between the stretch ends, and measure how far the
  point lies **below the chord**, plus a term for sideways bend. Masked points (path crossings,
  stairs, ends) score zero.
- Splits are picked **greedily**: wall ends first, then repeatedly the best remaining point,
  removing its neighbourhood, until nothing positive is left.
- Long stretches with no split get **evenly spaced filler splits** at a target spacing, but not
  when the stretch is only slightly longer than one spacing.
- Each point keeps flags: start, end, terrain split, filler split.
- The path raster is sampled along the wall, so painted paths that cross a wall influence
  where openings go.

[SKETCH]
```
segment_wall(base, mask):
    score[i] = 0 if mask[i] else dip_below_chord(base, i, NEIGHBOURHOOD)  # ~a couple of metres
    splits = {first, last}
    loop:
        i = argmax(score over candidates not near any split)
        if score[i] <= 0: break
        splits.add(i); suppress_neighbours(i, NEIGHBOURHOOD)
    for (a, b) in consecutive(splits):
        n = floor(arc_length(a, b) / TARGET_SPACING)
        if n >= 1 and not (n == 1 and only_slightly_longer(arc_length(a, b), TARGET_SPACING)):
            splits.add_evenly(a, b, n)
    return spans_between(sorted(splits))
```
`[I]` Effect: arches land in hollows and at bends, so a wall over a dip becomes a bridge.

---

## 8. Arches, pillars, lintels `[CS]`

- An **arch walker** steps through the spans in wall space, emitting an arch where the span
  allows one. Wood and stone have separate profiles. Wooden arches get a frame plus corner
  pieces next to lintels. Pillars are proposed at arch ends and assembled as stone pillars.
  Material stats count arch segments and arch length.
- **Arch profile.** The opening's top line is **flat in the middle and falls off steeply
  towards the springs** (a cubic falloff from the centre). A parameter sets how far down the
  springs go. A one-sided variant, blending in a quadratic ramp, makes **half-arches** at open
  wall ends.
- **Stone arch at an open wall end.** The arch curve is trimmed by a pier width at that end (or
  both ends, capped so something remains), so the wall never ends in a bare arch. The arch top
  is clamped to stay under the wall top.
- **Lintels.** Lintel control has *follow terrain* or *constant max height* modes. Support
  beams are grown from proposals, then emitted with diagonal braces.

**When a span gets an arch (pass 6).**
- Arches are a **per-wall player choice**. Each segment has a pick ribbon; dragging it sets the
  wall's arch height (and arch type). This is a history-recorded compound edit. With an arch
  height set, **every eligible span** of that wall becomes an arch.
- Not eligible: spans turned into platform stairs; a closed, roofed shape whose wall is a
  single segment (buildings keep solid walls); stone walls whose top is not comfortably above
  the arch top (roughly a metre of masonry must remain).
- Independently of the player's choice, the **path and water rasters are sampled along every
  wall**. A crossing creates an opening: a **gate** in wooden walls/fences, an arch in stone,
  and a **sewer grate** where water crosses (with appear/widen animations). Arches, gates and
  sewers are counted separately in material stats.

**Arch walker (laying voussoirs / brick lines).** A generic stepper that walks a 3D polyline
(base points + per-point height) in **equal arc-length pieces**: count = round(length ÷ target
piece length), at least one, then each piece is emitted with its interpolated wall-space
parameter. A leftover tail is emitted only if it is a large enough fraction of a piece. Used for
arch stones and for stone-foundation brick lines.

[SKETCH]
```
walk_equal_pieces(points, params, target_len, emit):
    total = polyline_length(points)
    n = max(1, round(total / target_len)); step = total / n
    carried = 0; prev_param = params[0]
    for each segment (a, b) of points:
        while carried + seg_len(a, b) > step:
            t = position along (a, b) where accumulated length reaches step
            p = lerp(a, b, t); param = wall_space_lerp(params, t)
            emit(prev_param, param, p); prev_param = param
            consume step from carried / segment
        carried += remaining part of segment
    if carried > MIN_TAIL_FRACTION * step: emit(prev_param, params.last, points.last)
```

[SKETCH]
```
arch_opening_height(t, spring_level, half_arch):     # t in 0..1 across the span; result 0..1
    d = distance_from_centre(t)                       # 0 at centre, 1 at springs
    sym = lerp(1, spring_level, steep_falloff(d))     # stays flat near 0, drops fast near 1
    if not half_arch: return sym
    ramp = lerp(1, spring_level, one_sided_falloff(t, open_end))
    return blend(sym, ramp, half_arch_amount)
```

---

## 9. Holes: the universal opening mechanism `[CS]`

- Holes live in a store with an **in-progress** phase (anything may add) and a **finalised**
  phase (read-only, padded, normalised). Rebuilding a wall reopens a clone.
- Writers: decorator blueprints (windows, doors, dormers), shape intersections, inter-roof
  merlons, player-made stair openings, corner stones, skirts.
- Overlapping holes are resolved before use. Bricks are split around holes (§10). Plaster and
  half-timber read the finalised holes. Wooden planks get per-plank **window-cut lists** that
  the GPU uses to cut window shapes (from a window-cut SDF registry).
- Dormer holes are uploaded to the GPU per cell, and stone-foundation cutouts likewise.

[SKETCH]
```
struct Hole { rect_ws: Rect2 /* wall space */, kind, padding }
collect_holes(wall):
    h = []
    h += corner_stone_rects(wall); h += skirt_rects(wall)
    h += blueprint_rects(wall); h += intersection_rects(wall); h += stair_rects(wall)
    return finalize(resolve_overlaps(h))       # merge/shrink overlaps, apply padding
```

---

## 10. Brick layout (stone walls) `[CS]`

Pipeline inside the wall constructor, in order:
1. **Bands.** The wall height is cut into bands (by skirts and the foundation transition).
2. **Rows.** Each band is split into rows. The row count comes from band height ÷ a typical
   brick height (about half a metre), with a minimum of a few rows. Positions come from
   **jittered stratified splits**, and rows closer than a minimum gap are merged.
3. **Trim.** Rows are cut against the wall's top profile (level top, gable peak, arch tops)
   by thresholding a height profile, splitting a row where the profile crosses it.
4. **Bricks.** Each row is split along x into bricks of random length (same jittered split),
   staggered between rows.
5. **Row warp.** Each row's seam follows a gentle **frequency-modulated sine** of x. Row
   parameters (two frequency offsets, two phases) come from a hash of the row's height and a
   seed. The amplitude is a few centimetres; rows at the very bottom stay flat.
6. **Row ends.** At open wall ends, the first or last brick of each row is extended by an
   amount derived from the neighbouring rows' split positions, giving a **toothed, interlocked
   end** instead of a flat cut.
7. **Holes.** Bricks overlapping holes are split, and the remainders kept if large enough.
8. **Emit.** Each brick becomes a packed affine transform plus a source id (wall slot or fixed
   colour) in a sparse instance buffer, in chunks with per-chunk visibility bits (§18).
   The instance also carries the row-wave offsets at its four corners and the arch line height
   at its left, middle and right: **bending to the wave and carving arches happen on the GPU**
   (§18.2), so the CPU never cuts bricks for arches.

[SKETCH] The splitting primitive (used by rows, bricks, tiles and skirts):
```
jittered_splits(count, max_jitter, rng) -> [f32]:   # count >= 2, returns 0..1 inclusive
    if count == 2: return [0, 1]
    gap = 1 / (count - 1)
    j = min(max_jitter, just_under_half(gap))        # keeps ordering
    return [0] + [k * gap + rng.centred(j) for k in 1..count-1] + [1]   # centred(j): uniform in ±j/2
```

[SKETCH] Rows:
```
rows_for_band(y0, y1, rng):
    n = max(MIN_ROWS, floor((y1 - y0) / BRICK_HEIGHT)) + 1
    ys = [lerp(y0, y1, s) for s in jittered_splits(n, ROW_JITTER / (y1 - y0), rng)]
    return drop_too_close(ys, MIN_ROW_GAP)
```

[SKETCH] Row warp:
```
row_wave(row, seed):                                     # per-row parameters from a hash
    w.freq_spread = hash01(row.bottom, seed); w.phase = random_phase(hash(row.bottom, seed))
    w.flat = row.bottom is near the ground
    return w
row_offset(x, w):                                        # vertical seam offset at x
    if w.flat: return 0
    freq = 1 + w.freq_spread * slow_wave01(x)            # frequency drifts slowly along x
    return WAVE_AMPLITUDE * sin(w.phase + x * freq)      # amplitude: a few centimetres
```

---

## 11. Corners and skirts `[CS]`

- **Corners.** Corners of the wall curve are detected. Corner stones of random sizes are
  placed on alternating sides, registered as holes so ordinary bricks fill around them. Stone
  foundations get their own corner pass.
- **Skirts** (style "stone with skirts"). Below a minimum wall height there are none. Above it,
  the first band sits roughly one storey up and further bands follow about one storey apart
  while there is room. Each skirt is a protruding course split into blocks with jittered splits,
  dodging holes.

[SKETCH]
```
skirt_heights(wall_height):
    if wall_height < SKIRT_MIN_WALL: return []             # roughly two storeys
    hs = [FIRST_SKIRT]                                     # roughly one storey up
    y = SECOND_SKIRT
    while y + TOP_MARGIN < wall_height: hs.append(y); y += STOREY
    return hs
```

---

## 12. Other wall parts `[CS unless marked]`

- **Half-timbering.** Beams follow the wall and roof outline (gable shape), with corner beams
  on rectangles, rows avoiding window AABBs, an under-window pattern, and gothic door/half-dormer
  profile curves around those openings. It uses the foundation transition height and skirt
  bands. Curved half-timber has its own instance kind.
- **Wooden walls.** Regions are planned in wall space (rectangle sides, gable ranges, circles),
  then subdivided into horizontal or vertical planks. Narrow planks are merged and oversized
  ones split. Wall cutouts are subtracted. Top rims get merlon or step patterns. Stone
  foundations get window frames. Each plank stores a window-cut list for GPU cutting.
- **Half-timber under windows (pass 6).** When a window's sill sits in a moderate band above
  the beam line below it (not touching it, not far above), a small **brace pattern** of a few
  short beams is placed under the window, centred on it (on circular walls only where the
  pattern lies on the curve). Beams are emitted as wooden-plank instances with the half-timber
  colour id.
- **Plaster (pass 6).** One **plaster patch per wall side**: a rectangle shape has four sides,
  any other wall one. Each patch spans its side's u-range, from the stone-foundation transition
  up to the wall top; on a gable roof the two gable sides extend up to the roof peak (which pair
  depends on ridge direction). Each patch is a regular grid whose resolution follows from a
  fixed cell size (a few tens of centimetres) with a minimum of a few cells per axis. Rebuilt on
  its own command.
- **Plaster on the GPU (pass 7, shaders read).** The CPU writes the grid vertices into a GPU
  buffer, each carrying a **signed distance to the plaster's boundary** (holes, edges) and an
  **erosion strength**. The vertex shader only fetches grid points by (row, column), derives
  normals from neighbours and forwards those values; there is no displacement. All wear is
  decided per pixel in the fragment shader, by cutting plaster away:
  - always within a thin margin of any hole or edge (clean reveal around windows and doors);
  - elsewhere when a **wear value** exceeds a threshold that **rises with height above the wall
    base**, so plaster is most worn near the ground and intact higher up. Wear is the sum of
    the wall's peel amount, a few octaves of value noise in wall-space (seeded per wall, blended
    across the closing seam of loops), and an erosion term that grows towards holes and edges;
    the peel amount also scales the threshold.
  - Bricks are always laid underneath, so worn plaster reveals the masonry with no extra
    geometry. A highlight mode tints plaster that the eraser would remove.

[SKETCH]
```
plaster_pixel(p_ws, wall_uv, edge_dist, erosion, peel, wall):     # wall_uv: (along, height)
    if edge_dist < EDGE_MARGIN: cut()
    n = fbm_value_noise(wall_uv + seed_offset(wall), OCTAVES)
    if wall.is_loop: n = blend_across_seam(n, wall_uv, wall.length)
    wear = peel * PEEL_WEIGHT + n + erosion * falloff(edge_dist)
    if wear * threshold_scale(peel) > rising_with_height(wall_uv.height): cut()
    shade_as_plaster(p_ws, wall.plaster_colour)
```
- **Stone foundation surface.** A separate GPU part, with faces appended per wall and a
  transition height to the wall above.
- **Fences.** The curve is split where it bends sharply, resampled, and filled with randomly
  chosen pieces. A fence-pillar constructor places posts.
- **Gates** (path crossing a wooden wall `[I]`): mirrored door quads and wooden gate steps.
- **Floors.** Built from closed shapes (wooden floor borders for curved half-timber).
- **Platform stairs.** Spans flagged as stairs become stone or wooden steps (risers, stringer
  planks, corner bands, ramp collisions), with bottom risers extended down to the terrain.

---

## 13. Raised shapes and supports `[CS]`

- Overhangs are found by testing each raised shape's outline against the shapes below it
  (overlap segments, signed distance to edges).
- **Rectangles:** a bottom layer, columns, small and large brackets, cross-brick pillars.
  **Circles:** categorised, then a bottom layer, pillars or a **turret**. Wooden pillars get a
  stone base. Stone columns get physics colliders.
- The player can delete individual supports (saved as removed supports). Player-made stairs
  get "magic" floating bricks where unsupported.

---

## 14. Roofs `[CS]`

- A roof needs a **valid enclosure**. Creating one spawns the roof with a tile simulation, a
  trigger volume (for hover/edit), an appear/delete animation, tiles, spires, support beams and
  a stone floor.
- **Assembly.** Rectangles and circles are handled separately. The normalised sliders become a
  world-space **profile curve** (cross-section). Tiles are laid along it in rows using jittered
  splits, with small rotation jitter, and packed as half-floats. Circular roofs walk the
  perimeter. The ridge tip can be offset.
- **Tile layout (pass 6), rectangles.** For each of the four roof sides that is not a gable:
  build the side's slope profile from eave to ridge; split the slope length into **tile courses**
  with jittered splits (course count from slope length ÷ a tile course of roughly half a metre,
  at least two); split each course across its width into tiles, again jittered; orient each tile
  by the profile tangent plus a small random tilt. **Ridge tiles** run along the ridge with their
  own jittered spacing (more, shorter pieces). Gable sides get gable walls/planks instead. A
  stepped gable style and the flat-roof rim alter the edges.

[SKETCH]
```
tile_roof_side(side, roof, rng, emit):
    profile = slope_profile(side, roof)                  # eave -> ridge, world space
    courses = jittered_splits(max(2, len(profile) / TILE_COURSE), COURSE_JITTER, rng)
    for (c0, c1) in consecutive(courses):
        row = side.width_at(profile.at(c0))
        for (x0, x1) in consecutive(jittered_splits(row / TILE_WIDTH, TILE_JITTER, rng)):
            pitch = tangent_angle(profile, c0) + rng.centred(TILT)
            emit(tile_at(side, x0, x1, c0, c1, pitch))
tile_ridge(ridge, rng, emit):
    for (a, b) in consecutive(jittered_splits(ridge.len / RIDGE_PIECE, RIDGE_JITTER, rng)):
        emit(ridge_tile(ridge, a, b))
```
- **Tile motion on the GPU.** Every frame one compute pass runs over all roof-tile instance
  draws, reading the roof simulation state, and also refreshes velocity-only instances (motion
  vectors for TAA). Behaviour (pass 7, shader read) is in the tile simulation item below.
- **Tile instance data `[CS]`.** Each tile ("shingle") stores its base position, a simulated
  height and vertical velocity, a tilt, a packed rotation and scale, its position along the
  slope, a per-tile **clipping plane** (to cut tiles at gables and intersecting shapes), a seed,
  and flags for circular roofs and for the main roof body vs dormers.
- **Appear animation `[CS]`.** In the vertex shader each tile scales in as the roof's appear
  timer advances, staggered by its position on the slope, so new roofs fill in as a wave.
- **Parts.** Support beams, wooden planks and gable planks, spires, stone floor and roof
  underside, dormer tiles (cottage and gothic dormers), and merlons between adjacent flat
  roofs.
- **Edits.** Height, ridge length, ridge direction, type (gable/flat) and flat-rim style. Each
  edit sends gable wall-height and roof rebuilds. A roof made invalid by a wall edit is deleted,
  with history.
- **Tile simulation (pass 7, shader read) `[CS]`.** Each roof keeps a small state; every frame
  a system records how much the roof's base height changed since the last frame, and a CPU
  system plays tile sounds from the same state. On the GPU **every tile is a falling particle
  resting on the roof**:
  - each tile has its own height offset and vertical velocity; gravity pulls it down onto the
    roof's current base, and it cannot sink below it;
  - when the wall is **raised**, the roof base pushes up through resting tiles, which inherit an
    upward velocity proportional to the drag speed (capped), are **thrown up and fall back**;
  - when the wall is **lowered slowly**, tiles at the roof base stay glued to it; a fast drop
    lets them fall freely;
  - tiles **lower on the slope fall with full gravity, tiles near the ridge fall more gently**,
    and the topmost tiles are locked to the roof;
  - besides falling, each tile **eases back** onto the roof at its own rate: a per-tile hash
    makes some tiles snap back almost instantly and others lag, giving a staggered cascade;
  - while rising, a tile **tilts** by an amount that grows with its distance above the roof
    (tiles flap open), and settles flat again on landing.

[SKETCH]
```
per frame, per roof (CPU):
    sim.base_delta = roof.base_now - sim.base_prev; sim.base_prev = roof.base_now
per frame, per tile (GPU):
    v = tile.velocity - GRAVITY * gravity_scale(tile.slope_pos) * dt
    if lowering_slowly(sim.base_delta) and tile.resting: tile.height = roof.base
    h = tile.height + v * dt
    if h <= roof.base:                                   # hit the roof (or pushed by it)
        v = min(LAUNCH_CAP, max(push_speed(sim.base_delta, dt), v)); h = roof.base
    if near_ridge(tile): h = roof.base
    else: h = ease_towards(h, roof.base, settle_rate(tile.slope_pos, hash(tile.seed)), dt)
    tile.tilt = (v > 0) ? flap_angle(h - roof.base) : 0
    tile.height, tile.velocity = h, v
```

---

## 15. Decorators `[CS]`

### 15.1 Types and surfaces
- Windows (cottage, gothic), half-dormers, dormers, corner windows, balcony doors, trap doors,
  arrow slits, chimneys (wall, roof, vent pipe), lanterns (wall, terrain, flat roof), flags
  (wall, corner, roof, flat roof, terrain) with flag connections and clothes lines, clutter,
  and stone/wooden stairs.
- Each type declares which surfaces it accepts (wall, flat roof, stair top, terrain).
  Impossible combinations are rejected (e.g. no windows on terrain, no arrow slits off walls).

### 15.2 Subtype (which visual is built) — corrected from pass 3
The subtype is a **categorical lookup on placement context**, not on free space:
decorator type × attachment surface × corner attachment × whether the wall's roof is flat ×
a half-dormer test (a window high on a wall under a gable becomes a half-dormer). Size is a
separate saved **rank** (§15.3).

[SKETCH]
```
subtype(deco, walls, roofs):
    surface = deco.attachment.surface()
    match deco.kind:
        Window:   if surface == Roof: return dormer(style, roof_is_flat)
                  if deco.corner: return corner_window(style)
                  if deco.attached_to_other_wall: return balcony_or_door(style)
                  return half_dormer(style) if is_high_under_gable(deco) else wall_window(style)
        Chimney:  return {Wall: wall_chimney, Roof: roof_chimney}[surface]
        Lantern:  return lantern_for(surface)
        Flag:     return flag_for(surface, deco.corner)
        ArrowSlit: return arrow_slit_or_half_dormer(deco)
        other:    return generic(kind)
```

### 15.3 Rank: sizes grow by merging (pass 6)
- Only **cottage windows, gothic windows and arrow slits** have several ranks (up to three);
  every other type has one. New decorators start at the lowest rank; old saves are migrated.
- Rank grows when the player places (or moves) a decorator **onto one of the same type**: the
  system proposes a **merge** instead of a second decorator. The merged rank is the sum of both
  ranks and must not exceed the type's maximum.
- The merged visual is looked up in the decorator mesh library by (subtype, rank); its size
  comes from that mesh's bounds. Windows merge **horizontally** and arrow slits **vertically**;
  the merged decorator is re-centred between the two, a gothic merge may shift vertically to
  keep the arch aligned, and corner attachment is dropped.
- The proposal is rejected if the merged footprint collides with other decorators or leaves the
  wall; among valid proposals the nearest to the cursor wins. Roof decorators (dormers) have the
  same mechanism on the roof surface.

[SKETCH]
```
propose_merge(new, existing, walls, mesh_lib):
    if new.kind != existing.kind: return None
    rank = new.rank + existing.rank
    if rank > max_rank(new.kind): return None
    size = mesh_lib.bounds(subtype(existing), rank)
    axis = Vertical if new.kind == ArrowSlit else Horizontal
    centre = midpoint_along(axis, new.pos, existing.pos) ; keep the other coordinate
    cand = Decorator { rank, pos: centre, size, corner: None, ..existing }
    if collides_with_others(cand) or off_wall(cand): return None
    return (cand, distance(cursor, centre))           # caller keeps the nearest
```

### 15.4 From decorator to geometry
1. Generator systems (one per family) read decorator storage and the public walls, and write
   **blueprints**.
2. Instantiating blueprints writes **wall holes**, **window-cut records**, physics colliders,
   ray-cast entries and window auto-clutter candidates (shutters, flower beds).
3. The wall constructor then lays bricks and planks around those holes.
- Doors may add brick **door stairs**. Windows add lintels and flower beds. Gothic windows
  deform the surrounding bricks (an instance kind of their own).
- Decorators **follow their anchors** when walls move, change height or are edited. An
  **archivist** keeps decorators across erase, split and merge so undo can restore them, and
  out-of-bounds decorators are culled.

---

## 16. Joining shapes `[CS]`

- Where two shapes intersect, the intersection is found per height band, a **hole** is added in
  each wall, and **stitch bricks or stitch beams** are spawned to join them visually.
- Intra-shape corners are detected for the same purpose.
- Adjacent flat roofs get **merlons** (crenellations) along their shared edge, with audio.

---

## 17. Player-made stairs `[CS]`

- A **stair graph**: nodes with derived parameters, alignment preferences and best-neighbour
  alignment. The spline between nodes is densely sampled and each segment classified as
  supported or unsupported.
- Unsupported ranges become **sagging rope bridges**. A structural graph built from colliders
  computes distortion.
- Assembly: stone steps, ladders (with support detection), wooden supports with cross and
  curved braces, railings (stone/wooden), wall holes where stairs pass through walls, and
  foliage exclusion under planks. Updates are lazy, with dirty flags propagated through the
  graph.

---

## 18. GPU side (cross-reference RENDER_PASSES.md) `[CS]`

- Instance kinds: bricks, gothic window bricks, windows, window glass, roof tiles, roof floor,
  wooden planks, gable planks, plaster, stone foundation surface, curved half-timber, wooden
  arch frames, stairs floor, stair rope, cloth, smoke, lanterns, balcony doors, stone floor.
- Bricks: per-wall render slots, a transform buffer, draw lists, and previous/next visibility
  bitmasks (two-phase occlusion culling), with two brick LODs.
- Colours are **id buffers per part family**, so recolouring a wall writes one id.
- Building footprints are rasterised on the GPU (grounded and blurred) for grass removal and
  vegetation around buildings. A ray-tracing world gets wall/roof proxies for GI.

### 18.1 Shared GPU culling (pass 8, shaders read) `[CS]`
- Every instanced building part (planks, gable planks, curved half-timber, plaster, stone
  foundation surface, arch frames, stairs, rope, smoke, roof tiles) goes through one generic
  **cull-and-bucket** compute pass: each instance is tested with its part's bounding sphere,
  survivors are appended to a filtered list and counted in a **histogram per mesh-atlas entry**;
  prefix sums over the histogram then lay out one indirect draw per mesh, with no CPU draw calls.
- Bricks have their own path: per-chunk visible-brick masks, two-phase occlusion (last frame's
  visible set drawn first, then newly visible), and per-brick LOD selection (§18.2).

### 18.2 Bricks (pass 8) `[CS]`
- **One brick mesh, many looks.** The vertex shader gives each brick a random quarter-turn
  about the vertical axis from its seed, occasionally scales a brick up slightly so it **juts
  out** of the wall face, tapers arch stones across their width (**wedge voussoirs**), and adds a
  world-space 3D value-noise displacement so the surface is lumpy rather than boxy.
- **Bending.** The four corner offsets of the row wave are blended across the brick, so a brick
  bends with the wavy seam instead of stepping.
- **Arches carved per pixel.** The brick's arch line is interpolated across it and passed to the
  pixel shader. Ordinary bricks are discarded **below** the arch line; arch-stone bricks are
  discarded **above** it. A foundation clip height discards bricks below the stone-foundation
  line in the same way. Rows can therefore be laid straight across an opening.
- **Colour.** A palette id per wall/roof/foundation selects the base colour; each brick varies
  it by seed; some palette entries blend in a moss colour; roof-coloured bricks sample a colour
  texture by position. Eraser hover tints bricks inside the brush radius.
- **LOD.** A brick's bounding sphere is projected to pixels (with the render height clamped to a
  range); above a few tens of pixels it draws the detailed **LOD0** mesh, otherwise **LOD1**.
  Some flagged bricks always use LOD0.
- **LOD1 = box + SDF ray-march.** LOD1 draws a simple box; its pixel shader takes a few fixed
  steps along the view ray through a **3D signed-distance texture of the brick shape** (built at
  startup), reads the normal from a cubemap, and writes a corrected depth. Distant bricks keep a
  rounded silhouette at box cost.

[SKETCH]
```
brick_vertex(v, brick):
    v = rotate_quarter_turns(v, brick.seed)
    if brick.is_arch_stone: v.depth *= lerp(brick.taper_left, brick.taper_right, v.x01)
    if brick.juts(brick.seed): v *= JUT_SCALE
    v.y += bilerp(brick.wave_corners, v.x01, v.y01)          # follow the row wave
    p = brick.transform * v
    p += value_noise3(p * LUMP_FREQ) * LUMP_AMPLITUDE
    out.arch_y = arch_line(brick.arch_samples, v.x01)         # left / middle / right
brick_pixel(px, brick):
    if px.y < brick.foundation_clip_y: discard
    if brick.is_arch_stone ? px.y > px.arch_y : px.y < px.arch_y: discard
    shade(palette(brick.colour_id), seed_variation(brick.seed))
choose_lod(brick, view):
    return LOD0 if projected_pixels(brick.bounding_sphere, view) > LOD0_PIXELS or brick.force_lod0
           else LOD1
```

### 18.3 Other building parts (pass 8) `[CS]`
- **Wooden planks.** Each plank carries a window-cut list (address + list); the pixel shader
  tests the plank's surface against the listed window shapes, stored as **signed-distance
  textures in a window-cut registry built at startup**, and discards pixels inside them. Window
  and door openings in wooden walls are thus cut per pixel too. Planks also vary by gate and
  piece seeds.
- **Gable planks.** Vertices are clamped between a lower and an upper line, each interpolated
  from left to right, so plank ends follow the gable slope without CPU cutting.
- **Curved half-timber.** A straight beam mesh is bent on the GPU along a parametric arc (two
  radii, two angles, straight or curved, horizontal or vertical plane, optional end caps); it
  also honours window-cut lists.
- **Gothic window bricks.** A template ring of bricks is skinned along **three bones** (position
  + normal each), so one mesh follows any pointed-arch outline; it uses the same arch and
  foundation clipping as wall bricks.
- **Window glass.** Glass is emissive when the window light is on, with a gentle noise
  variation across the pane; frames use the palette.
- **Roof floors and undersides.** Drawn with a procedural pattern in the pixel shader (stone
  tiles or wooden boards, chosen by pattern id) and revealed radially by the roof's appear
  animation.
- **Spires.** Pop in with a springy (decaying oscillation) appear animation.
- **Flags and cloth.** Waved in the vertex shader by time and the glade's wind strength; the
  pixel shader composes border, centre, side and bottom patterns from separate UV sets.
- **Chimney smoke.** Instanced geometry with several smoke types, a thickness control and wind.
- **Building footprint mask.** A compute pass tests every texel of a glade-wide mask against all
  grounded buildings as analytic circles or oriented rectangles (slightly inflated). A second
  channel **eases towards the sharp mask over time, fast when a building is removed and slow
  when one is placed**, and a Gaussian blur produces the soft mask that grass and vegetation
  read. A stairs pass writes a similar foliage-exclusion mask under stair planks.

---

## 19. Undo and history `[CS]`

- Wall edits are grouped into **compound edits** (several walls in one action). Eraser and
  splitter record split / fully-erased / rewiring events with the original wall cached.
- Undo/redo **replays** records: moves replay as a rigid transform of the curve. Roof, decorator,
  terrain and stair domains have their own replay systems.
- Recording is deferred until the interaction finishes.

---

## 20. Recommendations for Gouache `[I]`

### 20.1 Architecture
- `gouache_buildings` (no GPU, per CLAUDE.md) owns: wall/roof/decorator data model, curve and
  `WallStrip`, heights, segmentation, arches, holes, brick/plank/tile layout → **instance
  lists**. `gouache_render` only uploads and draws instance lists. That matches Tiny Glade's
  split and keeps generation testable headless.
- Keep the **publish-then-react** shape: an editable store, an immutable snapshot per frame,
  change events, and per-feature rebuild commands with per-feature buffers.
- Use **one hole store per wall** as the only way openings are expressed.
- Split cutting between CPU and GPU like Tiny Glade: rectangular holes (windows, doors, corners)
  split bricks on the CPU, but **curved cuts happen per pixel** (arch line and foundation line
  on bricks, window-cut SDFs on planks, slope clamps on gable planks). This keeps the CPU layout
  rectangular and lets arch/window shapes change without re-laying bricks. On wgpu/Metal this is
  a fragment `discard` plus per-instance curve samples; the window-cut SDFs are a small texture
  array generated procedurally at startup (fits our 100%-procedural rule).
- One brick mesh with per-instance variation (quarter-turns, jut, taper, noise) and a
  box + SDF-march far LOD gives the hand-built look at instancing cost.

### 20.2 Determinism
- Tiny Glade seeds a fast RNG per construct. For us: seed every construct with
  `hash(wall_id, feature, index)` via `gouache_math` PCG/hash, never iterate HashMaps in
  generators, and use `libm` trig so cross-OS hashes match (`gouache_cli hash`).

### 20.3 Build order (smallest believable slice first)
1. `WallStrip` + level-top heights + jittered rows/bricks with holes → one straight stone wall.
2. Row warp + toothed ends + corners on a rectangle → "hand-built" read.
3. Gable roof profile from sliders + tiles + gable-end heights.
4. Windows/doors as holes + simple frames; decorator subtype lookup.
5. Segmentation + arches over terrain dips; follow-terrain mode.
6. Skirts, half-timber, plaster, wooden boards; then supports, stitches, stairs.

### 20.4 Tunables to expose (rough ranges only)
Brick height (about half a metre), row jitter, minimum row gap, wave amplitude (centimetres),
segmentation neighbourhood (a couple of metres), arch target spacing (several metres), skirt
storey (a few metres), tile jitter. Calibrate by the Reference-Match Loop, not by copying.

---

## 21. Confidence and open questions

**Solid** (decompiled or signature-confirmed): data model; publish/react architecture and
dependency order; height modes; segmentation; jittered splits; row/brick layout steps; row
warp; toothed ends; arch profile family; skirt banding; decorator subtype logic; roof tile
simulation driver.

**Resolved in pass 6:** decorator rank (merging, §15.3); roof tile course layout (§14);
when a span gets an arch, gates and sewers, arch walker (§8); plaster patches per side (§12);
half-timber under-window braces (§12); frame order as far as statically recoverable (§5.2).

**Resolved in pass 7 (shaders, ADR-012):** roof-tile motion (falling-tile simulation and
appear wave, §14) and plaster wear (CPU grid + per-pixel cut-outs, §12).

**Remaining limits:**
- Exact per-frame ordering beyond the dependency chain (inlined registration).
- The full half-timber beam pattern catalogue (beyond corners, outline and under-window
  braces) is long; observation will calibrate it faster than further decompilation.
