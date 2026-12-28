//! Opus in MPEG-TS: every packet has a header of its own, and a descriptor stands in for `OpusHead`.

use alloc::{borrow::Cow, boxed::Box, vec::Vec};

use super::clock::Clock;
use crate::{
    codecs::opus::{Head, SAMPLE_RATE, duration},
    containers::{ContainerFormat, Demuxer},
    control::{Cancel, Stage},
    error::{Error, Result},
    input::{Input, ToldTime},
    media::{Codec, Packet, TimeBase, Track, TrackLabel, Trim},
    problem::{Problem, Problems},
    samples::SampleFormat,
};

const TRACK_ID: u32 = 0;
/// All bits of the first byte and three of the second one are the same in all headers.
const SYNC: [u8; 2] = [0x7f, 0xe0];
/// Header of a packet that is longer than any real one: the mark, a size for some seconds of sound and the numbers of samples.
const MOST_HEADER_BYTES: usize = 1 << 9;
const SEARCH_BYTES: usize = 1 << 16;
/// Flags in the second byte of a header: the numbers of samples at both ends that are not to be played follow.
const HAS_START: u8 = 0x10;
const HAS_END: u8 = 0x08;
const TRIM_BITS: u16 = 0x1fff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    bytes: usize,
    /// Of the packet behind it.
    packet_bytes: usize,
    trim_start: u16,
    trim_end: u16,
}

impl Header {
    fn parse(data: &[u8]) -> Option<Self> {
        const HAS_EXTENSION: u8 = 0x04;
        let (&[first, flags], mut rest) = data.split_first_chunk::<2>()?;
        if first != SYNC[0] || flags & SYNC[1] != SYNC[1] {
            return None;
        }
        let mut packet_bytes = 0;
        loop {
            let (&more, behind) = rest.split_first()?;
            rest = behind;
            packet_bytes += usize::from(more);
            if more < u8::MAX {
                break;
            }
        }
        let mut trim = |flag: u8| {
            if flags & flag == 0 {
                return Some(0);
            }
            let (&samples, behind) = rest.split_first_chunk()?;
            rest = behind;
            Some(u16::from_be_bytes(samples) & TRIM_BITS)
        };
        let (trim_start, trim_end) = (trim(HAS_START)?, trim(HAS_END)?);
        if flags & HAS_EXTENSION != 0 {
            let (&len, behind) = rest.split_first()?;
            rest = behind.get(usize::from(len)..)?;
        }
        (packet_bytes > 0).then_some(Self {
            bytes: data.len() - rest.len(),
            packet_bytes,
            trim_start,
            trim_end,
        })
    }
}

/// A packet behind a header that tells its length and how many of its samples are not to be played.
#[cfg(feature = "repair")]
pub(super) fn with_header(packet: &[u8], (trim_start, trim_end): (u32, u32)) -> Vec<u8> {
    let trims = [(HAS_START, trim_start), (HAS_END, trim_end)].map(|(flag, samples)| {
        let samples = u16::try_from(samples).unwrap_or(u16::MAX).min(TRIM_BITS);
        (flag, samples)
    });
    let used = || trims.iter().filter(|(_, samples)| *samples > 0);
    let [first, second] = SYNC;
    let full = packet.len() / usize::from(u8::MAX);
    let mut new = Vec::with_capacity(packet.len() + full + 7);
    new.extend([first, used().fold(second, |flags, (flag, _)| flags | flag)]);
    new.resize(new.len() + full, u8::MAX);
    new.push((packet.len() % usize::from(u8::MAX)) as u8);
    for (_, samples) in used() {
        new.extend(samples.to_be_bytes());
    }
    new.extend_from_slice(packet);
    new
}

/// Samples of a packet with its header.
#[cfg(feature = "repair")]
pub(super) fn samples_of(data: &[u8]) -> Option<u32> {
    let header = Header::parse(data)?;
    duration(data.get(header.bytes..)?)
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    /// Of the packet itself.
    offset: u64,
    bytes: u32,
    /// In samples from the start of the first packet.
    start: u64,
    samples: u32,
    trim: Trim,
    is_behind_loss: bool,
}

impl Entry {
    const fn end(&self) -> u64 {
        self.offset + self.bytes as u64
    }
}

/// The header at a place, and the packet behind it.
fn entry_at(input: &mut Input<'_>, offset: u64) -> Result<Option<Entry>> {
    const BYTES_WITH_DURATION: usize = 2;
    let data = input.up_to(offset, MOST_HEADER_BYTES)?;
    let Some(header) = Header::parse(data) else {
        return Ok(None);
    };
    let start = data.get(header.bytes..).unwrap_or_default();
    let start = start
        .get(..header.packet_bytes.min(BYTES_WITH_DURATION))
        .unwrap_or(start);
    Ok(duration(start).map(|samples| Entry {
        offset: offset + header.bytes as u64,
        bytes: header.packet_bytes as u32,
        start: 0,
        samples,
        trim: Trim {
            start: u32::from(header.trim_start).min(samples),
            end: u32::from(header.trim_end).min(samples),
        },
        is_behind_loss: false,
    }))
}

