//! Keeps the size of the output near a bit rate by moving the quantiser from picture to picture.

use crate::encoders::common::{
    buffer::BufferLevel,
    config::{EncoderConfig, FrameDuration},
    rate_target::Budget,
};

pub const MAX_QP: f64 = 51.0;
pub const MIN_QP: f64 = 4.0;
/// Bits that double with this many steps of the quantiser.
const QP_PER_DOUBLING: f64 = 6.0;
/// How much of the distance to the target one picture corrects; more makes the quantiser jump.
const GAIN: f64 = 0.35;
/// How much of the bits that the video, key pictures included, is over or under budget is paid back by every following picture.
const DEBT_GAIN: f64 = 0.03;
/// Pictures whose share of the bits easy ones may leave to later ones; more would let these grow far beyond the bit rate.
const MOST_SAVED: f64 = 10.0;
const MAX_STEP: f64 = 4.0;
/// Pictures whose share of the bits a key picture may take, and any other one.
const LARGEST_KEY: f64 = 8.0;
const LARGEST_OTHER: f64 = 2.5;
/// Steps of the quantiser that are near enough to it.
const NEAR_STEPS: f64 = 2.0;
/// How often a picture is coded at most until it does not take far more than its share.
const ATTEMPTS: usize = 3;

#[derive(Debug)]
pub struct RateControl {
    target_bits: f64,
    key_weight: f64,
    qp: f64,
    finest_qp: f64,
    debt: f64,
    /// Of the decoder, where pictures have to be in time.
    buffer: Option<BufferLevel>,
}

/// Codes pictures with the quantiser that the controller or else the configuration asks for, and again when they take far more than their share.
pub fn code_near_share<T>(
    rate: &mut Option<RateControl>,
    fixed_qp: f64,
    pictures: usize,
    key: bool,
    mut code: impl FnMut(f64) -> T,
    bytes: impl Fn(&T) -> usize,
) -> T {
    let Some(rate) = rate else {
        return code(fixed_qp);
    };
    let mut coded = code(rate.qp());
    for _ in 1..ATTEMPTS {
        if !rate.retry(bytes(&coded), pictures, key) {
            break;
        }
        coded = code(rate.qp());
    }
    while rate.refit(&[bytes(&coded)]) {
        coded = code(rate.qp());
    }
    coded
}

impl RateControl {
    /// `key_weight` is how many times as large as another a key picture is expected to be.
    pub fn new(budget: Budget, frame_duration: FrameDuration, key_weight: f64) -> Self {
        let frames_per_second = f64::from(frame_duration.denominator) / f64::from(frame_duration.numerator);
        Self {
            target_bits: f64::from(budget.bits_per_second) / frames_per_second,
            key_weight,
            qp: budget.first_qp,
            finest_qp: budget.finest_qp,
            debt: 0.0,
            buffer: None,
        }
    }

    /// The one for this configuration, `None` when the quality alone decides.
    pub fn of(config: &EncoderConfig, key_weight: f64) -> Option<Self> {
        Some(Self {
            buffer: BufferLevel::of(config),
            ..Self::new(config.budget()?, config.frame_duration, key_weight)
        })
    }

    pub fn qp(&self) -> f64 {
        self.qp
    }

    /// Raises the quantiser and tells to code once more when `pictures` took far more than their share of the bits.
    pub fn retry(&mut self, bytes: usize, pictures: usize, key: bool) -> bool {
        let shares = if key {
            LARGEST_KEY
        } else {
            LARGEST_OTHER * pictures as f64
        };
        let steps = ((bytes * 8) as f64 / (self.target_bits * shares)).log2() * QP_PER_DOUBLING;
        let before = self.qp;
        if steps < NEAR_STEPS || before + 1.0 > MAX_QP {
            return false;
        }
        self.qp = (before + steps).min(MAX_QP);
        true
    }

    /// Raises the quantiser and tells to code once more when pictures of these sizes, in the order of decoding, would come too late to a decoder.
    pub fn refit(&mut self, sizes: &[usize]) -> bool {
        let coarser = self.buffer.as_ref().and_then(|buffer| buffer.coarser(self.qp, sizes));
        if let Some(qp) = coarser {
            self.qp = qp;
        }
        coarser.is_some()
    }

    fn send(&mut self, sizes: &[usize]) {
        if let Some(buffer) = &mut self.buffer {
            buffer.take(sizes);
        }
    }

    pub fn update(&mut self, bytes: usize, key: bool) {
        self.send(&[bytes]);
        let bits = (bytes * 8) as f64;
        let expected = if key {
            self.target_bits * self.key_weight
        } else {
            self.target_bits
        };
        self.correct(bits, expected, 1);
    }

