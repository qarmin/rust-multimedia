//! Parameter sets for HEVC streams that lost theirs and do not repeat them, as phones and cameras write them.
//!
//! Slices of HEVC are arithmetically coded: with a wrong setting the decoder soon reads something else than what was
//! written, and does not reach the last block of the picture just where its data ends. So the settings are tried out,
//! first those that key pictures depend on, then those that only predicted pictures need. What changes samples but not
//! the way they are read (offsets of the chroma quantiser, matrices, smoothing) is found by what the pictures look like
//! (`samples.rs`), unless the encoder says it (`message.rs`).

mod choices;
mod key_picture;
mod message;
mod samples;
mod settings;
mod units;

use std::{
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
};

use choices::{DEEPEST, Forms, MAX_HEIGHT, MAX_WIDTH, USUAL_BLOCKS, WIDTH_STEP, header_fields, predictions};
use settings::{HeaderFields, Prediction, Samples, Settings, USUAL_QP};
use units::{Picture, find_pictures};

use crate::decoders::{
    common::{
        error::Result,
        guessing::{Counted, passing},
        limits::{Cancel, Limits},
    },
    hevc::{
        fault::Fault,
        picture_decoder::LACKS_BLOCKS,
        picture_set::PictureSet,
        sequence::Sequence,
        slice_decoder::HAS_MORE,
        slice_header::Segment,
        stream_decoder::{StreamDecoder, next_order},
        unit::payload,
    },
};

/// Data in which pictures are looked for.
const SEARCHED_BYTES: usize = 64 << 20;
const PICTURES: usize = 600;
/// Settings of the blocks that go on to the search for those of predicted pictures.
const MAX_BLOCKS: usize = 24;
/// How many key pictures are tried with how many settings, the likely ones first. The first key picture may be damaged, but nothing
/// fits any of them when all are, and then each attempt costs milliseconds of a thread.
const SEARCHES: [(usize, usize, &[Forms]); 3] = [
    (1, 12_000, &[Forms::Usual, Forms::Rare]),
    (8, 2000, &[Forms::Usual, Forms::Rare]),
    (1, 50_000, &[Forms::Usual]),
];
/// The same for the whole settings, from one round with more pictures to the next.
const MAX_CANDIDATES: usize = 96;
/// Predicted pictures that decode in each round of the search, and how many of their rows. Most settings fail in the first ones.
const ROUNDS: [(usize, usize); 4] = [(1, 4), (1, usize::MAX), (4, usize::MAX), (LAST_ROUND, usize::MAX)];
const LAST_ROUND: usize = 16;
/// In fewer the search, which takes long, would too often be for data that only looks like pictures.
const MIN_PICTURES: usize = 3;
/// Headers of slices reach that far.
const HEADER_BYTES: usize = 1024;

/// Video, sequence and picture parameter set.
pub type Sets = [Vec<u8>; 3];

/// Beginning of a slice in all that its header needs.
struct SliceHead {
    header: crate::decoders::hevc::unit::UnitHeader,
    payload: Vec<u8>,
    length: usize,
}

impl SliceHead {
    fn new(picture: &Picture<'_>) -> Option<Self> {
        let unit = picture.slices.first()?;
        Some(Self {
            header: picture.header,
            payload: payload(unit.get(..HEADER_BYTES).unwrap_or(unit)),
            length: unit.len(),
        })
    }

    fn parse(&self, sequence: &Sequence, set: &PictureSet) -> Option<Segment> {
        let segment = Segment::parse(&self.payload, self.header, sequence, set).ok()?;
        let parts: u64 = segment.part_lengths.iter().map(|&length| u64::from(length)).sum();
        (parts < self.length as u64).then_some(segment)
    }
}

fn parsed_sets(settings: &Settings) -> Option<(Sequence, PictureSet)> {
    let [_, sequence, picture] = settings.sets();
    Some((
        Sequence::parse(&payload(&sequence)).ok()?,
        PictureSet::parse(&payload(&picture)).ok()?,
    ))
}

/// How the decoding of some pictures ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Good,
    /// All data belongs to blocks, but there are too few of them.
    LacksBlocks,
    /// All blocks are there, but the data goes on.
    HasMore,
    Bad,
}

impl From<Fault> for Ending {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Invalid(LACKS_BLOCKS) => Self::LacksBlocks,
            Fault::Invalid(HAS_MORE) => Self::HasMore,
            _ => Self::Bad,
        }
    }
}

/// What is read of some pictures.
#[derive(Debug, Clone, Copy)]
struct Extent {
    /// Pictures at the beginning whose blocks are known to be right.
    known: usize,
    /// Rows of tree blocks of the others at most.
    rows: usize,
}

impl Extent {
    const ALL: Self = Self {
        known: 0,
        rows: usize::MAX,
    };
}

