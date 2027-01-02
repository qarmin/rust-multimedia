//! Makes new headers for a file with Opus or Vorbis that has lost its own. Frames of FLAC are better taken out of the pages, because even broken pages hold whole ones.

mod vorbis;

use alloc::{boxed::Box, vec, vec::Vec};

use super::{
    page::{self, CONTINUED, FIRST, FULL_SEGMENT, MARKER, MAX_SEGMENTS, NO_POSITION, Page},
    writer::set_checksum,
};
use crate::{
    codecs::{opus, vorbis::headers::Identification},
    containers::prefixed::Prefixed,
    error::{Error, Result},
    input::Input,
};

/// A page of a second holds up to 400 of them.
const MOST_PACKETS: usize = 1 << 10;
/// Positions of pages that the lengths of packets are compared with.
const LOOKED_AT: usize = 4;
/// The same for Vorbis, whose first pages may have only long blocks.
const LOOKED_AT_OF_VORBIS: usize = 16;

struct Found {
    /// Place of the page where the packet begins.
    page: u64,
    data: Vec<u8>,
    /// The position of the page when no other packet ends in it later.
    position: Option<i64>,
    /// The page is the last one of the stream.
    is_last: bool,
}

/// The first whole packets of the first stream.
fn first_packets(input: &mut Input<'_>, first: &Page, most: usize) -> Result<Vec<Found>> {
    let limit = input.control().limits.max_packet_bytes;
    let serial = first.serial;
    let mut packets: Vec<Found> = Vec::new();
    // The start of what goes on in the first page is lost.
    let mut open: Option<Found> = None;
    let mut next = Some(*first);
    let mut positions = 0;
    while let Some(page) = next.filter(|_| positions < most && packets.len() < MOST_PACKETS) {
        let known = packets.len();
        for (index, piece) in page.pieces().enumerate().filter(|_| page.serial == serial) {
            if index > 0 || !page.is_continued() {
                open = Some(Found {
                    page: page.offset,
                    data: Vec::new(),
                    position: None,
                    is_last: false,
                });
            }
            let Some(packet) = &mut open else {
                continue;
            };
            if packet.data.len() + piece.len > limit {
                return Err(Error::limit("the size of a packet", limit));
            }
            packet
                .data
                .extend_from_slice(input.exactly(piece.offset, piece.len, "a page")?);
            if piece.is_end {
                packets.extend(open.take());
            }
        }
        if let Some(last) = packets.get_mut(known..).and_then(<[Found]>::last_mut) {
            last.position = page.position;
            last.is_last = page.is_last();
            positions += 1;
        }
        next = page::read(input, page.end())?;
    }
    Ok(packets)
}

/// Whether the lengths that packets of Opus tell are those between the positions of the pages. Any bytes may be a packet of Opus.
fn is_opus(sound: &[Found]) -> bool {
    let mut last = None;
    let mut waiting = 0;
    let mut fitting = 0;
    for packet in sound {
        let Some(duration) = opus::duration(&packet.data) else {
            return false;
        };
        waiting += i64::from(duration);
        let Some(position) = packet.position else {
            continue;
        };
        if let Some(last) = last.replace(position) {
            // The last page may tell that its end is not to be played.
            let trimmed = waiting.saturating_sub(position.saturating_sub(last));
            if trimmed < 0
                || trimmed
                    > if packet.is_last {
                        i64::from(opus::LONGEST_PACKET)
                    } else {
                        0
                    }
            {
                return false;
            }
            fitting += 1;
        }
        waiting = 0;
    }
    fitting > 0
}

fn is_header(packet: &Found) -> bool {
    packet.data.starts_with(b"OpusTags")
}

/// Pages of its own for a packet. The first one of a stream has the number zero.
fn pages_of(packet: &[u8], serial: u32, sequence: &mut u32) -> Vec<u8> {
    const MOST_BYTES: usize = MAX_SEGMENTS * FULL_SEGMENT as usize;
    let mut pages = Vec::new();
    let mut rest = Some(packet);
    while let Some(packet) = rest {
        // a packet that fills all segments ends with an empty one in the next page
        let split = packet.split_at_checked(MOST_BYTES);
        let body = split.map_or(packet, |(body, _)| body);
        let is_continued = pages.is_empty();
        let mut page = MARKER.to_vec();
        page.extend([
            0,
            if *sequence == 0 { FIRST } else { 0 } | if is_continued { 0 } else { CONTINUED },
        ]);
        page.extend(if split.is_some() { NO_POSITION } else { 0 }.to_le_bytes());
        page.extend(serial.to_le_bytes());
        page.extend(sequence.to_le_bytes());
        page.extend(0_u32.to_le_bytes());
        let mut segments = vec![FULL_SEGMENT; body.len() / usize::from(FULL_SEGMENT)];
        if split.is_none() {
            segments.push((body.len() % usize::from(FULL_SEGMENT)) as u8);
        }
        page.push(segments.len() as u8);
        page.extend(segments);
        page.extend(body);
        set_checksum(&mut page);
        pages.extend(page);
        *sequence += 1;
        rest = split.map(|(_, rest)| rest);
    }
    pages
}

/// The rest of a file with new headers in front of it.
pub(crate) struct Headed<'a> {
    pub(crate) file: Prefixed<'a>,
    /// They only say what is likely.
    pub(crate) is_guessed: bool,
}

/// The rest of the file from the page at `from` on with new headers in front of it, `None` when it is neither Opus nor Vorbis or has its own. `references` are the headers of files with Vorbis of the same origin.
pub(crate) fn with_headers<'a>(
    input: &mut Input<'a>,
    from: u64,
    references: &[[&[u8]; 3]],
) -> Result<Option<Headed<'a>>> {
    const NO_COMMENTS: &[u8] = b"OpusTags\0\0\0\0\0\0\0\0";
    let Some(first) = page::read(input, from)?.filter(|page| !page.is_first()) else {
        return Ok(None);
    };
    let packets = first_packets(input, &first, LOOKED_AT)?;
    let headers = packets.iter().take_while(|packet| is_header(packet)).count();
    let sound = packets.get(headers..).unwrap_or_default();
    let new = if is_opus(sound) {
        let comments = (headers == 0).then(|| NO_COMMENTS.to_vec());
        packets.first().map(|packet| vorbis::NewHeaders {
            packets: [opus::Head::guessed()].into_iter().chain(comments).collect(),
            place: packet.page,
            is_guessed: false,
        })
    } else {
        let packets = first_packets(input, &first, LOOKED_AT_OF_VORBIS)?;
        let before = from.min(Identification::BYTES as u64);
        let remains = input.exactly(from - before, before as usize, "the first page")?;
        vorbis::headers(&packets, remains, references)
    };
    let Some(new) = new else {
        return Ok(None);
    };
    let mut sequence = 0;
    let start = new
        .packets
        .iter()
        .flat_map(|packet| pages_of(packet, first.serial, &mut sequence));
    let start = start.collect();
    let control = input.control().clone();
    let rest = core::mem::replace(input, Input::new(Box::new(&[][..]), control));
    Ok(Some(Headed {
        file: Prefixed::new(start, rest, new.place),
        is_guessed: new.is_guessed,
    }))
}
