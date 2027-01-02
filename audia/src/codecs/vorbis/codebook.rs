//! Huffman codes and the vectors that belong to them.
#![expect(
    clippy::indexing_slicing,
    reason = "indexes come from tables that the setup has checked"
)]

use alloc::{vec, vec::Vec};

use super::{Fault, MAX_TABLE_VALUES};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::low_bits::LowBitReader;

const SYNC: u32 = 0x56_4342;
const MAX_CODE_BITS: usize = 32;
/// Codes up to this length are found with one look into a table.
const FAST_BITS: u32 = 10;
/// Vectors whose short codes fit into one word.
pub(super) const AT_ONCE: usize = 4;
const _: () = assert!(AT_ONCE as u32 * FAST_BITS <= LowBitReader::FAR_BITS);
/// No codebook that an encoder would write has more.
const MAX_ENTRIES: u32 = 1 << 17;

#[derive(Debug, Clone, Copy)]
struct Code {
    entry: u32,
    bits: u8,
}

/// The entry of a code above its length. Setups have many books, whose tables then need half of the cache. 0 means that the code is longer or does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PackedCode(u32);

impl PackedCode {
    const MISSING: Self = Self(0);
    const LENGTH_BITS: u32 = 8;

    const fn new(code: Code) -> Self {
        Self(code.entry << Self::LENGTH_BITS | code.bits as u32)
    }

    #[inline(always)]
    const fn bits(self) -> u32 {
        self.0 & ((1 << Self::LENGTH_BITS) - 1)
    }

    #[inline(always)]
    const fn entry(self) -> u32 {
        self.0 >> Self::LENGTH_BITS
    }
}

const _: () = assert!(MAX_ENTRIES <= 1 << (u32::BITS - PackedCode::LENGTH_BITS));

#[derive(Debug)]
pub(super) struct Codebook {
    pub(super) dimensions: usize,
    /// For the next `FAST_BITS` bits.
    fast: Vec<PackedCode>,
    /// All codes in ascending order, their first bit on top.
    codes: Vec<u32>,
    /// The entries of `codes`.
    entries: Vec<Code>,
    /// `dimensions` values for each entry, empty when the book has no vectors.
    vectors: Vec<f32>,
}

impl Codebook {
    pub(super) fn parse(reader: &mut LowBitReader<'_>) -> Result<Self, Fault> {
        if reader.bits(24) != SYNC {
            return Err("a codebook does not start with its marker");
        }
        let dimensions = reader.bits(16) as usize;
        let count = reader.bits(24);
        if count > MAX_ENTRIES || count as usize * dimensions > MAX_TABLE_VALUES {
            return Err("a codebook is too large");
        }
        let lengths = read_lengths(reader, count as usize)?;
        let codes = assign_codes(&lengths)?;
        let vectors = read_vectors(reader, count as usize, dimensions)?;
        if reader.is_overrun() {
            return Err("the codebooks are cut off");
        }
        Ok(Self::new(dimensions, codes, vectors))
    }

    fn new(dimensions: usize, mut codes: Vec<(u32, Code)>, vectors: Vec<f32>) -> Self {
        let mut fast = vec![PackedCode::MISSING; 1 << FAST_BITS];
        // A book with a single entry has a code of one bit whose value does not matter.
        if let [(_, code)] = codes[..] {
            fast.fill(PackedCode::new(code));
        }
        for &(word, code) in codes.iter().filter(|(_, code)| u32::from(code.bits) <= FAST_BITS) {
            let first = word.reverse_bits() as usize;
            fast.iter_mut()
                .skip(first)
                .step_by(1 << code.bits)
                .for_each(|slot| *slot = PackedCode::new(code));
        }
        codes.sort_unstable_by_key(|&(word, _)| word);
        Self {
            dimensions,
            fast,
            codes: codes.iter().map(|&(word, _)| word).collect(),
            entries: codes.into_iter().map(|(_, code)| code).collect(),
            vectors,
        }
    }

    pub(super) const fn has_vectors(&self) -> bool {
        !self.vectors.is_empty()
    }

