//! Prediction of the lines of a block from those of the blocks before it, which only the type Main has, ISO/IEC 14496-3, 4.6.6. Every line has a filter that learns from the decoded sound, so nothing but the bands that use it is told.

use alloc::boxed::Box;

use super::{
    Fault,
    bands::Bands,
    channel::{Band, Content},
};
use crate::{bits::BitReader, lazy::LazyLock};

/// What a frame says about it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Prediction {
    /// A bit for each band.
    used: u64,
    /// The group of filters that begins anew behind this block.
    reset: Option<u8>,
}

/// Every filter belongs to one of them, in turns.
const GROUPS: u8 = 30;
/// A group has to begin anew in one of 8 frames at least, so after this many frames all of them did.
pub(super) const PREROLL_FRAMES: u32 = 8 * GROUPS as u32 + 1;

impl Prediction {
    /// `bands` are those of the frame, `most` those that can be predicted.
    pub(super) fn read(reader: &mut BitReader<'_>, bands: usize, most: usize) -> Result<Self, Fault> {
        let reset = if reader.bit() {
            let group = reader.bits(5) as u8;
            let group = group.checked_sub(1).filter(|&group| group < GROUPS);
            Some(group.ok_or("a frame starts filters anew that do not exist")?)
        } else {
            None
        };
        let mut used = 0;
        for band in 0..bands.min(most) {
            used |= u64::from(reader.bit()) << band;
        }
        Ok(Self { used, reset })
    }
}

/// Memory of the filter of one line, in numbers with only 7 bits behind the point.
#[derive(Debug, Clone, Copy)]
struct Filter {
    last: [f32; 2],
    correlation: [f32; 2],
    variance: [f32; 2],
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            last: [0.0; 2],
            correlation: [0.0; 2],
            variance: [1.0; 2],
        }
    }
}

/// Bits of a number that are left out.
const LOST_BITS: u32 = 0xffff;
const DAMPING: f32 = 0.953_125;

fn truncated(value: f32) -> f32 {
    f32::from_bits(value.to_bits() & !LOST_BITS)
}

/// The nearest number with 7 bits behind the point, away from zero when two are as near.
fn rounded(value: f32) -> f32 {
    const HALF: u32 = LOST_BITS / 2 + 1;
    let bits = value.to_bits();
    f32::from_bits((bits & !LOST_BITS) + ((bits & HALF) << 1))
}

/// The damping divided by numbers from 1 to 2, rounded to 8 bits.
static QUOTIENTS: LazyLock<[f32; 128]> = LazyLock::new(|| {
    let mut quotients = [0.0; 128];
    for (number, quotient) in (128_u16..).zip(&mut quotients) {
        let exact = DAMPING * 128.0 / f32::from(number);
        let scale = if exact < 0.5 { 512.0 } else { 256.0 };
        // Never in the middle between two numbers.
        *quotient = (exact * scale + 0.5) as u16 as f32 / scale;
    }
    quotients
});

/// The damping divided by a variance, as the format computes it: everything below 2 gives 0.
fn quotient(variance: f32, quotients: &[f32; 128]) -> f32 {
    const EXPONENT: u32 = 0xff << 23;
    let bits = variance.to_bits();
    let power = f32::from_bits(bits & EXPONENT);
    if power <= 1.0 {
        return 0.0;
    }
    quotients.get((bits >> 16 & 0x7f) as usize).copied().unwrap_or(0.0) / power
}

impl Filter {
    /// Returns the line and learns from it.
    fn run(&mut self, coded: f32, is_used: bool, quotients: &[f32; 128]) -> f32 {
        const MEMORY: f32 = 0.906_25;
        /// Far beyond any sound, but little enough for finite squares. Only made up files get there.
        const LOUDEST: f32 = (1_u64 << 60) as f32;
        let Self {
            last: [before, middle],
            correlation: [first_correlation, second_correlation],
            variance: [first_variance, second_variance],
        } = *self;
        let first = first_correlation * quotient(first_variance, quotients);
        let second = second_correlation * quotient(second_variance, quotients);
        let estimate = first * before;
        let mut line = coded;
        if is_used {
            line += rounded(estimate + second * middle);
        }
        if !(-LOUDEST..=LOUDEST).contains(&line) {
            *self = Self::default();
            return 0.0;
        }
        let rest = line - estimate;
        let learn = |correlation: f32, old: f32, new: f32| truncated(MEMORY * correlation + old * new);
        let spread =
            |variance: f32, old: f32, new: f32| truncated(MEMORY * variance + f32::midpoint(old * old, new * new));
        *self = Self {
            last: [truncated(DAMPING * line), truncated(DAMPING * (before - first * line))],
            correlation: [
                learn(first_correlation, before, line),
                learn(second_correlation, middle, rest),
            ],
            variance: [
                spread(first_variance, before, line),
                spread(second_variance, middle, rest),
            ],
        };
        line
    }
}

