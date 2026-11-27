# GPU performance (MASTER_SPEC §3 hardware floor, §12 bench)

Run: `./target/release/gouache_cli bench --bookmark bookmarks/g1_ref01.json [--out file]` (interactive temporal path,
slow orbit, pass-boundary timestamp queries; `GOUACHE_GI=probes` for the ADR-003 path).

**Read wall time, not the pass sum.** On Apple GPUs passes overlap, so the summed "GPU frame time" overstates the frame
(forest 1080p: 16.8 ms summed vs 11.2 ms wall). `bench` prints `wall p50` (encode + GPU, the readback waits) and CPU
encode time; `GOUACHE_BENCH_WALL=1` turns timestamps off (profiling splits foliage and trees into extra passes).

## Budget
- Floor: Apple M1 8-core GPU / GTX 1660 class, **60 fps @1080p (16.6 ms)** in the editor with typical content.
- Dev machine is an Apple M5 Pro, roughly 4-5x an M1 GPU in throughput (estimate, not measured) → working budget
  here: **≤ 4 ms GPU** for the G1 scene at 1080p, so the M1 floor has headroom for G3+ content (grass, trees, water).
- Quality presets (G10) must degrade: SSGI quarter res, GTAO 2 slices, fewer PCSS taps, probes off.

## Latest (2026-11-16)
### GPU bench: Apple M5 Pro (Metal) — 1920x1080, 120 frames, GI Screen, scene g1_lighting

GPU frame time: p50 6.85 ms, p95 6.92 ms, p99 7.70 ms

| pass | mean ms |
|---|---|
| sky_sh | 0.167 |
| shadow | 0.164 |
| gbuffer | 0.245 |
| gi_probes | 0.519 |
| gtao | 1.125 |
| ssgi | 1.964 |
| lighting | 1.970 |
| taa | 0.345 |
| exposure | 0.106 |
| bloom | 0.130 |
| tonemap | 0.079 |

## History
| change | p50 GPU ms |
|---|---|
| first bench (full-res GTAO, 16k probes/frame, strided denoiser loads, 12+16 PCSS) | 18.9 |
| GTAO half res; probes /4 while moving | 10.1 |
| half-res geometry buffer (n + view z) for the SSGI denoiser | 9.2 |
| shared half_geo pass; upsamples use it | 7.6 |
| PCSS 8+8 taps (temporally accumulated) | 6.85 |
| rock slabs (ADR-015), G1 scene (almost no rock: cost is drawing culled triangles) | 7.24 |

## Rock slabs (2026-11-17, scene g2_rocks, 1080p, re-drape forced every frame)
| item | ms |
|---|---|
| drape compute (186,620 triangles, 64/workgroup) | 0.14 |
| after per-cell selection + glade extent (129,220 triangles) | drape 0.10, shadow 0.52, G-buffer 0.50, frame p50 7.02 |
| shadow pass (terrain + rocks) | 0.56 (was 0.16) |
| G-buffer (terrain + rocks) | 0.53 (was 0.25) |
| whole frame p50 | 7.08 |
The drape is cheap enough to run every frame while sculpting (it only runs when inputs or the rock look change).
Drawing every layer triangle, including culled (degenerate) ones, costs ~0.4 ms in shadow + G-buffer even on the G1
scene. Next: compact kept triangles in the drape (atomic counter + `draw_indirect`, core WebGPU, Metal-safe) and
restrict the layer to the glade rather than the full 150 m tile.

## Rock surface revision 3 (2026-11-17, scene g2_rocks, bookmark g2_rocks_close, 1080p, M5 Pro)
Sparse displaced grid: 4 m tiles × 97² vertices, only where the mask has rock; re-drape forced every frame in the bench.
| item | ms |
|---|---|
| rock drape (compute, worst case = continuous sculpting) | 2.41 |
| shadow (terrain + rocks) | 0.72 |
| G-buffer (terrain + rocks) | 1.29 |
| frame p50 / p95 (incl. forced drape) | 10.56 / 11.06 |
The drape only runs when the heights, mask or rock look change, so a still frame pays ~8.1 ms. Next: compute normals
from neighbouring outputs instead of 4 extra surface evaluations per vertex (~5× fewer Voronoi lookups) and LOD tiles
by distance.

