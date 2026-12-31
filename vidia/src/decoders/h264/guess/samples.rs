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
    drift::{self, drift},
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
        roughness::{Component, bends, best, expected, mean, roughness, significance},
    },
    h264::{decoder::Decoder, decoding::Rules, slice_header::SliceKind},
};

/// Key pictures that are looked at, each decoded for itself.
const KEY_PICTURES: usize = 8;
/// Standard errors by which one way has to be better than the usual one.
const CLEARLY: f64 = 3.0;
/// Samples of the pictures in which the drift is measured for one way.
const DRIFT_SAMPLES: u32 = 60_000_000;
/// The chroma quantiser of a picture set relative to that of luma.
const OFFSETS: RangeInclusive<i32> = -12..=12;

/// What encoders write into the picture set, as far ahead of other values as this many standard errors. Hardware mostly leaves
/// the quantiser at the value that takes no bits, x264 writes that of its quality setting and a lower one for chroma.
const USUAL_QUANTISERS: [(i32, f64); 3] = [(QP_BASE, 3.0), (28, 2.0), (23, 1.5)];
const USUAL_OFFSETS: [(i32, f64); 3] = [(0, 3.0), (OFFSET_OF_X264, 1.5), (1, 1.0)];
const USUAL_OFFSETS_OF_X264: [(i32, f64); 2] = [(OFFSET_OF_X264, 3.0), (0, 2.0)];
/// Offsets further away than those of x264 with strong psychovisual options are hardly written, each step more takes one standard
/// error.
const FARTHEST_USUAL_OFFSET: u32 = 7;
/// With its usual psychovisual options.
const OFFSET_OF_X264: i32 = -2;
/// Quantisers that x264 does not write unless it is told to.
const OF_OTHERS: [i32; 2] = [QP_BASE, 28];

/// What is done with the edges of blocks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Edges {
    Smooth,
    Leave,
}

