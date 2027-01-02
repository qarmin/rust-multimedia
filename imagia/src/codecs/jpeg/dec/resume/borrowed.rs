//! Files that lost their tables and their size, read with those of another picture of the same camera. The end of the data belongs to the end of the picture, so everything is counted from there.

use super::{
    super::{Coefficients, Damage, read_coefficients_with, read_header},
    Chain, Chains, EOI, Layout, Mcus, Opened, SOI,
    edges::Edges,
    longest_by_far, opened, place, resumed, scan_of, seams,
};
use crate::{Limits, prelude::*};

const SOS: u8 = 0xDA;
const APP2: u8 = 0xE2;
const COM: u8 = 0xFE;
const SOF: core::ops::RangeInclusive<u8> = 0xC0..=0xC2;
const RST0: u8 = 0xD0;
const RESTART_NUMBERS: usize = 8;
const ICC_NAME: &[u8] = b"ICC_PROFILE\0";
/// JFIF and Adobe, which say how the colours are stored.
const COLOUR_SEGMENTS: [u8; 2] = [0xE0, 0xEE];

const LEAST_ROWS: usize = 2;
/// Neighbouring rows differ at most by this share of what rows at a wrong distance differ by.
const MOST_DIFFERENCE: f32 = 0.95;
/// The same compared with the best other length of a row, as slopes over the picture move the least difference a bit.
const MOST_OF_BEST: f32 = 1.05;
const MOST_COMPARED: usize = 1 << 15;
/// Noise that is read as data comes to a fault within so many MCUs.
const NOISE_MCUS: usize = 96;

pub(in crate::codecs::jpeg) struct Borrowed {
    /// Everything in front of the data, without what only the other picture is described by.
    pub header: Vec<u8>,
    pub coefficients: Coefficients,
    /// How much neighbouring rows differ, 1 for rows that have nothing in common.
    difference: f32,
}

/// The picture of `damaged`; `None` when its data does not fit to the tables and the size of `reference`, also not when that one is turned.
pub(in crate::codecs::jpeg) fn borrowed(damaged: &[u8], reference: &[u8], limits: &Limits) -> Option<Borrowed> {
    let (.., scan) = read_header(reference, false, None).ok()?;
    let header = header_of(&reference[..scan.start])?;
    let turned = turned(&header);
    [Some(header), turned]
        .into_iter()
        .flatten()
        .filter_map(|header| with_header(damaged, header, limits))
        .min_by(|a, b| a.difference.total_cmp(&b.difference))
}

/// The marker and the place of every segment up to the scan.
fn segments(header: &[u8]) -> Vec<(u8, core::ops::Range<usize>)> {
    let mut found = Vec::new();
    let mut at = 2;
    while let Some(&[0xFF, marker, high, low]) = header.get(at..at + 4) {
        if marker == 0xFF {
            at += 1;
            continue;
        }
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low])).max(2);
        if end > header.len() {
            break;
        }
        found.push((marker, at..end));
        at = end;
    }
    found
}

/// Times, places, previews and comments of the other picture are left out.
fn header_of(header: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xFF, SOI];
    for (marker, place) in segments(header) {
        let segment = &header[place];
        let is_kept = match marker {
            APP2 => segment[4..].starts_with(ICC_NAME),
            COM => false,
            0xE0..=0xEF => COLOUR_SEGMENTS.contains(&marker),
            _ => true,
        };
        if is_kept {
            out.extend_from_slice(segment);
        }
        if marker == SOS {
            return Some(out);
        }
    }
    None
}

/// The header of a picture with width and height exchanged.
fn turned(header: &[u8]) -> Option<Vec<u8>> {
    /// Behind the marker, the length and the precision.
    const SIDES: usize = 5;
    let (_, place) = segments(header).into_iter().find(|(marker, _)| SOF.contains(marker))?;
    let mut out = header.to_vec();
    let sides = out.get_mut(place.start + SIDES..place.start + SIDES + 4)?;
    if sides[..2] == sides[2..] {
        return None;
    }
    sides.rotate_left(2);
    Some(out)
}

