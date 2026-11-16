# Tiny Glade: terrain, paths, water, gardens, vegetation, critters

Clean-room Analyst report, companion to `BUILDING_SYSTEM.md`. Written for the Gouache Implementer:
design descriptions only, nothing transcribed. Same tags: `[CS]` confirmed static (name, type, call
relationship, decompiled flow or shader flow), `[I]` inferred, `[SKETCH]` Analyst-written pseudocode
under ADR-011 (own names, no constants; tunables named with rough ranges at most).

---

## 0. Provenance

- Same binary as `BUILDING_SYSTEM.md` (SHA-256 prefix `4b3c8437…`), local purchased copy, read-only.
- Evidence: 116 nature-related module paths; function symbols; ECS system signatures (reads,
  writes, messages) for about 100 nature systems; call order from `otool`; about 60 shipped shader
  modules (paths, terrain editing, rocky terrain, water, gardens, grass, trees, ivy, plants, leaves),
  unpacked and disassembled under ADR-012. Raw material only in `~/gouache_re_workspace/`
  (`nature_*.txt`, `shaders/nature/`).
- No decompiled CPU pseudocode was needed beyond pass 3-8 tools; no shader text in this file.

---

## 1. Mental model `[CS]`

- **Everything natural is driven by a stack of 2D world masks** covering the buildable glade
  (a square of roughly 130 m), plus a list of terrain strokes. The player paints masks (path,
  cobblestone styles, water, garden, plant species) and draws terrain strokes; buildings add a
  footprint mask. Nothing natural is stored as geometry.
- **Vegetation is regenerated on the GPU from the masks.** Grass, bushes, flowers, reeds,
  lilypads, pebbles, garden borders and vegetation around buildings are spawned by compute
  shaders that read all masks and write instance buffers for indirect draws. Editing a mask
  instantly re-grows the world around it.
- **Masks exclude each other by rule**, not by bookkeeping: paths remove grass and garden,
  water removes grass and paths' dirt, buildings remove everything under them, rock removes
  gardens, etc. (§12 table).
- **The CPU keeps only what gameplay needs**: stroke lists, CPU copies of painted rasters,
  occasional read-backs of terrain height, rock mask, water mask and bush positions (for
  critters, tree placement, auto-clutter, sounds).

```
player brushes ──► CPU world rasters (path, cobble×3, water, garden, plant species) ──upload──┐
terrain strokes ──► GPU stroke rasteriser ──► heightmap + stroke ids + rock mask + slope ────┤
buildings ───────► footprint mask (sharp, eased, blurred) ───────────────────────────────────┤
                                                                                             ▼
         mask post-processing (blur, contract on slopes, margins, exclusions, grass removal)
                                                                                             ▼
   GPU spawners: grass clumps, bushes, flowers, reeds, lilypads, pebbles, garden borders,
                 stepping stones, vegetation around buildings  ──► instance buffers ──► draws
   CPU readbacks: heights, rock, water, bush positions ──► critters, trees, clutter, audio
```

---

## 2. Shared infrastructure `[CS]`

- **World rasters.** A generic CPU raster type with operations, one per painted layer: path,
  three cobblestone styles, water, garden, plant species ("plant sample" and "plant exemplar"
  rasters). Each has a staging buffer and is uploaded to a GPU texture by a small upload pass
  when dirty. Painting goes through one shared brush routine (`draw raster` with a circle brush),
  bounded by the glade border.
- **Brush strokes as history.** Raster edits are recorded as stroke records (brush points in
  XZ, radius/size, blend mode, additive or erase flag, layer type) with before/after hashes;
  undo replays them (path, garden, plant paint and terrain each have replay systems).
- **Glade border.** A shape that clips brushes and placements; it can also search for a scaled
  copy of a shape that fits inside the glade.
- **Change notifications.** Terrain edits schedule a delayed "terrain changed" message and a GPU
  read-back of heights; dirty tiles are published to subscribers (auto-clutter, bird nests,
  stairs) through the small publish/subscribe utility used by the building system.
- **Read-backs.** Compute passes copy terrain height, rock mask, water mask, stroke index under
  the cursor, and bush positions into CPU-visible buffers in small batches.

