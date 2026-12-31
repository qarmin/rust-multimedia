//! Writing chosen packets of a file into a new one of the same container.

use std::{borrow::Cow, collections::BTreeMap, ops::Range};

#[cfg(feature = "asf")]
use super::asf::AsfDemuxer;
#[cfg(feature = "avi")]
use super::avi::AviDemuxer;
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1"
))]
use super::elementary::ElementaryDemuxer;
#[cfg(feature = "flv")]
use super::flv::FlvDemuxer;
#[cfg(feature = "ivf")]
use super::ivf::IvfDemuxer;
#[cfg(feature = "mkv")]
use super::mkv::MkvDemuxer;
#[cfg(feature = "mp4")]
use super::mp4::Mp4Demuxer;
#[cfg(any(feature = "mpegts", feature = "mpegps"))]
use super::mpeg::MpegDemuxer;
#[cfg(feature = "mxf")]
use super::mxf::MxfDemuxer;
#[cfg(feature = "av1")]
use super::obu::ObuDemuxer;
#[cfg(feature = "ogg")]
use super::ogg::OggDemuxer;
#[cfg(feature = "vc1")]
use super::rcv::RcvDemuxer;
use super::{Demuxer, output::Output};
use crate::{
    error::{Error, Result},
    format::ContainerFormat,
    limits::{Cancel, Limits},
    media::{ColorInfo, HdrInfo, Packet, PixelAspect, Scanning},
};

/// Data collected before it is handed over, for containers that are written from the front to the back.
#[cfg(any(feature = "mpegts", feature = "mpegps"))]
pub(super) const PART_BYTES: u64 = 4 << 20;

/// What becomes of a packet that stays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) key: bool,
    /// Taken from its times, in ticks of the track.
    pub(crate) earlier: i64,
    /// Time in the new file that it may not leave, for text that is shown when a part begins or ends.
    pub(crate) within: Option<(i64, i64)>,
    /// The packet before it in the new file is not the one that was before it in the old one.
    pub(crate) is_spliced: bool,
    /// Its likely time in the old file, for a packet at the start of a part that does not tell it.
    pub(crate) guessed: Option<i64>,
    /// Where it is likely over in the old file, for such a packet of sound.
    pub(crate) guessed_end: Option<i64>,
    /// Settings that the packets left out in front of it announced.
    pub(crate) config: Option<Vec<u8>>,
    /// The packet with such settings added, when they belong into it.
    pub(crate) data: Option<Vec<u8>>,
}

impl Kept {
    /// Nothing changes but the packets around it.
    #[cfg(feature = "repair")]
    pub(crate) fn unchanged(key: bool) -> Self {
        Self { key, ..Self::default() }
    }

    /// The same packet, so many ticks later in the new file.
    #[cfg(feature = "edit")]
    pub(crate) fn moved(self, later: i64) -> Self {
        let within = self.within;
        let end = |end: i64| {
            if end == i64::MAX {
                end
            } else {
                end.saturating_add(later)
            }
        };
        Self {
            earlier: self.earlier.saturating_sub(later),
            within: within.map(|(start, last)| (start.saturating_add(later), end(last))),
            ..self
        }
    }
}

pub(crate) enum Choice {
    Leave,
    Keep(Kept),
    /// Neither this packet nor any behind it is wanted.
    #[cfg(feature = "edit")]
    Stop,
}

/// Decides what happens to a packet.
pub(crate) type Choose<'c> = dyn FnMut(&Packet<'_>) -> Choice + 'c;

/// Takes the parts of the new file, which follow each other.
pub(crate) type Sink<'s, 'a> = dyn FnMut(Output<'a>) -> Result<()> + 's;

/// Part of the old time line that the new file shows, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Part {
    pub(crate) old: Range<f64>,
    /// Where it begins in the new file.
    pub(crate) start: f64,
}

