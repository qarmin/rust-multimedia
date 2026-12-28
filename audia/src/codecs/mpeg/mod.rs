//! MPEG-1, MPEG-2 and MPEG-2.5 audio, layers I, II and III.

pub(crate) mod header;
mod huffman;
mod layer12;
pub(crate) mod layer3;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;

use alloc::vec::Vec;

use self::{
    header::{FrameHeader, Layer},
    layer3::Layer3,
};
use super::{
    Decoder,
    synthesis::{self, Synthesis},
};
use crate::{
    crc::Crc16,
    error::{Error, Result},
    media::{Packet, Track},
    samples::AudioBuffer,
};

/// Samples by which a decoder delays the sound.
pub(crate) const DECODER_DELAY: u32 = 528 + 1;
/// Lowest sample rate of MPEG 1.
const FIRST_RATE_OF_MPEG_1: u32 = 32_000;
/// Samples in front of a place that reach every bit of sound it needs: 511 bytes of earlier frames at the lowest rates, the overlap and the filter.
const PREROLL_OF_MPEG_1: u32 = 12 * 1152;
const PREROLL_OF_MPEG_2: u32 = 26 * 576;

/// What is wrong with a frame.
type Fault = &'static str;

pub(crate) struct MpegDecoder {
    layer3: Layer3,
    filters: [Synthesis; 2],
    /// Some encoders write wrong checksums, so they only count after a right one was seen.
    has_right_checksums: bool,
    preroll: u32,
    /// Whether somebody needs the sound and not only the verdict.
    is_heard: bool,
}

impl MpegDecoder {
    pub(crate) fn new(track: &Track) -> Self {
        let mut decoder = Self {
            layer3: Layer3::default(),
            filters: Default::default(),
            has_right_checksums: false,
            preroll: if track.sample_rate < FIRST_RATE_OF_MPEG_1 {
                PREROLL_OF_MPEG_2
            } else {
                PREROLL_OF_MPEG_1
            },
            is_heard: true,
        };
        decoder.reset();
        decoder
    }

    /// Whether a wrong checksum counts as damage from now on.
    #[cfg(feature = "repair")]
    pub(crate) const fn trusts_checksums(&self) -> bool {
        self.has_right_checksums
    }

    fn decode_frame(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<(), Fault> {
        let header = FrameHeader::parse(data).ok_or("the header of a frame is broken")?;
        let channels = header.channels();
        let body = data.get(FrameHeader::BYTES..).unwrap_or_default();
        let (checksum, body) = match body.split_first_chunk::<2>() {
            Some((checksum, body)) if header.has_crc => (Some(*checksum), body),
            _ => (None, body),
        };
        let len = header.samples() as usize;
        let mut planes = out.start_f32(header.sample_rate(), channels, len);
        let mut outputs = [planes.next().unwrap_or_default(), planes.next().unwrap_or_default()];
        let outputs = outputs.get_mut(..header.channel_count()).unwrap_or_default();

        let filters = self.is_heard.then_some(&mut self.filters);
        if header.layer == Layer::III {
            let protected = header.side_info_bytes() * 8;
            let decoded = self.layer3.decode(header, body, filters, outputs);
            return self.check(checksum, data, body, protected).and(decoded);
        }
        let protected = layer12::decode(header, body, filters, outputs)?;
        self.check(checksum, data, body, protected)
    }

    fn check(&mut self, stored: Option<[u8; 2]>, frame: &[u8], body: &[u8], bits: usize) -> Result<(), Fault> {
        let Some(stored) = stored else {
            return Ok(());
        };
        let is_right = checksum(frame, body, bits) == stored;
        self.has_right_checksums |= is_right;
        if self.has_right_checksums && !is_right {
            return Err("the checksum of a frame is wrong");
        }
        Ok(())
    }
}

/// Whether these are frames and not just bytes with headers among them: all are good, and those of layer I without sound, which has few rules, are empty.
pub(crate) fn are_real_frames<'a>(frames: impl Iterator<Item = &'a [u8]>) -> bool {
    let mut decoder = MpegDecoder {
        layer3: Layer3::default(),
        filters: Default::default(),
        has_right_checksums: false,
        preroll: 0,
        is_heard: true,
    };
    let mut samples = AudioBuffer::default();
    let mut values: Vec<f32> = Vec::new();
    for frame in frames {
        if decoder.decode_frame(frame, &mut samples).is_err() {
            return false;
        }
        values.clear();
        samples.interleave(&mut values);
        let is_layer_1 = FrameHeader::parse(frame).is_some_and(|header| header.layer == Layer::I);
        let is_silent = values.iter().all(|&value| value == 0.0);
        if is_layer_1 && is_silent && frame.iter().skip(FrameHeader::BYTES).any(|&byte| byte != 0) {
            return false;
        }
    }
    true
}

/// Covers the end of the header and the first `bits` of what follows the checksum.
fn checksum(frame: &[u8], body: &[u8], bits: usize) -> [u8; 2] {
    let mut crc = Crc16::from_ones();
    crc.update(frame.get(2..FrameHeader::BYTES).unwrap_or_default());
    crc.update_bits(body, bits);
    crc.to_bytes()
}

impl Decoder for MpegDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode_frame(&packet.data, out)
            .map_err(|fault| Error::damaged(fault, packet.offset))
    }

    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.is_heard = false;
        let result = self.decode(packet, out);
        self.is_heard = true;
        result
    }

    fn reset(&mut self) {
        self.layer3.reset();
        self.filters = Default::default();
    }

    fn preroll(&self) -> u32 {
        self.preroll
    }
}
