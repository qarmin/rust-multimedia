//! What can still be read of a file whose sizes or tables are wrong, and the chunks that a new file needs.

use alloc::vec::Vec;
use core::ops::Range;

use memchr::memmem;

use super::{
    CHUNK_HEADER_BYTES, Description, EDIT_COUNT_BYTES, FILE_HEADER_BYTES, MAX_CHUNKS, PacketTable, Packets,
    UNKNOWN_SIZE, track_of,
};
use crate::{
    containers::channel_order::{ChannelOrder, LAYOUT_BYTES},
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
};

const TABLE: &[u8; 4] = b"pakt";
/// Of the size of all packets in the description.
const PACKET_BYTES_OFFSET: u64 = 16;

#[derive(Debug, Clone)]
struct Chunk {
    id: [u8; 4],
    start: u64,
    body: Range<u64>,
    /// Where it should end.
    declared_end: u64,
}

#[derive(Debug)]
pub(crate) struct Remains {
    description: Description,
    /// Where the size of all packets stands.
    packet_bytes_place: u64,
    pub(crate) track: Track,
    /// Offset of each packet in the old file and its first sample, and the end of the last one; `None` without a table.
    pub(crate) packets: Option<Vec<(u64, u64)>>,
    pub(crate) priming: u32,
    /// Samples to be played, 0 when that is not known.
    pub(crate) valid: u64,
    /// The sound without what follows it.
    pub(crate) region: Range<u64>,
    /// `None` when nothing told it.
    pub(crate) declared_end: Option<u64>,
    /// Whole chunks in front of the sound and behind it that belong into a new file.
    others: [Vec<Range<u64>>; 2],
}

fn read_chunk(input: &mut Input<'_>, start: u64) -> Result<Option<Chunk>> {
    let size = input.size();
    let header = input.up_to(start, CHUNK_HEADER_BYTES)?;
    let (Some(&id), Some(&len)) = (header.first_chunk(), header.last_chunk()) else {
        return Ok(None);
    };
    if header.len() < CHUNK_HEADER_BYTES {
        return Ok(None);
    }
    let len = i64::from_be_bytes(len);
    let body = start + CHUNK_HEADER_BYTES as u64;
    let declared_end = match u64::try_from(len) {
        Ok(len) => body.saturating_add(len),
        Err(_) if id == *b"data" && len == UNKNOWN_SIZE => size,
        Err(_) => return Ok(None),
    };
    Ok(Some(Chunk {
        id,
        start,
        body: body..declared_end.min(size),
        declared_end,
    }))
}

fn read_chunks(input: &mut Input<'_>, mut start: u64) -> Result<Vec<Chunk>> {
    let mut chunks = Vec::new();
    while chunks.len() < MAX_CHUNKS
        && let Some(chunk) = read_chunk(input, start)?
    {
        start = chunk.declared_end;
        chunks.push(chunk);
    }
    Ok(chunks)
}

/// Looks for a table of packets inside of what should be sound.
fn find_table(input: &mut Input<'_>, place: Range<u64>) -> Result<Option<Chunk>> {
    const PIECE_BYTES: usize = 1 << 16;
    /// Numbers of packets and samples in front of the list.
    const FIELDS_BYTES: u64 = 24;
    let mut start = place.start;
    while start < place.end {
        let len = usize::try_from(place.end - start)
            .unwrap_or(usize::MAX)
            .min(PIECE_BYTES);
        let data = input.up_to(start, len)?;
        let read = data.len();
        let names: Vec<_> = memmem::find_iter(data, TABLE).map(|at| start + at as u64).collect();
        for name in names {
            let Some(chunk) = read_chunk(input, name)?.filter(|chunk| chunk.declared_end == chunk.body.end) else {
                continue;
            };
            let bytes = chunk.body.end - chunk.body.start;
            let count = input.up_to(chunk.body.start, size_of::<u64>())?.first_chunk();
            let count = count.map_or(u64::MAX, |count| u64::from_be_bytes(*count));
            if bytes >= FIELDS_BYTES && count <= bytes {
                return Ok(Some(chunk));
            }
        }
        if read < len || read <= TABLE.len() {
            break;
        }
        // A name may lie across two pieces.
        start += (read - TABLE.len() + 1) as u64;
    }
    Ok(None)
}

