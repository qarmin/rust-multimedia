//! Boxes that describe the sound anew. Everything that is still right is copied.

use std::ops::Range;

use super::{boxes::Kind, movie::Edit};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
};

/// A piece of sound in the new file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place {
    pub(crate) offset: u64,
    pub(crate) bytes: u32,
    /// In ticks.
    pub(crate) duration: u32,
}

/// Sound that is one piece of equal blocks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Blocks {
    pub(crate) offset: u64,
    pub(crate) count: u64,
    pub(crate) bytes: u32,
    /// What the tables count: samples of this size, so many in every block.
    pub(crate) sample_bytes: u32,
    pub(crate) samples: u32,
    /// In ticks.
    pub(crate) sample_duration: u32,
}

#[derive(Debug)]
pub(crate) enum Layout {
    Places(Vec<Place>),
    Blocks(Blocks),
}

impl Layout {
    fn duration(&self) -> u64 {
        match self {
            Self::Places(places) => places.iter().map(|place| u64::from(place.duration)).sum(),
            Self::Blocks(blocks) => {
                blocks.count.saturating_mul(u64::from(blocks.samples)) * u64::from(blocks.sample_duration)
            }
        }
    }

    fn samples(&self) -> u64 {
        match self {
            Self::Places(places) => places.len() as u64,
            Self::Blocks(blocks) => blocks.count.saturating_mul(u64::from(blocks.samples)),
        }
    }
}

/// A track of sound with new tables.
#[derive(Debug)]
pub(crate) struct NewSound {
    /// Where the body of its box begins in the old file.
    pub(crate) place: u64,
    pub(crate) layout: Layout,
    /// Ticks in a second.
    pub(crate) time_rate: u32,
    /// `None` when the old one still counts.
    pub(crate) edit: Option<Edit>,
    /// Bytes of the description of the codec and what takes their place.
    pub(crate) config: Option<(Vec<u8>, Vec<u8>)>,
    /// Takes the place of the whole description of the codec.
    pub(crate) entry: Option<Vec<u8>>,
}

const HEADER_BYTES: usize = 8;
const LONG_HEADER_BYTES: usize = 16;
/// Pieces that lie together are told apart from the next ones after this many.
const CHUNK_PLACES: u32 = 32;
const CHUNK_BYTES: u32 = 1 << 14;
/// Longer descriptions are damage.
const MOST_MOVIE_BYTES: u64 = 1 << 28;
/// Ticks in a second for whole files that are described anew.
const MOVIE_RATE: u32 = 1000;
/// Chapters as Nero writes them, with times of the old file.
const CHAPTERS: &Kind = b"chpl";

pub(crate) fn boxed(kind: Kind, parts: &[&[u8]]) -> Vec<u8> {
    let len = HEADER_BYTES + parts.iter().map(|part| part.len()).sum::<usize>();
    let mut out = Vec::with_capacity(len);
    out.extend((len as u32).to_be_bytes());
    out.extend(kind);
    for part in parts {
        out.extend(*part);
    }
    out
}

/// The start of a box that is too long to be kept in memory.
pub(crate) fn header(kind: Kind, body_bytes: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if let Ok(len) = u32::try_from(body_bytes.saturating_add(HEADER_BYTES as u64)) {
        out.extend(len.to_be_bytes());
        out.extend(kind);
    } else {
        out.extend(1_u32.to_be_bytes());
        out.extend(kind);
        out.extend(body_bytes.saturating_add(LONG_HEADER_BYTES as u64).to_be_bytes());
    }
    out
}

/// The same with a size that can be written later.
#[cfg(feature = "cut")]
pub(crate) fn long_header(kind: Kind, body_bytes: u64) -> Vec<u8> {
    [
        &words([1])[..],
        &kind,
        &(body_bytes + LONG_HEADER_BYTES as u64).to_be_bytes(),
    ]
    .concat()
}

/// Numbers of 32 bits one behind the other, as most boxes have them.
fn words(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_be_bytes).collect()
}

/// The same for lists with an entry for every packet.
fn many_words(cancel: &Cancel, words: impl Iterator<Item = u32>) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(words.size_hint().0 * size_of::<u32>());
    for (index, word) in words.enumerate() {
        cancel.check_step(index)?;
        out.extend(word.to_be_bytes());
    }
    Ok(out)
}

