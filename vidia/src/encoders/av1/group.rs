//! How the pictures of a group are coded: their quantisers and the numbers of their references.

use crate::encoders::{
    av1::stream::{GOLDEN, LAST, LATER, Role},
    common::{Coding, Layer, USUAL_GROUP},
};

/// Added to the index of the quantiser of key pictures.
const ANCHOR_OFFSET: i32 = 24;
const INNER_OFFSETS: [i32; 2] = [44, 56];
/// The same in long groups, where more pictures depend on them.
const LONG_ANCHOR_OFFSET: i32 = 14;
const LONG_INNER_OFFSETS: [i32; 3] = [34, 48, 60];
const LEAF_OFFSET: i32 = 68;
const ROW_OFFSET: i32 = 40;
/// From this index on the offsets count whole. Below it a step of the index changes the quantiser by a large part of itself, and pictures with
/// the whole offset would stay coarse however fine the key pictures are.
const WHOLE_OFFSETS_FROM: i32 = 14;
/// Added to both indices of that share, so that some of the offsets is left at the finest quantiser.
const SHARE_BIAS: i32 = 4;

fn with_offset(quantizer: u8, offset: i32) -> u8 {
    let index = i32::from(quantizer);
    let share = index.min(WHOLE_OFFSETS_FROM) + SHARE_BIAS;
    let offset = offset * share / (WHOLE_OFFSETS_FROM + SHARE_BIAS);
    (index + offset).clamp(1, u8::MAX.into()) as u8
}

/// The way to code a key picture.
pub const fn key_role(order: u32, quantizer: u8) -> Role {
    Role {
        is_key: true,
        is_shown: true,
        order,
        quantizer,
        keep: None,
        references: Vec::new(),
        pairs: Vec::new(),
    }
}

/// The way to code a picture of the group behind the picture that is shown as number `start`.
pub fn role(coding: &Coding, start: u32, quantizer: u8) -> Role {
    let offset = match coding.layer {
        Layer::Row | Layer::RowEnd => ROW_OFFSET,
        Layer::Anchor if coding.length > USUAL_GROUP => LONG_ANCHOR_OFFSET,
        Layer::Inner(depth) if coding.length > USUAL_GROUP => LONG_INNER_OFFSETS[depth.min(2)],
        Layer::Anchor => ANCHOR_OFFSET,
        Layer::Inner(depth) => INNER_OFFSETS[depth.min(1)],
        Layer::Leaf => LEAF_OFFSET,
    };
    let mut references = vec![(LAST, coding.before)];
    references.extend(coding.after.map(|slot| (LATER, slot)));
    references.extend(
        coding
            .older
            .filter(|_| coding.layer != Layer::Leaf)
            .map(|slot| (GOLDEN, slot)),
    );
    let pair = match (coding.after, coding.older) {
        (Some(_), _) => Some([LAST, LATER]),
        (None, Some(_)) => Some([LAST, GOLDEN]),
        (None, None) => None,
    };
    Role {
        is_key: false,
        is_shown: coding.is_shown,
        order: start + coding.number as u32,
        quantizer: with_offset(quantizer, offset),
        keep: coding.keep,
        references,
        pairs: pair.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_shrink_only_near_the_finest_quantiser() {
        assert_eq!(with_offset(1, LEAF_OFFSET), 19);
        assert_eq!(with_offset(14, LEAF_OFFSET), 82);
        assert_eq!(with_offset(100, LEAF_OFFSET), 168);
        assert_eq!(with_offset(250, LEAF_OFFSET), 255);
        for offset in [ANCHOR_OFFSET, LEAF_OFFSET] {
            let all: Vec<u8> = (1..=u8::MAX).map(|index| with_offset(index, offset)).collect();
            assert!(all.is_sorted(), "a finer key picture never makes the others coarser");
        }
    }
}
