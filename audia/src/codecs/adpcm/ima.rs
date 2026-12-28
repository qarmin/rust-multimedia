//! The codec that the Interactive Multimedia Association recommended: every nibble moves the sample by a step whose size follows from the nibbles before.

use super::{Fault, TOO_SHORT};
use crate::media::AdpcmKind;

#[rustfmt::skip]
pub(super) const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157,
    173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707,
    1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635,
    13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
/// How the index moves, for the lower three bits of a nibble.
pub(super) const INDEX_MOVES: [i8; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
const MAX_INDEX: u8 = STEPS.len() as u8 - 1;
/// Samples in a byte.
const BYTE_SAMPLES: usize = 2;
pub(super) const WRONG_INDEX: Fault = "a block of ADPCM has a wrong size of the step";

const NIBBLES: usize = 16;

/// What a nibble does.
#[derive(Debug, Clone, Copy, Default)]
struct Move {
    change: i32,
    next_index: u8,
}

/// For every index and nibble.
#[expect(clippy::indexing_slicing, reason = "runs only while compiling")]
static MOVES: [[Move; NIBBLES]; STEPS.len()] = {
    let mut moves = [[Move {
        change: 0,
        next_index: 0,
    }; NIBBLES]; STEPS.len()];
    let mut index = 0;
    while index < STEPS.len() {
        let mut nibble = 0;
        while nibble < NIBBLES {
            moves[index][nibble] = Move::new(index as u8, nibble);
            nibble += 1;
        }
        index += 1;
    }
    moves
};

impl Move {
    #[expect(clippy::indexing_slicing, reason = "runs only while compiling")]
    const fn new(index: u8, nibble: usize) -> Self {
        let step = STEPS[index as usize];
        let mut change = step >> 3;
        let mut bit = 0;
        while bit < 3 {
            if nibble >> bit & 1 == 1 {
                change += step >> (2 - bit);
            }
            bit += 1;
        }
        let next = index.saturating_add_signed(INDEX_MOVES[nibble & 7]);
        Self {
            change: if nibble & 8 == 0 { change } else { -change },
            next_index: if next > MAX_INDEX { MAX_INDEX } else { next },
        }
    }
}

/// The index behind a nibble.
#[cfg(all(feature = "repair", feature = "wav"))]
pub(super) fn next_index(index: i32, nibble: u8) -> i32 {
    let change = INDEX_MOVES.get(usize::from(nibble & 7)).copied().unwrap_or_default();
    (index + i32::from(change)).clamp(0, MAX_INDEX.into())
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct State {
    sample: i32,
    index: u8,
}

impl State {
    fn new(sample: i16, index: u8) -> Result<Self, Fault> {
        let sample = i32::from(sample);
        (index <= MAX_INDEX)
            .then_some(Self { sample, index })
            .ok_or(WRONG_INDEX)
    }

    fn next(&mut self, nibble: u8) -> i32 {
        let moves = MOVES.get(usize::from(self.index));
        let Move { change, next_index } = moves
            .map(|moves| moves.get(usize::from(nibble)).copied().unwrap_or_default())
            .unwrap_or_default();
        self.sample = (self.sample + change).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        self.index = next_index;
        self.sample
    }

    /// The lower nibble of every byte comes first.
    fn decode(&mut self, bytes: &[u8], out: &mut [i32]) {
        for (&byte, out) in bytes.iter().zip(out.as_chunks_mut::<BYTE_SAMPLES>().0) {
            *out = [self.next(byte & 15), self.next(byte >> 4)];
        }
    }
}

/// A block begins with a sample of every channel, then 4 bytes of each channel alternate.
pub(super) fn decode_wav(data: &[u8], outputs: &mut [&mut [i32]]) -> Result<(), Fault> {
    const GROUP_BYTES: usize = 4;
    let (groups, _) = data.as_chunks::<GROUP_BYTES>();
    let (headers, groups) = groups.split_at_checked(outputs.len()).ok_or(TOO_SHORT)?;
    let channels = outputs.len();
    for (channel, (out, &[low, high, index, _])) in outputs.iter_mut().zip(headers).enumerate() {
        let mut state = State::new(i16::from_le_bytes([low, high]), index)?;
        let (first, rest) = out.split_first_mut().ok_or(TOO_SHORT)?;
        *first = state.sample;
        let groups = groups.iter().skip(channel).step_by(channels);
        for (group, out) in groups.zip(rest.as_chunks_mut::<{ GROUP_BYTES * BYTE_SAMPLES }>().0) {
            state.decode(group, out);
        }
    }
    Ok(())
}

/// The channels follow each other, each with a header that holds only the higher bits of its last sample.
pub(super) fn decode_quicktime(data: &[u8], states: &mut [State], outputs: &mut [&mut [i32]]) -> Result<(), Fault> {
    const INDEX_BITS: u16 = 0x7f;
    /// What the lower bits can hide.
    const MAX_DIFFERENCE: i32 = 0x7f;
    let (blocks, _) = data.as_chunks::<{ AdpcmKind::QUICKTIME_BLOCK_BYTES as usize }>();
    for ((block, state), out) in blocks.iter().zip(states).zip(outputs) {
        let [high, low, nibbles @ ..] = block;
        let header = u16::from_be_bytes([*high, *low]);
        let told = State::new((header & !INDEX_BITS).cast_signed(), (header & INDEX_BITS) as u8)?;
        if told.index != state.index || (told.sample - state.sample).abs() > MAX_DIFFERENCE {
            *state = told;
        }
        state.decode(nibbles, out);
    }
    Ok(())
}
