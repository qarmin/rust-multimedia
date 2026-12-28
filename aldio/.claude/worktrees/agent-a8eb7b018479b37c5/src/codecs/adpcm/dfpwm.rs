//! DFPWM in its version 1a: one bit for a sample tells whether the sound goes up or down, and a run of equal bits makes the steps larger. Two filters behind it make the result less rough.

/// The predictor counts in parts of this power of two.
const STRENGTH_BITS: i32 = 10;
const MOST_STRENGTH: i32 = (1 << STRENGTH_BITS) - 1;
const LEAST_STRENGTH: i32 = 8;
/// Of the filter at the end, in 1/256.
const SMOOTHING: i32 = 140;

#[derive(Debug, Clone, Default)]
pub(super) struct State {
    level: i32,
    strength: i32,
    was_up: bool,
    smooth: i32,
}

impl State {
    fn next(&mut self, is_up: bool) -> i32 {
        let target = i32::from(if is_up { i8::MAX } else { i8::MIN });
        let before = self.level;
        let half = 1 << (STRENGTH_BITS - 1);
        let change = (self.strength * (target - before) + half) >> STRENGTH_BITS;
        // The level always reaches its target.
        self.level += if change == 0 {
            (target - before).signum()
        } else {
            change
        };

        let is_turn = is_up != self.was_up;
        self.was_up = is_up;
        let step = if is_turn { -1 } else { 1 };
        self.strength = (self.strength + step).clamp(LEAST_STRENGTH, MOST_STRENGTH);

        let sample = if is_turn {
            (self.level + before + 1) >> 1
        } else {
            self.level
        };
        self.smooth += (SMOOTHING * (sample - self.smooth) + 0x80) >> 8;
        self.smooth
    }
}

/// The first sample is in the lowest bit.
pub(super) fn decode(data: &[u8], state: &mut State, out: &mut [i32]) {
    let bits = data.iter().flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1 == 1));
    for (out, bit) in out.iter_mut().zip(bits) {
        *out = state.next(bit);
    }
}
