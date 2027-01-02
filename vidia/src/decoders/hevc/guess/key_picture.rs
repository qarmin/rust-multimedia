//! Settings with which a key picture decodes to its end.

use super::{
    Ending, Extent, SliceHead, USUAL,
    choices::{
        FORMATS, Forms, Rated, WIDTH_STEP, any_sizes, block_settings, common_sizes, is_of_key_picture, predictions,
        too_tall,
    },
    decode, decode_slices, parsed_sets, passes,
    settings::{Blocks, HeaderFields, Prediction, Samples, Settings},
    units::Picture,
};
use crate::decoders::{
    common::{
        error::Result,
        guessing::{first_passing, passing},
        limits::Cancel,
    },
    hevc::slice_header::SliceKind,
};

/// With less data in a key picture too many wrong sizes seem right, and trying them all takes minutes.
const MIN_BYTES_FOR_ANY_SIZE: usize = 4096;
/// Less likely settings are not tried.
const HIGHEST_RATING: u32 = 4;
const HIGHEST_RATING_OF_ANY_SIZE: u32 = 5;

/// Reads so many rows of tree blocks of the first slice at most.
fn first_slice(settings: &Settings, key: &Picture<'_>, rows: usize) -> Ending {
    decode_slices(settings, &[&key.slices[..1]], Extent { known: 0, rows })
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
    // the header names every part, so that the picture cannot be taken for a lower one
    let tried = if settings.header.has_parts { settings } else { &low };
    match first_slice(tried, key, FIRST_ROWS) {
        Ending::HasMore => true,
        // of a picture whose height is not known, or of its first slice, that may be all
        Ending::Good | Ending::LacksBlocks => !settings.is_height_known || key.slices.len() > 1,
        Ending::Bad => false,
    }
}

/// Settings for the headers of a key picture that fit, each once for the ways in which its blocks may be read.
fn readings(key: &Picture<'_>, headers: &[HeaderFields], forms: Forms) -> Vec<Rated<(Settings, Option<usize>)>> {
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
            for (of_form, (initial_qp, tiles)) in forms.all(depth, settings.header.has_parts) {
                let settings = Settings {
                    chroma_format,
                    depth,
                    initial_qp,
                    tiles,
                    samples: Samples::of_format(chroma_format),
                    ..settings
                };
                rated.push((rating + of_form, (settings, parts)));
            }
        }
    }
    rated
}

/// Settings with which a key picture decodes to its end, all for the same size.
pub(super) fn settings(
    key: &Picture<'_>,
    headers: &[HeaderFields],
    forms: Forms,
    most: usize,
    (threads, cancel): (usize, &Cancel),
) -> Result<Vec<Settings>> {
    let readings = readings(key, headers, forms);
    let blocks = block_settings();
    let bytes: usize = key.slices.iter().map(|slice| slice.len()).sum();
    let uncommon = any_sizes().filter(|_| bytes >= MIN_BYTES_FOR_ANY_SIZE);
    let common = common_sizes().into_iter().map(|size| (size, HIGHEST_RATING));
    let mut attempts = Vec::new();
    for ((rating, size), highest) in common.chain(uncommon.map(|size| (size, HIGHEST_RATING_OF_ANY_SIZE))) {
        let found = with_blocks(&readings, &blocks, size, highest.saturating_sub(rating));
        attempts.extend(found.map(|(more, settings)| (rating + more, settings)));
    }
    attempts.sort_by_key(|&(rating, _)| rating);
    attempts.truncate(most);
    let whole = |settings: &Settings| {
        let settings = begins_well(settings, key).then_some(*settings)?;
        with_height(settings, key).filter(|settings| passes(settings, &[key]))
    };
    let found = first_passing(&attempts, threads, cancel, |(_, settings)| whole(settings).is_some())?;
    let Some(found) = found.and_then(|(_, settings)| whole(&settings)) else {
        return Ok(Vec::new());
    };
    // other settings of the blocks may fit as well when the picture does not use what they change
    let is_same_format = |settings: &Settings| {
        settings.chroma_format == found.chroma_format
            && settings.tiles == found.tiles
            && settings.initial_qp == found.initial_qp
    };
    let same_size = with_blocks(&readings, &blocks, (found.size, found.alignment), u32::MAX);
    let same_size = same_size.map(|(_, settings)| settings).filter(is_same_format);
    let mut same_size: Vec<_> = same_size.collect();
    same_size.sort_by_key(|settings| settings.depth);
    passing(&same_size, threads, cancel, |settings| passes(settings, &[key]))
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
            if let Some(columns) = settings.tile_columns() {
                let is_possible = columns > 1 && parts.is_none_or(|parts| parts + 1 == columns as usize);
                return is_possible.then_some((of_reading + rating, settings));
            }
            // with wavefronts every row but the last one has its length in the header, here when there is a single slice
            if let Some(parts) = parts.filter(|_| settings.has_wavefronts()) {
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
    if settings.has_wavefronts() && key.slices.len() == 1 {
        let highest = settings.size.1 / WIDTH_STEP;
        let steps = (1 << settings.blocks.tree) / WIDTH_STEP;
        let mut heights = (highest - steps + 1..=highest).rev().map(of_rows);
        return heights.find(|settings| passes(settings, &[key]));
    }
    let ending = first_slice(&settings, key, usize::MAX);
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
        match decode(&of_rows(middle), &[key], Extent::ALL) {
            Ending::Good => return Some(of_rows(middle)),
            Ending::LacksBlocks => high = middle,
            Ending::HasMore | Ending::Bad => low = middle,
        }
    }
    None
}
