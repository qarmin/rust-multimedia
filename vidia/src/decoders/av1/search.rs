//! Finding the temporal units of a stream in data that also holds something else.

use std::{cmp::Reverse, ops::Range};

use super::{
    headers::{FrameFacts, FrameKind, FrameStart, Layers, SLOTS, Sequence},
    units::{FRAME, FRAME_HEADER, SEQUENCE_HEADER, TILE_GROUP, Unit},
};

/// Behind the number of the picture in a header that only shows a stored one: the bit that ends every unit, and zeros.
const LAST_BIT: u8 = 0b1000;
const TEMPORAL_DELIMITER: u8 = 2;
const METADATA: u8 = 5;
/// The lowest bit is reserved and the highest one always zero.
const NEVER_SET: u8 = 0b1000_0001;
/// What a unit with a size may begin with at the start of a temporal unit, without layers.
const BEGINNINGS: [u8; 5] = [
    SEQUENCE_HEADER << 3 | Unit::HAS_SIZE,
    TEMPORAL_DELIMITER << 3 | Unit::HAS_SIZE,
    FRAME_HEADER << 3 | Unit::HAS_SIZE,
    METADATA << 3 | Unit::HAS_SIZE,
    FRAME << 3 | Unit::HAS_SIZE,
];
/// Bytes of a unit that only shows a stored picture.
const REPEATED_PICTURE: usize = 3;
/// Pictures looked for behind one to find out whether it is one.
const DEPTH: usize = 2;
/// Far more than any temporal unit has.
const MOST_UNITS: usize = 1024;

/// The pictures of one time, of which one is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemporalUnit {
    pub range: Range<usize>,
    /// Decoding can begin here.
    pub key: bool,
}

/// What the units read so far tell of the next ones.
#[derive(Debug, Clone, Default)]
struct State {
    sequence: Option<Sequence>,
    /// Its place. All others in the data are the same.
    header: Option<Range<usize>>,
    /// Numbers in the order of display of the stored frames.
    stored: [u32; SLOTS],
    /// Of the picture shown last.
    shown: Option<u32>,
}

impl State {
    /// Whether the number is the one behind the picture shown last.
    fn is_next(&self, order: u32) -> bool {
        let bits = self.sequence.as_ref().map_or(0, Sequence::order_bits);
        self.shown
            .is_some_and(|shown| bits > 0 && order == (shown + 1) % (1 << bits))
    }

    /// Reads the temporal unit that begins at `start`, up to the picture that it shows.
    fn read(&mut self, data: &[u8], start: usize) -> Option<TemporalUnit> {
        let mut at = start;
        let mut key = None;
        let mut has_sequence = false;
        for index in 0..MOST_UNITS {
            let rest = data.get(at..)?;
            let unit = Unit::first(rest).filter(|unit| unit.has_size && unit.header == 1)?;
            if rest.first()? & NEVER_SET != 0 {
                return None;
            }
            let payload = rest.get(unit.payload..unit.end)?;
            at += unit.end;
            match unit.kind {
                TEMPORAL_DELIMITER if index == 0 && payload.is_empty() => {}
                METADATA if is_metadata(payload) => {}
                SEQUENCE_HEADER => {
                    if let Some(known) = &self.header {
                        if data.get(known.clone()) != Some(payload) {
                            return None;
                        }
                    } else {
                        self.sequence = Some(read_sequence(payload)?);
                        self.header = Some(at - payload.len()..at);
                    }
                    has_sequence = true;
                }
                FRAME | FRAME_HEADER => {
                    let sequence = self.sequence.as_ref()?;
                    let (start_of_frame, facts) = FrameStart::with_facts(payload, sequence, Layers::default())?;
                    key.get_or_insert(has_sequence && is_shown_key(&start_of_frame, facts));
                    let order = self.apply(&start_of_frame, facts);
                    if matches!((&start_of_frame, payload), (FrameStart::Existing { .. }, &[only]) if only & 0xF != LAST_BIT)
                    {
                        return None;
                    }
                    let is_whole = unit.kind == FRAME || matches!(start_of_frame, FrameStart::Existing { .. });
                    if !is_whole {
                        at += tile_groups(data.get(at..)?)?;
                    }
                    if let Some(order) = order {
                        self.shown = Some(order);
                        return Some(TemporalUnit {
                            range: start..at,
                            key: key == Some(true),
                        });
                    }
                }
                _ => return None,
            }
        }
        None
    }

