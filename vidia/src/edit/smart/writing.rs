//! Puts encoded pictures between the packets that are copied.

use std::collections::{HashMap, VecDeque};

use super::{SmartCut, Step, matching::with_usual_lengths};
use crate::{
    VideoReader,
    codecs::registered::{self, Message},
    containers::{
        Output,
        convert::Copying,
        output::Room,
        rewrite::{BoxedWriter, NewPacket, Writer},
    },
    control::Meter,
    encode::{EncodedPacket, EncoderConfig},
    error::{Error, Result},
    media::{Frame, Track},
    transcode::{
        encoder::{Encoding, Step as Work},
        messages::Messages,
        start_for, ticks_of,
    },
};

/// Hands packets on and adds the encoded ones where they belong.
pub(super) struct Patcher<'a, 'c> {
    cut: &'c SmartCut,
    writer: BoxedWriter<'a>,
    copying: Copying,
    steps: VecDeque<Step>,
    /// Packets of the first step.
    ready: VecDeque<EncodedPacket>,
    reader: VideoReader<'a>,
    /// Captions of the pictures that are encoded.
    messages: Option<Messages<'a>>,
    meter: &'c Meter,
    tracks: Vec<Track>,
    room: Room,
    threads: usize,
}

impl<'a, 'c> Patcher<'a, 'c> {
    pub(super) fn new(
        cut: &'c SmartCut,
        writer: BoxedWriter<'a>,
        reader: VideoReader<'a>,
        messages: Option<Messages<'a>>,
        meter: &'c Meter,
        tracks: Vec<Track>,
        room: Room,
    ) -> Self {
        Self {
            writer,
            copying: cut.video.copying(),
            steps: cut.steps.clone().into(),
            ready: VecDeque::new(),
            reader,
            messages,
            meter,
            tracks,
            room,
            cut,
            threads: 1,
        }
    }

    /// For the encoder.
    pub(super) const fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }

    /// Adds the pictures that are encoded before the next packet to copy, up to this time in seconds.
    fn insert_until(&mut self, end: f64) -> Result<()> {
        let base = self.cut.track.time_base;
        while let Some(Step::Encode(_)) = self.steps.front() {
            if self.copying.next_time().is_none_or(|time| base.seconds(time) > end) {
                break;
            }
            if self.ready.is_empty()
                && let Some(Step::Encode(stretches)) = self.steps.front()
            {
                self.ready = Job {
                    cut: self.cut,
                    reader: &mut self.reader,
                    messages: self.messages.as_mut(),
                    of_pictures: HashMap::new(),
                    count: 0,
                    meter: self.meter,
                    stretches: stretches.iter().map(|times| times.clone().into()).collect(),
                    is_sought: false,
                    threads: self.threads,
                }
                .encode()?;
            }
            let packet = self.ready.pop_front();
            if self.ready.is_empty() {
                self.steps.pop_front();
            }
            if let Some(packet) = packet {
                let bytes = packet.data.len();
                let track = self.cut.track.id;
                if let Some(packet) = self.copying.insert(track, packet.key, packet.data) {
                    self.add_video(packet, bytes)?;
                }
            }
        }
        Ok(())
    }

    fn add_video(&mut self, packet: NewPacket<'a>, bytes_in_memory: usize) -> Result<()> {
        self.writer.add(packet)?;
        if let Some(spill) = self.room.hold(bytes_in_memory)? {
            self.writer.spill(spill)?;
        }
        Ok(())
    }

    fn copy(&mut self, packet: NewPacket<'a>) -> Result<()> {
        self.insert_until(f64::INFINITY)?;
        if let Some(Step::Copy(left)) = self.steps.front_mut() {
            *left -= 1;
            if *left == 0 {
                self.steps.pop_front();
            }
        }
        for mut packet in self.copying.next(packet)? {
            packet.data = with_usual_lengths(packet.data, self.cut.framing);
            let bytes = match packet.data {
                std::borrow::Cow::Owned(_) => packet.data.len(),
                std::borrow::Cow::Borrowed(_) => 0,
            };
            self.add_video(packet, bytes)?;
        }
        Ok(())
    }
}

impl<'a> Writer<'a> for Patcher<'a, '_> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()> {
        if packet.track == self.cut.track.id {
            return self.copy(packet);
        }
        let track = self.tracks.iter().find(|track| track.id == packet.track);
        if let Some((time, track)) = packet.dts.or(packet.pts).zip(track) {
            let time = track.time_base.seconds(time);
            self.insert_until(time)?;
        }
        self.writer.add(packet)
    }

    fn finished_part(&mut self) -> Option<Output<'a>> {
        self.writer.finished_part()
    }

    fn finish(mut self: Box<Self>) -> Result<Output<'a>> {
        self.insert_until(f64::INFINITY)?;
        self.writer.finish()
    }
}

/// The pictures of one step on their way from the old stream into the new one.
struct Job<'j, 'a> {
    cut: &'j SmartCut,
    reader: &'j mut VideoReader<'a>,
    messages: Option<&'j mut Messages<'a>>,
    /// By the number of the picture.
    of_pictures: HashMap<i64, Vec<Message>>,
    /// Pictures that the encoder got.
    count: i64,
    meter: &'j Meter,
    stretches: VecDeque<VecDeque<i64>>,
    /// The reader stands where the first stretch begins.
    is_sought: bool,
    threads: usize,
}

impl Job<'_, '_> {
    fn encode(mut self) -> Result<VecDeque<EncodedPacket>> {
        let config = EncoderConfig {
            threads: self.threads,
            ..self.cut.config
        };
        let mut encoding = Encoding::start(self.cut.matching.encoder(config)?, false)?;
        let mut packets = VecDeque::new();
        let mut has_all = false;
        loop {
            self.meter.check()?;
            let is_waiting = !encoding.takes_more() || has_all;
            if !is_waiting {
                let frame = self.next_picture()?;
                has_all = frame.is_none();
                encoding.send(frame);
            }
            let step = if is_waiting {
                encoding.next()
            } else {
                encoding.try_next()
            };
            match step.transpose()? {
                Some(Work::Packet(mut packet)) => {
                    if let Some(messages) = self.of_pictures.remove(&packet.pts) {
                        let settings = &self.cut.video.description().config;
                        packet.data = registered::put_into(self.cut.matching.codec, settings, &messages, packet.data);
                    }
                    self.meter.add(1);
                    packets.push_back(packet);
                }
                Some(Work::End) => return Ok(packets),
                Some(Work::Settings { .. }) | None => {}
            }
        }
    }

    fn next_picture(&mut self) -> Result<Option<Frame>> {
        let base = self.cut.track.time_base;
        while self.stretches.front().is_some_and(VecDeque::is_empty) {
            self.stretches.pop_front();
            self.is_sought = false;
        }
        let Some(wanted) = self.stretches.front_mut().and_then(VecDeque::pop_front) else {
            return Ok(None);
        };
        if !self.is_sought {
            self.reader.seek(start_for(wanted, &self.cut.entries, base))?;
            if let Some(messages) = &mut self.messages {
                messages.begin_at(wanted)?;
            }
            self.is_sought = true;
        }
        while let Some((seconds, frame)) = self.reader.next_frame()? {
            let time = ticks_of(base, seconds);
            if time == wanted {
                if let Some(messages) = &mut self.messages {
                    self.of_pictures.insert(self.count, messages.take(wanted)?);
                }
                self.count += 1;
                return Ok(Some(frame));
            }
            if time > wanted {
                break;
            }
        }
        Err(Error::Unsupported(
            "encoding pictures at a cut that cannot be decoded".to_owned(),
        ))
    }
}
