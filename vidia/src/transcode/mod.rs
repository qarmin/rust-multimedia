//! Encoding the video of a file again, for a smaller file, another codec, a smaller picture or an exact cut. Sound,
//! subtitles, chapters, attachments and tags are copied as they are, pictures keep their times, and the video keeps its
//! rotation and the shape of its pixels.
//!
//! ```no_run
//! # fn main() -> Result<(), vidia::Error> {
//! use vidia::{
//!     media::VideoCodec,
//!     transcode::{Outcome, TranscodeOptions, transcode},
//! };
//!
//! let file = vidia::MappedFile::open("holiday.mp4")?;
//! let mut options = TranscodeOptions::new(VideoCodec::Hevc);
//! options.only_smaller = true;
//! options.threads = vidia::Threads::of_computer();
//! let job = transcode(&file, &options)?;
//! match job.save("holiday.hevc.mp4", vidia::Existing::Keep, &options.control)? {
//!     Outcome::Written(summary) => println!("{} pictures", summary.pictures),
//!     Outcome::NotSmaller => println!("it is small enough already"),
//! }
//! # Ok(())
//! # }
//! ```

mod ahead;
pub(crate) mod encoder;
mod estimate;
mod fields;
mod interleaved;
pub(crate) mod messages;
mod shape;
mod source;
mod target;
mod verify;
mod video;
mod whole;

use std::{io::Write, ops::Range, path::PathBuf, time::Duration};

pub use estimate::Estimate;
pub use fields::Deinterlacing;
use interleaved::Interleaved;
use messages::Messages;
use shape::Shape;
use source::{Place, Source};
use target::Makeup;
pub use target::Target;
use verify::{Expected, verify};
use video::{Feed, Input, Thinning};
use whole::WholePictures;

use crate::{
    containers::{
        convert::{Conversion, hdr_of},
        output::Room,
        rewrite::{self, Writer},
    },
    control::{Control, Stage, Unit},
    edit::{PartSink, Parts, Subtitle, plan::Plan, subtitles::refuse_without_place, survey::Survey, write_part},
    encode::{DecoderBuffer, EncoderConfig, Rate, Speed},
    error::{Error, Result},
    format::ContainerFormat,
    limits::Limits,
    media::{Packet, TimeBase, VideoCodec},
    new_file::{Existing, NewFile},
    pictures::{Crop, PictureSize},
    probe::scanning_of_track,
    seconds::as_duration,
    threads::Threads,
    video_reader::VideoReader,
};

/// Pictures of a video that is so short that its bit rate may miss the target, and that is encoded twice in little time.
const SHORT_VIDEO: u64 = 500;

