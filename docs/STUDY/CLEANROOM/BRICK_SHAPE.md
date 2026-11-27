# Guide: the shape of wall bricks (Tiny Glade-style)

Clean-room Analyst guide (pass 13). Written for the Gouache Implementer: how a single brick gets its
hand-cut look, how each brick instance is sized and oriented, how the GPU deforms and clips it, and
how distant bricks keep their silhouette. Design only. Companion to `BUILDING_SYSTEM.md` §10 (row and
brick layout) and §18.2 (brick GPU path). Tags: `[CS]`, `[I]`, `[SKETCH]` (ADR-011).

**Evidence.** Symbols and call order for wall startup, brick emission and transform encoding; REA +
Ghidra decompilation of the brick emitter, the transform encoder and the wall startup (read by the
Analyst only); attribute names, counts and rounded shape statistics of the shipped brick mesh (no
vertex values); brick vertex/pixel shaders and the far-LOD shaders read under ADR-012. Raw material
only in `~/gouache_re_workspace/`.

---

## 1. The idea in one paragraph `[CS]`

Every stone brick in every wall is **the same small mesh**: a unit cube whose edges are cut by an
**irregular chamfer**, flat-shaded so each facet catches light. Each instance stretches it to its
brick's length, row height and depth, gives it one of a few **orientations** (so the irregular
chamfer differs from brick to brick), occasionally makes it **jut out** a little, tapers it into a
**wedge** if it is an arch stone, **bends** it with the row wave, and lets a low-frequency world
noise **bulge** the wall face. Arch and foundation lines are cut per pixel. Far away, the same
shape is rendered from a tiny **distance field** of the brick inside a box proxy.

---

## 2. The base brick mesh `[CS: rounded statistics]`

- A unit cube centred on the origin (half-size one half on each axis), around **300 triangles /
  600 vertices** (flat-shaded: about 150 distinct positions, normals split per facet).
- Attributes: position, normal, and a per-vertex **bevel flag**. Roughly a third of vertices lie
  on the six flat faces (axis-aligned normals); about two thirds form the **chamfer band**.
- The chamfer is **deliberately irregular**: the mesh is not symmetric under mirroring or
  quarter-turns (only a small fraction of vertices map onto others), and each axis has dozens of
  distinct coordinate levels. The chamfer width varies along edges, up to roughly a third of the
  half-size — like a hand-dressed stone with chipped arrises.
- The bevel flag is passed to shading (the chamfer facets are lit/coloured slightly differently,
  giving the bright rim / dark joint read).

## 3. Per-brick instance data `[CS]`