Flat slabs (amendment 4): drape 3.65 ms when re-draping (extra anchor height/normal/mask lookups; 5 surface
evaluations per vertex), shadow 0.73, G-buffer 1.32, p50 11.84 ms with the forced drape (~8.2 ms still). Drape
optimisation is now the first perf item (normals from neighbour outputs: ~5× fewer evaluations).

Two-pass drape (amendment 5): rocks 0.75 ms (was 3.65), shadow 0.89, G-buffer 1.24, p50 9.17 ms with the forced
drape; editor smoke test back to 18.4 ms/frame at 1440p while sculpting (36 ms before: missed vsync).

Bisector joints (amendment 6): rocks 1.30 ms, shadow 0.72, G-buffer 1.27, p50 10.16 ms with the forced drape;
editor 17.9 ms/frame while sculpting.

Merged rocks with dings (amendment 7): rocks 1.43 ms, shadow 0.72, G-buffer 1.40, p50 10.08 ms with the forced
drape; editor 18.7 ms/frame while sculpting.

Anti-staircase (amendment 8): rocks 1.58 ms (filtered mask, GPU-written indices), p50 10.62 ms with the forced
drape; editor 18.2 ms/frame while sculpting.

**Status: over the 4 ms working budget.** Next: SSGI ~2 ms (screen march + SDF fallback), lighting ~2 ms (PCSS still
~1.5 ms: try a blocker-depth min/max mip so the search is one tap), GTAO ~1.1 ms.

## Grass / foliage profiling (2026-11-20)
New slots: `shadow_near` (the near cascade, ADR-019, was never timed: earlier "frame time" sums missed it),
`grass_push`, `grass_spawn`, `grass_gbuffer` (grass + flowers), `grass_shadow` / `grass_shadow_near` (foliage casters
per cascade), `wind_lines`. Pass-boundary timestamps only (Metal), so while profiling foliage draws in its own render
passes (Load/Store of the targets: a little extra cost in profiled runs only). The profiler now records which slots
ran each frame: a skipped pass reads 0 instead of last frame's stale timestamps. `bench --steady` drapes the rocks once
(camera over a finished scene); the default still re-drapes every frame (sculpting worst case), whose drape also
spills into the start of the next compute pass (`grass_push` read 1.2 ms worst case vs 0.01 ms steady).

1080p, M5 Pro, `--steady` (grass 0.6-0.7 m × 8 cm on a 0.12 m grid):
| pass | g3_meadow | g2_pass_overview |
|---|---|---|
| frame p50 | 17.78 | 21.65 |
| lighting | 5.90 | 6.66 |
| ssgi | 2.32 | 2.19 |
| gtao | 1.61 | 0.83 |
| shadow (scene) / shadow_near | 1.06 / 0.84 | 1.60 / 1.82 |
| gbuffer (no foliage) | 1.29 | 1.63 |
| grass_spawn | 0.19 | 0.61 |
| grass_gbuffer | 0.86 | 1.24 |
| grass_shadow (scene cascade) | 0.60 | 1.28 |
| grass_shadow_near | 1.06 | 1.42 |
| grass_push / wind_lines | 0.01 / 0.08 | 0.02 / 0.10 |
| **foliage total** | **2.80** | **4.73** |
Foliage shadows (1.7-2.7 ms) cost more than drawing the foliage (0.9-1.2 ms); the scene-wide cascade's share
(0.6-1.3 ms) draws blades thinner than its 5 cm texels. Lighting (~6 ms) is still the largest single pass.

