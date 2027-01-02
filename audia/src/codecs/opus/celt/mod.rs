//! CELT, the part of Opus for music, which codes the spectrum of short blocks: RFC 6716, section 4.3.

mod allocation;
mod band;
mod form;
mod levels;
mod lines;
mod pulses;
mod synthesis;
mod tables;

use alloc::{vec, vec::Vec};

use self::{
    allocation::{BIT, allocate, limits},
    band::next_random,
    form::{Copied, Filled, Forms, NOTHING_COPIED, Spread},
    levels::{Levels, read_coarse, read_fine, read_last},
    lines::normalize,
    synthesis::{ToneFilter, Voice, Window},
    tables::{EDGES, RESOLUTIONS, SPREADS, THREE, TRIMS, USUAL_LEVELS},
};
use super::{Fault, range::RangeDecoder};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::mdct::Dct4;

pub(super) const BANDS: usize = 21;
/// Samples of the shortest block, 2.5 ms.
pub(super) const BLOCK: usize = 120;
/// Samples of 20 ms.
const LONGEST: usize = BLOCK << MOST_DOUBLINGS;
const MOST_DOUBLINGS: usize = 3;
/// The level of a band without any sound.
const SILENT: f32 = -28.0;
const SILENT_LEVELS: Levels = [[SILENT; BANDS]; 2];

/// Size of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shape {
    /// The first band.
    pub(super) start: usize,
    /// Behind the last band.
    pub(super) end: usize,
    /// How often the shortest frame has to be doubled.
    pub(super) doublings: usize,
    pub(super) channels: usize,
}

impl Shape {
    pub(super) const fn samples(self) -> usize {
        BLOCK << self.doublings
    }

    #[expect(clippy::indexing_slicing, reason = "there is one more edge than bands")]
    const fn lines(self, band: usize) -> i32 {
        ((EDGES[band + 1] - EDGES[band]) << self.doublings) as i32
    }
}

pub(super) struct Celt {
    levels: Levels,
    /// Levels of the last frames, the newest first.
    earlier: [Levels; 2],
    seed: u32,
    /// The filters of the last two parts of the sound, the newest first.
    filters: [ToneFilter; 2],
    voices: [Voice; 2],
    /// Two channels came since the last reset. Before that only the first voice is computed, and the other one would be its copy.
    has_two: bool,
    window: Window,
    transforms: [Dct4; MOST_DOUBLINGS + 1],
    lines: [Vec<f32>; 2],
    room: Vec<f32>,
    copied: Copied,
    /// Frames are only read, and what they give to `out` is silent.
    pub(super) is_unheard: bool,
}

impl core::fmt::Debug for Celt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Celt")
            .field("levels", &self.levels)
            .finish_non_exhaustive()
    }
}

impl Default for Celt {
    fn default() -> Self {
        Self {
            levels: [[0.0; BANDS]; 2],
            earlier: [SILENT_LEVELS; 2],
            seed: 0,
            filters: [ToneFilter::default(); 2],
            voices: [Voice::new(), Voice::new()],
            has_two: false,
            window: Window::new(),
            transforms: core::array::from_fn(|doublings| Dct4::new(BLOCK << doublings)),
            lines: [vec![0.0; LONGEST], vec![0.0; LONGEST]],
            room: vec![0.0; LONGEST],
            copied: NOTHING_COPIED,
            is_unheard: false,
        }
    }
}

impl Celt {
    /// Forgets all earlier sound.
    pub(super) fn reset(&mut self) {
        self.levels = [[0.0; BANDS]; 2];
        self.earlier = [SILENT_LEVELS; 2];
        self.seed = 0;
        self.filters = [ToneFilter::default(); 2];
        self.voices = [Voice::new(), Voice::new()];
        self.has_two = false;
    }

    /// Runs `step` on every voice that is needed and adds the samples of the frame to both channels of `out`.
    fn hand_out(&mut self, samples: usize, out: &mut [Vec<f32>; 2], mut step: impl FnMut(&mut Voice, &Window)) {
        let [first_voice, second_voice] = &mut self.voices;
        let [first, second] = out;
        step(first_voice, &self.window);
        if self.has_two {
            step(second_voice, &self.window);
            Voice::finish([first_voice, second_voice], samples, [first, second]);
        } else {
            let start = first.len();
            Voice::finish([first_voice], samples, [first]);
            second.extend_from_slice(first.get(start..).unwrap_or_default());
        }
    }

