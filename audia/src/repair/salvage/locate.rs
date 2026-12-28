//! Finds packets that do not lie where the tables say, or for which there are no tables.

use std::{collections::BTreeMap, ops::Range};

use super::ruler::{Judgement, Length, Ruler};
use crate::{error::Result, input::Input};

/// Where a table says that a packet is.
#[derive(Debug, Clone, Copy)]
pub(super) struct Expected {
    pub(super) offset: u64,
    /// 0 for one that is lost with its description.
    pub(super) bytes: u32,
    /// In ticks.
    pub(super) duration: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    File { offset: u64, bytes: u32 },
    Damaged { offset: u64, bytes: u32 },
    Lost,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Piece {
    pub(super) place: Place,
    /// In ticks.
    pub(super) duration: u32,
}

/// The packets of a track in their order.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) pieces: Vec<Piece>,
    /// How far everything behind an offset of the tables was moved.
    pub(super) shifts: BTreeMap<u64, i64>,
}

impl Found {
    pub(super) fn good(&self) -> usize {
        let is_good = |piece: &&Piece| matches!(piece.place, Place::File { .. });
        self.pieces.iter().filter(is_good).count()
    }
}

/// Packets that have to be right one behind the other before a place is believed.
const RUN: usize = 3;
/// Packets behind a damaged one that are looked at.
const LOOK_AHEAD: usize = 4;
/// Bytes behind the last good packet that are searched at once.
const SCAN_BYTES: u64 = 1 << 16;
/// Packets that may be missing in a gap that is searched.
const MOST_LOST: usize = 512;
/// Packets that are passed over at once to reach the end of a gap.
const MOST_SKIPPED: usize = 1 << 12;
/// Bytes that are tried as the start of a packet, for the whole file.
const MOST_TRIES: u64 = 1 << 20;

pub(super) struct Locator<'l, 's> {
    pub(super) input: &'l mut Input<'s>,
    pub(super) ruler: Ruler,
    /// Where sound may be.
    pub(super) region: Range<u64>,
    /// Distances by which packets may have been moved.
    pub(super) likely: Vec<i64>,
    tries_left: u64,
    /// Whether packets of this file end where the table says.
    is_strict: bool,
    /// Packets that do not follow the ones before them may have stayed where they were, as in the fragments of MP4.
    pub(super) has_own_places: bool,
}

impl<'l, 's> Locator<'l, 's> {
    pub(super) const fn new(input: &'l mut Input<'s>, ruler: Ruler, region: Range<u64>, likely: Vec<i64>) -> Self {
        Self {
            input,
            ruler,
            region,
            likely,
            tries_left: MOST_TRIES,
            is_strict: true,
            has_own_places: false,
        }
    }

    fn at(&self, packet: &Expected, shift: i64) -> Option<u64> {
        let offset = packet.offset.checked_add_signed(shift)?;
        let end = offset.checked_add(u64::from(packet.bytes))?;
        (offset >= self.region.start && end <= self.region.end).then_some(offset)
    }

    fn judge(&mut self, packet: &Expected, shift: i64) -> Result<Judgement> {
        let bytes = packet.bytes as usize;
        let limit = self.input.control().limits.max_packet_bytes;
        let Some(offset) = self.at(packet, shift).filter(|_| (1..=limit).contains(&bytes)) else {
            return Ok(Judgement::Bad);
        };
        let judgement = self.ruler.judge(self.input.exactly(offset, bytes, "a packet")?);
        Ok(match judgement {
            Judgement::Loose if !self.is_strict => Judgement::Exact,
            judgement => judgement,
        })
    }

    /// Learns from the first packets how those of this file look.
    fn get_used(&mut self, packets: &[Expected]) -> Result<()> {
        const SAMPLE: usize = 32;
        if self.ruler.is_opus() {
            let mut counts = BTreeMap::<u8, usize>::new();
            let shifts: Vec<_> = self.likely.iter().copied().chain([0]).collect();
            for packet in packets.iter().step_by((packets.len() / SAMPLE).max(1)) {
                for &shift in &shifts {
                    if let Some(offset) = self.at(packet, shift)
                        && let Some(&first) = self.input.up_to(offset, 1)?.first()
                    {
                        *counts.entry(first).or_default() += 1;
                    }
                }
            }
            if let Some((first, _)) = counts.into_iter().max_by_key(|&(_, count)| count) {
                self.ruler.expect_first_byte(first);
            }
            return Ok(());
        }
        let mut counts = (0, 0);
        for packet in packets.iter().take(SAMPLE) {
            match self.judge(packet, 0)? {
                Judgement::Exact => counts.0 += 1,
                Judgement::Loose => counts.1 += 1,
                Judgement::Bad => {}
            }
        }
        self.is_strict = counts.1 <= counts.0;
        Ok(())
    }