#[derive(Debug, Clone)]
pub struct TranscodeOptions {
    pub codec: VideoCodec,
    /// Of the new file, MP4 or Matroska. `None` keeps that of the old one, so AVI, FLV, WMV, MPEG-TS, MPEG-PS and all others
    /// are refused without a container here. With another one than before attachments are lost, tags but the title, and tracks that are neither sound nor the main video nor
    /// text, see [`Transcoding::lost_tracks`].
    pub container: Option<ContainerFormat>,
    /// How good or how large the new file shall be; a [`Quality`](crate::encode::Quality) or a [`Rate`] turn into it.
    pub target: Target,
    /// Makes the video coarser than `target` asks for wherever it would take more bits than the old one. A codec that
    /// does not follow a bit rate ([`EncoderInfo::obeys_bitrate`](crate::encode::EncoderInfo::obeys_bitrate)) ignores it.
    pub never_above_source: bool,
    /// For players that get the file at a steady pace, see [`EncoderConfig::decoder_buffer`]. Needs a target that limits the
    /// bits, and an encoder with [`EncoderInfo::limits_buffer`](crate::encode::EncoderInfo::limits_buffer).
    pub decoder_buffer: Option<DecoderBuffer>,
    pub speed: Speed,
    /// Encodes with the graphics card where that can do it, see [`encode::hardware::open`](crate::encode::hardware::open).
    #[cfg(feature = "encode-hardware")]
    pub hardware: Option<crate::codecs::hardware::Choice>,
    /// Pictures between two that can be decoded alone.
    pub keyframe_interval: u32,
    /// For the encoder and the decoder, which work side by side; one unless said otherwise. The same `Threads` can serve
    /// several files at once.
    pub threads: Threads,
    /// See [`EncoderConfig::for_old_players`]; samples get 8 bits, and high dynamic range becomes the usual one.
    pub for_old_players: bool,
    /// Keeps 4:2:2 and 4:4:4 where the encoder can ([`EncoderInfo::samplings`](crate::encode::EncoderInfo::samplings)) and
    /// `for_old_players` is off. Encoders without loss always do; everything else becomes 4:2:0.
    pub keeps_chroma: bool,
    /// Turns high dynamic range into the usual one, which every screen shows as it is meant. Happens all the same when 10
    /// bits have to become 8, and with VP8 and Motion JPEG, which cannot tell what their samples mean;
    /// [`Summary::lost_dynamic_range`] tells it.
    pub to_standard_range: bool,
    /// Taken out of every picture before anything else, see [`find_borders`](crate::pictures::find_borders).
    pub crop: Option<Crop>,
    pub size: PictureSize,
    pub deinterlacing: Deinterlacing,
    /// Makes a picture of every field instead of one for both, so that motion stays as smooth as it was, for twice as many
    /// pictures. Only counts for videos that `deinterlacing` changes and whose clock is finer than their pictures.
    pub picture_per_field: bool,
    /// Takes noise out of the pictures in their new size, which makes them far cheaper to encode: from
    /// [`NoiseFilter::LOWEST`](crate::encode::NoiseFilter::LOWEST) to
    /// [`NoiseFilter::HIGHEST`](crate::encode::NoiseFilter::HIGHEST), see [`NoiseFilter`](crate::encode::NoiseFilter).
    pub noise_reduction: Option<f32>,
    /// Pictures that come faster than that are left out; the others keep their times.
    pub max_frame_rate: Option<f64>,
    /// They begin and end with any picture.
    pub parts: Parts,
    /// Numbers of the tracks to leave out, see [`Track::id`](crate::media::Track::id).
    pub dropped_tracks: Vec<u32>,
    /// For a new track of text, with the times of the old file. Only together with another container than before.
    pub subtitles: Vec<Subtitle>,
    /// Gives up as soon as the new video takes as many bytes as the old one.
    pub only_smaller: bool,
    /// Decodes the new file before it gets its name, and compares the number, the times and the size of its pictures with
    /// what went into it. An old file under that name stays when something is wrong ([`Error::WrongResult`]). Only for
    /// [`Transcoding::save`].
    pub verify: bool,
    pub limits: Limits,
    /// Of reading the file; writing gets its own.
    pub control: Control,
}

impl TranscodeOptions {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            container: None,
            target: Target::default(),
            never_above_source: false,
            decoder_buffer: None,
            speed: Speed::default(),
            #[cfg(feature = "encode-hardware")]
            hardware: None,
            keyframe_interval: EncoderConfig::DEFAULT_KEYFRAME_INTERVAL,
            threads: Threads::default(),
            for_old_players: false,
            keeps_chroma: false,
            to_standard_range: false,
            crop: None,
            size: PictureSize::Same,
            deinterlacing: Deinterlacing::Never,
            picture_per_field: false,
            noise_reduction: None,
            max_frame_rate: None,
            parts: Parts::default(),
            dropped_tracks: Vec::new(),
            subtitles: Vec::new(),
            only_smaller: false,
            verify: false,
            limits: Limits::default(),
            control: Control::default(),
        }
    }
}

