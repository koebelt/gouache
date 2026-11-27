# LOOKDEV G8 — buildings

Reference: the local Phase 0.4 capture `docs/reference/captured/default_house_noon_tiltshift/frame_000.jpg` (TG
default house; never committed), ref 01 roofs. Scene `g8_buildings` (G7 terrain; since ADR-099 am. 1 built from
`BuildingIntent`s: a rectangle on a slope, a round tower, a triangle, a hexagon, a flat crenellated square, a raised
house — iter00-02 used closed walls incl. an L and a blob); bookmarks `g8_overview`, `g8_house`, `g8_house_ref` (≈
the capture's framing), `g8_tower`, `g8_hip`, `g8_ridge`.

## Stage 1 (2026-11-27, ADR-099): loops → buildings, roofs from any footprint
- iter00: first render worked end to end (gable walls rising, cone, L valley, flat crenellated top). Slates small
  (0.26 m) and landscape, colours muddy grey-green with dark navy shaded faces; cones visibly faceted (RDP 12 cm).
- iter01: tiles poked across hips (extended past the crease) and caps drifted off the crease (lifted along their own
  normal, frame re-orthogonalised away from the crease) → per-tile trim along the crease (TG's clipping plane),
  frame keeps x exactly. A roof-closure test found: eave course dropped (ridge clamp started exactly on the eave
  line), lap 1.8 left the top of each band over bare deck (→ 2.15 + starter course), caps 8 mm apart, hip caps missing
  (wedge-based convexity test is false *on* a hip; ties on the grid), valley tiles dropped (non-monotonic boundary;
  clamp sampled only the middle) → fixed; ridge rolls, capstones at junctions, valley liners, two-piece finial.
- iter02 (docs/shots/g8/iter02_*): side-by-side vs the capture (local only). Top 5 differences:
  1. Slates: TG portrait, ~1/16 of the roof width, chunky → ours now 0.34 × 0.42 exposure, 5 cm (geometry; done).
  2. Palette: TG one dusty teal-blue, gentle variation, warm ochre specks in joints → ours bluer/tealer, per-tile
     range halved (palette; done). Ochre in the joints: open.
  3. Row shadows: TG each course casts a clear dark line on the one below; ours weaker (slates thin relative to
     lap; AO). Open: thicker lower edge, more tilt.
  4. Eaves/rake: TG ragged eave overhang, stacked slate ends on the rake; ours eave straight, rake reads as a thin
     striped fascia (geometry). Open.
  5. Walls: TG plaster + timber framing, windows, door, dormers, chimney (stage 2-3 content).
- Critic (blind, ref crop vs ours, iter02 before the slate/palette change): picked ours (97 %); roof tiles 2,
  colour 2, edges 1, silhouette 2, charm 2. Gives ours away: tiles too small/many (texture-like), no visible
  thickness/overlap shadow, speckled colour, razor eaves/fascia rake, too-perfect flat planes (no sag/flare).
  Applied since: 2× slate size, calmer palette. Next: row shadows, ragged eaves, rake ends, gentle sag along
  courses, hip rolls read as a chain of arrowheads up close (nudges/chamfers on a turned bar).
