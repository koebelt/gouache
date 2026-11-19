# Lookdev journal

Every Reference-Match iteration records: side-by-side path, top-5 visible differences (region-referenced),
hypothesised cause (shader / geometry / lighting / palette / tool logic), fix applied, critic verdict.

## G0 — first lit test scene (2026-11-16)
`gouache_cli shot --bookmark bookmarks/g0_blocks_overview.json` (no reference comparison yet; sanity only).
Debug sheet: docs/shots/g0/g0_debug_sheet.png (lit / indirect / ao / shadow).
- Indirect view shows correct colour bleeding (terracotta → ground, sunlit ground → box bases) and sky fill.
- Contact-hardening shadow edges present; sharp at contact, softer with distance.
- Issues: (1) sky is dull grey — sky radiance not scaled with sun intensity [fixed]; (2) whole image blurred by
  TAA history re-sampling each still frame [fixed: still-camera accumulates at the same pixel]; (3) SSAO
  too weak at contacts; (4) shadows read olive, not violet (ground albedo × blue sky); (5) sky colour cold
  grey vs. warm lavender/peach haze of ref 01.

## G1 — Reference-Match Loop on ref 01 (scene scenes/g1_lighting.json)
Images: docs/shots/match/01_tinyglade_town/iter_NN/ (local, git-ignored); key side-by-sides copied to docs/shots/g0/match01_iter{00,04,07}.png.

| iter | change (1-2 per iteration) | gated-region result |
|---|---|---|
| 00 | baseline (sun az 71, default look) | all fail; frame grey-beige, no warm/cool split (0.010 vs ref 0.066) |
| 01 | warm sun tint, violet ambient tint, sat 1.25; tool: dither-free stats + per-region gating (ADR-009) | mustard, too saturated; region content mismatched |
| 02 | ref-01 massing laid out in camera space; aerial haze + diorama edge fade | haze far too strong (washed out) |
| 03 | camera closer, haze ÷3 | framing overshoot; walls in shade read neutral grey |
| 04 | **front-left key light** (az 200, el 35) + GI ×1.3 (hypothesis: ref lights camera-facing surfaces) | first "warm clay diorama" read; grass palette passes |
| 05 | `ours_rect` for shadow_edge (same subject); sky tint peach; sat 1.3 | shadow_edge palette passes (5.1) |
| 06 | haze = sky light + sun in-scatter; min penumbra 3 texels (fence serration) | backdrop ΔE 16→10, warm/cool matches |
| 07 | sky fill ×0.75, display contrast 1.15 | backdrop shadow/light passes; whole-frame warm/cool still 0.003 |

### Top 5 differences after iter 07 (region-referenced)
1. whole frame / shadow_edge: darkest tones are warm brown; ref darks are lavender-violet (canopy gaps, shaded walls). Cause: lighting — sky ambient too weak vs warm ground bounce in shade; no cool contribution in occluded areas. Fix: GTAO multi-bounce with cool tint + separate ambient for occluded vs. open (G1 next).
2. shadow_edge: ours shadow/light ratio 0.66 vs ref 0.47 — shadows too filled. Cause: GI ×1.3 + haze lift. Fix: reduce haze on near pixels, stronger AO at contacts.
3. grass_with_bounce_light: value histogram narrow (no blade texture). Cause: geometry/content (G3). Informative.
4. backdrop_haze: chroma 0.04 vs 0.09 — ref backdrop is orange canopy + lavender gaps. Cause: content (G4 trees) + backdrop is plain haze. Fix: painted backdrop ring (G1/G6).
5. blocks: lit vs shaded faces too similar in value; ref has crisper form. Cause: lighting — exposure/haze compress range. Fix: lower haze near, raise sun/sky ratio.

