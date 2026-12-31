//! Demuxers. Each one reads a borrowed byte slice (a mapped file) and never copies packet data it can lend.

#[cfg(feature = "asf")]
pub(crate) mod asf;
#[cfg(any(feature = "flv", feature = "mkv"))]
mod avc_record;
#[cfg(feature = "avi")]
mod avi;
#[cfg(feature = "convert")]
pub(crate) mod convert;
#[cfg(feature = "dv")]
mod dv;
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1"
))]
mod elementary;
#[cfg(feature = "flv")]
mod flv;
#[cfg(any(
    feature = "mkv",
    feature = "avi",
    feature = "ivf",
    feature = "flv",
    feature = "ogg",
    feature = "asf",
    feature = "mp4"
))]
mod fourcc;
#[cfg(any(feature = "convert", all(feature = "repair", feature = "mp4", feature = "h263")))]
mod h263;
#[cfg(feature = "ivf")]
mod ivf;
#[cfg(feature = "mkv")]
mod mkv;
#[cfg(feature = "mp4")]
pub(crate) mod mp4;
#[cfg(any(feature = "mpegts", feature = "mpegps"))]
mod mpeg;
#[cfg(feature = "mxf")]
mod mxf;
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "av1",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1",
    feature = "dv"
))]
#[cfg_attr(
    not(any(
        feature = "h264",
        feature = "hevc",
        feature = "av1",
        feature = "mpeg2",
        feature = "mpeg4",
        feature = "vc1"
    )),
    expect(dead_code, reason = "the frames of DV need no list of key pictures")
)]
mod numbered;
#[cfg(feature = "av1")]
pub(crate) mod obu;
#[cfg(feature = "ogg")]
mod ogg;
#[cfg(feature = "rewrite")]
pub(crate) mod output;
#[cfg(any(feature = "avi", feature = "mp4"))]
mod patch;
#[cfg(feature = "vc1")]
pub(crate) mod rcv;
#[cfg(feature = "rewrite")]
pub(crate) mod rewrite;
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1"
))]
mod telecine;
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1",
    feature = "mpegts",
    feature = "mpegps",
    feature = "mxf"
))]
#[cfg(all(
    feature = "repair",
    feature = "mp4",
    feature = "sound",
    any(feature = "mkv", feature = "flv", feature = "avi"),
    any(feature = "h264", feature = "hevc")
))]
pub(crate) mod undescribed;
#[cfg_attr(
    not(any(
        feature = "h264",
        feature = "hevc",
        feature = "mpeg2",
        feature = "mpeg4",
        feature = "vc1",
        feature = "mpegts",
        feature = "mpegps"
    )),
    expect(dead_code, reason = "a container that cuts nothing only asks what the units are")
)]
mod units;

use std::time::Duration;

#[cfg(feature = "asf")]
pub use asf::AsfDemuxer;
#[cfg(feature = "avi")]
pub use avi::AviDemuxer;
#[cfg(all(
    feature = "avi",
    feature = "repair",
    feature = "mp4",
    feature = "sound",
    any(feature = "h264", feature = "hevc")
))]
pub(crate) use avi::StreamKind;
#[cfg(feature = "dv")]
pub use dv::DvDemuxer;
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1"
))]
pub use elementary::ElementaryDemuxer;
#[cfg(feature = "flv")]
pub use flv::FlvDemuxer;
#[cfg(feature = "ivf")]
pub use ivf::IvfDemuxer;
#[cfg(feature = "mkv")]
pub use mkv::MkvDemuxer;
#[cfg(feature = "mp4")]
pub use mp4::Mp4Demuxer;
#[cfg(any(feature = "mpegts", feature = "mpegps"))]
pub use mpeg::MpegDemuxer;
#[cfg(feature = "mxf")]
pub use mxf::MxfDemuxer;
#[cfg(feature = "av1")]
pub use obu::ObuDemuxer;
#[cfg(feature = "ogg")]
pub use ogg::OggDemuxer;
#[cfg(feature = "rewrite")]
pub use output::Output;
#[cfg(feature = "vc1")]
pub use rcv::RcvDemuxer;

