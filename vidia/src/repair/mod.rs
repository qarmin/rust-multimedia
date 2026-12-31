//! Repair of damaged files: what is left of the original is written into a new, valid file of the same container.
//!
//! Nothing is encoded again. Damaged pictures stay with their damage, as they may still show something, and only what holds no
//! picture at all is left out. With [`RepairOptions::only_whole`] every picture of the result is one of the original.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use vidia::repair::{Outcome, RepairOptions, repair};
//!
//! let file = vidia::MappedFile::open("broken.mp4")?;
//! if let Outcome::Repaired(result) = repair(&file, &RepairOptions::default())? {
//!     println!("{} whole pictures, {} damaged", result.frames_kept, result.frames_flawed);
//!     result.output.save("repaired.mp4", vidia::Existing::Keep, &vidia::Control::default())?;
//! }
//! # Ok(())
//! # }
//! ```

#[cfg(all(feature = "mp4", any(feature = "h264", feature = "hevc")))]
mod bare;
mod finder;
mod gaps;
#[cfg(all(feature = "mp4", any(feature = "dnxhd", feature = "mjpeg", feature = "prores")))]
mod intra;
mod judge;
mod losses;
mod reference;
mod salvage;
#[cfg(all(
    feature = "mp4",
    feature = "sound",
    any(
        feature = "h264",
        feature = "hevc",
        feature = "dnxhd",
        feature = "mjpeg",
        feature = "prores",
        feature = "h263",
        feature = "av1"
    )
))]
mod sound;
#[cfg(all(feature = "mp4", feature = "h263"))]
mod start_codes;
#[cfg(all(feature = "mp4", feature = "av1"))]
mod temporal_units;
mod transfer;
#[cfg(all(
    feature = "mp4",
    feature = "sound",
    any(feature = "mkv", feature = "flv", feature = "avi"),
    any(feature = "h264", feature = "hevc")
))]
mod undescribed;

use std::{fmt, iter, time::Duration};

pub use reference::Reference;

use crate::{
    check::{CheckOptions, Report, Verdict, check},
    containers::{Output, rewrite},
    control::{Control, Stage, Unit},
    error::Result,
    limits::Limits,
    media::TrackKind,
    threads::Threads,
};

/// Shares of the time a repair takes, as far as anyone can tell before it.
const CHECK_SHARE: f64 = 0.5;
const REWRITE_SHARE: f64 = 0.3;
/// Of each of the searches that follow when nothing else helps.
const SEARCH_SHARE: f64 = 0.05;

#[derive(Debug, Clone, Default)]
pub struct RepairOptions {
    pub limits: Limits,
    pub control: Control,
    /// One unless said otherwise. The same `Threads` can serve several files at once.
    pub threads: Threads,
    /// Leave out damaged pictures and those predicted from them. What is left has no visible damage, but more and longer gaps.
    pub only_whole: bool,
    /// Leave all times as they are. Otherwise a stretch in which damage left neither pictures nor sound shrinks to a second.
    pub keep_gaps: bool,
    /// An intact file from the same camera or program, for files that lost the description of their video.
    pub reference: Option<Reference>,
    /// Do not search for the settings of a video that neither the file nor a reference describes. The search takes seconds, on a
    /// single thread minutes.
    pub only_known_settings: bool,
}

impl RepairOptions {
    fn for_part(&self, share: f64) -> Self {
        Self {
            control: self.control.part(share),
            ..self.clone()
        }
    }
}

