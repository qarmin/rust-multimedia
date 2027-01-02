//! Order of display of codecs with at most one reference picture ahead of time.

use std::collections::VecDeque;

use crate::decoders::common::media::Frame;

/// Holds the last reference back until the bidirectional pictures that belong before it are out.
#[derive(Default)]
pub struct Order {
    delayed: Option<Frame>,
    /// Presentation times of packets whose pictures were not handed out yet, ascending. Containers without presentation
    /// times number the packets in decoding order, so the smallest time belongs to the next picture shown.
    times: Vec<i64>,
    /// Time of the latest packet.
    latest: Option<i64>,
    /// Some packets have no time, so every picture keeps that of its own packet.
    has_gaps: bool,
    ready: VecDeque<Frame>,
}

impl Order {
    pub fn add_time(&mut self, time: Option<i64>) {
        self.latest = time;
        self.has_gaps |= time.is_none();
        if let Some(time) = time {
            let place = self.times.partition_point(|&other| other <= time);
            self.times.insert(place, time);
        }
    }

    /// From now on every picture keeps the time of its own packet.
    #[cfg(any(feature = "mpeg2", feature = "mpeg4"))]
    pub const fn keep_own_times(&mut self) {
        self.has_gaps = true;
    }

    /// The latest packet had no picture; its time goes unless it stands for a picture of an earlier packet.
    pub fn drop_surplus_time(&mut self) {
        if self.times.len() > usize::from(self.delayed.is_some())
            && let Some(place) = self.times.iter().rposition(|&time| Some(time) == self.latest)
        {
            self.times.remove(place);
        }
    }

    /// The latest packet had a bidirectional picture that cannot be decoded, as the stream begins behind one that it needs. It
    /// would have been shown before all others, so the earliest time is its own, also where packets are only numbered.
    pub fn drop_earliest_time(&mut self) {
        if !self.times.is_empty() {
            self.times.remove(0);
        }
    }

    pub fn add_reference(&mut self, mut frame: Frame) {
        self.flush();
        frame.pts = self.latest.take();
        self.delayed = Some(frame);
    }

    pub fn show(&mut self, mut frame: Frame) {
        frame.pts = self.latest.take();
        self.output(frame);
    }

    fn output(&mut self, mut frame: Frame) {
        let earliest = (!self.times.is_empty()).then(|| self.times.remove(0));
        if !self.has_gaps {
            frame.pts = earliest;
        }
        self.ready.push_back(frame);
    }

    pub fn flush(&mut self) {
        if let Some(frame) = self.delayed.take() {
            self.output(frame);
        }
    }

    pub fn next_frame(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }
}
