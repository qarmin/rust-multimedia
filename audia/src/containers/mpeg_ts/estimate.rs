//! Length and bit rate of a long file from its start, its end and some places in between, for lists of songs.

use alloc::boxed::Box;
#[cfg(feature = "std")]
use alloc::vec::Vec;
use core::ops::Range;

use super::{Found, Layout, TsFile, rest::walk_from_start, walk};
#[cfg(feature = "std")]
use crate::containers::{described::Beside, several::open_streams};
use crate::{
    containers::{
        Demuxer,
        described::{Described, Measured},
    },
    error::Result,
    input::Input,
};

/// Read at the start and at the end.
const END_BYTES: u64 = 1 << 20;
const PLACES: u64 = 6;
/// Read in each place between them.
const PLACE_BYTES: u64 = 1 << 18;

/// `false` when the place is damaged or lies before the last one in time.
fn add(measured: &mut Measured, found: &Found) -> bool {
    found.problems.is_empty() && measured.add(&found.units, found.size)
}

/// Adds what the streams beside the first one have in a place.
#[cfg(feature = "std")]
fn add_others(measured: &mut [Beside], head: &Found, place: &Found) {
    for (beside, known) in measured.iter_mut().zip(&head.others) {
        if let Some(found) = place.others.iter().find(|other| other.pid() == known.pid()) {
            beside.add(&found.units, found.size);
        }
    }
}

/// The start of a stream with the length of all of it.
struct Part {
    file: TsFile,
    seconds: f64,
    bytes: u64,
}

impl Part {
    fn open(self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        Ok(Described::whole(self.file.open_first(input)?, self.seconds, self.bytes))
    }
}

pub(super) struct Estimate {
    first: Part,
    #[cfg(feature = "std")]
    others: Vec<Part>,
}

impl Estimate {
    /// `None` when the file is damaged where it was looked at, or its times go back; then only counting helps.
    pub(super) fn new(input: &mut Input<'_>, start: u64, layout: Layout) -> Result<Option<Self>> {
        let begin = start + layout.start as u64;
        let end = input.size();
        let len = end.saturating_sub(begin);
        let group = layout.group_bytes() as u64;
        // Only the last part may end inside of a packet.
        let part = |from: u64, bytes: u64| -> Range<u64> {
            let from = begin + from / group * group;
            from..end.min(from + bytes / group * group)
        };
        let mut measured = Measured::default();
        #[cfg_attr(not(feature = "std"), expect(unused_mut, reason = "only the first stream is read"))]
        let mut head = walk_from_start(input, part(0, END_BYTES), layout)?;
        if head.sound.is_none() || head.units.is_empty() || !add(&mut measured, &head) {
            return Ok(None);
        }
        #[cfg(feature = "std")]
        let mut beside: Vec<_> = head.others.iter().map(|_| Beside::default()).collect();
        #[cfg(feature = "std")]
        add_others(&mut beside, &head, &head);
        let places = (1..=PLACES).map(|place| part(len / (PLACES + 1) * place, PLACE_BYTES));
        let last = part(len.saturating_sub(END_BYTES), END_BYTES).start..end;
        for place in places.chain([last]) {
            let is_last = place.end == end;
            let found = walk(input, head.same_sound(), place, layout)?;
            if (is_last && found.units.is_empty()) || !add(&mut measured, &found) {
                return Ok(None);
            }
            #[cfg(feature = "std")]
            add_others(&mut beside, &head, &found);
        }
        let Some((seconds, bytes_per_second)) = measured.finish() else {
            return Ok(None);
        };
        #[cfg(feature = "std")]
        let others = core::mem::take(&mut head.others)
            .into_iter()
            .zip(beside)
            .filter_map(|(found, beside)| {
                let (seconds, bytes) = beside.finish(seconds)?;
                let file = TsFile::new(found, layout).ok()?;
                Some(Part { file, seconds, bytes })
            })
            .collect();
        Ok(Some(Self {
            first: Part {
                file: TsFile::new(head, layout)?,
                seconds,
                bytes: (seconds * bytes_per_second) as u64,
            },
            #[cfg(feature = "std")]
            others,
        }))
    }

    pub(super) fn open(self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        #[cfg(feature = "std")]
        return open_streams(input, self.first, self.others, |input, part| part.open(input));
        #[cfg(not(feature = "std"))]
        self.first.open(input)
    }
}
