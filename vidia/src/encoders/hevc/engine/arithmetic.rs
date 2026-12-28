//! The arithmetic coder of ITU-T H.265, clause 9.3.4.3 seen from the side of the encoder: an interval inside of [0, 1)
//! that gets narrower with every bin, and whose start is written out with enough bits to tell it from its neighbours.

use crate::encoders::hevc::engine::context_tables::{AFTER_LEAST_PROBABLE, AFTER_MOST_PROBABLE, LEAST_PROBABLE_RANGES};

/// Bits of the range, which stays in 256..=510.
const RANGE_BITS: u32 = 9;
const FIRST_RANGE: u32 = 510;
/// What a terminating bin leaves of the range when it is set.
const TERMINATING_RANGE: u32 = 2;
/// Bits that leave the window at once.
const CHUNK: u32 = 32;
/// Bits of the start that the decoder never asks for after the last bin.
const UNREAD: u32 = 7;
/// Bins without a context that fit into the window in one step.
const BYPASSED_AT_ONCE: u32 = 16;

/// State of a context: `pStateIdx` in the upper bits and `valMps` in the lowest one.
#[derive(Clone, Copy, Default)]
pub struct Context(u8);

impl Context {
    /// Clause 9.3.2.2.
    pub fn new(initial: u8, qp: i32) -> Self {
        let slope = i32::from(initial >> 4) * 5 - 45;
        let offset = (i32::from(initial & 15) << 3) - 16;
        let state = (((slope * qp.clamp(0, 51)) >> 4) + offset).clamp(1, 126);
        let is_one_likely = state > 63;
        let distance = if is_one_likely { state - 64 } else { 63 - state };
        Self((distance as u8) << 1 | u8::from(is_one_likely))
    }

    /// Number below 128 of what coding this bin means: twice the state, plus one for the less probable value.
    #[inline]
    pub fn outcome(self, bin: bool) -> usize {
        usize::from(self.0 ^ u8::from(bin))
    }

    #[inline]
    pub fn adapt(&mut self, bin: bool) {
        self.0 = NEXT[usize::from(bin)][usize::from(self.0)];
    }

    const fn after(self, bin: bool) -> Self {
        let (state, likely) = ((self.0 >> 1) as usize, self.0 & 1);
        if bin as u8 == likely {
            Self(AFTER_MOST_PROBABLE[state] << 1 | likely)
        } else if state == 0 {
            Self(AFTER_LEAST_PROBABLE[state] << 1 | (likely ^ 1))
        } else {
            Self(AFTER_LEAST_PROBABLE[state] << 1 | likely)
        }
    }
}

/// The state after a bin, by the bin and the state before it.
static NEXT: [[u8; 128]; 2] = {
    let mut next = [[0; 128]; 2];
    let mut state = 0;
    while state < 128 {
        next[0][state] = Context(state as u8).after(false).0;
        next[1][state] = Context(state as u8).after(true).0;
        state += 1;
    }
    next
};

pub struct ArithmeticCoder {
    bytes: Vec<u8>,
    /// The part of the start of the interval that is not in `bytes` yet: `held` bits and the ones of the range. One bit
    /// above them is a carry into `bytes`.
    start: u64,
    held: u32,
    range: u32,
}

