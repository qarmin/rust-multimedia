//! A reader of arithmetic coded data that tells how much speaks for a picture in it, for the search in [`wrong_bit`](super::wrong_bit).

use imagia::desync::{Habits, overwritten_part};

use super::bool_decoder::{Decisions, EVEN};

/// Evidence behind a changed bit with which it is the right one, next to the thousands that are tried.
pub const ACCEPTED: f32 = 16.0;
/// Evidence at the end of the data with which it is right. Zero bits behind the last decision are some as well.
const ACCEPTED_AT_END: f32 = 10.0;
/// Behind so much evidence it may fall further, as some part of a long picture is always unlike the rest.
const REJECTED_AGAIN: f32 = 20.0;
/// Bytes that a [`Tally`] starts with.
const LOADED_BYTES: usize = 2;
const LEAST_RANGE: u32 = 128;
const BYTE_BITS: usize = 8;

/// The place of a [`Tally`] in its data.
#[derive(Clone, Copy)]
struct Place {
    /// Next byte to load.
    byte: usize,
    /// The first byte is compared with the split, of the second one some bits are left.
    value: u32,
    range: u32,
    /// Bits taken from the second byte.
    shifted: u32,
}

/// Where a [`Tally`] can begin anew.
pub struct Mark {
    place: Place,
    habits: Box<Habits>,
}

/// What ends a trial.
#[derive(Clone, Copy)]
pub struct Limits {
    /// The evidence of every byte when the data is right.
    pub least: f32,
    pub rejected: f32,
}

/// What speaks for a picture in the decisions behind some byte.
#[derive(Clone, Copy, Default)]
pub struct Evidence {
    pub from: usize,
    pub sum: f32,
    pub best: f32,
    pub trial: Option<Limits>,
    /// That it is enough to know the data for noise.
    pub is_against: bool,
}

/// The bytes that a [`Tally`] starts with.
fn first_value(data: &[u8]) -> u32 {
    let byte = |at: usize| data.get(at).copied().unwrap_or(0);
    u32::from(u16::from_be_bytes([byte(0), byte(1)]))
}

/// Reads arithmetic coded data that can be changed meanwhile, and keeps count of its decisions. Slower than
/// [`BoolDecoder`](super::bool_decoder::BoolDecoder), but takes in no byte long before it is needed.
pub struct Tally {
    pub data: Vec<u8>,
    /// Where the data ends that can be right.
    end: usize,
    place: Place,
    habits: Box<Habits>,
    pub evidence: Evidence,
    /// What the decisions since the last byte was loaded add to the evidence, before its logarithm is taken.
    advantage: f32,
    /// The sum of the evidence in front of every byte, when it is wanted.
    pub sums: Option<Vec<f32>>,
    /// Those read for a wrong bit.
    pub decisions: usize,
}

impl Tally {
    /// See [`Habits::new`] for `strength`.
    pub fn new(data: &[u8], strength: f32) -> Self {
        Self {
            end: overwritten_part(data).unwrap_or(data.len()),
            place: Place {
                byte: LOADED_BYTES,
                value: first_value(data),
                range: 255,
                shifted: 0,
            },
            habits: Box::new(Habits::new(strength)),
            evidence: Evidence::default(),
            advantage: 1.0,
            sums: None,
            decisions: 0,
            data: data.to_vec(),
        }
    }

    pub fn mark(&self) -> Mark {
        Mark {
            place: self.place,
            habits: self.habits.clone(),
        }
    }

    pub fn return_to(&mut self, mark: &Mark) {
        self.place = mark.place;
        self.habits.clone_from(&mark.habits);
        self.evidence = Evidence::default();
        self.advantage = 1.0;
        self.load_first();
    }

    /// Whether a part of the data was wiped out or overwritten with a pattern. Zeros at the end can be padding.
    pub fn has_gap(&self) -> bool {
        self.data.iter().skip(self.end).any(|&byte| byte != 0)
    }

    /// Whether everything that was read can be right.
    pub const fn is_within_data(&self) -> bool {
        self.place.byte - 1 <= self.end
    }

    /// Whether the data was read to its end and is right. Behind the last decision are zeros, which noise leaves only by chance.
    pub fn is_whole(&self) -> bool {
        self.zeros_at_end()
            .is_some_and(|zeros| zeros as f32 * std::f32::consts::LN_2 + self.evidence.sum >= ACCEPTED_AT_END)
    }

    /// The zero bits behind the last decision, `None` when something else is there.
    pub fn zeros_at_end(&self) -> Option<usize> {
        let rest = self.data.get(self.place.byte..).unwrap_or_default();
        let loaded = (self.place.byte - LOADED_BYTES) * BYTE_BITS + self.place.shifted as usize;
        let zeros = (self.data.len() * BYTE_BITS).checked_sub(loaded)?;
        (self.place.value == 0 && rest.iter().all(|&byte| byte == 0)).then_some(zeros)
    }

