//! Cutting files without encoding anything again: what stays of a video, its sound and its subtitles is copied as it is
//! into a new file of the same container, or with [`TrimOptions::container`] of another one.
//!
//! A video can only start with a key picture, so by default a part begins a bit earlier than asked for. In MP4 the
//! pictures in front of the wanted one can be hidden, see [`Precision::Exact`].
//!
//! ```no_run
//! # fn main() -> Result<(), vidia::Error> {
//! use std::time::Duration;
//! use vidia::edit::{TrimOptions, trim};
//!
//! let file = vidia::MappedFile::open("holiday.mp4")?;
//! let options = TrimOptions::keep([Duration::from_secs(60)..Duration::from_secs(90)]);
//! let cut = trim(&file, &options)?;
//! println!("{:?} of the old file", cut.parts());
//! cut.save("scene.mp4", vidia::Existing::Keep, &options.control)?;
//! # Ok(())
//! # }
//! ```

mod join;
pub(crate) mod pictures;
pub(crate) mod plan;
#[cfg(feature = "convert")]
mod remux;
#[cfg(feature = "smart-cut")]
mod smart;
#[cfg(feature = "convert")]
pub(crate) mod subtitles;
pub(crate) mod survey;
mod times;

use std::{io::Write, ops::Range, path::PathBuf, time::Duration};

pub use join::{JoinOptions, Joined, join};
use plan::{Plan, Wanted};
#[cfg(feature = "convert")]
use remux::Remux;
#[cfg(feature = "smart-cut")]
use smart::SmartCut;
#[cfg(feature = "convert")]
pub use subtitles::{Subtitle, SubtitleOptions, SubtitleTrack, from_srt, subtitle_tracks, subtitles, to_srt, to_vtt};
use survey::Survey;

#[cfg(feature = "smart-cut")]
use crate::{Threads, encode::Quality};
use crate::{
    containers::{
        Output,
        rewrite::{self, BoxedRewrite},
    },
    control::{Control, Stage, Unit},
    error::{Error, Result},
    limits::Limits,
    media::Track,
    new_file::{Existing, NewFile},
    seconds::as_duration,
};
#[cfg(feature = "convert")]
use crate::{format::ContainerFormat, pictures::Crop};

/// Where a part begins when no key picture lies at the wanted time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Precision {
    /// At the last key picture before it, so that nothing is lost.
    #[default]
    KeyPicture,
    /// At the key picture nearest to it.
    Nearest,
    /// Exactly there: the pictures from the key picture on are in the new file, but it says that they are not to be
    /// shown. Only MP4 and MOV can say so, and only for one part.
    Exact,
    /// Exactly there, as is its end: pictures up to the next key picture are encoded again, and those at the end that need
    /// one behind it. Only for H.264 and HEVC with 8 bit 4:2:0 pictures that are not interlaced, into MP4 or Matroska; anything
    /// else is refused as [`Error::Unsupported`], but where key pictures lie at the cuts and nothing has to be encoded.
    #[cfg(feature = "smart-cut")]
    Encoded,
}

/// Which parts of a video get into the new file, in the order they have in the old one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Parts {
    #[default]
    All,
    Keep(Vec<Range<Duration>>),
    /// Everything but these.
    Remove(Vec<Range<Duration>>),
}

