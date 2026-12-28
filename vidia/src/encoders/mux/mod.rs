//! Writing a finished file: packets go to the file as they come, the headers and indexes are written at the end.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

#[cfg(feature = "mux-avi")]
mod avc;
#[cfg(feature = "mux-avi")]
mod avi;
#[cfg(feature = "mux-ivf")]
mod ivf;
#[cfg(feature = "mux-mkv")]
mod mkv;
#[cfg(feature = "mux-mp4")]
mod mp4;
mod sound;

use std::{
    borrow::Cow,
    io::{self, Seek, Write},
};

const TEMPORAL_DELIMITER_LENGTH: usize = 2;

pub use sound::{SoundCodec, SoundStream};

use crate::encoders::common::{Codec, Container, EncodedPacket, EncoderInfo, Error, Result, VideoStream};

enum Inner<W: Write + Seek> {
    #[cfg(feature = "mux-mp4")]
    Mp4(mp4::Mp4Muxer<W>),
    #[cfg(feature = "mux-avi")]
    Avi(avi::AviMuxer<W>),
    #[cfg(feature = "mux-mkv")]
    Mkv(mkv::MkvMuxer<W>),
    #[cfg(feature = "mux-ivf")]
    Ivf(ivf::IvfMuxer<W>),
}

/// What a new file gets besides the video. By default nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MuxerOptions {
    /// Names and values for the whole file, but not in IVF. Matroska has a list of
    /// [official names](https://www.matroska.org/technical/tagging.html); MP4 takes `TITLE`, `ARTIST`, `COMPOSER`, `GENRE`,
    /// `DATE`, `DATE_RELEASED`, `COMMENT`, `DESCRIPTION`, `SYNOPSIS` and `COPYRIGHT` of them and refuses all others, AVI the
    /// same without `COMPOSER` and `SYNOPSIS`.
    pub tags: Vec<(String, String)>,
    /// How many pictures will come at most, only for MP4: keeps room for the index in front of the pictures, so that a
    /// player on a network can begin before it has the whole file. When more come, the index is at the end as without it.
    pub expected_pictures: Option<u32>,
    /// Sound that goes along with the video, but not in IVF; its packets come through [`Muxer::write_sound`]. AVI takes only
    /// MP3 and cannot say that its first samples are not to be heard, so [`SoundStream::lead`] has no meaning there.
    pub sound: Option<SoundStream>,
}

/// Writes one video track into a seekable output; call [`finish`](Self::finish) to get the file complete.
pub struct Muxer<W: Write + Seek> {
    inner: Inner<W>,
    /// AV1 outside IVF goes without the temporal delimiter at the start of every packet.
    strip_delimiter: bool,
    has_both_times: bool,
}

impl<W: Write + Seek> Muxer<W> {
    /// Starts a file in `format`; the codec has to be one that the format can carry.
    pub fn with_options(format: Container, writer: W, stream: &VideoStream, options: &MuxerOptions) -> Result<Self> {
        let unsupported = || Error::Unsupported(format!("{} in {format}", stream.codec));
        let io_error = |source: io::Error| Error::Unsupported(format!("writing the file: {source}"));
        if !EncoderInfo::of(stream.codec).containers.contains(&format) {
            return Err(unsupported());
        }
        if !matches!(format, Container::Mp4 | Container::Matroska | Container::Avi) && !options.tags.is_empty() {
            return Err(Error::Unsupported(format!("tags in {format}")));
        }
        if let Some(sound) = &options.sound {
            let has_place = match format {
                Container::Mp4 | Container::Matroska => true,
                #[cfg(feature = "mux-avi")]
                Container::Avi => avi::holds(sound.codec),
                _ => false,
            };
            if !has_place {
                return Err(Error::Unsupported(format!("{:?} in {format}", sound.codec)));
            }
            sound.check()?;
        }
        let sound = options.sound.as_ref();
        let inner = match format {
            #[cfg(feature = "mux-mp4")]
            Container::Mp4 => {
                let user_data = mp4::user_data(&options.tags)?;
                let muxer = mp4::Mp4Muxer::new(writer, stream, sound, user_data, options.expected_pictures);
                Inner::Mp4(muxer.map_err(io_error)?)
            }
            #[cfg(feature = "mux-avi")]
            Container::Avi => {
                let texts = avi::texts(&options.tags)?;
                Inner::Avi(avi::AviMuxer::new(writer, stream, sound, &texts).map_err(io_error)?)
            }
            #[cfg(feature = "mux-mkv")]
            Container::Matroska => {
                Inner::Mkv(mkv::MkvMuxer::new(writer, stream, sound, &options.tags).map_err(io_error)?)
            }
            #[cfg(feature = "mux-ivf")]
            Container::Ivf => Inner::Ivf(ivf::IvfMuxer::new(writer, stream).map_err(io_error)?),
            #[allow(
                unreachable_patterns,
                clippy::allow_attributes,
                reason = "every container may be switched off by its feature"
            )]
            _ => {
                let _ = (writer, io_error, sound);
                return Err(Error::Unsupported(format!("writing {format}")));
            }
        };
        Ok(Self {
            inner,
            strip_delimiter: stream.codec == Codec::Av1 && format != Container::Ivf,
            has_both_times: matches!(format, Container::Mp4 | Container::Matroska),
        })
    }

    /// Fails for a picture that is not shown when it is decoded in a container that has no place for both times.
    pub fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        if packet.pts != packet.dts && !self.has_both_times {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pictures in another order than they are shown need MP4 or Matroska",
            ));
        }
        self.write_packet(&prepared(packet, self.strip_delimiter))
    }

    fn write_packet(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        match &mut self.inner {
            #[cfg(feature = "mux-mp4")]
            Inner::Mp4(muxer) => muxer.write(packet),
            #[cfg(feature = "mux-avi")]
            Inner::Avi(muxer) => muxer.write(packet),
            #[cfg(feature = "mux-mkv")]
            Inner::Mkv(muxer) => muxer.write(packet),
            #[cfg(feature = "mux-ivf")]
            Inner::Ivf(muxer) => muxer.write(packet),
        }
    }

    /// Writes the next packet of [`MuxerOptions::sound`], with `samples` samples of each channel. The packets follow each other
    /// without a gap from the start of the video on. Players want them near the pictures of the same time in the file, so
    /// write a packet as soon as the pictures from before it are written.
    pub fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        match &mut self.inner {
            #[cfg(feature = "mux-mp4")]
            Inner::Mp4(muxer) => muxer.write_sound(data, samples),
            #[cfg(feature = "mux-mkv")]
            Inner::Mkv(muxer) => muxer.write_sound(data, samples),
            #[cfg(feature = "mux-avi")]
            Inner::Avi(muxer) => muxer.write_sound(data, samples),
            #[allow(
                unreachable_patterns,
                clippy::allow_attributes,
                reason = "every container may be switched off by its feature"
            )]
            _ => {
                let _ = (data, samples);
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a file without a track for sound",
                ))
            }
        }
    }

    /// Writes the indexes and headers that are known only now, and gives the output back.
    pub fn finish(self) -> io::Result<W> {
        match self.inner {
            #[cfg(feature = "mux-mp4")]
            Inner::Mp4(muxer) => muxer.finish(),
            #[cfg(feature = "mux-avi")]
            Inner::Avi(muxer) => muxer.finish(),
            #[cfg(feature = "mux-mkv")]
            Inner::Mkv(muxer) => muxer.finish(),
            #[cfg(feature = "mux-ivf")]
            Inner::Ivf(muxer) => muxer.finish(),
        }
    }
}