    /// How much of the new sound there is in every sample of 2.5 ms while it replaces the old one.
    pub(super) fn blend(&self) -> impl Iterator<Item = f32> {
        self.window.blend()
    }

    /// Decodes a frame and adds its sound to `out`. A mono frame gives both channels the same.
    pub(super) fn decode(
        &mut self,
        range: &mut RangeDecoder<'_>,
        shape: Shape,
        out: &mut [Vec<f32>; 2],
    ) -> Result<(), Fault> {
        const SILENCE_RARITY: u32 = 15;
        const FLAG_RARITY: u32 = 3;
        const FILTER_BITS: u32 = 16;
        if shape.channels == 1 {
            let [first, second] = &mut self.levels;
            for (first, second) in first.iter_mut().zip(second) {
                *first = first.max(*second);
            }
        } else if !self.has_two {
            let [first, second] = &mut self.voices;
            second.clone_from(first);
            self.has_two = true;
        }
        let used = range.used_bits();
        let is_silent = used >= range.all_bits() || used == 1 && range.rare_bit(SILENCE_RARITY);
        if is_silent {
            for channel in self.levels.iter_mut().take(shape.channels) {
                channel.fill(SILENT);
            }
            self.voices
                .iter_mut()
                .for_each(|voice| voice.add_silence(shape.samples()));
            self.finish(range, shape, false, ToneFilter::default(), out);
            return Ok(());
        }

        let has_room = |range: &RangeDecoder<'_>, bits: u32| range.used_bits() + bits <= range.all_bits();
        let filter = if shape.start == 0 && has_room(range, FILTER_BITS) && range.even_bit() {
            read_filter(range)
        } else {
            ToneFilter::default()
        };
        let is_short = shape.doublings > 0 && has_room(range, FLAG_RARITY) && range.rare_bit(FLAG_RARITY);
        let is_alone = has_room(range, FLAG_RARITY) && range.rare_bit(FLAG_RARITY);
        read_coarse(range, shape, is_alone, &mut self.levels);
        let changes = read_changes(range, shape, is_short);
        let spread = if has_room(range, 4) {
            match range.symbol_of::<5>(&SPREADS) {
                0 => Spread::None,
                1 => Spread::Light,
                2 => Spread::Normal,
                _ => Spread::Aggressive,
            }
        } else {
            Spread::Normal
        };

        let all = range.all_bits() as i32 * BIT;
        let limits = limits(shape);
        let (boosts, trim) = read_boosts(range, shape, &limits);
        let mut total = all - range.used_eighths() as i32 - 1;
        let least = (shape.doublings as i32 + 2) * BIT;
        let has_noise_flag = is_short && shape.doublings >= 2 && total >= least;
        let noise_reserve = if has_noise_flag { BIT } else { 0 };
        total -= noise_reserve;
        let allocation = allocate(range, shape, &limits, &boosts, trim, total);
        read_fine(range, shape, &allocation.fine, &mut self.levels);
        let forms = Forms {
            shape,
            allocation: &allocation,
            changes: &changes,
            spread,
            is_short,
            total: all - noise_reserve,
        };
        let filled = forms.read(range, &mut self.seed, &mut self.lines, &mut self.copied);
        let needs_noise = has_noise_flag && range.plain(1) == 1;
        read_last(range, shape, &allocation, &mut self.levels);
        if !self.is_unheard {
            if needs_noise {
                self.fill_holes(shape, &allocation.form, &filled);
            }
            self.add_to_voices(shape, is_short);
        }
        self.finish(range, shape, is_short, filter, out);
        if range.used_bits() > range.all_bits() {
            return Err("a frame needs more bits than it has");
        }
        Ok(())
    }

