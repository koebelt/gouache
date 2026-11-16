# Tiny Glade: lighting, rendering and the day/night cycle

Clean-room Analyst report, companion to `RENDER_PASSES.md` (pass order and resources),
`BUILDING_SYSTEM.md` and `NATURE_SYSTEMS.md`. Written for the Gouache Implementer: behaviour and
structure only, nothing transcribed. Tags as before: `[CS]`, `[I]`, `[SKETCH]` (ADR-011).

---

## 0. Provenance

- Same binary (SHA-256 prefix `4b3c8437…`). Evidence: time-of-day, weather, grading and render
  symbols; REA + Ghidra decompilation of the time-of-day system, the TOD keyframe loader and the
  snapshot blend; **key names only** of the shipped time-of-day and glade grading files (no
  values); 52 lighting shader modules (GI, shadows, deferred lighting, sky, clouds, stars,
  volumetrics, post) unpacked and disassembled under ADR-012.
- Raw material only in `~/gouache_re_workspace/` (`shaders/light/`, `building/pseudo/`).

---

## 1. Mental model `[CS]`

- **Art-directed, not physical.** The sky and sun colours are not computed from an atmosphere
  model: they come from **hand-authored keyframes across the day**, blended by time. The sun's
  *direction* is astronomical (real sun position for a date and latitude), but its *colour* and
  the sky gradient are painted.
- **Two "fake" fill lights** with their own colours and directions exist in every lighting and
  GI shader: cheap art-directed bounce/rim lights layered on top of real GI.
- **Real GI on top**: half-resolution ray-traced diffuse GI with ReSTIR resampling and temporal
  denoising (confirming pass 2), plus GTAO, a ray-traced sky-visibility volume, froxel fog and
  many small lights (lanterns, windows, fireflies).
- **One shadow-casting light at a time**: the sun by day, the moon by night, swapped while dark.
- **Post is a film look**: Tony McMapface tonemapping, bloom, per-theme grading LUT, lens effects
  (vignette, chromatic aberration, barrel distortion), display ICC correction.

---

## 2. Day/night cycle `[CS]`

### 2.1 Keyframes
- The day is a **sequence of about fifteen keyframes**, each at a time of day (0-1) and holding
  a snapshot:
  - **sun tint colour** and **moon tint colour**;
  - **sky low colour** and **sky high colour** (horizon and zenith of the gradient sky);
  - **fog tint**, **base fog thickness**;
  - **ground fog** height, steepness and thickness;
  - a **speed bias** (how fast time passes around this keyframe).
- A snapshot at any time blends the two surrounding keyframes: the colour set has its own blend,
  the other values blend linearly. Near-zero values are cleaned on load.
- One default sequence ships; glade themes supply their own grading and weather.

### 2.2 Clock
- Time of day is a 0-1 value that advances every frame by frame time × a global speed × the
  user's speed setting × **2 raised to the current speed bias**, wrapping at the end of the day.
  `[I]` This lets the art direction linger on golden hour and night and hurry through midday.
- The 0-1 value maps to hours with a fixed morning start hour; photo mode can freeze time.
- The hour also drives a "DayNight" audio parameter (ambience follows the cycle).

### 2.3 Sun, moon and the light swap
- The **sun direction** comes from a solar-position routine fed with a real date (a stored
  day of year), a latitude and the current hour, so arcs change with season settings.
- The **moon direction** is a simple fixed arc.
- A **moon-swap** value chooses the primary directional light: below the midpoint the sun casts
  shadows, above it the moon does. Each light's intensity is faded towards zero as the swap
  approaches, so the switch of shadow direction happens while the light is dark.
- Several outputs are smoothed over time so sudden edits do not pop.

[SKETCH]
```
advance_time(tod, dt, user_speed, seq):
    bias = seq.snapshot_at(tod).speed_bias
    tod = wrap01(tod + dt * GLOBAL_SPEED * user_speed * 2^bias)
    hour = (tod * 24 + START_HOUR) mod 24
    sun_dir = solar_position(date = session.day_of_year, latitude = session.latitude, hour)
    moon_dir = moon_arc(tod)
    snap = seq.snapshot_at(tod)                          # tints, sky gradient, fog, ground fog
    swap = moon_swap_curve(tod)                          # 0 = sun primary, 1 = moon primary
    if swap < MIDPOINT: primary = (sun_dir,  snap.sun_tint  * fade_out_near(swap, MIDPOINT))
    else:               primary = (moon_dir, snap.moon_tint * fade_in_after(swap, MIDPOINT))
    publish(frame_constants: primary, sun_dir, moon_dir, snap, swap, tod)
```

