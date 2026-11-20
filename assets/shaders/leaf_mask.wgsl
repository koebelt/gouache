// Leaf masks (ADR-039): the shapes of canopy cards, litter and masses, as pure functions of (uv, kind). Baked once
// into a texture atlas (leaf_atlas.wgsl); canopy.wgsl samples the atlas instead of evaluating them per pixel.
// kind bits: 0-7 species, 8 blossom, 9-10 variant, 11 fruit, 12 single fallen leaf, 13 merged-mass lump.

// Leaf sprig mask in the card (uv in [-1, 1]²): a few lanceolate leaves from a shared stalk at the bottom, so the
// canopy outline is feathery (no noise cards). Pines: a fan of needles; maple: a palmate leaf; blossom: a round
// five-petal flower.
fn leaf(uv: vec2<f32>, l: vec2<f32>, ang: f32, len: f32, w: f32) -> bool {
    let d = vec2(sin(ang), cos(ang));
    let q = uv - l;
    let along = dot(q, d);
    let across = dot(q, vec2(d.y, -d.x));
    if (along < 0.0 || along > len) { return false; }
    // Lanceolate: widest a little below the middle (cheap polynomial: no sin/pow per fragment).
    let t = along / len;
    let u = t * (1.0 - t);
    return abs(across) < w * 4.0 * u * (1.2 - 0.4 * t);
}

fn mask(uv: vec2<f32>, kind: u32) -> bool {
    let species = kind & 255u;
    let blossom = (kind >> 8u) & 1u;
    let variant = f32((kind >> 9u) & 3u);
    if (((kind >> 13u) & 1u) == 1u) {
        // Merged mass lump: a round blob with a scalloped, leafy edge.
        let r = length(uv);
        let a = atan2(uv.y, uv.x);
        return r < 0.82 + 0.1 * sin(a * 7.0 + variant * 1.7) + 0.06 * sin(a * 13.0);
    }
    if (((kind >> 12u) & 1u) == 1u) {
        // A single fallen leaf (litter, falling leaves): one broad leaf filling the card; needles: a short bundle.
        if (species == 2u || species == 8u || species == 11u) {
            return leaf(uv, vec2(0.0, -0.9), 0.3 * (variant - 1.5), 1.8, 0.12);
        }
        if (species == 6u) {
            for (var i = 0; i < 3; i++) {
                if (leaf(uv, vec2(0.0, -0.7), (f32(i) - 1.0) * 0.7, 1.6, 0.5)) { return true; }
            }
            return false;
        }
        return leaf(uv, vec2(0.0, -0.95), 0.0, 1.9, 0.62);
    }
    if (((kind >> 11u) & 1u) == 1u) {
        // Fruit: a small round apple.
        return dot(uv, uv) < 0.16;
    }
    if (blossom == 1u) {
        let r = length(uv);
        let a = atan2(uv.y, uv.x) * 5.0 / 2.0;
        return r < 0.62 + 0.3 * abs(cos(a));
    }
    if (species == 2u || species == 8u || species == 11u) {
        // Needles: thin spikes fanning up from the bottom centre.
        for (var i = 0; i < 7; i++) {
            let ang = (f32(i) - 3.0) * 0.3 + variant * 0.05;
            if (leaf(uv, vec2(0.0, -0.95), ang, 1.85, 0.07)) { return true; }
        }
        return false;
    }
    if (species == 6u) {
        // Maple: one palmate leaf, five pointed lobes from the stalk.
        let base = vec2(0.0, -0.55);
        if (dot(uv - base, uv - base) < 0.06) { return true; }
        for (var i = 0; i < 5; i++) {
            let ang = (f32(i) - 2.0) * 0.68 + (variant - 1.5) * 0.08;
            let len = 1.55 - abs(f32(i) - 2.0) * 0.28;
            if (leaf(uv, base, ang, len, 0.36)) { return true; }
        }
        return false;
    }
    let base = vec2(0.0, -0.95);
    let tilt = (variant - 1.5) * 0.12;
    if (leaf(uv, base, tilt, 1.9, 0.42)) { return true; }
    if (leaf(uv, base + vec2(0.0, 0.25), tilt - 0.75, 1.3, 0.34)) { return true; }
    if (leaf(uv, base + vec2(0.0, 0.25), tilt + 0.75, 1.3, 0.34)) { return true; }
    if (leaf(uv, base + vec2(0.0, 0.6), tilt - 1.25, 0.95, 0.28)) { return true; }
    return leaf(uv, base + vec2(0.0, 0.6), tilt + 1.25, 0.95, 0.28);
}


// Atlas layout: 9 × 8 tiles of LEAF_TILE px. Tile of a kind / kind of a tile (the baker's inverse).
const LEAF_TILE: f32 = 64.0;
const LEAF_COLS: u32 = 9u;
const LEAF_ROWS: u32 = 8u;

fn leaf_tile(kind: u32) -> u32 {
    let v = (kind >> 9u) & 3u;
    let species = kind & 255u;
    if (((kind >> 13u) & 1u) == 1u) { return 53u + v; }
    if (((kind >> 12u) & 1u) == 1u) {
        var group = 0u;
        if (species == 2u || species == 8u || species == 11u) { group = 1u; }
        if (species == 6u) { group = 2u; }
        return 57u + group * 4u + v;
    }
    if (((kind >> 11u) & 1u) == 1u) { return 52u; }
    if (((kind >> 8u) & 1u) == 1u) { return 48u + v; }
    return min(species, 11u) * 4u + v;
}

fn tile_kind(tile: u32) -> u32 {
    if (tile < 48u) { return (tile / 4u) | ((tile % 4u) << 9u); }
    if (tile < 52u) { return 4u | (1u << 8u) | ((tile - 48u) << 9u); }
    if (tile == 52u) { return 9u | (1u << 11u); }
    if (tile < 57u) { return ((tile - 53u) << 9u) | (1u << 13u); }
    let c = (tile - 57u) / 4u;
    let sp = array<u32, 3>(0u, 2u, 6u)[min(c, 2u)];
    return sp | (((tile - 57u) % 4u) << 9u) | (1u << 12u);
}

// Atlas texture coordinate of card uv ∈ [-1, 1]² in the tile of `kind` (a one-texel border against bleeding).
fn leaf_coord(uv: vec2<f32>, kind: u32) -> vec2<f32> {
    let t = leaf_tile(kind);
    let cell = vec2<f32>(f32(t % LEAF_COLS), f32(t / LEAF_COLS));
    let inner = (vec2(uv.x, -uv.y) * 0.5 + 0.5) * (LEAF_TILE - 2.0) / LEAF_TILE + 1.0 / LEAF_TILE;
    return (cell + inner) / vec2<f32>(f32(LEAF_COLS), f32(LEAF_ROWS));
}
