//! Writes a new file from what is left of a damaged one. Sound is copied, never encoded again, and the original is only read.
//!
//! ```no_run
//! # fn main() -> audia::Result<()> {
//! let options = audia::repair::RepairOptions::default();
//! let repaired = audia::repair::repair_file("damaged.flac", "repaired.flac", &options)?;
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
#[cfg(feature = "avi")]
mod avi;
#[cfg(any(feature = "ac3", feature = "sbc", feature = "truehd"))]
mod bare;
mod changes;
#[cfg(feature = "dts")]
mod dts;
mod embedded;
#[cfg(any(
    feature = "caf",
    feature = "flv",
    feature = "mp4",
    feature = "matroska",
    feature = "mpegps",
    all(feature = "mpegts", any(feature = "aac", feature = "opus", feature = "pcm"))
))]
#[cfg_attr(
    not(any(feature = "caf", feature = "flv", feature = "mp4", feature = "matroska")),
    expect(dead_code, reason = "the sound of MPEG-TS needs only a part of it")
)]
mod filler;
#[cfg(feature = "flac")]
mod flac;
#[cfg(feature = "flv")]
mod flv;
#[cfg(any(feature = "mpegts", feature = "wav"))]
mod framed;
#[cfg(all(feature = "wav", feature = "adpcm"))]
mod gap;
#[cfg(any(feature = "ac3", feature = "mp3", feature = "sbc", feature = "truehd"))]
mod gaps;
#[cfg(feature = "gsm")]
mod gsm;
#[cfg(feature = "wav")]
mod headless;
#[cfg(any(
    feature = "adx",
    feature = "au",
    feature = "gsm",
    feature = "dsd",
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
#[cfg(feature = "mpegps")]
mod mpeg_ps;
#[cfg(feature = "mpegts")]
mod mpeg_ts;
#[cfg(feature = "musepack")]
mod musepack;
#[cfg(feature = "ogg")]
mod ogg;
mod plan;
#[cfg(feature = "mpegps")]
mod ps_silence;
#[cfg(any(feature = "mp4", feature = "ogg", feature = "wav"))]
mod reference;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "dts",
    feature = "flv",
    feature = "mpegps",
    feature = "musepack",
    feature = "sbc",
    feature = "truehd",
    feature = "tta",
    feature = "wavpack",
    all(feature = "mpegts", any(feature = "opus", feature = "pcm"))
))]
mod run;
#[cfg(any(feature = "caf", feature = "mp4"))]
mod salvage;
#[cfg(any(
    feature = "adx",
    feature = "au",
    feature = "gsm",
    feature = "dsd",
    feature = "wav",
    feature = "aiff",
    feature = "caf",
    feature = "mp4",
    feature = "matroska"
))]
mod silencer;
#[cfg(all(feature = "mpegts", any(feature = "aac", feature = "opus", feature = "pcm")))]
mod ts_packets;
#[cfg(feature = "tta")]
mod tta;
#[cfg(feature = "wavpack")]
mod wavpack;

use std::{
    fmt,
    io::{BufWriter, Read, Seek, Write},
    path::Path,
};