### 2.4 Weather and seasons `[CS]`
- Weather has fog and precipitation states saved per session; rain gives sheep umbrellas; snow
  uses particles, snow on water and ice in winter themes.
- Each glade theme has its own grading (LUT, strength, contrast, saturation, exposure shift, a
  bypass colour), textures, plants and trees.

---

## 3. Frame constants (what every shader sees) `[CS]`

Per frame: sun colour, sky low/high colours, fog tint and thickness, **two fake lights** (colour
+ direction each), time since startup and delta time, an **exposure multiplier**, glade theme
id, game time, time of day, sun/moon/primary-light directions, ground fog parameters, a relative
fog extinction, a moon-swap value, wind strength, highlight state for editing, render overrides,
and tree-canopy see-through tuning. Gouache's `Frame` uniform should carry the same categories.

---

## 4. Shadows `[CS]`

- **Cascaded sun shadows fitted on the GPU**: a setup pass reads the depth min/max of the frame,
  builds the cascade splits and light views around the visible frustum, and writes them to a
  buffer that later passes read, so the CPU never fits cascades. A separate setup exists for
  volumetric shadows; a receiver-frustum pass limits casters.
- **Shadow stencil map** alongside the depth cascades (per-material shadow behaviour).
- **Screen shadows**: a compute pass resolves sun shadow per pixel from the cascades, with a
  material stencil and **temporal history** (reprojected), writing a shadow mask used by all
  lighting models. It also builds a **histogram of the mask** whose mean feeds post (§8).
- Grass casts shadows through its own splatting into the cascades (see `NATURE_SYSTEMS.md` §7).

---

## 5. Global illumination `[CS]`

Pipeline at half resolution (depth and normals extracted to half resolution first):
1. **Trace candidates.** One ray per half-res pixel per frame, directions from blue noise.
   Rays march in screen space first and fall back to the software BVH of the scene (and the
   terrain heightmap / background terrain). At the hit, radiance = sun (through the shadow
   cascades) + sky + the two fake lights + albedo (palette/roof colours, terrain grass colours)
   × an **indirect light tint**; misses return sky. Outputs hit position and radiance.
2. **ReSTIR update.** Candidates become reservoirs (weight, ray direction, radiance) and are
   resampled temporally.
3. **Evaluate screen radiance.** Each pixel gathers from neighbouring reservoirs (spatial reuse)
   to estimate irradiance.
4. **Reproject** with history validity and **temporal statistics** (mean/variance) to clamp
   ghosting.
5. **Blur** edge-aware by depth and normal, guided by the statistics.
- **Sky visibility volume.** A low-resolution 3D volume of sky occlusion, ray-traced against the
  BVH and terrain and accumulated over time; gives soft sky shadowing in open air and under
  arches where screen-space data is missing.
- **GTAO** with temporal accumulation and upsampling adds contact darkening.
- **Lanterns.** A separate temporal pass resamples lantern lights per pixel (light grid +
  reservoir), stored for the lighting pass.

[SKETCH]
```
gi_frame(half_depth, half_normal):
    for px in half_res:
        dir = cosine_dir(normal[px], blue_noise(px, frame))
        hit = screen_march(px, dir) or bvh_trace(pos[px], dir)
        L = hit ? albedo(hit) * indirect_tint * (sun_vis(hit) * sun + sky(hit_normal)
                                                 + fake_lights(hit))
                : sky(dir)
        reservoir[px] = temporal_resample(reservoir_prev[reproject(px)], candidate(dir, L))
    irr = spatial_gather(reservoir, neighbours(px))           # screen-space reuse
    irr = temporal_filter(irr, history, stats)                 # clamp by mean/variance
    return edge_aware_blur(irr, depth, normal, stats)
```

---

## 6. Deferred lighting models `[CS]`

