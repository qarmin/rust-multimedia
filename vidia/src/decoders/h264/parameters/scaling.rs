//! Scaling lists of the parameter sets, clause 7.4.2.1.1.1 and table 7-2.

use crate::decoders::h264::{
    bits::Fields,
    fault::{Fault, Result},
    tables::small::{DEFAULT_4X4, DEFAULT_8X8, ZIGZAG_4X4, ZIGZAG_8X8},
};

const FLAT: u8 = 16;
const LISTS_OF_4X4: usize = 6;

/// Weights of the coefficients, row by row. The first index is that of the list in table 7-2, for 8x8 blocks less six.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScalingLists {
    pub(crate) small: [[u8; 16]; LISTS_OF_4X4],
    pub(crate) large: [[u8; 64]; 6],
}

impl ScalingLists {
    pub(crate) const FLAT: Self = Self {
        small: [[FLAT; 16]; LISTS_OF_4X4],
        large: [[FLAT; 64]; 6],
    };

    fn defaults() -> Self {
        let small = |kind: usize| in_place(&DEFAULT_4X4[kind], &ZIGZAG_4X4);
        let large = |kind: usize| in_place(&DEFAULT_8X8[kind], &ZIGZAG_8X8);
        let (intra, inter) = (small(0), small(1));
        let (large_intra, large_inter) = (large(0), large(1));
        Self {
            small: [intra, intra, intra, inter, inter, inter],
            large: [
                large_intra,
                large_inter,
                large_intra,
                large_inter,
                large_intra,
                large_inter,
            ],
        }
    }

    /// Reads the first `large` lists of 8x8 blocks after those of 4x4 blocks. `sequence` are the lists of the sequence
    /// for rule set B, which counts when that one has lists of its own.
    pub(crate) fn read(fields: &mut Fields<'_>, large: usize, sequence: Option<&Self>) -> Result<Self> {
        let defaults = Self::defaults();
        let fallback = sequence.unwrap_or(&defaults);
        let mut lists = defaults.clone();
        for index in 0..LISTS_OF_4X4 {
            let before = match index {
                0 | 3 => fallback.small[index],
                _ => lists.small[index - 1],
            };
            lists.small[index] = read_list(fields, before, defaults.small[index], &ZIGZAG_4X4)?;
        }
        for index in 0..lists.large.len() {
            let before = match index {
                0 | 1 => fallback.large[index],
                _ => lists.large[index - 2],
            };
            lists.large[index] = if index < large {
                read_list(fields, before, defaults.large[index], &ZIGZAG_8X8)?
            } else {
                before
            };
        }
        Ok(lists)
    }
}

fn in_place<const N: usize>(list: &[u8; N], scan: &[u8; N]) -> [u8; N] {
    let mut weights = [0; N];
    for (&weight, &place) in list.iter().zip(scan) {
        weights[usize::from(place)] = weight;
    }
    weights
}

fn read_list<const N: usize>(
    fields: &mut Fields<'_>,
    absent: [u8; N],
    default: [u8; N],
    scan: &[u8; N],
) -> Result<[u8; N]> {
    const START: u8 = 8;
    const LARGEST_STEP: i32 = 128;
    if !fields.flag()? {
        return Ok(absent);
    }
    let mut list = [0; N];
    let (mut last, mut next) = (START, START);
    for (index, weight) in list.iter_mut().enumerate() {
        if next != 0 {
            let step = fields.signed()?;
            if !(-LARGEST_STEP..LARGEST_STEP).contains(&step) {
                return Err(Fault::Invalid("H.264 scaling list"));
            }
            next = last.wrapping_add(step as u8);
            if index == 0 && next == 0 {
                return Ok(default);
            }
        }
        if next != 0 {
            last = next;
        }
        *weight = last;
    }
    Ok(in_place(&list, scan))
}