impl ArithmeticCoder {
    /// Writes behind `bytes`, which it does not change.
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            start: 0,
            held: 0,
            range: FIRST_RANGE,
        }
    }

    #[inline]
    pub fn code(&mut self, context: &mut Context, bin: bool) {
        let state = context.outcome(false) >> 1;
        let unlikely = u32::from(LEAST_PROBABLE_RANGES[state][(self.range >> 6 & 3) as usize]);
        self.range -= unlikely;
        if context.outcome(bin) & 1 == 1 {
            self.start += u64::from(self.range);
            self.range = unlikely;
        }
        context.adapt(bin);
        self.widen();
    }

    /// `count` equally probable bins, the highest bit of `value` first.
    #[inline]
    pub fn bypass(&mut self, value: u32, count: u32) {
        let mut left = count;
        while left > 0 {
            let now = left.min(BYPASSED_AT_ONCE);
            left -= now;
            let bins = u64::from(value >> left) & ((1 << now) - 1);
            self.start = (self.start << now) + bins * u64::from(self.range);
            self.moved(now);
        }
    }

    pub fn terminate(&mut self, bin: bool) {
        self.range -= TERMINATING_RANGE;
        if bin {
            self.start += u64::from(self.range);
            self.range = TERMINATING_RANGE;
        }
        self.widen();
    }

    /// Brings the range back to its size.
    #[inline]
    fn widen(&mut self) {
        let shift = self.range.leading_zeros() - (u32::BITS - RANGE_BITS);
        self.range <<= shift;
        self.start <<= shift;
        self.moved(shift);
    }

    #[inline]
    fn moved(&mut self, bits: u32) {
        self.held += bits;
        if self.held >= CHUNK {
            self.held -= CHUNK;
            let below = self.held + RANGE_BITS;
            let chunk = self.start >> below;
            self.start &= (1 << below) - 1;
            if chunk >> CHUNK != 0 {
                self.carry();
            }
            self.bytes.extend_from_slice(&(chunk as u32).to_be_bytes());
        }
    }

    /// The start is below one, so there is a byte that takes the carry.
    #[cold]
    fn carry(&mut self) {
        for byte in self.bytes.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    /// Ends the data after a terminating bin that was set. What the decoder has read of the start by then ends with the
    /// bit that marks the end of the payload, clause
    /// 9.3.4.3.5.
    pub fn finish(mut self) -> Vec<u8> {
        let bits = self.held + RANGE_BITS - UNREAD;
        let mut tail = self.start >> UNREAD | 1;
        if tail >> bits != 0 {
            self.carry();
            tail &= (1 << bits) - 1;
        }
        let bytes = bits.div_ceil(u8::BITS);
        tail <<= bytes * u8::BITS - bits;
        self.bytes
            .extend_from_slice(&tail.to_be_bytes()[size_of::<u64>() - bytes as usize..]);
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decoder of clause 9.3.4.3, bit by bit.
    struct Decoder<'a> {
        bits: Box<dyn Iterator<Item = u32> + 'a>,
        range: u32,
        offset: u32,
        last_bit: u32,
    }

    impl<'a> Decoder<'a> {
        fn new(bytes: &'a [u8]) -> Self {
            let bits = bytes
                .iter()
                .flat_map(|byte| (0..8).rev().map(move |bit| u32::from(byte >> bit & 1)));
            let mut decoder = Self {
                bits: Box::new(bits),
                range: FIRST_RANGE,
                offset: 0,
                last_bit: 0,
            };
            decoder.read(RANGE_BITS);
            decoder
        }

        fn read(&mut self, count: u32) {
            for _ in 0..count {
                self.last_bit = self.bits.next().expect("data goes on");
                self.offset = self.offset << 1 | self.last_bit;
            }
        }

        fn split(&mut self, upper: u32) -> bool {
            self.range -= upper;
            let is_upper = self.offset >= self.range;
            if is_upper {
                self.offset -= self.range;
                self.range = upper;
            }
            is_upper
        }

        fn renormalize(&mut self) {
            while self.range < 256 {
                self.range <<= 1;
                self.read(1);
            }
        }

        fn decode(&mut self, context: &mut Context) -> bool {
            let state = usize::from(context.0 >> 1);
            let unlikely = LEAST_PROBABLE_RANGES[state][(self.range >> 6 & 3) as usize];
            let bin = self.split(u32::from(unlikely)) != (context.0 & 1 == 1);
            context.adapt(bin);
            self.renormalize();
            bin
        }

        fn bypass(&mut self) -> bool {
            self.read(1);
            let bin = self.offset >= self.range;
            if bin {
                self.offset -= self.range;
            }
            bin
        }

        fn terminate(&mut self) -> bool {
            let bin = self.split(TERMINATING_RANGE);
            if !bin {
                self.renormalize();
            }
            bin
        }
    }

    #[test]
    fn a_decoder_reads_back_what_was_written() {
        let mut seed = 1_u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 16
        };
        for length in 0..600 {
            // long runs of likely bins and of ones in the start of the interval, which make carries travel
            let likely = random() % 100;
            let bins: Vec<(u32, bool)> = (0..length).map(|_| (random() % 8, random() % 100 < likely)).collect();
            let contexts = [154, 63, 200, 110].map(|initial| Context::new(initial, 30));
            let mut coder = ArithmeticCoder::new(vec![0xff; 3]);
            let mut states = contexts;
            for &(kind, bin) in &bins {
                match kind {
                    0..4 => coder.code(&mut states[kind as usize], bin),
                    4 => coder.terminate(false),
                    _ => coder.bypass(if bin { 0x1_ffff } else { 0x5555 }, 3 * kind),
                }
            }
            coder.terminate(true);
            let bytes = coder.finish();
            assert_eq!(bytes[..3], [0xff; 3]);
            let mut decoder = Decoder::new(&bytes[3..]);
            let mut states = contexts;
            for &(kind, bin) in &bins {
                match kind {
                    0..4 => assert_eq!(decoder.decode(&mut states[kind as usize]), bin),
                    4 => assert!(!decoder.terminate()),
                    _ => {
                        let value = (0..3 * kind).fold(0, |value, _| value << 1 | u32::from(decoder.bypass()));
                        let written = if bin { 0x1_ffff } else { 0x5555 };
                        assert_eq!(value, written & ((1 << (3 * kind)) - 1));
                    }
                }
            }
            assert_eq!(decoder.last_bit, 1, "the bit that marks the end");
            assert!(decoder.terminate());
            let rest: Vec<u32> = decoder.bits.collect();
            assert!(rest.len() < 8, "{} bits left", rest.len());
            assert!(rest.iter().all(|&bit| bit == 0));
        }
    }
}