    /// Stores the frame and tells its number if it is shown.
    fn apply(&mut self, start: &FrameStart, facts: FrameFacts) -> Option<u32> {
        match start {
            FrameStart::Existing { slot } => self.stored.get(*slot).copied(),
            FrameStart::Frame { refresh, .. } => {
                for (slot, stored) in self.stored.iter_mut().enumerate() {
                    if refresh >> slot & 1 == 1 {
                        *stored = facts.order;
                    }
                }
                facts.is_shown.then_some(facts.order)
            }
        }
    }
}

const fn is_shown_key(start: &FrameStart, facts: FrameFacts) -> bool {
    facts.is_shown
        && matches!(
            start,
            FrameStart::Frame {
                kind: FrameKind::Key,
                ..
            }
        )
}

/// Only headers that end as the specification wants it: with a set bit and zeros behind it.
fn read_sequence(payload: &[u8]) -> Option<Sequence> {
    const LONGEST: usize = 128;
    const LEAST_SIDE: u32 = 16;
    let is_whole = payload.len() <= LONGEST && payload.last().is_some_and(|&last| last != 0);
    let sequence = Sequence::parse(payload).filter(|_| is_whole)?;
    (sequence.size.0 >= LEAST_SIDE && sequence.size.1 >= LEAST_SIDE).then_some(sequence)
}

/// Metadata of a kind that the specification knows, which ends with a set bit and zeros.
fn is_metadata(payload: &[u8]) -> bool {
    const KINDS: std::ops::RangeInclusive<u8> = 1..=5;
    const END: u8 = 0x80;
    matches!(*payload, [kind, .., END] if KINDS.contains(&kind))
}

/// Bytes of the tile groups that the data begins with.
fn tile_groups(data: &[u8]) -> Option<usize> {
    let mut size = 0;
    loop {
        let rest = data.get(size..)?;
        let unit = Unit::first(rest).filter(|unit| unit.has_size && unit.kind == TILE_GROUP);
        match unit {
            Some(unit) => size += unit.end,
            None => return (size > 0).then_some(size),
        }
    }
}

/// A temporal unit with what follows it.
struct Step {
    unit: TemporalUnit,
    state: State,
    /// Pictures found behind it, as far as they were looked for.
    steps: usize,
    /// Of the last of them.
    end: usize,
    /// Where the next one begins.
    next: Option<usize>,
    /// Where the search for a better one ends when there is no next one.
    limit: usize,
    /// The next one or something that has begun like the data behind it follows.
    leads_on: bool,
}

impl Step {
    /// The least is the best.
    const fn rank(&self) -> (Reverse<usize>, bool, usize, Reverse<usize>) {
        let size = self.unit.range.end - self.unit.range.start;
        let end = if self.steps > 0 { self.end } else { 0 };
        (Reverse(self.steps), !self.leads_on, end, Reverse(size))
    }
}

/// Goes through the data from one temporal unit to the next.
struct Search<'a> {
    data: &'a [u8],
    /// How often other data has begun with each byte: packets of sound mostly do so with the same one.
    beginnings: [u32; 256],
    is_cancelled: &'a dyn Fn() -> bool,
}

