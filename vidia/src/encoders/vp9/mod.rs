//! VP9 of the profiles 0 and 2: 4:2:0 with 8 or 10 bits, frames predicted from the one before, an older one and a later one.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod bits;
mod coef;
mod effort;
mod forward;
mod frame;
mod header;
mod inter;
mod intra;
mod loop_filter;
mod motion;
mod picture;
mod pixel;
mod probabilities;
#[rustfmt::skip]
mod probability_tables;
mod quantizer_tables;
#[rustfmt::skip]
mod scan_tables;
mod search;
mod stream;
mod symbols;
mod tables;
mod transform;
mod types;

use picture::Picture;
use pixel::Pixel;
use stream::Stream;

use crate::encoders::common::{
    Codec, EncodedPacket, EncoderConfig, Error, Frame, GroupEncoder, Result, VideoEncoder, check_frame,
};

const LEAST_DEPTH: u8 = 8;
const VPCC_LEVEL_4_1: u8 = 41;
const VPCC_CHROMA_420: u8 = 1;
const VPCC_PROFILE_OF_DEEP: u8 = 2;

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
    encoder.coder.set_colors(frame);
    encoder.send(Picture::from_frame(frame));
}

pub struct Vp9Encoder {
    config: EncoderConfig,
    frames: AnyEncoder,
}

impl Vp9Encoder {
    pub fn new(config: EncoderConfig) -> Result<Self> {
        config.validate(Codec::Vp9)?;
        let frames = if config.bit_depth > LEAST_DEPTH {
            AnyEncoder::Deep(GroupEncoder::new(&config, Stream::new(&config)))
        } else {
            AnyEncoder::Bytes(GroupEncoder::new(&config, Stream::new(&config)))
        };
        Ok(Self { config, frames })
    }
}

impl VideoEncoder for Vp9Encoder {
    fn codec(&self) -> Codec {
        Codec::Vp9
    }

    /// The body of the `vpcC` box, which only MP4 has a place for.
    fn codec_config(&self) -> Vec<u8> {
        let (colors, full_range) = any!(&self.frames, encoder => encoder.coder.colors());
        let depth = self.config.bit_depth;
        let profile = if depth > LEAST_DEPTH { VPCC_PROFILE_OF_DEEP } else { 0 };
        let format = depth << 4 | VPCC_CHROMA_420 << 1 | u8::from(full_range);
        let no_more = [0; 2];
        let head = [profile, VPCC_LEVEL_4_1, format];
        [&head[..], &colors, &no_more].concat()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_frame(frame, &self.config)?;
        let AnyEncoder::Bytes(encoder) = &mut self.frames else {
            return Err(other_depth());
        };
        send_to(encoder, frame);
        Ok(())
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<()> {
        check_frame(frame, &self.config)?;
        let AnyEncoder::Deep(encoder) = &mut self.frames else {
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
        any!(&mut self.frames, encoder => encoder.receive())
    }

    fn flush(&mut self) -> Result<()> {
        any!(&mut self.frames, encoder => encoder.flush());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
