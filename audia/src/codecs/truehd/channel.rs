//! One channel: how its values are coded, and the filters that predict it from its own past.

use super::substream::{Changes, INNER_BITS, LIMIT};
use crate::bits::BitReader;

const LONGEST_FILTER: usize = 8;
const LONGEST_FEEDBACK: usize = 4;

type Damage = &'static str;

/// How a channel is predicted from its own past.
#[derive(Debug, Clone, Copy)]
struct Prediction<const N: usize> {
    order: usize,
    shift: u32,
    factors: [i32; N],
    /// The last values, the newest one first.
    past: [i32; N],
}

impl<const N: usize> Default for Prediction<N> {
    fn default() -> Self {
        Self {
            order: 0,
            shift: 0,
            factors: [0; N],
            past: [0; N],
        }
    }
}

impl<const N: usize> Prediction<N> {
    fn read(&mut self, reader: &mut BitReader<'_>, may_have_past: bool) -> Result<(), Damage> {
        const WIDEST: u32 = 16;
        const LEAST_SHIFT: u32 = 8;
        self.order = reader.bits(4) as usize;
        self.factors = [0; N];
        if self.order > N {
            return Err("a filter is longer than possible");
        }
        if self.order == 0 {
            return Ok(());
        }
        self.shift = reader.bits(4) as u32;
        let bits = reader.bits(5) as u32;
        let raised = reader.bits(3) as u32;
        if self.shift < LEAST_SHIFT || bits == 0 || bits + raised > WIDEST {
            return Err("the factors of a filter are wider than possible");
        }
        for factor in &mut self.factors[..self.order] {
            *factor = (reader.signed_bits(bits) << raised) as i32;
        }
        if reader.bit() {
            if !may_have_past {
                return Err("a filter has values that only the other kind may have");
            }
            let bits = reader.bits(4) as u32;
            let raised = reader.bits(4) as u32;
            self.past = [0; N];
            for value in &mut self.past[..self.order] {
                let told = reader.signed_bits(bits) << raised;
                if !(-LIMIT..LIMIT).contains(&told) {
                    return Err("the past of a filter is louder than possible");
                }
                *value = told as i32;
            }
        }
        Ok(())
    }

    fn predict(&self) -> i64 {
        let products = self.factors.iter().zip(&self.past);
        products
            .map(|(&factor, &value)| i64::from(factor) * i64::from(value))
            .sum()
    }

    fn remember(&mut self, value: i32) {
        self.past.copy_within(..N - 1, 1);
        self.past[0] = value;
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Channel {
    filter: Prediction<LONGEST_FILTER>,
    feedback: Prediction<LONGEST_FEEDBACK>,
    offset: i32,
    /// Of the code for the highest bits, 0 for none.
    code: u32,
    /// Bits of a value behind its code, with those that the step leaves out.
    low_bits: u32,
}

impl Default for Channel {
    /// What holds behind a new start whose first block tells nothing about the channel, as an encoder leaves it when the sound needs all bits.
    fn default() -> Self {
        Self {
            filter: Prediction::default(),
            feedback: Prediction::default(),
            offset: 0,
            code: 0,
            low_bits: INNER_BITS,
        }
    }
}

impl Channel {
    pub(super) fn read(&mut self, changes: Changes, reader: &mut BitReader<'_>) -> Result<(), Damage> {
        if changes.has(Changes::FILTER, reader) {
            self.filter.read(reader, false)?;
        }
        if changes.has(Changes::FEEDBACK, reader) {
            self.feedback.read(reader, true)?;
        }
        if self.filter.order + self.feedback.order > LONGEST_FILTER {
            return Err("the filters of a channel are longer than possible");
        }
        if changes.has(Changes::OFFSET, reader) {
            self.offset = reader.signed_bits(15) as i32;
        }
        self.code = reader.bits(2) as u32;
        self.low_bits = reader.bits(5) as u32;
        Ok(())
    }

    /// How values are read when the lowest `step` bits are left out.
    pub(super) fn values(&self, step: u32) -> Result<Values, Damage> {
        let low_bits = self.low_bits.checked_sub(step);
        let low_bits = low_bits.ok_or("the steps of a channel are larger than its values")?;
        let middle = match self.code {
            0 => 1_i64 << low_bits >> 1,
            code => 1_i64 << (low_bits + 2) >> code,
        };
        Ok(Values {
            small_bits: if self.code == 0 { 0 } else { 3 - self.code },
            has_code: self.code != 0,
            low_bits,
            base: self.offset.wrapping_sub(middle as i32),
            step,
        })
    }

    /// Turns what is left of the sound into the sound itself.
    pub(super) fn undo_prediction(&mut self, samples: &mut [i32], step: u32) -> Result<(), Damage> {
        let (filter, feedback) = (&mut self.filter, &mut self.feedback);
        let shift = if filter.order == 0 {
            feedback.shift
        } else {
            filter.shift
        };
        for sample in samples {
            let predicted = (filter.predict() + feedback.predict()) >> shift;
            let sound = i64::from(*sample) + (predicted >> step << step);
            let error = sound - predicted;
            // More than 24 bits are not allowed, but the encoder of ffmpeg makes them of loud noise.
            let (Ok(sound), Ok(error)) = (i32::try_from(sound), i32::try_from(error)) else {
                return Err("the sound is louder than possible");
            };
            *sample = sound;
            filter.remember(sound);
            feedback.remember(error);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Values {
    has_code: bool,
    /// Bits behind the shortest prefix of the code.
    small_bits: u32,
    low_bits: u32,
    base: i32,
    step: u32,
}

impl Values {
    /// Codes begin with 1 and `small_bits` more for the values from 0 on; or with 0, a bit for the direction and up to six zeros, which count the steps beyond these.
    #[inline(always)]
    pub(super) fn read(self, reader: &mut BitReader<'_>) -> Result<i32, Damage> {
        const MOST_ZEROS: u32 = 6;
        reader.refill();
        let mut high = 0;
        if self.has_code {
            // The first bit, the direction and the zeros with the one behind them.
            let next = reader.peek(3 + MOST_ZEROS) as u32;
            if next >> (2 + MOST_ZEROS) == 1 {
                high = (next >> (2 + MOST_ZEROS - self.small_bits) & ((1 << self.small_bits) - 1)).cast_signed();
                reader.skip(1 + self.small_bits);
            } else {
                let rest = next & ((1 << (MOST_ZEROS + 1)) - 1);
                if rest == 0 {
                    return Err("a code of the sound does not exist");
                }
                let zeros = MOST_ZEROS - rest.ilog2();
                reader.skip(3 + zeros);
                let is_above = next >> (1 + MOST_ZEROS) & 1 == 1;
                high = if is_above {
                    ((1 << self.small_bits) + zeros).cast_signed()
                } else {
                    -1 - zeros.cast_signed()
                };
            }
        }
        let low = if self.low_bits == 0 {
            0
        } else {
            let low = reader.peek(self.low_bits) as i32;
            reader.skip(self.low_bits);
            low
        };
        // The encoder of ffmpeg tells more bits than the sound has when it is loud. What does not fit is found when the filters are undone.
        Ok(low.wrapping_add(high << self.low_bits).wrapping_add(self.base) << self.step)
    }
}
