# Clean-room confidence ledger

[CONFIRMED-STATIC] means the fact is stated directly in a permitted plaintext file
(credits-crates.txt, default_settings.ron, build-info/*, third-party-licenses.html headings and
links) or by a file or folder name, size or count. [INFERRED] means it is an interpretation of
those names.

## Architecture
- [CONFIRMED-STATIC] Rust 1.95.0, LLVM 22.1, opt-level 3, debug info on, aarch64-apple-darwin.
- [CONFIRMED-STATIC] 960 locked packages, 53 local, 39 from git.
- [CONFIRMED-STATIC] Vulkan via ash 0.38 (+1.3.281); MoltenVK and libvulkan bundled on macOS.
- [CONFIRMED-STATIC] No wgpu, naga, metal-rs, bevy_render or bevy_pbr in the lockfile.
- [CONFIRMED-STATIC] Bevy 0.17.3 core crates only (app, ecs, input, state, time, tasks, math, reflect).
- [INFERRED] Bevy is used only as ECS and scheduler. The renderer is fully custom.
- [CONFIRMED-STATIC] Renderer crates rhapsody, rhapsody-core, -deferred, -gi, -shadow, -taa, -dof, -post.
- [CONFIRMED-STATIC] rhapsody-gi depends on rhapsody-deferred.
- [CONFIRMED-STATIC] Shader tooling crates shabriri, shabriri-rt and shaderface. shabriri uses rspirv 0.12.
- [INFERRED] Shaders are precompiled to SPIR-V into `.precomp` blobs.
- [CONFIRMED-STATIC] gpu-allocator 0.26, vk-sync-fork and gpu-profiler come from the rhapsody2 repo.
- [CONFIRMED-STATIC] winit 0.29.15 fork; sdl2 0.38 + libSDL2; FMOD (libfmod 2.222.6); steamworks 0.11.
- [CONFIRMED-STATIC] License file links kajiya, FidelityFX SDK, XeGTAO, GPU-Raytracer.
- [INFERRED] These were ported as algorithms (FSR, GTAO, BVH traversal), not linked as libraries.
- [CONFIRMED-STATIC] rapier3d 0.22, parry3d 0.17, obvhs, bvh 0.10, mesh_to_sdf 0.4, meshopt 0.6,
  hexasphere 12, spade 2.11, rstar 0.12, bracket-noise 0.8, suncalc 0.4, dolly 0.6, palette 0.7.
- [CONFIRMED-STATIC] Serialisation: serde, ron, rkyv 0.8, bincode, speedy; turbosloth uses redb.
- [CONFIRMED-STATIC] UI and text crates: iced 0.12 fork, egui 0.27, taffy, cosmic-text 0.11 fork.
- [INFERRED] iced serves auxiliary windows (crash reporter). egui serves dev tools.
- [CONFIRMED-STATIC] Gameplay crates are named system-* and depend on country-core and bevy_ecs.
- [INFERRED] system-decorator uses physics plus graph search for placement.

## Render passes
- [CONFIRMED-STATIC] All shader folder names, file names and counts listed in RENDER_PASSES.md.
- [CONFIRMED-STATIC] Named groups nani/, wall/, grass2/, gi/, deferred/, water/, painterly/,
  vermeer/, light_binning/, prefix_scan/, garden/, paths/, terrain_editing/, rocky_terrain/, dof/.
- [INFERRED] GPU-driven culling and bucketed indirect draws ("nani").
- [INFERRED] HZB occlusion culling.
- [INFERRED] Ray-traced GI candidates resolved into temporally reprojected screen radiance.
- [INFERRED] XeGTAO-style AO with temporal and upsample steps.
- [INFERRED] Four deferred lighting models: solid, grass, plant, canopy.
- [INFERRED] Clustered light binning.
- [INFERRED] Froxel volumetric fog with its own shadow map; sky visibility volume.
- [INFERRED] Ray-marched water and ice reflections and refractions.
- [INFERRED] Grass rendered as GPU-culled card splats with separate shadow splats.
- [INFERRED] Two painterly stroke-based stylisation modes.
- [INFERRED] Custom temporal upscaler "tgsr" plus an FSR path.
- [INFERRED] Bloom-style blur pyramid; final_post handles tonemap and LUT.
- [INFERRED] DoF with autofocus.

## Procedural / content
- [CONFIRMED-STATIC] Sizes and counts: assets 1.9 GB, compiled-assets 801 MB, 753 hashed `.bin`.
- [CONFIRMED-STATIC] Theme names summer, autumn, winter, flowery, olden, and the per-theme file names.
- [CONFIRMED-STATIC] 228 decorator mesh files with suffixes _collision, _interaction, _outline, _glass,
  _hat, _rails, rankN and NxM.
- [INFERRED] Decorators carry physics, picking and outline proxies, and size or rank variants are
  chosen procedurally.
- [CONFIRMED-STATIC] Building-part mesh names: plank, roof tile, beam, spire, brick, stair step.
- [INFERRED] Buildings are assembled from instanced parts.
- [CONFIRMED-STATIC] 32 terrain_rt chunks. [INFERRED] They are a ray-tracing proxy.
- [CONFIRMED-STATIC] 28 LUTs, 1 tod file, 30+1 full starting builds with history.json and snapshots/.
- [INFERRED] Saves are edit-history replays.
- [CONFIRMED-STATIC] default_settings.ron: resolution scale 0.4; tutorial enabled.
- [INFERRED] The default render runs at 40% resolution and is temporally upscaled.

## Compliance checklist
- [x] No executable, .dylib, .metallib, .spv or other binary file was opened, hexdumped, run through
      `strings`/`otool`/`nm`, disassembled or decompiled. Bundle binaries were only listed by name and size.
- [x] No file inside `compiled-shaders/` or `compiled-assets/` was opened, including the small
      `shaders.list` / `crate-deps.list` text files. Only names and sizes were listed.
- [x] No file under `assets/` was opened. Only names, counts and sizes were listed.
- [x] Only permitted plaintext files were read: credits-crates.txt, default_settings.ron,
      build-info/{toolchain-info.json, Cargo.lock, manifest.json (structure and path names only)},
      and third-party-licenses.html (headings, license names and project links only, via grep and sed).
- [x] The game was not run.
- [x] No game file was copied anywhere. All commands were read-only.
- [x] These docs contain no code, shader text, constant tables or verbatim file contents beyond crate
      names and versions, file and folder names, counts and sizes. The two settings in
      default_settings.ron are paraphrased in prose.

---
# Pass 2 (static analysis of the local install, at the owner's direct written request)
## Upgraded or new claims
- [CONFIRMED-STATIC] Vertex/fragment/compute only; software BVH traversal in compute for GI,
  water, ice, sky visibility and volumetric shadows.
- [CONFIRMED-STATIC] Packed 64-bit integer G-buffer; half-res depth and signed-8-bit normals.
- [CONFIRMED-STATIC] HDR, history, DoF and bloom targets in R11G11B10 float.
- [CONFIRMED-STATIC] GI runs at half resolution and uses ReSTIR-style reservoirs, temporal
  statistics and an edge-aware blur (upgrades pass 1's "screen radiance" inference).
- [CONFIRMED-STATIC] Many-light direct lighting via a light grid plus a DI reservoir.
- [CONFIRMED-STATIC] GPU-fit cascaded sun shadows with a stencil map; screen shadows with
  temporal history; separate volumetric shadow map.
- [CONFIRMED-STATIC] Two-phase occlusion culling inputs (previous/next visibility bitmasks
  plus HZB) for instanced parts and wall bricks; two brick LODs.
- [CONFIRMED-STATIC] Far grass rasterised in compute into a uint depth target, then resolved.
- [CONFIRMED-STATIC] Terrain heightmap + visual heightmap + rock mask; strokes rasterised on GPU.
- [CONFIRMED-STATIC] Per-domain edit history with replay systems and a replay command buffer.
- [INFERRED] About four shadow cascades. One GI candidate ray per half-res pixel per frame.
- [INFERRED] Undo is replay-based with incremental, per-wall/decorator regeneration.
## Not determined
Exact ray counts and reuse radii, cascade resolution, internal resolution of each pass beyond
"full vs half", denoiser kernel details, brick dimensions. These would need code reading,
which was out of scope.

## Compliance checklist, pass 2
- [x] Only static, read-only tools were used on the local install: `lipo -info`, `size`,
      `otool -L`, `nm` (count only), `strings`, and a throwaway Python parser that reads SPIR-V
      module headers (stage, workgroup size, debug names, bindings, image formats) and stops
      before the first function. No new tools were installed.
- [x] The game was not run, debugged, hooked or memory-inspected. No GPU frame capture.
- [x] No game file was copied or modified. Files were read in place.
- [x] All raw outputs (string dumps, crate list, module path list, reflection JSON and
      summary, the parser script) are only in `~/gouache_re_workspace/`, outside the repo.
- [x] No decompilation, no disassembly of functions, no shader instructions read.
- [x] Nothing from the binary is quoted in the repo: these four docs are prose summaries.
      Names that appear were already listed in pass 1 or are generic role descriptions.
- [x] No code, shader text, constant tables, assets or text transcribed; parameters are
      given only as rough ranges ("half res", "about four").

# Pass 3: building system (static, see BUILDING_SYSTEM.md)
## New claims
- [CONFIRMED-STATIC] Buildings are curves plus parameters; all parts are regenerated by the
  wall constructor, roof and decorator crates into sparse GPU instance buffers.
- [CONFIRMED-STATIC] Saved wall fields, style/material/structure/board/arch enums and
  normalised 0-1 roof parameters (from serde names).
- [CONFIRMED-STATIC] Wall-space (along-curve × height) layout; holes are reserved before bricks.
- [CONFIRMED-STATIC] Message-driven, per-feature regeneration (wall changed/deleted, recalculate
  bricks/holes/gable heights/plaster/arch frames/stairs).
- [CONFIRMED-STATIC] Path raster is sampled along walls during segmentation (path crossings).
- [CONFIRMED-STATIC] Freehand curves: RDP simplification then weighted smoothing.
- [INFERRED] Seeded randomness keeps regeneration stable; decorator rank comes from free space.
## Not determined
Schedule order, split scoring, arch height rules, tile simulation details, any dimension.

## Compliance checklist, pass 3
- [x] Static, read-only tools only: `nm` + `c++filt` (symbol names), `strings`, and `otool -tV`
      used solely to list which named functions each function calls, in order. Instruction
      bodies were not read or reconstructed; no pseudocode was produced or read.
- [x] REA `open_binary` was used (identity and SHA-256 only). Hopper decompilation was not
      used: its initial analysis exceeded REA's startup timeout.
- [x] The game was not run, debugged, hooked or memory-inspected. No game file was copied.
- [x] All raw outputs (strings, symbol lists, call lists, helper scripts) are only in
      `~/gouache_re_workspace/building/` and `~/gouache_re_workspace/scripts/`.
- [x] BUILDING_SYSTEM.md is prose: names appear only as role evidence; no code, constants,
      tables, shader text or assets are transcribed.

# Pass 4: decompilation of building functions (REA + Ghidra 12.1.4)
## Upgraded claims (see BUILDING_SYSTEM.md §16)
- [CONFIRMED-STATIC] Segment splits are chosen greedily by a terrain-dip score; long empty
  stretches get evenly spaced filler splits.
- [CONFIRMED-STATIC] Two wall-height modes (level top vs follow terrain); gable ends peak.
- [CONFIRMED-STATIC] Roof tile simulation is driven by per-frame roof height change.
- [CONFIRMED-STATIC] Message/data-flow order of the building systems (from system signatures).
## Compliance checklist, pass 4
- [x] Ghidra ran headless through REA on the local install, with an ephemeral project deleted
      on close; the binary was never modified. Six functions were decompiled for the Analyst.
- [x] Pseudocode is stored only in `~/gouache_re_workspace/building/pseudo/`, outside the repo.
- [x] The repo text describes behaviour at design level only: no pseudocode, no constants,
      thresholds, distances or formulas are transcribed ("short stretch", "target spacing").
- [x] The game was not run, debugged, hooked or memory-inspected.

## Rule change (ADR-011)
From pass 5 on, CLEANROOM docs may include Analyst-written `[SKETCH]` pseudocode (own structure and names,
no constants/addresses/decompiler text, under ~25 lines each). Raw decompiler output stays forbidden.

# Pass 5: BUILDING_SYSTEM.md rewrite (REA + Ghidra, ADR-011 sketches)
## New or changed claims
- [CONFIRMED-STATIC] Jittered stratified splits drive rows, bricks, tiles and skirt blocks.
- [CONFIRMED-STATIC] Row layout per band, frequency-modulated row-seam warp from a per-row hash,
  toothed row ends at open wall ends.
- [CONFIRMED-STATIC] Arch opening profile: flat top with steep fall-off; half-arch variant;
  piers kept at open wall ends.
- [CONFIRMED-STATIC] Skirt bands only on tall walls, about one storey apart.
- [CONFIRMED-STATIC] Decorator subtype is a lookup on type × surface × corner × flat roof ×
  half-dormer test. **Correction:** pass 3 said subtype came from free wall space; size is a
  separate rank whose derivation is still unknown.
## Compliance checklist, pass 5
- [x] About 14 more functions decompiled through REA + Ghidra; output only in the workspace.
- [x] 11 `[SKETCH]` blocks, each 4-12 lines, written fresh with own names; no constants,
      thresholds, addresses or decompiler text (checked by search for numerals and
      decompiler variable patterns). Tunables are named, with rough ranges only.
- [x] Raw decompiler output remains outside the repo; the REA session was closed.

# Pass 6: open points closed (REA + Ghidra)
- [CONFIRMED-STATIC] Decorator rank grows by merging same-type decorators (rank sum capped by
  a per-type maximum; only windows and arrow slits have several ranks).
- [CONFIRMED-STATIC] Arches are a per-wall player setting applied to every eligible span;
  path/water crossings create arches/gates/sewer grates; arch walker = equal arc-length stepper.
- [CONFIRMED-STATIC] Roof tiles: per non-gable side, jittered courses along the slope profile,
  jittered tiles across each course, ridge tiles separately; one GPU pass per frame moves tiles.
- [CONFIRMED-STATIC] Plaster: one grid patch per wall side, gable sides reach the roof peak.
- [CONFIRMED-STATIC] No named system sets; chained anonymous sets (run order = registration).
- [INFERRED] GPU tile motion and plaster displacement behaviour (shader bodies not read).
## Compliance checklist, pass 6
- [x] About 12 more functions decompiled via REA + Ghidra; output only in the workspace.
- [x] Shader bodies were not read; only the CPU dispatch side of the tile pass.
- [x] 3 new `[SKETCH]` blocks (merge proposal, equal-piece walker, roof side tiling) written
      fresh; no constants, addresses or decompiler text; scan for numerals/decompiler names clean.

## Rule change (ADR-012)
From pass 7 on, the Analyst may statically read shipped shaders (unpack `.precomp`, disassemble
SPIR-V) in the workspace. Output limits are unchanged: prose and ADR-011 sketches only; no shader
text, constants or instruction sequences in the repo; no GPU frame capture.

# Pass 7: shaders (ADR-012)
- [CONFIRMED-STATIC] Roof tiles are simulated per tile on the GPU as falling particles resting on
  the roof base: launched when the wall is raised, softer gravity near the ridge, per-tile
  staggered easing, tilt while rising; appear animation scales tiles in as a wave.
- [CONFIRMED-STATIC] Plaster: CPU grid with per-vertex edge distance and erosion; no vertex
  displacement; per-pixel cut-outs near holes/edges and where noise-based wear exceeds a
  threshold that rises with height.
## Compliance checklist, pass 7
- [x] spirv-tools and spirv-cross installed via Homebrew with the user's approval.
- [x] Shader modules unpacked and disassembled only under `~/gouache_re_workspace/shaders/`.
- [x] 2 new `[SKETCH]` blocks (tile simulation, plaster pixel) written fresh; no shader text,
      constants, thresholds or instruction sequences in the repo.
- [x] No GPU frame capture; the game was not run.

# Pass 8: remaining building shaders (ADR-012)
- [CONFIRMED-STATIC] Arch openings, foundation lines and wooden-wall window openings are cut
  per pixel on the GPU (brick arch line, foundation clip, plank window-cut SDF lists).
- [CONFIRMED-STATIC] Brick vertex shader: quarter-turn variation, jutting bricks, tapered arch
  stones, row-wave bending from corner offsets, 3D noise lumpiness.
- [CONFIRMED-STATIC] Brick LOD by projected pixel size; LOD1 = box with SDF ray-march.
- [CONFIRMED-STATIC] Generic GPU cull-and-bucket with per-mesh histograms for all other parts.
- [CONFIRMED-STATIC] Gable planks clamped to slope lines; curved half-timber bent along arcs;
  gothic window bricks skinned on three bones; building footprint mask with eased second channel.
## Compliance checklist, pass 8
- [x] About 30 more shader modules unpacked and disassembled only under
      `~/gouache_re_workspace/shaders/v2/`; summaries in `~/gouache_re_workspace/shaders/`.
- [x] 1 new `[SKETCH]` block (brick vertex/pixel/LOD) written fresh; no shader text, constants,
      thresholds or instruction sequences in the repo.

# Pass 9: nature systems (NATURE_SYSTEMS.md; symbols, system signatures, shaders)
- [CONFIRMED-STATIC] World is a stack of 2D masks + terrain stroke list; CPU rasters uploaded.
- [CONFIRMED-STATIC] Terrain stroke rasteriser: slope-limited mounds from steepness, noisy edges,
  stroke-index image, rock channel from slope, water basin carving, background blend at the edge.
- [CONFIRMED-STATIC] Path masks contracted along slopes; dirt/cobble visual; pebbles; stepping
  stones where paths cross water.
- [CONFIRMED-STATIC] GPU spawners (grid + jitter + mask tests) for bushes, flowers, reeds,
  lilypads, pebbles; marching-squares garden borders; vegetation around buildings.
- [CONFIRMED-STATIC] Grass: removal mask, exemplars, near blades, far visibility-buffer splats.
- [CONFIRMED-STATIC] Tree canopy flowers by noise, see-through camera cone; ivy grows in wall
  coordinates avoiding holes; shared critter steering framework.
## Compliance checklist, pass 9
- [x] About 60 nature shader modules unpacked/disassembled only in the workspace.
- [x] 5 `[SKETCH]` blocks written fresh; no shader text, constants or thresholds in the repo.
- [x] No CPU decompilation output, binary strings or analysis databases in the repo.

# Pass 10: lighting and day/night (LIGHTING_AND_TIME.md)
- [CONFIRMED-STATIC] Day/night = ~15 art-directed keyframes (sun/moon tints, sky low/high, fog,
  ground fog, speed bias) blended by time; clock speed scaled by the keyframe speed bias; sun
  direction from a solar-position routine (date + latitude); sun/moon swap of the shadow light.
- [CONFIRMED-STATIC] Two fake fill lights in all lighting and GI shaders; GPU-fitted cascades;
  temporal screen shadows with histogram feeding exposure; ReSTIR half-res GI with sky
  visibility volume; light grid + reservoir lanterns; Tony McMapface tonemap, grading, lens, ICC.
## Compliance checklist, pass 10
- [x] TOD and grading data files: key names and keyframe count only, no values.
- [x] Three small CPU functions decompiled (TOD system, loader, snapshot blend); 52 shader modules
      disassembled; all raw output in the workspace.
- [x] 3 `[SKETCH]` blocks written fresh; no constants, curves or shader text in the repo.

# Pass 11: materials, engine architecture, budgets, saves
- [CONFIRMED-STATIC] Semantic colour library (~40 named colours) hot-reloaded; player palette of
  37 colours; per-family colour-variation texture arrays indexed by palette id; shared detail maps
  (normals, mortar, wood roughness/edge damage, tile damage, stone-floor height/normal/roughness/
  seed); theme textures for nature only (MATERIALS.md).
- [CONFIRMED-STATIC] GpuWorld per-kind growable instance pools, mesh atlas with compaction,
  sparse and dirty-range-flushed buffers, per-frame compiled render graph with parallel recording,
  transient pool and temporal state; bindless handle table (ENGINE_ARCHITECTURE.md).
- [CONFIRMED-STATIC] Budgets (rounded): ~1k² plant-species raster (~8 texels/m), instance pools
  start at a few thousand, far-grass splat buffers tens of MB.
- [CONFIRMED-STATIC] Saves = linear edit chain + resolved snapshots; undo by snapshot + replay
  with instant animations; crash-recovery load options; input recording (SAVE_AND_HISTORY.md).
## Compliance checklist, pass 11
- [x] Palette and theme manifests: key names and counts only. No save file contents read.
- [x] Sizes reported rounded ("about", "a few"), no exact constants; no shader text or pseudocode.
- [x] Five small CPU functions decompiled for budgets; raw output only in the workspace.

# Pass 12: rocks on steep terrain (ROCKS_ON_SLOPES.md)
- [CONFIRMED-STATIC] Flat pre-fractured cell layer (~600 cells, ~50k triangles, watertight) draped
  on the heightmap by a per-triangle compute pass; cull by rock mask; per-cell hash for cracks and
  extrusion; extrusion along terrain normal with border-ring pull-in; paths suppress, shore dip.
- [CONFIRMED-STATIC] Rock mask channels: slope (height gradient), cliff band of steep strokes with
  noise, steepness boost, stroke edge distance; CPU read-back for placement.
- [CONFIRMED-STATIC] Rock shading: triplanar, per-cell offset, rim accents from barycentrics and
  neighbour top flags, winter snow tint.
## Compliance checklist, pass 12
- [x] Rock data file: key names, counts and rounded geometry statistics only; no values copied.
- [x] Shaders read in the workspace only; 3 `[SKETCH]` blocks written fresh, no constants.

# Pass 13: brick shape (BRICK_SHAPE.md)
- [CONFIRMED-STATIC] One shared brick mesh: unit cube with irregular, asymmetric chamfers (~300
  triangles, flat-shaded, per-vertex bevel flag); per-instance basis tangent × length (+ overlap),
  up × row height, normal × depth; chord orientation on curves; min-size and no-sliver rules;
  horizontal splitting near holes; half-float basis + full-precision origin.
- [CONFIRMED-STATIC] Vertex stage: seeded orientation variants, arch wedge taper, jut, world-space
  horizontal bulge noise, row-wave bend; pixel stage arch/foundation clipping.
- [CONFIRMED-STATIC] Far LOD: brick SDF grid + normal cubemap generated at startup from the mesh;
  half-cube proxy with fixed-step march and corrected depth.
## Compliance checklist, pass 13
- [x] Brick mesh asset: attribute names, counts and rounded statistics only; no vertex data copied.
- [x] Three CPU functions decompiled and shaders read in the workspace only; 3 `[SKETCH]` blocks
      written fresh with no constants.
