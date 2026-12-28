//! The box `moov` of MP4, which holds the tags and the places of the sound.

use std::ops::Range;

use super::{
    super::plan::Splice,
    fragments::{moved_index, moved_places},
    new_text_track::{NewTextTrack, forget_text_tracks},
    outer::keep,
    read_tag,
    song_track::{forget_song_items, read_song_items},
    text_track::{FULL_BOX_BYTES, HANDLER, LONG_OFFSETS, OFFSETS, TRACK, read_chapters},
    user_data::{forget_old_items, read_old_items},
};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    problem::Problems,
    tags::{
        TagEdit,
        data::{Parts, Shared},
        mp4::{Atom, ItemList, parse_atoms, push_atom},
        store::apply,
    },
};

const MOVIE: [u8; 4] = *b"moov";
pub(super) const USER_DATA: [u8; 4] = *b"udta";
pub(super) const META: [u8; 4] = *b"meta";
const CHAPTERS: [u8; 4] = *b"chpl";
pub(super) const LIST: [u8; 4] = *b"ilst";
const FREE: [u8; 4] = *b"free";
pub(super) const FRAGMENT: [u8; 4] = *b"moof";
const SEGMENT_INDEX: [u8; 4] = *b"sidx";
/// Boxes on the way to the offsets of the sound.
const PATH: [[u8; 4]; 4] = [TRACK, *b"mdia", *b"minf", *b"stbl"];
/// Files have one for each track.
const MOST_INDEXES: usize = 1 << 8;
const HEADER_BYTES: u64 = 8;
/// Room for later changes in a file that is written anew.
const NEW_ROOM: usize = 1024;
/// Says that a list of iTunes follows.
const ITUNES_HANDLER: &[u8; 25] = b"\0\0\0\0\0\0\0\0mdirappl\0\0\0\0\0\0\0\0\0";

pub(super) struct Mp4File {
    /// With the free box behind it.
    place: Range<u64>,
    movie: Vec<Atom>,
    /// Sound stands behind the description, and in fragments.
    has_sound_behind: bool,
    has_fragments: bool,
    /// Its form is that of old films of QuickTime, which is only read.
    is_packed: bool,
    /// Bodies of the indexes in front of the description, which count the bytes up to the fragments.
    indexes_in_front: Vec<Range<u64>>,
    pub(super) items: Option<ItemList>,
}

