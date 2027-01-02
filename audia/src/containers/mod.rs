//! Containers: recognizing them, and the demuxers that take packets out of them.

#[cfg(feature = "ac3")]
pub(crate) mod ac3;
#[cfg(feature = "aac")]
pub(crate) mod adts;
#[cfg(feature = "adx")]
pub(crate) mod adx;
#[cfg(feature = "aiff")]
mod aiff;
#[cfg(feature = "ape")]
pub(crate) mod ape;
#[cfg(any(feature = "caf", feature = "mp4", feature = "matroska"))]
mod apple;
#[cfg(feature = "asf")]
pub(crate) mod asf;
#[cfg(feature = "au")]
mod au;
#[cfg(feature = "avi")]
pub(crate) mod avi;
#[cfg(any(
    feature = "adx",
    feature = "au",
    feature = "dsd",
    feature = "gsm",
    feature = "wav",
    feature = "aiff"
))]
pub(crate) mod blocks;
#[cfg(feature = "caf")]
pub(crate) mod caf;
#[cfg(any(feature = "aiff", feature = "caf", feature = "mp4"))]
mod channel_order;
#[cfg(any(
    feature = "aac",
    all(
        any(feature = "ac3", feature = "mp3"),
        any(feature = "mp4", feature = "caf", feature = "matroska")
    )
))]
mod correction;
#[cfg(any(feature = "avi", feature = "mpegts"))]
mod described;
#[cfg(feature = "dsd")]
pub(crate) mod dsd;
#[cfg(feature = "dts")]
pub(crate) mod dts;
#[cfg(feature = "mpegps")]
mod dvd_pcm;
#[cfg(feature = "flac")]
pub(crate) mod flac;
#[cfg(feature = "flv")]
pub(crate) mod flv;
pub(crate) mod foreign_tags;
mod format;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "dts",
    feature = "mp3",
    feature = "sbc",
    feature = "truehd"
))]
pub(crate) mod framed;
#[cfg(feature = "gsm")]
pub(crate) mod gsm;
#[cfg(all(feature = "aac", feature = "mpegts"))]
mod latm;
pub(crate) mod leading_tags;
#[cfg(any(
    feature = "flv",
    feature = "tta",
    feature = "wavpack",
    all(feature = "aac", feature = "avi")
))]
mod listed;
#[cfg(any(
    feature = "adx",
    feature = "aiff",
    feature = "caf",
    feature = "flac",
    feature = "mpegts",
    feature = "ogg",
    feature = "wav",
    feature = "wavpack"
))]
pub(crate) mod lost_start;
#[cfg(feature = "matroska")]
pub(crate) mod matroska;
#[cfg(feature = "mp4")]
pub(crate) mod mp4;
#[cfg(feature = "mp3")]
pub(crate) mod mpeg;
#[cfg(any(
    all(feature = "cut", feature = "mpegts"),
    all(feature = "repair", feature = "mpegps")
))]
mod mpeg_crc;
#[cfg(feature = "mpegps")]
pub(crate) mod mpeg_ps;
#[cfg(feature = "mpegts")]
pub(crate) mod mpeg_ts;
#[cfg(feature = "musepack")]
pub(crate) mod musepack;
#[cfg(feature = "ogg")]
pub(crate) mod ogg;
#[cfg(any(feature = "mpegts", feature = "wav"))]
pub(crate) mod pieces;
#[cfg(all(feature = "repair", any(feature = "matroska", feature = "ogg")))]
pub(crate) mod prefixed;
#[cfg(feature = "aac")]
mod replication;
#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    )
))]
pub(crate) mod resize;
#[cfg(any(feature = "wav", feature = "aiff"))]
mod riff;
#[cfg(feature = "sbc")]
pub(crate) mod sbc;
#[cfg(all(feature = "std", any(feature = "avi", feature = "flv", feature = "mpegts")))]
mod several;
#[cfg(any(feature = "ac3", feature = "dts", feature = "wav"))]
mod swapped;
#[cfg(any(feature = "adx", feature = "wav", feature = "aiff", feature = "caf"))]
mod tails;
#[cfg(feature = "truehd")]
pub(crate) mod truehd;
#[cfg(feature = "tta")]
pub(crate) mod tta;
#[cfg(feature = "wav")]
pub mod wav;
#[cfg(feature = "wavpack")]
pub(crate) mod wavpack;

