//! A new track of text with chapters for MP4, which is the only kind that players of Apple show.

use std::time::Duration;

use super::{
    boxes::{child, push_all, put},
    text_track::{
        CHAPTER_REFERENCE, CHUNKS, DURATIONS, HANDLER, LONG_OFFSETS, MEDIA, MEDIA_HEADER, MEDIA_INFORMATION, OFFSETS,
        REFERENCES, SAMPLE_TABLE, SIZES, TEXT_HANDLERS, TRACK, TRACK_HEADER, behind_times, body_of, handler_of,
        number_at, referenced, track_id,
    },
};
use crate::{
    control::Cancel,
    error::Result,
    tags::{
        Chapter,
        data::Parts,
        mp4::{Atom, parse_atoms, push_atom},
    },
};

const MOVIE_HEADER: [u8; 4] = *b"mvhd";
const MEDIA_DATA: [u8; 4] = *b"mdat";
/// Kinds of tracks for which players look for chapters.
const PLAYED_HANDLERS: [&[u8]; 2] = [b"soun", b"vide"];
const TIME_SCALE: u32 = 1000;
/// Follows every text and says that it is UTF-8.
const UTF8_MARK: &[u8; 12] = b"\0\0\0\x0cencd\0\0\x01\0";
/// Neither moved nor scaled; most numbers have 16 bits behind the point and the last one 30.
const MATRIX: [u32; 9] = [1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30];
/// Larger files get offsets of 64 bits, with much room for what is put in front of the texts.
const MOST_WITH_SHORT_OFFSETS: u64 = 1 << 31;

/// A text and how long it is shown, in ticks of [`TIME_SCALE`].
struct Shown<'a> {
    text: &'a str,
    ticks: u32,
}

pub(super) struct NewTextTrack {
    /// Place of the track in the description.
    index: usize,
    header: Vec<u8>,
    edits: Vec<u8>,
    duration: u32,
    /// Tables of the durations, places in chunks and sizes.
    tables: Parts,
    has_long_offsets: bool,
    /// The box with the texts.
    pub(super) texts: Parts,
    texts_bytes: usize,
}

impl NewTextTrack {
    /// Adds the track to a description and names it in the others. `None` when the description is not complete enough.
    pub(super) fn add(
        movie: &mut Vec<Atom>,
        chapters: &[Chapter],
        file_size: u64,
        cancel: &Cancel,
    ) -> Result<Option<Self>> {
        let Some(header) = body_of(movie, MOVIE_HEADER, cancel)? else {
            return Ok(None);
        };
        let mut header = header.bytes().to_vec();
        let Some((time_scale @ 1.., movie_ticks)) = length_of(&header) else {
            return Ok(None);
        };
        let Some(id) = free_id(movie, cancel)? else {
            return Ok(None);
        };
        let Some(next_id) = header.last_chunk_mut::<4>() else {
            return Ok(None);
        };
        *next_id = (id + 1).to_be_bytes();

        let movie_time = rescale(movie_ticks, time_scale, TIME_SCALE);
        let shown = shown(chapters, movie_time);
        let duration = shown.iter().fold(0_u32, |sum, shown| sum.saturating_add(shown.ticks));
        let in_movie = saturate(rescale(duration.into(), TIME_SCALE, time_scale));
        if !name_track(movie, id, cancel)? {
            return Ok(None);
        }
        put(movie, MOVIE_HEADER, header.into());

        let mut data = Parts::default();
        let mut durations = vec![0, shown.len() as u32];
        let mut sizes = vec![0, 0, shown.len() as u32];
        for (step, Shown { text, ticks }) in shown.iter().enumerate() {
            cancel.check_step(step)?;
            let text = text
                .get(..text.floor_char_boundary(u16::MAX.into()))
                .unwrap_or_default();
            data.push(&(text.len() as u16).to_be_bytes());
            data.push(text.as_bytes());
            data.push(UTF8_MARK);
            durations.extend([1, *ticks]);
            sizes.push((size_of::<u16>() + text.len() + UTF8_MARK.len()) as u32);
        }
        let mut tables = Parts::default();
        push_atom(&mut tables, DURATIONS, &numbers(&durations));
        // All texts lie in one chunk.
        push_atom(&mut tables, CHUNKS, &numbers(&[0, 1, 1, shown.len() as u32, 1]));
        push_atom(&mut tables, SIZES, &numbers(&sizes));
        let mut texts = Parts::default();
        push_atom(&mut texts, MEDIA_DATA, &data);

        let index = movie
            .iter()
            .rposition(|atom| atom.kind == TRACK)
            .map_or(0, |last| last + 1);
        let track = Self {
            index,
            header: track_header(id, in_movie),
            edits: words(&[0, 1, in_movie, 0, 1 << 16]),
            duration,
            tables,
            has_long_offsets: file_size > MOST_WITH_SHORT_OFFSETS,
            texts,
            texts_bytes: data.len(),
        };
        movie.insert(
            index,
            Atom {
                kind: TRACK,
                body: track.render(0),
            },
        );
        Ok(Some(track))
    }

