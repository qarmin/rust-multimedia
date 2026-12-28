//! Silent packets.

use alloc::vec::Vec;

use super::{
    AlacConfig, TAG_BITS,
    residual::{FRACTION_BITS, SMALL_AVERAGE},
};
use crate::{bits::BitWriter, samples::Speakers};

/// A packet of silence, `None` when it cannot have as many samples or needs more bytes than `len`, which it fills up.
pub(crate) fn silent_packet(config: AlacConfig, samples: u32, len: Option<usize>) -> Option<Vec<u8>> {
    const END: u32 = 7;
    /// Fewer than any encoder uses.
    const PREDICTORS: u32 = 4;
    const PREDICTION_SHIFT: u32 = 9;
    if samples == 0 || samples > config.frame_samples {
        return None;
    }
    let mut bits = BitWriter::default();
    let mut tags = [0; 3];
    let mut speakers = config.speakers().iter();
    while let Some(&speaker) = speakers.next() {
        let [single, pair, low] = &mut tags;
        let is_left = [
            Speakers::FRONT_LEFT,
            Speakers::FRONT_LEFT_OF_CENTER,
            Speakers::BACK_LEFT,
        ]
        .contains(&speaker);
        let (id, tag) = if is_left {
            speakers.next();
            (1, pair)
        } else if speaker == Speakers::LOW_FREQUENCY {
            (3, low)
        } else {
            (0, single)
        };
        bits.push(id, 3);
        bits.push(*tag, TAG_BITS);
        *tag += 1;
        bits.push(0, 12);
        let has_length = samples != config.frame_samples;
        bits.push(u32::from(has_length), 1);
        // No low bits apart, and the samples are coded.
        bits.push(0, 3);
        if has_length {
            bits.push(samples, 32);
        }
        // How the channels are joined.
        bits.push(0, 16);
        let channels = if is_left { 2 } else { 1 };
        for _ in 0..channels {
            // The usual shift and factor of the average; ffmpeg wants a prediction, which may be all zeros.
            bits.push(PREDICTION_SHIFT, 8);
            bits.push(4 << 5 | PREDICTORS, 8);
            for _ in 0..PREDICTORS {
                bits.push(0, 16);
            }
        }
        for _ in 0..channels {
            push_zeros(&mut bits, config, samples);
        }
    }
    bits.push(END, 3);
    let mut packet = bits.bytes;
    let Some(len) = len else {
        return Some(packet);
    };
    (packet.len() <= len).then(|| {
        packet.resize(len, 0);
        packet
    })
}

/// Zeros one by one until the average is small, then the others as a run, whose length stands behind nine ones.
fn push_zeros(bits: &mut BitWriter, config: AlacConfig, samples: u32) {
    const ONES: u32 = 0x1ff;
    let mut average = u32::from(config.rates.start);
    let mut left = samples;
    while left > 0 {
        bits.push(0, 1);
        left -= 1;
        average -= (u32::from(config.rates.history) * average) >> FRACTION_BITS;
        if average < SMALL_AVERAGE && left > 0 {
            bits.push(ONES, 9);
            bits.push(left, 16);
            return;
        }
    }
}
