//! Packets of a data object lie at multiples of their size. Behind missing or added bytes they do so from another place.

use super::{AsfDemuxer, DATA_BODY, packet::read_payloads};
use crate::error::Error;

/// Error correction data of two empty bytes, with which every known program begins its packets.
const START: [u8; 3] = [0x82, 0, 0];

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Alignment {
    /// Bytes that were added in front of the packets to come, or are missing.
    shift: isize,
    /// No packet begins at an unusual place in front of this one.
    searched: usize,
}

impl AsfDemuxer<'_> {
    /// Place of a packet, which may lie behind the end of the file.
    pub(super) const fn place(&self, number: usize) -> usize {
        let first = self.header.data_start.saturating_add(DATA_BODY);
        first
            .saturating_add(number.saturating_mul(self.header.packet_size))
            .saturating_add_signed(self.alignment.shift)
    }

    /// Whole packets between the start of the first and `end`.
    pub(super) const fn packets_in_front(&self, end: usize) -> usize {
        let first = self.header.data_start.saturating_add(DATA_BODY);
        // where bytes are missing the first packet would begin in front of the file
        let end = end.saturating_add_signed(self.alignment.shift.saturating_neg());
        end.saturating_sub(first) / self.header.packet_size
    }

    pub(super) fn data_end(&self) -> usize {
        let end = self.header.data_end.saturating_add_signed(self.alignment.shift.max(0));
        end.min(self.data.len())
    }

    /// Finds out whether the packets behind the next one begin elsewhere. What is missing or was added lies in the next one then,
    /// which is passed over.
    pub(super) fn realign(&mut self) -> Option<Error> {
        let size = self.header.packet_size;
        let next = self.place(self.next + 1);
        if size <= START.len() || next >= self.data_end() || next < self.alignment.searched {
            return None;
        }
        // most packets need no closer look
        if self.data.get(next..).is_some_and(|rest| rest.starts_with(&START)) || self.is_packet(next) {
            return None;
        }
        let from = (next + 1).saturating_sub(size).max(self.alignment.searched);
        let starts = memchr::memmem::find_iter(self.data.get(from..self.data_end())?, &START);
        let found = starts
            .map(|start| from + start)
            .take_while(|_| !self.cancel.is_cancelled())
            .find(|&start| self.is_packet(start) && self.leads_on(start + size));
        self.alignment.searched = found.unwrap_or(self.data.len());
        let found = found.filter(|found| found.abs_diff(next) % size != 0)?;
        let offset = self.place(self.next) as u64;
        self.next += 1;
        self.alignment.shift += found.cast_signed() - next.cast_signed();
        Some(Error::Malformed {
            what: "place of ASF packets",
            offset,
        })
    }

    fn leads_on(&self, place: usize) -> bool {
        place >= self.data_end() || self.data.get(place..).is_some_and(|rest| rest.starts_with(&START))
    }

    fn is_packet(&self, place: usize) -> bool {
        let end = place.saturating_add(self.header.packet_size);
        let Some(packet) = self.data.get(place..end) else {
            return false;
        };
        let mut payloads = Vec::new();
        let is_known = |stream: u32| self.info.tracks.iter().any(|track| track.id == stream);
        read_payloads(packet, 0, &mut payloads).is_ok() && payloads.iter().any(|payload| is_known(payload.stream))
    }
}
