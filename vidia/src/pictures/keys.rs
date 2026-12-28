//! Pictures that can be decoded without others, one after another through the whole video.

use std::sync::atomic::Ordering::Relaxed;

use super::{Viewer, Work};
use crate::{
    codecs::{self, Prelude, Segmenter},
    containers::Demuxer,
    control::{Stage, Unit},
    error::{Error, Result},
    limits::Cancel,
    media::{Frame, Packet, Track},
    video_reader::{
        display::DisplayTimes,
        entry::{is_placeholder, time_behind_leading},
    },
};

/// Rate assumed for streams that tell neither times nor a rate.
const DEFAULT_FRAME_RATE: f64 = 25.0;

struct KeyPicture<'a> {
    index: usize,
    time: f64,
    packet: Packet<'a>,
    /// What the decoder has to know before.
    prelude: Prelude,
}

/// Reads the track up to the next key picture that is wanted.
struct KeyPictures<'a, 'w> {
    demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
    track: &'w Track,
    segmenter: Segmenter,
    cancel: &'w Cancel,
    apart: f64,
    index: usize,
    last: Option<f64>,
    /// When the next picture is likely shown, for packets without a time.
    clock: f64,
    /// For containers that do not tell when pictures are shown.
    display: Option<DisplayTimes<'a>>,
}

impl<'a> KeyPictures<'a, '_> {
    /// Next packet of the track.
    fn next_packet(&mut self) -> Option<Packet<'a>> {
        loop {
            if self.cancel.is_cancelled() {
                return None;
            }
            if let Some(packet) = self.display.as_mut().and_then(|display| display.pop(false)) {
                return Some(packet);
            }
            match (self.demuxer.next_packet(), &mut self.display) {
                (Ok(Some(packet)), Some(display)) if packet.track == self.track.id => display.push(packet),
                (Ok(Some(packet)), None) if packet.track == self.track.id => return Some(packet),
                (Ok(None), display) => return display.as_mut()?.pop(true),
                (Ok(Some(_)) | Err(_), _) => {}
            }
        }
    }
}

impl<'a> Iterator for KeyPictures<'a, '_> {
    type Item = KeyPicture<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let packet = self.next_packet()?;
            let rate = self.track.frame_rate().filter(|&rate| rate > 0.0);
            let is_key = packet.key && !is_placeholder(self.track, &packet);
            let shown = if is_key {
                let behind = self.demuxer.boxed_clone();
                time_behind_leading(&packet, behind, self.track, self.cancel).unwrap_or_default()
            } else {
                None
            };
            let told = shown.or(packet.pts).map(|pts| self.track.time_base.seconds(pts));
            let time = told.unwrap_or(self.clock);
            self.clock = time + rate.unwrap_or(DEFAULT_FRAME_RATE).recip();
            self.segmenter.observe(&packet);
            if is_key && self.last.is_none_or(|last| time - last >= self.apart) {
                self.last = Some(time);
                self.index += 1;
                return Some(KeyPicture {
                    index: self.index - 1,
                    time,
                    packet,
                    prelude: self.segmenter.known(),
                });
            }
        }
    }
}

impl<V: Viewer> Work<'_, V> {
    pub(super) fn key_pictures<'a>(&self, demuxer: Box<dyn Demuxer<'a> + Send + 'a>, apart: f64) -> Result<()> {
        let control = &self.options.control;
        let keys = KeyPictures {
            demuxer,
            track: &self.track,
            segmenter: Segmenter::new(&self.track),
            cancel: control.flag(),
            apart,
            index: 0,
            last: None,
            clock: 0.0,
            display: DisplayTimes::new(&self.track, self.format),
        };
        let meter = control.stage(Stage::Decoding, Unit::Bytes, self.length, 1.0);
        self.options.threads.run_at_most(self.most_side_by_side(), keys, |key| {
            self.running.fetch_add(1, Relaxed);
            if self.has_to_go_on() {
                match self.decode_key(&key) {
                    Ok(frame) => {
                        let shown = frame.map(|frame| (key.time, self.viewer.view(&self.track, &frame)));
                        self.hand_out(key.index, key.time, shown.as_ref());
                    }
                    Err(error) => self.fail(error),
                }
                meter.reach(key.packet.offset);
            }
            self.running.fetch_sub(1, Relaxed);
        });
        self.result()
    }

    fn decode_key(&self, key: &KeyPicture<'_>) -> Result<Option<Frame>> {
        let mut decoder = codecs::open(&self.track, self.options.limits, self.options.control.flag())?;
        if let Some(prelude) = key.prelude.packet(&self.track) {
            let _what_is_wrong_shows_in_the_picture = decoder.send(&prelude);
        }
        for result in [decoder.send(&key.packet), decoder.flush()] {
            if let Err(error @ (Error::Unsupported(_) | Error::Cancelled | Error::LimitExceeded { .. })) = result {
                return Err(error);
            }
        }
        Ok(decoder.receive())
    }
}