/// The data behind the header of the scan when that is left, of several the longest one: a preview has a scan as well.
fn known_start<'a>(damaged: &'a [u8], header: &[u8]) -> Option<&'a [u8]> {
    let (_, scan) = segments(header).into_iter().find(|&(marker, _)| marker == SOS)?;
    let scan = &header[scan];
    let mut starts: Vec<usize> = Vec::new();
    let mut from = 0;
    while let Some(at) = damaged[from..].windows(scan.len()).position(|bytes| bytes == scan) {
        from += at + scan.len();
        starts.push(from);
    }
    let len_to = |(n, &start): (usize, &usize)| starts.get(n + 1).unwrap_or(&damaged.len()) - start;
    let longest = starts
        .iter()
        .enumerate()
        .max_by_key(|&(n, start)| len_to((n, start)))
        .map(|(_, &start)| start)?;
    Some(&damaged[longest..])
}

fn with_header(damaged: &[u8], header: Vec<u8>, limits: &Limits) -> Option<Borrowed> {
    let file = |data: &[u8]| [&header[..], data].concat();
    let (frame, _, scan) = read_header(&header, false, None).ok()?;
    limits
        .check(frame.width as u32, frame.height as u32, frame.comps.len(), 2)
        .ok()?;
    let Opened {
        mut coefficients,
        layout,
        ..
    } = opened(&file(&[0xFF, EOI]), limits)?;
    let total = layout.mcus_x * layout.mcus_y;
    let known = known_start(damaged, &header);
    if scan.restart_interval > 0 {
        let intervals = total.div_ceil(scan.restart_interval);
        let (data, missing) = from_restart(known.unwrap_or(damaged), intervals)?;
        let data = known.filter(|_| missing == 1).unwrap_or(&data);
        let first = if known.is_some() {
            0
        } else {
            missing * scan.restart_interval
        };
        let coefficients = read_coefficients_with(&file(data), limits, Damage::Keep).ok()?;
        return checked(header, coefficients, first, Evidence::Count);
    }
    if let Some(data) = known {
        let file = file(data);
        let evidence = first_chain(data, &layout)?;
        let coefficients =
            resumed(&file, limits).or_else(|| read_coefficients_with(&file, limits, Damage::Keep).ok())?;
        return checked(header, coefficients, 0, evidence);
    }
    let (mcus, chain) = last_chain(damaged, &layout, &coefficients)?;
    place::place_at_end(&layout, &mcus, chain, &mut coefficients);
    checked(header, coefficients, total - chain.count, Evidence::Rows)
}

/// The data from the first restart marker on, with empty intervals for those in front of it, and how many these are.
fn from_restart(damaged: &[u8], intervals: usize) -> Option<(Vec<u8>, usize)> {
    let is_restart = |byte: u8| (RST0..SOI).contains(&byte);
    let end = super::end_of_scan(damaged, 0)?;
    let mut markers: Vec<(usize, usize)> = Vec::new();
    for at in 0..end {
        if damaged[at] != 0xFF || !is_restart(damaged[at + 1]) {
            continue;
        }
        let number = usize::from(damaged[at + 1] - RST0);
        let follows = markers
            .last()
            .is_some_and(|&(_, last)| (last + 1) % RESTART_NUMBERS == number);
        if !follows {
            markers.clear();
        }
        markers.push((at, number));
    }
    let &(start, number) = markers.first()?;
    let missing = intervals.checked_sub(markers.len())?;
    // the marker in front of interval `n` has the number `n - 1`
    if missing == 0 || (missing - 1) % RESTART_NUMBERS != number {
        return None;
    }
    let mut data = Vec::with_capacity(damaged.len() - start + 2 * missing);
    for n in 0..missing - 1 {
        data.extend_from_slice(&[0xFF, RST0 + (n % RESTART_NUMBERS) as u8]);
    }
    data.extend_from_slice(&damaged[start..end + 2]);
    Some((data, missing))
}

