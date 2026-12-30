//! Settings that change samples but not the way they are read: with the right ones the blocks fit together best.
//!
//! A wrong quantiser scales every difference that is coded, which mostly changes no more than the contrast. Beside that all
//! predicted blocks miss what they are predicted from, by more the further the quantiser is away, whether it is too low or too
//! high. So the roughness at the edges of blocks changes evenly over the quantisers except for a bend at the right one.

use std::{
    collections::BTreeMap,
    ops::RangeInclusive,
    panic::{AssertUnwindSafe, catch_unwind},
};

use super::{
    headers::Head,
    padding::{Luma, padding},
    probe,
    settings::{MACROBLOCK, MONOCHROME, QP_BASE, Settings},
    units::Picture,
};
use crate::decoders::{
    common::{
        error::Result,
        guessing::kept,
        limits::Cancel,
        media::{Frame, Plane},
    },
    h264::{decoder::Decoder, decoding::Rules, slice_header::SliceKind},
};

/// Key pictures that are looked at, each decoded for itself.
const KEY_PICTURES: usize = 8;
/// Standard errors by which one way has to be better than the usual one.
const CLEARLY: f64 = 3.0;
/// The chroma quantiser of a picture set relative to that of luma.
const OFFSETS: RangeInclusive<i32> = -12..=12;

/// What encoders write into the picture set, as far ahead of other values as this many standard errors. Hardware mostly leaves
/// the quantiser at the value that takes no bits, x264 writes that of its quality setting and a lower one for chroma.
const USUAL_QUANTISERS: [(i32, f64); 3] = [(QP_BASE, 3.0), (28, 2.0), (23, 1.5)];
const USUAL_OFFSETS: [(i32, f64); 3] = [(0, 3.0), (OFFSET_OF_X264, 1.5), (1, 1.0)];
const USUAL_OFFSETS_OF_X264: [(i32, f64); 2] = [(OFFSET_OF_X264, 3.0), (0, 2.0)];
/// With its usual psychovisual options.
const OFFSET_OF_X264: i32 = -2;
/// Quantisers that x264 does not write unless it is told to.
const OF_OTHERS: [i32; 2] = [QP_BASE, 28];

