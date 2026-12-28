//! Which pictures need not be decoded when only some moments are wanted.

use std::{cmp::Ordering, collections::VecDeque};

use super::{
    display::numbers_packets,
    window::{Wanted, Window},
};
use crate::{
    codecs::{self, Segmenter},
    decoders::common::links::Need,
    format::ContainerFormat,
    limits::Limits,
    media::{Packet, Track, VideoCodec},
};

/// Packets on both sides of one that are looked at for the picture shown after it. Formats let a picture be coded up to
/// 16 places before it is shown.
pub(super) const DEPTH: usize = 32;

/// Distance of two frames where nothing is known about it.
const LONGEST_FRAME: f64 = 0.04;

/// The frames that matter: those shown at some times, which are the last ones not after them, or the first of all.
pub(super) struct Goal {
    /// In seconds and rising order.
    pub(super) times: Vec<f64>,
    /// Whether reading ends with them.
    pub(super) ends: bool,
}

fn seconds_of_a_frame(track: &Track) -> f64 {
    let rate = track.frame_rate().filter(|&rate| rate > 0.0);
    rate.map_or(LONGEST_FRAME, f64::recip)
}

/// Lets the reader leave out pictures that are neither wanted nor needed for others, and end early.
pub(super) struct Shortcut {
    goal: Goal,
    segmenter: Segmenter,
    /// Times of the latest packets.
    seen: VecDeque<f64>,
    /// The first picture that nothing refers to tells decoders of MPEG-4 how long a frame lasts.
    needs_first: bool,
    /// Time of the key picture where reading began.
    start: Option<f64>,
    is_checked: bool,
    /// For codecs that tell the references of a picture.
    window: Option<Window>,
}

/// What to do with a packet.
pub(super) enum Advice {
    Decode,
    /// Only so much of the frames in the packet.
    DecodePartly(Vec<Need>),
    LeaveOut,
    /// The times of the packets do not tell what is shown when, so everything has to be decoded.
    NoShortcut,
}

impl Goal {
    /// Whether the picture shown at this time matters. The others are the times of those around it.
    fn takes(&mut self, time: f64, behind: impl Iterator<Item = f64> + Clone, seen: impl Iterator<Item = f64>) -> bool {
        let (mut before, mut next) = (f64::NEG_INFINITY, f64::INFINITY);
        for other in behind.clone().chain(seen) {
            if other > time {
                next = next.min(other);
            } else if other < time {
                before = before.max(other);
            }
        }
        let is_first = before == f64::NEG_INFINITY;
        let stays = |wanted: f64| wanted >= next || (wanted < time && !is_first);
        let takes = !self.times.iter().all(|&wanted| stays(wanted));
        // pictures that an edit list hides have the time of the first one behind them, which is the one that is seen
        let is_last = { behind }.all(|other| other.partial_cmp(&time) != Some(Ordering::Equal));
        if is_last {
            self.times.retain(|&wanted| stays(wanted));
        }
        takes
    }
}

/// Whether packets carry the time at which their picture is shown. Some containers only number them in the order of
/// decoding, which is another one for codecs with pictures that are predicted from later ones.
const fn has_times_of_display(track: &Track, format: ContainerFormat) -> bool {
    let has_order_of_its_own = match track.video() {
        Some(video) => matches!(
            video.codec,
            VideoCodec::H264
                | VideoCodec::Hevc
                | VideoCodec::Mpeg1
                | VideoCodec::Mpeg2
                | VideoCodec::Mpeg4Part2
                | VideoCodec::Wmv3
                | VideoCodec::Vc1
        ),
        None => true,
    };
    !(has_order_of_its_own && numbers_packets(format))
}

impl Shortcut {
    pub(super) fn new(goal: Goal, track: &Track, format: ContainerFormat, limits: Limits) -> Option<Self> {
        has_times_of_display(track, format).then(|| Self {
            goal,
            segmenter: Segmenter::new(track),
            seen: VecDeque::new(),
            needs_first: true,
            start: None,
            is_checked: false,
            window: codecs::follower(track, limits).map(Window::new),
        })
    }

    pub(super) fn reset(&mut self, track: &Track, limits: Limits) {
        self.segmenter = Segmenter::new(track);
        self.seen.clear();
        self.needs_first = true;
        self.start = None;
        self.is_checked = false;
        self.window = codecs::follower(track, limits).map(Window::new);
    }

    fn note(&mut self, time: f64) {
        self.seen.push_back(time);
        if self.seen.len() > DEPTH {
            self.seen.pop_front();
        }
    }

