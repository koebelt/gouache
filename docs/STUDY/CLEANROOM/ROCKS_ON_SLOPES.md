# Guide: automatic rocks on steep terrain (Tiny Glade-style)

Clean-room Analyst guide (pass 12). Written for the Gouache Implementer: how the feature works and
how to build an equivalent in Gouache. Design only; no code, constants or shader text from the game.
Tags: `[CS]` confirmed static, `[I]` inferred, `[SKETCH]` Analyst-written pseudocode (ADR-011).

**Evidence.** REA/symbol inventory for rock systems; key names and counts only of the shipped rock
mesh data file (no values); geometry statistics computed from it (rounded); shaders for the
terrain stroke rasteriser, the slope derivative pass, the rock displacement compute pass and the
rock material, read under ADR-012. Raw material only in `~/gouache_re_workspace/`.

---

## 1. What the player sees

Raise a steep hill and, without any rock tool, its flanks break into **stacked stone slabs** that
follow the slope; gentle hills stay grassy. Paths cut through rocks, shores get rocky banks, and
the rocks reshape live while terrain is dragged.

## 2. How it works, in one paragraph `[CS]`

A **flat, pre-fractured layer of rock cells** covers the whole glade (a watertight tiling of a few
hundred polygonal cells, each with an inner top area and an outer border ring). Every terrain
change, a GPU compute pass **drapes this layer onto the heightmap**: triangles where no rock is
wanted are deleted; the rest are lifted to the terrain surface and **extruded along the terrain
normal** by an amount driven by a **rock mask** and a per-cell random value, while each cell's
border ring is pulled inward and down. The result reads as separate slabs with cracks between
them. The rock mask comes from the **terrain slope** and from the **steepness setting of terrain
strokes**, minus paths, plus water shores.

---

## 3. The rock mask (four channels, one texture over the glade) `[CS]`

| Channel | Meaning | Written by |
|---|---|---|
| Slope | soft threshold on the real height gradient: any steep ground | slope derivative pass after terrain rasterisation |
| Cliff | flank band of terrain strokes with a **high steepness setting**, broken by fBm noise, faded near the noisy edge | terrain stroke rasteriser |
| Steep boost | a second steepness-gated term used as "force rock here" | terrain stroke rasteriser |
| Edge distance | normalised distance of the owning stroke's edge | terrain stroke rasteriser |

- Gameplay reads the mask back on the CPU (trees, gardens, clutter avoid rocks); the grass removal
  mask and garden mask exclude it; pebbles avoid it; the terrain surface shader uses it to switch
  the ground material under rocks (see `NATURE_SYSTEMS.md` §3, §12).

[SKETCH]
```
rock_mask(texel):
    slope   = soft_step(|gradient(height, texel)|, SLOPE_START, SLOPE_FULL)
    s       = owning_stroke(texel)
    cliff   = s ? band_on_flank(s, texel) * steepness_gate(s.steepness)
                  * fbm(texel) * (1 - edge_noise_fade(s, texel)) : 0
    boost   = s ? steepness_gate(s.steepness) * flank_weight(s, texel) : 0
    return (slope, cliff, boost, s ? s.edge_distance(texel) : 0)
```

---

## 4. The rock cell layer (precomputed, flat) `[CS geometry stats, rounded]`

- One mesh for the whole glade in normalised coordinates (−1…1 in X and Z, **height zero
  everywhere**): about **50k triangles / 150k vertices** (unindexed), **about 600 cells**, each a
  few metres across (about one-twentieth of the glade) with on the order of 75 triangles.
- Per **vertex**: rest position, **cell id**, a **border-ring flag**, a **unit horizontal direction
  to the cell centroid**, and a **corner flag** (cell polygon corners; ~a fifth of vertices).
- Per **triangle**: its **three neighbours** (fully watertight, no open edges) and a **top flag**
  (roughly half are top-area triangles, the rest form the border ring).