pub use self::changes::{Change, ChangeKind, Changes};
#[cfg(any(feature = "mp4", feature = "ogg", feature = "wav"))]
pub use self::reference::Reference;
use self::{
    embedded::{Embedded, Rest},
    plan::Plan,
};
use crate::{
    check::{CheckOptions, Report, Verdict, check},
    containers::{ContainerFormat, leading_tags::LeadingTags},
    control::{Control, Stage},
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
    problem::ProblemKind,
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
    /// What the file was, as its name may tell. Without it a file that has lost its header and all other marks of its format is unsupported. Only used for [`ContainerFormat::Wav`].
    pub expected_format: Option<ContainerFormat>,
    /// Tell how the sound of an MP4, WAV or Ogg with Vorbis is coded that has lost its description. Without them the codec, channels and sample rate are guessed from the sound. The first one that fits is taken, of MP4 and WAV the first one.
    #[cfg(any(feature = "mp4", feature = "ogg", feature = "wav"))]
    pub references: Vec<Reference>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing is wrong with the file, and nothing was written.
    Intact,
    /// The new file has no damage.
    Repaired,
    /// The new file is better, but still has the damage that [`Repair::after`] lists, or how it plays is only a guess ([`ChangeKind::DescriptionGuessed`]).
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
    // a file that lost its start is damaged, not unknown
    if left.format.is_none()
        && left.verdict == Verdict::Unsupported
        && let Some(found) = embedded::find(&mut source, &options)?
    {
        return repair_rest(&mut source, &found, create, &options, repair);
    }
    let mut input = Input::new(Box::new(&mut source), options.control.clone());
    if is_mended && left.verdict != Verdict::Damaged {
        let mut out = create()?;
        copy_all(&mut input, &mut out, &options)?;
        return Ok(Repair {
            outcome: Outcome::Repaired,
            after: Some(check(SeekSource::new(out)?, &check_options(verifying))?),
            ..repair
        });
    }
    let plan = Plan::new(&mut input, &left, &options)?;
    let Some(plan) = plan else {
        repair.outcome = if repair.before.verdict == Verdict::Damaged {
            Outcome::Unrecoverable("no sound was found in the file".to_owned())
        } else {
            Outcome::Unsupported(repair.before.unsupported.join(", "))
        };
        return Ok(repair);
    };

    let mut out = create()?;
    let written = write((plan, &left), input, &mut out, &options, &mut repair.changes);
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
    #[cfg(feature = "avi")]
    if plan.format == ContainerFormat::Avi
        && after.verdict == Verdict::Damaged
        && repair
            .changes
            .listed()
            .iter()
            .all(|change| change.kind != ChangeKind::Kept)
    {
        // Of damage inside of the chunks nothing was told when they are put in order.
        repair.changes.push(Change::new(ChangeKind::Kept, None));
    }
    let is_guessed = repair
        .changes
        .listed()
        .iter()
        .any(|change| change.kind == ChangeKind::DescriptionGuessed);
    repair.outcome = if after.verdict == Verdict::Damaged || is_guessed {
        Outcome::Improved
    } else {
        Outcome::Repaired
    };
    repair.after = Some(after);
    Ok(repair)
}

/// Goes on with a file that stands inside of a source which is no file itself.
fn repair_rest<W: Read + Write + Seek + Send>(
    source: &mut dyn Source,
    found: &Embedded,
    create: impl FnOnce() -> Result<W>,
    options: &RepairOptions,
    whole: Repair,
) -> Result<Repair> {
    let start = found.start;
    let mut rest = Rest::new(source, start);
    let mut changes = whole.changes;
    changes.push(Change::new(ChangeKind::ForeignBytesRemoved, Some(0)));
    if found.is_damaged {
        let repair = repair_into(rest, create, options)?;
        changes.append_moved(repair.changes, |place| place + start);
        return Ok(Repair {
            before: whole.before,
            changes: if repair.outcome.is_written() {
                changes
            } else {
                Changes::default()
            },
            ..repair
        });
    }
    let mut out = create()?;
    let mut input = Input::new(Box::new(&mut rest), options.control.clone());
    copy_all(&mut input, &mut out, options)?;
    let checking = CheckOptions {
        control: options.control.part(Stage::Verifying, 0, 1),
        ..CheckOptions::default()
    };
    Ok(Repair {
        outcome: Outcome::Repaired,
        after: Some(check(SeekSource::new(out)?, &checking)?),
        changes,
        ..whole
    })
}

fn copy_all(input: &mut Input<'_>, out: &mut (impl Write + Seek), options: &RepairOptions) -> Result<()> {
    let size = input.size();
    let mut output = Output::new(out, options.control.cancel.clone());
    output.copy(input, 0..size)?;
    output.flush()
}

