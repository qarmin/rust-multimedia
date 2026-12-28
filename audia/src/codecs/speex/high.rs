//! A band above another one, as wide as all below it together.

use super::{
    Band, MOST_FRAME, SUBFRAMES,
    filter::{Joiner, Random, Voice, level},
    lines::{between, read_high, to_filter},
    shapes::Shapes,
    tables::BAND_GAINS,
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

const MARGIN: f32 = 0.05;
/// Of the way in which the band is coded.
pub(super) const MODE_BITS: u32 = 3;
const HALF: usize = MOST_FRAME / 2;

/// How the sound before the filter of a band is told.
#[derive(Clone, Copy)]
enum Source {
    /// A mirror image of the band below with another level.
    Folded,
    Shapes {
        shapes: &'static Shapes,
        has_two_layers: bool,
    },
}

const fn shapes(shapes: &'static Shapes, has_two_layers: bool) -> Source {
    Source::Shapes { shapes, has_two_layers }
}

/// Modes 1 to 4 of the band of the wide form.
const WIDE: &[Source] = &[
    Source::Folded,
    shapes(&Shapes::BAND_SOME, false),
    shapes(&Shapes::BAND_SIGNED, false),
    shapes(&Shapes::BAND_SIGNED, true),
];
/// Of that of the ultra wide one.
const ULTRA_WIDE: &[Source] = &[Source::Folded];

#[derive(Debug, Clone)]
pub(super) struct High {
    is_ultra: bool,
    /// Samples of a frame of this band.
    frame: usize,
    lines: [f32; 8],
    voice: Voice<8>,
    joiner: Joiner,
    random: Random,
    /// The sound before the filter of the last subframe, by which the band is late like the one below.
    late: [f32; HALF / SUBFRAMES],
    is_first: bool,
    /// Of the noise in pauses.
    loudness: f32,
    levels: [f32; SUBFRAMES],
    ends: [f32; SUBFRAMES],
}

impl High {
    pub(super) fn new(is_ultra: bool) -> Self {
        Self {
            is_ultra,
            frame: if is_ultra { HALF } else { HALF / 2 },
            lines: [0.0; 8],
            voice: Voice::default(),
            joiner: Joiner::default(),
            random: Random::default(),
            late: [0.0; HALF / SUBFRAMES],
            is_first: true,
            loudness: 0.0,
            levels: [0.0; SUBFRAMES],
            ends: [0.0; SUBFRAMES],
        }
    }

    pub(super) fn is_broken(&self) -> bool {
        self.voice.is_broken()
    }

    /// Reads what the packet has for this band and joins it with those below, which are in `band`. `is_told` when there is anything.
    pub(super) fn decode(
        &mut self,
        reader: &mut BitReader<'_>,
        is_told: bool,
        band: &mut Band,
    ) -> Result<(), &'static str> {
        let mode = if is_told { reader.bits(MODE_BITS) as usize } else { 0 };
        let mut sound = [0.0; HALF];
        let high = sound.get_mut(..self.frame).unwrap_or_default();
        if let Some(index) = mode.checked_sub(1) {
            let sources = if self.is_ultra { ULTRA_WIDE } else { WIDE };
            let source = *sources
                .get(index)
                .ok_or("a packet has an unknown mode of the high band")?;
            self.decode_voice(reader, source, band, high);
        } else {
            if band.is_paused {
                high.fill_with(|| self.random.next(self.loudness));
            }
            self.voice.run(high);
            self.is_first = true;
            band.innovation.fill(0.0);
        }
        self.joiner
            .run(band.sound.get_mut(..2 * self.frame).unwrap_or_default(), high);
        band.levels = self.levels;
        band.ends = self.ends;
        Ok(())
    }

    fn decode_voice(&mut self, reader: &mut BitReader<'_>, source: Source, band: &mut Band, sound: &mut [f32]) {
        let lines = read_high(reader);
        if self.is_first {
            self.lines = lines;
        }
        let len = self.frame / SUBFRAMES;
        let mut excitation = [0.0; HALF];
        let mut energy = 0.0;
        let subframes = excitation
            .chunks_exact_mut(len)
            .zip(sound.chunks_exact_mut(len))
            .zip(band.innovation.chunks_exact(len))
            .take(SUBFRAMES);
        let below = band.ends.iter().zip(&band.levels);
        let kept = self.ends.iter_mut().zip(&mut self.levels);
        for (index, (((new, sound), folded), ((low_end, low_level), (end, own_level)))) in
            subframes.zip(below.zip(kept)).enumerate()
        {
            let share = (index + 1) as f32 / SUBFRAMES as f32;
            let filter = to_filter(&between(&self.lines, &lines, share, MARGIN));
            // The gains of the filters where the bands meet, so that there is no step.
            let pairs = || filter.as_chunks::<2>().0.iter();
            let start = pairs().fold(1.0, |sum, [odd, even]| sum + (even - odd));
            *end = pairs().fold(1.0, |sum, [odd, even]| sum + (odd + even));
            let ratio = (low_end + 0.01) / (start + 0.01);
            match source {
                Source::Folded => {
                    let gain = (0.125 * (reader.bits(5) as f32 - 10.0)).exp() / ratio;
                    let factor = gain * if self.is_ultra { 0.7 } else { 0.9 };
                    for ([even, odd], [low_even, low_odd]) in new.as_chunks_mut().0.iter_mut().zip(folded.as_chunks().0)
                    {
                        *even = factor * low_even;
                        *odd = -factor * low_odd;
                    }
                }
                Source::Shapes { shapes, has_two_layers } => {
                    let gain = BAND_GAINS.get(reader.bits(4) as usize).copied().unwrap_or(0.0);
                    let gain = 0.8736 * gain * low_level / ratio;
                    shapes.add(reader, gain, new);
                    if has_two_layers {
                        shapes.add(reader, 0.4 * gain, new);
                    }
                }
            }
            let late = self.late.get_mut(..len).unwrap_or_default();
            sound.copy_from_slice(late);
            late.copy_from_slice(new);
            self.voice.run(sound);
            self.voice.filter = filter;
            *own_level = level(new);
            energy += *own_level * *own_level / SUBFRAMES as f32;
        }
        self.loudness = energy.sqrt();
        self.lines = lines;
        self.is_first = false;
        // For the band above, at twice the rate.
        for ([even, odd], value) in band.innovation.as_chunks_mut().0.iter_mut().zip(excitation) {
            *even = value;
            *odd = 0.0;
        }
    }
}
