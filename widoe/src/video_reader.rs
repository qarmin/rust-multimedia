//! Frames of the first video track by time, for thumbnails, previews and signatures.

pub(crate) mod display;
pub(crate) mod entry;
mod extent;
mod packets;
mod shortcut;
mod window;

use std::collections::VecDeque;

use display::DisplayTimes;
pub(crate) use extent::USUAL_DELAY;
use imagia::Image;
pub use packets::VideoPackets;
use shortcut::{Advice, Goal, Shortcut};

use crate::{
    codecs::{self, VideoDecoder},
    containers::{self, Demuxer},
    error::{Error, Result},
    format::ContainerFormat,
    limits::{Cancel, Limits},
    media::{Frame, Orientation, Packet, PixelAspect, Track},
};

/// Rate assumed for streams that tell neither times nor a rate.
const DEFAULT_FRAME_RATE: f64 = 25.0;

/// Reads the first video track of a file as frames in display order. Damaged packets are skipped, so that damaged
/// files can be shown too; use [`check`](crate::check) for a verdict.
pub struct VideoReader<'a> {
    demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
    decoder: Box<dyn VideoDecoder + Send>,
    track: Track,
    limits: Limits,
    cancel: Cancel,
    threads: usize,
    at_end: bool,
    /// Where the last seek went, until a frame comes.
    sought: Option<f64>,
    /// Time of the next frame in seconds if it does not tell its own.
    clock: f64,
    skipped_packets: u64,
    /// Taken from the decoder, comes next.
    kept: Option<Frame>,
    shortcut: Option<Shortcut>,
    format: ContainerFormat,
    /// Read ahead, comes next.
    ahead: VecDeque<Packet<'a>>,
    /// For containers that do not tell when pictures are shown.
    display: Option<DisplayTimes<'a>>,
    #[cfg(feature = "hardware")]
    hardware: Option<codecs::hardware::Choice>,
}

impl<'a> VideoReader<'a> {
    pub fn open(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let format = ContainerFormat::detect(data).ok_or(Error::UnknownFormat)?;
        Self::with_demuxer(containers::open(data, limits, cancel)?, format, limits, cancel)
    }

    /// Goes on where the demuxer is.
    pub(crate) fn with_demuxer(
        demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
        format: ContainerFormat,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        let track = demuxer.info().tracks.iter().find(|track| track.video().is_some());
        let track = track
            .cloned()
            .ok_or_else(|| Error::Unsupported("file without video".to_owned()))?;
        Self::with_track(demuxer, track, format, limits, cancel)
    }

    /// Reads another track than the first one.
    #[cfg(feature = "convert")]
    pub(crate) fn of_track(data: &'a [u8], id: u32, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let format = ContainerFormat::detect(data).ok_or(Error::UnknownFormat)?;
        let demuxer = containers::open(data, limits, cancel)?;
        let track = demuxer.info().tracks.iter().find(|track| track.id == id).cloned();
        let track = track.ok_or_else(|| Error::Unsupported("reading a track that is not there".to_owned()))?;
        Self::with_track(demuxer, track, format, limits, cancel)
    }

    fn with_track(
        demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
        track: Track,
        format: ContainerFormat,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        let decoder = codecs::open(&track, limits, cancel)?;
        let display = DisplayTimes::new(&track, format);
        Ok(Self {
            demuxer,
            decoder,
            track,
            limits,
            cancel: cancel.clone(),
            threads: 1,
            at_end: false,
            sought: None,
            clock: 0.0,
            skipped_packets: 0,
            kept: None,
            shortcut: None,
            format,
            ahead: VecDeque::new(),
            display,
            #[cfg(feature = "hardware")]
            hardware: None,
        })
    }

    /// How many threads may be used, one unless this is called. Not every decoder has work for them; the frames are the
    /// same for any number.
    pub fn set_threads(&mut self, count: usize) {
        self.threads = count;
        self.decoder.set_threads(count);
    }

