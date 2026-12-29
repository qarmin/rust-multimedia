//! Verdict about a file: its structure, then every packet of sound read as if it were decoded.
//!
//! ```no_run
//! # fn main() -> audia::Result<()> {
//! let file = audia::FileSource::open("music.flac")?;
//! let report = audia::check::check(file, &audia::check::CheckOptions::default())?;
//! println!("{}", report.verdict);
//! for problem in report.problems.listed() {
//!     println!("{problem}");
//! }
//! # Ok(())
//! # }
//! ```

mod length;

use alloc::{borrow::ToOwned, boxed::Box, collections::BTreeSet, string::String, vec::Vec};
use core::fmt;

use md5::{Digest, Md5};

use self::length::Span;
use crate::{
    codecs::{self, Decoder},
    containers::{self, ContainerFormat, Demuxer},
    control::Control,
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track},
    problem::{Problem, ProblemKind, Problems},
    samples::AudioBuffer,
    source::Source,
};

const DEFAULT_MAX_PROBLEMS: usize = 100;
/// A file that starts with this many zeros lost its beginning; no format starts so.
const ZERO_START: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Verdict {
    /// Everything is right. Damaged tags are no reason against it, they are listed in [`Report::problems`].
    Intact,
    /// The sound or the structure of the file is damaged.
    Damaged,
    /// No damage was found, but at least a part of the file could not be checked, see [`Report::unsupported`].
    Unsupported,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Intact => "intact",
            Self::Damaged => "damaged",
            Self::Unsupported => "unsupported",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Depth {
    /// Reads all packets without decoding them: finds missing data and damage between packets, but not inside of them.
    Structure,
    #[default]
    Full,
}

#[derive(Debug, Clone)]
pub struct CheckOptions {
    pub control: Control,
    pub depth: Depth,
    /// Problems listed in the report; all of them are counted.
    pub max_problems: usize,
    /// Stop at the first damage, when only the verdict matters.
    pub stop_early: bool,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            control: Control::default(),
            depth: Depth::default(),
            max_problems: DEFAULT_MAX_PROBLEMS,
            stop_early: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Report {
    pub verdict: Verdict,
    /// `None` when it was not recognized.
    pub format: Option<ContainerFormat>,
    /// Tracks as the file describes them, empty when the description cannot be read.
    pub tracks: Vec<Track>,
    /// Problems between packets and inside of them, each kind in the order of the file.
    pub problems: Problems,
    /// Why a part of the file could not be checked.
    pub unsupported: Vec<String>,
}

impl Report {
    /// No container was recognized, which is no verdict about the file: it may be of a format that this build lacks, or it is not sound at all.
    pub fn is_unrecognized(&self) -> bool {
        self.verdict == Verdict::Unsupported && self.format.is_none()
    }
}

/// Checks a whole file. Damage is part of the report; errors are returned only when the file cannot be read or the check was cancelled.
pub fn check(source: impl Source, options: &CheckOptions) -> Result<Report> {
    options.control.cancel.check()?;
    let mut source = source;
    let mut findings = Findings {
        problems: Problems::with_max_listed(options.max_problems),
        unsupported: BTreeSet::new(),
    };
    if let Some(error) = lost_start(&mut source, &options.control)? {
        findings.add(error, Problem::of_container)?;
        return Ok(findings.into_report(None, Vec::new()));
    }
    #[cfg(feature = "tags")]
    let mut damage_of_tags = crate::tags::damage_of(&mut source, &options.control)?;
    let mut demuxer = match containers::open(source, &options.control) {
        Ok(demuxer) => demuxer,
        Err(error) => {
            findings.add(error, Problem::of_container)?;
            return Ok(findings.into_report(None, Vec::new()));
        }
    };
    let format = demuxer.format();
    let tracks = demuxer.tracks().to_vec();
    read_packets(&mut *demuxer, &tracks, options, &mut findings)?;
    // The demuxer may have met the same damage.
    #[cfg(feature = "tags")]
    if !findings.problems.has_damaged_tag() {
        findings.problems.append(&mut damage_of_tags);
    }
    Ok(findings.into_report(Some(format), tracks))
}

/// Files that a failing disk or an aborted copy leaves behind have a length but no content.
fn lost_start(source: &mut impl Source, control: &Control) -> Result<Option<Error>> {
    let mut input = Input::new(Box::new(source), control.clone());
    if input.size() == 0 {
        return Ok(Some(Error::truncated("the file is empty", 0)));
    }
    let start = input.up_to(0, ZERO_START)?;
    let is_zero = start.iter().all(|&byte| byte == 0);
    Ok(is_zero.then(|| Error::damaged("the file starts with zeros only", 0)))
}

fn read_packets(
    demuxer: &mut dyn Demuxer,
    tracks: &[Track],
    options: &CheckOptions,
    findings: &mut Findings,
) -> Result<()> {
    let size = demuxer.source_size();
    let mut checks = Vec::new();
    if options.depth == Depth::Full {
        for track in tracks {
            checks.push(TrackCheck::new(track, &options.control, findings)?);
        }
    }
    let mut samples = AudioBuffer::default();
    let mut span = Span::default();
    loop {
        options.control.cancel.check()?;
        findings.problems.append(&mut demuxer.take_problems());
        if options.stop_early && findings.problems.has_damage() {
            return Ok(());
        }
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                span.add(&packet, tracks);
                if let Some(check) = checks.iter_mut().find(|check| check.track.id == packet.track) {
                    check.decode(&packet, &options.control, &mut samples, findings)?;
                }
                options.control.report(packet.offset + packet.data.len() as u64, size);
            }
            Ok(None) => break,
            Err(error) => {
                findings.add(error, Problem::of_container)?;
                let decoders = checks.iter_mut().filter_map(|check| check.decoder.as_mut());
                decoders.for_each(|decoder| decoder.reset());
            }
        }
    }
    findings.problems.append(&mut demuxer.take_problems());
    if !findings.problems.has_damage() {
        if let Err(error) = demuxer.verify_whole() {
            findings.add(error, Problem::of_container)?;
        }
        for mut check in checks {
            check.compare_md5(findings);
        }
    }
    let is_cut = findings.problems.lists(ProblemKind::MissingData);
    if let Some(problem) = span.compare(demuxer.stated_length(), is_cut) {
        findings.problems.push_first(problem);
    }
    Ok(())
}

