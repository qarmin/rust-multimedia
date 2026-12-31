//! Collecting the pictures of a stream from a file without an index.

use std::ops::Range;

use memchr::memchr;

use super::{
    recognizer::{Recognizer, Slice, UnitKind},
    sets::{LENGTH_BYTES, unit_at},
};
use crate::{
    error::Result,
    limits::{Cancel, Limits},
};

/// Positions looked at between two questions whether to stop.
const CANCEL_INTERVAL: usize = 1 << 12;

/// One picture with everything that belongs to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picture {
    pub(super) range: Range<usize>,
    pub(super) is_key: bool,
    pub(super) restarts: bool,
}

struct Unit {
    range: Range<usize>,
    kind: UnitKind,
}

struct Scanner<'a> {
    data: &'a [u8],
    recognizer: &'a Recognizer,
    limits: Limits,
    /// Places in ascending order where pictures begin according to something else.
    likely: &'a [usize],
    /// Places in ascending order of something else, where nothing begins.
    taken: &'a [Range<usize>],
}

impl Scanner<'_> {
    fn unit(&self, start: usize) -> Option<Unit> {
        let before = self.taken.partition_point(|taken| taken.start <= start);
        let is_taken = before.checked_sub(1).and_then(|last| self.taken.get(last));
        if is_taken.is_some_and(|taken| taken.contains(&start)) {
            return None;
        }
        let unit = unit_at(self.data, start)?;
        if unit.len() as u64 > self.limits.max_packet_bytes {
            return None;
        }
        let kind = self.recognizer.classify(unit)?;
        Some(Unit {
            range: start..start + LENGTH_BYTES + unit.len(),
            kind,
        })
    }

    fn is_likely(&self, unit: &Unit) -> bool {
        self.likely.binary_search(&unit.range.start).is_ok()
    }

    /// A unit found by searching could be an accident: something has to speak for it.
    fn confirmed(&self, unit: &Unit, last: Option<&Slice>) -> bool {
        let next = self.unit(unit.range.end);
        match (unit.kind, last) {
            (UnitKind::Slice(slice), Some(last)) => slice.continues(last) || next.is_some(),
            (UnitKind::Slice(slice), None) => next.is_some() || slice.is_key || unit.range.end == self.data.len(),
            _ => {
                next.is_some_and(|next| matches!(next.kind, UnitKind::Slice(_)) || self.unit(next.range.end).is_some())
            }
        }
    }

    /// Next place where a unit may start.
    fn next_start(&self, from: usize) -> Option<usize> {
        // units are shorter than 16 MB, so the length starts with a zero
        memchr(0, self.data.get(from..)?).map(|zeros| from + zeros)
    }
}

/// Slices in a row whose numbers do not go on from the last picture: where so much is lost that the numbers begin again, one of those
/// behind it fits by chance, and would show the picture before the loss with the changes of another scene.
#[derive(Default)]
struct Refused {
    last: Option<Slice>,
    has_several: bool,
}

impl Refused {
    /// For a slice that belongs to those that were refused, although its number may fit, whether decoding can go on with it.
    fn accepts(&self, unit: &Unit) -> Option<bool> {
        let (UnitKind::Slice(slice), Some(last)) = (unit.kind, self.last.filter(|_| self.has_several)) else {
            return None;
        };
        slice.continues(&last).then_some(slice.is_key || slice.restarts)
    }

    fn add(&mut self, unit: &Unit) {
        if let UnitKind::Slice(slice) = unit.kind {
            self.has_several = self.last.is_some_and(|last| slice.continues(&last));
            self.last = Some(slice);
        }
    }
}

/// Finds all units of the stream and groups them into pictures. Between them lies the data of other tracks. Pictures begin at
/// `likely` places without another proof, and never in `taken` ones.
pub(super) fn pictures(
    data: &[u8],
    recognizer: &Recognizer,
    (likely, taken): (&[usize], &[Range<usize>]),
    limits: Limits,
    cancel: &Cancel,
) -> Result<Vec<Picture>> {
    let scanner = Scanner {
        data,
        recognizer,
        limits,
        likely,
        taken,
    };
    let mut found = Collector::default();
    let mut refused = Refused::default();
    let mut position = 0;
    let mut is_connected = false;
    let mut steps = 0_usize;
    while let Some(start) = if is_connected {
        Some(position)
    } else {
        scanner.next_start(position)
    } {
        steps += 1;
        if steps.is_multiple_of(CANCEL_INTERVAL) {
            cancel.check()?;
        }
        let unit = scanner.unit(start).filter(|unit| {
            let is_wanted = is_connected
                || scanner.is_likely(unit)
                || (refused.accepts(unit)).unwrap_or_else(|| scanner.confirmed(unit, found.last_slice.as_ref()));
            if !is_wanted {
                refused.add(unit);
            }
            is_wanted
        });
        if let Some(unit) = unit {
            refused = Refused::default();
            position = unit.range.end;
            is_connected = true;
            found.add(&unit);
        } else {
            position = if is_connected { start } else { start + 1 };
            is_connected = false;
        }
    }
    Ok(found.finish())
}

#[derive(Default)]
struct Collector {
    pictures: Vec<Picture>,
    current: Option<Picture>,
    /// First slice of the current picture, once it is there.
    first_slice: Option<Slice>,
    has_both_fields: bool,
    last_slice: Option<Slice>,
}

impl Collector {
    fn add(&mut self, unit: &Unit) {
        let is_adjacent = self
            .current
            .as_ref()
            .is_some_and(|current| current.range.end == unit.range.start);
        let is_next_picture = match (unit.kind, self.first_slice) {
            (UnitKind::Before, Some(_)) => true,
            (UnitKind::Slice(slice), Some(first)) if slice.is_first => {
                let is_second_field = slice.completes(&first) && !self.has_both_fields;
                self.has_both_fields |= is_second_field;
                !is_second_field
            }
            (UnitKind::Slice(_) | UnitKind::After, _) | (_, None) => false,
        };
        if is_next_picture || !is_adjacent {
            self.close();
        }
        let current = self.current.get_or_insert(Picture {
            range: unit.range.clone(),
            is_key: false,
            restarts: false,
        });
        current.range.end = unit.range.end;
        if let UnitKind::Slice(slice) = unit.kind {
            if self.first_slice.is_none() {
                self.first_slice = Some(slice);
                current.is_key = slice.is_key;
                current.restarts = slice.restarts;
            }
            self.last_slice = Some(slice);
        }
    }

    fn close(&mut self) {
        let has_slice = self.first_slice.take().is_some();
        self.has_both_fields = false;
        self.pictures.extend(self.current.take().filter(|_| has_slice));
    }

    fn finish(mut self) -> Vec<Picture> {
        self.close();
        self.pictures
    }
}