    /// Finds the packets of a table. Those at the end that are not in the file any more are left out.
    pub(super) fn follow(&mut self, packets: &[Expected]) -> Result<Found> {
        self.get_used(packets)?;
        let mut found = Found::default();
        let mut shift = 0;
        let mut last_end = self.region.start;
        let mut searched_to = 0;
        let mut index = 0;
        let mut cut = 0;
        while let Some(packet) = packets.get(index) {
            if packet.bytes == 0 {
                found.pieces.push(Piece {
                    place: Place::Lost,
                    duration: packet.duration,
                });
                index += 1;
                cut += 1;
                continue;
            }
            let judgement = self.judge(packet, shift)?;
            let is_kept = judgement == Judgement::Exact || self.is_right(packets, index + 1, shift)?;
            if !is_kept
                && let Some((new, next)) = self.find_shift(packets, index, (shift, last_end, &mut searched_to))?
            {
                found
                    .pieces
                    .extend(packets.get(index..next).unwrap_or_default().iter().map(|packet| Piece {
                        place: Place::Lost,
                        duration: packet.duration,
                    }));
                if let Some(first) = packets.get(next)
                    && new != shift
                {
                    found.shifts.insert(first.offset, new);
                }
                (shift, index, cut) = (new, next, 0);
                continue;
            }
            let bytes = packet.bytes;
            let place = match self.at(packet, shift) {
                Some(offset) if judgement != Judgement::Bad => {
                    last_end = offset + u64::from(bytes);
                    Place::File { offset, bytes }
                }
                Some(offset) => Place::Damaged { offset, bytes },
                None => Place::Lost,
            };
            cut = if place == Place::Lost { cut + 1 } else { 0 };
            found.pieces.push(Piece {
                place,
                duration: packet.duration,
            });
            index += 1;
        }
        found.pieces.truncate(found.pieces.len() - cut);
        Ok(found)
    }

    /// Whether at least two of the packets from `index` on are where they are expected.
    fn is_right(&mut self, packets: &[Expected], index: usize, shift: i64) -> Result<bool> {
        let (mut good, mut seen) = (0, 0);
        let end_of = |packet: &Expected| packet.offset.saturating_add(u64::from(packet.bytes));
        let mut end = packets.get(index.wrapping_sub(1)).map(end_of);
        let described = packets.iter().skip(index).filter(|packet| packet.bytes > 0);
        for packet in described.take(LOOK_AHEAD) {
            if self.has_own_places && end != Some(packet.offset) {
                // Others tell nothing about the damaged piece.
                return Ok(good == seen);
            }
            end = Some(end_of(packet));
            seen += 1;
            good += usize::from(self.judge(packet, shift)? == Judgement::Exact);
            if good >= 2 {
                return Ok(true);
            }
        }
        // Behind the last packet nothing can tell.
        Ok(good > 0 && index + 2 >= packets.len())
    }

    /// Whether the packets from `index` on are all where they are expected, up to a few of them.
    fn is_run(&mut self, packets: &[Expected], index: usize, shift: i64) -> Result<bool> {
        let run = packets.get(index..).unwrap_or_default();
        let mut way = (shift, None);
        for packet in run.iter().filter(|packet| packet.bytes > 0).take(RUN) {
            if !self.is_at(packet, &mut way)? {
                return Ok(false);
            }
        }
        Ok(!run.is_empty())
    }

    /// Whether a packet is where it is expected. The way holds the distance by which packets were moved and the end of the last one in the table.
    fn is_at(&mut self, packet: &Expected, (shift, end): &mut (i64, Option<u64>)) -> Result<bool> {
        let is_apart = end.is_some_and(|end| end != packet.offset);
        *end = Some(packet.offset.saturating_add(u64::from(packet.bytes)));
        if self.judge(packet, *shift)? == Judgement::Exact {
            return Ok(true);
        }
        if !self.has_own_places || !is_apart || *shift == 0 {
            return Ok(false);
        }
        *shift = 0;
        Ok(self.judge(packet, 0)? == Judgement::Exact)
    }

