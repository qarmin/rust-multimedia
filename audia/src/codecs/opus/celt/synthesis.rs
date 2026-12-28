//! From the lines of the spectrum to sound: RFC 6716, sections 4.3.6 to 4.3.8.
#![expect(
    clippy::indexing_slicing,
    reason = "all places follow from the size of the frame and the longest period"
)]

use alloc::{vec, vec::Vec};
use core::f64::consts::FRAC_PI_2;

use super::{
    BLOCK,
    tables::{EMPHASIS, TONE_FACTORS},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::mdct::Dct4;

/// Half of what two blocks share.
const HALF: usize = BLOCK / 2;
/// The longest period of a tone and what the filter reads beside it.
const HISTORY: usize = 1026;
const SHORTEST_PERIOD: usize = 15;

/// What two blocks share, all of the shortest one.
#[derive(Debug)]
pub(super) struct Window([f32; BLOCK]);

impl Window {
    pub(super) fn new() -> Self {
        Self(core::array::from_fn(|index| {
            let sine = (FRAC_PI_2 * (index as f64 + 0.5) / BLOCK as f64).sin();
            (FRAC_PI_2 * sine * sine).sin() as f32
        }))
    }

    /// How much of the new sound there is in every sample while it replaces the old one.
    pub(super) fn blend(&self) -> impl Iterator<Item = f32> {
        self.0.iter().map(|value| value * value)
    }
}

/// A filter that makes tones clearer, with the sound one period earlier.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ToneFilter {
    pub(super) period: usize,
    pub(super) gain: f32,
    pub(super) kind: usize,
}

impl ToneFilter {
    fn factors(self) -> [f32; 3] {
        TONE_FACTORS[self.kind].map(|factor| factor * self.gain)
    }

    fn period(self) -> usize {
        self.period.max(SHORTEST_PERIOD)
    }
}

/// The sound of a channel between two frames.
#[derive(Debug, Clone)]
pub(super) struct Voice {
    /// Samples from before, those of the frame and the unfinished ones behind it.
    sound: Vec<f32>,
    /// The last sample that came out.
    last: f32,
}

impl Voice {
    pub(super) fn new() -> Self {
        Self {
            sound: vec![0.0; HISTORY + BLOCK],
            last: 0.0,
        }
    }

    /// Adds the next frame, whose `lines` hold those of all blocks in turn.
    pub(super) fn add(
        &mut self,
        lines: &[f32],
        blocks: usize,
        transform: &mut Dct4,
        room: &mut [f32],
        window: &Window,
    ) {
        let len = lines.len() / blocks;
        let room = &mut room[..len];
        self.sound.resize(HISTORY + lines.len() + BLOCK, 0.0);
        for block in 0..blocks {
            for (to, from) in room.iter_mut().zip(lines[block..].iter().step_by(blocks)) {
                *to = *from;
            }
            transform.run(room);
            // Samples are the values backwards with the other sign.
            let out = &mut self.sound[HISTORY + block * len..][..len + BLOCK];
            let (shared, out) = out.split_at_mut(BLOCK);
            let window = &window.0;
            for (index, value) in room.iter().rev().take(HALF).enumerate() {
                shared[HALF + index] -= window[HALF + index] * value;
                shared[HALF - 1 - index] += window[HALF - 1 - index] * value;
            }
            let alone = len - BLOCK;
            for (to, value) in out[..alone].iter_mut().zip(room[HALF..len - HALF].iter().rev()) {
                *to = -value;
            }
            for (index, value) in room.iter().take(HALF).enumerate() {
                out[alone + HALF - 1 - index] = -window[HALF + index] * value;
                out[alone + HALF + index] = -window[HALF - 1 - index] * value;
            }
        }
    }

    /// Adds a frame of silence, so that the last one can end.
    pub(super) fn add_silence(&mut self, samples: usize) {
        self.sound.resize(HISTORY + samples + BLOCK, 0.0);
    }

    /// Filters the samples from a place on. The filter changes within the first [`BLOCK`] of them.
    pub(super) fn filter(&mut self, start: usize, len: usize, old: ToneFilter, new: ToneFilter, window: &Window) {
        if len == 0 || old.gain == 0.0 && new.gain == 0.0 {
            return;
        }
        let start = HISTORY + start;
        let sound = &mut self.sound[..start + len];
        let echo = |sound: &[f32], at: usize, period: usize, [middle, near, far]: [f32; 3]| {
            let at = at - period;
            middle * sound[at] + near * (sound[at + 1] + sound[at - 1]) + far * (sound[at + 2] + sound[at - 2])
        };
        let (old_period, period) = (old.period(), new.period());
        let (old_factors, factors) = (old.factors(), new.factors());
        let mut changed = 0;
        if (old_period, old_factors) != (period, factors) {
            changed = BLOCK;
            for (index, part) in window.blend().enumerate() {
                let at = start + index;
                sound[at] += echo(sound, at, old_period, old_factors.map(|factor| (1.0 - part) * factor))
                    + echo(sound, at, period, factors.map(|factor| part * factor));
            }
        }
        if new.gain != 0.0 {
            for at in start + changed..start + len {
                sound[at] += echo(sound, at, period, factors);
            }
        }
    }

    /// Hands out the samples of the frame and keeps what the next one needs.
    pub(super) fn finish(&mut self, samples: usize, out: &mut Vec<f32>) {
        const FULL_SCALE: f32 = 32768.0;
        /// Keeps the filter away from numbers that are slow to compute.
        const TINY: f32 = 1e-30;
        out.extend(self.sound[HISTORY..HISTORY + samples].iter().map(|sample| {
            self.last = sample + TINY + EMPHASIS * self.last;
            self.last / FULL_SCALE
        }));
        self.sound.copy_within(samples.., 0);
        self.sound.truncate(HISTORY + BLOCK);
    }
}
