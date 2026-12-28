use std::{fmt, str::FromStr};

use crate::encoders::common::{
    buffer::DecoderBuffer,
    frame::{Frame, Sampling},
    rate::{MAX_QP, MIN_QP},
    rate_target::{Budget, Quality, Rate},
};

/// How long one picture is shown, as a rational number of seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameDuration {
    pub numerator: u32,
    pub denominator: u32,
}

impl FrameDuration {
    pub const fn new(numerator: u32, denominator: u32) -> Self {
        Self { numerator, denominator }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Vp8,
    Vp9,
    Mjpeg,
    Mpeg4,
    Mpeg2,
    Ffv1,
}

impl Codec {
    pub const ALL: [Self; 9] = [
        Self::H264,
        Self::Hevc,
        Self::Av1,
        Self::Vp8,
        Self::Vp9,
        Self::Mjpeg,
        Self::Mpeg4,
        Self::Mpeg2,
        Self::Ffv1,
    ];
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
            Self::Mjpeg => "Motion JPEG",
            Self::Mpeg4 => "MPEG-4 Part 2",
            Self::Mpeg2 => "MPEG-2",
            Self::Ffv1 => "FFV1",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Matroska,
    Avi,
    Ivf,
}

impl fmt::Display for Container {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Mp4 => "MP4",
            Self::Matroska => "Matroska",
            Self::Avi => "AVI",
            Self::Ivf => "IVF",
        })
    }
}

/// How long the encoder may look for smaller files. A faster one takes less time and more bytes at equal quality, for
/// every codec; those that know fewer steps say so in [`EncoderInfo::speeds`](crate::encoders::common::EncoderInfo::speeds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Speed {
    Fast,
    #[default]
    Balanced,
    Slow,
}

impl Speed {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Balanced, Self::Slow];

    const fn name(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Slow => "slow",
        }
    }
}

impl fmt::Display for Speed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoSpeed;

impl fmt::Display for NoSpeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a speed is one of ")?;
        for (index, speed) in Speed::ALL.into_iter().enumerate() {
            write!(f, "{}{speed}", if index == 0 { "" } else { ", " })?;
        }
        Ok(())
    }
}

impl std::error::Error for NoSpeed {}

impl FromStr for Speed {
    type Err = NoSpeed;