/// How the data of a repaired file was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// The container could be read; damaged packets were left out.
    Rewritten,
    /// The index was there but pointed to wrong places, because bytes are missing or were added or the index itself is
    /// damaged; the packets were found around them.
    Relinked,
    /// Damaged fields in the description of the tracks were corrected by what the rest of it tells.
    DescriptionMended,
    /// The beginning of the file is damaged, the description of the tracks was found by searching the whole file.
    HeadersFound,
    /// The description of the tracks is lost, but their packets still have times; what they are was learned from their content. Tracks
    /// whose settings stand nowhere else (Vorbis, Theora, uncompressed sound) are left out.
    DescriptionRebuilt,
    /// A transfer stored the file with the sizes of its chunks in between, or with a carriage return in front of every line feed. Without
    /// them it is whole again.
    TransferUndone,
    /// The index is lost; the pictures were found one by one and have a new one. So was one track of sound between them: AAC, AC-3,
    /// MPEG audio, AMR and samples without compression, others are lost. Rates of the sound and of the pictures that the streams do
    /// not tell are those that fit each other.
    IndexRebuilt,
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rewritten => "rewritten",
            Self::Relinked => "offsets corrected",
            Self::DescriptionMended => "description corrected",
            Self::HeadersFound => "headers found",
            Self::DescriptionRebuilt => "description rebuilt",
            Self::TransferUndone => "transfer undone",
            Self::IndexRebuilt => "index rebuilt",
        })
    }
}

#[derive(Debug, Clone)]
pub struct Repaired<'a> {
    pub output: Output<'a>,
    pub method: Method,
    /// Whole coded pictures in the new file.
    pub frames_kept: u64,
    /// Coded pictures that were readable but are damaged or predicted from such. What a cut file lacks is not known and not counted.
    pub frames_lost: u64,
    /// Of the lost ones, those that are in the new file all the same, with visible damage. With [`RepairOptions::only_whole`] these are
    /// only pictures that whole ones behind them need, without their unreadable part, which shows the picture before instead.
    pub frames_flawed: u64,
    /// Of the gaps that damage made, so that the new file is that much shorter.
    pub time_taken_out: Duration,
    /// Coded pictures that the description of the damaged file tells of, those that a cut file lacks included. `None` where the
    /// container keeps no such number (only MP4 and AVI do), where it makes no sense or is lost with the description.
    pub frames_described: Option<u64>,
    /// Packets of sound and other tracks in the new file.
    pub other_packets: u64,
    /// Packets of sound that were readable but broken, and left out. `None` when nothing tells how much there was: without an
    /// index only what can be read is found, which is the case for [`Method::IndexRebuilt`] and for an index that is cut in front of it.
    pub sound_lost: Option<u64>,
    /// Every picture of the new file decodes without an error.
    pub verified: bool,
    /// Nothing in the file nor a [`Reference`] described the video, so its settings are those with which it decodes. Settings that
    /// make no difference to the decoding are only the usual ones: the cropping, and rarely colours or the depth of samples,
    /// may differ from the original.
    pub has_guessed_settings: bool,
}

impl Repaired<'_> {
    /// Nobody can tell whether better settings or another way to read the file would have given whole ones.
    const fn is_all_flawed(&self) -> bool {
        self.frames_kept == 0 && self.frames_flawed > 0
    }
}

#[derive(Debug, Clone)]
pub enum Outcome<'a> {
    /// Nothing is wrong with the file.
    Intact,
    Repaired(Box<Repaired<'a>>),
    /// Nothing useful could be recovered; the text tells why.
    Unrecoverable(String),
    /// The file is of a kind this library cannot judge.
    Unsupported(String),
}

/// Checks a file and, when it is damaged, puts together a new one from what is left.
pub fn repair<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Outcome<'a>> {
    let report = checked(data, options)?;
    if report.verdict == Verdict::Intact {
        options.control.finish();
        return Ok(Outcome::Intact);
    }
    if let Some(outcome) = transfer::undone(data, &options.for_part(1.0 - CHECK_SHARE))? {
        options.control.finish();
        return Ok(outcome);
    }
    repair_checked(data, &report, options)
}

/// Without asking again whether a transfer changed the file.
fn repair_untransferred<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Outcome<'a>> {
    let report = checked(data, options)?;
    repair_checked(data, &report, options)
}

