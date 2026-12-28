//! MPEG-4 Part 2, Simple Profile: key and predicted pictures with one vector of half sample precision per macroblock, H.263 quantisation. Where the container allows it, the Advanced Simple Profile with pictures predicted from both sides.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod coder;
mod header;
mod inter;
mod intra;
mod motion;
mod quant;
#[rustfmt::skip]
mod tables;
mod vlc;

#[cfg(test)]
use std::sync::Arc;

use coder::Coder;
use header::{Layer, MAX_RESOLUTION};
use vlc::Codebooks;

#[cfg(test)]
use crate::encoders::common::blocks::Reference;
use crate::encoders::common::{
    BT601, Codec, EncodedPacket, EncoderConfig, Error, Frame, Result, VideoEncoder,
    blocks::{Picture, Stream},
    check_frame,
};

pub struct Mpeg4Encoder {
    config: EncoderConfig,
    coder: Coder,
    stream: Stream,
    #[cfg(test)]
    last: Option<Arc<Reference>>,
}

const fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Mpeg4Encoder {
    pub fn new(config: EncoderConfig) -> Result<Self> {
        config.validate(Codec::Mpeg4)?;
        let divisor = gcd(config.frame_duration.numerator, config.frame_duration.denominator).max(1);
        let (increment, resolution) = (
            config.frame_duration.numerator / divisor,
            config.frame_duration.denominator / divisor,
        );
        if resolution > MAX_RESOLUTION {
            return Err(Error::Unsupported("MPEG-4 with a frame rate this fine".to_owned()));
        }
        let layer = Layer {
            width: config.width,
            height: config.height,
            resolution,
            increment,
            reorder: config.reorders(),
        };
        Ok(Self {
            config,
            coder: Coder {
                books: Codebooks::new(),
                layer,
                header: header::stream_header(layer, false, BT601),
            },
            stream: Stream::new(&config),
            #[cfg(test)]
            last: None,
        })
    }
}

impl VideoEncoder for Mpeg4Encoder {
    fn codec(&self) -> Codec {
        Codec::Mpeg4
    }

    fn codec_config(&self) -> Vec<u8> {
        self.coder.header.clone()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_frame(frame, &self.config)?;
        if self.stream.is_new() {
            self.coder.header = header::stream_header(self.coder.layer, frame.full_range, frame.color_codes);
        }
        self.stream.send(&self.coder, Picture::from_frame(frame));
        Ok(())
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        let (packet, shown) = self.stream.receive()?;
        #[cfg(test)]
        {
            self.last = Some(shown);
        }
        #[cfg(not(test))]
        drop(shown);
        Some(packet)
    }

    fn flush(&mut self) -> Result<()> {
        self.stream.flush(&self.coder);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
