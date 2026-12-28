//! Frames of sound in the packets of a stream, whose borders need not match.

use std::ops::Range;

use super::TICKS_PER_SECOND;
use crate::{
    codecs::sound::headers::{Frame, LONGEST_HEADER, ac3_frame, adts_frame, mpeg_frame},
    media::{AudioCodec, TrackKind},
};

/// How frames are found.
#[derive(Clone, Copy)]
struct Format {
    parse: fn(&[u8]) -> Option<Frame>,
    has_counter: bool,
}

impl Format {
    const fn of(kind: &TrackKind) -> Option<Self> {
        let TrackKind::Audio { codec, .. } = kind else {
            return None;
        };
        let parse = match codec {
            AudioCodec::AacStream => adts_frame,
            AudioCodec::Ac3Stream | AudioCodec::Ac3Dvd => ac3_frame,
            AudioCodec::MpegStream | AudioCodec::Other => mpeg_frame,
            _ => return None,
        };
        Some(Self {
            parse,
            has_counter: matches!(codec, AudioCodec::Ac3Dvd),
        })
    }

    fn sized(self, data: &[u8], start: usize) -> Option<Frame> {
        (self.parse)(data.get(start..)?)
    }

    /// Places where a frame may begin, the likely ones first.
    fn starts(self, data: &[u8], known: Option<Frame>) -> impl Iterator<Item = usize> {
        /// Bytes by which frames of the same bit rate may differ.
        const PADDING: usize = 4;
        let begin = if self.has_counter { DVD_HEADER } else { 0 };
        let is_alike = move |frame: Frame| {
            known.is_some_and(|known| {
                (frame.samples, frame.rate) == (known.samples, known.rate)
                    && frame.bytes.abs_diff(known.bytes) <= PADDING
            })
        };
        let is_first = move |start: usize| {
            self.sized(data, start).is_some_and(|frame| {
                let next = start + frame.bytes;
                // a header alone may be chance, one with another behind it hardly
                self.sized(data, next).is_some() || start == begin && next >= data.len()
            })
        };
        let is_lone = move |start: usize| {
            self.sized(data, start).is_some_and(|frame| {
                is_alike(frame) && start < begin + frame.bytes && start + frame.bytes + LONGEST_HEADER > data.len()
            })
        };
        // loud noise has headers by chance even with others behind them
        let alike =
            (begin..data.len()).filter(move |&start| is_first(start) && self.sized(data, start).is_some_and(is_alike));
        let any = (begin..data.len()).filter(move |&start| is_first(start));
        let mut lone = (begin..data.len()).filter(move |&start| is_lone(start));
        let lone = std::iter::once_with(move || lone.next().filter(|_| lone.next().is_none())).flatten();
        alike.chain(any).chain(lone)
    }
}

/// Frames that begin in a packet. Its time is that of the first one.
#[derive(Debug, Clone)]
pub(super) struct Frames {
    starts: Vec<usize>,
    /// Bytes in front of them count the frames and tell where the first one begins.
    has_counter: bool,
    pub(super) first: Frame,
    /// The last one ends where the packet does.
    is_closed: bool,
    ticks: f64,
}

impl Frames {
    /// `None` for anything but sound, and when the packet is not a chain of frames. `known` is a frame of a packet before,
    /// which tells what a header in a packet looks like that has no second one.
    pub(super) fn of(kind: &TrackKind, data: &[u8], known: Option<Frame>) -> Option<Self> {
        let format = Format::of(kind)?;
        /// Of places, in hostile data.
        const MOST_TRIALS: usize = 64;
        let mut starts = format.starts(data, known).take(MOST_TRIALS);
        starts.find_map(|start| Self::from(format, data, start))
    }

    /// The same when it is known where the first frame begins.
    pub(super) fn beginning_at(kind: &TrackKind, data: &[u8], start: usize) -> Option<Self> {
        Self::from(Format::of(kind)?, data, start)
    }