/// The packet as the container holds it.
fn prepared(packet: &EncodedPacket, strip_delimiter: bool) -> Cow<'_, EncodedPacket> {
    if strip_delimiter {
        let data = without_delimiter(&packet.data).to_vec();
        Cow::Owned(EncodedPacket { data, ..*packet })
    } else {
        Cow::Borrowed(packet)
    }
}

/// Writes MP4 in fragments, one for each key picture. What was written stays playable when nothing follows, and nothing
/// written is changed later, so that the output may be a connection to somebody who watches.
#[cfg(feature = "mux-mp4")]
pub struct FragmentedMp4<W: Write> {
    muxer: mp4::FragmentedMuxer<W>,
    strip_delimiter: bool,
}

#[cfg(feature = "mux-mp4")]
impl<W: Write> FragmentedMp4<W> {
    /// Nothing is written before the first picture. [`MuxerOptions::expected_pictures`] has no meaning here.
    pub fn new(writer: W, stream: &VideoStream, options: &MuxerOptions) -> Result<Self> {
        let format = Container::Mp4;
        if !EncoderInfo::of(stream.codec).containers.contains(&format) {
            return Err(Error::Unsupported(format!("{} in {format}", stream.codec)));
        }
        if let Some(sound) = &options.sound {
            sound.check()?;
        }
        let user_data = mp4::user_data(&options.tags)?;
        Ok(Self {
            muxer: mp4::FragmentedMuxer::new(writer, stream, options.sound.as_ref(), user_data),
            strip_delimiter: stream.codec == Codec::Av1,
        })
    }

    pub fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        self.muxer.write(&prepared(packet, self.strip_delimiter))
    }

    /// Like [`Muxer::write_sound`]. The sound goes out with the pictures before the next key picture.
    pub fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        self.muxer.write_sound(data, samples)
    }

    /// Writes what waits and an index for players that jump, and gives the output back.
    pub fn finish(self) -> io::Result<W> {
        self.muxer.finish()
    }
}

fn without_delimiter(data: &[u8]) -> &[u8] {
    data.get(TEMPORAL_DELIMITER_LENGTH..).unwrap_or(data)
}

/// What an encoder made as MP4 and Matroska have it.
pub fn stored_packet(codec: Codec, data: Vec<u8>) -> Vec<u8> {
    if codec == Codec::Av1 {
        without_delimiter(&data).to_vec()
    } else {
        data
    }
}

/// The box that describes a video in `stsd` of an MP4 file, with `extras` as its last boxes.
#[cfg(feature = "mux-mp4")]
pub fn mp4_sample_entry(stream: &VideoStream, extras: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    mp4::sample_entry(&mut out, stream, extras);
    out
}

/// The same for MPEG-1, which has no encoder. `config` is the header of its sequence.
#[cfg(feature = "mux-mp4")]
pub fn mp4_sample_entry_of_mpeg1(size: (u32, u32), config: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    mp4::mpeg1_entry(&mut out, size, config);
    out
}

/// The same for a codec without an encoder, by its name; `settings` are the boxes that describe it.
#[cfg(feature = "mux-mp4")]
pub fn mp4_sample_entry_named(name: [u8; 4], size: (u32, u32), settings: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    mp4::visual_entry(&mut out, name, size, |out| out.extend_from_slice(settings));
    out
}

/// How Matroska names a codec.
#[cfg(feature = "mux-mkv")]
pub const fn matroska_codec_id(codec: Codec) -> &'static str {
    mkv::codec_id(codec)
}

/// Number of bytes that the length of every NAL unit takes in the packets of the encoders.
pub const NAL_LENGTH_BYTES: usize = 4;
