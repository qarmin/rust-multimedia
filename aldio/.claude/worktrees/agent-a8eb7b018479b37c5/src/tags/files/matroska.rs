//! Where the tags of Matroska are. The clusters never move: what does not fit into its old place goes to the end of the file, and the table at the start leads there.

use std::ops::Range;

use super::{super::plan::Splice, MAX_TAG_BYTES, outer::keep, read_tag};
use crate::{
    containers::matroska::{
        ebml::Element,
        encode::{element, header, id_bytes, uint},
        ids::{
            ATTACHMENTS, CHECKSUM, CLUSTER, DOC_TYPE, EBML, INFO, SEEK, SEEK_HEAD, SEEK_ID, SEEK_POSITION, SEGMENT,
            TAGS, VOID, is_harmless, tag::TITLE,
        },
    },
    control::Cancel,
    error::{Error, Result},
    input::Input,
    problem::Problems,
    tags::{
        TagEdit,
        data::{Parts, Shared},
        matroska::{MatroskaTag, Piece, pieces},
        store::apply,
        text::{from_utf8_or_latin1, until_zero},
    },
};

const MAX_HEADER_BYTES: u64 = 1 << 13;
/// Elements beside the clusters; others are not looked at.
const MAX_ELEMENTS: usize = 1 << 12;
/// Room for later changes behind what was moved.
const NEW_ROOM: usize = 1024;
const CHECKSUM_BYTES: usize = 4;
/// Shortest element that stands for free room.
const MIN_VOID: usize = 2;

pub(super) struct MatroskaFile {
    segment: Element,
    /// End of the segment, `None` when it was not reached from element to element.
    end: Option<u64>,
    elements: Vec<Element>,
    pub(super) tag: MatroskaTag,
}

#[derive(Default)]
struct Changes {
    /// What the table at the start has to forget, and where the new place is.
    moved: Vec<(u32, Option<u64>)>,
    /// An old place that nothing uses any more.
    freed: Option<Range<u64>>,
}

/// Where something new goes.
enum Way {
    /// Into the old place and the free room behind it.
    Fits(Range<u64>),
    /// The old place is the last one and grows.
    Grows(Range<u64>),
    /// Behind everything else.
    Behind(Option<Range<u64>>),
}

