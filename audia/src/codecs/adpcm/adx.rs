//! ADPCM of CRI ADX: every block has a step, and every sample is a difference to what a filter makes of the two samples before.

use core::f64::consts::{SQRT_2, TAU};

use super::{Fault, TOO_SHORT};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    bytes::ByteReader,
    error::Result,
    media::{AdpcmKind, Endian},
};

const WRONG_STEP: Fault = "a block of ADX has a step that is too long";
const WRONG_FILTER: Fault = "a block of ADX uses a filter that does not exist";
/// Bits behind the point of the factors.
const PRECISION: u32 = 12;
/// The filters of the encoding that chooses one for each block.
const FILTERS: [[i32; 2]; 4] = [[0, 0], [0x0f00, 0], [0x1cc0, -0x0d00], [0x1880, -0x0dc0]];
const STEP_BITS: u32 = 13;

/// The last two samples of a channel, the newest first.
pub(super) type State = [i32; 2];

#[derive(Debug, Clone, Copy)]
pub(super) enum Filter {
    /// One for the whole file, which follows from its header.
    Same([i32; 2]),
    /// The upper 3 bits of the step tell it.
    PerBlock,
}

impl Filter {
    /// Reads the start of the file, which is the configuration of the codec.
    pub(super) fn parse(header: &[u8]) -> Result<Self> {
        let mut reader = ByteReader::new(header, 0, Endian::Big, "the header of ADX");
        reader.bytes(4)?;
        let [encoding, ..] = reader.array::<4>()?;
        let sample_rate = reader.u32()?.max(1);
        let _samples = reader.u32()?;
        let cutoff = reader.u16()?;
        Ok(if encoding == AdpcmKind::ADX_WITH_FILTERS {
            Self::PerBlock
        } else {
            Self::Same(high_pass(cutoff, sample_rate))
        })
    }
}

fn high_pass(cutoff: u16, sample_rate: u32) -> [i32; 2] {
    let a = SQRT_2 - (TAU * f64::from(cutoff) / f64::from(sample_rate)).cos();
    let b = SQRT_2 - 1.0;
    let c = (a - ((a + b) * (a - b)).max(0.0).sqrt()) / b;
    let fixed = |value: f64| (value * f64::from(1 << PRECISION)).round() as i32;
    [fixed(c * 2.0), -fixed(c * c)]
}

/// The channels follow each other. Nothing changes when one of them is damaged.
pub(super) fn decode(
    data: &[u8],
    filter: Filter,
    states: &mut [State],
    outputs: &mut [&mut [i32]],
) -> Result<(), Fault> {
    let (blocks, _) = data.as_chunks::<{ AdpcmKind::ADX_BLOCK_BYTES as usize }>();
    let blocks = blocks.get(..outputs.len()).ok_or(TOO_SHORT)?;
    let read = |&[high, low, ..]: &[u8; AdpcmKind::ADX_BLOCK_BYTES as usize]| {
        let step = u16::from_be_bytes([high, low]);
        match filter {
            // Loud clicks need more than the 13 bits that are left when the step tells the filter.
            Filter::Same(factors) if step < 1 << 15 => Ok((i32::from(step), factors)),
            Filter::Same(_) => Err(WRONG_STEP),
            Filter::PerBlock => FILTERS
                .get(usize::from(step >> STEP_BITS))
                .map(|&factors| (i32::from(step & ((1 << STEP_BITS) - 1)), factors))
                .ok_or(WRONG_FILTER),
        }
    };
    if let Some(fault) = blocks.iter().find_map(|block| read(block).err()) {
        return Err(fault);
    }
    for ((block, state), out) in blocks.iter().zip(states).zip(outputs) {
        let (step, [first, second]) = read(block)?;
        let [_, _, nibbles @ ..] = block;
        for (&byte, out) in nibbles.iter().zip(out.as_chunks_mut().0) {
            *out = [byte.cast_signed() >> 4, (byte << 4).cast_signed() >> 4].map(|difference| {
                let prediction = (state[0] * first + state[1] * second) >> PRECISION;
                let sample = i32::from(difference) * step + prediction;
                let sample = sample.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                *state = [sample, state[0]];
                sample
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_one(filter: Filter, step: u16, state: State) -> Result<Vec<i32>, Fault> {
        let mut block = [0; AdpcmKind::ADX_BLOCK_BYTES as usize];
        block[..2].copy_from_slice(&step.to_be_bytes());
        block[2] = 0x1f;
        let mut out = [0; 32];
        decode(&block, filter, &mut [state], &mut [&mut out])?;
        Ok(out[..3].to_vec())
    }

    #[test]
    fn every_block_may_choose_its_filter() {
        let decode = |step| decode_one(Filter::PerBlock, step, [1600, 800]);
        assert_eq!(decode(100), Ok(vec![100, -100, 0]));
        assert_eq!(decode(1 << STEP_BITS | 0x64), Ok(vec![1600, 1400, 1312]));
        assert_eq!(decode(2 << STEP_BITS | 0x64), Ok(vec![2325, 2777, 3100]));
        assert_eq!(decode(4 << STEP_BITS), Err(WRONG_FILTER));
    }

    #[test]
    fn the_filter_of_a_file_follows_from_its_header() {
        let mut header = b"\x80\0\0\x20\x03\x12\x04\x01\0\0\xac\x44\0\0\0\x20\x01\xf4".to_vec();
        let Filter::Same([first, second]) = Filter::parse(&header).unwrap() else {
            panic!("the encoding 3 has one filter");
        };
        assert_eq!((first, second), (7334, -3283));
        assert_eq!(
            decode_one(Filter::Same([first, second]), 0x8001, [0; 2]),
            Err(WRONG_STEP)
        );
        header[4] = AdpcmKind::ADX_WITH_FILTERS;
        assert!(matches!(Filter::parse(&header).unwrap(), Filter::PerBlock));
        assert!(Filter::parse(&header[..17]).unwrap_err().is_damage());
    }
}
