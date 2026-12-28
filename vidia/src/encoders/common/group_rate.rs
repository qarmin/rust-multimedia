//! Bit rate control for groups of pictures that can be coded again: like `RateControl`, but a key picture is paid back by the pictures after it.

use crate::encoders::common::{
    buffer::BufferLevel,
    config::{EncoderConfig, FrameDuration},
    rate::MAX_QP,
    rate_target::Budget,
};

const QP_PER_DOUBLING: f64 = 6.0;
/// How much of the distance to the target one group corrects.
const GAIN: f64 = 0.8;
const MAX_STEP: f64 = 8.0;
/// Doublings of the size that a group may be off.
const TOLERANCE: f64 = 0.4;
/// Pictures over which the bits that the video is over or under budget are paid back.
const PAYBACK_PICTURES: f64 = 15.0;
const MAX_DEBT_SHARE: f64 = 0.6;
const KEY_ATTEMPTS: usize = 4;
/// Doublings of the size that the key picture of a new scene may be off.
const KEY_TOLERANCE: f64 = 0.15;
/// How often a group is coded at most until its size is near its share.
const GROUP_ATTEMPTS: usize = 3;

#[derive(Debug)]
pub struct GroupRate {
    target_bits: f64,
    key_weight: f64,
    qp: f64,
    finest_qp: f64,
    debt: f64,
    /// Quantisers that the current group was coded with, and by how many doublings its size was off.
    tried: Vec<(f64, f64)>,
    /// Of the decoder, where pictures have to be in time.
    buffer: Option<BufferLevel>,
}