impl Search<'_> {
    /// Places where a temporal unit may begin.
    fn places(&self, range: Range<usize>) -> impl Iterator<Item = usize> {
        const OFTEN: usize = 1 << 12;
        let data = self.data.get(range.clone()).unwrap_or_default();
        let places = data.iter().zip(range).filter(|(byte, _)| BEGINNINGS.contains(byte));
        let mut count = 0;
        places.map(|(_, place)| place).take_while(move |_| {
            count += 1;
            count % OFTEN != 0 || !(self.is_cancelled)()
        })
    }

    /// The unit with the next picture. Other data may look like one: then the pictures after it are further away, or the unit is a small
    /// one in front of the right one.
    fn next(&self, from: usize, state: &State, depth: usize) -> Option<Step> {
        /// Bytes of other tracks between two pictures.
        const REACH: usize = 1 << 20;
        let end = from.saturating_add(REACH).min(self.data.len());
        let mut best: Option<Step> = None;
        for place in self.places(from..end) {
            if best
                .as_ref()
                .is_some_and(|best| best.next.unwrap_or(best.limit) <= place)
            {
                break;
            }
            let mut behind = state.clone();
            let Some(unit) = behind.read(self.data, place) else {
                continue;
            };
            // the last pictures of a unit in which others are hidden
            if best.as_ref().is_some_and(|best| best.unit.range.end == unit.range.end) {
                continue;
            }
            if !unit.key && !behind.shown.is_some_and(|shown| state.is_next(shown)) {
                continue;
            }
            let is_sure = place == from || unit.key || unit.range.len() == REPEATED_PICTURE;
            let following = if depth == 0 || is_sure && depth == DEPTH {
                None
            } else {
                self.next(unit.range.end, &behind, depth - 1)
            };
            let step = Step {
                steps: following.as_ref().map_or(0, |step| step.steps + 1),
                end: following.as_ref().map_or(unit.range.end, |step| step.end),
                leads_on: self.leads_on(unit.range.end, following.as_ref()),
                next: following.map(|step| step.unit.range.start),
                limit: if depth == 0 { unit.range.end } else { end },
                unit,
                state: behind,
            };
            if is_sure || depth == 0 && step.leads_on {
                return Some(step);
            }
            if best.as_ref().is_none_or(|best| step.rank() < best.rank()) {
                best = Some(step);
            }
        }
        best
    }

    fn leads_on(&self, end: usize, next: Option<&Step>) -> bool {
        const MOST_OF: u32 = 4;
        let sum: u32 = self.beginnings.iter().sum();
        let seen = self
            .data
            .get(end)
            .and_then(|&byte| self.beginnings.get(usize::from(byte)));
        next.is_some_and(|next| next.unit.range.start == end)
            || seen.is_some_and(|&seen| sum > 0 && seen >= sum.div_ceil(MOST_OF))
    }

    /// Remembers what follows a unit when the next one begins elsewhere.
    fn learn(&mut self, end: usize, next: usize) {
        if end < next
            && let Some(&byte) = self.data.get(end)
            && let Some(count) = self.beginnings.get_mut(usize::from(byte))
        {
            *count = count.saturating_add(1);
        }
    }

    /// The next place where decoding can begin, for the first one only if another picture follows it.
    fn next_key(&self, from: usize, state: &State) -> Option<(TemporalUnit, State)> {
        const HEADER: u8 = SEQUENCE_HEADER << 3 | Unit::HAS_SIZE;
        self.places(from..self.data.len()).find_map(|place| {
            // behind the delimiter that some streams have
            if self.data.get(place) != Some(&HEADER) {
                return None;
            }
            let mut behind = state.clone();
            let unit = behind.read(self.data, place).filter(|unit| unit.key)?;
            let is_sure =
                state.header.is_some() || self.next(unit.range.end, &behind, 1).is_some_and(|next| next.steps > 0);
            is_sure.then_some((unit, behind))
        })
    }
}

/// All temporal units from the first key picture on. What lies between two of them belongs to something else.
pub fn find_temporal_units(data: &[u8], is_cancelled: &dyn Fn() -> bool) -> Vec<TemporalUnit> {
    let mut search = Search {
        data,
        beginnings: [0; 256],
        is_cancelled,
    };
    let mut found: Vec<TemporalUnit> = Vec::new();
    let mut state = State::default();
    while !is_cancelled() {
        let from = found.last().map_or(0, |last| last.range.end);
        let next = if found.is_empty() {
            None
        } else {
            search.next(from, &state, DEPTH)
        };
        let next = next.map(|step| (step.unit, step.state));
        let Some((unit, behind)) = next.or_else(|| search.next_key(from, &state)) else {
            break;
        };
        if from > 0 {
            search.learn(from, unit.range.start);
        }
        found.push(unit);
        state = behind;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64x48 pictures with numbers of 7 bits.
    const SEQUENCE: [u8; 12] = [
        0x0A,
        10,
        0,
        0,
        0,
        0b010,
        0b1010_1111,
        0b1111_0111,
        0b1000_0000,
        0b0000_1000,
        0b0110_0000,
        0x80,
    ];

    #[test]
    fn a_header_has_to_end_right() {
        assert!(read_sequence(&SEQUENCE[2..]).is_some());
        assert!(read_sequence(&[&SEQUENCE[2..], &[0]].concat()).is_none());
        assert!(read_sequence(&SEQUENCE[2..6]).is_none());
    }

    #[test]
    fn nothing_is_found_in_other_data() {
        let noise: Vec<u8> = (0..200_000_u32)
            .map(|number| (number.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        assert_eq!(find_temporal_units(&noise, &|| false), []);
        assert_eq!(find_temporal_units(&[], &|| false), []);
    }
}
