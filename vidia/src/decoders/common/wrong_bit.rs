//! Search for single wrong bits in arithmetic coded data.
//!
//! One makes noise of everything behind it, so it is the bit in front of the fault without which the data speaks for a picture again, see
//! [`imagia::desync`]. The exponential of that evidence is 1 on average for noise, so it gets as high as `e^x` by chance in one of `e^x`
//! cases at most. Data that is read rightly also leaves nothing but zeros behind the last decision.

use std::ops::Range;

use super::{
    interrupt,
    tally::{ACCEPTED, Evidence, Limits, Tally},
};

/// How far the evidence for a bit may fall below its best, or below [`LEAST_SHARE`] of what the bytes in front of the fault had, before its
/// trial ends. The trials with the smaller one find most wrong bits in half the time.
const REJECTED: [f32; 2] = [6.0, 14.0];
const LEAST_SHARE: f32 = 0.1;
/// Another bit whose evidence is the same can only be near. Signs have even chances, so that bits differ little that only change these.
const RIVAL_BYTES: usize = 24;
const MAX_WINDOW_BYTES: usize = 1536;
/// Trials begin at most so many bytes in front of their bit, and a unit.
const MARK_DISTANCE: usize = 3;
/// So many of them are searched together, the likely ones first.
const GROUPS: [usize; 3] = [32, 224, MAX_WINDOW_BYTES];
/// The evidence does not tell places apart that are so near to each other.
const BLUR_BYTES: usize = 2;

/// Reads units of a picture and can begin anew at some of them.
pub trait Units {
    type Mark;

    /// The data that a bit is searched for in.
    fn bits(&mut self) -> &mut Tally;

    fn mark(&self) -> Self::Mark;

    /// What was read in front of the mark must not have been read in another way since.
    fn return_to(&mut self, mark: &Self::Mark);

    fn has_more(&self) -> bool;

    /// Reads the next unit. `false` when no encoder writes such a one.
    fn next(&mut self) -> bool;
}

/// The bytes where the fault is most likely, the best ones first.
struct Places {
    bytes: Vec<usize>,
    best: usize,
    /// The evidence of a byte in front of them.
    rate: f32,
}

impl Places {
    fn new(sums: &[f32]) -> Option<Self> {
        let (best, &most) = sums.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        let mut likely: Vec<_> = sums.iter().enumerate().collect();
        likely.sort_by(|a, b| b.1.total_cmp(a.1));
        let mut is_known = vec![false; sums.len() + BLUR_BYTES];
        let mut bytes = Vec::new();
        for (byte, _) in likely {
            if bytes.len() >= MAX_WINDOW_BYTES {
                break;
            }
            for near in byte.saturating_sub(BLUR_BYTES)..=byte + BLUR_BYTES {
                if let Some(is_known) = is_known.get_mut(near).filter(|is_known| !**is_known) {
                    *is_known = true;
                    bytes.push(near);
                }
            }
        }
        Some(Self {
            bytes,
            best,
            rate: most / best.max(1) as f32,
        })
    }
}

enum Verdict {
    /// The data ends with the picture.
    Whole,
    Better(f32),
    Wrong,
}

/// How the data goes on with a changed bit in `byte`.
fn trial(units: &mut impl Units, byte: usize, limits: Limits) -> Verdict {
    units.bits().evidence = Evidence {
        from: byte,
        trial: Some(limits),
        ..Evidence::default()
    };
    let mut is_right = units.bits().fits_range();
    while is_right && units.has_more() {
        is_right = units.next() && units.bits().is_within_data() && !units.bits().evidence.is_against;
    }
    let best = units.bits().evidence.best;
    if is_right && units.bits().is_whole() {
        Verdict::Whole
    } else if best >= ACCEPTED {
        Verdict::Better(best)
    } else {
        Verdict::Wrong
    }
}

/// Data without the wrong bits that were found.
pub struct Corrected {
    pub data: Vec<u8>,
    /// That nothing is wrong with it any more.
    pub is_whole: bool,
}

