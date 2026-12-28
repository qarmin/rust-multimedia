//! The range coder, RFC 9043, section 3.8.1.

/// Every adaptive probability starts here.
pub(super) const INITIAL_STATE: u8 = 128;
/// Probabilities of one number.
pub(super) const NUMBER_STATES: usize = 32;
/// State of the bit that marks the end of a part whose length is not known.
const SENTINEL_STATE: u8 = 129;
const INITIAL_RANGE: u32 = 0xFF00;
const MAX_EXPONENT: usize = 30;

/// Table of figure 24.
#[rustfmt::skip]
const DEFAULT_TRANSITIONS: [u8; 256] = [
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

pub(super) type NumberStates = [u8; NUMBER_STATES];

/// Next state after a zero and after a one.
#[derive(Clone, Debug)]
pub(super) struct Transitions([[u8; 256]; 2]);

impl Transitions {
    /// `deltas` change the default table.
    pub(super) fn new(deltas: &[u8; 256]) -> Self {
        let one: [u8; 256] = std::array::from_fn(|state| DEFAULT_TRANSITIONS[state].wrapping_add(deltas[state]));
        let zero = std::array::from_fn(|state| one[(256 - state) % 256].wrapping_neg());
        Self([zero, one])
    }
}

impl Default for Transitions {
    fn default() -> Self {
        Self::new(&[0; 256])
    }
}

pub(super) struct RangeCoder<'a> {
    data: &'a [u8],
    /// Goes on behind the end of the data, where zeros are read.
    position: usize,
    range: u32,
    low: u32,
    transitions: &'a Transitions,
}

impl<'a> RangeCoder<'a> {
    pub(super) fn new(data: &'a [u8], transitions: &'a Transitions) -> Self {
        let first = |index| u32::from(data.get(index).copied().unwrap_or(0));
        Self {
            data,
            position: 2,
            range: INITIAL_RANGE,
            low: (first(0) << 8 | first(1)).min(INITIAL_RANGE),
            transitions,
        }
    }

    pub(super) const fn set_transitions(&mut self, transitions: &'a Transitions) {
        self.transitions = transitions;
    }

    /// Bytes read so far, one more than the coded symbols take.
    pub(super) const fn position(&self) -> usize {
        self.position
    }

    #[inline(always)]
    pub(super) fn bit(&mut self, state: &mut u8) -> bool {
        let upper = (self.range * u32::from(*state)) >> 8;
        self.range -= upper;
        let is_one = self.low >= self.range;
        if is_one {
            self.low -= self.range;
            self.range = upper;
        }
        *state = self.transitions.0[usize::from(is_one)][usize::from(*state)];
        if self.range < 0x100 {
            self.range <<= 8;
            self.low = self.low << 8 | u32::from(self.data.get(self.position).copied().unwrap_or(0));
            self.position += 1;
        }
        is_one
    }

    #[inline(always)]
    fn magnitude(&mut self, states: &mut NumberStates) -> Option<(i32, usize)> {
        if self.bit(&mut states[0]) {
            return None;
        }
        let mut exponent = 0;
        while exponent < MAX_EXPONENT && self.bit(&mut states[1 + exponent.min(9)]) {
            exponent += 1;
        }
        let value = (0..exponent).rev().fold(1, |value, bit| {
            value << 1 | i32::from(self.bit(&mut states[22 + bit.min(9)]))
        });
        Some((value, exponent))
    }

    pub(super) fn unsigned(&mut self, states: &mut NumberStates) -> u32 {
        self.magnitude(states).map_or(0, |(value, _)| value.unsigned_abs())
    }

    #[inline(always)]
    pub(super) fn signed(&mut self, states: &mut NumberStates) -> i32 {
        let Some((value, exponent)) = self.magnitude(states) else {
            return 0;
        };
        if self.bit(&mut states[11 + exponent.min(10)]) {
            -value
        } else {
            value
        }
    }

    /// Reads the mark at the end and returns the number of bytes up to there.
    pub(super) fn finish(mut self) -> usize {
        self.bit(&mut SENTINEL_STATE.clone());
        self.position - 1
    }
}