fn checked(data: &[u8], options: &RepairOptions) -> Result<Report> {
    check(
        data,
        &CheckOptions {
            limits: options.limits,
            control: options.control.part(CHECK_SHARE),
            max_problems: usize::MAX,
            threads: options.threads.clone(),
            ..CheckOptions::default()
        },
    )
}

fn repair_checked<'a>(data: &'a [u8], report: &Report, options: &RepairOptions) -> Result<Outcome<'a>> {
    match report.verdict {
        Verdict::Intact => {
            options.control.finish();
            return Ok(Outcome::Intact);
        }
        Verdict::Unsupported if report.packets > 0 => {
            options.control.finish();
            return Ok(Outcome::Unsupported(report.unsupported.join(", ")));
        }
        _ => {}
    }
    let mut reason = "nothing in the file describes its content".to_owned();
    let opened = rewrite::open(data, options.limits, options.control.flag()).ok();
    if opened.is_some() && rewrite::check_is_written(data).is_err() {
        options.control.finish();
        let reason = "files of this container are only read; trimming into MP4 or Matroska keeps what is left of it";
        return Ok(Outcome::Unrecoverable(reason.to_owned()));
    }
    #[cfg(all(
        feature = "mp4",
        feature = "sound",
        feature = "flv",
        any(feature = "h264", feature = "hevc")
    ))]
    if let Some(demuxer) = &opened
        && let Some(result) = undescribed::of_opened(data, demuxer.info(), options)?
    {
        options.control.finish();
        return Ok(Outcome::Repaired(Box::new(result)));
    }
    let mended = with_mended_description(data, options)?;
    let is_misdescribed = matches!(mended, Mended::Useless);
    // taken when nothing gives a whole picture
    let mut flawed = None;
    if let Mended::Repaired(result) = mended {
        if result.is_all_flawed() {
            flawed = Some(result);
        } else {
            let result = with_best_settings(data, *result, options)?;
            options.control.finish();
            return Ok(Outcome::Repaired(Box::new(result)));
        }
    }
    let attempts = opened.map(|demuxer| (Method::Rewritten, demuxer)).into_iter();
    let search = || {
        let control = &options.control;
        let _meter = control.stage(Stage::Searching, Unit::Bytes, 0, SEARCH_SHARE);
        rewrite::recover(data, options.limits, control.flag())
    };
    let searched = iter::once_with(search).flatten();
    let searched = searched.map(|demuxer| (Method::HeadersFound, demuxer));
    for (method, demuxer) in attempts.chain(searched) {
        // what the checker read is not what a search for headers finds
        let report = (method == Method::Rewritten).then_some(report);
        let share = if method == Method::Rewritten {
            REWRITE_SHARE
        } else {
            SEARCH_SHARE
        };
        let mut kinds = demuxer.info().tracks.iter().map(|track| &track.kind);
        let is_understood = kinds.any(|kind| !matches!(kind, TrackKind::Other));
        let result = salvage::salvage_flawed(demuxer, data, method, report, &options.for_part(share));
        options.control.check()?;
        match result {
            // the packets of a track whose damaged description hides that nothing in it can be decoded
            Ok(Some(result)) if is_misdescribed && !is_understood && result.frames_kept == 0 => {
                "no picture could be decoded".clone_into(&mut reason);
            }
            Ok(Some(result)) if result.is_all_flawed() => {
                "no picture could be decoded".clone_into(&mut reason);
                flawed.get_or_insert_with(|| Box::new(result));
            }
            Ok(Some(result)) => {
                let result = with_best_settings(data, result, options)?;
                options.control.finish();
                return Ok(Outcome::Repaired(Box::new(result)));
            }
            Ok(None) => "no picture could be decoded".clone_into(&mut reason),
            Err(error) => reason = error.to_string(),
        }
    }
    #[cfg(all(
        feature = "mp4",
        feature = "sound",
        any(feature = "mkv", feature = "flv", feature = "avi"),
        any(feature = "h264", feature = "hevc")
    ))]
    if let Some(result) = undescribed::repair(data, options)? {
        options.control.finish();
        return Ok(Outcome::Repaired(Box::new(result)));
    }
    if let Some(result) = with_new_index(data, options)? {
        options.control.finish();
        return Ok(Outcome::Repaired(Box::new(result)));
    }
    options.control.check()?;
    options.control.finish();
    Ok(flawed.map_or(Outcome::Unrecoverable(reason), Outcome::Repaired))
}

