//! Core Audio Format: chunks with sizes of 64 bits. The sound is one chunk, the sizes of its packets are in another one.

#[cfg(feature = "flac")]
mod flac;
#[cfg(feature = "repair")]
pub(crate) mod remains;

use alloc::{borrow::Cow, format, vec, vec::Vec};
use core::ops::Range;

use super::{
    ContainerFormat, Demuxer,
    apple::{describe_aac, describe_alac, read_descriptors},
    channel_order::{ChannelOrder, LAYOUT_BYTES},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    bytes::ByteReader,
    codecs::told_samples,
    error::{Error, Result},
    input::Input,
    media::{
        AdpcmKind, Codec, CodecId, Endian, GsmPacking, Packet, PcmEncoding, PcmLayout, TimeBase, Track, TrackLabel,
        Trim,
    },
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const FILE_HEADER_BYTES: u64 = 8;
const CHUNK_HEADER_BYTES: usize = 12;
/// Size of a chunk of sound that was not finished.
const UNKNOWN_SIZE: i64 = -1;
/// Number of changes, in front of the sound.
const EDIT_COUNT_BYTES: u64 = 4;
/// Samples of one channel in a packet of PCM.
const PCM_PACKET_SAMPLES: u64 = 4096;
const MAX_CHUNKS: usize = 1 << 16;
const TRACK_ID: u32 = 0;

/// The chunk `desc`.
#[derive(Debug, Clone, Copy)]
struct Description {
    sample_rate: u32,
    kind: [u8; 4],
    flags: u32,
    /// 0 when the packets have different sizes.
    packet_bytes: u32,
    /// 0 when they have different lengths.
    packet_samples: u32,
    channels: u16,
    bits: u32,
}

impl Description {
    fn read(input: &mut Input<'_>, place: &Range<u64>) -> Result<Self> {
        const BYTES: usize = 32;
        let limit = input.control().limits.max_channels;
        let data = input.exactly(place.start, BYTES, "the description of the sound")?;
        let mut reader = ByteReader::new(data, place.start, Endian::Big, "the description of the sound");
        let rate = f64::from_bits(reader.u64()?);
        let kind = reader.array()?;
        let (flags, packet_bytes, packet_samples) = (reader.u32()?, reader.u32()?, reader.u32()?);
        let (channels, bits) = (reader.u32()?, reader.u32()?);
        let sample_rate = rate.round() as u32;
        if sample_rate == 0 || channels == 0 {
            let what = "the description has no channels or a senseless sample rate";
            return Err(Error::damaged(what, place.start));
        }
        const IMA4_BYTES: u32 = AdpcmKind::QUICKTIME_BLOCK_BYTES as u32;
        const IMA4_SAMPLES: u32 = 64;
        if kind == *b"ima4" && (packet_bytes, packet_samples) != (IMA4_BYTES.saturating_mul(channels), IMA4_SAMPLES) {
            let what = "the packets do not have the size of their codec";
            return Err(Error::damaged(what, place.start));
        }
        let channels = u16::try_from(channels).ok().filter(|&channels| channels <= limit);
        Ok(Self {
            sample_rate,
            kind,
            flags,
            packet_bytes,
            packet_samples,
            channels: channels.ok_or_else(|| Error::limit("the number of channels", limit))?,
            bits,
        })
    }

    const fn is_gsm(&self) -> bool {
        const PACKING: GsmPacking = GsmPacking::Bytes33;
        self.channels == 1
            && self.packet_bytes == PACKING.packet_bytes()
            && self.packet_samples == PACKING.packet_samples()
    }

    /// ADPCM as in WAV files, `None` for everything else and when the sizes do not fit the codec.
    fn wave_adpcm(&self) -> Option<AdpcmKind> {
        let kind = match &self.kind {
            b"ms\0\x02" => AdpcmKind::Microsoft,
            b"ms\0\x11" => AdpcmKind::Ima,
            _ => return None,
        };
        let samples = kind.samples_in(self.packet_bytes.into(), self.channels);
        (samples > 0 && samples == u64::from(self.packet_samples)).then_some(kind)
    }

    fn pcm_layout(&self) -> Option<PcmLayout> {
        const IS_FLOAT: u32 = 1;
        const IS_LITTLE_ENDIAN: u32 = 1 << 1;
        let encoding = match &self.kind {
            b"lpcm" if self.flags & IS_FLOAT != 0 => PcmEncoding::Float,
            b"lpcm" => PcmEncoding::Signed,
            b"alaw" => PcmEncoding::ALaw,
            b"ulaw" => PcmEncoding::MuLaw,
            _ => return None,
        };
        let bytes = self.packet_bytes / u32::from(self.channels);
        let is_known = match encoding {
            PcmEncoding::Float => matches!((bytes, self.bits), (4, 32) | (8, 64)),
            PcmEncoding::Signed => (1..=8).contains(&bytes) && self.bits.div_ceil(8) == bytes,
            _ => bytes == 1,
        };
        let is_whole = self.packet_samples == 1 && self.packet_bytes.is_multiple_of(u32::from(self.channels));
        (is_known && is_whole).then_some(PcmLayout {
            encoding,
            endian: if self.flags & IS_LITTLE_ENDIAN == 0 {
                Endian::Big
            } else {
                Endian::Little
            },
            bytes: bytes as u8,
            bits: if self.bits == 0 { 8 } else { self.bits as u8 },
        })
    }
}

/// Places of the packets.
#[derive(Debug)]
enum Packets {
    /// All have the same size and length.
    Same { bytes: u64, samples: u64, count: u64 },
    /// Offset behind the start of the sound and first sample of each one, and of the end.
    Each(Vec<(u64, u64)>),
}

impl Packets {
    const fn count(&self) -> u64 {
        match self {
            Self::Same { count, .. } => *count,
            Self::Each(starts) => starts.len().saturating_sub(1) as u64,
        }
    }

    /// Offset and first sample.
    fn start(&self, index: u64) -> (u64, u64) {
        match self {
            Self::Same { bytes, samples, .. } => (index.saturating_mul(*bytes), index.saturating_mul(*samples)),
            Self::Each(starts) => {
                let start = starts.get(index as usize).or_else(|| starts.last());
                start.copied().unwrap_or_default()
            }
        }
    }

    /// The packet with a sample, the last one for all behind it.
    fn at(&self, sample: u64) -> u64 {
        let index = match self {
            Self::Same { samples, .. } => sample / (*samples).max(1),
            Self::Each(starts) => starts.partition_point(|&(_, first)| first <= sample).saturating_sub(1) as u64,
        };
        index.min(self.count().saturating_sub(1))
    }
}

/// The chunk `pakt`.
#[derive(Debug, Default)]
struct PacketTable {
    valid: u64,
    priming: u32,
    packets: Option<Packets>,
}

impl PacketTable {
    fn read(input: &mut Input<'_>, place: &Range<u64>, description: &Description) -> Result<Self> {
        const WHAT: &str = "the table of packets";
        let len = usize::try_from(place.end - place.start).unwrap_or(usize::MAX);
        let data = input.exactly(place.start, len, WHAT)?;
        let mut reader = ByteReader::new(data, place.start, Endian::Big, WHAT);
        let count = reader.u64()?;
        let valid = reader.u64()?;
        let priming = reader.u32()?;
        reader.u32()?;
        let has_sizes = description.packet_bytes == 0;
        let has_lengths = description.packet_samples == 0;
        let packets = if has_sizes || has_lengths {
            let mut starts = vec![(0, 0)];
            let (mut offset, mut sample) = (0_u64, 0_u64);
            for _ in 0..count {
                // The table may be cut off; the packets in front of that are good.
                let mut value = |is_there: bool, common: u32| {
                    if is_there {
                        read_number(&mut reader)
                    } else {
                        Some(u64::from(common))
                    }
                };
                let (Some(bytes), Some(samples)) = (
                    value(has_sizes, description.packet_bytes),
                    value(has_lengths, description.packet_samples),
                ) else {
                    break;
                };
                offset = offset.saturating_add(bytes);
                sample = sample.saturating_add(samples);
                starts.push((offset, sample));
            }
            Some(Packets::Each(starts))
        } else {
            None
        };
        Ok(Self {
            valid,
            priming,
            packets,
        })
    }
}

/// Seven bits in each byte, the highest ones first.
fn read_number(reader: &mut ByteReader<'_>) -> Option<u64> {
    let mut number = 0;
    for _ in 0..9 {
        let [byte] = reader.array().ok()?;
        number = number << 7 | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some(number);
        }
    }
    None
}