impl Remains {
    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let size = input.size();
        let mut chunks = read_chunks(input, start + FILE_HEADER_BYTES)?;
        let sound = chunks.iter().position(|chunk| chunk.id == *b"data");
        let sound = sound.ok_or_else(|| Error::truncated("the file ends before the sound", size))?;
        if !chunks
            .iter()
            .any(|chunk| chunk.id == *TABLE && chunk.body.end == chunk.declared_end)
        {
            let place = chunks.get(sound).map_or(size, |chunk| chunk.body.start);
            let found = find_table(input, place..size)?;
            chunks.truncate(sound + 1);
            if let Some(table) = found {
                chunks.push(table.clone());
                chunks.extend(read_chunks(input, table.declared_end)?);
            }
        }
        let find = |id: &[u8; 4]| chunks.iter().find(|chunk| chunk.id == *id);
        let read = |input: &mut Input<'_>, id: &[u8; 4], most: u64| -> Result<Vec<u8>> {
            let Some(chunk) = find(id) else {
                return Ok(Vec::new());
            };
            let len = (chunk.body.end - chunk.body.start).min(most) as usize;
            Ok(input.up_to(chunk.body.start, len)?.to_vec())
        };
        let description =
            find(b"desc").ok_or_else(|| Error::truncated("the description of the sound is missing", size))?;
        let description_start = description.body.start;
        let mut description = Description::read(input, &description.body)?;
        let order = ChannelOrder::parse(&read(input, b"chan", LAYOUT_BYTES as u64)?);
        let cookie = read(input, b"kuki", 1 << 16)?;
        #[cfg_attr(not(feature = "flac"), expect(unused_mut, reason = "only FLAC tells more"))]
        let mut track = track_of(&description, order, &cookie)?;
        if !matches!(track.codec, Codec::Pcm(_) | Codec::Adpcm(_) | Codec::Gsm(_)) {
            // Packets of all other codecs have different sizes, whatever a damaged description says.
            description.packet_bytes = 0;
        }
        #[cfg_attr(not(feature = "flac"), expect(unused_mut, reason = "only FLAC tells more"))]
        let mut table = match find(TABLE) {
            Some(table) => match PacketTable::read(input, &table.body, &description) {
                Ok(table) => Some(table),
                Err(error) if error.is_damage() => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        let sound_chunk = chunks
            .get(sound)
            .ok_or_else(|| Error::truncated("the sound is missing", size))?;
        let region_start = (sound_chunk.body.start + EDIT_COUNT_BYTES).min(size);
        #[cfg(feature = "flac")]
        super::flac::complete(input, &description, &mut track, &mut table, region_start)?;
        let next = chunks
            .get(sound + 1)
            .map_or(sound_chunk.body.end, |next| next.start.min(sound_chunk.body.end));
        let region = region_start..next.max(region_start);
        let (priming, valid) = table.as_ref().map_or((0, 0), |table| (table.priming, table.valid));
        let packets = table.and_then(|table| table.packets).and_then(|packets| match packets {
            Packets::Each(starts) => Some(starts),
            Packets::Same { .. } => None,
        });
        let packets = packets.map(|starts| {
            let absolute = |(offset, sample): (u64, u64)| (offset.saturating_add(region_start), sample);
            starts.into_iter().map(absolute).collect()
        });
        let is_table_needed = description.packet_bytes == 0 || !matches!(track.codec, Codec::Pcm(_));
        let others = [chunks.get(..sound), chunks.get(sound + 1..)].map(|chunks| {
            let others = chunks.unwrap_or_default().iter();
            // Chunks that are cut off are left out, and so are room for changes and views of the sound.
            let others = others.filter(|chunk| {
                let is_replaced = chunk.id == *TABLE && is_table_needed;
                chunk.declared_end <= size
                    && !is_replaced
                    && !matches!(&chunk.id, b"data" | b"free" | b"ovvw" | b"peak")
            });
            others.map(|chunk| chunk.start..chunk.declared_end).collect()
        });
        Ok(Self {
            packet_bytes_place: description_start + PACKET_BYTES_OFFSET,
            declared_end: Some(sound_chunk.declared_end),
            description,
            track,
            packets,
            priming,
            valid,
            region,
            others,
        })
    }

    /// Bytes of a block, for codecs whose blocks are all alike.
    pub(crate) const fn block_bytes(&self) -> Option<u32> {
        let bytes = self.description.packet_bytes;
        if bytes > 0 && matches!(self.track.codec, Codec::Pcm(_) | Codec::Adpcm(_) | Codec::Gsm(_)) {
            Some(bytes)
        } else {
            None
        }
    }

    /// Copies the chunks in front of the sound with what the description should say.
    pub(crate) fn copy_start(&self, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<()> {
        const FILE_HEADER: [u8; FILE_HEADER_BYTES as usize] = *b"caff\0\x01\0\0";
        out.write(&FILE_HEADER)?;
        let bytes = self.description.packet_bytes.to_be_bytes();
        let place = self.packet_bytes_place..self.packet_bytes_place + bytes.len() as u64;
        for chunk in self.others.iter().take(1).flatten() {
            if chunk.contains(&place.start) {
                out.copy(input, chunk.start..place.start)?;
                out.write(&bytes)?;
                out.copy(input, place.end..chunk.end)?;
            } else {
                out.copy(input, chunk.clone())?;
            }
        }
        Ok(())
    }

    /// Copies the chunks behind the sound.
    pub(crate) fn copy_end(&self, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<()> {
        let mut chunks = self.others.iter().skip(1).flatten();
        chunks.try_for_each(|chunk| out.copy(input, chunk.clone()))
    }

    /// The chunk `pakt` for packets of these bytes and samples.
    pub(crate) fn table(&self, packets: &[(u32, u32)], valid: u64) -> Vec<u8> {
        let mut sizes = Vec::new();
        for &(bytes, samples) in packets {
            if self.description.packet_bytes == 0 {
                push_number(&mut sizes, bytes);
            }
            if self.description.packet_samples == 0 {
                push_number(&mut sizes, samples);
            }
        }
        let all: u64 = packets.iter().map(|&(_, samples)| u64::from(samples)).sum();
        let remainder = all.saturating_sub(valid).saturating_sub(u64::from(self.priming));
        let mut out = header(*TABLE, 24 + sizes.len() as u64);
        out.extend((packets.len() as u64).to_be_bytes());
        out.extend(valid.to_be_bytes());
        out.extend(self.priming.to_be_bytes());
        out.extend(u32::try_from(remainder).unwrap_or(u32::MAX).to_be_bytes());
        out.append(&mut sizes);
        out
    }
}

/// The header of a chunk.
pub(crate) fn header(id: [u8; 4], body_bytes: u64) -> Vec<u8> {
    [&id[..], &body_bytes.to_be_bytes()].concat()
}

/// Seven bits in each byte, the highest ones first.
fn push_number(out: &mut Vec<u8>, number: u32) {
    for index in (0..5).rev() {
        let rest = number >> (7 * index);
        if rest > 0 || index == 0 {
            let more = if index > 0 { 0x80 } else { 0 };
            out.push((rest & 0x7f) as u8 | more);
        }
    }
}