impl MatroskaFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let size = input.size();
        let mut tag = MatroskaTag::default();
        let mut position = start;
        let segment = loop {
            let element = Element::read(input, position..size)?;
            let missing = || Error::damaged("the segment of the file is missing", position);
            let element = element.ok_or_else(missing)?;
            match (element.id, element.size) {
                (SEGMENT, _) => break element,
                (EBML | VOID, Some(bytes)) if bytes <= MAX_HEADER_BYTES => {
                    if element.id == EBML {
                        let header = read_tag(input, &(element.body..element.body + bytes), "the header of the file")?;
                        let fields = pieces(&header, position, &input.control().cancel)?;
                        let name = fields.iter().find(|field| field.id == DOC_TYPE);
                        tag.is_webm = name.is_some_and(|name| until_zero(name.body.bytes()) == b"webm");
                    }
                    position = element.body + bytes;
                }
                _ => return Err(missing()),
            }
        };
        let (elements, end) = walk(input, segment)?;
        let mut file = Self {
            segment,
            end,
            elements,
            tag,
        };
        file.read(input, problems)?;
        Ok(file)
    }

    fn read(&mut self, input: &mut Input<'_>, problems: &mut Problems) -> Result<()> {
        let cancel = &input.control().cancel.clone();
        for element in &self.elements {
            let is_wanted = match element.id {
                INFO | TAGS => true,
                // Fonts of subtitles may be larger than any picture.
                ATTACHMENTS => element.size.is_some_and(|size| size <= MAX_TAG_BYTES),
                _ => false,
            };
            if !is_wanted {
                continue;
            }
            let place = element.body..element.end().unwrap_or(element.body);
            let result = read_tag(input, &place, "the tags").and_then(|body| match element.id {
                INFO => {
                    let fields = pieces(&body, element.start, cancel)?;
                    let title = fields.iter().find(|field| field.id == TITLE);
                    let title = title.map(|title| from_utf8_or_latin1(until_zero(title.body.bytes())));
                    self.tag.title = title.filter(|title| !title.is_empty());
                    Ok(())
                }
                TAGS => self.tag.add_tags(&body, element.start, cancel),
                _ => self.tag.add_files(&body, element.start, cancel),
            });
            keep(result, problems)?;
        }
        Ok(())
    }

    pub(super) fn edit(mut self, input: &mut Input<'_>, edit: &TagEdit) -> Result<Vec<Splice>> {
        let cancel = &input.control().cancel.clone();
        let had_title = self.tag.title.is_some();
        apply(&mut self.tag, edit, cancel)?;
        let mut splices = Vec::new();
        if had_title && self.tag.title.is_none() {
            splices.extend(self.without_title(input, cancel)?);
        }
        let mut bodies = vec![(TAGS, self.tag.render_tags())];
        if self.tag.are_files_changed {
            let is_too_large =
                |element: &&Element| element.id == ATTACHMENTS && element.size.is_none_or(|size| size > MAX_TAG_BYTES);
            if let Some(element) = self.elements.iter().find(is_too_large) {
                return Err(
                    Error::unsupported("changing pictures beside large attached files").at_offset(element.start)
                );
            }
            bodies.push((ATTACHMENTS, self.tag.render_files()));
        }

        let mut changes = Changes::default();
        let mut behind = Vec::new();
        let mut growth = 0;
        for (id, body) in bodies {
            let mut old = self.elements.iter().filter(|element| element.id == id);
            let first = old.next().map(|element| self.with_room(element));
            for element in old {
                splices.push(free(place_of(element), 0));
                changes.moved.push((id, first.as_ref().map(|(place, _)| place.start)));
            }
            if body.len() == 0 {
                if let Some((place, _)) = first {
                    splices.push(free(place, 0));
                    changes.moved.push((id, None));
                }
                continue;
            }
            match self.way(first, id, body.len())? {
                Way::Fits(place) => {
                    let room = (place.end - place.start) as usize;
                    splices.push(Splice::new(place, in_room(id, &body, room).unwrap_or_default()));
                }
                Way::Grows(place) => {
                    let data = with_new_room(id, &body);
                    growth += data.len() as u64 - (place.end - place.start);
                    splices.push(Splice::new(place, data));
                }
                Way::Behind(place) => {
                    if let Some(other) = place.and_then(|place| changes.freed.replace(place)) {
                        splices.push(free(other, 0));
                    }
                    behind.push((id, with_new_room(id, &body)));
                }
            }
        }
        if let Some(end) = self.end {
            for (id, data) in behind {
                changes.moved.retain(|(other, _)| *other != id);
                changes.moved.push((id, Some(end + growth)));
                growth += data.len() as u64;
                splices.push(Splice::new(end..end, data));
            }
        }
        if !changes.moved.is_empty() {
            let more = self.new_table(input, &changes, &splices, cancel)?;
            splices.extend(more);
        }
        if let Some(size) = self.segment.size.filter(|_| growth > 0) {
            splices.push(self.new_size(size + growth));
        }
        Ok(splices)
    }

    /// The place of an element with the free room behind it, and whether nothing follows.
    fn with_room(&self, element: &Element) -> (Range<u64>, bool) {
        let mut place = place_of(element);
        for other in self.elements.iter().filter(|other| other.id == VOID) {
            if other.start == place.end {
                place.end = place_of(other).end;
            }
        }
        let is_last = self.end == Some(place.end);
        (place, is_last)
    }

    fn way(&self, old: Option<(Range<u64>, bool)>, id: u32, len: usize) -> Result<Way> {
        let needed = header(id, len as u64).len() + len;
        if let Some((place, is_last)) = &old {
            if (place.end - place.start) as usize >= needed {
                return Ok(Way::Fits(place.clone()));
            }
            if *is_last {
                return Ok(Way::Grows(place.clone()));
            }
        }
        if self.end.is_none() {
            let what = "longer tags in a file whose end is not known";
            return Err(Error::unsupported(what).at_offset(self.segment.start));
        }
        Ok(Way::Behind(old.map(|(place, _)| place)))
    }

    /// The title would hide the one among the tags, and there is seldom room for another one.
    fn without_title(&self, input: &mut Input<'_>, cancel: &Cancel) -> Result<Option<Splice>> {
        let Some(info) = self.elements.iter().find(|element| element.id == INFO) else {
            return Ok(None);
        };
        let place = info.body..place_of(info).end;
        let body = read_tag(input, &place, "the description of the file")?;
        let mut data = Vec::new();
        let fields = pieces(&body, info.start, cancel)?;
        for field in &fields {
            match field.id {
                TITLE => data.extend(void_bytes(field.whole.bytes().len())),
                _ => data.extend_from_slice(field.whole.bytes()),
            }
        }
        set_checksum(&mut data, &fields, cancel)?;
        Ok(Some(Splice::new(place, data.into())))
    }

    /// The table at the start with new places. When it gets too long for its room, what follows it moves into the next free room.
    fn new_table(
        &self,
        input: &mut Input<'_>,
        changes: &Changes,
        others: &[Splice],
        cancel: &Cancel,
    ) -> Result<Vec<Splice>> {
        /// Far more than two entries need.
        const MAX_SHIFT: usize = 256;
        let old_places = |shift| changes.freed.iter().map(move |place| free(place.clone(), shift));
        let Some(table) = self.elements.iter().find(|element| element.id == SEEK_HEAD) else {
            return Ok(old_places(0).collect());
        };
        let body = read_tag(input, &(table.body..place_of(table).end), "the table of elements")?;
        let fields = pieces(&body, table.start, cancel)?;
        let mut kept = Vec::new();
        for field in fields.iter().filter(|field| field.id == SEEK) {
            let parts = pieces(&field.body, table.start, cancel)?;
            let find = |id| parts.iter().find(|part| part.id == id).map(|part| part.body.clone());
            let (Some(id), Some(place)) = (find(SEEK_ID), find(SEEK_POSITION)) else {
                continue;
            };
            if !changes.moved.iter().any(|(moved, _)| id.bytes() == id_bytes(*moved)) {
                kept.push((id, number(&place)));
            }
        }
        for (index, (id, place)) in changes.moved.iter().enumerate() {
            let is_told = changes.moved.iter().take(index).any(|(other, _)| other == id);
            if let Some(place) = place.filter(|_| !is_told) {
                kept.push((id_bytes(*id).into(), place - self.segment.body));
            }
        }
        let (place, _) = self.with_room(table);
        let room = (place.end - place.start) as usize;
        // Room that something else has just taken is not free.
        let is_taken = |donor: &Range<u64>| {
            let mut others = others.iter().map(|other| &other.place);
            others.any(|other| other.start < donor.end && donor.start < other.end)
        };
        let donor = self
            .next_free(place.end, changes.freed.as_ref())
            .filter(|donor| !is_taken(donor));
        let max_shift = donor
            .as_ref()
            .map_or(0, |donor| (donor.end - donor.start) as usize - MIN_VOID);
        for shift in 0..=max_shift.min(MAX_SHIFT) {
            let shifted = donor.as_ref().map_or(0..0, |donor| {
                place.end - self.segment.body..donor.start - self.segment.body
            });
            let mut body = first_checksum(&fields)
                .map(|sum| sum.whole.bytes().to_vec())
                .unwrap_or_default();
            for (id, place) in &kept {
                let place = if shifted.contains(place) {
                    place + shift as u64
                } else {
                    *place
                };
                let entry = [element(SEEK_ID, id.bytes()), uint(SEEK_POSITION, place)];
                body.extend(element(SEEK, &entry.concat()));
            }
            set_checksum(&mut body, &fields, cancel)?;
            if let Some(data) = in_room(SEEK_HEAD, &body.into(), room + shift) {
                let mut splices = vec![Splice::new(place, data)];
                if shift == 0 || donor == changes.freed {
                    splices.extend(old_places(shift));
                } else {
                    splices.extend(old_places(0));
                    splices.extend(donor.map(|donor| free(donor, shift)));
                }
                return Ok(splices);
            }
        }
        let what = "new tags in a file whose table of elements has no room";
        Err(Error::unsupported(what).at_offset(table.start))
    }

    /// Free room behind the table, with nothing but descriptions in between.
    fn next_free(&self, mut position: u64, freed: Option<&Range<u64>>) -> Option<Range<u64>> {
        for element in &self.elements {
            if let Some(freed) = freed.filter(|freed| freed.start == position) {
                return Some(freed.clone());
            }
            if element.start == position {
                if element.id == VOID {
                    return Some(place_of(element));
                }
                position = place_of(element).end;
            }
        }
        None
    }

    /// Nothing counts from the start of the file, so the size may get longer itself.
    fn new_size(&self, size: u64) -> Splice {
        let place = self.segment.start + id_bytes(SEGMENT).len() as u64..self.segment.body;
        let old = (place.end - place.start) as usize;
        let data = (old..=size_of::<u64>()).find_map(|len| size_bytes(size, len));
        Splice::new(place, data.unwrap_or_default().into())
    }
}