Near-cascade-only foliage shadows + blade vertex LOD (ADR-024), old and new builds interleaved in one session
(cross-session numbers drift up to ~25 %, e.g. lighting 6.7 vs 5.3 ms for the same build):
| | g3_meadow old → new | g2_pass_overview old → new |
|---|---|---|
| frame p50 | 14.84 → 14.23 | 16.61 → 14.90 |
| grass_shadow (scene cascade) | 0.46 → 0 | 0.96 → 0 |
| grass_shadow_near | 0.78 → 0.93 | 1.07 → 0.92 |
| grass_gbuffer | 0.77 → 0.70 | 1.11 → 0.94 |
| lighting | 5.41 → 5.25 | 5.32 → 4.85 |

## Lighting: min-depth blocker search (ADR-025), interleaved old/new, 1080p `--steady`
| view | lighting old → new | shadow_reduce | frame p50 old → new |
|---|---|---|---|
| g3_meadow | 5.44 → 4.13 | 1.04 | 14.67 → 14.35 |
| g2_pass_overview | 5.06 → 2.34 | 0.90 | 15.54 → 13.51 |
| g1_ref01 | 5.53 → 2.38 | 1.06 | 12.78 → 10.95 |
Attribution variants (lighting ms, meadow / overview): base 5.24 / 4.84; no shadows 0.45 / 0.51; no blocker search
1.86 / 1.14; 1 filter tap 3.41 / 3.61; no scene cascade 4.08 / 3.43.

## ADR-044 frame-rate pass (2026-11-21): render scale, shadow cache, screen-density grass, cheaper GI/AO in motion
Wall p50, `--steady`, M5 Pro, HEAD and new builds interleaved, minimum of 3 runs (2 at 1440p):
| view | HEAD | new |
|---|---|---|
| g4_forest 1080p | 13.47 | 11.35 (−16 %) |
| g2_pass_overview 1080p | 10.55 | 9.03 (−14 %) |
| g1_ref01 1080p | 9.32 | 8.55 (−8 %) |
| g3_meadow 1080p | 11.90 | 11.16 (−6 %) |
| g4_forest 2560×1440 | 19.60 | 16.93 (−14 %) |
| g3_meadow 2560×1440 | 18.79 | 17.04 (−9 %) |

Editor smoke test, 2560×1440 Retina window, `GOUACHE_EDITOR_VSYNC=0` (ms/frame, includes ~5 ms CPU sculpting during
the stroke half): forest 18.2 (HEAD) → 17.0 (scale 1) → **8.4-9.3 (default scale 0.5)**; meadow 17.7 → 16.2 → 8.3
(the 120 Hz display cap). With vsync the default scale runs at 8.3-8.7 ms/frame.

Per pass, g4_forest 1080p (profiled), before → after: static shadow casters 1.21 + 1.05 → ~0.08 (cached; the copy is
untimed, ~0.3 ms per cascade); grass G-buffer 1.17 → 0.90 (far blades 160k → 61k); grass shadow 0.94 → 0.33-0.99
depending on view; GTAO 0.75 → 0.57; SSGI 1.98 → 1.50 (trace ~0.8, temporal + à-trous ~0.7).
Tree passes now have their own slots and are the largest cost: trees_gbuffer 2.25-2.5, trees_shadow 1.29-1.35,
trees_shadow_near 1.35-1.72 ms (they were previously counted inside grass_gbuffer / grass_shadow_near).

## ADR-049 footprint-sized PCSS (2026-11-21), wall p50, 2088×1296 (Balanced in a 2784×1728 window), `--steady`
| view | before | after |
|---|---|---|
| close grass (g2_base, eye 1.3 m) | 15.67 | 9.94 |
| g2_overview | 12.24 | 11.09 |
Lighting pass (PCSS mask + denoise + shading): 7.85 → 2.32 ms close, 4.49 → 3.02 ms overview.