/// What a new file does not take over from the old one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Changes {
    /// Empty when all times stay.
    pub(crate) parts: Vec<Part>,
    /// Numbers of the tracks that are left out.
    pub(crate) dropped: Vec<u32>,
    /// Where the packets are read from, the front of the file unless it is set.
    pub(crate) begin: Option<Begin>,
    /// Chapters of files that come behind this one, at their times in the new file and in rising order.
    #[cfg(feature = "convert")]
    pub(crate) chapters_behind: Vec<super::convert::Chapter>,
}

/// A place in the middle of a file, near a time of one of its tracks. Packets are counted from there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Begin {
    pub(crate) track: u32,
    pub(crate) pts: i64,
}

impl Changes {
    pub(crate) fn keeps(&self, track: u32) -> bool {
        !self.dropped.contains(&track)
    }

    /// Seconds that the new file takes, `None` when all times stay.
    pub(crate) fn duration(&self) -> Option<f64> {
        let last = self.parts.last()?;
        Some(last.start + last.old.end - last.old.start)
    }

    /// Where a stretch of the old file is in the new one: its first piece that is still there.
    pub(crate) fn place(&self, old: &Range<f64>) -> Option<Range<f64>> {
        if self.parts.is_empty() {
            return Some(old.clone());
        }
        let mut pieces = self.parts.iter().filter_map(|part| {
            let (start, end) = (old.start.max(part.old.start), old.end.min(part.old.end));
            (start < end).then_some(part.start + start - part.old.start..part.start + end - part.old.start)
        });
        let first = pieces.next()?;
        Some(first.start..pieces.next_back().map_or(first.end, |last| last.end))
    }
}

/// A track of the old file that comes encoded in another way.
#[derive(Debug, Clone)]
pub(crate) struct NewVideo {
    pub(crate) track: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixel_aspect: PixelAspect,
    /// `None` for a video that is copied and whose old container does not tell it.
    pub(crate) color: Option<ColorInfo>,
    pub(crate) hdr: HdrInfo,
    /// For the new container.
    pub(crate) scanning: Option<Scanning>,
    /// There are more or fewer pictures a second than before.
    pub(crate) has_new_rate: bool,
    /// Settings of the codec as Matroska keeps them.
    pub(crate) config: Vec<u8>,
    pub(crate) matroska_id: &'static str,
    /// The box that describes it in MP4; `None` when that cannot hold the codec.
    pub(crate) mp4_entry: Option<Vec<u8>>,
}

/// What only the container of a packet knows about it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Details {
    /// When it is over, in ticks of the track.
    pub(crate) end: Option<i64>,
    /// Whatever stands beside the data, for the writer of the same container.
    pub(crate) extras: Vec<u8>,
}

/// What a new file can do with the packets of a track.
#[cfg(feature = "edit")]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Abilities {
    /// Before this time, in ticks of the track, a packet has no place; the smallest number when the file can say that
    /// what comes before its beginning is not shown.
    pub(crate) first_time: i64,
    /// Samples can be taken off packets of sound at both ends.
    pub(crate) cuts_sound: bool,
    /// The last frame of a packet of sound may end in the next one.
    pub(crate) splits_frames: bool,
    /// Packets have no times of their own but where the old file told them, so that a part has to begin with such a one.
    pub(crate) needs_times: bool,
    /// A part may begin with a packet without a time, whose likely time is used then.
    pub(crate) takes_guesses: bool,
}

/// A piece of sound that cannot be divided.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Grain {
    pub(crate) ticks: i64,
    pub(crate) bytes: usize,
}

/// A packet for a new file, whose times count from the start of that file.
#[derive(Debug, Clone)]
pub(crate) struct NewPacket<'a> {
    pub(crate) track: u32,
    pub(crate) key: bool,
    pub(crate) pts: Option<i64>,
    pub(crate) dts: Option<i64>,
    /// Settings that change with this packet.
    pub(crate) config: Option<Vec<u8>>,
    pub(crate) data: Cow<'a, [u8]>,
    pub(crate) details: Details,
    /// Ticks at its start and at its end that are not wanted.
    pub(crate) unwanted: (i64, i64),
    /// See [`Kept::is_spliced`].
    pub(crate) is_spliced: bool,
}

