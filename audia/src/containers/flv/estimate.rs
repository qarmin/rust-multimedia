//! Length and bit rate of a long file from its start, its end and some places in between, for lists of songs.

use core::ops::Range;

use super::{
    tag::{Kind, SIZE_BYTES, Sound, TAG_HEADER_BYTES, Tag},
    walk::{Packet, Role, TagPlace, Walk, find_tag},
};
use crate::{error::Result, input::Input};

/// Tags at the start, enough for the description and the usual length of a packet.
const FIRST_TAGS: usize = 512;
/// Tags at the end among which the last one with sound has to be.
const LAST_TAGS: usize = 1 << 12;
const PLACES: u64 = 32;
/// Read in each place.
const PLACE_PACKETS: usize = 32;
const PLACE_TAGS: usize = 256;

pub(super) struct Estimate {
    /// The start of the file and its last packet.
    pub(super) walk: Walk,
    pub(super) bytes_per_tick: f64,
}

/// `None` when the file is damaged where it was looked at, or its times go back; then only counting helps.
pub(super) fn estimate(input: &mut Input<'_>, first: u64) -> Result<Option<Estimate>> {
    let mut walk = Walk::begin(input, first, FIRST_TAGS)?;
    let Some(sound) = walk
        .sound
        .filter(|sound| walk.problems.is_empty() && sound.new_codec.is_none())
    else {
        return Ok(None);
    };
    // Their lengths are only told by all of their tags.
    #[cfg(feature = "std")]
    if !walk.other_tracks().is_empty() {
        return Ok(None);
    }
    let Some((last, end_time)) = last_packet(input, first, sound)? else {
        return Ok(None);
    };
    if walk.tags.last().is_none_or(|tag| tag.offset >= last.offset) {
        return Ok(None);
    }
    let Some(bytes_per_tick) = measure(input, first..last.offset, sound, end_time)? else {
        return Ok(None);
    };
    walk.tags.push(last);
    Ok(Some(Estimate { walk, bytes_per_tick }))
}

/// Goes back from the end of the file, where every tag is followed by its size. Also tells its time.
fn last_packet(input: &mut Input<'_>, first: u64, sound: Sound) -> Result<Option<(TagPlace, i32)>> {
    let mut end = input.size();
    for _ in 0..LAST_TAGS {
        let Some(size_place) = end.checked_sub(SIZE_BYTES as u64) else {
            break;
        };
        let Some(&size) = input.up_to(size_place, SIZE_BYTES)?.first_chunk() else {
            break;
        };
        let len = u64::from(u32::from_be_bytes(size));
        let Some(offset) = size_place.checked_sub(len).filter(|&offset| offset >= first) else {
            break;
        };
        let header_bytes = sound.header_bytes();
        let start = input.up_to(offset, TAG_HEADER_BYTES + header_bytes)?;
        let Some(tag) = Tag::parse(start).filter(|tag| tag.len() == len) else {
            break;
        };
        let is_packet = match start.get(TAG_HEADER_BYTES..) {
            Some([byte, rest @ ..]) if tag.kind == Kind::Sound && tag.bytes as usize > header_bytes => {
                if Sound::new(*byte).format != sound.format {
                    break;
                }
                sound.format != Sound::AAC || rest.first() != Some(&0)
            }
            _ => false,
        };
        if is_packet {
            let place = TagPlace {
                offset,
                bytes: tag.bytes,
                time: Some(tag.time),
                role: Role::Packet,
                packet: Packet {
                    start: header_bytes as u32,
                    bytes: tag.bytes - header_bytes as u32,
                },
            };
            return Ok(Some((place, tag.time)));
        }
        end = offset;
    }
    Ok(None)
}

/// Bytes of sound for each millisecond, `None` when the times do not rise from place to place.
fn measure(input: &mut Input<'_>, part: Range<u64>, sound: Sound, end_time: i32) -> Result<Option<f64>> {
    let step = (part.end - part.start) / PLACES;
    let (mut bytes, mut ticks) = (0, 0);
    let mut latest = i32::MIN;
    for place in 0..PLACES {
        let Some(offset) = find_tag(input, part.start + step * place..part.end, &mut 0)? else {
            continue;
        };
        let Some(piece) = read_piece(input, offset, sound)? else {
            continue;
        };
        if piece.start < latest {
            return Ok(None);
        }
        latest = piece.start;
        bytes += piece.bytes;
        ticks += piece.ticks;
    }
    Ok((ticks > 0 && latest <= end_time).then(|| bytes as f64 / ticks as f64))
}

/// Some packets that follow each other.
struct Piece {
    start: i32,
    /// Without the last packets, whose duration only the next one would tell.
    bytes: u64,
    ticks: u64,
}

fn read_piece(input: &mut Input<'_>, mut offset: u64, sound: Sound) -> Result<Option<Piece>> {
    let header_bytes = sound.header_bytes() as u32;
    let mut found: Option<Piece> = None;
    let (mut bytes, mut packets) = (0, 0);
    for _ in 0..PLACE_TAGS {
        let Some(tag) = Tag::parse(input.up_to(offset, TAG_HEADER_BYTES)?) else {
            break;
        };
        offset += tag.len() + SIZE_BYTES as u64;
        if tag.kind != Kind::Sound || tag.bytes <= header_bytes {
            continue;
        }
        let piece = found.get_or_insert(Piece {
            start: tag.time,
            bytes: 0,
            ticks: 0,
        });
        let passed = u64::try_from(i64::from(tag.time) - i64::from(piece.start)).unwrap_or(0);
        if passed > piece.ticks {
            (piece.bytes, piece.ticks) = (bytes, passed);
        }
        bytes += u64::from(tag.bytes - header_bytes);
        packets += 1;
        if packets == PLACE_PACKETS {
            break;
        }
    }
    Ok(found)
}
