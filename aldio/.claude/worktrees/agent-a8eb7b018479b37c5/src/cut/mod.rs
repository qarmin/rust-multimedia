//! Copies a part of a file into a new one. Packets are copied, never encoded again, and the original is only read.
//!
//! ```no_run
//! # fn main() -> aldio::Result<()> {
//! use std::time::Duration;
//!
//! let options = aldio::cut::CutOptions {
//!     start: Duration::from_secs(30),
//!     end: Some(Duration::from_secs(60)),
//!     ..aldio::cut::CutOptions::default()
//! };
//! let cut = aldio::cut::cut_file("music.m4a", "part.m4a", &options)?;
//! println!("{:?} to {:?}, exact: {}", cut.start_time(), cut.end_time(), cut.is_exact());
//! # Ok(())
//! # }
//! ```
//!
//! Sound is coded in packets, and whether a cut can lie inside of one depends on the file. [`Cut`] tells what the new file really plays:
//!
//! - PCM: any sample.
//! - MP4, CAF, Ogg with Opus or Vorbis: any sample, the file tells how much of its ends is not to be played. In Matroska as well, but some players only respect that for Opus.
//! - MP3: any sample, by the description in the first frame, unless frames borrow more room from earlier ones than can be hidden.
//! - FLAC, also in Ogg, AAC in ADTS, AC-3, `WavPack` and layers I and II of MPEG audio: whole frames that contain the wanted part.
//! - ADPCM in WAV and its relatives, ADX: the start of a block, the end of one unless the header counts samples. That of QuickTime differs a little up to its end, because its blocks begin with rounded samples.

#[cfg(feature = "ape")]
mod ape;
#[cfg(any(feature = "aac", feature = "ac3", feature = "sbc"))]
mod bare;
#[cfg(feature = "caf")]
mod caf;
#[cfg(feature = "flac")]
mod flac;
#[cfg(any(feature = "flac", feature = "ogg"))]
mod frames;
#[cfg(all(
    any(feature = "mp4", feature = "matroska"),
    not(any(feature = "flac", feature = "ogg"))
))]
#[path = "no_frames.rs"]
mod frames;
#[cfg(feature = "matroska")]
mod matroska;
#[cfg(feature = "mp4")]
mod mp4;
#[cfg(feature = "mp3")]
mod mpeg;
#[cfg(feature = "ogg")]
mod ogg;
mod select;
#[cfg(feature = "wavpack")]
mod wavpack;

use std::{
    io::{BufWriter, Seek, Write},
    path::Path,
    time::Duration,
};

use crate::{
    containers::{self, ContainerFormat, DETECT_BYTES},
    control::Control,
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{AdpcmKind, Codec},
    output::Output,
    samples::samples_to_time,
    slow_file::create_file,
    source::{FileSource, Source},
};

/// Which part to copy, in the time that a player shows.
#[derive(Debug, Clone, Default)]
pub struct CutOptions {
    pub control: Control,
    pub start: Duration,
    /// Up to the end of the sound when it is not given, or lies behind it.
    pub end: Option<Duration>,
    /// By its [`crate::media::Track::id`], the first one when it is not given. Other tracks, also those with pictures, are left out.
    pub track: Option<u32>,
}

/// What the new file plays. All numbers but `packets` are samples of one channel, counted from the start of the original.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    pub sample_rate: u32,
    /// What was asked for, as far as the file has sound.
    pub wanted_start: u64,
    pub wanted_end: u64,
    /// What the new file plays; it always contains the wanted part.
    pub start: u64,
    pub end: u64,
    /// So many samples at the start may differ from the original, because the decoder would need packets that are not in the new file. The sound fades in there or is wrong for a moment.
    pub unsettled: u64,
    /// Packets that were copied. For codecs without packets their blocks, for PCM samples.
    pub packets: u64,
}

impl Cut {
    pub fn start_time(&self) -> Duration {
        samples_to_time(self.start, self.sample_rate)
    }

    pub fn end_time(&self) -> Duration {
        samples_to_time(self.end, self.sample_rate)
    }