/// The same with settings found by trying them out, when those of the file are damaged.
#[cfg_attr(
    not(all(
        feature = "mp4",
        feature = "sound",
        any(feature = "mkv", feature = "flv", feature = "avi"),
        any(feature = "h264", feature = "hevc")
    )),
    expect(unused_variables, clippy::unnecessary_wraps, reason = "no settings can be found")
)]
fn with_best_settings<'a>(data: &'a [u8], result: Repaired<'a>, options: &RepairOptions) -> Result<Repaired<'a>> {
    #[cfg(all(
        feature = "mp4",
        feature = "sound",
        any(feature = "mkv", feature = "flv", feature = "avi"),
        any(feature = "h264", feature = "hevc")
    ))]
    if let Some(better) = undescribed::with_new_settings(data, &result, options)? {
        return Ok(better);
    }
    Ok(result)
}

/// What a file with corrected descriptions of its tracks gives.
#[cfg_attr(
    not(any(feature = "mkv", feature = "mp4")),
    expect(dead_code, reason = "only their descriptions are corrected")
)]
enum Mended<'a> {
    /// There is nothing to correct.
    Nothing,
    /// Nothing in it can be read or decoded.
    Useless,
    Repaired(Box<Repaired<'a>>),
}

#[cfg_attr(
    not(any(feature = "mkv", feature = "mp4")),
    expect(unused_variables, clippy::unnecessary_wraps, reason = "there is nothing to correct")
)]
fn with_mended_description<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Mended<'a>> {
    #[cfg(feature = "mp4")]
    if let mended @ (Mended::Useless | Mended::Repaired(_)) = with_mended_movie(data, options)? {
        return Ok(mended);
    }
    #[cfg(feature = "mkv")]
    if let mended @ (Mended::Useless | Mended::Repaired(_)) = with_mended_head(data, options)? {
        return Ok(mended);
    }
    Ok(Mended::Nothing)
}

/// Repairs an MP4 file whose movie box has fields that can be corrected.
#[cfg(feature = "mp4")]
fn with_mended_movie<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Mended<'a>> {
    use crate::containers::Mp4Demuxer;

    let cancel = options.control.flag();
    let Some(movie) = Mp4Demuxer::mend_movie(data, cancel) else {
        return Ok(Mended::Nothing);
    };
    let Ok(demuxer) = Mp4Demuxer::with_mended(data, &movie, options.limits, cancel) else {
        return Ok(Mended::Useless);
    };
    salvage_mended(Box::new(demuxer), data, options)
}

/// Repairs a Matroska file with fields in front of the first cluster that can be corrected.
#[cfg(feature = "mkv")]
fn with_mended_head<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Mended<'a>> {
    use crate::containers::MkvDemuxer;

    let cancel = options.control.flag();
    let Some(head) = MkvDemuxer::mend_head(data, cancel) else {
        return Ok(Mended::Nothing);
    };
    let Ok(demuxer) = MkvDemuxer::with_mended(data, &head, options.limits, cancel) else {
        return Ok(Mended::Useless);
    };
    salvage_mended(Box::new(demuxer), data, options)
}