use alloc::{borrow::ToOwned, boxed::Box, format, vec, vec::Vec};
use core::time::Duration;

pub use format::ContainerFormat;

pub(crate) use self::format::DETECT_BYTES;
#[cfg(all(feature = "repair", feature = "wav"))]
pub(crate) use self::{format::WAVE64_RIFF_GUID, riff::WAVE64_GUID_TAIL};
#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    )
))]
use crate::output::Output;
use crate::{
    control::Control,
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track},
    problem::Problems,
    source::Source,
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
    Expected {
        told: Duration,
        /// Of all tracks, also of those that are no sound.
        reached: Duration,
    },
}

/// Takes packets out of a container.
///
/// After an error other than `Io` and `Cancelled`, [`Self::next_packet`] may be called again and goes on behind the damage; every call makes progress, so reading until `Ok(None)` always ends.
pub trait Demuxer: Send {
    fn format(&self) -> ContainerFormat;

    /// Bytes of the whole source, against which offsets of packets show the progress.
    fn source_size(&self) -> u64;

    /// Tracks of sound, at least one. Other kinds of tracks are left out.
    fn tracks(&self) -> &[Track];

    /// The next packet of any track, `None` at the end. Times of a track never go back except after a seek, and count from the start of the sound.
    fn next_packet(&mut self) -> Result<Option<Packet<'_>>>;

    /// Goes to the last packet of the track that starts at or before `time` (in ticks of the track), or to the nearest one before it that can be found. The next packet has its time set.
    fn seek(&mut self, track: u32, time: i64) -> Result<()>;

    /// Hands over the damage of the structure found so far that did not stop reading.
    fn take_problems(&mut self) -> Problems;

    /// Never a guess from the packets. Asked for behind the last packet.
    fn stated_length(&self) -> StatedLength {
        StatedLength::Unneeded
    }

    /// Compares a checksum of the whole file, when the format has one, and may read all of it for that. Makes no sense when other damage was found.
    fn verify_whole(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Where the container starts, behind tags that do not belong to it.
#[cfg(feature = "repair")]
pub(crate) fn start_of(input: &mut Input<'_>) -> Result<u64> {
    foreign_tags::skip_leading(input)
}

/// Where the tags at the end of the source begin, which do not belong to the container.
#[cfg(all(feature = "cut", feature = "ogg"))]
pub(crate) fn tags_behind(input: &mut Input<'_>) -> Result<core::ops::Range<u64>> {
    Ok(foreign_tags::trailing_start(input)?..input.size())
}

/// Whether a file begins like one of a known kind that is not read here.
#[cfg(feature = "repair")]
pub(crate) fn is_other_file(start: &[u8]) -> bool {
    format::name_of_other(start).is_some()
}

/// Recognizes the container of a source and reads its description.
pub fn open<'a>(source: impl Source + 'a, control: &Control) -> Result<Box<dyn Demuxer + 'a>> {
    open_input(Input::new(Box::new(source), control.clone()))
}