impl Mp4File {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        #[cfg(feature = "mp4")]
        {
            let size = input.size();
            let mut plain = crate::containers::mp4::in_plain_form(input.lend(), start)?;
            let is_packed = plain.size() != size;
            Ok(Self {
                is_packed,
                ..Self::open_plain(&mut plain, start, problems)?
            })
        }
        #[cfg(not(feature = "mp4"))]
        Self::open_plain(input, start, problems)
    }

    fn open_plain(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let mut place = None::<Range<u64>>;
        let mut body = 0..0;
        let (mut has_sound_behind, mut has_fragments) = (false, false);
        let mut indexes_in_front = Vec::new();
        let mut offset = start;
        while let Some((kind, header_bytes, len)) = read_header(input, offset)? {
            let end = offset.saturating_add(len).min(input.size());
            match (kind, &mut place) {
                (MOVIE, None) => {
                    place = Some(offset..end);
                    body = offset + header_bytes..end;
                }
                (FREE, Some(place)) if place.end == offset => place.end = end,
                (FRAGMENT, _) => has_fragments = true,
                (SEGMENT_INDEX, None) if indexes_in_front.len() <= MOST_INDEXES => {
                    indexes_in_front.push(offset + header_bytes..end);
                }
                (_, Some(_)) => has_sound_behind = true,
                _ => {}
            }
            offset = end;
        }
        let Some(place) = place else {
            return Err(Error::truncated(
                "the description of the sound (moov) is missing",
                offset.min(input.size()),
            ));
        };
        let damaged = || Error::damaged("the description of the sound (moov) is broken", body.start);
        let movie = parse_atoms(&read_tag(input, &body, "the description of the sound (moov)")?).ok_or_else(damaged)?;
        let mut items = keep(items_of(&movie, body.start, &input.control().cancel), problems)?.flatten();
        if let Some(song) = read_song_items(&movie, &input.control().cancel)? {
            items.get_or_insert_default().add_missing(song);
        }
        if items.as_ref().is_none_or(|items| items.chapters.is_none()) {
            let chapters = read_chapters(&movie, input)?;
            if !chapters.is_empty() {
                items.get_or_insert_default().text_chapters = chapters;
            }
        }
        Ok(Self {
            place,
            movie,
            has_sound_behind,
            has_fragments,
            is_packed: false,
            indexes_in_front,
            items,
        })
    }

    pub(super) fn edit(mut self, input: &mut Input<'_>, edit: &TagEdit) -> Result<Vec<Splice>> {
        if self.is_packed {
            return Err(Error::unsupported(
                "changing tags in a film of QuickTime whose description is compressed",
            ));
        }
        let mut items = self.items.take().unwrap_or_default();
        let cancel = &input.control().cancel.clone();
        apply(&mut items, edit, cancel)?;
        forget_song_items(&mut self.movie, cancel)?;
        let mut track = None;
        if items.are_chapters_new {
            forget_text_tracks(&mut self.movie, self.has_fragments, cancel)?;
            let mut chapters = edit.chapters.clone().unwrap_or_default();
            chapters.sort_by_key(|chapter| chapter.start);
            if !chapters.is_empty() && !self.has_fragments {
                track = NewTextTrack::add(&mut self.movie, &chapters, input.size(), cancel)?;
            }
        }
        replace_items(&mut self.movie, &items, cancel)?
            .ok_or_else(|| Error::unsupported("tags in MP4 of this form"))?;
        let mut movie = render_movie(&self.movie);
        // Its texts stand behind the free room, so that later changes still find that next to the description.
        let texts = track.as_ref().map(|track| track.texts.clone()).unwrap_or_default();
        let room = self.place.end - self.place.start;
        if let Some(left) = room.checked_sub((movie.len() + texts.len()) as u64)
            && (left == 0 || left >= HEADER_BYTES)
        {
            if let Some(track) = &track {
                track.place(&mut self.movie, self.place.end);
                movie = render_movie(&self.movie);
            }
            let mut place = self.place;
            let texts_place = place.end - texts.len() as u64..place.end;
            place.end = texts_place.start;
            // Only the header is written; what is in a free box means nothing, and it may be large.
            if let Some(size) = u32::try_from(left).ok().filter(|&size| size > 0) {
                movie.push(&size.to_be_bytes());
                movie.push(&FREE);
                place.end = place.start + movie.len() as u64;
            } else if left > 0 {
                return Err(Error::unsupported("more than 4 GiB of free room in MP4"));
            }
            return Ok(vec![Splice::new(place, movie), Splice::new(texts_place, texts)]);
        }
        // The size of the description does not depend on the offsets inside of it.
        let grown = (movie.len() + NEW_ROOM + HEADER_BYTES as usize + texts.len()) as i64 - room as i64;
        let mut splices = if self.has_fragments {
            if self.indexes_in_front.len() > MOST_INDEXES {
                return Err(Error::limit(
                    "the number of indexes in front of the tags of MP4",
                    MOST_INDEXES,
                ));
            }
            let mut splices = moved_places(input, self.place.end, grown)?;
            for body in &self.indexes_in_front {
                splices.push(moved_index(input, body, self.place.end, grown)?);
            }
            splices
        } else {
            Vec::new()
        };
        if self.has_sound_behind || self.has_fragments {
            if input.size().saturating_add_signed(grown) > u64::from(u32::MAX)
                && has_short_offsets(&self.movie, cancel)?
            {
                return Err(Error::unsupported("longer tags in MP4 with short offsets beyond 4 GiB"));
            }
            for atom in &mut self.movie {
                move_offsets(atom, self.place.end, grown, cancel)?
                    .ok_or_else(|| Error::damaged("the offsets of the sound are broken", self.place.start))?;
            }
        }
        if let Some(track) = &track {
            track.place(&mut self.movie, self.place.end.saturating_add_signed(grown));
        }
        movie = render_movie(&self.movie);
        let mut free = Parts::default();
        free.push_zeros(NEW_ROOM);
        push_atom(&mut movie, FREE, &free);
        movie.append(&texts);
        splices.push(Splice::new(self.place, movie));
        Ok(splices)
    }
}