- At rest the border ring is not vertical: it is an inset band on the same plane; the vertical
  "sides" appear only after displacement.

## 5. Draping and extrusion (GPU, one thread per triangle) `[CS]`

1. **Cull.** Sample the rock mask at the three vertices; keep the triangle if any vertex has
   enough (slope + cliff) rock, a strong shore term, or the boost channel; otherwise set its
   vertices to NaN so the rasteriser drops it.
2. **Per-cell randomness.** Hash the cell id to a value in [0, 1]; use it to nudge each vertex a
   little along its centroid direction (cells shrink or swell → **visible cracks** between cells)
   and to vary the extrusion amount per cell (some slabs stand proud, others are flush).
3. **Place on terrain.** Move the vertex to the terrain height at its XZ (outside the glade it
   stays flat).
4. **Vertical bias.** Raise or sink by the rock amount (more rock → higher); **paths push rock down
   hard** (paths always win); a band around the water's edge lowers rock slightly (rocky banks sit
   at the waterline).
5. **Extrude along the terrain normal.** Interior (top) vertices move **out along the normal** by
   the per-cell random amount × rock strength; border-ring vertices move **in/down**. This turns
   each cell into a slab whose face follows the hill — the stacked-strata look on steep flanks.
6. **Surface detail.** Non-corner vertices get a little noise (lumps, chipped edges) based on
   position and slope; corners stay sharp so cell outlines remain readable.
7. **Normals.** Recompute each triangle's face normal from the displaced positions.

[SKETCH]
```
drape_rocks(tri, mask, height, path, water):                  # one invocation per triangle
    if not any(rock_wanted(mask, v.rest_xz) for v in tri.verts): kill(tri); return
    for v in tri.verts:
        r      = hash01(v.cell_id)
        xz     = v.rest_xz + v.dir_to_centroid * lerp(CRACK_MIN, CRACK_MAX, r)
        p      = (xz, height.at(xz))
        rock   = mask.amount(xz) - PATH_WINS * path.at(xz)
        p.y   += lerp(SINK, RISE, saturate(rock)) - shore_dip(water.at(xz))
        n      = terrain_normal(height, xz)
        out    = v.on_border_ring ? -RING_PULL : lerp(0, SLAB_MAX, r)
        p     += n * out * saturate(rock) - n * PATH_WINS * path.at(xz)
        if not v.is_corner: p += n * small_noise(xz, slope(height, xz))
        v.position = p
    tri.normal = face_normal(tri)
```

## 6. Shading `[CS]`

- **Triplanar** sampling of one rock texture (three planar projections blended by the normal),
  offset per cell so neighbouring slabs do not repeat.
- **Edge accents from topology**: the pixel's barycentrics find the nearest triangle edge; the
  neighbour across that edge and both triangles' top flags tell whether the edge is a slab rim
  (top meets side) — rims get a highlight/darkening so slab outlines read at a distance.
- Normal blended between the faceted face normal and a smoothed one near rims.
- **Winter**: upward-facing rock gets a snow tint near its top.
- Rock writes into the normal G-buffer and is lit by the solid lighting model (GI, shadows).

## 7. When it runs `[CS / I]`

- A render-loop compute pass over all rock triangles (cheap: tens of thousands of threads); it
  re-runs after terrain/path/water changes `[I: possibly every frame — cost is negligible]`.
- The rock mask is copied to a CPU-readable buffer in small batches after terrain changes.

---

## 8. Building it in Gouache

### 8.1 Where it lives
| Piece | Crate | Notes |
|---|---|---|
| Cell tiling generator | `gouache_procgen` | Procedural (our 100%-procedural rule); deterministic PCG seed |
| Rock mask (CPU reference) | `gouache_procgen` | same rules as GPU, for tests and CPU queries |
| Rock mask + drape compute | `gouache_render` (WGSL) | runs after terrain rasterisation |
| Rock material | `assets/shaders/` | triplanar procedural rock, rim accents |
| Placement queries | `gouache_world` | "is rock at XZ" for trees, paths, props |