#[derive(Debug, Clone, Default)]
pub struct TrimOptions {
    pub parts: Parts,
    pub limits: Limits,
    /// Of reading the file; writing gets its own.
    pub control: Control,
    pub precision: Precision,
    /// Numbers of the tracks to leave out, see [`Track::id`].
    pub dropped_tracks: Vec<u32>,
    /// Pictures and the seconds they take, as (30000, 1001), of a bare stream such as H.264 or MPEG-4, which has no times
    /// of its own: the rate it tells or 25 a second unless it is set here. Not for [`Precision::Encoded`].
    pub frame_rate: Option<(u32, u32)>,
    /// Of the new file, MP4 or Matroska; the same as before when it is `None`. Another one than before gets the main
    /// video, the sound, the words of subtitles that are text, chapters and the title. Attachments and other tags are lost, and
    /// other tracks, see [`Trimmed::lost_tracks`].
    #[cfg(feature = "convert")]
    pub container: Option<ContainerFormat>,
    /// For a new track of text, with the times of the old file. Only together with another container than before.
    #[cfg(feature = "convert")]
    pub subtitles: Vec<Subtitle>,
    /// The part of the pictures that is shown, as [`find_borders`](crate::pictures::find_borders) tells it. Nothing is
    /// encoded and nothing gets smaller: the rest is still in the file, whose settings hide it. Only for H.264 and HEVC in
    /// MP4 and Matroska, see [`Trimmed::crop`] for what comes out.
    #[cfg(feature = "convert")]
    pub crop: Option<Crop>,
    /// For [`Precision::Encoded`], one unless said otherwise.
    #[cfg(feature = "smart-cut")]
    pub threads: Threads,
    /// Of the pictures that [`Precision::Encoded`] encodes again, the usual one when it is `None`.
    #[cfg(feature = "smart-cut")]
    pub quality: Option<Quality>,
}

impl TrimOptions {
    /// Only these parts stay.
    pub fn keep(parts: impl IntoIterator<Item = Range<Duration>>) -> Self {
        Self {
            parts: Parts::Keep(parts.into_iter().collect()),
            ..Self::default()
        }
    }

    /// Everything but these parts stays.
    pub fn remove(parts: impl IntoIterator<Item = Range<Duration>>) -> Self {
        Self {
            parts: Parts::Remove(parts.into_iter().collect()),
            ..Self::default()
        }
    }

    fn open<'a>(&self, data: &'a [u8]) -> Result<BoxedRewrite<'a>> {
        #[cfg(feature = "smart-cut")]
        if self.precision == Precision::Encoded && self.frame_rate.is_some() {
            return Err(Error::Unsupported(
                "another frame rate where pictures are encoded".to_owned(),
            ));
        }
        rewrite::open_at_rate(data, self.limits, self.frame_rate, self.control.flag())
    }

    /// `None` when it is that of the old file.
    #[cfg(feature = "convert")]
    fn new_container(&self, data: &[u8]) -> Option<ContainerFormat> {
        self.container
            .filter(|&container| ContainerFormat::detect(data) != Some(container))
    }
}

/// How the packets get into the new file.
#[cfg(feature = "convert")]
#[derive(Debug, Clone)]
enum Way {
    /// Into one of the same container.
    Copy,
    Remux(Box<Remux>),
    #[cfg(feature = "smart-cut")]
    Encode(Box<SmartCut>),
}

/// A file that was cut in mind only; nothing is copied before it is written.
#[derive(Debug, Clone)]
pub struct Trimmed<'a> {
    data: &'a [u8],
    limits: Limits,
    frame_rate: Option<(u32, u32)>,
    plan: Plan,
    #[cfg(feature = "convert")]
    way: Way,
}

/// Parts in rising order that do not touch, in seconds.
fn joined(mut parts: Vec<Range<f64>>) -> Vec<Range<f64>> {
    parts.retain(|part| part.start < part.end);
    parts.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut joined: Vec<Range<f64>> = Vec::new();
    for part in parts {
        match joined.last_mut() {
            Some(last) if part.start <= last.end => last.end = last.end.max(part.end),
            _ => joined.push(part),
        }
    }
    joined
}

impl Parts {
    /// In seconds.
    pub(crate) fn kept(&self) -> Vec<Range<f64>> {
        let seconds = |parts: &[Range<Duration>]| {
            let parts = parts
                .iter()
                .map(|part| part.start.as_secs_f64()..part.end.as_secs_f64());
            joined(parts.collect())
        };
        match self {
            Self::All => vec![0.0..f64::MAX],
            Self::Keep(parts) => seconds(parts),
            Self::Remove(parts) => {
                let mut start = 0.0;
                let mut kept = Vec::new();
                for part in seconds(parts) {
                    kept.push(start..part.start);
                    start = part.end;
                }
                kept.push(start..f64::MAX);
                joined(kept)
            }
        }
    }
}

