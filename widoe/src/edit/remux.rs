//! Cutting into a file of another container, where the packets are the same and everything around them is new, or into
//! one of the same container with another description of the video.

use std::{borrow::Cow, path::PathBuf, sync::Arc};

use super::{PartSink, TrimOptions, Trimmed, plan::Plan, survey::Survey};
use crate::{
    VideoReader,
    containers::{
        Output,
        convert::{Conversion, CopiedVideo, Copying, Look},
        output::{Room, Spill},
        rewrite::{self, BoxedRewrite, BoxedWriter, NewPacket, Writer},
    },
    control::{Control, Stage, Unit},
    error::{Error, Result},
    format::ContainerFormat,
    media::{Packet, PixelAspect, Track, VideoCodec},
    pictures::Crop,
    video_reader::display::numbers_packets,
};

/// The other container and how the tracks get into it.
#[derive(Debug, Clone)]
pub(super) struct Remux {
    /// `None` for a file of the same container, where only the video is described anew.
    conversion: Option<Conversion>,
    video: CopiedVideo,
}

/// The first picture knows its size and shape better than old containers do.
pub(super) fn look_of(data: &[u8], track: &Track, seconds: f64, options: &TrimOptions) -> Look {
    let known = track.video();
    let first = VideoReader::of_track(data, track.id, options.limits, options.control.flag()).and_then(|mut reader| {
        reader.seek(seconds)?;
        reader.next_frame()
    });
    match (first, known) {
        (Ok(Some((_, frame))), Some(video)) => Look {
            size: (frame.width, frame.height),
            aspect: video.pixel_aspect_of(&frame),
        },
        _ => Look {
            size: known.map_or((0, 0), |video| (video.width, video.height)),
            aspect: known
                .and_then(|video| video.pixel_aspect)
                .unwrap_or(PixelAspect::SQUARE),
        },
    }
}

impl Remux {
    pub(super) fn new(
        demuxer: &BoxedRewrite<'_>,
        data: &[u8],
        survey: &Survey,
        plan: &Plan,
        options: &TrimOptions,
    ) -> Result<Self> {
        let (known, pictures) = survey
            .main()
            .ok_or_else(|| Error::Unsupported("another container or a crop for a file without video".to_owned()))?;
        let track = &known.track;
        let new_container = options.new_container(data);
        let container = new_container.or_else(|| ContainerFormat::detect(data));
        let Some(container @ (ContainerFormat::Mp4 | ContainerFormat::Matroska)) = container else {
            return Err(Error::Unsupported(
                "cropping without encoding into anything but MP4 and Matroska".to_owned(),
            ));
        };
        let conversion = new_container
            .map(|container| Conversion::new(demuxer, container, track, &survey.dropped, &options.subtitles))
            .transpose()?;
        let codec = track.video().map(|video| video.codec);
        let may_reorder = matches!(codec, Some(VideoCodec::H264 | VideoCodec::Hevc)) && pictures.has_unknown_order;
        let has_one_time = ContainerFormat::detect(data).is_some_and(numbers_packets);
        if may_reorder && (has_one_time || pictures.is_guessed()) {
            return Err(Error::Unsupported(
                "pictures in an order that the file does not tell".to_owned(),
            ));
        }
        let start = plan.changes.parts.first().map_or(0.0, |part| part.old.start);
        let look = look_of(data, track, start, options);
        options.control.check()?;
        let ticks = (start / track.time_base.seconds(1)).round() as i64;
        let mut video = CopiedVideo::new(demuxer, track, container, look, ticks)?;
        if let Some(crop) = options.crop {
            video = video.cropped(crop)?;
        }
        Ok(Self {
            conversion,
            video: video.showing(plan.shown(track.id)),
        })
    }

    pub(super) fn lost_tracks(&self) -> &[u32] {
        self.conversion.as_ref().map_or(&[], |conversion| &conversion.lost)
    }

    pub(super) fn crop(&self) -> Option<Crop> {
        self.video.crop()
    }

    /// Hands the new file over as one piece. `place` is where a second file may lie for what does not fit into memory.
    pub(super) fn write(
        &self,
        trimmed: &Trimmed<'_>,
        place: Option<PathBuf>,
        control: &Control,
        sink: &mut PartSink<'_>,
    ) -> Result<()> {
        let plan = &trimmed.plan;
        let meter = control.stage(Stage::Reading, Unit::Bytes, plan.bytes, 1.0);
        let description = self.video.description();
        let empty = self
            .conversion
            .as_ref()
            .map(|conversion| conversion.empty_file(description, &plan.changes));
        let empty = empty.transpose()?.unwrap_or_default();
        let mut demuxer = rewrite::open(trimmed.data, trimmed.limits, control.flag())?;
        let mut writer: BoxedWriter<'_> = match &self.conversion {
            Some(conversion) => conversion.writer(&empty, &plan.changes, description, Some((&self.video, place)))?,
            None => Box::new(SameContainer {
                writer: demuxer.writer_with(&plan.changes, description)?,
                track: description.track,
                copying: self.video.copying(),
                room: Room::new(place),
            }),
        };
        let mut chooser = plan.chooser();
        let choose = &mut |packet: &Packet<'_>| {
            meter.add(packet.data.len() as u64);
            chooser.choose(packet)
        };
        demuxer.copy_into(
            &mut *writer,
            plan.changes.begin,
            choose,
            &|packet| packet,
            &mut |part| sink(part),
        )?;
        meter.check()?;
        sink(writer.finish()?)
    }
}

/// Changes the packets of the video on their way into a file of the same container.
struct SameContainer<'a> {
    writer: BoxedWriter<'a>,
    track: u32,
    copying: Copying,
    room: Room,
}

impl<'a> Writer<'a> for SameContainer<'a> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()> {
        if packet.track != self.track {
            return self.writer.add(packet);
        }
        for packet in self.copying.next(packet)? {
            let bytes = if matches!(packet.data, Cow::Owned(_)) {
                packet.data.len()
            } else {
                0
            };
            self.writer.add(packet)?;
            if let Some(spill) = self.room.hold(bytes)? {
                self.writer.spill(spill)?;
            }
        }
        Ok(())
    }

    fn finished_part(&mut self) -> Option<Output<'a>> {
        self.writer.finished_part()
    }

    fn spill(&mut self, spill: &Arc<Spill>) -> Result<()> {
        self.writer.spill(spill)
    }

    fn finish(self: Box<Self>) -> Result<Output<'a>> {
        self.writer.finish()
    }
}
