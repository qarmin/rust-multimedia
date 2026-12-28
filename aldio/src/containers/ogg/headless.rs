//! Makes new headers for a file with Opus that has lost its own. Vorbis cannot be read without them, and frames of FLAC are better taken out of the pages, because even broken pages hold whole ones.

use alloc::{boxed::Box, vec::Vec};

use super::{
    page::{self, MARKER, Page},
    writer::set_checksum,
};
use crate::{
    codecs::opus,
    containers::prefixed::Prefixed,
    error::{Error, Result},
    input::Input,
};

/// A page of a second holds up to 400 of them.
const MOST_PACKETS: usize = 1 << 10;
/// Positions of pages that the lengths of packets are compared with.
const LOOKED_AT: usize = 4;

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
fn first_packets(input: &mut Input<'_>, first: &Page) -> Result<Vec<Found>> {
    let limit = input.control().limits.max_packet_bytes;
    let serial = first.serial;
    let mut packets: Vec<Found> = Vec::new();
    // The start of what goes on in the first page is lost.
    let mut open: Option<Found> = None;
    let mut next = Some(*first);
    let mut positions = 0;
    while let Some(page) = next.filter(|_| positions < LOOKED_AT && packets.len() < MOST_PACKETS) {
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

/// A page of its own for a short packet.
fn page_of(packet: &[u8], serial: u32, sequence: u32) -> Vec<u8> {
    const FIRST: u8 = 2;
    let mut page = MARKER.to_vec();
    page.extend([0, if sequence == 0 { FIRST } else { 0 }]);
    page.extend(0_u64.to_le_bytes());
    page.extend(serial.to_le_bytes());
    page.extend(sequence.to_le_bytes());
    page.extend(0_u32.to_le_bytes());
    page.extend([1, packet.len() as u8]);
    page.extend(packet);
    set_checksum(&mut page);
    page
}

/// The rest of the file from the page at `from` on with new headers in front of it, `None` when it is no Opus or has its own.
pub(crate) fn with_headers<'a>(input: &mut Input<'a>, from: u64) -> Result<Option<Prefixed<'a>>> {
    const NO_COMMENTS: &[u8] = b"OpusTags\0\0\0\0\0\0\0\0";
    let Some(first) = page::read(input, from)?.filter(|page| !page.is_first()) else {
        return Ok(None);
    };
    let packets = first_packets(input, &first)?;
    let headers = packets.iter().take_while(|packet| is_header(packet)).count();
    let sound = packets.get(headers..).unwrap_or_default();
    let Some(place) = packets.first().map(|packet| packet.page).filter(|_| is_opus(sound)) else {
        return Ok(None);
    };
    let mut start = page_of(&opus::Head::guessed(), first.serial, 0);
    if headers == 0 {
        start.extend(page_of(NO_COMMENTS, first.serial, 1));
    }
    let control = input.control().clone();
    let rest = core::mem::replace(input, Input::new(Box::new(&[][..]), control));
    Ok(Some(Prefixed::new(start, rest, place)))
}