impl<'a> NewPacket<'a> {
    pub(crate) fn new(packet: Packet<'a>, details: Details, kept: Kept) -> Self {
        let moved = |time: i64| time.saturating_sub(kept.earlier);
        let within = |time: i64| {
            let time = moved(time);
            kept.within.map_or(time, |(start, end)| time.max(start).min(end))
        };
        let end = details.end.or(kept.guessed_end);
        let distance = |time: Option<i64>| time.map_or(0, |time| moved(time).abs_diff(within(time)).cast_signed());
        Self {
            track: packet.track,
            key: kept.key,
            is_spliced: kept.is_spliced,
            unwanted: (distance(packet.pts.or(kept.guessed)), distance(end)),
            pts: packet.pts.or(kept.guessed).map(within),
            dts: packet.dts.or(kept.guessed).map(within),
            config: packet.new_config.or(kept.config),
            data: kept.data.map_or(packet.data, Cow::Owned),
            details: Details {
                end: end.map(within),
                ..details
            },
        }
    }

    /// The same packet for another track, whose ticks may have another length.
    #[cfg(feature = "edit")]
    pub(crate) fn in_track(self, track: u32, ticks: impl Fn(i64) -> i64) -> Self {
        Self {
            track,
            pts: self.pts.map(&ticks),
            dts: self.dts.map(&ticks),
            unwanted: (ticks(self.unwanted.0), ticks(self.unwanted.1)),
            details: Details {
                end: self.details.end.map(&ticks),
                ..self.details
            },
            ..self
        }
    }

    /// Takes whole grains off both ends as far as they are not wanted.
    pub(crate) fn trim(&mut self, grain: Grain) {
        let grains = |ticks: i64| usize::try_from(ticks / grain.ticks.max(1)).unwrap_or(0);
        let count = self.data.len() / grain.bytes.max(1);
        let first = grains(self.unwanted.0).min(count);
        let last = count.saturating_sub(grains(self.unwanted.1)).max(first);
        let kept = first * grain.bytes..last * grain.bytes;
        self.data = match std::mem::take(&mut self.data) {
            Cow::Borrowed(data) => Cow::Borrowed(data.get(kept).unwrap_or_default()),
            Cow::Owned(data) => Cow::Owned(data.get(kept).unwrap_or_default().to_vec()),
        };
        // what is left of the grain that the border lies in
        let early = self.unwanted.0 % grain.ticks.max(1);
        for time in [&mut self.pts, &mut self.dts].into_iter().flatten() {
            *time -= early;
        }
    }
}

/// Keeps the decoding times of every track rising where parts follow each other: a new part begins with a picture that
/// waits for others, which are not there any more.
#[derive(Debug, Default)]
pub(crate) struct RisingTimes {
    last: BTreeMap<u32, i64>,
}

impl RisingTimes {
    pub(crate) fn correct(&mut self, packet: &mut NewPacket<'_>) {
        let Some(dts) = &mut packet.dts else { return };
        if let Some(&last) = self.last.get(&packet.track)
            && *dts <= last
            && packet.pts.is_some_and(|pts| pts > last)
        {
            *dts = last + 1;
        }
        self.last.insert(packet.track, *dts);
    }
}

/// Puts a new file together from packets in the order they shall have in it, those of a track in the order of decoding.
pub(crate) trait Writer<'a> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()>;

    /// The beginning of the file as far as it is final, for long files whose data cannot be lent.
    fn finished_part(&mut self) -> Option<Output<'a>> {
        None
    }

    /// Takes finished data out of the memory.
    #[cfg(feature = "convert")]
    fn spill(&mut self, _spill: &std::sync::Arc<super::output::Spill>) -> Result<()> {
        Ok(())
    }

    /// The rest of the file.
    fn finish(self: Box<Self>) -> Result<Output<'a>>;
}

