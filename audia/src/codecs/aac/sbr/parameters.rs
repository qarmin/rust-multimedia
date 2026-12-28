//! What a frame says about the two channels of parametric stereo (ISO/IEC 14496-3, 8.4.2 and 8.6.4.4).
#![expect(clippy::indexing_slicing, reason = "numbers of bands and sets are limited")]

use core::array;

use super::{
    super::{Fault, long_count},
    levels::Codes,
    qmf::SLOTS,
    tables,
};
use crate::{bits::BitReader, lazy::LazyLock};

/// Bands that the sound is made with. More are averaged, fewer count for two.
pub(super) const PARAMETER_BANDS: usize = 20;
const MAX_CODED_BANDS: usize = 34;
const FEW_BANDS: usize = PARAMETER_BANDS / 2;
/// Four that are coded, and one up to the end of the frame.
const MAX_SETS: usize = 5;

const BAD_PARAMETERS: Fault = "the parameters of stereo make no sense";

/// Steps of the difference between the channels.
pub(super) struct Intensities;

impl Intensities {
    /// Highest number of a step.
    const COARSE: i32 = 7;
    const FINE: i32 = 15;
    const COARSE_COUNT: usize = 2 * Self::COARSE as usize + 1;

    /// From the lowest to the highest, first of the coarse ones, then of the fine ones.
    pub(super) fn all_decibels() -> impl Iterator<Item = f64> {
        const COARSE: [f64; Intensities::COARSE as usize + 1] = [0.0, 2.0, 4.0, 7.0, 10.0, 14.0, 18.0, 25.0];
        const FINE: [f64; Intensities::FINE as usize + 1] = [
            0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 13.0, 16.0, 19.0, 22.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0,
        ];
        fn both_sides(steps: &'static [f64]) -> impl Iterator<Item = f64> {
            let below = steps.iter().skip(1).rev().map(|step| -step);
            below.chain(steps.iter().copied())
        }
        both_sides(&COARSE).chain(both_sides(&FINE))
    }

    fn place(step: i32, is_fine: bool) -> usize {
        if is_fine {
            Self::COARSE_COUNT + (step.clamp(-Self::FINE, Self::FINE) + Self::FINE) as usize
        } else {
            (step.clamp(-Self::COARSE, Self::COARSE) + Self::COARSE) as usize
        }
    }
}

pub(super) struct Coherences;

impl Coherences {
    pub(super) const COUNT: usize = 8;
}

/// What counts from one moment of the frame on.
#[derive(Debug, Clone, Copy)]
pub(super) struct Set {
    /// Slot behind the last one.
    pub(super) end: usize,
    /// Places in the lists of steps.
    pub(super) intensities: [usize; PARAMETER_BANDS],
    pub(super) coherences: [usize; PARAMETER_BANDS],
    /// Shares follow from the principal components, not from a rotation.
    pub(super) is_from_components: bool,
}

type Values = [i32; MAX_CODED_BANDS];

/// Fields that stay until another header comes.
#[derive(Debug, Clone, Copy, Default)]
struct Kind {
    /// Bands of the intensity and of the coherence, 0 for none.
    intensity_bands: usize,
    has_fine_steps: bool,
    coherence_bands: usize,
    is_from_components: bool,
    has_extension: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Parameters {
    kind: Option<Kind>,
    /// No frame was lost since the header came.
    is_trusted: bool,
    /// Values of the last set, which the next one may refer to.
    intensities: Values,
    coherences: Values,
    /// Whether these values are known.
    is_anchored: bool,
    sets: [Set; MAX_SETS],
    count: usize,
}

impl Parameters {
    pub(super) fn new() -> Self {
        let equal = Set {
            end: SLOTS,
            intensities: [Intensities::place(0, false); PARAMETER_BANDS],
            coherences: [0; PARAMETER_BANDS],
            is_from_components: false,
        };
        Self {
            kind: None,
            is_trusted: false,
            intensities: [0; MAX_CODED_BANDS],
            coherences: [0; MAX_CODED_BANDS],
            is_anchored: false,
            sets: [equal; MAX_SETS],
            count: 0,
        }
    }

    pub(super) const fn is_trusted(&self) -> bool {
        self.is_trusted
    }

    pub(super) fn forget(&mut self) {
        self.is_trusted = false;
        self.is_anchored = false;
    }

    /// Forgets everything but the header.
    pub(super) fn restart(&mut self) {
        *self = Self {
            kind: self.kind,
            ..Self::new()
        };
    }

    /// Without new parameters the last ones go on.
    pub(super) fn begin(&mut self) {
        self.sets[0] = Set {
            end: SLOTS,
            ..self.sets[self.count.saturating_sub(1)]
        };
        self.count = 1;
    }

    /// Whether anything is known about stereo.
    pub(super) const fn has_begun(&self) -> bool {
        self.kind.is_some()
    }

    /// Whole frame, in order.
    pub(super) fn sets(&self) -> &[Set] {
        &self.sets[..self.count]
    }