## ADR-050/051 temporal upscaling + AO/GI budget (2026-11-21), wall p50, output 3600×2260, `--steady`
| view | native (before) | 75 % TAAU | 75 % TAAU + budget | 50 % TAAU |
|---|---|---|---|---|
| g4_floor (trees) | 29.33 | 19.23 | 15.16 | 11.73 |
| close grass (g2_base) | 24.00 | 16.00 | 14.06 | 10.12 |
(50 % column measured before the budget, which leaves it at F = 2: 1800×1130 internal → 0.51 MP AO/GI.)

## ADR-052-055 (2026-11-21), wall p50, output 3600×2260, 50 % TAAU, `--steady`
| step | g4_floor | close grass |
|---|---|---|
| before (ADR-051) | 11.71 | 10.09 |
| motion vectors in the G-buffer draw (ADR-052) | 11.66 | 10.07 |
| packed normal + rg16f motion (ADR-054) | 11.55 | 9.97 |
Per-pass wall A/B (stub one pass): GTAO trace 1.55 / 1.27, TAAU 1.6 / 0.8, PCSS mask 0.93 / 0.87, GI trace 1.0 / 0.6,
shadow blur 0.58 / 0.51, AO blur 0.46, AO history 0.3, bloom / tonemap / lighting 0.25-0.5. Canopy (all draws) ≤ 0.2 ms
at 50 % (ADR-055). Dynamic resolution (ADR-053) then holds 120 Hz in the editor by picking the scale.

## G5 cost pass (ADR-094, 2026-11-24), 1080p, M5 Pro, wall p50 `--steady`, HEAD and new builds interleaved, min of 3
Water is G5's largest cost: 3-5 ms wall at 1080p before this pass (shading only; vertices/raster ≈ 0). Read wall time:
the `water` timestamp (8.6-9.9 ms) includes the tail of the lighting compute (5-6 ms with nothing drawn).
| view | HEAD | ADR-094 |
|---|---|---|
| g5_pond | 11.90 | 10.56 (−1.34) |
| g5_pond_low | 13.99 | 11.80 (−2.19) |
| g5_falls | 12.21 | 10.54 (−1.67) |
| g5_wide | 13.21 | 11.13 (−2.08) |
| g5_cascade | 10.64 | 9.82 (−0.82) |
| g5_river | 11.57 | 10.52 (−1.05) |
| g5_slope | 10.28 | 9.76 (−0.52) |
(cascade/river/slope re-measured against the pre-ADR-094 build `ae16e8e` after the machine recovered from a low-power
state that had invalidated the first run.) Water off (`GOUACHE_WATER=0`: no surfaces; plants and wet banks stay): pond
8.65, pond_low 8.88, falls 9.25, wide 8.11, cascade 8.33, river 9.50, slope 8.44 → the water now costs 1.0-3.0 ms wall.

Per-feature water cost before the pass (ablation, wall): ripple normals 0.6-1.0, SDF reflection fallback 0.4-0.8 (hit
shading ≈ 80 % of it), flecks 0.4-0.6, still-water extras 0.1-0.5, one shader for all kinds 0.6. After: the surface
still costs ~1.6 ms (g5_pond) to ~3.2 ms (g5_wide, grazing), about half of it the reflection (SSR + SDF fallback).

CPU water rebuild (`water_mesh`, every frame an edit reaches a body; bit-identical output):
| scene | HEAD | ADR-094 |
|---|---|---|
| g2_base (15 bodies, 246k tris) | 46.7 ms | 20.1 ms |
| g5_wide | 8.4 | 3.5 |
| g5_water | 4.6 | 1.9 |
g2_base after: blur ~5-8 ms (parallel), surface emit ~7.8, falls ~4.8.

