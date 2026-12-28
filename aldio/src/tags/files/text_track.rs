//! Chapters of MP4 in a track of text, as QuickTime and iTunes make them.

use std::time::Duration;

use super::boxes::child;
use crate::{
    control::Cancel,
    error::Result,
    input::Input,
    media::Endian,
    tags::{
        Chapter,
        data::Shared,
        mp4::{Atom, parse_atoms},
        text::{from_utf8_or_latin1, from_utf16},
    },
};

pub(super) const TRACK: [u8; 4] = *b"trak";
pub(super) const TRACK_HEADER: [u8; 4] = *b"tkhd";
pub(super) const REFERENCES: [u8; 4] = *b"tref";
pub(super) const CHAPTER_REFERENCE: [u8; 4] = *b"chap";
pub(super) const MEDIA: [u8; 4] = *b"mdia";
pub(super) const MEDIA_HEADER: [u8; 4] = *b"mdhd";
pub(super) const HANDLER: [u8; 4] = *b"hdlr";
pub(super) const MEDIA_INFORMATION: [u8; 4] = *b"minf";
pub(super) const SAMPLE_TABLE: [u8; 4] = *b"stbl";
pub(super) const DURATIONS: [u8; 4] = *b"stts";
pub(super) const SIZES: [u8; 4] = *b"stsz";
pub(super) const CHUNKS: [u8; 4] = *b"stsc";
pub(super) const OFFSETS: [u8; 4] = *b"stco";
pub(super) const LONG_OFFSETS: [u8; 4] = *b"co64";
/// Kinds of tracks whose samples are a length and a text.
pub(super) const TEXT_HANDLERS: [&[u8]; 2] = [b"text", b"sbtl"];
/// Version and flags.
pub(super) const FULL_BOX_BYTES: usize = 4;
const MAX_CHAPTERS: usize = 1 << 14;

struct Sample {
    offset: u64,
    size: u32,
    start: u64,
    duration: u32,
}