impl GroupRate {
    /// `key_weight` is how many times the share of one picture a key picture is expected to take.
    pub fn new(budget: Budget, frame_duration: FrameDuration, key_weight: f64) -> Self {
        let frames_per_second = f64::from(frame_duration.denominator) / f64::from(frame_duration.numerator);
        Self {
            target_bits: f64::from(budget.bits_per_second) / frames_per_second,
            key_weight,
            qp: budget.first_qp,
            finest_qp: budget.finest_qp,
            debt: 0.0,
            tried: Vec::new(),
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

    fn key_target_bits(&self) -> f64 {
        self.target_bits * self.key_weight
    }

    /// The first picture of a scene has no history, so its quantiser is searched until the size is near the share of a key picture. `size` tells
    /// the bytes that a quantiser leads to.
    pub fn aim_key(&mut self, size: impl Fn(f64) -> usize) {
        let expected_bits = self.key_target_bits();
        let mut qp = self.qp;
        for _ in 0..KEY_ATTEMPTS {
            let error = ((size(qp) * 8) as f64 / expected_bits).log2();
            if error.abs() < KEY_TOLERANCE {
                break;
            }
            qp = (qp + error * QP_PER_DOUBLING).clamp(self.finest_qp, MAX_QP);
        }
        self.shift(qp);
    }

    /// The closest to its share of `group`, which was coded with the quantiser of now, and others that `code` makes with better ones.
    pub fn near_share<T>(
        &mut self,
        mut group: T,
        pictures: usize,
        code: impl Fn(f64) -> T,
        sizes: impl Fn(&T) -> Vec<usize>,
    ) -> T {
        let size = |group: &T| sizes(group).iter().sum::<usize>();
        let mut bytes = size(&group);
        let mut group_qp = self.qp;
        for attempt in 0..GROUP_ATTEMPTS {
            if !self.correct(bytes, pictures) || attempt + 1 == GROUP_ATTEMPTS {
                break;
            }
            let qp = self.qp;
            let other = code(qp);
            bytes = size(&other);
            if self.distance(bytes, pictures) < self.distance(size(&group), pictures) {
                group = other;
                group_qp = qp;
            }
        }
        self.in_time(group, group_qp, code, sizes)
    }

    /// `group`, which was coded with the quantiser `qp`, or a coarser one that `code` makes when a decoder would get it too late.
    pub fn in_time<T>(
        &mut self,
        mut group: T,
        mut qp: f64,
        code: impl Fn(f64) -> T,
        sizes: impl Fn(&T) -> Vec<usize>,
    ) -> T {
        while let Some(coarser) = self
            .buffer
            .as_ref()
            .and_then(|buffer| buffer.coarser(qp, &sizes(&group)))
        {
            qp = coarser;
            group = code(qp);
            // what comes next is likely to be as hard
            self.qp = self.qp.max(qp);
        }
        group
    }

    pub fn qp(&self) -> f64 {
        self.qp
    }

    /// Moves the quantiser that the sizes follow, as the first key picture needed.
    fn shift(&mut self, qp: f64) {
        self.qp = qp.clamp(self.finest_qp, MAX_QP);
    }

    /// The share of a group that is left after the budget that earlier pictures have used up or saved.
    fn expected_bits(&self, pictures: usize) -> f64 {
        let owed = (self.debt / (self.target_bits * PAYBACK_PICTURES)).clamp(-MAX_DEBT_SHARE, MAX_DEBT_SHARE);
        self.target_bits * pictures as f64 * (1.0 - owed)
    }

    /// Moves the quantiser for a group that came out with this size, and tells whether it is so far off that it should be coded again.
    fn correct(&mut self, bytes: usize, pictures: usize) -> bool {
        let bits = (bytes * 8).max(1) as f64;
        let doublings = (bits / self.expected_bits(pictures)).log2();
        let before = self.qp;
        self.tried.push((before, doublings));
        self.shift(
            self.between_tried()
                .unwrap_or_else(|| before + (doublings * QP_PER_DOUBLING * GAIN).clamp(-MAX_STEP, MAX_STEP)),
        );
        doublings.abs() > TOLERANCE && (self.qp - before).abs() >= 1.0
    }

    /// How far the size of a group is from its share, in bits.
    fn distance(&self, bytes: usize, pictures: usize) -> f64 {
        ((bytes * 8) as f64 - self.expected_bits(pictures)).abs()
    }

    /// Where the size should fit when the group was once too large and once too small: still videos change their size with the quantiser
    /// much faster than others, so that fixed steps would swing around the target.
    fn between_tried(&self) -> Option<f64> {
        let too_large = self
            .tried
            .iter()
            .filter(|(_, off)| *off > 0.0)
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        let too_small = self
            .tried
            .iter()
            .filter(|(_, off)| *off <= 0.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        let share = too_large.1 / (too_large.1 - too_small.1);
        Some(too_large.0 + (too_small.0 - too_large.0) * share)
    }

    /// Takes in the size of a key picture or those of a group that is sent, in the order of decoding.
    pub fn spend(&mut self, sizes: &[usize]) {
        self.debt += (sizes.iter().sum::<usize>() * 8) as f64 - self.target_bits * sizes.len() as f64;
        if let Some(buffer) = &mut self.buffer {
            buffer.take(sizes);
        }
        self.tried.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::{DecoderBuffer, Rate};

    fn rate() -> GroupRate {
        GroupRate::new(
            Budget {
                bits_per_second: 1_000_000,
                first_qp: 17.0,
                finest_qp: 4.0,
            },
            FrameDuration::new(1, 25),
            6.0,
        )
    }

    #[test]
    fn quantiser_follows_the_size_of_inter_pictures() {
        let mut rate = rate();
        let start = rate.qp();
        assert!(rate.correct(100_000, 1), "far too large");
        assert!(rate.qp() > start);
        let coarse = rate.qp();
        rate.correct(1_000, 1);
        assert!(
            rate.qp() < coarse && rate.qp() > start,
            "between the two that were tried"
        );
    }

    #[test]
    fn groups_come_to_the_decoder_in_time() {
        let mut config = EncoderConfig::new(320, 240, 25);
        config.rate = Rate::Bitrate(1_000_000);
        config.decoder_buffer = Some(DecoderBuffer {
            bits: 80_000,
            bits_per_second: 1_000_000,
        });
        let mut rate = GroupRate::of(&config, 6.0).unwrap();
        // two pictures that halve with every six steps of the quantiser: 5000 bytes come with each of them, 10000 are there
        let code = |qp: f64| [6000.0, 4000.0].map(|bytes| (bytes * ((30.0 - qp) / QP_PER_DOUBLING).exp2()) as usize);
        let sizes = |group: &[usize; 2]| group.to_vec();
        assert_eq!(rate.in_time(code(30.0), 30.0, code, sizes), [6000, 4000]);
        assert_eq!(rate.in_time(code(18.0), 18.0, code, sizes)[0], 8908);
        rate.spend(&[10_000]);
        let first = rate.in_time(code(30.0), 30.0, code, sizes)[0];
        assert!((4999..=5000).contains(&first), "{first}");
    }

    #[test]
    fn a_large_key_picture_is_paid_back_by_the_pictures_after_it() {
        let mut rate = rate();
        let start = rate.qp();
        let share = (rate.key_target_bits() / 6.0 / 8.0) as usize;
        rate.spend(&[share * 6]);
        assert_eq!(rate.qp(), start, "the key picture itself does not move the quantiser");
        rate.correct(share, 1);
        assert!(
            rate.qp() > start,
            "the pictures after it must be smaller than their share"
        );
    }
}
