use super::*;
use crate::decoders::hevc::picture_set::Tiles;

#[test]
fn scaling_factors_go_back_to_their_lists() {
    let facts = scaling_facts(&ScalingFactors::standard());
    assert_eq!(facts.sizes_4x4, [[16; 16]; 6]);
    assert_eq!((facts.sizes_8x8[0][0], facts.sizes_8x8[0][63]), (16, 115));
    assert_eq!(facts.sizes_8x8[5][63], 91);
    for matrix in &facts.sizes_16x16 {
        assert_eq!(matrix.dc, 16);
    }
    assert_eq!(facts.sizes_16x16[2].factors, facts.sizes_8x8[0]);
    assert_eq!(facts.sizes_32x32[1].factors, facts.sizes_8x8[3]);
}

#[test]
fn tiles_are_told_in_tree_blocks() {
    let layout = |tiles: Option<&Tiles>| Layout::new(7, 5, tiles).unwrap();
    let sizes = |layout: &Layout| {
        [&layout.column_bounds, &layout.row_bounds].map(|bounds| {
            bounds
                .windows(2)
                .map(|bounds| bounds[1] - bounds[0])
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(sizes(&layout(None)), [vec![7], vec![5]]);
    let even = Tiles {
        columns: 2,
        rows: 2,
        explicit: None,
        filters_across: true,
    };
    // 3 and 4, 2 and 3 by formulas 6-3 and 6-4
    assert_eq!(sizes(&layout(Some(&even))), [vec![3, 4], vec![2, 3]]);
}
