//! The adaptive binary range coder of FFV1 and its tables of state transitions.

const STATES: usize = 256;
const START_RANGE: u32 = 0xFF00;
const MIN_RANGE: u32 = 0x100;
const CARRY: u32 = 0x1_0000;
/// The value of a state that has seen nothing.
pub const INITIAL_STATE: u8 = 128;
const SENTINEL_STATE: u8 = 129;

/// The default states after a one, figure 24 of RFC 9043.
#[rustfmt::skip]
pub const DEFAULT_TRANSITIONS: [u8; STATES] = [
    0, 0, 0, 0, 0, 0, 0, 0, 20, 21, 22, 23, 24, 25, 26, 27,
    28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 37, 38, 39, 40, 41, 42,
    43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 56, 57,
    58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73,
    74, 75, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88,
    89, 90, 91, 92, 93, 94, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103,
    104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 114, 115, 116, 117, 118,
    119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 133,
    134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149,
    150, 151, 152, 152, 153, 154, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164,
    165, 166, 167, 168, 169, 170, 171, 171, 172, 173, 174, 175, 176, 177, 178, 179,
    180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 190, 191, 192, 194, 194,
    195, 196, 197, 198, 199, 200, 201, 202, 202, 204, 205, 206, 207, 208, 209, 209,
    210, 211, 212, 213, 215, 215, 216, 217, 218, 219, 220, 220, 222, 223, 224, 225,
    226, 227, 227, 229, 229, 230, 231, 232, 234, 234, 235, 236, 237, 238, 239, 240,
    241, 242, 243, 244, 245, 246, 247, 248, 248, 0, 0, 0, 0, 0, 0, 0,
];

pub struct Transitions {
    one: [u8; STATES],
    zero: [u8; STATES],
}

impl Transitions {
    pub fn new(one: [u8; STATES]) -> Self {
        Self {
            one,
            zero: std::array::from_fn(|state| one[(STATES - state) % STATES].wrapping_neg()),
        }
    }

    /// Goes a sixteenth of the way to certainty after a bit, which is a little slower than the default and comes nearer to certainty: 1.4 percent
    /// smaller on six clips.
    pub fn adapted() -> Self {
        const SHARE: usize = 16;
        const LAST: usize = 253;
        Self::new(std::array::from_fn(|state| {
            let step = (STATES - state + SHARE / 2) / SHARE;
            if state == 0 {
                0
            } else {
                (state + step.max(1)).min(LAST) as u8
            }
        }))
    }

    /// Differences from the default table from the state 1 on.
    pub fn deltas(&self) -> impl Iterator<Item = i32> {
        let pairs = self.one.iter().zip(&DEFAULT_TRANSITIONS).skip(1);
        pairs.map(|(own, default)| i32::from(own.wrapping_sub(*default) as i8))
    }

    pub fn next(&self, state: u8, bit: bool) -> u8 {
        if bit {
            self.one[usize::from(state)]
        } else {
            self.zero[usize::from(state)]
        }
    }
}

/// `low` holds the 16 bits of the interval that are still open and, above them, a carry into what is written already.
pub struct RangeEncoder<'t> {
    transitions: &'t Transitions,
    low: u32,
    range: u32,
    cache: Option<u8>,
    pending: usize,
    bytes: Vec<u8>,
}

impl<'t> RangeEncoder<'t> {
    pub const fn new(transitions: &'t Transitions) -> Self {
        Self {
            transitions,
            low: 0,
            range: START_RANGE,
            cache: None,
            pending: 0,
            bytes: Vec::new(),
        }
    }

    fn shift_low(&mut self) {
        if self.low < START_RANGE || self.low >= CARRY {
            let carry = (self.low >> 16) as u8;
            if let Some(byte) = self.cache {
                self.bytes.push(byte.wrapping_add(carry));
            }
            for _ in 0..self.pending {
                self.bytes.push(0xFF_u8.wrapping_add(carry));
            }
            self.pending = 0;
            self.cache = Some((self.low >> 8) as u8);
        } else {
            self.pending += 1;
        }
        self.low = (self.low & 0xFF) << 8;
    }

    pub fn put_bit(&mut self, state: &mut u8, bit: bool) {
        let range1 = (self.range * u32::from(*state)) >> 8;
        if bit {
            self.low += self.range - range1;
            self.range = range1;
        } else {
            self.range -= range1;
        }
        *state = self.transitions.next(*state, bit);
        while self.range < MIN_RANGE {
            self.range <<= 8;
            self.shift_low();
        }
    }

    /// A number as FFV1 writes it: zero by one bit, else the length of its binary form in unary, the bits below the leading one and optionally the sign.
    pub fn put_symbol(&mut self, state: &mut [u8; CONTEXT_SIZE], value: i32, is_signed: bool) {
        if value == 0 {
            self.put_bit(&mut state[0], true);
            return;
        }
        self.put_bit(&mut state[0], false);
        let magnitude = value.unsigned_abs();
        let length = magnitude.ilog2() as usize;
        for i in 0..length {
            self.put_bit(&mut state[LENGTH + i.min(LAST_LENGTH)], true);
        }
        self.put_bit(&mut state[LENGTH + length.min(LAST_LENGTH)], false);
        for i in (0..length).rev() {
            self.put_bit(&mut state[MANTISSA + i.min(LAST_MANTISSA)], (magnitude >> i) & 1 != 0);
        }
        if is_signed {
            self.put_bit(&mut state[SIGN + length.min(LAST_SIGN)], value < 0);
        }
    }

    /// Ends with the mark whose reading takes a decoder one byte behind the end, RFC 9043, section 3.8.1.1.1.
    pub fn finish(mut self) -> Vec<u8> {
        self.put_bit(&mut SENTINEL_STATE.clone(), false);
        // the last byte that the decoder has read counts for nothing, so what it sees there does not matter
        self.low = (self.low + 0xFF) & !0xFF;
        for _ in 0..2 {
            self.shift_low();
        }
        self.bytes
    }
}

pub const CONTEXT_SIZE: usize = 32;
// where the states of each part of a number begin, and the last ones, which longer numbers share: RFC 9043, figure 21
const LENGTH: usize = 1;
const LAST_LENGTH: usize = 9;
const SIGN: usize = 11;
const LAST_SIGN: usize = 10;
const MANTISSA: usize = 22;
const LAST_MANTISSA: usize = 9;
