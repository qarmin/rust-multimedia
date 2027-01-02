//! SILK, the part of Opus for speech, which predicts the sound: RFC 6716, section 4.2.

mod excitation;
pub(super) mod fixed;
mod frame;
mod lsf;
mod synthesis;
mod tables;

use alloc::vec::Vec;

use self::{
    fixed::{rounded, times, to_sample},
    frame::{Context, Frame, Memory},
    synthesis::Channel,
};
use super::range::RangeDecoder;

const SUBFRAMES: usize = 4;
/// Samples of 20 ms at 16 kHz.
const MAX_FRAME: usize = 320;
/// Frames of 20 ms in a packet frame of 60 ms.
const MAX_FRAMES: usize = 3;
const SUBFRAME_MILLISECONDS: usize = 5;

/// Sample rate inside of the codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Speed {
    /// 8 kHz
    Narrow,
    /// 12 kHz
    Medium,
    /// 16 kHz
    Wide,
}

impl Speed {
    pub(super) const fn per_millisecond(self) -> usize {
        match self {
            Self::Narrow => 8,
            Self::Medium => 12,
            Self::Wide => 16,
        }
    }

    const fn subframe(self) -> usize {
        self.per_millisecond() * SUBFRAME_MILLISECONDS
    }
}

/// Which frames of a channel hold speech, and which ones have a copy of an earlier one.
#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    active: [bool; MAX_FRAMES],
    has_copies: bool,
    copies: [bool; MAX_FRAMES],
}

/// How the side channel is predicted from the middle one, with 13 bits behind the point.
#[derive(Debug, Clone, Copy, Default)]
struct Weights([i32; 2]);

#[derive(Debug, Default)]
struct Stereo {
    weights: Weights,
    /// The last two samples of the middle channel.
    middle: [i16; 2],
    /// The last sample of the side channel.
    side: i16,
}

#[derive(Debug, Default)]
pub(super) struct Silk {
    channels: [Channel; 2],
    stereo: Stereo,
    speed: Option<Speed>,
    was_stereo: bool,
    /// Frames are only read and give no sound.
    pub(super) is_unheard: bool,
}

impl Silk {
    /// Decodes the frames of `milliseconds` and adds their sound to `out`. A mono frame gives both channels the same.
    pub(super) fn decode(
        &mut self,
        range: &mut RangeDecoder<'_>,
        speed: Speed,
        milliseconds: usize,
        is_stereo: bool,
        out: &mut [Vec<i16>; 2],
    ) {
        self.prepare(speed, is_stereo);
        let frames = milliseconds.div_ceil(20);
        let subframes = if milliseconds == 10 { SUBFRAMES / 2 } else { SUBFRAMES };
        let mut flags = [Flags::default(); 2];
        let count = if is_stereo { 2 } else { 1 };
        read_flags(range, frames, flags.get_mut(..count).unwrap_or_default());
        let base = Context {
            speed,
            subframes,
            is_active: true,
            is_relative: false,
            has_scale: true,
        };
        skip_copies(range, base, frames, is_stereo, &flags);

        let mut was_there = [false; 2];
        for index in 0..frames {
            let [middle_active, side_active] = flags.map(|flags| flags.active.get(index) == Some(&true));
            let (weights, has_side) = if is_stereo {
                let weights = Weights::read(range);
                (weights, side_active || range.symbol(tables::MID_ONLY[0]) == 0)
            } else {
                (Weights::default(), false)
            };
            let mut sound = [None; 2];
            for (channel, ((state, was_there), sound)) in
                self.channels.iter_mut().zip(&mut was_there).zip(&mut sound).enumerate()
            {
                let is_side = channel == 1;
                if is_side && !has_side {
                    if is_stereo {
                        *state = Channel::default();
                    }
                    *was_there = false;
                    continue;
                }
                let context = Context {
                    is_active: if is_side { side_active } else { middle_active },
                    is_relative: *was_there,
                    has_scale: index == 0,
                    ..base
                };
                let frame = Frame::read(range, context, &mut state.memory);
                *was_there = true;
                if !self.is_unheard {
                    *sound = Some(state.run(&frame, context));
                }
            }
            if self.is_unheard {
                continue;
            }
            let [middle, side] = sound;
            self.stereo
                .separate(weights, middle.unwrap_or_default(), side, speed, out);
        }
    }