/// Decodes pictures one after the other and hands them out.
pub(super) fn decode(settings: &Settings, pictures: &[&Picture<'_>], edges: Edges, mut use_frame: impl FnMut(Frame)) {
    let run = || {
        let mut decoder = Decoder::with_rules(Rules {
            leaves_out_filter: edges == Edges::Leave,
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
                use_frame(frame);
            }
        }
        decoder.finish();
        while let Some(frame) = decoder.take_frame() {
            use_frame(frame);
        }
    };
    // what was handed out before counts
    let _panicked = catch_unwind(AssertUnwindSafe(run));
}

/// Of the samples of luma, those that are black or white as far as is possible.
fn share_cut_off(frame: &Frame) -> f64 {
    fn share<S: Copy + Into<u32>>(samples: &[S], highest: u32) -> f64 {
        let is_cut_off = |sample: &&S| {
            let sample: u32 = (**sample).into();
            sample == 0 || sample == highest
        };
        samples.iter().filter(is_cut_off).count() as f64 / samples.len().max(1) as f64
    }
    let highest = (1 << frame.bit_depth) - 1;
    match &frame.planes[0] {
        Plane::U8(samples) => share(samples, highest),
        Plane::U16(samples) => share(samples, highest),
    }
}

/// How rough each picture is at the edges of blocks when all are decoded one after the other.
fn roughness_of_run(settings: &Settings, pictures: &[&Picture<'_>]) -> Vec<f64> {
    let mut found = Vec::new();
    decode(settings, pictures, Edges::Leave, |frame| {
        found.extend(roughness(&frame, Component::Luma));
    });
    found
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
    /// Adds matrices, the quantisers, how pictures are predicted from two sides, and what of the last macroblocks is shown.
    pub(super) fn with_samples(&self, settings: Settings, quantisers: RangeInclusive<i32>) -> Result<Settings> {
        let settings = self.with_matrices(settings)?;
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
                decode(&settings, &[*key], Edges::Leave, |frame| {
                    found.extend(roughness(&frame, component));
                });
            }
            Some(found)
        })
    }

    /// Cameras of Nikon scale coefficients by the matrices of the standard. Only profiles with arithmetic coding are written with
    /// them, where the quantiser is known.
    fn with_matrices(&self, settings: Settings) -> Result<Settings> {
        /// The scale is logarithmic. Wrong matrices more than double the drift, while behind a cut to another scene chance makes
        /// it clearly less by up to a third.
        const LESS_BY: f64 = std::f64::consts::LN_2;
        let groups = drift::groups(self.all, &settings, DRIFT_SAMPLES);
        if !settings.header.uses_cabac || groups.is_empty() {
            return Ok(settings);
        }
        let other = Settings {
            has_matrices: true,
            ..settings
        };
        let drifts = kept(&[settings, other], self.threads, self.cancel, |settings| {
            Some(drift(settings, &groups))
        })?;
        let [(_, before), (_, after)] = drifts.as_slice() else {
            return Ok(settings);
        };
        let mut planes = before
            .iter()
            .zip(after)
            .filter(|(before, _)| !before.is_empty())
            .peekable();
        let is_better = planes.peek().is_some() && planes.all(|(before, after)| mean(before) - mean(after) > LESS_BY);
        Ok(if is_better { other } else { settings })
    }

    /// How much each value stands out by the drift in this plane.
    fn drift_bends(
        &self,
        range: RangeInclusive<i32>,
        plane: usize,
        with: impl Fn(i32) -> Settings + Sync,
    ) -> Result<BTreeMap<i32, f64>> {
        let values: Vec<_> = range.collect();
        let Some(first) = values.first() else {
            return Ok(BTreeMap::new());
        };
        let groups = drift::groups(self.all, &with(*first), DRIFT_SAMPLES);
        if groups.is_empty() {
            return Ok(BTreeMap::new());
        }
        let drifts = kept(&values, self.threads, self.cancel, |&value| {
            let mut drift = drift(&with(value), &groups);
            Some(std::mem::take(&mut drift[plane]))
        })?;
        Ok(bends(&drifts))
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
        let of_edges = bends(&rates);
        let pairs = of_luma.iter().flat_map(|&(quantiser, of_quantiser)| {
            let usual: &[_] = if OF_OTHERS.contains(&quantiser) {
                &USUAL_OFFSETS
            } else {
                &USUAL_OFFSETS_OF_X264
            };
            let of_edges = &of_edges;
            OFFSETS.map(move |offset| {
                let of_chroma = of_edges.get(&(quantiser + offset - likely)).copied().unwrap_or(0.0);
                let too_far = f64::from(offset.unsigned_abs().saturating_sub(FARTHEST_USUAL_OFFSET));
                (
                    quantiser,
                    offset,
                    of_quantiser + of_chroma + expected(usual, offset) - too_far,
                )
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
        const MEAN: f64 = 20.0;
        /// Standard errors that the share of samples counts for that are cut off at black or white: a quantiser that is too high
        /// gives too much contrast.
        const CUT_OFF: f64 = 40.0;
        /// Pictures may have so many.
        const USUAL_CUT_OFF: f64 = 0.02;
        let with = |quantiser| Settings { quantiser, ..*settings };
        let of_drift = self.drift_bends(quantisers.clone(), 0, with)?;
        let keys: Vec<_> = self.keys().collect();
        let values: Vec<_> = quantisers.collect();
        let rates = kept(&values, self.threads, self.cancel, |&quantiser| {
            let (mut rough, mut cut_off) = (Vec::new(), Vec::new());
            for key in &keys {
                decode(&with(quantiser), &[*key], Edges::Leave, |frame| {
                    rough.extend(roughness(&frame, Component::Luma));
                    cut_off.push(share_cut_off(&frame));
                });
            }
            Some((rough, mean(&cut_off)))
        })?;
        let means: Vec<_> = rates
            .iter()
            .map(|(_, (rough, cut_off))| (mean(rough), *cut_off))
            .collect();
        let lowest = means.iter().map(|(rough, _)| *rough).fold(f64::INFINITY, f64::min);
        let roughness: Vec<_> = rates.into_iter().map(|(value, (rough, _))| (value, rough)).collect();
        let of_edges = bends(&roughness);
        let bend = |bends: &BTreeMap<i32, f64>, value: i32| bends.get(&value).copied().unwrap_or(0.0);
        let rate = |((value, _), (rough, cut_off)): (&(i32, Vec<f64>), &(f64, f64))| {
            let too_many = (cut_off - USUAL_CUT_OFF).max(0.0);
            let bends = bend(&of_edges, *value) + bend(&of_drift, *value);
            let rating = bends - MEAN * (rough - lowest) - CUT_OFF * too_many;
            (*value, rating + expected(&USUAL_QUANTISERS, *value))
        };
        Ok(roughness.iter().zip(&means).map(rate).collect())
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
            decode(&whole, &[key], Edges::Leave, |frame| {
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