/// Decides what a new file with parts of this one has in it.
pub fn trim<'a>(data: &'a [u8], options: &TrimOptions) -> Result<Trimmed<'a>> {
    let mut demuxer = options.open(data)?;
    let parts = options.parts.kept();
    if options.precision == Precision::Exact && (parts.len() != 1 || !can_hide(&demuxer, options, data)) {
        return Err(Error::Unsupported(
            "hiding pictures anywhere but at the ends of an MP4 file".to_owned(),
        ));
    }
    check_container(options, data)?;
    #[cfg_attr(
        not(feature = "convert"),
        expect(unused_mut, reason = "nothing changes without another container")
    )]
    let mut survey = Survey::of_parts(
        &mut demuxer,
        data.len(),
        &parts,
        &options.dropped_tracks,
        &options.control,
    )?;
    survey.refuse_cuts(None)?;
    #[cfg(feature = "convert")]
    subtitles::refuse_without_place(&options.subtitles, options.new_container(data))?;
    #[cfg(feature = "convert")]
    if let Some(container) = options.new_container(data) {
        survey.fit_into(container);
    }
    let parts = survey.visible(parts);
    let wanted = Wanted {
        parts: &parts,
        precision: options.precision,
        is_continued: false,
        begins_twice: false,
        ends_twice: false,
    };
    let trimmed = Trimmed::new(data, &demuxer, options, &survey, &wanted);
    options.control.finish();
    trimmed
}

/// An error when there is no writer for the new file.
fn check_container(options: &TrimOptions, data: &[u8]) -> Result<()> {
    #[cfg(feature = "convert")]
    if options.new_container(data).is_some() {
        return Ok(());
    }
    let _ = options;
    rewrite::check_is_written(data)
}

fn can_hide(demuxer: &BoxedRewrite<'_>, options: &TrimOptions, data: &[u8]) -> bool {
    #[cfg(feature = "convert")]
    if let Some(container) = options.new_container(data) {
        return container == ContainerFormat::Mp4;
    }
    let _ = (options, data);
    let mut tracks = demuxer.info().tracks.iter();
    tracks.any(|track: &Track| demuxer.abilities(track.id).first_time == i64::MIN)
}

/// Divides a file at the key pictures nearest to these times, after reading it once. What the options select is ignored
/// but for the tracks and [`Precision::Encoded`], with which the file is divided exactly at these times.
///
/// Where pictures of the next group are shown before its key picture, the piece in front of the cut has the key picture
/// as well.
pub fn split<'a>(data: &'a [u8], at: &[Duration], options: &TrimOptions) -> Result<Vec<Trimmed<'a>>> {
    let mut demuxer = options.open(data)?;
    check_container(options, data)?;
    #[cfg_attr(
        not(feature = "convert"),
        expect(unused_mut, reason = "nothing changes without another container")
    )]
    let mut survey = Survey::new(&mut demuxer, data.len(), &options.dropped_tracks, &options.control)?;
    survey.refuse_cuts(None)?;
    #[cfg(feature = "convert")]
    subtitles::refuse_without_place(&options.subtitles, options.new_container(data))?;
    #[cfg(feature = "convert")]
    if let Some(container) = options.new_container(data) {
        survey.fit_into(container);
    }
    let starts = survey.main().map(|(_, pictures)| pictures.starts());
    #[cfg(feature = "smart-cut")]
    let starts = starts.filter(|_| options.precision != Precision::Encoded);
    let nearest = |time: &Duration| {
        let time = time.as_secs_f64();
        let Some(starts) = &starts else { return Some(time) };
        let distance = |start: &f64| (start - time).abs();
        starts
            .iter()
            .copied()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    let mut borders: Vec<f64> = at.iter().filter_map(nearest).filter(|&time| time > 0.0).collect();
    borders.extend([0.0, f64::MAX]);
    borders.sort_by(f64::total_cmp);
    borders.dedup();
    let pieces = borders.windows(2).filter_map(|borders| {
        let part = borders.first().copied().unwrap_or(0.0)..borders.last().copied().unwrap_or(f64::MAX);
        let parts = survey.visible(vec![part]);
        if parts.is_empty() {
            return None;
        }
        let wanted = Wanted {
            parts: &parts,
            precision: match options.precision {
                #[cfg(feature = "smart-cut")]
                Precision::Encoded => Precision::Encoded,
                _ => Precision::KeyPicture,
            },
            is_continued: false,
            begins_twice: false,
            ends_twice: false,
        };
        Some(Trimmed::new(data, &demuxer, options, &survey, &wanted))
    });
    let pieces = pieces.collect();
    options.control.finish();
    pieces
}

