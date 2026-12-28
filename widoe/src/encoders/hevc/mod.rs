//! HEVC of the profiles Main and Main 10 with CABAC, by the encoder in `engine`, with B pictures where the container allows them and they pay off.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    clippy::inline_always,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file; parts of loops are compiled for AVX2"
)]

use std::collections::VecDeque;

use crate::encoders::common::{
    BufferLevel, Codec, EncodedPacket, EncoderConfig, Error, Frame, LONGEST_GROUP, Look, Result, VideoEncoder,
    check_frame,
};

mod engine;

use engine::{Bitrate, Effort, Encoder};
pub use engine::{LAST_PICTURE_SET, LAST_SEQUENCE_SET, LAST_VIDEO_SET, SetNumbers};

const NAL_VPS: u8 = 32;
const NAL_SPS: u8 = 33;
const NAL_PPS: u8 = 34;
const FIRST_IRAP: u8 = 16;
const LAST_IRAP: u8 = 23;
const LENGTH_SIZE: usize = 4;
const NAL_TYPE_SHIFT: u32 = 1;
const NAL_TYPE_MASK: u8 = 0x3F;
const HVCC_VERSION: u8 = 1;
const HVCC_PARALLELISM_RESERVED: u8 = 0xFC;
const HVCC_SPATIAL_RESERVED: u16 = 0xF000;
const HVCC_DEPTH_RESERVED: u8 = 0xF8;
const HVCC_LENGTH_FLAGS: u8 = 0b0000_1111;
const CHROMA_420: u8 = 1;
const LEAST_DEPTH: u8 = 8;
const ARRAY_COMPLETE: u8 = 0x80;
const EMULATION_BYTE: u8 = 3;
const PROFILE_BYTES: usize = 12;
const SPS_HEADER: usize = 3;
/// Code point for primaries, transfer and matrix alike in ITU-T H.273.
const MAX_THREADS: usize = 64;
/// Pictures between two that are predicted from earlier ones only, at most; the middle ones of the whole and of its halves are used for the others.
const B_PICTURES: usize = LONGEST_GROUP - 1;
/// Pictures that a decoder keeps back to show those in order.
const DELAY: i64 = LONGEST_GROUP.ilog2() as i64;

/// The encoder for the depth of the samples.
enum AnyEncoder {
    Bytes(Encoder<u8>),
    Deep(Encoder<u16>),
}

macro_rules! any {
    ($any:expr, $encoder:ident => $what:expr) => {
        match $any {
            AnyEncoder::Bytes($encoder) => $what,
            AnyEncoder::Deep($encoder) => $what,
        }
    };
}

fn other_depth() -> Error {
    Error::Unsupported("pictures with samples of another depth than the encoder was made for".to_owned())
}

pub struct HevcEncoder {
    config: EncoderConfig,
    encoder: AnyEncoder,
    has_started: bool,
    /// Told by the first picture unless it is set.
    look: Option<Look>,
    ready: VecDeque<EncodedPacket>,
    /// Packets put out so far.
    coded: i64,
    sets: [Vec<u8>; 3],
    #[cfg(test)]
    reconstructions: VecDeque<Vec<u8>>,
}

/// The NAL units of an Annex B stream, without start codes.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 <= stream.len() {
        if stream[index..index + 3] == [0, 0, 1] {
            starts.push(index + 3);
            index += 3;
        } else {
            index += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(position, &start)| {
            let mut end = starts.get(position + 1).map_or(stream.len(), |next| next - 3);
            while end > start && stream[end - 1] == 0 {
                end -= 1;
            }
            &stream[start..end]
        })
        .collect()
}

fn nal_type(unit: &[u8]) -> u8 {
    unit.first().map_or(0, |byte| (byte >> NAL_TYPE_SHIFT) & NAL_TYPE_MASK)
}

fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &byte in data {
        if zeros >= 2 && byte == EMULATION_BYTE {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// `hvcC`: the profile, tier and level are copied from the sequence parameter set, which follows the header with them in
/// its first bytes.
fn hvcc(sets: &[Vec<u8>; 3], bit_depth: u8) -> Vec<u8> {
    let sps = unescape(&sets[1]);
    let profile = sps
        .get(SPS_HEADER..SPS_HEADER + PROFILE_BYTES)
        .unwrap_or(&[0; PROFILE_BYTES]);
    let mut out = vec![HVCC_VERSION];
    out.extend_from_slice(profile.get(..1 + 4 + 6).unwrap_or(&[0; 11]));
    out.push(profile.get(11).copied().unwrap_or(0));
    out.extend_from_slice(&HVCC_SPATIAL_RESERVED.to_be_bytes());
    out.push(HVCC_PARALLELISM_RESERVED);
    out.push(HVCC_PARALLELISM_RESERVED | CHROMA_420);
    let depth = HVCC_DEPTH_RESERVED | (bit_depth - LEAST_DEPTH);
    out.extend_from_slice(&[depth, depth]);
    out.extend_from_slice(&[0, 0]);
    out.push(HVCC_LENGTH_FLAGS);
    out.push(3);
    for (kind, set) in [NAL_VPS, NAL_SPS, NAL_PPS].into_iter().zip(sets) {
        out.push(ARRAY_COMPLETE | kind);
        out.extend_from_slice(&1_u16.to_be_bytes());
        out.extend_from_slice(&(set.len() as u16).to_be_bytes());
        out.extend_from_slice(set);
    }
    out
}

fn parameter_sets(encoder: &AnyEncoder) -> [Vec<u8>; 3] {
    let mut sets = [Vec::new(), Vec::new(), Vec::new()];
    for unit in nal_units(&any!(encoder, encoder => encoder.parameter_sets())) {
        match nal_type(unit) {
            NAL_VPS => sets[0] = unit.to_vec(),
            NAL_SPS => sets[1] = unit.to_vec(),
            NAL_PPS => sets[2] = unit.to_vec(),
            _ => {}
        }
    }
    sets
}

impl HevcEncoder {
    pub fn new(config: EncoderConfig) -> Result<Self> {
        Self::with(config, SetNumbers::default(), None)
    }

    /// An encoder whose stream can stand in a track together with another one.
    pub fn beside_other(config: EncoderConfig, numbers: SetNumbers, look: Look) -> Result<Self> {
        if numbers.video > LAST_VIDEO_SET || numbers.sequence > LAST_SEQUENCE_SET || numbers.picture > LAST_PICTURE_SET
        {
            return Err(Error::Unsupported("such numbers of parameter sets".to_owned()));
        }
        Self::with(config, numbers, Some(look))
    }

    fn with(config: EncoderConfig, numbers: SetNumbers, look: Option<Look>) -> Result<Self> {
        config.validate(Codec::Hevc)?;
        let settings = engine::Config {
            width: config.width as usize,
            height: config.height as usize,
            qp: config.rate.quality().qp().round() as u8,
            idr_interval: config.keyframe_interval as usize,
            bitrate: config.budget().map(|budget| Bitrate {
                budget,
                frame_duration: config.frame_duration,
                buffer: BufferLevel::of(&config),
            }),
            b_frames: if config.reorders() { B_PICTURES } else { 0 },
            threads: config.threads.min(MAX_THREADS),
            look: look.unwrap_or_default(),
            numbers,
            effort: Effort::of(config.speed),
            ..engine::Config::default()
        };
        let encoder = if config.bit_depth > LEAST_DEPTH {
            AnyEncoder::Deep(Encoder::new(settings)?)
        } else {
            AnyEncoder::Bytes(Encoder::new(settings)?)
        };
        let sets = parameter_sets(&encoder);
        Ok(Self {
            config,
            encoder,
            has_started: false,
            look,
            ready: VecDeque::new(),
            coded: 0,
            sets,
            #[cfg(test)]
            reconstructions: VecDeque::new(),
        })
    }

    /// Takes from the first picture what the parameter sets say about all.
    fn start<S>(&mut self, frame: &Frame<S>) -> Result<()> {
        check_frame(frame, &self.config)?;
        if !self.has_started {
            self.has_started = true;
            let look = self
                .look
                .unwrap_or_else(|| Look::of_colors(frame.full_range, frame.color_codes));
            any!(&mut self.encoder, encoder => encoder.set_look(look));
            self.sets = parameter_sets(&self.encoder);
        }
        Ok(())
    }

    fn queue(&mut self, packets: Vec<engine::Packet>) {
        for packet in packets {
            let mut data = Vec::with_capacity(packet.data.len());
            let mut key = false;
            for unit in nal_units(&packet.data) {
                key |= (FIRST_IRAP..=LAST_IRAP).contains(&nal_type(unit));
                data.extend_from_slice(&(unit.len() as u32).to_be_bytes());
                data.extend_from_slice(unit);
            }
            debug_assert!(data.len() >= LENGTH_SIZE);
            #[cfg(test)]
            self.reconstructions.push_back(packet.reconstruction);
            self.ready.push_back(EncodedPacket {
                pts: packet.display_index as i64,
                dts: self.coded - if self.config.reorders() { DELAY } else { 0 },
                key,
                data,
            });
            self.coded += 1;
        }
    }
}

impl VideoEncoder for HevcEncoder {
    fn codec(&self) -> Codec {
        Codec::Hevc
    }

    fn codec_config(&self) -> Vec<u8> {
        hvcc(&self.sets, self.config.bit_depth)
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        self.start(frame)?;
        let AnyEncoder::Bytes(encoder) = &mut self.encoder else {
            return Err(other_depth());
        };
        let packets = encoder.push(&frame.planes);
        self.queue(packets);
        Ok(())
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<()> {
        self.start(frame)?;
        let AnyEncoder::Deep(encoder) = &mut self.encoder else {
            return Err(other_depth());
        };
        if frame
            .planes
            .iter()
            .flatten()
            .any(|&sample| sample >> self.config.bit_depth != 0)
        {
            return Err(Error::Unsupported("samples beyond the range of their depth".to_owned()));
        }
        let packets = encoder.push(&frame.planes);
        self.queue(packets);
        Ok(())
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        let packets = any!(&mut self.encoder, encoder => encoder.flush());
        self.queue(packets);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