    /// The next entry. The caller has to watch for the end of the packet.
    #[inline(always)]
    pub(super) fn read(&self, reader: &mut LowBitReader<'_>) -> Result<u32, Fault> {
        let next = reader.peek();
        let mut code = self.fast[(next & ((1 << FAST_BITS) - 1)) as usize];
        if code == PackedCode::MISSING {
            code = PackedCode::new(self.find_long(next).ok_or("a code does not exist in its codebook")?);
        }
        reader.skip(code.bits());
        Ok(code.entry())
    }

    #[inline(never)]
    fn find_long(&self, next: u32) -> Option<Code> {
        let next = next.reverse_bits();
        let index = self.codes.partition_point(|&word| word <= next).checked_sub(1)?;
        let code = self.entries[index];
        let is_same = u64::from(next ^ self.codes[index]) >> (MAX_CODE_BITS - usize::from(code.bits)) == 0;
        is_same.then_some(code)
    }

    /// The next vector; `has_vectors` has to be true.
    #[inline(always)]
    pub(super) fn read_vector(&self, reader: &mut LowBitReader<'_>) -> Result<&[f32], Fault> {
        let entry = self.read(reader)? as usize;
        Ok(&self.vectors[entry * self.dimensions..][..self.dimensions])
    }

    /// Gives [`AT_ONCE`] vectors with a known number of dimensions to `add`, or fewer when the packet ends, which returns false.
    #[inline(always)]
    pub(super) fn read_vectors<const N: usize>(
        &self,
        reader: &mut LowBitReader<'_>,
        mut add: impl FnMut(usize, &[f32; N]),
    ) -> Result<bool, Fault> {
        let vectors = self.vectors.as_chunks::<N>().0;
        // Going on inside of one word is faster than to load one for every code.
        let mut next = reader.peek_far();
        for index in 0..AT_ONCE {
            let code = self.fast[(next & ((1 << FAST_BITS) - 1)) as usize];
            let entry = if code == PackedCode::MISSING {
                let entry = self.read(reader)?;
                next = reader.peek_far();
                entry
            } else {
                reader.skip(code.bits());
                next >>= code.bits();
                code.entry()
            };
            if reader.is_overrun() {
                return Ok(false);
            }
            add(index, &vectors[entry as usize]);
        }
        Ok(true)
    }
}

/// Lengths of the codes of all entries, 0 for unused ones.
fn read_lengths(reader: &mut LowBitReader<'_>, count: usize) -> Result<Vec<u8>, Fault> {
    let mut lengths = Vec::new();
    if reader.bit() {
        let mut length = reader.bits(5) as u8 + 1;
        while lengths.len() < count {
            let left = count - lengths.len();
            let same = reader.bits(bits_for(left as u32)) as usize;
            if same > left || usize::from(length) > MAX_CODE_BITS {
                return Err("a codebook has more codes than entries");
            }
            lengths.resize(lengths.len() + same, length);
            length += 1;
        }
        return Ok(lengths);
    }
    if reader.left() < count {
        return Err("the codebooks are cut off");
    }
    let is_sparse = reader.bit();
    lengths.extend((0..count).map(|_| {
        let is_used = !is_sparse || reader.bit();
        if is_used { reader.bits(5) as u8 + 1 } else { 0 }
    }));
    Ok(lengths)
}

/// Every entry gets the lowest code of its length that is still free.
fn assign_codes(lengths: &[u8]) -> Result<Vec<(u32, Code)>, Fault> {
    // The free part of the tree at each depth: at most one node, given by its code.
    let mut free: [Option<u32>; MAX_CODE_BITS + 1] = [None; MAX_CODE_BITS + 1];
    free[0] = Some(0);
    let mut codes = Vec::new();
    for (entry, &bits) in lengths.iter().enumerate().filter(|&(_, &bits)| bits > 0) {
        let length = usize::from(bits);
        let depth = (0..=length).rev().find(|&depth| free[depth].is_some());
        let depth = depth.ok_or("a codebook has more codes than fit")?;
        let word = free[depth].take().unwrap_or_default();
        for depth in depth + 1..=length {
            free[depth] = Some(word | 1 << (MAX_CODE_BITS - depth));
        }
        let entry = entry as u32;
        codes.push((word, Code { entry, bits }));
    }
    Ok(codes)
}