pub(crate) type BoxedWriter<'a> = Box<dyn Writer<'a> + 'a>;

/// An error when files like this one cannot be written.
#[cfg(any(feature = "edit", feature = "repair"))]
pub(crate) fn check_is_written(data: &[u8]) -> Result<()> {
    if ContainerFormat::detect(data) == Some(ContainerFormat::Mxf) {
        return Err(Error::Unsupported("writing into a file of this container".to_owned()));
    }
    Ok(())
}

pub(crate) trait Rewrite<'a>: Demuxer<'a> {
    /// Sets how many pictures there are in how many seconds, which only streams without times allow.
    #[cfg(feature = "edit")]
    fn set_frame_rate(&mut self, _rate: (u32, u32)) -> Result<()> {
        Err(Error::Unsupported(
            "another frame rate for a file that has times".to_owned(),
        ))
    }

    /// A new file with everything that the container knows about the tracks of this one.
    fn writer(&self, _changes: &Changes) -> Result<BoxedWriter<'a>> {
        Err(Error::Unsupported("new packets in a file of this container".to_owned()))
    }

    /// The same with a video that this file does not have.
    #[cfg(feature = "convert")]
    fn writer_with(&self, _changes: &Changes, _video: &NewVideo) -> Result<BoxedWriter<'a>> {
        Err(Error::Unsupported("a new video in a file of this container".to_owned()))
    }

    /// About the packet read last.
    fn last_details(&self) -> Details {
        Details::default()
    }

    /// Whether the container fills up the space behind the data of a packet with zeros.
    #[cfg(feature = "repair")]
    fn has_padding(&self) -> bool {
        false
    }

    #[cfg(feature = "edit")]
    fn abilities(&self, _track: u32) -> Abilities {
        Abilities::default()
    }

    /// Goes on with the packets of all tracks from a key packet of one of them shown at or before a time. Returns false
    /// when that would not be faster than reading everything in front of it.
    #[cfg(feature = "edit")]
    fn begin_at(&mut self, _begin: Begin) -> Result<bool> {
        Ok(false)
    }

    /// The time of a track from which on the file does not show it although there is more, in its ticks.
    #[cfg(feature = "edit")]
    fn shown_until(&self, _track: u32) -> Result<Option<i64>> {
        Ok(None)
    }

    /// Whether the file hides packets in the middle of a track. They have the time of the first one behind them.
    #[cfg(feature = "edit")]
    fn leaves_out(&self, _track: u32) -> bool {
        false
    }

    /// Copies the chosen packets with everything the container knows about their tracks; packets that cannot be read
    /// are left out.
    fn rewrite(&mut self, choose: &mut Choose<'_>, changes: &Changes, sink: &mut Sink<'_, 'a>) -> Result<()> {
        let mut writer = self.writer(changes)?;
        self.copy_into(&mut *writer, changes.begin, choose, &|packet| packet, sink)?;
        sink(writer.finish()?)
    }

    /// The same for a container in which whole files behind one another are one file. `used` are the numbers of the
    /// streams in front of this one, which get those of its own added.
    #[cfg(feature = "edit")]
    fn rewrite_behind(
        &mut self,
        _used: &mut std::collections::BTreeSet<u32>,
        _choose: &mut Choose<'_>,
        _changes: &Changes,
        _sink: &mut Sink<'_, 'a>,
    ) -> Result<()> {
        Err(Error::Unsupported("a chain of files of this container".to_owned()))
    }

    /// Adds the chosen packets to a new file, after a last change of each.
    fn copy_into(
        &mut self,
        writer: &mut (dyn Writer<'a> + '_),
        begin: Option<Begin>,
        choose: &mut Choose<'_>,
        change: &dyn Fn(NewPacket<'a>) -> NewPacket<'a>,
        sink: &mut Sink<'_, 'a>,
    ) -> Result<()> {
        match begin {
            #[cfg(feature = "edit")]
            Some(begin) => {
                self.begin_at(begin)?;
            }
            _ => self.rewind(),
        }
        loop {
            let packet = match self.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => continue,
            };
            let kept = match choose(&packet) {
                Choice::Leave => continue,
                Choice::Keep(kept) => kept,
                #[cfg(feature = "edit")]
                Choice::Stop => break,
            };
            writer.add(change(NewPacket::new(packet, self.last_details(), kept)))?;
            if let Some(part) = writer.finished_part() {
                sink(part)?;
            }
        }
        Ok(())
    }

    /// The `WAVEFORMATEX` or `BITMAPINFOHEADER` of a track.
    #[cfg(feature = "convert")]
    fn stream_format(&self, _track: u32) -> Option<Vec<u8>> {
        None
    }

    /// The name that MP4 has for the codec of a video.
    #[cfg(feature = "convert")]
    fn sample_name(&self, _track: u32) -> Option<[u8; 4]> {
        None
    }

    /// How the container describes a track of sound, when it has a way of its own for the codec.
    #[cfg(feature = "convert")]
    fn sound_settings(&self, _track: u32) -> Option<super::convert::SoundSettings> {
        None
    }

    /// `None` when the track is something else than plain text.
    #[cfg(feature = "convert")]
    fn text_format(&self, _track: u32) -> Option<super::convert::TextFormat> {
        None
    }

    #[cfg(feature = "convert")]
    fn label(&self, _track: u32) -> super::convert::Label {
        super::convert::Label::default()
    }

    #[cfg(feature = "convert")]
    fn story(&self) -> super::convert::Story {
        super::convert::Story::default()
    }

    /// Corrects an index that does not fit the data; returns whether it did.
    #[cfg(feature = "repair")]
    fn relink(&mut self) -> bool {
        false
    }

    /// Finds the pictures of samples whose sizes or places in the index are wrong; returns whether any was found.
    #[cfg(feature = "repair")]
    fn mend(&mut self, _find: &mut FindPictures<'_>) -> Result<bool> {
        Ok(false)
    }

    /// The description of the tracks ends too early, so that some may be missing.
    #[cfg(feature = "repair")]
    fn may_lack_tracks(&self) -> bool {
        false
    }

    /// Whether the container shows that the packet read last is not what was written, or that some are missing in
    /// front of it, whatever its decoder says.
    #[cfg(feature = "repair")]
    fn is_last_damaged(&self) -> bool {
        false
    }
}

