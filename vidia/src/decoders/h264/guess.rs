//! Parameter sets for H.264 streams that lost theirs and do not repeat them, as phones, cameras and most programs write them.
//!
//! The headers of the first pictures tell how they are written, as with wrong lengths of their fields the numbers of the pictures
//! do not follow each other. The rest is tried out on the macroblocks: with a wrong setting the decoder soon reads something else
//! than what was written. How far it gets in the first row says whether they are read in the right way, the rows after it tell the
//! width, the end of the data the height. What changes samples but not the way they are read is found by how well the blocks fit
//! together (`samples.rs`).

mod headers;
mod padding;
mod probe;
mod samples;
mod settings;
mod sizes;
mod units;

use std::ops::RangeInclusive;

use headers::{Head, HeaderSets, Reading, fitting};
use probe::{decode, of_first_rows};
use settings::{Format, HeaderFields, MAX_REFERENCE_FRAMES, MONOCHROME, QP_BASE, Settings, YUV_420, YUV_422, YUV_444};
use sizes::{is_common_width, rating_of_size, with_height};
use units::{Picture, find_pictures};

use crate::decoders::{
    common::{
        error::Result,
        guessing::{first_passing, kept, passing},
        limits::Cancel,
    },
    h264::slice_header::SliceKind,
};

/// Data in which pictures are looked for.
const SEARCHED_BYTES: usize = 64 << 20;
/// Pictures that are looked for: a group of ten seconds, so that there is more than one to begin with.
const PICTURES: usize = 600;
/// Pictures that settings are tried on.
const TRIED_PICTURES: usize = 48;
/// Pictures to begin with that are tried, as one may be damaged or black.
const KEY_PICTURES: usize = 3;
const MIN_PICTURES: usize = 2;
/// One in this many of the pictures has to be readable for settings to be believed.
const MIN_SHARE: usize = 4;
/// Ways to read the headers that go on to the search for the size.
const MAX_CHOICES: usize = 256;
const MAX_READINGS: usize = 32;
/// Ways to read the macroblocks.
const MAX_WAYS: usize = 24;
const MAX_SIZES: usize = 16;
const MAX_CANDIDATES: usize = 1 << 15;
/// Pictures with which candidates are tried, more in every round.
const ROUNDS: [usize; 5] = [1, 3, 8, 20, TRIED_PICTURES];
/// Wider pictures do not exist.
const MAX_COLUMNS: u32 = 512;
const MIN_COLUMNS: u32 = 4;
const QUANTISERS: RangeInclusive<i32> = 0..=51;

/// The likely ones first.
const FORMATS: [Format; 7] = [
    Format::new(YUV_420, 8),
    Format::new(YUV_420, 10),
    Format::new(YUV_422, 8),
    Format::new(YUV_422, 10),
    Format::new(MONOCHROME, 8),
    Format::new(YUV_444, 8),
    Format::new(YUV_444, 10),
];

struct Search<'a> {
    /// Also those in front of the key picture.
    stream: &'a [Picture<'a>],
    stream_heads: &'a [Head],
    all: &'a [Picture<'a>],
    pictures: &'a [Picture<'a>],
    /// Of all pictures.
    heads: Vec<Head>,
    sets: HeaderSets,
    threads: usize,
    cancel: &'a Cancel,
}

struct Found {
    settings: Settings,
    /// Nothing contradicts them, as a missing picture or a damaged one does.
    fits_all: bool,
}