/// Writes a new file from a demuxer that reads corrected copies of parts of `data`.
#[cfg(any(feature = "mkv", feature = "mp4"))]
fn salvage_mended<'a: 'b, 'b>(
    demuxer: rewrite::BoxedRewrite<'b>,
    data: &'a [u8],
    options: &RepairOptions,
) -> Result<Mended<'a>> {
    let options = options.for_part(REWRITE_SHARE);
    let method = Method::DescriptionMended;
    let result = salvage::salvage_flawed(demuxer, data, method, None, &options);
    options.control.check()?;
    let Ok(Some(result)) = result else {
        return Ok(Mended::Useless);
    };
    Ok(Mended::Repaired(Box::new(Repaired {
        output: result.output.with_input(data),
        method: result.method,
        ..result
    })))
}

/// Finds pictures that no index leads to.
#[cfg_attr(
    not(all(
        feature = "mp4",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    )),
    expect(clippy::unnecessary_wraps, reason = "there is nothing to search for")
)]
fn with_new_index<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    #[cfg(all(
        feature = "mp4",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    ))]
    #[cfg_attr(
        not(feature = "sound"),
        expect(unused_mut, unused_variables, reason = "no sound is searched for")
    )]
    let rebuilt = |mut demuxer: crate::containers::mp4::bare::BareDemuxer<'a>, is_rate_known: bool| {
        let options = options.for_part(SEARCH_SHARE);
        #[cfg(feature = "sound")]
        sound::add(data, &mut demuxer, is_rate_known, &options)?;
        salvage::salvage(Box::new(demuxer), data, Method::IndexRebuilt, None, &options)
    };
    #[cfg(all(feature = "mp4", any(feature = "h264", feature = "hevc")))]
    let of_units = || {
        let Some(found) = bare::open(data, &options.for_part(SEARCH_SHARE))? else {
            return Ok(None);
        };
        let result = rebuilt(found.demuxer, found.is_rate_known)?;
        Ok::<_, crate::error::Error>(result.map(|result| Repaired {
            has_guessed_settings: found.has_guessed_settings,
            ..result
        }))
    };
    // the search for other codecs takes long in large pictures and may find some by chance
    #[cfg(all(feature = "mp4", any(feature = "h264", feature = "hevc")))]
    let is_of_units = bare::is_stream(data, options)?;
    #[cfg(all(feature = "mp4", any(feature = "h264", feature = "hevc")))]
    if is_of_units && let Some(result) = of_units()? {
        return Ok(Some(result));
    }
    #[cfg(all(feature = "mp4", any(feature = "dnxhd", feature = "mjpeg", feature = "prores")))]
    if let Some((demuxer, is_rate_known)) = intra::open(data, options)?
        && let Some(result) = rebuilt(demuxer, is_rate_known)?
    {
        return Ok(Some(result));
    }
    #[cfg(all(feature = "mp4", feature = "h263"))]
    if let Some((demuxer, is_rate_known)) = start_codes::open(data, options)?
        && let Some(result) = rebuilt(demuxer, is_rate_known)?
    {
        return Ok(Some(result));
    }
    #[cfg(all(feature = "mp4", feature = "av1"))]
    if let Some((demuxer, is_rate_known)) = temporal_units::open(data, options)?
        && let Some(result) = rebuilt(demuxer, is_rate_known)?
    {
        return Ok(Some(result));
    }
    #[cfg(all(feature = "mp4", any(feature = "h264", feature = "hevc")))]
    if !is_of_units && let Some(result) = of_units()? {
        return Ok(Some(result));
    }
    let _ = (data, options);
    Ok(None)
}

/// Whether it looks like a piece of an MP4 file, as many other files hold photographs.
#[cfg(all(
    feature = "mp4",
    any(feature = "dnxhd", feature = "mjpeg", feature = "prores", feature = "h263")
))]
fn is_mp4(data: &[u8]) -> bool {
    const HEAD: usize = 4096;
    let head = data.get(..HEAD).unwrap_or(data);
    head.windows(4).any(|name| matches!(name, b"ftyp" | b"mdat"))
}