    /// The evidence since the last call, for data that is read by means of this.
    pub fn take_evidence(&mut self) -> f32 {
        self.count_advantage();
        std::mem::replace(&mut self.evidence.sum, 0.0)
    }

    /// Takes evidence of data into account that was read by means of this.
    pub fn add_evidence(&mut self, evidence: f32) {
        if self.place.byte > self.evidence.from {
            self.evidence.sum += evidence;
            self.judge();
        }
    }

    /// From now on evidence is counted that [`Self::add_evidence`] of `other` gets. Its trial also ends within that.
    pub fn try_for(&mut self, other: &Self) {
        let allowed = other.evidence.sum - other.least_sum();
        self.evidence = Evidence {
            trial: other
                .evidence
                .trial
                .filter(|_| other.place.byte > other.evidence.from)
                .map(|_| Limits {
                    least: 0.0,
                    rejected: allowed,
                }),
            ..Evidence::default()
        };
    }

    /// Keeps no count of what is read up to the next [`Self::return_to`], for data that is only read on the way.
    pub const fn silence(&mut self) {
        self.evidence.from = usize::MAX;
    }

    /// With less evidence a trial ends.
    fn least_sum(&self) -> f32 {
        let evidence = &self.evidence;
        let Some(Limits { least, rejected }) = evidence.trial else {
            return f32::NEG_INFINITY;
        };
        let expected = least * self.place.byte.saturating_sub(evidence.from) as f32;
        let rejected = if evidence.best < ACCEPTED {
            rejected
        } else {
            REJECTED_AGAIN
        };
        evidence.best.max(expected) - rejected
    }

    fn count_advantage(&mut self) {
        self.evidence.sum += std::mem::replace(&mut self.advantage, 1.0).ln();
    }

    fn judge(&mut self) {
        // zeros behind the end are easy to foretell
        if !self.is_within_data() {
            self.evidence.is_against = self.evidence.trial.is_some();
            return;
        }
        let evidence = &mut self.evidence;
        if let Some(sums) = &mut self.sums {
            sums.resize(self.place.byte, evidence.sum);
        }
        evidence.best = evidence.best.max(evidence.sum);
        self.evidence.is_against = self.evidence.sum < self.least_sum();
    }

    /// Not so when the marker was changed.
    pub const fn fits_range(&self) -> bool {
        self.place.value >> u8::BITS < self.place.range
    }

    /// From which byte on a change of the data has an effect.
    pub const fn next_byte(&self) -> usize {
        if self.is_at_start() { 0 } else { self.place.byte }
    }

    /// Nothing was subtracted from the first bytes yet, as a marker in front of the rest is zero.
    const fn is_at_start(&self) -> bool {
        self.place.byte == LOADED_BYTES && self.place.shifted == 0
    }

    fn load_first(&mut self) {
        if self.is_at_start() {
            self.place.value = first_value(&self.data);
        }
    }

    pub fn flip(&mut self, byte: usize, mask: u8) {
        if let Some(byte) = self.data.get_mut(byte) {
            *byte ^= mask;
        }
        self.load_first();
    }
}

impl Decisions for Tally {
    fn bool(&mut self, probability: u8) -> bool {
        // most of what follows is skipped then
        if self.evidence.is_against {
            return false;
        }
        let place = &mut self.place;
        self.decisions += 1;
        let split = 1 + (((place.range - 1) * u32::from(probability)) >> u8::BITS);
        let threshold = split << u8::BITS;
        let bit = place.value >= threshold;
        // even chances tell nothing about a picture
        if probability != EVEN && self.evidence.from != usize::MAX {
            if place.byte > self.evidence.from {
                self.advantage *= self.habits.advantage(bit, probability, split, place.range);
            } else {
                self.habits.learn(bit, probability);
            }
        }
        if bit {
            place.value -= threshold;
            place.range -= split;
        } else {
            place.range = split;
        }
        let shift = place.range.leading_zeros() - LEAST_RANGE.leading_zeros();
        place.range <<= shift;
        place.shifted += shift;
        if place.shifted < u8::BITS {
            place.value <<= shift;
            return bit;
        }
        place.shifted -= u8::BITS;
        place.value <<= shift - place.shifted;
        place.value |= u32::from(self.data.get(place.byte).copied().unwrap_or(0));
        place.value <<= place.shifted;
        place.byte += 1;
        self.count_advantage();
        self.judge();
        bit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_gaps() {
        let noise: Vec<u8> = (0..4000_u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let has_gap = |data: &[u8]| Tally::new(data, 1.0).has_gap();
        assert!(!has_gap(&noise));
        assert!(!has_gap(&[&noise[..], &[0; 1000]].concat()));
        for pattern in [&[0x55][..], &[0xDE, 0xAD, 0xBE, 0xEF], &[0]] {
            let mut data = noise.clone();
            for (byte, filler) in data[1000..1400].iter_mut().zip(pattern.iter().cycle()) {
                *byte = *filler;
            }
            assert!(has_gap(&data), "{pattern:?}");
        }
    }
}