    /// Forgets what another sample rate or number of channels makes useless.
    fn prepare(&mut self, speed: Speed, is_stereo: bool) {
        if self.speed.replace(speed) != Some(speed) {
            self.channels = Default::default();
        }
        if is_stereo && !self.was_stereo {
            self.channels[1] = Channel::default();
            self.stereo.weights = Weights::default();
            self.stereo.side = 0;
        }
        self.was_stereo = is_stereo;
    }

    /// Decodes the copies of the frames that were lost in front of this one and adds their sound to `out`; false when there are none, and then nothing changes.
    pub(super) fn recover(
        &mut self,
        range: &mut RangeDecoder<'_>,
        speed: Speed,
        milliseconds: usize,
        is_stereo: bool,
        out: &mut [Vec<i16>; 2],
    ) -> bool {
        const NO_SOUND: [i16; MAX_FRAME] = [0; MAX_FRAME];
        let frames = milliseconds.div_ceil(20);
        let subframes = if milliseconds == 10 { SUBFRAMES / 2 } else { SUBFRAMES };
        let mut flags = [Flags::default(); 2];
        let count = if is_stereo { 2 } else { 1 };
        read_flags(range, frames, flags.get_mut(..count).unwrap_or_default());
        if !flags
            .iter()
            .any(|flags| flags.copies.iter().take(frames).any(|&copy| copy))
        {
            return false;
        }
        self.prepare(speed, is_stereo);
        let base = Context {
            speed,
            subframes,
            is_active: true,
            is_relative: false,
            has_scale: true,
        };
        let mut were_there = [false; 2];
        for index in 0..frames {
            let has_copy = flags.map(|flags| flags.copies.get(index) == Some(&true));
            let mut weights = if is_stereo {
                self.stereo.weights
            } else {
                Weights::default()
            };
            let mut sound = [None; 2];
            for (channel, (((state, was_there), sound), is_there)) in self
                .channels
                .iter_mut()
                .zip(&mut were_there)
                .zip(&mut sound)
                .zip(has_copy)
                .enumerate()
            {
                if is_there {
                    if is_stereo && channel == 0 {
                        weights = Weights::read(range);
                        if !has_copy[1] {
                            range.symbol(tables::MID_ONLY[0]);
                        }
                    }
                    let context = Context {
                        is_relative: *was_there,
                        has_scale: !*was_there,
                        ..base
                    };
                    let frame = Frame::read(range, context, &mut state.memory);
                    *sound = Some(state.run(&frame, context));
                }
                *was_there = is_there;
            }
            let [middle, side] = sound;
            let silence = NO_SOUND.get(..subframes * speed.subframe()).unwrap_or_default();
            self.stereo
                .separate(weights, middle.unwrap_or(silence), side, speed, out);
        }
        true
    }

    /// Makes silence where a frame was not sent.
    pub(super) fn conceal(&mut self, samples: usize, out: &mut [Vec<i16>; 2]) {
        *self = Self::default();
        for channel in out {
            channel.resize(channel.len() + samples, 0);
        }
    }
}

fn read_flags(range: &mut RangeDecoder<'_>, frames: usize, channels: &mut [Flags]) {
    let [for_two, for_three] = tables::COPY_FLAGS;
    for flags in &mut *channels {
        for active in flags.active.iter_mut().take(frames) {
            *active = range.even_bit();
        }
        flags.has_copies = range.even_bit();
    }
    for flags in channels.iter_mut().filter(|flags| flags.has_copies) {
        let bits = match frames {
            1 => 1,
            2 => range.symbol(for_two),
            _ => range.symbol(for_three),
        };
        for (index, copy) in flags.copies.iter_mut().enumerate() {
            *copy = bits >> index & 1 == 1;
        }
    }
}

