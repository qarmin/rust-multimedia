//! One channel of a frame: a prediction from earlier samples and its error.

use super::predictor;
use crate::{bits::BitReader, simd};

const MAX_PRECISION: u32 = 15;
const RAW_WIDTH_BITS: u32 = 5;
const MAX_LPC_ORDER: usize = 32;

/// Integers that hold samples: 32 bits, or 64 for the difference of two channels of 32 bits. Arithmetic wraps, which only happens in damaged frames.
pub(super) trait Word: Copy + Default {
    fn from_wide(value: i64) -> Self;
    fn to_wide(self) -> i64;
}

impl Word for i32 {
    #[inline(always)]
    fn from_wide(value: i64) -> Self {
        value as Self
    }

    #[inline(always)]
    fn to_wide(self) -> i64 {
        i64::from(self)
    }
}

impl Word for i64 {
    #[inline(always)]
    fn from_wide(value: i64) -> Self {
        value
    }

    #[inline(always)]
    fn to_wide(self) -> i64 {
        self
    }
}

enum Kind {
    Constant,
    Verbatim,
    Fixed(usize),
    Lpc(usize),
}

impl Kind {
    fn from_code(code: u64) -> Option<Self> {
        match code {
            0 => Some(Self::Constant),
            1 => Some(Self::Verbatim),
            8..=12 => Some(Self::Fixed(code as usize - 8)),
            32..64 => Some(Self::Lpc(code as usize - 31)),
            _ => None,
        }
    }
}

/// Fills `out` with samples of `bits` bits; the error names the broken rule. The caller checks for an overrun.
pub(super) fn decode<T: Word>(reader: &mut BitReader<'_>, bits: u32, out: &mut [T]) -> Result<(), &'static str> {
    if reader.bit() {
        return Err("a channel does not start with a zero");
    }
    let kind = Kind::from_code(reader.bits(6)).ok_or("a channel is coded in a reserved way")?;
    let wasted = if reader.bit() { reader.unary() + 1 } else { 0 };
    let bits = bits.checked_sub(wasted).filter(|&bits| bits > 0);
    let bits = bits.ok_or("a channel leaves out more bits than it has")?;
    match kind {
        Kind::Constant => out.fill(T::from_wide(reader.signed_bits(bits))),
        Kind::Verbatim => read_plain(reader, bits, out),
        Kind::Fixed(order) => {
            let (_, residual) = read_warm_up(reader, bits, order, out)?;
            read_residual(reader, order, residual)?;
            predictor::add_fixed(order, out);
        }
        Kind::Lpc(order) => {
            let (_, residual) = read_warm_up(reader, bits, order, out)?;
            let precision = reader.bits(4) as u32 + 1;
            if precision > MAX_PRECISION {
                return Err("a predictor has a reserved precision");
            }
            let shift = u32::try_from(reader.signed_bits(5)).map_err(|_| "a predictor has a negative shift")?;
            let mut coefficients = [0; MAX_LPC_ORDER];
            let coefficients = coefficients.get_mut(..order).unwrap_or_default();
            for coefficient in &mut *coefficients {
                *coefficient = reader.signed_bits(precision) as i32;
            }
            read_residual(reader, order, residual)?;
            predictor::add_lpc(coefficients, shift, out);
        }
    }
    if wasted > 0 {
        for sample in out {
            *sample = T::from_wide(sample.to_wide() << wasted);
        }
    }
    Ok(())
}

fn read_plain<T: Word>(reader: &mut BitReader<'_>, bits: u32, out: &mut [T]) {
    for sample in out {
        *sample = T::from_wide(reader.signed_bits(bits));
    }
}

/// Reads the samples that have no prediction and splits them off.
fn read_warm_up<'o, T: Word>(
    reader: &mut BitReader<'_>,
    bits: u32,
    order: usize,
    out: &'o mut [T],
) -> Result<(&'o mut [T], &'o mut [T]), &'static str> {
    let (warm_up, residual) = out
        .split_at_mut_checked(order)
        .ok_or("a predictor is longer than its frame")?;
    read_plain(reader, bits, warm_up);
    Ok((warm_up, residual))
}

/// Reads the errors of the prediction, coded with Rice codes in partitions of equal length.
fn read_residual<T: Word>(reader: &mut BitReader<'_>, order: usize, out: &mut [T]) -> Result<(), &'static str> {
    simd::dispatch!(
        [T: Word] read_partitions,
        (reader: &mut BitReader<'_>, order: usize, out: &mut [T]) -> Result<(), &'static str>
    )
}

#[inline(always)]
fn read_partitions<T: Word>(reader: &mut BitReader<'_>, order: usize, out: &mut [T]) -> Result<(), &'static str> {
    let parameter_bits = match reader.bits(2) {
        0 => 4,
        1 => 5,
        _ => return Err("the prediction errors are coded in a reserved way"),
    };
    let raw_marker = (1 << parameter_bits) - 1;
    let partition_order = reader.bits(4);
    let block = out.len() + order;
    let partition = block >> partition_order;
    if !block.is_multiple_of(1 << partition_order) || partition < order {
        return Err("a frame cannot be split into its partitions");
    }
    let (first, others) = out.split_at_mut(partition - order);
    // `chunks` does not take 0, which leaves only empty partitions.
    for part in core::iter::once(first).chain(others.chunks_mut(partition.max(1))) {
        let parameter = reader.bits(parameter_bits) as u32;
        if u64::from(parameter) == raw_marker {
            let width = reader.bits(RAW_WIDTH_BITS) as u32;
            read_plain(reader, width, part);
        } else {
            read_rice(reader, parameter, part);
        }
        if reader.is_overrun() {
            return Err("a frame ends inside of its samples");
        }
    }
    Ok(())
}

#[inline(always)]
fn read_rice<T: Word>(shared: &mut BitReader<'_>, parameter: u32, out: &mut [T]) {
    // A copy stays in registers.
    let mut reader = *shared;
    let (pairs, rest) = out.as_chunks_mut::<2>();
    for pair in pairs {
        *pair = reader.two_rice(parameter).map(unfolded);
    }
    for sample in rest {
        *sample = unfolded(reader.rice(parameter));
    }
    *shared = reader;
}

/// The sign is in the lowest bit.
#[inline(always)]
fn unfolded<T: Word>(folded: u64) -> T {
    T::from_wide((folded >> 1).cast_signed() ^ -(folded & 1).cast_signed())
}