/// A file that is read and planned, but not encoded yet.
#[derive(Debug, Clone)]
pub struct Transcoding<'a> {
    data: &'a [u8],
    options: TranscodeOptions,
    plan: Plan,
    source: Source,
    /// Into another container.
    conversion: Option<Conversion>,
    makeup: Makeup,
    rate: Rate,
    /// The encoder gets that share of the bits that `rate` allows.
    correction: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub pictures: u64,
    /// Packets of the old video that could not be read or decoded.
    pub skipped_packets: u64,
    pub old_video_bytes: u64,
    pub new_video_bytes: u64,
    /// What the video was allowed to take when the target was a size or a bit rate.
    pub max_video_bytes: Option<u64>,
    pub width: u32,
    pub height: u32,
    /// Bits of a sample of the old video.
    pub old_bit_depth: u8,
    /// The same of the new one, which has fewer when its encoder does not take as many
    /// ([`EncoderInfo::bit_depths`](crate::encode::EncoderInfo::bit_depths)) or old players have to show it. Smooth areas
    /// may show steps then.
    pub bit_depth: u8,
    /// The old video has high dynamic range and the new one the usual, see [`TranscodeOptions::to_standard_range`].
    pub lost_dynamic_range: bool,
    /// Why this library encoded although the graphics card was asked for, always `None` without the feature
    /// `encode-hardware`.
    pub hardware_refusal: Option<String>,
}

impl Summary {
    /// The encoder could not make the video as small as the target asks for, not even nearly. The file is complete all
    /// the same.
    pub fn misses_target(&self) -> bool {
        const TOLERANCE: f64 = 1.15;
        let max = self.max_video_bytes.map(|max| max as f64 * TOLERANCE);
        max.is_some_and(|max| self.new_video_bytes as f64 > max)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum Outcome {
    Written(Summary),
    /// The new video would be no smaller than the old one, see [`TranscodeOptions::only_smaller`]. No file is left.
    NotSmaller,
}

/// A new file that is complete.
struct Written {
    summary: Summary,
    /// When its pictures are shown, in seconds.
    times: Vec<f64>,
}

impl Written {
    fn expected(&self) -> Expected {
        let start = self.times.first().copied().unwrap_or(0.0);
        Expected {
            times: self.times.iter().map(|time| time - start).collect(),
            size: (self.summary.width, self.summary.height),
        }
    }
}

/// Reads all packets of the file and decides what the new one has in it.
pub fn transcode<'a>(data: &'a [u8], options: &TranscodeOptions) -> Result<Transcoding<'a>> {
    let control = &options.control;
    let mut demuxer = rewrite::open(data, options.limits, control.flag())?;
    let old_container = ContainerFormat::detect(data);
    let new_container = options.container.filter(|&container| old_container != Some(container));
    if !matches!(
        new_container.or(old_container),
        Some(ContainerFormat::Mp4 | ContainerFormat::Matroska)
    ) {
        return Err(Error::Unsupported("a new video in a file of this container".to_owned()));
    }
    let parts = options.parts.kept();
    let mut survey = Survey::of_parts(&mut demuxer, data.len(), &parts, &options.dropped_tracks, control)?;
    refuse_without_place(&options.subtitles, new_container)?;
    if let Some(container) = new_container {
        survey.fit_into(container);
    }
    let (known, pictures) = survey
        .main()
        .ok_or_else(|| Error::Unsupported("encoding a file without video".to_owned()))?;
    survey.refuse_cuts(Some(known.track.id))?;
    let conversion = new_container
        .map(|container| {
            Conversion::new(
                &demuxer,
                container,
                &known.track,
                &options.dropped_tracks,
                &options.subtitles,
            )
        })
        .transpose()?;
    let parts = survey.visible(parts);
    let plan = Plan::around_new_video(&survey, pictures, &parts)?;
    let mut times = pictures.times();
    if known.leaves_out {
        if pictures.has_decoding_times {
            return Err(Error::Unsupported(
                "a video without a part in its middle whose times are those of decoding".to_owned(),
            ));
        }
        times.dedup();
    }
    let scanning = scanning_of_track(data, Some(known.track.id), options.limits, control.flag())?;
    let source = Source {
        top_first: options.deinterlacing.top_first(scanning),
        shows_both_fields: options.picture_per_field,
        scanning,
        hdr: hdr_of(&demuxer, &known.track, times.first().copied().unwrap_or(0))?,
        track: known.track.clone(),
        has_decoding_times: pictures.has_decoding_times,
        leaves_out: known.leaves_out,
        step: pictures.step,
        entries: pictures.entry_times(),
        sizes: pictures.sizes_by_time(&known.sizes),
        bytes: 0,
        times,
    };
    let source = Source {
        bytes: source
            .places(&plan)
            .iter()
            .map(|place| source.bytes_in(&place.old))
            .sum(),
        ..source
    };
    let pictures = source.thinned(&plan, options.max_frame_rate);
    let makeup = Makeup {
        seconds: source.seconds(&plan),
        pictures,
        old_video_bytes: source.bytes,
        copied_bytes: plan.bytes,
        copied_packets: plan.packets,
    };
    let rate = makeup.rate(options.target, options.codec, options.never_above_source)?;
    control.finish();
    Ok(Transcoding {
        data,
        options: options.clone(),
        plan,
        source,
        conversion,
        makeup,
        rate,
        correction: 1.0,
    })
}

