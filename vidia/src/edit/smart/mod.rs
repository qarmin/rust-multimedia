//! Cutting at any picture: those from the wanted start to the next key picture are encoded again, as are those at the
//! end that need one behind it; the packets between them are copied. Both streams lie in one track, and the parameter sets
//! of the new one have numbers that the old one does not use.

mod matching;
mod patches;
mod writing;

use std::path::PathBuf;

use matching::Matching;
use patches::{Patch, Position};
use writing::Patcher;

use super::{
    PartSink, TrimOptions, Trimmed,
    pictures::Pictures,
    plan::{Copied, Plan},
    remux::look_of,
    survey::{Known, Survey},
};
use crate::{
    Threads, VideoReader,
    codecs::order::framing_of,
    containers::{
        convert::{Conversion, CopiedVideo, Shown},
        output::Room,
        rewrite::{self, BoxedRewrite, Part},
    },
    control::{Control, Stage, Unit},
    decoders::common::nal::Framing,
    encode::{EncoderConfig, Rate, frame_duration},
    error::{Error, Result},
    format::ContainerFormat,
    media::{Packet, Track, VideoCodec},
    transcode::{messages::Messages, ticks_of},
};

/// The way of a stretch of the video into the new file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Pictures shown at these times of the old file, by the stretches in which they follow each other.
    Encode(Vec<Vec<i64>>),
    /// So many packets.
    Copy(usize),
}

/// What happens to the main video.
#[derive(Debug, Clone, Default)]
struct Stretches {
    steps: Vec<Step>,
    copied: Vec<Copied>,
    /// Of every packet of the new file, in the order of decoding.
    shown: Vec<Shown>,
}

/// The pictures to encode and all that is needed to write the new file.
#[derive(Debug, Clone)]
pub(super) struct SmartCut {
    /// Into another container.
    conversion: Option<Conversion>,
    video: CopiedVideo,
    steps: Vec<Step>,
    track: Track,
    /// When pictures are shown that decoding can start with.
    entries: Vec<i64>,
    matching: Matching,
    /// Of the packets that are copied.
    framing: Framing,
    config: EncoderConfig,
    threads: Threads,
}

impl Stretches {
    fn new(pictures: &Pictures, parts: &[Part]) -> Self {
        let mut stretches = Self::default();
        for (index, part) in parts.iter().enumerate() {
            let ticks = |seconds: f64| ticks_of(pictures.base, seconds);
            let shown = ticks(part.old.start)..ticks(part.old.end);
            let earlier = ticks(part.old.start - part.start);
            let position = Position {
                is_first: stretches.steps.is_empty(),
                is_last: index + 1 == parts.len(),
            };
            if let Some(patch) = patches::patch(pictures, &shown, position) {
                stretches.add(pictures, patch, earlier);
            }
        }
        stretches
    }

    fn add(&mut self, pictures: &Pictures, patch: Patch, earlier: i64) {
        self.encode(patch.head, earlier);
        if !patch.copied.is_empty() {
            let is_kept = |packet: &usize| !patch.skipped.contains(packet);
            let packets = patch.copied.clone().filter(is_kept);
            let shown = packets.map(|packet| Shown {
                pts: pictures.shown_with(packet).0.map(|pts| pts.saturating_sub(earlier)),
                packed: None,
            });
            let before = self.shown.len();
            self.shown.extend(shown);
            self.copied.push(Copied {
                packets: patch.copied,
                skipped: patch.skipped,
                earlier,
                is_spliced: !self.steps.is_empty(),
            });
            self.steps.push(Step::Copy(self.shown.len() - before));
        }
        self.encode(patch.tail, earlier);
    }

    fn encode(&mut self, times: Vec<i64>, earlier: i64) {
        if times.is_empty() {
            return;
        }
        let shown = times.iter().map(|pts| Shown {
            pts: Some(pts.saturating_sub(earlier)),
            packed: None,
        });
        self.shown.extend(shown);
        // two key pictures of one encoder that follow each other have to differ, which only it can see to
        if let Some(Step::Encode(stretches)) = self.steps.last_mut() {
            stretches.push(times);
        } else {
            self.steps.push(Step::Encode(vec![times]));
        }
    }
}

/// The parts with every packet that can be copied, and how to encode the other pictures, `None` when there are none.
pub(super) fn cut(
    demuxer: &BoxedRewrite<'_>,
    data: &[u8],
    survey: &Survey,
    parts: &[std::ops::Range<f64>],
    options: &TrimOptions,
) -> Result<(Plan, Option<SmartCut>)> {
    let (known, pictures) = survey
        .main()
        .ok_or_else(|| Error::Unsupported("encoding at the cuts of a file without video".to_owned()))?;
    let mut plan = Plan::around_new_video(survey, pictures, parts)?;
    let stretches = Stretches::new(pictures, &plan.changes.parts);
    plan.copy_video(known, pictures, &stretches.copied);
    if !stretches.steps.iter().any(|step| matches!(step, Step::Encode(_))) {
        return Ok((plan, None));
    }
    let cut = SmartCut::new(demuxer, data, (known, pictures), stretches, survey, &plan, options)?;
    Ok((plan, Some(cut)))
}

