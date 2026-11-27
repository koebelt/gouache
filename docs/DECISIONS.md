# Architecture Decision Records

Format: context → decision → consequences. Status: accepted / proposed / superseded.
Hard decisions from MASTER_SPEC §3 are not repeated here and are not reopened.

## ADR-001 Bevy ↔ renderer integration: own the surface (accepted; spike done 2026-11-17, fallback taken)
**Context.** §3 requires Bevy for ECS/windowing/input and our own wgpu pipeline (no Bevy PBR). Bevy 0.20.1
pins its own wgpu; crates.io has wgpu 30.0.2.
**Decision.** `gouache_render` is a pure-wgpu library (wgpu 30.0.2) taking a `GpuContext`
(instance/adapter/device/queue) and rendering to its own textures. `gouache_cli` uses it with **no Bevy at all**
(fast headless, deterministic). The editor uses Bevy for ECS, scheduling, winit windowing and input only
(`bevy_render` disabled) and creates its own `wgpu::Surface` from the window's raw handles.
**Why.** Decouples our wgpu version from Bevy's release cadence; no extract/render-world overhead;
identical code path headless and windowed. Keeping `bevy_render` for plumbing would tie us to its wgpu
and its render graph, and gains little.
**Consequences.** bevy_egui (which needs bevy_render) is unavailable → dev panels use `egui` + `egui-wgpu`
directly (pinned to a wgpu-30-compatible release). Risk to verify in the spike: raw-handle access for the
Bevy window without `bevy_render`. Fallback: plain winit app with `bevy_ecs` + `bevy_app` only.
**Spike result (2026-11-17).** `bevy_winit` without `bevy_render` does insert `RawHandleWrapper`, but borrowing it as
a window handle needs `RawHandleWrapper::get_handle()`, which is `unsafe` (banned by CLAUDE.md), and the winit window
itself is only reachable as a borrow, so there is no safe `Surface<'static>`. **Fallback taken:** `gouache_editor`
owns the winit 0.30 event loop and `Arc<Window>` (safe `'static` surface), presents the renderer output with a blit
pass, and uses `bevy_ecs` (`World` + `Schedule`) for state and systems; window input is fed into ECS resources (orbit
camera system). Bevy's window/input plugins are not used; egui dev panels will use `egui-winit` + `egui-wgpu`.
winit is built without `wayland-csd-adwaita` (unmaintained font parser, RUSTSEC-2026-0192), so decoration-less Wayland
compositors show no title bar. Smoke test: `GOUACHE_EDITOR_EXIT_AFTER=N gouache_editor` (auto-orbit, prints timing):
2560x1440 at ~12 ms/frame on the M5 Pro (vsync).

## ADR-002 Deferred G-buffer + compute lighting/post
**Decision.** Thin G-buffer (albedo sRGB8 + baked AO; normal RGBA16F + translucency; Depth32F reversed-Z)
then compute passes for SSAO, lighting, TAA and tonemap.
**Why.** GI, AO and translucency are all screen-space resolves over the same data; compute avoids
render-target format quirks across Metal/Vulkan/DX12 (storage textures restricted to core formats).

## ADR-003 GI baseline: probe grid traced against a CPU-built SDF volume (DDGI-lite)
**Context.** §3: real-time diffuse GI, compute only (no HW RT, Metal). kajiya (Tiny Glade's lineage) uses
HW-RT ReSTIR + an irradiance cache of 12 camera-aligned 32³ clipmap cascades with L1 SH output (see STUDY/RENDERING.md).
**Decision (Phase 0/G1).** World-space probe grid (2 m spacing over the diorama, L1 SH irradiance, validity flag),
updated round-robin each frame (16k probes × 64 rays). Rays sphere-trace an R16F signed distance volume
(0.5 m voxels) + RGBA8 albedo volume, built on the CPU (heightfield columns solid; meshes surface-rasterised;
interior by flood fill; exact separable EDT). Hits are lit by the sun via the shadow map plus last frame's
probes (infinite bounces), misses take sky SH. Lighting interpolates 8 probes with normal-offset, facing
and validity weights; SSAO + bent normal and baked AO modulate it.
**Evolution path.** (1) GPU voxelisation + JFA so edits update the volume live (needed by G2 terrain brushes);
(2) camera-centred clipmap cascades (G11); (3) per-probe depth moments (DDGI visibility) against leaks;
(4) screen-space near-field GI / ReSTIR resampling for contact bounce detail.
**Measured.** Volume build 110 ms for 241×48×241 voxels (release, M5 Pro). 48 accumulated frames at 1280×720: 180 ms.

## ADR-004 Shaders: WGSL from disk with `#import`, naga-validated, hot reload by mtime
**Decision.** `ShaderLibrary` inlines `#import "x.wgsl"` once, validates with naga before creating modules
(errors carry file context instead of device panics), and polls mtimes for hot reload (no `notify`: its
current release is an RC). Packaged builds will embed `assets/shaders` (decided at G10).

## ADR-005 Tonemap: AgX (polynomial fit) + small grade
**Decision.** AgX base handles bright warm skies and sunlit plaster without hue skews into
yellow/cyan that ACES fits produce. Contrast/saturation are look parameters tuned via the match loop.

## ADR-006 Sun shadows: single 4096² orthographic map + PCSS for the Glade
**Decision.** The 150 m diorama fits one map (~4 cm texels). PCSS: 12-tap blocker search, 16-tap Vogel PCF with
penumbra ∝ blocker distance × tan(sun radius) × artistic softness, rotated per frame and accumulated.
**Later.** SDSM-style fitting (Tiny Glade 1.16 does this per its patch notes) and cascades for the
2 m close-up camera and Phase 2.

## ADR-007 Phase 0.4 / 0.5 (observation and clean-room analysis)
**Context.** Tiny Glade is installed on this machine. 0.4 needs screen capture/computer-use driving the game;
0.5 needs a *separate* Analyst session whose output only reaches the Implementer as prose.
**Decision.** This (Implementer) session does neither. 0.5 would break the clean-room separation if done
here, so it is deferred until the user starts a dedicated Analyst session. 0.4 is listed in `docs/STUDY/OPEN_QUESTIONS.md` with the exact capture list;
it needs a session with screen-capture tools. Until then, the three supplied references + public sources are used.

## ADR-008 CI: GitHub Actions, 3 OS, Linux via lavapipe
**Decision.** `.github/workflows/ci.yml`: fmt, clippy -D warnings, tests on ubuntu/windows/macos; Linux installs
Mesa lavapipe for headless GPU smoke tests; cargo-deny. **Status:** the repo has no remote, so 3-OS green
cannot be verified yet; this needs the user (create a GitHub repo/remote). Tracked in PROGRESS.

## ADR-009 Match-loop measurement rules
1. **Dither-free statistics:** metrics run on half-resolution images (triangle filter). Ref 01 is an 8-bit palette
   dither; at full resolution its edge density/local contrast/spectrum measured dither noise (0.43 edge density).
2. **Per-region gating metrics:** a region may list `checks`; G1 lighting regions gate on colour/value metrics
   (palette ΔE, L/chroma/hue histograms, shadow/light ratio, warm/cool separation). Texture metrics stay reported
   ("x (info)") until the gate that builds that texture (grass blades G3, stones G7…).
3. **`ours_rect`:** when block-level composition cannot put the *same subject* at identical pixels (e.g. a cast
   shadow on grass), the region names a rect in our frame isolating that same subject. Allowed only for the same
   subject type; it must never be a cherry-picked patch, and it is removed once the scene is rebuilt with tools (G9).

## ADR-010 GI direction after the GPC 2024 talk (proposed, implement after G1 review)
**Context.** docs/STUDY/TALK_GPC2024.md: Tiny Glade rejected DDGI (density, leaks, ghosting on resize) and ships
quarter-res brute-force hemisphere rays (screen march → software trace fallback), L1 SH, ReBLUR-style denoiser with
GTAO guidance. Our G1 iterations show the same DDGI weaknesses (flat, leaky contact bounce).
**Decision.** Move primary diffuse GI to screen-space-first quarter-res rays with SDF-volume fallback, L1 SH, recurrent
spatiotemporal denoiser; keep the probe grid as the radiance source for off-screen hits. Also adopt: shadow TAA
(variance clip in shadow space), contact shadows, artist-directed sky gradients instead of the physical atmosphere.
**Status.** Accepted and implemented (2026-11-16, user: "proceed to the next steps"). `GiMode::Screen` is the default;
`GOUACHE_GI=probes` keeps the ADR-003 path for A/B. Implementation (first version, simpler than shipped TG):
- `ssgi_trace` (half res): 1 cosine ray/pixel/frame; screen march (20 exponential steps, ≤14 m, thickness test,
  back-face reject) whose hits read **last frame's lit radiance** (written by `lighting` before haze), else SDF
  sphere-trace shaded with sun + probe irradiance + fill lights, else sky gradient.
- `ssgi_temporal`: reprojection + clip-depth disocclusion test, history length in alpha (still = true average).
- `ssgi_filter`: 3 à-trous passes (1, 2, 4), depth-plane + normal weights, fading as history grows.
- `lighting`: joint-bilateral upsample replaces the probe lookup; SSAO still multiplies (revisit with GTAO).
**Not yet:** ReSTIR temporal/spatial reservoir reuse, variance-guided filtering, sky-visibility volume, moving-camera
stability test (§12 shimmer metric). Cost: ~+3 ms/frame at 1080p on M5 Pro. Evidence: docs/shots/g1/gi_probes_vs_screen.png.

## ADR-011 Clean-room output may include Analyst-written algorithm sketches (amends MASTER_SPEC §0.5)
**Context.** Prose-only findings (docs/STUDY/CLEANROOM/) are too vague for some algorithms (e.g. wall-path
segmentation, wall-height modes). The user approved (2026-11-16) allowing pseudocode, limited to sketches the
Analyst writes fresh; raw decompiler output stays forbidden to keep the clean-room separation defensible.
**Decision.** CLEANROOM docs may contain short pseudocode sketches when all of these hold:
1. Written by the Analyst from their understanding, in their own structure and naming; never pasted, lightly
   edited or line-by-line translated from decompiler output.
2. No addresses, decompiler variable names, symbol-mangled names, magic constants, thresholds, table data or
   shader code. Tunables appear as named parameters with at most a rough range ("a few metres").
3. Describes the algorithm's steps and data flow, not the original control flow (no copied branch/loop shape,
   error paths or bounds checks); each sketch is under ~25 lines and tagged `[SKETCH]` with the evidence tag.
4. Raw decompiler output, binary strings and analysis databases remain outside the repo
   (`~/gouache_re_workspace/`), and the Implementer still never reads them.
**Status.** Accepted. MASTER_SPEC §0.5 is not edited (per CLAUDE.md); this ADR records the deviation.

## ADR-012 Analyst may read shipped shaders (amends MASTER_SPEC §0.5 and ADR-011)
**Context.** Pass 6 left GPU-side behaviour (roof-tile motion, plaster displacement, etc.) as `[I]`
because shader bodies were out of scope; only SPIR-V metadata could be read. The user approved
(2026-11-16) letting the Analyst read shader code, with the same output limits as CPU decompilation.
**Decision.** The Analyst may statically read the shaders shipped in the local install
(`compiled-shaders/`): unpack `.precomp` blobs and disassemble/decompile SPIR-V (e.g. `spirv-dis`,
`spirv-cross`), working only in `~/gouache_re_workspace/`. Unchanged limits:
1. Nothing shader-derived is committed except Analyst-written prose and ADR-011 `[SKETCH]` pseudocode
   (own structure and names, no constants, thresholds, lookup tables, instruction sequences or
   GLSL/HLSL/WGSL text, under ~25 lines).
2. No GPU frame capture, runtime hooking or extraction from the running game (still forbidden).
3. Disassembled/decompiled shader text never enters the repo and is never shown to the Implementer.
4. Installing a SPIR-V tool requires the user's approval first.
**Status.** Accepted. MASTER_SPEC §0.5 is not edited (per CLAUDE.md); this ADR records the deviation.

## ADR-013 Art-directed sky gradient; contrast pivots on mid grey (accepted)
**Context.** CLEANROOM LIGHTING_AND_TIME §1-2, 7: Tiny Glade's sky and ambient come from hand-authored keyframe colours
(sky low/high, sun tint) blended by time of day; only the sun direction is astronomical. Our physical
Rayleigh/Mie sky gave a grey void at the frame edge and could not be art-directed. Separately, `grade()` applied
`pow(c, contrast)` to display values, which darkened the whole image rather than adding contrast.
**Decision.** (1) `Look.sky_low` / `Look.sky_high` (sRGB) define a gradient sky with a warm sun halo; it feeds the
visible sky, the sky SH ambient and GI ray misses (scale constant `SKY_ART_SCALE` keeps sun/sky balance). (2) Aerial
haze uses the horizon colour along the view, and sky below/near the horizon *is* the haze colour, so the diorama edge
fades into a seamless backdrop. (3) Contrast is a log-space pivot on 0.18 applied to luminance. The physical
atmosphere stays only for sun transmittance (sun colour) until the TOD keyframe sequence replaces it.
**TOD (implemented 2026-11-16).** `gouache_world::tod`: `TodSequence` keyframes (sun/moon tint, sky low/high, haze,
speed bias, exposure stops; our own art values, blended in linear light with smoothstep), `solar_position` (declination +
hour angle, unit-tested against equinox/solstice), moon swap at sun elevation −4° with both lights faded to zero at the
handover. `Look.time: Option<TimeOfDay>` + `Look::resolved()`; the renderer resolves per frame. The primary-light fade is
applied to the tint (not `sun_intensity`) so sky/ambient stay lit through twilight; fill lights follow the primary light.
Not yet: ground fog, per-theme grading, moon disc/stars. Evidence: docs/shots/g1/tod_sweep.png (`shot --tod t`).

## ADR-014 Editor dev panel: egui 0.37 with a system font loaded at runtime (accepted)
**Context.** Brushes were keyboard-only and undiscoverable (user feedback, 2026-11-17). ADR-001 chose egui +
egui-wgpu + egui-winit for dev panels. egui 0.37's bundled fonts (`default_fonts`) are OFL-1.1 / Ubuntu-font-1.0
licensed files: a licensing decision (spec §13) and imported assets.
**Decision.** egui 0.37 / egui-wgpu 0.37 (wgpu 30) / egui-winit 0.37 (no default features: no clipboard, browser or
winit CSD deps). The panel loads a font already installed on the OS at runtime (macOS Arial/Verdana, Linux DejaVu/
Noto, Windows Segoe/Arial); nothing is bundled or redistributed, `cargo deny` stays clean. The player-facing UI
(procedural icon bar, §8) remains separate work for G8/G9.
**Gotchas.** `RendererOptions::default()` has `msaa_samples: 0`, which silently draws nothing → set 1. Texture deltas
from frames that were never painted must be carried forward (egui sends the font atlas once).

## ADR-015 Automatic rock slabs: generated Voronoi layer + CPU mask + GPU drape (accepted, 2026-11-17)
**Context.** Steep terrain should break into stone slabs, live while sculpting, with paths cutting rock and rocky water
banks. Design source: docs/STUDY/CLEANROOM/ROCKS_ON_SLOPES.md (prose + sketches only, ADR-011/012).
**Decision.**
1. *Rock mask* in `gouache_procgen::rocks` (CPU): slope (soft threshold on the height gradient), cliff (a per-sample
   layer written by raise/flatten/terrace dabs with `rockiness`, so stroke replay reproduces it), fBm breakup that only
   modulates existing rock (flat ground is exactly 0), paths win (×(1−path)), outward shore band near the water level.
   Paths and water are minimal scene intents (`SceneDoc.features`: polyline+width, disc+level) until the path tool and
   G5 exist. Mask parameters live in the scene (`TerrainSpec.rocks`) because placement queries depend on them.
2. *Cell layer* in `gouache_procgen::rock_layer`: Bridson Poisson sites (PCG32 seeded by hash(tile, "rocks")),
   Voronoi by f64 half-plane clipping, vertices welded (ordered maps) so interior edges are shared exactly; per cell a
   centroid fan + mid ring (dome) + inset border band; per-vertex rest XZ, cell, ring/corner/mid/centre flags, unit
   direction to centroid; per-triangle top flag + 3 neighbours. Unit-tested watertight, deterministic, sized.
3. *Drape* (`rocks_drape.wgsl`, 64 threads, one per triangle) writes the engine `Vertex` layout so the existing shadow
   pass and G-buffer vertex stage draw it; culled triangles are degenerate (not NaN). Rock material `fs_rock`:
   solid 3D procedural grain + strata, per-cell jitter, rim accents from barycentrics + neighbour top flags, dust on
   upward faces; lit by the normal pipeline (PCSS, GTAO, SSGI). Render tunables in `Look.rocks`.
**Deviations from the guide (and the brief).**
- *No GPU twin of the mask:* the CPU mask is authoritative and uploaded (full at load, dirty rectangles while
  sculpting). A WGSL re-implementation would need our fBm bit-for-bit or rendered rocks and `is_rock` queries would
  disagree at noisy edges; at 601² the CPU cost is ~20 ms full / ~1-2 ms per sculpt frame.
- *Per-cell selection on the CPU* (`RockLayer::cell_weights`): a cell is a stone with probability
  `coverage × smoothstep(rock at centroid)`, and kept cells extrude with one strength (≥ a visible minimum). The guide
  culls per triangle; per-cell selection gives scattered slabs with grass between them on partly rocky ground (blind
  critic round 1: "paved turtle shell") and whole slabs without torn edges.
- *Dome profile + corner fillet* (apex > mid ring > rim; corners pulled toward the centroid) instead of flat plates.
- *Solid 3D noise instead of triplanar texture sampling* (procedural: nothing to project, no stretching).
- *Rocks are not in the GI SDF volume* (screen-space GI sees them). *Layer limited to the glade* (`extent`, 90 m).
- *Ground under rock keeps its ground colour* (light gravel tint); a dark crevice tint read as grout (critic).
**Consumers.** `TerrainQuery::is_rock` (gouache_world) for placement rules; grass/plant/pebble/tree spawners do not
exist yet (G3/G4) and must call it — tracked in PROGRESS. **Cost.** Drape 0.14 ms for 187k triangles (BENCH.md).

**Amendment (2026-11-17, user feedback).** "Steep surfaces should *be* rocky, automatically — not a parameter." Removed
the per-stroke `rockiness`, the cliff channel and the editor slider. The mask is now purely slope-based: ground steeper
than `rock_angle_deg` (35°, soft edge ±3°, boundary wobbled ±3° by noise so it never follows a contour) is rock, plus
water banks; paths still win. Cell selection is deterministic — every cell whose centroid is on rock becomes a slab —
so steep surfaces are fully slabbed (the random coverage/cluster selection from critic round 2 is gone), the ground
under rock takes the rock colour, and the downhill squash is half-strength so slabs tile into a continuous face.

**Amendment 2 (2026-11-17, user close-up reference).** Steep ground is one rock *mass*, not stones on a painted slope:
3.2 m cells, ring 8 % of the cell, no downhill squash (elongated slabs are the look), thick faceted plates, crack
ground dark stone, per-vertex taper at the rock boundary (base slabs dive into the ground).


**Amendment 3 / revision 3 (2026-11-17, user feedback: "still gaps, too geometric, one tall rock on very steep
faces, missing pieces at the base, everything brown should be rock").** The cell layer is gone (`rock_layer.rs`
deleted, no `cell_size`/`ring_fraction`). The rock surface is now a *displaced grid*: one compute invocation per
vertex samples the terrain and pushes it along the (texel-interpolated, continuous) terrain normal by
`thick·profile − crack·(1 − profile)`, where rocks are cells of a domain-warped anisotropic **3D** Voronoi in world
space (5 m wide × 2.6 m tall) and `profile` is a smoothstep of F2 − F1 over the rim width. Consequences: no gaps by
construction (one continuous surface); outlines are wavy; a taller cliff crosses more vertical cells, so it gets
proportionally more rocks; the displacement follows the mask with a margin and sinks under the terrain outside it,
so every rock-tinted patch is covered and the base never ends in a missing piece.
Sampling rules found on the way (each caused visible teeth): Voronoi distances measured in *cell space* (a 3×3×3
search in metres misses the nearest seed of squashed cells); terrain normal interpolated between texel normals
(differencing bilinear heights jumps at cell edges); rim never narrower than ~5 samples along the surface
(`10·spacing/n.y`); one triangle diagonal everywhere (alternating diagonals zigzag along rims). This needs ~6 vertices
per terrain cell, so the grid is *sparse*: 4 m tiles (16 cells × 6) allocated only where the mask has rock (CPU
mirror of the mask amount decides; recomputed on every live mask upload), one indexed draw per tile.
Look defaults are not serialized while unchanged (`Look.rocks` skipped at default) so scenes do not freeze calibration.

**Amendment 4 (2026-11-17, critic round 3: "pillow cobbles, grout joints, too many cells").** Rocks are *flat
slabs*: each Voronoi rock is a plane through a point `thick` above the terrain at the rock's anchor (its seed slid
onto the terrain along the local tangent plane), facing the terrain normal there, randomly tilted (`tilt`) and
steepened (`steepen`: upper edges stand proud as ledges); the plane is kept between 0.4·min and 1.4·max thickness
(no holes, no fins). Edges are a chamfer (smooth-min with the plane) down to a joint whose width varies by noise
(`gap`: mostly hairline, wider clefts in places). Cells are larger (6.5 × 3.2 m) and additively weighted
(`size_jitter`). A rock is kept whole when its anchor is on rock (no slivers cut by the mask), except where the mask
is exactly zero, so rocks dive into the ground at the foot rather than spreading skirts. Rock heights interpolate on
the terrain mesh's own triangles, and the mask is filtered over ±1.25 cells (bilinear mask kinks made stair-steps
at the foot).

**Amendment 5 (2026-11-17, critic round 4: "joints run in rows like a dry-stone wall").** Rock cells are taller
than wide (4 × 6 m), so steep faces fracture into columns with long down-face joints, as in the reference. The drape
is two passes: positions over tiles padded by a one-vertex apron (`rocks_drape.wgsl`), then normals by central
differences of the stored neighbours plus colour (`rocks_normals.wgsl`); shared definitions in `rocks_common.wgsl`.
One surface evaluation per vertex instead of five: 3.65 → 0.75 ms per re-drape. A lighter crack-ground tone was tried
and reverted (read as grout, critic round 5).

**Amendment 6 (2026-11-17, critic round 5: "grout, not cracks; brown blobs where joints meet").** The joint is
measured as the distance to the nearest *bisector* (second pass over the neighbours), not F2 − F1. F2 − F1 never
exceeds the distance between two seeds, so two close seeds turned the region between them into a wide joint (the
blobs). The size weighting is off by default (`size_jitter` 0): its linear bisector shift squeezes thin sliver cells
whose whole interior is chamfer. Crack depth stays shallow (a deeper crack widens the visible joint, because the joint
is where the rock surface dips under the ground). Paths cut rock only where the path mask passes 0.35 (the filtered
falloff was sinking rocks beside the trodden strip). The lump noise is added before the thickness clamp. Drape
1.3 ms per re-drape (two Voronoi passes).

**Amendment 7 (2026-11-17, user: "generally larger rocks, more dings, rocks closer together / merging so the ground
never shows").** Cells 7 × 10 m. `crack_depth` is now −0.05: the joint floor stays 5 cm *above* the ground, so
neighbouring rocks merge into one mass and the ground never shows between them; the crack reads through the AO of
the drape's joint profile (pass 2, 0.2 at the joint), joint width 0-10 cm. The user picked this state (LOOKDEV
"big_v2") over darker albedo-shaded joints. Faces get dings (`dings`: two-octave dents/bumps plus ridged-noise fracture creases,
faded out toward the chamfer) and chipped outlines (`edge_chip`: two-octave wobble of the boundary distance).

**Amendment 8 (2026-11-17, user: "staircase effect on the edges of some rocks").** Three aliasing sources, found with
zoomed lit/normal/shadow/AO crops: (1) per-rock albedo interpolated across triangles spanning two rocks zigzagged
along every joint → the tone jitter fades to the base colour at the joint; (2) the rock foot followed the bilinear
(per-cell kinked) mask → a separable (1,2,1) filter of bilinear taps 1.25 cells apart (smooth) for the point's mask;
(3) the V at the joint bottom was a kink between samples → rounded over ~3 samples (smooth max). The normal pass also
writes the index buffer: each quad takes its shorter 3D diagonal. Joint floor 10 cm above the ground (5 cm let concave
spots dip under it: dark slivers). Tried and reverted: a filtered displacement normal (no visible gain, drape 2.5 ms).
Drape 1.58 ms.

## ADR-016 G2 brushes as replayed intent: ramp, pond, paint; animated undo; terrain conform hooks (accepted, 2026-11-17)
**Context.** MASTER_SPEC G2 lists ramp/slope between two points, pit/pond carve, a paintable material brush, animated
undo and conform hooks for future buildings and grass.
**Decision.**
1. All brushes stay *stroke intent* replayed in order (`SceneDoc.terrain_edits`), so save/load, undo and determinism
   need nothing new. `Ramp { from, to }` (x, h, z ends; dabs along the segment) pulls ground onto the line with the
   flatten/terrace capped weight; the editor re-applies it from the stroke snapshot as the end follows the cursor
   (`Heightfield::restore_stroke`), and scripts sample the end heights from the terrain like the editor.
   `Pond { floor, water }` lowers only, to a flat floor, and registers water discs every half radius along the stroke
   (`stroke_water`): rocky banks come from the existing water feature (ADR-015). `Paint { material }` writes a
   per-sample layer (`Heightfield::paint`, [dirt, sand, mud], grass erases, layers sum ≤ 1); colouring blends it over
   the automatic rules, rock and paths still win (rock is never painted: the 35° rule stays automatic).
2. Undo/redo ease the changed rectangle from the old to the replayed heights over 0.3 s (editor only; the document is
   replaced at once); colour-only changes apply immediately.
