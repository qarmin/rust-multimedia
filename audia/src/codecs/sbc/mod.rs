//! SBC, the codec of Bluetooth for music, whose frames stand alone except for the memory of a filter.

mod filter;
pub(crate) mod header;

use alloc::vec::Vec;

use self::{
    filter::Synthesis,
    header::{FrameHeader, MOST_CHANNELS, PerBand, Side},
};
use super::Decoder;
use crate::{
    bits::BitReader,
    error::{Error, Result},
    media::Packet,
    samples::AudioBuffer,
};

/// Samples that the filter remembers.
const MEMORY_SAMPLES: u32 = 80;

#[derive(Debug, Default)]
pub(crate) struct SbcDecoder {
    channels: [Synthesis; MOST_CHANNELS],
}

/// A sample is the middle of its step: `value * scale + base`.
#[derive(Clone, Copy, Default)]
struct Scale {
    bits: u32,
    scale: f32,
    base: f32,
}

impl Scale {
    fn new(factor: u8, bits: u8) -> Self {
        if bits == 0 {
            return Self::default();
        }
        let most = (2_u32 << factor) as f32;
        let levels = ((1_u32 << bits) - 1) as f32;
        Self {
            bits: bits.into(),
            scale: 2.0 * most / levels,
            base: most / levels - most,
        }
    }
}

impl Decoder for SbcDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        let damaged = |what| Error::damaged(what, packet.offset);
        let header = FrameHeader::parse(&packet.data).ok_or_else(|| damaged("the header of a frame is damaged"))?;
        let data = packet.data.get(..header.frame_bytes());
        let data = data.ok_or_else(|| Error::truncated("a frame is too short", packet.offset))?;
        let mut reader = BitReader::new(
            data.get(header.bytes_in_front() + FrameHeader::BYTES..)
                .unwrap_or_default(),
        );
        let side = Side::read(&header, &mut reader);
        let mut scales = PerBand::<Scale>::default();
        for (scales, (factors, bits)) in scales.iter_mut().zip(side.factors.iter().zip(&side.bits)) {
            for (scale, (&factor, &bits)) in scales.iter_mut().zip(factors.iter().zip(bits)) {
                *scale = Scale::new(factor, bits);
            }
        }
        let channels = header.channel_count();
        let mut outputs: Vec<_> = out
            .start_f32(header.sample_rate, header.channels(), header.samples())
            .map(|channel| channel.chunks_exact_mut(header.bands))
            .collect();
        for _ in 0..header.blocks {
            let mut values = PerBand::<f32>::default();
            for (values, scales) in values.iter_mut().zip(&scales).take(channels) {
                for (value, scale) in values.iter_mut().zip(scales).take(header.bands) {
                    if scale.bits > 0 {
                        *value = reader.bits(scale.bits) as f32 * scale.scale + scale.base;
                    }
                }
            }
            let [first, second] = &mut values;
            for ((first, second), _) in first
                .iter_mut()
                .zip(second)
                .zip(side.is_joint)
                .filter(|(_, joint)| *joint)
            {
                (*first, *second) = (*first + *second, *first - *second);
            }
            for ((synthesis, values), output) in self.channels.iter_mut().zip(&values).zip(&mut outputs) {
                if let Some(output) = output.next() {
                    synthesis.run(values, output);
                }
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.channels = Default::default();
    }

    fn preroll(&self) -> u32 {
        MEMORY_SAMPLES
    }
}