    /// Whether the new file plays the wanted part and nothing else, just as the original does.
    pub const fn is_exact(&self) -> bool {
        self.start == self.wanted_start && self.end == self.wanted_end && self.unsettled == 0
    }
}

/// Writes a part of a source into `out`, which has to be empty. After an error what `out` holds means nothing.
///
/// Damage inside of the part is an error, unless it lies inside of a packet: packets are not decoded.
pub fn cut(source: impl Source, out: &mut (impl Write + Seek), options: &CutOptions) -> Result<Cut> {
    if options.end.is_some_and(|end| end <= options.start) {
        return Err(Error::new(
            ErrorKind::InvalidRequest,
            "the end of the part does not lie behind its start",
        ));
    }
    let mut input = Input::new(Box::new(source), options.control.clone());
    let start = containers::start_of(&mut input)?;
    let format = ContainerFormat::detect(input.up_to(start, DETECT_BYTES)?);
    let format = format.ok_or_else(|| Error::new(ErrorKind::UnknownFormat, "the file format was not recognized"))?;
    let mut out = BufWriter::new(out);
    let mut output = Output::new(&mut out, options.control.cancel.clone());
    // Tags in front of the sound.
    output.copy(&mut input, 0..start)?;
    match format {
        #[cfg(feature = "flac")]
        ContainerFormat::Flac => flac::write(input, start, output, options),
        #[cfg(feature = "mp3")]
        ContainerFormat::Mpeg => mpeg::write(input, start, output, options),
        #[cfg(feature = "aac")]
        ContainerFormat::Adts => bare::write_adts(input, start, output, options),
        #[cfg(feature = "ac3")]
        ContainerFormat::Ac3 | ContainerFormat::Eac3 => bare::write_ac3(input, start, output, options),
        #[cfg(feature = "sbc")]
        ContainerFormat::Sbc => bare::write_sbc(input, start, output, options),
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => ogg::write(input, start, output, options),
        #[cfg(feature = "mp4")]
        ContainerFormat::Mp4 => mp4::write(input, start, output, options),
        #[cfg(feature = "caf")]
        ContainerFormat::Caf => caf::write(input, start, output, options),
        #[cfg(feature = "matroska")]
        ContainerFormat::Matroska => matroska::write(input, start, output, options),
        #[cfg(feature = "ape")]
        ContainerFormat::Ape => ape::write(input, start, output, options),
        #[cfg(feature = "wavpack")]
        ContainerFormat::WavPack => wavpack::write(input, start, output, options),
        #[cfg(any(feature = "adx", feature = "wav", feature = "aiff"))]
        ContainerFormat::Wav | ContainerFormat::Wave64 | ContainerFormat::Aiff | ContainerFormat::Adx => {
            write_blocks(format, input, start, output, options)
        }
        format => Err(Error::unsupported(format!("cutting {format}"))),
    }
}

/// Like [`cut`] for files. The output must not exist, and is only there afterwards when the cut succeeded.
pub fn cut_file(input: impl AsRef<Path>, output: impl AsRef<Path>, options: &CutOptions) -> Result<Cut> {
    let source = FileSource::open(input)?;
    create_file(
        output.as_ref(),
        &options.control.cancel,
        |create| cut(source, &mut create()?, options),
        |_| true,
    )
}

#[cfg(any(feature = "adx", feature = "wav", feature = "aiff"))]
fn write_blocks(
    format: ContainerFormat,
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &CutOptions,
) -> Result<Cut> {
    use crate::samples::time_to_samples;

    let cut = containers::copy_blocks(format, &mut input, start, &mut out, |sample_rate| {
        let end = options.end.map_or(u64::MAX, |end| time_to_samples(end, sample_rate));
        time_to_samples(options.start, sample_rate)..end
    })?;
    out.flush()?;
    Ok(cut)
}

/// Whether the start of a packet holds only a rounded state of the decoder, whose error stays.
pub(crate) fn never_settles(codec: Codec) -> bool {
    codec == Codec::Adpcm(AdpcmKind::QuickTime)
}

fn starts_too_late() -> Error {
    Error::new(ErrorKind::InvalidRequest, "the part starts behind the end of the sound")
}
