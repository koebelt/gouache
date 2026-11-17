# GPU performance (MASTER_SPEC §3 hardware floor, §12 bench)

Run: `./target/release/gouache_cli bench --bookmark bookmarks/g1_ref01.json [--out file]` (interactive temporal path,
slow orbit, pass-boundary timestamp queries; `GOUACHE_GI=probes` for the ADR-003 path).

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