---

## 3. Terrain

### 3.1 Data model `[CS from serde names and types]`
- Terrain = an ordered list of **strokes**. A stroke stores its points (XZ), per-point height,
  falloff, an additive or subtractive flag, brush size, blend mode, steepness and a lock flag.
  Strokes can be created, edited (move, change height/falloff), deleted, and morphed while
  drawing (the last point is inserted or morphed as the cursor moves).
- Editing modes: draw a new stroke, edit an existing one (hover picks the stroke under the
  cursor from a per-texel stroke-index image), focus mode, and an animated delete.

### 3.2 Stroke rasteriser (GPU) `[CS]`
- A compute pass rebuilds the heightmap from **all strokes** each time they change. Work is
  tiled: each tile first finds its minimum distance to every stroke and skips strokes that
  cannot affect it.
- For each texel and stroke: distance to the stroke polyline minus the stroke width; the
  **steepness** maps to a slope angle, so a stroke raises a **slope-limited mound** (a plateau
  with sides of that slope) rather than a bump of fixed shape. Noise is added to the distance
  field near the edge so contours are organic. The strongest stroke wins per texel, and its
  index is written for hover/editing.
- Outputs: a 16-bit height image, a stroke-index image, a **signed-distance-gradient** image
  (used later to orient things along slopes), and a **rock channel** that rises where the local
  slope is steep (cliffs).
