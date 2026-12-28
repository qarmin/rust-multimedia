//! From the excitation to sound: RFC 6716, section 4.2.7.9. The RFC leaves the rounding open, here it is that of libopus 1.5.2 (`silk/decode_core.c` and `LPC_analysis_filter.c`).

#![expect(
    clippy::indexing_slicing,
    reason = "the history is longer than the largest lag and filter, and no frame is longer than the largest"
)]

use super::{
    MAX_FRAME, SUBFRAMES, Speed,
    fixed::{inverse, quotient, rounded, times, to_sample},
    frame::{Context, Frame, Memory},
    lsf::{Book, Frequencies, MAX_ORDER},
};

/// Holds a lag of 18 ms at 16 kHz, the longest filter and two samples more.
const HISTORY: usize = 320;
const _: () = assert!(HISTORY >= 288 + MAX_ORDER + 2);
/// A gain of 1.
const ONE: i32 = 1 << 16;

/// Everything that a channel keeps from frame to frame.
#[derive(Debug, Clone)]
pub(super) struct Channel {
    pub(super) memory: Memory,
    /// `None` after a reset.
    frequencies: Option<Frequencies>,
    /// The history and a frame.
    sound: [i16; HISTORY + MAX_FRAME],
    /// The last samples in units of the last gain, with 14 bits behind the point.
    unscaled: [i32; MAX_ORDER],
    gain: i32,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            memory: Memory::default(),
            frequencies: None,
            sound: [0; HISTORY + MAX_FRAME],
            unscaled: [0; MAX_ORDER],
            gain: ONE,
        }
    }
}

/// What the filter does not predict of the sample behind `past`, whose last ones are the nearest.
fn unpredicted(past: &[i16], filter: &[i32], sample: i16) -> i32 {
    let predicted = past.iter().rev().zip(filter).fold(0_i32, |sum, (&sample, &factor)| {
        sum.wrapping_add(i32::from(sample) * factor)
    });
    to_sample(rounded((i32::from(sample) << 12).wrapping_sub(predicted), 12)).into()
}

impl Channel {
    /// Makes the sound of a frame and returns it.
    pub(super) fn run(&mut self, frame: &Frame, context: Context) -> &[i16] {
        const WHOLE_BLEND: i32 = 4;
        let (speed, subframes) = (context.speed, context.subframes);
        let size = speed.subframe();
        let samples = size * subframes;
        let book = Book::new(speed == Speed::Wide);
        let filter = book.filter(&frame.frequencies);
        let blended = self.frequencies.filter(|_| frame.blend < WHOLE_BLEND).map(|old| {
            let mut mixed = old;
            for (to, new) in mixed.iter_mut().zip(&frame.frequencies) {
                *to += (frame.blend * (new - *to)) >> 2;
            }
            book.filter(&mixed)
        });
        self.frequencies = Some(frame.frequencies);

        // The excitation with all predictions of the pitch, in units of the gain and with 15 bits behind the point.
        let mut rest = [0_i32; HISTORY + MAX_FRAME];
        for index in 0..subframes {
            let filter = match &blended {
                Some(blended) if index < SUBFRAMES / 2 => &blended[..book.order],
                _ => &filter[..book.order],
            };
            let start = HISTORY + index * size;
            let end = start + size;
            let gain = frame.gains[index];
            let change = if gain == self.gain {
                ONE
            } else {
                quotient(self.gain, gain)
            };
            self.gain = gain;
            if change != ONE {
                self.unscaled
                    .iter_mut()
                    .for_each(|value| *value = times(change, *value));
            }
            for (to, &value) in rest[start..end].iter_mut().zip(&frame.excitation[index * size..]) {
                *to = value << 7;
            }
            if let Some(pitch) = &frame.pitch {
                let lag = pitch.lags[index];
                let past = start - lag - 2..start;
                if index == 0 || index == SUBFRAMES / 2 && blended.is_some() {
                    let mut inverse = inverse(gain);
                    if index == 0 {
                        inverse = times(inverse, pitch.scale.into()) << 2;
                    }
                    for place in past {
                        let before = &self.sound[place - filter.len()..place];
                        rest[place] = times(inverse, unpredicted(before, filter, self.sound[place]));
                    }
                } else if change != ONE {
                    rest[past].iter_mut().for_each(|value| *value = times(change, *value));
                }
                let taps = pitch.filters[index].map(|tap| i32::from(tap) << 7);
                for place in start..end {
                    let around = rest[place - lag - 2..=place - lag + 2].iter().rev();
                    let predicted = around
                        .zip(&taps)
                        .fold(2_i32, |sum, (&value, &tap)| sum.wrapping_add(times(value, tap)));
                    // One bit behind the point gets lost in the reference decoder as well.
                    let excitation = rest[place] >> 1;
                    rest[place] = excitation.wrapping_add(predicted.wrapping_shl(1)).wrapping_shl(1);
                }
            }
            let mut unscaled = [0_i32; MAX_ORDER + MAX_FRAME / SUBFRAMES];
            unscaled[..MAX_ORDER].copy_from_slice(&self.unscaled);
            for offset in 0..size {
                let past = unscaled[MAX_ORDER + offset - filter.len()..MAX_ORDER + offset]
                    .iter()
                    .rev();
                let half = filter.len() as i32 / 2;
                let predicted = past
                    .zip(filter)
                    .fold(half, |sum, (&value, &factor)| sum.wrapping_add(times(value, factor)));
                let value = (rest[start + offset] >> 1).saturating_add(predicted.saturating_mul(16));
                unscaled[MAX_ORDER + offset] = value;
                self.sound[start + offset] = to_sample(rounded(times(value, gain >> 6), 8));
            }
            self.unscaled.copy_from_slice(&unscaled[size..size + MAX_ORDER]);
        }
        self.sound.copy_within(samples..samples + HISTORY, 0);
        &self.sound[HISTORY - samples..HISTORY]
    }
}
