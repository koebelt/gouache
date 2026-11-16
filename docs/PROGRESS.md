# Progress

_Last updated: 2026-11-17 (session 3: SSGI, TOD, GTAO, perf, editor spike; G1 still at USER STOP)._ Resume: read this, then DECISIONS.md and LOOKDEV.md.

## Current phase: PHASE 0 (Foundations + Study) → gate G0

### Done
- Workspace (8 crates per §9), toolchain pinned 1.98.1, rustfmt/clippy clean, lints in workspace.
- `gouache_math`: PCG32 (golden-tested), integer hashes, f64 `WorldPos`, `TileCoord` quadtree, Catmull-Rom with
  arc-length, `MeshData` (validate, content hash).
- `gouache_procgen`: deterministic gradient noise/fBm, `Heightfield` (smooth normals, curvature AO, slope colouring).
- `gouache_world`: `SceneDoc`, `Look`, `Bookmark` JSON. `gouache_buildings`: rounded beveled boxes, scene builder.
- `gouache_render`: headless wgpu (Metal verified on M5 Pro), WGSL lib with `#import` + naga validation + mtime
  hot reload, CPU SDF/albedo voxeliser, frame graph: sky SH, PCSS shadows, G-buffer, GI probes (SDF ray march,
  multi-bounce), SSAO+bent normals, deferred lighting, TAA/accumulation, AgX tonemap. Debug views.
- `gouache_cli`: `shot`, `contact`, `match` (full §11.2 metrics + images), `golden`, `hash`.
- First lit test scene renders: docs/shots/g0/g0_debug_sheet.png.

### In progress — G1 lighting sandbox: **USER STOP reached (awaiting review)**
- Match loop on ref 01: 10 iterations (00-09), critic run once (iter 07). Evidence: docs/shots/g1/
  (side_by_side_iter09.png, regions_iter09.png, report_iter09.md, progress.png). Gated regions do NOT all pass yet.
- G0 status: done except CI 3-OS verification (no remote), GPU timestamps/overlay, editor surface spike.
- Experiments: (a) GI ✔, (b) stone courses ✔ docs/shots/g0/exp_b_vs_ref02.png, (d) PCSS+AO ✔ (AO weak-ish).

### Phase 0.3-0.5 follow-up (2026-11-16)
- GPC 2024 talk studied → docs/STUDY/TALK_GPC2024.md, ADR-010 (GI direction change, proposed).
- 0.5 pass 1 done (shipped plaintext only) → docs/STUDY/CLEANROOM/. Pass 2 (static binary analysis) is for a separate
  Analyst session started by the user: docs/STUDY/ANALYST_PROMPT.md. Implementer must not read its raw output.
- 0.4 observation: run docs/STUDY/OBSERVATION_PROMPT.md in the Claude desktop app with Computer use; captures go to
  docs/reference/captured/ (git-ignored) via scripts/capture.sh; prose to docs/STUDY/OBSERVED.md.
- 0.4 observation PARTIAL (2026-11-16): settings, time dial, clay/painterly styles, wall/tower/path/arch behaviour,
  summer mid-height 4-time sweep + night high → docs/STUDY/OBSERVED.md; captures private in docs/reference/captured/.
- Spec instruction from user: finish 0.4 and 0.5 before going further.

### G1 iterations 10-23 (session 2, after clean-room 0.5 completed)
- Art-directed sky gradient (sky low/high + sun halo) replaced the physical atmosphere (ADR-013); haze and
  below-horizon sky share the horizon colour → seamless painted backdrop, grey sky void fixed.
- Grade bug fixed: contrast now pivots on mid grey in log space (was `pow` on display values).
- Two art-directed fill lights in Look/Frame/lighting/GI hits (CLEANROOM LIGHTING_AND_TIME).
- Evidence: docs/shots/g1/side_by_side_iter23.png, report_iter23.md, progress.png. Critic (iter 21): 2/2/3.
- 23 of 25 iterations used on ref 01: next step is a technique change (ADR-010 GI), not more tuning.

### Session 2 continued (user: "proceed to the next steps")
- Sun az 115 / el 22 and softer PCSS (user review); DDGI probe relocation; terrain AO from 2-4 m curvature.
- ADR-010 implemented: half-res SSGI is the default GI (GOUACHE_GI=probes for A/B). Evidence docs/shots/g1/*iter28*.
- Bloom pyramid (Look.bloom, default 0.05; G1 scene 0.12). Evidence docs/shots/g1/bloom_strengths.png.
- Session 3 (2026-11-16/17, autonomous): exposure 1.2 + low-sun ground analysis (G3 content); time of day (ADR-013:
  keyframes, solar sun, moon swap; `shot --tod`; docs/shots/g1/tod_sweep.png); shadow-aware exposure; GTAO (half res);
  `gouache_cli stability` (§12) + Catmull-Rom TAA history; GPU profiler + `gouache_cli bench` (18.9 → 6.85 ms at 1080p,
  docs/BENCH.md); editor window spike done (ADR-001 fallback: winit-owned surface + bevy_ecs).

### Next
1. G1 is a USER STOP and not every gated region passes (ground brightness at low sun is G3 grass content; the
   cast-shadow comparison needs trees). With approval: G2 terrain brushes in the editor (picking, cursor ring,
   raise/lower/smooth, live heightfield + SDF update), which needs GPU voxelisation/JFA (ADR-003 evolution step 1).
2. Perf: 6.85 ms at 1080p vs the ≤4 ms working budget (docs/BENCH.md): PCSS blocker min-mip, SSGI march, presets.
3. Editor: egui dev panel (look/TOD sliders), in-window frame-time overlay, render scale for HiDPI.
4. SSGI quality: ReSTIR-style reuse, variance-guided filter, sky-visibility volume.
5. G0 leftovers: CI once a remote exists. 0.4 observation still PARTIAL (seasons, close-ups, tool sequences).

### Known issues
- Low-sun sunlit ground too dark vs walls (needs G3 grass blades); faint warm crease lines on far terrain (SSGI).
- Editor window colour (non-sRGB present) verified by reasoning + smoke test only, not by eye.
- No git remote: CI unverified.
- Tiny Glade GPC 2024 talk (youtube jusWW2pPnA0) has no reachable transcript; content unknown beyond titles.
