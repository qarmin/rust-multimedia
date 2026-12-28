//! Recognizes files whose start is missing by what is left of them. Whole files behind something else, as in an archive, must not be taken for them.

use alloc::{boxed::Box, format};

use super::{ContainerFormat, Demuxer, format::holds_other_file};
use crate::{
    error::{Error, ErrorKind, Result},
    input::Input,
    problem::Problem,
};

/// How far the first whole frame, block or page is looked for.
pub(super) const SEARCHED_BYTES: u64 = 1 << 20;

/// The rest of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LostStart {
    pub(crate) format: ContainerFormat,
    /// The first place from which it can be read.
    pub(crate) place: u64,
    /// Where the file begins, behind tags.
    start: u64,
}

pub(crate) fn find(input: &mut Input<'_>, start: u64) -> Result<Option<LostStart>> {
    let Some((format, place)) = find_place(input, start)? else {
        return Ok(None);
    };
    // The first block of WavPack may hold the start of the original file and the first page of Ogg the one of FLAC. Whole files are told by that block and page.
    let may_hold = matches!(format, ContainerFormat::WavPack | ContainerFormat::Ogg);
    let before = input.up_to(start, (place - start) as usize)?;
    Ok((may_hold || !holds_other_file(before)).then_some(LostStart { format, place, start }))
}

/// Pages and packets come first, because they may hold whole frames of the others.
fn find_place(input: &mut Input<'_>, start: u64) -> Result<Option<(ContainerFormat, u64)>> {
    #[cfg(feature = "ogg")]
    if let Some(place) = super::ogg::find_lost_start(input, start)? {
        return Ok(Some((ContainerFormat::Ogg, place)));
    }
    #[cfg(feature = "mpegts")]
    if let Some(place) = super::mpeg_ts::find_lost_start(input, start)? {
        return Ok(Some((ContainerFormat::MpegTs, place)));
    }
    #[cfg(feature = "mpegps")]
    if let Some(place) = super::mpeg_ps::find_lost_start(input, start)? {
        return Ok(Some((ContainerFormat::MpegPs, place)));
    }
    #[cfg(feature = "wavpack")]
    if let Some(place) = super::wavpack::find_lost_start(input, start)? {
        return Ok(Some((ContainerFormat::WavPack, place)));
    }
    #[cfg(feature = "flac")]
    if let Some(place) = super::flac::find_lost_start(input, start)? {
        return Ok(Some((ContainerFormat::Flac, place)));
    }
    #[cfg(any(feature = "adx", feature = "wav", feature = "aiff", feature = "caf"))]
    if super::format::name_of_other(input.up_to(start, super::DETECT_BYTES)?).is_none()
        && let Some(format) = super::tails::find(input, start)?
    {
        return Ok(Some((format, start)));
    }
    Ok(None)
}

impl LostStart {
    #[cfg_attr(
        not(any(feature = "flac", feature = "wavpack", feature = "mpegts")),
        expect(clippy::needless_pass_by_value, reason = "the others cannot be read without a start")
    )]
    pub(super) fn open(self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        let kind = match self.format {
            ContainerFormat::Ogg => "an Ogg file",
            ContainerFormat::MpegTs => "a packet of MPEG-TS",
            ContainerFormat::MpegPs => "an MPEG program stream",
            ContainerFormat::WavPack => "a WavPack file",
            ContainerFormat::Flac => "a FLAC file",
            ContainerFormat::Adx => "an ADX file",
            ContainerFormat::Wav => "a RIFF file such as WAV",
            ContainerFormat::Avi => "an AVI file",
            ContainerFormat::Aiff => "an AIFF file",
            ContainerFormat::Caf => "a CAF file",
            _ => "the file",
        };
        let error = Error::damaged(format!("the start of {kind} is missing"), self.start);
        let problem = Problem::of_container(&error);
        match self.format {
            #[cfg(feature = "flac")]
            ContainerFormat::Flac => {
                let mut demuxer = super::flac::FlacDemuxer::open(input, self.place)?;
                demuxer.add_problem(problem);
                Ok(Box::new(demuxer))
            }
            #[cfg(feature = "wavpack")]
            ContainerFormat::WavPack => {
                let mut file = super::wavpack::WavPackFile::open(input, self.place)?;
                file.demuxer.problems.push(problem);
                Ok(Box::new(file.demuxer))
            }
            #[cfg(feature = "mpegts")]
            ContainerFormat::MpegTs => {
                let mut input = input;
                // Receivers may store the end of a packet in front of a recording.
                let is_whole = super::mpeg_ts::begins_with_table(&mut input, self.place)?;
                match super::mpeg_ts::open(input, self.place, (!is_whole).then_some(problem)) {
                    Err(cause) if cause.kind() == ErrorKind::Unsupported && !is_whole => Err(error),
                    result => result,
                }
            }
            #[cfg(feature = "mpegps")]
            ContainerFormat::MpegPs => match super::mpeg_ps::open(input, self.place, Some(problem)) {
                // The rest may be too short for a whole frame.
                Err(cause) if cause.is_damage() => Err(error),
                result => result,
            },
            _ => Err(error),
        }
    }
}

/// For a file that could be opened: its format, and where that begins when its start is lost.
#[cfg(feature = "repair")]
pub(crate) fn place_to_read_from(input: &mut Input<'_>) -> Result<Option<(ContainerFormat, u64)>> {
    let start = super::foreign_tags::skip_leading(input)?;
    if ContainerFormat::detect(input.up_to(start, super::DETECT_BYTES)?).is_some() {
        return Ok(None);
    }
    let found = find(input, start)?;
    Ok(found.map(|found| (found.format, found.place)))
}