- **Water carving.** Where the water mask is set, the ground is lowered into a shallow basin
  (deeper towards the water's interior), blended smoothly at the shore.
- **Glade edge.** Near the border the height blends into a fixed **background heightmap** (the
  surrounding landscape), so the glade always sits in a natural setting.
- Caching: a stroke cache image holds per-stroke data; a "hill highlight" mask is derived from
  the stroke-index image for the hovered stroke.

[SKETCH]
```
rasterize_terrain(strokes, water_mask, background):
    for tile in tiles: active = [s for s in strokes if min_distance(tile, s) < influence(s)]
    for texel in tile:
        h, owner = base_height(texel), NONE
        for s in active:
            d = distance_to_polyline(texel, s.points) - s.width + edge_noise(texel, s)
            slope = steepness_to_slope(s.steepness)
            hs = s.height_at(texel) - max(d, 0) * slope            # plateau then slope
            if s.additive and hs > h: h, owner = hs, s.id
            if not s.additive: h = min(h, carve_profile(d, s))
        h = carve_water_basin(h, water_mask[texel])
        h = blend_to_background(h, background[texel], distance_to_border(texel))
        write(height=h, stroke_id=owner, rock=steepness_of(h, neighbours), slope_dir=gradient)
```

### 3.3 Rocks and terrain look `[CS]`
- **Rocky terrain** is a precomputed rock mesh (shipped as data) whose vertices are **displaced
  on the GPU** to sit on the current heightmap where the rock channel is set, and pushed away
  where paths or water are; it is drawn with its own shader (cell id, barycentrics for edges).
- The **terrain surface** ("floor") shader blends grass, two dirt textures, mud and the three
  cobblestone texture sets (height, normal, roughness) from the path visual mask, the dirt mask,
  the garden mask, the building mask and the rock mask, per glade theme.
- **Distant terrain** outside the glade is a separate mesh with its own albedo map, a margin
  version of the path visual, and the same stone-floor textures.

---

## 4. Paths `[CS]`

- **Layers.** One path raster (dirt path) and three **cobblestone rasters** (three styles), all
  painted with the shared brush; history and replay like other rasters. Drawing a path deletes
  trees under the brush.
- **Mask pipeline (GPU):**
  1. The path mask is blurred.
  2. **Directional contraction on slopes:** where the terrain has a slope gradient, the path
     mask is filtered *along the downhill direction* over a distance that grows with steepness,
     so paths narrow and soften on hillsides; on flat ground the mask is just thresholded.
  3. A **path visual** image is composed from the blurred path and cobblestone masks, minus
     water, plus a separate **dirt mask** (worn edges); cobblestones can be removed under water.
  4. A **margin** copy extends the visual beyond the glade for distant terrain.
  5. A combined **path exclusion** mask (path + cobblestones) feeds vegetation removal.
- **Pebbles.** A compute pass scatters pebbles on a jittered grid where the path visual says
  "dirt edge", avoiding rock and water, scaled randomly, written as indirect draws.
- **Stepping stones.** Where a path crosses water, stone instances ("water stones") are shown
  wherever the water is deep enough, so a path through a pond becomes a ford.
- **Interaction with walls.** Walls sample the path raster along their base: crossings become
  arches, gates or sewer openings (see `BUILDING_SYSTEM.md` §7-8).

[SKETCH]
```
path_masks(path, cobble[3], water, slope_dir, slope_mag):
    p = blur(path)
    p = where(slope_mag > 0,
              filter_along(p, -slope_dir, length = CONTRACT_PER_SLOPE * slope_mag),
              threshold(p))
    visual = compose(p, blur(cobble[0..2]), minus = water)        # dirt + cobble weights
    dirt_edge = edge_band(visual)
    exclusion = max(path, cobble[0..2])
    return visual, dirt_edge, exclusion
```

---

## 5. Water `[CS]`

- **Painting.** The water raster is painted add/subtract with the cursor; drawing water emits a
  "water drawn" event (ducks spawn on new water). The mask's channels include the painted
  value and a blurred/depth-like value used for shore bands.
- **Terrain.** Water carves its own basin in the heightmap (§3.2).
- **Surface.** A water-plane shader with refraction, ray-traced reflections/refraction
  dispatched indirectly, fog and volumetrics; winter variants have **ice** (crack lines,
  reflection march, refraction resolve) and snow on water.
- **Shore and surface life.** Spawned by compute from the water mask:
  - **reeds** in a band near the shore, away from paths and buildings;
  - **lilypads** (and lilypad flowers) in a band further out, avoiding paths and gardens, with a
    grow-in animation image;
  - **stepping stones** where paths cross (§4).
- **Life and sound.** Ducks plan trajectories on water and splash; fish swim in boids; a water
  audio grid places water sounds; falling leaves float on water waves.

---

## 6. Gardens and plant paint `[CS]`

- **Garden raster** (painted). Rock, path and water are subtracted from it on the GPU.
- **Garden borders via marching squares.** The garden mask is thresholded (excluding paths) on a
  contouring grid; each cell's marching-squares case places **border pieces (garden stones)**
  along the contour, so any painted blob gets a clean edging.
- **Garden contents.** Separate compute spawners fill the interior with **bushes** (with bush
  flowers), **flowers** and **small flowers** on jittered grids, each reading all masks
  (building, foliage exclusion, path, water, rock, terrain height). Bush positions are read back
  to the CPU (critters, auto-clutter, sheep).
- **Plant paint.** A plant-species raster: painting stamps species samples with a vector mask
  renderer; non-grass species are constrained (not every species may paint everywhere). It
  drives which grass/plant exemplar grows where (§7).
- **Vegetation around buildings.** Bushes and flowers are spawned along building footprints
  (sharp and blurred masks), gated by the plant-species mask and glade theme; a glade setting
  turns it off.

[SKETCH] The spawner pattern shared by bushes, flowers, reeds, lilypads, pebbles:
```
spawn(kind, grid, masks, rng_seed):
    for cell in grid:                                   # one thread per cell
        p = cell.centre + jitter(hash(cell, rng_seed)) * cell.size
        if not kind.accepts(masks.sample(p)): continue  # e.g. garden>T, path<T, water band...
        if not kind.allowed_by_exclusions(masks, p): continue
        inst = kind.make(p, height = masks.terrain(p), scale = rand_range(kind.scale),
                         rotation = rand_angle(), variant = kind.pick(masks, hash(cell)))
        slot = atomic_add(kind.count, 1); kind.instances[slot] = inst
    kind.indirect_draw.instance_count = kind.count
```

---

## 7. Grass `[CS]`

- **Species ("exemplars").** Per-theme grass and plant species with radius, height range,
  scale range, wind-wave scale, shadow opacity and an albedo tint; clump records and card
  points come pre-baked in the theme's foliage package. Under water a seaweed type is used.
- **Removal mask.** One image combines building footprint, foliage exclusion, garden, path, rock
  and water (with water depth) into "remove grass here" values.
- **Albedo tint.** A tint texture is baked into a world-space buffer so grass colour varies
  across the glade.
- **Object push.** Critters and objects draw circles (position, radius, strength) into a push
  texture; grass, meadow plants and leaves bend away from them.
- **Active clumps.** A pass builds the active clump list from the plant-species map and the
  exemplar parameters, discarding removed areas.
- **Near grass (LOD0).** Instanced blade meshes per clump, animated by wind (time and
  wind-wave scale), cut by the removal mask, bent by object push, with a LOD transition value.
- **Far grass (splats).** Visible clumps are culled against the frustum and the hierarchical
  depth (occlusion), sorted into bins; each clump's **card points** are splatted by compute into
  a packed depth-plus-id **visibility buffer** (atomic min), then a full-screen resolve shades
  the visible splats. Shadows use the same splatting into the sun's shadow cascades. A velocity
  reconstruction pass gives the splats motion vectors for TAA.

[SKETCH]
```
far_grass(clumps, view):
    visible = [c for c in clumps if in_frustum(c.bounds) and not occluded(c.bounds, hzb)]
    for c in visible (compute):
        for pt in c.card_points:
            if removal_mask(pt.ws) > T: continue
            q = project(view, displace_by_wind_and_push(pt))
            atomic_min(vbuffer[q.pixel], pack(depth=q.z, id=(c, pt)))
    resolve (fullscreen): shade(unpack(vbuffer[px]))           # one sample per pixel
```

---

## 8. Trees and forest `[CS]`

- **Tree tool.** Place, move and delete trees (with history); moving a tree plays a **bend**
  animation; trees snap to new terrain heights when the terrain changes. Building a shape hides
  (deletes, with history) trees in its footprint or next to walls; painting a path deletes trees
  under the brush.
- **Forest placements.** A forest system places tree prefabs procedurally, rejecting spots on
  paths, gardens, water, rock and near walls (wall spatial hash), with seeded randomness, and
  animates trees in and out (spawn/despawn prefabs). Preplaced starting trees can be converted
  into editable trees.
- **Rings.** Per-theme tree sets are arranged in rings (central, clearing edge, mid-distance,
  background terrain), with billboards far away (see `PROCEDURAL_SYSTEMS.md`).
- **Canopy rendering.** Canopies are built from leaf-card primitives (centre + normals per
  primitive). The vertex shader grows trees in from an appear point, bends them (move bend,
  wind), and orients cards; the pixel shader uses two palette canopy colours, adds **flowers on
  flowery trees** by noise per primitive, and applies a **see-through cone**: canopy pixels inside
  a cone from the camera are dithered away (blue noise) so the camera never hides behind leaves.
  Trunks share the appear and bend animation.
- **Falling leaves.** Particle emitters on trees release leaves that drift with noise, are
  pushed by objects, land, and ride the water waves.

---

## 9. Ivy `[CS]`

- **Growth.** Ivy grows on walls as a curve in wall coordinates: a direction proposer picks the
  next direction, the grower adds points while avoiding wall holes (windows, arches) and other
  walls (spatial hash), using double-sided wall normals; a pruner removes ivy that is no longer
  valid; segments report when done growing. Growth is animated (branch thickness, leaf pop-in).
- **Rendering.** Branch segments (start/end position and thickness, wall normal) and leaves
  (pivot, direction, size, seed, optional flower) are GPU instances; both respect arch openings
  and are clipped by ground and path height.

---

## 10. Auto-clutter `[CS]`

- Regions are repopulated only where dirty tiles report changes. Candidates are added around
  gates and windows (shutters, flower boxes), on windows, as **bird nests** (at candidate
  locations), as **tree set dressing near water**, as lantern/water set dressing, and from
  preplaced clutter; seasonal variants exist (a Halloween check). Each candidate is placed by
  ray-casting and terrain sampling with seeded randomness, animated in, and can be converted by
  the player into editable decorator clutter.

---

## 11. Critters `[CS]`

- **Shared steering framework.** Every critter type has goals, a velocity target and multiplier,
  smoothed velocities, a per-critter RNG, collision avoidance against walls (spatial hash),
  ray-cast world and water mask, and movement over terrain; they push grass.
- **Sheep.** Wander on land (avoid water), walk-cycle and pet animations, react with an emoji
  and sound when enclosed inside a building, get **umbrellas in rain** and **floaties in water**,
  an unstuck routine after load.
- **Ducks.** Spawn on newly drawn water, plan trajectories on the water raster, splash and make
  ripples, react to being enclosed, can be petted.
- **Fish.** Boids in water, spawned at water locations away from walls.
- **Wrens.** Boids that perch on **bird spots** on roofs and decorators (spots update when walls
  or roofs change).
- **Butterflies** (day, goal-seeking around flowers, avoid water) and **fireflies** (night, with
  a visibility query and glow).

[SKETCH]
```
critter_step(c, world, dt):
    if reached(c.goal) or c.timer_expired: c.goal = pick_goal(c.kind, world, c.rng)
    desired = steer_towards(c.goal) + avoid(walls, water_rule(c.kind), others)
    c.velocity = smooth(c.velocity, desired * c.speed_mult, dt)
    c.pos = c.kind.move(c.pos + c.velocity * dt, world)    # snap to terrain / water surface
    world.grass_push.add(c.pos, c.push_radius)
```

---

## 12. Mask interaction table `[CS: shader inputs]`

| Mask (writer) | Removes / gates | Read by |
|---|---|---|
| Building footprint (buildings) | grass, plants, garden contents, reeds | grass, spawners, terrain floor |
| Foliage exclusion (stairs, objects) | grass, plants, bushes, flowers | grass, spawners |
| Path + cobblestones (player) | grass, garden, lilypads, reeds; makes dirt/cobble look | terrain floor, pebbles, walls, trees |
| Water (player) | grass, path dirt, cobblestones; carves terrain | spawners (reeds, lilypads), critters, terrain |
| Garden (player) | grass (garden replaces it) | marching squares, bush/flower spawners |
| Rock (terrain steepness) | garden, plants, pebbles | rocky mesh, terrain floor |
| Plant species (player) | which grass/plant species grow | grass, vegetation around buildings |
| Object push (critters) | bends grass, plants, leaves | grass, meadow plants, leaves |

---

## 13. Recommendations for Gouache `[I]`

- Adopt the **mask stack** as the world model: a fixed set of world rasters (path, cobble styles,
  water, garden, species, building footprint, rock, exclusion) at a known texel density over the
  glade, plus a terrain stroke list. Save files stay tiny and every system reads the same truth.
- Keep **CPU rasters as the source of truth** (deterministic, testable headless in
  `gouache_procgen`) and upload dirty regions; do the derived masks and spawners in compute.
- Terrain as **strokes + GPU rasteriser** (slope-limited mounds, noisy edges, water basins,
  border blend) matches our editor intent and stays editable/undoable.
- **One spawner template** (grid cell → jitter → mask tests → atomic append → indirect draw)
  covers bushes, flowers, reeds, lilypads, pebbles and garden borders; seed by cell hash for
  determinism (our PCG/hash rule). Metal: keep workgroup memory small (grids of a few dozen).
- Grass: near blades + far visibility-buffer splats is the expensive part; start with near
  blades + painted terrain colour (our LOD spec already plans painted patches far away), add
  splats later.
- The **see-through canopy cone** and **object push texture** are cheap and important for feel.

---

## 14. Confidence and open questions

**Solid (CS):** module inventory, system data flow, raster layers and history, terrain stroke
rasteriser behaviour, path mask pipeline, spawner inputs and rules, grass pipeline structure,
canopy rendering features, critter framework.

**Inferred / open:**
- Exact grass LOD distances and splat density (shader constants intentionally not recorded).
- How the plant-species raster limits non-grass species (only names and calls seen).
- Forest ring generation details (lives partly in theme data files, see `PROCEDURAL_SYSTEMS.md`).
- Seasonal differences beyond ice/snow and per-theme textures.