#[derive(Debug)]
pub(crate) struct CafDemuxer<'a> {
    input: Input<'a>,
    track: Track,
    packets: Packets,
    /// Start of the first packet.
    start: u64,
    /// End of the chunk with the sound.
    #[cfg(feature = "repair")]
    end: u64,
    priming: u32,
    /// Length of the sound to be played, in ticks.
    valid: u64,
    is_pcm: bool,
    next: u64,
    problems: Problems,
}

impl<'a> CafDemuxer<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let mut problems = Problems::default();
        let size = input.size();
        let mut description = None;
        let mut order = None;
        let mut cookie = Vec::new();
        let mut table = None;
        let mut sound = None;
        let mut offset = start + FILE_HEADER_BYTES;
        for _ in 0..MAX_CHUNKS {
            let header = input.up_to(offset, CHUNK_HEADER_BYTES)?;
            if header.len() < CHUNK_HEADER_BYTES {
                break;
            }
            let mut reader = ByteReader::new(header, offset, Endian::Big, "a chunk header");
            let id: [u8; 4] = reader.array()?;
            let len = reader.u64()?.cast_signed();
            let body = offset + CHUNK_HEADER_BYTES as u64;
            let end = match u64::try_from(len) {
                Ok(len) => body.saturating_add(len),
                Err(_) if id == *b"data" && len == UNKNOWN_SIZE => size,
                Err(_) => return Err(Error::damaged("the size of a chunk is wrong", offset)),
            };
            let place = body..end.min(size);
            match &id {
                b"desc" => description = Some(Description::read(&mut input, &place)?),
                b"chan" => {
                    let len = (place.end - place.start).min(LAYOUT_BYTES as u64);
                    order = ChannelOrder::parse(input.up_to(place.start, len as usize)?);
                }
                b"kuki" => {
                    const MAX_COOKIE_BYTES: u64 = 1 << 16;
                    let len = (place.end - place.start).min(MAX_COOKIE_BYTES);
                    cookie = input
                        .exactly(place.start, len as usize, "the configuration of the codec")?
                        .to_vec();
                }
                b"pakt" => {
                    let Some(description) = &description else {
                        return Err(Error::damaged("the file does not begin with a description", offset));
                    };
                    table = Some(PacketTable::read(&mut input, &place, description)?);
                }
                b"data" => {
                    sound = Some((body + EDIT_COUNT_BYTES).min(size)..place.end);
                    if end > size {
                        let missing = end - size;
                        let error = Error::truncated(format!("{missing} bytes are missing in the sound"), size);
                        problems.push(Problem::of_container(&error));
                    }
                }
                _ => {}
            }
            offset = end;
        }
        let Some(description) = description else {
            return Err(Error::truncated(
                "the description of the sound is missing",
                offset.min(size),
            ));
        };
        let Some(sound) = sound else {
            return Err(Error::truncated("the file ends before the sound", offset.min(size)));
        };
        let mut track = track_of(&description, order, &cookie)?;
        #[cfg(feature = "flac")]
        flac::complete(&mut input, &description, &mut track, &mut table, sound.start)?;
        let table = table.unwrap_or_default();
        let bytes = sound.end.saturating_sub(sound.start);
        let packets = match table.packets {
            Some(packets) => packets,
            None if description.packet_bytes > 0 && description.packet_samples > 0 => Packets::Same {
                bytes: u64::from(description.packet_bytes),
                samples: u64::from(description.packet_samples),
                count: bytes / u64::from(description.packet_bytes),
            },
            None => return Err(Error::truncated("the table of packets is missing", offset.min(size))),
        };
        let all = packets.start(packets.count()).1;
        let samples = match table.valid {
            0 => all.saturating_sub(u64::from(table.priming)),
            valid => valid.min(all),
        };
        track.samples = Some(samples_of(&track, samples));
        track.coded_bytes = Some(bytes.min(packets.start(packets.count()).0));
        #[cfg_attr(
            not(any(feature = "aac", feature = "ac3", feature = "mp3")),
            expect(unused_mut, reason = "only the packets of some codecs tell more")
        )]
        let mut demuxer = Self {
            input,
            is_pcm: matches!(track.codec, Codec::Pcm(_)),
            track,
            packets,
            start: sound.start,
            #[cfg(feature = "repair")]
            end: sound.end,
            priming: table.priming,
            valid: samples,
            next: 0,
            problems,
        };
        #[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
        super::correction::correct_tracks(&mut demuxer)?;
        Ok(demuxer)
    }

    #[cfg(feature = "cut")]
    pub(crate) const fn input(&mut self) -> &mut Input<'a> {
        &mut self.input
    }

    /// Where the sound is.
    #[cfg(feature = "repair")]
    pub(super) const fn media(&self) -> Range<u64> {
        self.start..self.end
    }

    fn time_of(&self, sample: u64) -> i64 {
        i64::try_from(sample)
            .unwrap_or(i64::MAX)
            .saturating_sub(i64::from(self.priming))
    }
}