3. Conform hooks (`gouache_procgen::conform`): `Footprint` (oriented rectangle, `sdf`, `coverage`),
   `Heightfield::footprint_height` and `conform` (exact pad + smootherstep skirt). Primitives opt in with
   `conform: <skirt m>`; pads are applied in `scene_build::terrain` after the strokes, and the editor replays after
   each stroke when pads exist. `TerrainQuery::pad_coverage` is the grass-flattening / scatter-exclusion query for G3.
**Consequences.** Water is still only a mask feature (no surface until G5). Pads use the mean ground under the
footprint; a building tool (G7) may pass its own target height.

## ADR-017 Grass: CPU grass field + per-frame GPU blade spawn + indirect draw into the G-buffer (accepted, 2026-11-17)
**Context.** G3 asks for dense, soft, wind-animated grass that follows the world rules, with stable placement and a
bounded cost at any zoom. Research: docs/STUDY/NATURE.md (Ghost of Tsushima, Horizon, BotW, our clean-room study §7).
**Decision.**
1. *Where grass grows is CPU truth* (`gouache_procgen::grass`): per terrain sample a density (removed by rock past
   the 35° mask edge, paths, water, shore bands, painted dirt/sand/mud, building pads) and a tint (the terrain colour).
   `TerrainSpec.grass_field` holds the rules; `TerrainQuery::grass` reads the same field. Uploaded as an
   Rgba8UnormSrgb texture (tint + density) plus heights; live sculpting/painting re-derives dirty rectangles (grown by
   the vertex stencil reach, since the tint uses curvature).
2. *Blades are generated every frame on the GPU* (`grass_spawn.wgsl`): a world-anchored jittered grid around the
   camera focus, hashed per world cell (no swimming), keep probability = density × distance LOD, Voronoi clumps
   (1.6 m) for height/tone/facing, frustum cull, atomic append → `draw_indirect` (core WebGPU, Metal-safe). Spacing,
   radius and blade width scale with the focus distance (zoomed-out views keep a bounded count, bolder blades).
3. *Blades render into the G-buffer* (`grass.wgsl`): a 7-vertex strip per instance (3 segments + tip), lean + wind
   (gusts + flutter, tips bend most), half-facing the camera, shading normal mostly up (soft field read), root-to-tip
   gradient over the ground tint, root AO, translucency 0.6. Deferred lighting, shadows (received) and GI apply.
4. Look calibration in `Look.grass` (`GrassLook`), not serialized while at defaults. Wind time freezes while frames
   accumulate (sharp still shots).
**Not yet.** Blades do not cast sun shadows; no motion vectors (TAA reprojects camera motion only); no far splats
(beyond the LOD end the terrain colour carries); flowers, trample/push texture and the density brush come next.

## ADR-018 One wind field for all foliage (accepted, 2026-11-17)
**Context.** User: "add a wind system to the foliage". Grass had its own ad-hoc sway; flowers had another.
**Decision.** `Look.wind` (`WindLook`: direction, strength, gustiness, gust size, gust speed, flutter) is a scene-level
look value, edited live in the editor's Wind panel and saved with the scene. One WGSL function, `wind_at(xz, seed,
stiffness)` in grass_common.wgsl, returns the horizontal bend of a plant's top plus the local gust intensity: a steady
lean, gust fronts travelling downwind (a sine pulse along the wind direction, made wavy and patchy by drifting noise),
and a per-plant flutter that grows inside gusts. Grass bends fully (stiffness 0) and brightens under gusts (laid-over
blades show their lit side: light waves roll across the field); flower stems bend at the top (stiffness 0.25), their
heads nod with the stem. Bushes and trees (G4) will call the same function with higher stiffness. The wind clock
advances on non-still frames; the editor keeps animating while there is wind (`strength > 0`), CLI shots freeze it
(`GOUACHE_WIND_TIME` picks a moment). **Not yet:** no motion vectors for wind motion (TAA reprojects the camera only),
so fast gusts soften a little under TAA.

## ADR-019 Near shadow cascade; foliage shadow casting; zoom LOD on nested world grids (accepted, 2026-11-17)
**Context.** User: "grass and flowers don't have shadows; weird artefacts when zooming in and out".
**Findings.** (1) The single 4096² sun map covers the whole 212 m scene (5 cm texels, a blade's width); blades faced
the camera, so from the sun they were often edge-on; the PCSS depth tolerances were fixed fractions of a 424 m depth
range (20 cm: blades never counted as blockers) and the foliage normal offset lifted every lookup above the
neighbouring blades. A debug render with casters lifted 3 m proved the casters reached the map. (2) Zooming changed
the spawn spacing continuously (`spacing × zoom`), so every zoom step re-hashed a different blade/flower set: the
meadow rearranged itself (docs/shots/g3/zoom_reshuffle_fix.png, top row).
**Decision.** (1) A second shadow map (near cascade, 4096²) around the camera focus, radius 0.75 × focus distance in
√2 steps (8-45 m), its centre snapped to whole texels in light space; rendered with the same shaders through a copy
of the frame uniforms; lighting blends near→scene cascade at the near border. Maximum penumbra stays 4 m in both, so
the art-directed soft shadows of G1 are unchanged (docs/shots/g3/near_cascade_g1_check.png). Blades and flower
ribbons turn broadside to the sun in the shadow pass and are at least 1.5 shadow texels wide; PCSS tolerances are in
metres (4 cm blocker, 2 cm compare); foliage (translucency > 0.5) offsets its lookup toward the sun, not along its
normal. (2) Spawn on fixed world grids (grass 0.1 m, flowers 0.3 m); zoom level L visits every 2^L-th cell, so coarser
levels keep exactly the blades of finer ones; inside a level the cells the next level drops sink into the ground by
hash. **Note.** `gouache_cli stability` cannot see the reshuffle near the world origin (the old grid scaled about it);
GOUACHE_STABILITY_DOLLY adds a dolly mode. Cost: one more shadow pass (not yet benched: another editor window was open).

## ADR-020 Running day: the editor's lighting is the time of day (accepted, 2026-11-20)
**Context.** User: "implement the daytime system instead of this static lighting system". ADR-013 had TOD keyframes,
the solar sun and the moon swap, but only `shot --tod` used them; the editor rendered the scene's fixed sun. A sweep
(our renders beside the captured TG summer sweep, docs/STUDY/OBSERVED.md) showed: pink-white noon sky, near-black brown
night (reference: saturated blue, readable, stars), no morning mist, salmon instead of magenta sunset.
**Decision.**
1. *Clock* (`gouache_world::DayClock`, CLEANROOM LIGHTING_AND_TIME §2.2): advances by dt / day length × 2^speed bias
   (12 min/day at bias 0); jumps (slider, presets) ease to the target along the shorter way round the dial (0.12 s
   half-life) so light never pops. The editor always runs a day; a scene without `look.time` starts at
   `TimeOfDay::matching_sun`: the moment (morning for east suns, afternoon for west) its authored sun elevation is
   reached, with `north_offset` turning the scene so the azimuth matches. So the user's chosen light (az 115 / el 22)
   is the first frame. `shot --tod` and `stability` use the same orientation. Saving writes `look.time`.
2. *Keyframe axis*: keys are authored on an equinox day (sunrise 0.25, noon 0.5, sunset 0.75); `key_time()` maps this
   date's real sunrise/noon/sunset onto it piecewise-linearly (inverse `tod_at_key_time` for presets), so season and
   latitude never give a pink sky under a high summer sun. Polar day/night uses the clock time.
3. *New per-key values*: `fog_tint` (TG's fog tint: tints haze and the near-horizon backdrop, which is what sets the
   sky colour in our low-angle views), `ground_fog` (thickness/height/falloff; analytic exponential height fog over
   the scene floor = median vertex height), `scotopic` (night-vision shift: after the tonemap, colour fades toward a
   blue luminance; any albedo reads moonlit blue; applied post-AgX because AgX desaturated the blue to slate).
   While `time` is set the keyframes own the sky: `sky_tint` (a G1 calibration for one golden-hour reference) is
   ignored. Fill lights turn with the primary light (authored relative to the look's sun azimuth).
4. *Night sky*: moon disc (3.5× sun radius, limb-darkened) when the moon is the primary light; stars from an
   equi-angular cube-mapped cell hash (even density, fixed to the sky), dots ≥ ~1 px so TAA jitter cannot sparkle,
   fading in with sun elevation −3° → −12°. `Frame` gains `night`, `ground_fog`, `fog_tint`.
5. Moon intensity 0.05 → 0.3 of the sun (reference: crisp moon shadows).
**Evidence.** docs/shots/tod/day_sweep.png, night_sky.png, editor_night.png; side-by-side vs the captured references
in docs/shots/tmp/tod/sheet.png (git-ignored: reference pixels). Stability (g3_meadow, static camera, 60 frames):
0.0094 mean |ΔY|/frame with the sun still and at the real day speed (5e-5/frame); 0.0099 at 60× speed.
**Not yet.** Clouds, fireflies, lit windows, per-theme grading; morning mist is mauve where TG's is lavender-white;
the yellow grass palette (G3 open question) dominates every daytime comparison.

## ADR-021 BotW-style world wind: wandering wind state, rolling waves, push field, wind lines (accepted, 2026-11-20)
**Context.** User: "rework the grass and wind system; as close as possible to Zelda BotW". Sources are public only
(community analyses, the 2017 GDC talks' published summaries, play observation; docs/STUDY/NATURE.md §1): BotW's
wind is one world-wide gameplay quantity (fire spread, gliding), it shows as long waves rolling over fields with a
lighter sheen, grass parts around bodies and springs back, and thin white wind lines (some curling into a loop)
ride it. No shipped code or data of that game was examined (clean-room rule 0.5).
**Decision.**
1. *Wind is world state on the CPU* (`gouache_world::wind::WindState::at(look, t)`): the direction wanders ±`wander`
   degrees around `dir_deg` and the strength breathes ±35 % × gustiness over tens of seconds (incommensurate sines,
   `libm`: deterministic, stateless, identical on every client). The GPU receives the current state; gameplay reads
   the same function.
2. *Rolling waves* replace ADR-018's sine fronts: value noise stretched 3× across the wind, scrolled downwind at
   `gust_speed`, domain-warped so bands bend and break up (`wind_wave`). Plants respond as springs: they sample the
   wave `0.08 + 0.3 h` s late (tall plants lag) and overshoot it (`+0.55 × (now − 0.45 s ago)`: they swing back past
   rest after a wave), plus a height-dependent sway and a fast tip flick inside waves.
3. *Motion is evaluated once per plant* in the spawn compute pass and stored in the blade/flower record (now 48 B:
   `bend`, `gust`, `pushed`); vertex and shadow passes only read it (the new wind is ~9 noise lookups: per vertex it
   would cost 9× more).
4. *Push field*: a 128² rgba16float ping-pong (0.25 m texels, a 32 m window around the focus, scrolled in whole
   texels) holds each texel's tip displacement and velocity. Up to 8 pushers (`Renderer::set_pushers`; the editor
   cursor now, characters later) lay grass outward at once; released grass springs back (k 36, ζ ≈ 0.4: one small
   overshoot). Still frames jump to the settled state (shots: `GOUACHE_PUSH`).
5. *Shading*: laid-over grass (waves or push) shows a lighter, silvery sheen (stronger looking downwind) and tilts the
   field normal downwind at every distance, so waves read from an overview, not only up close.
6. *Wind lines* (`wind_lines.wgsl`): up to 16 stateless slots × `lines` amount, each a 56-segment ribbon that draws on
   from its head, meanders downwind 2-3 m long, 40 % curl through one vertical loop (prolate cycloid), then erases from
   its tail. Drawn after tonemapping (display white, premultiplied), depth-tested, faded near the lens and at night.
**Cost.** g3_meadow 1080p p50 17.26 → 17.07 ms (noise); push step and line draw are not separately timed.
**Not yet.** No motion vectors for foliage (TAA softens fast waves); lines need grass to be installed (they read its
heightfield); pushers ignore height (a flying body still parts grass); cutting/burning grass, cloud shadows on the
waves and wind-carried petals/leaves are future work. No BotW reference frames exist in docs/reference, so there is no
side-by-side yet.

## ADR-022 Grass brush: blade height and density as a replayed per-sample layer (accepted, 2026-11-20)
**Context.** User: "create a new brush to set grass height and density".
**Decision.** `BrushKind::Grass { height, density }` is stroke intent like paint (ADR-016): each dab pulls a
per-sample layer `Heightfield::grass` = [height scale, density] toward the targets by strength × falloff; heights and
colours never change. Height is a multiplier on the look's blade length (0..`GRASS_HEIGHT_MAX` = 2.5), so restyling
the look keeps brushed proportions; density 0..1 multiplies the rule density (rock, paths, water, pads, paint still
win: the brush can thin or clear grass, never grow it where the rules forbid). `GrassSample` gains `height`, so
`TerrainQuery::grass` sees the brush too. GPU: density folds into the field's alpha; height uploads as an R8 texture
beside the field (scale / 2.5) read by the spawn pass. Blades under 2 % of the look's length are skipped (mown to
nothing); flowers skip mown grass (< 0.35×) and their stems grow with tall grass (heads stay above the blades).
Editor: key 0 / "Grass height / density" with Height × and Density sliders, an approximate cm readout at the default
look length, and presets (Mow, Default, Tall meadow, Sparse, Bare). Undo/redo uses the colour-only path (no ease).
**Not yet.** Density cannot exceed the 0.1 m grid's one blade per cell; the cm readout uses the engine default length,
not a scene's `Look.grass` override.

## ADR-023 Grass ends at the rock the renderer builds, not at the rock mask; denser, taller default grass (accepted, 2026-11-20)
**Context.** User (editor screenshot of a raised mound): "patches with no rocks and no grass; grass should always be
there by default"; "a little clipping is fine"; "grass 60-70 cm"; "increase grass density".
**Finding.** The CPU grass field removed grass wherever the rock mask was above 0 (dilated one sample), but the GPU
rock surface (whole Voronoi rocks, ADR-015 am. 4) sinks under the ground over much of that fringe: bare ground rings
round rock feet and between a rim and a grassy top. Disabling only the CPU rule left the ring (a first GPU cull that
took the max of four samples and recorded cover at the undisplaced point was as conservative); disabling all culling
grew blades through rock faces (docs/shots/g3/grass_to_rock_foot.png, panels 1-2).
**Decision.** (1) The rock drape writes a *rock cover* buffer on the terrain grid: per sample the height of the rock
surface over the ground where the displaced surface lands (atomic max, mm), cleared and rebuilt with each drape. (2)
The grass spawn skips a blade where the rock there stands more than 25 cm proud (nearest sample, no dilation): grass
runs to the rock foot and may clip thin rock edges a little (accepted by the user); flowers skip any cover over 2 cm.
(3) The CPU field keeps only certain rock out (`rock_fade` 0.6-0.9; `TerrainQuery::grass` agrees except on that
fringe, where the GPU decides). (4) Defaults: blades 0.6-0.7 m, spawn grid 0.07 m (≈ 2× blades), flower stems
0.75-1.0 m (heads above the grass), blade capacity 800k (48 B each, 38 MB).
**Cost.** 1080p p50: g3_meadow 15.28 → 16.45 ms, g2_pass_overview 15.62 → 17.49 ms (G-buffer +0.6/+1.0, shadows
+0.3/+0.7): denser, taller blades.
**Amendment (2026-11-20, user: "not as dense, instead make them thicker").** Spawn grid back to 0.1 m, blade capacity
back to 400k; blade root width 0.05 → 0.08 m. Not benched: the user's editor was rendering at the same time (bench
read 32 ms); blade count equals the pre-density state, so the density cost above no longer applies.
**Amendment 2 (user: "bit less dense").** Spawn grid 0.1 → 0.12 m (≈ 30 % fewer blades, ~70 per m²).

## ADR-024 Foliage casts into the near cascade only; two-level blade vertex LOD (accepted, 2026-11-20)
**Context.** Profiling (docs/BENCH.md, "Grass / foliage profiling"): foliage shadows cost more than drawing the
foliage; the scene-wide cascade's ~5 cm texels are wider than a blade seen from the sun. User: "go ahead".
**Decision.** (1) Grass and flowers render into the near shadow cascade only (ADR-019 amended): beyond its radius
(0.75 × focus distance, 8-45 m) foliage no longer self-shadows or darkens the ground under it. (2) The spawn pass
measures each blade's on-screen height and appends blades under 24 px to a second list drawn with 2 segments (5 strip
vertices) instead of 4 (9), through `vs_far` / `vs_shadow_far` and a second indirect draw (no first-instance feature
needed).
**Effect.** Interleaved old/new runs (same session, 1080p, `bench --steady`): g3_meadow p50 14.84 → 14.23 ms,
g2_pass_overview 16.61 → 14.90 ms; scene-cascade foliage 0.46-0.97 ms → 0; lighting −0.15/−0.5 ms (fewer blockers in
the scene map); grass G-buffer −0.07/−0.17 ms (LOD). Images: mean ΔE 0.7 (meadow), 1.0 (overview), 1.7 (raised mound:
far grass loses its faint self-shadow) — below the ~2.3 just-noticeable difference.
**Note.** Benches from different sessions differ by up to ~25 % in unrelated passes (GPU clock/thermal state):
compare old and new builds back to back.

## ADR-025 Lighting: PCSS blocker search on a min-depth map; scene cascade skipped inside the near one (accepted, 2026-11-20)
**Context.** User: "optimize the lighting pass" (~5 ms at 1080p, the largest pass). Variant benches (shader copies via
GOUACHE_SHADERS, interleaved): sun shadows were ~90 % of it (5.24 → 0.45 ms without); of that, the blocker search
~3.5 ms (8 taps over a disc up to 4 m wide: hundreds of texels apart in a 4096² map, a cache miss per tap), the
filter ~1.5 ms, the scene cascade ~1.3 ms.
**Decision.** (1) After the shadow passes, each 4096² cascade reduces to a 1024² min-depth map (4×4 blocks, four
`textureGather`s per thread through a point sampler) then halves to 512² (`shadow_reduce.wgsl`, `shadow_halve.wgsl`);
the PCSS blocker search reads the 512² map (fits in cache). Min is conservative for blocker presence; the average
blocker depth shifts slightly nearer. (2) The filter keeps the full-resolution comparison taps (exact edges). (3) The
near cascade is evaluated first; where its weight is 1 the scene cascade is not evaluated.
**Rejected.** Filtering wide penumbras against the min map: lighting −1.5 ms more, but mean ΔE 3.4-5.7 (min-depth
blocks containing a blade or a rock edge read as fully blocked: too much shadow, G1 look changes). A per-thread 8×8
loop reduce cost 3.7 ms (scattered reads); the gather version 0.8-1.0 ms (bandwidth: it reads both 64 MB maps).
**Effect.** Interleaved 1080p `bench --steady`: lighting 5.44 → 4.13 (g3_meadow), 5.06 → 2.34 (g2_pass_overview),
5.53 → 2.38 ms (g1_ref01); + shadow_reduce 0.9-1.0 ms; frame p50 14.67 → 14.35, 15.54 → 13.51, 12.78 → 10.95 ms.
Images mean ΔE 0.24-0.38 on five views (G1 included); `stability` unchanged (static 0.0093, orbit 0.0248).
**Next.** The reduce is bandwidth-bound: a 2048² near cascade or reducing only the scene cascade's used region would
halve it; the meadow's remaining cost is the full-res filter inside the near cascade.

## ADR-026 Flowers v2: broad cup-shaped heads, 8 species, mixed drifts, basal leaves (accepted, 2026-11-20)
**Context.** User: "continue on the foliage". G3 asks for ref 03's big readable foreground flowers and more species;
v1 heads were five pointed star petals (8 cm), one species per drift, one thin leaf (docs/shots/g3/flowers_v2.png,
left).
**Decision.** (1) Heads: up to 8 petals, each a rounded fan of 4 triangles through five rim points, overlapping
(width > 1), cupped by lifting the rim along the head normal, with per-vertex normals of the cup surface (no folded-card
facets); colour runs centre → petal with a per-flower tint. (2) Species table (`head_shape`): daisy, buttercup, poppy,
lavender spike, wild rose, pink anemone, bluebell (nodding: the head turns down into a bell), orange cup poppy — the
spec's list plus ref 03's pastel pink/peach/orange/white. (3) Mixed drifts: each 9 m lattice cell picks three species
(45/30/25 %), 10 % strays. (4) Two broad ovate basal leaves. (5) Defaults: head radius 0.1 m (× species scale 0.4-1.45),
stems 0.62-0.85 m (heads among the grass tips), ~1.6× more flowers inside drifts. 138 vertices per flower (was 66).
**Cost.** Interleaved 1080p `--steady`: grass_gbuffer +0.03 (meadow) / +0.18 ms (overview); frame p50 unchanged within
noise (14.04 → 13.79, 13.43 → 13.22 ms).

## ADR-027 Grass variants by rule: reeds, dry grass, trampled edges, clover, ferns (accepted, 2026-11-20)
**Context.** User: "go ahead" (G3: "rule-based scatter (slope, height, moisture, proximity to water/paths), grass
variants (short, long, dry, clover, reeds, ferns)"). Automatic over parameters (user preference): no per-stroke knobs.
**Decision.** (1) CPU rules (`gouache_procgen::grass`, `GrassSample` + `TerrainQuery::grass`): *moisture* = water bank
within `moist_reach` (7 m) or hollows (≤ 0.5); *dryness* = convex ridges + slopes 15-32°, minus moisture; *path
proximity* = 1 at a path edge falling over `path_reach` (1.5 m). Packed with the grass-brush height scale into one
RGBA8 texture (replaces the R8 one, ADR-022). (2) Blades, decided per 1.6 m clump so variants come in patches: *reeds*
where moisture > 0.55 (only banks: hollows top out at 0.5) — ~2.2× taller, half as wide, blue-green, near-upright,
stiffer in the wind (flag in the tint's alpha); *dry* grass shifts to straw at the same brightness and is 15 %
shorter; grass beside paths is trampled to 45 %; inside *clover* patches (6 m noise on ordinary ground) 25 %.
(3) Ground plants on the flower list, chosen by rule before meadow flowers: *ferns* at the foot of visible rock (rock
cover within 1.4 m, not under it; not on waterlogged banks) — six arching fronds with three leaflet pairs each;
*clover* rosettes (three round leaflets, 9 cm) carpeting clover patches. Meadow flowers thin on dry and wet ground.
**Cost.** Interleaved 1080p `--steady`: meadow p50 14.52 → 14.47 ms; overview 13.56 → 13.97 ms (spawn +0.11, G-buffer
+0.11, shadow +0.05: clover and ferns add instances).
**Not yet.** Reeds have no seed heads (cattails); ferns only at rock feet (also want woodland shade, G4); clover has no
flowers; variants are blade-shape/colour variants of one blade, not distinct meshes.

## ADR-028 Far grass: tufts on nested rings from the blade end to ~400 m (accepted, 2026-11-20)
**Context.** User: "do simplified grass for distances of 50-400 m" (Section 7 foliage LOD). Blades ended at 48 m from
the focus (× zoom); beyond, only the terrain colour: low cameras with a near focus saw grassy foreground and smooth
painted hills behind (docs/shots/g3/far_grass.png, left).
**Decision.** A third grass list, *tufts* (`spawn_tufts`, grass_spawn.wgsl): crossed pairs of wide 2-segment blades
(cards) drawn by the far-blade pipeline (no new render pipeline; shading, wind and translucency shared, so their colour
is the blades' far average). Four rings on nested world grids around the focus: ring L spacing 0.35 m·2^L·stride,
outer radius lod_end·2^L (48/96/192/384 m at zoom 1, all × zoom). Ring 0 grows in over lod_full..lod_end exactly
where blades thin out; neighbouring rings overlap over the outer 30 % and hand off by dithered growth (per-tuft hash
vs ring weight, 0.25 growth window: no popping). Cards are at most 0.5 m wide; coarse rings emit several narrower
pairs per cell (total width ∝ spacing: constant coverage, grassy silhouettes on far ridges). Density is the field
minimum over the card's footprint (no overhang onto paths and pads); grass-brush height, path, clover and dryness rules
and rock cover apply; nothing outside the terrain grid. Tufts cast into the near cascade only (as blades, ADR-024).
Every ring dispatches the same cell count (radius and spacing both double): one dispatch, z = ring. Capacity 240k.
**Effect.** Interleaved 1080p `--steady` vs the previous commit: g3_meadow p50 13.95 → 14.33, overview 13.51 → 13.69,
g3_far_grass_high 14.80 → 15.43 ms. Views without ground past the blades unchanged (overview ΔE 0.000, G1 0.015);
`stability` on g3_far_grass_high within noise of before.
**Not yet.** Flowers stop at the blade end (far drifts should become colour speckle/patches); reeds and ferns have no
far form; beyond the diorama edge fade (~70 m from the scene centre) tufts are spent on fogged ground.

## ADR-029 Far flowers as speckle on the tuft rings (accepted, 2026-11-20)
**Context.** User: "do the far flowers as speckle". Flower drifts ended with the flower range (48 m × zoom) while
far grass (ADR-028) continued, so meadows went plain green beyond it.
**Decision.** Each tuft candidate may also emit a *speckle*: a short, wide 2-segment blade (0.42 × card width, ≥ ~10
cm) in a species' petal colour, sitting at 90 % of the tuft height, appended to the tuft list (no new pipeline or
buffer). Same placement as the flowers: shared `flower_drift` (drift noise, coverage, dry/wet thinning) and
`meadow_species` (per-9 m cell mix + strays) functions, full meadow only, not mown; keep probability
16 × density × drift × width² (coverage ≈ the flowers', fewer and larger in coarse rings); it grows in with the ring
weight, i.e. exactly where the flowers thin out, so drifts continue without a seam. `petal_color` moved to
grass_common.wgsl (shared with flowers.wgsl). Tint is pre-divided by the blade tip lightening so a speckle averages
to the petal colour.
**Effect.** Interleaved 1080p `--steady` vs the previous commit: g3_far_grass_high p50 15.28 → 15.54 ms, overview
13.69 → 13.66; other views unchanged (ΔE ≤ 0.012); `stability` within noise (orbit 0.0408 → 0.0415).
**Not yet.** Speckles are flat colour (no centre); species with tiny heads (bluebell, lavender) get the same speckle
size as broad ones.

## ADR-030 Tools disturb the grass: velocity impulses on the push field (accepted, 2026-11-20)
**Context.** User: "do brushes and props disturbing the grass" (G3: "tools (terrain brush, placing props) disturb
grass"); butterflies/bees declared out of scope by the user.
**Decision.** The push spring (ADR-021) takes up to 8 *impulses* per frame besides its held pushers: (x, z, radius,
kick) adds a velocity outward from the centre (full over 0.6 r, fading by 1.15 r, and toward the very centre), so
grass flicks away and the existing spring (k 36, ζ ≈ 0.4) swings it back past rest and settles in ~1.5 s; leans are
clamped at 1.6 (flat). `Renderer::disturb_grass(x, z, radius, kick)` is the one API for tools. Editor: a kick of 5 when
a brush stroke starts, a continuous 22/s under the dragged brush (balances the spring at a gentle lean while
sculpting/painting), and 5 over the changed area when an undo/redo lands (`Sculptor::anim_area`). Props and trees
(G4+) call the same API on placement. The push field grows to 256² × 0.25 m (64 m window) so large brushes fit. Still
frames ignore impulses (they settle), so CLI evidence uses `GOUACHE_DISTURB="x,z,r,kick"` + `GOUACHE_DISTURB_AT=s`
(a live 60 fps sequence captured at that moment).
**Effect.** grass_push 0.005 → 0.007 ms; still images unchanged (ΔE 0.000).
**Not yet.** No prop placement tool exists to call it yet; the terrain mesh rising under grass is not a disturbance
(blades follow the heights already).

## ADR-031 Seasonal palettes follow the day of year (accepted, 2026-11-20)
**Context.** User: "do the seasonal palettes" (G3: seasonal palettes). Automatic over parameters: no separate season
knob; the Time panel's Season slider (day of year, ADR-020) already moves the sun.
**Decision.** `gouache_procgen::season::SeasonWeights::from_day(day, latitude)`: smooth spring (Mar-May) / summer /
autumn (mid Oct-Nov) / winter (Dec-Feb) weights summing to 1; southern latitudes are half a year out of phase.
Summer is neutral (the authored palette), so every approved look is unchanged at the default day 280 (G1 ΔE 0.002).
CPU (terrain vertices, grass field, `TerrainQuery` agree): `terrain_color` takes seasonal grass/dry colours (spring
fresher green, autumn golden olive with tawny dry patches, winter dull straw-olive) and scales the dry-blotch amount
(spring 0.5×, autumn 1.25×, winter 1.3×). `TerrainSpec.season` is runtime-only (`#[serde(skip)]`), set by
`SceneDoc::sync_season(&effective look)` in every CLI path and the editor (which recolours terrain + grass and
rebuilds GI when the slider crosses into a new palette: `Sculptor::set_season`). GPU (`GrassUniforms.season`): flower
abundance spring 1.6×, summer 1×, autumn 0.3×, winter 0 (near flowers and far speckles); each 9 m drift cell takes a
season by hash against the weights, so transitions blend cell by cell: spring species daisy/buttercup/anemone/
bluebell, autumn lavender/orange poppy/poppy/wild rose, summer all. Ferns thin in winter. Overrides for shots:
`GOUACHE_DAY` (CLI), `GOUACHE_EDITOR_DAY`.
**Effect.** No measurable cost (overview p50 13.74 → 13.73 ms). Evidence docs/shots/g3/seasons.png (days 115, 200,
320, 15 at two views).
**Not yet.** No snow; deciduous colour (trees, G4) will read the same weights; winter's darkness is partly the real low
sun at day 15 (time-of-day keys are the same all year).