/// Searches for at most `count` wrong bits and reads at most `per_bit` decisions for each. `decisions` counts down how many may be read
/// without finding any. `None` when no wrong bit is found.
pub fn corrected(units: &mut impl Units, count: usize, per_bit: usize, decisions: &mut usize) -> Option<Corrected> {
    if units.bits().has_gap() {
        return None;
    }
    let start = units.mark();
    let mut last_place = None;
    let mut found_bits = 0;
    let is_whole = loop {
        if found_bits == count {
            break false;
        }
        found_bits += 1;
        units.return_to(&start);
        units.bits().sums = Some(Vec::new());
        let mut is_right = true;
        while is_right && units.has_more() {
            is_right = units.bits().is_within_data() && units.next();
        }
        let sums = units.bits().sums.take().unwrap_or_default();
        if is_right && units.bits().is_whole() {
            break true;
        }
        units.return_to(&start);
        // a change behind which the next fault is no later was none for the better
        let places = Places::new(&sums).filter(|places| last_place.is_none_or(|last| places.best > last));
        let Some(places) = places else {
            break false;
        };
        units.bits().decisions = 0;
        let Some(found) = wrong_bit(units, &places, per_bit.min(*decisions)) else {
            *decisions = decisions.saturating_sub(units.bits().decisions);
            break false;
        };
        units.bits().flip(found.byte, found.mask);
        last_place = Some(places.best);
        if found.ends {
            break true;
        }
    };
    last_place.map(|_| Corrected {
        data: units.bits().data.clone(),
        is_whole,
    })
}

struct WrongBit {
    byte: usize,
    mask: u8,
    /// That the data is whole without it.
    ends: bool,
}

/// The reader has to be at the start.
fn wrong_bit<U: Units>(units: &mut U, places: &Places, decisions: usize) -> Option<WrongBit> {
    let last = places.bytes.iter().copied().max()?;
    let mut searched = places.bytes.clone();
    searched.sort_unstable();
    let is_searched = |range: Range<usize>| {
        let next = searched.partition_point(|&byte| byte < range.start);
        searched.get(next).is_some_and(|byte| range.contains(byte))
    };
    let mut marks: Vec<(usize, U::Mark)> = Vec::new();
    while units.bits().next_byte() <= last && units.has_more() {
        let byte = units.bits().next_byte();
        if let Some(&(before, _)) = marks.last()
            && !is_searched(before..byte)
        {
            marks.pop();
        }
        if marks.last().is_none_or(|&(before, _)| before + MARK_DISTANCE <= byte) {
            marks.push((byte, units.mark()));
        }
        if !units.next() {
            break;
        }
    }
    let mut rest = &places.bytes[..];
    GROUPS.into_iter().find_map(|count| {
        let bytes;
        (bytes, rest) = rest.split_at(count.min(rest.len()));
        let mut bytes = bytes.to_vec();
        bytes.sort_unstable_by(|a, b| b.cmp(a));
        REJECTED.into_iter().find_map(|rejected| {
            let limits = Limits {
                least: places.rate * LEAST_SHARE,
                rejected,
            };
            best_trial(units, &bytes, &marks, limits, decisions)
        })
    })
}