    /// Whether [`advise`](Self::advise) should see more packets than these.
    pub(super) fn looks_further(&self, ahead: &VecDeque<Packet<'_>>, track: &Track) -> bool {
        let last = self.goal.times.last().copied().unwrap_or(f64::NEG_INFINITY);
        let margin = seconds_of_a_frame(track);
        let is_over = |packet: &Packet<'_>| {
            let time = packet.pts.map(|pts| track.time_base.seconds(pts));
            time.is_some_and(|time| time > last + margin)
        };
        self.window
            .as_ref()
            .map_or(ahead.len() < DEPTH, |window| window.is_open(ahead, is_over))
    }

    /// Decides about many packets at once. The last ones have to wait for the times of those behind them, unless the
    /// video ends there.
    fn look_at_references(&mut self, packet: &Packet<'_>, ahead: &VecDeque<Packet<'_>>, track: &Track) -> Advice {
        let Some(mut window) = self.window.take() else {
            return Advice::Decode;
        };
        if window.is_settled() {
            let times: Vec<_> = std::iter::once(packet)
                .chain(ahead)
                .map_while(|packet| packet.pts)
                .map(|pts| track.time_base.seconds(pts))
                .collect();
            if times.len() <= ahead.len() {
                return Advice::NoShortcut;
            }
            let count = if ahead.len() < DEPTH {
                times.len()
            } else {
                times.len() - DEPTH
            };
            window.look(packet, ahead);
            let mut is_wanted = Vec::with_capacity(count);
            for (index, &time) in times.iter().enumerate().take(count) {
                // some files have parameter sets in packets with a time of their own
                if window.is_empty(index) {
                    is_wanted.push(false);
                    continue;
                }
                let behind = times.iter().enumerate().skip(index + 1).take(DEPTH);
                let behind = behind
                    .filter(|&(index, _)| !window.is_empty(index))
                    .map(|(_, &time)| time);
                is_wanted.push(self.goal.takes(time, behind, self.seen.iter().copied()));
                self.note(time);
                if self.is_satisfied() {
                    break;
                }
            }
            let wanted = if self.ends() && self.is_satisfied() {
                Wanted::UpTo(is_wanted)
            } else {
                Wanted::AndMaybeMore(is_wanted)
            };
            window.settle(wanted);
        }
        let needs = window.take();
        self.window = Some(window);
        Advice::DecodePartly(needs)
    }

    /// `ahead` are the next packets, as many as [`looks_further`](Self::looks_further) asks for.
    pub(super) fn advise(&mut self, packet: &Packet<'_>, ahead: &VecDeque<Packet<'_>>, track: &Track) -> Advice {
        let seconds = |packet: &Packet<'_>| packet.pts.map(|pts| track.time_base.seconds(pts));
        let is_checked = std::mem::replace(&mut self.is_checked, true);
        let has_times = if is_checked {
            ahead.back().is_none_or(|last| last.pts.is_some())
        } else {
            packet.pts.is_some() && ahead.iter().all(|packet| packet.pts.is_some())
        };
        let (Some(time), true) = (seconds(packet), has_times) else {
            return Advice::NoShortcut;
        };
        if !is_checked && self.numbers_packets(packet, ahead) {
            return Advice::NoShortcut;
        }
        if self.window.is_some() {
            return self.look_at_references(packet, ahead, track);
        }
        self.segmenter.observe(packet);
        let is_disposable = self.segmenter.is_disposable(packet);
        let behind = ahead.iter().filter_map(seconds);
        let is_wanted = self.goal.takes(time, behind, self.seen.iter().copied());
        self.note(time);
        let is_leading = time < *self.start.get_or_insert(time);
        if is_disposable && self.needs_first && !is_leading {
            self.needs_first = false;
            let is_mpeg4 = track.video().is_some_and(|video| video.codec == VideoCodec::Mpeg4Part2);
            if is_mpeg4 {
                return Advice::Decode;
            }
        }
        if is_disposable && !is_wanted {
            Advice::LeaveOut
        } else {
            Advice::Decode
        }
    }

    /// Some files copied from AVI number the packets as well: pictures between two others then come after both.
    fn numbers_packets(&self, packet: &Packet<'_>, ahead: &VecDeque<Packet<'_>>) -> bool {
        let mut reference = packet.pts;
        ahead.iter().any(|packet| {
            if self.segmenter.is_bidirectional(packet) {
                return packet.pts > reference;
            }
            reference = packet.pts;
            false
        })
    }

    /// Whether everything that is wanted went to the decoder.
    pub(super) fn is_done(&self) -> bool {
        self.is_satisfied() && self.window.as_ref().is_none_or(Window::is_settled)
    }

    /// Whether everything that is wanted was found among the packets.
    const fn is_satisfied(&self) -> bool {
        self.goal.times.is_empty()
    }

    /// Whether reading ends then.
    pub(super) const fn ends(&self) -> bool {
        self.goal.ends
    }
}