    /// From now on the graphics card decodes where it can, with software in its place where it cannot. It takes some
    /// milliseconds to begin after every seek, so this only pays for reading long parts of large videos.
    #[cfg(feature = "hardware")]
    pub fn use_hardware(&mut self, choice: codecs::hardware::Choice) -> Result<()> {
        self.hardware = Some(choice);
        self.open_decoder()
    }

    fn open_decoder(&mut self) -> Result<()> {
        #[cfg(feature = "hardware")]
        if let Some(choice) = &self.hardware {
            let decoder = codecs::hardware::open(&self.track, self.limits, &self.cancel, choice)?;
            self.decoder = Box::new(decoder);
            self.decoder.set_threads(self.threads);
            return Ok(());
        }
        self.decoder = codecs::open(&self.track, self.limits, &self.cancel)?;
        self.decoder.set_threads(self.threads);
        Ok(())
    }

    pub const fn track(&self) -> &Track {
        &self.track
    }

    /// Packets left out so far because they could not be read or decoded.
    pub const fn skipped_packets(&self) -> u64 {
        self.skipped_packets
    }

    fn frame_rate(&self) -> f64 {
        let known = self.track.frame_rate();
        known.filter(|&rate| rate > 0.0).unwrap_or(DEFAULT_FRAME_RATE)
    }

    /// Length in seconds as the container states it, or else measured by reading all packets, after which reading
    /// starts from the beginning.
    pub fn duration(&mut self) -> Result<f64> {
        // a container may hide the end of its tracks
        let shown = self.demuxer.info().duration;
        let known = [self.track.duration, shown].into_iter().flatten().min();
        if let Some(duration) = known.filter(|known| !known.is_zero()) {
            return Ok(duration.as_secs_f64());
        }
        self.restart()?;
        let mut packets = 0_u64;
        let mut last = 0.0_f64;
        while let Some(packet) = self.next_packet()? {
            packets += 1;
            last = packet
                .pts
                .map_or(last, |pts| last.max(self.track.time_base.seconds(pts)));
        }
        self.restart()?;
        let frame_seconds = self.frame_rate().recip();
        Ok(if last > 0.0 {
            last + frame_seconds
        } else {
            packets as f64 * frame_seconds
        })
    }

    /// From now on only the frames shown at these times in rising order are sure to come, and those after them unless
    /// reading ends there.
    pub(crate) fn want_shown(&mut self, times: Vec<f64>, ends: bool) {
        self.shortcut = Shortcut::new(Goal { times, ends }, &self.track, self.format, self.limits);
    }

    fn restart(&mut self) -> Result<()> {
        self.demuxer.rewind();
        self.forget_read();
        self.reset()?;
        self.clock = 0.0;
        Ok(())
    }

    /// Before the demuxer goes elsewhere.
    fn forget_read(&mut self) {
        self.ahead.clear();
        if let Some(display) = &mut self.display {
            display.clear();
        }
    }

    fn reset(&mut self) -> Result<()> {
        self.open_decoder()?;
        self.at_end = false;
        self.kept = None;
        if let Some(shortcut) = &mut self.shortcut {
            shortcut.reset(&self.track, self.limits);
        }
        Ok(())
    }