impl SmartCut {
    fn new(
        demuxer: &BoxedRewrite<'_>,
        data: &[u8],
        (known, pictures): (&Known, &Pictures),
        stretches: Stretches,
        survey: &Survey,
        plan: &Plan,
        options: &TrimOptions,
    ) -> Result<Self> {
        let track = &known.track;
        let codec = track.video().map(|video| video.codec);
        let Some(codec @ (VideoCodec::H264 | VideoCodec::Hevc)) = codec else {
            let codec = codec.map_or_else(String::new, |codec| format!(", not {codec}"));
            return Err(Error::Unsupported(format!(
                "encoding at the cuts of anything but H.264 and HEVC{codec}"
            )));
        };
        let new_container = options.new_container(data);
        let container = new_container.or_else(|| ContainerFormat::detect(data));
        let Some(container @ (ContainerFormat::Mp4 | ContainerFormat::Matroska)) = container else {
            return Err(Error::Unsupported(
                "encoding at the cuts into anything but MP4 and Matroska".to_owned(),
            ));
        };
        if pictures.has_decoding_times || pictures.has_unknown_order || pictures.is_guessed() {
            return Err(Error::Unsupported(
                "encoding at the cuts of a video whose container does not tell when its pictures are shown".to_owned(),
            ));
        }
        let matching = Matching::new(codec, track, pictures)?;
        let conversion = new_container
            .map(|container| Conversion::new(demuxer, container, track, &survey.dropped, &options.subtitles))
            .transpose()?;
        let start = plan.changes.parts.first().map_or(0.0, |part| part.old.start);
        let look = look_of(data, track, start, options);
        options.control.check()?;
        if look.size != matching.size {
            return Err(Error::Unsupported(
                "encoding at the cuts of a video that changes its size".to_owned(),
            ));
        }
        let video = CopiedVideo::new(demuxer, track, container, look, ticks_of(track.time_base, start))?;
        let (width, height) = matching.size;
        let mut config = EncoderConfig::new(width, height, 1);
        if let Some(rate) = track.frame_rate().filter(|&rate| rate > 0.0) {
            config.frame_duration = frame_duration(rate);
        }
        if let Some(quality) = options.quality {
            config.rate = Rate::Quality(quality);
        }
        let framing = framing_of(codec, &video.description().config);
        let record = matching.record(&video.description().config, config)?;
        Ok(Self {
            conversion,
            video: video.with_settings(record).showing(stretches.shown),
            steps: stretches.steps,
            track: track.clone(),
            entries: pictures.entry_times(),
            matching,
            framing,
            config,
            threads: options.threads.clone(),
        })
    }

    pub(super) fn lost_tracks(&self) -> &[u32] {
        self.conversion.as_ref().map_or(&[], |conversion| &conversion.lost)
    }

    pub(super) fn encoded_pictures(&self) -> usize {
        let steps = self.steps.iter().map(|step| match step {
            Step::Encode(stretches) => stretches.iter().map(Vec::len).sum(),
            Step::Copy(_) => 0,
        });
        steps.sum()
    }

    /// Hands the new file over as one piece. `place` is where a second file may lie for what does not fit into memory.
    pub(super) fn write(
        &self,
        trimmed: &Trimmed<'_>,
        place: Option<PathBuf>,
        control: &Control,
        sink: &mut PartSink<'_>,
    ) -> Result<()> {
        const ENCODING_SHARE: f64 = 0.9;
        let plan = &trimmed.plan;
        let pictures = self.encoded_pictures() as u64;
        let encoding = control.stage(Stage::Encoding, Unit::Pictures, pictures, ENCODING_SHARE);
        let meter = control.stage(Stage::Reading, Unit::Bytes, plan.bytes, 1.0 - ENCODING_SHARE);
        let description = self.video.description();
        let empty = self
            .conversion
            .as_ref()
            .map(|conversion| conversion.empty_file(description, &plan.changes));
        let empty = empty.transpose()?.unwrap_or_default();
        let mut demuxer = rewrite::open(trimmed.data, trimmed.limits, control.flag())?;
        let writer = match &self.conversion {
            Some(conversion) => conversion.writer(&empty, &plan.changes, description, None)?,
            None => demuxer.writer_with(&plan.changes, description)?,
        };
        let mut reader = VideoReader::of_track(trimmed.data, self.track.id, trimmed.limits, control.flag())?;
        let helpers = self.threads.borrow_all();
        reader.set_threads(helpers.with_own());
        let tracks = demuxer.info().tracks.clone();
        let codec = self.matching.codec;
        let messages = Messages::open(trimmed.data, &self.track, codec, trimmed.limits, control.flag())?;
        let mut patcher = Patcher::new(self, writer, reader, messages, &encoding, tracks, Room::new(place));
        patcher.set_threads(helpers.with_own());
        let mut chooser = plan.chooser();
        let choose = &mut |packet: &Packet<'_>| {
            meter.add(packet.data.len() as u64);
            chooser.choose(packet)
        };
        demuxer.copy_into(
            &mut patcher,
            plan.changes.begin,
            choose,
            &|packet| packet,
            &mut |part| sink(part),
        )?;
        meter.check()?;
        sink(rewrite::Writer::finish(Box::new(patcher))?)
    }
}
