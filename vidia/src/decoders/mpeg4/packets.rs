//! Video packets, the parts of a picture that begin with a resynchronization marker and can be read without the ones before.

use super::{
    header::Refusal,
    vop::{Decoding, Fault, Status},
};
use crate::decoders::common::{blocks::bits::BitReader, interrupt};

/// How often the macroblocks of a picture may be read anew behind damage, on average.
const MAX_READ_TWICE: usize = 2;

/// A video packet behind its header.
struct NextPacket<'d> {
    first: usize,
    quantizer: u32,
    bits: BitReader<'d>,
}

impl<'d> Decoding<'d> {
    /// Moves behind a resynchronization marker if one follows, stuffing included.
    pub(super) fn skip_marker(&mut self) -> bool {
        let stuffing = 8 - (self.bits.position() % 8) as u32;
        if self.bits.peek(stuffing) != (1 << (stuffing - 1)) - 1 {
            return false;
        }
        let mut behind = self.bits.clone();
        behind.skip(stuffing);
        let is_marker = behind.read(self.vop.marker_zeros() + 1) == 1;
        if is_marker {
            self.bits = behind;
        }
        is_marker
    }

    pub(super) fn start_packet(&mut self, index: usize) -> Result<(), Fault> {
        let header = self.vop.parse_packet(&mut self.bits, self.layer);
        let (first, quantizer) = header.map_err(|refusal| match refusal {
            Refusal::Malformed(what) | Refusal::Unsupported(what) => what,
        })?;
        // macroblocks without any data, which belong to the packet before
        let omitted = |at: usize| self.references.future.is_some_and(|future| future.skipped[at]);
        if first < index || !(index..first).all(omitted) {
            return Err("macroblock number of a video packet");
        }
        self.begin_packet(first, quantizer);
        Ok(())
    }

    /// The reader is behind its header.
    pub(super) fn begin_packet(&mut self, first: usize, quantizer: u32) {
        self.packet_start = first;
        self.packet_bits = self.bits.clone();
        self.packet += 1;
        self.quantizer = quantizer as i32;
        self.predictors = Default::default();
    }

    /// Goes to the next video packet behind a fault. Returns its first macroblock; those in between are missing.
    pub(super) fn resume(&mut self, missing: usize) -> Option<usize> {
        let next = self.next_packet();
        // what was read behind the damage may have gone too far
        let read_twice = next.as_ref().map_or(0, |next| missing.saturating_sub(next.first));
        self.read_twice += read_twice;
        let is_only_packet = next.is_none() && self.packet_start == 0;
        let untrusted = if self.distrusts_faults && !is_only_packet {
            self.packet_start
        } else {
            missing - read_twice
        };
        self.states[untrusted..].fill(Status::default());
        self.picture.skipped[untrusted..].fill(false);
        let next = next.filter(|_| self.read_twice <= MAX_READ_TWICE * self.states.len())?;
        self.bits = next.bits;
        self.begin_packet(next.first, next.quantizer);
        Some(next.first)
    }

    fn next_packet(&self) -> Option<NextPacket<'d>> {
        if !self.layer.has_resync_markers || interrupt::requested() {
            return None;
        }
        let marker_bits = self.vop.marker_zeros() + 1;
        let mut search = self.packet_bits.clone();
        search.skip(8 - (search.position() % 8) as u32);
        while search.remaining() > 0 {
            if search.peek(marker_bits) == 1 {
                let mut bits = search.clone();
                bits.skip(marker_bits);
                if let Ok((first, quantizer)) = self.vop.parse_packet(&mut bits, self.layer)
                    && first > self.packet_start
                {
                    return Some(NextPacket { first, quantizer, bits });
                }
            }
            search.skip(8);
        }
        None
    }
}