## ADR-032 Trees: space-colonization skeletons, bark meshes, leaf clusters rendered as GPU leaf-card balls (accepted, 2026-11-20)
**Context.** User: "do G4". Spec G4: procedural species via space colonization/L-system skeleton + layered
leaf-cluster canopies (fluffy, clumped, soft-edged like ref 01), seasons, wind, shadows, LOD.
**Decision.** (1) *Intent*: `SceneDoc.trees: Vec<TreeIntent>` (species, position, seed, age, size, lean, health).
(2) *Growth* (`gouache_procgen::tree`, CPU, deterministic PCG): space colonization toward attractors in the species'
crown envelope (closest-node cache updated against new nodes only); pines: straight leader with whorls of drooping
branches; shrubs: several stems from the ground. Pipe-model radii (exponent 2.5) normalised to the species trunk
radius; lean rotates the tree about its base; it stands on the lowest ground under the trunk. (3) *Bark*: a 7-sided
ring per node, the main child continues the parent's ring, side branches start from an overlapping ring inside the
parent (fork blend), root buttresses flare the first 0.6 m; streaked vertex colour (birch: white with dark bands);
appended to the scene meshes, so shadows, GI and the G-buffer need nothing new. (4) *Leaf clusters* (32 B GPU
records): twig nodes in a seeded order accepted ≥ 0.95 r apart (tips first); pines: pads along each branch; willow:
rim and crown top only (an open curtain); health drops clusters. GI: a coarse sphere per cluster joins the volume
(`BuiltScene::volume_meshes`). (5) *Canopy* (canopy.wgsl): instance = cluster, 90 cards: 88 % on the ball's shell,
camera-facing with a random in-plane turn (+ wind flutter), alpha-tested to a sprig of five lanceolate leaves (pine:
a needle fan; willow: hanging strands, full at the top; blossom: five-petal flowers), spherized normals (soft
volumetric shading), inner/lower cards darker, translucency 0.75. Wind: clusters sway with height above the ground
(stiffness 0.9). Seasons (ADR-031): per-cluster autumn golds/oranges/reds (birch yellow), fresher spring, blossom
pink in spring, deciduous trees bare in winter (1.5 % dead leaves stay); pines evergreen. LOD: clusters small on
screen draw fewer, larger cards. Shadows: both cascades, every 3rd card enlarged with a cheap round mask.
(6) *Order*: canopies draw after all opaque geometry in the G-buffer and shadow passes — alpha-tested draws disable
hidden-surface removal on tile-based GPUs for whatever follows (measured: −2 to −3 ms).
**Cost.** 1080p `--steady`: g4_trees (18 trees, overview) 17.2 ms, g4_trees_low (trees fill the screen) 18.8 ms vs
~11-14 ms without trees: canopy G-buffer + shadows ~2-3 ms, the rest is lighting/GI on canopy pixels. First version
was 34/54 ms (120 cards, full-detail shadow cards, sin/pow mask, canopies drawn before grass).
**Not yet.** Editor tree tools (stage 2); far LOD (cluster blobs → merged masses), falling leaves, leaf litter
(stage 3); bark texture beyond vertex colour; hedges; grass still grows into trunks.

## ADR-033 Tree tools: place / brush with spacing rules, spring growth, one undo history (accepted, 2026-11-20)
**Context.** G4: "tree brush (scatter with spacing rules) and single-place tool with in-world size/shape gizmo and
spring growth animation".
**Decision.** Trees render per tree (bark: one indexed draw per tree, instance index = tree id; clusters carry the
tree id in `species >> 8`) and scale about their base from a per-tree storage buffer, so placing a tree regrows only
that tree and growth animates by a 16 B/tree upload (`Renderer::set_trees` / `set_tree_scales`); bark left the scene
meshes (still in the GI volume via `BuiltScene::volume_meshes`). Editor Tree tool (key G): *Brush* scatters
6 + 1.5·radius attempts/s inside the disc, *Place* plants one per click (trunks ≥ 1.2 m apart). Sites must not be
rock, water or path, steeper than 32°, or within 2 m of the terrain edge; brush spacing per pair = spacing ×
mean species footprint (shrub 0.45 … willow 1.1) × size. Species: fixed, or *Mixed by the ground* (willows near
water, else oak 35 / birch 23 / pine 14 / blossom 10 / shrub 18 %); size ±18 %, age 0.6-1 when scattered, small lean.
Growth: scale 1 − e^(−4.5t)·cos 7t over 1.6 s (a little overshoot); the grass flicks around each new tree
(`disturb_grass`, ADR-030). One undo history for strokes and tree strokes (a tree stroke is one step); the GI volume
rebuilds after; sculpting regrows trees on the new ground (background rebuild). The ring shows the brush, or in Place
mode the approximate crown (the size gizmo).
**Evidence.** docs/shots/g4/editor_tree_brush.png (smoke test: a brush stroke planted 10 trees along the path).
**Not yet.** Erasing single trees (undo only); dragging a placed tree's size handle; hedges along a line.

## ADR-034 Willow rebuilt as dome + hanging strands; four more species (accepted, 2026-11-20)
**Context.** User: "the willow tree is a complete failure; I would also like more tree types".
**Finding.** The willow drew each cluster as a ball of long upright streaks: close up a wall of giant grass blades,
from above a grass tuft; no crown mass, no curtain.
**Decision.** (1) Willow (canopy.wgsl): per cluster 24 cards form a dome on the upper shell and 66 cards form 11
*strands* — 6 overlapping cards each, hanging 2-3.2 × the cluster radius from anchors on the upper half of the ball,
flaring outward, brighter toward the tips, swinging more toward the tips (pendulum); cards are sprigs of five narrow
leaves pointing down. LOD thins only the dome (the strands are the tree's identity; index-order LOD had dropped them
first). CPU: clusters on the rim and crown top, stretch 1. (2) New species (appended, GPU indices stable): Maple
(broad crown, palmate five-lobed leaf mask, crimson/scarlet/orange autumn), Lombardy Poplar (columnar, light green,
yellow autumn), Spruce (dense dark cone, whorls every 0.32-0.42 m, 7 branches, droopier, three pads per branch,
branches to the ground; shares the conifer generator with Pine), Apple (small gnarled trunk, white-pink blossom in
spring, red apples on 9 % of the cards in summer/autumn). Editor mixed brush: oak 22, maple 12, birch 14, poplar 6,
pine 9, spruce 7, blossom 6, apple 6, shrub 18 % (willows by water).
**Evidence.** docs/shots/g4/willow_v2.png (old willow | new close | line-up), species_seasons.png (scene
`g4_species`: all ten species, days 115/200/320/15).

## ADR-035 Willow retired; Pile tree; leaves never block the view (accepted, 2026-11-20)
**Context.** User: "a pile-like tree with a high trunk (no leaves for a few metres); scrap the willow; fix the
leaves close to the camera, they shouldn't obstruct the view".
**Decision.** (1) Willow removed (generator, canopy strands, editor, scenes; scene trees became piles). GPU species
indices are explicit and stable (`Species::index`; 3 stays unused). Water banks in the mixed brush now favour
birches and poplars. (2) *Pile* (index 10): 10.5 m, crown from half the height (≥ 3.5 m of bare trunk, unit test),
leaf clusters placed explicitly as a heap — five stacked rings, ring radius 1.3·rx·(1−f)^0.85, puffs 1.3→0.8 × the
cluster radius bottom to top, a filler puff per wide tier; skeleton still grown by colonisation toward a tapered
crown. Mixed brush 4 %. (3) *See-through* (canopy.wgsl, camera pass only — shadows keep every leaf): cards inside a
cone around the camera→focus axis (radius 2 m at the camera to 3 m at the focus, up to 75 % of the way to the focus)
and cards within 2-5 m of the lens dissolve card by card, shrinking as they go (no hard cut-out edge). The focus
comes in through the canopy uniforms (`lod.xyz`).
**Evidence.** docs/shots/g4/pile_and_see_through.png: pile summer | autumn | camera inside an oak crown before |
after (the view axis opens to the ground and trunk).

## ADR-036 Pile → Linden; Scots pine (accepted, 2026-11-20)
**Context.** User: "find a real name for the pile tree; also a pine with a high trunk and no needles for a few metres".
**Decision.** (1) The pile tree is a *Linden* (lime tree, clear-stem form: a heaped, rounded-conical crown on a tall
trunk, the classic avenue/square tree); `#[serde(alias = "pile")]` keeps old scenes loading; GPU index 10 unchanged.
(2) *Scots pine* (index 11): 14 m, crown from 60 % of the height (unit test: ≥ 3.5 m of bare trunk), orange-red
bark, conifer generator with sparse near-horizontal whorls (step 0.7-1.0 m, 4 branches, droop 0.05, ±40 % lengths) and
branch length ∝ frac^0.4 (broad up to near the top: a flattish, irregular crown instead of a cone); grey-green
needles, evergreen. Mixed brush: 4 %. 11 species.
**Evidence.** docs/shots/g4/linden_scots_pine.png (bookmarks `g4_linden`, `g4_scots_pine`).
**Amendment (2026-11-20, user: "a taller, conical canopy").** Scots pine: 15 m, crown from 42 % of the height (≈ 6 m
of bare trunk), crown radius 0.27 h, whorls every 0.55-0.8 m with 5 near-level branches, branch length ∝ frac^0.85
(a tall cone). Evidence docs/shots/g4/linden_scots_pine.png (updated).

## ADR-037 Forest floor, falling leaves, bark, hedges, tree LOD (accepted, 2026-11-20)
**Context.** User: "continue with the rest of G4" (canopy shading, falling leaves and leaf litter, bark, shrubs and
hedges, LOD chain / forests at budget).
**Decision.** (1) *Canopy shade*: tree intents stamp a shade disc (`tree::crown_radius`, full inside 60 %) onto the
terrain grid (`Heightfield::canopy`, in `scene_build::terrain`, so every path agrees; the editor stamps on planting and
restamps on undo). Under full shade grass is 10 % as dense and 20 % as tall, and the ground turns to leaf mould (dirt ×
0.62/0.56/0.44, 70 %). (2) *Leaf litter*: per tree ~16 leaves/m² over 1.05 × the crown radius on the real ground
(CPU, `TreeModel::litter`), drawn as flat slightly curled single-leaf cards; the season shows 10 % (spring), 25 %
(summer), 100 % (autumn), 70 % browned (winter); evergreens 35 % needle litter. (3) *Falling leaves*: stateless, 2 per
cluster, 5-9 s falls from the cluster's lower shell to the ground, drifting downwind, tumbling; rate 3/8/100/4 % by
season, deciduous only. (4) *Bark*: material 5, G-buffer fissures (ridged noise stretched along the trunk, darkening
to 38 %) + fine grain, normal tilted into the cracks. (5) *Hedge*: tree tool mode; shrubs every 0.75 m × size along
the stroke, trunks ≥ 0.45 m apart, site rules apply; one undo step. (6) *LOD / cost*: a compute pre-pass per leaf
cluster (`canopy_prep.wgsl`: frustum cull, screen-size card count down to 3 big blobs for far crowns, wind sway — the
vertex shader used to recompute ~9 noise lookups per vertex); shadows use a third of the camera's cards at the same
screen LOD (no full-detail shadow cards for distant trees); bark triangles sorted thickest-first with per-tree LOD
prefixes (trunk + limbs < 70 px tall, + branches < 260 px, all); spruce 670 → 295 clusters (wider whorls, two larger
pads per branch).
**Effect.** Scene `g4_forest` (400 trees around the glade, overview), 1080p `--steady`: 79.5 → 34.2 ms (scene-cascade
shadow 21.5 → 6.5, G-buffer 12.8 → 3.4). g4_trees 17.2 → 16.8, g4_trees_low 18.8 → 18.3 ms. Still over the frame budget
with hundreds of trees: canopy cards ≈ 13 ms, litter/falling leaves < 0.1 ms.
**Not yet.** Merged canopy masses / impostors beyond ~150 m and trees painted into the terrain colour at distance
(Section 7 chain end); falling leaves do not cast shadows; litter ignores rock and water under the crown.

## ADR-038 Distant trees as merged crown masses; compacted indirect canopy draws (accepted, 2026-11-20)
**Context.** User: "do the distant forests as merged masses, we need to decrease the performance costs". At 400 trees
the canopy cost ~13 ms: every cluster ran 540 vertex invocations per pass even when culled or reduced to 3 blobs
(~8.6 M per pass), and far trees still drew cluster by cluster.
**Decision.** (1) *Compaction*: the prep pass appends each cluster to a near list (> 18 cards), a mid list (≤ 18) or
not at all (culled), and every non-merged cluster to a shadow list; three `draw_indirect` calls draw 540 / 108 / 180
vertices per listed cluster (`vs`, `vs_mid`, `vs_shadow` read the instance through the list; core WebGPU, no
first-instance feature). (2) *Merged masses*: per tree a crown ellipsoid (`TreeModel::mass`, bounds of its clusters);
when its crown radius on screen falls below 110 px the tree hands over, card by card (dithered on the 110 → 75 px
band), to 26 soft scalloped lumps on the ellipsoid (conifers: on a cone, smaller toward the tip), coloured by the same
`card_color` (seasons, blossom, fruit), sphere-ish normals, one wind sway; masses cast shadows too
(`vs_mass_shadow`); fully merged trees skip their clusters in every pass. One draw of 156 vertices per tree.
**Effect.** 1080p `--steady`: g4_forest (400 trees) 34.2 → 24.9 ms (79.5 at the start of G4 LOD work);
g4_trees 16.6 → 15.9, g4_trees_low 18.2 → 18.0 ms. `stability` on g4_forest: orbit 0.0252 → 0.0211 (no hand-over
popping). The 70 px hand-over saved less (28.7 ms); 110 px with 14 lumps looked blocky → 26 smaller lumps.
**Not yet.** Trees painted into the terrain colour beyond the scene; mass shapes for the linden heap are ellipsoids.

## ADR-039 Leaf masks baked into an atlas; far-side canopy cards culled (accepted, 2026-11-20)
**Context.** User: "reduce the cost of the nearby leaf cards". Variants (shader copies, 1080p `--steady`): replacing
the procedural leaf mask with a disc saved 2.0 ms (g4_trees_low) / 4.0 ms (g4_forest); halving the cards 1.8 / 2.9 ms
(but coarser canopies); culling far-side cards 0.5 / 0.7 ms.
**Decision.** (1) The leaf shapes (sprigs, needles, palmate maple, blossoms, fruit, fallen leaves, mass lumps) moved
to `leaf_mask.wgsl` as pure functions of (uv, kind); `leaf_atlas.wgsl` bakes them once at startup into a 576 × 512
atlas (9 × 8 tiles of 64 px, 69 used, 4 × 4 supersampled coverage, one-texel borders); every canopy fragment
(cards, masses, litter, falling leaves) does one bilinear fetch and alpha-tests at 0.5 instead of evaluating up to
five leaf shapes. (2) Camera pass: shell cards on the far side of a crown (dot(dir, to camera) < −0.3) are skipped —
the near side hides them; inner cards and the silhouette band stay; shadows keep every card.
**Effect.** g4_forest 24.5 → 20.7 ms, g4_trees_low 18.0 → 16.2, g4_trees 15.9 → 15.2; canopy G-buffer slot
2.6 → 1.6 ms (low view), 5.8 → 3.2 ms (forest). Images mean ΔE 0.29-0.44 (species, low view, forest).

## ADR-040 Softer, lighter canopy self-shadow (accepted, 2026-11-20)
**Context.** User: "can the leaves' own shadow be softer and lighter?"
**Decision.** Canopy pixels (G-buffer translucency 0.75, unique to canopy cards; fallen leaves now tag 0.55) get a
0.9 m minimum PCSS penumbra (soft gradients instead of leaf-shaped blotches) and a shadow floor of 0.45 (sunlight
scattered through the crown), back-lit translucency 0.8 → 1.0. Grass, flowers, litter, ground and solids unchanged;
ground shadows under trees unchanged.
**Evidence.** docs/shots/g4/canopy_soft_shadow.png (before | after). G1 and meadow views ΔE ≈ 0 (no canopy).

## ADR-041 Tree edit mode: select, move/resize gizmo, per-tree settings, delete (accepted, 2026-11-20)
**Context.** User: "single tree gizmo / deletion"; G4 asks for per-tree seed/age/size/lean/health and an in-world
size/shape gizmo.
**Decision.** Tree tool mode *Edit*: a click selects the tree whose crown footprint contains the ground point (nearest
trunk relative to crown radius); the brush ring becomes the selected tree's gizmo (crown radius at its trunk). Drag
inside the ring moves the tree; drag on the ring (±25 %) resizes it by the cursor's distance to the trunk (0.2-3×).
The panel shows the selected tree's species, size, age, lean, health and "New shape" (new seed), applied live.
Delete/Backspace or the panel button removes it. History: `Edit::Modify(i, before)` (one step per drag or per slider
drag: committed when egui lets go of the pointer) and `Edit::Remove(i, intent)`, undone/redone in stack order so
indices stay valid. A changed tree regrows alone; crown shade restamps and only the old and new crown rectangles
re-derive grass and terrain colours; the GI volume rebuilds on commit. Unit test
`tree_edit_select_move_resize_delete_and_undo`.

## ADR-042 Canopy shadows without alpha test (hexagon cards); half PCSS taps on canopy pixels (accepted, 2026-11-20)
**Context.** User: "optimize it a bit more" (clean benches, editor closed). Variants: removing the alpha test from
canopy shadow cards saved 3.6 ms (g4_forest) / 1.9 ms (g4_trees_low) — `discard` disables the depth-only fast path;
skipping shadow lookups on canopy pixels entirely would save 1.1-1.6 ms.
**Decision.** (1) Shadow cards (clusters and merged masses) are hexagon fans (12 vertices, inscribed in the old r² =
0.8 shadow disc) drawn by depth-only pipelines (no fragment shader): the shape comes from geometry. (2) Canopy pixels
(ADR-040) use 4 + 4 PCSS taps instead of 8 + 8: their self-shadow is soft and floored, and TAA averages the rotated
taps.
**Effect.** 1080p `--steady`: g4_forest 20.7 → 16.9 ms, g4_trees_low 16.3 → 13.6, g4_trees 15.5 → 14.7. Images
mean ΔE 0.35-0.40 (hexagons) + 0.20-0.24 (taps); `stability` g4_trees_low orbit 0.0160 (no added flicker).
G4 performance overall: 400-tree forest 79.5 → 16.9 ms.

## ADR-043 Patchy forest floor: grass stays under crowns, leaves in drifts (accepted, 2026-11-21)
**Context.** User: "the leaf litter under the tree is too homogeneous; grass should still be there".
**Decision.** One noise field, `tree::floor_patch` (fBm at ~2 m, smoothstep 0.42-0.6), modulates everything under a
crown (shade × patch): leaf-mould colour, grass thinning and shortening, litter density. Grassy spots between patches
keep full grass; patch cores have short sparse grass (density −85 %, height −82 % at full shade and patch) so the
leaves show — 23 cm of grass at 40 % density (first try) still hid flat leaves from any oblique view. Litter is placed
by rejection (12 % + 88 % × patch, thinning toward the crown rim) in clumps of 1-3 leaves, lifted up to 7.5 cm in
patches (resting on short grass). New bookmark `g4_floor`.
**Evidence.** docs/shots/g4/forest_floor_patchy.png (before: grass hides all litter | after, autumn close | summer |
autumn overview).

## ADR-044 Frame-rate pass: render scale, shadow cache, screen-density grass, cheaper GI/AO while moving (accepted, 2026-11-21)
**Context.** User: "scaled-down project, top-of-the-line MacBook Pro, struggles to hit 60 fps". Measured: the editor
rendered at full Retina resolution (2560×1440 window = 3.6 MP, 1.8× 1080p) with no internal scale; every shadow
cascade was redrawn each frame; trees cost 5.6 ms at 1080p in the forest but the profiler charged them to grass (tree
draws shared the profiled grass passes); and `bench`'s "GPU frame time" sums pass timestamps, which overlap on Apple
GPUs (forest: 16.8 ms summed vs 11.2 ms wall).
**Decision.**
1. *Render scale* (editor): internal resolution = window × scale, default 1 / `scale_factor` (logical resolution: half
   each way on Retina, unchanged on 1× displays); `GOUACHE_RENDER_SCALE` and a panel slider (25-100 %) override. The
   present pass upscales with a 5-tap Catmull-Rom (exact copy at scale 1). Wind lines rasterise ≥ 2 px with
   coverage as alpha (thin aliased strokes broke into dashes once upscaled).
2. *Shadow cache*: per cascade, the static casters (terrain, rocks, bark) render into a cached layer keyed by the
   cascade matrix, a static-geometry generation (scene/vertex/rock-drape/tree/shader changes bump it), the bark LOD
   signature and whether animated casters exist. Each frame the layer is copied into the live map
   (`copy_texture_to_texture`) and only grass + canopies draw on top; with no animated casters the live map is the
   layer (no copy). Each cascade holds its own sun direction and follows the real sun once the change would move an
   8 m caster's shadow half a texel (a running day refreshes the scene cascade a few times a second). The min-depth
   reduce runs only for cascades that changed. A fullscreen frag_depth copy cost 0.8-1.1 ms per 4096² map (depth
   output defeats Apple HSR) — rejected. `GOUACHE_SHADOW_CACHE=0` re-renders every frame (A/B). Output is identical
   (ΔE 0.002 with the grass changes off).
3. *Grass*: a screen-density cap in the spawn — where cells come closer than 5 px on screen, a share ∝ spacing² stays
   and widens by 1/share (blades near the cut-off grow in) — so overdraw stops growing with distance (forest
   overview: 160k → 61k far blades). Shadow casting thins with on-screen size: plants under 40 px cast with
   probability ∝ size (≥ 25 %) and are widened 1/p in the map, keeping the shadowed share. A hard "no grass shadow
   beyond ~24 m" cut was tried first and rejected: it brightened and flattened the G1 field (ΔE 2.95).
4. *GI/AO while not still*: GTAO 2 slices instead of 3; SSGI traces a checkerboard (alternating each frame, packed
   dispatch) and the temporal pass keeps the other pixels' history or borrows traced neighbours. Still frames (shots,
   idle editor) keep full quality.
