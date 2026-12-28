//! MPEG-2 video, Main Profile: progressive frames, 4:2:0, with one vector of half sample precision per macroblock and direction. Pictures are predicted from those before them and, where the container allows it, others from both sides.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod coder;
mod header;
mod motion;
mod quant;
mod slice;
#[rustfmt::skip]
mod tables;
mod vlc;

#[cfg(test)]
use std::sync::Arc;

use coder::Coder;
use header::Sequence;
use vlc::Coefficients;

#[cfg(test)]
use crate::encoders::common::blocks::Reference;
use crate::encoders::common::{
    BT601, Codec, EncodedPacket, EncoderConfig, Error, Frame, Result, VideoEncoder,
    blocks::{Picture, Stream},
    check_frame,
};

/// The lowest sample and the number of steps above it.
const LUMA_RANGE: (u32, u32) = (16, 219);
const CHROMA_RANGE: (u32, u32) = (16, 224);
/// The first header has only the lower bits of a side, which may not all be zero.
const FORBIDDEN_SIDE_STEP: u32 = 1 << 12;

pub struct Mpeg2Encoder {
    config: EncoderConfig,
    sequence: Sequence,
    coder: Coder,
    stream: Stream,
    #[cfg(test)]
    last: Option<Arc<Reference>>,
}

/// The frame in limited range, the only one of MPEG-2.
fn narrowed(frame: &Frame) -> Frame {
    let mut narrow = frame.clone();
    narrow.full_range = false;
    for (plane, (black, steps)) in narrow.planes.iter_mut().zip([LUMA_RANGE, CHROMA_RANGE, CHROMA_RANGE]) {
        let table: [u8; 256] = std::array::from_fn(|value| (black + (value as u32 * steps + 127) / 255) as u8);
        for sample in plane {
            *sample = table[usize::from(*sample)];
        }
    }
    narrow
}

impl Mpeg2Encoder {
    pub fn new(config: EncoderConfig) -> Result<Self> {
        config.validate(Codec::Mpeg2)?;
        let (width, height) = (config.width, config.height);
        if width.is_multiple_of(FORBIDDEN_SIDE_STEP) || height.is_multiple_of(FORBIDDEN_SIDE_STEP) {
            return Err(Error::Unsupported(format!("MPEG-2 pictures of {width}x{height}")));
        }
        let duration = config.frame_duration;
        let frames_per_second = f64::from(duration.denominator) / f64::from(duration.numerator.max(1));
        let sequence = Sequence {
            width: config.width,
            height: config.height,
            frames_per_second,
            reorder: config.reorders(),
            buffer: config.decoder_buffer,
        };
        Ok(Self {
            config,
            sequence,
            coder: Coder {
                book: Coefficients::first(),
                intra_book: Coefficients::second(),
                header: header::sequence_header(sequence, BT601),
            },
            stream: Stream::new(&config),
            #[cfg(test)]
            last: None,
        })
    }
}

impl VideoEncoder for Mpeg2Encoder {
    fn codec(&self) -> Codec {
        Codec::Mpeg2
    }

    fn codec_config(&self) -> Vec<u8> {
        self.coder.header.clone()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_frame(frame, &self.config)?;
        if self.stream.is_new() {
            self.coder.header = header::sequence_header(self.sequence, frame.color_codes);
        }
        let source = if frame.full_range {
            Picture::from_frame(&narrowed(frame))
        } else {
            Picture::from_frame(frame)
        };
        self.stream.send(&self.coder, source);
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