/// Decodes pictures one after the other without smoothing the edges of blocks and hands them out.
fn decode(settings: &Settings, pictures: &[&Picture<'_>], mut use_frame: impl FnMut(&Frame)) {
    let run = || {
        let mut decoder = Decoder::with_rules(Rules {
            leaves_out_filter: true,
            ..Rules::default()
        });
        let mut numbers: Vec<_> = pictures.iter().map(|picture| picture.set).collect();
        numbers.sort_unstable();
        numbers.dedup();
        let sets = settings.sets(&numbers);
        let slices = pictures.iter().flat_map(|picture| &picture.slices).copied();
        for unit in sets.iter().map(Vec::as_slice).chain(slices) {
            if decoder.decode(unit, 0, None).is_err() {
                break;
            }
            while let Some(frame) = decoder.take_frame() {
                use_frame(&frame);
            }
        }
        decoder.finish();
        while let Some(frame) = decoder.take_frame() {
            use_frame(&frame);
        }
    };
    // what was handed out before counts
    let _panicked = catch_unwind(AssertUnwindSafe(run));
}

/// Differences between neighbours in a part of a plane, by where they are.
#[derive(Debug, Clone, Copy, Default)]
struct Differences {
    /// Across the edges of macroblocks.
    macroblocks: u32,
    /// Across the other edges of blocks.
    blocks: u32,
    inside: u32,
}

impl Differences {
    const fn add(&mut self, place: usize, macroblock: usize, difference: u32) {
        const BLOCK: usize = 4;
        let of_place = if place.is_multiple_of(macroblock) {
            &mut self.macroblocks
        } else if place.is_multiple_of(BLOCK) {
            &mut self.blocks
        } else {
            &mut self.inside
        };
        *of_place += difference;
    }

    /// How rough the edges of macroblocks are relative to everything in them.
    fn of_luma(self, bit_depth: u8) -> f64 {
        /// So that flat parts count as good.
        const FLAT: u32 = 8;
        let flat = FLAT << bit_depth.saturating_sub(8);
        (f64::from(self.macroblocks + flat) / f64::from(self.blocks + self.inside + flat)).ln()
    }

    /// By how much more the edges of all blocks are rough than the inside, where there are three times as many neighbours.
    fn of_chroma(self) -> f64 {
        f64::from(self.macroblocks + self.blocks) - f64::from(self.inside) / 3.0
    }
}

/// The differences in all whole parts of a plane.
fn differences(plane: &Plane, width: usize, [across, down]: [usize; 2]) -> Vec<Differences> {
    const PART: usize = 16;
    let samples: Vec<u16> = match plane {
        Plane::U8(samples) => samples.iter().map(|&sample| sample.into()).collect(),
        Plane::U16(samples) => samples.clone(),
    };
    let columns = width / PART;
    let mut found = Vec::new();
    let mut above: Option<&[u16]> = None;
    let mut parts = vec![Differences::default(); columns];
    for (y, row) in samples.chunks_exact(width).enumerate() {
        for (column, part) in parts.iter_mut().enumerate() {
            let first = column * PART;
            for x in first..first + PART {
                if let Some(left) = x.checked_sub(1) {
                    part.add(x, across, row[x].abs_diff(row[left]).into());
                }
                if let Some(above) = above {
                    part.add(y, down, row[x].abs_diff(above[x]).into());
                }
            }
        }
        above = Some(row);
        if y % PART == PART - 1 {
            found.append(&mut parts);
            parts.resize(columns, Differences::default());
        }
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Component {
    Luma,
    Chroma,
}

/// How badly the blocks of a picture fit together, by its parts.
fn roughness(frame: &Frame, component: Component) -> Vec<f64> {
    const MACROBLOCK: usize = 16;
    if component == Component::Luma {
        let parts = differences(&frame.planes[0], frame.width as usize, [MACROBLOCK; 2]);
        return parts.into_iter().map(|part| part.of_luma(frame.bit_depth)).collect();
    }
    let (width, height) = frame.chroma.plane_size(frame.width, frame.height);
    let side = |chroma: u32, luma: u32| if chroma < luma { MACROBLOCK / 2 } else { MACROBLOCK };
    let sides = [side(width, frame.width), side(height, frame.height)];
    let planes = frame.planes.iter().skip(1);
    let parts = planes.flat_map(|plane| differences(plane, width as usize, sides));
    parts.map(Differences::of_chroma).collect()
}

/// The same for pictures that are decoded one after the other.
fn roughness_of_run(settings: &Settings, pictures: &[&Picture<'_>]) -> Vec<f64> {
    let mut found = Vec::new();
    decode(settings, pictures, |frame| {
        found.extend(roughness(frame, Component::Luma));
    });
    found
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

/// How many standard errors the mean of the differences is above zero. Parts that are the same say nothing.
fn significance(differences: impl Iterator<Item = f64>) -> f64 {
    let differences: Vec<_> = differences.filter(|difference| *difference != 0.0).collect();
    let count = differences.len() as f64;
    if count < 2.0 {
        return 0.0;
    }
    let mean = mean(&differences);
    let variance = differences
        .iter()
        .map(|difference| (difference - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0);
    let error = (variance / count).sqrt();
    if error > 0.0 { mean / error } else { 0.0 }
}

/// How much each value stands out from its neighbours, in units of what the others do by chance.
fn bends(rates: &[(i32, Vec<f64>)]) -> BTreeMap<i32, f64> {
    /// No single measure may outweigh all the others.
    const HIGHEST: f64 = 12.0;
    /// Of a normal distribution, between the median of the distances and the standard deviation.
    const DEVIATIONS: f64 = 1.48;
    let mut found: BTreeMap<_, _> = rates
        .windows(3)
        .map(|rates| {
            let [(_, below), (value, of), (_, above)] = rates else {
                unreachable!("windows of three have three elements")
            };
            let bend = below
                .iter()
                .zip(above)
                .zip(of)
                .map(|((below, above), of)| f64::midpoint(*below, *above) - of);
            (*value, significance(bend))
        })
        .collect();
    let mut sizes: Vec<_> = found.values().map(|bend| bend.abs()).collect();
    sizes.sort_by(f64::total_cmp);
    let usual = 1.0 + DEVIATIONS * sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
    for bend in found.values_mut() {
        *bend = (*bend / usual).min(HIGHEST);
    }
    found
}

fn expected(usual: &[(i32, f64)], value: i32) -> f64 {
    usual
        .iter()
        .find(|&&(number, _)| number == value)
        .map_or(0.0, |&(_, advantage)| advantage)
}

fn best(rated: impl Iterator<Item = (i32, f64)>) -> Option<i32> {
    rated.max_by(|a, b| a.1.total_cmp(&b.1)).map(|(value, _)| value)
}

pub(super) struct Chooser<'a> {
    pub(super) all: &'a [Picture<'a>],
    /// Pictures at the beginning with which settings have to agree.
    pub(super) tried: usize,
    pub(super) heads: &'a [Head],
    pub(super) threads: usize,
    pub(super) cancel: &'a Cancel,
}

impl Chooser<'_> {
    /// Adds the quantisers, how pictures are predicted from two sides, and what of the last macroblocks is shown.
    pub(super) fn with_samples(&self, settings: Settings, quantisers: RangeInclusive<i32>) -> Result<Settings> {
        let settings = self.with_quantisers(settings, quantisers)?;
        // Hardly any encoder but x264 weights pictures, and that weights both kinds. What is smoother is not always right.
        let is_weighted = settings.header.weights.predicted || settings.chroma_offset == OFFSET_OF_X264;
        let settings = Settings {
            implicit_weights: is_weighted && !settings.header.weights.bidirectional,
            ..settings
        };
        let settings = self.with_constrained_intra(settings)?;
        let settings = self.with_kept_references(settings)?;
        Ok(self.with_padding(self.with_direct_blocks(settings)?))
    }

    fn keys(&self) -> impl Iterator<Item = &Picture<'_>> {
        self.all.iter().filter(|picture| picture.is_start).take(KEY_PICTURES)
    }

    fn rates(
        &self,
        range: RangeInclusive<i32>,
        component: Component,
        with: impl Fn(i32) -> Settings + Sync,
    ) -> Result<Vec<(i32, Vec<f64>)>> {
        let keys: Vec<_> = self.keys().collect();
        let values: Vec<_> = range.collect();
        kept(&values, self.threads, self.cancel, |&value| {
            let settings = with(value);
            let mut found = Vec::new();
            for key in &keys {
                decode(&settings, &[*key], |frame| found.extend(roughness(frame, component)));
            }
            Some(found)
        })
    }

    /// The quantiser of luma changes how arithmetically coded macroblocks are read and is known then, and otherwise is found
    /// together with that of chroma: only their sum changes the samples of chroma.
    fn with_quantisers(&self, settings: Settings, quantisers: RangeInclusive<i32>) -> Result<Settings> {
        let of_luma: Vec<(i32, f64)> = if settings.header.uses_cabac {
            vec![(settings.quantiser, 0.0)]
        } else {
            self.luma_ratings(&settings, quantisers)?
        };
        let Some(likely) = best(of_luma.iter().copied()) else {
            return Ok(settings);
        };
        let settings = Settings {
            quantiser: likely,
            ..settings
        };
        if settings.format.chroma == MONOCHROME {
            return Ok(settings);
        }
        let rates = self.rates(OFFSETS, Component::Chroma, |chroma_offset| Settings {
            chroma_offset,
            ..settings
        })?;
        let of_chroma = bends(&rates);
        let pairs = of_luma.iter().flat_map(|&(quantiser, of_quantiser)| {
            let usual: &[_] = if OF_OTHERS.contains(&quantiser) {
                &USUAL_OFFSETS
            } else {
                &USUAL_OFFSETS_OF_X264
            };
            let of_chroma = &of_chroma;
            OFFSETS.map(move |offset| {
                let bend = of_chroma.get(&(quantiser + offset - likely)).copied().unwrap_or(0.0);
                (quantiser, offset, of_quantiser + bend + expected(usual, offset))
            })
        });
        let found = pairs.max_by(|a, b| a.2.total_cmp(&b.2));
        Ok(found.map_or(settings, |(quantiser, chroma_offset, _)| Settings {
            quantiser,
            chroma_offset,
            ..settings
        }))
    }

    fn luma_ratings(&self, settings: &Settings, quantisers: RangeInclusive<i32>) -> Result<Vec<(i32, f64)>> {
        /// Standard errors that a difference of the mean roughness counts for.
        const MEAN: f64 = 30.0;
        let rates = self.rates(quantisers, Component::Luma, |quantiser| Settings {
            quantiser,
            ..*settings
        })?;
        let bends = bends(&rates);
        let means: Vec<_> = rates.iter().map(|(_, rates)| mean(rates)).collect();
        let lowest = means.iter().copied().fold(f64::INFINITY, f64::min);
        let rate = |((value, _), mean): (&(i32, Vec<f64>), &f64)| {
            let bend = bends.get(value).copied().unwrap_or(0.0);
            (
                *value,
                bend - MEAN * (mean - lowest) + expected(&USUAL_QUANTISERS, *value),
            )
        };
        Ok(rates.iter().zip(&means).map(rate).collect())
    }

    /// By how many standard errors the pictures are rougher with other settings, from the first one on that is predicted from two
    /// sides or from the beginning. Zero when they are the same.
    fn roughness_added(&self, settings: Settings, other: Settings, needs_b: bool) -> Result<f64> {
        const SAMPLES: u32 = 100_000_000;
        const PICTURES: RangeInclusive<u32> = 16..=300;
        let is_b = |head: &Head| head.kind() == Some(SliceKind::B);
        let first = self.heads.iter().position(is_b);
        if first.is_none() && needs_b {
            return Ok(0.0);
        }
        let first = first.filter(|_| needs_b).unwrap_or(0);
        let count = SAMPLES / (settings.columns * settings.rows * MACROBLOCK * MACROBLOCK).max(1);
        let count = count.clamp(*PICTURES.start(), *PICTURES.end()) as usize;
        let start = self
            .all
            .iter()
            .take(first)
            .rposition(|picture| picture.is_start)
            .unwrap_or(0);
        let pictures: Vec<_> = self.all.iter().skip(start).take(first - start + count).collect();
        let rates = kept(&[settings, other], self.threads, self.cancel, |settings| {
            Some(roughness_of_run(settings, &pictures))
        })?;
        let [(_, before), (_, after)] = rates.as_slice() else {
            return Ok(0.0);
        };
        Ok(significance(
            before.iter().zip(after).map(|(before, after)| after - before),
        ))
    }

    /// Whether blocks predicted from their neighbours leave out those that are predicted from other pictures.
    fn with_constrained_intra(&self, settings: Settings) -> Result<Settings> {
        let other = Settings {
            constrained_intra: true,
            ..settings
        };
        let is_better = !settings.constrained_intra
            && self.is_readable(&other)
            && self.roughness_added(settings, other, false)? < -CLEARLY;
        Ok(if is_better { other } else { settings })
    }

    fn is_readable(&self, settings: &Settings) -> bool {
        let tried: Vec<_> = self.all.iter().take(self.tried).collect();
        probe::decode(settings, &tried, true).is_good()
    }

    /// More frames than the headers show to be kept change what pictures predicted from two sides refer to, which only their
    /// samples tell.
    fn with_kept_references(&self, settings: Settings) -> Result<Settings> {
        const USUAL: u32 = 4;
        let more = Settings {
            reference_frames: USUAL,
            ..settings
        };
        let is_better = settings.reference_frames < USUAL && self.roughness_added(settings, more, true)? < -CLEARLY;
        Ok(if is_better { more } else { settings })
    }

    /// Blocks without vectors of their own take them from whole macroblocks or from smaller ones.
    fn with_direct_blocks(&self, settings: Settings) -> Result<Settings> {
        const SLIGHTLY: f64 = 1.5;
        /// From level 3 on the parameters have to say whole macroblocks.
        const MACROBLOCKS_OF_LEVEL_3: u32 = 1620;
        // of the encoders before that only the old one of QuickTime mostly does not, and it has nothing to say about the filter
        let is_usual = !settings.header.controls_filter && settings.columns * settings.rows < MACROBLOCKS_OF_LEVEL_3;
        let most = if is_usual { SLIGHTLY } else { -SLIGHTLY };
        let other = Settings {
            direct_8x8: false,
            ..settings
        };
        let is_free = settings.header.frames_only && settings.direct_8x8 && self.is_readable(&other);
        let is_better = is_free && self.roughness_added(settings, other, true)? < most;
        Ok(if is_better { other } else { settings })
    }

    fn with_padding(&self, settings: Settings) -> Settings {
        let whole = Settings {
            padding: Some([0; 2]),
            ..settings
        };
        let mut pictures = Vec::new();
        for key in self.keys() {
            decode(&whole, &[key], |frame| {
                let shift = frame.bit_depth.saturating_sub(8);
                let samples = match &frame.planes[0] {
                    Plane::U8(samples) => samples.clone(),
                    Plane::U16(samples) => samples.iter().map(|sample| (sample >> shift) as u8).collect(),
                };
                pictures.push(Luma {
                    samples,
                    width: frame.width as usize,
                });
            });
        }
        settings.with_padding(padding(&pictures))
    }
}
