//! Packets with silence for lost PCM, in a program stream whose other packets stay as they are.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    chosen::{PCM_BYTES, PcmStream},
    filling::{Edit, Neighbour, is_in},
};
use crate::{containers::pieces::Piece, error::Result, input::Input};

/// Silence that a file gets.
pub(crate) struct Filled {
    /// Of the gap in the old file.
    pub(crate) place: u64,
    pub(crate) samples: Range<u64>,
    pub(crate) edits: Vec<Edit>,
}

impl PcmStream {
    /// New packets for all gaps, as long as they have no more than `most_samples` together. The packets in the `foreign` parts get new ones with what they have up to the gap.
    pub(super) fn fill(&self, input: &mut Input<'_>, foreign: &[Range<u64>], most_samples: u64) -> Result<Vec<Filled>> {
        let mut filled = Vec::new();
        if self.is_of_music {
            return Ok(filled);
        }
        let mut left = self.bytes_of(most_samples);
        for (index, piece) in self.pieces.iter().enumerate() {
            let last = index.checked_sub(1).and_then(|last| self.pieces.get(last));
            let last = last.filter(|last| piece.is_silence() && !last.is_silence());
            let (Some(last), Some(next)) = (last, self.pieces.get(index + 1)) else {
                continue;
            };
            let mut edits = Vec::new();
            let start = if is_in(foreign, last.in_file) {
                piece.in_stream
            } else {
                let rest = rest_of_packet(input, self, *last, piece.in_stream)?;
                if rest > 0 {
                    edits.push(Edit::Overwrite(last.place_of(piece.in_stream), [0].repeat(rest)));
                }
                piece.in_stream + rest as u64
            };
            let bytes = next.in_stream.saturating_sub(start);
            let Some(neighbour) = Neighbour::find(input, self.id, next.in_file)? else {
                continue;
            };
            if bytes == 0 || bytes > left {
                continue;
            }
            left -= bytes;
            edits.push(Edit::Insert(
                neighbour.place,
                self.silent_packets(&neighbour, start..next.in_stream),
            ));
            let samples = |bytes: u64| bytes / self.bytes_of(self.group()) * self.group();
            filled.push(Filled {
                place: piece.place_of(piece.in_stream),
                samples: samples(start)..samples(next.in_stream),
                edits,
            });
        }
        Ok(filled)
    }

    /// `part` is a part of the stream.
    fn silent_packets(&self, neighbour: &Neighbour, part: Range<u64>) -> Vec<u8> {
        let group = self.bytes_of(self.group());
        let room = neighbour.room(PCM_BYTES) as u64;
        let mut packets = Vec::new();
        let mut place = part.start;
        while place < part.end {
            let whole = ((place + room) / group * group).max(place + 1);
            let end = whole.min(part.end);
            // The first unit is counted from the first whole group.
            let first = place.next_multiple_of(group);
            let samples = |bytes: u64| bytes / group * self.group();
            let own = self.fields(samples(first), samples(end.saturating_sub(first)));
            let silence = [0].repeat((end - place) as usize);
            neighbour.add_packet(self.id.code, &own, &silence, &mut packets);
            place = end;
        }
        packets
    }
}

/// How much of the packet that begins with `piece` lies behind a place in the stream.
fn rest_of_packet(input: &mut Input<'_>, stream: &PcmStream, piece: Piece, place: u64) -> Result<usize> {
    let Some(packet) = Neighbour::find(input, stream.id, piece.in_file)? else {
        return Ok(0);
    };
    Ok(packet.end.saturating_sub(piece.place_of(place)) as usize)
}
