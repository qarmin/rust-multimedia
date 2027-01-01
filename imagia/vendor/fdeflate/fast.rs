//! The loop that decodes nearly everything: an own one, in place of the fast loop of fdeflate. It keeps its state in
//! registers and runs only where neither the input nor the output can end inside of a step. It stops in
//! front of the end of the block, which the careful loop takes.

use super::decompress::{
    CompressedBlock, DecompressionError, Decompressor, EXCEPTIONAL_ENTRY, LITERAL_ENTRY, SECONDARY_TABLE_ENTRY,
};
use super::tables::{
    DIST_SYM_TO_DIST_BASE, DIST_SYM_TO_DIST_EXTRA, LEN_SYM_TO_LEN_BASE, LEN_SYM_TO_LEN_EXTRA,
};

const END_OF_BLOCK: usize = 256;
const LITLEN_MASK: u64 = 0xFFF;
const LITLEN_BITS: u32 = 12;
const DIST_MASK: u64 = 0x1FF;
const DIST_BITS: u32 = 9;
/// Two refills of eight bytes, the first of which moves on by at most seven.
const INPUT_SLACK: usize = 16;
const LONGEST_COPY: usize = 258;
const VECTOR: usize = 16;
/// Three entries of two literals and a copy that writes whole pairs of vectors.
const OUTPUT_SLACK: usize = 3 * 2 + LONGEST_COPY + 2 * VECTOR;
/// Bits that a distance and the lookup after it need at most.
const BITS_FOR_DISTANCE: u32 = 15 + 13 + LITLEN_BITS;

/// `REPEAT[d]` times the `d` bytes of a pattern fills a vector with it.
const REPEAT: [u128; VECTOR] = {
    let mut table = [0; VECTOR];
    let mut distance = 1;
    while distance < VECTOR {
        let mut at = 0;
        while at < VECTOR {
            table[distance] |= 1 << (8 * at);
            at += distance;
        }
        distance += 1;
    }
    table
};

/// The largest multiple of a distance that fits in a vector.
const STRIDE: [u8; VECTOR] = {
    let mut table = [0; VECTOR];
    let mut distance = 1;
    while distance < VECTOR {
        table[distance] = (VECTOR - VECTOR % distance) as u8;
        distance += 1;
    }
    table
};

/// Writes up to 31 bytes more than `len`.
///
/// # Safety
/// `distance` bytes in front of `to` are initialized, `len + 2 * VECTOR` bytes from `to` on are writable and all of them in
/// one allocation. `distance` is not 0.
#[inline(always)]
unsafe fn copy(to: *mut u8, distance: usize, len: usize) {
    // SAFETY: as promised by the caller. With a distance of a vector or more every load is behind the previous store.
    unsafe {
        let from = to.sub(distance).cast_const();
        let read = |at: usize| from.add(at).cast::<[u8; VECTOR]>().read_unaligned();
        let mut at = 0;
        if distance >= VECTOR {
            loop {
                to.add(at).cast::<[u8; VECTOR]>().write_unaligned(read(at));
                let second = at + VECTOR;
                to.add(second).cast::<[u8; VECTOR]>().write_unaligned(read(second));
                at += 2 * VECTOR;
                if at >= len {
                    break;
                }
            }
        } else {
            // the whole vector is initialized memory, the bytes from `to` on are masked away
            let pattern = u128::from_le_bytes(read(0)) & ((1 << (8 * distance)) - 1);
            let pattern = pattern.wrapping_mul(REPEAT[distance]).to_le_bytes();
            let stride = usize::from(STRIDE[distance]);
            loop {
                to.add(at).cast::<[u8; VECTOR]>().write_unaligned(pattern);
                at += stride;
                if at >= len {
                    break;
                }
            }
        }
    }
}

/// Input, output and bits of the loop.
struct Cursor {
    buffer: u64,
    /// Only the low six bits count.
    nbits: u32,
    consumed: usize,
    written: usize,
}