pub(crate) fn open_input(mut input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
    let start = foreign_tags::skip_leading(&mut input)?;
    let format = ContainerFormat::detect(input.up_to(start, DETECT_BYTES)?);
    if input.is_endless() && !format.is_some_and(ContainerFormat::reads_forward) {
        // Everything else looks at the end or at several places.
        return Err(match format {
            Some(format) => Error::unsupported(format!("{format} from a stream whose end is not known")),
            None => Error::new(ErrorKind::UnknownFormat, "the format of the stream was not recognized"),
        });
    }
    let Some(format) = format else {
        #[cfg(feature = "mp4")]
        if mp4::has_ending(&mut input)? {
            return Err(Error::damaged("the start of an MP4 file is missing", 0));
        }
        #[cfg(feature = "flv")]
        if flv::find_first_tag(&mut input, start)?.is_some() {
            return flv::open(input, start);
        }
        #[cfg(feature = "matroska")]
        if matroska::chain::is_headless(&mut input, start)? {
            return Ok(Box::new(matroska::MatroskaDemuxer::open(input, start)?));
        }
        #[cfg(any(
            feature = "adx",
            feature = "aiff",
            feature = "caf",
            feature = "flac",
            feature = "mpegts",
            feature = "ogg",
            feature = "wav",
            feature = "wavpack"
        ))]
        if let Some(found) = lost_start::find(&mut input, start)? {
            return found.open(input);
        }
        let mut message = "the file format was not recognized".to_owned();
        if let Some(name) = format::name_of_other(input.up_to(start, DETECT_BYTES)?) {
            message = format!("{message}, it looks like {name}");
        }
        return Err(Error::new(ErrorKind::UnknownFormat, message));
    };
    match format {
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Wave64 => wav::open(input, start, format),
        #[cfg(feature = "aiff")]
        ContainerFormat::Aiff => open_blocks(input, start, aiff::read),
        #[cfg(feature = "adx")]
        ContainerFormat::Adx => open_blocks(input, start, adx::read),
        #[cfg(feature = "au")]
        ContainerFormat::Au => open_blocks(input, start, au::read),
        #[cfg(feature = "gsm")]
        ContainerFormat::Gsm => gsm::open(input, start),
        #[cfg(feature = "dsd")]
        ContainerFormat::Dsf => open_blocks(input, start, dsd::read_dsf),
        #[cfg(feature = "dsd")]
        ContainerFormat::Dsdiff => open_blocks(input, start, dsd::read_dff),
        #[cfg(feature = "flac")]
        ContainerFormat::Flac => Ok(Box::new(flac::FlacDemuxer::open(input, start)?)),
        #[cfg(feature = "mp3")]
        ContainerFormat::Mpeg => mpeg::open(input, start),
        #[cfg(feature = "aac")]
        ContainerFormat::Adts => adts::open(input, start),
        #[cfg(feature = "ac3")]
        ContainerFormat::Ac3 | ContainerFormat::Eac3 => ac3::open(input, start),
        #[cfg(feature = "truehd")]
        ContainerFormat::TrueHd => truehd::open(input, start),
        #[cfg(feature = "sbc")]
        ContainerFormat::Sbc => sbc::open(input, start),
        #[cfg(feature = "dts")]
        ContainerFormat::Dts => dts::open(input, start),
        #[cfg(feature = "dts")]
        ContainerFormat::DtsHd => dts::chunks::open(input, start),
        #[cfg(feature = "mp4")]
        ContainerFormat::Mp4 => Ok(Box::new(mp4::Mp4Demuxer::open(input, start)?)),
        #[cfg(feature = "caf")]
        ContainerFormat::Caf => Ok(Box::new(caf::CafDemuxer::open(input, start)?)),
        #[cfg(feature = "matroska")]
        ContainerFormat::Matroska => Ok(Box::new(matroska::MatroskaDemuxer::open(input, start)?)),
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => Ok(Box::new(ogg::OggDemuxer::open(input, start)?)),
        #[cfg(feature = "flv")]
        ContainerFormat::Flv => flv::open(input, start),
        #[cfg(feature = "mpegts")]
        ContainerFormat::MpegTs => mpeg_ts::open(input, start, None),
        #[cfg(feature = "avi")]
        ContainerFormat::Avi => avi::open(input, start),
        #[cfg(feature = "mpegps")]
        ContainerFormat::MpegPs => mpeg_ps::open(input, start, None),
        #[cfg(feature = "wavpack")]
        ContainerFormat::WavPack => Ok(Box::new(wavpack::WavPackFile::open(input, start)?.demuxer)),
        #[cfg(feature = "ape")]
        ContainerFormat::Ape => Ok(Box::new(ape::ApeDemuxer::open(input, start)?)),
        #[cfg(feature = "asf")]
        ContainerFormat::Asf => Ok(Box::new(asf::open(input, start)?)),
        #[cfg(feature = "musepack")]
        ContainerFormat::Musepack => musepack::open(input, start),
        #[cfg(feature = "tta")]
        ContainerFormat::Tta => Ok(Box::new(tta::open(input, start)?)),
        #[cfg(not(all(
            feature = "adx",
            feature = "au",
            feature = "gsm",
            feature = "dsd",
            feature = "dts",
            feature = "wav",
            feature = "aiff",
            feature = "flac",
            feature = "mp3",
            feature = "aac",
            feature = "ac3",
            feature = "ogg",
            feature = "mp4",
            feature = "caf",
            feature = "matroska",
            feature = "flv",
            feature = "mpegts",
            feature = "mpegps",
            feature = "avi",
            feature = "sbc",
            feature = "truehd",
            feature = "tta",
            feature = "ape",
            feature = "asf",
            feature = "musepack",
            feature = "wavpack"
        )))]
        _ => Err(left_out(format)),
    }
}