fn read_vectors(reader: &mut LowBitReader<'_>, entries: usize, dimensions: usize) -> Result<Vec<f32>, Fault> {
    let kind = reader.bits(4);
    let values = match kind {
        0 => return Ok(Vec::new()),
        1 => values_of_grid(entries, dimensions),
        2 => entries * dimensions,
        _ => return Err("a codebook has vectors of an unknown kind"),
    };
    let lowest = float(reader.bits(32));
    let step = float(reader.bits(32));
    let bits = reader.bits(4) + 1;
    let is_sum = reader.bit();
    if reader.left() < values * bits as usize {
        return Err("the codebooks are cut off");
    }
    let values: Vec<f32> = (0..values).map(|_| reader.bits(bits) as f32 * step + lowest).collect();
    let mut vectors = Vec::with_capacity(entries * dimensions);
    for entry in 0..entries {
        let mut last = 0.0;
        let mut position = entry;
        for dimension in 0..dimensions {
            let value = if kind == 1 {
                let value = values[position % values.len()];
                position /= values.len();
                value
            } else {
                values[entry * dimensions + dimension]
            };
            vectors.push(value + last);
            if is_sum {
                last += value;
            }
        }
    }
    Ok(vectors)
}

/// The largest number whose power of `dimensions` is not above `entries`.
fn values_of_grid(entries: usize, dimensions: usize) -> usize {
    let fits = |value: usize| {
        let mut power = 1_usize;
        (0..dimensions).all(|_| {
            power = power.saturating_mul(value);
            power <= entries
        })
    };
    if dimensions == 0 {
        return 0;
    }
    (1..=entries).take_while(|&value| fits(value)).last().unwrap_or(0)
}

/// The floating point format of the specification.
fn float(bits: u32) -> f32 {
    const EXPONENT_BIAS: i32 = 788;
    let mantissa = f64::from(bits & 0x1f_ffff);
    let exponent = (bits >> 21 & 0x3ff).cast_signed() - EXPONENT_BIAS;
    let value = mantissa * f64::from(exponent).exp2();
    (if bits >> 31 == 1 { -value } else { value }) as f32
}

/// Bits of a number, 0 for 0.
pub(super) const fn bits_for(value: u32) -> u32 {
    u32::BITS - value.leading_zeros()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_follow_the_example_of_the_specification() {
        let codes = assign_codes(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        let expected = ["00", "0100", "0101", "0110", "0111", "10", "110", "111"];
        for ((word, code), expected) in codes.iter().zip(expected) {
            assert!(format!("{word:032b}").starts_with(expected));
            assert_eq!(usize::from(code.bits), expected.len());
        }
        assign_codes(&[1, 1, 2]).unwrap_err();
    }

    #[test]
    fn short_and_long_codes_are_found() {
        let lengths: Vec<u8> = (1..=20).chain([20]).collect();
        let codes = assign_codes(&lengths).unwrap();
        let book = Codebook::new(1, codes.clone(), Vec::new());
        for (word, code) in codes {
            let data = word.reverse_bits().to_le_bytes();
            let mut reader = LowBitReader::new(&data);
            assert_eq!(book.read(&mut reader), Ok(code.entry));
            assert_eq!(reader.left(), 32 - usize::from(code.bits));
        }
    }

    #[test]
    fn numbers_of_the_setup() {
        assert_eq!((bits_for(0), bits_for(1), bits_for(7), bits_for(8)), (0, 1, 3, 4));
        assert_eq!(values_of_grid(81, 4), 3);
        assert_eq!(values_of_grid(80, 4), 2);
        assert_eq!(values_of_grid(5, 1), 5);
        // -3 * 2^2
        assert_eq!(float(1 << 31 | 790 << 21 | 3).to_bits(), (-12.0_f32).to_bits());
    }
}