fn track_of(description: &Description, order: Option<ChannelOrder>, cookie: &[u8]) -> Result<Track> {
    let layout = description.pcm_layout();
    let mut track = Track {
        id: TRACK_ID,
        codec: Codec::Other(CodecId::FourCc(description.kind)),
        sample_rate: description.sample_rate,
        channels: Channels::new(description.channels),
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(description.sample_rate),
        samples: None,
        label: TrackLabel::NONE,
        coded_bytes: None,
        codec_config: Vec::new(),
    };
    if let Some(order) = order {
        order.describe(layout.is_some(), &mut track.channels, &mut track.codec_config);
    }
    if let Some(layout) = layout {
        track.codec = Codec::Pcm(layout);
        track.sample_format = layout.sample_format();
        return Ok(track);
    }
    if let Some(kind) = description.wave_adpcm() {
        track.codec = Codec::Adpcm(kind);
        track.sample_format = SampleFormat::I16;
        return Ok(track);
    }
    let mut set = |codec, config: &[u8], known: Option<(u32, Channels)>| {
        track.codec = codec;
        track.codec_config = config.to_vec();
        if let Some((sample_rate, channels)) = known {
            (track.sample_rate, track.channels) = (sample_rate, channels);
        }
    };
    match &description.kind {
        b"alac" => {
            let config = alac_config(cookie);
            let known = describe_alac(config);
            set(Codec::Alac, config, known.map(|(rate, channels, _)| (rate, channels)));
            if let Some((.., bits)) = known {
                track.sample_format = SampleFormat::Int { bits };
            }
        }
        b"aac " => {
            let mut reader = ByteReader::new(cookie, 0, Endian::Big, "the configuration of AAC");
            let config = read_descriptors(&mut reader)?.map_or(&[][..], |(_, config)| config);
            set(Codec::Aac, config, describe_aac(config));
        }
        b"ima4" => {
            set(Codec::Adpcm(AdpcmKind::QuickTime), &[], None);
            track.sample_format = SampleFormat::I16;
        }
        b"agsm" if description.is_gsm() => {
            set(Codec::Gsm(GsmPacking::Bytes33), &[], None);
            track.sample_format = SampleFormat::I16;
        }
        // ffmpeg writes no cookie.
        b"opus" => set(
            Codec::Opus,
            if cookie.starts_with(b"OpusHead") { cookie } else { &[] },
            None,
        ),
        #[cfg(feature = "flac")]
        b"flac" => set(Codec::Flac, flac::stream_info(cookie), None),
        b".mp3" => set(Codec::Mp3, &[], None),
        b".mp2" => set(Codec::Mp2, &[], None),
        b".mp1" => set(Codec::Mp1, &[], None),
        b"ac-3" => set(Codec::Ac3, &[], None),
        b"ec-3" => set(Codec::Eac3, &[], None),
        _ => {}
    }
    // Times count in samples of the description, whatever the codec says.
    Ok(track)
}

