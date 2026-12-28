//! Contexts of the elements of a block from the blocks above and to the left, VP9 bitstream specification, section 9.3.2.
//!
//! All of them treat both neighbours alike. A neighbour is `None` outside of the picture or the tile.

use super::{
    block::{
        BlockInfo,
        Reference::{Alternate, Golden, Last},
        TransformSize,
    },
    probabilities::CompoundReferences,
};

pub(super) type Neighbours<'a> = [Option<&'a BlockInfo>; 2];

const NO_INTERPOLATION: usize = 3;

pub(super) fn skip(neighbours: Neighbours<'_>) -> usize {
    neighbours.iter().flatten().filter(|block| block.skip).count()
}

pub(super) fn transform(neighbours: Neighbours<'_>, largest: TransformSize) -> usize {
    let size = |block: &BlockInfo| if block.skip { largest } else { block.transform } as usize;
    let sum = match neighbours {
        [None, None] => 2 * largest as usize,
        [Some(block), None] | [None, Some(block)] => 2 * size(block),
        [Some(above), Some(left)] => size(above) + size(left),
    };
    usize::from(sum > largest as usize)
}

pub(super) fn is_inter(neighbours: Neighbours<'_>) -> usize {
    match neighbours {
        [None, None] => 0,
        [Some(block), None] | [None, Some(block)] => 2 * usize::from(!block.is_inter()),
        [Some(above), Some(left)] => match (above.is_inter(), left.is_inter()) {
            (true, true) => 0,
            (false, false) => 3,
            _ => 1,
        },
    }
}

pub(super) fn interpolation(neighbours: Neighbours<'_>) -> usize {
    let [above, left] = neighbours.map(|block| {
        block
            .filter(|block| block.is_inter())
            .map_or(NO_INTERPOLATION, |block| block.interpolation as usize)
    });
    if left == above || above == NO_INTERPOLATION {
        left
    } else if left == NO_INTERPOLATION {
        above
    } else {
        NO_INTERPOLATION
    }
}

pub(super) fn is_compound(neighbours: Neighbours<'_>, compound: CompoundReferences) -> usize {
    let is_fixed = |block: &BlockInfo| block.references[0] == compound.fixed;
    match neighbours {
        [None, None] => 1,
        [Some(block), None] | [None, Some(block)] if block.is_compound() => 3,
        [Some(block), None] | [None, Some(block)] => usize::from(is_fixed(block)),
        [Some(above), Some(left)] => match (above.is_compound(), left.is_compound()) {
            (false, false) => usize::from(is_fixed(above) != is_fixed(left)),
            (false, true) => 2 + usize::from(is_fixed(above) || !above.is_inter()),
            (true, false) => 2 + usize::from(is_fixed(left) || !left.is_inter()),
            (true, true) => 4,
        },
    }
}

pub(super) fn compound_reference(
    neighbours: Neighbours<'_>,
    compound: CompoundReferences,
    sign_bias: [bool; 4],
) -> usize {
    let variable_place = usize::from(!sign_bias[compound.fixed as usize]);
    let [first, second] = compound.variable;
    let variable = |block: &BlockInfo| block.references[if block.is_compound() { variable_place } else { 0 }];
    match neighbours {
        [None, None] => 2,
        [Some(block), None] | [None, Some(block)] => {
            let is_other = usize::from(variable(block) != second);
            match (block.is_inter(), block.is_compound()) {
                (false, _) => 2,
                (true, false) => 3 * is_other,
                (true, true) => 4 * is_other,
            }
        }
        [Some(above), Some(left)] => match (above.is_inter(), left.is_inter()) {
            (false, false) => 2,
            (true, false) => 1 + 2 * usize::from(variable(above) != second),
            (false, true) => 1 + 2 * usize::from(variable(left) != second),
            (true, true) => {
                let (a, b) = (variable(above), variable(left));
                let mixed = |single, compound| match (compound == second, single == second) {
                    (true, false) => 1,
                    (false, true) => 2,
                    _ => 4,
                };
                match (above.is_compound(), left.is_compound()) {
                    _ if a == b && a == second => 0,
                    (false, false) if [a, b] == [compound.fixed, first] || [b, a] == [compound.fixed, first] => 4,
                    (false, false) if a == b => 3,
                    (false, false) => 1,
                    (false, true) => mixed(a, b),
                    (true, false) => mixed(b, a),
                    (true, true) if a == b => 4,
                    (true, true) => 2,
                }
            }
        },
    }
}

/// Whether the reference of a block with one reference is another one than the last frame.
pub(super) fn is_not_last(neighbours: Neighbours<'_>) -> usize {
    let is_last = |block: &BlockInfo| usize::from(block.references[0] == Last);
    let uses_last = |block: &BlockInfo| usize::from(block.uses(Last));
    let alone = |block: &BlockInfo| {
        if block.is_compound() {
            1 + uses_last(block)
        } else {
            4 * is_last(block)
        }
    };
    match neighbours.map(|block| block.filter(|block| block.is_inter())) {
        [None, None] => 2,
        [Some(block), None] | [None, Some(block)] => alone(block),
        [Some(above), Some(left)] => {
            let mixed = |single, compound| 3 * is_last(single) + uses_last(compound);
            match (above.is_compound(), left.is_compound()) {
                (false, false) => 2 * is_last(above) + 2 * is_last(left),
                (true, true) => 1 + (uses_last(above) | uses_last(left)),
                (false, true) => mixed(above, left),
                (true, false) => mixed(left, above),
            }
        }
    }
}

/// Whether the reference of a block with one reference is the alternate and not the golden one.
pub(super) fn is_alternate(neighbours: Neighbours<'_>) -> usize {
    let is_golden = |block: &BlockInfo| usize::from(block.references[0] == Golden);
    let is_last = |block: &BlockInfo| block.references[0] == Last;
    let uses_golden = |block: &BlockInfo| usize::from(block.uses(Golden));
    let beside_intra = |block: &BlockInfo| {
        if block.is_compound() {
            1 + 2 * uses_golden(block)
        } else if is_last(block) {
            3
        } else {
            4 * is_golden(block)
        }
    };
    match neighbours {
        [None, None] => 2,
        [Some(block), None] | [None, Some(block)] => match (block.is_inter(), block.is_compound()) {
            (false, _) => 2,
            (true, false) if is_last(block) => 2,
            (true, false) => 4 * is_golden(block),
            (true, true) => 3 * uses_golden(block),
        },
        [Some(above), Some(left)] => {
            let mixed = |single: &BlockInfo, compound| match single.references[0] {
                Golden => 3 + uses_golden(compound),
                Alternate => uses_golden(compound),
                _ => 1 + 2 * uses_golden(compound),
            };
            match (above.is_inter(), left.is_inter()) {
                (false, false) => 2,
                (true, false) => beside_intra(above),
                (false, true) => beside_intra(left),
                (true, true) => match (above.is_compound(), left.is_compound()) {
                    (false, false) => match (is_last(above), is_last(left)) {
                        (true, true) => 3,
                        (true, false) => 4 * is_golden(left),
                        (false, true) => 4 * is_golden(above),
                        (false, false) => 2 * is_golden(above) + 2 * is_golden(left),
                    },
                    (true, true) if above.references == left.references => 3 * uses_golden(above),
                    (true, true) => 2,
                    (false, true) => mixed(above, left),
                    (true, false) => mixed(left, above),
                },
            }
        }
    }
}
