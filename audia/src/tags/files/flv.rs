//! Where the notes of FLV are. What follows them moves with every change of their length, and they tell places in the file themselves.

use std::ops::Range;

use super::{super::plan::Splice, read_tag};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    tags::{TagEdit, data::Parts, flv::FlvNotes, store::apply},
};

const SIGNATURE: &[u8] = b"FLV";
const HEADER_BYTES: usize = 9;
const TAG_HEADER_BYTES: usize = 11;
/// Behind every tag and the header.
const SIZE_BYTES: u64 = 4;
const NOTES: u8 = 18;
/// Tags in front of the notes.
const MOST_TAGS: usize = 16;
const MOST_BYTES: usize = (1 << 24) - 1;

pub(super) struct FlvFile {
    /// Of the notes with their header and size, or an empty place in front of the first tag. `None` when they are not understood.
    place: Option<Range<u64>>,
    pub(super) notes: Option<FlvNotes>,
}

impl FlvFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let header = input.up_to(start, HEADER_BYTES)?;
        let unknown = Self {
            place: None,
            notes: None,
        };
        let Some(&[_, _, _, _, _, l3, l2, l1, l0]) = header
            .first_chunk::<HEADER_BYTES>()
            .filter(|header| header.starts_with(SIGNATURE))
        else {
            return Ok(unknown);
        };
        let first = start + u64::from(u32::from_be_bytes([l3, l2, l1, l0])) + SIZE_BYTES;
        if first > input.size() {
            return Ok(unknown);
        }
        let mut offset = first;
        for _ in 0..MOST_TAGS {
            let tag = input.up_to(offset, TAG_HEADER_BYTES + FlvNotes::START_BYTES)?;
            let Some((&[kind, s2, s1, s0, ..], body)) = tag.split_first_chunk::<TAG_HEADER_BYTES>() else {
                break;
            };
            let is_wanted = kind == NOTES && FlvNotes::is_start(body);
            let body = offset + TAG_HEADER_BYTES as u64;
            let body = body..body + u64::from(u32::from_be_bytes([0, s2, s1, s0]));
            let end = body.end + SIZE_BYTES;
            if end > input.size() {
                break;
            }
            if is_wanted {
                let data = read_tag(input, &body, "the notes of FLV")?;
                let notes = FlvNotes::parse(&data, &input.control().cancel)?;
                return Ok(Self {
                    place: notes.is_some().then_some(offset..end),
                    notes,
                });
            }
            offset = end;
        }
        Ok(Self {
            place: Some(first..first),
            notes: None,
        })
    }

    pub(super) fn edit(self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<Splice>> {
        let place = self
            .place
            .ok_or_else(|| Error::unsupported("tags in FLV whose notes are not understood"))?;
        let is_new = self.notes.is_none();
        let mut notes = self.notes.unwrap_or_default();
        apply(&mut notes, edit, cancel)?;
        if is_new && notes.is_empty() {
            return Ok(Vec::new());
        }
        let bytes = notes.render().len();
        if bytes > MOST_BYTES {
            return Err(Error::unsupported("tags in FLV of more than 16 MiB"));
        }
        let len = (TAG_HEADER_BYTES + bytes) as u64 + SIZE_BYTES;
        notes.move_places(place.end, len.cast_signed() - (place.end - place.start).cast_signed());
        let [_, s2, s1, s0] = (bytes as u32).to_be_bytes();
        let mut data = Parts::default();
        data.push(&[NOTES, s2, s1, s0, 0, 0, 0, 0, 0, 0, 0]);
        data.append(&notes.render());
        data.push(&((TAG_HEADER_BYTES + bytes) as u32).to_be_bytes());
        Ok(vec![Splice::new(place, data)])
    }
}
