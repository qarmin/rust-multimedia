//! The codec of Microsoft: a sample is predicted from the last two, and a nibble times a changing factor corrects it.

use alloc::vec::Vec;

use super::{Fault, TOO_SHORT};

pub(super) const MAX_CHANNELS: u16 = 2;
/// Pairs that every file may use; its header can tell others.
const USUAL_COEFFICIENTS: [[i32; 2]; 7] = [
    [256, 0],
    [512, -256],
    [0, 0],
    [192, 64],
    [240, 0],
    [460, -208],
    [392, -232],
];
/// New factors for each nibble, in 1/256 of the old one.
const FACTORS: [i32; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230,
];
const SHIFT: u32 = 8;
const MIN_FACTOR: i32 = 16;
/// No factor grows beyond this in a healthy file.
const MAX_FACTOR: i32 = i32::MAX / 768;

/// Reads the pairs of coefficients behind the format of a WAV file: the samples of a block, the number of pairs, then the pairs.
pub(super) fn coefficients(config: &[u8]) -> Vec<[i32; 2]> {
    const BLOCK_SAMPLES_BYTES: usize = 2;
    let (words, _) = config.get(BLOCK_SAMPLES_BYTES..).unwrap_or_default().as_chunks::<2>();
    let words: Vec<_> = words.iter().map(|&word| i16::from_le_bytes(word)).collect();
    let told = words.split_first().and_then(|(&count, words)| {
        let pairs = words.as_chunks::<2>().0.get(..usize::from(count.cast_unsigned()))?;
        Some(pairs.iter().map(|pair| pair.map(i32::from)).collect::<Vec<_>>())
    });
    told.filter(|pairs| !pairs.is_empty())
        .unwrap_or_else(|| USUAL_COEFFICIENTS.to_vec())
}

/// The factor behind a nibble.
pub(super) fn next_factor(factor: i32, nibble: u8) -> i32 {
    let change = FACTORS.get(usize::from(nibble)).copied().unwrap_or_default();
    ((change * factor) >> SHIFT).clamp(MIN_FACTOR, MAX_FACTOR)
}

#[derive(Debug, Clone, Copy)]
struct State {
    coefficients: [i32; 2],
    factor: i32,
    last: i32,
    before: i32,
}

impl State {
    fn next(&mut self, nibble: u8) -> i32 {
        let correction = i32::from((nibble << 4).cast_signed() >> 4);
        let [first, second] = self.coefficients;
        let predicted = (self.last * first).wrapping_add(self.before * second) / (1 << SHIFT);
        let sample = predicted.saturating_add(correction * self.factor);
        self.before = self.last;
        self.last = sample.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        self.factor = next_factor(self.factor, nibble);
        self.last
    }
}

/// The fields of the header come for both channels each, then the nibbles alternate.
pub(super) fn decode(data: &[u8], coefficients: &[[i32; 2]], outputs: &mut [&mut [i32]]) -> Result<(), Fault> {
    let channels = outputs.len();
    let (pairs, data) = data.split_at_checked(channels).ok_or(TOO_SHORT)?;
    let (words, _) = data.as_chunks::<2>();
    let word = |field: usize, channel| {
        let word = words.get(field * channels + channel).copied().ok_or(TOO_SHORT)?;
        Ok(i32::from(i16::from_le_bytes(word)))
    };
    const WORDS: usize = 3;
    let nibbles = data.get(WORDS * 2 * channels..).ok_or(TOO_SHORT)?;
    for (channel, (out, &pair)) in outputs.iter_mut().zip(pairs).enumerate() {
        let mut state = State {
            coefficients: coefficients
                .get(usize::from(pair))
                .copied()
                .ok_or("a block of ADPCM names coefficients that do not exist")?,
            factor: word(0, channel)?,
            last: word(1, channel)?,
            before: word(2, channel)?,
        };
        let (start, rest) = out.split_first_chunk_mut().ok_or(TOO_SHORT)?;
        *start = [state.before, state.last];
        if channels == 1 {
            for (out, byte) in rest.chunks_mut(2).zip(nibbles) {
                for (out, nibble) in out.iter_mut().zip([byte >> 4, byte & 15]) {
                    *out = state.next(nibble);
                }
            }
        } else {
            let shift = if channel == 0 { 4 } else { 0 };
            for (out, byte) in rest.iter_mut().zip(nibbles) {
                *out = state.next(byte >> shift & 15);
            }
        }
    }
    Ok(())
}
