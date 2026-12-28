//! ITU-T G.722 at 64 kbit/s: the sound is split into a lower and a higher half, whose differences to a prediction are coded with 6 and 2 bits. A byte gives two samples.

/// How the logarithm of the step moves, for the upper 4 bits of a code of the lower half (`WL`) and its size (`QQ4`).
const LOW_LEVELS: [(i32, i32); 8] = [
    (-60, 0),
    (-30, 150),
    (58, 323),
    (172, 530),
    (334, 786),
    (538, 1121),
    (1198, 1612),
    (3042, 2557),
];
/// Sizes for all 6 bits (`QQ6`).
const FINE_LEVELS: [i32; 30] = [
    17, 54, 91, 130, 170, 211, 254, 300, 347, 396, 447, 501, 558, 618, 682, 750, 822, 899, 982, 1072, 1170, 1279, 1399,
    1535, 1689, 1873, 2088, 2376, 2738, 3101,
];
/// The same as `LOW_LEVELS` for the higher half (`WH` and `QQ2`).
const HIGH_LEVELS: [(i32, i32); 2] = [(-214, 202), (798, 926)];
/// A step between two powers of two (`ILB`).
const STEPS: [i32; 32] = [
    2048, 2093, 2139, 2186, 2233, 2282, 2332, 2383, 2435, 2489, 2543, 2599, 2656, 2714, 2774, 2834, 2896, 2960, 3025,
    3091, 3158, 3228, 3298, 3371, 3444, 3520, 3597, 3676, 3756, 3838, 3922, 4008,
];
/// Every second coefficient of the filter that joins both halves; the others are the same from the end.
const FILTER: [i32; 12] = [3, -11, 12, 32, -210, 951, 3876, -805, 362, -156, 53, -11];

const MAX_SAMPLE: i32 = 16383;

fn add(left: i32, right: i32) -> i32 {
    saturate(left + right)
}

fn saturate(value: i32) -> i32 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

const fn multiply(left: i32, right: i32) -> i32 {
    (left * right) >> 15
}

/// Predictor and step of one half of the bands.
#[derive(Debug, Default)]
struct Half {
    /// Logarithm of the step.
    log: i32,
    poles: [i32; 2],
    zeros: [i32; 6],
    last_samples: [i32; 2],
    last_differences: [i32; 6],
    last_partial: [i32; 2],
}

impl Half {
    /// `whole` is the power of two that `STEPS` stands for.
    fn step(&self, whole: i32) -> i32 {
        let step = STEPS.get((self.log >> 6) as usize & 31).copied().unwrap_or_default();
        // Twice the table, so that the longest step needs no shift to the left.
        ((step << 1) >> (whole + 1 - (self.log >> 11))) << 2
    }

    fn move_step(&mut self, by: i32, max: i32) {
        self.log = (multiply(self.log, 32512) + by).clamp(0, max);
    }

    /// What the zeros predict, and what all predict.
    fn predict(&self) -> (i32, i32) {
        let part = |value: i32, factor: i32| multiply(saturate(value * 2), factor);
        let zeros = self.last_differences.iter().zip(self.zeros).rev();
        let zeros = zeros.fold(0, |sum, (&value, factor)| add(sum, part(value, factor)));
        let [last, before_last] = self.last_samples;
        let [first, second] = self.poles;
        (zeros, add(add(part(last, first), part(before_last, second)), zeros))
    }

    fn adapt(&mut self, (from_zeros, prediction): (i32, i32), difference: i32) {
        const MAX_SECOND: i32 = 12288;
        const MAX_SUM: i32 = 15360;
        let signed = |value: i32, left: i32, right: i32| {
            if (left < 0) == (right < 0) { value } else { -value }
        };
        let partial = add(difference, from_zeros);
        let [last, before_last] = self.last_partial;
        let [first, second] = self.poles;
        let effect = saturate(-signed(saturate(first * 4), partial, last)) >> 7;
        let second = effect + signed(128, partial, before_last) + multiply(second, 32512);
        let second = second.clamp(-MAX_SECOND, MAX_SECOND);
        let limit = MAX_SUM - second;
        let first = signed(192, partial, last) + multiply(first, 32640);
        self.poles = [first.clamp(-limit, limit), second];

        let gain = if difference == 0 { 0 } else { 128 };
        for (factor, &last) in self.zeros.iter_mut().zip(&self.last_differences) {
            *factor = signed(gain, difference, last) + multiply(*factor, 32640);
        }
        self.last_partial = [partial, last];
        self.last_differences.rotate_right(1);
        self.last_differences[0] = difference;
        self.last_samples = [add(prediction, difference), self.last_samples[0]];
    }
}

#[derive(Debug, Default)]
pub(super) struct State {
    low: Half,
    high: Half,
    /// Differences and sums of both halves, the newest first.
    history: [[i32; 2]; 12],
}

impl State {
    fn next_low(&mut self, code: usize) -> i32 {
        const MAX_LOG: i32 = 18432;
        const WHOLE: i32 = 8;
        const LAST: usize = FINE_LEVELS.len();
        let (step, prediction) = (self.low.step(WHOLE), self.low.predict());
        let difference = |is_negative: bool, level: i32| {
            let level = level << 3;
            multiply(step, if is_negative { -level } else { level })
        };
        let is_negative = !(32..=61).contains(&code);
        let fine = match code {
            0..4 => 1,
            4..32 => LAST + 4 - code,
            32..62 => 62 - code,
            _ => 64 - code,
        };
        let fine = FINE_LEVELS.get(fine - 1).copied().unwrap_or_default();
        let sample = add(prediction.1, difference(is_negative, fine));

        let coarse = code >> 2;
        let (is_negative, index) = match coarse {
            0 => (false, 0),
            1..8 => (true, 8 - coarse),
            _ => (false, 15 - coarse),
        };
        let (scale, level) = LOW_LEVELS.get(index).copied().unwrap_or_default();
        self.low.adapt(prediction, difference(is_negative, level));
        self.low.move_step(scale, MAX_LOG);
        sample.clamp(-MAX_SAMPLE - 1, MAX_SAMPLE)
    }

    fn next_high(&mut self, code: usize) -> i32 {
        const MAX_LOG: i32 = 22528;
        const WHOLE: i32 = 10;
        let prediction = self.high.predict();
        let [small, large] = HIGH_LEVELS;
        let (scale, level) = if code.is_multiple_of(2) { large } else { small };
        let level = if code < 2 { -level } else { level } << 3;
        let difference = multiply(self.high.step(WHOLE), level);
        self.high.adapt(prediction, difference);
        self.high.move_step(scale, MAX_LOG);
        add(prediction.1, difference).clamp(-MAX_SAMPLE - 1, MAX_SAMPLE)
    }

    /// The recommendation keeps 15 bits of the output, here it has one more.
    fn join(&mut self, low: i32, high: i32) -> [i32; 2] {
        const SHIFT: u32 = 11;
        self.history.rotate_right(1);
        self.history[0] = [low - high, low + high];
        let mut sums = [0; 2];
        for ((&[difference, sum], even), odd) in self.history.iter().zip(FILTER).zip(FILTER.iter().rev()) {
            sums[0] += difference * even;
            sums[1] += sum * odd;
        }
        sums.map(|sum| saturate(sum >> SHIFT))
    }
}

pub(super) fn decode(data: &[u8], state: &mut State, out: &mut [i32]) {
    for (&byte, out) in data.iter().zip(out.as_chunks_mut().0) {
        let low = state.next_low(usize::from(byte & 63));
        let high = state.next_high(usize::from(byte >> 6));
        *out = state.join(low, high);
    }
}