/// What the MCUs in front of the first fault say about the size; `None` when the tables or the size are wrong.
fn first_chain(data: &[u8], layout: &Layout) -> Option<Evidence> {
    let (scan, _) = scan_of(data, 0, layout);
    let total = layout.mcus_x * layout.mcus_y;
    let mut chains = Chains::new(&scan, layout);
    let end = scan
        .unreadable
        .first()
        .map_or_else(|| chains.limit(), |&(from, _)| from * 8);
    let (chain, stop) = chains.read(0, end, 2 * total);
    // the last byte is filled up with ones
    let is_all = scan.has_end && stop + 8 > chains.limit();
    match chain.count {
        count if count == total => Some(Evidence::Count),
        count if is_all || count < layout.mcus_x => None,
        _ => Some(Evidence::Rows),
    }
}

/// The MCUs that end with the data, without noise in front of them.
fn last_chain(damaged: &[u8], layout: &Layout, coefficients: &Coefficients) -> Option<(Mcus, Chain)> {
    let total = layout.mcus_x * layout.mcus_y;
    let (mut scan, flat) = scan_of(damaged, 0, layout);
    scan.exclude(longest_by_far(&flat).into_iter().collect());
    if !scan.has_end {
        return None;
    }
    let (mcus, chains) = Chains::read_all(&scan, layout, 2 * total);
    let edges = Edges::new(layout, &mcus, coefficients);
    let whole = chains.last()?;
    let last = seams::split(&edges, *whole, layout.mcus_x)
        .into_iter()
        .take_while(|part| part.first <= whole.first + NOISE_MCUS)
        .last()
        .map(|part| Chain {
            first: part.first,
            count: whole.first + whole.count - part.first,
        })?;
    let count = last.count.min(total);
    let chain = Chain {
        first: last.first + last.count - count,
        count,
    };
    (count >= LEAST_ROWS * layout.mcus_x).then_some((mcus, chain))
}

/// What tells that the size is right.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Evidence {
    /// The number of MCUs, or that of the restart markers.
    Count,
    /// Nothing but the picture itself.
    Rows,
}

/// Whether the rows of the picture from the MCU `first` on resemble each other, which they do not with a wrong width.
fn checked(header: Vec<u8>, coefficients: Coefficients, first: usize, evidence: Evidence) -> Option<Borrowed> {
    let luma = &coefficients.comps[0];
    let (mcus_x, mcus_y) = (luma.blocks_w / luma.h, luma.blocks_h / luma.v);
    let levels: Vec<i32> = (first..mcus_x * mcus_y)
        .map(|mcu| {
            let (y, x) = (mcu / mcus_x, mcu % mcus_x);
            i32::from(luma.blocks[y * luma.v * luma.blocks_w + x * luma.h][0])
        })
        .collect();
    if levels.len() < LEAST_ROWS * mcus_x {
        return None;
    }
    let difference_at = |distance: usize| -> f32 {
        let pairs = levels.iter().zip(levels.iter().skip(distance));
        let (sum, count) = pairs
            .step_by(levels.len().div_ceil(MOST_COMPARED))
            .fold((0, 0), |(sum, count), (a, b)| {
                (sum + i64::from(a.abs_diff(*b)), count + 1)
            });
        sum as f32 / count.max(1) as f32
    };
    let others: Vec<f32> = (mcus_x / 3 + 1..levels.len().min(mcus_x * 2))
        .filter(|&distance| distance != mcus_x)
        .map(difference_at)
        .collect();
    let usual = others.iter().sum::<f32>() / others.len().max(1) as f32;
    let best = others.iter().copied().fold(f32::MAX, f32::min);
    let own = difference_at(mcus_x);
    let is_least = own <= best * MOST_OF_BEST;
    let difference = own / usual.max(1.0);
    let is_right = evidence == Evidence::Count || is_least && difference < MOST_DIFFERENCE;
    is_right.then_some(Borrowed {
        header,
        coefficients,
        difference,
    })
}