    fn from(format: Format, data: &[u8], mut start: usize) -> Option<Self> {
        let first = format.sized(data, start)?;
        let mut starts = Vec::new();
        while let Some(frame) = format.sized(data, start) {
            if (frame.samples, frame.rate) != (first.samples, first.rate) {
                return None;
            }
            starts.push(start);
            start += frame.bytes;
        }
        // what is left has to be the head of another header
        let rest = data.len().saturating_sub(start);
        let is_closed = start == data.len();
        if rest > 0 {
            starts.push(start);
        }
        (rest < LONGEST_HEADER).then_some(Self {
            starts,
            first,
            is_closed,
            has_counter: format.has_counter,
            ticks: f64::from(first.samples) * f64::from(TICKS_PER_SECOND) / f64::from(first.rate),
        })
    }

    pub(super) fn first_start(&self) -> usize {
        self.starts.first().copied().unwrap_or(0)
    }

    /// Bytes in front of a last frame that goes on behind the packet.
    pub(super) fn whole(&self, length: usize) -> usize {
        let open = self.starts.last().filter(|_| !self.is_closed);
        open.copied().unwrap_or(length)
    }

    fn time(&self, frames: usize) -> i64 {
        (frames as f64 * self.ticks).round() as i64
    }

    /// Ticks of all frames that begin here.
    pub(super) fn duration(&self) -> i64 {
        self.time(self.starts.len())
    }

    /// Without so many ticks at both ends: the bytes that stay and how much later the first frame is. Every frame goes
    /// to the side of a cut where its middle is. Behind a joint the end of a frame that began in the packet before is not
    /// wanted either.
    pub(super) fn trim(&self, unwanted: (i64, i64), length: usize, is_spliced: bool) -> (Range<usize>, i64) {
        const HALF: f64 = 0.5;
        let count = self.starts.len();
        let first = (unwanted.0 as f64 / self.ticks - HALF).ceil().max(0.0) as usize;
        let last = count.saturating_sub((unwanted.1 as f64 / self.ticks + HALF) as usize);
        let border = |frame: usize| self.starts.get(frame).copied().unwrap_or(length);
        let start = if first == 0 && !is_spliced { 0 } else { border(first) };
        (start..border(last).max(start), self.time(first))
    }

    /// The packet with this part of its bytes only, empty when there is no sound in it.
    pub(super) fn piece(&self, data: &[u8], kept: Range<usize>) -> Vec<u8> {
        if !self.has_counter {
            return data.get(kept).unwrap_or_default().to_vec();
        }
        let kept = kept.start.max(DVD_HEADER)..kept.end;
        let (Some(&number), Some(sound)) = (data.first(), data.get(kept.clone())) else {
            return Vec::new();
        };
        if sound.is_empty() {
            return Vec::new();
        }
        let mut starts = self.starts.iter().filter(|start| kept.contains(start));
        let first = starts.next().map_or(0, |start| start - kept.start + 1);
        let count = starts.count() + usize::from(first > 0);
        let [.., high, low] = first.to_be_bytes();
        [&[number, count as u8, high, low], sound].concat()
    }
}

const OTHER_SOUND: TrackKind = TrackKind::Audio {
    codec: AudioCodec::Other,
    sample_rate: 0,
    channels: 0,
};

/// Whether a packet of an unknown kind is a chain of whole frames too long for chance.
pub(super) fn is_mpeg_sound(data: &[u8]) -> bool {
    const LEAST_FRAMES: usize = 3;
    Frames::of(&OTHER_SOUND, data, None).is_some_and(|frames| {
        let has_header = |start: &&usize| data.len() - **start >= LONGEST_HEADER;
        frames.starts.first() == Some(&0) && frames.starts.iter().filter(has_header).count() >= LEAST_FRAMES
    })
}