### 8.2 Generate the cell layer (instead of shipping a data file)
- Per terrain tile (≈ one glade), scatter jittered points (blue-noise / Poisson) at the target cell
  size (a few metres), build a **Voronoi diagram**, clip to the tile, and for each cell:
  - triangulate the cell polygon (fan from centroid is enough);
  - add an **inset ring** (offset the polygon toward the centroid by a fraction of its size) and
    triangulate the band between outer polygon and inset;
  - store per vertex: rest XZ, cell id, ring flag, unit direction to centroid, corner flag;
    per triangle: top flag and neighbour indices (build an edge map).
- Keep it unindexed or indexed — Metal has no issue either way; size per tile ≈ tens of thousands
  of triangles. Seed with `hash(tile_id, "rocks")`.

[SKETCH]
```
build_rock_layer(tile, rng):
    sites = poisson_disk(tile.rect, CELL_SIZE, rng)
    for cell in voronoi(sites).clipped(tile.rect):
        c = cell.centroid; inset = cell.polygon.offset_towards(c, RING_FRACTION)
        emit_fan(c, inset, top=true)                       # inner top area
        emit_band(cell.polygon, inset, top=false)          # border ring
        for v in cell.vertices: v.dir_to_centroid = normalize((c - v.xz)); v.cell_id = cell.id
        mark_corners(cell.polygon)
    link_neighbours_by_shared_edges()
```

### 8.3 Rock mask
- Add a **steepness** parameter to terrain strokes if not present; in the stroke rasteriser write
  the cliff and boost channels; add a slope pass after rasterisation. Store as one RGBA16F texture
  per tile at the terrain resolution (~8 texels/m, same as the mask stack).

### 8.4 Drape pass (WGSL compute)
- One invocation per triangle, workgroup of 64; read heightmap, rock mask, path and water masks;
  write positions + normals into a storage buffer drawn with a non-indexed draw. Culled triangles
  written as degenerate (all vertices equal) rather than NaN — safer across drivers on wgpu.
- Run when the tile's terrain/path/water version changes; cost is small enough for every frame
  during drags.

### 8.5 Material
- Procedural rock albedo/normal (multi-octave noise + layered strata along the slab normal),
  triplanar, per-cell hue/brightness jitter from the palette (`MATERIALS.md` §6), rim accents from
  barycentrics + neighbour top flags; snow/dust blend on upward faces per theme.

### 8.6 Interactions to wire
- Grass removal mask, garden mask, plant spawners, pebbles and tree placement **exclude rock**.
- Paths always win over rock; water shore band produces rocky banks.
- CPU read-back of the rock mask for placement rules and the editor's hover info.

### 8.7 Tunables (named, rough ranges only)
Cell size (a few metres); ring fraction (a small share of the cell); crack jitter (centimetres);
slab extrusion range (a fraction of a metre to about a metre); slope thresholds (moderate to
steep); path suppression strength (dominant); shore band width (a metre or two). Calibrate with
the Reference-Match Loop against steep-hill references.

### 8.8 Tests / acceptance
- Unit (no GPU): Voronoi layer is watertight (every triangle has three neighbours), deterministic
  by seed, cell sizes within range; CPU rock mask is zero on flat ground and rises with slope;
  paths zero it.
- Render: golden shots of a steep test hill (rocks on flanks, none on top/flat), a path crossing
  it (cut), a pond (rocky bank); side-by-side vs references in `docs/LOOKDEV.md`.

---

## 9. Confidence and open points

**Solid (CS):** data layout of the cell layer, culling rule, per-cell randomness, draping on the
heightmap, extrusion along the terrain normal with ring pull-in, path dominance, shore dip, face
normal rebuild, triplanar + rim-accent shading, mask channel sources.

**Inferred / open:** exact scheduling (per change vs per frame); exact weights and thresholds
(deliberately not recorded); how the original cell layer was authored (we generate ours).
