//! Puts the frames of sound together from packets that are cut anywhere.

use crate::codecs::sound::{
    dts::dts_frame,
    headers::{Frame, LONGEST_HEADER, ac3_frame, adts_frame, mpeg_frame},
    vorbis,
};

/// Reads the header at the start of the data.
type HeaderParser = fn(&[u8]) -> Option<Frame>;

/// How the samples of a packet are counted.
#[derive(Debug, Clone, Copy)]
pub(super) enum Samples {
    Unknown,
    Fixed(u32),
    Opus,
    /// With the size of the block before.
    Vorbis(vorbis::Blocks, Option<u32>),
    /// So many bytes are one.
    Blocks(usize),
}

impl Samples {
    /// `time` is where the packet begins, if that is known.
    pub(super) fn of(&mut self, packet: &[u8], time: Option<i64>) -> Option<u32> {
        match self {
            Self::Unknown => None,
            Self::Fixed(count) => Some(*count),
            Self::Opus => opus_samples(packet),
            Self::Vorbis(blocks, before) => {
                let Some(size) = blocks.size(packet) else {
                    return Some(0);
                };
                match before.replace(size) {
                    Some(before) => Some((before + size) / 4),
                    // the first block of a stream has none before it to overlap with
                    None if time == Some(0) => Some(0),
                    None => Some(size / 2),
                }
            }
            Self::Blocks(size) => u32::try_from(packet.len() / (*size).max(1)).ok(),
        }
    }
}

/// At 48 kHz, from the first two bytes: RFC 6716 sections 3.1 and 3.2.
fn opus_samples(packet: &[u8]) -> Option<u32> {
    const SILK: [u32; 4] = [480, 960, 1920, 2880];
    const HYBRID: [u32; 4] = [480, 960, 480, 960];
    const CELT: [u32; 4] = [120, 240, 480, 960];
    const FIRST_HYBRID: u8 = 12;
    const FIRST_CELT: u8 = 16;
    let first = *packet.first()?;
    let sizes = match first >> 3 {
        ..FIRST_HYBRID => SILK,
        FIRST_HYBRID..FIRST_CELT => HYBRID,
        _ => CELT,
    };
    let frames = match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1)? & 0x3F,
    };
    Some(sizes.get(usize::from(first >> 3 & 3))? * u32::from(frames))
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Framing {
    /// Every packet is one.
    Packets(Samples),
    Frames {
        parser: HeaderParser,
        /// Bytes in front of each packet that do not belong to the sound.
        skipped: usize,
        /// Frames of the new file have no header.
        without_header: bool,
    },
}

impl Framing {
    /// The number of the stream, the count of frames and the place of the first one.
    const DVD_HEADER: usize = 4;
    pub(super) const MPEG: Self = Self::plain(mpeg_frame);
    pub(super) const AC3: Self = Self::plain(ac3_frame);
    pub(super) const ADTS: Self = Self::Frames {
        parser: adts_frame,
        skipped: 0,
        without_header: true,
    };
    pub(super) const DTS: Self = Self::plain(dts_frame);
    pub(super) const DVD_AC3: Self = Self::of_dvd(ac3_frame);
    pub(super) const DVD_DTS: Self = Self::of_dvd(dts_frame);

    const fn of_dvd(parser: HeaderParser) -> Self {
        Self::Frames {
            parser,
            skipped: Self::DVD_HEADER,
            without_header: false,
        }
    }

    const fn plain(parser: HeaderParser) -> Self {
        Self::Frames {
            parser,
            skipped: 0,
            without_header: false,
        }
    }

    pub(super) fn parse(self, data: &[u8]) -> Option<Frame> {
        match self {
            Self::Packets(_) => None,
            Self::Frames { parser, .. } => parser(data),
        }
    }
}

/// Counts samples, as the times of packets are rounded and frames begin anywhere in them.
#[derive(Debug, Clone)]
pub(super) struct Clock {
    /// Of a frame.
    samples: u32,
    next: Option<i64>,
}

impl Clock {
    pub(super) const fn new(samples: u32) -> Self {
        Self { samples, next: None }
    }