- Four full-screen lighting passes by material class: **solid** (walls, roofs, props, terrain),
  **grass**, **plant** and **tree canopy**. Each combines, per pixel:
  - primary directional light (sun or moon) × screen shadow mask, with the material's response
    (canopy and grass use their own translucent/wrapped responses `[I]` from separate models);
  - **GI irradiance** from §5 × **indirect light tint**, GTAO and sky visibility;
  - **sky** ambient from the sky low/high colours;
  - the **two fake lights**;
  - **many-light lanterns** via a light grid: lights are binned into screen cells (prefix sums),
    each pixel resamples one lantern from its cell (weighted reservoir), plus the temporal
    lantern result;
  - a split-sum **BRDF lookup** for specular;
  - **ground fog** (height-based, thickness and steepness from the TOD snapshot) and distant
    background-terrain fog height;
  - exposure multiplier; editing highlights.
- **Terrain lighting texture.** A top-down image of lit terrain colour (sun, shadows, sky, fog,
  grass colours) is rendered for the glade; used where per-pixel detail is not needed (distant
  and splatted vegetation `[I]`).

---

## 7. Sky, clouds, stars, fog `[CS]`

- **Skydome**: a gradient between the sky low and high colours by elevation, with sun and moon
  discs (moon from a texture), scaled by exposure; time of day modulates it.
- **Clouds**: instanced cloud cards lit by the primary light colour and sky high colour, faded
  per theme and time of day.
- **Stars**: instanced star quads, visible at night.
- **Volumetric fog (froxels)**: a froxel volume holds scattering and extinction, lit by the sun
  through the cascades (and a volumetric shadow map), the fake lights and an ambient term, with
  a baked 3D fog-noise texture and per-tile depth cut-offs; applied to the image at full or half
  resolution.

---

## 8. Post and exposure `[CS]`

- Temporal anti-aliasing / custom temporal upscaler (see `RENDER_PASSES.md`), depth of field.
- **Final post**, in order of effect:
  - **Shadow-aware exposure compensation**: the mean of the screen shadow mask (from §4)
    scales the image, so frames dominated by sunlight are tamed and shaded frames are not
    crushed (a cheap stand-in for auto-exposure).
  - Bloom from a blur pyramid.
  - **Tony McMapface** LUT tonemapping (an openly published display transform).
  - **Grading**: per-theme LUT with strength, contrast, saturation (photo mode can pick LUTs
    from a gallery; 28 shipped looks).
  - Lens: vignette, chromatic aberration, barrel distortion (photo-mode controls).
  - **ICC display profile** LUT and a gamma shift; dithering with blue noise.

[SKETCH]
```
final_post(hdr, bloom_pyramid, shadow_mean, grade, lens):
    c = hdr * exposure_from_shadow_fraction(shadow_mean)       # brighter scenes pulled down
    c = c + bloom(bloom_pyramid)
    c = tonemap_lut(c)                                         # McMapface-style
    c = lerp(c, grading_lut(c), grade.strength); c = saturate_contrast(c, grade)
    c = vignette(chromatic_aberration(barrel(c, lens), lens), lens)
    return display_profile(c) + dither(blue_noise)
```

---

## 9. Recommendations for Gouache `[I]`

- **Replace our physical atmosphere with a TOD keyframe sequence** (sky low/high, sun tint, moon
  tint, fog tint and thickness, ground fog, speed bias) blended by time; keep a solar-position
  routine for direction only. This also resolves ADR-010's "artist-directed sky gradients".
- **Moon swap**: one shadow-casting directional light, swapped while its intensity is faded.
- **Two fake fill lights** in the frame uniform, applied in GI hits and in lighting.
- GI path in ADR-010 matches what ships: half-res rays, screen march then SDF/BVH fallback,
  ReSTIR temporal + spatial reuse, statistics-guided temporal filter, edge-aware blur; add a
  low-res **sky visibility volume** for sky occlusion where screen data is missing.
- **GPU-fitted cascades** from depth min/max; temporal screen-shadow mask with a histogram.
- Post: adopt Tony McMapface (permissive licence; verify before use) or keep AgX but add the
  shadow-fraction exposure and per-theme grading parameters.
- Lantern lights: light grid + per-pixel reservoir resampling scales to hundreds of lights.

---

## 10. Confidence and open questions

**Solid (CS):** keyframe schema and blend, clock and speed bias, solar direction, sun/moon swap,
frame constants, GPU cascade fitting, screen shadows with histogram, GI pipeline stages, sky
visibility volume, deferred inputs, light grid with reservoir resampling, sky/cloud/star inputs,
froxel fog inputs, final post stages.

**Open:**
- Exact keyframe values and curves (intentionally not read: art data).
- The exact BRDFs of the grass/plant/canopy models (only inputs confirmed).
- How the terrain lighting texture is consumed downstream.
