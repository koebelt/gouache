// Half-resolution geometry extraction (TG "half depth/normal" pass, CLEANROOM RENDER_PASSES): texel hp
// stores the full-res pixel 2*hp as xyz = world normal, w = linear view depth (infinite reversed-Z:
// near / depth; 0 = sky). Shared by GTAO, the SSGI trace/denoiser and the bilateral upsamples.
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var t_depth: texture_depth_2d;
@group(0) @binding(2) var t_normal: texture_2d<f32>;
@group(0) @binding(3) var out_geo: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<u32>(textureDimensions(out_geo));
    if (any(gid.xy >= half)) { return; }
    let px = lowres_px(vec2<i32>(gid.xy), frame.lowres.x, frame.resolution.xy);
    let d = textureLoad(t_depth, px, 0);
    if (d <= 0.0) { textureStore(out_geo, vec2<i32>(gid.xy), vec4(0.0)); return; }
    let n = normalize(gb_unpack(textureLoad(t_normal, px, 0)).xyz);
    textureStore(out_geo, vec2<i32>(gid.xy), vec4(n, frame.camera_pos.w / d));
}