    /// The distance by which the packets behind a gap were moved, and the first of them.
    fn find_shift(
        &mut self,
        packets: &[Expected],
        index: usize,
        (old, last_end, searched_to): (i64, u64, &mut u64),
    ) -> Result<Option<(i64, usize)>> {
        for candidate in 0..self.likely.len() {
            let Some(&shift) = self.likely.get(candidate).filter(|&&shift| shift != old) else {
                continue;
            };
            let first = packets
                .iter()
                .skip(index)
                .take(MOST_SKIPPED)
                .position(|packet| packet.offset.checked_add_signed(shift) >= Some(last_end));
            let Some(first) = first.map(|first| first + index) else {
                continue;
            };
            for next in first..first + LOOK_AHEAD {
                if self.is_run(packets, next, shift)? {
                    return Ok(Some((shift, next)));
                }
            }
        }
        if !self.ruler.can_measure() {
            return Ok(None);
        }
        let start = last_end.max(*searched_to);
        let end = (start + SCAN_BYTES).min(self.region.end);
        for offset in start..end {
            *searched_to = offset + 1;
            let Some(length) = self.try_at(offset)? else {
                if self.tries_left == 0 {
                    break;
                }
                continue;
            };
            for next in index..(index + MOST_LOST).min(packets.len()) {
                let Some(packet) = packets.get(next).filter(|packet| packet.bytes as usize == length.bytes) else {
                    continue;
                };
                let shift = offset.cast_signed().wrapping_sub(packet.offset.cast_signed());
                // One packet alone fits somewhere by chance.
                if next + 1 < packets.len() && self.is_run(packets, next, shift)? {
                    return Ok(Some((shift, next)));
                }
            }
        }
        Ok(None)
    }

    /// Measures what may be a packet.
    fn try_at(&mut self, offset: u64) -> Result<Option<Length>> {
        const MARK: u8 = 0xff;
        if self.ruler.has_mark() && self.input.up_to(offset, 1)?.first() != Some(&MARK) {
            return Ok(None);
        }
        let Some(left) = self.tries_left.checked_sub(1) else {
            return Ok(None);
        };
        self.tries_left = left;
        self.measure(offset)
    }

    /// The packet that starts at `offset` and ends inside of the region.
    fn measure(&mut self, offset: u64) -> Result<Option<Length>> {
        let left = usize::try_from(self.region.end.saturating_sub(offset)).unwrap_or(usize::MAX);
        let data = self.input.up_to(offset, self.ruler.most_bytes.min(left))?;
        Ok(self.ruler.measure(data))
    }

    /// How many packets follow each other from `offset` on, and where the last one ends.
    pub(super) fn count_from(&mut self, mut offset: u64, most: usize) -> Result<(usize, u64)> {
        let mut count = 0;
        while count < most
            && let Some(length) = self.measure(offset)?
        {
            offset += length.bytes as u64;
            count += 1;
        }
        Ok((count, offset))
    }

    /// Finds packets that follow each other without any table. `ticks_of` tells the duration of a number of samples.
    pub(super) fn walk(&mut self, ticks_of: impl Fn(u32) -> u32) -> Result<Found> {
        let mut found = Found::default();
        let mut offset = self.region.start;
        let (mut bytes, mut packets) = (0, 0);
        let mut usual = 0;
        while offset < self.region.end {
            self.input.control().report(offset, self.region.end);
            if let Some(length) = self.measure(offset)? {
                let duration = ticks_of(length.samples);
                usual = duration.max(usual);
                found.pieces.push(Piece {
                    place: Place::File {
                        offset,
                        bytes: length.bytes as u32,
                    },
                    duration,
                });
                offset += length.bytes as u64;
                bytes += length.bytes as u64;
                packets += 1;
                continue;
            }
            if let Some(sound) = self.behind_fragment(offset)? {
                offset = sound;
                continue;
            }
            let Some(next) = self.next_run(offset + 1)? else {
                break;
            };
            // Nothing tells how much is gone, so the damaged bytes count as usual packets.
            let average = bytes.checked_div(packets).unwrap_or(0).max(1);
            let lost = if packets == 0 {
                0
            } else {
                ((next - offset + average / 2) / average).max(1)
            };
            for _ in 0..lost {
                found.pieces.push(Piece {
                    place: Place::Lost,
                    duration: usual,
                });
            }
            offset = next;
        }
        Ok(found)
    }

    /// Where the sound goes on when a fragment of MP4 is described at `offset`.
    fn behind_fragment(&mut self, offset: u64) -> Result<Option<u64>> {
        const HEADER_BYTES: u64 = 8;
        const DESCRIPTIONS: [&[u8]; 6] = [b"moof", b"styp", b"sidx", b"emsg", b"prft", b"free"];
        let Some((&size, kind)) = self.input.up_to(offset, HEADER_BYTES as usize)?.split_first_chunk() else {
            return Ok(None);
        };
        let size = u64::from(u32::from_be_bytes(size));
        let bytes = match kind {
            b"mdat" => HEADER_BYTES,
            kind if DESCRIPTIONS.contains(&kind) => size,
            _ => return Ok(None),
        };
        Ok((bytes >= HEADER_BYTES)
            .then_some(offset + bytes)
            .filter(|&next| next < self.region.end))
    }

    fn next_run(&mut self, start: u64) -> Result<Option<u64>> {
        for offset in start..self.region.end {
            if self.try_at(offset)?.is_some() {
                let (count, end) = self.count_from(offset, RUN)?;
                if count == RUN || end == self.region.end {
                    return Ok(Some(offset));
                }
            }
            if self.tries_left == 0 {
                break;
            }
        }
        Ok(None)
    }
}
