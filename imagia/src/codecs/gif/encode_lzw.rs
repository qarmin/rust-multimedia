//! LZW writer of GIF: greedy, with a clear code as soon as the table is full.

use super::lzw::{MAX_WIDTH, TABLE_LEN};
use crate::prelude::*;

const SLOT_BITS: u32 = 13;
const SLOTS: usize = 1 << SLOT_BITS;
/// 2^32 divided by the golden ratio.
const HASH_FACTOR: u32 = 0x9E37_79B1;
/// Not an entry, as no string extends the last code of the table.
const EMPTY: u32 = u32::MAX;
const CODE_MASK: u32 = (1 << MAX_WIDTH) - 1;

struct BitWriter {
    out: Vec<u8>,
    bits: u64,
    count: u32,
}

impl BitWriter {
    fn put(&mut self, code: u32, width: u32) {
        self.bits |= u64::from(code) << self.count;
        self.count += width;
        if self.count >= u32::BITS {
            self.out.extend_from_slice(&(self.bits as u32).to_le_bytes());
            self.bits >>= u32::BITS;
            self.count -= u32::BITS;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let bytes = self.count.div_ceil(u8::BITS) as usize;
        self.out.extend_from_slice(&self.bits.to_le_bytes()[..bytes]);
        self.out
    }
}

/// Codes by the code of a string and the byte after it: open addressing, an entry holds both above its code.
struct Strings(Vec<u32>);

impl Strings {
    /// The code of the string, or the slot for it.
    #[inline(always)]
    fn find(&self, string: u32) -> Result<u32, usize> {
        let mut slot = (string.wrapping_mul(HASH_FACTOR) >> (u32::BITS - SLOT_BITS)) as usize;
        loop {
            let entry = self.0[slot];
            if entry == EMPTY {
                return Err(slot);
            }
            if entry >> MAX_WIDTH == string {
                return Ok(entry & CODE_MASK);
            }
            slot = (slot + 1) % SLOTS;
        }
    }
}

pub(in crate::codecs) fn lzw_encode(indices: &[u8], min_code: u8) -> Vec<u8> {
    let clear = 1u32 << min_code;
    let end = clear + 1;
    let mut w = BitWriter {
        out: Vec::new(),
        bits: 0,
        count: 0,
    };
    let mut strings = Strings(vec![EMPTY; SLOTS]);
    let (mut width, mut next) = (u32::from(min_code) + 1, end + 1);
    w.put(clear, width);
    let mut prefix = u32::from(indices[0]);
    for &c in &indices[1..] {
        let string = prefix << u8::BITS | u32::from(c);
        let slot = match strings.find(string) {
            Ok(code) => {
                prefix = code;
                continue;
            }
            Err(slot) => slot,
        };
        w.put(prefix, width);
        if (next as usize) < TABLE_LEN {
            strings.0[slot] = string << MAX_WIDTH | next;
            width += u32::from(next == 1 << width);
            next += 1;
        } else {
            w.put(clear, width);
            strings.0.fill(EMPTY);
            (width, next) = (u32::from(min_code) + 1, end + 1);
        }
        prefix = u32::from(c);
    }
    w.put(prefix, width);
    w.put(end, width);
    w.finish()
}