impl<'a> Trimmed<'a> {
    fn new(
        data: &'a [u8],
        demuxer: &BoxedRewrite<'a>,
        options: &TrimOptions,
        survey: &Survey,
        wanted: &Wanted<'_>,
    ) -> Result<Self> {
        #[cfg(feature = "convert")]
        let new = |plan, way| Self {
            data,
            limits: options.limits,
            frame_rate: options.frame_rate,
            plan,
            way,
        };
        #[cfg(feature = "smart-cut")]
        let exact = if wanted.precision == Precision::Encoded {
            let (plan, cut) = smart::cut(demuxer, data, survey, wanted.parts, options)?;
            if let Some(cut) = cut {
                if options.crop.is_some() {
                    return Err(Error::Unsupported(
                        "cropping and encoding at the cuts at once".to_owned(),
                    ));
                }
                return Ok(new(plan, Way::Encode(Box::new(cut))));
            }
            Some(plan)
        } else {
            None
        };
        #[cfg(not(feature = "smart-cut"))]
        let exact = None;
        let plan = exact.map_or_else(|| Plan::new(survey, wanted), Ok)?;
        #[cfg(feature = "convert")]
        if options.new_container(data).is_some() || options.crop.is_some() {
            let remux = Remux::new(demuxer, data, survey, &plan, options)?;
            return Ok(new(plan, Way::Remux(Box::new(remux))));
        }
        #[cfg(feature = "convert")]
        return Ok(new(plan, Way::Copy));
        #[cfg(not(feature = "convert"))]
        {
            let _ = demuxer;
            Ok(Self {
                data,
                limits: options.limits,
                frame_rate: options.frame_rate,
                plan,
            })
        }
    }