impl Decompressor {
    /// Decodes literals and copies of the current block; returns the new end of the output.
    pub(super) fn read_fast(&mut self, input: &mut &[u8], output: &mut [u8], index: usize) -> Result<usize, DecompressionError> {
        let mut cursor = Cursor {
            buffer: self.buffer,
            nbits: u32::from(self.nbits),
            consumed: 0,
            written: index,
        };
        #[cfg(target_arch = "x86_64")]
        if crate::cpu::cpu_has!("bmi1") && crate::cpu::cpu_has!("bmi2") {
            // SAFETY: both were just detected.
            unsafe { run_bmi2(&self.compression, input, output, &mut cursor)? };
        } else {
            run(&self.compression, input, output, &mut cursor)?;
        }
        #[cfg(not(target_arch = "x86_64"))]
        run(&self.compression, input, output, &mut cursor)?;
        self.buffer = cursor.buffer;
        self.nbits = (cursor.nbits & 63) as u8;
        *input = &input[cursor.consumed..];
        Ok(cursor.written)
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
fn run_bmi2(block: &CompressedBlock, input: &[u8], output: &mut [u8], cursor: &mut Cursor) -> Result<(), DecompressionError> {
    run(block, input, output, cursor)
}

#[inline(always)]
fn run(block: &CompressedBlock, input: &[u8], output: &mut [u8], cursor: &mut Cursor) -> Result<(), DecompressionError> {
    let (Some(input_end), Some(output_end)) =
        (input.len().checked_sub(INPUT_SLACK), output.len().checked_sub(OUTPUT_SLACK))
    else {
        return Ok(());
    };
    let litlen_table = &*block.litlen_table;
    let dist_table = &*block.dist_table;
    let start = output.as_mut_ptr();
    let Cursor { mut buffer, mut nbits, mut consumed, mut written } = *cursor;

    // SAFETY of `refill`: at most two per step, and a step begins only with `INPUT_SLACK` bytes of input left.
    macro_rules! refill {
        () => {
            buffer |= unsafe { input.as_ptr().add(consumed).cast::<u64>().read_unaligned() }
                .to_le()
                .wrapping_shl(nbits);
            consumed += ((63 - (nbits & 63)) >> 3) as usize;
            nbits |= 56;
        };
    }
    macro_rules! consume {
        ($bits:expr) => {
            buffer = buffer.wrapping_shr($bits);
            nbits = nbits.wrapping_sub($bits);
        };
    }
    macro_rules! litlen {
        () => {
            litlen_table[(buffer & LITLEN_MASK) as usize]
        };
    }
    // SAFETY of `literal`: at most three per step, and a step begins only with `OUTPUT_SLACK` bytes of output left.
    macro_rules! literal {
        ($entry:ident) => {
            unsafe { start.add(written).cast::<u16>().write_unaligned((($entry >> 16) as u16).to_le()) };
            written += ($entry >> 8 & 0xF) as usize;
            consume!($entry);
            $entry = litlen!();
        };
    }

    if consumed > input_end || written > output_end {
        return Ok(());
    }
    refill!();
    let mut entry = litlen!();
    while consumed <= input_end && written <= output_end {
        // the entry stays the same: it was found with bits that were there already
        refill!();
        // `nbits` leaves out some of the 64 bits that are there now
        let enough = (nbits & 63) - (64 - BITS_FOR_DISTANCE);
        if entry & LITERAL_ENTRY != 0 {
            literal!(entry);
            if entry & LITERAL_ENTRY != 0 {
                literal!(entry);
                if entry & LITERAL_ENTRY != 0 {
                    literal!(entry);
                    continue;
                }
            }
        }

        let (mut length, extra);
        if entry & EXCEPTIONAL_ENTRY == 0 {
            consume!(entry & 0xFF);
            length = (entry >> 16) as usize;
            extra = entry >> 8 & 0xFF;
        } else {
            if entry & SECONDARY_TABLE_ENTRY == 0 {
                break;
            }
            let place = (entry >> 16) + ((buffer >> LITLEN_BITS) as u32 & entry & 0xFF);
            let Some(&second) = block.secondary_table.get(place as usize) else { break };
            let symbol = usize::from(second >> 4);
            if symbol == END_OF_BLOCK {
                break;
            }
            consume!(u32::from(second & 0xF));
            if symbol < 256 {
                // SAFETY: as in `literal`.
                unsafe { start.add(written).write(symbol as u8) };
                written += 1;
                entry = litlen!();
                continue;
            }
            let number = symbol - (END_OF_BLOCK + 1);
            let Some(&base) = LEN_SYM_TO_LEN_BASE.get(number) else {
                return Err(DecompressionError::InvalidLiteralLengthCode);
            };
            length = base;
            extra = u32::from(LEN_SYM_TO_LEN_EXTRA[number]);
        }
        length += (buffer & (1_u64.wrapping_shl(extra) - 1)) as usize;
        consume!(extra);
        if nbits & 63 < enough {
            refill!();
        }

        let dist_entry = dist_table[(buffer & DIST_MASK) as usize];
        let (mut distance, extra);
        if dist_entry & LITERAL_ENTRY != 0 {
            consume!(dist_entry & 0xFF);
            distance = (dist_entry >> 16) as usize;
            extra = dist_entry >> 8 & 0xF;
        } else {
            if dist_entry >> 8 == 0 {
                return Err(DecompressionError::InvalidDistanceCode);
            }
            let place = (dist_entry >> 16) + ((buffer >> DIST_BITS) as u32 & dist_entry & 0xFF);
            let Some(&second) = block.dist_secondary_table.get(place as usize) else {
                return Err(DecompressionError::InvalidDistanceCode);
            };
            let symbol = usize::from(second >> 4);
            let Some(&base) = DIST_SYM_TO_DIST_BASE.get(symbol) else {
                return Err(DecompressionError::InvalidDistanceCode);
            };
            consume!(u32::from(second & 0xF));
            distance = usize::from(base);
            extra = u32::from(DIST_SYM_TO_DIST_EXTRA[symbol]);
        }
        distance += (buffer & (1_u64.wrapping_shl(extra) - 1)) as usize;
        consume!(extra);
        if distance > written {
            return Err(DecompressionError::DistanceTooFarBack);
        }
        // in front of the copy, so that both run at the same time
        entry = litlen!();
        // SAFETY: `distance` is at most `written` and no table has one of 0; the step began with `OUTPUT_SLACK` bytes left.
        unsafe { copy(start.add(written), distance, length) };
        written += length;
    }
    *cursor = Cursor { buffer, nbits, consumed, written };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;

    /// A few hundred bytes more than the slack, in Miri less rounds.
    const SIZE: usize = if cfg!(miri) { 1500 } else { 40_000 };

    fn random(state: &mut u32) -> u32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *state >> 16
    }

    /// Runs of literals out of `alphabet` and copies with distances up to `furthest`.
    fn sample(alphabet: u32, furthest: u32, state: &mut u32) -> Vec<u8> {
        let mut data = vec![7_u8; 1];
        while data.len() < SIZE {
            for _ in 0..random(state) % 9 {
                // small values are more frequent, for codes of different lengths
                let value = random(state) % alphabet * (random(state) % alphabet) / alphabet;
                data.push(value as u8);
            }
            let distance = (1 + random(state) % furthest).min(data.len() as u32) as usize;
            let len = match random(state) % 8 {
                0 => 3 + random(state) % 300,
                _ => 3 + random(state) % 14,
            };
            for _ in 0..len {
                data.push(data[data.len() - distance]);
            }
        }
        data
    }

    /// The output, or what came out in front of an error.
    fn read_all(data: &[u8], size: usize) -> Result<Vec<u8>, DecompressionError> {
        let mut decoder = Decompressor::new();
        let mut out = vec![0; size];
        let (mut consumed, mut written) = (0, 0);
        while !decoder.is_done() {
            let (used, made) = decoder.read(&data[consumed..], &mut out, written, true)?;
            if used == 0 && made == 0 {
                break;
            }
            consumed += used;
            written += made;
        }
        out.truncate(written);
        Ok(out)
    }

    #[test]
    fn copies_at_every_distance_and_literals_of_every_length() {
        let mut state = 1;
        for furthest in [1, 2, 3, 4, 7, 15, 16, 17, 33, 300, 30_000] {
            for (alphabet, level) in [(2, 1), (20, 6), (256, 6), (256, 9)] {
                let data = sample(alphabet, furthest, &mut state);
                let packed = miniz_oxide::deflate::compress_to_vec_zlib(&data, level);
                for size in [data.len(), data.len() + 1, data.len() + 1000] {
                    assert!(read_all(&packed, size).unwrap() == data, "{furthest} {alphabet} {size}");
                }
            }
        }
    }

    #[test]
    fn damaged_streams_end_like_those_of_another_decoder() {
        let mut state = 99;
        let data = sample(256, 2000, &mut state);
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
        for _ in 0..if cfg!(miri) { 20 } else { 2000 } {
            let mut damaged = packed.clone();
            let at = random(&mut state) as usize % packed.len();
            damaged[at] ^= 1 << (random(&mut state) % 8);
            let limit = data.len() * 2;
            let ours = read_all(&damaged, limit);
            let other = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&damaged, limit);
            if let (Ok(ours), Ok(other)) = (&ours, &other) {
                assert!(ours == other, "byte {at}");
            }
            assert!(other.is_err() || ours.is_ok(), "byte {at}: {ours:?}");
        }
    }
}