/// `bytes` begin with the last one. `marks` are places to begin at with the byte that is loaded next there.
fn best_trial<U: Units>(
    units: &mut U,
    bytes: &[usize],
    marks: &[(usize, U::Mark)],
    limits: Limits,
    decisions: usize,
) -> Option<WrongBit> {
    let (_, first) = marks.first()?;
    units.return_to(first);
    while units.bits().next_byte() <= *bytes.first()? && units.has_more() && units.next() {}
    let mut found: Option<(f32, WrongBit)> = None;
    for &byte in bytes {
        let at = marks.partition_point(|(loaded, _)| *loaded <= byte);
        let Some((_, mark)) = at.checked_sub(1).and_then(|at| marks.get(at)) else {
            continue;
        };
        if found
            .as_ref()
            .is_some_and(|(_, found)| found.byte.abs_diff(byte) > RIVAL_BYTES)
        {
            continue;
        }
        for bit in 0..u8::BITS {
            if interrupt::requested() || units.bits().decisions > decisions {
                return found.map(|(_, wrong_bit)| wrong_bit);
            }
            let mask = 1 << bit;
            units.return_to(mark);
            units.bits().flip(byte, mask);
            let verdict = trial(units, byte, limits);
            units.bits().flip(byte, mask);
            let wrong_bit = |ends| WrongBit { byte, mask, ends };
            match verdict {
                Verdict::Whole => return Some(wrong_bit(true)),
                Verdict::Better(evidence) if found.as_ref().is_none_or(|(most, _)| evidence > *most) => {
                    found = Some((evidence, wrong_bit(false)));
                }
                _ => {}
            }
        }
    }
    found.map(|(_, wrong_bit)| wrong_bit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::{bool_decoder::Decisions, bool_encoder::BoolEncoder, tally::Mark};

    const UNITS: usize = 300;
    const PER_UNIT: usize = 40;
    const SOME_DECISIONS: usize = 1 << 26;

    /// Probabilities as in real streams, which depend on the decisions before. Otherwise a decoder finds its way back behind a fault.
    #[derive(Clone, Copy, Default)]
    struct Model {
        index: usize,
        history: usize,
    }

    impl Model {
        const fn probability(self) -> u8 {
            100 + ((self.index * 37 + self.history * 53) % 101) as u8
        }

        fn note(&mut self, bit: bool) {
            self.index += 1;
            self.history = (self.history << 1 | usize::from(bit)) % 8;
        }

        fn read(&mut self, bits: &mut impl Decisions) -> bool {
            let bit = bits.bool(self.probability());
            self.note(bit);
            bit
        }
    }

    /// Units that have more detail in some places than in others, all coded with the mean probabilities.
    fn uneven() -> Vec<u8> {
        let mut state = 7_u32;
        let mut encoder = BoolEncoder::new();
        let mut model = Model::default();
        for index in 0..UNITS * PER_UNIT {
            let mean = model.probability();
            let of_unit = if (index / PER_UNIT / 10).is_multiple_of(2) {
                mean + 40
            } else {
                mean - 40
            };
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let bit = (state >> 16) as u8 >= of_unit;
            encoder.put(bit, mean);
            model.note(bit);
        }
        encoder.literal(0, 32);
        encoder.finish()
    }

    struct Plain {
        bits: Tally,
        model: Model,
    }

    impl Plain {
        fn new(data: &[u8]) -> Self {
            Self {
                bits: Tally::new(data, 1.0),
                model: Model::default(),
            }
        }
    }

    impl Units for Plain {
        type Mark = (Model, Mark);

        fn bits(&mut self) -> &mut Tally {
            &mut self.bits
        }

        fn mark(&self) -> Self::Mark {
            (self.model, self.bits.mark())
        }

        fn return_to(&mut self, (model, mark): &Self::Mark) {
            self.model = *model;
            self.bits.return_to(mark);
        }

        fn has_more(&self) -> bool {
            self.model.index < UNITS * PER_UNIT
        }

        fn next(&mut self) -> bool {
            for _ in 0..PER_UNIT {
                self.model.read(&mut self.bits);
            }
            true
        }
    }

    #[test]
    fn decisions_are_those_of_the_other_decoder() {
        use crate::decoders::common::bool_decoder::BoolDecoder;
        let data = uneven();
        let (mut tally, mut decoder) = (Tally::new(&data, 1.0), BoolDecoder::new(&data));
        let (mut ours, mut theirs) = (Model::default(), Model::default());
        for index in 0..UNITS * PER_UNIT {
            assert_eq!(ours.read(&mut tally), theirs.read(&mut decoder), "{index}");
        }
        assert!(tally.zeros_at_end().is_some_and(|zeros| zeros >= 24));
    }

    #[test]
    fn wrong_bits_are_found() {
        let data = uneven();
        for places in [&[(1, 2_u32)][..], &[(300, 7)], &[(200, 0), (800, 4)]] {
            let mut damaged = data.clone();
            for &(byte, bit) in places {
                damaged[byte] ^= 1 << bit;
            }
            let corrected = corrected(
                &mut Plain::new(&damaged),
                4,
                SOME_DECISIONS,
                &mut SOME_DECISIONS.clone(),
            )
            .unwrap();
            let wrong: Vec<_> = (0..data.len())
                .filter(|&at| corrected.data.get(at) != data.get(at))
                .collect();
            assert!(
                wrong.is_empty() && corrected.is_whole,
                "{places:?} {wrong:?} of {}",
                data.len()
            );
        }
    }

    #[test]
    fn noise_is_left_alone() {
        let mut state = 3_u32;
        let noise: Vec<u8> = (0..1000)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (state >> 16) as u8
            })
            .collect();
        let mut decisions = SOME_DECISIONS;
        assert!(corrected(&mut Plain::new(&noise), 4, SOME_DECISIONS, &mut decisions).is_none());
        assert!(decisions < SOME_DECISIONS);
    }
}