    /// Tells the track where the box with its texts ends. Its length stays the same.
    pub(super) fn place(&self, movie: &mut [Atom], end: u64) {
        if let Some(atom) = movie.get_mut(self.index) {
            atom.body = self.render(end.saturating_sub(self.texts_bytes as u64));
        }
    }

    fn render(&self, offset: u64) -> Parts {
        let mut table = Parts::default();
        push_atom(&mut table, *b"stsd", &text_entry());
        table.append(&self.tables);
        if self.has_long_offsets {
            push_atom(
                &mut table,
                LONG_OFFSETS,
                &numbers(&[0, 1, (offset >> 32) as u32, offset as u32]),
            );
        } else {
            push_atom(&mut table, OFFSETS, &numbers(&[0, 1, saturate(offset)]));
        }

        let mut information = Parts::default();
        push_atom(&mut information, *b"gmhd", &general_header());
        // The texts lie in this file.
        let mut place = Parts::from(words(&[0, 1]));
        push_atom(&mut place, *b"url ", &numbers(&[1]));
        push_boxes(&mut information, [*b"dinf", *b"dref"], &place);
        push_atom(&mut information, SAMPLE_TABLE, &table);

        let mut media = Parts::default();
        push_atom(
            &mut media,
            MEDIA_HEADER,
            &numbers(&[0, 0, 0, TIME_SCALE, self.duration, 0]),
        );
        push_atom(
            &mut media,
            HANDLER,
            &b"\0\0\0\0\0\0\0\0text\0\0\0\0\0\0\0\0\0\0\0\0\0".to_vec().into(),
        );
        push_atom(&mut media, MEDIA_INFORMATION, &information);

        let mut track = Parts::default();
        push_atom(&mut track, TRACK_HEADER, &self.header.clone().into());
        push_boxes(&mut track, [*b"edts", *b"elst"], &self.edits.clone().into());
        push_atom(&mut track, MEDIA, &media);
        track
    }
}

/// A box inside of another one.
fn push_boxes(out: &mut Parts, [outer, inner]: [[u8; 4]; 2], body: &Parts) {
    let mut inside = Parts::default();
    push_atom(&mut inside, inner, body);
    push_atom(out, outer, &inside);
}

fn words(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|number| number.to_be_bytes()).collect()
}

fn numbers(numbers: &[u32]) -> Parts {
    words(numbers).into()
}

fn saturate(number: u64) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

fn rescale(ticks: u64, from: u32, to: u32) -> u64 {
    let ticks = u128::from(ticks) * u128::from(to) / u128::from(from.max(1));
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// Ticks of a second and the length in `mvhd`, which is zero when it is not known.
fn length_of(header: &[u8]) -> Option<(u32, u64)> {
    let place = behind_times(header);
    let time_scale = number_at(header, place)?;
    let first = number_at(header, place + 4)?;
    let ticks = if header.first() == Some(&1) {
        u64::from(first) << 32 | u64::from(number_at(header, place + 8)?)
    } else if first == u32::MAX {
        0
    } else {
        first.into()
    };
    Some((time_scale, if ticks == u64::MAX { 0 } else { ticks }))
}

/// A number behind those of all tracks. `None` when one of them cannot be read.
fn free_id(movie: &[Atom], cancel: &Cancel) -> Result<Option<u32>> {
    let mut most = 0;
    for track in movie.iter().filter(|atom| atom.kind == TRACK) {
        cancel.check()?;
        let Some(parts) = parse_atoms(&track.body.joined(cancel)?) else {
            return Ok(None);
        };
        let header = body_of(&parts, TRACK_HEADER, cancel)?;
        let Some(id) = header.and_then(|header| track_id(header.bytes())) else {
            return Ok(None);
        };
        most = most.max(id);
    }
    // The number behind this one is written too.
    Ok(most.checked_add(1).filter(|&id| id < u32::MAX))
}

/// Texts without a gap between them from the start to the end; time without a chapter has an empty one.
fn shown(chapters: &[Chapter], movie_time: u64) -> Vec<Shown<'_>> {
    let time = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
    let mut shown = Vec::new();
    let mut push = |text, ticks: u64| {
        shown.push(Shown {
            text,
            ticks: saturate(ticks),
        });
    };
    if let Some(first) = chapters
        .first()
        .map(|first| time(first.start))
        .filter(|&first| first > 0)
    {
        push("", first);
    }
    for (index, chapter) in chapters.iter().enumerate() {
        let start = time(chapter.start);
        let next = chapters.get(index + 1).map(|next| time(next.start));
        // The last one lasts at least one tick, or it would not be shown.
        let limit = next.unwrap_or_else(|| movie_time.max(chapter.end.map_or(0, time)).max(start.saturating_add(1)));
        let end = chapter.end.map_or(limit, time).clamp(start.min(limit), limit);
        // A chapter without a length ends where the next one starts.
        let end = if end <= start { limit } else { end };
        push(&chapter.title, end.saturating_sub(start));
        if end < limit {
            push("", limit - end);
        }
    }
    shown
}