Editor (ADR-094 am. 1), g2_base (bookmark g2_overview, 15 water bodies), 2560×1440 window, vsync off, smoke test
(orbit, then a stroke; "sculpt CPU" is the smoothed per-frame figure at the stroke's end), HEAD (`330e583`) → new:
| tool | frame ms | sculpt CPU ms |
|---|---|---|
| water drag | 29.0 → 15.0 | 97 → 25 |
| raise brush | 17.0 → 13.3 | 46 → 7.5 |
Steps: water surface on a worker thread; `WaterBody` equality without its lookup cache (the per-frame change check
compared MB of cached grids: ~30 % of the main thread); grass field rows, edited terrain vertex rows and the full
terrain mesh in parallel. Full rebuilds (bit-identical, hashed): grass field + attributes g2_base 341 → 30 ms, g5_water
150 → 14 ms; terrain mesh g2_base 139 → 28 ms, g5_water 82 → 23 ms. Left in a water drag: the stroke itself
(`apply_water`, sequential) and waiting on the GPU.

Water under 1 ms (ADR-094 am. 2, 2026-11-24): reflections traced at half resolution in their own pass, faded ripple
octaves and rings skipped. Water cost = wall p50 with water − with `GOUACHE_WATER=0`, same session, min of 3, `--steady`:
| view | 1080p before → now | 50 % scale (editor default) before → now |
|---|---|---|
| g5_pond | 1.9 → 1.30 | 0.67 → 0.47 |
| g5_pond_low | 2.9 → 2.03 | 1.02 → 0.62 |
| g5_falls | 1.3 → 1.08 | 0.66 → 0.55 |
| g5_wide | 3.0 → 1.91 | 1.86 → 0.99 |
| g5_cascade | 1.5 → 1.13 | — → 0.54 |
| g5_river | 1.0 → 0.78 | — → 0.42 |
| g5_slope | 1.3 → 0.89 | — → 0.79 |
Reflection trace (half res) ~0.2 ms and composite ~0.05 ms at 1080p (g5_wide); the surface shader itself ~1.8 ms there,
spread thin: ripples 0.24, flecks 0.37, still-water extras 0.28, floor variation 0.19, gusts 0.12, sun 0.05, haze
0.02, foam block 0.27. Tried without gain: sharing lattice products in `vnoise3` (bit-identical, 0 ms: the compiler
already does it; a dynamically indexed array version was 2 ms slower), cone-stepped / 48-step SDF march (0 ms),
tetrahedral SDF normal and sky ambient for SDF hits (0 ms). Stability (§12) unchanged on g5_pond / pond_low / wide.

## G7 walls (ADR-097, 2026-11-25), 1080p, M5 Pro
| | value |
|---|---|
| g7_wall (4 walls, ~900 blocks) G-buffer pass | 1.29 ms (1.24 without walls) |
| g7_wall wall p50 | 12.92 ms (13.04 without walls: within noise) |
| 10 m wall lay-out (CPU) | 0.14 ms |
| 10 m wall meshing, uncached (CPU) | 4.2 ms (~150 triangles / block + mortar) |
| drawing a 30 m wall in 2 s (CPU per frame, test) | drag 0.2 ms + wall meshes 5.5 ms |
| editor smoke, wall tool (2560×1440 window, 40 % render) | 16.9 ms/frame (terrain brush 14 ms) |

## Perf pass 1 after G7 (ADR-098, 2026-11-27) — heavy scene, 3600×2260, scale 0.75, M5 Pro
Rule (CLAUDE.md): p95 wall ≤ 8.33 ms fullscreen (backing size 3600×2260), Balanced 0.75 pinned, heavy scene
`scenes/perf_heavy.json` (220k bricks, 265 trees, water, rocks, plants). `bench --steady`, `GOUACHE_BENCH_WALL=1`,
lowest p50 of 3 runs. Before = the binary at `1d19b4b` (no p95 in that bench).

| view | before p50 | after p50 / p95 / p99 |
|---|---|---|
| overview | 20.36 | 19.69 / 20.43 / 20.78 |
| close | 34.26 | 21.02 / 21.64 / 22.17 |
| low | 24.32 | 19.03 / 20.13 / 20.22 |
| forest | 34.20 | 21.13 / 21.67 / 21.85 |
| water | 21.04 | 20.49 / 20.84 / 21.09 |
| close, shadow refresh every frame | 50.60 | 29.29 |
| overview, shadow refresh every frame | 24.46 | 23.17 |
| close, running day (1.16e-5/frame) | — | 20.05 / 27.39 / 27.65 |
| overview, running day | — | 18.83 / 21.19 / 21.60 |

Editor, fullscreen 3600×2260 (rendered 2700×1695), vsync off, smoke test with a raise stroke: close 21.4 ms/frame,
overview 22.5 ms/frame (sculpt CPU 5.6-7.6 ms; the main thread mostly waits on the GPU). Wall tool on the heavy scene
(2560×1440 window): 30.7 ms/frame — every brick edit bumps the static generation, so both cascades re-render.

Bricks per view (close): camera 68,000 blocks + 56,006 boxes → 17,905 + 10,812; near cascade on refresh 136,222 →
52,978 blocks; scene cascade 220,131 → 105,730 boxes. Orbit hitches (+18 ms every 5-10 frames: bark LOD in the shadow
cache key) gone.

Where the rest goes (overview, wall time saved by emptying one pass in a copy of the shaders, 3024×1964 at 0.75 —
`GOUACHE_BENCH_VARIANTS`): TAAU 1.5, grass (spawn + draw) 1.6, sun shadow PCSS 1.05, lighting 1.0, shadow filter 0.9,
SSGI trace 0.8 + filter 0.8 + temporal 0.2, GTAO 0.6 + filter 0.3, water 0.95, terrain G-buffer 0.9, canopy 0.4-1.1,
GI probes 0.5, bloom 0.4, grass shadow 0.2, bark 0.2. All shaders emptied: 2.2 ms (passes, copies, clears).
Render-scale sweep (overview, 3024×1964 output): 0.5 → 11.8, 0.6 → 14.1, 0.75 → 16.3, 1.0 → 20.7 ms: ~8.8 ms does
not depend on the render scale (output-resolution TAAU/bloom/tonemap, geometry, shadow maps, probes).

Remaining gap to 8.33 ms: ~12 ms at 3600×2260. Next steps, by expected gain:
1. Shadow refresh on a moving sun or a wall edit (+9 ms in close views): redraw only the dirty sun-space rectangle
   (scissored clear + casters in it) for edits; for the running day, spread the sun steps so both cascades never
   refresh on the same frame, and cheaper brick shadow vertices (positions only, cached per brick on the GPU).
2. Fixed cost: grass spawn/draw (1.6), water surface shading (0.95), terrain G-buffer (0.9), output-resolution TAAU
   (1.5, ALU: 9 exp + 5 bilinear taps per output pixel).
3. Per-pixel passes (sun shadow + filter + lighting 3 ms, SSGI 1.8, GTAO 0.9): fewer full-screen passes, cheaper
   formats; each needs a golden check.
4. Wall tool: partial shadow refresh (1) and per-run instance uploads already in place; measure again.

### Pass 1, second round (ADR-098 am. 1-3, same day) — 3600×2260, 0.75, lowest p50 of 3 (p50 / p95 / p99)
Measured back to back with the end of the first round (the machine ran ~0.5 ms slower than in the first table).

| view | first round end | now |
|---|---|---|
| overview | 19.64 / 20.37 / 20.71 | 19.09 / 19.83 / 20.34 |
| close | 20.94 / 21.97 / 22.39 | 20.01 / 20.88 / 21.34 |
| low | 19.92 / 21.35 / 21.76 | 19.33 / 20.68 / 21.11 |
| forest | 22.20 / 22.84 / 23.73 | 21.53 / 22.35 / 23.14 |
| water | 21.54 / 22.57 / 22.88 | 20.77 / 21.65 / 21.94 |
| close, refresh every frame | 29.3 | 26.34 |
| close, running day | 20.05 / 27.39 / 27.65 | 19.97 / 24.31 / 25.24 |
| overview, running day | 18.83 / 21.19 / 21.60 | 19.24 / 21.33 / 22.40 |

Editor fullscreen 3600×2260 (rendered 2700×1695), vsync off, smoke test: wall tool 17.3 ms/frame, raise stroke
19.1 ms/frame (sculpt CPU 5.6 ms, overlapped with the GPU).

GPU time per encoder (Instruments Metal System Trace, `xctrace`, close view, before am. 2): G-buffer vertex 6.0 ms
(canopy cards, terrain, grass, bricks), shadow vertex 1.9 + fragment 0.9 (animated casters every frame), sun shadow
PCSS 1.9, TAAU 1.7, SSGI 1.55, GTAO group 1.5, G-buffer fragment 1.3, lighting 1.1, shadow filter 1.0, static → live
shadow copies 0.8, GI probes 0.6, shadow reduce 0.48, bloom 0.47, brick cull 0.39, tonemap 0.35, grass spawn 0.33.
Ablation caveat: emptying a producer pass also makes its consumers cheaper (untouched textures stay compressed on
Apple GPUs), so ablation savings overstate the pass; use the trace for per-pass cost.

Render-scale sweep after pass 1 (3600×2260 output, p50 / p95 ms):
| scale | overview | close | forest |
|---|---|---|---|
| 0.4 (Balanced minimum) | 11.89 / 12.88 | 11.66 / 12.67 | 12.20 / 13.19 |
| 0.5 | 14.20 / 15.14 | 14.63 / 15.36 | 15.35 / 16.27 |
| 0.6 | 16.31 / 17.26 | 17.08 / 17.52 | 18.10 / 18.95 |
| 0.75 | 19.03 / 19.46 | 19.95 / 20.34 | 21.57 / 22.45 |
~8-9 ms does not scale with the internal resolution (output-resolution TAAU/bloom/tonemap ~2.5 ms, geometry and
shadow maps, copies, probes). Tried without gain (am. 4 candidate, not kept): static-scene chunk frustum culling
(16×16 cells per mesh): 0.0 ms steady, −0.1 ms on a full shadow refresh.

### Pass 1, closing notes (user chose the strict rule: 0.75 pinned, no visual change)
Per-encoder GPU times are measured with `xcrun xctrace record --template 'Metal System Trace'` (keep `--frames` ≤ 40
at 3600×2260 or the trace stalls) and the per-label sum of `metal-gpu-intervals` (only compute encoders are reliable:
a render encoder's vertex time includes waiting on earlier passes — emptying the terrain or brick vertex shaders left
the G-buffer "vertex" time at 4.7 ms). Lighting group 3.8 ms: PCSS filter taps ~1.15 (wide penumbrae take the coarse
min-map path almost everywhere; hardware compare everywhere would be 7.7 ms), blocker search ~0.15, Vogel trig ~0.06.
Tried without gain: coarse filter 2×2 loads → one `textureGather` per tap on per-level views (bit-exact, 0 ms: the
pass is not load-bound; probably occupancy, needs GPU counters, which the CLI trace does not record).
Next pass candidates: per-frame shadow work (copies 1.1, reduce 0.66, animated casters ~2), PCSS occupancy (split the
two cascades' paths), TAAU 1.65, brick cull scan (0.36: scan only the seen list in the early phase).
Pass 1 continuation, tried without gain (all bit-exact): PCSS far-cascade code removed (register-pressure test, 0 ms);
PCSS tap loops with a constant bound of 8 and a guard (unrollable: +0.3 ms); min-depth chain split into r32float
min + centre chains (shadow_reduce 0.66 → 0.51 ms GPU time, but 0 ms wall: it overlaps other work).