fn parts(mut data: &[u8]) -> Vec<(Kind, &[u8])> {
    let mut found = Vec::new();
    while let Some((&[s0, s1, s2, s3, kind @ ..], rest)) = data.split_first_chunk::<HEADER_BYTES>() {
        let (header, len) = match u32::from_be_bytes([s0, s1, s2, s3]) {
            0 => (HEADER_BYTES, data.len()),
            1 => {
                let len = rest.first_chunk().map_or(0, |len| u64::from_be_bytes(*len));
                (LONG_HEADER_BYTES, usize::try_from(len).unwrap_or(0))
            }
            len => (HEADER_BYTES, len as usize),
        };
        let Some(body) = data.get(header..len.min(data.len())) else {
            break;
        };
        found.push((kind, body));
        data = data.get(len..).unwrap_or_default();
    }
    found
}

/// The box `moov` of the old file with new tables for its sound. `moved` tells the new place of an old one, for the other tracks. Without it only the tracks of `sounds` stay, and times are as exact as those of the first one.
pub(crate) fn rewrite_movie(
    input: &mut Input<'_>,
    movie: &Range<u64>,
    sounds: &[NewSound],
    moved: Option<&dyn Fn(u64) -> u64>,
) -> Result<Vec<u8>> {
    let len = movie.end - movie.start;
    if len > MOST_MOVIE_BYTES {
        return Err(Error::limit("the description of the sound", MOST_MOVIE_BYTES));
    }
    let cancel = &input.control().cancel.clone();
    let data = input.exactly(movie.start, len as usize, "the description of the sound")?;
    let children = parts(data);
    let tracks = children.iter().filter(|(kind, _)| kind == b"trak").count();
    let header = children.iter().find(|(kind, _)| kind == b"mvhd").map(|&(_, body)| body);
    let new_rate = sounds.first().filter(|_| moved.is_none()).map(|sound| sound.time_rate);
    let movie_rate = new_rate.unwrap_or_else(|| header.map_or(MOVIE_RATE, time_rate));
    let place_of = |body: &[u8]| movie.start + (body.as_ptr().addr() - data.as_ptr().addr()) as u64;
    let mut out = Vec::new();
    for (kind, body) in children {
        match &kind {
            b"mvhd" => {
                let only = sounds
                    .first()
                    .filter(|sound| (tracks == 1 || moved.is_none()) && sound.edit.is_some());
                let duration = only.map(|sound| played(sound, movie_rate));
                let mut body = with_duration(body, 1, duration);
                if let Some(rate) = new_rate {
                    set_time_rate(&mut body, rate);
                }
                out.extend(boxed(kind, &[&body]));
            }
            b"trak" => {
                let place = place_of(body);
                let track = match sounds.iter().find(|sound| sound.place == place) {
                    Some(sound) => sound_track(body, sound, (movie_rate, moved.is_none()), cancel)?,
                    None => match moved {
                        Some(moved) => other_track(body, moved, cancel)?,
                        None => continue,
                    },
                };
                out.extend(boxed(kind, &[&track]));
            }
            // Fragments became tables.
            b"mvex" => {}
            b"udta" if moved.is_none() => {
                let kept = parts(body).into_iter().filter(|(kind, _)| kind != CHAPTERS);
                let kept: Vec<_> = kept.flat_map(|(kind, body)| boxed(kind, &[body])).collect();
                out.extend(boxed(kind, &[&kept]));
            }
            _ => out.extend(boxed(kind, &[body])),
        }
    }
    Ok(boxed(*b"moov", &[&out]))
}

/// Place of the ticks in a second in `mvhd`.
fn place_of_rate(header: &[u8]) -> usize {
    if header.first() == Some(&1) { 20 } else { 12 }
}

fn set_time_rate(header: &mut [u8], rate: u32) {
    let place = place_of_rate(header);
    if let Some(field) = header.get_mut(place..place + size_of::<u32>()) {
        field.copy_from_slice(&rate.to_be_bytes());
    }
}

fn time_rate(header: &[u8]) -> u32 {
    let rate = header.get(place_of_rate(header)..).and_then(|rest| rest.first_chunk());
    rate.map_or(MOVIE_RATE, |rate| u32::from_be_bytes(*rate)).max(1)
}

fn rescale(ticks: u64, from: u32, to: u32) -> u64 {
    (u128::from(ticks) * u128::from(to) / u128::from(from.max(1))) as u64
}

/// Length of what is to be played, in ticks of the movie.
fn played(sound: &NewSound, movie_rate: u32) -> u64 {
    let edit = sound.edit.unwrap_or_default();
    let start = edit.start.max(0);
    let end = edit.end.unwrap_or_else(|| sound.layout.duration().cast_signed());
    rescale(
        end.saturating_sub(start).max(0).unsigned_abs(),
        sound.time_rate,
        movie_rate,
    )
}