pub(crate) type BoxedRewrite<'a> = Box<dyn Rewrite<'a> + Send + 'a>;

/// Where pictures of a track are looked for that its index does not lead to.
#[cfg(feature = "repair")]
pub(crate) struct Search<'s> {
    pub(crate) track: &'s crate::media::Track,
    pub(crate) range: Range<u64>,
    /// Where the index has samples, which may be wrong.
    pub(crate) likely: Vec<u64>,
}

/// Places of whole pictures in the file, in their order.
#[cfg(feature = "repair")]
pub(crate) type FindPictures<'f> = dyn FnMut(&Search<'_>) -> Result<Vec<Range<u64>>> + 'f;

/// Opens a file whose beginning is good enough to tell its format.
pub(crate) fn open<'a>(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<BoxedRewrite<'a>> {
    match ContainerFormat::detect(data).ok_or(Error::UnknownFormat)? {
        #[cfg(feature = "mp4")]
        ContainerFormat::Mp4 => Ok(Box::new(Mp4Demuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "avi")]
        ContainerFormat::Avi => Ok(Box::new(AviDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "mkv")]
        ContainerFormat::Matroska => Ok(Box::new(MkvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "flv")]
        ContainerFormat::Flv => Ok(Box::new(FlvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "mpegts")]
        ContainerFormat::MpegTs => Ok(Box::new(MpegDemuxer::transport_stream(data, limits, cancel)?)),
        #[cfg(feature = "mpegps")]
        ContainerFormat::MpegPs => Ok(Box::new(MpegDemuxer::program_stream(data, limits, cancel)?)),
        #[cfg(feature = "ogg")]
        ContainerFormat::Ogg => {
            let mut demuxer = OggDemuxer::new(data, limits, cancel)?;
            demuxer.verify_checksums(true);
            Ok(Box::new(demuxer))
        }
        #[cfg(feature = "ivf")]
        ContainerFormat::Ivf => Ok(Box::new(IvfDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "asf")]
        ContainerFormat::Asf => Ok(Box::new(AsfDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "mxf")]
        ContainerFormat::Mxf => Ok(Box::new(MxfDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "dv")]
        ContainerFormat::Dv => Ok(Box::new(super::DvDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "av1")]
        ContainerFormat::Obu => Ok(Box::new(ObuDemuxer::new(data, limits, cancel)?)),
        #[cfg(feature = "vc1")]
        ContainerFormat::Rcv => Ok(Box::new(RcvDemuxer::new(data, limits, cancel)?)),
        #[cfg(any(
            feature = "h264",
            feature = "hevc",
            feature = "mpeg2",
            feature = "mpeg4",
            feature = "vc1"
        ))]
        ContainerFormat::Elementary(codec) => Ok(Box::new(ElementaryDemuxer::new(data, codec, limits, cancel)?)),
        #[allow(
            clippy::allow_attributes,
            unreachable_patterns,
            reason = "unreachable once every container is enabled"
        )]
        format => Err(Error::Unsupported(format!("container {format}"))),
    }
}