/// Lets every track that is played name the new one. Tells whether there is one.
fn name_track(movie: &mut [Atom], id: u32, cancel: &Cancel) -> Result<bool> {
    let mut has_named = false;
    for track in movie.iter_mut().filter(|atom| atom.kind == TRACK) {
        cancel.check()?;
        let Some(mut parts) = parse_atoms(&track.body.joined(cancel)?) else {
            continue;
        };
        if !handler_of(&parts, cancel)?.is_some_and(|kind| PLAYED_HANDLERS.contains(&&kind[..])) {
            continue;
        }
        let mut references = Parts::default();
        if let Some(old) = child(&parts, REFERENCES) {
            references.append(&old.body);
        } else {
            let place = parts.iter().position(|atom| atom.kind == MEDIA).unwrap_or(parts.len());
            parts.insert(
                place,
                Atom {
                    kind: REFERENCES,
                    body: Parts::default(),
                },
            );
        }
        push_atom(&mut references, CHAPTER_REFERENCE, &numbers(&[id]));
        put(&mut parts, REFERENCES, references);
        track.body = Parts::default();
        push_all(&mut track.body, &parts);
        has_named = true;
    }
    Ok(has_named)
}

/// No track names one with chapters any more, and those of text go. Their texts stay in the file, because they may lie among the sound.
pub(super) fn forget_text_tracks(movie: &mut Vec<Atom>, has_fragments: bool, cancel: &Cancel) -> Result<()> {
    let mut old = Vec::new();
    for track in movie.iter_mut().filter(|atom| atom.kind == TRACK) {
        cancel.check()?;
        let Some(mut parts) = parse_atoms(&track.body.joined(cancel)?) else {
            continue;
        };
        let Some(references) = body_of(&parts, REFERENCES, cancel)? else {
            continue;
        };
        let Some(mut references) = parse_atoms(&references) else {
            continue;
        };
        let count = references.len();
        old.extend(referenced(&references, cancel)?);
        references.retain(|atom| atom.kind != CHAPTER_REFERENCE);
        if references.len() == count {
            continue;
        }
        if references.is_empty() {
            parts.retain(|atom| atom.kind != REFERENCES);
        } else {
            let mut body = Parts::default();
            push_all(&mut body, &references);
            put(&mut parts, REFERENCES, body);
        }
        track.body = Parts::default();
        push_all(&mut track.body, &parts);
    }
    // Fragments would still have parts of the track.
    if old.is_empty() || has_fragments {
        return Ok(());
    }
    let mut kept = Vec::with_capacity(movie.len());
    for atom in movie.drain(..) {
        if atom.kind != TRACK || !is_text_among(&atom, &old, cancel)? {
            kept.push(atom);
        }
    }
    *movie = kept;
    Ok(())
}

fn is_text_among(track: &Atom, ids: &[u32], cancel: &Cancel) -> Result<bool> {
    let Some(parts) = parse_atoms(&track.body.joined(cancel)?) else {
        return Ok(false);
    };
    let header = body_of(&parts, TRACK_HEADER, cancel)?;
    let id = header.and_then(|header| track_id(header.bytes()));
    Ok(id.is_some_and(|id| ids.contains(&id))
        && handler_of(&parts, cancel)?.is_some_and(|kind| TEXT_HANDLERS.contains(&&kind[..])))
}

/// Part of the film but not shown by itself, or players would draw the texts over it.
fn track_header(id: u32, duration: u32) -> Vec<u8> {
    const IN_MOVIE: u32 = 2;
    let mut header = words(&[IN_MOVIE, 0, 0, id, 0, duration, 0, 0, 0, 0]);
    header.extend(words(&MATRIX));
    // Width and height.
    header.extend(words(&[0, 0]));
    header
}

/// How texts look when they are shown: all of it is left to the player.
fn text_entry() -> Parts {
    /// Up to the first table of data: reserved bytes and the number of the place where the texts lie.
    const START: &[u8; 8] = b"\0\0\0\0\0\0\0\x01";
    /// Flags, alignment, color of the background, borders, and the style of the first letter.
    const LOOK: &[u8; 30] = b"\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0";
    const FONTS: &[u8; 13] = b"\0\0\0\x0dftab\0\x01\0\x01\0";
    let mut entry = Parts::default();
    entry.push(START);
    entry.push(LOOK);
    entry.push(FONTS);
    let mut body = Parts::from(words(&[0, 1]));
    push_atom(&mut body, *b"text", &entry);
    body
}

/// Header of tracks in QuickTime that are neither sound nor picture.
fn general_header() -> Parts {
    /// Copied without mixing, in the middle of the color range, and balanced.
    const LOOK: [u32; 4] = [0, 0x0040_8000, 0x8000_8000, 0];
    let mut header = Parts::default();
    push_atom(&mut header, *b"gmin", &numbers(&LOOK));
    push_atom(&mut header, *b"text", &numbers(&MATRIX));
    header
}