/// Replaces the duration in `mvhd`, `mdhd` or `tkhd`, which stands behind two times and `words_between` numbers.
fn with_duration(body: &[u8], words_between: usize, duration: Option<u64>) -> Vec<u8> {
    let mut body = body.to_vec();
    let Some(duration) = duration else {
        return body;
    };
    let is_long = body.first() == Some(&1);
    let place = 4 + if is_long { 16 } else { 8 } + 4 * words_between;
    if is_long {
        if let Some(field) = body.get_mut(place..place + 8) {
            field.copy_from_slice(&duration.to_be_bytes());
        }
    } else if let Some(field) = body.get_mut(place..place + 4) {
        field.copy_from_slice(&u32::try_from(duration).unwrap_or(u32::MAX).to_be_bytes());
    }
    body
}

fn sound_track(body: &[u8], sound: &NewSound, (movie_rate, is_alone): (u32, bool), cancel: &Cancel) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let edits = sound.edit.map(|_| edit_box(sound, movie_rate));
    for (kind, body) in parts(body) {
        match &kind {
            b"tkhd" => {
                let duration = sound.edit.map(|_| played(sound, movie_rate));
                out.extend(boxed(kind, &[&with_duration(body, 2, duration)]));
                out.extend(edits.as_deref().unwrap_or_default());
            }
            b"edts" if edits.is_some() => {}
            // It names other tracks, such as one with chapters.
            b"tref" if is_alone => {}
            b"mdia" => out.extend(boxed(kind, &[&sound_media(body, sound, cancel)?])),
            _ => out.extend(boxed(kind, &[body])),
        }
    }
    Ok(out)
}

fn edit_box(sound: &NewSound, movie_rate: u32) -> Vec<u8> {
    const NORMAL_SPEED: u32 = 1 << 16;
    let edit = sound.edit.unwrap_or_default();
    let mut body = words([1 << 24, 1]);
    body.extend(played(sound, movie_rate).to_be_bytes());
    body.extend(edit.start.max(0).to_be_bytes());
    body.extend(NORMAL_SPEED.to_be_bytes());
    boxed(*b"edts", &[&boxed(*b"elst", &[&body])])
}

fn sound_media(body: &[u8], sound: &NewSound, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (kind, body) in parts(body) {
        match &kind {
            b"mdhd" => {
                let duration = sound.edit.map(|_| sound.layout.duration());
                out.extend(boxed(kind, &[&with_duration(body, 1, duration)]));
            }
            b"minf" | b"stbl" => out.extend(boxed(kind, &[&sound_media(body, sound, cancel)?])),
            b"stsd" => {
                let mut body = body.to_vec();
                if let Some((old, new)) = sound.config.as_ref().filter(|(old, _)| !old.is_empty())
                    && let Some(place) = memchr::memmem::find(&body, old)
                    && let Some(field) = body.get_mut(place..place + new.len())
                {
                    field.copy_from_slice(new);
                }
                if let Some(entry) = &sound.entry {
                    body = [&words([0, 1])[..], entry].concat();
                }
                out.extend(boxed(kind, &[&body]));
                out.extend(sample_tables(&sound.layout, cancel)?);
            }
            // The new ones follow the description of the codec; groups of samples count what may be gone.
            b"stts" | b"stsc" | b"stsz" | b"stz2" | b"stco" | b"co64" | b"stss" | b"sbgp" | b"sgpd" | b"ctts" => {}
            _ => out.extend(boxed(kind, &[body])),
        }
    }
    Ok(out)
}

/// Moves the places of a track that is not sound.
fn other_track(body: &[u8], moved: &dyn Fn(u64) -> u64, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (kind, body) in parts(body) {
        match &kind {
            b"mdia" | b"minf" | b"stbl" => out.extend(boxed(kind, &[&other_track(body, moved, cancel)?])),
            b"stco" => {
                let old = body.get(8..).unwrap_or_default().as_chunks().0;
                let places = old.iter().map(|&old| moved(u64::from(u32::from_be_bytes(old))));
                out.extend(place_box(places, cancel)?);
            }
            b"co64" => {
                let old = body.get(8..).unwrap_or_default().as_chunks().0;
                let places = old.iter().map(|&old| moved(u64::from_be_bytes(old)));
                out.extend(place_box(places, cancel)?);
            }
            _ => out.extend(boxed(kind, &[body])),
        }
    }
    Ok(out)
}

