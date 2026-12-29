//! The boxes of ISO/IEC 14496-12, called atoms in QuickTime.

use alloc::vec::Vec;
use core::ops::Range;

use memchr::memmem;

use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::Endian,
};

pub(super) type Kind = [u8; 4];

#[derive(Debug, Clone)]
pub(super) struct BoxPlace {
    pub(super) kind: Kind,
    pub(super) start: u64,
    /// Behind the header, up to the end of what is there.
    pub(super) body: Range<u64>,
    /// Bytes that the box should have more.
    pub(super) missing: u64,
    /// How far it was moved by bytes that are missing in front of it.
    pub(super) moved: i64,
}

const HEADER_BYTES: u64 = 8;
const LONG_HEADER_BYTES: u64 = 16;
/// Far more than any box has.
const MAX_CHILDREN: usize = 1 << 16;
/// Boxes that stand in no other one.
const KNOWN: [Kind; 14] = [
    *b"ftyp", *b"styp", *b"moov", *b"moof", *b"mdat", *b"sidx", *b"ssix", *b"emsg", *b"prft", *b"free", *b"skip",
    *b"wide", *b"mfra", *b"uuid",
];

impl BoxPlace {
    pub(super) fn is_known(&self) -> bool {
        KNOWN.contains(&self.kind)
    }

    /// Whether it is `mvhd` with a size that this box never has, which are those for short and long times.
    pub(super) fn is_wrong_header(&self) -> bool {
        self.kind == *b"mvhd" && !matches!(self.body.end - self.body.start, 100 | 112)
    }

    /// The whole body; only for boxes that are needed at once.
    pub(super) fn read<'i>(&self, input: &'i mut Input<'_>, what: &'static str) -> Result<ByteReader<'i>> {
        let len = usize::try_from(self.body.end - self.body.start).unwrap_or(usize::MAX);
        let data = input.exactly(self.body.start, len, what)?;
        Ok(ByteReader::new(data, self.body.start, Endian::Big, what))
    }
}