/// The filters of all lines of a channel.
#[derive(Debug, Default)]
pub(super) struct Predictor {
    /// Empty until the first block.
    filters: Box<[Filter]>,
}

impl Predictor {
    /// Forgets all blocks.
    pub(super) fn reset(&mut self) {
        self.filters.fill(Filter::default());
    }

    /// Turns the coded lines of a long block into the real ones.
    pub(super) fn run(&mut self, told: Option<Prediction>, contents: &[Band], bands: &Bands, spectrum: &mut [f32]) {
        let borders = bands.long.get(..=bands.predicted).unwrap_or(bands.long);
        let count = borders.last().copied().map_or(0, usize::from);
        if self.filters.len() != count {
            self.filters = alloc::vec![Filter::default(); count].into();
        }
        let told = told.unwrap_or_default();
        let quotients = &*QUOTIENTS;
        let mut rest = self.filters.iter_mut().zip(spectrum);
        for (band, border) in borders.windows(2).enumerate() {
            let &[start, end] = border else {
                continue;
            };
            let lines = rest.by_ref().take(usize::from(end - start));
            let content = contents.get(band).map(|band| band.content).unwrap_or_default();
            if content == Content::Noise {
                lines.for_each(|(filter, _)| *filter = Filter::default());
                continue;
            }
            let is_used = told.used >> band & 1 != 0;
            if matches!(content, Content::Intensity { .. }) {
                // The left channel is only copied behind the filters, which find nothing here.
                lines.for_each(|(filter, _)| {
                    filter.run(0.0, is_used, quotients);
                });
                continue;
            }
            for (filter, line) in lines {
                *line = filter.run(*line, is_used, quotients);
            }
        }
        if let Some(group) = told.reset {
            let filters = self.filters.iter_mut().skip(group.into());
            filters
                .step_by(GROUPS.into())
                .for_each(|filter| *filter = Filter::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lose_their_last_bits() {
        assert_eq!(truncated(1.999).to_bits(), 1.992_187_5_f32.to_bits());
        assert_eq!(rounded(1.999).to_bits(), 2_f32.to_bits());
        assert_eq!(rounded(-1.001).to_bits(), (-1_f32).to_bits());
        assert_eq!(rounded(-1.0 - 1.0 / 256.0).to_bits(), (-1.007_812_5_f32).to_bits());
    }

    #[test]
    fn quotients_begin_at_two() {
        let quotient = |variance| quotient(variance, &QUOTIENTS);
        assert_eq!(quotient(1.9).to_bits(), 0_f32.to_bits());
        assert_eq!(quotient(2.0).to_bits(), (244.0_f32 / 256.0 / 2.0).to_bits());
        // 244 / 1.5 = 162.67
        assert_eq!(quotient(6.0).to_bits(), (163.0_f32 / 256.0 / 4.0).to_bits());
    }

    #[test]
    fn a_filter_learns_what_goes_on() {
        let mut filter = Filter::default();
        let mut missing = 0.0;
        for _ in 0..60 {
            let known = filter;
            let predicted = filter.run(0.0, true, &QUOTIENTS);
            missing = 1000.0 - predicted;
            filter = known;
            let line = filter.run(missing, true, &QUOTIENTS);
            assert!((line - 1000.0).abs() < 0.01, "{line}");
        }
        assert!(missing.abs() < 150.0, "{missing} of 1000 are still coded");
    }

    #[test]
    fn copies_of_the_left_channel_are_not_learned() {
        let bands = Bands::new(super::super::bands::ObjectType::Main, 44_100);
        let copies = [Band {
            content: Content::Intensity { is_inverted: false },
            factor: 1.0,
        }; 49];
        let mut spectrum = [1000.0; 1024];
        let mut predictor = Predictor::default();
        for _ in 0..20 {
            predictor.run(None, &copies, &bands, &mut spectrum);
        }
        assert!(spectrum.iter().all(|line| line.to_bits() == 1000_f32.to_bits()));
        assert!(
            predictor
                .filters
                .iter()
                .all(|filter| filter.last.map(f32::to_bits) == [0; 2])
        );
    }

    #[test]
    fn made_up_lines_stay_finite() {
        let mut filter = Filter::default();
        for _ in 0..2000 {
            assert!(filter.run(1e17, true, &QUOTIENTS).is_finite());
        }
    }
}