    fn add_to_voices(&mut self, shape: Shape, is_short: bool) {
        self.scale(shape);
        let blocks = if is_short { 1 << shape.doublings } else { 1 };
        let [left, right] = &mut self.voices;
        let [left_lines, right_lines] = &self.lines;
        let right_lines = if shape.channels == 2 { right_lines } else { left_lines };
        let transform = self.transforms.get_mut(if is_short { 0 } else { shape.doublings });
        if let Some(transform) = transform {
            let voices = if self.has_two { 2 } else { 1 };
            for (voice, lines) in [(left, left_lines), (right, right_lines)].into_iter().take(voices) {
                let lines = lines.get(..shape.samples()).unwrap_or_default();
                voice.add(lines, blocks, transform, &mut self.room, &self.window);
            }
        }
    }

    /// Lets the last frame end, followed by silence.
    pub(super) fn fade_out(&mut self, samples: usize, out: &mut [Vec<f32>; 2]) {
        let [filter, _] = self.filters;
        self.hand_out(samples, out, |voice, window| {
            voice.add_silence(samples);
            voice.filter(0, samples.min(BLOCK), filter, ToneFilter::default(), window);
        });
        self.filters = [ToneFilter::default(); 2];
    }

    /// Puts noise into short blocks that have no sound although they had some before: section 4.3.5.
    #[expect(clippy::indexing_slicing, reason = "all indexes are bands or channels")]
    fn fill_holes(&mut self, shape: Shape, form: &[i32; BANDS], filled: &Filled) {
        let blocks = 1 << shape.doublings;
        for band in shape.start..shape.end {
            let lines = shape.lines(band);
            let width = lines >> shape.doublings;
            let depth = ((1 + form[band]) / width) >> shape.doublings;
            let most = 0.5 * (-0.125 * depth as f32).exp2();
            for channel in 0..shape.channels {
                let before = self.earlier.each_ref().map(|levels| {
                    let level = levels[channel][band];
                    if shape.channels == 1 {
                        level.max(levels[1][band])
                    } else {
                        level
                    }
                });
                let rise = (self.levels[channel][band] - before[0].min(before[1])).max(0.0);
                let mut size = 2.0 * (-rise).exp2();
                if shape.doublings == MOST_DOUBLINGS {
                    size *= core::f32::consts::SQRT_2;
                }
                let size = size.min(most) / (lines as f32).sqrt();
                let from = EDGES[band] << shape.doublings;
                let lines = &mut self.lines[channel][from..from + lines as usize];
                let mut is_changed = false;
                for block in (0..blocks).filter(|block| filled[band][channel] >> block & 1 == 0) {
                    for line in lines[block..].iter_mut().step_by(blocks) {
                        self.seed = next_random(self.seed);
                        *line = if self.seed & 0x8000 == 0 { -size } else { size };
                    }
                    is_changed = true;
                }
                if is_changed {
                    normalize(lines, 1.0);
                }
            }
        }
    }

    /// Gives every band its level.
    #[expect(clippy::indexing_slicing, reason = "all indexes are bands or channels")]
    fn scale(&mut self, shape: Shape) {
        const HIGHEST: f32 = 32.0;
        let edge = |band: usize| EDGES[band] << shape.doublings;
        for (lines, levels) in self.lines.iter_mut().zip(&self.levels).take(shape.channels) {
            lines[..edge(shape.start)].fill(0.0);
            for band in shape.start..shape.end {
                let level = levels[band] + f32::from(USUAL_LEVELS[band]) / 16.0;
                let gain = level.min(HIGHEST).exp2();
                lines[edge(band)..edge(band + 1)]
                    .iter_mut()
                    .for_each(|line| *line *= gain);
            }
            lines[edge(shape.end)..].fill(0.0);
        }
    }