/// Kind, length of the header and length of the box at a place; `None` at the end and where no box is.
pub(super) fn read_header(input: &mut Input<'_>, offset: u64) -> Result<Option<([u8; 4], u64, u64)>> {
    const LONG_HEADER_BYTES: u64 = 16;
    let left = input.size().saturating_sub(offset);
    let header = input.up_to(offset, LONG_HEADER_BYTES as usize)?;
    let Some((&size, rest)) = header.split_first_chunk::<4>() else {
        return Ok(None);
    };
    let Some((&kind, rest)) = rest.split_first_chunk::<4>() else {
        return Ok(None);
    };
    let (header_bytes, size) = match (u32::from_be_bytes(size), rest.first_chunk()) {
        (0, _) => (HEADER_BYTES, left),
        (1, Some(&long)) => (LONG_HEADER_BYTES, u64::from_be_bytes(long)),
        (size, _) => (HEADER_BYTES, u64::from(size)),
    };
    Ok((size >= header_bytes).then_some((kind, header_bytes, size)))
}

pub(super) fn child(atoms: &[Atom], kind: [u8; 4]) -> Option<&Atom> {
    atoms.iter().find(|atom| atom.kind == kind)
}

/// Version and flags of `meta`, which QuickTime leaves out, and its boxes.
pub(super) fn parse_meta(body: &Shared) -> Option<(Shared, Vec<Atom>)> {
    let bytes = body.bytes();
    let is_quicktime = bytes.get(4..8) == Some(&HANDLER);
    let (version, rest) = bytes.split_at_checked(if is_quicktime { 0 } else { FULL_BOX_BYTES })?;
    Some((body.part(version), parse_atoms(&body.part(rest))?))
}

fn items_of(movie: &[Atom], offset: u64, cancel: &Cancel) -> Result<Option<ItemList>> {
    let damaged = || Error::damaged("the tags of MP4 are broken", offset);
    let Some(user_data) = child(movie, USER_DATA) else {
        return Ok(None);
    };
    // Programs put many things there that are no boxes.
    let Some(user_data) = parse_atoms(&user_data.body.joined(cancel)?) else {
        return Ok(None);
    };
    let mut items = None;
    if let Some(meta) = child(&user_data, META) {
        let (_, meta) = parse_meta(&meta.body.joined(cancel)?).ok_or_else(damaged)?;
        if let Some(list) = child(&meta, LIST) {
            items = Some(ItemList::parse(&list.body.joined(cancel)?).ok_or_else(damaged)?);
        }
    }
    if let Some(old) = read_old_items(&user_data, cancel)? {
        items.get_or_insert_default().add_missing(old);
    }
    if let Some(chapters) = child(&user_data, CHAPTERS) {
        items.get_or_insert_default().chapters = Some(chapters.body.joined(cancel)?);
    }
    Ok(items)
}

/// Puts the list into `moov`, with all boxes around it. `None` when one of them is broken.
fn replace_items(movie: &mut Vec<Atom>, items: &ItemList, cancel: &Cancel) -> Result<Option<()>> {
    let old = child(movie, USER_DATA);
    if old.is_none() && items.is_empty() {
        return Ok(Some(()));
    }
    let user_data = old.map_or(Ok(Some(Vec::new())), |atom| {
        Ok::<_, Error>(parse_atoms(&atom.body.joined(cancel)?))
    })?;
    let Some(mut user_data) = user_data else {
        return Ok(None);
    };
    forget_old_items(&mut user_data, cancel)?;
    let old = match child(&user_data, META) {
        Some(atom) => parse_meta(&atom.body.joined(cancel)?),
        None => Some((vec![0; FULL_BOX_BYTES].into(), Vec::new())),
    };
    let Some((version, mut meta)) = old else {
        return Ok(None);
    };
    if child(&meta, HANDLER).is_none() {
        meta.insert(
            0,
            Atom {
                kind: HANDLER,
                body: ITUNES_HANDLER.to_vec().into(),
            },
        );
    }
    // Unused room inside is given to the box behind `moov`.
    meta.retain(|atom| atom.kind != FREE);
    put(&mut meta, LIST, items.render());
    let mut body = Parts::from(version);
    push_all(&mut body, &meta);
    put(&mut user_data, META, body);
    match &items.chapters {
        Some(chapters) => put(&mut user_data, CHAPTERS, chapters.clone().into()),
        None => user_data.retain(|atom| atom.kind != CHAPTERS),
    }
    let mut body = Parts::default();
    push_all(&mut body, &user_data);
    put(movie, USER_DATA, body);
    Ok(Some(()))
}

