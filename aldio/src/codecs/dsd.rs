//! DSD, samples of one bit at 2.8 MHz and more, on which a low pass leaves the sound. Every sample of the output comes from 512 bits around it, whose rate is 32 times as high.

use alloc::{format, vec, vec::Vec};

use super::Decoder;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::{Error, Result},
    lazy::LazyLock,
    media::{DsdLayout, Packet, Track},
    samples::{AudioBuffer, Channels},
};

const TAPS: usize = 512;
const TAP_BYTES: usize = TAPS / 8;
const STEP: usize = DsdLayout::BYTES_PER_SAMPLE as usize;
/// Bytes that the next sample needs of those before.
const KEPT_BYTES: usize = TAP_BYTES - STEP;
/// As many ones as zeros, which is silence.
const IDLE: u8 = 0x69;

/// What each byte adds to the output, by its place in the window. The first bit in time is the lowest one.
static SHARES: LazyLock<Vec<[f32; 256]>> = LazyLock::new(|| {
    let filter = low_pass();
    let (parts, _) = filter.as_chunks::<8>();
    let share = |part: &[f64; 8], byte: usize| {
        let signed = part
            .iter()
            .enumerate()
            .map(|(bit, &tap)| if byte >> bit & 1 == 1 { tap } else { -tap });
        signed.sum::<f64>() as f32
    };
    parts
        .iter()
        .map(|part| core::array::from_fn(|byte| share(part, byte)))
        .collect()
});

/// Lets everything pass up to 0.28 of the new sample rate and nothing from 0.72 of it on, so that what is folded back lies above the sound. A sinc with the window of Kaiser.
fn low_pass() -> [f64; TAPS] {
    /// About 110 dB.
    const SHAPE: f64 = 11.2;
    let cutoff = 0.5 / f64::from(DsdLayout::BITS_PER_SAMPLE);
    let middle = (TAPS - 1) as f64 / 2.0;
    let taps: [f64; TAPS] = core::array::from_fn(|index| {
        let place = index as f64 - middle;
        let turn = core::f64::consts::PI * place;
        let window = bessel(SHAPE * (1.0 - (place / middle).powi(2)).max(0.0).sqrt());
        (2.0 * cutoff * turn).sin() / turn * window
    });
    let sum: f64 = taps.iter().sum();
    taps.map(|tap| tap / sum)
}

/// The modified function of Bessel of order 0.
fn bessel(x: f64) -> f64 {
    const TERMS: u32 = 40;
    let mut term = 1.0;
    let mut sum = 1.0;
    for index in 1..=TERMS {
        term *= (x / 2.0 / f64::from(index)).powi(2);
        sum += term;
    }
    sum
}

#[derive(Debug)]
pub(crate) struct DsdDecoder {
    layout: DsdLayout,
    sample_rate: u32,
    channels: Channels,
    /// Of each channel, the first bit in time as the lowest one.
    bytes: Vec<Vec<u8>>,
}

impl DsdDecoder {
    pub(crate) fn new(track: &Track, layout: DsdLayout) -> Result<Self> {
        if layout.channel_bytes == 0 || track.channels.count() == 0 {
            return Err(Error::unsupported(format!("DSD in the form {layout:?}")));
        }
        Ok(Self {
            layout,
            sample_rate: track.sample_rate,
            channels: track.channels,
            bytes: vec![vec![IDLE; KEPT_BYTES]; usize::from(track.channels.count())],
        })
    }

    /// Adds the bytes of a channel out of a packet.
    fn collect(&self, data: &[u8], channel: usize, bytes: &mut Vec<u8>) {
        let start = bytes.len();
        let (count, run) = (self.bytes.len().max(1), self.layout.channel_bytes as usize);
        if run == 1 {
            bytes.extend(data.iter().skip(channel).step_by(count));
        } else {
            for part in data.chunks_exact(run).skip(channel).step_by(count) {
                bytes.extend_from_slice(part);
            }
        }
        if !self.layout.is_lowest_first {
            for byte in bytes.iter_mut().skip(start) {
                *byte = byte.reverse_bits();
            }
        }
    }
}

impl Decoder for DsdDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        let channels = usize::from(self.channels.count());
        let unit = (self.layout.channel_bytes as usize).max(STEP) * channels;
        if !packet.data.len().is_multiple_of(unit) {
            return Err(Error::damaged(
                "a packet does not hold whole blocks of DSD",
                packet.offset,
            ));
        }
        let len = packet.data.len() / channels / STEP;
        let shares = &*SHARES;
        for (channel, plane) in out.start_f32(self.sample_rate, self.channels, len).enumerate() {
            let Some(bytes) = self.bytes.get_mut(channel) else {
                break;
            };
            let mut bytes = core::mem::take(bytes);
            self.collect(&packet.data, channel, &mut bytes);
            for (value, window) in plane.iter_mut().zip(bytes.windows(TAP_BYTES).step_by(STEP)) {
                let shares = window.iter().zip(shares);
                *value = shares
                    .map(|(&byte, share)| share.get(usize::from(byte)).copied().unwrap_or(0.0))
                    .sum();
            }
            bytes.drain(..bytes.len().saturating_sub(KEPT_BYTES));
            if let Some(kept) = self.bytes.get_mut(channel) {
                *kept = bytes;
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        for bytes in &mut self.bytes {
            bytes.clear();
            bytes.resize(KEPT_BYTES, IDLE);
        }
    }

    fn preroll(&self) -> u32 {
        KEPT_BYTES.div_ceil(STEP) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How loud a tone is behind the filter, whose frequency is a part of the new sample rate.
    fn gain(frequency: f64) -> f64 {
        let taps = low_pass();
        let turn = core::f64::consts::TAU * frequency / f64::from(DsdLayout::BITS_PER_SAMPLE);
        let (mut real, mut imaginary) = (0.0, 0.0);
        for (index, tap) in taps.iter().enumerate() {
            let (sin, cos) = (turn * index as f64).sin_cos();
            real += tap * cos;
            imaginary += tap * sin;
        }
        20.0 * real.hypot(imaginary).log10()
    }

    #[test]
    fn the_filter_keeps_what_can_be_heard() {
        for frequency in [0.0, 0.1, 0.2, 0.27] {
            assert!(gain(frequency).abs() < 0.001, "{frequency}: {}", gain(frequency));
        }
        for frequency in [0.73, 0.8, 1.0, 3.3] {
            assert!(gain(frequency) < -105.0, "{frequency}: {}", gain(frequency));
        }
    }

    #[test]
    fn the_idle_pattern_is_silent() {
        let shares = &*SHARES;
        let sum: f32 = shares.iter().map(|share| share[usize::from(IDLE)]).sum();
        assert!(sum.abs() < 1e-4, "{sum}");
        let all: f32 = shares.iter().map(|share| share[255]).sum();
        assert!((all - 1.0).abs() < 1e-5, "{all}");
    }
}