/// Decodes pictures one after the other as long as nothing is wrong, and tells how the last one ended.
fn decode(settings: &Settings, pictures: &[&Picture<'_>], extent: Extent) -> Ending {
    let slices: Vec<_> = pictures.iter().map(|picture| picture.slices.as_slice()).collect();
    decode_slices(settings, &slices, extent)
}

fn decode_slices(settings: &Settings, pictures: &[&[&[u8]]], extent: Extent) -> Ending {
    let run = || {
        let limits = Limits::default();
        let mut decoder = StreamDecoder::new(&limits);
        decoder.leave_out_samples();
        decoder.read_rows(extent.rows);
        for set in settings.sets() {
            if decoder.decode(&set, 0).is_err() {
                return Ending::Bad;
            }
        }
        for (index, slices) in pictures.iter().enumerate() {
            decoder.leave_out(index < extent.known);
            let result = slices.iter().try_for_each(|slice| decoder.decode(slice, 0));
            decoder.finish_picture();
            while decoder.skip_frame() {}
            let fault = result
                .err()
                .or_else(|| decoder.take_faults().first().map(|&(fault, _)| fault));
            if let Some(fault) = fault {
                return fault.into();
            }
        }
        decoder.flush();
        let faults = decoder.take_faults();
        faults.first().map_or(Ending::Good, |&(fault, _)| fault.into())
    };
    catch_unwind(AssertUnwindSafe(run)).unwrap_or(Ending::Bad)
}

fn passes(settings: &Settings, pictures: &[&Picture<'_>]) -> bool {
    decode(settings, pictures, Extent::ALL) == Ending::Good
}

/// Only the headers of slices are read with these, which do not depend on the rest.
const USUAL: Settings = Settings {
    size: (MAX_WIDTH, MAX_HEIGHT),
    is_height_known: false,
    alignment: WIDTH_STEP,
    chroma_format: 1,
    depth: DEEPEST,
    blocks: USUAL_BLOCKS,
    initial_qp: USUAL_QP,
    tiles: None,
    header: HeaderFields::USUAL,
    prediction: Prediction::USUAL,
    samples: Samples::USUAL,
    reordered: 0,
    temporal_layers: 1,
};

/// How the headers of slices can be read.
type HeaderChoice = (HeaderFields, Prediction);

struct Search<'a> {
    pictures: Vec<Picture<'a>>,
    threads: usize,
    cancel: &'a Cancel,
}

impl Search<'_> {
    /// Settings with which the first pictures of a group decode.
    fn of_group(&self, group: Range<usize>, attempts: usize, forms: &[Forms]) -> Result<Option<Settings>> {
        let group = self.pictures.get(group).unwrap_or_default();
        let Some(key) = group.first().filter(|_| group.len() >= MIN_PICTURES) else {
            return Ok(None);
        };
        let fitting = self.header_choices(group)?;
        let mut headers: Vec<_> = fitting.iter().map(|&(header, _)| header).collect();
        headers.dedup();
        let fitting = self.different(&fitting, group);
        for &forms in forms {
            let bases = key_picture::settings(key, &headers, forms, attempts, (self.threads, self.cancel))?;
            if let Some(settings) = self.with_prediction(&bases, group, &fitting)? {
                return Ok(Some(settings));
            }
        }
        Ok(None)
    }

    /// The ways in which the headers of all the first pictures make sense. Hardly any data but HEVC has one.
    fn header_choices(&self, group: &[Picture<'_>]) -> Result<Vec<HeaderChoice>> {
        let heads: Vec<_> = group.iter().take(LAST_ROUND + 1).filter_map(SliceHead::new).collect();
        let predictions = predictions();
        let headers = header_fields().into_iter();
        let choices = headers.flat_map(|header| predictions.iter().map(move |&prediction| (header, prediction)));
        let choices: Vec<_> = choices.collect();
        passing(&choices, self.threads, self.cancel, |&(header, prediction)| {
            let settings = Settings {
                header,
                prediction,
                ..USUAL
            };
            let sets = parsed_sets(&settings);
            sets.is_some_and(|(sequence, set)| heads.iter().rev().all(|head| head.parse(&sequence, &set).is_some()))
        })
    }

    /// One of the choices for each way to read the first pictures, that with which most of all pictures can be read first.
    fn different(&self, choices: &[HeaderChoice], group: &[Picture<'_>]) -> Vec<HeaderChoice> {
        let tried: Vec<_> = group.iter().take(LAST_ROUND + 1).filter_map(SliceHead::new).collect();
        let all: Vec<_> = self.pictures.iter().filter_map(SliceHead::new).collect();
        let mut rated: Vec<_> = choices
            .iter()
            .filter_map(|&(header, prediction)| {
                let sets = parsed_sets(&Settings {
                    header,
                    prediction,
                    ..USUAL
                })?;
                let is_readable = |head: &&SliceHead| head.parse(&sets.0, &sets.1).is_some();
                Some((all.iter().filter(is_readable).count(), (header, prediction), sets))
            })
            .collect();
        rated.sort_by_key(|&(count, ..)| std::cmp::Reverse(count));
        let mut readings = Vec::new();
        let mut found = Vec::new();
        for (_, choice, (sequence, set)) in rated {
            let segments: Vec<_> = tried.iter().map(|head| head.parse(&sequence, &set)).collect();
            let reading = (choice.0.has_parts, segments);
            if !readings.contains(&reading) {
                readings.push(reading);
                found.push(choice);
            }
        }
        found
    }

    /// Adds what predicted pictures tell.
    fn with_prediction(
        &self,
        bases: &[Settings],
        group: &[Picture<'_>],
        fitting: &[HeaderChoice],
    ) -> Result<Option<Settings>> {
        let mut candidates = Vec::new();
        for base in bases.iter().take(MAX_BLOCKS) {
            for &(header, prediction) in fitting {
                for has_asymmetric in [false, true] {
                    for depth_inter in 0..=base.blocks.tree - 2 {
                        candidates.push(Settings {
                            header,
                            prediction: Prediction {
                                has_asymmetric,
                                depth_inter,
                                ..prediction
                            },
                            ..*base
                        });
                    }
                }
            }
        }
        // blocks that were read once are known to be right, those of the key picture from the start
        let mut known = 1;
        for (count, rows) in ROUNDS {
            let pictures: Vec<_> = group.iter().take(count + 1).collect();
            let extent = Extent { known, rows };
            let next = passing(&candidates, self.threads, self.cancel, |settings| {
                let ending = decode(settings, &pictures, extent);
                ending == Ending::Good || rows < usize::MAX && ending == Ending::HasMore
            })?;
            if next.is_empty() {
                break;
            }
            candidates = next;
            if rows == usize::MAX {
                known = pictures.len();
                candidates.truncate(MAX_CANDIDATES);
            }
        }
        Ok(candidates
            .first()
            .map(|&settings| with_order(settings, group).with_usual_samples()))
    }
}

/// Adds how pictures are reordered, and in how many layers.
fn with_order(settings: Settings, group: &[Picture<'_>]) -> Settings {
    /// Deeper than all but the longest groups of pictures: more only makes a player wait.
    const USUAL_REORDERING: u32 = 4;
    let heads: Vec<_> = group.iter().filter_map(SliceHead::new).collect();
    let layers = heads.iter().map(|head| u32::from(head.header.temporal_layer) + 1).max();
    let orders = parsed_sets(&settings).map(|(sequence, set)| orders_of(&heads, &sequence, &set));
    let orders = orders.unwrap_or_default();
    let is_reordered = !orders.is_sorted();
    Settings {
        reordered: if is_reordered { USUAL_REORDERING } else { 0 },
        temporal_layers: layers.unwrap_or(1),
        ..settings
    }
}

fn orders_of(heads: &[SliceHead], sequence: &Sequence, set: &PictureSet) -> Vec<i32> {
    let mut previous = 0;
    let order = |head: &SliceHead| {
        let lsb = head.parse(sequence, set)?.header?.order_lsb;
        previous = next_order(previous, lsb, sequence.log2_order_modulus);
        Some(previous)
    };
    heads.iter().filter_map(order).collect()
}

/// The pictures that the data seems to have, [`PICTURES`] at most.
pub fn count_pictures(data: &[u8], cancel: &Cancel) -> Result<Counted> {
    let pictures = find_pictures(searched(data), PICTURES, cancel)?;
    Ok(Counted::new(
        data,
        pictures.iter().map(|picture| picture.slices.as_slice()),
    ))
}

fn searched(data: &[u8]) -> &[u8] {
    data.get(..SEARCHED_BYTES).unwrap_or(data)
}

/// Finds parameter sets with which the pictures of the first stream in the data decode.
pub fn guess(data: &[u8], threads: usize, cancel: &Cancel) -> Result<Option<Sets>> {
    let searched = searched(data);
    let search = Search {
        pictures: find_pictures(searched, PICTURES, cancel)?,
        threads,
        cancel,
    };
    let groups = units::groups(&search.pictures);
    for (keys, attempts, forms) in SEARCHES {
        for group in groups.iter().take(keys) {
            let Some(settings) = search.of_group(group.clone(), attempts, forms)? else {
                continue;
            };
            let chooser = samples::Chooser {
                pictures: &search.pictures,
                threads,
                cancel,
            };
            let settings = match message::samples(searched, settings.samples) {
                Some(samples) => chooser.with_matrices(Settings { samples, ..settings })?,
                None => chooser.with_samples(settings)?,
            };
            return Ok(Some(settings.sets()));
        }
    }
    Ok(None)
}