/// Samples of the output in a number of ticks.
fn samples_of(track: &Track, ticks: u64) -> u64 {
    let ticks = i64::try_from(ticks).unwrap_or(i64::MAX);
    track.time_base.to_samples(ticks, track.sample_rate).unsigned_abs()
}

#[cfg(any(feature = "aac", feature = "ac3", feature = "mp3"))]
impl super::correction::SetOutput for CafDemuxer<'_> {
    fn set_output(&mut self, _index: usize, sample_rate: u32, channels: Channels) {
        (self.track.sample_rate, self.track.channels) = (sample_rate, channels);
        self.track.samples = Some(samples_of(&self.track, self.valid));
    }

    #[cfg(feature = "mp3")]
    fn set_frames(&mut self, index: usize, frame: crate::codecs::mpeg::header::FrameHeader) {
        let (_, ticks) = self.packets.start(1);
        if let Some(unit) = super::correction::unit_of_frames(&self.track, ticks, frame) {
            self.track.time_base = unit;
            self.set_output(index, frame.sample_rate(), frame.channels());
        }
    }
}

/// Old files wrap the configuration into the boxes of QuickTime.
fn alac_config(cookie: &[u8]) -> &[u8] {
    const BOX_BYTES: usize = 12;
    let mut config = cookie;
    for kind in [b"frma", b"alac"] {
        if config.get(4..8) == Some(kind) {
            config = config.get(BOX_BYTES..).unwrap_or_default();
        }
    }
    config
}

