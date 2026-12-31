//! Parameter sets for HEVC streams that lost theirs and do not repeat them, as phones and cameras write them.
//!
//! Slices of HEVC are arithmetically coded: with a wrong setting the decoder soon reads something else than what was
//! written, and does not reach the last block of the picture just where its data ends. So the settings are tried out,
//! first those that key pictures depend on, then those that only predicted pictures need. What changes samples but not
//! the way they are read (offsets of the chroma quantiser, matrices, smoothing) is found by what the pictures look like
//! (`samples.rs`), unless the encoder says it (`message.rs`).

mod choices;
mod message;
mod samples;
mod settings;
mod units;

use std::{
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
};

use choices::{
    DEEPEST, FORMATS, MAX_HEIGHT, MAX_WIDTH, Rated, USUAL_BLOCKS, WIDTH_STEP, any_sizes, block_settings, common_sizes,
    header_fields, is_of_key_picture, predictions, too_tall,
};
use settings::{Blocks, HeaderFields, Prediction, Samples, Settings};
use units::{Picture, find_pictures};

use crate::decoders::{
    common::{
        error::Result,
        guessing::{first_passing, passing},
        limits::{Cancel, Limits},
    },
    hevc::{
        fault::Fault,
        picture_decoder::LACKS_BLOCKS,
        picture_set::PictureSet,
        sequence::Sequence,
        slice_decoder::HAS_MORE,
        slice_header::{Segment, SliceKind},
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
const SEARCHES: [(usize, usize); 2] = [(8, 2000), (1, 50_000)];
/// With less data in a key picture too many wrong sizes seem right, and trying them all takes minutes.
const MIN_BYTES_FOR_ANY_SIZE: usize = 4096;
const HIGHEST_RATING: u32 = 4;
/// The same for the whole settings, from one round with more pictures to the next.
const MAX_CANDIDATES: usize = 96;
/// Predicted pictures that decode in each round of the search.
const ROUNDS: [usize; 3] = [1, 4, LAST_ROUND];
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

/// Decodes pictures one after the other as long as nothing is wrong, and tells how many did.
fn decode(settings: &Settings, pictures: &[&Picture<'_>]) -> (usize, Ending) {
    let slices: Vec<_> = pictures.iter().map(|picture| picture.slices.as_slice()).collect();
    decode_slices(settings, &slices, usize::MAX)
}

/// Reads so many rows of tree blocks at most.
fn decode_slices(settings: &Settings, pictures: &[&[&[u8]]], most_rows: usize) -> (usize, Ending) {
    let run = || {
        let limits = Limits::default();
        let mut decoder = StreamDecoder::new(&limits);
        decoder.leave_out_samples();
        decoder.read_rows(most_rows);
        for set in settings.sets() {
            if decoder.decode(&set, 0).is_err() {
                return (0, Ending::Bad);
            }
        }
        for (count, slices) in pictures.iter().enumerate() {
            let result = slices.iter().try_for_each(|slice| decoder.decode(slice, 0));
            decoder.finish_picture();
            while decoder.skip_frame() {}
            let fault = result
                .err()
                .or_else(|| decoder.take_faults().first().map(|&(fault, _)| fault));
            match fault {
                None => {}
                Some(fault) => return (count, fault.into()),
            }
        }
        decoder.flush();
        match decoder.take_faults().first() {
            None => (pictures.len(), Ending::Good),
            Some(&(fault, _)) => (pictures.len().saturating_sub(1), fault.into()),
        }
    };
    catch_unwind(AssertUnwindSafe(run)).unwrap_or((0, Ending::Bad))
}

fn passes(settings: &Settings, pictures: &[&Picture<'_>]) -> bool {
    decode(settings, pictures).1 == Ending::Good
}

/// Whether the first rows decode. Most attempts end here, without memory for a whole picture.
fn begins_well(settings: &Settings, key: &Picture<'_>) -> bool {
    const FIRST_ROWS: usize = 4;
    let height = (FIRST_ROWS as u32) << settings.blocks.tree;
    if settings.size.1 <= height {
        return true;
    }
    let low = Settings {
        size: (settings.size.0, height),
        is_height_known: true,
        ..*settings
    };
    // with wavefronts the header names every row, so that the picture cannot be taken for a lower one
    let tried = if settings.header.has_wavefronts { settings } else { &low };
    match decode_slices(tried, &[&key.slices[..1]], FIRST_ROWS).1 {
        Ending::HasMore => true,
        // of a picture whose height is not known, or of its first slice, that may be all
        Ending::Good | Ending::LacksBlocks => !settings.is_height_known || key.slices.len() > 1,
        Ending::Bad => false,
    }
}

/// Settings for the headers of a key picture that fit, each once for the ways in which its blocks may be read.
fn readings(key: &Picture<'_>, headers: &[HeaderFields]) -> Vec<Rated<(Settings, Option<usize>)>> {
    let Some(head) = SliceHead::new(key) else {
        return Vec::new();
    };
    // the number of a picture is only in the header of those that are no clean start
    let predictions = if key.header.is_idr() {
        vec![Prediction::USUAL]
    } else {
        predictions().into_iter().filter(is_of_key_picture).collect()
    };
    let mut found: Vec<(Settings, Option<usize>)> = Vec::new();
    let mut known = Vec::new();
    for prediction in predictions {
        for &header in headers {
            let settings = Settings {
                header,
                prediction,
                ..USUAL
            };
            let Some((sequence, set)) = parsed_sets(&settings) else {
                continue;
            };
            let Some(segment) = head.parse(&sequence, &set) else {
                continue;
            };
            let Some(slice) = segment.header.filter(|slice| slice.kind == SliceKind::Intra) else {
                continue;
            };
            let has_references = slice.references.count() > 0 && key.header.is_idr();
            let reading = (slice.qp, slice.offsets, segment.data, segment.part_lengths.len());
            if !has_references && !known.contains(&reading) {
                known.push(reading);
                found.push((settings, (key.slices.len() == 1).then_some(segment.part_lengths.len())));
            }
        }
    }
    let mut rated = Vec::new();
    for (of_format, (chroma_format, depth)) in FORMATS {
        for (rating, &(settings, parts)) in (of_format..).zip(&found) {
            let settings = Settings {
                chroma_format,
                depth,
                samples: Samples::of_format(chroma_format),
                ..settings
            };
            rated.push((rating, (settings, parts)));
        }
    }
    rated
}

/// Only the headers of slices are read with these, which do not depend on the rest.
const USUAL: Settings = Settings {
    size: (MAX_WIDTH, MAX_HEIGHT),
    is_height_known: false,
    alignment: WIDTH_STEP,
    chroma_format: 1,
    depth: DEEPEST,
    blocks: USUAL_BLOCKS,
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
    fn of_group(&self, group: Range<usize>, attempts: usize) -> Result<Option<Settings>> {
        let group = self.pictures.get(group).unwrap_or_default();
        let Some(key) = group.first().filter(|_| group.len() >= MIN_PICTURES) else {
            return Ok(None);
        };
        let fitting = self.header_choices(group)?;
        let mut headers: Vec<_> = fitting.iter().map(|&(header, _)| header).collect();
        headers.dedup();
        let bases = self.of_key_picture(key, &headers, attempts)?;
        let fitting = self.different(&fitting, group);
        self.with_prediction(&bases, group, &fitting)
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
            let reading = (choice.0.has_wavefronts, segments);
            if !readings.contains(&reading) {
                readings.push(reading);
                found.push(choice);
            }
        }
        found
    }

    /// Settings with which a key picture decodes to its end, all for the same size.
    fn of_key_picture(&self, key: &Picture<'_>, headers: &[HeaderFields], most: usize) -> Result<Vec<Settings>> {
        let readings = readings(key, headers);
        let blocks = block_settings();
        let bytes: usize = key.slices.iter().map(|slice| slice.len()).sum();
        let uncommon = any_sizes().filter(|_| bytes >= MIN_BYTES_FOR_ANY_SIZE);
        let mut attempts = Vec::new();
        for (rating, (size, alignment)) in common_sizes().into_iter().chain(uncommon) {
            let found = with_blocks(
                &readings,
                &blocks,
                (size, alignment),
                HIGHEST_RATING.saturating_sub(rating),
            );
            attempts.extend(found.map(|(more, settings)| (rating + more, settings)));
        }
        attempts.sort_by_key(|&(rating, _)| rating);
        attempts.truncate(most);
        let is_right = |(_, settings): &Rated<Settings>| {
            begins_well(settings, key) && with_height(*settings, key).is_some_and(|settings| passes(&settings, &[key]))
        };
        let found = first_passing(&attempts, self.threads, self.cancel, is_right)?;
        let Some(found) = found.and_then(|(_, settings)| with_height(settings, key)) else {
            return Ok(Vec::new());
        };
        // other settings of the blocks may fit as well when the picture does not use what they change
        let is_same_format = |settings: &Settings| settings.chroma_format == found.chroma_format;
        let same_size = with_blocks(&readings, &blocks, (found.size, found.alignment), u32::MAX);
        let same_size = same_size.map(|(_, settings)| settings).filter(is_same_format);
        let mut same_size: Vec<_> = same_size.collect();
        same_size.sort_by_key(|settings| settings.depth);
        passing(&same_size, self.threads, self.cancel, |settings| {
            passes(settings, &[key])
        })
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
        for count in ROUNDS {
            let pictures: Vec<_> = group.iter().take(count + 1).collect();
            let next = passing(&candidates, self.threads, self.cancel, |settings| {
                passes(settings, &pictures)
            })?;
            if next.is_empty() {
                break;
            }
            candidates = next;
            candidates.truncate(MAX_CANDIDATES);
        }
        Ok(candidates.first().map(|&settings| with_order(settings, group)))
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

fn with_blocks(
    readings: &[Rated<(Settings, Option<usize>)>],
    blocks: &[Rated<Blocks>],
    (size, alignment): ((u32, u32), u32),
    highest: u32,
) -> impl Iterator<Item = Rated<Settings>> {
    let of_reading = move |&(of_reading, (settings, parts)): &Rated<(Settings, Option<usize>)>| {
        let likely = blocks
            .iter()
            .take_while(move |(rating, _)| of_reading + rating <= highest);
        likely.filter_map(move |&(rating, blocks)| {
            let mut settings = Settings {
                size,
                is_height_known: size.1 != too_tall(size.0),
                alignment,
                blocks,
                ..settings
            };
            // with wavefronts every row but the last one has its length in the header, here when there is a single slice
            if let Some(parts) = parts.filter(|_| settings.header.has_wavefronts) {
                let height = u32::try_from(parts + 1).ok()? << blocks.tree;
                if !settings.is_height_known && height <= too_tall(size.0) {
                    settings.size.1 = height;
                } else if settings.coded_size().1.next_multiple_of(1 << blocks.tree) != height {
                    return None;
                }
            }
            Some((of_reading + rating, settings))
        })
    };
    readings.iter().flat_map(of_reading)
}

/// Finds the height of a picture when it is not known.
fn with_height(settings: Settings, key: &Picture<'_>) -> Option<Settings> {
    if settings.is_height_known {
        return Some(settings);
    }
    let of_rows = |rows: u32| Settings {
        size: (settings.size.0, rows * WIDTH_STEP),
        is_height_known: true,
        ..settings
    };
    if settings.header.has_wavefronts && key.slices.len() == 1 {
        let highest = settings.size.1 / WIDTH_STEP;
        let steps = (1 << settings.blocks.tree) / WIDTH_STEP;
        let mut heights = (highest - steps + 1..=highest).rev().map(of_rows);
        return heights.find(|settings| passes(settings, &[key]));
    }
    let ending = decode_slices(&settings, &[&key.slices[..1]], usize::MAX).1;
    if key.slices.len() > 1 {
        // the header of the second slice tells its place in as many bits as the size of the picture needs
        let is_worth_it = ending == Ending::LacksBlocks;
        let mut heights = (1..settings.size.1 / WIDTH_STEP).map(of_rows).filter(|_| is_worth_it);
        return heights.find(|settings| passes(settings, &[key]));
    }
    // between a picture that is too low and one that is too tall lies the right one
    let (mut low, mut high) = (0, settings.size.1 / WIDTH_STEP);
    while ending == Ending::LacksBlocks && high - low > 1 {
        let middle = u32::midpoint(low, high);
        match decode(&of_rows(middle), &[key]).1 {
            Ending::Good => return Some(of_rows(middle)),
            Ending::LacksBlocks => high = middle,
            Ending::HasMore | Ending::Bad => low = middle,
        }
    }
    None
}

/// Finds parameter sets with which the pictures of the first stream in the data decode.
pub fn guess(data: &[u8], threads: usize, cancel: &Cancel) -> Result<Option<Sets>> {
    let searched = data.get(..SEARCHED_BYTES).unwrap_or(data);
    let search = Search {
        pictures: find_pictures(searched, PICTURES, cancel)?,
        threads,
        cancel,
    };
    let groups = units::groups(&search.pictures);
    for (keys, attempts) in SEARCHES {
        for group in groups.iter().take(keys) {
            let Some(settings) = search.of_group(group.clone(), attempts)? else {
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