pub(super) fn put(atoms: &mut Vec<Atom>, kind: [u8; 4], body: Parts) {
    if let Some(atom) = atoms.iter_mut().find(|atom| atom.kind == kind) {
        atom.body = body;
    } else {
        atoms.push(Atom { kind, body });
    }
}

pub(super) fn push_all(out: &mut Parts, atoms: &[Atom]) {
    for atom in atoms {
        push_atom(out, atom.kind, &atom.body);
    }
}

fn render_movie(movie: &[Atom]) -> Parts {
    let mut body = Parts::default();
    push_all(&mut body, movie);
    let mut data = Parts::default();
    push_atom(&mut data, MOVIE, &body);
    data
}

fn has_short_offsets(atoms: &[Atom], cancel: &Cancel) -> Result<bool> {
    for atom in atoms {
        cancel.check()?;
        if atom.kind == OFFSETS {
            return Ok(true);
        }
        if PATH.contains(&atom.kind)
            && let Some(parts) = parse_atoms(&atom.body.joined(cancel)?)
            && has_short_offsets(&parts, cancel)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Adds to all offsets that lead behind a place. `None` when they are broken.
fn move_offsets(atom: &mut Atom, behind: u64, by: i64, cancel: &Cancel) -> Result<Option<()>> {
    cancel.check()?;
    let moved = |offset: u64| {
        if offset >= behind {
            offset.checked_add_signed(by)
        } else {
            Some(offset)
        }
    };
    let body = match atom.kind {
        OFFSETS => change_numbers(atom, cancel, |field: &mut [u8; 4]| {
            *field = u32::try_from(moved(u32::from_be_bytes(*field).into())?)
                .ok()?
                .to_be_bytes();
            Some(())
        })?,
        LONG_OFFSETS => change_numbers(atom, cancel, |field: &mut [u8; 8]| {
            *field = moved(u64::from_be_bytes(*field))?.to_be_bytes();
            Some(())
        })?,
        kind if PATH.contains(&kind) => {
            let Some(mut parts) = parse_atoms(&atom.body.joined(cancel)?) else {
                return Ok(None);
            };
            for part in &mut parts {
                if move_offsets(part, behind, by, cancel)?.is_none() {
                    return Ok(None);
                }
            }
            let mut body = Parts::default();
            push_all(&mut body, &parts);
            Some(body)
        }
        _ => return Ok(Some(())),
    };
    Ok(body.map(|body| atom.body = body))
}

/// The body of a table with other numbers in it.
fn change_numbers<const N: usize>(
    atom: &Atom,
    cancel: &Cancel,
    change: impl Fn(&mut [u8; N]) -> Option<()>,
) -> Result<Option<Parts>> {
    /// Version, flags and the number of offsets.
    const FIXED_BYTES: usize = 8;
    let mut body = cancel.copy_of(atom.body.joined(cancel)?.bytes())?;
    let Some(numbers) = body.get_mut(FIXED_BYTES..) else {
        return Ok(None);
    };
    for (step, number) in numbers.as_chunks_mut().0.iter_mut().enumerate() {
        cancel.check_step(step)?;
        if change(number).is_none() {
            return Ok(None);
        }
    }
    Ok(Some(body.into()))
}