impl<'a> Search<'a> {
    fn key(&self) -> &Picture<'a> {
        &self.pictures[0]
    }

    fn tried_heads(&self) -> &[Head] {
        &self.heads[..self.pictures.len()]
    }

    /// Settings with which the first row of the key picture can be read, those that get farthest first.
    fn ways_to_read(&self, choices: &[HeaderFields]) -> Result<Vec<Settings>> {
        let mut readings: Vec<(Reading, HeaderFields)> = Vec::new();
        for choice in choices {
            let Some(reading) = self.heads[0].reading(&self.sets, choice) else {
                continue;
            };
            if readings.len() < MAX_READINGS && !readings.iter().any(|(known, _)| *known == reading) {
                readings.push((reading, *choice));
            }
        }
        let mut attempts = Vec::new();
        for (reading, choice) in &readings {
            for format in FORMATS {
                for transform_8x8 in [true, false] {
                    let adaptive: &[bool] = if reading.frames_only || reading.field.is_some() {
                        &[false]
                    } else {
                        &[false, true]
                    };
                    for &adaptive_fields in adaptive {
                        attempts.extend(quantisers(reading).into_iter().map(|quantiser| Settings {
                            format,
                            adaptive_fields,
                            transform_8x8,
                            quantiser,
                            ..Settings::for_headers(*choice)
                        }));
                    }
                }
            }
        }
        let key = self.key();
        let mut found = kept(&attempts, self.threads, self.cancel, |settings| {
            let first_row = settings.with_size(MAX_COLUMNS, settings.unit_rows());
            let count = of_first_rows(&first_row, key).macroblocks;
            (count >= MIN_COLUMNS).then_some(count)
        })?;
        found.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        found.truncate(MAX_WAYS);
        Ok(found.into_iter().map(|(settings, _)| settings).collect())
    }

    /// Sizes with which the whole key picture can be read.
    fn with_sizes(&self, ways: &[Settings]) -> Result<Vec<Settings>> {
        const ROWS: u32 = 4;
        let key = self.key();
        let of_way = |settings: &Settings| {
            let settings = *settings;
            (MIN_COLUMNS..=MAX_COLUMNS).map(move |columns| settings.with_size(columns, ROWS))
        };
        let attempts: Vec<_> = ways.iter().flat_map(of_way).collect();
        let mut wide = passing(&attempts, self.threads, self.cancel, |settings| {
            of_first_rows(settings, key).is_readable()
        })?;
        wide.sort_by_key(|settings| !is_common_width(settings.columns));
        let mut sized = kept(&wide, self.threads, self.cancel, |settings| with_height(settings, key))?;
        // mostly pictures of 8 bits can be read as ones of 10 as well
        sized.sort_by_key(|(settings, height)| (rating_of_size(settings.columns, *height), settings.format.depth));
        sized.truncate(MAX_SIZES);
        Ok(sized
            .into_iter()
            .map(|(settings, rows)| settings.with_size(settings.columns, rows))
            .collect())
    }

    /// Leaves the candidates with which most of the first pictures of some kinds can be read, and of those anywhere that depend
    /// on the usual lengths of the lists: most headers have lengths of their own.
    fn sieve(&self, mut candidates: Vec<Settings>, is_wanted: impl Fn(SliceKind) -> bool) -> Result<Vec<Settings>> {
        let wanted: Vec<_> = (self.pictures.iter().zip(&self.heads).skip(1))
            .filter(|(_, head)| head.kind().is_some_and(&is_wanted))
            .map(|(picture, _)| picture)
            .collect();
        candidates.truncate(MAX_CANDIDATES);
        let candidates = self.sieve_with(candidates, &wanted)?;
        let Some(first) = candidates.first().filter(|_| candidates.len() > 1) else {
            return Ok(candidates);
        };
        let dependent = self.stream.iter().filter(|picture| {
            Head::new(picture).is_some_and(|head| {
                head.kind().is_some_and(&is_wanted) && head.has_usual_lengths(&self.sets, &first.header)
            })
        });
        let dependent: Vec<_> = dependent.take(TRIED_PICTURES).collect();
        self.sieve_with(candidates, &dependent)
    }

    /// Leaves the candidates with which most of these pictures can be read, each for itself.
    fn sieve_with(&self, mut candidates: Vec<Settings>, wanted: &[&Picture<'_>]) -> Result<Vec<Settings>> {
        let mut tried = 0;
        for count in ROUNDS {
            let pictures = wanted.get(tried..count.min(wanted.len())).unwrap_or_default();
            if pictures.is_empty() || candidates.len() == 1 {
                break;
            }
            tried = count;
            let is_readable =
                |settings: &Settings, picture: &Picture<'_>| decode(settings, &[picture], false).is_good();
            let next = passing(&candidates, self.threads, self.cancel, |settings| {
                pictures.iter().all(|picture| is_readable(settings, picture))
            })?;
            candidates = if next.is_empty() {
                // a picture may be damaged, and the others still tell the candidates apart
                let counted = kept(&candidates, self.threads, self.cancel, |settings| {
                    Some(pictures.iter().filter(|picture| is_readable(settings, picture)).count())
                })?;
                let most = counted.iter().map(|&(_, count)| count).max();
                counted
                    .into_iter()
                    .filter(|&(_, count)| Some(count) == most)
                    .map(|(settings, _)| settings)
                    .collect()
            } else {
                next
            };
        }
        Ok(candidates)
    }

    /// Adds what predicted pictures tell.
    fn with_prediction(&self, bases: &[Settings], choices: &[HeaderFields]) -> Result<Vec<Settings>> {
        const BACKWARD_LENGTHS: [u32; 5] = [1, 2, 3, 4, 8];
        const FLAGS: [bool; 2] = [false, true];
        let has_b = self.tried_heads().iter().any(|head| head.kind() == Some(SliceKind::B));
        let mut candidates = Vec::new();
        for base in bases {
            let reading = self.heads[0].reading(&self.sets, &base.header);
            let fitting = choices
                .iter()
                .filter(|choice| self.heads[0].reading(&self.sets, choice) == reading);
            for &choice in fitting {
                let is_free = !choice.weights.predicted && !choice.weights.bidirectional;
                let lengths = if is_free {
                    1..=MAX_REFERENCE_FRAMES
                } else {
                    choice.references[0]..=choice.references[0]
                };
                for forward in lengths {
                    candidates.extend(FLAGS.map(|constrained_intra| Settings {
                        header: HeaderFields {
                            references: [forward, choice.references[1]],
                            ..choice
                        },
                        constrained_intra,
                        ..*base
                    }));
                }
            }
        }
        candidates.sort_by_key(|settings| settings.constrained_intra);
        let candidates = self.sieve(candidates, |kind| kind != SliceKind::B)?;
        if !has_b {
            return Ok(candidates);
        }
        let of_b = |settings: &Settings| {
            let settings = *settings;
            let lengths = BACKWARD_LENGTHS.into_iter();
            let lengths = lengths.filter(move |&length| {
                !settings.header.weights.bidirectional || length == settings.header.references[1]
            });
            let is_direct_free = settings.header.frames_only;
            lengths.flat_map(move |backward| {
                let choices = [true, false]
                    .into_iter()
                    .filter(move |&direct| direct || is_direct_free);
                choices.map(move |direct_8x8| Settings {
                    header: HeaderFields {
                        references: [settings.header.references[0], backward],
                        ..settings.header
                    },
                    direct_8x8,
                    ..settings
                })
            })
        };
        let candidates = candidates.iter().take(MAX_CHOICES).flat_map(of_b).collect();
        self.sieve(candidates, |kind| kind == SliceKind::B)
    }

    /// Decodes the pictures one after the other, which tells how many of them have to be kept.
    fn with_references(&self, candidates: &[Settings]) -> Result<Option<Found>> {
        const TRIED: usize = 3;
        let all: Vec<_> = self.pictures.iter().collect();
        let mut attempts = Vec::new();
        for allows_gaps in [false, true] {
            for settings in candidates.iter().take(TRIED) {
                let least = headers::least_references(settings, &self.sets, self.stream_heads);
                attempts.extend((least..=MAX_REFERENCE_FRAMES).map(|reference_frames| Settings {
                    reference_frames,
                    allows_gaps,
                    ..*settings
                }));
            }
        }
        let passes = |settings: &Settings| decode(settings, &all, true).is_good();
        if let Some(found) = first_passing(&attempts, self.threads, self.cancel, passes)? {
            return Ok(Some(Found {
                settings: found,
                fits_all: true,
            }));
        }
        // where a picture is missing none passes, and more frames do no harm
        let few: Vec<_> = attempts
            .into_iter()
            .filter(|settings| settings.reference_frames.is_power_of_two())
            .collect();
        let counted = kept(&few, self.threads, self.cancel, |settings| {
            Some(decode(settings, &all, true).pictures)
        })?;
        // of those that are equally good the first
        let best = counted.into_iter().rev().max_by_key(|&(_, count)| count);
        let is_believable = |settings: &Settings| {
            let readable = all
                .iter()
                .filter(|picture| decode(settings, &[picture], false).is_good());
            readable.count() * MIN_SHARE >= all.len()
        };
        let best = best.map(|(settings, _)| settings).filter(is_believable);
        Ok(best.map(|settings| Found {
            settings,
            fits_all: false,
        }))
    }

    /// Pictures of 10 bits can mostly be read as ones of 8, except where their quantisers are lower than those may be.
    fn with_depth(&self, settings: Settings) -> Result<Settings> {
        const DEEPER: u32 = 10;
        const LOOKED_AT: usize = 240;
        let mut other = settings;
        other.format.depth = DEEPER;
        let pictures: Vec<_> = self.all.iter().take(LOOKED_AT).collect();
        let readable = |settings: &Settings| -> Result<usize> {
            let found = passing(&pictures, self.threads, self.cancel, |picture| {
                decode(settings, &[picture], false).is_good()
            })?;
            Ok(found.len())
        };
        let count = readable(&settings)?;
        let is_deeper = settings.format.depth < DEEPER && count < pictures.len() && readable(&other)? > count;
        Ok(if is_deeper { other } else { settings })
    }

    /// Quantisers of the parameter set with which that of no slice is out of range.
    fn quantisers_of_all(&self, header: &HeaderFields) -> RangeInclusive<i32> {
        let readings = self
            .stream_heads
            .iter()
            .filter_map(|head| head.reading(&self.sets, header));
        let (lowest, highest) = readings.fold((0, 0), |(lowest, highest), reading| {
            (
                reading.quantiser_delta.min(lowest),
                reading.quantiser_delta.max(highest),
            )
        });
        QUANTISERS.start() - lowest..=QUANTISERS.end() - highest
    }

    fn find(&self) -> Result<Option<Found>> {
        let mut choices = fitting(&self.sets, self.tried_heads(), self.threads, self.cancel)?;
        choices.truncate(MAX_CHOICES);
        let ways = self.ways_to_read(&choices)?;
        let bases = self.with_sizes(&ways)?;
        let candidates = self.with_prediction(&bases, &choices)?;
        let Some(Found { settings, fits_all }) = self.with_references(&candidates)? else {
            return Ok(None);
        };
        let settings = self.with_depth(settings)?;
        let found = headers::with_reordering(settings, &self.sets, self.stream_heads);
        let chooser = samples::Chooser {
            all: self.all,
            tried: self.pictures.len(),
            heads: &self.heads,
            threads: self.threads,
            cancel: self.cancel,
        };
        let settings = chooser.with_samples(found, self.quantisers_of_all(&found.header))?;
        Ok(Some(Found { settings, fits_all }))
    }
}

