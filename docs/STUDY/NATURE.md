# G3 research: grass and flowers

Sources are public talks and articles, cited from memory: no copies, details marked `[R]` (recalled, verify before
relying on numbers). Our own clean-room study of Tiny Glade's systems is docs/STUDY/CLEANROOM/NATURE_SYSTEMS.md §6-7,
§12-13; observations are in docs/STUDY/OBSERVED.md.

## 1. Techniques worth taking

**Ghost of Tsushima — "Procedural Grass in Ghost of Tsushima" (GDC 2021, Eric Wohllaib)** `[R]`
- Blades are generated on the GPU every frame per tile around the camera (compute → instance buffer → indirect draw);
  nothing is stored. Placement is a jittered grid seeded by world position, so blades never swim as the camera moves.
- A blade is a cubic Bézier (base, mid control, tip) evaluated in the vertex shader; ~15 vertices near, fewer far.
  Per-blade height, width, lean ("facing") and stiffness come from hashes plus artist textures.
- **Clumping:** blades read their nearest clump centre (Voronoi on a coarse grid) and inherit its height, colour and
  facing, then lean toward/away from it. This is what makes a field look tufted rather than uniform noise.
- **Wind:** a scrolling noise texture gives per-blade sway; big slow gusts plus small flutter; the tip bends most.
- **View-dependent thickening:** blades seen edge-on are widened in screen space, and the shading normal is rounded
  (bent across the blade's width), so fields stay full from any angle.
- **Colour/AO:** colour comes from the terrain tint underneath, a base-to-tip gradient, and a fake AO darkening toward
  the root; specular from a broad lobe.
- LOD: vertex count drops with distance; far away a terrain-colour field carries the read.

**Horizon Zero Dawn — "GPU-Based Procedural Placement" (GDC 2017, Jaap van Muijden)** `[R]`
- Placement is rule-driven density maps evaluated on the GPU (slope, height, moisture, distance to roads/water),
  combined by simple operators, then dithered into instances per tile. Deterministic per tile, regenerated on demand.
- Lesson for us: grass density = a small rule graph over masks we already have (rock, path, water, pads, paint).

**Breath of the Wild (Nintendo, 2017) — community analyses and GDC art talk** `[R]`
- Dense short blades near the camera, colour taken from the ground texture so fields blend into terrain at distance;
  strong wind waves rolling across fields; blades flatten under the player. Grass is short and soft — a texture of
  colour more than individual blades. Painterly look comes from colour gradients, not geometry detail.

**Tiny Glade (our clean-room study, §7)** `[CS]`
- A removal mask (buildings, paths, rock, water, gardens) and a world-space tint drive grass; near blades are
  instanced per clump, far grass is splatted into a visibility buffer. Object-push texture bends grass. Grass colour
  is a yellow-green at noon with warm lit tips (OBSERVED.md).

## 2. What G3 v1 builds (ADR-017)
1. **Grass field on the CPU (authoritative, deterministic):** per terrain sample a density 0..1 and a tint, from the
   rules: steep rock (35°) and paths remove grass, water and its shore remove it, building pads flatten/remove it,
   painted dirt/sand/mud remove it, hollows and dry patches thin and tint it. Uploaded like the rock mask (dirty
   rectangles while sculpting). `TerrainQuery::grass(x, z)` exposes it.
2. **GPU blades:** a compute pass walks a fixed world grid around the focus each frame (cells hashed by world
   position: stable), keeps a blade with probability = density × distance LOD, and appends an instance (position,
   height, width, facing, clump colour) with an atomic counter; an indirect draw renders curved 3-segment strips into
   the G-buffer (deferred lighting, shadows received, GI via the normal pipeline).
3. **Look:** base colour = terrain tint, tip lighter and warmer; per-clump hue/value jitter (Voronoi clumps); root AO;
   shading normal leaned toward the terrain normal (soft, painterly read) and rounded across the blade.
4. **Wind:** layered noise (slow gusts + flutter) along a global wind vector; tips bend most.
5. **LOD:** full density to ~25 m from the focus, thinning and widening to ~60 m, then terrain colour only.
Later in G3: flowers (species, clusters), object push/trample texture, grass shadows, far splats, density brush.

## 3. Constraints (MASTER_SPEC + ADRs)
Metal common denominator: atomics in storage buffers and `draw_indirect` are core WebGPU; no multi-draw-indirect-count.
Deterministic placement: PCG/hash of the world cell, never frame-random. CPU rule = source of truth so placement
queries (scatter, gameplay) agree with what is drawn.
