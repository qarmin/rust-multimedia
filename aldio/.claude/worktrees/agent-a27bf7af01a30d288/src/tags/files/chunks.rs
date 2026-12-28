//! Chunks of WAV and AIFF: the list INFO and ID3v2.

use std::ops::Range;

use super::{super::plan::Splice, outer::keep, read_tag};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    media::Endian,
    problem::Problems,
    tags::{
        TagEdit,
        data::Parts,
        id3v2::Id3v2,
        info::{FORM, InfoList},
        store::{TagStore, apply},
    },
};

const HEADER_BYTES: u64 = 8;
const FORM_BYTES: u64 = 4;
const LIST: [u8; 4] = *b"LIST";
/// In WAV; programs also write the name that AIFF uses.
const WAV_ID3: [u8; 4] = *b"id3 ";
const ID3: [u8; 4] = *b"ID3 ";
/// Unused room.
const JUNK: [u8; 4] = *b"JUNK";
const MAX_CHUNKS: usize = 1 << 16;

enum Kind {
    Info(InfoList),
    Id3(Id3v2),
}

struct Part {
    id: [u8; 4],
    /// With the header and the padding.
    place: Range<u64>,
    kind: Kind,
}

pub(super) struct ChunkFile {
    start: u64,
    magic: [u8; 4],
    endian: Endian,
    /// Behind the last chunk, `None` when the file has no plain end.
    end: Option<u64>,
    parts: Vec<Part>,
}

impl ChunkFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let header = input.exactly(start, (HEADER_BYTES + FORM_BYTES) as usize, "the header of the file")?;
        let magic = *header.first_chunk().unwrap_or(b"RIFF");
        let endian = match &magic {
            b"RIFX" | b"FORM" => Endian::Big,
            _ => Endian::Little,
        };
        let size = input.size();
        let mut parts = Vec::new();
        let mut offset = start + HEADER_BYTES + FORM_BYTES;
        let mut end = Some(offset);
        for _ in 0..MAX_CHUNKS {
            let header = input.up_to(offset, HEADER_BYTES as usize)?;
            let Some((&id, len)) = header.split_first_chunk::<4>() else {
                break;
            };
            let Some(&len) = len.first_chunk() else { break };
            let len = match endian {
                Endian::Little => u32::from_le_bytes(len),
                Endian::Big => u32::from_be_bytes(len),
            };
            let body = offset + HEADER_BYTES..offset + HEADER_BYTES + u64::from(len);
            if body.end > size {
                end = None;
                break;
            }
            // The last byte of padding may be missing.
            let padded = (body.end + u64::from(len % 2)).min(size);
            if let Some(kind) = read_part(input, id, &body, endian, problems)? {
                parts.push(Part {
                    id,
                    place: offset..padded,
                    kind,
                });
            }
            offset = padded;
            end = Some(offset);
        }
        Ok(Self {
            start,
            magic,
            endian,
            end,
            parts,
        })
    }

    /// ID3 first, because it holds more.
    pub(super) fn stores(&self) -> Vec<&dyn TagStore> {
        let mut stores: Vec<&dyn TagStore> = Vec::new();
        for part in &self.parts {
            match &part.kind {
                Kind::Id3(tag) => stores.insert(0, tag),
                Kind::Info(tag) => stores.push(tag),
            }
        }
        stores
    }

    pub(super) fn edit(mut self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<Splice>> {
        let is_aiff = self.magic == *b"FORM";
        if !matches!(&self.magic, b"RIFF" | b"RIFX" | b"FORM") {
            return Err(Error::unsupported("writing tags into WAV with long sizes"));
        }
        let Some(end) = self.end else {
            return Err(Error::damaged("a chunk reaches beyond the end of the file", self.start));
        };
        if !self.parts.iter().any(|part| matches!(part.kind, Kind::Id3(_))) {
            self.parts.push(Part {
                id: if is_aiff { ID3 } else { WAV_ID3 },
                place: end..end,
                kind: Kind::Id3(Id3v2::default()),
            });
        }
        let mut splices = Vec::new();
        let mut new_end = i128::from(end);
        let lacks_padding = (end - self.start) % 2 == 1;
        for Part { id, place, kind } in std::mem::take(&mut self.parts) {
            let room = place.end - place.start;
            let body = match kind {
                Kind::Info(mut tag) => {
                    apply(&mut tag, edit, cancel)?;
                    tag.render()
                }
                Kind::Id3(mut tag) => {
                    apply(&mut tag, edit, cancel)?;
                    tag.render(room.saturating_sub(HEADER_BYTES) as usize)?
                }
            };
            let mut data = Parts::default();
            if body.len() > 0 {
                if place.start == end && lacks_padding {
                    data.push(&[0]);
                }
                // Only an ID3 tag of odd length at the end of the file has no byte of padding.
                self.endian_chunk(&mut data, id, &body);
            }
            // A shorter list leaves room, which only WAV has a chunk for.
            if let Some(left) = room.checked_sub(data.len() as u64)
                && left >= HEADER_BYTES
                && left % 2 == 0
                && !is_aiff
                && data.len() > 0
            {
                let mut zeros = Parts::default();
                zeros.push_zeros((left - HEADER_BYTES) as usize);
                self.endian_chunk(&mut data, JUNK, &zeros);
            }
            new_end += data.len() as i128 - i128::from(room);
            splices.push(Splice::new(place, data));
        }
        let size = u32::try_from(new_end - i128::from(self.start + HEADER_BYTES))
            .map_err(|_| Error::unsupported("a file of more than 4 GiB"))?;
        let field = self.start + FORM_BYTES;
        let place = field..field + size_of::<u32>() as u64;
        splices.push(Splice::new(place, self.endian_bytes(size).to_vec().into()));
        Ok(splices)
    }

    const fn endian_bytes(&self, number: u32) -> [u8; 4] {
        match self.endian {
            Endian::Little => number.to_le_bytes(),
            Endian::Big => number.to_be_bytes(),
        }
    }

    fn endian_chunk(&self, data: &mut Parts, id: [u8; 4], body: &Parts) {
        data.push(&id);
        data.push(&self.endian_bytes(body.len() as u32));
        data.append(body);
        if !body.len().is_multiple_of(2) {
            data.push(&[0]);
        }
    }
}

fn read_part(
    input: &mut Input<'_>,
    id: [u8; 4],
    body: &Range<u64>,
    endian: Endian,
    problems: &mut Problems,
) -> Result<Option<Kind>> {
    match id {
        LIST if input.up_to(body.start, FORM.len())? == FORM => {
            let place = body.start + FORM_BYTES..body.end;
            let read =
                read_tag(input, &place, "the list INFO").and_then(|data| InfoList::parse(&data, place.start, endian));
            Ok(keep(read, problems)?.map(Kind::Info))
        }
        WAV_ID3 | ID3 => {
            let read = read_tag(input, body, "an ID3v2 tag")
                .and_then(|data| Id3v2::parse(&data, body.start, problems, &input.control().cancel));
            Ok(keep(read, problems)?.map(Kind::Id3))
        }
        _ => Ok(None),
    }
}