/// The same at a rate that replaces the one a bare stream tells or lacks.
#[cfg(feature = "edit")]
pub(crate) fn open_at_rate<'a>(
    data: &'a [u8],
    limits: Limits,
    rate: Option<(u32, u32)>,
    cancel: &Cancel,
) -> Result<BoxedRewrite<'a>> {
    let mut demuxer = open(data, limits, cancel)?;
    if let Some(rate) = rate {
        demuxer.set_frame_rate(rate)?;
    }
    Ok(demuxer)
}

/// Searches the whole file for the structures that describe it, for files whose beginning is lost.
#[cfg(feature = "repair")]
pub(crate) fn recover<'a>(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<BoxedRewrite<'a>> {
    #[cfg(feature = "mp4")]
    if let Some(demuxer) = Mp4Demuxer::recover(data, limits, cancel) {
        return Some(Box::new(demuxer));
    }
    #[cfg(feature = "mkv")]
    if let Some(demuxer) = MkvDemuxer::recover(data, limits, cancel) {
        return Some(Box::new(demuxer));
    }
    #[cfg(feature = "avi")]
    if let Some(demuxer) = AviDemuxer::recover(data, limits, cancel) {
        return Some(Box::new(demuxer));
    }
    #[cfg(feature = "asf")]
    if let Some(demuxer) = AsfDemuxer::recover(data, limits, cancel) {
        return Some(Box::new(demuxer));
    }
    #[cfg(feature = "ogg")]
    if let Some(demuxer) = OggDemuxer::recover(data, limits, cancel) {
        return Some(Box::new(demuxer));
    }
    #[cfg(feature = "ivf")]
    if let Some(demuxer) = IvfDemuxer::recover(data, limits, cancel) {
        return Some(Box::new(demuxer));
    }
    #[cfg(feature = "flv")]
    if let Some(demuxer) = FlvDemuxer::recover(data, limits, cancel)
        && !demuxer.info().tracks.iter().any(FlvDemuxer::is_undescribed)
    {
        return Some(Box::new(demuxer));
    }
    None
}