/// The next packet that another one or the end of the stream follows.
fn find(input: &mut Input<'_>, mut offset: u64) -> Result<Option<Entry>> {
    loop {
        let data = input.up_to(offset, SEARCH_BYTES)?;
        let len = data.len();
        let places: Vec<_> = memchr::memchr_iter(SYNC[0], data)
            .filter(|&place| data.get(place + 1).is_some_and(|flags| flags & SYNC[1] == SYNC[1]))
            .map(|place| offset + place as u64)
            .collect();
        for place in places {
            if let Some(entry) = entry_at(input, place)?
                && (entry.end() == input.size() || entry_at(input, entry.end())?.is_some())
            {
                return Ok(Some(entry));
            }
        }
        if len < SEARCH_BYTES {
            return Ok(None);
        }
        offset += (len - 1) as u64;
    }
}

/// Walks over the whole stream, which may begin inside of a packet.
fn walk(input: &mut Input<'_>, problems: &mut Problems) -> Result<Vec<Entry>> {
    let size = input.size();
    let mut entries = Vec::new();
    let mut next = find(input, 0)?;
    while let Some(entry) = next {
        input.control().report_in(Stage::Opening, entry.offset, size);
        let end = entry.end();
        if end > size {
            if !input.ends_anywhere {
                let error = Error::truncated("the last packet of Opus is not complete", size);
                problems.push(Problem::of_container(&error));
            }
            break;
        }
        entries.push(entry);
        if end == size {
            break;
        }
        next = entry_at(input, end)?;
        if next.is_none() {
            let error = Error::damaged("no packet of Opus where one should be", end);
            problems.push(Problem::of_container(&error));
            next = find(input, end)?.map(|next| Entry {
                is_behind_loss: true,
                ..next
            });
        }
    }
    Ok(entries)
}

/// Gives every packet its time. Those that the container tells show how much was lost.
fn set_times(entries: &mut [Entry], told_times: &[ToldTime], cancel: &Cancel) -> Result<()> {
    let mut clock = Clock::new(told_times, SAMPLE_RATE);
    for (index, entry) in entries.iter_mut().enumerate() {
        cancel.check_step(index)?;
        entry.start = clock.start_of(entry.offset, entry.samples, entry.is_behind_loss);
    }
    Ok(())
}

/// Takes the samples at the start that are not to be played out of their packets, of which there may be several.
fn take_skip(entries: &mut [Entry]) -> u16 {
    let mut skip = 0_u16;
    for entry in entries {
        let Some(sum) = u16::try_from(entry.trim.start)
            .ok()
            .and_then(|samples| skip.checked_add(samples))
        else {
            break;
        };
        skip = sum;
        if core::mem::take(&mut entry.trim.start) < entry.samples {
            break;
        }
    }
    skip
}

/// `OpusHead` for a number that the descriptor tells: up to 8 channels in the order of Vorbis. `None` for the other forms.
fn head_of(channels: u8, skip: u16) -> Option<Vec<u8>> {
    /// Streams, those of them with two channels, and the place of each channel, from RFC 7845.
    const LAYOUTS: [&[u8]; 8] = [
        &[1, 0, 0],
        &[1, 1, 0, 1],
        &[2, 1, 0, 2, 1],
        &[2, 2, 0, 1, 2, 3],
        &[3, 2, 0, 4, 1, 2, 3],
        &[4, 2, 0, 4, 1, 2, 3, 5],
        &[4, 3, 0, 4, 1, 2, 3, 5, 6],
        &[5, 3, 0, 6, 1, 2, 3, 4, 5, 7],
    ];
    const VERSION: u8 = 1;
    let layout = LAYOUTS.get(usize::from(channels).checked_sub(1)?)?;
    let family = u8::from(channels > 2);
    let mut head = [&b"OpusHead"[..], &[VERSION, channels]].concat();
    head.extend(skip.to_le_bytes());
    head.extend(SAMPLE_RATE.to_le_bytes());
    // No gain.
    head.extend([0, 0, family]);
    if family > 0 {
        head.extend_from_slice(layout);
    }
    Some(head)
}

struct OpusDemuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    entries: Vec<Entry>,
    /// Samples at the start that are not to be played.
    skip: u16,
    next: usize,
    problems: Problems,
}