    fn open(&self, control: &Control) -> Result<BoxedRewrite<'a>> {
        rewrite::open_at_rate(self.data, self.limits, self.frame_rate, control.flag())
    }

    /// The parts of the old file that the new one shows.
    pub fn parts(&self) -> Vec<Range<Duration>> {
        let parts = self.plan.changes.parts.iter();
        parts
            .map(|part| as_duration(part.old.start)..as_duration(part.old.end))
            .collect()
    }

    /// Numbers of the tracks that the container of the new file has no place for.
    #[cfg(feature = "convert")]
    pub fn lost_tracks(&self) -> &[u32] {
        match &self.way {
            Way::Copy => &[],
            Way::Remux(remux) => remux.lost_tracks(),
            #[cfg(feature = "smart-cut")]
            Way::Encode(cut) => cut.lost_tracks(),
        }
    }

    /// What is shown of the pictures of the old file when they are cropped: at least the part that was wanted, and a row or
    /// a few more where the codec cannot hide so few.
    #[cfg(feature = "convert")]
    pub fn crop(&self) -> Option<Crop> {
        match &self.way {
            Way::Remux(remux) => remux.crop(),
            Way::Copy => None,
            #[cfg(feature = "smart-cut")]
            Way::Encode(_) => None,
        }
    }

    /// Pictures that are not copied, see [`Precision::Encoded`].
    #[cfg(feature = "smart-cut")]
    pub fn encoded_pictures(&self) -> usize {
        match &self.way {
            Way::Encode(cut) => cut.encoded_pictures(),
            Way::Copy | Way::Remux(_) => 0,
        }
    }

    /// Writes a file that is not only a selection from the old one. Returns false when it is.
    #[cfg(feature = "convert")]
    fn write_new(&self, place: Option<PathBuf>, control: &Control, sink: &mut PartSink<'_>) -> Result<bool> {
        match &self.way {
            Way::Copy => return Ok(false),
            Way::Remux(remux) => remux.write(self, place, control, sink)?,
            #[cfg(feature = "smart-cut")]
            Way::Encode(cut) => cut.write(self, place, control, sink)?,
        }
        Ok(true)
    }

    /// How long the new file is.
    pub fn duration(&self) -> Duration {
        as_duration(self.plan.changes.duration().unwrap_or(0.0))
    }

    /// Writes the file under this name. When it fails or is stopped, nothing is left of it.
    pub fn save(&self, target: impl Into<PathBuf>, existing: Existing, control: &Control) -> Result<()> {
        #[cfg(feature = "convert")]
        if !matches!(self.way, Way::Copy) {
            /// The packets are read, put together and copied.
            const READING_SHARE: f64 = 0.5;
            let mut file = NewFile::create(target.into(), existing)?;
            let place = file.place_beside();
            let reading = control.part(READING_SHARE);
            let meter = control.stage(Stage::Writing, Unit::Bytes, self.plan.bytes, 1.0 - READING_SHARE);
            self.write_new(place, &reading, &mut |part| part.write_into(&mut file, &meter))?;
            file.commit()?;
            drop(meter);
            control.finish();
            return Ok(());
        }
        save(target.into(), existing, control, self.plan.bytes, |sink| {
            self.write_parts(control, sink)
        })
    }

    pub fn write_to(&self, writer: &mut impl Write, control: &Control) -> Result<()> {
        self.write_parts(control, &mut |part| write_part(&part, writer))
    }

    fn write_parts(&self, control: &Control, sink: &mut PartSink<'_>) -> Result<()> {
        #[cfg(feature = "convert")]
        if self.write_new(None, control, sink)? {
            return Ok(());
        }
        let mut demuxer = self.open(control)?;
        let mut chooser = self.plan.chooser();
        let choose = &mut |packet: &crate::media::Packet<'_>| chooser.choose(packet);
        demuxer.rewrite(choose, &self.plan.changes, &mut |part| sink(part))
    }
}

pub(crate) type PartSink<'s> = dyn FnMut(Output<'_>) -> Result<()> + 's;

pub(crate) fn save(
    target: PathBuf,
    existing: Existing,
    control: &Control,
    bytes: u64,
    write: impl FnOnce(&mut PartSink<'_>) -> Result<()>,
) -> Result<()> {
    let mut file = NewFile::create(target, existing)?;
    let meter = control.stage(Stage::Writing, Unit::Bytes, bytes, 1.0);
    write(&mut |part| part.write_into(&mut file, &meter))?;
    file.commit()?;
    drop(meter);
    control.finish();
    Ok(())
}

pub(crate) fn write_part(part: &Output<'_>, writer: &mut impl Write) -> Result<()> {
    part.write_to(writer).map_err(|source| Error::Write {
        path: PathBuf::new(),
        source: std::sync::Arc::new(source),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_removed_leaves_the_rest() {
        let seconds = |start, end| Duration::from_secs(start)..Duration::from_secs(end);
        let options = TrimOptions::remove([seconds(5, 7), seconds(0, 2), seconds(6, 9)]);
        assert_eq!(options.parts.kept(), [2.0..5.0, 9.0..f64::MAX]);
        let options = TrimOptions::keep([seconds(5, 7), seconds(3, 3), seconds(6, 9)]);
        assert_eq!(options.parts.kept(), [5.0..9.0]);
        assert_eq!(TrimOptions::default().parts.kept(), [0.0..f64::MAX]);
    }
}
