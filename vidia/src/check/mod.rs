//! Verdict about a file: its container structure, then every video frame decoded.
//!
//! ```no_run
//! # fn main() -> vidia::Result<()> {
//! let file = vidia::MappedFile::open("video.mp4")?;
//! let report = vidia::check::check(&file, &vidia::check::CheckOptions::default())?;
//! println!("{:?}, {} problems", report.verdict, report.problem_count);
//! # Ok(())
//! # }
//! ```

mod decode;
mod length;
pub(crate) mod sound;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::Duration,
};

use self::{length::Span, sound::Sounds};
use crate::{
    containers::{self, Demuxer},
    control::{Control, Meter, Stage, Unit},
    error::{Error, Result},
    format::ContainerFormat,
    limits::Limits,
    media::{Packet, TimeBase, Track, TrackKind, VideoCodec},
    seconds::as_duration,
    threads::Threads,
};

const DEFAULT_MAX_PROBLEMS: usize = 100;
/// A file that starts with this many zero bytes lost its beginning; no format starts so.
const ZERO_START: usize = 512;
/// Shorter packets of zeros may be a legitimate way to repeat a frame.
const MIN_ZERO_PACKET: usize = 64;
/// So many packets of a video have at least one picture in them, unless its settings are lost.
pub(crate) const LEAST_WITH_A_PICTURE: u64 = 10;
/// How much of the time of a check goes into reading the container.
const READING_SHARE: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Everything that this library can check is right; what it cannot is listed in [`Report::unverified`].
    Intact,
    /// At least one [`Problem`] was found.
    Damaged,
    /// No damage was found, but the video could not be decoded with this library, so nothing is known about it.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProblemKind {
    /// The container is damaged.
    Structure,
    /// The container describes data that is not in the file.
    MissingData,
    /// Coded video that breaks the rules of its codec.
    Video,
    /// Coded sound that breaks the rules of its codec.
    Sound,
    /// The file does not tell how long it is, or tells a wrong length, because its recording was never finished. No picture and no sound is
    /// missing for that, but players show a wrong length and cannot seek; [`repair`](mod@crate::repair) writes a file with the right one.
    Length,
}

impl fmt::Display for ProblemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Structure => "structure",
            Self::MissingData => "missing data",
            Self::Video => "video",
            Self::Sound => "sound",
            Self::Length => "length",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: ProblemKind,
    /// Position in the file.
    pub offset: Option<u64>,
    /// When it is shown.
    pub time: Option<Duration>,
    pub track: Option<u32>,
    /// Names the position as well.
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        if let Some(time) = self.time {
            write!(f, " at {:.3} s", time.as_secs_f64())?;
        }
        Ok(())
    }
}

