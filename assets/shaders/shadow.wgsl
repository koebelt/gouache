// Sun shadow depth pass (orthographic, standard Z).
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;

@vertex
fn vs(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    return frame.sun_view_proj * vec4(pos, 1.0);
}

// Tree bark (ADR-032 stage 2): drawn per tree, instance index = tree id; each tree scales about its base (spring
// growth animation when placed in the editor).
@group(0) @binding(1) var<storage, read> tree_anim: array<vec4<f32>>; // base xyz, scale

@vertex
fn vs_tree(@location(0) pos: vec3<f32>, @builtin(instance_index) iid: u32) -> @builtin(position) vec4<f32> {
    let a = tree_anim[iid];
    return frame.sun_view_proj * vec4(a.xyz + (pos - a.xyz) * a.w, 1.0);
}
