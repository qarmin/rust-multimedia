//! Writing a finished file: packets go to the file as they come, the headers and indexes are written at the end.

use std::io::{self, Seek, Write};

use super::{EncodedPacket, EncoderConfig, FrameDuration, adapter};
pub use crate::encoders::mux::{MuxerOptions, SoundCodec, SoundStream};
use crate::{
    encoders::{common, mux as inner},
    error::{Error, Result},
    format::ContainerFormat,
    media::VideoCodec,
};

/// What a muxer needs to know about the one video track it writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoStream {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub frame_duration: FrameDuration,
    /// `avcC` for H.264, `hvcC` for HEVC, `av1C` for AV1, `vpcC` for VP9, the configuration record for FFV1, empty for Motion JPEG and VP8.
    pub codec_config: Vec<u8>,
}

impl VideoStream {
    pub fn new(codec: VideoCodec, config: &EncoderConfig, codec_config: Vec<u8>) -> Self {
        Self {
            codec,
            width: config.width,
            height: config.height,
            frame_duration: config.frame_duration,
            codec_config,
        }
    }
}

fn stream_of(stream: &VideoStream, container: ContainerFormat) -> Result<common::VideoStream> {
    let codec = adapter::codec_of(stream.codec)
        .ok_or_else(|| Error::Unsupported(format!("writing {} into {container}", stream.codec)))?;
    Ok(common::VideoStream {
        codec,
        width: stream.width,
        height: stream.height,
        frame_duration: stream.frame_duration,
        codec_config: stream.codec_config.clone(),
    })
}

const fn container_of(format: ContainerFormat) -> Option<common::Container> {
    match format {
        ContainerFormat::Mp4 => Some(common::Container::Mp4),
        ContainerFormat::Matroska => Some(common::Container::Matroska),
        ContainerFormat::Avi => Some(common::Container::Avi),
        ContainerFormat::Ivf => Some(common::Container::Ivf),
        _ => None,
    }
}

pub struct Muxer<W: Write + Seek>(inner::Muxer<W>);

impl<W: Write + Seek> Muxer<W> {
    pub fn new(format: ContainerFormat, writer: W, stream: &VideoStream) -> Result<Self> {
        Self::with_options(format, writer, stream, &MuxerOptions::default())
    }

    /// The same with sound, with tags, or with the index of MP4 in front of the pictures.
    pub fn with_options(
        format: ContainerFormat,
        writer: W,
        stream: &VideoStream,
        options: &MuxerOptions,
    ) -> Result<Self> {
        let container = container_of(format)
            .ok_or_else(|| Error::Unsupported(format!("writing {} into {format}", stream.codec)))?;
        inner::Muxer::with_options(container, writer, &stream_of(stream, format)?, options)
            .map(Self)
            .map_err(adapter::error)
    }

    pub fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        self.0.write(packet)
    }

    /// Writes the next packet of [`MuxerOptions::sound`], with `samples` samples of each channel. The packets follow each other
    /// without a gap from the start of the video on. Players want them near the pictures of the same time in the file, so
    /// write a packet as soon as the pictures from before it are written.
    pub fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        self.0.write_sound(data, samples)
    }

    pub fn finish(self) -> io::Result<W> {
        self.0.finish()
    }
}

/// Writes MP4 in fragments, one for each key picture. What was written stays playable when the program breaks off, and
/// nothing written is changed later, so that the output may be a connection to somebody who watches. Some editors do not open
/// such files.
#[cfg(feature = "mux-mp4")]
pub struct FragmentedMp4<W: Write>(inner::FragmentedMp4<W>);

#[cfg(feature = "mux-mp4")]
impl<W: Write> FragmentedMp4<W> {
    /// Nothing is written before the first picture. [`MuxerOptions::expected_pictures`] has no meaning here.
    pub fn new(writer: W, stream: &VideoStream, options: &MuxerOptions) -> Result<Self> {
        inner::FragmentedMp4::new(writer, &stream_of(stream, ContainerFormat::Mp4)?, options)
            .map(Self)
            .map_err(adapter::error)
    }

    pub fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        self.0.write(packet)
    }

    /// Like [`Muxer::write_sound`]. The sound goes out with the pictures before the next key picture.
    pub fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        self.0.write_sound(data, samples)
    }

    /// Writes what waits and an index for players that jump, and gives the output back.
    pub fn finish(self) -> io::Result<W> {
        self.0.finish()
    }
}