Tooling: tree draws get their own profiler slots (`trees_gbuffer`, `trees_shadow`, `trees_shadow_near`); `bench`
prints wall p50 + CPU encode time and foliage instance counts; `GOUACHE_BENCH_WALL=1` drops timestamps (wall only);
`GOUACHE_EDITOR_VSYNC=0` presents without vsync (frame times not quantised to the refresh).
**Result** (docs/BENCH.md "ADR-044"): 1080p wall −6 to −16 % per view; editor on a 2560×1440 Retina window, forest
18.2 → 8.4-9.3 ms/frame at the default scale (17.0 at scale 1), at the 120 Hz display cap.
**Evidence.** docs/shots/perf/adr044_still_before_after.png (still shots HEAD | new: G1 ΔE 0.62, meadow 0.45, forest
0.25, pass overview 1.28 — its far field reads slightly lighter/smoother, both grass rules contribute equally);
docs/shots/perf/adr044_motion_before_after.png (last orbit frame of `stability`, G1 + meadow; orbit ΔY/frame 0.0254 →
0.0262).
**Not yet.** Trees are now the largest cost (forest 1080p: canopy G-buffer 2.3 ms, canopy shadows 1.3 + 1.3 ms);
the per-frame shadow copy (~0.3 ms per 4096² cascade) makes the cache a small loss on light scenes (G1 +0.2 ms);
temporal upscaling (TAAU) instead of the spatial upscale; sculpting is CPU-bound at ~5 ms/frame.

## ADR-045 Live-frame image stability: TAA un-jitter, denoised sun visibility (accepted, 2026-11-21)
**Context.** User, after ADR-044: "the image is very grainy and even shaking a bit". Isolated with the `stability`
static-camera run (live frames) and editor captures: none of ADR-044's renderer changes altered temporal noise
(0.0090-0.0091 with each toggled off); both artefacts predate it and the 0.5 render scale doubled them on screen.
1. *Shake*: the TAA reconstructs the sample's world position with the jittered inverse but reprojects with the
   unjittered previous matrix, so even a still camera re-sampled its history at this frame's sub-pixel jitter: the
   image random-walked by up to ~½ pixel.
2. *Grain*: a regular screen-door pattern, gone only when the PCSS rotation noise is frozen (GTAO and SSGI noise
   frozen: no change). 8+8 taps (4+4 on canopy) rotated by interleaved-gradient noise rely on TAA, which keeps only a
   10 % live window: the pattern survived at a few % luminance. Still shots accumulate fully, so look-dev never saw it.
**Decision.** (1) accumulate.wgsl shifts the history lookup back by the jitter. (2) PCSS moves out of lighting into
`sun_shadow.wgsl` (r32float visibility per pixel); `shadow_filter.wgsl` denoises it on live frames with a 3×3 tent
weighted by relative view depth (wider when grazing), normal similarity and material tag — IGN spreads the rotations
evenly over any 3×3 — and passes still frames through, so shots are unchanged (ΔE ≤ 0.002). Lighting reads the result.
`GOUACHE_MOVING_LITE=0` keeps still-frame GI/AO quality on live frames (ADR-044 A/B).
**Result.** Live static-camera noise (1280×720): meadow 0.0091 → 0.0033, forest 0.0057 → 0.0017; orbit 0.0296 →
0.0284; motion sharpness 0.92-0.94 → 0.90 (shadow blur). Lighting slot +0.5 ms (forest 2.1 ms), wall p50 unchanged.
**Not yet.** A faint residue remains at render scale 0.5 (upscaled); temporal upsampling (TAAU) would resolve
noise at window resolution.

## ADR-046 Render settings screen: presets + every speed/quality trade-off live (accepted, 2026-11-21)
**Context.** User, after ADR-045: "I don't see any changes to the grain. Build a settings screen with presets and full
control over what you're changing." The ADR-044/045 trade-offs were shader constants and env switches.
**Decision.** `gouache_render::Quality` (serde) holds every knob: shadow cache, live shadow denoise, PCSS blocker /
filter taps, GTAO slices while moving and steps, SSGI checkerboard, TAA live blend / clamp / jitter compensation,
grass thinning spacing (0 = off), grass shadow caster share, wind line min width. They reach the shaders as uniforms
(`Frame.quality`, `quality2`; `GrassUniforms.quality`); `Renderer::set_quality`, `set_view`, `set_profiling` change
them at runtime. The editor's "Render settings" window (F2, or `GOUACHE_EDITOR_SETTINGS=1`) adds render scale,
upscale filter (sharp Catmull-Rom / soft bilinear), vsync, debug views and live per-pass GPU timings, each with a
tooltip saying what it costs and buys. Presets: Performance (50 %, 6+6 taps, thin at 6 px), **Balanced (default:
75 %)**, Quality (100 %, full GI/AO live, thin at 3 px), Original (the engine before ADR-044/045 incl. the TAA wander,
for A/B); any edit shows "Custom". Saved to `~/.config/gouache/editor_render.json` (`GOUACHE_EDITOR_PREFS`
overrides; smoke tests never save). `Quality::default()` reproduces ADR-045 exactly (stills ΔE ≤ 0.002, live noise
identical). The default render scale moves from 1 / scale_factor (50 % on Retina) to 75 %: at 50 % every noise and
aliasing pixel is a 2×2 block on screen.

## ADR-047 Live GTAO denoise: the crawling grain in shade (accepted, 2026-11-21)
**Context.** User (screenshots): grain that moves, in dark areas, on the ground and the grass — in every preset.
Converged stills and sunlit blades were clean; live frames (`shot` with `GOUACHE_DISTURB`, `--view ao`) showed the AO
buffer heavily speckled. GTAO runs at half resolution with a white-noise step offset and had no denoise of its own: it
relied on the final TAA, whose history the wind-moved grass keeps rejecting, so the raw noise reached the image
wherever indirect light (multiplied by AO) dominates — i.e. in shade. ADR-045's shadow denoise did not touch it.
**Decision.** `ao_filter.wgsl`: half-res 5×5 B-spline blur of AO + bent normal, weighted by relative view depth and
normal similarity (shared half-res geometry), on live frames; on those frames GTAO's slice rotation and step offset
use interleaved-gradient noise on the half-res grid (evenly spread over a 5×5 window). Still frames pass through and
keep their noise sequence (shots unchanged, ΔE 0.002). Lighting reads the filtered AO. `Quality::ao_denoise` (on;
off in the Original preset) and an F2 toggle.
**Evidence.** docs/shots/perf/adr047_ao_denoise.png (live AO view off | on; native-resolution shaded grass off | on).

## ADR-048 Foliage motion vectors, temporal AO; honest frame-time readout (accepted, 2026-11-21)
**Context.** User: "still a lot of noise, even when not moving (moving noise on a still frame)" and "only ~100 fps on a
still frame, Performance preset, vsync off". The editor's frames are always live (wind, running day), so nothing
converges. Diagnosis on a view like the user's (g2_base, 08:48), live vs converged still, toggling one contributor at a
time: (1) with wind, grass and flowers had no motion vectors — TAA and the SSGI history reprojected them with the
camera only, rejected the history and showed each frame's raw noise; (2) even without wind, the AO left streaky grain
on blades: the 5×5 spatial denoise (ADR-047) finds few same-blade neighbours on thin grass and AO had no history of
its own (TAA keeps ~¼ of its per-frame noise). Turning AO off removed most of the streaks; GI and PCSS mattered less.
Performance: `sample` showed the editor's main thread ~70 % blocked in `CAMetalLayer nextDrawable`: a macOS window gets
drawables at the display refresh (120 Hz), vsync or not; the headless frame is ~6 ms (≈165 fps) at 1280×720.
**Decision.** (1) Blades and flowers store their previous bend (wind evaluated at last frame's wind state,
`GrassUniforms.wind_prev`; plants 48 → 64 bytes); a velocity pass redraws them (invariant positions, depth Equal
against the G-buffer) into an rgba16f target (rg = previous − current uv, b = previous view depth, a = valid);
accumulate.wgsl and ssgi_temporal.wgsl reproject with it where valid. `Quality::motion_vectors` (on; off in Original)
+ F2 toggle. Cost ~0.7 ms at 720p (vertex work of the redraw). (2) `ao_temporal.wgsl`: half-res AO history
(ping-pong, view depth + length), reprojected like SSGI, up to 16 frames on live frames, before the spatial denoise;
still frames pass through (shots unchanged, ΔE ≤ 0.002). (3) The profiler reports the GPU frame span (first pass
start → last pass end); F2 shows it beside the wall frame time, explaining that the wall time includes waiting for the
display and that macOS lowers the GPU clock when frames wait (so the in-editor GPU time rises toward the refresh
interval; `gouache_cli bench` measures full speed). Editor smoke: `GOUACHE_EDITOR_IDLE=1` (no scripted input),
`GOUACHE_EDITOR_SHOT_FRAMES=k` (last k frames), `GOUACHE_EDITOR_PROFILE=1`.
**Evidence.** docs/shots/perf/adr048_live_grain.png (live, no wind: before | after; live with wind: before motion
vectors and AO history | after).
**Not yet.** Canopy leaves and tufts have no motion vectors; a faint residue of AO grain remains on thin blades.

## ADR-049 Footprint-sized PCSS reads (accepted, 2026-11-21)
**Context.** User: Balanced struggles at ~40 fps. On a close view like theirs (g2_base, 2088×1296 = Balanced in their
window) a frame was 15.7 ms at full clock, and macOS presents on 120 Hz ticks, so 17-20 ms frames show every 25 ms.
Lighting was 7.9 ms of it. Tap tests: 1+1 PCSS taps → 1.8 ms; one rotation per 8×8 tile → 2.0 ms with the same taps,
so ~75 % was cache misses: in a 16 m near cascade a 4 m penumbra spans ~1000 full-res texels (128 of the min map),
and per-pixel rotations scatter neighbouring pixels' taps. Tile rotations would cut it but make the noise blocky.
**Decision.** The min-depth chain becomes one mip-mapped rg32f texture per cascade (1024² → 32²): r = block min, g =
the depth near the block centre (a plain coarser shadow map). The blocker search reads the level where its disc spans
~16 texels (level 1 = 512² minimum, as before for small searches). Soft edges wider than 16 full-res texels compare
against g at the level where the kernel spans ~16 texels (manual bilinear compare), blended in over 16-32 texels;
contact shadows keep the exact hardware compare. Comparing against the block min instead (first try) darkened dense
grass (meadow ΔE 5.3): any block holds a blade tip. `Quality::pcss_mips` (on; off in Original), F2 toggle.
**Result.** Close view at 2088×1296: lighting 7.9 → 2.3 ms, frame 15.7 → 9.9 ms (HEAD and new interleaved);
g2_overview lighting 4.5 → 3.0 ms, frame 12.3 → 11.1 ms. Editor at 2560×1440 Balanced on the close view: 8.4 ms/frame
(the 120 Hz cap). Stills: meadow ΔE 0.67 (path shadow by the rock slightly darker), G1 0.32, forest 0.16, overview 0.18.
**Evidence.** docs/shots/perf/adr049_pcss_footprint.png (meadow before | after).

## ADR-050 Temporal upscaling (TAAU) (accepted, 2026-11-21)
**Context.** User: Balanced (75 %) in a 3600×2260 window, a few trees: 48 fps. Frame cost is ~3 ms fixed + ~3.3 ms per
internal megapixel (g4_floor: 18.0 ms at 2700×1695, 6.8 at 1350×848); 4.6 MP was simply a lot of pixels for ~15
full-screen passes. A spatial upscale from 50 % was blurry and stair-stepped.
**Decision.** `RenderSettings::output` / `Renderer::resize_upscaled`: the scene renders at the internal size; the TAA
history, bloom, tonemap, wind lines and LDR output run at the output (window) size (`Frame.out_res`). accumulate.wgsl
`main_up`: each output pixel gathers the 3×3 nearest current samples at their unjittered positions with a Gaussian
(σ 0.47 output px), reprojects the history from the closest depth of the 3×3 (or the foliage motion vector), clamps
it to the samples' neighbourhood and blends by the nearest sample's weight; the blend grows with screen motion
(stability: motion sharpness 0.745 → 0.871 at 50 %, native 0.896). Still frames accumulate a confidence-weighted
average. Wind lines depth-test manually (attachment sizes differ). Output = internal keeps the previous path (shots
ΔE 0.000-0.002). Editor: upscale mode "Temporal" (default); presets Performance 40 %, Balanced 50 %, Quality 75 %
(all temporal), Original native. CLI: `GOUACHE_RENDER_SCALE=s` for `shot`/`bench`/`stability`.
**Result** (3600×2260 output, full clock): g4_floor 29.3 ms native → 11.7 ms at 50 % TAAU (Balanced, before ADR-051);
close view 24.0 → 10.1 ms. Live 50 % TAAU is close to native at pixel level and much cleaner than the spatial
upscale (docs/shots/perf/adr050_taau_zoom.png: native | spatial 50 % | TAAU 50 % | TAAU 67 %); static-camera noise is
lower than native (0.0020 vs 0.0028).

## ADR-051 AO/GI pixel budget (accepted, 2026-11-21)
**Context.** GTAO and SSGI ran at exactly half the internal resolution, so their cost grew with the window (1.15 MP of
AO/GI at 4.6 MP internal).
**Decision.** Factor F = max(2, √(internal px / budget)), rounded up to 1/8, `Quality::gi_budget_mp` (default 0.55 MP ≈
half of 1080p; 0 = always half; Original 0); `Frame.lowres` (F, 1/F) and `lowres_px` replace the hard-coded ×2 in
half_geo, ssao, ao_temporal, ssgi_trace/temporal and the lighting upsample; targets rebuild when F changes. F2 slider.
**Result** (3600×2260 output): g4_floor 75 % 19.4 → 15.2 ms, native 29.5 → 19.2 ms; close view 75 % 16.3 → 14.1 ms,
native 24.3 → 16.4 ms. At ≤ 1080p internal F = 2 (unchanged). Look: ΔE 0.48 (forest floor still), 0.09 (live close
view); docs/shots/perf/adr051_gi_budget.png (budget off | on).

## ADR-052 Motion vectors written by the G-buffer draw (accepted, 2026-11-21)
**Context.** ADR-048 redrew grass and flowers in a separate velocity pass (depth Equal); the profiler charged it
0.7-1.4 ms.
**Decision.** The G-buffer pass gets a third target (motion, rgba16f). Static pipelines declare it with an empty write
mask (it keeps its clear value: camera reprojection); grass (near, far, tufts) and flowers carry their unjittered
current and previous clip positions as varyings and write the motion in the same draw (`GrassUniforms.quality.w`
switches it). The velocity pass, its three pipelines, the `@invariant` positions and the profiler slot are gone.
**Result.** Identical images (still ΔE 0.002, live ΔE 0.002 vs the two-pass version). Wall time barely changes
(close view 10.09 → 10.07 ms, g4_floor 11.71 → 11.66 ms at 3600×2260, 50 % TAAU): the separate pass overlapped other
GPU work, so its profiled 0.7 ms was not on the critical path. Kept as a simplification. Lesson recorded for the next
steps: judge by wall-time A/B, not by pass timestamps.

## ADR-053 Dynamic resolution (accepted, 2026-11-21)
**Context.** macOS presents on refresh ticks: a 9 ms frame shows at 60 fps on a 120 Hz display, so a fixed scale either
wastes headroom or drops a whole tick in heavier views. Temporal upscaling (ADR-050) makes the internal resolution
free to move.
**Decision.** Editor controller (temporal upscaling only), judged on the present-to-present interval: three frames
over 1.3× the target interval step the scale down 10 %; ~0.75 s of frames under 1.15× probe up 5 %, staying under
97 % of the last scale that missed for 4 s; 2.5 % steps between `min_scale` and the slider (now "Max scale").
Frames after an idle gap (> 100 ms) or with > 2 ms of sculpt CPU work are not judged. The renderer's
`resize_upscaled` keeps the output-resolution targets (TAA history, bloom, LDR) and the accumulation when the output
size is unchanged, so a scale step does not flash; internal targets and AO/GI histories are rebuilt. Prefs:
`dynamic`, `target_fps` (60/120), `min_scale`; presets Performance 120 fps 30-50 %, Balanced 120 fps 40-75 %, Quality
60 fps 50-100 %, Original off. F2 shows the current scale.
**Result.** 2560×1440 window, vsync on, idle camera, 600 frames: g4_floor settles at 50 % (1280×720) at 8.34 ms/frame
(the 120 Hz tick; a fixed 75 % ran at ~11 ms = 60-90 fps); g1_ref01 at 52.5 %.

## ADR-054 Packed G-buffer normal, 2-channel motion target (accepted, 2026-11-21)
**Context.** User asked for smaller intermediate formats. Wall-time A/B at 3600×2260 output, 50 % TAAU (stub one pass,
measure the frame): AO 1.8 / 1.5 ms (GTAO trace 1.55, history 0.3, blur 0.46), TAAU 1.6 / 0.8, shadow mask 1.4 / 1.2
(PCSS 0.93, blur 0.55), GI history + blurs 1.1 / 0.9, GI trace 1.0 / 0.6, bloom / tonemap / lighting 0.25-0.5 each
(g4_floor / close grass view).
**Decision.** The G-buffer normal (read by most screen passes, nine times per pixel in the shadow blur) becomes
rgba8unorm: octahedral normal at 12 + 12 bits over rgb (~0.05° error), the 8-bit material tag in a (`gb_pack` /
`gb_unpack`, common.wgsl); half of rgba16f. The motion target becomes rg16float, cleared to a sentinel (MOTION_NONE)
meaning "camera reprojection"; history depth tests on moving foliage use the current view depth (wind motion is
sideways). Images: stills ΔE 0.005-0.04, live 0.007; stability metrics unchanged (native 0.0085 / 0.895, 50 % TAAU
0.0110 / 0.871).
**Result.** Small: 11.66 → 11.55 ms (g4_floor), 10.07 → 9.97 ms (close view). The screen passes are latency/ALU-bound,
not bandwidth-bound: reading GTAO's horizon taps from the 4× smaller AO-resolution depth instead of full-res depth
(tried, reverted) changed nothing either. Further gains there need fewer or cheaper taps (e.g. GTAO steps, shadow
blur kernel), which trade image quality — left to the F2 sliders.

## ADR-055 Trees: no LOD work for now (measured) (accepted, 2026-11-21)
**Context.** Planned: impostors for far crowns and coarser canopy shadows, from a 5.6 ms tree figure (1080p, native,
pass timestamps — which overlap on Apple GPUs and overstated it).
**Measurement.** Wall time at 3600×2260 output with every canopy draw collapsed (cards, mid cards, crown masses, canopy
shadows, litter, falling leaves) vs normal: 50 % TAAU — g4_trees 11.30 vs 11.54 ms, g4_see_through 11.18 vs 10.99,
g4_forest 13.09 vs 12.91, g4_floor 11.57 vs 11.41; native — 18.62 vs 19.26, 18.40 vs 18.33, 24.35 vs 22.82.
**Decision.** Not worth the complexity: the canopy costs ≤ 0.2 ms at the editor's default scales (removing it can even
cost more: the ground it hid gets shaded), 1.5 ms only for the 400-tree forest at native resolution, which dynamic
resolution (ADR-053) absorbs. Revisit with far larger forests.

## ADR-056 Zoom-LOD grass scatters over its level span (no lattice) (accepted, 2026-11-21)
**Context.** User: "grass at a distance, when simplified, forms a grid; it kills the organic vibe" (long-standing).
The zoom LOD (ADR-019) visits every 2^L-th cell of a fixed world grid, but each plant stayed jittered inside its own
0.12 m cell, so at level 2 (focus ≈ 100 m, the default overview) every blade sat in one corner of a 4×4-cell block:
visible diagonal rows of blades.
**Decision.** `lod_span(cell)`: a cell whose index is a multiple of 2^k (kept up to level k) scatters its plant over
2^k cells (k ≤ 7); blades and flowers. Positions still never depend on the zoom level, so nothing reshuffles while
zooming; every level is a random scatter of the full spacing.
**Result.** docs/shots/g3/lod_scatter_before_after.png (g2_overview at 3600×2260: rows | scatter). Near views keep
their character (different blade instances: ΔE 2.4-3.1 from placement, not look). The scatter has natural gaps where
the lattice was uniform, so far fields read a little patchier.

## ADR-057 G4 closed; far trees painted into terrain colour moved to G13 (accepted, 2026-11-21)
**Context.** User: "what's left on G4? if nothing go to G5". Spec G4 items all exist (ADR-032…043, 055): 11
species + shrubs/hedges, seed/age/size/lean/health, brush + place tool + edit gizmo + spring growth, canopy
translucency/AO/seasons, procedural leaf masks and bark, root flare and fork blends, wind, falling leaves and litter,
LOD (fewer cards → merged crown masses). Ref 01 canopy match was waived by the user (looks approved).
**Decision.** G4 is closed and tagged `g4`. The one open item, trees carried by painted terrain colour beyond 400 m
(§7), has nothing to act on yet: scenes are ≤ ~150 m and fade at the diorama edge (≈ 56-74 m), so no tree is ever
that far. It moves to G13 (whole-world overview, painterly distance), where worlds reach that range.

## ADR-058 Water stage 1: filled surfaces, forward water pass, wet ground (accepted, 2026-11-21)
**Context.** G5 start. Water existed only as intent (`WaterIntent` discs from the pond brush) shaping the rock and
grass masks; nothing drew it.
**Decision.** (1) *Surface* (`gouache_procgen::water`, CPU, deterministic): per distinct level, a FIFO flood fill
over the heightfield from the discs through samples below the level, bounded to 1.7 × each disc's radius (the pond
brush's waterline sits at ≈ 1.43 ×; a pond on a slope cannot spill down the hill); mesh = flat quads over the filled
samples + one cell of margin, so the ground's depth cuts the true shoreline. 0.12 ms for `g5_water`; the editor
re-derives it when an edit touches a body's reach or the water intent changes (undo/redo). (2) *Pass*
(`water.wgsl`): a render pass after deferred lighting, before TAA, into the HDR target + the motion target (TAA
reprojects the surface, not the ground under it); manual depth test against the opaque depth. Refraction: this
frame's unhazed radiance, shifted by the ripple slope (scaled by the water under the pixel, so the waterline does not
move), Beer absorption (σ = 2.4/1.3/1.1 per m) + dark teal in-scatter lit by sky SH and the shadowed sun.
Reflection: screen march (28 geometric steps + 4 bisections, back-face rejection) → SDF volume (banks, crowns as
cluster spheres) → the painted sky backdrop; reflectance = mix(0.2, 1, Schlick) (stylised). GGX sun glint shadowed by
4 compare taps on the scene cascade. Ripples: 7 directional deep-water waves (ω² = gk) + drifting value noise, each
faded once smaller than its footprint. Faint broken foam where the water is < 3 cm deep. Then `apply_haze` — the
haze/fog/diorama-edge code moved from lighting.wgsl into haze.wgsl so both apply it identically; `vnoise3` moved to
common.wgsl. (3) *Ground*: `RockSample` gains `submerged` (≥ 5 cm under a reachable level) and `wet` (+ a 15 cm band
above the waterline): wet ground darkens, the floor is olive silt, grass stays off submerged ground. Depth comes from
the same single pass as `water_at` (a second loop cost +1 ms of sculpt CPU; merged + early-out: 7.3 → 7.55 ms).
**Cost.** g5_pond 1080p wall p50 11.57 → 12.16 ms (pond ≈ ¼ of the frame); the pass timestamp reads 6.6 ms but
timestamps overlap on Apple GPUs (ADR-055). `GOUACHE_WATER=0` leaves water out of CLI shots/bench.
**Not yet.** Floating leaves, lily pads, reeds in water, ducks, rivers/flow maps, cascades, editor water-level
handle, water visible live during a pond stroke (discs register at stroke end), the SDF march (96 steps) for every
off-screen reflection.

## ADR-059 Banks are rock only where steep; pond pits with gentle banks; non-repeating ripples (accepted, 2026-11-21)
**Context.** User on stage 1: "a pond shouldn't be forcefully surrounded by rocks"; "water shouldn't be limited to
ponds, the goal is rivers and waterfalls"; "the water surface has repeating patterns".
**Decision.** (1) The shore band no longer adds rock (`RockSpec::shore_amount` removed, also from the scene files):
banks follow the same rule as all ground — rock only past 35° — and the band only muddies them (mud 0.6 → 0.35,
grass thinning 0.7 → 0.3). Submerged ground never carries rock slabs. (2) Pond pits use `pond_bank` (t² from the
rim to the flat core) instead of smootherstep: gentle at the rim where the waterline falls, steep under water. The
editor's default pond (8 m, 1.5 m deep, core 0.5) keeps its bank under ~24°; narrow deep ponds still get rock walls
by the slope rule. Replays of existing pond strokes change shape (test content only; `g5_water` strokes widened to
natural proportions). (3) Ripples: a sum of 7 sine trains tiled visibly → 4 octaves of drifting, evolving value
noise, each rotated by the golden angle and scaled ×2.13 (no lattice alignment, no period), slopes by central
differences. Waterline foam removed (it read as a bright rim; foam returns with fast water) and the stylised
reflectance floor fades in over the first 5 cm of depth. (4) Still frames hold the shader clock like the foliage wind:
shots show one crisp moment of the ripples instead of 1.6 s averaged.
**Evidence.** docs/shots/g5/stage1b_banks_ripples.png (g5_pond | g5_pond_low).
**Next.** Rivers and waterfalls (ADR-060).