#[cfg_attr(
    not(feature = "matroska"),
    expect(unused_variables, reason = "only Matroska looks at the report")
)]
fn write(
    (plan, left): (Plan, &Report),
    mut input: Input<'_>,
    out: &mut (impl Write + Seek),
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut out = BufWriter::new(out);
    let mut output = Output::new(&mut out, options.control.cancel.clone());
    if plan.has_tag {
        let wrong = LeadingTags::read(&mut input)?.copy(&mut input, &mut output)?;
        for place in wrong {
            changes.push(Change::new(ChangeKind::SizesCorrected, Some(place)));
        }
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
        #[cfg(feature = "truehd")]
        ContainerFormat::TrueHd => bare::write_truehd(input, plan.start, output, options, changes),
        #[cfg(feature = "dts")]
        ContainerFormat::Dts => dts::write(input, plan.start, output, options, changes),
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => ogg::write(input, plan.start, output, options, changes),
        #[cfg(feature = "flv")]
        ContainerFormat::Flv => flv::write(input, plan.start, output, options, changes),
        #[cfg(feature = "mpegts")]
        ContainerFormat::MpegTs => mpeg_ts::write(input, plan.start, output, options, changes),
        #[cfg(feature = "ape")]
        ContainerFormat::Ape => ape::write(input, plan.start, output, options, changes),
        #[cfg(feature = "avi")]
        ContainerFormat::Avi => avi::write(input, plan.start, output, options, changes),
        #[cfg(feature = "mpegps")]
        ContainerFormat::MpegPs => mpeg_ps::write(input, plan.start, output, options, changes),
        #[cfg(feature = "musepack")]
        ContainerFormat::Musepack => musepack::write(input, plan.start, output, options, changes),
        #[cfg(feature = "tta")]
        ContainerFormat::Tta => tta::write(input, plan.start, output, options, changes),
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
            let is_length_wrong = left.problems.lists(ProblemKind::Length);
            if !is_length_wrong
                && in_place::write_if_enough(plan.format, &mut input, plan.start, &mut output, &first, changes)?
            {
                return Ok(());
            }
            let second = options.pass(&mut input, 1, 2);
            matroska::write(input, (plan.start, is_length_wrong), output, &second, changes)
        }
        #[cfg(feature = "wav")]
        ContainerFormat::Wav if crate::containers::wav::remains::is_headless(&mut input, plan.start)? => {
            headless::write(input, plan.start, output, options, changes)
        }
        #[cfg(feature = "wav")]
        ContainerFormat::Wav | ContainerFormat::Wave64 => {
            #[cfg(feature = "adpcm")]
            if gap::write_if_found(&mut input, plan.start, &mut output, options, changes)? {
                return Ok(());
            }
            match framed::write_wav(input, plan.start, &mut output, options, changes)? {
                Some(input) => in_place::write_wav(
                    (plan.format, in_place::Parts::Apart),
                    input,
                    plan.start,
                    output,
                    options,
                    changes,
                ),
                None => Ok(()),
            }
        }
        #[cfg(feature = "gsm")]
        ContainerFormat::Gsm if gsm::write_if_shifted(&mut input, plan.start, &mut output, options, changes)? => Ok(()),
        #[cfg(any(
            feature = "adx",
            feature = "au",
            feature = "dsd",
            feature = "gsm",
            feature = "wav",
            feature = "aiff"
        ))]
        format => in_place::write(
            (format, in_place::Parts::Apart),
            input,
            plan.start,
            output,
            options,
            changes,
        ),
        #[cfg(not(any(
            feature = "adx",
            feature = "au",
            feature = "dsd",
            feature = "gsm",
            feature = "wav",
            feature = "aiff"
        )))]
        format => Err(Error::unsupported(format!("repairing {format}"))),
    }
}
