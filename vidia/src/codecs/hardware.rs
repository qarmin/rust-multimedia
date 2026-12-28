//! Decoding by the graphics card, with the decoders of this library ready to take over.
//!
//! Drivers conceal damage without a word, so `check` and `repair` never come here.

use std::{
    borrow::Cow,
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
};

use super::{BoxedDecoder, Prelude, Segmenter, VideoDecoder, without_padding};
pub use crate::hw::{Ability, Backend, Choice, Device, Probe, guard, probe};
use crate::{
    decoders::common::links::{Follower, FrameNumber, Links},
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{Frame, Packet, Track, VideoTrack},
};

/// Packets of more than this between two key pictures are not remembered, which no usual video has.
const MOST_KEPT_BYTES: usize = 256 << 20;

/// Creates a decoder that uses the graphics card where it can. The driver may refuse the stream at the beginning or at any
/// time later: then all since the last key picture is decoded again without it, and the frames that come out are the same.
///
/// With [`Choice::without_software`] a refusal is an error instead, and so is every call after it.
///
/// The samples are exact for intact streams; for damaged ones they depend on the driver.
pub fn open(track: &Track, limits: Limits, cancel: &Cancel, choice: &Choice) -> Result<HardwareDecoder> {
    let video = track
        .video()
        .ok_or_else(|| Error::Unsupported("decoding a track that is not video".to_owned()))?;
    let (engine, backend, passed_over) = match crate::hw::open_decoder(video.codec, &track.codec_config, limits, choice)
    {
        Ok(opened) => (Engine::Hardware(opened.coder), Some(opened.backend), opened.passed_over),
        Err(Error::Unsupported(reason)) if !choice.without_software => {
            let decoder = super::open(track, limits, cancel)?;
            (Engine::Software { decoder, reason }, None, Vec::new())
        }
        Err(error) => return Err(error),
    };
    Ok(HardwareDecoder {
        engine,
        backend,
        passed_over,
        without_software: choice.without_software,
        video: *video,
        history: History::new(track, limits),
        track: track.clone(),
        limits,
        cancel: cancel.clone(),
        threads: 1,
        ready: VecDeque::new(),
    })
}

enum Engine {
    Hardware(BoxedDecoder),
    Software {
        decoder: BoxedDecoder,
        reason: String,
    },
    /// The hardware gave up, and software was not wanted.
    Refused(String),
}

/// What it takes to decode again without the hardware.
struct History {
    follower: Option<Box<dyn Follower>>,
    /// Number of the next frame, as the follower counts them.
    next: FrameNumber,
    /// Everything since the last packet that needs nothing before it, `None` when that was too much.
    packets: Option<Vec<Packet<'static>>>,
    bytes: usize,
    /// What a decoder has to know before the first of these packets.
    prelude: Prelude,
    /// Has seen all packets, so it knows the same for the next one.
    segmenter: Segmenter,
    /// Frames of these packets that the caller has.
    delivered: usize,
}

impl History {
    fn new(track: &Track, limits: Limits) -> Self {
        Self {
            follower: super::follower(track, limits),
            next: 0,
            packets: Some(Vec::new()),
            bytes: 0,
            prelude: Prelude::default(),
            segmenter: Segmenter::new(track),
            delivered: 0,
        }
    }

    /// Whether neither the packet nor any behind it needs an earlier one, and a decoder that begins here shows the same.
    fn starts_anew(&mut self, packet: &Packet<'_>) -> bool {
        let Some(follower) = &mut self.follower else {
            return false;
        };
        if let Some(config) = &packet.new_config {
            follower.configure(config);
        }
        let first = self.next;
        let Some(frames) = follower.follow(&packet.data) else {
            return false;
        };
        self.next += frames.len() as FrameNumber;
        let is_own = |links: &Links| links.samples.iter().chain(&links.state).all(|&number| number >= first);
        packet.key
            && !frames.is_empty()
            && follower.may_part()
            && frames.iter().all(is_own)
            && is_own(&follower.stored())
    }

    fn forget(&mut self) {
        self.packets = Some(Vec::new());
        self.bytes = 0;
        self.prelude = self.segmenter.known();
        self.delivered = 0;
    }

    fn remember(&mut self, packet: &Packet<'_>) {
        self.bytes = self.bytes.saturating_add(packet.data.len());
        if self.bytes > MOST_KEPT_BYTES {
            self.packets = None;
        }
        if let Some(packets) = &mut self.packets {
            packets.push(owned(packet));
        }
        self.segmenter.observe(packet);
    }
}

