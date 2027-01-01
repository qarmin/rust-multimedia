//! What is left of a damaged file, and with that how it can be repaired.

use crate::{
    check::Report,
    containers::{self, ContainerFormat},
    error::Result,
    input::Input,
    repair::RepairOptions,
};

/// Which file to write, and where the old one begins.
#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub(super) format: ContainerFormat,
    pub(super) start: u64,
    /// Whether what comes before the start is a tag.
    pub(super) has_tag: bool,
    /// Whether the description of the sound could be read.
    #[cfg(any(feature = "caf", feature = "mp4"))]
    pub(super) is_described: bool,
}

impl Plan {
    /// `None` when there is nothing that could be repaired.
    pub(super) fn new(input: &mut Input<'_>, report: &Report, options: &RepairOptions) -> Result<Option<Self>> {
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
        if let Some((format, start)) = containers::lost_start::place_to_read_from(input)?
            && match format {
                #[cfg(feature = "ogg")]
                ContainerFormat::Ogg => report.format.is_none() && super::ogg::is_headless(input, start, options)?,
                _ => report.format == Some(format),
            }
        {
            return Ok(Some(Self {
                format,
                start,
                has_tag: false,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: true,
            }));
        }
        if let Some(format) = report.format {
            let start = containers::start_of(input)?;
            return Ok(Some(Self {
                format,
                start,
                has_tag: start > 0,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: true,
            }));
        }
        let start = containers::start_of(input)?;
        let format = ContainerFormat::detect(input.up_to(start, containers::DETECT_BYTES)?);
        // A file whose first pages are cut off exactly.
        #[cfg(feature = "ogg")]
        if format == Some(ContainerFormat::Ogg) && super::ogg::is_headless(input, start, options)? {
            return Ok(Some(Self {
                format: ContainerFormat::Ogg,
                start,
                has_tag: start > 0,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: true,
            }));
        }
        let has_tables = matches!(
            format,
            Some(ContainerFormat::Mp4 | ContainerFormat::Caf | ContainerFormat::Matroska)
        );
        if let Some(format) = format.filter(|_| has_tables) {
            return Ok(Some(Self {
                format,
                start,
                has_tag: start > 0,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        #[cfg(feature = "mp4")]
        if containers::mp4::has_ending(input)? {
            return Ok(Some(Self {
                format: ContainerFormat::Mp4,
                start: 0,
                has_tag: false,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        // Before the bare formats, whose frames it may hold.
        #[cfg(feature = "matroska")]
        if containers::matroska::chain::is_headless(input, start)? {
            return Ok(Some(Self {
                format: ContainerFormat::Matroska,
                start,
                has_tag: start > 0,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        #[cfg(feature = "flac")]
        if let Some(start) = containers::flac::find_stream(input)? {
            let format = ContainerFormat::Flac;
            return Ok(Some(Self {
                format,
                start,
                has_tag: false,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        #[cfg(feature = "wavpack")]
        if let Some(start) = containers::wavpack::find_stream(input)? {
            return Ok(Some(Self {
                format: ContainerFormat::WavPack,
                start,
                has_tag: false,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        #[cfg(feature = "mp3")]
        if let Some(start) = containers::mpeg::find_behind_zeros(input)? {
            return Ok(Some(Self {
                format: ContainerFormat::Mpeg,
                start,
                has_tag: false,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        #[cfg(feature = "wav")]
        if options.expected_format == Some(ContainerFormat::Wav)
            && !containers::is_other_file(input.up_to(start, containers::DETECT_BYTES)?)
        {
            return Ok(Some(Self {
                format: ContainerFormat::Wav,
                start,
                has_tag: start > 0,
                #[cfg(any(feature = "caf", feature = "mp4"))]
                is_described: false,
            }));
        }
        #[cfg(not(feature = "wav"))]
        let _ = options;
        Ok(None)
    }
}