    pub(super) fn read(&mut self, reader: &mut BitReader<'_>) -> Result<(), Fault> {
        if reader.bit() {
            self.is_trusted = true;
            self.kind = Some(Kind::read(reader)?);
        }
        let Some(kind) = self.kind else {
            // The header came before the sound begins.
            return Ok(());
        };
        let has_borders = reader.bit();
        let count = reader.bits(2) as usize;
        let count = if has_borders { count + 1 } else { [0, 1, 2, 4][count] };
        let mut ends: [usize; MAX_SETS] = array::from_fn(|index| (index + 1) * SLOTS / count.max(1));
        if has_borders {
            ends[..count].fill_with(|| reader.bits(5) as usize + 1);
            if !ends[..count].is_sorted_by(|a, b| a < b) {
                return Err(BAD_PARAMETERS);
            }
        }
        let codes = StereoCodes::get();
        let mut intensities = [[0; MAX_CODED_BANDS]; MAX_SETS];
        let mut coherences = [[0; MAX_CODED_BANDS]; MAX_SETS];
        let mut is_anchored = self.is_anchored || count > 0;
        let is_known = &mut is_anchored;
        let most = if kind.has_fine_steps {
            Intensities::FINE
        } else {
            Intensities::COARSE
        };
        let intensity_codes = &codes.intensities[usize::from(kind.has_fine_steps)];
        let mut is_valid = read_sets(
            reader,
            (intensity_codes, kind.intensity_bands, -most..=most),
            (&mut self.intensities, &mut intensities[..count]),
            is_known,
        );
        is_valid &= read_sets(
            reader,
            (
                &codes.coherences,
                kind.coherence_bands,
                0..=Coherences::COUNT as i32 - 1,
            ),
            (&mut self.coherences, &mut coherences[..count]),
            is_known,
        );
        // Differences to values that were lost may lead anywhere.
        let is_trusted = self.is_anchored || is_anchored;
        self.is_anchored = is_trusted;
        if is_trusted && !is_valid {
            return Err(BAD_PARAMETERS);
        }
        if kind.has_extension {
            // Phases, which this version of the format does not use.
            let count = long_count(reader, 4);
            reader.skip_far(8 * count);
        }
        if count == 0 {
            return Ok(());
        }
        for (set, ((end, intensities), coherences)) in self
            .sets
            .iter_mut()
            .zip(ends.iter().zip(&intensities).zip(&coherences))
            .take(count)
        {
            *set = Set {
                end: *end,
                intensities: to_used_bands(intensities, kind.intensity_bands)
                    .map(|step| Intensities::place(step, kind.has_fine_steps)),
                coherences: to_used_bands(coherences, kind.coherence_bands)
                    .map(|value| value.clamp(0, Coherences::COUNT as i32 - 1) as usize),
                is_from_components: kind.is_from_components,
            };
        }
        self.count = count;
        let last = self.sets[count - 1];
        if last.end < SLOTS {
            self.sets[count] = Set { end: SLOTS, ..last };
            self.count += 1;
        }
        Ok(())
    }
}

impl Kind {
    fn read(reader: &mut BitReader<'_>) -> Result<Self, Fault> {
        const MODES: u64 = 6;
        /// The number of bands, and whether the mode is one of the second half.
        fn read_mode(reader: &mut BitReader<'_>) -> Result<(usize, bool), Fault> {
            if !reader.bit() {
                return Ok((0, false));
            }
            let mode = reader.bits(3);
            if mode >= MODES {
                return Err(BAD_PARAMETERS);
            }
            let bands = [FEW_BANDS, PARAMETER_BANDS, MAX_CODED_BANDS][mode as usize % 3];
            Ok((bands, mode >= MODES / 2))
        }
        let (intensity_bands, has_fine_steps) = read_mode(reader)?;
        let (coherence_bands, is_from_components) = read_mode(reader)?;
        Ok(Self {
            intensity_bands,
            has_fine_steps,
            coherence_bands,
            is_from_components,
            has_extension: reader.bit(),
        })
    }
}

struct StereoCodes {
    /// Coarse and fine steps.
    intensities: [Codes; 2],
    coherences: Codes,
}

impl StereoCodes {
    fn get() -> &'static Self {
        static CODES: LazyLock<StereoCodes> = LazyLock::new(|| StereoCodes {
            intensities: [
                Codes::new(&tables::T_IID, &tables::F_IID),
                Codes::new(&tables::T_IID_FINE, &tables::F_IID_FINE),
            ],
            coherences: Codes::new(&tables::T_ICC, &tables::F_ICC),
        });
        &CODES
    }
}

/// Returns whether all values are in their range. `is_anchored` is cleared when the first set refers to the frame before.
fn read_sets(
    reader: &mut BitReader<'_>,
    (codes, bands, range): (&Codes, usize, core::ops::RangeInclusive<i32>),
    (last, sets): (&mut Values, &mut [Values]),
    is_anchored: &mut bool,
) -> bool {
    const FAR: i32 = 64;
    let mut is_valid = true;
    for (index, set) in sets.iter_mut().enumerate() {
        if bands > 0 {
            let is_in_time = reader.bit();
            *is_anchored &= index > 0 || !is_in_time;
            let mut before = 0;
            for (value, last) in set.iter_mut().zip(&*last).take(bands) {
                let base = if is_in_time { *last } else { before };
                before = (base + codes.read(reader, is_in_time)).clamp(-FAR, FAR);
                *value = before;
                is_valid &= range.contains(&before);
            }
        }
        *last = *set;
    }
    is_valid
}

fn to_used_bands(values: &Values, count: usize) -> [i32; PARAMETER_BANDS] {
    match count {
        FEW_BANDS => array::from_fn(|band| values[band / 2]),
        MAX_CODED_BANDS => {
            /// For each band, which ones it is the mean of.
            const PARTS: [&[usize]; PARAMETER_BANDS] = [
                &[0, 0, 1],
                &[1, 2, 2],
                &[3, 3, 4],
                &[4, 5, 5],
                &[6, 7],
                &[8, 9],
                &[10],
                &[11],
                &[12, 13],
                &[14, 15],
                &[16],
                &[17],
                &[18],
                &[19],
                &[20, 21],
                &[22, 23],
                &[24, 25],
                &[26, 27],
                &[28, 29, 30, 31],
                &[32, 33],
            ];
            PARTS.map(|parts| parts.iter().map(|&part| values[part]).sum::<i32>() / parts.len() as i32)
        }
        _ => array::from_fn(|band| values[band]),
    }
}
