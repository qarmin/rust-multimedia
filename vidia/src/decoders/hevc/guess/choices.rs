//! What encoders for HEVC choose, the likely first.

use super::settings::{Blocks, HeaderFields, Prediction, StoredReferences, Tiles, USUAL_QP};
use crate::decoders::common::guessing::COMMON_SIZES;

pub(super) const WIDTH_STEP: u32 = 8;
const MIN_WIDTH: u32 = 64;
pub(super) const MAX_WIDTH: u32 = 8192;
pub(super) const MAX_HEIGHT: u32 = 8192;

/// An attempt with how unlikely it is, as steps away from what most encoders do.
pub(super) type Rated<T> = (u32, T);

/// Format of chroma and bits of a sample: 4:2:0 nearly everywhere, 4:2:2 in cameras for films, 4:4:4 of screens, and
/// grey. Only the largest offsets of samples are read differently in 8 bits, so a wrong depth looks right but for the
/// rounding, and the smaller one is right when all pictures decode with it. Depths above 10 are read like 10.
pub(super) const FORMATS: [Rated<(u32, u32)>; 7] = [
    (0, (1, 8)),
    (0, (1, 10)),
    (2, (2, 10)),
    (3, (2, 8)),
    (3, (3, 8)),
    (4, (3, 10)),
    (4, (0, 8)),
];
pub(super) const DEEPEST: u32 = 12;

pub(super) const USUAL_BLOCKS: Blocks = Blocks {
    tree: 5,
    smallest_coding: 3,
    largest_transform: 5,
    depth_intra: 0,
    hides_signs: true,
    qp_depth: None,
    skips_transforms: false,
};

/// How the arithmetic coding of a slice begins and how the slice is cut, where a wrong form makes everything unreadable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Forms {
    /// Those of nearly all encoders.
    Usual,
    /// All others that known encoders write.
    Rare,
}

impl Forms {
    /// Quantisers of the picture set and tiles.
    pub(super) fn all(self, depth: u32, has_parts: bool) -> Vec<Rated<(i32, Option<Tiles>)>> {
        const USUAL: (i32, Option<Tiles>) = (USUAL_QP, None);
        /// `VideoToolbox` writes the first one.
        const QPS_OF_10_BITS: [Rated<i32>; 4] = [(0, 14), (0, USUAL_QP), (1, 20), (1, 32)];
        const QPS_OF_8_BITS: [Rated<i32>; 3] = [(0, USUAL_QP), (0, 32), (0, 20)];
        /// Encoders of Qualcomm make tiles of 768 samples.
        const TILES: [Rated<Option<Tiles>>; 5] = [
            (0, None),
            (0, Some(Tiles::Wide(768))),
            (1, Some(Tiles::Even(2))),
            (1, Some(Tiles::Even(3))),
            (1, Some(Tiles::Even(4))),
        ];
        if self == Self::Usual {
            return vec![(0, USUAL)];
        }
        let qps: &[_] = if depth > 8 { &QPS_OF_10_BITS } else { &QPS_OF_8_BITS };
        let tiles = TILES.iter().filter(|(_, tiles)| has_parts || tiles.is_none());
        let pairs =
            tiles.flat_map(|&(of_tiles, tiles)| qps.iter().map(move |&(of_qp, qp)| (of_tiles + of_qp, (qp, tiles))));
        pairs.filter(|&(_, form)| form != USUAL).collect()
    }
}

/// Settings that encoders use.
pub(super) fn block_settings() -> Vec<Rated<Blocks>> {
    const TREES: [Rated<u32>; 3] = [(0, 6), (0, 5), (2, 4)];
    const SMALLEST_CODING: [Rated<u32>; 2] = [(0, 3), (1, 4)];
    const LARGEST_TRANSFORMS: [Rated<u32>; 2] = [(0, 5), (2, 4)];
    const QP_DEPTHS: [Rated<Option<u32>>; 5] = [(0, Some(1)), (0, None), (0, Some(0)), (1, Some(2)), (2, Some(3))];
    const DEPTHS_INTRA: [Rated<u32>; 4] = [(0, 0), (1, 1), (1, 2), (1, 3)];
    const FLAGS: [Rated<(bool, bool)>; 4] = [
        (0, (true, false)),
        (1, (false, false)),
        (2, (true, true)),
        (2, (false, true)),
    ];
    let mut found = Vec::new();
    for (of_tree, tree) in TREES {
        for (of_coding, smallest_coding) in SMALLEST_CODING {
            for (of_transform, largest_transform) in LARGEST_TRANSFORMS {
                for (of_qp, qp_depth) in QP_DEPTHS {
                    for (of_depth, depth_intra) in DEPTHS_INTRA {
                        for (of_flags, (hides_signs, skips_transforms)) in FLAGS {
                            let blocks = Blocks {
                                tree,
                                smallest_coding,
                                largest_transform,
                                depth_intra,
                                hides_signs,
                                qp_depth,
                                skips_transforms,
                            };
                            // small tree blocks have no room for larger transforms
                            let of_transform = if tree == largest_transform { 0 } else { of_transform };
                            if blocks.is_valid() {
                                found.push((of_tree + of_coding + of_transform + of_qp + of_depth + of_flags, blocks));
                            }
                        }
                    }
                }
            }
        }
    }
    found.sort_by_key(|&(rating, _)| rating);
    found
}

