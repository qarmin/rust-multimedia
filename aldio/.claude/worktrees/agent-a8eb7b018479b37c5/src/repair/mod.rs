//! Writes a new file from what is left of a damaged one. Sound is copied, never encoded again, and the original is only read.
//!
//! ```no_run
//! # fn main() -> aldio::Result<()> {
//! let options = aldio::repair::RepairOptions::default();
//! let repaired = aldio::repair::repair_file("damaged.flac", "repaired.flac", &options)?;
//! println!("{}", repaired.outcome);
//! for change in repaired.changes.listed() {
//!     println!("{change}");
//! }
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "aac")]
mod adts;
#[cfg(feature = "ape")]
mod ape;
#[cfg(any(feature = "ac3", feature = "sbc"))]
mod bare;
mod changes;
#[cfg(any(feature = "caf", feature = "flv", feature = "mp4", feature = "matroska"))]
mod filler;
#[cfg(feature = "flac")]
mod flac;
#[cfg(feature = "flv")]
mod flv;
#[cfg(any(feature = "mpegts", feature = "wav"))]
mod framed;
#[cfg(any(
    feature = "adx",
    feature = "wav",
    feature = "aiff",
    feature = "caf",
    feature = "mp4",
    feature = "matroska"
))]
mod in_place;
#[cfg(feature = "matroska")]
mod matroska;
mod mend;
#[cfg(feature = "mp3")]
mod mpeg;
#[cfg(feature = "mpegts")]
mod mpeg_ts;
#[cfg(feature = "ogg")]
mod ogg;
#[cfg(feature = "mp4")]
mod reference;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "flv",
    feature = "sbc",
    feature = "wavpack"
))]
mod run;
#[cfg(any(feature = "caf", feature = "mp4"))]
mod salvage;
#[cfg(feature = "wavpack")]
mod wavpack;

use std::{
    fmt,
    io::{BufWriter, Read, Seek, Write},
    path::Path,
};

pub use self::changes::{Change, ChangeKind, Changes};
#[cfg(feature = "mp4")]
pub use self::reference::Reference;
use crate::{
    check::{CheckOptions, Report, Verdict, check},
    containers::{self, ContainerFormat},
    control::{Control, Stage},
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
    slow_file::create_file,
    source::{FileSource, SeekSource, Source},
};

/// What to do with frames that cannot be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DamagedSound {
    /// Silence of the same length takes their place, so that everything else keeps its time.
    #[default]
    Silence,
    /// They are left out and the sound gets shorter.
    Remove,
    /// They stay as they are, for players that make something of them. Only what is no frame any more becomes silence.
    Keep,
}

#[derive(Debug, Clone, Default)]
pub struct RepairOptions {
    pub control: Control,
    pub damaged_sound: DamagedSound,
    /// Drop damaged and missing sound in front of the first good frame.
    pub trim_start: bool,
    /// Drop damaged sound behind the last good frame.
    pub trim_end: bool,
    /// Tells how the sound of an MP4 is coded that has lost its description. Without it the codec, channels and sample rate are guessed from the sound.
    #[cfg(feature = "mp4")]
    pub reference: Option<Reference>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing is wrong with the file, and nothing was written.
    Intact,
    /// The new file has no damage.
    Repaired,
    /// The new file is better, but still has the damage that [`Repair::after`] lists.
    Improved,
    /// Nothing useful is left; the text tells why.
    Unrecoverable(String),
    /// The library cannot judge or repair this kind of file.
    Unsupported(String),
}

impl RepairOptions {
    /// For one of several passes over the old file, which share the progress between them.
    fn pass(&self, input: &mut Input<'_>, index: u64, count: u64) -> Self {
        let control = self.control.part(Stage::Writing, index, count);
        input.set_control(control.clone());
        Self {
            control,
            ..self.clone()
        }
    }
}

impl Outcome {
    pub const fn is_written(&self) -> bool {
        matches!(self, Self::Repaired | Self::Improved)
    }

