//! Prediction of the coefficients of intra blocks from those of their neighbours (annex I).

use crate::decoders::{
    common::blocks::{
        Block,
        bits::BitReader,
        scan::{ALTERNATE_VERTICAL, ZIGZAG},
    },
    mpeg4::{
        block::{BLOCKS, LUMA_BLOCKS},
        tables::ALTERNATE_HORIZONTAL,
    },
};

/// DC coefficient that stands for a neighbour that is not there.
const MIDDLE_DC: i32 = 1024;
const LARGEST_COEFFICIENT: i32 = 2047;

/// What the intra blocks of a macroblock are predicted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prediction {
    /// The mean of the DC coefficients above and on the left.
    Dc,
    /// The first row of the block above.
    Above,
    /// The first column of the block on the left.
    Left,
}

impl Prediction {
    pub(super) fn read(bits: &mut BitReader<'_>) -> Self {
        if !bits.flag() {
            Self::Dc
        } else if bits.flag() {
            Self::Left
        } else {
            Self::Above
        }
    }

    pub(super) const fn scan(self) -> &'static [u8; 64] {
        match self {
            Self::Dc => &ZIGZAG,
            Self::Above => &ALTERNATE_HORIZONTAL,
            Self::Left => &ALTERNATE_VERTICAL,
        }
    }
}

/// Coefficients of a block that others are predicted from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Edge {
    dc: i16,
    row: [i16; 7],
    column: [i16; 7],
}

/// Those of the blocks of a macroblock.
pub(super) type Edges = [Edge; BLOCKS];

/// The blocks on the left and above, `None` where they are not intra or belong to another slice or group.
pub(super) fn neighbours(block: usize, own: &Edges, left: Option<&Edges>, above: Option<&Edges>) -> [Option<Edge>; 2] {
    let of = |edges: Option<&Edges>, block: usize| edges.map(|edges| edges[block]);
    match block {
        0 => [of(left, 1), of(above, 2)],
        1 => [Some(own[0]), of(above, 3)],
        2 => [of(left, 3), Some(own[0])],
        3 => [Some(own[2]), Some(own[1])],
        LUMA_BLOCKS.. => [of(left, block), of(above, block)],
    }
}

/// Makes coefficients of the levels in `block` and tells what the next blocks need of them.
pub(super) fn reconstruct(
    block: &mut Block,
    quantizer: i32,
    prediction: Prediction,
    [left, above]: [Option<Edge>; 2],
) -> Edge {
    for value in block.iter_mut() {
        *value *= 2 * quantizer;
    }
    let dc = match (prediction, left, above) {
        (Prediction::Dc, Some(left), Some(above)) => i32::midpoint(left.dc.into(), above.dc.into()),
        (Prediction::Dc, Some(one), None) | (Prediction::Dc, None, Some(one)) => one.dc.into(),
        (Prediction::Above, _, Some(above)) => above.dc.into(),
        (Prediction::Left, Some(left), _) => left.dc.into(),
        _ => MIDDLE_DC,
    };
    let (predicted, step) = match prediction {
        Prediction::Dc => (None, 1),
        Prediction::Above => (above.map(|edge| edge.row), 1),
        Prediction::Left => (left.map(|edge| edge.column), 8),
    };
    for (index, value) in (1..).zip(predicted.unwrap_or_default()) {
        block[index * step] += i32::from(value);
    }
    // an odd coefficient keeps different transforms from rounding differently
    let dc = ((block[0] + dc) | 1).clamp(0, LARGEST_COEFFICIENT);
    for value in block.iter_mut() {
        *value = (*value).clamp(-LARGEST_COEFFICIENT - 1, LARGEST_COEFFICIENT);
    }
    block[0] = dc;
    Edge {
        dc: dc as i16,
        row: std::array::from_fn(|index| block[index + 1] as i16),
        column: std::array::from_fn(|index| block[(index + 1) * 8] as i16),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Edge = Edge {
        dc: 801,
        row: [5; 7],
        column: [7; 7],
    };
    const ABOVE: Edge = Edge {
        dc: 900,
        row: [-3; 7],
        column: [9; 7],
    };

    fn first_values(prediction: Prediction, neighbours: [Option<Edge>; 2]) -> [i32; 3] {
        let mut block = [0; 64];
        block[1] = 2;
        block[8] = -1;
        let edge = reconstruct(&mut block, 4, prediction, neighbours);
        assert_eq!(
            [edge.dc, edge.row[0], edge.column[0]].map(i32::from),
            [block[0], block[1], block[8]]
        );
        [block[0], block[1], block[8]]
    }

    #[test]
    fn neighbours_give_their_coefficients() {
        let both = [Some(LEFT), Some(ABOVE)];
        assert_eq!(first_values(Prediction::Dc, both), [851, 16, -8]);
        assert_eq!(first_values(Prediction::Above, both), [901, 13, -8]);
        assert_eq!(first_values(Prediction::Left, both), [801, 16, -1]);
    }

    #[test]
    fn missing_neighbours_count_as_grey() {
        assert_eq!(first_values(Prediction::Dc, [None, Some(ABOVE)]), [901, 16, -8]);
        assert_eq!(first_values(Prediction::Above, [Some(LEFT), None]), [1025, 16, -8]);
        assert_eq!(first_values(Prediction::Left, [None, Some(ABOVE)]), [1025, 16, -8]);
    }
}