- **Transform**: an affine whose X axis is the wall **tangent** (scaled by the brick's length plus
  a small overlap so neighbours never show gaps), Y the vertical (scaled by the row height) and Z
  the wall **normal** (scaled by the wall's depth). Rotation/scale are packed as **half floats**,
  the translation kept at **full precision**; two such transforms are stored per brick.
- **Row wave**: four vertical offsets at the brick's corners (see §5).
- **Arch data**: the arch line height at the brick's left, middle and right, plus wall-space
  coordinates; and two depth multipliers for **wedge** taper on arch stones.
- **Seed** (orientation, jut chance, colour variation), **source id** (wall slot / fixed colour),
  **flags** (arch stone, inverse clip, forced LOD0, …).

## 4. Where bricks go and how big they are (CPU) `[CS]`

(Row heights, jittered splits, wave and toothed ends are in `BUILDING_SYSTEM.md` §10.)
- **Placement on curves.** A brick spans a wall-space interval [u0, u1]. Its centre is found by
  walking half the brick's length along the curve; its axis is the **chord** between the two end
  points. Each brick is straight; curved walls curve brick by brick.
- **Minimum size.** Very short bricks are dropped. On plain walls (not skirts/foundations) a brick
  narrower than a threshold is skipped, and a brick that would be **taller than it is wide** is
  trimmed and re-centred vertically — no thin vertical slivers.
- **Splitting around openings.** After cutting a brick against wall holes, tall leftovers are
  sometimes **split horizontally** into two stacked bricks; the chance is higher near the hole,
  keeping brick proportions consistent around windows and doors.
- **Gable overhang.** Bricks whose top would poke above an overhanging gable line are culled.

[SKETCH]
```
emit_brick(row, u0, u1, wall, rng):
    len = wall.length_between(u0, u1)
    if len < MIN_BRICK_LEN: return
    h = row.height
    if len < h and not wall.is_skirt: h = len; centre_y = recentre(row, h)   # no slivers
    a, b = wall.point_at(u0, row.y), wall.point_at(u1, row.y)
    centre = wall.point_at(u_at_half_length(u0, u1), centre_y)
    x_axis = normalize(b - a) * (len + OVERLAP)
    z_axis = wall.normal_at(centre) * wall.depth
    y_axis = up * h
    push(BrickInstance{ basis: (x_axis, y_axis, z_axis), origin: centre,
                        wave: row.wave_corners(u0, u1), arch: wall.arch_samples(u0, u1),
                        seed: hash(wall.id, row.index, u0), source: wall.slot })
```

## 5. GPU deformation (vertex shader) `[CS]`

In order:
1. **Orientation variant**: two seed bits choose a quarter-turn about the vertical axis (and a
   mirror), so the irregular chamfer is different on neighbouring bricks.
2. **Wedge**: arch stones scale their depth/width across X between two values → voussoir wedges.
3. **Jut**: a seeded minority of bricks get a slight uniform enlargement so they stand proud of
   the face; one flag gives a softer variant.
4. **Instance transform** (stretch to brick size, place on the wall).
5. **Wall bulge**: a low-frequency 3D value noise in **world space** (period of a few metres) moves
   vertices **horizontally only**, by a few centimetres — the face of a long wall breathes in and
   out coherently across many bricks.
6. **Row wave bend**: the four corner offsets are bilinearly blended across the brick, so its top
   and bottom follow the wavy seam.
7. Outputs for the pixel shader: arch line at this X (from left/middle/right), wall UV for colour,
   foundation clip height, bevel flag, seed, colour id.

[SKETCH]
```
brick_vs(v, inst):
    p = quarter_turn(v.pos, inst.seed)                       # orientation variant
    if inst.is_arch_stone: p.z *= lerp(inst.taper_l, inst.taper_r, p.x + HALF)
    if juts(inst.seed): p *= JUT_SCALE
    w = inst.transform * p                                   # world position
    w.xz += value_noise3(w * BULGE_FREQ).xy * BULGE_AMP      # coherent wall bulge
    w.y += bilerp(inst.wave_corners, p.x + HALF, p.y + HALF) # follow the row wave
    out.arch_y = lerp3(inst.arch_l, inst.arch_m, inst.arch_r, p.x + HALF)
    out.bevel = v.is_bevel
```

## 6. Pixel stage `[CS]`

- Discard below the **stone-foundation clip** height.
- **Arch carving**: ordinary bricks are discarded below the arch line, arch stones above it (see
  `BUILDING_SYSTEM.md` §18.2) — rows stay continuous across openings.
- Colour from the wall's palette layer sampled in wall space, per-brick seed variation (bricks,
  moss, base wall), dust/snow on upward faces near the ground (`MATERIALS.md` §4); the bevel flag
  lets chamfer facets read as worn edges.

## 7. Far bricks: box + distance field `[CS]`

- At startup the brick mesh is converted into a **small 3D signed-distance grid** (on the order of
  sixteen voxels per side) and a **normal cubemap** (small faces) — generated in code, not shipped.
- A brick whose projected bounding sphere is below a pixel threshold is drawn as a **half-cube
  proxy**. Its pixel shader marches a **fixed handful of steps** through the distance grid along
  the view ray in brick space, reads the normal from the cubemap, converts the march distance back
  to world units (a per-vertex "squish" factor accounts for non-uniform scale) and writes a
  corrected depth (conservative depth: only nearer). Silhouettes stay rounded and chipped at a
  fraction of the triangle cost.
