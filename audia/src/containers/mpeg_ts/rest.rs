//! What is left of a file whose start is missing.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    Found, PACKET_BYTES, Payload, READ_PACKETS, SYNC, TABLE_OF_PROGRAMS, TABLE_OF_SERVICES,
    layout::{LAYOUTS, LONGEST_STRIDE, Layout},
    step, unnamed, walk,
};
use crate::{containers::pieces::Pieces, control::LongList, error::Result, input::Input, problem::Problems};

/// More than for a file that begins with a packet, because many places are tried.
const LONG_CHAIN: usize = 8;
const LONG_CHAIN_BYTES: usize = (LONG_CHAIN + 2) * LONGEST_STRIDE;

/// Whether the start holds whole packets behind a part of one, whose sound could be taken for a file of its own.
pub(in crate::containers) fn has_packets(start: &[u8]) -> bool {
    find_chain(start).is_some()
}

/// Where the first whole packet behind a part of one begins, and its first byte behind an additional time.
fn find_chain(data: &[u8]) -> Option<(usize, usize)> {
    /// Every packet has at least one of a body and an adaptation field.
    const HAS_ANYTHING: u8 = 0x30;
    let is_packet = |packet: &[u8]| matches!(packet, [SYNC, _, _, flags, ..] if flags & HAS_ANYTHING != 0);
    LAYOUTS.into_iter().find_map(|Layout { stride, start, .. }| {
        let mut places = (1..stride).map(|place| (place, place + start));
        places.find(|&(_, sync)| {
            let mut packets = (0..LONG_CHAIN).map(|index| data.get(sync + index * stride..));
            packets.all(|packet| packet.is_some_and(is_packet))
        })
    })
}

/// The first whole packet of a file that begins in the middle of one. A loss of whole packets cannot be told from a recording that began later.
pub(in crate::containers) fn find_lost_start(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    let data = input.up_to(start, LONG_CHAIN_BYTES)?;
    Ok(find_chain(data).map(|(place, _)| start + place as u64))
}

/// Whether the packet at `place` holds a table, with which whole files begin.
pub(in crate::containers) fn begins_with_table(input: &mut Input<'_>, place: u64) -> Result<bool> {
    let data = input.up_to(place, LONG_CHAIN_BYTES)?;
    let first = Layout::find(data).and_then(|layout| data.get(layout.start..));
    let first = first.and_then(|data| Payload::parse(data.get(..PACKET_BYTES)?));
    Ok(first.is_some_and(|packet| [TABLE_OF_PROGRAMS, TABLE_OF_SERVICES].contains(&packet.pid)))
}

/// Like [`walk`] over a file or its start, but with the sound in front of the first tables, as in recordings that began anywhere.
pub(super) fn walk_from_start(input: &mut Input<'_>, part: Range<u64>, layout: Layout) -> Result<Found> {
    let mut head = Found::default();
    let mut offset = part.start;
    while head.sound.is_none() && offset < part.end {
        let next = step(input, &mut head, offset, part.end, (layout, READ_PACKETS))?;
        offset = next.unwrap_or(part.end);
    }
    if head.sound.is_none() {
        // Behind a part of the file there may still be tables.
        let is_whole = part.end == input.size();
        let found = if is_whole {
            unnamed::find(input, &head, part.end, layout)?
        } else {
            None
        };
        return match found {
            Some(found) => walk(input, found, part, layout),
            None => Ok(head),
        };
    }
    let mut found = if head.has_early_packets {
        walk(input, head.rewound(), part, layout)?
    } else {
        walk(input, head, offset..part.end, layout)?
    };
    found.pass_over_empty();
    found.correct_codec(input)?;
    Ok(found)
}

impl Found {
    /// A recording may lack streams that its tables name, so another one with sound takes their place.
    fn pass_over_empty(&mut self) {
        if self.size > 0 {
            return;
        }
        let Some(index) = self.others.iter().position(|other| other.size > 0) else {
            return;
        };
        let mut other = self.others.remove(index);
        self.sound = other.sound;
        self.language = other.language;
        self.pieces = core::mem::take(&mut other.pieces);
        self.size = other.size;
        self.units = core::mem::take(&mut other.units);
        self.stream_id = other.stream_id;
        self.clock = None;
        #[cfg(feature = "cut")]
        {
            self.own_table = other.own_table.take();
        }
        self.problems.append(&mut other.problems);
    }

    /// With what the tables told, for another walk from the start on.
    pub(super) fn rewound(self) -> Self {
        Self {
            others: self.others.into_iter().map(Self::rewound).collect(),
            pieces: Pieces::default(),
            size: 0,
            units: LongList::default(),
            stream_id: None,
            runs: Vec::new(),
            clock: None,
            counter: None,
            has_new_table: false,
            has_loss: false,
            header_left: 0,
            problems: Problems::default(),
            waits_for_unit: true,
            ..self
        }
    }
}
