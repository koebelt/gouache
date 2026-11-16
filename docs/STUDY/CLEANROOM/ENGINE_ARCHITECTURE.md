# Tiny Glade: GPU-driven architecture and world budgets

Clean-room Analyst report (pass 11). Written for the Gouache Implementer; design only. Evidence:
renderer and instancing symbols (`rhapsody` render graph, `nani` instancing, sparse/shadowed
buffers), shader binding-set names, culling shaders (ADR-012), and decompiled allocation sites for
budgets (rough sizes only, ADR-011). Raw material only in `~/gouache_re_workspace/`.

---

## 1. Layers `[CS]`

```
Bevy ECS (game state, systems, messages)
   │  writes instance data / raster uploads / per-frame constants
   ▼
GpuWorld + sparse instance buffers + shadowed buffers   (persistent GPU-side scene)
   │  imported into
   ▼
Render graph (rhapsody rg): compiled each frame → batches + barriers → parallel command buffers
   │  compute: cull-and-bucket, spawners, GI, shadows, fog…   raster: indirect draws
   ▼
Vulkan (MoltenVK on macOS); bindless resource handles; precompiled SPIR-V
```

## 2. Persistent GPU scene `[CS]`

- **GpuWorld.** One sub-buffer per part kind (about twenty-seven kinds: trunks, canopy, windows,
  glass, bricks, gothic window bricks, roof tiles, roof floor, plants, flowers, bushes, planks,
  gable planks, lanterns, plaster, cloth, smoke, balcony doors, generic "uber" and emissive,
  curved half-timber, stairs, foundation surface, arch frames, rope, near grass, velocity-only).
  Each sub-buffer has a capacity that **starts at a few thousand instances and grows** on demand
  (grown capacity is applied at a frame boundary), supports create/remove instance, per-instance
  data updates and mesh swaps, and is imported into / exported from the render graph each frame.
- **Mesh atlas.** All part meshes live in one big vertex/index store with parts addressed by id;
  it can be **compacted**. Triangle meshes are built through a trimesh builder in chunks.
- **Sparse instance buffers.** For bulk procedural parts (bricks, planks, tiles…): allocation
  handles per wall/roof, a writer that clears and pushes instances, **hide/show** without freeing,
  deferred garbage ("take out waste"), and conversion of allocations into multi-instance draws.
- **Shadowed buffers.** CPU copy + GPU buffer; only **dirty index ranges** are flushed. Used for
  per-wall colour ids, wall slots, decorator data, etc.
- **Draw lists by phase** (main view, shadow, highlight, …) with per-frame **telemetry**; a
  frame-boundary maintenance step uploads derived buffers and syncs external capacity.

## 3. GPU-driven culling and drawing `[CS]`

- Generic **cull-and-bucket** compute per part kind: frustum/size cull per instance against the
  mesh's bounding sphere, append survivors, **histogram per mesh-atlas entry**, prefix sums,
  `generate draw lists` → one indexed-indirect draw per mesh; an indirect-to-dispatch converter
  lets later compute passes run over the visible set.
- Bricks: chunked two-phase occlusion (previous/next visibility bitmasks + HZB), per-brick LOD
  (projected size), LOD1 box + SDF march (see `BUILDING_SYSTEM.md` §18).
- Vegetation and props spawned by compute go straight into instance buffers with atomic
  counters and indirect draws; the CPU never sees them (except a few read-backs).

## 4. Render graph `[CS]`

- Built every frame from compute/raster node builders; **compiled** into batches with automatic
  pre-node barriers and batch preambles; command buffers recorded **in parallel** on a thread pool;
  submission with fences; optional GPU crash markers.
- **Transient resource pool** and a render resource cache reuse buffers/images across frames;
  **temporal state** carries history resources (TAA, GI, shadows) between frames.
- Per-node **timing statistics** are read back (profile-guided ordering/budgeting `[I]`).
- Bindless: a global **resource-handle table**; named binding sets expose the world masks,
  colour customisation buffers, frame constants, terrain height, mesh/instance indirection, etc.,
  so any shader can sample any world mask by name.

## 5. World budgets (rough, for one glade) `[CS sizes rounded, I where marked]`

- **Buildable area:** a square of roughly 130 m; a fixed background heightmap and distant terrain
  beyond it.
- **Painted rasters:** around **1k × 1k** texels for the glade (about eight texels per metre),
  one byte per channel for CPU copies; GPU masks at comparable resolution `[I for masks other
  than plant species]`.
- **Instances:** each part kind starts at a few thousand and grows; bricks run to many tens of
  thousands in large builds `[I]`.
- **Far grass:** splat buffers of a few tens of megabytes in total (one large card-point/vbuffer
  buffer plus several of a few megabytes).
- **Render resolution:** about 40% of output per axis by default, reconstructed temporally
  (`PROCEDURAL_SYSTEMS.md`).

## 6. Implications for Gouache (MMORPG map editor, larger worlds) `[I]`

- Reproduce the **three layers**: ECS → persistent GPU scene (per-kind growable instance pools,
  mesh atlas, dirty-range flushing) → per-frame graph. wgpu has no bindless on Metal (our rule), so
  replace the global handle table with a small number of **bind-group "sets"** (world masks,
  palette, frame, instance pools) and texture arrays.
- No `MULTI_DRAW_INDIRECT_COUNT` on Metal: keep one indirect draw per mesh kind (Tiny Glade's
  bucketed draws already do that) and size the indirect buffer for the max mesh count.
- **Scale beyond one glade:** Tiny Glade has one fixed square. Gouache needs **tiles**: per tile,
  the mask stack at the same density (~eight texels/m), its own stroke list, instance pools, and
  spawner outputs; stream tiles by distance and keep only near tiles at full grass/brick detail.
  The render graph and cull passes run per visible tile set.
- Budget per tile (≈ glade size) ≈ one Tiny Glade glade; plan memory for a 3×3 tile neighbourhood
  at full detail and painted far LOD beyond (matches `MASTER_SPEC.md` LOD bands).