impl Demuxer for CafDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::Caf
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        core::slice::from_ref(&self.track)
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let count = self.packets.count();
        if self.next >= count {
            return Ok(None);
        }
        let last = if self.is_pcm {
            (self.next + PCM_PACKET_SAMPLES).min(count)
        } else {
            self.next + 1
        };
        let ((from, first), (to, end)) = (self.packets.start(self.next), self.packets.start(last));
        self.next = last;
        let (time, end) = (self.time_of(first), self.time_of(end));
        let offset = self.start.saturating_add(from);
        let at = self.track.time_base.to_time(time, self.track.sample_rate);
        let limit = self.input.control().limits.max_packet_bytes as u64;
        let len = to - from;
        if len > limit {
            return Err(Error::damaged("a packet is longer than allowed", offset).at_time(at));
        }
        if offset.saturating_add(len) > self.input.size() {
            // Nothing that follows is there either.
            self.next = count;
            return Err(Error::truncated("the rest of the sound is missing", self.input.size()).at_time(at));
        }
        let data = self.input.exactly(offset, len as usize, "a packet")?;
        // The table counts the last packet as if it were as long as the others.
        let told = told_samples(self.track.codec, data).map_or(i64::MAX, i64::from);
        let end = end.min(time.saturating_add(told));
        let duration = end.saturating_sub(time).max(0);
        let unwanted = end.saturating_sub_unsigned(self.valid).clamp(0, duration);
        let unwanted = samples_of(&self.track, unwanted.unsigned_abs());
        Ok(Some(Packet {
            track: TRACK_ID,
            offset,
            time: Some(time),
            duration: Some(duration.unsigned_abs()),
            trim: Trim {
                start: 0,
                end: u32::try_from(unwanted).unwrap_or(u32::MAX),
            },
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let sample = time.saturating_add(i64::from(self.priming));
        self.next = self.packets.at(u64::try_from(sample).unwrap_or(0));
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}
