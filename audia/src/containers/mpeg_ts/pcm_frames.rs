//! PCM in MPEG-TS: every unit is a frame with a header of four bytes, which tells its length and the same format again and again.

use alloc::{borrow::Cow, boxed::Box, format, sync::Arc, vec::Vec};
use core::fmt::Debug;

use super::clock::Clock;
use crate::{
    containers::{ContainerFormat, Demuxer},
    control::Stage,
    error::{Error, Result},
    input::{Input, ToldTime},
    media::{Codec, Endian, Packet, PcmEncoding, PcmLayout, TimeBase, Track, TrackLabel, Trim},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const TRACK_ID: u32 = 0;
pub(super) const HEADER_BYTES: usize = 4;
const SEARCH_BYTES: usize = 1 << 16;

/// What the last two bytes of a header tell, the same in all frames of a stream.
pub(crate) trait FrameFormat: Debug + Copy + PartialEq + Send {
    /// Zeros are a good end of a header, so in quiet sound only the start of a unit is known to be one.
    const IS_LIKE_SILENCE: bool;
    /// Frames at the start of a stream for [`Self::look_at`].
    const LOOK_FRAMES: usize = 0;

    fn parse(mark: [u8; 2]) -> Option<Self>;

    fn channels(self) -> Channels;

    fn sample_rate(self) -> u32;

    fn bits(self) -> u8;

    /// Of one sample of all channels.
    fn group_bytes(self) -> usize;

    /// The samples of a frame in the usual form.
    fn unpack(self, frame: &[u8]) -> Vec<u8>;

    /// Appends the samples of a packet in the form of a frame. `position` counts those of one channel before it.
    #[cfg(all(feature = "repair", feature = "pcm"))]
    fn pack(self, packet: &[u8], position: u64, frame: &mut Vec<u8>);

    /// The name of what the first packets of a stream hold when that is no PCM.
    fn other_sound(self, _packets: &[Vec<u8>]) -> Option<&'static str> {
        None
    }

    fn layout(self) -> PcmLayout {
        PcmLayout {
            encoding: PcmEncoding::Signed,
            endian: Endian::Big,
            bytes: self.bits().div_ceil(8),
            bits: self.bits(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Header<F> {
    /// Of the sound behind it.
    bytes: u16,
    samples: u32,
    format: F,
}

impl<F: FrameFormat> Header<F> {
    fn parse(data: &[u8]) -> Option<Self> {
        let &[high, low, first, second] = data.first_chunk::<HEADER_BYTES>()?;
        let bytes = u16::from_be_bytes([high, low]);
        let format = F::parse([first, second])?;
        let group_bytes = format.group_bytes();
        (bytes > 0 && usize::from(bytes).is_multiple_of(group_bytes)).then(|| Self {
            bytes,
            samples: (usize::from(bytes) / group_bytes) as u32,
            format,
        })
    }
}

/// Samples of one channel in a frame with its header, and their rate.
#[cfg(feature = "repair")]
pub(super) fn length_of<F: FrameFormat>(frame: &[u8]) -> Option<(u64, u32)> {
    let header = Header::<F>::parse(frame)?;
    Some((header.samples.into(), header.format.sample_rate()))
}

/// Makes frames of the packets of one track again.
#[cfg(all(feature = "repair", feature = "pcm"))]
pub(crate) struct FrameWriter<F> {
    /// The end of every header.
    mark: [u8; 2],
    format: F,
    /// Samples of one channel so far.
    position: u64,
}

#[cfg(all(feature = "repair", feature = "pcm"))]
impl<F: FrameFormat> FrameWriter<F> {
    /// `None` for tracks that no header can describe.
    pub(super) fn new(track: &Track) -> Option<Self> {
        let is_that = |format: &F| {
            format.channels() == track.channels
                && format.sample_rate() == track.sample_rate
                && track.codec == Codec::Pcm(format.layout())
        };
        (0..=u16::MAX).map(u16::to_be_bytes).find_map(|mark| {
            let format = F::parse(mark).filter(is_that)?;
            Some(Self {
                mark,
                format,
                position: 0,
            })
        })
    }

    pub(super) fn frame(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let sample_bytes = usize::from(self.format.layout().bytes);
        let samples = packet.len() / (usize::from(self.format.channels().count()) * sample_bytes);
        let bytes = samples * self.format.group_bytes();
        let size =
            u16::try_from(bytes).map_err(|_| Error::unsupported("a longer frame of PCM than its header can tell"))?;
        let mut frame = Vec::with_capacity(HEADER_BYTES + bytes);
        frame.extend(size.to_be_bytes());
        frame.extend(self.mark);
        self.format.pack(packet, self.position, &mut frame);
        self.position += samples as u64;
        Ok(frame)
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry<F> {
    /// Of the header.
    offset: u64,
    header: Header<F>,
    is_behind_loss: bool,
}

impl<F> Entry<F> {
    const fn sound_offset(&self) -> u64 {
        self.offset + HEADER_BYTES as u64
    }

    const fn end(&self) -> u64 {
        self.offset + (HEADER_BYTES + self.header.bytes as usize) as u64
    }
}

fn entry_at<F: FrameFormat>(input: &mut Input<'_>, offset: u64) -> Result<Option<Entry<F>>> {
    let header = Header::parse(input.up_to(offset, HEADER_BYTES)?);
    Ok(header.map(|header| Entry {
        offset,
        header,
        is_behind_loss: false,
    }))
}

/// Whether a header may stand at a place.
fn may_begin<F: FrameFormat>(units: &[ToldTime], place: u64) -> bool {
    !F::IS_LIKE_SILENCE || units.is_empty() || units.binary_search_by_key(&place, |unit| unit.place).is_ok()
}

/// Whether another frame of the same format or the end of the stream follows.
fn is_followed<F: FrameFormat>(input: &mut Input<'_>, entry: &Entry<F>) -> Result<bool> {
    let end = entry.end();
    Ok(end == input.size() || entry_at::<F>(input, end)?.is_some_and(|next| next.header.format == entry.header.format))
}

/// The next frame that is followed by another one, of a known format when there is one.
fn find<F: FrameFormat>(input: &mut Input<'_>, mut offset: u64, format: Option<F>) -> Result<Option<Entry<F>>> {
    let units = Arc::clone(&input.told_times);
    loop {
        let data = input.up_to(offset, SEARCH_BYTES)?;
        let len = data.len();
        let places: Vec<_> = data
            .windows(HEADER_BYTES)
            .enumerate()
            .filter(|(_, bytes)| {
                Header::<F>::parse(bytes).is_some_and(|header| format.is_none_or(|format| format == header.format))
            })
            .map(|(place, _)| offset + place as u64)
            .filter(|&place| may_begin::<F>(&units, place))
            .collect();
        for place in places {
            if let Some(entry) = entry_at(input, place)?
                && is_followed(input, &entry)?
            {
                return Ok(Some(entry));
            }
        }
        if len < SEARCH_BYTES {
            return Ok(None);
        }
        offset += (len + 1 - HEADER_BYTES) as u64;
    }
}

/// Walks over the whole stream, which may begin inside of a frame.
fn walk<F: FrameFormat>(input: &mut Input<'_>, problems: &mut Problems) -> Result<Vec<Entry<F>>> {
    let size = input.size();
    let mut entries = Vec::new();
    let Some(mut entry) = find(input, 0, None)? else {
        return Ok(entries);
    };
    let format = entry.header.format;
    loop {
        input.control().report_in(Stage::Opening, entry.offset, size);
        let end = entry.end();
        if end > size {
            if !input.ends_anywhere {
                let error = Error::truncated("the last frame of PCM is not complete", size);
                problems.push(Problem::of_container(&error));
            }
            break;
        }
        if end == size {
            entries.push(entry);
            break;
        }
        let next = entry_at(input, end)?;
        if let Some(next) = next.filter(|next| next.header.format == format) {
            entries.push(entry);
            entry = next;
            continue;
        }
        if size - end < HEADER_BYTES as u64 {
            entries.push(entry);
            if !input.ends_anywhere {
                let error = Error::truncated("the last frame of PCM is not complete", size);
                problems.push(Problem::of_container(&error));
            }
            break;
        }
        if let Some(next) = next
            && may_begin::<F>(&input.told_times, end)
            && is_followed(input, &next)?
        {
            return Err(Error::unsupported("PCM in MPEG-TS whose format changes").at_offset(end));
        }
        let error = Error::damaged("no frame of PCM where one should be", end);
        problems.push(Problem::of_container(&error));
        let found = find(input, entry.offset + 1, Some(format))?;
        // When the next one begins too early, bytes of this one are missing and its channels may have changed places.
        if found.is_none_or(|found| found.offset >= end) {
            entries.push(entry);
        }
        let Some(found) = found else {
            break;
        };
        entry = Entry {
            is_behind_loss: true,
            ..found
        };
    }
    Ok(entries)
}

fn sound_of<'i, F>(input: &'i mut Input<'_>, entry: &Entry<F>) -> Result<&'i [u8]> {
    input.exactly(entry.sound_offset(), entry.header.bytes.into(), "a frame of PCM")
}

struct FrameDemuxer<'a, F> {
    input: Input<'a>,
    tracks: [Track; 1],
    format: F,
    /// With the first sample of each.
    entries: Vec<(Entry<F>, u64)>,
    next: usize,
    problems: Problems,
}

pub(super) fn open<'a, F: FrameFormat + 'a>(mut input: Input<'a>) -> Result<Box<dyn Demuxer + 'a>> {
    let mut problems = Problems::default();
    let entries = walk::<F>(&mut input, &mut problems)?;
    let first = entries
        .first()
        .ok_or_else(|| Error::damaged("no frame of PCM was found", 0))?;
    let format = first.header.format;
    let mut first = Vec::new();
    for entry in entries.iter().take(F::LOOK_FRAMES) {
        first.push(format.unpack(sound_of(&mut input, entry)?));
    }
    if let Some(name) = format.other_sound(&first) {
        return Err(Error::unsupported(format!("{name} inside of PCM in MPEG-TS")));
    }
    let mut clock = Clock::new(&input.told_times, format.sample_rate());
    let mut placed = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        input.control().cancel.check_step(index)?;
        let start = clock.start_of(entry.offset, entry.header.samples, entry.is_behind_loss);
        placed.push((entry, start));
    }
    let track = Track {
        id: TRACK_ID,
        codec: Codec::Pcm(format.layout()),
        sample_rate: format.sample_rate(),
        channels: format.channels(),
        sample_format: SampleFormat::Int { bits: format.bits() },
        time_base: TimeBase::of_samples(format.sample_rate()),
        samples: placed
            .last()
            .map(|(last, start)| start + u64::from(last.header.samples)),
        label: TrackLabel::NONE,
        coded_bytes: Some(placed.iter().map(|(entry, _)| u64::from(entry.header.bytes)).sum()),
        codec_config: Vec::new(),
    };
    Ok(Box::new(FrameDemuxer {
        input,
        tracks: [track],
        format,
        entries: placed,
        next: 0,
        problems,
    }))
}

impl<F: FrameFormat> Demuxer for FrameDemuxer<'_, F> {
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
        let Some(&(entry, start)) = self.entries.get(self.next) else {
            return Ok(None);
        };
        self.next += 1;
        let data = sound_of(&mut self.input, &entry)?;
        Ok(Some(Packet {
            track: TRACK_ID,
            offset: entry.sound_offset(),
            time: Some(start.cast_signed()),
            duration: Some(entry.header.samples.into()),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Owned(self.format.unpack(data)),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let sample = u64::try_from(time).unwrap_or(0);
        self.next = self
            .entries
            .partition_point(|(_, start)| *start <= sample)
            .saturating_sub(1);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{containers::mpeg_ts::blu_ray::BluRay, control::Control};

    const STEREO: [u8; 2] = [0x31, 0x40];

    fn frame(mark: [u8; 2], sound: &[u8]) -> Vec<u8> {
        let size = (sound.len() as u16).to_be_bytes();
        [&size[..], &mark, sound].concat()
    }

    fn input(data: &[u8]) -> Input<'_> {
        Input::new(Box::new(data), Control::default())
    }

    #[test]
    fn headers_tell_the_format() {
        // From files that ffmpeg wrote.
        let header = Header::<BluRay>::parse(&[0x03, 0xc0, 0x31, 0x40]).unwrap();
        assert_eq!((header.bytes, header.samples), (960, 240));
        assert_eq!((header.format.channels(), header.format.bits()), (Channels::STEREO, 16));
        let mono = Header::<BluRay>::parse(&[0x03, 0xc0, 0x11, 0x40]).unwrap();
        assert_eq!((mono.samples, mono.format.channels()), (240, Channels::MONO));
        for broken in [
            &[0, 0, 0x31, 0x40][..],
            &[0x03, 0xc1, 0x31, 0x40],
            &[0x03, 0xc0, 0x21, 0x40],
            &[0x03, 0xc0, 0x32, 0x40],
            &[0x03, 0xc0, 0x31, 0x00],
            &[0x03, 0xc0, 0x31],
        ] {
            assert!(Header::<BluRay>::parse(broken).is_none(), "{broken:x?}");
        }
    }

    #[test]
    fn frames_without_their_start_or_with_damage_are_passed_over() {
        let sounds: Vec<_> = (1..=6_u8).map(|value| [value; 240]).collect();
        let whole: Vec<u8> = sounds.iter().flat_map(|sound| frame(STEREO, sound)).collect();
        let places = |data: &[u8]| {
            let mut problems = Problems::default();
            let entries = walk::<BluRay>(&mut input(data), &mut problems).unwrap();
            let places: Vec<_> = entries.iter().map(|entry| entry.offset).collect();
            (places, problems.is_empty())
        };
        assert_eq!(places(&whole), ((0..6).map(|index| index * 244).collect(), true));
        assert_eq!(
            places(&whole[100..]),
            ((0..5).map(|index| 144 + index * 244).collect(), true)
        );
        // A broken header costs only its own frame, missing bytes cost the frame that had them.
        let mut broken = whole.clone();
        broken[2 * 244 + 2] = 0;
        assert_eq!(places(&broken), (vec![0, 244, 3 * 244, 4 * 244, 5 * 244], false));
        let missing = [&whole[..300], &whole[400..]].concat();
        assert_eq!(places(&missing), (vec![0, 388, 632, 876, 1120], false));
        assert!(!places(&whole[..whole.len() - 1]).1);
        let changed = [
            &whole[..],
            &frame([0x34, 0x40], &[1; 240]),
            &frame([0x34, 0x40], &[1; 240]),
        ]
        .concat();
        let error = walk::<BluRay>(&mut input(&changed), &mut Problems::default()).unwrap_err();
        assert!(!error.is_damage());
    }

    #[test]
    fn lost_frames_leave_a_gap() {
        let whole = frame(STEREO, &[1; 960]).repeat(3);
        let told = |place, time, is_behind_loss| ToldTime {
            place,
            time,
            is_behind_loss,
            bytes_per_second: 0,
        };
        let mut input = input(&whole);
        // 5 ms are 450 ticks.
        let times = vec![told(0, 90, false), told(964, 90 + 3 * 450, true), told(1928, 0, false)];
        input.told_times = alloc::sync::Arc::new(times.into());
        let mut demuxer = open::<BluRay>(input).unwrap();
        assert_eq!(demuxer.tracks()[0].samples, Some(5 * 240));
        let mut times = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            times.push(packet.time.unwrap());
        }
        assert_eq!(times, [0, 3 * 240, 4 * 240]);
        demuxer.seek(0, 900).unwrap();
        assert_eq!(demuxer.next_packet().unwrap().unwrap().time, Some(720));
    }

    #[test]
    fn packets_become_the_same_frames() {
        for channels in [0x11, 0x34, 0x41, 0x51, 0x61, 0x71, 0x81, 0x91, 0xa1, 0xb1] {
            for bits in [0x40, 0x80, 0xc0] {
                let format = BluRay::parse([channels, bits]).unwrap();
                let padding = usize::from(format.channels().count()) % 2 * usize::from(format.layout().bytes);
                let mut group: Vec<u8> = (1..=format.group_bytes() as u8).collect();
                let kept = group.len() - padding;
                group[kept..].fill(0);
                let data = frame([channels, bits], &group.repeat(3)).repeat(2);
                let mut demuxer = open::<BluRay>(input(&data)).unwrap();
                let mut writer = FrameWriter::<BluRay>::new(&demuxer.tracks()[0]).unwrap();
                let packet = demuxer.next_packet().unwrap().unwrap();
                assert_eq!(packet.data.len(), 3 * kept);
                assert_eq!(writer.frame(&packet.data).unwrap(), data[..data.len() / 2]);
            }
        }
    }
}
