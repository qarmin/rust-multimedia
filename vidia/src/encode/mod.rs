//! Encoders and muxers: new files made from decoded frames. Nothing here reads an old file. The work is done by `encoders`; this module puts them behind the types of the library.

mod adapter;
mod config;
mod convert;
mod deinterlace;
mod denoise;
#[cfg(any(
    feature = "encode-mjpeg",
    feature = "encode-h264",
    feature = "encode-vp8",
    feature = "encode-hevc",
    feature = "encode-av1",
    feature = "encode-mpeg4",
    feature = "encode-mpeg2",
    feature = "encode-ffv1",
    feature = "encode-vp9"
))]
mod encoder;
#[cfg(feature = "encode-hardware")]
pub mod hardware;
#[cfg(any(feature = "mux-mp4", feature = "mux-avi", feature = "mux-mkv", feature = "mux-ivf"))]
pub mod mux;

#[cfg(feature = "transcode")]
pub(crate) use adapter::sampling_of;
pub use config::{
    DecoderBuffer, EncodedPacket, EncoderConfig, EncoderInfo, FrameDuration, NoQuality, NoSpeed, Quality, Rate,
    Sampling, Speed, VideoEncoder,
};
pub use convert::{crop, crop_to_even, frame_from_rgb, to_bit_depth, to_sampling, to_yuv420};
pub use deinterlace::Deinterlacer;
pub use denoise::NoiseFilter;

pub use crate::decoders::common::Scaler;
use crate::{
    error::{Error, Result},
    media::VideoCodec,
};

const NTSC_DENOMINATOR: u32 = 1001;
const NTSC_RATES: [u32; 4] = [24_000, 30_000, 48_000, 60_000];

/// How long a picture is shown at so many of them a second. Rates such as 29.97 become 30000/1001 and not 29970/1000.
pub fn frame_duration(rate: f64) -> FrameDuration {
    const TOLERANCE: f64 = 0.001;
    const MILLI: u32 = 1000;
    /// MPEG-4 has no more ticks a second.
    const MOST_TICKS: f64 = 65_535.0;
    for numerator in NTSC_RATES {
        let ntsc = f64::from(numerator) / f64::from(NTSC_DENOMINATOR);
        if (rate / ntsc - 1.0).abs() < TOLERANCE && (rate - rate.round()).abs() > f64::EPSILON {
            return FrameDuration::new(NTSC_DENOMINATOR, numerator);
        }
    }
    let ticks = if rate * f64::from(MILLI) > MOST_TICKS {
        MILLI / 100
    } else {
        MILLI
    };
    FrameDuration::new(ticks, (rate * f64::from(ticks)).round().max(1.0) as u32)
}

/// What containers write about a new video.
#[cfg(feature = "transcode")]
pub(crate) struct Described {
    pub(crate) config: Vec<u8>,
    pub(crate) matroska_id: &'static str,
    pub(crate) mp4_entry: Vec<u8>,
}

#[cfg(feature = "transcode")]
pub(crate) fn describe(codec: VideoCodec, config: &EncoderConfig, codec_config: Vec<u8>) -> Result<Described> {
    use crate::encoders::{
        common::{Codec, VideoStream},
        mux::{matroska_codec_id, mp4_sample_entry},
    };
    let codec = adapter::codec_of(codec).ok_or_else(|| Error::Unsupported(format!("writing {codec}")))?;
    let stream = VideoStream::new(codec, config, codec_config);
    Ok(Described {
        matroska_id: matroska_codec_id(codec),
        mp4_entry: mp4_sample_entry(&stream, &[]),
        // that of VP9 is only for MP4, whose entry holds it already
        config: if codec == Codec::Vp9 {
            Vec::new()
        } else {
            stream.codec_config
        },
    })
}

