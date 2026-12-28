//! Looks for bursts in what a file calls PCM.

use alloc::{borrow::ToOwned, format, string::String, vec::Vec};
use core::ops::Range;

use super::{HEADER_BYTES, Header, PAUSES, Packed, SWAPPED_PREAMBLE, WORD_BYTES, form_of, header_in_file};
use crate::{
    containers::{
        DETECT_BYTES,
        blocks::BlockFile,
        wav::look::{behind_silence, is_like_pcm, look_bytes},
    },
    error::{Error, Result},
    input::Input,
};

/// Bursts behind the first one that are looked at, and how many of them have to be there.
const LOOK_BURSTS: u64 = 4;
const SURE_BURSTS: usize = 2;
/// Headers that may turn out to be none before the sound is taken for PCM.
const MOST_LOOKS: usize = 64;

/// Of the kinds that are recognized and cannot be read.
fn name_of_unread(number: u16) -> Option<String> {
    match number {
        _ if PAUSES.contains(&number) => None,
        17 => Some("DTS-HD".to_owned()),
        22 => Some("TrueHD".to_owned()),
        _ => Some(format!("sound of the kind {number}")),
    }
}

impl Packed {
    /// `None` for all other sound, which is most of it.
    pub(in crate::containers::wav) fn find(input: &mut Input<'_>, file: &BlockFile) -> Result<Option<Self>> {
        if !is_like_pcm(file.endian, &file.format) {
            return Ok(None);
        }
        let sound = file.start..file.start.saturating_add(file.bytes / WORD_BYTES * WORD_BYTES);
        if input.is_endless() {
            let data = input.up_to(sound.start, DETECT_BYTES)?;
            let is_packed = headers(data).iter().any(|(_, header)| form_of(header.number).is_some());
            return if is_packed {
                Err(Error::unsupported(
                    "sound packed for a digital output, from a stream whose end is not known",
                ))
            } else {
                Ok(None)
            };
        }
        let from = behind_silence(input, sound.clone())?;
        let data = input.up_to(from, look_bytes(from..sound.end))?;
        let found = headers(data);
        for (place, header) in found.iter().take(MOST_LOOKS) {
            let number = header.number;
            // The earlier ones stand in front of a pause or of damage.
            let first = found.iter().find(|(_, header)| header.number == number);
            let first = from + first.map_or(*place, |&(place, _)| place) as u64;
            let place = from + *place as u64;
            if let Some(form) = form_of(number) {
                if is_regular(input, place..sound.end, number, form.distance)? {
                    return Ok(Some(Self { sound, first, form }));
                }
            } else if let Some(name) = name_of_unread(number) {
                let behind = place + HEADER_BYTES as u64;
                let data = input.up_to(behind, look_bytes(behind..sound.end))?;
                let next = headers(data).into_iter().find(|(_, header)| header.number == number);
                if let Some((next, _)) = next
                    && is_regular(input, place..sound.end, number, (HEADER_BYTES + next) as u64)?
                {
                    let error = Error::unsupported(format!("{name} packed for a digital output"));
                    return Err(error.at_offset(place));
                }
            }
        }
        Ok(None)
    }
}

/// The headers in a part of the file that begins with a whole word.
fn headers(data: &[u8]) -> Vec<(usize, Header)> {
    let found = memchr::memmem::find_iter(data, &SWAPPED_PREAMBLE);
    let places = found.filter(|&place| (place as u64).is_multiple_of(WORD_BYTES));
    places
        .filter_map(|place| Some((place, header_in_file(data.get(place..)?)?)))
        .collect()
}

/// Whether others follow the burst at the start of `part`, as far as there is room for them.
fn is_regular(input: &mut Input<'_>, part: Range<u64>, number: u16, distance: u64) -> Result<bool> {
    let (mut possible, mut found) = (0, 0);
    for index in 1..=LOOK_BURSTS {
        let place = part.start + index * distance;
        if place + HEADER_BYTES as u64 > part.end {
            break;
        }
        possible += 1;
        let header = header_in_file(input.up_to(place, HEADER_BYTES)?);
        found += usize::from(header.is_some_and(|header| header.number == number));
    }
    Ok(found >= SURE_BURSTS.min(possible))
}
