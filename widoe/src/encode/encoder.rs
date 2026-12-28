//! The encoders behind the trait of this library.

use super::{EncodedPacket, VideoEncoder, adapter::error};
use crate::{
    encoders::common,
    error::{Error, Result},
    media::{Chroma, ColorInfo, Frame, Matrix, Plane, VideoCodec},
};

fn common_frame<S: Clone>(frame: &Frame, planes: [&Vec<S>; 3], alpha: Option<Vec<S>>) -> common::Frame<S> {
    common::Frame {
        width: frame.width,
        height: frame.height,
        planes: planes.map(Vec::clone),
        full_range: frame.color.full_range,
        color_codes: ColorInfo {
            matrix: frame.assumed_matrix(),
            ..frame.color
        }
        .codes(),
        alpha,
    }
}

/// The transparency of a picture, which is opaque when it has none.
fn alpha_of(frame: &Frame) -> Plane {
    frame.alpha.clone().unwrap_or_else(|| {
        let opaque = u16::MAX >> 16_u8.saturating_sub(frame.bit_depth);
        Plane::U16(vec![opaque; frame.width as usize * frame.height as usize])
    })
}

pub(super) struct Adapter<E> {
    pub codec: VideoCodec,
    pub bit_depth: u8,
    pub chroma: Chroma,
    pub is_rgb: bool,
    pub has_alpha: bool,
    pub encoder: E,
}

impl<E: common::VideoEncoder> VideoEncoder for Adapter<E> {
    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn codec_config(&self) -> Vec<u8> {
        self.encoder.codec_config()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        let refuse = |what: String| Err(Error::Unsupported(what));
        if frame.chroma != self.chroma {
            return refuse("a picture with another chroma sampling than the encoder has".to_owned());
        }
        if self.is_rgb != (frame.color.matrix == Matrix::Identity) {
            return refuse("a picture of other colours than the encoder was made for".to_owned());
        }
        if frame.bit_depth != self.bit_depth {
            return refuse(format!(
                "a picture of {} bits for an encoder of {}",
                frame.bit_depth, self.bit_depth
            ));
        }
        let alpha = self.has_alpha.then(|| alpha_of(frame));
        let result = match &frame.planes {
            [Plane::U8(luma), Plane::U8(cb), Plane::U8(cr)] => {
                let alpha = alpha.map(|alpha| match alpha {
                    Plane::U8(samples) => samples,
                    Plane::U16(samples) => samples.into_iter().map(|sample| sample as u8).collect(),
                });
                self.encoder.send(&common_frame(frame, [luma, cb, cr], alpha))
            }
            [Plane::U16(luma), Plane::U16(cb), Plane::U16(cr)] => {
                let alpha = alpha.map(|alpha| match alpha {
                    Plane::U8(samples) => samples.into_iter().map(u16::from).collect(),
                    Plane::U16(samples) => samples,
                });
                self.encoder.send_deep(&common_frame(frame, [luma, cb, cr], alpha))
            }
            _ => return refuse("planes with samples of different sizes".to_owned()),
        };
        result.map_err(error)
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.encoder.receive()
    }

    fn flush(&mut self) -> Result<()> {
        self.encoder.flush().map_err(error)
    }
}