/// Number of the stream, count of frames and place of the first one.
const DVD_HEADER: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;

    fn find(codec: AudioCodec, data: &[u8]) -> Option<Frames> {
        let kind = TrackKind::Audio {
            codec,
            sample_rate: 0,
            channels: 0,
        };
        Frames::of(&kind, data, None)
    }

    #[test]
    fn a_lone_header_has_to_look_like_the_others() {
        let known = find(AudioCodec::Other, &LAYER_2.repeat(2)).unwrap().first;
        let data = [&[7; 50][..], &LAYER_2[..60]].concat();
        assert!(find(AudioCodec::Other, &data).is_none());
        let start = |known| Some(Frames::of(&OTHER_SOUND, &data, Some(known))?.first_start());
        assert_eq!(start(known), Some(50));
        assert_eq!(start(Frame { rate: 44_100, ..known }), None);
    }

    #[test]
    fn headers_by_chance_do_not_hide_the_frames() {
        const TAIL: usize = 40;
        let mut data = [&[7; TAIL][..], &LAYER_2.repeat(4)].concat();
        for by_chance in [5, 5 + LAYER_2.len()] {
            data[by_chance..by_chance + 3].copy_from_slice(&LAYER_2[..3]);
        }
        let frames = find(AudioCodec::Other, &data).unwrap();
        assert_eq!((frames.first_start(), frames.starts.len()), (TAIL, 4));
    }

    /// 32 kbit/s at 48 kHz.
    const LAYER_2: [u8; 96] = {
        let mut frame = [0; 96];
        (frame[0], frame[1], frame[2]) = (0xFF, 0xFD, 0x14);
        frame
    };

    #[test]
    fn only_a_chain_of_frames_is_taken_for_sound() {
        let chain = [LAYER_2; 3].concat();
        assert!(is_mpeg_sound(&chain));
        assert!(!is_mpeg_sound(&chain[..2 * LAYER_2.len()]));
        assert!(!is_mpeg_sound(&[&[7; 10], &chain[..]].concat()));
        assert!(!is_mpeg_sound(&[0xFF; 400]));
    }

    #[test]
    fn a_cut_gives_every_frame_to_one_side() {
        const TICKS: i64 = 2160;
        let tail = [7; 10];
        let data = [&tail[..], &LAYER_2, &LAYER_2, &LAYER_2, &LAYER_2[..20]].concat();
        let frames = find(AudioCodec::Other, &data).unwrap();
        assert_eq!(frames.duration(), 4 * TICKS);
        assert_eq!(frames.trim((0, 0), data.len(), false), (0..data.len(), 0));
        assert_eq!(frames.trim((0, 0), data.len(), true), (tail.len()..data.len(), 0));
        for cut in 0..=4 * TICKS {
            let (before, start) = frames.trim((0, 4 * TICKS - cut), data.len(), false);
            let (after, later) = frames.trim((cut, 0), data.len(), false);
            assert_eq!(start, 0);
            assert!(
                before.end == after.start || after.start == 0 && before.end == tail.len(),
                "{cut}"
            );
            assert!((later - cut).abs() <= TICKS / 2, "{cut}");
        }
    }

    #[test]
    fn packets_of_a_dvd_count_what_is_left() {
        // 32 kbit/s at 48 kHz: 64 words
        const BYTES: usize = 128;
        const AC3: [u8; 7] = [0x0B, 0x77, 0, 0, 0, 8 << 3, 0];
        let frame = [&AC3[..], &[0; BYTES - AC3.len()]].concat();
        let data = [&[0x80, 2, 0, 11], &[7; 10][..], &frame, &frame].concat();
        let frames = find(AudioCodec::Ac3Dvd, &data).unwrap();
        let second = frames.starts[1];
        assert_eq!(frames.piece(&data, 0..data.len()), data);
        assert_eq!(
            frames.piece(&data, second..data.len()),
            [&[0x80, 1, 0, 1], &frame[..]].concat()
        );
        assert_eq!(
            frames.piece(&data, 0..frames.starts[0]),
            [&[0x80, 0, 0, 0], &[7; 10][..]].concat()
        );
        assert!(frames.piece(&data, second..second).is_empty());
    }

    #[test]
    fn other_data_has_no_frames() {
        assert!(find(AudioCodec::Other, &[0xFF; 3000]).is_none());
        assert!(find(AudioCodec::AacStream, &LAYER_2).is_none());
        assert!(find(AudioCodec::Other, &[]).is_none());
        assert!(find(AudioCodec::Other, &[&LAYER_2[..], &LAYER_2, &[1; 40]].concat()).is_none());
    }
}