/// Reads the headers of a file whose sound is one piece.
#[cfg(any(
    feature = "adx",
    feature = "au",
    feature = "dsd",
    all(feature = "gsm", feature = "repair"),
    feature = "wav",
    feature = "aiff"
))]
type ReadBlocks = fn(&mut Input<'_>, u64, &mut Problems) -> Result<blocks::BlockFile>;

#[cfg(any(feature = "adx", feature = "au", feature = "dsd", feature = "wav", feature = "aiff"))]
fn open_blocks<'a>(mut input: Input<'a>, start: u64, read: ReadBlocks) -> Result<Box<dyn Demuxer + 'a>> {
    let mut problems = Problems::default();
    let file = read(&mut input, start, &mut problems)?;
    Ok(Box::new(blocks::BlockDemuxer::new(input, file, problems)))
}

#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    )
))]
fn open_blocks_with_media<'a>(
    mut input: Input<'a>,
    start: u64,
    read: ReadBlocks,
) -> Result<(Box<dyn Demuxer + 'a>, Vec<core::ops::Range<u64>>)> {
    let mut problems = Problems::default();
    let file = read(&mut input, start, &mut problems)?;
    let media = file.start..file.start.saturating_add(file.bytes);
    Ok((Box::new(blocks::BlockDemuxer::new(input, file, problems)), vec![media]))
}

/// Whether the only tables of a container are sizes that can be corrected.
#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "caf",
        feature = "mp4",
        feature = "matroska"
    )
))]
pub(crate) const fn has_sizes(format: ContainerFormat) -> bool {
    matches!(
        format,
        ContainerFormat::Wav
            | ContainerFormat::Wave64
            | ContainerFormat::Aiff
            | ContainerFormat::Adx
            | ContainerFormat::Au
            | ContainerFormat::Gsm
            | ContainerFormat::Dsf
            | ContainerFormat::Dsdiff
    )
}

