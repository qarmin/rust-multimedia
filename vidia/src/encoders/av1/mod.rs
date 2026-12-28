//! AV1 of the profile Main: 4:2:0 with 8 or 10 bits in one tile. The pictures are coded by `engine`, `stream` keeps those that others are predicted from.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

use std::borrow::Cow;

use crate::encoders::common::{
    BT601, Codec, CodedPicture, Coding, EncodedPacket, EncoderConfig, Error, Frame, GroupEncoder, PictureCoder, Result,
    VideoEncoder, check_frame,
    side_by_side::{Job, links},
    steady::{Neighbour, steadied},
};

mod engine;
mod group;
mod stream;
mod tasks;

use engine::{
    effort::Effort,
    headers::{StreamParams, sequence_header, show, temporal_delimiter},
    picture::{Plane, Planes, padded},
    pixel::Pixel,
};
use stream::{Recon, Stream};
use tasks::Work;

/// Squared error that a bit is worth, in squares of the step.
const LAMBDA: f32 = 0.0012;
/// The same between ways to code a group, in squares of the step of its key pictures.
const BIT_WORTH: f64 = 0.005;
/// The table of AV1 is in the scale of its transforms: this many times the step of H.264 gives the same picture quality.
const STEP_SCALE: f64 = 6.0;
const H264_STEP_AT_ZERO: f64 = 0.625;
const H264_QP_PER_DOUBLING: f64 = 6.0;
const MAX_QIDX: usize = 255;
const SEQUENCE_HEADER_LEVEL_AT: usize = 3;
const LEVEL_SHIFT: u32 = 3;
const AV1C_MARKER_VERSION: u8 = 0x81;
const AV1C_CHROMA_420: u8 = 0x0C;
const AV1C_HIGH_BIT_DEPTH: u8 = 0x40;
const LEAST_DEPTH: u8 = 8;
const OBU_HEADER_SIZE: usize = 2;

/// The index of the quantiser of AV1 whose step matches that of H.264 at `qp`.
fn qidx_of_qp<S: Pixel>(qp: f64) -> u8 {
    let step = H264_STEP_AT_ZERO * (qp / H264_QP_PER_DOUBLING).exp2() * STEP_SCALE * f64::from(1 << S::MORE_BITS);
    (1..=MAX_QIDX)
        .find(|&index| f64::from(S::STEPS[index][1]) >= step)
        .map_or(MAX_QIDX as u8, |index| index as u8)
}

impl<S: Pixel> PictureCoder for Stream<S> {
    type Picture = Planes<S>;
    type Recon = Recon;
    const IS_SIDE_BY_SIDE: bool = true;

    fn luma(picture: &Planes<S>) -> (Cow<'_, [u8]>, usize) {
        (S::bytes(&picture[0].data), picture[0].w)
    }

    fn code_key(&mut self, picture: &Planes<S>, number: u32, qp: f64) -> CodedPicture<Recon> {
        self.code_as(picture, group::key_role(number, qidx_of_qp::<S>(qp)))
    }

    fn code(&mut self, picture: &Planes<S>, coding: &Coding, start: u32, qp: f64) -> CodedPicture<Recon> {
        self.code_as(picture, group::role(coding, start, qidx_of_qp::<S>(qp)))
    }

    fn show(&self, slot: u8) -> CodedPicture<Recon> {
        CodedPicture {
            data: show(slot),
            error: 0.0,
            #[cfg(test)]
            recon: self.recon(slot),
            #[cfg(not(test))]
            recon: (),
        }
    }

    fn code_all(&self, jobs: &[Job<Planes<S>>], qp: f64, threads: usize) -> (Self, Vec<CodedPicture<Recon>>) {
        let quantizer = qidx_of_qp::<S>(qp);
        let work = jobs.iter().map(|job| match *job {
            Job::Key { picture, number } => Work::Code {
                source: picture,
                role: group::key_role(number, quantizer),
            },
            Job::Code { picture, coding, start } => Work::Code {
                source: picture,
                role: group::role(&coding, start, quantizer),
            },
            Job::Show { slot } => Work::Show { slot },
        });
        self.code_works(work.collect(), links(jobs), threads)
    }

    fn steadied(picture: &Planes<S>, neighbours: &[(&Planes<S>, i32)], step: f32, threads: usize) -> Option<Planes<S>> {
        let neighbours: Vec<_> = neighbours
            .iter()
            .map(|&(planes, distance)| Neighbour {
                planes: planes.each_ref().map(Plane::view),
                distance,
            })
            .collect();
        let step = step * (1 << S::MORE_BITS) as f32;
        let samples = steadied(picture.each_ref().map(Plane::view), &neighbours, step, threads);
        let mut planes = picture.each_ref().map(|plane| Plane {
            w: plane.w,
            h: plane.h,
            data: Vec::new(),
        });
        for (plane, data) in planes.iter_mut().zip(samples) {
            plane.data = data;
        }
        Some(planes)
    }

    fn packet(&self, parts: Vec<Vec<u8>>, is_key: bool) -> Vec<u8> {
        let mut data = temporal_delimiter();
        if is_key {
            data.extend(sequence_header(self.params));
        }
        data.extend(parts.into_iter().flatten());
        data
    }

