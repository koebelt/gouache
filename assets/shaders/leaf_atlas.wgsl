// Leaf mask atlas baker (ADR-039): once at startup, every leaf shape of leaf_mask.wgsl into a 9 × 8 tile R8 atlas,
// 4 × 4 supersampled (soft coverage; the canopy alpha-tests at 0.5).
#import "leaf_mask.wgsl"

@group(0) @binding(0) var t_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(t_out);
    if (any(gid.xy >= dims)) { return; }
    let tile_px = u32(LEAF_TILE);
    let cell = gid.xy / tile_px;
    let tile = cell.y * LEAF_COLS + cell.x;
    var cover = 0.0;
    if (tile < 69u) {
        let kind = tile_kind(tile);
        let local = vec2<f32>(gid.xy % tile_px);
        for (var sy = 0; sy < 4; sy++) {
            for (var sx = 0; sx < 4; sx++) {
                let p = (local + (vec2(f32(sx), f32(sy)) + 0.5) / 4.0 - 1.0) / (LEAF_TILE - 2.0);
                let uv = vec2(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0);
                if (mask(uv, kind)) { cover += 1.0 / 16.0; }
            }
        }
    }
    textureStore(t_out, vec2<i32>(gid.xy), vec4(cover, 0.0, 0.0, 1.0));
}