/// Everything beside the clusters, and the end when it was reached.
fn walk(input: &mut Input<'_>, segment: Element) -> Result<(Vec<Element>, Option<u64>)> {
    let size = input.size();
    let limit = segment.end().unwrap_or(size);
    let mut elements = Vec::new();
    let mut position = segment.body;
    while position < limit.min(size) {
        input.control().cancel.check()?;
        let element = match Element::read(input, position..size) {
            Ok(Some(element)) => element,
            Err(error) if !error.is_damage() => return Err(error),
            _ => return Ok((elements, None)),
        };
        let is_known = element.id == CLUSTER || is_harmless(element.id);
        let Some(end) = element.end().filter(|&end| is_known && end <= limit.min(size)) else {
            return Ok((elements, None));
        };
        if element.id != CLUSTER {
            if elements.len() == MAX_ELEMENTS {
                return Ok((elements, None));
            }
            elements.push(element);
        }
        position = end;
    }
    Ok((elements, Some(position).filter(|&position| position == limit)))
}

/// Only for elements that [`walk`] has found.
fn place_of(element: &Element) -> Range<u64> {
    element.start..element.end().unwrap_or(element.body)
}

/// A size in a certain number of bytes, `None` when it is too large.
fn size_bytes(size: u64, len: usize) -> Option<Vec<u8>> {
    // All bits set stand for an unknown size.
    let is_enough = size < (1 << (7 * len)) - 1;
    let bytes = (size | 1 << (7 * len)).to_be_bytes();
    bytes
        .get(bytes.len().checked_sub(len)?..)
        .filter(|_| is_enough)
        .map(<[u8]>::to_vec)
}