### Experiment (b) stone courses — docs/shots/g0/exp_b_vs_ref02.png
Believable irregular beveled stones conforming to terrain. Vs ref 02: too brick-regular, low hue variance, mortar not dark enough, no multi-course stones, flat top cap → G7.
| 08 | `shade_tint` (cool ambient where sun doesn't reach), no haze < 30 m, AO^2 | whole-frame palette passes; shadow_edge warm/cool passes (0.040) |
| 09 | shade more lavender, warm sky tint (critic #1/#2) | shaded faces rose-lavender; shadow_edge palette 4.9 ok |

### Critic (blind, iter 07): identified the WIP with 100% confidence. Scores: shadow_edge 2/5, grass 3/5, backdrop 1/5.
Gives away: warm (not violet) shadows; flat pink-beige backdrop with hard grey sky wedge; haze reads as fog not light;
no bloom/highlight roll-off; flat ground; uniformly soft shadows (weak contact hardening). Iter 08-09 address #1.
Unresolved: grey sky void, bloom, contact hardening, backdrop content.

## G1 continued after clean-room findings (2026-11-16, iterations 10-21)
Driven by docs/STUDY/CLEANROOM/LIGHTING_AND_TIME.md (art-directed sky keyframes, grading) and the iter-07 critic.

| iter | change | gated-region result |
|---|---|---|
| 10 | none (baseline re-run, reproduces iter 09) | shadow_edge ratio 0.56 (ref 0.47); grey sky wedge top-right |
| 11 | **art-directed sky gradient** (sky low/high + sun halo) replaces the physical atmosphere in visible sky, sky SH, GI misses | sky wedge warm; shade over-filled (ratio 0.69), warm/cool collapsed 0.014 |
| 12 | sky scale 0.1→0.065; golden-hour sky colours in scene | ratio 0.65, still neutral shade |
| 13 | bluer zenith (shade sees zenith, backdrop sees horizon) | shadow_edge warm/cool 0.026; backdrop cool |
| 14 | haze colour from the horizon gradient, not the hemisphere SH | ~no change → backdrop problem is elsewhere |
| 15 | **below-horizon sky = haze colour** (diag: brown band was sky past the terrain edge at radiance 0.14) | seamless painted backdrop; no void |
| 16 | GI 1.15→1.0 (remove over-unity hack) | ratio 0.62→0.605: GI is not the cause |
| 17 | sun 3.8→5.0 (test: lit side too dim?) | worse 0.634: AgX shoulder compresses lit side → grade is the bottleneck |
| 18 | **grade bug fix**: contrast was `pow(c, k)` on display values (darkens all); now log-space pivot on mid grey, luminance only; sun back to 3.8 | grass palette ΔE 6.5→3.0, L-hist passes |
| 19-20 | contrast 1.35 / 1.55 under the fixed curve | 1.55: ratios pass, frame too bright (L 0.82 vs 0.65) |
| 21 | contrast 1.5, exposure 1.8→1.55 | shadow_edge passes palette/ratio/warm-cool; grass passes palette/hue/ratio/warm-cool |

### Top 5 differences after iter 21 (region-referenced)
1. whole frame / blocks: sunlit faces of pale blocks sit near white with little warmth; ref lit plaster is cream with a
   soft roll-off. Cause: tonemap/post — no bloom, AgX shoulder + contrast push highlights. Fix: bloom pyramid +
   shadow-fraction exposure (CLEANROOM §8), consider Tony McMapface-style curve.
2. whole frame: mean L 0.78 vs ref 0.65 and warm/cool 0.005 vs 0.066. Cause: lighting — the large uniform lit ground
   dominates; ref has darker canopy/roof masses (content). Partly G3/G4 content; partly missing fill-light model.
3. backdrop_haze: ours is flat haze (ratio 0.985); ref is orange canopy with lavender gaps. Cause: content (G4 trees,
   painted backdrop ring). Informative until G4/G6.
4. shadow_edge: L-hist and chroma/hue histograms off (ours smooth gradient, ref grass/ivy texture). Cause: geometry/
   content (G3). Colour/value checks now pass.
5. blocks: shaded faces rose-violet but uniform; ref shade has bounce gradients (warm near ground, cool up high).
   Cause: GI — DDGI-lite probe grid is too coarse for contact bounce. Fix: ADR-010 half-res screen-space GI.

### Critic (blind, iter 21): identified the WIP, 99% confidence. Scores: backdrop 2/5, shadow 2/5, grass 3/5.
Gives away: (1) cast shadows dense maroon-brown, ref shade lifted translucent lavender; (2) shaded faces warm mauve,
not cool lilac; (3) backdrop flat salmon fog with no golden lift; (4) ground one saturated mustard; (5) sunlit faces
near white; (6) weak contact hardening. Note: metrics passed shadow/light ratio by *darkening* shade; the critic shows
shade must be lifted and cooled instead → iter 22: two art-directed fill lights (CLEANROOM LIGHTING_AND_TIME §1, §6).

| iter | change | gated-region result |
|---|---|---|
| 22 | **two fill lights** (look + frame + lighting + GI hits); scene: cool lilac fill opposite the sun, 0.12× sun | shade lifted/cooler; frame too bright (L 0.81) |
| 23 | exposure 1.55→1.3 | grass palette 2.7; no clipped faces; shadow_edge ratio 0.59 (ref 0.47) |

Iteration budget: 23 of 25 used on ref 01 (§11.4). Parameter tuning has plateaued; remaining gaps are GI technique
(no contact bounce gradients in shade) and content (canopy, grass texture). Next: technique change per ADR-010
(half-res screen-space GI + SDF fallback, ReSTIR-style reuse, denoiser) rather than more look tuning.

### User feedback after iter 23: sun in the wrong place; shadows should be softer
- Re-read ref 01: both camera-facing sides of the tower and right house are sunlit, right (+X) faces slightly brighter
  → sun camera-right and behind (az ~115), not the iter-04 front-left key (az 200). Iter 04 chased a metric.
- PCSS: blocker search was fixed at 0.6 m and penumbra capped at 1.2 m, so `shadow_softness` could not widen shadows.
  Search now spans the max penumbra (3 m); min penumbra 6 cm; softness 28 in the G1 scene. Contact hardening kept.

| iter | change | result |
|---|---|---|
| 24 | sun az 200→115 (el 35); PCSS search/max penumbra widened, softness 16 | both visible faces lit like ref; shadows fall behind blocks |
| 25 | softness 28, min penumbra 6 cm | broad soft shadows; shadow_edge `ours_rect` now covers no shadow (ΔE 22) → must be re-pointed once the sun is confirmed |

25/25 iterations used on ref 01. Candidates for the user: docs/shots/g1/sun_candidates.png.

### User choice: sun az 115 el 22, shadows softer still
| iter | change | result |
|---|---|---|
| 26 | sun el 22; softness 45, min penumbra 15 cm, max 4 m | soft wide shadows; **ground mottled** with brown cloud-like blotches |
| 27 | diag: shadow mask clean, blotches in the indirect term. (a) still-camera probes converge to a true average (ruled out noise: no change); (b) **DDGI probe relocation** (trace from a point pushed out of terrain along the SDF gradient) | near-field mottling gone, faint on far hills; docs/shots/g1/gi_probe_relocation.png |

Open after iter 27: (1) at el 22 flat ground gets little direct sun, so it reads dull ochre vs ref's bright golden grass
while sun-facing walls sit near white; ref grass likely gets translucency/sheen (G3) and its walls a softer roll-off
(bloom/tonemap). (2) shadow_edge `ours_rect` has no cast shadow on open grass to point at: with the sun behind the
camera our shadows fall behind blocks; the ref's courtyard shadow comes from an off-frame tree (content, G4).
(3) far-hill GI blotches: probe grid limits → ADR-010.

## ADR-010 screen-space GI (2026-11-16)
| iter | change | result |
|---|---|---|
| 28 | **SSGI** (half-res screen march → SDF fallback, temporal + à-trous) replaces the probe lookup; **terrain painted AO from 2-4 m curvature** (was a 0.5 m Laplacian: the remaining mottling) | mottling gone; warm bounce at wall bases; whole-frame palette ΔE 3.96 |

A/B: docs/shots/g1/gi_probes_vs_screen.png (top: indirect only; bottom: lit). Remaining: faint warm crease lines on
mid-distance terrain (real concave bounce, slightly strong); frame low in contrast with near-white sunlit faces → bloom +
highlight roll-off next.
| 29 | **bloom pyramid** (6 levels, 13-tap down / tent up, energy-conserving lerp before exposure; CLEANROOM §8); Look default 0.05, G1 scene 0.12 | soft glow, gentler roll-off on sunlit faces; metrics ~unchanged (docs/shots/g1/bloom_strengths.png) |

### Critic (blind, iter 29; labels swapped): identified the WIP, 99%. Scores: backdrop 2/5, shadow 1/5, grass 3/5.
Gives away: (1) block tops/lit faces near white, frame high-key with one dark value; (2) almost no readable cast
shadows on the ground; (3) little lit/shade separation on faces, shade not violet; (4) ground glows evenly, orange
bounce on the left block reads self-lit; (5) flat peach backdrop; (6) narrow value range.
Analysis: (2)(3) follow from the user-chosen sun (az 115, behind camera): both visible faces lit, shadows fall behind
blocks; ref's shadow pools come mostly from trees/alleys (G4 content). Engine-side next: lower-key exposure/grade
(1)(6), check SSGI bounce energy on vertical faces (4), painted backdrop ring with value structure (5, G1/G6).
| 30 | exposure 1.3→1.1 (critic: high-key) | whole frame better (ΔE 3.76, L 0.71 vs 0.65); grass region too dark (L 0.65 vs 0.78) |
| 31 | exposure 1.2 (compromise) | see report; tension below |

Critic #4 (orange bounce "self-lit"): energy check — bounce ≈ 35% of direct on the yellow +Z face; physically plausible
and the ref's sunlit yellow house is equally saturated → no GI change.
**Low-sun ground tension:** walls too bright while flat ground too dark. With the sun behind the camera, a blade canopy
shows its lit, camera-facing blade sides (ndl ≈ 0.87 vs 0.375 for flat ground at el 22 → ~2.3× brighter); Oren-Nayar
(σ=1) gives only ~0.98× Lambert here, so a BRDF tweak is not the fix. This is G3 content (grass blades, TG's separate
grass lighting model) → informative for the grass region until G3; do not fake it on flat terrain.
| 32 | **shadow-aware exposure** (mean sunlit fraction → exp2(0.5·(0.5−mean)); CLEANROOM §8), default 0.5 stops | sun-dominated G1 frame −~0.17 stops: whole-frame L 0.730→0.711 (ref 0.646) |

Check: SSAO on vs off under SSGI (docs/shots/g1/ssgi_ssao_on_off.png). Without SSAO the block bases glow: with the
sun behind the camera the wall/ground corner is lit on both sides, so SSGI (correctly) barely darkens it. The ref keeps a
stylised contact darkening and TG multiplies GTAO with its GI (CLEANROOM §5-6) → keep AO as a multiplier; upgrade SSAO
→ GTAO (critic: contact AO weak) rather than remove it.
| 33 | **GTAO** replaces hemisphere SSAO (3 slices × 8 steps/side, analytic visibility, bent normal); `ao_strength` is now an exponent (G1 scene 2 = stylised) | wider, smoother contact grounding at wall bases and under the rail (docs/shots/g1/ssao_vs_gtao.png) |

## Temporal stability (§12) — `gouache_cli stability` (2026-11-16)
Interactive (non-still) temporal path, 60 frames: static camera flicker 0.0015 mean abs ΔY/frame (≈0.4/255), 1°/frame
orbit 0.0080; SSGI matches the probe path (0.0014 / 0.0022 at 0.25°/frame). Moving frames were slightly soft at edges
from bilinear TAA history resampling → **Catmull-Rom history** (5 taps): edges close to the converged still
(docs/shots/g1/stability/taa_bilinear_vs_catmullrom_vs_still.png). Note: the gradient-energy "sharpness" ratio is
inflated by noise (1.02-1.06) and does not detect this blur; judge from the crops until an edge-only metric exists.
| 34-35 | perf only (half-res GTAO, shared half-res geometry, PCSS 8+8): docs/BENCH.md 18.9 → 6.85 ms | visually identical to iter 33 (crop compare); static flicker 0.0015 → 0.0020 |

## Time of day (ADR-020, 2026-11-20) — our sweep vs the captured TG summer sweep
Side-by-side: docs/shots/tmp/tod/sheet.png (local, reference pixels); ours only: docs/shots/tod/day_sweep.png.
Iterations 1-5 on the default keyframes (no scene-specific tuning; G2 pass overview at 0.31 / 0.50 / 0.70 / 0.95).
| it | change | result |
|---|---|---|
| 1 | clock + stars/moon + ground fog, first keys | noon sky pink-white, night black-brown, mist far too thick and salmon |
| 2 | keyframes own sky (`sky_tint` ignored), per-key fog tint | noon sky blue-grey; night sky blue but ground yellow |
| 3 | scotopic shift (pre-tonemap), keys retuned | night grey-blue, readable; mist visible but mauve |
| 4 | brighter night, thinner morning mist | night still slate: AgX desaturates the blue |
| 5 | scotopic shift after the tonemap | night saturated moonlit blue like the reference |
Top-5 differences now: (1) ~~grass albedo yellow vs TG green~~ fixed 2026-11-20 (green palette, LOOKDEV_G3); (2) morning
mist mauve vs lavender-white and not luminous enough; (3) no clouds (noon and golden sky are flat gradients); (4)
night slightly flat/low contrast and fully monochrome (TG keeps a little red in roofs); (5) golden hour: no trees, so
no rim-lit canopy vs shaded glade — content, not lighting.
Critic sub-agent not run (no `match` iteration; lighting-only comparison across different content).

### Evening pass (2026-11-20, user: "dusk is too dark, as is golden hour; golden hour should be more gold")
Before/after: docs/shots/tod/evening_before.png → evening_after.png (overview + meadow at 0.66/0.70/0.74/0.78/0.82).
Cause: at golden hour the sun is 5-7° up (grazing on flat ground) and the keys kept near-day exposure; the lilac shade
tints and a lilac upper sky turned the shade olive. Keys only (engine-wide, no scene tuning): golden 0.70 sun tint
[1.7, 1.15, 0.52] (HDR: a brighter low sun), golden horizon/zenith/fog tint, +1.3 stops; sunset 0.75 orange-gold horizon,
+2.4 stops, no night shift; dusk 0.80 lighter violet sky, +2.3 stops, night shift 0.35. Deliberate departure from the
TG capture (magenta golden hour) per the user's direction.