## ADR-060 Rivers and waterfalls: a river brush whose falls come from the ground (accepted, 2026-11-21)
**Context.** User: "water shouldn't be limited to ponds, the goal is to be able to make rivers and waterfalls."
Spec G5: "drag a river over a drop … stepped drops, foam strokes, plunge-pool ripples, flow-map streaks".
**Decision.** (1) *Intent*: `BrushKind::River { depth }` — the stroke stores only the dragged path, radius (channel
carve radius), bank core and bed depth. (2) *Derived by rule* (`gouache_procgen::river`, deterministic): water
runs downhill (a path dragged uphill is flipped); the surface is the running minimum of the ground along the path
(lowest of centre and both sides at half the radius) minus a freeboard of 0.35 × depth, so it never rises; a
backward pass spreads small steps (≤ 0.25 m per 0.5 m sample) into a slope of ≤ 8 % (the raw staircase foamed like
a row of tiny falls), while bigger drops stay crisp — *those are the waterfalls*, wherever the ground drops (a
terrace riser, a plateau edge). Plunge pools at the foot of every fall: radius × 1.35, bed × 1.6. Channel carved with
the pond bank profile (only lowers), nearest segment rasterised per segment box. `RiverIntent` lives in
`TerrainFeatures::rivers`, never saved (`serde(skip)`), re-derived from the strokes on replay; masks (`water_at`:
inside, shore, depth → wet/silt/no grass, no rock on the bed) query it through 16-segment chunk boxes. Banks and
fall walls are rock only by the 35° rule. (3) *Surface*: a 9-wide ribbon per 0.5 m sample + a cap row past each end
(hidden by the channel's round ends), per-vertex normal and flow [dir × speed, speed, foam]; speed from slope,
foam = falls (slope 0.35 → 1.2) decaying downstream over 1.5 radii + some on rapids. `WaterMesh` now carries
normals and flow for ponds too (40-byte vertices). (4) *Shader*: ripples in the surface's own frame, carried along
the flow by two layers restarting half a period apart (no endless shear), stronger with speed; whitewater =
strand noise on chutes/falls and drifting patches on flat water, blended by steepness (scaling one noise's
coordinates by an interpolated steepness gave chevrons), always leaving gaps; lit wrapped + back-scattered sun so
backlit falls glow. (5) *Editor*: River tool (key W, "Channel depth" slider); while dragging, the whole course is
re-laid from the stroke's starting heights (like the ramp) and shown live; undo/redo replays it. Panel tool keys are
explicit (`Tool::key`).
**Cost.** g5_falls (falls fill the view) 1080p wall p50 10.92 → 12.04 ms. Editor river drag ~20 ms/frame CPU
(full re-layout + carve + masks per mouse move).
**Not yet.** Mist particles and plunge-pool ripple rings; a ribbon can float where one bank is lower than the
surface (river along a side slope); tight bends self-overlap on the inner side; rivers do not merge (two strokes =
two ribbons); river drag CPU; floating leaves, lily pads, reeds in water, ducks.

## ADR-061 One water tool: dig, follow the terrain, current from the slope; plants by current; stylised water (accepted, 2026-11-21)
**Context.** User on ADR-060: "for me there is only 1 water tool, when placing water it digs down and follows the
shape of the terrain it draws over. The inclination of the terrain determines the current and waterfall. The current
waterfall implementation is bugged [reference: blue sheet with white strands, white foam mass at the foot, flecks
downstream]. No current gets lilypads and cattails, low current gets cattails, high current doesn't get foliage. For
the water style, I want something less reflective, more stylized [references: clear turquoise shallows, deep blue,
caustics, crisp white rims around rocks and banks, white flecks]." Supersedes the pond/river split of ADR-058/060.
**Decision.** (1) *One tool* (`BrushKind::Water { depth }`, editor key 8 or W, "Water"): a click is a pond (a path
shorter than half the radius collapses to one point, a round pit), a drag is water along the path. Legacy `Pond`
strokes still replay (G2 scenes). (2) *Layout* (`gouache_procgen::water_body`): surface = the higher of the running
minima of the lowest bank (centre and ±0.75 R; all round for a pond) from both ends, minus a freeboard — the terrain
where it slopes, water never climbs, flows from both ends meet and pool at the bottom; small steps spread into ≤ 8 %
both ways, drops > 0.25 m per 0.5 m stay falls; current per point from the slope (still < 0.4 %, speed 5·√slope m/s,
slow < 1.2 m/s ≤ fast), foam from falls carried downstream ~2.5 radii, plunge pools. (3) *Surface mesh*: the
heightfield grid over 0.8 × the carve radius, each vertex at its nearest course point's surface (ponds, bends and
falls without special cases — the ADR-060 ribbon overlapped on bends and floated over low banks); normals from the
grid; flow/foam per vertex. (4) *Speed*: a dense nearest map rasterised per segment (carve, mesh) and a per-body
lookup grid on the heightfield samples (masks, grass, terrain colours query it as an array read). (5) *Plants by
current* (`water_plants`, static scene mesh, deterministic 0.6 m jittered lattice): still water → lily pads (18 %
flowering, pink or white) where ≥ 0.3 m deep, and cattails; slow → cattails only (shallows −0.12…0.45 m); fast or
foamy → none; reeds on banks thin out beside fast water. (6) *Stylised shading* (water.wgsl): body colour by path
length — clear (floor visible, turquoise tint, caustics) → shallow turquoise → deep blue, lit like an albedo; moving
water more opaque; reflections physical Fresnel × 0.6, no floor; one crisp white (cel edge, lumpy soft shading) for
rims (water < 6 cm, noise-broken so it pinches out), sparkle flecks (denser near rims), and whitewater: strands on
sheets from ~30°, a solid foam mass at the foot, flecks downstream; falling sheets a lighter opaque blue.
**Cost.** g5_pond 1080p wall p50 10.36 → 12.63 ms (water + plants filling most of the view). Editor: a large water
drag re-lays the whole course each move; uphill drags change the flow of the whole course every move, so the whole
body re-derives (~35 ms/frame CPU at radius 8; raise brush ~5 ms).
**Not yet.** Mist; plant sway; ducks; merging two water strokes into one body; editor drag cost for long uphill
strokes; the ref 02 water match.

## ADR-062 Water plants reach the editor; strokes merge; natural colour, no caustics (accepted, 2026-11-21)
**Context.** User: "on my end there are no cattails or lilypads, that's a bug"; "the water is too blue, make it more
natural, caustics are too much, remove them"; "multiple strokes must be able to merge".
**Decision.** (1) *Bug*: the editor's background rebuild only uploaded scene meshes when the scene had buildings or
trees; plants are scene meshes, so a scene without either never showed them (CLI shots and the tree-filled test scene
did). Meshes now upload while there is water, and once more after the last body goes; test
`a_water_stroke_uploads_its_plants_without_trees_or_buildings`. (2) *Merging*: a stroke is laid onto the water
already there — where its course runs inside existing water (bodies' water width, legacy pond discs) the ground is
replaced by that surface + freeboard, so a stream ends at a pond's level and joins another stream. All bodies mesh
as one surface (`bodies_mesh`): where footprints overlap the lower surface wins (water drains into it), then the
faster current; no double rims or z-fighting. Plants scatter on one lattice over the merged water (`merged_hit`), so
overlaps do not double them. Test `a_stream_into_a_pond_merges_into_one_surface`. (3) *Colour*: muted green-teal
instead of saturated blue (shallow sRGB ≈ 96,140,120; deep ≈ 48,77,75; clear tint greener); caustics removed.
**Evidence.** docs/shots/g5/stage4_natural_merged.png (pond low | pond 45° | stream + fall | top).

## ADR-063 Terrain tools update the water (accepted, 2026-11-21)
**Context.** User: "using other terrain tools in the water should update the water". A body's level, current and
falls were fixed when its stroke was drawn.
**Decision.** (1) Each `WaterBody` keeps its stroke (path as drawn, radius, depth); `Heightfield::relayout_water`
lays every body out again over the current terrain, in stroke order, without digging again. Replay runs it after all
edits (`scene_build::terrain`); the editor runs it on any frame whose edits touched a body's reach and re-derives the
changed area (wet ground, grass, masks, terrain colours), then the surface and plants follow. (2) For that to be
stable the level is read only from banks outside anything the water digs: across the course at 1.4 × R (plunge
pools reach 1.35 R), all round for a pond; the centreline is no longer sampled (re-laying over its own pit gave the
same answer only by accident). (3) Water does not drain into water: a bank sample inside other water counts at that
water's surface (a channel dug through a pond's rim drained the pond to a puddle on the first try), and during a
relayout every other body counts, including strokes drawn later. (4) Touching bodies connect: where other water
comes within this water's own width, the course may drain into it (min with that level), so a channel beside a pond
slopes down into it instead of standing 0.4 m above it with a jagged seam.
**Behaviour.** Raising an island inside a pond keeps its level; cutting a bank drains it to the cut; lowering ground
under a stream lowers its surface there; reshaping a drop makes or removes a fall. Tests
`terrain_edits_after_the_water_update_it`, `lowering_ground_under_a_stream_lowers_its_surface`.
**Cost.** Lower brush across `g5_water`'s water: 27.8 ms/frame sculpt CPU (raise on dry ground 5.1 ms); the relayout
redoes every body each frame an edit touches water.
**Evidence.** docs/shots/g5/stage5_terrain_updates_water.png (pond after replay | stream | editor, lower brush on
the pond).

## ADR-064 Water level is fixed by its stroke; other tools only update what the water shows (accepted, 2026-11-23)
**Context.** User on ADR-063: "I did not mean move the surface of the water, just update it. Right now it just digs
infinitely down." ADR-063 re-laid every body after each edit, so lowering ground at the water's edge drained the
water to the new low point — the water followed the Lower brush down without end.
**Decision.** ADR-063's relayout is removed (replay and editor). A body's level, current and falls are set when its
water stroke is drawn and stay. Later terrain edits only update what derives from the terrain: the shoreline (the
ground's depth clips the fixed surface: raised ground becomes an island or a new bank), wet ground/silt/grass masks,
and the plants (rebuilt on stroke end; cattails stand on the new ground). Kept from ADR-063: banks read at 1.4 R
outside the dug area and water counts as bank at its own surface (a stroke painted over earlier water reads the
original banks, so repainting never sinks or digs deeper; test `painting_water_over_water_does_not_dig_deeper`),
and touching bodies connect.
**Cost.** Sculpting near water: 27.8 → 9.4 ms/frame CPU (g5_water, lower/raise smoke).

## ADR-065 Water surface parallel to the ground; falls only past a slope threshold (accepted, 2026-11-23)
**Context.** User: "on a low slope it creates small stairs of waterfalls. I want the surface of the water parallel to
the ground, its angle determines the current, and only after a certain threshold it forms a waterfall." Cause: the
ADR-060/061 step-spreading capped every slope at 8 % working back from downstream, so on steeper ground the surface
lagged behind the ground until the lag exceeded 0.25 m and was kept as a fall — 8 % ramps separated by little falls.
**Decision.** Surface profile = lowest bank − freeboard, Gaussian-smoothed along the course (σ = max(1 m, 0.5 R))
so it follows the slope without terrain noise; the course is split where the bank drops steeper than
`FALL_SLOPE` = 0.6 (≈ 31°) between two samples and each side is smoothed alone, so falls stay crisp and nothing else
becomes one; a smoothed bump may not lift the water more than 0.6 × freeboard over the real bank; then the
two-sided running minimum (water never climbs, pools behind humps, valleys fill from both ends). Current from the
slope as before; fall foam from 0.8-1.5 × the threshold; rapids foam only from slope 0.2. Test
`a_bumpy_slope_is_one_sloping_sheet_not_stairs` (15 % slope with 10 cm bumps: no step > 0.15 m, no foam, mean slope
matches). Scene `g5_slope` (roughened 12 % ramp with a stream), bookmark `g5_slope`.
**Evidence.** docs/shots/g5/stage6_parallel_slope.png (slope stream | plateau fall still forms).

## ADR-066 Falls and slope from the course's own ground; banks only cap the level (accepted, 2026-11-23)
**Context.** User (editor screenshot, two 8 m rivers on g2_base): "still creates a staircase effect on my rivers".
ADR-065 still took the profile and the fall edges from the *lowest bank* 1.4 R out (11 m for an 8 m brush). On a
hillside that sample swings across the slope wherever a hand-drawn course bends or jitters: each swing was a false
cliff (a fall edge) or a dip the running minimum held as a flat pool — pools with lily pads separated by foaming
drops. Reproduced through the editor's drag path (7 steps of 0.13-0.40 m on a downhill river with the ADR-065
layout; none now).
**Decision.** The centreline ground (3-tap median) sets the slope, the current and the fall edges (drop steeper than
`FALL_SLOPE` between samples); it is Gaussian-smoothed between fall edges and the surface sits a freeboard below it.
The banks, sampled at the water's edge (0.75 R across), are smoothed the same way and only cap the level (≥ half a
freeboard below the lower side) — they can no longer create steps. Ground inside another body's carve radius reads
as that water's surface + freeboard (repainting over water never sinks or digs). A stamped pond still reads its
banks all round at 1.4 R. Test `a_wide_meandering_river_on_a_hillside_has_no_false_falls` (8 m radius, jittered
meandering course, 4 % along / 8 % across, bumps: fails at 0.30 m with the ADR-065 layout, passes < 0.12 m). Scene
`g5_wide` + bookmarks `g5_wide`, `g5_wide_close`.
**Evidence.** docs/shots/g5/stage7_no_stairs.png (two wide rivers | close | plateau fall still forms).

## ADR-067 Surface parallel to the ground without "never climbs" pools; water drawn only where it reaches (accepted, 2026-11-23)
**Context.** User after ADR-066: "for me the issue persists" (staircase on rivers). The editor's own profile for a
hillside stroke had no steps, but a sweep of 40 hand-drawn-style 8 m courses on g2_base showed 30-70 % of every river
*still*: the two-sided running minimum ("water never climbs") held the level flat behind each gentle hump of the
smoothed ground and let it descend after it — still pools (lily pads) separated by sloped sections, which reads as
a staircase. Separately, the surface was drawn over a fixed 0.8 R footprint at the river's level, so on a hillside it
could show beyond the downhill bank, cut by straight edges.
**Decision.** (1) The running minimum is gone: the surface is the centreline ground (median-filtered) smoothed with
σ = max(R, 2 m) between fall edges, a freeboard below it, capped by the smoothed side banks — parallel to the ground,
the local angle sets the current (water may rise gently over a small hump, a stylised choice: the user asked for a
surface parallel to the ground). Still water now only where the ground is flat (sweep: 0-20 %, no steps > 0.05 m).
Falls unchanged (FALL_SLOPE). (2) The drawn surface is a flood fill from the course through samples whose ground is
below the surface, within 0.8 R: water never jumps a bank. Masks (wet/silt) and plants are limited to 0.75 R (inside
the side banks). Test `gentle_humps_do_not_make_still_pools` (fails on the ADR-066 layout: 10 of 61 points still).
**Evidence.** docs/shots/g5/stage8_parallel_no_pools.png (hillside 8 m stroke from the editor | two wide rivers |
plateau fall).

## ADR-068 One smooth level per place: no jumps in the water surface (accepted, 2026-11-23)
**Context.** User (scene saved to g2_base.json): "still staircases"; "I want no jumps at all, surface smooth, any jump
breaks the illusion". The saved stroke is one long zigzag (8 m radius, 100 points painted back and forth, passes
~2 m apart). Its profile along the course was smooth, but each pass took the level of the ground along its own
route, and every drawn sample took its *nearest* pass's level: wherever the nearest pass changed the surface jumped
— 2,440 mesh edges with a jump > 8 cm, up to 1.0 m (straight stair lines across the water).
**Decision.** Each body's levels are blurred over its lookup grid when the stroke is laid (`blur_levels`: separable
Gaussian σ = 3 m, two horizontal+vertical rounds), never across a fall: `WaterHit` carries its position along the
course and the count of fall edges before it, and a neighbour is excluded when it is close along the course
(< 4 m) with a fall edge between. Passes far apart along the course (a stroke doubling back) blend into one level.
Blurring stays within a body (a pond keeps its own flat level; bodies still meet by `pick`). The mesh, masks, plants
and later strokes all read the blurred lookup; drawing combines the stored per-body grids (user scene 18 → 1.2 ms).
**Result.** User scene: no mesh edge outside falls steps more than 3.1 cm per 0.25 m cell (the ground's own slope
there); falls unchanged. Test `a_stroke_painted_back_and_forth_is_one_continuous_surface` (< 3.5 cm; 18 cm on the
ADR-067 code).
**Cost / not yet.** ~5 ms per mouse move for the stroke being dragged (layout, carve, blur); a water drag next to the
user's large stroke still measures 64 ms/frame CPU, dominated by the grass/rock mask refresh over the large
re-derived area — next perf item.
**Evidence.** docs/shots/g5/stage9_one_level_per_place.png (user scene | plateau fall | pond | wide rivers).

