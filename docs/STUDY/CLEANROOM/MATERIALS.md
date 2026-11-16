# Tiny Glade: materials, palette and surface look

Clean-room Analyst report (pass 11). Written for the Gouache Implementer; design only. Tags as in
`BUILDING_SYSTEM.md`. Evidence: shader modules for bricks, plaster, roof tiles, planks, half-timber,
arch frames, terrain floor and foundation (ADR-012), colour-library buffer layout, key names only
of the shipped palette and theme texture manifests, init/hot-reload symbols. Raw material only in
`~/gouache_re_workspace/`.

---

## 1. The model in one paragraph `[CS]`

Surfaces get their **form from geometry** (lumpy instanced bricks, planks, tiles) and their **colour
from painted colour-variation textures selected by palette id**, plus a few shared detail maps
(normals, mortar, wood roughness, edge damage, tile damage). A central **semantic colour library**
(walls, moss, bricks, roofs, grass, terrain, sky, ivy, night tint…) is read by every shader and is
hot-reloaded from a config, so the whole palette can be re-tuned live. Glade themes swap the
nature textures; building colour arrays are shared across themes.

## 2. Semantic colour library `[CS: buffer layout names]`

A single GPU buffer of roughly forty named colours, grouped as:
- **Buildings:** wall 1 and 2, wall bricks, wall moss, roof 1 and 2, fence 1 and 2, three
  temporary/accent colours.
- **Nature:** grass 1 and 2, canopy 1 and 2, flower 1 and 2, terrain 1 and 2, flattened terrain,
  path, ivy branch, ivy leaf 1 and 2.
- **Sky and light:** sky low/high (day), sun tint (day), the same three for dusk, sky base,
  horizon, cloud colours 1 and 2, **indirect light tint**, **night tint**.
- **Editing:** terrain highlight.
- Loaded at startup into a GPU buffer and **watched for file changes** (live re-tuning).
- Separately, a **player palette** of 37 named colours drives the colour picker; picking writes a
  palette id per wall, roof, half-timber, wooden wall, foundation, gate or decorator.

## 3. Colour-variation texture arrays `[CS]`

- Each material family has a **2D texture array with one layer per palette id**: brick colours,
  plaster colours, half-timber colours, roof colours, stone-foundation colours, gate colours,
  wooden-wall colours, window colours.
- A layer is a painted image of colour variation (large soft patches, streaks), sampled in
  **wall space or world space**, not per brick. So a wall shows broad painterly colour shifts that
  run across many bricks; recolouring is a layer switch.

## 4. Per-material recipes `[CS: inputs and steps; I: exact blends]`

**Stone bricks** (no albedo texture on the brick itself):
1. Base colour from the palette layer, sampled in wall-space coordinates with a small per-wall
   offset.
2. Per-brick variation by seed: a share of bricks lean towards the **wall bricks** colour, a share
   towards **moss**, a share towards the base wall colour (moss stronger near the ground `[I]`).
3. Roof-coloured bricks (merlons, chimneys) sample the roof colour array by position instead.
4. A light **dust/snow layer** on upward-facing faces near the ground, broken up by simplex noise.
5. Form: the lumpy instanced mesh (`BUILDING_SYSTEM.md` §18.2) and mortar implied by gaps.

**Plaster:** colour from the plaster palette layer; shared **normal map** and **mortar** texture;
cut-outs by wear (peel, noise, erosion near holes, more wear near the ground) revealing bricks.

**Roof tiles:** roof colour layer by tile seed and position; a **tile normal map**; a **damage
texture** (chipped edges, wear) blended in; tile motion and appear animation on the GPU.

**Wood** (planks, half-timber, arch frames): half-timber or wooden-wall colour layers (a flag
chooses which), **wood normal**, **wood roughness**, **edge damage** maps; window cut-outs per
pixel; plank variety by gate/piece seeds.

**Terrain and cobbles:** grass 1/2, dirt (two textures), mud, and **three stone-floor sets** each
with height, normal, roughness and a **seed map** (a per-stone id for colour variation); blending
is **height-based** (cobbles push through dirt), driven by the path visual and dirt masks; cobble
colour from the brick colour array; per-theme terrain texture.

**Nature (per theme):** terrain texture, grass patch, grass world-albedo tint, canopy colour and
canopy-flower depth, bark (bare trees), ivy leaf colour, leaf-particle colours, flower and
lilypad-flower textures.

## 5. Output conventions `[CS]`

- Albedo is written gamma-encoded (square-root) into a packed 64-bit G-buffer with a material id;
  lighting models branch on material class (solid, grass, plant, canopy).
- Exposure and grading are global (see `LIGHTING_AND_TIME.md`); materials stay in a
  "painted reference" range rather than physically measured albedo `[I]`.

## 6. Recommendations for Gouache `[I]`

- Keep a **semantic palette table** (named colours) in `gouache_paint`, hot-reloaded from a
  committed JSON, readable by every shader; the Reference-Match Loop tunes this table first.
- Generate the **colour-variation arrays procedurally** (100% procedural rule): per palette id, a
  low-frequency multi-octave noise image in the palette's hue band, sampled in wall or world space.
- Few shared detail maps, all procedural: normal/height for plaster and wood grain, mortar,
  edge damage, tile damage, cobble height + per-stone seed (Voronoi).
- Height-based blending for terrain layers and cobbles; moss and dust/snow as cheap seeded and
  normal-based blends.
- Recolouring = id change, never a rebuild.

## 7. Open

- Exact blend weights and noise frequencies (deliberately not recorded).
- How the colour-variation layers were authored (hand-painted vs generated); for us they are
  generated.