    fn from_str(text: &str) -> Result<Self, NoSpeed> {
        let is_called = |speed: &Self| text.eq_ignore_ascii_case(speed.name());
        Self::ALL.into_iter().find(is_called).ok_or(NoSpeed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    /// Bits of a sample, one of [`EncoderInfo::bit_depths`](crate::encoders::common::EncoderInfo::bit_depths). Frames have to have the same.
    pub bit_depth: u8,
    /// One of [`EncoderInfo::samplings`](crate::encoders::common::EncoderInfo::samplings). Frames have to have the same.
    pub sampling: Sampling,
    /// The planes are green, blue and red instead of luma and chroma, in 4:4:4; only for encoders with
    /// [`EncoderInfo::takes_rgb`](crate::encoders::common::EncoderInfo::takes_rgb).
    pub is_rgb: bool,
    /// Every frame brings its transparency, [`Frame::alpha`]; only for encoders with
    /// [`EncoderInfo::takes_alpha`](crate::encoders::common::EncoderInfo::takes_alpha).
    pub has_alpha: bool,
    /// Duration of one frame; the time base of the packets.
    pub frame_duration: FrameDuration,
    pub rate: Rate,
    /// Keeps pictures so small that a player with this buffer never waits for one, as far as the coarsest quantiser allows; only together with a
    /// [`rate`](Self::rate) that limits the bits, and only for encoders with [`EncoderInfo::limits_buffer`](crate::encoders::common::EncoderInfo::limits_buffer).
    pub decoder_buffer: Option<DecoderBuffer>,
    pub speed: Speed,
    /// Threads that the encoder may use; 1 keeps the work in the thread that calls it.
    pub threads: usize,
    /// Largest distance between pictures that can be decoded alone; 1 makes every picture one of them.
    pub keyframe_interval: u32,
    /// Leaves out what decades old players and simple hardware cannot show, for larger files: H.264 is Baseline, MPEG-4 the Simple Profile,
    /// and no codec reorders pictures.
    pub for_old_players: bool,
    /// The container has room for two times of each packet, which MP4 and Matroska have, so that pictures may be predicted from later ones
    /// where the codec can do that. Packets then come in another order than the pictures are shown and only after some more of them.
    pub reorder: bool,
}

impl EncoderConfig {
    pub const DEFAULT_KEYFRAME_INTERVAL: u32 = 250;

    pub fn new(width: u32, height: u32, frames_per_second: u32) -> Self {
        Self {
            width,
            height,
            bit_depth: 8,
            sampling: Sampling::Yuv420,
            is_rgb: false,
            has_alpha: false,
            frame_duration: FrameDuration::new(1, frames_per_second),
            rate: Rate::Quality(Quality::default()),
            decoder_buffer: None,
            speed: Speed::default(),
            threads: 1,
            keyframe_interval: Self::DEFAULT_KEYFRAME_INTERVAL,
            for_old_players: false,
            reorder: false,
        }
    }

    /// What a controller of the bit rate has to keep, `None` when the quality alone decides.
    pub fn budget(&self) -> Option<Budget> {
        /// Bits for each sample of luma that ordinary video takes with [`USUAL_QP`].
        const USUAL_BITS: f64 = 0.1;
        const USUAL_QP: f64 = 27.0;
        const QP_PER_DOUBLING: f64 = 6.0;
        let bits_per_second = self.rate.bits_per_second()?;
        let seconds = f64::from(self.frame_duration.numerator) / f64::from(self.frame_duration.denominator);
        let samples = f64::from(self.width) * f64::from(self.height);
        let bits = f64::from(bits_per_second) * seconds / samples;
        let likely_qp = USUAL_QP - QP_PER_DOUBLING * (bits / USUAL_BITS).log2();
        let finest_qp = match self.rate {
            Rate::Capped { quality, .. } => quality.qp(),
            _ => MIN_QP,
        };
        Some(Budget {
            bits_per_second,
            first_qp: likely_qp.clamp(finest_qp, MAX_QP),
            finest_qp,
        })
    }

    /// Whether pictures are predicted from later ones.
    pub const fn reorders(&self) -> bool {
        self.reorder && !self.for_old_players
    }
}

/// One coded picture; they come in the order in which they are decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    /// When the picture is shown, in frames counted from the first one sent.
    pub pts: i64,
    /// When it is decoded: one more than that of the packet before and never above `pts`, so the first ones are negative when pictures are
    /// reordered.
    pub dts: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

pub trait VideoEncoder {
    fn codec(&self) -> Codec;

    /// `avcC`, `hvcC`, `av1C` or whatever else the muxer must store before the first packet; valid after the first
    /// [`send`](Self::send).
    fn codec_config(&self) -> Vec<u8>;

    /// Encodes one frame of the configured size.
    fn send(&mut self, frame: &Frame) -> Result<()>;

    /// The same with samples of the [`bit_depth`](EncoderConfig::bit_depth) that was asked for when that is more than eight.
    fn send_deep(&mut self, _frame: &Frame<u16>) -> Result<()> {
        Err(Error::Unsupported(format!(
            "{} with samples of more than 8 bits",
            self.codec()
        )))
    }

    fn receive(&mut self) -> Option<EncodedPacket>;

    /// Encodes the pictures that are held back, which there may be without [`reorder`](EncoderConfig::reorder) too.
    fn flush(&mut self) -> Result<()>;
}

impl<E: VideoEncoder + ?Sized> VideoEncoder for Box<E> {
    fn codec(&self) -> Codec {
        (**self).codec()
    }

    fn codec_config(&self) -> Vec<u8> {
        (**self).codec_config()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        (**self).send(frame)
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<()> {
        (**self).send_deep(frame)
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        (**self).receive()
    }

    fn flush(&mut self) -> Result<()> {
        (**self).flush()
    }
}

/// What a muxer needs to know about the one video track it writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoStream {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub frame_duration: FrameDuration,
    /// `avcC` for H.264, `hvcC` for HEVC, `av1C` for AV1, `vpcC` for VP9, the configuration record for FFV1, empty for Motion JPEG and VP8.
    pub codec_config: Vec<u8>,
}

impl VideoStream {
    pub fn new(codec: Codec, config: &EncoderConfig, codec_config: Vec<u8>) -> Self {
        Self {
            codec,
            width: config.width,
            height: config.height,
            frame_duration: config.frame_duration,
            codec_config,
        }
    }
}

/// Checks that the frame has the size that the encoder was made for, and is in 4:2:0.
pub fn check_frame<S>(frame: &Frame<S>, config: &EncoderConfig) -> Result<()> {
    check_sampled_frame(frame, config, Sampling::Yuv420)
}

/// The same for encoders that take other layouts.
pub fn check_sampled_frame<S>(frame: &Frame<S>, config: &EncoderConfig, sampling: Sampling) -> Result<()> {
    if (frame.width, frame.height) != (config.width, config.height) || !frame.has_planes_of(sampling) {
        return Err(Error::Unsupported(format!(
            "frame of {}x{} sent to an encoder of {}x{}",
            frame.width, frame.height, config.width, config.height
        )));
    }
    Ok(())
}