impl Format {
    const fn new(chroma: u32, depth: u32) -> Self {
        Self { chroma, depth }
    }
}

/// Quantisers of the parameter set that are worth a trial. Only the arithmetic decoder depends on them.
fn quantisers(reading: &Reading) -> Vec<i32> {
    let of_slice = |quantiser: &i32| QUANTISERS.contains(&(quantiser + reading.quantiser_delta));
    let mut found: Vec<_> = QUANTISERS.filter(of_slice).collect();
    found.sort_by_key(|quantiser| (quantiser - QP_BASE).abs());
    if !reading.uses_cabac {
        found.truncate(1);
    }
    found
}

/// The settings with which most of the pictures can be read, the first of equal ones.
fn reading_most(
    mut found: Vec<Settings>,
    pictures: &[Picture<'_>],
    threads: usize,
    cancel: &Cancel,
) -> Result<Option<Settings>> {
    const LOOKED_AT: usize = 240;
    if found.len() > 1 {
        let pictures: Vec<_> = pictures.iter().take(LOOKED_AT).collect();
        let mut most = 0;
        for settings in std::mem::take(&mut found) {
            let readable = passing(&pictures, threads, cancel, |picture| {
                decode(&settings, &[picture], false).is_good()
            })?;
            if found.is_empty() || readable.len() > most {
                most = readable.len();
                found = vec![settings];
            }
        }
    }
    Ok(found.pop())
}

/// Finds parameter sets with which the pictures of the first stream in the data can be decoded.
pub(super) fn guess(data: &[u8], threads: usize, cancel: &Cancel) -> Result<Option<Vec<Vec<u8>>>> {
    let searched = data.get(..SEARCHED_BYTES).unwrap_or(data);
    let pictures = find_pictures(searched, PICTURES, cancel)?;
    let starts = pictures.iter().enumerate().filter(|(_, picture)| picture.is_start);
    let mut starts: Vec<_> = starts
        .map(|(index, picture)| (index, picture.bytes()))
        .take(2 * KEY_PICTURES)
        .collect();
    // larger ones tell more
    starts.sort_by_key(|&(_, bytes)| std::cmp::Reverse(bytes));
    let stream_heads: Vec<_> = pictures.iter().filter_map(Head::new).collect();
    let mut unsure: Vec<Settings> = Vec::new();
    let mut sure = None;
    for (start, _) in starts.into_iter().take(KEY_PICTURES) {
        let run = &pictures[start..pictures.len().min(start + TRIED_PICTURES)];
        let heads: Vec<_> = pictures[start..].iter().map_while(Head::new).collect();
        let Some(sets) = HeaderSets::new().filter(|_| run.len() >= MIN_PICTURES && heads.len() >= run.len()) else {
            continue;
        };
        let search = Search {
            stream: &pictures,
            stream_heads: &stream_heads,
            all: &pictures[start..],
            pictures: run,
            heads,
            sets,
            threads,
            cancel,
        };
        if let Some(found) = search.find()? {
            if found.fits_all {
                sure = Some(found.settings);
                break;
            }
            if !unsure.contains(&found.settings) {
                unsure.push(found.settings);
            }
        }
    }
    let mut numbers: Vec<_> = pictures.iter().map(|picture| picture.set).collect();
    numbers.sort_unstable();
    numbers.dedup();
    let settings = match sure {
        Some(settings) => Some(settings),
        None => reading_most(unsure, &pictures, threads, cancel)?,
    };
    Ok(settings.map(|settings| settings.sets(&numbers)))
}