/// Reads over the copies of earlier frames, which only help when a packet is lost.
fn skip_copies(range: &mut RangeDecoder<'_>, base: Context, frames: usize, is_stereo: bool, flags: &[Flags; 2]) {
    let mut memories = [Memory::default(); 2];
    let mut were_there = [false; 2];
    for index in 0..frames {
        let has_copy = flags.map(|flags| flags.copies.get(index) == Some(&true));
        for (channel, ((memory, was_there), is_there)) in
            memories.iter_mut().zip(&mut were_there).zip(has_copy).enumerate()
        {
            if is_there {
                if is_stereo && channel == 0 {
                    Weights::read(range);
                    if !has_copy[1] {
                        range.symbol(tables::MID_ONLY[0]);
                    }
                }
                let context = Context {
                    is_relative: *was_there,
                    has_scale: !*was_there,
                    ..base
                };
                Frame::read(range, context, memory);
            }
            *was_there = is_there;
        }
    }
}

impl Weights {
    #[expect(clippy::indexing_slicing, reason = "the indexes end before the last weight")]
    fn read(range: &mut RangeDecoder<'_>) -> Self {
        const TENTH: i32 = 6554;
        let [first, second, third] = tables::STEREO_WEIGHTS;
        let both = range.symbol(first);
        let mut weight = |high: usize| {
            let index = range.symbol(second) + 3 * high;
            let part = range.symbol(third) as i32;
            let (low, high) = (tables::WEIGHTS[index], tables::WEIGHTS[index + 1]);
            low + (((high - low) * TENTH) >> 16) * (2 * part + 1)
        };
        let (left, right) = (weight(both / 5), weight(both % 5));
        Self([left - right, right])
    }
}

impl Stereo {
    /// Turns the middle and the side channel into left and right, one sample later.
    fn separate(
        &mut self,
        weights: Weights,
        middle: &[i16],
        side: Option<&[i16]>,
        speed: Speed,
        out: &mut [Vec<i16>; 2],
    ) {
        const BLEND_MILLISECONDS: usize = 8;
        let Weights(old) = core::mem::replace(&mut self.weights, weights);
        let Weights(new) = weights;
        let steps = BLEND_MILLISECONDS * speed.per_millisecond();
        let step = |old: i32, new: i32| rounded((new - old) * (65536 / steps as i32), 16);
        let steps_of = [step(old[0], new[0]), step(old[1], new[1])];
        let mut current = old;
        let [left, right] = out;
        if (old, new, self.side, side) == ([0; 2], [0; 2], 0, None)
            && let Some((&last, rest)) = middle.split_last()
        {
            // Both channels are the middle one.
            for channel in [left, right] {
                channel.push(self.middle[1]);
                channel.extend_from_slice(rest);
            }
            self.middle = [rest.last().copied().unwrap_or(self.middle[1]), last];
            return;
        }
        left.reserve(middle.len());
        right.reserve(middle.len());
        let sides = side.unwrap_or_default().iter().copied().chain(core::iter::repeat(0));
        for (index, (&next, next_side)) in middle.iter().zip(sides).enumerate() {
            current = if index < steps {
                [current[0] + steps_of[0], current[1] + steps_of[1]]
            } else {
                new
            };
            let [before, now] = self.middle.map(i32::from);
            let smooth = (before + 2 * now + i32::from(next)) << 9;
            let difference = (i32::from(self.side) << 8) + times(smooth, current[0]) + times(now << 11, current[1]);
            let difference = i32::from(to_sample(rounded(difference, 8)));
            left.push(to_sample(now + difference));
            right.push(to_sample(now - difference));
            self.middle = [self.middle[1], next];
            self.side = next_side;
        }
    }
}