    /// Goes to the last key frame shown at or before this time in seconds. Streams without times start from the beginning.
    /// Where pictures only become complete some time after it (periodic intra refresh), it is one from which the picture
    /// shown at this time is complete. Where nothing can be decoded from there to the end, as in a cut file, reading goes on from an earlier key frame.
    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        self.restart()?;
        self.sought = Some(seconds);
        self.go_to_key(seconds)
    }

    /// Like [`seek`](Self::seek), but frames before the one shown at this time may be missing, which makes the way to it
    /// shorter.
    pub fn seek_to_shown(&mut self, seconds: f64) -> Result<()> {
        self.want_shown(vec![seconds], false);
        self.seek(seconds)
    }

    /// A demuxer that stands in front of the key frame which the one shown at this time is decoded from, and the place of
    /// that in the file. The reader itself has to seek afterwards.
    pub(crate) fn fork_at(&mut self, seconds: f64) -> Result<(u64, Box<dyn Demuxer<'a> + Send + 'a>)> {
        self.forget_read();
        self.go_to_key(seconds)?;
        let fork = self.demuxer.boxed_clone();
        let offset = self.read_packet()?.map_or(u64::MAX, |packet| packet.offset);
        Ok((offset, fork))
    }

    /// For a demuxer that stands in front of the right key frame: only what is shown at these times in rising order has
    /// to come.
    pub(crate) fn go_on_from_key(&mut self, times: Vec<f64>) {
        self.sought = times.first().copied();
        self.want_shown(times, true);
    }

    fn ticks(&self, seconds: f64) -> i64 {
        let base = self.track.time_base;
        (seconds * f64::from(base.denominator) / f64::from(base.numerator.max(1))).floor() as i64
    }

    /// Times of the key frames that are really in the file, up to this one.
    fn key_times(&mut self, last: f64) -> Result<Vec<f64>> {
        self.demuxer.rewind();
        self.forget_read();
        let base = self.track.time_base;
        let mut times = Vec::new();
        while let Some(packet) = self.next_packet()? {
            let time = packet.pts.filter(|_| packet.key).map(|pts| base.seconds(pts));
            times.extend(time.filter(|&time| time <= last));
        }
        times.sort_by(f64::total_cmp);
        Ok(times)
    }

    /// Next packet of the track.
    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        if let Some(packet) = self.ahead.pop_front() {
            return Ok(Some(packet));
        }
        self.read_packet()
    }

    fn read_packet(&mut self) -> Result<Option<Packet<'a>>> {
        loop {
            self.cancel.check()?;
            if let Some(packet) = self.display.as_mut().and_then(|display| display.pop(false)) {
                return Ok(Some(packet));
            }
            match (self.demuxer.next_packet(), &mut self.display) {
                (Ok(Some(packet)), _) if packet.track != self.track.id => {}
                (Ok(Some(packet)), Some(display)) => display.push(packet),
                (Ok(None), Some(display)) => return Ok(display.pop(true)),
                (Ok(packet), None) => return Ok(packet),
                (Err(error), _) => self.skip(error)?,
            }
        }
    }

    fn skip(&mut self, error: Error) -> Result<()> {
        match error {
            Error::Unsupported(_) | Error::Cancelled | Error::LimitExceeded { .. } => Err(error),
            _ => {
                self.skipped_packets += 1;
                Ok(())
            }
        }
    }

    /// The next frame and its time in seconds, `None` at the end.
    pub fn next_frame(&mut self) -> Result<Option<(f64, Frame)>> {
        // steps back that double, so that a long part without a readable frame does not take forever
        let (mut earlier, mut step) = (None, 1);
        loop {
            if let Some(frame) = self.kept.take().or_else(|| self.decoder.receive()) {
                let time = frame.pts.map(|pts| self.track.time_base.seconds(pts));
                let time = time.unwrap_or(self.clock);
                self.clock = time + self.frame_rate().recip();
                self.sought = None;
                return Ok(Some((time, frame)));
            }
            if self.at_end {
                let Some(empty) = self.sought.take() else {
                    return Ok(None);
                };
                let keys = match &mut earlier {
                    Some(keys) => keys,
                    None => earlier.insert(self.key_times(empty)?),
                };
                let left = keys.len().saturating_sub(step);
                step *= 2;
                let Some(&time) = keys.get(left) else {
                    return Ok(None);
                };
                keys.truncate(left);
                self.seek(time)?;
            }
            let packet = self.next_packet()?;
            self.at_end = packet.is_none();
            let mut needs = Vec::new();
            if let Some(packet) = &packet {
                match self.advice(packet)? {
                    Advice::Decode => {}
                    Advice::DecodePartly(partly) => needs = partly,
                    Advice::LeaveOut => continue,
                    Advice::NoShortcut => self.shortcut = None,
                }
            }
            let result = match packet {
                Some(packet) => self.decoder.send_needed(&packet, &needs),
                None => self.decoder.flush(),
            };
            if let Err(error) = result {
                self.skip(error)?;
            }
            if !self.at_end && self.shortcut.as_ref().is_some_and(Shortcut::is_done) {
                self.finish_shortcut()?;
            }
        }
    }

    fn advice(&mut self, packet: &Packet<'_>) -> Result<Advice> {
        let looks_further = |reader: &Self| {
            let shortcut = reader.shortcut.as_ref();
            shortcut.is_some_and(|shortcut| shortcut.looks_further(&reader.ahead, &reader.track))
        };
        while looks_further(self)
            && let Some(next) = self.read_packet()?
        {
            self.ahead.push_back(next);
        }
        let shortcut = self.shortcut.as_mut();
        Ok(shortcut.map_or(Advice::Decode, |shortcut| {
            shortcut.advise(packet, &self.ahead, &self.track)
        }))
    }

    /// Everything that is wanted went to the decoder. When nothing comes out of it, the next frame that does has to do,
    /// for which all are decoded from the key frame on.
    fn finish_shortcut(&mut self) -> Result<()> {
        if !self.shortcut.take().is_some_and(|shortcut| shortcut.ends()) {
            return Ok(());
        }
        if let Err(error) = self.decoder.flush() {
            self.skip(error)?;
        }
        let first = self.decoder.receive();
        // frames that came out already are gone from `sought`
        if first.is_some() || self.sought.is_none() {
            self.at_end = true;
            self.sought = None;
            self.kept = first;
        } else if let Some(seconds) = self.sought {
            // pictures behind this one may refer to some that were left out
            self.seek(seconds)?;
        }
        Ok(())
    }

    /// Decodes only the next key frame that is shown at least `after` seconds into the video. Do not mix with
    /// [`next_frame`](Self::next_frame) without seeking in between.
    pub fn next_key_frame(&mut self, after: f64) -> Result<Option<(f64, Frame)>> {
        while let Some(packet) = self.next_packet()? {
            let shown = if packet.key && self.ahead.is_empty() {
                entry::time_behind_leading(&packet, self.demuxer.boxed_clone(), &self.track, &self.cancel)?
            } else {
                None
            };
            let time = shown.or(packet.pts).map(|pts| self.track.time_base.seconds(pts));
            let time = time.unwrap_or(self.clock);
            self.clock = time + self.frame_rate().recip();
            if !packet.key || time < after || codecs::is_predicted(&self.track, &packet) == Some(true) {
                continue;
            }
            self.reset()?;
            if let Err(error) = self.decoder.send(&packet).and_then(|()| self.decoder.flush()) {
                self.skip(error)?;
            }
            if let Some(frame) = self.decoder.receive() {
                return Ok(Some((time, frame)));
            }
        }
        Ok(None)
    }

    /// The frame shown at this time in seconds, or the last one before the end.
    pub fn frame_at(&mut self, seconds: f64) -> Result<Option<Frame>> {
        self.want_shown(vec![seconds], true);
        self.seek(seconds)?;
        let mut shown = None;
        while let Some((time, frame)) = self.next_frame()? {
            if time > seconds {
                return Ok(shown.or(Some(frame)));
            }
            shown = Some(frame);
        }
        Ok(shown)
    }

    /// The picture shown at this time, turned upright, with square pixels and scaled down to fit into the given size.
    pub fn thumbnail(&mut self, seconds: f64, max_width: u32, max_height: u32) -> Result<Option<Image>> {
        let Some(frame) = self.frame_at(seconds)? else {
            return Ok(None);
        };
        let video = self.track.video();
        let (orientation, aspect) = video.map_or((Orientation::UPRIGHT, PixelAspect::SQUARE), |video| {
            (video.orientation, video.pixel_aspect_of(&frame))
        });
        Ok(Some(frame.to_rgb_fitted(orientation, aspect, max_width, max_height)?))
    }
}

#[cfg(test)]
#[cfg(all(
    feature = "similar",
    feature = "h264",
    feature = "hevc",
    feature = "av1",
    feature = "vp9",
    feature = "mpeg2",
    feature = "mpegts",
    feature = "mp4"
))]
mod tests;
