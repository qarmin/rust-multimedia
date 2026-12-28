//! Silent frames in the place of lost ones, in a program stream whose other packets stay as they are: what is left of the lost frames is overwritten, and new packets take the rest.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    PACK, PRIVATE, PsFile,
    headers::{Header, Id, pack_bytes, sound_in, told_bytes},
    writer::{
        LEAST_PACKET_BYTES, PACK_BYTES, PACKET_HEADER_BYTES, PRIVATE_BYTES, add_filler, packet_start, time_fields,
    },
};
use crate::{
    containers::pieces::{Piece, place_in_file},
    error::Result,
    input::Input,
    output::Output,
};

/// Longer than every header of a packet with what private sound has in front of it.
const MOST_HEADER_BYTES: u64 = 300;

/// A change of a file at one place.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    Overwrite(u64, Vec<u8>),
    Insert(u64, Vec<u8>),
}

impl Edit {
    const fn place(&self) -> u64 {
        match self {
            Self::Overwrite(place, _) | Self::Insert(place, _) => *place,
        }
    }
}

/// How the packets of a file look around a place where new ones are added.
pub(super) struct Neighbour {
    /// Where the packet begins, or the pack when that begins with the packet.
    pub(super) place: u64,
    /// Where the packet begins.
    start: u64,
    pack: Vec<u8>,
    /// The end of the packet.
    pub(super) end: u64,
    /// Packets of MPEG-1 have shorter headers.
    is_old: bool,
}

impl Neighbour {
    /// `body` is the place of the sound of a packet.
    pub(super) fn find(input: &mut Input<'_>, id: Id, body: u64) -> Result<Option<Self>> {
        let from = body.saturating_sub(MOST_HEADER_BYTES);
        let data = input.up_to(from, (body - from) as usize + PRIVATE_BYTES)?;
        let before = (body - from) as usize;
        let prefix = [0, 0, 1, id.code];
        let leads_here = |start: usize| {
            let packet = data.get(start..)?;
            let header = Header::parse(packet)?;
            let skipped = sound_in(id.code, packet.get(header.bytes..)?)?.2;
            (start + header.bytes + skipped == before).then_some(())
        };
        let starts: Vec<usize> = memchr::memmem::find_iter(data, &prefix).collect();
        let Some(&start) = starts.iter().rev().find(|&&start| leads_here(start).is_some()) else {
            return Ok(None);
        };
        let packet = data.get(start..).unwrap_or_default();
        let end = from + (start + told_bytes(packet).unwrap_or(0)) as u64;
        let is_old = data
            .get(start + LEAST_PACKET_BYTES)
            .is_none_or(|first| first >> 6 != 0b10);
        let packs = memchr::memmem::find_iter(data.get(..start).unwrap_or_default(), &[0, 0, 1, PACK]);
        let pack = packs
            .filter(|&pack| data.get(pack..).and_then(pack_bytes) == Some(start - pack))
            .last();
        let pack = pack.unwrap_or(start);
        Ok(Some(Self {
            place: from + pack as u64,
            start: from + start as u64,
            pack: data.get(pack..start).unwrap_or_default().to_vec(),
            end,
            is_old,
        }))
    }

    /// Room for the sound of a new packet with `own_bytes` in front of it.
    pub(super) const fn room(&self, own_bytes: usize) -> usize {
        PACK_BYTES - self.pack.len() - PACKET_HEADER_BYTES - own_bytes
    }

    /// Adds a packet without a time. `own` is what private sound has in front, and together with `sound` it is no longer than the room.
    pub(super) fn add_packet(&self, code: u8, own: &[u8], sound: &[u8], packets: &mut Vec<u8>) {
        const NO_TIME_OF_MPEG_1: u8 = 0x0f;
        packets.extend_from_slice(&self.pack);
        let left = self.room(own.len()) - sound.len();
        let more = if left < LEAST_PACKET_BYTES { left } else { 0 };
        let header = if self.is_old {
            [NO_TIME_OF_MPEG_1].to_vec()
        } else {
            time_fields(None, more)
        };
        packets.extend(packet_start(code, header.len() + own.len() + sound.len()));
        packets.extend(header);
        packets.extend_from_slice(own);
        packets.extend_from_slice(sound);
        if !self.is_old {
            add_filler(packets, left - more);
        }
    }

    /// Packets with `sound`, whose frames begin at the multiples of `frame_bytes` from a place `before` its start.
    fn packets(&self, id: Id, sound: &[u8], frame_bytes: usize, before: usize) -> Vec<u8> {
        let room = self.room(if id.code == PRIVATE { PRIVATE_BYTES } else { 0 });
        let mut packets = Vec::new();
        let mut done = before;
        for part in sound.chunks(room) {
            let mut own = Vec::new();
            if id.code == PRIVATE {
                let ahead = done.next_multiple_of(frame_bytes) - done;
                let count = (part.len().saturating_sub(ahead)).div_ceil(frame_bytes);
                // Counted from the last byte of this number; 0 when no frame begins here.
                let place = if count == 0 { 0 } else { ahead + 1 };
                own.extend([id.private.unwrap_or_default(), count as u8]);
                own.extend((place as u16).to_be_bytes());
            }
            self.add_packet(id.code, &own, part, &mut packets);
            done += part.len();
        }
        packets
    }
}

