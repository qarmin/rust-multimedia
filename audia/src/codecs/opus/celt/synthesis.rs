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
use crate::{
    lanes::{LANES, Lanes},
    mdct::Dct4,
};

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

/// The sound one period earlier. No period is so short that it would reach into the same lanes.
#[inline(always)]
fn echo(sound: &[f32], at: usize, period: usize, [middle, near, far]: [Lanes; 3]) -> Lanes {
    let around = &sound[at - period - 2..][..LANES + 4];
    let from = |place: usize| Lanes([around[place], around[place + 1], around[place + 2], around[place + 3]]);
    middle * from(2) + near * (from(3) + from(1)) + far * (from(4) + from(0))
}

#[inline(always)]
fn add(sound: &mut [f32], echoes: Lanes) {
    for (sample, echo) in sound[..LANES].iter_mut().zip(echoes.0) {
        *sample += echo;
    }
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
            if blocks == 1 {
                room.copy_from_slice(lines);
            } else {
                for (to, from) in room.iter_mut().zip(lines[block..].iter().step_by(blocks)) {
                    *to = *from;
                }
            }
            transform.run(room);
            // Samples are the values backwards with the other sign.
            let out = &mut self.sound[HISTORY + block * len..][..len + BLOCK];
            let (shared, out) = out.split_at_mut(BLOCK);
            let (alone, next) = out.split_at_mut(len - BLOCK);
            let (rising, falling) = window.0.split_at(HALF);
            let (low, high) = (&room[..HALF], &room[len - HALF..]);

            let (first, second) = shared.split_at_mut(HALF);
            for ((to, window), value) in first.iter_mut().zip(rising).zip(high) {
                *to += window * value;
            }
            for ((to, window), value) in second.iter_mut().zip(falling).zip(high.iter().rev()) {
                *to -= window * value;
            }
            for (to, value) in alone.iter_mut().zip(room[HALF..len - HALF].iter().rev()) {
                *to = -value;
            }
            let (first, second) = next.split_at_mut(HALF);
            for ((to, window), value) in first.iter_mut().zip(falling.iter().rev()).zip(low.iter().rev()) {
                *to = -window * value;
            }
            for ((to, window), value) in second.iter_mut().zip(rising.iter().rev()).zip(low) {
                *to = -window * value;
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
        let (old_period, period) = (old.period(), new.period());
        let (old_factors, factors) = (old.factors(), new.factors());
        let mut changed = 0;
        if (old_period, old_factors) != (period, factors) {
            changed = BLOCK;
            for (index, parts) in window.0.as_chunks().0.iter().enumerate() {
                let at = start + index * LANES;
                let parts = Lanes(*parts) * Lanes(*parts);
                let others = Lanes([1.0; LANES]) - parts;
                let echoes = echo(sound, at, old_period, old_factors.map(|factor| others * factor))
                    + echo(sound, at, period, factors.map(|factor| parts * factor));
                add(&mut sound[at..], echoes);
            }
        }
        if new.gain != 0.0 {
            let factors = factors.map(|factor| Lanes([factor; LANES]));
            for at in (start + changed..start + len).step_by(LANES) {
                let echoes = echo(sound, at, period, factors);
                add(&mut sound[at..], echoes);
            }
        }
    }

    /// Hands out the samples of the frame and keeps what the next one needs. Every sample waits for the one before it, so the processor has time for several voices at once.
    #[inline(always)]
    pub(super) fn finish<const COUNT: usize>(voices: [&mut Self; COUNT], samples: usize, outs: [&mut Vec<f32>; COUNT]) {
        const FULL_SCALE: f32 = 32768.0;
        /// Keeps the filter away from numbers that are slow to compute.
        const TINY: f32 = 1e-30;
        let sounds = voices.each_ref().map(|voice| &voice.sound[HISTORY..HISTORY + samples]);
        let outs = outs.map(|out| {
            let start = out.len();
            out.resize(start + samples, 0.0);
            &mut out[start..]
        });
        let mut last = voices.each_ref().map(|voice| voice.last);
        for index in 0..samples {
            for voice in 0..COUNT {
                last[voice] = sounds[voice][index] + TINY + EMPHASIS * last[voice];
                outs[voice][index] = last[voice] / FULL_SCALE;
            }
        }
        for (voice, last) in voices.into_iter().zip(last) {
            voice.last = last;
            voice.sound.copy_within(samples.., 0);
            voice.sound.truncate(HISTORY + BLOCK);
        }
    }
}