/// Reads the header at the start of `place`, `None` when nothing is left. Rests that are too short for a header are padding.
pub(super) fn first(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<BoxPlace>> {
    let left = place.end.saturating_sub(place.start);
    if left < HEADER_BYTES {
        return Ok(None);
    }
    let header = input.up_to(place.start, LONG_HEADER_BYTES as usize)?;
    let mut reader = ByteReader::new(header, place.start, Endian::Big, "the header of a box");
    let size = reader.u32()?;
    let kind = reader.array()?;
    let (header_bytes, size) = match size {
        0 => (HEADER_BYTES, left),
        1 => (LONG_HEADER_BYTES, reader.u64()?),
        size => (HEADER_BYTES, u64::from(size)),
    };
    if size < header_bytes {
        return Err(Error::damaged("the size of a box is wrong", place.start));
    }
    let end = place.start.saturating_add(size);
    let start = (place.start + header_bytes).min(place.end);
    Ok(Some(BoxPlace {
        kind,
        start: place.start,
        body: start..end.min(place.end).max(start),
        missing: end.saturating_sub(place.end),
        moved: 0,
    }))
}

/// All boxes in a place, up to the first one that is broken.
pub(super) fn all(input: &mut Input<'_>, mut place: Range<u64>) -> Result<Vec<BoxPlace>> {
    let mut boxes = Vec::new();
    while boxes.len() < MAX_CHILDREN {
        match first(input, place.clone()) {
            Ok(Some(found)) => {
                place.start = found.body.end;
                boxes.push(found);
            }
            Ok(None) => break,
            Err(error) if error.is_damage() => break,
            Err(error) => return Err(error),
        }
    }
    Ok(boxes)
}

/// The boxes of the file itself.
#[derive(Debug)]
pub(super) struct Top {
    pub(super) boxes: Vec<BoxPlace>,
    /// Where a box should have been in a file with fragments, or has a wrong name.
    pub(super) broken: Vec<u64>,
}

/// All boxes of a file. When bytes are missing in one of several fragments, the others are found again.
pub(super) fn top(input: &mut Input<'_>, place: Range<u64>) -> Result<Top> {
    /// Before the first fragment nothing tells whether there are any.
    const SEARCH_BYTES: u64 = 1 << 20;
    let mut top = Top {
        boxes: Vec::new(),
        broken: Vec::new(),
    };
    let mut start = place.start;
    let mut moved = 0;
    let mut has_fragments = false;
    while top.boxes.len() < MAX_CHILDREN {
        let next = match first(input, start..place.end) {
            Err(error) if error.is_damage() => Err(()),
            next => Ok(next?),
        };
        let told_end = match &next {
            Ok(Some(next)) if next.missing == 0 => next.body.end,
            _ => place.end,
        };
        let is_sure = match &next {
            Ok(Some(next)) => next.missing == 0 && next.is_known(),
            Ok(None) => true,
            Err(()) => false,
        };
        if !is_sure
            && top.boxes.last().is_some_and(|last| last.kind == *b"moov")
            && let Some(fragment) = fragment_below_movie(input, start..place.end)?
        {
            top.broken.push(start);
            has_fragments = true;
            start = fragment.body.end;
            top.boxes.push(fragment);
            continue;
        }
        if !is_sure {
            let last = top.boxes.last_mut().filter(|last| last.kind == *b"mdat");
            // Of the box with missing bytes, or that of the one that is cut off.
            let from = match (&last, &next) {
                (_, Ok(Some(next))) if next.kind == *b"mdat" => next.body.start,
                (Some(last), _) => last.body.start,
                _ => start,
            };
            let until = if has_fragments {
                told_end
            } else {
                told_end.min(from + SEARCH_BYTES)
            };
            if let Some(found) = search_fragment(input, from..until)? {
                top.broken.push(start);
                match (last, next) {
                    (_, Ok(Some(mut next))) if next.kind == *b"mdat" => {
                        next.body.end = found;
                        next.moved = moved;
                        moved += found.cast_signed() - (place.end + next.missing).cast_signed();
                        next.missing = 0;
                        top.boxes.push(next);
                    }
                    (last, _) => {
                        if let Some(last) = last {
                            last.body.end = found;
                        }
                        moved += found.cast_signed() - start.cast_signed();
                    }
                }
                start = found;
                continue;
            }
            if has_fragments && is_senseless(input, start..place.end)? {
                top.broken.push(start);
            }
        }
        let Ok(Some(mut next)) = next else {
            break;
        };
        has_fragments |= next.kind == *b"moof";
        if !next.is_known() && is_fragment(input, &next)? {
            top.broken.push(next.start);
            next.kind = *b"moof";
            has_fragments = true;
        }
        if next.kind == *b"moov"
            && let Some(end) = end_of_movie(input, &next, place.end)?
        {
            top.broken.push(next.start);
            next.body.end = end;
            next.missing = 0;
        }
        next.moved = moved;
        start = next.body.end;
        top.boxes.push(next);
    }
    Ok(top)
}

/// Where the description of the file ends when its size is wrong, so that boxes of the file lie in it or one of its own leads out of it.
pub(super) fn end_of_movie(input: &mut Input<'_>, movie: &BoxPlace, file_end: u64) -> Result<Option<u64>> {
    const CHILDREN: [Kind; 6] = [*b"mvhd", *b"trak", *b"mvex", *b"udta", *b"iods", *b"meta"];
    const OUTER: [Kind; 5] = [*b"moof", *b"mdat", *b"sidx", *b"styp", *b"moov"];
    let mut start = movie.body.start;
    let mut has_tracks = false;
    for _ in 0..MAX_CHILDREN {
        if start >= movie.body.end {
            break;
        }
        let next = match first(input, start..file_end) {
            Err(error) if error.is_damage() => None,
            next => next?,
        };
        let Some(next) = next.filter(|next| next.missing == 0 && !next.is_wrong_header()) else {
            return Ok(None);
        };
        if OUTER.contains(&next.kind) {
            return Ok(has_tracks.then_some(start));
        }
        if next.body.end > movie.body.end && !CHILDREN.contains(&next.kind) {
            return Ok(None);
        }
        has_tracks |= next.kind == *b"trak";
        start = next.body.end;
    }
    if start <= movie.body.end {
        return Ok(None);
    }
    // Others of its own may follow the one that leads out of it.
    while let Ok(Some(next)) = first(input, start..file_end)
        && next.missing == 0
        && CHILDREN.contains(&next.kind)
    {
        start = next.body.end;
    }
    Ok(Some(start))
}

/// Whether something without a name that a box could have stands here, but no padding.
fn is_senseless(input: &mut Input<'_>, place: Range<u64>) -> Result<bool> {
    const LOOK_BYTES: usize = 1 << 12;
    const NAME: Range<usize> = 4..8;
    let len = usize::try_from(place.end - place.start)
        .unwrap_or(usize::MAX)
        .min(LOOK_BYTES);
    let data = input.up_to(place.start, len)?;
    let has_no_name = data.get(NAME).is_some_and(|name| name.iter().any(u8::is_ascii_control));
    Ok(has_no_name && data.iter().any(|&byte| byte != 0))
}

/// Where the first fragment in a part of the file begins.
pub(super) fn search_fragment(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<u64>> {
    let from = place.start;
    search(input, place, *b"moof", is_fragment)?
        .map(|found| start_of_fragment(input, from, &found))
        .transpose()
}

/// The first fragment when the end of a `moov` that got longer, as `mp4mux` of GStreamer makes it for AC-3, was written over its header.
/// `place` begins where the `moov` ends.
fn fragment_below_movie(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<BoxPlace>> {
    const FIRST: Kind = *b"mfhd";
    /// The header of the fragment, and the size in front of the name of its first box.
    const MOST_OVERLAP: u64 = HEADER_BYTES + 4;
    let Some(from) = place.start.checked_sub(MOST_OVERLAP) else {
        return Ok(None);
    };
    let data = input.up_to(from, 2 * MOST_OVERLAP as usize)?;
    let Some(name) = memmem::find(data, &FIRST) else {
        return Ok(None);
    };
    let Some(body) = (from + name as u64).checked_sub(4) else {
        return Ok(None);
    };
    let mut end = body;
    let mut has_tracks = false;
    for _ in 0..MAX_CHILDREN {
        match first(input, end..place.end) {
            Ok(Some(part)) if part.missing == 0 && [FIRST, *b"traf"].contains(&part.kind) => {
                has_tracks |= part.kind != FIRST;
                end = part.body.end;
            }
            Err(error) if !error.is_damage() => return Err(error),
            _ => break,
        }
    }
    Ok(body
        .checked_sub(HEADER_BYTES)
        .filter(|_| has_tracks)
        .map(|start| BoxPlace {
            kind: *b"moof",
            start,
            body: body..end,
            missing: 0,
            moved: 0,
        }))
}

/// Whether a box begins like the description of a fragment, whatever its name is.
pub(super) fn is_fragment(input: &mut Input<'_>, found: &BoxPlace) -> Result<bool> {
    match first(input, found.body.clone()) {
        Err(error) if error.is_damage() => Ok(false),
        header => Ok(header?.is_some_and(|header| header.kind == *b"mfhd")),
    }
}

/// The boxes that belong to a fragment in front of its description.
fn start_of_fragment(input: &mut Input<'_>, from: u64, fragment: &BoxPlace) -> Result<u64> {
    const IN_FRONT: [Kind; 2] = [*b"sidx", *b"styp"];
    let mut start = fragment.start;
    for kind in IN_FRONT {
        let found = search(input, from..start, kind, |_, found| Ok(found.body.end == start))?;
        start = found.map_or(start, |found| found.start);
    }
    Ok(start)
}

/// The first whole box of a kind that is right, wherever it begins in a part of the file.
pub(super) fn search(
    input: &mut Input<'_>,
    place: Range<u64>,
    kind: Kind,
    mut is_right: impl FnMut(&mut Input<'_>, &BoxPlace) -> Result<bool>,
) -> Result<Option<BoxPlace>> {
    const PIECE_BYTES: usize = 1 << 16;
    /// Of the size in front of the name.
    const SIZE_BYTES: u64 = 4;
    let finder = memmem::Finder::new(&kind);
    let size = input.size();
    let mut start = place.start;
    while start < place.end {
        let len = usize::try_from(place.end - start)
            .unwrap_or(usize::MAX)
            .min(PIECE_BYTES);
        let data = input.up_to(start, len)?;
        let read = data.len();
        let names: Vec<_> = finder.find_iter(data).map(|at| start + at as u64).collect();
        for name in names {
            let Some(offset) = name.checked_sub(SIZE_BYTES).filter(|&offset| offset >= place.start) else {
                continue;
            };
            let found = match first(input, offset..size) {
                Err(error) if error.is_damage() => None,
                found => found?,
            };
            if let Some(found) = found
                && found.missing == 0
                && is_right(input, &found)?
            {
                return Ok(Some(found));
            }
        }
        if read < len || read <= kind.len() {
            break;
        }
        // A name may lie across two pieces.
        start += (read - kind.len() + 1) as u64;
    }
    Ok(None)
}

/// Follows a path of boxes from the outside to the inside and returns the first one at its end.
pub(super) fn find(input: &mut Input<'_>, place: &Range<u64>, path: &[Kind]) -> Result<Option<BoxPlace>> {
    let mut place = place.clone();
    let mut found = None;
    for kind in path {
        let Some(next) = all(input, place)?.into_iter().find(|part| part.kind == *kind) else {
            return Ok(None);
        };
        place = next.body.clone();
        found = Some(next);
    }
    Ok(found)
}
