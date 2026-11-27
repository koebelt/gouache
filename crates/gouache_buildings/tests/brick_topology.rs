//! The indexed block of the brick shadow pass (perf, ADR-098) draws exactly what the per-triangle path draws.

use gouache_buildings::brick_wall::{
    BLOCK_SLOTS, BLOCK_TRIS, BLOCK_VARIANTS, FLAG_IRREGULAR, block_library, indexed_block,
};

/// Every library triangle's corners are its slots' corners in the table, in the winding of an unmirrored brick.
#[test]
fn slots_reproduce_the_library() {
    let lib = block_library();
    let ib = indexed_block();
    assert_eq!(ib.corners.len(), (BLOCK_VARIANTS * BLOCK_SLOTS) as usize);
    let max_slot = *ib.indices[0].iter().max().unwrap() as u32;
    assert_eq!(max_slot + 1, BLOCK_SLOTS);
    for v in 0..BLOCK_VARIANTS as usize {
        for t in 0..BLOCK_TRIS as usize {
            let tri = &lib[v * BLOCK_TRIS as usize + t];
            let ids = &ib.indices[0][t * 3..t * 3 + 3];
            let mut corners: Vec<[f32; 6]> = ids
                .iter()
                .map(|&s| {
                    let c = ib.corners[v * BLOCK_SLOTS as usize + s as usize];
                    [c[0][0], c[0][1], c[0][2], c[1][0], c[1][1], c[1][2]]
                })
                .collect();
            let mut want: Vec<[f32; 6]> = (0..3)
                .map(|j| [tri.k[j][0], tri.k[j][1], tri.k[j][2], tri.d[j][0], tri.d[j][1], tri.d[j][2]])
                .collect();
            // Same corner set (the winding may be swapped).
            corners.sort_by(|a, b| a.partial_cmp(b).unwrap());
            want.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(corners, want, "variant {v} triangle {t}");
        }
    }
    // Mirrored bricks reverse the block triangles only.
    let (e, o) = (&ib.indices[0], &ib.indices[1]);
    for t in 0..BLOCK_TRIS as usize {
        let mortar = lib[t].dir[3] > 1.5;
        let same = e[t * 3..t * 3 + 3] == o[t * 3..t * 3 + 3];
        assert_eq!(same, mortar, "triangle {t}");
    }
}

/// On the heavy perf scene, few bricks need the per-triangle path.
#[test]
#[ignore = "builds scenes/perf_heavy.json (slow)"]
fn few_irregular_bricks() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scenes/perf_heavy.json");
    let doc: gouache_world::SceneDoc =
        serde_json::from_str(&std::fs::read_to_string(path).expect("scene")).expect("parse");
    let built = gouache_buildings::scene_build::build(&doc);
    let irregular = built.walls.iter().filter(|i| i.v[6][1].to_bits() & FLAG_IRREGULAR != 0).count();
    eprintln!("{irregular} of {} bricks irregular", built.walls.len());
    assert!(irregular * 50 < built.walls.len());
}