/// A demuxer together with the places that hold sound or pictures and nothing that describes them.
#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "caf",
        feature = "mp4",
        feature = "matroska"
    )
))]
pub(crate) fn open_with_media<'a>(
    format: ContainerFormat,
    input: Input<'a>,
    start: u64,
) -> Result<(Box<dyn Demuxer + 'a>, Vec<core::ops::Range<u64>>)> {
    match format {
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Wave64 => wav::open_with_media(input, start, format),
        #[cfg(feature = "aiff")]
        ContainerFormat::Aiff => open_blocks_with_media(input, start, aiff::read),
        #[cfg(feature = "adx")]
        ContainerFormat::Adx => open_blocks_with_media(input, start, adx::read),
        #[cfg(feature = "au")]
        ContainerFormat::Au => open_blocks_with_media(input, start, au::read),
        #[cfg(feature = "gsm")]
        ContainerFormat::Gsm => open_blocks_with_media(input, start, |input, start, problems| {
            Ok(gsm::read(input, start, problems))
        }),
        #[cfg(feature = "dsd")]
        ContainerFormat::Dsf => open_blocks_with_media(input, start, dsd::read_dsf),
        #[cfg(feature = "dsd")]
        ContainerFormat::Dsdiff => open_blocks_with_media(input, start, dsd::read_dff),
        #[cfg(feature = "avi")]
        ContainerFormat::Avi => {
            let mut input = input;
            let media = avi::layout::Layout::read(&mut input, start)?.sound_places();
            Ok((avi::open(input, start)?, media))
        }
        #[cfg(feature = "mpegps")]
        ContainerFormat::MpegPs => mpeg_ps::open_with_media(input, start),
        #[cfg(feature = "mp4")]
        ContainerFormat::Mp4 => {
            let demuxer = mp4::Mp4Demuxer::open(input, start)?;
            let media = demuxer.media().to_vec();
            Ok((Box::new(demuxer), media))
        }
        #[cfg(feature = "caf")]
        ContainerFormat::Caf => {
            let demuxer = caf::CafDemuxer::open(input, start)?;
            let media = vec![demuxer.media()];
            Ok((Box::new(demuxer), media))
        }
        #[cfg(feature = "matroska")]
        ContainerFormat::Matroska => {
            let mut input = input;
            let clusters = matroska::checksums::Clusters::find(&mut input, start)?;
            Ok((
                Box::new(matroska::MatroskaDemuxer::open(input, start)?),
                clusters.places,
            ))
        }
        _ => Err(Error::unsupported(format!("repairing {format}"))),
    }
}

#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    )
))]
#[cfg_attr(
    not(any(feature = "wav", feature = "aiff", feature = "adx", feature = "au", feature = "dsd")),
    expect(clippy::needless_pass_by_ref_mut, reason = "only bare GSM has no headers to read")
)]
fn read_block_file(format: ContainerFormat, input: &mut Input<'_>, start: u64) -> Result<blocks::BlockFile> {
    let mut problems = Problems::default();
    match format {
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Wave64 => wav::read(input, start, &mut problems),
        #[cfg(feature = "aiff")]
        ContainerFormat::Aiff => aiff::read(input, start, &mut problems),
        #[cfg(feature = "adx")]
        ContainerFormat::Adx => adx::read(input, start, &mut problems),
        #[cfg(feature = "au")]
        ContainerFormat::Au => au::read(input, start, &mut problems),
        #[cfg(feature = "gsm")]
        ContainerFormat::Gsm => Ok(gsm::read(input, start, &mut problems)),
        #[cfg(feature = "dsd")]
        ContainerFormat::Dsf => dsd::read_dsf(input, start, &mut problems),
        #[cfg(feature = "dsd")]
        ContainerFormat::Dsdiff => dsd::read_dff(input, start, &mut problems),
        _ => Err(left_out(format)),
    }
}

/// Copies whole blocks that contain a range of samples, which `choose` tells for the sample rate, into a new file of the same kind.
#[cfg(all(
    feature = "cut",
    any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    )
))]
pub(crate) fn copy_blocks(
    format: ContainerFormat,
    input: &mut Input<'_>,
    start: u64,
    out: &mut Output<'_>,
    choose: impl FnOnce(u32) -> core::ops::Range<u64>,
) -> Result<crate::cut::Cut> {
    let file = read_block_file(format, input, start)?;
    resize::copy_part(input, start, file, out, choose)
}

/// Writes a file whose sound is one piece again, with sizes that fit it. Returns where the sound starts in the old one.
#[cfg(all(
    feature = "repair",
    any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    )
))]
pub(crate) fn correct_sizes(
    format: ContainerFormat,
    input: &mut Input<'_>,
    start: u64,
    out: &mut Output<'_>,
) -> Result<u64> {
    let file = read_block_file(format, input, start)?;
    if file.blocks() == 0 {
        return Err(Error::truncated("no sound is left", file.start));
    }
    resize::copy_with_sizes(input, start, &file, out)?;
    Ok(file.start)
}

fn left_out(format: ContainerFormat) -> Error {
    Error::unsupported(format!("the container {format} is not part of this build"))
}