fn owned(packet: &Packet<'_>) -> Packet<'static> {
    Packet {
        track: packet.track,
        offset: packet.offset,
        pts: packet.pts,
        dts: packet.dts,
        key: packet.key,
        new_config: packet.new_config.clone(),
        data: Cow::Owned(packet.data.to_vec()),
    }
}

/// What [`open`] makes.
pub struct HardwareDecoder {
    engine: Engine,
    backend: Option<Backend>,
    passed_over: Vec<String>,
    without_software: bool,
    video: VideoTrack,
    track: Track,
    limits: Limits,
    cancel: Cancel,
    threads: usize,
    history: History,
    /// Frames from before the last packet that starts anew.
    ready: VecDeque<Frame>,
}

impl HardwareDecoder {
    /// Why the hardware is not used, `None` as long as it is.
    pub fn refusal(&self) -> Option<&str> {
        match &self.engine {
            Engine::Hardware(_) => None,
            Engine::Software { reason, .. } | Engine::Refused(reason) => Some(reason),
        }
    }

    /// The interface that decodes, `None` when it is software.
    pub const fn backend(&self) -> Option<Backend> {
        match &self.engine {
            Engine::Hardware(_) => self.backend,
            Engine::Software { .. } | Engine::Refused(_) => None,
        }
    }

    /// Why other interfaces, which are tried before that of [`backend`](Self::backend), were not taken.
    pub fn passed_over(&self) -> &[String] {
        &self.passed_over
    }

    /// The outer result is for the hardware, which is not to be used any more after a reason.
    fn run(&mut self, action: impl FnOnce(&mut BoxedDecoder) -> Result<()>) -> Result<Result<()>, String> {
        let Engine::Hardware(hardware) = &mut self.engine else {
            return Ok(Ok(()));
        };
        // the decoder is dropped after a panic, so its broken state is never seen
        match catch_unwind(AssertUnwindSafe(|| action(hardware))) {
            Ok(Err(Error::Unsupported(reason))) => Err(reason),
            Ok(result) => Ok(result),
            Err(_) => Err("hardware decoding: the parser of the stream panicked".to_owned()),
        }
    }

    /// Opens the software decoder and brings it to where the hardware was.
    fn give_up(&mut self, reason: String) -> Result<&mut BoxedDecoder> {
        if self.without_software {
            self.engine = Engine::Refused(reason.clone());
            return Err(Error::Unsupported(reason));
        }
        let packets = self.history.packets.take();
        let is_complete = packets.is_some();
        let prelude = if is_complete {
            std::mem::take(&mut self.history.prelude)
        } else {
            self.history.segmenter.known()
        };
        let mut decoder = super::open(&self.track, self.limits, &self.cancel)?;
        decoder.set_threads(self.threads);
        // errors of old settings were told when they came
        if let Some(prelude) = prelude.packet(&self.track) {
            let _ = decoder.send(&prelude);
        }
        let mut delivered = self.history.delivered;
        for packet in packets.into_iter().flatten() {
            // the parser of the hardware told about the same errors
            let _ = decoder.send(&packet);
            self.cancel.check()?;
            while delivered > 0 && decoder.skip() {
                delivered -= 1;
            }
        }
        self.history.follower = None;
        let lost = (!is_complete).then(|| Error::Unsupported(reason.clone()));
        self.engine = Engine::Software { decoder, reason };
        match (lost, &mut self.engine) {
            (None, Engine::Software { decoder, .. }) => Ok(decoder),
            (lost, _) => Err(lost.unwrap_or(Error::Internal {
                codec: self.video.codec,
                offset: 0,
            })),
        }
    }

    fn receive_new(&mut self) -> Option<Frame> {
        match &mut self.engine {
            Engine::Hardware(hardware) => {
                let mut frame = hardware.receive()?;
                self.history.delivered += 1;
                frame.color = frame.color.or(self.video.color);
                Some(without_padding(frame, &self.video))
            }
            Engine::Software { decoder, .. } => decoder.receive(),
            Engine::Refused(_) => None,
        }
    }
}

impl VideoDecoder for HardwareDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        match &mut self.engine {
            Engine::Hardware(_) => {}
            Engine::Software { decoder, .. } => return decoder.send(packet),
            Engine::Refused(reason) => return Err(Error::Unsupported(reason.clone())),
        }
        self.cancel.check()?;
        let mut earlier = Ok(());
        if self.history.starts_anew(packet) && self.history.bytes > 0 {
            match self.run(|hardware| hardware.flush()) {
                Ok(result) => earlier = result,
                Err(reason) => return self.give_up(reason)?.send(packet),
            }
            while let Some(frame) = self.receive_new() {
                self.ready.push_back(frame);
            }
            self.history.forget();
        }
        match self.run(|hardware| hardware.send(packet)) {
            Ok(result) => {
                self.history.remember(packet);
                earlier.and(result)
            }
            Err(reason) => earlier.and(self.give_up(reason)?.send(packet)),
        }
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front().or_else(|| self.receive_new())
    }

    fn flush(&mut self) -> Result<()> {
        match &mut self.engine {
            Engine::Hardware(_) => {}
            Engine::Software { decoder, .. } => return decoder.flush(),
            Engine::Refused(reason) => return Err(Error::Unsupported(reason.clone())),
        }
        match self.run(|hardware| hardware.flush()) {
            Ok(result) => result,
            Err(reason) => self.give_up(reason)?.flush(),
        }
    }

    fn next_error(&mut self) -> Option<Error> {
        match &mut self.engine {
            Engine::Hardware(decoder) | Engine::Software { decoder, .. } => decoder.next_error(),
            Engine::Refused(_) => None,
        }
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
        if let Engine::Software { decoder, .. } = &mut self.engine {
            decoder.set_threads(count);
        }
    }
}

#[cfg(all(test, feature = "h264", feature = "mp4"))]
mod tests;
