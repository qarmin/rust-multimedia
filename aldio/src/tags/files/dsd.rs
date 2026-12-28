//! ID3v2 in the files of DSD: at the end of DSF, whose header tells the place, and in a chunk of DSDIFF.

use std::ops::Range;

use super::{super::plan::Splice, outer::keep, read_tag};
use crate::{
    bytes::ByteReader,
    containers::dsd::{CHUNK_HEADER_BYTES, DFF_HEADER_BYTES, DSF_HEADER_BYTES, DSF_SIZES},
    control::Cancel,
    error::{Error, Result},
    input::Input,
    media::Endian,
    problem::Problems,
    tags::{
        TagEdit,
        data::Parts,
        diin::MasterInfo,
        id3v2::Id3v2,
        store::{TagStore, apply},
    },
};

const ID3: [u8; 4] = *b"ID3 ";
const MASTER_INFO: [u8; 4] = *b"DIIN";
const ID3V2_MAGIC: &[u8] = b"ID3";
const MAX_CHUNKS: usize = 1 << 12;
/// Place of the size of the whole file in DSDIFF.
const DFF_SIZE: u64 = 4;
const SIZE_BYTES: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dsf,
    Dsdiff,
}

pub(super) struct DsdFile {
    kind: Kind,
    start: u64,
    /// The old tag, with its header in DSDIFF, or an empty place for a new one. `None` when the file has no plain end.
    place: Option<Range<u64>>,
    /// Behind everything that belongs to the file.
    end: u64,
    /// The last chunk has an odd length and nothing behind it.
    lacks_padding: bool,
    tag: Option<Id3v2>,
    /// The names in DSDIFF, and the place of their chunk with its header.
    info: Option<(Range<u64>, MasterInfo)>,
}

impl DsdFile {
    pub(super) fn open_dsf(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        const WHAT: &str = "the header of DSF";
        let size = input.size();
        let header = input.exactly(start, DSF_HEADER_BYTES as usize, WHAT)?;
        let mut reader = ByteReader::new(header, start, Endian::Little, WHAT);
        reader.bytes((DSF_SIZES + SIZE_BYTES) as usize)?;
        let place = start.saturating_add(reader.u64()?);
        // Anything else at the told place is no tag, and must not be replaced.
        let has_tag =
            place >= start + DSF_HEADER_BYTES && place < size && input.up_to(place, ID3V2_MAGIC.len())? == ID3V2_MAGIC;
        let place = if has_tag { place..size } else { size..size };
        let tag = if has_tag { read(input, &place, problems)? } else { None };
        Ok(Self {
            kind: Kind::Dsf,
            start,
            place: Some(place),
            end: size,
            lacks_padding: false,
            tag,
            info: None,
        })
    }

    pub(super) fn open_dff(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let size = input.size();
        let mut offset = start + DFF_HEADER_BYTES;
        let mut found = Self {
            kind: Kind::Dsdiff,
            start,
            place: None,
            end: offset,
            lacks_padding: false,
            tag: None,
            info: None,
        };
        for _ in 0..MAX_CHUNKS {
            let header = input.up_to(offset, CHUNK_HEADER_BYTES)?;
            if header.len() < CHUNK_HEADER_BYTES {
                found.place.get_or_insert(offset..offset);
                break;
            }
            let mut reader = ByteReader::new(header, offset, Endian::Big, "the header of a chunk");
            let (id, len): ([u8; 4], u64) = (reader.array()?, reader.u64()?);
            let body = reader.offset();
            let end = body.saturating_add(len);
            if end > size {
                found.place = None;
                break;
            }
            let padded = (end + len % 2).min(size);
            found.lacks_padding = padded - end < len % 2;
            if id == ID3 && found.tag.is_none() {
                found.tag = read(input, &(body..end), problems)?;
                found.place = Some(offset..padded);
            }
            if id == MASTER_INFO && found.info.is_none() && !found.lacks_padding {
                let info = read_tag(input, &(body..end), "the names in DSDIFF")
                    .and_then(|data| MasterInfo::parse(data.bytes(), body, &input.control().cancel));
                found.info = keep(info, problems)?.map(|info| (offset..padded, info));
            }
            offset = padded;
            found.end = offset;
        }
        Ok(found)
    }

    pub(super) fn stores(&self) -> Vec<&dyn TagStore> {
        let tag = self.tag.iter().map(|tag| tag as &dyn TagStore);
        tag.chain(self.info.iter().map(|(_, info)| info as &dyn TagStore))
            .collect()
    }

    pub(super) fn edit(self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<Splice>> {
        let place = self
            .place
            .ok_or_else(|| Error::damaged("a chunk reaches beyond the end of the file", self.start))?;
        let mut tag = self.tag.unwrap_or_default();
        apply(&mut tag, edit, cancel)?;
        let header_bytes = match self.kind {
            Kind::Dsf => 0,
            Kind::Dsdiff => CHUNK_HEADER_BYTES as u64,
        };
        let room = (place.end - place.start).saturating_sub(header_bytes);
        let body = tag.render(usize::try_from(room).unwrap_or(0))?;
        let mut data = Parts::default();
        if body.len() > 0 {
            if self.kind == Kind::Dsdiff {
                if place.start == self.end && self.lacks_padding {
                    data.push(&[0]);
                }
                data.push(&ID3);
                data.push(&(body.len() as u64).to_be_bytes());
            }
            data.append(&body);
            if self.kind == Kind::Dsdiff && !body.len().is_multiple_of(2) {
                data.push(&[0]);
            }
        }
        let len = data.len() as u64;
        let info = match self.info {
            Some((place, info)) => edit_info(place, info, edit, cancel)?,
            None => None,
        };
        let (more, less) = info
            .as_ref()
            .map_or((0, 0), |(place, data)| (data.len() as u64, place.end - place.start));
        let new_size = (self.end - self.start + len + more).saturating_sub(place.end - place.start + less);
        let (field, numbers) = match self.kind {
            Kind::Dsf => {
                let tag = if len > 0 { place.start - self.start } else { 0 };
                (DSF_SIZES, [new_size.to_le_bytes(), tag.to_le_bytes()].concat())
            }
            Kind::Dsdiff => {
                let size = new_size.saturating_sub(CHUNK_HEADER_BYTES as u64);
                (DFF_SIZE, size.to_be_bytes().to_vec())
            }
        };
        let field = self.start + field;
        let numbers_place = field..field + numbers.len() as u64;
        let mut splices = vec![Splice::new(numbers_place, numbers.into()), Splice::new(place, data)];
        splices.extend(info.map(|(place, data)| Splice::new(place, data)));
        Ok(splices)
    }
}

/// The new chunk with names, `None` when it stays as it is.
fn edit_info(
    place: Range<u64>,
    mut info: MasterInfo,
    edit: &TagEdit,
    cancel: &Cancel,
) -> Result<Option<(Range<u64>, Parts)>> {
    let old = info.render();
    apply(&mut info, edit, cancel)?;
    let new = info.render();
    if new == old {
        return Ok(None);
    }
    let mut data = Parts::default();
    if !new.is_empty() {
        data.push(&MASTER_INFO);
        data.push(&(new.len() as u64).to_be_bytes());
        data.push(&new);
    }
    Ok(Some((place, data)))
}

fn read(input: &mut Input<'_>, place: &Range<u64>, problems: &mut Problems) -> Result<Option<Id3v2>> {
    let read = read_tag(input, place, "an ID3v2 tag")
        .and_then(|data| Id3v2::parse(&data, place.start, problems, &input.control().cancel));
    keep(read, problems)
}
