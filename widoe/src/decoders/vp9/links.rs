//! What the frames of a stream are decoded from.

use super::{
    header::{FrameHeader, FrameKind, Header, Persistent, Size},
    superframe,
};
use crate::decoders::common::links::{Follower, FrameNumber, Links};

/// Follows the references of a VP9 stream.
#[derive(Default)]
pub struct Vp9Follower {
    persistent: Persistent,
    /// Numbers and sizes of the stored frames.
    stored: [Option<(FrameNumber, Size)>; 8],
    /// The last frame that was not only shown again. Probabilities, segments and vectors come from it.
    previous: Option<FrameNumber>,
    next: FrameNumber,
}

impl Vp9Follower {
    /// `None` when the header is broken.
    fn follow_frame(&mut self, data: &[u8]) -> Option<Links> {
        let sizes = self.stored.map(|stored| stored.map(|(_, size)| size));
        let (header, _) = self.persistent.read_header(data, &sizes).ok()?;
        let own = self.next;
        self.next += 1;
        let header = match header {
            Header::Existing(slot) => {
                return Some(Links {
                    samples: self.numbers([slot]),
                    state: None,
                });
            }
            Header::Frame(header) => header,
        };
        let links = Links {
            samples: if header.is_intra() {
                Vec::new()
            } else {
                self.numbers(header.references)
            },
            state: self.previous.filter(|_| needs_state(&header)),
        };
        self.previous = Some(own);
        for (slot, stored) in self.stored.iter_mut().enumerate() {
            if header.refresh >> slot & 1 == 1 {
                *stored = Some((own, header.size));
            }
        }
        Some(links)
    }

    fn numbers(&self, slots: impl IntoIterator<Item = usize>) -> Vec<FrameNumber> {
        let stored = slots
            .into_iter()
            .filter_map(|slot| self.stored.get(slot).copied().flatten());
        let mut numbers: Vec<_> = stored.map(|(number, _)| number).collect();
        numbers.sort_unstable();
        numbers.dedup();
        numbers
    }
}

/// All others go on with the probabilities or segments that the frames before them left behind.
fn needs_state(header: &FrameHeader) -> bool {
    header.kind != FrameKind::Key && !header.is_resilient
}

impl Follower for Vp9Follower {
    fn follow(&mut self, packet: &[u8]) -> Option<Vec<Links>> {
        if packet.is_empty() {
            return Some(Vec::new());
        }
        let first = self.next;
        let (frames, fault) = superframe::split(packet);
        let links: Option<Vec<_>> = frames.into_iter().map(|frame| self.follow_frame(frame)).collect();
        let links = links.filter(|_| fault.is_none());
        if links.is_none() {
            // the frames of such a packet have no numbers, and all of them are decoded
            self.next = first;
            self.previous = self.previous.filter(|&number| number < first);
            let is_known = |stored: &(FrameNumber, Size)| stored.0 < first;
            self.stored = self.stored.map(|stored| stored.filter(is_known));
        }
        links
    }

    fn stored(&self) -> Links {
        Links {
            samples: self.numbers(0..self.stored.len()),
            state: self.previous,
        }
    }
}
