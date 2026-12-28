//! Length of a long program stream from the times at its start, at its end and in some places in between, for lists of songs.

#[cfg(feature = "std")]
use alloc::vec::Vec;
use core::ops::Range;

use super::{Found, find_next, pack_bytes, walk};
#[cfg(feature = "std")]
use crate::containers::described::Beside;
use crate::{containers::described::Measured, error::Result, input::Input};

/// Read at the start and at the end.
const END_BYTES: u64 = 1 << 20;
const PLACES: u64 = 6;
/// Read in each place between them.
const PLACE_BYTES: u64 = 1 << 18;
const HEADER_BYTES: usize = 14;
/// The times of DVDs begin anew with some scenes. The share of the sound in the places then promises far more of it than the times do.
const LEAST_SHARE: f64 = 0.7;

/// The first pack in a part of the file.
fn find_pack(input: &mut Input<'_>, part: &Range<u64>) -> Result<Option<u64>> {
    let mut offset = part.start;
    while let Some(place) = find_next(input, offset)?.filter(|&place| place < part.end) {
        if pack_bytes(input.up_to(place, HEADER_BYTES)?).is_some() {
            return Ok(Some(place));
        }
        offset = place + 1;
    }
    Ok(None)
}

/// The start of a stream with the length of all of it.
pub(super) struct Part {
    pub(super) found: Found,
    pub(super) seconds: f64,
    pub(super) bytes: u64,
}

pub(super) struct Estimate {
    pub(super) first: Part,
    /// The other streams of sound in the start of the file.
    #[cfg(feature = "std")]
    pub(super) others: Vec<Part>,
}

/// Adds what the streams beside the first one have in a place.
#[cfg(feature = "std")]
fn add_others(others: &mut [(Found, Beside)], place: &Found) {
    for (known, beside) in others {
        let is_same = |other: &&Found| known.sound.is_some_and(|(id, _)| other.has(id));
        if let Some(found) = place.others.iter().find(is_same) {
            beside.add(&found.units, found.size);
        }
    }
}

/// `None` when the file has to be counted.
pub(super) fn estimate(input: &mut Input<'_>, start: u64) -> Result<Option<Estimate>> {
    let end = input.size();
    let len = end.saturating_sub(start);
    if !input.may_estimate(len) {
        return Ok(None);
    }
    #[cfg_attr(not(feature = "std"), expect(unused_mut, reason = "only the first stream is read"))]
    let mut head = walk(input, Found::default(), start..start + END_BYTES)?;
    let Some(sound) = head.sound.filter(|(_, kind)| kind.is_known()) else {
        return Ok(None);
    };
    let mut measured = Measured::default();
    if !head.problems.is_empty() || head.units.is_empty() || !measured.add(&head.units, head.size) {
        return Ok(None);
    }
    #[cfg(feature = "std")]
    let mut others: Vec<_> = head
        .take_others()
        .into_iter()
        .map(|other| {
            let mut beside = Beside::default();
            beside.add(&other.units, other.size);
            (other, beside)
        })
        .collect();
    let between = (1..=PLACES).map(|place| {
        let from = start + len / (PLACES + 1) * place;
        from..from + PLACE_BYTES
    });
    let last = end.saturating_sub(END_BYTES).max(start)..end;
    let (mut sound_bytes, mut seen_bytes) = (head.size, END_BYTES);
    for part in between.chain([last]) {
        let is_last = part.end == end;
        let Some(first) = find_pack(input, &part)? else {
            return Ok(None);
        };
        let place = Found {
            sound: Some(sound),
            ..Found::default()
        };
        let found = walk(input, place, first..part.end)?;
        let has_end = !is_last || !found.units.is_empty();
        if found.sound != Some(sound)
            || !found.problems.is_empty()
            || !has_end
            || !measured.add(&found.units, found.size)
        {
            return Ok(None);
        }
        #[cfg(feature = "std")]
        add_others(&mut others, &found);
        sound_bytes += found.size;
        seen_bytes += part.end - first;
    }
    let Some((seconds, bytes_per_second)) = measured.finish() else {
        return Ok(None);
    };
    let promised = sound_bytes as f64 / seen_bytes as f64 * len as f64;
    let bytes = seconds * bytes_per_second;
    if bytes < promised * LEAST_SHARE {
        return Ok(None);
    }
    Ok(Some(Estimate {
        first: Part {
            found: head,
            seconds,
            bytes: bytes as u64,
        },
        #[cfg(feature = "std")]
        others: others
            .into_iter()
            .filter_map(|(found, beside)| {
                let (seconds, bytes) = beside.finish(seconds)?;
                Some(Part { found, seconds, bytes })
            })
            .collect(),
    }))
}