impl PsFile {
    /// Puts `frames`, which all have `frame_bytes`, in the place of a part of the sound. `None` when they are too short or there is no place for new packets.
    pub(crate) fn fill(
        &self,
        input: &mut Input<'_>,
        part: Range<u64>,
        frames: &[u8],
        frame_bytes: usize,
    ) -> Result<Option<Vec<Edit>>> {
        let part_bytes = (part.end - part.start) as usize;
        let Some(missing) = frames.len().checked_sub(part_bytes) else {
            return Ok(None);
        };
        let mut edits = Vec::new();
        if missing == 0 {
            self.overwrite(part.start, frames, &mut edits);
            return Ok(Some(edits));
        }
        let first = self.pieces.partition_point(|piece| piece.in_stream < part.start).max(1);
        let behind = self.pieces.partition_point(|piece| piece.in_stream <= part.end);
        // Most of the file is missing, or is something else, where the packets were lost.
        let distance = |&index: &usize| {
            let (last, next) = (self.pieces.get(index - 1)?, self.pieces.get(index)?);
            Some(next.in_file.saturating_sub(last.place_of(next.in_stream)))
        };
        let Some(next) = (first..behind)
            .max_by_key(distance)
            .and_then(|index| self.pieces.get(index))
        else {
            return Ok(None);
        };
        let Some(neighbour) = Neighbour::find(input, self.id, next.in_file)? else {
            return Ok(None);
        };
        let before = (next.in_stream - part.start) as usize;
        let (start, rest) = frames.split_at(before);
        let (new, end) = rest.split_at(missing);
        self.overwrite(part.start, start, &mut edits);
        edits.push(Edit::Insert(
            neighbour.place,
            neighbour.packets(self.id, new, frame_bytes, before),
        ));
        self.overwrite(next.in_stream, end, &mut edits);
        Ok(Some(edits))
    }

    fn overwrite(&self, start: u64, mut sound: &[u8], edits: &mut Vec<Edit>) {
        let mut place = start;
        while !sound.is_empty() {
            let next = self.pieces.partition_point(|piece| piece.in_stream <= place);
            let room = self.pieces.get(next).map_or(u64::MAX, |next| next.in_stream - place);
            let (part, rest) = sound.split_at(sound.len().min(usize::try_from(room).unwrap_or(usize::MAX)));
            edits.push(Edit::Overwrite(place_in_file(&self.pieces, place), part.to_vec()));
            place += part.len() as u64;
            sound = rest;
        }
    }
}

/// Whether a place is in one of the parts.
pub(super) fn is_in(parts: &[Range<u64>], place: u64) -> bool {
    let index = parts.partition_point(|part| part.end <= place);
    parts.get(index).is_some_and(|part| part.start <= place)
}

/// Adds new packets for those that are left out because they miss bytes, with the sound that is there and a right length. `edits` already has all changes of that sound.
pub(super) fn keep_cut_packets(
    input: &mut Input<'_>,
    (id, pieces, size): (Id, &[Piece], u64),
    foreign: &[Range<u64>],
    edits: &mut Vec<Edit>,
) -> Result<()> {
    edits.sort_by_key(Edit::place);
    let mut packets = Vec::new();
    let ends = pieces.iter().skip(1).map(|next| next.in_stream).chain([size]);
    for (piece, end) in pieces.iter().zip(ends) {
        if piece.is_silence() || !is_in(foreign, piece.in_file) {
            continue;
        }
        let Some(neighbour) = Neighbour::find(input, id, piece.in_file)? else {
            continue;
        };
        let header_bytes = (piece.in_file - neighbour.start) as usize;
        let sound_bytes = (end - piece.in_stream) as usize;
        let body_bytes = header_bytes + sound_bytes - LEAST_PACKET_BYTES;
        if sound_bytes == 0 || body_bytes > usize::from(u16::MAX) {
            continue;
        }
        let packet = input.exactly(neighbour.start, header_bytes + sound_bytes, "a packet of the sound")?;
        let mut packet = packet.to_vec();
        for (new, old) in packet_start(id.code, body_bytes).into_iter().zip(&mut packet) {
            *old = new;
        }
        let first = edits.partition_point(|edit| edit.place() < piece.in_file);
        let of_packet = edits.iter().skip(first);
        for edit in of_packet.take_while(|edit| edit.place() < piece.in_file + sound_bytes as u64) {
            let Edit::Overwrite(place, data) = edit else {
                continue;
            };
            let place = place.checked_sub(neighbour.start).map(|place| place as usize);
            let old = place.and_then(|place| packet.get_mut(place..)?.get_mut(..data.len()));
            if let Some(old) = old {
                old.copy_from_slice(data);
            }
        }
        packets.push(Edit::Insert(neighbour.start, packet));
    }
    edits.extend(packets);
    Ok(())
}

/// Copies a file from `start` on with all edits, but without its `foreign` parts.
pub(super) fn copy_edited(
    input: &mut Input<'_>,
    start: u64,
    foreign: &[Range<u64>],
    mut edits: Vec<Edit>,
    out: &mut Output<'_>,
) -> Result<()> {
    edits.sort_by_key(Edit::place);
    let mut foreign = foreign.iter().peekable();
    let mut end = start;
    let mut copy_to = |place: u64, out: &mut Output<'_>, input: &mut Input<'_>, end: &mut u64| -> Result<()> {
        while let Some(part) = foreign.next_if(|part| part.start <= place) {
            if part.start > *end {
                out.copy(input, *end..part.start)?;
            }
            *end = part.end.max(*end);
        }
        if place > *end {
            out.copy(input, *end..place)?;
            *end = place;
        }
        Ok(())
    };
    for edit in edits {
        copy_to(edit.place(), out, input, &mut end)?;
        match edit {
            Edit::Insert(_, data) => out.write(&data)?,
            Edit::Overwrite(place, data) if place == end => {
                out.write(&data)?;
                end += data.len() as u64;
            }
            // In a part that is left out, see [`keep_cut_packets`].
            Edit::Overwrite(..) => {}
        }
    }
    let size = input.size();
    copy_to(size, out, input, &mut end)?;
    out.flush()
}