## ADR-069 Strokes join without a step; meeting water is never a fall (accepted, 2026-11-23)
**Context.** User (g2_base.json with seven more overlapping water strokes): "still jumps". Measured 2,873 mesh edges
with a jump > 3.5 cm (up to 0.53 m) where different strokes overlap: (1) `pick` switches to the lower body abruptly;
(2) worse, a stroke whose course enters another body's water reads that (lower) water as its ground, and the step
was classified as a waterfall — falls are kept crisp, so it stayed a hard edge.
**Decision.** (1) Meeting other water is never a fall: no fall edge where a course sample lies within another body's
carve or a legacy pond disc; the step is smoothed into the join like any slope. (2) Where bodies meet, the combined
levels are blended (same blur; across bodies always, within a body the fall rule) in a 10 m band around every
boundary between bodies (chamfer distance transform), the blend faded from full at the boundary to none at the band
edge (a hard band edge left a 4 cm step). `WaterHit::body` tags the source body. (3) `LOOKUP_REACH` 3.5 → 8 m: the
grass moisture query (7 m) fell back to a search along the whole course next to a long stroke (40-130 ms/frame).
**Result.** User scene: 0 edges > 3.5 cm (worst 3.1 cm per 0.25 m cell = the ground's slope), foam/falls included.
Tests `crossing_strokes_at_different_levels_join_without_a_step` (26 cm step on the ADR-068 code) and the pond-join
test now asserting continuity.
**Cost.** User scene (9 bodies): water drag 175 → ~80 ms/frame CPU; water redraw 23 ms (band blend) — next perf item.
**Evidence.** docs/shots/g5/stage10_strokes_join_smoothly.png (user scene, two views | plateau fall | pond).

## ADR-070 Painted-over water is dry land; cascades on steep slopes (accepted, 2026-11-23)
**Context.** User: "painting terrain on what was previously water doesn't paint grass or rocks; painting water on
this ground puts the water at the original height instead of the new height; I cannot manage to paint cascades."
Causes: (1) the masks counted a body's footprint as water whatever the ground's height now is — raised ground
stayed "submerged/inside water" (no grass, no rock, silt colour); (2) a new stroke read any ground inside an
existing body's carve as that water's level + freeboard, so it inherited the old level; (3) a fall needs a drop
steeper than ~31° between two 0.5 m samples, and the ADR-067 smoothing (σ = max(R, 2 m)) spread any painted slope
below that — no cascade was reachable short of a vertical cliff.
**Decision.** (1) `water_at` scales "inside" by whether the ground is below that water's surface; depth already
did. (2) Other water counts as a stroke's ground/bank only where the ground is no higher than that water + freeboard
+ 15 cm (its dug bank), and as existing water only while it is still there (ground at its course point below its
surface). In the combined surface, water buried > 0.6 m under ground painted up since loses the overlap to water
that is there and does not blend with it. (3) Cascades: course samples steeper than `CASCADE_SLOPE` = 0.25 (≈ 14°)
over ±1 m of the raw centreline ground (away from other water) are excluded from the smoothing, follow the ground,
and are cut into pools of ≈ 0.7 m drop (the run's total split evenly, each pool at its downstream level), every
step a fall edge (crisp, foam). Falls above ~31° unchanged. Tests `a_steep_slope_becomes_a_cascade_of_pools`,
`ground_raised_out_of_water_is_dry_land_and_new_water_takes_its_height` (masks dry, grass density back, new water
at the new height and drawn there). Scene `g5_cascade` (40 % ramp, stream down it) + bookmark.
**Note.** Ground that was under water keeps the mud colour the pond stroke painted until painted over (paint layer).
**Evidence.** docs/shots/g5/stage11_cascades_dry_land.png (cascade | raise brush in a pond (editor) | plateau fall |
pond).

## ADR-071 Water derived from the ground in space, not along the painted path (accepted, 2026-11-23)
**Context.** User's `teest.json`: a stroke painted back and forth over a 7 m cliff edge rendered as a faceted,
broken fall. The course-ordered profile climbed back up the cliff every time the path did (23 "falls" stacked over
one cliff) and each drawn sample took its nearest course point's level. Painting is an area gesture; the drawing
order must not matter.
**Decision.** The course now only gives the footprint (carve radius around the painted path) and the stroke's
radius/depth. `WaterBody::derive_spatial` (run in the layout, from the ground before this stroke digs) builds the
lookup grid directly: ground as the water sees it (other water still there counts at its level + freeboard),
Gaussian-smoothed over the footprint (σ = clamp(0.4 R, 1, 2.5) m) never across a cliff (neighbour difference >
FALL_SLOPE × distance), a freeboard below. Slopes between CASCADE_SLOPE and FALL_SLOPE terrace into a soft
staircase (continuous for any blend weight: risers narrow to 15 % of a step) instead of a quantised one; cliffs stay
discontinuous, so the mesh draws the falling sheet between the top and bottom levels. Current from the level's
gradient; fall foam carried downhill by a chamfer sweep accepting only neighbours at or above (decay 1.2 R); plunge
pools (bed ×1.6) where the level fell > 0.6 m within 2 m. Carving reads the same grid. Per-point attributes are
resampled from it. The per-body course blur is removed; the cross-body join blend no longer crosses a cliff (> 1 m
between bodies). Test `a_stroke_scribbled_across_a_cliff_is_one_fall_whatever_the_order` (fails on ADR-070).
**Evidence.** docs/shots/g5/stage12_spatial_water.png (teest cliff | g2_base ×2 | cascade | plateau fall | pond).

## ADR-072 Waterfall strands fall straight down (accepted, 2026-11-23)
**Context.** User (editor screenshot of the teest fall): "the stripes should always go straight to the bottom, here
they form shapes". The strand pattern was oriented by the per-vertex flow vector, which on a cliff comes from a noisy
level gradient, and its value-noise lattice was sampled in 2D, so thresholded strands turned into chevrons and
polygons.
**Decision.** Falling sheets (steep > 0.1-0.3) use `fall_strands`: a 1D noise profile of one horizontal world
coordinate (x or z, cross-faded by the face's orientation — the face tangent itself wobbles with the mesh normal and
world coordinates amplified the wobble), so every strand edge is exactly vertical; only a soft brightness wave
travels down the sheet. Flat water keeps the flow-oriented patches.
**Evidence.** docs/shots/g5/stage13_vertical_strands.png (teest fall close | teest | plateau fall).

## ADR-073 Waterfall strands on 16 fixed axes; no repeating terms (accepted, 2026-11-23)
**Context.** User on ADR-072: "there are still some angles; it still needs to be organic, no repeating patterns".
The x/z cross-fade slanted strands on faces between the axes; a sine "pulse" travelling down the sheet repeated.
Tried and rejected: a CPU flow-line coordinate propagated down the level grid (a near-vertical face spans too few
horizontal grid cells; the coordinate formed rings) and a slow 2D noise term (thresholded 2D value noise always draws
polygons).
**Decision.** `fall_strands` picks the two nearest of 16 fixed horizontal axes from the face orientation and
cross-fades their patterns; each axis's strands are a 1D function of the across coordinate (three value-noise octaves
at unrelated frequencies, per-axis seed, slow time drift) — edges straight down within ~6° of the fall line on any
face, no period, the sine pulse removed.
**Evidence.** docs/shots/g5/stage14_organic_strands.png (teest fall, three views | plateau fall).

## ADR-074 Waterfall strands fall (accepted, 2026-11-23)
**Context.** User on ADR-073: "the strands are static vertical lines now — not what I expected". Strands were a
function of the across coordinate only, so nothing moved down the sheet.
**Decision.** Each axis's strands add two moving terms: a 1D noise along the fall (`y + 4 t`, ~4 m/s) at two scales
(long surges, short flecks), offset per strand by a 1D noise of the across coordinate. Breaks and bright streaks
slide down each strand out of step with their neighbours; their ends are smooth curves (both inputs are 1D noise:
no 2D-lattice polygons), the strand edges stay vertical, nothing repeats.
**Evidence.** docs/shots/g5/stage15_falling_strands.png (teest fall at t = 0, 0.25, 0.5 s | close).

## ADR-075 Waterfall style: three-tone blue sheet, foam at the foot only (accepted, 2026-11-23)
**Context.** User (two style references: a teal/blue sheet with white jagged strands, a solid white foam mass at the
foot, flecks downstream): "depending on the camera angle the top of the waterfall is covered in foam — not expected;
add foam at the bottom of the waterfall rather than the top". Causes: the shoreline rim ("water shallower than 6 cm
behind this pixel") read the cliff edge just behind the lip from some angles; derived foam was born at the steepest
point (the lip) and carried down.
**Decision.** (1) Rim and flecks only on calm water (fade out by steep 0.02-0.08). (2) Foam is born at the foot: where
the level fell > 0.6 m within 2 m and the water is no longer steep (plunge pool), plus a little on rapids (never on
the face); carried downhill as before. (3) Falling sheet: saturated blue body, light-blue streaks just below the white
strands, white strands (~47 % coverage), lit like the water; ponds keep the natural colour.
**Evidence.** docs/shots/g5/stage16_fall_style.png (teest fall from three angles incl. above the lip | plateau fall).

## ADR-076 Waterfalls in the water's own colours (accepted, 2026-11-23)
**Context.** User on ADR-075: "not blue! the colour of the already made water!"
**Decision.** The falling sheet's body is the mean of the water's shallow and deep tones and its streaks a lighter
shallow tone (`FALL_BLUE`/`FALL_LIGHT` derived from `SHALLOW`/`DEEP`), so falls match ponds and streams; the
three-tone structure, white strands and foam at the foot are unchanged. Evidence docs/shots/g5/stage16_fall_style.png
(updated).

## ADR-077 Waterfall sheet reads as a fluid: translucent body, gaps, sheen (accepted, 2026-11-23)
**Context.** User: "the waterfall feels opaque, solid, not like a fluid."
**Decision.** On falling sheets the body between strands is translucent (α 0.38, the cliff behind shows through,
tinted, refracted sideways by the strands and a falling wobble — only what lies behind the sheet), the thinnest parts
open into gaps (α 0.08: wet rock), streaks next to the strands stay denser (0.85), white strands opaque. The sky is
reflected on the sheet (Fresnel) and a sheen slides down the strands (5 m/s). Colours unchanged (the water's own).
**Evidence.** docs/shots/g5/stage17_fluid_sheet.png (teest fall, three views | plateau fall); motion only live.

## ADR-078 Falls arc and sway; foam rises into a mound (accepted, 2026-11-23)
**Context.** User: "the shape should also move; ideally instead of dropping down 90° it forms a nice natural curve.
I also wonder what it would look like for the foam to be volumetric."
**Decision.** (1) Arc: on the falling face each surface sample is pushed out along the flow by
`2 m/s · √(2·drop/g)` (the parabola of water leaving the lip; ~1 m out at the foot of a 2.5 m fall), offset and
direction Gaussian-smoothed over ~1 m (raw per-sample values folded the sheet like cloth); normals from the displaced
grid. The sheet now leaves the lip in a curve with a hollow behind it. (2) Motion: in the vertex shader falling sheets
sway in and out (slow noise travelling down, ±0.18 m, plus a small fast ripple); motion vectors use the displaced
position a frame earlier. (3) Foam mound: flat pool water with foam rises into a churning lumpy mound (two drifting
noise octaves, up to ~0.65 m × foam²), normals by finite differences — a displaced surface, not a true volume; faded
in only on flat water (lifting the sheet's bottom row tore spikes).
**Not yet.** Small white shards remain where the sheet meets the pool; the lip edge is still sawtoothed; a true
volumetric foam (raymarched density or billboard clumps) would be its own pass.
**Evidence.** docs/shots/g5/stage18_arc_and_mound.png (teest fall front | side (curve + hollow) | close | wide).

## ADR-079 Waterfalls with a body; 3D foam clumps; strand density along the fall (accepted, 2026-11-23)
**Context.** User on ADR-078: "still feels very cheap — the water has no volume, it's a sheet, and the surface behind
is blank; the foam is flat, no volume; the foam strands are uniform where they should be more at the very top,
sparser in the middle and more at the bottom."
**Decision.** (1) Body: an inner sheet (same grid, 0.4 × the arc, only fall cells, darker, ~opaque, its own strands)
fills the hollow; the outer sheet is now truly translucent (alpha-blended over the inner sheet and the scene, gaps
α 0.1) instead of compositing a copy of the scene. The water pass has its own depth buffer (reversed Z, cleared per
frame) so layers, clumps and surface sort; the opaque depth is still tested in the shader. Draw order inner → clumps →
surface for the blend. (2) Foam clumps: subdivided icospheres on a jittered 0.6 m lattice where foam ≥ 0.45 on flat
water, sized by foam (0.15-0.8 m), squashed; the vertex shader boils each (noise over the sphere, breathing, bobbing,
own phase), normals from displaced neighbours; shaded solid white with wrap/cel lighting and underside occlusion.
(3) Fall progress per vertex (level between the highest and lowest water within 5 m): strand coverage 0.62 at the lip
→ 0.22 mid-fall → 0.7 at the foot. Vertex format 48 B (+ [progress, kind]).
**Cost.** teest fall close (1080p wall): 8.97 → 12.72 ms with water (was ~+1 ms before this ADR) — clump count and
the inner layer; next perf item.
**Evidence.** docs/shots/g5/stage19_volume.png (front | side: two layers + foam heaps | close | wide).

## ADR-080 Waterfalls are closed bodies of water, not sheets (accepted, 2026-11-23)
**Context.** User: "we need to rework the waterfall system — I need the water to feel like a volume, not sheets".
ADR-072-079 drew a fall as the surface grid pushed out along an arc plus an inner sheet, with strands painted on as
2D patterns. On a 0.25 m grid a 2.5 m cliff is a handful of cells, so the fall could never have thickness, a
silhouette or shading that came from its shape: it read as a curtain from every angle.
**Decision.** (1) `gouache_procgen::waterfall`: the falling face is found on the merged water grid (level slope >
`FALL_SLOPE` on a fall, 8-connected groups); each group is binned every 0.2 m across the fall; each bin throws a
stream from the river above the face (backed up the flow off this face only — never up the fall above), riding under
the river surface, leaving the lip with the current's speed (1.6-3 m/s) and falling freely; the ground holds it where
it would sink in (it slides down slopes) but never on support dropping away steeper than 45° (that turned the fall
down the rock); it stops in the pool below (centre under the local surface), on dry ground while sliding, or under the
pool level. The pool is the water right below the fall (where the level ahead flattens), not the lowest water ahead.
Streams cut short at the ragged sides take the nearest full stream's path; over-long ones are cut to 1.3 × the median.
(2) The streams are skinned into one closed body: rings (front across, rounded side, back across, rounded side) every
0.1 m down the fall, aligned where each stream leaves the river (sampling each stream by its own fraction folded the
lip into humps). Half thickness 0.2 m at the lip, × (0.3 + drop/4) clamped 0.45-1 (small steps), thinning ∝ √(v0/v)
to ≥ 55 % as the water accelerates, the sides tapered. Only drops ≥ 1.2 m make bodies (smaller steps stay surface
chutes, ADR-070); ≥ 3 streams per body (two made shards). (3) The surface lays a body's face samples at the pool
level (water behind the fall; the upper ones are buried in the cliff) and leaves out quads climbing from the pool to
the river; the inner sheet and the arc displacement of the surface are gone. Vertex format 48 → 64 B (+ aux: across
coordinate, time along the fall, half thickness, rope weight). (4) Shading (`water.wgsl`, kind 1): the skin moves by
ropes (1D in the across coordinate: columns of water) and bulges that are functions of (τ − t), τ the time the water
took to get there, so they travel at its speed and stretch as it accelerates; ropes fade in past the lip. Per-pixel
normal from the same field; thickness along the view (thinnest at the rounded edges) absorbs the refracted cliff
behind and scatters the water's own colours (thin: fall body tone, thick: deep); three tones kept (ADR-075/076): body,
light band, white strands — strands along the flow lines, dense at the lip, sparse mid-fall, dense at the foot,
gathered on rope crests and the sides; occlusion in the troughs; a little sky everywhere and more on the edges
(Fresnel); soft glint; sun glows through thin water from behind. Opaque (alpha 1): it composites what it refracts.
**Cost.** teest fall close (1080p): water pass 10.1 → 11.2 ms GPU, wall 14.1 → 15.3 ms. CPU mesh build not measured
separately (scene gen unchanged at ~17 ms; editor smoke test fine).
**Not yet.** The sunlit lip in a low sun reads as a flat light teal band (no ropes yet there, by design: the water is
glassy where it leaves the lip); no spray or mist where the body meets the pool; a very curved (horseshoe) lip is
binned along one mean direction.
**Evidence.** docs/shots/g5/stage20_fall_bodies.png (old | new front at t = 1.5 and 1.75 s | old | new lip | old |
new side | old | new from above).

## ADR-081 Falls start on the river; wet rock behind them; foam where they meet the pool (accepted, 2026-11-23)
**Context.** User on ADR-080: "better, but the waterfall animation should start earlier in the river; the surface
behind the waterfall should have some light and texture; the foam at the end should be limited to where the
waterfall and the river meet."
**Decision.** (1) Run-in: each stream starts up to 2 m upstream (2 / 1.2 / 0.6 m, the longest that starts on this
river's water at about the lip level), its front 1.5 cm *above* the river surface; it fades in over its first 0.8 m
(alpha, blended over the surface) and the river grid is dropped under the body for ±0.5 m around the lip (inner
streams; the river grid stays flat a cell past where the body starts to fall and showed through its top). Time τ is
now counted from each stream's departure (negative on the river): ropes grow from 6 % to full over τ −0.45 → 0.1 s,
white strands from 6 % coverage to the lip's density over τ −0.5 → 0, so the water visibly gathers speed toward the
edge. Departure = the last point the river surface carried the stream (was: a fixed drop below the start level). (2)
Wet rock: per stream a box from 0.6 m inside the cliff to where the stream meets the pool, half-way to its neighbours
(ends: 0.1 m), pool to lip. Drawn last in the water pass at (almost) the far depth, so it only lands where no water
was drawn (a body in front hides it); the fragment takes the opaque surface at its pixel and shades it only if it lies
inside the box and behind the water (further in than the body's parabola at that height): darker (wet), a faint sky
sheen, trickles, and light flickering through the falling water (bright ripples sliding down at 2-3 m/s) — lit from a
fixed direction with a large shadow offset (per-pixel rock normals and the water's shadow bias drew the rock drape's
facets as a checker). The rock seen *through* a body (its refracted background) gets the same treatment past the lip.
A first version wrote the rock's depth from the fragment: that cost the whole water pass its early depth test (11 →
26 ms) and was dropped. (3) Foam: the streams' pool entry points are returned with the bodies; on the pools' water
within 10 m, foam = max(1 − smoothstep(0.5, 1.6 m, distance to an entry), 0.2 × the carried foam): a band (and the
foam clumps) where the fall meets the pool, faint flecks downstream. Cascades and rapids elsewhere are unchanged.
**Cost.** teest fall close: water pass 11.2 → 12.7 ms GPU, wall 15.3 → 16.7 ms (longer bodies, the boxes).
**Not yet.** The run-in reads a little darker than the river it lies on; the rock light is blobby rather than a
caustic network; the wet rock under a body's silhouette shows a slight stair-step (TAA mostly resolves it).
**Evidence.** docs/shots/g5/stage21_runin_wetrock_foam.png (front before | after; lip before | after at t = 1.5 and
1.75 s; the hollow behind the big fall; g5_falls foot before | after; from above).

## ADR-082 Behind a fall is the cliff itself, seen through clear water (accepted, 2026-11-23; supersedes ADR-081 (2))
**Context.** User on ADR-081's wet rock: "you misunderstood light and texture — not artificial ones but real-ish:
the waterfall is not opaque, so the world light should (at least partly) pass through it; and the texture should be
the continuation of what is on the sides of the waterfall, nothing else." With the water hidden, the ground behind
each fall was a smooth, near-black slot between rock on either side: the falling water's level lies above the cliff
face, so the terrain rules made it riverbed — rock removed, dark olive silt, wet darkening.
**Decision.** (1) `TerrainFeatures::falling_at` (how much a point lies under a body's falling face: the lookup's
progress ≥ 0 and arc > 0.05-0.3); `rock_at` treats steep ground (30-45°) there as dry: no water, no submerged silt,
no wet band — rock, colour and light like the cliff around it. (2) The wet-rock decal boxes, their shading and the
through-body rock light of ADR-081 are removed. (3) Clearer body: absorption 4.0 → 2.2 per metre of path (~40 % of
the lit cliff behind shows through a typical 0.4 m path, refracted and tinted, instead of ~20 %).
**Cost.** Water pass 18.4 → 16.6 ms in the same session (the machine measured slower than earlier today: the last
commit itself went 12.7 → 18.4 ms), i.e. a little cheaper than ADR-081.
**Evidence.** docs/shots/g5/stage22_cliff_behind_falls.png (water hidden before | after; with water before | after;
the hollow without water before | after; with water ADR-081 | now; teest small fall).

## ADR-083 Mist at the foot of falls (accepted, 2026-11-23)
**Context.** User: "add mist at the bottom of the waterfall".
**Decision.** Soft camera-facing puffs where each fall body enters its pool: three per stream (0.2 m apart),
jittered 0.15-1.05 m in front of the entry point and ±0.3 m across (puffs behind the body are hidden), size 0.6-1.2 m
and rise 0.8-2 m, both × the drop / 4 (0.35-1.2). The vertex shader runs each puff through its own ~3 s cycle (phase
per puff): rises, swells to 1.45 ×, drifts away from the fall, wobbles, fades in and out (no pop at the loop). The
fragment is a gaussian disc broken into wisps by noise drifting upward, faded softly where it meets the opaque scene
(0.6 m), lit like the world — sky from above and the sun with its shadow, computed once per puff in the vertex
shader, plus forward scattering when looking toward the sun. Puffs are `WaterMesh::overlay` triangles drawn last in
the water pass by their own pipeline: alpha-blended, tested against the water depth (a body in front hides them),
writing neither depth nor motion (so TAA keeps tracking what is behind).
**Cost.** teest fall close: water pass 11.5 → 12.55 ms GPU (lighting per pixel cost +1.8 ms; per puff +1.05 ms).
**Evidence.** docs/shots/g5/stage23_mist.png (before | mist at two moments | small fall | side | g5_falls evening).

## ADR-084 Splashes instead of mist at the foot of falls (accepted, 2026-11-23; supersedes ADR-083)
**Context.** User: "cancel the mist, add splashes instead."
**Decision.** The mist puffs are removed. Where each fall body enters its pool, eleven drops per stream (0.2 m
apart): three big blobs (radius 4-8 cm, 3-4 m/s, steep: they clear the foam clumps) and eight small drops (1.5-3.5
cm, 2-3.5 m/s, low: a faster throw landed them on the grass like confetti), launched from around and just in front of
the entry point, away from the fall within ±50°, all × √(drop / 4) (0.63-1.1). The vertex shader flies each drop on
its ballistic arc (airtime 2·v_y / g) and relaunches it when it lands, on its own phase; the quad faces the camera
and stretches along the motion (teardrops). Fragment: a glossy little sphere of white water — lit from above and
darker underneath even in shade (flat ambient made discs), sun wrap, the sky reflected toward the rim, a sun glint —
crisp edge. Drawn with the overlay pipeline (blended, tested against the water depth, no depth or motion writes);
lighting that does not vary across a drop is computed per vertex.
**Cost.** teest fall close: water pass 11.6 ms GPU (≈ the 11.5 ms before the mist; the mist cost 1.05 ms).
**Evidence.** docs/shots/g5/stage24_splashes.png (before | splashes | small fall at two moments | foot close-up |
g5_falls evening).
**Amendment (2026-11-23).** User: "the splashes are literally visible through the floor". The overlay pass only
tested the water's own depth; the mist had read the opaque depth for its soft contact and the splashes lost it. The
splash fragment now discards behind the opaque scene (manual reversed-Z test, as the water surface does). Evidence
docs/shots/g5/stage24b_splash_depth.png (behind the bank before | after; g5_falls through the grass before | after).

## ADR-085 White flecks follow the current; organic on still water (accepted, 2026-11-23)
**Context.** User: "the flickering white dots on the rivers should reflect the current, forming stripes depending on
the current; when the water is still they tend to form repeating patterns — they should be more organic." The flecks
were one octave of value noise on a fixed lattice, evolving in place (t × 0.8): they flickered instead of moving and
the lattice showed as a grid.
**Decision.** `flecks()` in water.wgsl: a field in a frame aligned with the current, stretched along it by
1 + 5 × speed (≤ 8.5: dots on still water, streaks on a current); domain-warped and built from two octaves at an
irrational scale and angle; evolving only slowly in place. On moving water two copies are advected along the flow
and restarted half a 3 s period apart, cross-faded with a variance-preserving blend (a plain average thinned the
flecks out and back every 1.5 s); still water (< 0.02 m/s) drifts one copy slowly. The threshold rises a little with
speed (streaks cover more water than dots). Rims, foam and falls are unchanged.
**Evidence.** docs/shots/g5/stage25_current_flecks.png (pool below the big fall before | after; sloping stream before
| after; still pond before | after).

## ADR-086 Still-water texture: broken reflections, ripple rings, floating debris, variation from below (accepted, 2026-11-23)
**Context.** User: "I don't like the flecks when there is little to no current — what are our other options?";
chose (2) broken stylised reflections, (3) occasional ripple rings, (4) floating debris, (5) variation from below.
**Decision.** Flecks (ADR-085) fade in only with a current (0.15-0.45 m/s). A `still` weight (current < 0.05-0.3
m/s, flat water) gates the new texture. (2) `reflection_bands`: strips at equal horizontal distance from the camera
(wider far away, wobbling with slow noise); each strip tilts the reflection normal sideways by its own drifting
amount (reflected trunks and reeds break into staggered segments) and carries horizontal strokes that reflect 0.45-
1.8 × the sky (our low-reflection water hid the shift alone; strokes built from the per-pixel view direction drew rays
toward the vanishing point → camera-relative position). (3) `ripple_rings`: 3 m cells, each on its own 5-8 s cycle,
a ring in ~45 % of cycles at a random centre, growing at 0.35 m/s for 3 s with two crests; the crest slope tilts the
normal (it shows in the reflection) and catches a little light; faded before it aliases. (4) `water_debris`: leaves
(golden, rust, olive, straw; pointed, a darker midrib) and petals (white, pink; round) on a jittered 0.9 m grid,
~two thirds of the cells, on calm (< 0.25 m/s), foam-free water ≥ 25 cm deep and wet 0.6 m around; each wanders in
its own small loop (never ashore), turns slowly and bobs; lit like the surface; motion vectors. (5) Floor: darker
weedy patches and uneven silt anchored to the floor seen through the water; the body colour drifts ±11 % over the
water's extent.
**Cost.** Close pond (g5_water, low): water pass 8.3 → 9.5 ms GPU in the same session.
**Evidence.** docs/shots/g5/stage26_still_water.png (close pond before | after; teest river before | after; pond
low (no ring at that moment) | a ring at t = 2.2 s).

## ADR-087 Long falls down sloping faces stay one body (accepted, 2026-11-23)
**Context.** User (scene test2, a ~45 m raised mound with a river over it): "on very long waterfalls they break into
2 pieces instead of forming one long waterfall". Causes: (1) the pool below a fall was looked for only 10 m ahead and
streams flew at most 12 m: the mound's 3:1 face spans ~14 m, so the "pool" was a point on the face at 15 m and the
body ended mid-air, the lower face becoming a second body; (2) a stream sliding down a sloping face counted as in its
pool as soon as it dipped under that face's own water level; (3) the rule "let go of support dropping away steeper
than 45°" also let a falling stream pass through a sloping face from behind it (hidden inside the rock).
**Decision.** Reach 40 m for the pool search and the streams' flight. In the pool only where the water is flat (level
change < 0.12 m over 0.3 m). A stream that ends up inside a steep face is moved out to its surface, keeping its fall;
that surface includes the rock standing up to 0.85 m proud of the terrain along the face's normal (vertical offset ×
√(1 + slope²), ≤ 3 m) — the only place the clearance applies. A first attempt changed the support at the lip and on
the river for every fall (clearance everywhere, river support only where level): it reshaped the existing short falls
(wider, off their rock, strands lost) and was reverted to this targeted change.
**Test.** `a_tall_sloping_face_is_one_body_to_its_foot` (fails before: the body stopped 21 m up a 30 m face).
**Evidence.** docs/shots/g5/stage27_long_falls.png (test2 before | after, two views; g5_falls and teest unchanged).

## ADR-088 A stroke that ends on a drop runs on to the bottom (accepted, 2026-11-23)
**Context.** User: "generally when I draw a waterfall I want to draw it to the bottom — maybe we can do that?" Over a
sheer cliff a stroke stopped at the edge already reached the bottom (the carve radius covers the foot); over a sloping
face (the test2 mound) it ended the fall in mid-air where the stroke stopped (4.4 m up a 10 m face).
**Decision.** (1) `WaterBody::layout` → `extend_to_foot`: from the downstream (lower) end of a stroke, when within 3 m
ahead the ground falls ≥ 1 m and faster than `FALL_SLOPE`, the course continues in 0.5 m steps (mostly straight on,
turning 40 % toward the steepest descent each step) until it has run 1.5 radii over gentle ground (< 0.25), reaches
other water or leaves the terrain. Derived at every layout (live while drawing, identical on replay); the stroke
intent is unchanged. Ponds and strokes ending on gentle ground are untouched; existing scenes unchanged. (2) The
extended (narrower) channel exposed stream bugs at the foot: (a) the face push (ADR-087) only above the pool (below
it a stream has arrived); (b) a stream needing more than 1.3 m of push hit a side wall and ends there; (c) a stream
falls only along a face that falls away along its way, else it ends; (d) on contact with a face it now *slides* (speed
turned along the face) — it kept free-falling and was pushed out again every step, which along a ledge shot one
stream 26 m out as a spike. Short falls change slightly where they touch their rock (they slide off it instead of
passing into it; mean ΔE 0.14-0.26).
**Test.** `a_stroke_stopped_at_the_edge_falls_to_the_bottom` (face and cliff, ending at the lip / part way down /
drawn uphill; a stroke ending on flat ground is not extended).
**Evidence.** docs/shots/g5/stage28_fall_to_the_bottom.png (test2 stroke stopped at the edge before | after | its
foot; full test2 stroke | its foot; g5_falls).

## ADR-089 Boulders: cliff relief from rock meshes; a single-rock tool; narrow drape joints (accepted, 2026-11-23)
**Context.** User (scene test2, a 47 m plateau whose faces reach 76-81°): "the rocks are kinda flat, not enough
relief; when the rocks merge there is a weird dark line; there should be a tool to place a single rock, move and
resize it like a tree". Root cause of both looks: the rock drape (ADR-015) is a grid laid in x/z. On an 80° face one
grid step (8 cm) spans ~0.5 m of height, so the chamfer had to widen to ~4 m (the "≥ 5 samples" rule) — every rock
became a pillow with ~0.5 m of relief on a 47 m wall — and the crack AO was painted over that whole chamfer
(`profile = edge / rim`, AO 0.2 → 1 over 60 %), a 2 m dark band along every joint even where two rocks merge flush.
**Decision.**
1. *Boulder generator* (`gouache_procgen::boulder`, CPU, deterministic): a rounded convex block — smooth maximum of
   jittered box planes plus 4-8 corner facets (edge rounding 0.05-0.09), dinged by two-octave dents and fracture
   creases, with 2-5 chips bitten out — meshed by pushing icosphere vertices onto the field (bisection); normals and
   AO come from the field, so facets stay crisp at 642 / 2562 vertices. Drawn with the rock G-buffer pipeline and
   material (`fs_rock`), coloured from `Look.rocks` (colour, jitter, dust), in the sun shadow and the GI volume.
   Renderer: `set_boulders` (one buffer: placed rocks + cliff boulders).
2. *Cliff boulders* (`Heightfield::cliff_boulders`, `TerrainSpec.rocks.boulders`): sites are lattice points of a 3D
   world grid (4.6 m across, 3.8 m up) projected onto the surface (Newton on y − h(x, z)) and kept only when they land
   in their own cell — one per cell the surface crosses, so a tall cliff is covered to the top however the
   heightfield samples it. Kept by slope (50 → 60°), the rock mask, not on paths, water or behind a waterfall.
   Blocks 6.5-12 m, wider along the contour than up the face, tilted, cut by the terrain below their middle (where
   they are widest) and standing 0.5-2.4 m out: overlapping, they form one mass with real ledges and crevices; the
   drape stays underneath as the base (no ground shows). 48 pooled shapes (122 ms for test2's 365 boulders instead
   of 0.9 s); GPU cost on test2: G-buffer +0.4 ms, frame +0.7 ms (467k triangles).
3. *Narrow drape joints*: the crack AO is a strip measured in metres (≥ 0.22 m, ≥ 2 samples along the surface), min
   0.5, written by pass 1 (`crack`); the chamfer keeps its width. Screen-space AO adds the real depth of joints.
4. *Rock tool* (key B; `SceneDoc.rocks: Vec<RockIntent>` — at, size, height ratio, yaw, seed): Place (one rock per
   click, size/height from the panel ±15 %, random turn and shape) and Edit (the tree gizmo of ADR-041: click to
   select, drag inside the ring to move, drag the ring to resize; panel: size, height, turn, New shape, Delete). Rocks
   sit on their lowest footprint point, a quarter of their height sunk, leaning a third with the slope. Shared
   undo/redo (`Edit::RockAdd/RockModify/RockRemove`); unit shapes cached per rock so moves and resizes re-place
   without re-meshing. Test `rock_place_select_move_resize_delete_and_undo`.
**Not yet.** Cliff boulders update after a stroke's background rebuild, not live during it; rocks are not in the grass
cover buffer (grass is hidden inside them, which reads as grass at the foot); trees and grass ignore placed rocks.
**Evidence.** docs/shots/g2/rocks/cliff_boulders_adr089.png (test2 overview before | after; close before | after),
docs/shots/g2/rocks/rock_tool_adr089.png (scene g2_rock_tool, bookmark g2_rock_tool).
**Amendment 1 (2026-11-23, user: "they stick out too much, need to be more angular, and on a plateau they should
meet the top surface, not stick out").** Protrusion 0.25-1.0 m (was 0.5-2.4); sharper shapes: edge rounding
0.018-0.035 (was 0.05-0.09), 6-10 corner facets cut deeper, half the dents, weaker spherical rounding. Each cliff
boulder carries a `cap`: the highest ground across its reach (3 rings × 8 samples around its anchor) less 4 cm; no
vertex rises above it (capped vertices take an up normal), so rim boulders end in a flat top just under the plateau's
grass. A first per-vertex cap (ground within 1.2 m of each vertex) sliced the parts standing off the face into black
shelves — rejected. Blocks keep their long axis in the face and tilt half as much (0.1): a long block tipped out of a
curved face stood off it as a thin fin at the silhouette; blocks are also shorter along the contour (5.5-10 m, ×0.8-1.05).
Evidence docs/shots/g2/rocks/cliff_boulders_adr089_am1.png (ADR-089 vs amendment: overview, rim, close).
**Amendment 2 (2026-11-23, user: "before, the rocks were next to each other, not on top of each other; now it is a
mess — before it was an organic organisation").** Cliff boulders tile the face like the drape's Voronoi rocks: each
is clipped to its cell among the sites (bisector half-spaces with neighbours within 1.9 cells, pulled back by half
an 8 cm joint). Clipping is real triangle clipping (Sutherland-Hodgman) — pulling vertices onto the bisector zigzagged
every joint — and every cut edge gets a side wall back into the cliff as deep as the boulder (itself clipped by the
other bisectors, else its ends spiked across the neighbours), so a prouder rock shows a stone edge, not a paper plate.
Cells 6 × 5.2 m (near the drape's 7 × 10 m layout the user liked), blocks 8-14 m so they fill them; cliff shapes at
2562 vertices (the clip needs the density), 32 pooled shapes, 15 bisection steps: test2 cliff mesh 0.33 s (rebuild
thread), 718k triangles. Evidence docs/shots/g2/rocks/cliff_boulders_adr089_am2.png (columns: drape only | am. 1 |
am. 2; rows: overview, close, rim).
**Amendment 3 (2026-11-23, user with the in-game close-up `rock_hill_closeup`: "see how the rocks meet; the dark
seams are only the rocks' cast shadow").** In the reference rocks meet with no gap: one rock's rounded edge rests over
its neighbour and the only dark seam is the shadow that edge casts. Joints are now asymmetric: of two neighbours the
prouder one reaches 0.3 m past the bisector and rolls its rim over the other (elliptical roll 0.7 m wide, 0.25 m drop
— narrower than the ~0.5 m mesh spacing it zigzagged; the normal turns toward the joint), the other is cut sharp at the
bisector and tucked under it. No joint gap (was 8 cm). Side walls are lit like any face (they were darkened to 45 %),
and the drape's crack AO strip only dims to 0.85 (was 0.5): darkness comes from the sun shadow and screen-space AO.
Evidence docs/shots/g2/rocks/cliff_boulders_adr089_am3.png (close and rim: am. 2 | am. 3).
**Amendment 4 (2026-11-23, user: "I preferred the rocks before you touched them; just make them stand out more and
remove the dark seams").** Back to the drape's rocks (ADR-015 am. 7 layout): cliff boulders are off by default
(`TerrainSpec.rocks.boulders.enabled = false`; the generator, the cell clipping and the rock tool stay). The drape no
longer paints joint darkness (vertex AO 1: joints read through geometry, sun shadow and screen-space AO). Relief grows
with steepness: thickness, its clamp and the chamfer height × (1 + 2 (1 − n.y)) — up to 3× on a vertical face — and the
chamfer is narrower (≥ 8 samples along the surface, was 14). Limit: on near-vertical faces the x/z grid still has ~0.5 m
per row up the face, so low cliff faces look smeared in grazing light.
Evidence docs/shots/g2/rocks/drape_relief_adr089_am4.png (test2 before any change | now | sunlit face; g2_rocks
before | now).
**Amendment 5 (2026-11-23, user: "where the rocks meet the top surface they still stick out; they should meet it
smoothly").** The drape gets a ceiling: the highest ground within 2.5 m of a point (16 taps on two rings) less 0.2 m,
applied by a smooth minimum (k 0.8 m). At a plateau's rim the rocks roll under the grass edge and the top surface flows
over them (a 5 cm ceiling with k 0.35 left a flat rock kerb at grass level); lower on a face the ground uphill is far
above, so nothing changes. Evidence docs/shots/g2/rocks/drape_rim_adr089_am5.png (rim before | after; sunlit face
before | after).
**Amendment 6 (2026-11-23, user screenshot of a plateau rim: "the seam is not aesthetic; the rocks should make a tiny
lip to cover it").** Am. 5 sank the rock under the grass edge, leaving a band of bare ground (the grass rule clears
around strong rock) and a jagged grazing intersection. Now at the top of a rock face (highest ground within 2.5 m less
than ~0.5 m above the point), wherever the rock zone reaches (smoothed mask > 0, not on paths or water) the surface is
at least `ROCK_LIP` = 7 cm above the ground, falling to the sink with a short steep edge where the zone ends; the
ceiling becomes ground + lip (smooth min k 0.4). The grass meets the lip directly. Cliff feet are unchanged (rocks
still dive into the ground there). Evidence docs/shots/g2/rocks/drape_lip_adr089_am6.png (grazing rim view before |
after; rim before | after).

## ADR-090 Rock drape surface warp: no staircase on steep faces (accepted, 2026-11-23)
**Context.** User (editor close-up of test2's cliff): "fix the staircase effect on the surface of the rocks". The
drape grid is laid in x/z (8 cm); on a 76-81° face one row spans ~0.5 m of height, so ledge edges, joints and the
shadows they cast step along the rows. More vertices everywhere would cost 4-25× (memory and re-drape time).
**Decision.** Move the grid points instead (`gouache_procgen::surface_warp`): a Winslow-type moving mesh — every
terrain sample of the rock zone is a node joined to its neighbours by springs whose stiffness is the surface stretch
`sqrt(1 + |∇h|²)` (clamped 1-8, blurred, read where the node currently is), border fixed, 300 Gauss-Seidel SOR sweeps
(ω 1.6, row order: deterministic). Solved on a 1 m grid and interpolated to the terrain grid
(`scene_build::rock_warp`: 46 ms test2, 37 ms g2_rocks; the full 0.25 m grid took 0.63 s). Nodes gather on cliffs from
the over-sampled flats around them (max offset ~12 m on test2). The renderer takes it as an Rg32Float texture
(`set_rock_warp`); the drape samples the terrain at `grid point + warp` (a smooth field: no cracks), and tiles activate
where their vertices land. The editor recomputes it on the background rebuild after each stroke/undo (stale but
crack-free while a stroke runs). `GOUACHE_ROCK_WARP=0` disables it in CLI shots. Test
`warp_gathers_samples_on_the_cliff_and_leaves_flat_ground_alone`.
**Evidence.** docs/shots/g2/rocks/drape_warp_adr090.png (test2 sunlit cliff: unwarped | warped).
**Amendment 1 (2026-11-23, user editor shot on g2_base: "the effect is still there").** The remaining teeth were on
the crease along a plateau rim (normals view: geometry, not shading). At a rim the thick steep-face rock (am. 4) was
pushed out ~1.8 m horizontally while the top was held at the ceiling (ADR-089 am. 5-6): a shelf whose sharp front edge
ran across the face where the grid rows are coarsest, so every column cut the corner at a different height. Wider
ceiling rounding did not help (and sank the lip). Now (1) rocks thin on a quarter circle over the last 1.5 m below a top
(`ROCK_ROUND`: the face rounds back into its rim, no shelf) and (2) the displacement follows a normal averaged over
~1.5 m (the raw normal swings from horizontal to vertical within half a metre and fanned the vertices metres apart
around the corner). Joints crossing the rows at shallow angles can still show faint fine teeth up close.
Evidence docs/shots/g2/rocks/drape_bullnose_adr090_am1.png (g2_base rim: unwarped | warped | warped + bullnose).

## ADR-091 Rocks stand out in proportion to the height of the cliff (accepted, 2026-11-23)
**Context.** User: "make the rocks sticking-out coefficient proportional to the height of the cliff". ADR-089 am. 4
scaled rock thickness by steepness (1 + 2 (1 − n.y)), the same on a 3 m bank and a 47 m cliff.
**Decision.** `scene_build::rock_field` adds the *relief* to the drape field (the ADR-090 warp texture, now
Rgba32Float: warp x, warp z, relief): per sample, max − min ground height in a 21 × 21 m window (separable, on the
1 m warp grid), box-blurred twice so it is continuous, interpolated to the terrain grid. The drape multiplies
thickness, its clamp and the chamfer height by `clamp(relief / 10 m, 0.5, 4)` (`RELIEF_REF/MIN/MAX` in
rocks_drape.wgsl), read at the warped sample: a 10 m cliff keeps the look's thickness, a 47 m cliff gets 4×, a 3 m
bank half. Renderer API `set_rock_field` (was `set_rock_warp`); the editor recomputes the field on the rebuild thread.
**Evidence.** docs/shots/g2/rocks/relief_adr091.png (test2 sunlit cliff before | after; g2_rocks before | after).

## ADR-092 Falls clear the rock: worn rock behind falls, clearance from the wall behind (accepted, 2026-11-23)
**Context.** User: "there has been a change in the terrain rocks and now some waterfalls won't clear them." ADR-089
am. 4 and ADR-091 made the drape's rocks stand out with steepness and with the cliff's height (up to ~3.4 m on test2's
47 m cliff); the falls assumed a fixed 0.85 m (ADR-087) and tested it against the ground *under* the stream (in front of
a vertical cliff that is the pool). test2's fall ran in its river's notch with 3 m rocks standing in front of its
sides (strips of water between rocks); teest's small fall was half inside its cliff.
**Decision.** (1) Worn rock: the drape field's spare channel (`scene_build::rock_field`, [warp, relief, worn]) is 1
under a fall's falling face (`TerrainFeatures::falling_at`) grown 3 m and blurred; the drape uses the thinnest slabs
there (relief scale → `RELIEF_MIN`), softens the dings (× 0.3) and keeps worn rock ≥ 5 cm above the ground — water
wears its rock smooth. (2) Falls clear that rock (`ROCK_CLEAR` = 0.6 × 1.4 × 0.5 + 0.2 m, mirrored from the drape): the
face a stream stays in front of is the highest steep ground within `ROCK_CLEAR` *behind* it in its plane; a stream
past the lip that reaches it (not only the bare ground) slides on in front of it. (3) The cliff behind a fall is no
shore either (`falling_at` reaches 1.5 m around the face; `rock_at` clears water, submerged, wet *and* shore there):
the drape sinks rock along shores, and the thin worn rock sank under the ground in dark patches — found with the
normals view (smooth across the patches: the terrain showing, not the rock's colour). The black slot behind falls is
gone (continuous rock with the water hidden).
**Evidence.** docs/shots/g5/stage29_falls_clear_rocks.png (test2 before | after; teest small fall side before |
after; teest big fall with the water hidden: patches | fixed).

## ADR-093 Water plants sway; gusts and the cursor move the water's debris; ducks out of scope (accepted, 2026-11-23)
**Context.** G5 leftovers: lily pads and cattails were static scene meshes (their `params[3]` wind weight was never
read); floating debris ignored the wind and the cursor; ponds showed no gusts. User: ducks are out of scope (G5's
"ducks with wake" and the pass criterion's ducks are dropped); do plant sway and water reacting to the world.
**Decision.** (1) `water_plants` tags its vertices: material 6 (rooted: stems, seed heads, blades) with `params[3]` =
height above the foot / 2 m, material 7 (floating: pads and their flowers) moving as a unit; `params[0]` (roughness,
unused by the G-buffer) holds a per-stem / per-pad phase. `set_scene` routes meshes of those materials to their own
buffers, drawn by `plants.wgsl`: rooted parts bend in the shared foliage wind (`wind_at_state`, stiffness 0.65,
bend ∝ height², the vertex drops to keep the stem's length) and lean out of the push field like the grass; pads drift
downwind in gusts (0.12 × the bend), wander and bob, and are shoved by the push field. Motion vectors from last
frame's wind; they cast into the animated layer of both shadow cascades (a scene with plants is now layered, like one
with trees). (2) The canopy uniform buffer becomes the foliage uniforms, written every frame (wind now/previous,
season, push window, motion-vector flag) and bound, with the push field (a zero texel without grass), to the plants
and the water. (3) Water: debris is carried downwind by gusts and springs back (0.3 × the bend) and shoved by the
push field, clamped to 0.3 m; gust patches ("cat's paws"): where the meadow's wind wave passes over calm water
(speed < 0.3-1 m/s, flat), fine ripples squeezed across the wind run downwind at 1.2 m/s and the reflection turns to
a soft brighter sky sheen (up to 55 %), so a gust reads as a pale ruffled patch moving over the pond; the push field
presses a shallow dimple into calm water.
**Cost.** g5_pond_low 1080p: water 9.86 → 10.37 ms, G-buffer 0.84 → 0.87 ms.
**Evidence.** docs/shots/g5/stage30_plant_wind.png (close pond: calm t=0 | gust t=1.6 | cursor push at t=0;
calm t=4 | gust t=6 | g5_pond_low before).

## ADR-094 G5 cost pass: cheaper water shading and water rebuilds, same pixels (accepted, 2026-11-24)
**Context.** User, after G5: assess what the new content costs and optimise it while keeping the looks. Measured
(1080p, M5 Pro, wall p50, `--steady`): the water pass was the largest single cost of every G5 view, 3-5 ms wall
(base vs a variant that discards every water fragment); vertices and raster ≈ 0 (drawing nothing ≈ discarding all).
Its `water` timestamp (8.6-9.9 ms) overstates it: it reads 5-6 ms with nothing drawn, the pass starting while the
lighting compute still runs. Ablations (shader variants via `GOUACHE_SHADERS`): ripple normals 0.6-1.0 ms (central
differences: 16-32 noise lookups), SDF reflection fallback 0.4-0.8 (mostly shading the hit), flecks 0.4-0.6 (computed
on still water too, where they are masked off), still-water extras 0.1-0.5, one shader for four kinds 0.6
(the surface's pixels held the fall/clump/debris paths' registers; those pixels ran the surface's ripples first).
CPU: a water rebuild on the user's 15-body scene took 47 ms (main thread, every frame an edit reaches a body), 32 ms
of it the boundary blend's blur.
**Decision.** Only changes that leave the image as it was: (1) value noise with an analytic gradient (`vnoise3_d`,
common.wgsl): ripple and gust slopes take one lookup per octave instead of four; (2) rim, fleck and foam-lump noise
evaluated only where they can show (rim: water shallower than RIM_DEPTH × 1.3; flecks: on a current, calm, fine
footprint; lumps: where white is drawn); (3) one pipeline and fragment entry per kind (`fs`, `fs_clump`,
`fs_debris`, `fs_fall`) over one explicit bind group layout (derived layouts are exclusive to their pipeline);
`set_water` groups the triangles by kind, kinds in the mesh's order (surface, clumps, debris, falls) and triangles in
their order within a kind; the splash pipeline shares the layout and bind group; (4) the level blur reads compact
level/body arrays and runs its rows in parallel (rayon, already a workspace dependency; each output reads only the
previous pass: schedule-independent, the same arithmetic in the same order).
**Not done:** a lower-resolution reflection or skipping it where faint (the Fresnel floor F0 × 0.6 × bands keeps it
≥ 0.5 % everywhere, so there is no free threshold) would change the look. Measured and rejected: a 4-tap tetrahedral
SDF normal and sky ambient instead of the probes for SDF reflection hits (no gain within noise).
**Result.** Shots identical (golden ΔE max 2 on all seven G5 bookmarks, as between two shots of the same build);
water meshes bit-identical (hash of vertices + indices on seven scenes). Wall p50 per view in docs/BENCH.md
(G5 cost pass). Water rebuild: g2_base 46.7 → 20.1 ms, g5_wide 8.4 → 3.5 ms, g5_water 4.6 → 1.9 ms.
**Evidence.** docs/shots/g5/perf_adr094_before_after.png (before | after: g5_pond_low, g5_wide, g5_falls).
**Amendment 1 (2026-11-24, user: "do what you believe is best for performance"): editor CPU.** Profiled a water drag
on g2_base (15 bodies): the main thread spent ~30 % comparing `WaterBody`s (derived equality included the lookup
grid, a cache of MBs per body) and most of the rest in the grass-field refresh and the edited terrain vertex rows.
(1) The water surface is rebuilt on a worker thread from a copy of the heightfield (1 ms), latest wins, never two at
once; it lands a frame or two after the edit (the only behaviour change: a brief shoreline lag while dragging).
(2) `WaterBody` equality is the course's (the lookup is derived from it and the grid); the editor's snapshot copies
bodies without it (`without_lookup`). (3) Rows in parallel (rayon; each sample a function of the heightfield alone:
schedule-independent, hashed identical): `grass_grid_rect` (+ its rock pre-pass), `grass_attr_rect`, `Sculptor::rows`,
`Heightfield::mesh`. Water drag 29 → 15 ms/frame, raise brush sculpt CPU 46 → 7.5 ms (docs/BENCH.md). Test
`the_water_surface_is_built_off_the_frame_and_the_latest_edit_wins`.
**Amendment 2 (2026-11-24, user: water under 1 ms per frame): half-resolution reflections.** At 50 % scale g5_wide's
water did not scale with pixels; the reflection (SSR + SDF fallback with probe lookup) was half of it, slow through the
registers it held in the water shader rather than its march (cone-stepped or capped marches: no change). The surface
now writes a reflection request (location 2: ray direction, the weight of the reflection in its final colour — Fresnel,
gust sheen, chute mix, white, out alpha and `haze_keep`, exact because everything after the reflection is affine in
it) and stores the water depth; `water_refl.wgsl` traces one pixel of each 2×2 block, rotating with the frame so the
history gathers all four; `water_comp.wgsl` adds them back (additive full-screen draw), weighting the four nearest
blocks by distance, ray direction (cos³²) and view depth, the sky where none matches. Other kinds write weight 0.
`haze.wgsl` gains `haze_weights` / `haze_keep` / `sky_seen` (`apply_haze` unchanged in value). Also skipped where
their weight is exactly 0: ripple octaves past the first fully faded one, rings past their footprint fade. Shots ΔE
max 2 (converged stills), stability report identical. Water cost 1080p 0.8-2.0 ms (was 1.0-3.0), 50 % scale 0.42-0.99
ms on every G5 view (docs/BENCH.md). Not done (look): a texture noise (ALU was shown not to be the limit), fewer
octaves, half-resolution water. Evidence: docs/shots/g5/perf_adr094_am2_halfres_reflections.png (before | after).

## ADR-095 G6 nature hero shot waived; nature approved, buildings start (accepted, 2026-11-24)
**Context.** MASTER_SPEC §G6 asks for a nature-only glade built with the editor tools, matched against refs 03/01/02,
then a USER STOP before any building work. The user reviewed and approved each nature gate as it landed (G1-G5:
terrain and rocks, meadow and flowers, trees and seasons, water and falls, their cost passes) and declared G5 done.
**Decision (user: "g6 is kindof useless, u already validated everything").** G6 is waived as a separate gate; nature
(G1-G5) is approved and Phase 1B (buildings, G7) starts. Tags `g5` and `g6` mark this point.
**Consequences.** Ambient life from G6's list: butterflies, bees and ducks were already out of scope (ADR-093 and
earlier); birds and drifting leaves move to G10 ("polish ambient life"). The whole-frame nature matches against refs
03/01/02 are not run now; G9's full hero shot (ref 01 rebuilt with buildings, USER STOP) is the next whole-frame check.
Open nature items stay in PROGRESS Known issues / Next and are picked up when they block a building view.

## ADR-096 Plants brush: flowers, cattails and lily pads in or out (accepted, 2026-11-24)
**Context.** Before G7 the user asked for a way to place or remove flowers, cattails and lily pads. All three were
rule-only: flowers in meadow drifts (GPU spawn, ADR-026/027), pads and cattails by current and depth (ADR-061).
**Decision.** One editor tool, Plants (key P): pick flowers, cattails or lily pads; drag brushes them in, Shift-drag
brushes them out. A stroke is intent like the grass brush (`BrushKind::Plants { plant, amount }`, saved in
`terrain_edits`, replayed, undoable) and pulls a per-sample layer (`Heightfield::plants`, -1..1, 0 = the rules)
toward ±1. The layer only biases how many grow; *where* each may grow stays automatic (user preference: rules over
knobs): flowers only where the grass grows well (density ≥ 0.5 instead of the rules' full unmown meadow; none in
winter), pads on still water deeper than 0.3 m, cattails in the shallows and on the wet bank edge, nothing in fast
water. Probability `brush::plant_bias`: -1 none, 0 the rule's, 1 the most allowed (flowers: a full drift; pads
0.2 → 0.55 and cattails 0.2 → 0.7 of the 0.6 m lattice). Removing flowers also removes the clover and ferns that
share their list. Brushed-in pads float a few mm apart (no z-fighting when crowded).
**GPU.** The flowers layer uploads with the grass (R8 `grass_bloom`, 128 + 127 × layer so untouched ground decodes
to exactly 0; binding 15 of the flower and tuft spawns, which also thins/thickens the far speckles), live while
brushing. Pads and cattails rebuild with the scene meshes when the stroke ends.
**Result.** Scenes without plant strokes are unchanged (scene mesh hashes identical on g5_water, g2_pass, g5_wide;
g5_pond and g3_meadow shots mean ΔE 0.000). Evidence: docs/shots/g5/plants_brush_pond.png (pads over the pond,
cattails along the west bank), docs/shots/g5/plants_brush_meadow.png (flowers out of the foreground, more mid-left).
Tests: `the_plants_layer_is_untouched_ground_until_brushed`, `the_plants_brush_adds_and_removes_pads_and_cattails`,
`the_plants_tool_brushes_flowers_in_and_out_with_undo`.
**Not done.** Choosing a flower species (drifts pick them by rule); plants on fast water or flowers on rock, paths
and painted ground (the rules forbid them).

## ADR-097 G7 stage 1: brick walls laid in wall space; the wall tool (accepted, 2026-11-24)
**Context.** G7 asks for a wall tool: a drawn curve becomes irregular bevelled bricks along courses, conforming to
the terrain, grass clearing around it, ends and height, regeneration under 16 ms perceived with spring-in, an
animated eraser and animated undo/redo. The clean room (BUILDING_SYSTEM §1, §3, §10, §18.2) gives the layout; the
Phase 0.4 capture (crenellated free-standing garden wall) gives proportions.
**Decision.**
- Intent: `SceneDoc.walls: Vec<WallIntent>` {path (x, z control points ~0.5 m apart), height (body, default 1.4 m),
  thickness (0.42 m), seed, s0}. Bricks are derived (`gouache_buildings::brick_wall`, no GPU).
- Wall space (u = absolute arc length, y = height above the smoothed ground): course seams at jittered heights
  (~0.22 m), each seam a slow frequency-drifting sine (±2 cm; bottom seam flat); bricks on a jittered lattice in
  absolute u (~0.30 m), offset half a brick on alternate courses; slivers merge into their neighbour; open ends
  toothed (odd courses stop short); a crown of merlons (on-on-off-on-off pattern turned per five-brick group).
  Bricks are *sheared* to their seams and the ground slope (verticals stay vertical, neighbours meet), the bottom
  course reaches 7 cm below the lowest ground under each brick.
- Bricks keyed by (seed, course, lattice index) in absolute u: extending a wall only adds bricks at the end; a
  piece cut by the eraser keeps `s0` (its start along the original wall) and so its bricks.
- Each brick: rounded box (2 bevel segments), corners nudged by ≤ 2.4 cm (hand-made), small yaw/pitch jitter, 10 %
  jutting 1-3 cm from a face, own shade; baked darkening near the ground and on faces looking into joints.
- Grass: each wall adds oriented footprints per path segment to `SceneDoc::pads` (grass gives way, 0.3 m skirt;
  walls do not level the ground). `Footprint::coverage` gained a bounding reject (many small footprints).
- Rendering: two wall buffers in the renderer (settled walls, walls with bricks in motion), drawn with the scene
  G-buffer and shadow pipelines; walls are in the GI volume (`BuiltScene::walls` → `volume_meshes`).
- Editor (key K): drag draws (cursor trail smoothed by a 5-point moving average, resampled at 0.5 m); a stroke
  starting within 0.8 m of a wall end continues that wall (at its start, `s0` moves back by the added length);
  Shift-drag erases within the ring (radius/2), splitting walls; panel: wall height. One history entry per stroke
  (`Edit::Walls(before)`). Animation: every change re-lays all walls and compares brick keys — new bricks spring up
  from their bottom face (0.45 s overshoot spring, 35 ms delay per course so walls rise from the ground), removed
  bricks shrink away (0.22 s), kept bricks follow. Drawing, erasing, undo and redo all animate through this.
  Terrain edits re-lay walls (no animation). Grass updates live around the growing end / the eraser.
**Cost.** A 10 m wall (≈220 bricks) lays out in 0.09 ms and meshes in 1.1 ms (≈50 k vertices): regeneration runs
on the main thread well inside a frame; only walls with moving bricks are re-meshed per frame. No worker needed
yet (revisit for very long walls). Editor smoke with the wall tool 11.8-13 ms/frame, as before.
**Look.** docs/LOOKDEV_G7.md: 4 iterations; blind critic 2.5/5 overall — palette, brick variety/wear, crown and base
grounding are the next fixes. Not done yet: corners (sharp turns), height handle on existing walls, arches/holes,
closing loops, trees/rocks avoiding walls.
**Amendment 1 (2026-11-24, user: "it misses the 'ciment' between the bricks"): mortar.** Joints widen to 2.4 cm and
fill with mortar (pale warm lime, set back ≥ 2.3 cm from the faces): a flat 12-triangle box behind every brick,
reaching only towards its actual neighbours (not past open ends, merlon flanks or open tops), sheared and grown with
the brick, so drawing, erasing and the spring-in keep it. 10 m wall: mesh 1.06 → 1.24 ms. LOOKDEV_G7 iter04.
**Amendment 2 (2026-11-24, user: gaps in the mortar, mortar nearer the brick colour, sandier wall, merlons without
mortar):** mortar overlaps 2 cm into neighbouring bricks (end bricks mid-joint only); brick base (0.85, 0.63, 0.50),
mortar (0.82, 0.69, 0.57); merlons sit directly on the top course with no mortar bed. LOOKDEV_G7 iter05.
**Amendment 3 (2026-11-24, user close-up of the target wall): hand-cut blocks.** Bricks are no longer rounded boxes:
a sharp box on an edge-dense grid with per-edge wandering chamfers, occasional chipped corners, skewed outlines and
slightly uneven faces, normals taken from the shaped grid (crisp facets, never razor edges); joints 1.1 cm; blocks
0.33 × 0.25 m; peach palette with world-space painted mottling. 10 m wall: mesh 1.2 → 3.2 ms (still well inside a
frame; only moving walls re-mesh). LOOKDEV_G7 iter06.
**Amendment 4 (2026-11-25, clean room BRICK_SHAPE.md): brick shape and placement per the guide.** Flat-shaded
facets with lighter chamfer facets; chamfer width from three control points per edge (≤ a third of the half-size);
overlap 4 mm, joint ≤ 5 mm; minimum brick length 0.62 × brick (no slivers); chord orientation on curves; world-space
horizontal bulge (period 3.2 m, ±2.5 cm) evaluated at each brick's corners and blended (bricks and mortar move
together). Editor: fully grown brick meshes are cached per brick and copied while settled; only bricks in motion
are re-meshed each frame. 10 m wall: mesh 4.7 ms uncached (11.8 ms before the per-grid-point/corner-bulge
rewrite). Not done: shared instanced brick mesh + GPU deformation and the far-LOD SDF march (a later instancing
pass), arch wedges/clipping (with arches).
**Amendment 5 (2026-11-25, user: chamfers right, look not yet): blocks as chamfered solids.** Each block is built as a
polyhedron — six flat inset faces, twelve variable-width chamfer strips (four control widths per edge), eight corner
facets, occasional chipped corners — instead of a grid pulled onto chamfer planes (which creased every chamfer into
two facets). A quarter of blocks jut or sit back 1-3 cm; mortar darker and behind the deepest face. Editor wall view:
live/static split per brick — moving bricks re-meshed each frame, settled bricks join the live mesh from the cache
until 96 gather or all is still, then the static mesh is rebuilt once. Editor smoke with the wall tool 25 → 16.8
ms/frame (terrain brush 14 ms); 10 m wall meshes in 4.2 ms uncached.
**Amendment 6 (2026-11-25, user: bricks lit through the wall):** joint-facing facets (towards a neighbour block or
under a covering course) lean their shading normals towards the open wall face (along-wall ×0.2, covered-up ×0.2);
`Brick::open` marks open ends (wall ends, merlons), which keep true normals. Fixes direct sun leaking into joints
when the sun grazes along a wall (occluders thinner than the shadow map resolves).
**Amendment 7 (2026-11-25): corners.** Path vertices turning > 35° split a wall into runs laid separately; at each
corner alternate courses pass through (open, half a thickness past the corner) or butt (closed), parity by course
and corner index; seam wave faded within 0.9 m of corners; runs 3 m apart in absolute u (`RUN_GAP_U`; the eraser
and start-extension count it). The wall tool keeps sharp turns (RDP 15 cm, > 40°) as corners. Tests:
`corners_interlock_course_by_course`, `a_sharp_turn_drawn_stays_a_corner_and_cut_pieces_keep_their_bricks`.
**Amendment 8 (2026-11-25): height handle, clearance.** With the wall tool, pressing on a wall's body (ray marched
against the walls' plans and heights; not within reach of an end, which continues the wall) and dragging up/down
sets its height (0.5-6 m, metres per pixel ∝ distance); courses spring in or shrink away; one history entry. Tree
sites keep trunks ≥ 0.45 m × size from wall faces; rocks are not placed inside walls (trees and rocks already there
stay: the user decides). G7 complete per MASTER_SPEC §G7 (curve → bevelled irregular stones with jitter and mortar
recess, courses along the curve, baked darkening, conforming to terrain, grass cleared, corners/ends/height,
regeneration well under a frame with spring-in, animated eraser and undo/redo; worker thread not needed at these
costs, see docs/BENCH.md "G7 walls").
**Amendment 9 (2026-11-25, user: height editing, path intersections, path tool):** Path tool (key H): dirt paint of
a set width (0.8-4 m), Shift removes. Walls read the path raster (`Heightfield::path_at`: dirt paint or path
intents) along each run and open where it exceeds 0.5: arches in walls ≥ 1.1 m (jambs, half-elliptic head, ring of
wedge stones on the wall curve, courses above clipped to the ring's outer curve via `Brick::arch`), plain gaps in
lower walls (`brick_wall::wall_bricks_on`, `walls_mesh` takes the raster). Walls re-lay (animated) after every
stroke. Pressing on a wall selects it; the panel edits the selected wall's height live with one undo step.
Tests: `a_path_across_a_wall_opens_an_arch_or_a_gap`,
`a_path_drawn_across_a_wall_opens_it_and_the_panel_edits_heights`.
**Amendment 10 (2026-11-25, user: height tool not working / gizmo, arches live, trapezoid stones):** wall height via
an in-world gizmo (double-headed arrow on the hovered wall's top, egui foreground painter) or by dragging the wall;
the drag no longer needs the cursor over the ground (that was the bug); the panel slider for the selected wall is
removed. Paint/path dabs that touch a wall re-lay walls live (arches open during the stroke). Arch stones are wedges
(`Brick::taper` = inner/outer length, ≤ 0.82).
**Amendment 11 (2026-11-25, user: arch stones late; a select tool):** spring-in delay capped at 12 course steps (arch
stone keys start at 900). Select tool (key V): click selects a wall (ray), rock or tree; their gizmos edit them (tree
and rock rings, wall height arrow); Delete removes; the per-tool edit modes stay.
**Amendment 12 (2026-11-25, user: change wall thickness):** a thickness gizmo (arrow across the wall top along the
wall normal) next to the height arrow, with the Wall and Select tools; drag sets thickness 0.25-1.2 m; the gizmo drag
is generalised to (start, screen direction, metres per pixel). Panel: "New wall thickness".
**Amendment 13 (2026-11-25, user: thick walls of several blocks across):** walls thicker than 0.5 m are laid in
layers (⌈t/0.5⌉, ≤ 4) with per-layer lattices (crown shared), brick keys `i*4 + layer`; arch rings layered. Test
`thick_walls_are_laid_in_layers_with_staggered_joints`.
**Amendment 14 (2026-11-25, user: top and end blocks of thick walls should not match their neighbours):** crown uses
per-layer lattices with the merlon pattern sampled by position (`merlon_at`); free ends shift per layer (±⅓ block).
**Amendment 15 (2026-11-25, optimisation pass, no look change: golden ΔE ≤ 0.08 mean on five G7 bookmarks, side-by-sides
checked):** (1) `brick_mesh` warps each distinct block point once (`PointMemo`, ~80 points per block instead of 456
vertex evaluations) and shades each part (face fan, chamfer quad, corner facet) with one area-weighted normal on shared
vertices: 268 vertices per brick instead of ~480, a 10 m wall meshes in 1.4 ms instead of 3.7; the mortar reuses the
brick's bulge. (2) The ground profile samples every 0.25 m from the run start (the last continued past the end) instead
of stretching its step with the run length, so drawing a wall's end no longer shifts every course. (3) Editor
`WallView`: walls that did not change keep their laid bricks (all re-laid when the ground or paths change); static
meshes are one chunk per wall seed (renderer `set_wall_chunk`; `set_walls` = one chunk), so an edit re-uploads only
its wall; bricks within 0.5 mm (`Brick::nearly_eq`; curve noise while drawing) keep their cached mesh and chunk;
moving and dying bricks scale their cached mesh about `brick_pivot` instead of being re-meshed every frame; cache
misses mesh in parallel; the live buffer is rewritten in place (grown by half when it no longer fits). `walls_mesh`
meshes in parallel (ordered, deterministic). Timings (ignored tests): drawing a 30 m wall take 2.6 → 0.35 ms/frame;
height drag on one of eight 30 m walls sync 3.6 → 0.8 ms and take 10.8 → 2.1 ms per frame, upload one ~5 MB chunk
instead of ~40 MB.
**Amendment 16 (2026-11-25, user: "do the instanced shared brick mesh too; the bricks have been simplified too much,
it shows"):** am. 15's shared per-part normals are reverted (one flat normal per facet again; the per-point memo stays:
a 10 m wall meshes in ~2.2 ms instead of 3.7). Bricks are drawn instanced (clean room BRICK_SHAPE §2-5):
`block_library()` holds 32 hand-cut blocks (164 triangles: block + mortar box) whose points are stored as
`k * half + d` (extracted by cutting each block at two sizes with the same chamfers), so chamfers keep their size on
any brick; `BrickInstance` (22 × vec4 = 352 B: frame, size, taper, shear, arch clip, colour, seed, bulge and
corner-nudge corners, pivot, growth) is all a brick costs on the GPU (was ~17 KB of mesh). `bricks.wgsl` picks a
variant and mirroring by seed and rebuilds each triangle like `brick_mesh` (all three corners for the flat normal;
winding fixed per facet), with exact WGSL ports of the Rust hashes and `fbm2` for the mottling; shadow pass
position only. G-buffer cost equal to the meshed walls (1.27-1.31 ms vs 1.26 on g7_wall). The GI volume voxelises a
box per brick. Editor: no meshing at all — the settled buffer is rewritten when a brick changes, moving/dying bricks
go to a live buffer with their growth (drawing take 0.01 ms/frame, height drag among eight walls 0.30 ms). The CPU
mesher (`brick_mesh`, `wall_mesh`) stays as the reference the library is cut from. Next: far-LOD SDF march (§7).
**Amendment 17 (2026-11-27, user: "g2_base has a lot of walls now, the performance is terrible"; 2.1 km of 4 m × 1.2 m
walls, 314,861 bricks, G-buffer 78 ms, frame p50 104 ms on g2_overview):** (1) Inner layers of thick walls are not laid
where they are boxed in (below the top course, not at an open end, not over an arch): −30 % bricks (220,624).
(2) GPU culling and LOD (`bricks_cull.wgsl`): one thread per brick tests the pass's frustum (camera, or each sun
cascade) and sorts the visible ones into one list, near from the front and far from the back, counted straight into
two indirect draws (no multi-draw-indirect-count): near = the hand-cut block, far = a 12-triangle box (`BOX_TRIS`
after the library; frame, size, wedge, shear and arch clip, the block's shading at the face, no nudges or bulge)
when the brick spans fewer than 14 px (camera) or 24 shadow texels (cascades: LOD by the sun matrix only, so the
shadow cache stays valid); brick shadows cull back faces. (3) Editor: one slot per brick in one GPU buffer mirrored on
the CPU; only changed slots upload (`Renderer::update_walls`), springing/shrinking bricks rewrite their own slot (a
set of moving keys: a still frame costs nothing); runs are cached by their inputs (`RunPrep`: points, ground profile,
openings), so an edit re-lays only the runs it touched; laying and instances run in parallel. Results on g2_overview:
G-buffer 78 → 3.1 ms, frame p50 104 → 14 ms (shadow cache off: shadow 16.5 + 33.5 ms → 2.0 + 2.3 ms); editor smoke
18.7 ms/frame with a sculpt stroke; ground re-lay 62 → 1.1 ms, height-drag frame 4-5 ms. Look unchanged
(docs/shots/g7/iter17_*; G7 bookmarks ΔE ≤ 0.004).

## ADR-098 Perf pass 1 (after G7): two-phase brick occlusion culling, two-level shadow cache (accepted, 2026-11-27)
**Context.** New standing rule (CLAUDE.md "Performance pass"): after every gate, a pass toward 120 fps (p95 ≤ 8.33 ms
wall) fullscreen on the M5 Pro (3600×2260 backing size, Balanced 0.75 scale, dynamic resolution pinned) on a heavy
scene, with no visual change. Heavy scene `scenes/perf_heavy.json` (+ `bookmarks/perf_heavy_*`): forest terrain +
grass strokes, 265 trees, g2_base's 2.1 km of walls + the G7 walls (220k bricks), two water bodies with falls, rocks,
plants. Baseline 20-34 ms p50, with 36 ms hitches every few frames while orbiting.
**Findings.** (1) 68k hand-cut blocks (11M triangles) drawn by the camera in close views, most behind other walls.
(2) The shadow cache key held the bark LOD signature, so any tree changing LOD with camera distance re-rendered both
cascades' static layer — every wall brick — (+18 ms, every 5-10 frames of an orbit). (3) The near cascade is a
32 m column along the sun: with a low sun it crosses most of the maze (136k blocks).
**Decision.**
- Two-phase occlusion culling of bricks in every view (camera, both cascades): `main_early` draws the bricks seen
  last time; a depth pyramid (`hzb.wgsl`/`hzb_halve.wgsl`, farthest depth per texel, conservative at edges; the sun's
  depth stored negated so "nearer = larger" everywhere) is built from what is drawn; `main_late` tests every other
  brick's bounding cube against it and draws those not entirely behind it, then refreshes `seen`. A skipped brick
  lies behind already-drawn depth, so the image is unchanged. The camera's late bricks go in a G-buffer pass
  resumed after the canopies; a cascade's late bricks right after its base layer.
- Cascade frustum culling also tests the cascade's depth range (shadow passes clip depth).
- Two-level shadow cache with trees: base (terrain, rocks, boulders, walls) keyed on the cascade view + static
  generation; static = copy of base + bark, rebuilt when the bark LOD changes; live = static + animated casters.
  Depth composition is order-independent, so the maps are identical. +2 × 64 MB GPU memory (only with trees).
- Tooling: `bench` reports wall p95/p99, bricks per view, `GOUACHE_BENCH_TOD_STEP` (running day),
  `GOUACHE_BENCH_SERIES` (per-frame times), `GOUACHE_BENCH_VARIANTS` (re-run with other shader directories in the same
  process: ablations); editor `GOUACHE_EDITOR_FULLSCREEN=1`, `GOUACHE_EDITOR_DYNAMIC=0`.
**Verification.** `golden` vs the pre-pass binary on 8 bookmarks (heavy close/forest/overview/low, g7_wall_close,
g7_corner, g4_forest, g5_pond): mean ΔE ≤ 0.004, max 2 — the same as the old binary against itself (atomic ordering
noise). Stability on perf_heavy_close identical (0.0018 / 0.0286, sharpness 0.930).
**Result.** 3600×2260 p50: close 34.3 → 21.0 ms, forest 34.2 → 21.1, low 24.3 → 19.0; orbit hitches gone (p99 37 →
22); full shadow refresh (worst case of a moving sun) close 50.6 → 29.3 ms. **Target not met** (see docs/BENCH.md):
~9 ms of the frame is independent of the render scale and the rest is spread over ~25 passes of 0.3-1.5 ms each.
**Tried without gain.** `load_brick` per-field loads (compiler already does it); TAAU 3×3 gather through workgroup
memory (+0.35 ms: Apple's texture cache already serves those loads, the barrier costs more).
**Amendment 1 (2026-11-27): indexed brick shadows.** A cascade's near bricks are drawn indexed over 104 corner slots
shared by all 32 block variants (`brick_wall::indexed_block`: two triangle corners share a slot when they are the
same library point in every variant), with two index lists wound as `brick_vertex` winds an unmirrored / mirrored
brick: one vertex invocation per corner instead of three per triangle corner (492 → 104 per brick). Exact only where
the runtime winding equals the static one, so bricks whose deformation inverts a triangle, makes one nearly edge-on
(|n·dir| < 1e-3) or degenerate carry `FLAG_IRREGULAR` (computed on the CPU at lay time, replaying the shader) and keep
the per-triangle path: 813 of 220k on perf_heavy. Tests pin the table (`tests/brick_topology.rs`). Full shadow
refresh (close, 3600×2260) 29.3 → 27.0 ms; golden at tod 0.42 and 0.3 within noise. Remaining split of a refresh
frame: cull dispatches ~1.4 ms, shadow brick draws ~3.2 ms; camera bricks ~3.3 ms (flat facet normals need per-triangle
vertices, so the camera keeps the non-indexed path). Tried without gain: pyramid level 0 at 4×4 with four levels per
dispatch (coarser → culls less: camera blocks 17.9k → 21.7k, slower).
**Amendment 2 (2026-11-27): leaf cards drawn in groups the LOD keeps.** Every near cluster drew all 90 cards' vertices
(mid 18, shadow 30 hexagons) and dropped cards past its LOD `keep` in the vertex shader; the invocations themselves
were the cost. canopy_prep now emits one list entry per group of 6 kept cards (`cluster << 4 | group`; regions near
15n, mid 3n, shadow 5n) and each draw is 36 vertices (72 for shadow hexagons) per entry; card k = group·6 + vid/per,
the same card function. Close 20.4 → 19.4 ms, overview 19.2 → 18.6, forest 21.8 → 21.1; golden identical (6 tree
bookmarks, tod 0.42 and 0.3). Tried without gain: the `k >= keep` test hoisted to the top of `card` (0 ms).
**Amendment 3 (2026-11-27): sky SH cached** on its inputs (sun direction/colour, sky colours as bits, shader
generation): ~0.17 ms whenever the sun is still. Also measured, kept: the per-frame static → live shadow copies cost
1.0 ms (both 4096² cascades); no exact alternative found (a separate animated-caster map combined at sampling time
changes hardware PCF results; dirty-rect restores cover most of both maps). Tried without gain: depth pyramid level 0
at 4×4, shadow filter 3×3 through workgroup memory (+0.15 ms).

## ADR-099 G8 stage 1: closed wall loops are buildings; roofs derived from any footprint (accepted, 2026-11-27)
**Context.** G8 (MASTER_SPEC §G8) starts with "closed loops → rooms/towers" and "roofs from arbitrary footprints
(straight skeleton → hip/gable/cone/pyramid/crow-step), individual irregular shingles with colour variation and moss
patches, ridge caps, eaves". Clean room BUILDING_SYSTEM §1-6, §14, §18 (roof tiles are instances with a per-tile
clipping plane; level-top heights; gable walls rise to the roof).
**Decision.**
- Intent: `WallIntent.closed` (the last point joins the first) and `WallIntent.roof: Option<RoofIntent>` {kind:
  Auto | Gable | Hip | Flat, pitch (None = from the footprint), overhang 0.3 m}. By rule (memory "automatic over
  parameters"): a closed loop ≥ `BUILDING_MIN_HEIGHT` (2.2 m) is a building with the default roof
  (`WallIntent::roof_intent`); lower loops are enclosures. `Flat` = no slopes, a level crenellated top.
- Loops in the brick layer: a loop with corners is laid corner to corner around (the last run ends at the first
  corner with the interlocking parity); a loop without corners is one run that wraps, each course closing at its own
  point (`RunEnd::Seam`, seam wave faded) so the seam never lines up. Buildings: courses level from the lowest
  ground around the loop (centre and both faces), the eaves at the highest ground + the wall height, bricks
  wholly under higher ground not laid; no crown under a roof. Open walls are unchanged (golden ΔE ≤ 0.006 on four G7
  bookmarks and perf_heavy_close).
- Roofs (`gouache_buildings::roof`): the footprint (RDP 12 cm; 2 cm on round loops) grown by half the wall + the
  overhang is the eave outline; each eave edge (hip) or the two long sides of the footprint's oriented box (gable)
  is a face rising inward with a slight bell (slope ×0.7 at the eaves, recovering over 0.7 m). Roof height = the
  lowest face *valid* at a point, valid = between the bisectors at the face's ends: the straight-skeleton roof on
  convex footprints, straight valleys at reflex corners without the trench a far face would cut (no event
  simulation). Auto: 4-corner footprints filling ≥ 88 % of their box → gable (pitch 1.45), round (no corners,
  circularity > 0.75) → steep cone (2.1), otherwise hips (1.45). Gable end walls rise in extra courses under the
  roof (`Ceiling`: courses cut where the roof peaks, bricks trimmed/split where the ceiling crosses their top).
- Slates are `Brick`s (the walls' instanced hand-cut blocks; thin blocks get proportionally small chamfers, corner
  nudges scaled by the new `Brick::nudge`): portrait slates (0.34 × 0.42 exposure, 5 cm, lap 2.15 exposures) in
  courses that share one jitter across faces, staggered, each resting on the course below; a thin starter course
  under the eave course; tiles meeting a hip/valley/rake are trimmed exactly along it by a new per-instance trim
  (`Brick::trim`, instance flag 16: local x clamped between two lines in x-z, mirrored in `bricks.wgsl`, the CPU
  mesher and the winding replay). Convex creases (ridges, hips) get a ridge roll (square bar turned 45°), a capstone
  where three or more meet; valleys a liner of thin stones under the slates; round roofs a finial. Palette: one
  blue-teal family per roof, broad teal patches, gentle per-tile value, moss near the eaves.
- Editor (wall tool): a stroke that comes back within 0.8 m of its start after ≥ 5 m of wall closes live into a loop
  (the overlap dropped); erasing a loop opens it into one wall; loops have no ends to continue; picking covers a
  building's footprint up to its roof; RDP measures distance to the segment (a loop's ends coincide). The roof
  springs in after the walls, a wave up from the eaves, then caps and finial.
**Verification.** Tests: gable/cone choice, roof meets the wall top at the outer face, an L keeps a straight
valley, a roof-closure test (vertical rays: ≤ 0.1 % of plan points under the eaves uncovered on gable/hip/L, ≤ 0.05 %
on the G8 scene's roofs), determinism/unique keys, editor loop closing/erasing/undo. Scene `g8_buildings`; evidence
docs/shots/g8/iter02_*. Cost: five buildings 15k bricks+tiles (the heavy scene has 220k bricks); gen 0.1-0.2 s.
**Not yet.** Plaster/timber walls, openings (doors/windows), dormers, chimneys, crow-step gables, a building tool
(click tower / drag rectangle), roof gizmos (pitch, kind), the heavy scene's buildings (perf pass at gate end).
**Amendment 1 (2026-11-27, user: "the building tool is a separate tool and has nothing to do with the wall tool";
one tool with the number of sides as its parameter, a timber-frame ghost on the cursor, gizmos per side, height and
Y):** the wall tool is back to G7 (no loop closing, no loop erase, no roof picking; the "≥ 2.2 m loop is a building"
rule is removed). Buildings are their own intent, `SceneDoc.buildings: Vec<BuildingIntent>` {centre, sides (1 = round
tower, 3..=8), per-side distance from the centre (`extents`; a radius for a tower), turn, wall height, elevation,
thickness, roof, seed}; the footprint is the intersection of the side lines (corners kept, sides resampled every 0.5
m) and the building is laid as a closed `WallIntent` (`BuildingIntent::wall`, `SceneDoc::all_walls`), so bricks,
tiles, roof, culling and spring-in are shared. `WallIntent.elevation` lifts or sinks the level base (base = lowest
ground + elevation, eaves = highest ground + elevation + height; a lifted building's bottom course starts at its base
instead of reaching into the ground; bricks under the ground are not laid). Building tool (key U): Sides 1-8 and Turn
in the panel; a timber frame of the building (sills, plates, corner posts, a brace and a rail per side) follows the
cursor; a click on the ground places it (selected), a click on a building selects it, Delete removes it. Gizmos of the
selected building: one arrow out of each side half way up (drag in/out: that side's distance, the opposite side
stays; a round tower's four arrows all drag its radius), one upright on the first side's top (wall height 1-14 m),
one upright at the first corner's foot (elevation −6..12 m); one history entry per drag/place/delete
(`Edit::Buildings`). Defaults: tower r 2.2 m, 5 m; rectangle 8 × 6 m, 3 m; other polygons 3.2 m from the centre.
Scene `g8_buildings` rebuilt from buildings (a rectangle, a round tower, a triangle, a hexagon, a flat crenellated
square, a raised house); docs/shots/g8/iter03_buildings_overview.png. Tests: footprints from sides, the tool's place /
gizmo drags / undo / redo / pick / delete. L-shaped and other combined footprints come from gluing buildings (later).
**Amendment 2 (2026-11-27, user: "add one gizmo to control the roof height"):** a fifth kind of gizmo, an arrow standing
on the roof's apex (`RoofPlan::apex`: the middle of the highest points — a cone's tip, the middle of a ridge). It
drags the roof's rise above the eaves; the rise is linear in the pitch (`c + pitch·k`, measured at the drag's start),
so the dragged rise maps exactly back to `RoofIntent.pitch` (0.3-4). Stored as a pitch, the roof keeps its slope when
sides are dragged. None on flat tops. Test: a +1.5 m drag raises the apex 1.5 m; undo restores it.
**Amendment 3 (2026-11-27, user: gizmos "to make the roof more or less convex/concave"):** `RoofIntent.curve`
(−1.2..1.2): the roof's cross-section gets a parabola across the slope, zero at the outer wall face and at the apex
(the apex depth found once per plan: 15 cm grid, refined at 2 cm), `curve` × an eighth of that span × the pitch at
mid-slope — negative sags the slopes (concave, flaring eaves; a tower becomes a witch's hat), positive bulges them
(convex, domed). Eaves and roof height stay; tiles, caps, gable walls and the closure follow (all use the plan's
`rise`/`slope`). One curvature gizmo per roof (the value is global): an arrow out of the first slope half way up,
square to it; dragged as the bend at mid-slope in metres (`RoofPlan::curve_scale`). Tests: apex and eaves fixed,
mid-slope moved by the scale, roofs closed at both extremes, the gizmo drag/clamp/undo. Evidence
docs/shots/g8/iter03_roof_curve.png (concave house and tower, convex hexagon).
**Amendment 4 (2026-11-27, user: fewer limits on convex/concave; buildings selectable with the select tool; "a way to
make the roof slope every way (on a gizmo) on a 4 side building"):**
- Curvature range −4..4, bent as a power curve of the fraction `u` of the rise between the outer wall face and the
  apex (replaces am. 3's parabola, which turned the slope over past ±1.2): concave `u^m`, m = 2^−curve (to a needle
  spire); convex `1 − (1 − u)^m`, m = 2^curve (a dome: steep at the eaves, flat on top), its eave slope held under ≈ 5
  (~80°) — an upright skirt has no width in plan, where the slates are laid. Monotonic at any value; eaves and apex
  stay. Slate courses and tile lengths are walked along the curved slope (adaptive steps), so steep stretches keep
  their slate size. The curvature gizmo drags a quarter of the roof's rise per unit.
- Hipped gable ends: `RoofIntent.hip` 0..1 adds two end faces to a gable (pitch × 1/hip): 0 = upright gable ends,
  0.5 = half-hips, 1 = a full hip (the roof slopes every way; identical to the hip roof on a rectangle). Faces now
  carry a pitch multiplier; the roof at a point is the lowest face *by height* (unchanged for equal pitches); caps
  follow the weighted crease. Gizmo (gables only, so 4-sided buildings): an arrow lying on the ridge at its end,
  pointing in along it; dragging it in moves the ridge end in (hip × half the span).
- Select tool: a click picks a building first (then walls, rocks, trees); the selected building shows all its gizmos
  and Delete removes it.
- Tests: curvature ±1.2/±4 keeps eaves and apex, bends mid-slope the right way, roofs closed; hip 0 / 0.5 / 1 heights
  over the end wall, hip 1 = the hip roof, closed; the gizmo drags. Evidence docs/shots/g8/iter04_hip_curve_range.png
  (half-hip, full hip, needle spires, dome). Known: `GOUACHE_EDITOR_TOOL=select` smoke runs never exit (also on the
  previous commit; the harness, not this change).

