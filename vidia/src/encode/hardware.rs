//! Encoding by the graphics card, with the encoders of this library ready to take over.
//!
//! It is many times as fast as they are, takes hardly any of the processor, and makes larger files of the same quality.
//! [`codecs::hardware`](crate::codecs::hardware) tells what there is and keeps drivers away that crashed.

use super::{EncodedPacket, EncoderConfig, VideoEncoder, adapter, encoder::Adapter};
use crate::{
    codecs::hardware::Choice,
    error::{Error, Result},
    media::{Frame, VideoCodec},
};

type BoxedEncoder = Box<dyn VideoEncoder + Send>;

/// Creates an encoder that uses the graphics card where it can. The driver may refuse the codec, the size or the first
/// picture; then this library encodes instead, see [`VideoEncoder::refusal`]. When it fails later, so does the encoder,
/// because a stream cannot go on with other settings.
/// With [`Choice::without_software`] a refusal is an error instead.
///
/// [`EncoderConfig::threads`] and [`EncoderConfig::reorder`] only count without the hardware, [`EncoderConfig::speed`] as
/// far as the driver has levels for it.
pub fn open(codec: VideoCodec, config: EncoderConfig, choice: &Choice) -> Result<HardwareEncoder> {
    let known = adapter::codec_of(codec).ok_or_else(|| Error::Unsupported(format!("encoding {codec}")))?;
    config.validate(known).map_err(adapter::error)?;
    let engine = match crate::hw::open_encoder(known, config, choice) {
        Ok(opened) => Engine::Hardware(Box::new(Adapter {
            codec,
            bit_depth: config.bit_depth,
            chroma: adapter::chroma_of(config.sampling),
            is_rgb: config.is_rgb,
            has_alpha: config.has_alpha,
            encoder: opened.coder,
        })),
        Err(Error::Unsupported(reason)) if !choice.without_software => Engine::software(codec, config, reason)?,
        Err(error) => return Err(error),
    };
    Ok(HardwareEncoder {
        engine,
        codec,
        config,
        without_software: choice.without_software,
        has_begun: false,
    })
}

enum Engine {
    Hardware(BoxedEncoder),
    Software { encoder: BoxedEncoder, reason: String },
}

impl Engine {
    fn software(codec: VideoCodec, config: EncoderConfig, reason: String) -> Result<Self> {
        let encoder = super::open(codec, config)?;
        Ok(Self::Software { encoder, reason })
    }

    fn encoder(&self) -> &BoxedEncoder {
        match self {
            Self::Hardware(encoder) | Self::Software { encoder, .. } => encoder,
        }
    }

    fn encoder_mut(&mut self) -> &mut BoxedEncoder {
        match self {
            Self::Hardware(encoder) | Self::Software { encoder, .. } => encoder,
        }
    }
}

/// What [`open`] makes.
pub struct HardwareEncoder {
    engine: Engine,
    codec: VideoCodec,
    config: EncoderConfig,
    without_software: bool,
    /// The first picture is encoded, so the settings of the stream are fixed.
    has_begun: bool,
}

impl VideoEncoder for HardwareEncoder {
    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn codec_config(&self) -> Vec<u8> {
        self.engine.encoder().codec_config()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        let mut result = self.engine.encoder_mut().send(frame);
        let refusal = match (&self.engine, &result) {
            (Engine::Hardware(_), Err(Error::Unsupported(reason))) if !self.has_begun && !self.without_software => {
                Some(reason.clone())
            }
            _ => None,
        };
        if let Some(reason) = refusal {
            self.engine = Engine::software(self.codec, self.config, reason)?;
            result = self.engine.encoder_mut().send(frame);
        }
        self.has_begun |= result.is_ok();
        result
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.engine.encoder_mut().receive()
    }

    fn flush(&mut self) -> Result<()> {
        self.engine.encoder_mut().flush()
    }

    fn refusal(&self) -> Option<&str> {
        match &self.engine {
            Engine::Hardware(_) => None,
            Engine::Software { reason, .. } => Some(reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        encoders::common,
        media::{Chroma, ColorInfo, Plane},
    };

    /// Encodes some pictures before it fails.
    struct Fragile {
        pictures: usize,
        ready: Vec<EncodedPacket>,
    }

    impl common::VideoEncoder for Fragile {
        fn codec(&self) -> common::Codec {
            common::Codec::H264
        }

        fn codec_config(&self) -> Vec<u8> {
            Vec::new()
        }

        fn send(&mut self, _frame: &common::Frame) -> common::Result<()> {
            if self.pictures == 0 {
                return Err(common::Error::Unsupported("fragile".to_owned()));
            }
            self.pictures -= 1;
            self.ready.push(EncodedPacket {
                pts: 0,
                dts: 0,
                key: true,
                data: vec![1],
            });
            Ok(())
        }

        fn receive(&mut self) -> Option<EncodedPacket> {
            self.ready.pop()
        }

        fn flush(&mut self) -> common::Result<()> {
            Ok(())
        }
    }

    fn encoder(pictures: usize) -> HardwareEncoder {
        let config = EncoderConfig::new(32, 16, 25);
        let encoder = Fragile {
            pictures,
            ready: Vec::new(),
        };
        HardwareEncoder {
            engine: Engine::Hardware(Box::new(Adapter {
                codec: VideoCodec::H264,
                bit_depth: config.bit_depth,
                chroma: Chroma::Yuv420,
                is_rgb: false,
                has_alpha: false,
                encoder,
            })),
            codec: VideoCodec::H264,
            config,
            without_software: false,
            has_begun: false,
        }
    }

    fn frame() -> Frame {
        Frame {
            width: 32,
            height: 16,
            chroma: Chroma::Yuv420,
            bit_depth: 8,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [vec![90; 512], vec![120; 128], vec![130; 128]].map(Plane::U8),
            alpha: None,
        }
    }

    #[test]
    fn software_takes_over_with_the_first_picture() {
        let mut encoder = encoder(0);
        encoder.send(&frame()).unwrap();
        assert_eq!(encoder.refusal(), Some("fragile"));
        encoder.flush().unwrap();
        assert!(encoder.receive().unwrap().data.len() > 1);
        assert!(!encoder.codec_config().is_empty());
    }

    #[test]
    fn software_stays_away_where_it_is_not_wanted() {
        let mut encoder = encoder(0);
        encoder.without_software = true;
        encoder.send(&frame()).unwrap_err();
        assert_eq!(encoder.refusal(), None);
    }

    #[test]
    fn later_failures_are_told() {
        let mut encoder = encoder(1);
        encoder.send(&frame()).unwrap();
        encoder.send(&frame()).unwrap_err();
        assert_eq!(encoder.refusal(), None);
        assert_eq!(encoder.receive().unwrap().data, [1]);
    }
}