impl Blocks {
    fn is_valid(&self) -> bool {
        const SMALLEST_TRANSFORM: u32 = 2;
        self.largest_transform <= self.tree
            && self.smallest_coding < self.tree
            && self.depth_intra <= self.tree - SMALLEST_TRANSFORM
            && self
                .qp_depth
                .is_none_or(|depth| depth <= self.tree - self.smallest_coding)
    }
}

/// Common sizes in both directions, with the multiples that an encoder may round them up to.
pub(super) fn common_sizes() -> Vec<Rated<((u32, u32), u32)>> {
    const MOST_COMMON: usize = 3;
    const COMMON: usize = 24;
    const ALIGNMENTS: [Rated<u32>; 3] = [(0, 8), (0, 16), (2, 32)];
    let of_size = |(place, &(width, height)): (usize, &(u32, u32))| {
        let rating = u32::from(place >= MOST_COMMON) + u32::from(place >= COMMON);
        [(rating, (width, height)), (rating, (height, width))]
    };
    let of_alignment = |(rating, size): Rated<(u32, u32)>| {
        let coded = move |alignment: u32| (size.0.next_multiple_of(alignment), size.1.next_multiple_of(alignment));
        let is_new =
            move |&(_, alignment): &Rated<u32>| alignment == WIDTH_STEP || coded(alignment) != coded(alignment / 2);
        let alignments = ALIGNMENTS.into_iter().filter(is_new);
        alignments.map(move |(more, alignment)| (rating + more, (size, alignment)))
    };
    COMMON_SIZES
        .iter()
        .enumerate()
        .flat_map(of_size)
        .flat_map(of_alignment)
        .collect()
}

/// Height of a picture that is certainly too tall, which stands for one that is not known. Tables of the decoder grow
/// with it, so it is not the same for all widths.
pub(super) fn too_tall(width: u32) -> u32 {
    const TALLEST: u32 = 3;
    (width * TALLEST).next_multiple_of(WIDTH_STEP).min(MAX_HEIGHT)
}

/// All widths, with a height that is not known.
pub(super) fn any_sizes() -> impl Iterator<Item = Rated<((u32, u32), u32)>> {
    const USUAL_WIDTH: u32 = 4096;
    const UNCOMMON: u32 = 3;
    let of_width = |count: u32| {
        let width = count * WIDTH_STEP;
        let rating = UNCOMMON + u32::from(!count.is_multiple_of(2)) + u32::from(width > USUAL_WIDTH);
        (rating, ((width, too_tall(width)), WIDTH_STEP))
    };
    (MIN_WIDTH / WIDTH_STEP..=MAX_WIDTH / WIDTH_STEP).map(of_width)
}

pub(super) fn header_fields() -> Vec<HeaderFields> {
    let choices = 0..1_u32 << 5;
    let mut found: Vec<_> = choices
        .map(|choice| {
            let differs = |bit: u32| choice >> bit & 1 != 0;
            HeaderFields {
                has_offsets: !differs(0),
                has_parts: differs(1),
                filters_across: !differs(2),
                overrides_deblocking: differs(3),
                has_chroma_offsets: differs(4),
            }
        })
        .collect();
    found.dedup();
    found
}

/// What the headers of predicted pictures may look like.
pub(super) fn predictions() -> Vec<Prediction> {
    const ORDER_BITS: [u32; 13] = [8, 4, 16, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15];
    const ACTIVE: [[u32; 2]; 12] = [
        [1, 1],
        [3, 1],
        [2, 1],
        [4, 1],
        [2, 2],
        [3, 3],
        [4, 4],
        [3, 2],
        [4, 2],
        [4, 3],
        [5, 1],
        [1, 2],
    ];
    let mut found = Vec::new();
    for order_bits in ORDER_BITS {
        for references in [
            StoredReferences::None,
            StoredReferences::Previous,
            StoredReferences::PreviousOrNone,
            StoredReferences::UpToFour,
        ] {
            for active in ACTIVE {
                for choice in 0..1_u32 << 6 {
                    let differs = |bit: u32| choice >> bit & 1 != 0;
                    found.push(Prediction {
                        order_bits,
                        references,
                        active,
                        has_temporal_motion: !differs(0),
                        weights: [differs(1), differs(2)],
                        has_context_choice: differs(3),
                        modifies_lists: differs(4),
                        has_long_term: differs(5),
                        ..Prediction::USUAL
                    });
                }
            }
        }
    }
    found
}

/// Only these fields matter in the header of a picture without references.
pub(super) fn is_of_key_picture(prediction: &Prediction) -> bool {
    prediction.active == [1, 1]
        && !prediction.weights[0]
        && !prediction.weights[1]
        && !prediction.has_context_choice
        && !prediction.modifies_lists
}