/// Chapters of the first track of text that another track names. Broken tables give none.
pub(super) fn read_chapters(movie: &[Atom], input: &mut Input<'_>) -> Result<Vec<Chapter>> {
    let cancel = input.control().cancel.clone();
    let mut tracks = Vec::new();
    let mut wanted = Vec::new();
    for atom in movie.iter().filter(|atom| atom.kind == TRACK) {
        cancel.check()?;
        let Some(track) = parse_atoms(&atom.body.joined(&cancel)?) else {
            continue;
        };
        if let Some(references) = inside(&track, REFERENCES, &cancel)? {
            wanted.extend(referenced(&references, &cancel)?);
        }
        tracks.push(track);
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    for track in &tracks {
        cancel.check()?;
        let header = body_of(track, TRACK_HEADER, &cancel)?;
        if !header
            .and_then(|header| track_id(header.bytes()))
            .is_some_and(|id| wanted.contains(&id))
        {
            continue;
        }
        let Some((time_scale, samples)) = samples_of(track, &cancel)? else {
            continue;
        };
        let mut chapters = Vec::new();
        for sample in &samples {
            let title = title_of(input.up_to(sample.offset, sample.size as usize)?);
            // Time without a chapter is filled with empty texts.
            if title.is_empty() {
                continue;
            }
            let time = |ticks| time_of(ticks, time_scale);
            chapters.push(Chapter {
                start: time(sample.start),
                end: (sample.duration > 0).then(|| time(sample.start.saturating_add(sample.duration.into()))),
                title,
            });
        }
        if !chapters.is_empty() {
            return Ok(chapters);
        }
    }
    Ok(Vec::new())
}

/// Numbers of the tracks with chapters that a track names.
pub(super) fn referenced(references: &[Atom], cancel: &Cancel) -> Result<Vec<u32>> {
    let ids = body_of(references, CHAPTER_REFERENCE, cancel)?;
    let ids = ids.as_ref().map(Shared::bytes).unwrap_or_default().as_chunks().0;
    Ok(ids
        .iter()
        .take(MAX_CHAPTERS)
        .map(|&id| u32::from_be_bytes(id))
        .collect())
}

/// What a track contains.
pub(super) fn handler_of(track: &[Atom], cancel: &Cancel) -> Result<Option<[u8; 4]>> {
    let Some(media) = inside(track, MEDIA, cancel)? else {
        return Ok(None);
    };
    kind_of(&media, cancel)
}

fn kind_of(media: &[Atom], cancel: &Cancel) -> Result<Option<[u8; 4]>> {
    const HANDLER_KIND: usize = 8;
    let handler = body_of(media, HANDLER, cancel)?;
    Ok(handler.and_then(|handler| handler.bytes().get(HANDLER_KIND..)?.first_chunk().copied()))
}

pub(super) fn body_of(atoms: &[Atom], kind: [u8; 4], cancel: &Cancel) -> Result<Option<Shared>> {
    child(atoms, kind).map(|atom| atom.body.joined(cancel)).transpose()
}

fn inside(atoms: &[Atom], kind: [u8; 4], cancel: &Cancel) -> Result<Option<Vec<Atom>>> {
    Ok(body_of(atoms, kind, cancel)?.and_then(|body| parse_atoms(&body)))
}

pub(super) fn number_at(data: &[u8], place: usize) -> Option<u32> {
    data.get(place..)?
        .first_chunk()
        .map(|&number| u32::from_be_bytes(number))
}

/// Place of the field behind both times of a header, which are longer in the second version.
pub(super) fn behind_times(header: &[u8]) -> usize {
    const TIMES_BYTES: usize = 8;
    const LONG_TIMES_BYTES: usize = 16;
    FULL_BOX_BYTES
        + if header.first() == Some(&1) {
            LONG_TIMES_BYTES
        } else {
            TIMES_BYTES
        }
}

pub(super) fn track_id(header: &[u8]) -> Option<u32> {
    number_at(header, behind_times(header))
}

fn time_of(ticks: u64, time_scale: u32) -> Duration {
    const NANOSECONDS: u128 = 1_000_000_000;
    let time = u128::from(ticks) * NANOSECONDS / u128::from(time_scale.max(1));
    Duration::from_nanos(u64::try_from(time).unwrap_or(u64::MAX))
}

/// Ticks of a second and all samples of a track of text, `None` for other tracks and broken ones.
fn samples_of(track: &[Atom], cancel: &Cancel) -> Result<Option<(u32, Vec<Sample>)>> {
    let Some(media) = inside(track, MEDIA, cancel)? else {
        return Ok(None);
    };
    let is_text = kind_of(&media, cancel)?.is_some_and(|kind| TEXT_HANDLERS.contains(&&kind[..]));
    let header = body_of(&media, MEDIA_HEADER, cancel)?;
    let time_scale = header.and_then(|header| number_at(header.bytes(), behind_times(header.bytes())));
    let (true, Some(time_scale @ 1..)) = (is_text, time_scale) else {
        return Ok(None);
    };
    let Some(information) = inside(&media, MEDIA_INFORMATION, cancel)? else {
        return Ok(None);
    };
    let Some(table) = inside(&information, SAMPLE_TABLE, cancel)? else {
        return Ok(None);
    };
    let read = |kind| body_of(&table, kind, cancel);
    let (Some(durations), Some(sizes), Some(chunks)) = (read(DURATIONS)?, read(SIZES)?, read(CHUNKS)?) else {
        return Ok(None);
    };
    let offsets = match (read(OFFSETS)?, read(LONG_OFFSETS)?) {
        (Some(offsets), _) => Offsets::Short(offsets),
        (None, Some(offsets)) => Offsets::Long(offsets),
        (None, None) => return Ok(None),
    };
    let samples = place_samples(durations.bytes(), sizes.bytes(), chunks.bytes(), &offsets, cancel)?;
    Ok(Some((time_scale, samples)))
}

enum Offsets {
    Short(Shared),
    Long(Shared),
}

impl Offsets {
    fn get(&self, index: usize) -> Option<u64> {
        match self {
            Self::Short(table) => entries::<4>(table.bytes())
                .get(index)
                .map(|&offset| u32::from_be_bytes(offset).into()),
            Self::Long(table) => entries::<8>(table.bytes())
                .get(index)
                .map(|&offset| u64::from_be_bytes(offset)),
        }
    }
}

/// Entries of a table behind its version, flags and their number, as far as they are there.
fn entries<const N: usize>(table: &[u8]) -> &[[u8; N]] {
    const FIXED_BYTES: usize = FULL_BOX_BYTES + 4;
    let count = number_at(table, FULL_BOX_BYTES).unwrap_or(0) as usize;
    let entries = table.get(FIXED_BYTES..).unwrap_or_default().as_chunks().0;
    entries.get(..count).unwrap_or(entries)
}

/// The two numbers at the start of an entry.
fn pair<const N: usize>(entry: &[u8; N]) -> (u32, u32) {
    (number_at(entry, 0).unwrap_or(0), number_at(entry, 4).unwrap_or(0))
}

/// Ends where one of the tables does.
fn place_samples(
    durations: &[u8],
    sizes: &[u8],
    chunks: &[u8],
    offsets: &Offsets,
    cancel: &Cancel,
) -> Result<Vec<Sample>> {
    const SIZES_AT: usize = FULL_BOX_BYTES + 8;
    let same_size = number_at(sizes, FULL_BOX_BYTES).unwrap_or(0);
    let count = number_at(sizes, FULL_BOX_BYTES + 4).unwrap_or(0) as usize;
    let sizes = sizes.get(SIZES_AT..).unwrap_or_default().as_chunks::<4>().0;
    let mut durations = entries::<8>(durations).iter().map(pair);
    let (mut same_left, mut duration) = (0, 0);
    let mut runs = entries::<12>(chunks).iter().map(pair).peekable();
    let mut samples_per_chunk = 0;
    let mut start = 0_u64;
    let mut samples = Vec::new();
    for index in 0.. {
        cancel.check_step(index)?;
        let Some(mut offset) = offsets.get(index) else {
            break;
        };
        while let Some((_, per_chunk)) = runs.next_if(|&(first, _)| first as usize <= index + 1) {
            samples_per_chunk = per_chunk;
        }
        for _ in 0..samples_per_chunk {
            if samples.len() >= count.min(MAX_CHAPTERS) {
                return Ok(samples);
            }
            let size = match same_size {
                0 => sizes.get(samples.len()).map(|&size| u32::from_be_bytes(size)),
                size => Some(size),
            };
            let Some(size) = size else {
                return Ok(samples);
            };
            while same_left == 0 {
                let Some(next) = durations.next() else {
                    return Ok(samples);
                };
                (same_left, duration) = next;
            }
            same_left -= 1;
            samples.push(Sample {
                offset,
                size: size.min(MAX_SAMPLE_BYTES),
                start,
                duration,
            });
            start = start.saturating_add(duration.into());
            offset = offset.saturating_add(size.into());
        }
    }
    Ok(samples)
}

/// The length in front of a text has 16 bits.
const MAX_SAMPLE_BYTES: u32 = 2 + u16::MAX as u32;

/// A length and the text; what follows tells its style and encoding.
fn title_of(sample: &[u8]) -> String {
    let Some((&len, text)) = sample.split_first_chunk() else {
        return String::new();
    };
    let text = text.get(..u16::from_be_bytes(len).into()).unwrap_or(text);
    match text {
        [0xfe, 0xff, text @ ..] => from_utf16(text, Endian::Big),
        [0xff, 0xfe, text @ ..] => from_utf16(text, Endian::Little),
        text => from_utf8_or_latin1(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(numbers: &[u32]) -> Vec<u8> {
        numbers.iter().flat_map(|number| number.to_be_bytes()).collect()
    }

    fn placed(chunks: &[u32], count: u32) -> Vec<(u64, u32, u64)> {
        let offsets = Offsets::Short(table(&[0, 2, 100, 500]).into());
        let samples = place_samples(
            &table(&[0, 2, 2, 10, 5, 20]),
            &table(&[0, 0, count, 7, 8, 9]),
            &table(chunks),
            &offsets,
            &Cancel::default(),
        );
        let samples = samples.unwrap().into_iter();
        samples
            .map(|sample| (sample.offset, sample.size, sample.start))
            .collect()
    }

    #[test]
    fn samples_are_found_through_all_tables() {
        let expected = [(100, 7, 0), (107, 8, 10), (500, 9, 20)];
        assert_eq!(placed(&[0, 2, 1, 2, 1, 2, 1, 1], 3), expected);
        assert_eq!(placed(&[0, 1, 1, 2, 1], 2), expected[..2]);
        assert_eq!(placed(&[0, 1, 1, u32::MAX, 1], u32::MAX).len(), 3);
        assert!(placed(&[0, 0], 3).is_empty());
    }

    #[test]
    fn titles_have_a_length_and_sometimes_a_mark() {
        assert_eq!(title_of(b"\0\x03Onerest"), "One");
        assert_eq!(title_of(b"\0\x06\xfe\xff\0H\0i"), "Hi");
        assert_eq!(title_of(b"\0\x09cut"), "cut");
        assert_eq!(title_of(b"\0"), "");
    }
}