    /// Takes in the sizes of several pictures at once, none of them a key picture.
    pub fn update_group(&mut self, sizes: &[usize]) {
        self.send(sizes);
        let bits = (sizes.iter().sum::<usize>() * 8) as f64;
        self.correct(bits, self.target_bits * sizes.len() as f64, sizes.len());
    }

    fn correct(&mut self, bits: f64, expected: f64, pictures: usize) {
        let share = self.target_bits * pictures as f64;
        self.debt = (self.debt + bits - share).max(-self.target_bits * MOST_SAVED);
        let by_picture = (bits.max(1.0) / expected).log2() * QP_PER_DOUBLING * GAIN;
        let by_debt = self.debt / self.target_bits * DEBT_GAIN * QP_PER_DOUBLING;
        self.qp = (self.qp + (by_picture + by_debt).clamp(-MAX_STEP, MAX_STEP)).clamp(self.finest_qp, MAX_QP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::{DecoderBuffer, Rate};

    fn control(bits_per_second: u32, key_weight: f64) -> RateControl {
        let budget = Budget {
            bits_per_second,
            first_qp: 17.0,
            finest_qp: MIN_QP,
        };
        RateControl::new(budget, FrameDuration::new(1, 25), key_weight)
    }

    #[test]
    fn pictures_that_are_far_too_large_are_coded_again() {
        let mut rate = control(800_000, 4.0);
        let start = rate.qp();
        let share = 800_000 / 8 / 25;
        assert!(!rate.retry(share * 8, 1, true));
        assert!(!rate.retry(share * 10, 4, false));
        assert!(!rate.retry(1, 1, true), "a black picture tells nothing about the next");
        assert_eq!(rate.qp(), start);
        assert!(rate.retry(share * 32, 1, true));
        assert!((rate.qp() - start - 12.0).abs() < 0.1);
        assert!(rate.retry(share * 20, 4, false));
        assert!((rate.qp() - start - 18.0).abs() < 0.1);
    }

    #[test]
    fn a_long_easy_start_is_not_paid_out_at_once() {
        const SHARE: usize = 5000;
        let mut control = control((SHARE * 8 * 25) as u32, 1.0);
        for _ in 0..1000 {
            control.update(SHARE / 100, false);
        }
        // pictures whose size doubles with every six steps, right at the quantiser 30
        let mut sizes = Vec::new();
        for _ in 0..100 {
            let bytes = (SHARE as f64 * ((30.0 - control.qp()) / QP_PER_DOUBLING).exp2()) as usize;
            sizes.push(bytes);
            control.update(bytes, false);
        }
        let settled = sizes[20..].iter().max().unwrap();
        assert!(*settled < SHARE * 11 / 10, "{settled}");
    }

    #[test]
    fn quantiser_follows_the_size() {
        let mut control = control(1_000_000, 1.0);
        let start = control.qp();
        control.update(100_000, false);
        assert!(control.qp() > start, "too large pictures make the quantiser coarser");
        let coarse = control.qp();
        control.update(1_000, false);
        assert!(control.qp() < coarse);
    }

    #[test]
    fn pictures_come_to_the_decoder_in_time() {
        let mut config = EncoderConfig::new(320, 240, 25);
        config.rate = Rate::Bitrate(800_000);
        assert!(!RateControl::of(&config, 4.0).unwrap().refit(&[usize::MAX / 16]));
        // four pictures of average size, of 4000 bytes each
        config.decoder_buffer = Some(DecoderBuffer {
            bits: 128_000,
            bits_per_second: 800_000,
        });
        let mut rate = RateControl::of(&config, 4.0).unwrap();
        let start = rate.qp();
        assert!(!rate.refit(&[16_000, 4000]));
        assert!(rate.refit(&[32_000]));
        assert!((rate.qp() - start - 6.0).abs() < 0.1);
        rate.update(16_000, true);
        assert!(rate.refit(&[4001]));
        assert!(!rate.refit(&[4000, 4000]));
        config.rate = Rate::default();
        assert!(RateControl::of(&config, 4.0).is_none());
    }

    #[test]
    fn a_cap_never_makes_pictures_finer() {
        let finest = 20.0;
        let budget = Budget {
            bits_per_second: 1_000_000,
            first_qp: finest,
            finest_qp: finest,
        };
        let mut control = RateControl::new(budget, FrameDuration::new(1, 25), 1.0);
        control.update(100, false);
        assert_eq!(control.qp(), finest);
        control.update(100_000, false);
        assert!(control.qp() > finest);
    }
}