    /// Where the next frame begins if nothing is missing.
    pub(super) const fn expected(&self) -> Option<i64> {
        self.next
    }

    /// The next time that the file tells is taken as it is.
    pub(super) const fn forget(&mut self) {
        self.next = None;
    }

    /// The time of the next frame, for which the file tells `told`.
    pub(super) fn tick(&mut self, told: Option<i64>, samples: Option<u32>) -> i64 {
        /// Further apart something is missing in between.
        const LARGEST_ERROR: f64 = 1.5;
        self.samples = samples.unwrap_or(self.samples);
        let allowed = (f64::from(self.samples) * LARGEST_ERROR) as u64;
        let counted = self
            .next
            .filter(|&next| told.is_none_or(|told| told.abs_diff(next) <= allowed));
        let time = counted.or(told).unwrap_or(0);
        self.next = Some(time.saturating_add(self.samples.into()));
        time
    }
}

/// What is known about the bytes from a place on.
#[derive(Debug, Clone, Copy)]
struct Mark {
    at: usize,
    told: Option<i64>,
    /// Frames whose middle is outside of it are not wanted.
    wanted: (i64, i64),
    is_spliced: bool,
}

/// A packet with its time in samples.
pub(super) struct Piece<'p> {
    pub(super) data: &'p [u8],
    pub(super) time: Option<i64>,
    pub(super) wanted: (i64, i64),
    /// The time does not follow from that of the packet before.
    pub(super) is_spliced: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Framer {
    framing: Framing,
    /// Samples a second that the times count.
    rate: u32,
    clock: Clock,
    /// The end of the packets before, from the start of a frame on.
    rest: Vec<u8>,
    marks: Vec<Mark>,
    /// Bytes so far that are not part of a frame.
    pub(super) skipped: usize,
}

impl Framer {
    pub(super) const fn new(framing: Framing, rate: u32) -> Self {
        Self {
            framing,
            rate,
            clock: Clock::new(0),
            rest: Vec::new(),
            marks: Vec::new(),
            skipped: 0,
        }
    }

    /// Returns the frames that are complete with this packet, and their times.
    pub(super) fn add(&mut self, piece: &Piece<'_>) -> Vec<(i64, Vec<u8>)> {
        let Framing::Frames {
            parser,
            skipped,
            without_header,
        } = self.framing
        else {
            return Vec::new();
        };
        let mut data = std::mem::take(&mut self.rest);
        self.marks.push(Mark {
            at: data.len(),
            told: piece.time,
            wanted: piece.wanted,
            is_spliced: piece.is_spliced,
        });
        data.extend_from_slice(piece.data.get(skipped..).unwrap_or_default());
        let mut frames = Vec::new();
        let mut at = 0;
        while let Some(rest) = data.get(at..).filter(|rest| rest.len() >= LONGEST_HEADER) {
            let Some(header) = parser(rest) else {
                at += 1;
                self.skipped += 1;
                continue;
            };
            let Some((frame, next)) = rest.split_at_checked(header.bytes) else {
                break;
            };
            // a frame that ends with the packet is in place, others need the next header as a witness
            if !next.is_empty() && next.len() < LONGEST_HEADER {
                break;
            }
            if !next.is_empty() && parser(next).is_none() {
                at += 1;
                self.skipped += 1;
                continue;
            }
            let time = self.time_of(at, &header);
            let mark = self.marks.first();
            let middle = time.saturating_add(i64::from(header.samples) / 2);
            if mark.is_none_or(|mark| middle >= mark.wanted.0 && middle < mark.wanted.1) {
                let start = if without_header { header_size(frame) } else { 0 };
                frames.push((time, frame.get(start..).unwrap_or_default().to_vec()));
            }
            at += header.bytes;
        }
        data.drain(..at.min(data.len()));
        for mark in &mut self.marks {
            mark.at = mark.at.saturating_sub(at);
        }
        self.rest = data;
        frames
    }