/// Makes `stco`, or `co64` when it has to be.
fn place_box(places: impl Iterator<Item = u64>, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut long = Vec::new();
    let mut furthest = 0;
    for (index, place) in places.enumerate() {
        cancel.check_step(index)?;
        long.push(place);
        furthest = place.max(furthest);
    }
    let count = words([0, long.len() as u32]);
    if u32::try_from(furthest).is_ok() {
        let short = many_words(cancel, long.iter().map(|&place| place as u32))?;
        return Ok(boxed(*b"stco", &[&count, &short]));
    }
    let halves = long.iter().flat_map(|&place| [(place >> 32) as u32, place as u32]);
    Ok(boxed(*b"co64", &[&count, &many_words(cancel, halves)?]))
}

/// The tables `stts`, `stsc`, `stsz` and `stco`.
fn sample_tables(layout: &Layout, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut durations: Vec<[u32; 2]> = Vec::new();
    // First chunk and samples of each, for chunks that differ from the one before.
    let mut groups: Vec<[u32; 3]> = Vec::new();
    let mut chunks = Vec::new();
    let mut add_chunk = |offset: u64, samples: u32| {
        chunks.push(offset);
        if groups.last().is_none_or(|&[_, last, _]| last != samples) {
            groups.push([chunks.len() as u32, samples, 1]);
        }
    };
    let sizes = match layout {
        Layout::Places(places) => {
            let mut chunk: Option<(u64, u32)> = None;
            let mut end = 0;
            for (index, place) in places.iter().enumerate() {
                cancel.check_step(index)?;
                match durations.last_mut() {
                    Some([count, duration]) if *duration == place.duration => *count += 1,
                    _ => durations.push([1, place.duration]),
                }
                match &mut chunk {
                    Some((_, count)) if place.offset == end && *count < CHUNK_PLACES => *count += 1,
                    _ => {
                        if let Some((offset, count)) = chunk.replace((place.offset, 1)) {
                            add_chunk(offset, count);
                        }
                    }
                }
                end = place.offset + u64::from(place.bytes);
            }
            if let Some((offset, count)) = chunk {
                add_chunk(offset, count);
            }
            let start = [0, 0, places.len() as u32];
            let sizes = places.iter().map(|place| place.bytes);
            many_words(cancel, start.into_iter().chain(sizes))?
        }
        Layout::Blocks(blocks) => {
            let together = (CHUNK_BYTES / blocks.bytes.max(1)).max(1);
            let mut left = blocks.count;
            let mut chunk_count = 0;
            let mut offset = blocks.offset;
            while left > 0 {
                cancel.check_step(chunk_count)?;
                chunk_count += 1;
                let count = left.min(u64::from(together));
                add_chunk(offset, count as u32 * blocks.samples);
                offset += count * u64::from(blocks.bytes);
                left -= count;
            }
            let samples = u32::try_from(layout.samples()).unwrap_or(u32::MAX);
            durations.push([samples, blocks.sample_duration]);
            words([0, blocks.sample_bytes, samples])
        }
    };
    let durations_count = durations.len() as u32;
    let groups_count = groups.len() as u32;
    let tables = [
        boxed(
            *b"stts",
            &[
                &words([0, durations_count]),
                &many_words(cancel, durations.into_iter().flatten())?,
            ],
        ),
        boxed(
            *b"stsc",
            &[
                &words([0, groups_count]),
                &many_words(cancel, groups.into_iter().flatten())?,
            ],
        ),
        boxed(*b"stsz", &[&sizes]),
        place_box(chunks.into_iter(), cancel)?,
    ];
    Ok(tables.concat())
}

/// A track that is described without any old one.
#[derive(Debug, Clone)]
pub(crate) struct Description {
    /// The first entry of `stsd` with its header.
    pub(crate) entry: Vec<u8>,
    pub(crate) time_rate: u32,
}

