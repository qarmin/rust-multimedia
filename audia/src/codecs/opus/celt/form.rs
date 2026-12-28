//! The form of the spectrum in every band, as vectors of length 1: RFC 6716, section 4.3.4.
#![expect(
    clippy::indexing_slicing,
    reason = "bands and blocks follow from the size of the frame"
)]

use alloc::vec::Vec;

use super::{
    super::range::RangeDecoder,
    BANDS, Shape,
    allocation::{Allocation, BIT},
    band::{Part, Reader},
    lines::WIDEST,
    tables::EDGES,
};

/// Where the last band begins, which no other one is copied from.
const COPIED: usize = 624;

/// How far the pulses are smeared over their neighbours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spread {
    None,
    Light,
    Normal,
    Aggressive,
}

/// For every band and channel one bit for each short block that has any sound.
pub(super) type Filled = [[u32; 2]; BANDS];

/// What the frame tells about all bands.
#[derive(Debug, Clone, Copy)]
pub(super) struct Forms<'a> {
    pub(super) shape: Shape,
    pub(super) allocation: &'a Allocation,
    pub(super) changes: &'a [i32; BANDS],
    pub(super) spread: Spread,
    /// Whether the frame has short blocks.
    pub(super) is_short: bool,
    /// All bits of the frame for this, in eighths.
    pub(super) total: i32,
}

/// Lines of lower bands, which are copied into bands without pulses.
pub(super) type Copied = [[f32; COPIED]; 2];

pub(super) const NOTHING_COPIED: Copied = [[0.0; COPIED]; 2];

impl Forms<'_> {
    /// Reads all bands into `lines`, and returns which blocks have any sound.
    pub(super) fn read(
        &self,
        range: &mut RangeDecoder<'_>,
        seed: &mut u32,
        lines: &mut [Vec<f32>; 2],
        copied: &mut Copied,
    ) -> Filled {
        let Self {
            shape:
                Shape {
                    start,
                    end,
                    doublings,
                    channels,
                },
            allocation,
            ..
        } = *self;
        let edge = |band: usize| EDGES[band] << doublings;
        let blocks = if self.is_short { 1 << doublings } else { 1 };
        let mut filled = [[0; 2]; BANDS];
        let mut balance = allocation.balance;
        let mut is_dual = allocation.is_dual;
        // The band behind the one that lines are copied from.
        let mut source = 0;
        let mut may_move = true;
        let mut reader = Reader {
            range,
            spread: self.spread,
            band: start,
            intensity: allocation.intensity,
            left: 0,
            seed: *seed,
        };
        let [left, right] = lines;
        for band in start..end {
            reader.band = band;
            let (from, to) = (edge(band), edge(band + 1));
            let len = to - from;
            let used = reader.range.used_eighths() as i32;
            if band != start {
                balance -= used;
            }
            reader.left = self.total - used - 1;
            let form = allocation.form[band];
            let bits = if band < allocation.end {
                let share = balance / (allocation.end - band).min(3) as i32;
                (form + share).min(reader.left + 1).clamp(0, 16383)
            } else {
                0
            };
            if (from - edge(start) >= len || band == start + 1) && (may_move || source == 0) {
                source = band;
            }
            if band == start + 1 {
                // The second band of the hybrid mode is wider than the first one, so a part of that is there twice.
                let first = from - edge(start);
                for channel in copied.iter_mut().take(if is_dual { 2 } else { 1 }) {
                    channel.copy_within(edge(start) + 2 * first - len.max(first)..from, from);
                }
            }

            let change = self.changes[band];
            let (place, sources) = if source != 0 && (self.spread != Spread::Aggressive || blocks > 1 || change < 0) {
                let at = (edge(source).saturating_sub(len)).max(edge(start));
                let first = (0..source).rev().find(|&band| edge(band) <= at).unwrap_or(0);
                let behind = (source..band).find(|&band| edge(band) >= at + len).unwrap_or(band);
                let sources = filled[first..behind]
                    .iter()
                    .fold([0; 2], |all, band| [all[0] | band[0], all[1] | band[1]]);
                (Some(at), sources)
            } else {
                (None, [(1 << blocks) - 1; 2])
            };
            if is_dual && band == allocation.intensity {
                is_dual = false;
                let [middle, side] = &mut *copied;
                for (middle, side) in middle[edge(start)..from].iter_mut().zip(&side[edge(start)..]) {
                    *middle = f32::midpoint(*middle, *side);
                }
            }

            let part = Part {
                bits,
                blocks,
                doublings: doublings as i32,
                gain: 1.0,
                filled: sources[0] | sources[1],
            };
            let is_last = band + 1 == end;
            let mut both = [&mut left[from..to], &mut right[from..to]];
            if channels == 2 && is_dual {
                for (channel, lines) in both.into_iter().enumerate() {
                    let part = Part {
                        bits: bits / 2,
                        filled: sources[channel],
                        ..part
                    };
                    let mut room = [0.0; WIDEST];
                    let copy = take_copy(&copied[channel], place, &mut room[..len]);
                    let out = (!is_last).then(|| &mut copied[channel][from..to]);
                    filled[band][channel] = reader.channel(lines, part, change, copy, out);
                }
                may_move = bits > (len as i32) * BIT;
                balance += form + used;
                continue;
            }
            let mut room = [0.0; WIDEST];
            let copy = take_copy(&copied[0], place, &mut room[..len]);
            let out = (!is_last).then(|| &mut copied[0][from..to]);
            let found = if channels == 2 {
                reader.pair(&mut both, part, change, copy, out)
            } else {
                reader.channel(both[0], part, change, copy, out)
            };
            filled[band] = [found; 2];
            may_move = bits > (len as i32) * BIT;
            balance += form + used;
        }
        *seed = reader.seed;
        filled
    }
}

fn take_copy<'a>(from: &[f32; COPIED], place: Option<usize>, room: &'a mut [f32]) -> Option<&'a mut [f32]> {
    let place = place?;
    room.copy_from_slice(&from[place..place + room.len()]);
    Some(room)
}
