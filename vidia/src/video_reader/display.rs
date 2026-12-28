//! Times of display for containers that only number the packets in the order of decoding.

use std::collections::VecDeque;

use crate::{
    codecs::{Order, Place, Segmenter},
    containers::Demuxer,
    error::Result,
    format::ContainerFormat,
    limits::Cancel,
    media::{Packet, Track, VideoCodec},
};

/// Decoders keep no more pictures than this back.
const MOST_WAITING: usize = 16;
/// Packets kept back for a picture that is not shown for so long only in damaged files. Most can be empty ones, with
/// which AVI fills the time between pictures.
const MOST_KEPT: usize = 4096;

/// Whether the container has one time for each packet, which rises from one to the next.
pub(crate) const fn numbers_packets(format: ContainerFormat) -> bool {
    matches!(
        format,
        ContainerFormat::Avi
            | ContainerFormat::Asf
            | ContainerFormat::Mxf
            | ContainerFormat::Rcv
            | ContainerFormat::Elementary(_)
    )
}

struct Waiting<'a> {
    packet: Packet<'a>,
    /// Until the time is known.
    place: Option<Place>,
}

/// What tells which picture is shown before which.
enum Telling {
    /// The slices of H.264 and HEVC.
    Slices(Box<Order>),
    Kinds(Box<Kinds>),
}

/// Codecs that show a picture when the next one that is not bidirectional comes, and bidirectional ones at once.
struct Kinds {
    segmenter: Segmenter,
    /// Pictures so far that others are predicted from, and those behind the last of them.
    references: i64,
    behind: i64,
}

impl Kinds {
    fn place(&mut self, packet: &Packet<'_>) -> Option<Place> {
        /// Packets of so many bytes only say that the picture before them stays.
        const EMPTY: usize = 1;
        if packet.data.len() <= EMPTY {
            return None;
        }
        self.segmenter.observe(packet);
        let count = if self.segmenter.is_bidirectional(packet) {
            self.behind += 1;
            (self.references - 1, self.behind)
        } else {
            self.behind = 0;
            self.references += 1;
            (self.references, 0)
        };
        Some(Place {
            sequence: 0,
            count: (count.0 << 32) + count.1,
        })
    }
}

impl Telling {
    fn place(&mut self, packet: &Packet<'_>) -> Option<Place> {
        match self {
            Self::Slices(order) => order.place(packet),
            Self::Kinds(kinds) => kinds.place(packet),
        }
    }
}

/// Gives the first picture that is shown the time of the first packet, the second that of the second and so on, as
/// players do. Packets stay in the order of decoding.
pub(crate) struct DisplayTimes<'a> {
    telling: Telling,
    waiting: VecDeque<Waiting<'a>>,
    /// Times of the packets that wait for theirs.
    times: Vec<i64>,
}

impl<'a> DisplayTimes<'a> {
    /// For our decoders. Those of codecs other than H.264 and HEVC order the times themselves.
    pub(crate) fn new(track: &Track, format: ContainerFormat) -> Option<Self> {
        Self::for_programs(track, format).filter(|times| matches!(times.telling, Telling::Slices(_)))
    }

    /// For everybody who wants to know the time of a packet.
    pub(crate) fn for_programs(track: &Track, format: ContainerFormat) -> Option<Self> {
        let telling = match track.video()?.codec {
            _ if !numbers_packets(format) => return None,
            VideoCodec::H264 | VideoCodec::Hevc => Telling::Slices(Box::new(Order::new(track))),
            VideoCodec::Mpeg1 | VideoCodec::Mpeg2 | VideoCodec::Mpeg4Part2 | VideoCodec::Wmv3 | VideoCodec::Vc1 => {
                Telling::Kinds(Box::new(Kinds {
                    segmenter: Segmenter::new(track),
                    references: 0,
                    behind: 0,
                }))
            }
            _ => return None,
        };
        Some(Self {
            telling,
            waiting: VecDeque::new(),
            times: Vec::new(),
        })
    }

    /// For packets from another place of the file. Parameter sets stay, as some files have them only at the front.
    pub(crate) fn clear(&mut self) {
        self.waiting.clear();
        self.times.clear();
    }

    pub(crate) fn push(&mut self, packet: Packet<'a>) {
        let place = packet.pts.and_then(|pts| {
            let place = self.telling.place(&packet)?;
            self.times.push(pts);
            Some(place)
        });
        self.waiting.push_back(Waiting { packet, place });
    }

    /// The next packet with its time of display, `None` when more have to come before that is known.
    pub(crate) fn pop(&mut self, is_last: bool) -> Option<Packet<'a>> {
        while self.waiting.front()?.place.is_some() {
            if self.times.len() <= MOST_WAITING && !is_last {
                return None;
            }
            self.settle();
        }
        self.waiting.pop_front().map(|waiting| waiting.packet)
    }

    /// The first of the pictures that wait gets the first of their times.
    fn settle(&mut self) {
        let untimed = self.waiting.iter_mut().filter(|waiting| waiting.place.is_some());
        let first = { untimed }.min_by_key(|waiting| waiting.place);
        let earliest = (0..self.times.len()).min_by_key(|&index| self.times.get(index));
        if let (Some(first), Some(earliest)) = (first, earliest) {
            first.place = None;
            first.packet.pts = Some(self.times.swap_remove(earliest));
        }
        if self.waiting.len() > MOST_KEPT
            && let Some(front) = self.waiting.front_mut()
            && front.place.take().is_some()
            && let Some(own) = self.times.iter().position(|&time| Some(time) == front.packet.pts)
        {
            self.times.swap_remove(own);
        }
    }
}

/// The next packet of a track with its time of display, without which `display` leaves it as the container has it. After
/// an error the next call goes on.
pub(crate) fn next_shown<'a>(
    demuxer: &mut (dyn Demuxer<'a> + '_),
    track: u32,
    display: &mut Option<DisplayTimes<'a>>,
    cancel: &Cancel,
) -> Result<Option<Packet<'a>>> {
    loop {
        cancel.check()?;
        if let Some(packet) = display.as_mut().and_then(|display| display.pop(false)) {
            return Ok(Some(packet));
        }
        match (demuxer.next_packet()?, &mut *display) {
            (Some(packet), _) if packet.track != track => {}
            (Some(packet), Some(display)) => display.push(packet),
            (None, Some(display)) => return Ok(display.pop(true)),
            (packet, None) => return Ok(packet),
        }
    }
}

/// Of the next packet of the track: the time that the container tells, and that of display.
pub(super) fn times_of_first<'a>(
    mut demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
    track: &Track,
    format: ContainerFormat,
    cancel: &Cancel,
) -> Result<Option<(i64, i64)>> {
    let Some(mut display) = DisplayTimes::new(track, format) else {
        return Ok(None);
    };
    let mut told = None;
    loop {
        cancel.check()?;
        // what cannot be read is reported when it is really its turn
        let packet = demuxer.next_packet().unwrap_or_default();
        let is_last = packet.is_none();
        if let Some(packet) = packet.filter(|packet| packet.track == track.id) {
            told = told.or(packet.pts);
            display.push(packet);
        }
        let first = display.pop(is_last);
        if first.is_some() || is_last {
            return Ok(told.zip(first.and_then(|first| first.pts)));
        }
    }
}