impl Report {
    /// No container was recognized, which is no verdict about the file: it may be of a format that this build lacks, or it is not a video at all.
    pub fn is_unrecognized(&self) -> bool {
        self.verdict == Verdict::Unsupported && self.format.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Depth {
    /// Only the container: fast, reads the indexes and finds missing data, but not damaged frames.
    Structure,
    #[default]
    Full,
}

#[derive(Debug, Clone)]
pub struct CheckOptions {
    pub limits: Limits,
    pub control: Control,
    pub depth: Depth,
    /// Problems listed in the report; all of them are counted.
    pub max_problems: usize,
    /// Stop at the first problem, when only the verdict matters.
    pub stop_early: bool,
    /// One unless said otherwise. The same `Threads` can serve several files at once.
    pub threads: Threads,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            control: Control::default(),
            depth: Depth::default(),
            max_problems: DEFAULT_MAX_PROBLEMS,
            stop_early: false,
            threads: Threads::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub verdict: Verdict,
    pub format: Option<ContainerFormat>,
    /// The first problems, those of the container before those of the video, each group in stream order.
    pub problems: Vec<Problem>,
    pub problem_count: u64,
    /// Why the video, or a part of it, could not be decoded.
    pub unsupported: Vec<String>,
    /// Content that was not checked beyond its presence in the file or only in part, such as sound of some codecs. Problems in it can be
    /// listed all the same.
    pub unverified: Vec<String>,
    pub packets: u64,
    /// Decoded pictures.
    pub frames: u64,
}

/// Reading the packets of such a file tells next to nothing about it.
const NOTHING_KNOWN: &str = "no track is known to hold pictures or sound";

/// Collects problems up to the limit.
#[derive(Debug, Default)]
struct Findings {
    problems: Vec<Problem>,
    count: u64,
    unsupported: BTreeSet<String>,
}

impl Findings {
    /// Sorts an error into damage and lack of support. Only cancelling and reading errors are returned.
    fn add(&mut self, error: Error, place: Place, max_problems: usize) -> Result<()> {
        let (kind, offset) = match &error {
            Error::Truncated { offset, .. } => (ProblemKind::MissingData, *offset),
            Error::Malformed { offset, .. } => (ProblemKind::Structure, *offset),
            Error::Unsupported(what) => {
                self.unsupported.insert(what.clone());
                return Ok(());
            }
            Error::UnknownFormat | Error::LimitExceeded { .. } | Error::Internal { .. } => {
                self.unsupported.insert(error.to_string());
                return Ok(());
            }
            Error::Read { .. }
            | Error::Write { .. }
            | Error::WrongResult(_)
            | Error::TargetTooSmall { .. }
            | Error::Cancelled => return Err(error),
        };
        let problem = Problem {
            kind: place.content.unwrap_or(kind),
            offset: Some(offset),
            time: place.time.map(as_duration),
            track: place.track,
            message: error.to_string(),
        };
        self.push(problem, max_problems);
        Ok(())
    }

    fn push(&mut self, problem: Problem, max_problems: usize) {
        self.count += 1;
        if self.problems.len() < max_problems {
            self.problems.push(problem);
        }
    }

    fn append(&mut self, mut other: Self, max_problems: usize) {
        self.count += other.count;
        self.problems.append(&mut other.problems);
        self.problems.truncate(max_problems);
        self.unsupported.append(&mut other.unsupported);
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Place {
    track: Option<u32>,
    time: Option<f64>,
    /// What the problem is about when it is not the container.
    content: Option<ProblemKind>,
}

impl Place {
    fn in_video(packet: &Packet<'_>, base: TimeBase) -> Self {
        Self::within(packet, base, ProblemKind::Video)
    }

    fn within(packet: &Packet<'_>, base: TimeBase, content: ProblemKind) -> Self {
        Self {
            track: Some(packet.track),
            time: packet.pts.map(|pts| base.seconds(pts)),
            content: Some(content),
        }
    }
}

/// Where a packet lies in the file.
pub(crate) fn bytes_of(packet: &Packet<'_>) -> (u64, u64) {
    (packet.offset, packet.offset + packet.data.len() as u64)
}

/// Whether the damage lies in these bytes, which end before the last number.
fn is_within(error: &Error, (start, end): (u64, u64)) -> bool {
    match error {
        Error::Malformed { offset, .. } | Error::Truncated { offset, .. } => (start..end).contains(offset),
        _ => false,
    }
}

/// Whether an error that came with a packet, or with the end, is about the one decoded before it: some pictures end only where the next
/// one begins. Where an index is damaged both may lie in the same place.
pub(crate) fn is_of_last(error: &Error, last: (u64, u64), packet: Option<&Packet<'_>>) -> bool {
    is_within(error, last) && !packet.is_some_and(|packet| is_within(error, bytes_of(packet)))
}

/// Checks a whole file. An error means that no verdict was reached: the check was cancelled.
pub fn check(data: &[u8], options: &CheckOptions) -> Result<Report> {
    let mut report = Report {
        verdict: Verdict::Intact,
        format: ContainerFormat::detect(data),
        problems: Vec::new(),
        problem_count: 0,
        unsupported: Vec::new(),
        unverified: Vec::new(),
        packets: 0,
        frames: 0,
    };
    let mut findings = Findings::default();
    let start = data.get(..ZERO_START.min(data.len())).unwrap_or_default();
    let has_lost_start = start.iter().all(|&byte| byte == 0);
    if has_lost_start {
        let what = if data.is_empty() {
            "file: it is empty"
        } else {
            "file: it starts with zeros"
        };
        findings.add(
            Error::Malformed { what, offset: 0 },
            Place::default(),
            options.max_problems,
        )?;
    }
    match containers::open(data, options.limits, options.control.flag()) {
        Ok(mut demuxer) => check_streams(&mut *demuxer, data.len(), options, (&mut report, &mut findings))?,
        Err(_) if has_lost_start => {}
        Err(error) => findings.add(error, Place::default(), options.max_problems)?,
    }
    options.control.check()?;
    options.control.finish();
    report.verdict = if findings.count > 0 {
        Verdict::Damaged
    } else if findings.unsupported.is_empty() {
        Verdict::Intact
    } else {
        Verdict::Unsupported
    };
    report.problems = findings.problems;
    report.problem_count = findings.count;
    report.unsupported = findings.unsupported.into_iter().collect();
    Ok(report)
}

fn check_streams<'a>(
    demuxer: &mut (dyn Demuxer<'a> + Send + 'a),
    length: usize,
    options: &CheckOptions,
    (report, findings): (&mut Report, &mut Findings),
) -> Result<()> {
    let tracks = demuxer.info().tracks.clone();
    demuxer.verify_checksums(true);
    let mut sounds = Sounds::new(&tracks, options);
    let videos = tracks.iter().filter(|track| track.video().is_some()).count();
    let decodes = options.depth == Depth::Full && videos > 0;
    let share = if decodes { READING_SHARE } else { 1.0 };
    let meter = options.control.stage(Stage::Reading, Unit::Bytes, length as u64, share);
    let counts = read_all_packets(demuxer, &tracks, options, &meter, (report, findings, &mut sounds))?;
    drop(meter);
    if report.packets > 0 && tracks.iter().all(|track| matches!(track.kind, TrackKind::Other)) {
        findings.unsupported.insert(NOTHING_KNOWN.to_owned());
    }
    let share = (1.0 - share) / videos.max(1) as f64;
    demuxer.verify_checksums(false);
    for error in demuxer.structure_errors() {
        findings.add(copy_of(error), Place::default(), options.max_problems)?;
    }
    for track in &tracks {
        match &track.kind {
            TrackKind::Video(_) if options.depth == Depth::Structure => {
                report.unverified.push(format!("frames of track {}", track.id));
            }
            TrackKind::Video(_) => {
                if options.stop_early && findings.count > 0 {
                    return Ok(());
                }
                demuxer.rewind();
                let count = counts.get(&track.id).copied().unwrap_or(0);
                let control = options.control.part(share);
                let (frames, found) = decode::check_track(demuxer, track, options, (&control, count), report.format)?;
                report.frames += frames;
                let shows_nothing = frames == 0 && found.count == 0 && found.unsupported.is_empty();
                findings.append(found, options.max_problems);
                if shows_nothing && count >= LEAST_WITH_A_PICTURE {
                    findings.push(without_pictures(track), options.max_problems);
                }
            }
            TrackKind::Audio { .. } => {
                let found = sounds.finish(track.id);
                if !found.as_ref().is_some_and(|(_, is_thorough)| *is_thorough) {
                    report.unverified.push(format!("sound of track {}", track.id));
                }
                if let Some((found, _)) = found {
                    findings.append(found, options.max_problems);
                }
            }
            TrackKind::Other => {}
        }
    }
    Ok(())
}

fn without_pictures(track: &Track) -> Problem {
    Problem {
        kind: ProblemKind::Video,
        offset: None,
        time: None,
        track: Some(track.id),
        message: "no picture comes out of the video, its settings are missing".to_owned(),
    }
}

/// Returns how many packets every track has. Empty ones only fill the time and are not counted.
fn read_all_packets<'a>(
    demuxer: &mut (dyn Demuxer<'a> + Send + 'a),
    tracks: &[Track],
    options: &CheckOptions,
    meter: &Meter,
    (report, findings, sounds): (&mut Report, &mut Findings, &mut Sounds),
) -> Result<BTreeMap<u32, u64>> {
    let mut counts = BTreeMap::new();
    let mut span = Span::default();
    loop {
        meter.check()?;
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => {
                let is_cut = findings
                    .problems
                    .iter()
                    .any(|problem| problem.kind == ProblemKind::MissingData);
                if let Some(problem) = span.compare(demuxer.stated_length(), is_cut) {
                    findings.push(problem, options.max_problems);
                }
                return Ok(counts);
            }
            Err(error) => {
                findings.add(error, Place::default(), options.max_problems)?;
                if options.stop_early && findings.count > 0 {
                    return Ok(counts);
                }
                continue;
            }
        };
        report.packets += 1;
        *counts.entry(packet.track).or_default() += u64::from(!packet.data.is_empty());
        meter.reach(packet.offset);
        let track = tracks.iter().find(|track| track.id == packet.track);
        if let Some(track) = track {
            sounds.check(&packet, track, options)?;
            span.add(&packet, track);
        }
        if let Some(track) = track
            && is_wiped(track, &packet)
        {
            let error = Error::Malformed {
                what: "coded picture: only zeros",
                offset: packet.offset,
            };
            findings.add(error, Place::in_video(&packet, track.time_base), options.max_problems)?;
        }
    }
}

/// Whether nothing but zeros is left of a coded picture, which some decoders take for a picture without content.
pub(crate) fn is_wiped(track: &Track, packet: &Packet<'_>) -> bool {
    // unknown codecs may store pictures without compression, where zeros are black
    let is_compressed = track
        .video()
        .is_some_and(|video| !matches!(video.codec, VideoCodec::Other(_)));
    is_compressed && packet.data.len() >= MIN_ZERO_PACKET && packet.data.iter().all(|&byte| byte == 0)
}

/// Structure errors are only lent by the demuxer.
fn copy_of(error: &Error) -> Error {
    match error {
        Error::Malformed { what, offset } => Error::Malformed { what, offset: *offset },
        Error::Truncated { what, offset } => Error::Truncated { what, offset: *offset },
        Error::Unsupported(what) => Error::Unsupported(what.clone()),
        other => Error::Unsupported(other.to_string()),
    }
}