    /// Why there is no new file.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Unrecoverable(reason) | Self::Unsupported(reason) => Some(reason),
            Self::Intact | Self::Repaired | Self::Improved => None,
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Intact => "intact",
            Self::Repaired => "repaired",
            Self::Improved => "improved",
            Self::Unrecoverable(_) => "unrecoverable",
            Self::Unsupported(_) => "unsupported",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repair {
    pub outcome: Outcome,
    /// Of the damaged file.
    pub before: Report,
    /// Of the new file, when there is one.
    pub after: Option<Report>,
    /// What is different in the new file, in the order of the old one.
    pub changes: Changes,
}

/// Checks a source and, when it is damaged, writes a repaired file into `out`, which has to be empty. Unless [`Outcome::is_written`], what `out` holds afterwards means nothing.
pub fn repair(
    source: impl Source,
    out: &mut (impl Read + Write + Seek + Send),
    options: &RepairOptions,
) -> Result<Repair> {
    repair_into(source, || Ok(out), options)
}

/// Like [`repair`] for files. The output must not exist; it is only there afterwards when [`Outcome::is_written`].
pub fn repair_file(input: impl AsRef<Path>, output: impl AsRef<Path>, options: &RepairOptions) -> Result<Repair> {
    create_file(
        output.as_ref(),
        &options.control.cancel,
        |create| repair_into(FileSource::open(input)?, create, options),
        |repair| repair.outcome.is_written(),
    )
}

fn repair_into<W: Read + Write + Seek + Send>(
    mut source: impl Source,
    create: impl FnOnce() -> Result<W>,
    options: &RepairOptions,
) -> Result<Repair> {
    let check_options = |control| CheckOptions {
        control,
        ..CheckOptions::default()
    };
    let before = check(&mut source, &check_options(options.control.clone()))?;
    let mut repair = Repair {
        outcome: Outcome::Intact,
        before,
        after: None,
        changes: Changes::default(),
    };
    let is_known = repair.before.format.is_some();
    match repair.before.verdict {
        Verdict::Intact => return Ok(repair),
        Verdict::Unsupported if is_known => {
            repair.outcome = Outcome::Unsupported(repair.before.unsupported.join(", "));
            return Ok(repair);
        }
        Verdict::Damaged | Verdict::Unsupported => {}
    }
    let mended = mend::find(&mut source, &options.control.part(Stage::Mending, 0, 2))?;
    for &place in mended.keys() {
        repair.changes.push(Change::new(ChangeKind::ByteCorrected, Some(place)));
    }
    let is_mended = !mended.is_empty();
    let mut source = mend::Mended::new(source, mended);
    let left = if is_mended {
        check(&mut source, &check_options(options.control.part(Stage::Mending, 1, 2)))?
    } else {
        repair.before.clone()
    };
    let verifying = options.control.part(Stage::Verifying, 0, 1);
    let writing = options.control.part(Stage::Writing, 0, 1);
    let options = RepairOptions {
        control: writing,
        ..options.clone()
    };
    let mut input = Input::new(Box::new(&mut source), options.control.clone());
    if is_mended && left.verdict != Verdict::Damaged {
        let mut out = create()?;
        let size = input.size();
        let mut output = Output::new(&mut out, options.control.cancel.clone());
        output.copy(&mut input, 0..size)?;
        output.flush()?;
        return Ok(Repair {
            outcome: Outcome::Repaired,
            after: Some(check(SeekSource::new(out)?, &check_options(verifying))?),
            ..repair
        });
    }
    let plan = Plan::new(&mut input, &left)?;
    let Some(plan) = plan else {
        repair.outcome = if repair.before.verdict == Verdict::Damaged {
            Outcome::Unrecoverable("no sound was found in the file".to_owned())
        } else {
            Outcome::Unsupported(repair.before.unsupported.join(", "))
        };
        return Ok(repair);
    };

    let mut out = create()?;
    let written = write(plan, input, &mut out, &options, &mut repair.changes);
    if let Err(error) = written {
        repair.outcome = match error.kind() {
            ErrorKind::Damaged | ErrorKind::Truncated => Outcome::Unrecoverable(error.to_string()),
            ErrorKind::Unsupported | ErrorKind::LimitExceeded | ErrorKind::UnknownFormat => {
                Outcome::Unsupported(error.message().to_owned())
            }
            ErrorKind::Io | ErrorKind::InvalidRequest | ErrorKind::Cancelled => return Err(error),
        };
        repair.changes = Changes::default();
        return Ok(repair);
    }
    Output::new(&mut out, options.control.cancel.clone()).flush()?;
    let after = check(SeekSource::new(out)?, &check_options(verifying))?;
    repair.outcome = if after.verdict == Verdict::Damaged {
        Outcome::Improved
    } else {
        Outcome::Repaired
    };
    repair.after = Some(after);
    Ok(repair)
}

/// Which file to write, and where the old one begins.
#[derive(Clone, Copy)]
struct Plan {
    format: ContainerFormat,
    start: u64,
    /// Whether what comes before the start is a tag.
    has_tag: bool,
    /// Whether the description of the sound could be read.
    #[cfg(any(feature = "caf", feature = "mp4"))]
    is_described: bool,
}

impl Plan {
    /// `None` when there is nothing that could be repaired.
    fn new(input: &mut Input<'_>, report: &Report) -> Result<Option<Self>> {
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
                ContainerFormat::Ogg => report.format.is_none() && ogg::is_headless_opus(input, start)?,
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
        Ok(None)
    }
}

fn write(
    plan: Plan,
    mut input: Input<'_>,
    out: &mut (impl Write + Seek),
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut out = BufWriter::new(out);
    let mut output = Output::new(&mut out, options.control.cancel.clone());
    if plan.has_tag {
        output.copy(&mut input, 0..plan.start)?;
    } else if plan.start > 0 {
        changes.push(Change::new(ChangeKind::ForeignBytesRemoved, Some(0)));
    }
    match plan.format {
        #[cfg(feature = "flac")]
        ContainerFormat::Flac => flac::write(input, plan.start, output, options, changes),
        #[cfg(feature = "mp3")]
        ContainerFormat::Mpeg => mpeg::write(input, plan.start, output, options, changes),
        #[cfg(feature = "aac")]
        ContainerFormat::Adts => adts::write(input, plan.start, output, options, changes),
        #[cfg(feature = "ac3")]
        ContainerFormat::Ac3 | ContainerFormat::Eac3 => bare::write_ac3(input, plan.start, output, options, changes),
        #[cfg(feature = "sbc")]
        ContainerFormat::Sbc => bare::write_sbc(input, plan.start, output, options, changes),
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => ogg::write(input, plan.start, output, options, changes),
        #[cfg(feature = "flv")]
        ContainerFormat::Flv => flv::write(input, plan.start, output, options, changes),
        #[cfg(feature = "mpegts")]
        ContainerFormat::MpegTs => mpeg_ts::write(input, plan.start, output, options, changes),
        #[cfg(feature = "ape")]
        ContainerFormat::Ape => ape::write(input, plan.start, output, options, changes),
        #[cfg(feature = "wavpack")]
        ContainerFormat::WavPack => wavpack::write(input, plan.start, output, options, changes),
        #[cfg(any(feature = "caf", feature = "mp4"))]
        format @ (ContainerFormat::Mp4 | ContainerFormat::Caf) => {
            if plan.is_described {
                let first = options.pass(&mut input, 0, 2);
                if in_place::write_if_enough(format, &mut input, plan.start, &mut output, &first, changes)? {
                    return Ok(());
                }
            }
            let options = &options.pass(
                &mut input,
                u64::from(plan.is_described),
                1 + u64::from(plan.is_described),
            );
            match format {
                #[cfg(feature = "caf")]
                ContainerFormat::Caf => salvage::caf::write(input, plan.start, output, options, changes),
                #[cfg(feature = "mp4")]
                ContainerFormat::Mp4 => salvage::mp4::write(input, plan.start, output, options, changes),
                _ => Err(Error::unsupported(format!("repairing {format}"))),
            }
        }
        #[cfg(feature = "matroska")]
        ContainerFormat::Matroska => {
            if !matroska::is_described(&mut input, plan.start)? {
                return matroska::write_headless(input, plan.start, output, options, changes);
            }
            let first = options.pass(&mut input, 0, 2);
            if in_place::write_if_enough(plan.format, &mut input, plan.start, &mut output, &first, changes)? {
                return Ok(());
            }
            let second = options.pass(&mut input, 1, 2);
            matroska::write(input, plan.start, output, &second, changes)
        }
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Wave64 => {
            match framed::write_wav(input, plan.start, &mut output, options, changes)? {
                Some(input) => in_place::write(plan.format, input, plan.start, output, options, changes),
                None => Ok(()),
            }
        }
        #[cfg(any(feature = "adx", feature = "wav", feature = "aiff"))]
        format => in_place::write(format, input, plan.start, output, options, changes),
        #[cfg(not(any(feature = "adx", feature = "wav", feature = "aiff")))]
        format => Err(Error::unsupported(format!("repairing {format}"))),
    }
}
