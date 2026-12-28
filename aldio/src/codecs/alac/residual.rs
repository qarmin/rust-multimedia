//! The adaptive code of what the prediction leaves.

use super::Fault;
use crate::{bits::BitReader, simd};

#[derive(Debug, Clone, Copy)]
pub(super) struct Rates {
    /// Weight of the newest value in the average.
    pub(super) history: u8,
    /// Average in front of the first value.
    pub(super) start: u8,
    /// Longest low part of a value.
    pub(super) limit: u8,
}

/// Fraction bits of the average.
pub(super) const FRACTION_BITS: u32 = 9;
/// Averages below it are followed by a run of zeros.
pub(super) const SMALL_AVERAGE: u32 = 128;
const LARGEST_AVERAGE: u32 = 0xffff;
const LONGEST_RUN: u32 = 0xffff;
const RUN_BITS: u32 = 16;

impl Rates {
    /// Fills `out`; `bits` are those of a value that is too large for the code.
    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    pub(super) fn read(
        self,
        reader: &mut BitReader<'_>,
        history_factor: u32,
        bits: u32,
        out: &mut [i32],
    ) -> Result<(), Fault> {
        let rates = self;
        simd::dispatch!(
            Rates::read_codes,
            (
                rates: Rates,
                reader: &mut BitReader<'_>,
                history_factor: u32,
                bits: u32,
                out: &mut [i32]
            ) -> Result<(), Fault>
        )
    }

    #[inline(always)]
    fn read_codes(
        self,
        shared: &mut BitReader<'_>,
        history_factor: u32,
        bits: u32,
        out: &mut [i32],
    ) -> Result<(), Fault> {
        // A copy stays in registers.
        let mut local = *shared;
        let done = self.read_all(&mut local, history_factor, bits, out);
        *shared = local;
        done
    }

    #[inline(always)]
    fn read_all(
        self,
        reader: &mut BitReader<'_>,
        history_factor: u32,
        bits: u32,
        out: &mut [i32],
    ) -> Result<(), Fault> {
        const CUT_OFF: Fault = "a packet is cut off";
        let history = u32::from(self.history) * history_factor / 4;
        let limit = u32::from(self.limit);
        let mut average = u32::from(self.start);
        let mut is_behind_run = false;
        let mut index = 0;
        while let Some(sample) = out.get_mut(index) {
            let low_bits = (u32::BITS - 1 - ((average >> FRACTION_BITS) + 3).leading_zeros()).min(limit);
            let coded = read_value(reader, low_bits, (1 << low_bits) - 1, bits);
            // A run of zeros never is followed by another zero.
            let value = coded.wrapping_add(u32::from(is_behind_run));
            let half = (value >> 1).wrapping_add(value & 1).cast_signed();
            *sample = if value & 1 == 1 { half.wrapping_neg() } else { half };
            index += 1;

            average = if coded > LARGEST_AVERAGE {
                LARGEST_AVERAGE
            } else {
                let faded = average.wrapping_sub(history.wrapping_mul(average) >> FRACTION_BITS);
                history.wrapping_mul(value).wrapping_add(faded)
            };
            is_behind_run = false;
            if average < SMALL_AVERAGE && index < out.len() {
                let low_bits = average.leading_zeros() - 24 + ((average + 16) >> 6);
                let mask = ((1 << low_bits) - 1) & ((1 << limit) - 1);
                let run = read_value(reader, low_bits, mask, RUN_BITS);
                let zeros = out.get_mut(index..index + run as usize);
                zeros.ok_or("a run of zeros is longer than its packet")?.fill(0);
                index += run as usize;
                is_behind_run = run < LONGEST_RUN;
                average = 0;
            }
            if reader.is_overrun() {
                return Err(CUT_OFF);
            }
        }
        Ok(())
    }
}

/// A high part in ones and a low one of one bit less when that is enough; after too many ones a plain number.
#[inline(always)]
fn read_value(reader: &mut BitReader<'_>, low_bits: u32, factor: u32, plain_bits: u32) -> u32 {
    const MOST_ONES: u32 = 9;
    reader.refill();
    let ones = (!(reader.peek(MOST_ONES) as u32) << (u32::BITS - MOST_ONES))
        .leading_zeros()
        .min(MOST_ONES);
    if ones == MOST_ONES {
        reader.skip(ones);
        return reader.bits(plain_bits) as u32;
    }
    reader.skip(ones + 1);
    let low = reader.peek(low_bits) as u32;
    let has_all_bits = low >= 2;
    reader.skip(low_bits - u32::from(!has_all_bits));
    ones * factor + if has_all_bits { low - 1 } else { 0 }
}
