//! Where the chunk `info` of the Core Audio Format is. Nothing in such a file counts from its start, so chunks may move.

use std::ops::Range;

use super::{super::plan::Splice, outer::keep, read_tag};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    problem::Problems,
    tags::{TagEdit, caf::CafInfo, data::Parts, store::apply},
};

const FILE_HEADER_BYTES: u64 = 8;
const HEADER_BYTES: usize = 12;
const INFO: [u8; 4] = *b"info";
const SOUND: [u8; 4] = *b"data";
const MAX_CHUNKS: usize = 1 << 16;
/// Room for later changes behind tags that did not fit.
const NEW_ROOM: usize = 1024;

pub(super) struct CafFile {
    /// Where the tags are with their header, or an empty place in front of the sound.
    place: Option<Range<u64>>,
    pub(super) tag: Option<CafInfo>,
}

impl CafFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let size = input.size();
        let mut offset = start + FILE_HEADER_BYTES;
        let mut sound = None;
        for _ in 0..MAX_CHUNKS {
            let header = input.up_to(offset, HEADER_BYTES)?;
            let Some((&id, Ok(len))) = header
                .split_first_chunk::<4>()
                .map(|(id, len)| (id, <[u8; 8]>::try_from(len)))
            else {
                break;
            };
            let body = offset + HEADER_BYTES as u64;
            // Also the end of a sound whose size is not known.
            let end = body.saturating_add(u64::from_be_bytes(len));
            if id == SOUND {
                sound.get_or_insert(offset);
            }
            if end > size {
                break;
            }
            if id == INFO {
                let read = read_tag(input, &(body..end), "the tags")
                    .and_then(|data| CafInfo::parse(&data, body, &input.control().cancel));
                return Ok(Self {
                    place: Some(offset..end),
                    tag: keep(read, problems)?,
                });
            }
            offset = end;
        }
        Ok(Self {
            place: sound.map(|sound| sound..sound),
            tag: None,
        })
    }

    pub(super) fn edit(self, edit: &TagEdit, cancel: &Cancel) -> Result<Splice> {
        let place = self
            .place
            .ok_or_else(|| Error::damaged("the file has no sound", FILE_HEADER_BYTES))?;
        let mut tag = self.tag.unwrap_or_default();
        apply(&mut tag, edit, cancel)?;
        let body = tag.render();
        let mut data = Parts::default();
        if body.len() == 0 {
            return Ok(Splice::new(place, data));
        }
        let room = (place.end - place.start).saturating_sub(HEADER_BYTES as u64) as usize;
        let left = room.checked_sub(body.len()).unwrap_or(NEW_ROOM);
        data.push(&INFO);
        data.push(&((body.len() + left) as u64).to_be_bytes());
        data.append(&body);
        data.push_zeros(left);
        Ok(Splice::new(place, data))
    }
}