use crate::{
    error::{Error, Result},
    format::ContainerFormat,
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet},
};

/// What the header of a file tells about its length, which players show and use for their seek bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatedLength {
    /// Players find it without the header.
    Unneeded,
    /// The header leaves it out or says zero, as programs do that write the length only when a recording is finished.
    Missing,
    Told(Duration),
    /// Nothing shows that the file was finished, so this may be what its program expected.
    Expected(Duration),
}

pub trait Demuxer<'a> {
    fn info(&self) -> &MediaInfo;

    /// Damage of the container itself found so far that did not stop the demuxer.
    fn structure_errors(&self) -> &[Error];

    /// Unlike [`MediaInfo::duration`] never a guess from the packets.
    fn stated_length(&self) -> StatedLength {
        StatedLength::Unneeded
    }

    /// Next packet in file order, `None` at the end. Packets of one track always come in decoding order. After an
    /// error the demuxer may resynchronize and go on, so a checker keeps calling until `None`; every call makes progress.
    fn next_packet(&mut self) -> Result<Option<Packet<'a>>>;

    /// Starts again with the first packet of all tracks.
    fn rewind(&mut self);

    /// Continues with this track alone, from its last key packet shown at or before `pts` (or its first packet).
    fn seek(&mut self, track: u32, pts: i64) -> Result<()>;

    /// Another one in the same place, to go on from there more than once. It costs little: the data is only lent.
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a>;

    /// Compares the checksums the container stores while reading; a wrong one is an error of
    /// [`next_packet`](Self::next_packet), and the data is delivered after it all the same.
    fn verify_checksums(&mut self, _enabled: bool) {}
}

/// Opens the demuxer for the container that the first bytes announce.
pub fn open<'a>(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Box<dyn Demuxer<'a> + Send + 'a>> {
    let format = ContainerFormat::detect(data).ok_or(Error::UnknownFormat)?;
    match format {
        #[cfg(feature = "mp4")]
        ContainerFormat::Mp4 => Ok(Box::new(Mp4Demuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "avi")]
        ContainerFormat::Avi => Ok(Box::new(AviDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "mkv")]
        ContainerFormat::Matroska => Ok(Box::new(MkvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "ivf")]
        ContainerFormat::Ivf => Ok(Box::new(IvfDemuxer::new(data, limits, cancel)?)),
        #[cfg(any(
            feature = "h264",
            feature = "hevc",
            feature = "mpeg2",
            feature = "mpeg4",
            feature = "vc1"
        ))]
        ContainerFormat::Elementary(codec) => Ok(Box::new(ElementaryDemuxer::new(data, codec, limits, cancel)?)),
        #[cfg(feature = "asf")]
        ContainerFormat::Asf => Ok(Box::new(AsfDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "mxf")]
        ContainerFormat::Mxf => Ok(Box::new(MxfDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "vc1")]
        ContainerFormat::Rcv => Ok(Box::new(RcvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "av1")]
        ContainerFormat::Obu => Ok(Box::new(ObuDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "dv")]
        ContainerFormat::Dv => Ok(Box::new(DvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "flv")]
        ContainerFormat::Flv => Ok(Box::new(FlvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => Ok(Box::new(OggDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "mpegts")]
        ContainerFormat::MpegTs => Ok(Box::new(MpegDemuxer::transport_stream(data, limits, cancel)?)),
        #[cfg(feature = "mpegps")]
        ContainerFormat::MpegPs => Ok(Box::new(MpegDemuxer::program_stream(data, limits, cancel)?)),
        #[allow(
            clippy::allow_attributes,
            unreachable_patterns,
            reason = "unreachable once every container is enabled"
        )]
        _ => {
            let _ = (limits, cancel);
            Err(Error::Unsupported(format!("container {format}")))
        }
    }
}