/// An encoder whose stream stands in a track together with another one.
#[cfg(feature = "smart-cut")]
pub(crate) fn open_h264_beside(
    config: EncoderConfig,
    numbers: crate::encoders::h264::SetNumbers,
    look: crate::encoders::common::Look,
) -> Result<Box<dyn VideoEncoder + Send>> {
    let (bit_depth, chroma) = (config.bit_depth, adapter::chroma_of(config.sampling));
    let encoder = crate::encoders::h264::H264Encoder::new(config).map_err(adapter::error)?;
    let encoder = encoder.beside_other(numbers, look).map_err(adapter::error)?;
    Ok(Box::new(encoder::Adapter {
        codec: VideoCodec::H264,
        bit_depth,
        chroma,
        is_rgb: false,
        has_alpha: false,
        encoder,
    }))
}

#[cfg(feature = "smart-cut")]
pub(crate) fn open_hevc_beside(
    config: EncoderConfig,
    numbers: crate::encoders::hevc::SetNumbers,
    look: crate::encoders::common::Look,
) -> Result<Box<dyn VideoEncoder + Send>> {
    let (bit_depth, chroma) = (config.bit_depth, adapter::chroma_of(config.sampling));
    let encoder = crate::encoders::hevc::HevcEncoder::beside_other(config, numbers, look).map_err(adapter::error)?;
    Ok(Box::new(encoder::Adapter {
        codec: VideoCodec::Hevc,
        bit_depth,
        chroma,
        is_rgb: false,
        has_alpha: false,
        encoder,
    }))
}

/// A packet as MP4 and Matroska hold it.
#[cfg(feature = "transcode")]
pub(crate) fn as_stored(codec: VideoCodec, packet: EncodedPacket) -> EncodedPacket {
    let Some(codec) = adapter::codec_of(codec) else {
        return packet;
    };
    EncodedPacket {
        data: crate::encoders::mux::stored_packet(codec, packet.data),
        ..packet
    }
}

/// One arm for each encoder that is part of this build.
macro_rules! encoders {
    ($($feature:literal $codec:ident $make:expr;)*) => {
        fn is_built(codec: VideoCodec) -> bool {
            match codec {
                $(VideoCodec::$codec => cfg!(feature = $feature),)*
                _ => false,
            }
        }

        /// Creates the encoder of a codec.
        pub fn open(codec: VideoCodec, config: EncoderConfig) -> Result<Box<dyn VideoEncoder + Send>> {
            if let Some(codec) = adapter::codec_of(codec) {
                config.validate(codec).map_err(adapter::error)?;
            }
            match codec {
                $(#[cfg(feature = $feature)]
                VideoCodec::$codec => Ok(Box::new(encoder::Adapter {
                    codec,
                    bit_depth: config.bit_depth,
                    chroma: adapter::chroma_of(config.sampling),
                    is_rgb: config.is_rgb,
                    has_alpha: config.has_alpha,
                    encoder: $make(config).map_err(adapter::error)?,
                })),)*
                codec => Err(Error::Unsupported(format!("encoding {codec}"))),
            }
        }
    };
}

encoders! {
    "encode-h264" H264 crate::encoders::h264::H264Encoder::new;
    "encode-hevc" Hevc crate::encoders::hevc::HevcEncoder::new;
    "encode-av1" Av1 |config| Ok(crate::encoders::av1::Av1Encoder::new(config));
    "encode-vp8" Vp8 |config| Ok(crate::encoders::vp8::Vp8Encoder::new(config));
    "encode-vp9" Vp9 crate::encoders::vp9::Vp9Encoder::new;
    "encode-mjpeg" Mjpeg |config| Ok(crate::encoders::mjpeg::MjpegEncoder::new(config));
    "encode-mpeg4" Mpeg4Part2 crate::encoders::mpeg4::Mpeg4Encoder::new;
    "encode-mpeg2" Mpeg2 crate::encoders::mpeg2::Mpeg2Encoder::new;
    "encode-ffv1" Ffv1 |config| Ok(crate::encoders::ffv1::Ffv1Encoder::new(config));
}
