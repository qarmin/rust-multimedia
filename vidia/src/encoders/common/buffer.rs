//! The buffer in front of a decoder that gets the stream at a steady pace, as hardware players and streaming have it: a picture has to be there
//! as a whole when it is its turn.

use crate::encoders::common::{
    config::{EncoderConfig, FrameDuration},
    rate::MAX_QP,
};

const QP_PER_DOUBLING: f64 = 6.0;
/// Quantisers are rounded to whole numbers, so less would code the same picture again.
const LEAST_STEP: f64 = 1.0;

/// What a player can take, see [`EncoderConfig::decoder_buffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderBuffer {
    pub bits: u32,
    /// The pace at which the stream comes, which the average rate of the video may not exceed.
    pub bits_per_second: u32,
}

impl DecoderBuffer {
    /// Bits that come while a picture is shown.
    fn share(self, frame_duration: FrameDuration) -> f64 {
        f64::from(self.bits_per_second) * f64::from(frame_duration.numerator) / f64::from(frame_duration.denominator)
    }

    /// Whether it holds as much as comes during one picture.
    pub(crate) fn is_sensible(self, frame_duration: FrameDuration) -> bool {
        self.bits_per_second > 0 && f64::from(self.bits) >= self.share(frame_duration)
    }
}

/// How full the buffer is.
#[derive(Debug, Clone, Copy)]
pub struct BufferLevel {
    size: f64,
    /// Bits that are there when the next picture is taken out.
    level: f64,
    share: f64,
}

const fn bits_of(bytes: usize) -> f64 {
    bytes as f64 * 8.0
}

impl BufferLevel {
    /// Full, as players wait for that before they show the first picture.
    pub fn of(config: &EncoderConfig) -> Option<Self> {
        let buffer = config.decoder_buffer?;
        let size = f64::from(buffer.bits);
        Some(Self {
            size,
            level: size,
            share: buffer.share(config.frame_duration),
        })
    }

    /// The quantiser to code pictures with again that were coded with `qp` and got these sizes in bytes, in the order of decoding, when one of them
    /// would not be there in time. `None` when all are, or when no quantiser is coarser.
    pub fn coarser(&self, qp: f64, sizes: &[usize]) -> Option<f64> {
        if qp >= MAX_QP {
            return None;
        }
        let (mut level, mut taken) = (self.level, 0.0);
        for &bytes in sizes {
            let bits = bits_of(bytes);
            if bits > level {
                let doublings = ((taken + bits) / (taken + level).max(1.0)).log2();
                return Some((qp + (doublings * QP_PER_DOUBLING).max(LEAST_STEP)).min(MAX_QP));
            }
            taken += bits;
            level = self.refilled(level - bits);
        }
        None
    }

    /// Takes in the pictures that are sent.
    pub fn take(&mut self, sizes: &[usize]) {
        for &bytes in sizes {
            self.level = self.refilled((self.level - bits_of(bytes)).max(0.0));
        }
    }

    fn refilled(&self, level: f64) -> f64 {
        (level + self.share).min(self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds 5000 bytes and gets 1000 with every picture.
    fn level() -> BufferLevel {
        let mut config = EncoderConfig::new(64, 48, 25);
        config.decoder_buffer = Some(DecoderBuffer {
            bits: 40_000,
            bits_per_second: 200_000,
        });
        BufferLevel::of(&config).unwrap()
    }

    #[test]
    fn pictures_have_to_be_there_in_time() {
        let mut level = level();
        assert_eq!(level.coarser(20.0, &[5000]), None);
        assert_eq!(level.coarser(20.0, &[10_000]), Some(26.0));
        assert_eq!(level.coarser(48.0, &[10_000]), Some(MAX_QP));
        assert_eq!(level.coarser(MAX_QP, &[10_000]), None);
        // too large by one byte
        assert_eq!(level.coarser(20.0, &[5001]), Some(21.0));
        level.take(&[5000]);
        assert_eq!(level.coarser(20.0, &[1000, 1000, 1000]), None);
        // 8000 bytes where only 2000 have come until then
        assert_eq!(level.coarser(20.0, &[1000, 7000]), Some(32.0));
    }

    #[test]
    fn a_full_buffer_takes_no_more() {
        let mut level = level();
        level.take(&[0; 100]);
        assert_eq!(level.coarser(20.0, &[5000]), None);
        assert!(level.coarser(20.0, &[5100]).is_some());
        // a picture that came too late does not make the later ones late as well
        level.take(&[50_000]);
        assert_eq!(level.coarser(20.0, &[1000]), None);
    }

    #[test]
    fn a_buffer_smaller_than_a_picture_makes_no_sense() {
        let buffer = |bits, bits_per_second| DecoderBuffer { bits, bits_per_second };
        let is_sensible = |buffer: DecoderBuffer| buffer.is_sensible(FrameDuration::new(1, 25));
        assert!(is_sensible(buffer(40_000, 1_000_000)));
        assert!(!is_sensible(buffer(39_999, 1_000_000)));
        assert!(!is_sensible(buffer(1000, 0)));
    }
}
