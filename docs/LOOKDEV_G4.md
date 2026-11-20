# LOOKDEV G4 — trees and bushes

## Trees v1 (2026-11-20, ADR-032)
Scene `g4_trees` (the G2 glade + 18 trees: 3 oaks, 3 birches, 3 pines, a willow, 2 blossom trees, 6 shrubs);
bookmarks `g4_trees` (overview), `g4_trees_low`, `g4_willow`. Evidence docs/shots/g4/trees_v1.png: overview | low |
willow | spring (day 115) | autumn (320) | winter (15).
Iterations: trunks rendered black (ring winding inward; the G-buffer flips back faces) → fixed; leaf cards read as
big cut-outs → smaller, more numerous, ±7 % per-card tone; the willow was a solid wall of upright lenses → clusters
on the rim/top only, thin strands hanging down, full at the top.
Top differences vs ref 01's canopies:
1. Ref canopies are denser, finer masses (many small leaves, deep self-shadowed clefts between lobes); ours are
   lumpier balls of mid-size cards.
2. The willow seen close from above reads like a giant grass tuft.
3. Pines read as spiky needle-fan balls more than layered conifer tiers.
4. Ref's warm-light/cool-shadow split inside the canopy is stronger (ours: translucency + AO only).
5. No leaf litter, falling leaves or far LOD masses yet.

## Willow v2 + four species (2026-11-20, ADR-034; user: "the willow is a complete failure; more tree types")
Scene `g4_species` (all ten species in a line) + bookmarks `g4_species`, `g4_willow2`, `g4_willow3`. Willow:
dome + 11 strands per cluster; iterations: strands first read as dashed fringes over a bare skeleton (no dome, gaps)
→ dome cards + overlapping segments; at distance a mushroom with a short fringe (LOD dropped strands first) → LOD
thins the dome only, longer strands. Evidence docs/shots/g4/willow_v2.png, species_seasons.png.
Remaining: willow strands are a little jagged close up (alpha-tested sprigs); pine tiers read as stacked puffs.

## Pile tree, willow retired, see-through leaves (2026-11-20, ADR-035)
Bookmarks `g4_pile`, `g4_see_through` (willow bookmarks removed). The first pile was a lollipop (colonisation rounds
the crown) → clusters placed explicitly as a heap of rings. See-through: the first test camera looked past the
foliage (no change visible) → camera inside an oak crown. Evidence docs/shots/g4/pile_and_see_through.png.
