//! What the frames of a stream are predicted from, and packets without the frames that nobody needs.

use super::{
    config_obus,
    headers::{FrameKind, FrameStart, Layers, SLOTS, Sequence},
    units::{FRAME, FRAME_HEADER, REPEATED_FRAME_HEADER, SEQUENCE_HEADER, TILE_GROUP, Unit, Units},
};
use crate::decoders::common::links::{Follower, FrameNumber, Links, Need};

#[derive(Debug, Clone, Copy)]
struct Stored {
    number: FrameNumber,
    is_key: bool,
}

/// Follows the references of an AV1 stream.
pub struct Av1Follower {
    sequence: Option<Sequence>,
    stored: [Option<Stored>; SLOTS],
    next: FrameNumber,
}

/// Counts the frames of a packet.
#[derive(Default)]
struct FrameCounter<'a> {
    count: usize,
    last_header: Option<&'a [u8]>,
}

/// The part of a frame that a unit holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Start,
    Rest,
    /// The unit is not a part of a frame.
    Outside,
}

impl<'a> FrameCounter<'a> {
    fn part(&mut self, kind: u8, payload: &'a [u8]) -> Part {
        match kind {
            // a header may come again as it was
            FRAME_HEADER if self.last_header == Some(payload) => Part::Rest,
            FRAME_HEADER | FRAME => {
                self.last_header = (kind == FRAME_HEADER).then_some(payload);
                self.count += 1;
                Part::Start
            }
            TILE_GROUP | REPEATED_FRAME_HEADER => Part::Rest,
            _ => Part::Outside,
        }
    }
}

/// Appends a packet without the frames that are not needed. Nothing is appended when it has no needed frame and no
/// sequence header.
pub(super) fn append_needed(packet: &[u8], needs: &[Need], to: &mut Vec<u8>) {
    let start = to.len();
    let mut is_useful = false;
    let mut counter = FrameCounter::default();
    let mut rest = packet;
    for (unit, payload) in Units::new(packet) {
        let Some((data, behind)) = rest.split_at_checked(unit.end) else {
            break;
        };
        rest = behind;
        let is_needed = counter.part(unit.kind, payload) == Part::Outside
            || counter
                .count
                .checked_sub(1)
                .and_then(|index| needs.get(index))
                .is_none_or(|&need| need != Need::Nothing);
        if is_needed {
            is_useful |= matches!(unit.kind, SEQUENCE_HEADER | FRAME_HEADER | FRAME);
            to.extend_from_slice(data);
        }
    }
    if !is_useful {
        to.truncate(start);
    }
}

impl Av1Follower {
    /// `config` is an `av1C` record or empty.
    pub fn new(config: &[u8]) -> Self {
        let mut follower = Self {
            sequence: None,
            stored: [None; SLOTS],
            next: 0,
        };
        follower.configure(config);
        follower
    }

    /// Forgets the frames of a packet that cannot be read to its end.
    fn give_up(&mut self, first: FrameNumber) {
        self.next = first;
        for stored in &mut self.stored {
            *stored = stored.filter(|stored| stored.number < first);
        }
    }

    fn layers(&self, header: &[u8], unit: Unit) -> Option<Layers> {
        let extension = u32::from(if unit.header > 1 { *header.get(1)? } else { 0 });
        let layers = Layers {
            temporal: extension >> 5,
            spatial: extension >> 3 & 3,
        };
        // which one of several sizes comes out is the business of the decoder
        let is_plain = layers.spatial == 0 && self.sequence.as_ref()?.decodes(layers);
        is_plain.then_some(layers)
    }

    fn links(&mut self, start: &FrameStart) -> Links {
        let own = self.next;
        self.next += 1;
        let (sources, refresh, is_key) = match start {
            FrameStart::Existing { slot } => {
                let is_key = self
                    .stored
                    .get(*slot)
                    .copied()
                    .flatten()
                    .is_some_and(|stored| stored.is_key);
                (std::slice::from_ref(slot), if is_key { u8::MAX } else { 0 }, is_key)
            }
            FrameStart::Frame {
                kind,
                references,
                refresh,
            } => (references.as_slice(), *refresh, *kind == FrameKind::Key),
        };
        let sources = sources
            .iter()
            .filter_map(|&slot| self.stored.get(slot).copied().flatten());
        let mut samples: Vec<_> = sources.map(|stored| stored.number).collect();
        samples.sort_unstable();
        samples.dedup();
        for (slot, stored) in self.stored.iter_mut().enumerate() {
            if refresh >> slot & 1 == 1 {
                *stored = Some(Stored { number: own, is_key });
            }
        }
        Links { samples, state: None }
    }
}

impl Follower for Av1Follower {
    fn configure(&mut self, config: &[u8]) {
        for (unit, payload) in Units::new(config_obus(config)) {
            if unit.kind == SEQUENCE_HEADER {
                self.sequence = Sequence::parse(payload);
            }
        }
    }

    fn follow(&mut self, packet: &[u8]) -> Option<Vec<Links>> {
        let first = self.next;
        let mut counter = FrameCounter::default();
        let mut frames = Vec::new();
        let mut units = Units::new(packet);
        let mut rest = packet;
        while let Some((unit, payload)) = units.next() {
            let header = rest;
            rest = units.rest();
            if unit.kind == SEQUENCE_HEADER {
                self.sequence = Sequence::parse(payload);
            }
            if counter.part(unit.kind, payload) != Part::Start {
                continue;
            }
            let start = self
                .layers(header, unit)
                .and_then(|layers| FrameStart::parse(payload, self.sequence.as_ref()?, layers));
            let Some(start) = start else {
                self.give_up(first);
                return None;
            };
            frames.push(self.links(&start));
        }
        if !rest.is_empty() {
            self.give_up(first);
            return None;
        }
        Some(frames)
    }

    fn stored(&self) -> Links {
        Links {
            samples: self.stored.iter().flatten().map(|stored| stored.number).collect(),
            state: None,
        }
    }
}