    fn bit_worth(qp: f64) -> f64 {
        BIT_WORTH * f64::from(S::STEPS[usize::from(qidx_of_qp::<S>(qp))][1]).powi(2)
    }
}

/// The encoder for the depth of the samples.
enum AnyEncoder {
    Bytes(GroupEncoder<Stream<u8>>),
    Deep(GroupEncoder<Stream<u16>>),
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

fn send_to<S: Pixel>(encoder: &mut GroupEncoder<Stream<S>>, frame: &Frame<S>) {
    if encoder.is_new() {
        let params = &mut encoder.coder.params;
        params.full_range = frame.full_range;
        params.color_codes = frame.color_codes;
    }
    encoder.send(padded(frame));
}

pub struct Av1Encoder {
    config: EncoderConfig,
    encoder: AnyEncoder,
}

impl Av1Encoder {
    pub fn new(config: EncoderConfig) -> Self {
        let params = StreamParams {
            width: config.width,
            height: config.height,
            is_deep: config.bit_depth > LEAST_DEPTH,
            full_range: false,
            color_codes: BT601,
        };
        let (threads, effort) = (config.threads.max(1), Effort::of(config.speed));
        let encoder = if params.is_deep {
            AnyEncoder::Deep(GroupEncoder::new(&config, Stream::new(params, LAMBDA, threads, effort)))
        } else {
            AnyEncoder::Bytes(GroupEncoder::new(&config, Stream::new(params, LAMBDA, threads, effort)))
        };
        Self { config, encoder }
    }
}

impl VideoEncoder for Av1Encoder {
    fn codec(&self) -> Codec {
        Codec::Av1
    }

    /// The `av1C` box: marker, profile 0 and the level of the sequence header, the depth and 4:2:0, then the sequence header itself.
    fn codec_config(&self) -> Vec<u8> {
        let params = any!(&self.encoder, encoder => encoder.coder.params);
        let header = sequence_header(params);
        let level = header
            .get(OBU_HEADER_SIZE + SEQUENCE_HEADER_LEVEL_AT)
            .map_or(0, |byte| byte >> LEVEL_SHIFT);
        let depth = if params.is_deep { AV1C_HIGH_BIT_DEPTH } else { 0 };
        let mut config = vec![AV1C_MARKER_VERSION, level, AV1C_CHROMA_420 | depth, 0];
        config.extend(header);
        config
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_frame(frame, &self.config)?;
        let AnyEncoder::Bytes(encoder) = &mut self.encoder else {
            return Err(other_depth());
        };
        send_to(encoder, frame);
        Ok(())
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<()> {
        check_frame(frame, &self.config)?;
        let AnyEncoder::Deep(encoder) = &mut self.encoder else {
            return Err(other_depth());
        };
        if frame
            .planes
            .iter()
            .flatten()
            .any(|&sample| i32::from(sample) > u16::HIGHEST)
        {
            return Err(Error::Unsupported("samples beyond the range of their depth".to_owned()));
        }
        send_to(encoder, frame);
        Ok(())
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        any!(&mut self.encoder, encoder => encoder.receive())
    }

    fn flush(&mut self) -> Result<()> {
        any!(&mut self.encoder, encoder => encoder.flush());
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod unit_tests {
    use super::Av1Encoder;
    use crate::encoders::{
        av1::engine::cdf::default_cdf,
        common::{BT601, Codec, EncoderConfig, Frame, VideoEncoder},
    };

    const SIZE: u32 = 48;

    fn picture(shift: usize) -> Frame {
        let side = SIZE as usize;
        let mut luma = vec![0u8; side * side];
        for (i, v) in luma.iter_mut().enumerate() {
            *v = (((i % side + shift) * 5 + (i / side) * 3) % 200) as u8 + 20;
        }
        let chroma = vec![128u8; side * side / 4];
        Frame {
            width: SIZE,
            height: SIZE,
            planes: [luma, chroma.clone(), chroma],
            full_range: false,
            color_codes: BT601,
            alpha: None,
        }
    }

    #[test]
    fn counters_of_a_saved_cdf_start_from_zero() {
        let mut cdf = default_cdf(100);
        cdf.m.skip[0][1] = 7;
        cdf.mi.intra[0][1] = 5;
        let mut intra_frame = cdf.clone();
        intra_frame.reset_counters(true);
        assert_eq!(intra_frame.m.skip[0][1], 0);
        assert_eq!(intra_frame.mi.intra[0][1], 5);
        cdf.reset_counters(false);
        assert_eq!(cdf.mi.intra[0][1], 0);
    }

    #[test]
    fn every_picture_gets_a_packet_and_only_the_first_is_a_key() {
        let mut encoder = Av1Encoder::new(EncoderConfig::new(SIZE, SIZE, 25));
        for index in 0..4 {
            encoder.send(&picture(index)).unwrap();
        }
        encoder.flush().unwrap();
        for index in 0..4 {
            let packet = encoder.receive().expect("one packet per picture");
            assert_eq!(packet.key, index == 0);
            assert_eq!(packet.pts, index as i64);
        }
        assert_eq!(encoder.codec(), Codec::Av1);
    }
}