/// The start of an element of free room.
fn void_header(len: usize) -> Vec<u8> {
    const LONG_BYTES: usize = 9;
    let mut data = id_bytes(VOID);
    let short = size_bytes(len.saturating_sub(MIN_VOID) as u64, 1);
    let long = || size_bytes(len.saturating_sub(LONG_BYTES) as u64, LONG_BYTES - 1);
    data.extend(short.or_else(long).unwrap_or_default());
    data
}

fn void_bytes(len: usize) -> Vec<u8> {
    let mut data = void_header(len);
    data.resize(len, 0);
    data
}

fn push_void(data: &mut Parts, len: usize) {
    let header = void_header(len);
    data.push(&header);
    data.push_zeros(len - header.len());
}

/// Makes free room of a place that gets shorter.
fn free(place: Range<u64>, shorter: usize) -> Splice {
    let mut data = Parts::default();
    push_void(&mut data, (place.end - place.start) as usize - shorter);
    Splice::new(place, data)
}

fn with_new_room(id: u32, body: &Parts) -> Parts {
    let mut data = Parts::default();
    data.push(&header(id, body.len() as u64));
    data.append(body);
    push_void(&mut data, NEW_ROOM);
    data
}

/// An element that fills `room` with the help of another one, `None` when it is too long.
fn in_room(id: u32, body: &Parts, room: usize) -> Option<Parts> {
    let mut start = header(id, body.len() as u64);
    let mut left = room.checked_sub(start.len() + body.len())?;
    if left == 1 {
        // Too little for another element, so the size takes one byte more.
        let len = start.len() - id_bytes(id).len() + 1;
        start = id_bytes(id);
        start.extend(size_bytes(body.len() as u64, len)?);
        left = 0;
    }
    let mut data = Parts::default();
    data.push(&start);
    data.append(body);
    if left > 0 {
        push_void(&mut data, left);
    }
    Some(data)
}

fn number(data: &Shared) -> u64 {
    data.bytes().iter().fold(0, |value, &byte| value << 8 | u64::from(byte))
}

fn first_checksum(fields: &[Piece]) -> Option<&Piece> {
    let is_checksum = |first: &&Piece| first.id == CHECKSUM && first.body.bytes().len() == CHECKSUM_BYTES;
    fields.first().filter(is_checksum)
}

/// Computes the checksum at the start of a body anew, if the old one had such.
fn set_checksum(data: &mut [u8], old: &[Piece], cancel: &Cancel) -> Result<()> {
    let Some(first) = old
        .first()
        .filter(|first| first.id == CHECKSUM && first.body.bytes().len() == CHECKSUM_BYTES)
    else {
        return Ok(());
    };
    let len = first.whole.bytes().len();
    let Some((start, covered)) = data.split_at_mut_checked(len) else {
        return Ok(());
    };
    let mut checksum = crc32fast::Hasher::new();
    for piece in covered.chunks(1 << 16) {
        cancel.check()?;
        checksum.update(piece);
    }
    if let Some(told) = start.last_chunk_mut() {
        *told = checksum.finalize().to_le_bytes();
    }
    Ok(())
}
