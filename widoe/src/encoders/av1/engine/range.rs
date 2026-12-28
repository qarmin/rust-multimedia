//! The coder of symbols, the inverse of the decoder in section 8.2 of the specification. Probabilities are kept as there but counted down from
//! 32768: entry `i` is the probability of a value above `i`, and the entry behind the last one counts the symbols that adapted them.

/// Bits of the window that the decoder compares.
const WINDOW: u32 = 15;
const ONE: u32 = 1 << WINDOW;
/// Probabilities lose this many bits before they are multiplied.
const DROPPED_BITS: u32 = 6;
/// The least share of the range that every value gets.
const FLOOR: u32 = 4;
const HALF: u16 = 1 << (WINDOW - 1);
const MAX_COUNT: u16 = 32;

/// Moves the probabilities towards the value that was coded.
pub fn adapt(cdf: &mut [u16], last: usize, value: usize) {
    let count = cdf[last];
    let rate = 4 + (count >> 4) + u16::from(last > 2);
    let (above, rest) = cdf[..last].split_at_mut(value);
    for entry in above {
        *entry += (ONE as u16 - *entry) >> rate;
    }
    for entry in rest {
        *entry -= *entry >> rate;
    }
    cdf[last] = count + u16::from(count < MAX_COUNT);
}

/// The probabilities, as in a table, of values above the one before and above `value` itself.
pub fn bounds(cdf: &[u16], last: usize, value: usize) -> (u32, u32) {
    let upper = if value == 0 { ONE } else { u32::from(cdf[value - 1]) };
    let lower = if value == last { 0 } else { u32::from(cdf[value]) };
    (upper, lower)
}

pub struct RangeEncoder {
    bytes: Vec<u8>,
    /// The start of the range, below the bits already in `bytes`.
    low: u64,
    range: u32,
    /// Bits of `low` above the window.
    held: u32,
}

impl RangeEncoder {
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            low: 0,
            range: ONE,
            held: 0,
        }
    }

    /// Where in the range the values begin whose probability is `share`; `left` is how many values follow.
    const fn border(&self, share: u32, left: u32) -> u32 {
        (((self.range >> 8) * (share >> DROPPED_BITS)) >> 1) + FLOOR * left
    }

    fn narrow(&mut self, (upper, lower): (u32, u32), last: usize, value: usize) {
        let left = (last - value) as u32;
        let top = if value == 0 {
            self.range
        } else {
            self.border(upper, left + 1)
        };
        let bottom = if value == last { 0 } else { self.border(lower, left) };
        self.low += u64::from(self.range - top);
        self.range = top - bottom;
        let shift = WINDOW - self.range.ilog2();
        self.range <<= shift;
        self.low <<= shift;
        self.held += shift;
        while self.held > 2 * u8::BITS {
            self.write_byte();
        }
    }

    fn write_byte(&mut self) {
        self.held -= u8::BITS;
        let position = WINDOW + self.held;
        let byte = self.low >> position;
        self.low &= (1 << position) - 1;
        if byte > u64::from(u8::MAX) {
            for before in self.bytes.iter_mut().rev() {
                *before = before.wrapping_add(1);
                if *before != 0 {
                    break;
                }
            }
        }
        self.bytes.push(byte as u8);
    }

    pub fn symbol(&mut self, cdf: &mut [u16], last: usize, value: usize) {
        self.narrow(bounds(cdf, last, value), last, value);
        adapt(cdf, last, value);
    }

    /// A decision whose probability of being true is `share` of 32768.
    pub fn fixed(&mut self, bit: bool, share: u16) {
        self.narrow(bounds(&[share], 1, usize::from(bit)), 1, usize::from(bit));
    }

    /// The lowest `count` bits of a value, each as likely as not.
    pub fn raw(&mut self, value: u32, count: u32) {
        for bit in (0..count).rev() {
            self.fixed((value >> bit) & 1 != 0, HALF);
        }
    }

    /// The decoder wants the bits behind its last symbol to be a one and zeros (section 8.2.4).
    pub fn finish(mut self) -> Vec<u8> {
        let stop = u64::from(HALF);
        self.low = (((self.low + stop - 1) >> WINDOW) << WINDOW) + stop;
        self.low <<= u8::BITS;
        self.held += u8::BITS;
        while self.held > 0 {
            if self.held < u8::BITS {
                self.low <<= u8::BITS - self.held;
                self.held = u8::BITS;
            }
            self.write_byte();
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decoder as the specification writes it down.
    struct Decoder<'a> {
        data: &'a [u8],
        position: usize,
        value: u32,
        range: u32,
    }

    impl<'a> Decoder<'a> {
        fn new(data: &'a [u8]) -> Self {
            let mut decoder = Self {
                data,
                position: 0,
                value: 0,
                range: ONE,
            };
            decoder.value = (ONE - 1) ^ decoder.bits(WINDOW);
            decoder
        }

        fn bits(&mut self, count: u32) -> u32 {
            (0..count).fold(0, |value, _| {
                let byte = self.data.get(self.position / 8).copied().unwrap_or(0);
                let bit = (byte >> (7 - self.position % 8)) & 1;
                self.position += 1;
                (value << 1) | u32::from(bit)
            })
        }

        fn symbol(&mut self, cdf: &mut [u16], last: usize) -> usize {
            let mut current = self.range;
            let mut symbol = 0;
            let previous = loop {
                let previous = current;
                let share = if symbol == last { 0 } else { u32::from(cdf[symbol]) };
                current = (((self.range >> 8) * (share >> DROPPED_BITS)) >> 1) + FLOOR * (last - symbol) as u32;
                if self.value >= current {
                    break previous;
                }
                symbol += 1;
            };
            self.range = previous - current;
            self.value -= current;
            let shift = WINDOW - self.range.ilog2();
            self.range <<= shift;
            self.value = self.bits(shift) ^ (((self.value + 1) << shift) - 1);
            adapt(cdf, last, symbol);
            symbol
        }
    }

    #[test]
    fn symbols_come_back() {
        let mut seed = 12345_u32;
        let mut random = |limit: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % limit
        };
        for trial in 0..60 {
            let last = 1 + random(15) as usize;
            let first: Vec<u16> = (0..=last)
                .map(|index| {
                    if index == last {
                        0
                    } else {
                        (32000 * (last - index) / (last + 1)) as u16
                    }
                })
                .collect();
            let values: Vec<usize> = (0..1000 + trial * 7)
                .map(|_| {
                    if random(5) == 0 {
                        random(last as u32 + 1) as usize
                    } else {
                        last * (trial % 2)
                    }
                })
                .collect();
            let mut encoder = RangeEncoder::new();
            let mut cdf = first.clone();
            for &value in &values {
                encoder.symbol(&mut cdf, last, value);
                encoder.raw(value as u32, 4);
            }
            let bytes = encoder.finish();
            let mut decoder = Decoder::new(&bytes);
            let mut cdf = first;
            for (index, &value) in values.iter().enumerate() {
                assert_eq!(decoder.symbol(&mut cdf, last), value, "trial {trial} symbol {index}");
                let raw = (0..4).fold(0, |sum, _| 2 * sum + decoder.symbol(&mut [HALF, 0], 1));
                assert_eq!(raw, value);
            }
            let stop = decoder.position - WINDOW as usize;
            let bit = |at: usize| (bytes[at / 8] >> (7 - at % 8)) & 1;
            assert_eq!(bit(stop), 1);
            assert!((stop + 1..bytes.len() * 8).all(|at| bit(at) == 0));
        }
    }
}
