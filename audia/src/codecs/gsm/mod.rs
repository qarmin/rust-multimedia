//! GSM 06.10 at full rate (ETSI EN 300 961), speech of telephones with 8 kHz and 13 kbit/s. A frame holds eight coefficients of a filter and four parts of 40 samples, each with some pulses and a place in the sound before it that is repeated.

mod frame;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;

use self::frame::{Frame, HISTORY, Part, SAMPLES, State};
use super::Decoder;
use crate::{
    error::{Error, Result},
    media::{GsmPacking, Packet, Track},
    samples::{AudioBuffer, Channels},
};

const SAMPLE_BITS: u8 = 16;
/// Far more than containers put into a packet.
const MOST_BYTES: usize = 1 << 18;
/// In front of every frame of 33 bytes.
const MARK: i32 = 0xd;
const MARK_BITS: u32 = 4;
const COEFFICIENT_BITS: [u32; 8] = [6, 6, 5, 5, 4, 4, 3, 3];

/// Numbers of a packet one after the other. Behind its end there are only zeros.
struct Fields<'a> {
    data: &'a [u8],
    packing: GsmPacking,
    /// In bits.
    position: usize,
}

impl Fields<'_> {
    fn next(&mut self, count: u32) -> i32 {
        (0..count).fold(0, |value, index| {
            let byte = self.data.get(self.position / 8).copied().unwrap_or_default();
            let place = self.position % 8;
            self.position += 1;
            match self.packing {
                GsmPacking::Bytes33 => value << 1 | i32::from(byte >> (7 - place) & 1),
                GsmPacking::Bytes65 => value | i32::from(byte >> place & 1) << index,
            }
        })
    }

    /// `None` when the mark is missing.
    fn frame(&mut self) -> Option<Frame> {
        if self.packing == GsmPacking::Bytes33 && self.next(MARK_BITS) != MARK {
            return None;
        }
        let mut frame = Frame::default();
        for (coefficient, bits) in frame.coefficients.iter_mut().zip(COEFFICIENT_BITS) {
            *coefficient = self.next(bits);
        }
        for part in &mut frame.parts {
            *part = Part {
                lag: self.next(7),
                gain: self.next(2),
                grid: self.next(2),
                level: self.next(6),
                pulses: [0; 13],
            };
            for pulse in &mut part.pulses {
                *pulse = self.next(3);
            }
        }
        Some(frame)
    }
}

#[derive(Debug)]
pub(super) struct GsmDecoder {
    packing: GsmPacking,
    sample_rate: u32,
    state: State,
}

impl GsmDecoder {
    pub(super) fn new(track: &Track, packing: GsmPacking) -> Self {
        Self {
            packing,
            sample_rate: track.sample_rate,
            state: State::default(),
        }
    }
}

impl Decoder for GsmDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        if packet.data.len() > MOST_BYTES {
            return Err(Error::limit("the size of a packet of GSM", MOST_BYTES).at_offset(packet.offset));
        }
        let unit_bytes = self.packing.packet_bytes() as usize;
        let units = packet.data.chunks_exact(unit_bytes);
        if packet.data.is_empty() || !units.remainder().is_empty() {
            return Err(Error::damaged("a packet does not hold whole frames", packet.offset));
        }
        let samples = units.len() * self.packing.packet_samples() as usize;
        let mut channels = out.start_int(self.sample_rate, Channels::new(1), SAMPLE_BITS, samples);
        let outputs = channels.next().unwrap_or_default();
        let outputs = outputs.chunks_exact_mut(self.packing.packet_samples() as usize);
        for (index, (data, out)) in units.zip(outputs).enumerate() {
            let mut fields = Fields {
                data,
                packing: self.packing,
                position: 0,
            };
            for out in out.as_chunks_mut::<SAMPLES>().0 {
                let frame = fields.frame().ok_or_else(|| {
                    let offset = packet.offset + (index * unit_bytes) as u64;
                    Error::damaged("a frame of GSM does not begin with its mark", offset)
                })?;
                self.state.decode(&frame, out);
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.state = State::default();
    }

    /// Repeated sound fades out, but never quite.
    fn preroll(&self) -> u32 {
        const REPEATS: u32 = 64;
        REPEATS * HISTORY as u32
    }
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};

    use super::*;

    fn decode(packing: GsmPacking, data: &[u8], frames: usize) -> Vec<i32> {
        let mut fields = Fields {
            data,
            packing,
            position: 0,
        };
        let mut state = State::default();
        let mut out = vec![0; frames * SAMPLES];
        for out in out.as_chunks_mut::<SAMPLES>().0 {
            state.decode(&fields.frame().unwrap(), out);
        }
        out
    }

    /// The numbers come from a model of the standard that agrees with ffmpeg in every bit, also for noise.
    #[test]
    fn frames_are_decoded_as_the_standard_says() {
        let mut frame = [0; 33];
        frame[0] = 0xd5;
        for (index, byte) in frame.iter_mut().skip(1).enumerate() {
            *byte = (index * 37 + 11) as u8;
        }
        let sound = decode(GsmPacking::Bytes33, &frame, 1);
        assert_eq!(sound[..8], [0, 0, 400, 360, 392, 488, 504, 520]);
        assert_eq!(sound[156..], [3136, -2864, 3048, -3048]);
    }

    #[test]
    fn a_frame_without_its_mark_is_refused() {
        let mut fields = Fields {
            data: &[0xc8; 33],
            packing: GsmPacking::Bytes33,
            position: 0,
        };
        assert!(fields.frame().is_none());
    }

    #[cfg(feature = "repair")]
    #[test]
    fn silent_frames_are_silent_in_both_forms() {
        for packing in [GsmPacking::Bytes33, GsmPacking::Bytes65] {
            let silent = rewrite::silence(packing, 5 * packing.packet_bytes() as usize).unwrap();
            for unit in silent.chunks(packing.packet_bytes() as usize) {
                let frames = packing.packet_samples() as usize / SAMPLES;
                let sound = decode(packing, unit, frames);
                assert!(sound.iter().all(|sample| (-16..=0).contains(sample)));
            }
            assert_eq!(rewrite::silence(packing, 40), None);
        }
    }
}