    /// Filters and hands out the sound, and keeps what the next frame needs.
    fn finish(
        &mut self,
        range: &RangeDecoder<'_>,
        shape: Shape,
        is_short: bool,
        filter: ToneFilter,
        out: &mut [Vec<f32>; 2],
    ) {
        let samples = shape.samples();
        let [last, before_last] = self.filters;
        if self.is_unheard {
            for channel in out {
                channel.resize(channel.len() + samples, 0.0);
            }
        } else {
            self.hand_out(samples, out, |voice, window| {
                voice.filter(0, BLOCK, before_last, last, window);
                voice.filter(BLOCK, samples - BLOCK, last, filter, window);
            });
        }
        self.filters = [filter, if shape.doublings > 0 { filter } else { last }];

        if shape.channels == 1 {
            self.levels[1] = self.levels[0];
        }
        if is_short {
            let earlier = self.earlier[0].as_flattened_mut().iter_mut();
            for (earlier, level) in earlier.zip(self.levels.as_flattened()) {
                *earlier = earlier.min(*level);
            }
        } else {
            self.earlier = [self.levels, self.earlier[0]];
        }
        let is_outside = |band: usize| band < shape.start || band >= shape.end;
        for channel in 0..2 {
            for band in (0..BANDS).filter(|&band| is_outside(band)) {
                if let Some(level) = self.levels.get_mut(channel).and_then(|levels| levels.get_mut(band)) {
                    *level = 0.0;
                }
                for earlier in &mut self.earlier {
                    if let Some(level) = earlier.get_mut(channel).and_then(|levels| levels.get_mut(band)) {
                        *level = SILENT;
                    }
                }
            }
        }
        self.seed = range.state();
    }
}

fn read_filter(range: &mut RangeDecoder<'_>) -> ToneFilter {
    const OCTAVES: u32 = 6;
    const GAIN_STEP: f32 = 0.093_75;
    let octave = range.number(OCTAVES);
    let period = (16 << octave) + range.plain(4 + octave) - 1;
    let gain = GAIN_STEP * (range.plain(3) + 1) as f32;
    let kind = if range.used_bits() + 2 <= range.all_bits() {
        range.symbol_of::<2>(&THREE)
    } else {
        0
    };
    ToneFilter {
        period: period as usize,
        gain,
        kind,
    }
}

/// How the resolution in time changes in every band: section 4.3.1.
fn read_changes(range: &mut RangeDecoder<'_>, shape: Shape, is_short: bool) -> [i32; BANDS] {
    let mut rarity = if is_short { 2 } else { 4 };
    let has_choice = shape.doublings > 0 && range.used_bits() + rarity < range.all_bits();
    let all = range.all_bits() - u32::from(has_choice);
    let mut flags = [false; BANDS];
    let (mut flag, mut any) = (false, false);
    for to in flags.iter_mut().take(shape.end).skip(shape.start) {
        if range.used_bits() + rarity <= all {
            flag ^= range.rare_bit(rarity);
            any |= flag;
        }
        *to = flag;
        rarity = if is_short { 4 } else { 5 };
    }
    let sets = RESOLUTIONS
        .get(shape.doublings)
        .and_then(|sets| sets.get(usize::from(is_short)));
    let Some([first, second]) = sets else {
        return [0; BANDS];
    };
    let pick = |[without, with]: &[i32; 2], flag: bool| if flag { *with } else { *without };
    let is_second = has_choice && pick(first, any) != pick(second, any) && range.even_bit();
    let set = if is_second { second } else { first };
    flags.map(|flag| pick(set, flag))
}

/// Additional bits for single bands, and how the others lean to the low or the high ones.
#[expect(clippy::indexing_slicing, reason = "all indexes are bands")]
fn read_boosts(range: &mut RangeDecoder<'_>, shape: Shape, limits: &[i32; BANDS]) -> ([i32; BANDS], i32) {
    const USUAL_TRIM: i32 = 5;
    const TRIM_BITS: i32 = 6;
    let mut total = range.all_bits() as i32 * BIT;
    let mut boosts = [0; BANDS];
    let mut rarity = 6;
    for band in shape.start..shape.end {
        let lines = shape.lines(band) * shape.channels as i32;
        let step = (lines * BIT).min(lines.max(6 * BIT));
        let mut next_rarity = rarity;
        while range.used_eighths() as i32 + next_rarity * BIT < total && boosts[band] < limits[band] {
            if !range.rare_bit(next_rarity as u32) {
                break;
            }
            boosts[band] += step;
            total -= step;
            next_rarity = 1;
        }
        if boosts[band] > 0 {
            rarity = (rarity - 1).max(2);
        }
    }
    let trim = if range.used_eighths() as i32 + TRIM_BITS * BIT <= total {
        range.symbol_of::<7>(&TRIMS) as i32
    } else {
        USUAL_TRIM
    };
    (boosts, trim)
}