fn no_picture() -> Error {
    Error::Unsupported("encoding a video without a picture".to_owned())
}

/// Seconds to seek to for a picture shown at this time.
pub(crate) fn start_for(time: i64, entries: &[i64], base: TimeBase) -> f64 {
    const HALF: f64 = 0.5;
    let before = entries.partition_point(|&entry| entry <= time);
    let start = before.checked_sub(1).and_then(|last| entries.get(last));
    // rounding must not turn it into the picture before
    (start.copied().unwrap_or(time) as f64 + HALF) * base.seconds(1)
}

pub(crate) fn ticks_of(base: TimeBase, seconds: f64) -> i64 {
    (seconds / base.seconds(1)).round() as i64
}

impl Transcoding<'_> {
    /// The parts of the old file that the new one shows.
    pub fn parts(&self) -> Vec<Range<Duration>> {
        let parts = self.plan.changes.parts.iter();
        parts
            .map(|part| as_duration(part.old.start)..as_duration(part.old.end))
            .collect()
    }

    /// Whether the pictures lose their fields, see [`Deinterlacing`].
    pub const fn is_deinterlaced(&self) -> bool {
        self.source.top_first.is_some()
    }

    /// Numbers of the tracks that the container of the new file has no place for.
    pub fn lost_tracks(&self) -> &[u32] {
        self.conversion.as_ref().map_or(&[], |conversion| &conversion.lost)
    }

    /// What the encoder will be asked for: the target in bits a second of the video, with the cap by the old one.
    pub const fn rate(&self) -> Rate {
        self.rate
    }

    /// Bytes the new file will have, before anything is encoded: about as many for a bit rate or a size, at most about
    /// as many for a capped quality, and `None` when the quality alone decides, see [`estimate`](Self::estimate).
    pub fn expected_bytes(&self) -> Option<u64> {
        let video = self.makeup.bytes(self.rate.bits_per_second()?);
        Some(video + self.makeup.beside_video())
    }

    /// Encodes and writes the file under this name. When it fails or is stopped, nothing is left of it. A long video waits
    /// in a second file beside it for the index in front of it, so there has to be room for it twice. A short video that
    /// takes more bytes than its target allows is encoded once more.
    pub fn save(&self, target: impl Into<PathBuf>, existing: Existing, control: &Control) -> Result<Outcome> {
        let target = target.into();
        let may_repeat = self.rate.bits_per_second().is_some() && self.makeup.pictures <= SHORT_VIDEO;
        let share = if may_repeat { 0.5 } else { 1.0 };
        let mut file = NewFile::create(target.clone(), existing)?;
        let mut written = self.write_file(&mut file, &control.part(share))?;
        if may_repeat && let Some(tighter) = written.as_ref().and_then(|written| self.tighter(&written.summary)) {
            drop(file);
            file = NewFile::create(target, existing)?;
            written = tighter.write_file(&mut file, &control.part(share))?;
        }
        if written.is_some() {
            file.commit()?;
        }
        control.finish();
        Ok(written.map_or(Outcome::NotSmaller, |written| Outcome::Written(written.summary)))
    }

    /// The same with fewer bits for the encoder, by as much as the video came out above its target.
    fn tighter(&self, summary: &Summary) -> Option<Self> {
        /// Nearer to the target than that is near enough.
        const TOLERANCE: f64 = 1.03;
        let excess = summary.new_video_bytes as f64 / summary.max_video_bytes? as f64;
        (excess > TOLERANCE).then(|| Self {
            correction: self.correction / excess,
            ..self.clone()
        })
    }

    /// `None` when the new video is too large.
    fn write_file(&self, file: &mut NewFile, control: &Control) -> Result<Option<Written>> {
        /// Encoding takes nearly all of the time.
        const ENCODING_SHARE: f64 = 0.98;
        /// Of the rest of the time when the new file is decoded as well.
        const VERIFYING_SHARE: f64 = 0.1;
        let bytes = self.plan.bytes + self.source.bytes;
        let verifying_share = if self.options.verify { VERIFYING_SHARE } else { 0.0 };
        let encoding = control.part(ENCODING_SHARE - verifying_share);
        let written = {
            let meter = control.stage(Stage::Writing, Unit::Bytes, bytes, 1.0 - ENCODING_SHARE);
            let place = file.place_beside();
            self.write_parts(&encoding, place, &mut |part| part.write_into(file, &meter))?
        };
        if let Some(written) = written.as_ref().filter(|_| self.options.verify) {
            let new = file.read_back()?;
            let new = new.ok_or_else(|| Error::Unsupported("verifying a file that cannot be read back".to_owned()))?;
            let helpers = self.options.threads.borrow_all();
            verify(
                &new,
                &written.expected(),
                self.options.limits,
                helpers.with_own(),
                &control.part(verifying_share),
            )?;
        }
        Ok(written)
    }

    /// The same into anything that can be written to, with the new video in memory until it is complete and never
    /// encoded twice. What was written before [`Outcome::NotSmaller`] is of no use.
    pub fn write_to(&self, writer: &mut impl Write, control: &Control) -> Result<Outcome> {
        let written = self.write_parts(control, None, &mut |part| write_part(&part, writer))?;
        Ok(written.map_or(Outcome::NotSmaller, |written| Outcome::Written(written.summary)))
    }

    /// `None` when the new video is too large.
    fn write_parts(
        &self,
        control: &Control,
        place: Option<PathBuf>,
        sink: &mut PartSink<'_>,
    ) -> Result<Option<Written>> {
        let meter = control.stage(Stage::Encoding, Unit::Pictures, self.makeup.pictures, 1.0);
        let places = self.source.places(&self.plan);
        let helpers = self.options.threads.borrow_all();
        let threads = helpers.with_own();
        let shape = Shape::of(&self.options, &self.source);
        std::thread::scope(|scope| {
            let mut reader =
                VideoReader::of_track(self.data, self.source.track.id, self.options.limits, control.flag())?;
            reader.set_threads(threads);
            let messages = if ahead::knows_pictures(self.data, &self.source) {
                let (track, options) = (&self.source.track, &self.options);
                Messages::open(self.data, track, options.codec, options.limits, control.flag())?
            } else {
                None
            };
            let whole_pictures = WholePictures::open(
                self.data,
                &self.source,
                self.options.deinterlacing,
                self.options.limits,
                control.flag(),
            )?;
            let input = Input {
                reader,
                messages,
                whole_pictures,
            };
            let decoded = video::decode(scope, input, &self.options, &self.source, &places, shape);
            let mut feed = Feed::start(decoded, self, threads, &meter)?.ok_or_else(no_picture)?;
            let video = feed.description().clone();
            let empty = self
                .conversion
                .as_ref()
                .map(|conversion| conversion.empty_file(&video, &self.plan.changes));
            let empty = empty.transpose()?.unwrap_or_default();
            let mut demuxer = rewrite::open(self.data, self.options.limits, control.flag())?;
            let mut chooser = self.plan.chooser();
            let choose = &mut |packet: &Packet<'_>| chooser.choose(packet);
            let mut interleaved = Interleaved {
                writer: match &self.conversion {
                    Some(conversion) => conversion.writer(&empty, &self.plan.changes, &video, None)?,
                    None => demuxer.writer_with(&self.plan.changes, &video)?,
                },
                feed: &mut feed,
                tracks: demuxer.info().tracks.clone(),
                room: Room::new(place),
            };
            let begin = self.plan.changes.begin;
            let copied = demuxer.copy_into(&mut interleaved, begin, choose, &|packet| packet, &mut |part| {
                sink(part)
            });
            let result = copied.and_then(|()| Box::new(interleaved).finish());
            if feed.is_too_large() {
                return Ok(None);
            }
            sink(result?)?;
            Ok(Some(feed.written()))
        })
    }
}