/// A `moov` with one track.
pub(crate) fn new_movie(description: &Description, sound: &NewSound, cancel: &Cancel) -> Result<Vec<u8>> {
    const NORMAL_SPEED: u32 = 1 << 16;
    const FULL_VOLUME: u32 = 1 << 24;
    const ONE: u32 = 1 << 16;
    const LAST_OF_MATRIX: u32 = 1 << 30;
    const MATRIX: [u32; 9] = [ONE, 0, 0, 0, ONE, 0, 0, 0, LAST_OF_MATRIX];
    /// Used, and part of the movie and its preview.
    const TRACK_FLAGS: u32 = 7;
    /// `und`, five bits for each letter.
    const NO_LANGUAGE: u32 = 0x55c4 << 16;
    const IN_THIS_FILE: u32 = 1;
    let duration = u32::try_from(played(sound, MOVIE_RATE)).unwrap_or(u32::MAX);
    let length = u32::try_from(sound.layout.duration()).unwrap_or(u32::MAX);
    let movie_header = words(
        [0, 0, 0, MOVIE_RATE, duration, NORMAL_SPEED, FULL_VOLUME, 0, 0]
            .into_iter()
            .chain(MATRIX)
            .chain([0; 6])
            .chain([2]),
    );
    let track_header = words(
        [TRACK_FLAGS, 0, 0, 1, 0, duration, 0, 0, 0, FULL_VOLUME]
            .into_iter()
            .chain(MATRIX)
            .chain([0; 2]),
    );
    let media_header = words([0, 0, 0, description.time_rate, length, NO_LANGUAGE]);
    let handler = [&words([0, 0])[..], b"soun", &[0; 12], b"SoundHandler\0"].concat();
    let reference = boxed(*b"url ", &[&words([IN_THIS_FILE])]);
    let references = boxed(*b"dref", &[&words([0, 1]), &reference]);
    let entries = boxed(*b"stsd", &[&words([0, 1]), &description.entry]);
    let information = [
        boxed(*b"smhd", &[&words([0, 0])]),
        boxed(*b"dinf", &[&references]),
        boxed(*b"stbl", &[&entries, &sample_tables(&sound.layout, cancel)?]),
    ]
    .concat();
    let media = [
        boxed(*b"mdhd", &[&media_header]),
        boxed(*b"hdlr", &[&handler]),
        boxed(*b"minf", &[&information]),
    ]
    .concat();
    let track = [
        boxed(*b"tkhd", &[&track_header]),
        edit_box(sound, MOVIE_RATE),
        boxed(*b"mdia", &[&media]),
    ]
    .concat();
    let movie = [&boxed(*b"mvhd", &[&movie_header])[..], &boxed(*b"trak", &[&track])];
    Ok(boxed(*b"moov", &movie))
}

/// `ftyp` of a usual M4A.
pub(crate) fn file_type() -> Vec<u8> {
    boxed(*b"ftyp", &[b"M4A ", &[0, 0, 2, 0], b"M4A ", b"isom", b"iso2"])
}

/// Writes how many samples at the start are not to be played into the entry of Opus.
#[cfg(feature = "cut")]
pub(crate) fn set_opus_skip(entry: &mut [u8], samples: u64) {
    /// Behind the name come the version and the number of channels.
    const PLACE: usize = 4 + 2;
    let Some(place) = memchr::memmem::find(entry, b"dOps") else {
        return;
    };
    if let Some(field) = entry.get_mut(place + PLACE..place + PLACE + size_of::<u16>()) {
        field.copy_from_slice(&u16::try_from(samples).unwrap_or(u16::MAX).to_be_bytes());
    }
}

/// Corrects what iTunes writes into a comment, which some players believe more than the edit: samples at both ends that are not to be played, and those that are.
#[cfg(feature = "cut")]
pub(crate) fn correct_gapless(movie: &mut [u8], [start, end]: [u64; 2], played: u64) {
    /// Behind the name and the header of the value comes the text, which begins with a number that means nothing.
    const TEXT: usize = 8 + 16;
    let name = b"iTunSMPB";
    let Some(place) = memchr::memmem::find(movie, name) else {
        return;
    };
    let Some(text) = movie.get_mut(place + TEXT..) else {
        return;
    };
    let mut position = 0;
    for value in [None, Some(start), Some(end), Some(played)] {
        let is_digit = |byte: &u8| byte.is_ascii_hexdigit();
        let rest = text.get(position..).unwrap_or_default();
        position += rest.iter().position(is_digit).unwrap_or(rest.len());
        let rest = text.get_mut(position..).unwrap_or_default();
        let len = rest.iter().position(|byte| !is_digit(byte)).unwrap_or(rest.len());
        position += len;
        if let (Some(value), Some(digits)) = (value, rest.get_mut(..len)) {
            for (index, digit) in digits.iter_mut().rev().enumerate() {
                let nibble = value.checked_shr(4 * index as u32).unwrap_or(0) & 0xf;
                *digit = b"0123456789ABCDEF".get(nibble as usize).copied().unwrap_or(b'0');
            }
        }
    }
}