    /// The time of a packet is that of the first frame that begins in it.
    fn time_of(&mut self, at: usize, header: &Frame) -> i64 {
        let begun = self.marks.partition_point(|mark| mark.at <= at);
        let mut told = None;
        if let Some(last) = begun.checked_sub(1)
            && let Some(mark) = self.marks.get_mut(last)
        {
            told = mark.told.take();
            if std::mem::take(&mut mark.is_spliced) && told.is_some() {
                self.clock.forget();
            }
            self.marks.drain(..last);
        }
        let samples = u64::from(header.samples) * u64::from(self.rate) / u64::from(header.rate.max(1));
        self.clock.tick(told, u32::try_from(samples).ok())
    }

    /// Frames as they are in the file.
    pub(super) fn whole_frames(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        if let Framing::Frames { without_header, .. } = &mut self.framing {
            *without_header = false;
        }
        let frames = self.add(&Piece {
            data,
            time: None,
            wanted: (i64::MIN, i64::MAX),
            is_spliced: false,
        });
        frames.into_iter().map(|(_, frame)| frame).collect()
    }
}

/// Of an ADTS frame, whose second byte tells whether a checksum follows.
fn header_size(frame: &[u8]) -> usize {
    const CHECKSUM: usize = 2;
    let has_no_checksum = frame.get(1).is_some_and(|flags| flags & 1 == 1);
    LONGEST_HEADER + if has_no_checksum { 0 } else { CHECKSUM }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLES: i64 = 1024;
    /// A frame of 14 bytes with one silent channel at 44100 Hz.
    const FRAME: [u8; 14] = [0xFF, 0xF1, 0x50, 0x40, 0x01, 0xDF, 0xFC, 0, 0, 0, 0b111, 0, 0, 0];

    #[test]
    fn frames_come_whole_whatever_the_packets_are() {
        const COUNT: usize = 5;
        let data = FRAME.repeat(COUNT);
        for size in 1..=data.len() {
            let mut framer = Framer::new(Framing::ADTS, 44_100);
            let mut frames = Vec::new();
            for (index, data) in data.chunks(size).enumerate() {
                let begun = (index * size).div_ceil(FRAME.len()) as i64;
                frames.extend(framer.add(&Piece {
                    data,
                    time: Some(begun * SAMPLES),
                    wanted: (i64::MIN, i64::MAX),
                    is_spliced: false,
                }));
            }
            let times: Vec<_> = frames.iter().map(|(time, _)| time / SAMPLES).collect();
            assert_eq!(times, [0, 1, 2, 3, 4], "{size}");
            assert!(frames.iter().all(|(_, frame)| frame == &FRAME[7..]), "{size}");
        }
    }

    #[test]
    fn only_what_is_wanted_comes_out() {
        let mut framer = Framer::new(Framing::ADTS, 44_100);
        let frames = framer.add(&Piece {
            data: &FRAME.repeat(5),
            time: Some(0),
            wanted: (SAMPLES, 3 * SAMPLES),
            is_spliced: false,
        });
        let times: Vec<_> = frames.iter().map(|(time, _)| time / SAMPLES).collect();
        assert_eq!(times, [1, 2]);
    }

    #[test]
    fn samples_of_opus() {
        assert_eq!(opus_samples(&[0x78]), Some(960));
        assert_eq!(opus_samples(&[0xFC]), Some(960));
        assert_eq!(opus_samples(&[0x19]), Some(5760));
        assert_eq!(opus_samples(&[0x83, 0x86]), Some(720));
        assert_eq!(opus_samples(&[0x83]), None);
        assert_eq!(opus_samples(&[]), None);
    }

    #[test]
    fn a_gap_moves_the_clock_but_rounding_does_not() {
        let mut clock = Clock::new(1024);
        assert_eq!(clock.tick(Some(7), None), 7);
        assert_eq!(clock.tick(Some(1000), None), 1031);
        assert_eq!(clock.tick(None, None), 2055);
        assert_eq!(clock.tick(Some(90_000), None), 90_000);
        clock.forget();
        assert_eq!(clock.tick(Some(90_500), None), 90_500);
    }
}