- LOD choice per brick in the GPU culling pass; flagged bricks always use the mesh.

---

## 8. Building it in Gouache

### 8.1 Generate the brick mesh procedurally (no imported assets)
- Start from a unit box; for each of the 12 edges and 8 corners, cut a chamfer whose width varies
  along the edge with seeded noise (a few control widths per edge, interpolated), and randomly
  chip a couple of corners deeper. Keep faces flat; split normals per facet; flag chamfer vertices.
- Make it **asymmetric** on purpose (different widths per edge), so quarter-turn/mirror variants
  look distinct. Target a few hundred triangles. Optionally generate 2-4 meshes and choose by seed
  for more variety (Tiny Glade uses one mesh + orientation variants).
- Lives in `gouache_buildings` (no GPU), deterministic from a fixed seed; unit-tested for
  watertightness, bounds within the unit cube, and asymmetry.

[SKETCH]
```
build_brick_mesh(rng):
    widths = for each edge: [rand_range(CHAMFER_MIN, CHAMFER_MAX) for _ in CONTROL_POINTS]
    corners = for each corner: rand_range(CORNER_MIN, CORNER_MAX) * (chip if rng.chance(CHIP) else 1)
    mesh = box_with_variable_chamfers(widths, corners)      # flat facets, unit cube bounds
    mesh.flag_bevel(where = not on an axis-aligned face)
    return mesh.split_normals_per_facet()
```

### 8.2 Instance layout
- A `BrickInstance` storage-buffer record: packed basis (half floats), full-precision origin, four
  wave offsets, three arch samples, two taper values, seed, source id, flags. Keep it a multiple of
  16 bytes for Metal/WGSL alignment.

### 8.3 Shaders (WGSL)
- Vertex: steps of §5; the world-space bulge noise is the cheapest high-value effect — add it
  first. Pixel: foundation and arch clipping via `discard`, palette colour, chamfer accent.
- Far LOD: bake the brick SDF on the CPU at startup (a small `R16Float` 3D texture) plus a normal
  cubemap; draw a box proxy and march a fixed small number of steps; write `@builtin(frag_depth)`.
  Metal supports depth writes; keep the march fixed-length (no loops with data-dependent exit).

### 8.4 Hook into the existing wall pipeline
- `brick_wall` already lays rows in wall space (G7): extend its output with the per-brick fields of
  §3, the minimum-size/aspect rules and horizontal splitting near holes of §4.
- LOD selection in the brick cull pass by projected size; budget-check with `gouache_cli bench`.

### 8.5 Tunables (named, rough ranges only)
Chamfer width (a few percent to about a third of the half-size); overlap (millimetres to a
centimetre); minimum brick length (a few centimetres); jut share (a small minority) and amount (a
few percent); bulge period (a few metres) and amplitude (a few centimetres); LOD pixel threshold
(a few tens of pixels). Calibrate with the Reference-Match Loop on wall close-ups.

### 8.6 Acceptance
- Unit (no GPU): mesh watertight, inside unit bounds, asymmetric; emitter never produces slivers
  (aspect rule), never leaves gaps (overlap), deterministic by seed.
- Render: close-up and mid-distance side-by-sides of a straight wall, a curved wall and an arch vs
  references; a LOD0/LOD1 crossfade shot showing no silhouette pop; numbers in `docs/BENCH.md`.

---

## 9. Confidence and open points

**Solid (CS):** single irregular chamfered unit-cube mesh with bevel flag; per-instance basis from
tangent/vertical/normal with overlap; chord orientation on curves; minimum size and aspect rules;
horizontal split near holes; orientation variants, wedge, jut, world-space horizontal bulge, row
wave bend; per-pixel arch and foundation clipping; startup-generated brick SDF + normal cubemap
with half-cube proxy march for far bricks.

**Open:** exact chamfer authoring of the original mesh (we generate ours); exact jut share,
overlap and thresholds (deliberately not recorded); what the second packed transform is used for
(previous-frame motion vectors or an alternate frame `[I]`).
