// G-buffer: albedo (sRGB target, a = baked AO) + world normal (a = translucency).
#import "common.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,   // unorm8x4: sRGB albedo + baked AO
    @location(3) params: vec4<f32>,  // unorm8x4: roughness, translucency, material, wind
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
    @location(3) world: vec3<f32>,
};

@vertex
fn vs(v: VsIn) -> VsOut {
    return vertex(v);
}

fn vertex(v: VsIn) -> VsOut {
    var o: VsOut;
    var clip = frame.view_proj * vec4(v.pos, 1.0);
    clip = vec4(clip.xy + frame.jitter.xy * clip.w, clip.zw);
    o.clip = clip;
    o.normal = v.normal;
    o.color = v.color;
    o.params = v.params;
    o.world = v.pos;
    return o;
}

// Tree bark (ADR-032 stage 2): drawn per tree, instance index = tree id; each tree scales about its base (spring
// growth animation when placed in the editor).
@group(0) @binding(1) var<storage, read> tree_anim: array<vec4<f32>>; // base xyz, scale

@vertex
fn vs_tree(v: VsIn, @builtin(instance_index) iid: u32) -> VsOut {
    let a = tree_anim[iid];
    var w = v;
    w.pos = a.xyz + (v.pos - a.xyz) * a.w;
    return vertex(w);
}

struct GOut {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
};

@fragment
fn fs(i: VsOut, @builtin(front_facing) ff: bool) -> GOut {
    var n = normalize(i.normal);
    if (!ff) { n = -n; }
    var o: GOut;
    // Target is *Srgb: write linear, hardware encodes.
    o.albedo = vec4(srgb_to_linear(i.color.rgb), i.color.a);
    // Bark (material 5, ADR-037): vertical fissures (ridged noise stretched along the trunk) and a fine grain; the
    // normal tilts into the fissures so they catch the light.
    if (abs(i.params.z * 255.0 - 5.0) < 0.5) {
        let q = i.world * vec3(7.0, 0.9, 7.0);
        let f = vnoise3(q) * 0.65 + vnoise3(q * 2.3 + vec3(3.1)) * 0.35;
        let ridge = 1.0 - abs(2.0 * f - 1.0);
        let crack = smoothstep(0.45, 0.85, ridge);
        let grain = vnoise3(i.world * vec3(28.0, 6.0, 28.0));
        o.albedo = vec4(o.albedo.rgb * mix(1.08, 0.38, crack) * mix(0.9, 1.08, grain), o.albedo.a * mix(1.0, 0.75, crack));
        n = normalize(n + vec3(f - 0.5, 0.0, grain - 0.5) * 0.35);
    }
    o.normal = gb_pack(n, i.params.y);
    return o;
}

// ---- Rock slabs (ROCKS_ON_SLOPES.md §6, ADR-015) ----
// Vertex data from rocks_drape.wgsl: color = per-cell sRGB albedo (+ AO in alpha); params.xy = barycentric
// corner, params.z = rim-edge bits * 36 / 255, params.w = top flag.

fn rhash(p: vec3<i32>) -> f32 {
    let h = hash_u32(u32(p.x) * 73856093u ^ u32(p.y) * 19349663u ^ u32(p.z) * 83492791u);
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

// Smooth 3D value noise in [0, 1].
fn vnoise3(p: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let x00 = mix(rhash(i), rhash(i + vec3(1, 0, 0)), u.x);
    let x10 = mix(rhash(i + vec3(0, 1, 0)), rhash(i + vec3(1, 1, 0)), u.x);
    let x01 = mix(rhash(i + vec3(0, 0, 1)), rhash(i + vec3(1, 0, 1)), u.x);
    let x11 = mix(rhash(i + vec3(0, 1, 1)), rhash(i + vec3(1, 1, 1)), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

@fragment
fn fs_rock(i: VsOut) -> GOut {
    let n = normalize(i.normal);
    let p = i.world;
    // Solid procedural rock: multi-octave grain + soft horizontal strata broken by low-frequency noise.
    let grain = vnoise3(p * 2.1) * 0.55 + vnoise3(p * 5.3) * 0.3 + vnoise3(p * 13.0) * 0.15;
    let strata = 0.5 + 0.5 * sin(p.y * 6.0 + vnoise3(p * 0.7) * 5.0);
    var albedo = srgb_to_linear(i.color.rgb) * (0.82 + 0.3 * grain) * (0.93 + 0.1 * strata);
    // Light mineral veins: thin bright lines where a smooth noise field crosses its mid value.
    let vf = vnoise3(p * vec3(0.9, 1.6, 0.9)) + 0.5 * vnoise3(p * 2.7);
    let vein = (1.0 - smoothstep(0.0, 0.012, abs(vf - 0.75))) * smoothstep(0.55, 0.75, vnoise3(p * 0.35));
    albedo = mix(albedo, albedo * 1.3 + vec3(0.03), vein * 0.35);
    // Slab outline: distance to rim edges from barycentrics (edge j is opposite vertex j+2).
    let bary = vec3(i.params.x, i.params.y, 1.0 - i.params.x - i.params.y);
    let bits = u32(round(i.params.z * 255.0 / 36.0));
    var rim = 1.0;
    for (var j = 0u; j < 3u; j++) {
        if (((bits >> j) & 1u) != 0u) { rim = min(rim, bary[(j + 2u) % 3u]); }
    }
    let accent = 1.0 - smoothstep(0.0, 0.08, rim);
    let top = i.params.w > 0.5;
    albedo *= select(1.0 - 0.18 * accent, 1.0 + 0.07 * accent, top);
    var o: GOut;
    o.albedo = vec4(clamp(albedo, vec3(0.0), vec3(1.0)), i.color.a);
    o.normal = gb_pack(n, 0.0);
    return o;
}
