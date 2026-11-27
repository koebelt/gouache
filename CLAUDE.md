# Gouache — working notes for Claude

Procedural map-editor engine in Rust (wgpu + Bevy ECS) for the MMORPG **Mandate**, aiming at the
*Tiny Glade* diorama look. Master spec: `docs/MASTER_SPEC.md` (do not edit it; record deviations in DECISIONS).

## At session start, read (in this order)
1. `docs/MASTER_SPEC.md` — mission, phases, gates, hard decisions, Reference-Match Loop (§11)
2. `docs/PROGRESS.md` — done / in progress / next / known issues (resume from here)
3. `docs/DECISIONS.md` — ADRs; don't reopen without new evidence
4. `docs/LOOKDEV.md` — per-iteration visual findings (top-5 differences, causes, fixes)

## Commands
```sh
cargo build --release -p gouache_cli                       # headless tools (use release: GI is heavy)
cargo test --workspace                                     # unit tests (no GPU needed except render smoke)
cargo clippy --workspace --all-targets -- -D warnings      # must be clean
cargo fmt --all                                            # rustfmt.toml: width 110
cargo deny check                                           # licenses/advisories (deny.toml)

# Render a bookmark (camera + scene) to PNG; views: lit|indirect|ao|shadow|normals
./target/release/gouache_cli shot --bookmark bookmarks/g0_blocks_overview.json --out docs/shots/tmp/x.png
# Reference-Match Loop iteration (writes docs/shots/match/<ref>/iter_NN/…)
./target/release/gouache_cli match --ref 01_tinyglade_town
./target/release/gouache_cli contact --out sheet.png a.png b.png …
./target/release/gouache_cli golden --candidate a.png --golden b.png
./target/release/gouache_cli hash --scene scenes/g0_blocks.json   # cross-OS determinism
./target/release/gouache_cli shot --bookmark bookmarks/g1_ref01.json --tod 0.7 --out x.png  # time-of-day keyframes
./target/release/gouache_cli bench --bookmark bookmarks/g1_ref01.json      # per-pass GPU ms + wall p50 (docs/BENCH.md)
GOUACHE_BENCH_WALL=1 GOUACHE_SHADOW_CACHE=0 ./target/release/gouache_cli bench …  # wall time only; shadow cache off (A/B)
GOUACHE_RENDER_SCALE=0.5 GOUACHE_GI_BUDGET=0.55 ./target/release/gouache_cli bench|shot|stability …  # TAAU from 50 % (ADR-050/051)
./target/release/gouache_cli stability --bookmark bookmarks/g1_ref01.json --out dir  # flicker / motion (§12)
cargo build --release -p gouache_editor && ./target/release/gouache_editor [bookmark.json]  # window
GOUACHE_EDITOR_EXIT_AFTER=120 ./target/release/gouache_editor              # editor smoke test
GOUACHE_EDITOR_TOD=0.95 ./target/release/gouache_editor  # start paused at a time of day (editor runs a day, ADR-020)
GOUACHE_RENDER_SCALE=1 GOUACHE_EDITOR_VSYNC=0 ./target/release/gouache_editor  # full-res render, no vsync (ADR-044)
# Editor F2 = render settings (presets + all quality knobs, ADR-046), saved in ~/.config/gouache/editor_render.json
GOUACHE_EDITOR_TOOL=tree GOUACHE_EDITOR_TREE_MODE=hedge GOUACHE_EDITOR_EXIT_AFTER=150 ./target/release/gouache_editor  # tree tool smoke
GOUACHE_EDITOR_TOOL=rock GOUACHE_EDITOR_ROCK_MODE=edit GOUACHE_EDITOR_EXIT_AFTER=120 ./target/release/gouache_editor  # rock tool (key B, ADR-089)
GOUACHE_EDITOR_TOOL=plants GOUACHE_EDITOR_EXIT_AFTER=120 ./target/release/gouache_editor  # plants brush (key P, ADR-096)
GOUACHE_EDITOR_TOOL=wall GOUACHE_EDITOR_EXIT_AFTER=120 ./target/release/gouache_editor  # wall tool (key K, ADR-097)
GOUACHE_EDITOR_TOOL=path GOUACHE_EDITOR_EXIT_AFTER=120 ./target/release/gouache_editor  # path tool (key H): arches in walls
GOUACHE_EDITOR_TOOL=building GOUACHE_EDITOR_EXIT_AFTER=120 ./target/release/gouache_editor bookmarks/g8_overview.json  # building tool (key U, ADR-099)
GOUACHE_WIND_TIME=1.5 GOUACHE_PUSH="x,y,z,r" ./target/release/gouache_cli shot …  # wind moment, grass push (ADR-021)
GOUACHE_DISTURB="x,z,r,kick" GOUACHE_DISTURB_AT=0.3 ./target/release/gouache_cli shot …  # tool disturbance moment (ADR-030)
GOUACHE_DAY=320 ./target/release/gouache_cli shot --tod 0.45 …  # season (day of year, ADR-031); editor: GOUACHE_EDITOR_DAY
GOUACHE_STABILITY_TOD=0.42 GOUACHE_STABILITY_TOD_STEP=5e-5 ./target/release/gouache_cli stability …  # moving sun
GOUACHE_BENCH_TOD_STEP=1.16e-5 GOUACHE_BENCH_SERIES=1 ./target/release/gouache_cli bench …  # running day; per-frame times
GOUACHE_BENCH_VARIANTS="base=assets/shaders,x=/tmp/shaders_x" ./target/release/gouache_cli bench …  # shader ablations, one process
GOUACHE_EDITOR_FULLSCREEN=1 GOUACHE_EDITOR_DYNAMIC=0 GOUACHE_RENDER_SCALE=0.75 GOUACHE_EDITOR_VSYNC=0 ./target/release/gouache_editor bookmarks/perf_heavy_close.json  # perf target
```
Shaders hot-reload from `assets/shaders/` (`GOUACHE_SHADERS` overrides the path). `GOUACHE_GI=probes|screen`
picks the primary GI (default screen, ADR-010).