/// `channels` is what the descriptor tells about them.
pub(in crate::containers) fn open(mut input: Input<'_>, channels: u8) -> Result<Box<dyn Demuxer + '_>> {
    let mut problems = Problems::default();
    let mut entries = walk(&mut input, &mut problems)?;
    set_times(&mut entries, &input.told_times, &input.control().cancel)?;
    if entries.is_empty() {
        return Err(Error::damaged("no packet of Opus was found", 0));
    }
    let skip = take_skip(&mut entries);
    let head = head_of(channels, skip).ok_or_else(|| Error::unsupported("Opus in MPEG-TS with unusual channels"))?;
    let layout = Head::parse(&head).map_err(Error::unsupported)?.layout();
    let last = entries
        .last()
        .map_or(0, |last| last.start + u64::from(last.samples - last.trim.end));
    let track = Track {
        id: TRACK_ID,
        codec: Codec::Opus,
        sample_rate: SAMPLE_RATE,
        channels: layout,
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(SAMPLE_RATE),
        samples: Some(last.saturating_sub(skip.into())),
        label: TrackLabel::NONE,
        coded_bytes: Some(entries.iter().map(|entry| u64::from(entry.bytes)).sum()),
        codec_config: head,
    };
    Ok(Box::new(OpusDemuxer {
        input,
        tracks: [track],
        entries,
        skip,
        next: 0,
        problems,
    }))
}

impl Demuxer for OpusDemuxer<'_> {
    /// The container around it has the name that counts.
    fn format(&self) -> ContainerFormat {
        ContainerFormat::MpegTs
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let Some(&entry) = self.entries.get(self.next) else {
            return Ok(None);
        };
        self.next += 1;
        let data = self
            .input
            .exactly(entry.offset, entry.bytes as usize, "a packet of Opus")?;
        Ok(Some(Packet {
            track: TRACK_ID,
            offset: entry.offset,
            time: Some(entry.start.cast_signed().saturating_sub(self.skip.into())),
            duration: Some(entry.samples.into()),
            trim: entry.trim,
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let sample = u64::try_from(time.saturating_add(self.skip.into())).unwrap_or(0);
        let behind = self.entries.partition_point(|entry| entry.start <= sample);
        self.next = behind.saturating_sub(1);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_tell_the_length_and_what_is_not_played() {
        // From a file that ffmpeg wrote.
        let first = Header::parse(&[0x7f, 0xf0, 0xff, 0x34, 0x01, 0x38, 0xf8]).unwrap();
        assert_eq!((first.bytes, first.packet_bytes), (6, 307));
        assert_eq!((first.trim_start, first.trim_end), (312, 0));
        let last = Header::parse(&[0x7f, 0xe8, 0xff, 0x3f, 0x02, 0x88, 0xf8]).unwrap();
        assert_eq!((last.bytes, last.packet_bytes, last.trim_end), (6, 318, 648));
        let extended = Header::parse(&[0x7f, 0xe4, 5, 2, 0, 0, 0xf8]).unwrap();
        assert_eq!(extended.bytes, 6);
        for broken in [
            &[0x7f, 0xc0, 5][..],
            &[0x7f, 0xe0, 0],
            &[0x7f, 0xe0, 0xff],
            &[0x7f, 0xf0, 5, 1],
            &[],
        ] {
            assert_eq!(Header::parse(broken), None);
        }
    }

    #[cfg(feature = "repair")]
    #[test]
    fn new_headers_can_be_read() {
        // Two frames of 10 ms, whose first byte tells it.
        for (len, start, end) in [(2, 0, 0), (254, 960, 0), (255, 0, 1), (256, 312, 648), (1275, 9000, 0)] {
            let packet = vec![0xf1; len];
            let data = with_header(&packet, (start, end));
            let header = Header::parse(&data).unwrap();
            assert_eq!(&data[header.bytes..], packet);
            assert_eq!(header.packet_bytes, len);
            let trims = (u32::from(header.trim_start), u32::from(header.trim_end));
            assert_eq!(trims, (start.min(0x1fff), end));
            assert_eq!(samples_of(&data), Some(960));
        }
    }

    #[test]
    fn the_start_may_hide_several_packets() {
        let entry = |start| Entry {
            offset: 0,
            bytes: 10,
            start: 0,
            samples: 960,
            trim: Trim { start, end: 0 },
            is_behind_loss: false,
        };
        let mut entries = [entry(960), entry(960), entry(100), entry(7)];
        assert_eq!(take_skip(&mut entries), 2020);
        assert_eq!(entries.map(|entry| entry.trim.start), [0, 0, 0, 7]);
        assert_eq!(take_skip(&mut [entry(312), entry(960)]), 312);
    }

    #[test]
    fn every_number_of_channels_has_a_header() {
        for channels in 1..=8 {
            let head = Head::parse(&head_of(channels, 312).unwrap()).unwrap();
            assert_eq!((head.channels, head.skip), (channels, 312));
        }
        assert_eq!(head_of(0, 0), None);
        assert_eq!(head_of(9, 0), None);
    }

    #[test]
    fn lost_packets_leave_a_gap() {
        let entry = |offset| Entry {
            offset,
            bytes: 10,
            start: 0,
            samples: 960,
            trim: Trim::default(),
            is_behind_loss: false,
        };
        let told = |place, time, is_behind_loss| ToldTime {
            place,
            time,
            is_behind_loss,
            bytes_per_second: 0,
        };
        let mut entries = [entry(2), entry(12), entry(22)];
        // 20 ms are 1800 ticks.
        let times = [
            told(0, 1000, false),
            told(10, 1000 + 3 * 1800, true),
            told(20, 0, false),
        ];
        set_times(&mut entries, &times, &Cancel::default()).unwrap();
        assert_eq!(entries.map(|entry| entry.start), [0, 3 * 960, 4 * 960]);
    }
}
