//! ADPCM without blocks, whose nibbles follow each other from the start of the sound to its end: those of Yamaha, Creative and Dialogic.
//!
//! All of them add odd eighths of a step to the sample before, and the lower three bits of the nibble tell how the step changes.

use super::ima;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scheme {
    Yamaha,
    Creative,
    Dialogic,
}

/// The steps of Yamaha and Creative grow and shrink by parts of 256.
const FACTORS: [i32; 8] = [230, 230, 230, 230, 307, 409, 512, 614];
const YAMAHA_STEPS: (i32, i32) = (127, 24_576);
const CREATIVE_STEPS: (i32, i32) = (511, 32_767);
/// How much of the sample before is left with Creative, in parts of 256, so that errors fade away.
const CREATIVE_REST: i32 = 254;
/// Dialogic uses a part of the steps of IMA for samples of 12 bits.
const DIALOGIC_STEPS: usize = 49;
const DIALOGIC_FIRST_STEP: usize = 8;
const DIALOGIC_SPARE_BITS: u32 = 4;

#[derive(Debug, Clone, Copy)]
pub(super) struct State {
    sample: i32,
    /// With Dialogic the place in the table.
    step: i32,
}

impl Scheme {
    pub(super) const fn start(self) -> State {
        State {
            sample: 0,
            step: match self {
                Self::Yamaha => YAMAHA_STEPS.0,
                Self::Creative => CREATIVE_STEPS.0,
                Self::Dialogic => 0,
            },
        }
    }

    const fn begins_with_low_nibble(self) -> bool {
        matches!(self, Self::Yamaha)
    }

    fn next(self, state: &mut State, nibble: u8) -> i32 {
        let size = usize::from(nibble & 7);
        let change = |step: i32| {
            let change = ((2 * i32::from(nibble & 7) + 1) * step) >> 3;
            if nibble & 8 == 0 { change } else { -change }
        };
        let factor = FACTORS.get(size).copied().unwrap_or_default();
        let (low, high) = (i32::from(i16::MIN), i32::from(i16::MAX));
        match self {
            Self::Yamaha => {
                state.sample = (state.sample + change(state.step)).clamp(low, high);
                state.step = ((state.step * factor) >> 8).clamp(YAMAHA_STEPS.0, YAMAHA_STEPS.1);
                state.sample
            }
            Self::Creative => {
                let rest = (state.sample * CREATIVE_REST) >> 8;
                state.sample = (rest + change(state.step)).clamp(low, high);
                state.step = ((state.step * factor) >> 8).clamp(CREATIVE_STEPS.0, CREATIVE_STEPS.1);
                state.sample
            }
            Self::Dialogic => {
                let step = ima::STEPS.get(DIALOGIC_FIRST_STEP + state.step as usize);
                let (low, high) = (low >> DIALOGIC_SPARE_BITS, high >> DIALOGIC_SPARE_BITS);
                state.sample = (state.sample + change(step.copied().unwrap_or_default())).clamp(low, high);
                let index = state.step + i32::from(ima::INDEX_MOVES.get(size).copied().unwrap_or_default());
                state.step = index.clamp(0, DIALOGIC_STEPS as i32 - 1);
                state.sample << DIALOGIC_SPARE_BITS
            }
        }
    }
}

/// The nibbles of all channels alternate.
pub(super) fn decode(data: &[u8], scheme: Scheme, states: &mut [State], outputs: &mut [&mut [i32]]) {
    let is_low_first = scheme.begins_with_low_nibble();
    let mut nibbles = data.iter().flat_map(|&byte| {
        let (low, high) = (byte & 15, byte >> 4);
        if is_low_first { [low, high] } else { [high, low] }
    });
    let len = outputs.first().map_or(0, |out| out.len());
    for index in 0..len {
        for (state, out) in states.iter_mut().zip(outputs.iter_mut()) {
            if let (Some(nibble), Some(out)) = (nibbles.next(), out.get_mut(index)) {
                *out = scheme.next(state, nibble);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(scheme: Scheme, data: &[u8]) -> Vec<i32> {
        let mut out = vec![0; 2 * data.len()];
        decode(data, scheme, &mut [scheme.start()], &mut [&mut out]);
        out
    }

    #[test]
    fn nibbles_move_the_sample() {
        assert_eq!(sound(Scheme::Yamaha, &[0x90, 0x07]), [15, -32, 206, 244]);
        assert_eq!(sound(Scheme::Creative, &[0x09, 0x70]), [63, -129, 830, 976]);
        assert_eq!(sound(Scheme::Dialogic, &[0x09, 0x70]), [32, -64, 416, 480]);
    }

    #[test]
    fn channels_alternate() {
        for scheme in [Scheme::Yamaha, Scheme::Creative, Scheme::Dialogic] {
            let (mut left, mut right) = ([0; 2], [0; 2]);
            let mut states = [scheme.start(); 2];
            decode(&[0x33, 0x33], scheme, &mut states, &mut [&mut left, &mut right]);
            assert_eq!(left, right);
            assert_eq!(left, sound(scheme, &[0x33])[..]);
        }
    }

    #[test]
    fn the_loudest_nibbles_stay_in_range() {
        for scheme in [Scheme::Yamaha, Scheme::Creative, Scheme::Dialogic] {
            let up = sound(scheme, &[0x77; 100]);
            let down = sound(scheme, &[0xff; 100]);
            assert!(up.iter().all(|&sample| sample <= 32_767) && up[199] > 32_000);
            assert!(down.iter().all(|&sample| sample >= -32_768) && down[199] < -32_000);
        }
    }
}