## Architecture map
```
crates/gouache_math      f64 WorldPos, TileCoord quadtree, PCG32/hash, Catmull-Rom, MeshData   [no GPU]
crates/gouache_procgen   noise/fBm, Heightfield + colouring, grass rules, seasons, trees (grow_tree) [no GPU]
crates/gouache_world     SceneDoc, Look (+ resolved()), Bookmark, tod (keyframes, solar sun), wind  [no GPU]
crates/gouache_buildings beveled primitives, brick_wall (G7 walls in wall space), scene_build (intent -> meshes)                        [no GPU]
crates/gouache_paint     procedural materials/palettes (stub)
crates/gouache_render    wgpu renderer: context, shader lib (#import + hot reload), volume (CPU SDF
                         voxeliser), renderer (frame graph), frame (uniforms/camera), profiler (timestamps)
crates/gouache_editor    winit window + bevy_ecs schedule (orbit camera), blit present (ADR-001 fallback)
crates/gouache_cli       shot / contact / match (metrics.rs, matcher.rs) / golden / hash / bench / stability
assets/shaders/          WGSL: common, atmosphere (sky gradient), sky_sh, shadow, gbuffer, half_geo, sun_shadow + shadow_filter (PCSS mask),
                         gi_common, sdf_common, gi_update (probes), ssao (GTAO), ssgi_trace/temporal/filter,
                         lighting, accumulate (TAA), exposure_reduce, bloom_down/up, tonemap (AgX), blit
                         grass_common/grass_spawn/grass/flowers, grass_push (push spring), wind_lines (post),
                         canopy (+canopy_prep, leaf_mask, leaf_atlas): tree leaf cards, masses, litter; blit (upscale)
                         water (surface/falls/clumps/debris/splashes), water_refl + water_comp (half-res reflections), plants,
                         bricks (instanced wall bricks from the shared block library, ADR-097 am. 16) + bricks_cull (culling/LOD, am. 17)
scenes/  bookmarks/      committed JSON scene docs and camera bookmarks
docs/reference/          reference images (git-ignored, local only) + <name>.match.json (committed)
docs/shots/              match iterations (iter_* ignored), side-by-sides referenced from LOOKDEV
docs/STUDY/              Phase 0 research
```
Frame graph: sky SH → sun shadow map (PCSS) → G-buffer → GI probes (SDF ray march; feed SSGI misses) →
half-res geometry + GTAO → SSGI (half-res screen march → SDF fallback, temporal, à-trous) → deferred lighting
→ water (forward, + half-res reflections) → TAA → shadow-aware exposure → bloom → AgX tonemap. Reversed-Z (view depth = near/depth), Y up, north = −Z. `Frame` uniform in `common.wgsl` must mirror `FrameUniforms` in `frame.rs` exactly.

## Performance pass (every gate)
Target: **120 fps fullscreen (3600×2260 backing size) on the M5 Pro, heavy scene, p95 wall ≤ 8.33 ms**, Balanced preset at its base
scale with dynamic resolution pinned; also while editing with the tools. Less is unacceptable.
- **When:** every time a gate's work is done, *before* tagging it (and before stopping at a USER STOP gate), run the
  `perf-optimizer` subagent (`.claude/agents/perf-optimizer.md`). Also run it mid-gate whenever a bench or the editor
  shows a frame over 8.33 ms or a > 10 % regression vs the last entry in `docs/BENCH.md`.
- The gate is not complete until the pass is done and its result recorded in `docs/BENCH.md`; a missed target goes to
  the top of `docs/PROGRESS.md` → Next.
- **No visual change** from optimisation, proven by `gouache_cli golden` before/after. Only LODs/culling/amortisation
  that are invisible at their switch point are allowed (side-by-side + ADR). Any technical rework (threads, algorithms,
  data layout, rewrites) is fine as long as the output is unchanged.
- Heavy scene: `scenes/perf_heavy.json` + `bookmarks/perf_heavy_*.json`, every shipped feature at production density,
  extended each gate, never trimmed.

## Hard rules
- Never claim something "looks good" without a saved side-by-side vs a reference; open and look at it.
  Record top-5 differences in `docs/LOOKDEV.md` every match iteration; run the critic sub-agent (§11.3).
- Never bake/project reference pixels into scenes; never hand-tune one scene. Fix engine root causes.
- 100% procedural art. No imported assets. Reference images are never committed (`.gitignore`).
- Deterministic generation: `gouache_math` hashes/PCG, `libm`, no HashMap iteration in generators.
- First four crates (math/world/procgen/buildings) must never depend on wgpu/GPU.
- Metal is the common denominator: no bindless, no MULTI_DRAW_INDIRECT_COUNT, ≤16 KB workgroup memory.
- fmt + clippy `-D warnings` clean; typed errors (`thiserror`); no panics on user-input paths; no `unsafe`.
- USER STOP gates: G1, G6, G9 — stop and wait for review. Other gates: report and continue.
- Commit at every green checkpoint; tag gates (`g0`, `g1`, …); keep `docs/PROGRESS.md` resumable.
- Clean-room rule (0.5): no decompiler output, binary strings or analysis databases in the repo, ever.
  Analyst-written `[SKETCH]` pseudocode is allowed in docs/STUDY/CLEANROOM/ under the limits of ADR-011.
  The Analyst may read shipped shaders statically (ADR-012); shader text never enters the repo.