/// Sorts errors into damage and lack of support.
#[derive(Debug)]
struct Findings {
    problems: Problems,
    unsupported: BTreeSet<String>,
}

impl Findings {
    /// Returns only errors that prevent any statement about the file.
    fn add(&mut self, error: Error, describe: impl FnOnce(&Error) -> Problem) -> Result<()> {
        match error.kind() {
            ErrorKind::Damaged | ErrorKind::Truncated => self.problems.push(describe(&error)),
            ErrorKind::Unsupported | ErrorKind::UnknownFormat | ErrorKind::LimitExceeded => {
                self.unsupported.insert(error.message().to_owned());
            }
            ErrorKind::Io | ErrorKind::InvalidRequest | ErrorKind::Cancelled => return Err(error),
        }
        Ok(())
    }

    fn into_report(self, format: Option<ContainerFormat>, tracks: Vec<Track>) -> Report {
        let verdict = if self.problems.has_damage() {
            Verdict::Damaged
        } else if self.unsupported.is_empty() {
            Verdict::Intact
        } else {
            Verdict::Unsupported
        };
        Report {
            verdict,
            format,
            tracks,
            problems: self.problems,
            unsupported: self.unsupported.into_iter().collect(),
        }
    }
}

/// Decodes one track and throws the sound away.
struct TrackCheck {
    track: Track,
    /// `None` once something was met that the library does not support.
    decoder: Option<Box<dyn Decoder>>,
    /// Of the whole sound and what it should be.
    md5: Option<(Md5, [u8; 16])>,
    bytes: Vec<u8>,
}

impl TrackCheck {
    fn new(track: &Track, control: &Control, findings: &mut Findings) -> Result<Self> {
        Ok(Self {
            decoder: open_decoder(track, control, findings)?,
            md5: expected_md5(track),
            track: track.clone(),
            bytes: Vec::new(),
        })
    }

    fn decode(
        &mut self,
        packet: &Packet<'_>,
        control: &Control,
        samples: &mut AudioBuffer,
        findings: &mut Findings,
    ) -> Result<()> {
        if let Some(track) = &packet.new_track {
            let is_same_sound = codecs::stored_md5(track) == codecs::stored_md5(&self.track);
            if !is_same_sound {
                self.compare_md5(findings);
                self.md5 = expected_md5(track);
            }
            self.track = (**track).clone();
            self.decoder = open_decoder(track, control, findings)?;
        }
        let Some(decoder) = &mut self.decoder else {
            return Ok(());
        };
        match codecs::judge(&mut **decoder, packet, samples, self.md5.is_some()) {
            Ok(()) => {
                if let Some((md5, _)) = &mut self.md5 {
                    self.bytes.clear();
                    samples.write_bytes(&mut self.bytes);
                    md5.update(&self.bytes);
                }
            }
            Err(error) => {
                if !error.is_damage() {
                    self.decoder = None;
                }
                self.md5 = None;
                let track = &self.track;
                let time = packet.time.map(|time| track.time_base.to_time(time, track.sample_rate));
                findings.add(error.or_at_time(time), |error| {
                    Problem::new(ProblemKind::Sound, error).in_track(track.id)
                })?;
            }
        }
        Ok(())
    }

    /// Only for sound without any other damage, which would make the MD5 differ anyway.
    fn compare_md5(&mut self, findings: &mut Findings) {
        if let Some((md5, expected)) = self.md5.take()
            && self.decoder.is_some()
            && <[u8; 16]>::from(md5.finalize()) != expected
        {
            let what = "the sound is not the one whose MD5 the file carries";
            let error = Error::new(ErrorKind::Damaged, what);
            let problem = Problem::new(ProblemKind::Sound, &error).in_track(self.track.id);
            findings.problems.push(problem);
        }
    }
}

fn expected_md5(track: &Track) -> Option<(Md5, [u8; 16])> {
    codecs::stored_md5(track).map(|expected| (Md5::new(), expected))
}

fn open_decoder(track: &Track, control: &Control, findings: &mut Findings) -> Result<Option<Box<dyn Decoder>>> {
    match codecs::open(track, control) {
        Ok(decoder) => Ok(Some(decoder)),
        Err(error) => {
            findings.add(error, |error| Problem::of_container(error).in_track(track.id))?;
            Ok(None)
        }
    }
}
