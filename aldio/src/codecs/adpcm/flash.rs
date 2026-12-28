//! The ADPCM of Flash: IMA with codes of 2 to 5 bits. A packet tells their size once, then every 4096 samples begin anew with a sample and a step for each channel.

use alloc::vec;

use super::{Fault, ima};
use crate::{bits::BitReader, media::AdpcmKind};

const SAMPLE_BITS: u32 = 16;
const INDEX_BITS: u32 = 6;
const LAST_INDEX: i32 = ima::STEPS.len() as i32 - 1;

/// How the index moves, for a code without its sign.
pub(super) fn moves(code_bits: u8) -> &'static [i8] {
    match code_bits {
        2 => &[-1, 2],
        3 => &[-1, -1, 2, 4],
        4 => &ima::INDEX_MOVES,
        _ => &[-1, -1, -1, -1, -1, -1, -1, -1, 1, 2, 4, 6, 8, 10, 13, 16],
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct State {
    pub(super) sample: i32,
    pub(super) index: i32,
}

impl State {
    fn read(bits: &mut BitReader<'_>) -> Self {
        Self {
            sample: bits.signed_bits(SAMPLE_BITS) as i32,
            index: bits.bits(INDEX_BITS) as i32,
        }
    }

    pub(super) fn step(&mut self, code: usize, size_bits: u32, moves: &[i8]) {
        let step = ima::STEPS.get(self.index as usize).copied().unwrap_or_default();
        let size = code & ((1 << size_bits) - 1);
        // Every part is rounded for itself.
        let parts = (0..size_bits).filter(|bit| size >> bit & 1 == 1);
        let change = (step >> size_bits) + parts.map(|bit| step >> (size_bits - 1 - bit)).sum::<i32>();
        let change = if code >> size_bits == 0 { change } else { -change };
        self.sample = (self.sample + change).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        let next = self.index + i32::from(moves.get(size).copied().unwrap_or_default());
        self.index = next.clamp(0, LAST_INDEX);
    }
}

/// The outputs are as long as [`AdpcmKind::flash_samples`] tells.
pub(super) fn decode(data: &[u8], outputs: &mut [&mut [i32]]) -> Result<(), Fault> {
    let first = data.first().ok_or(super::TOO_SHORT)?;
    let code_bits = AdpcmKind::flash_code_bits(*first);
    let (size_bits, moves) = (u32::from(code_bits) - 1, moves(code_bits));
    let mut bits = BitReader::new(data);
    bits.bits(AdpcmKind::FLASH_HEADER_BITS as u32);
    let mut states = vec![State::default(); outputs.len()];
    let len = outputs.first().map_or(0, |out| out.len());
    for index in 0..len {
        let is_start = (index as u64).is_multiple_of(AdpcmKind::FLASH_BLOCK_SAMPLES);
        for (state, out) in states.iter_mut().zip(outputs.iter_mut()) {
            if is_start {
                *state = State::read(&mut bits);
            } else {
                state.step(bits.bits(code_bits.into()) as usize, size_bits, moves);
            }
            if let Some(out) = out.get_mut(index) {
                *out = state.sample;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_of_every_size() {
        // The size, 100 as the first sample, 10 as the index, then three codes.
        for (code_bits, codes, expected) in [
            (2_u8, 0b00_01_11_u32, [100, 109, 134, 103]),
            (3, 0b000_011_111, [100, 104, 133, 90]),
            (4, 0b0000_0111_1111, [100, 102, 133, 65]),
            (5, 0b00000_01111_11111, [100, 101, 133, -22]),
        ] {
            let count = 3 * u32::from(code_bits);
            let word = u64::from(code_bits - 2) << 62 | 100 << 46 | 10 << 40 | u64::from(codes) << (40 - count);
            let bytes = word.to_be_bytes();
            let data = &bytes[..(24 + count as usize).div_ceil(8)];
            let mut out = [0; 4];
            decode(data, &mut [&mut out]).unwrap();
            assert_eq!(out, expected, "{code_bits}");
            assert!(AdpcmKind::flash_samples(code_bits, data.len() as u64, 1) >= 4);
        }
    }
}
