//! What containers and codecs exchange: tracks and packets.

mod adpcm;
mod gsm;

use alloc::{
    borrow::{Cow, ToOwned},
    boxed::Box,
    string::String,
    vec::Vec,
};
use core::{fmt, time::Duration};

pub use self::{adpcm::AdpcmKind, gsm::GsmPacking};
use crate::samples::{AudioSpec, Channels, SampleFormat, samples_to_time};

/// Order of the bytes of a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Endian {
    Little,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PcmEncoding {
    Signed,
    Unsigned,
    Float,
    /// ITU-T G.711, 8 bits
    ALaw,
    /// ITU-T G.711, 8 bits
    MuLaw,
}

/// How a container stores samples without compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PcmLayout {
    pub encoding: PcmEncoding,
    pub endian: Endian,
    /// Bytes that one sample takes.
    pub bytes: u8,
    /// Significant bits; the others are the lowest ones of the sample and are dropped.
    pub bits: u8,
}

impl PcmLayout {
    /// Of integers with more than 32 bits only the highest 32 are decoded.
    pub const fn sample_format(self) -> SampleFormat {
        match self.encoding {
            PcmEncoding::Signed | PcmEncoding::Unsigned if self.bits > SampleFormat::MAX_INT_BITS => {
                SampleFormat::Int {
                    bits: SampleFormat::MAX_INT_BITS,
                }
            }
            PcmEncoding::Signed | PcmEncoding::Unsigned => SampleFormat::Int { bits: self.bits },
            PcmEncoding::Float if self.bytes > 4 => SampleFormat::F64,
            PcmEncoding::Float => SampleFormat::F32,
            PcmEncoding::ALaw | PcmEncoding::MuLaw => SampleFormat::I16,
        }
    }
}

impl fmt::Display for PcmLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let letter = match self.encoding {
            PcmEncoding::Signed => 's',
            PcmEncoding::Unsigned => 'u',
            PcmEncoding::Float => 'f',
            PcmEncoding::ALaw => return f.write_str("pcm_alaw"),
            PcmEncoding::MuLaw => return f.write_str("pcm_mulaw"),
        };
        write!(f, "pcm_{letter}{}", u16::from(self.bytes) * 8)?;
        match self.endian {
            _ if self.bytes == 1 => Ok(()),
            Endian::Little => f.write_str("le"),
            Endian::Big => f.write_str("be"),
        }
    }
}

/// How a container stores the bits of DSD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DsdLayout {
    /// Bytes of a channel in a row, before those of the next one follow.
    pub channel_bytes: u32,
    /// Whether the first bit in time is the lowest one of its byte.
    pub is_lowest_first: bool,
}

impl DsdLayout {
    /// Of one channel, which become a decoded sample.
    pub(crate) const BITS_PER_SAMPLE: u32 = 32;
    pub(crate) const BYTES_PER_SAMPLE: u32 = Self::BITS_PER_SAMPLE / 8;

    /// Decoded samples of one channel.
    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "caf",
        feature = "mp4",
        feature = "matroska"
    ))]
    pub(crate) const fn samples_in(bytes: u64, channels: u16) -> u64 {
        let channels = if channels == 0 { 1 } else { channels as u64 };
        bytes / (Self::BYTES_PER_SAMPLE as u64 * channels)
    }
}

/// Identifier of a codec as a container writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CodecId {
    /// `wFormatTag` of RIFF and ASF
    Wave(u16),
    FourCc([u8; 4]),
    /// Of Ogg and Matroska, whose names are too long. `stored.rs` lists all of them.
    Named(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Codec {
    /// [`Track::codec_config`] is empty when the channels have the order of WAV. Otherwise it holds a byte for every one of [`Track::channels`], which is its place in a sample of the file, counted from 0.
    Pcm(PcmLayout),
    /// A packet is one block.
    Adpcm(AdpcmKind),
    /// [`Track::codec_config`] is the metadata block STREAMINFO without its header.
    Flac,
    /// MPEG audio, layer I. A packet is a whole frame with its header.
    Mp1,
    /// MPEG audio, layer II.
    Mp2,
    /// MPEG audio, layer III.
    Mp3,
    /// AAC-LC and HE-AAC. The sample rate and the channels of the track are those of the output, which has more of them than the core of HE-AAC; the decoder makes what the track says. [`Track::codec_config`] is `AudioSpecificConfig` and a packet one raw frame. When it is empty, every packet has a header of ADTS. When it begins with such a header, that is so too, and a list of the channels follows, which only the first packet needs to have.
    Aac,
    /// Apple Lossless. [`Track::codec_config`] is `ALACSpecificConfig`.
    Alac,
    /// Vorbis I. [`Track::codec_config`] holds its three headers as in Matroska: the number 2, the lengths of the first two in the way of Ogg, then all of them.
    Vorbis,
    /// Opus. [`Track::codec_config`] is `OpusHead` as in Ogg; without it there is one stream of one or two channels.
    Opus,
    /// AC-3 (Dolby Digital). A packet is one frame.
    Ac3,
    /// E-AC-3 (Dolby Digital Plus). A packet holds the frames of all streams for the same time, maybe several of them one after the other.
    Eac3,
    /// Nellymoser Asao, speech in files of Flash. A packet is some blocks of 64 bytes and 256 samples, always with one channel.
    Nellymoser,
    /// GSM 06.10 at full rate, speech of telephones and of old voice mails. A packet is some units of [`GsmPacking::packet_bytes`], always with one channel.
    Gsm(GsmPacking),
    /// SBC (Bluetooth). A packet is one frame.
    Sbc,
    /// Dolby TrueHD, without the objects of Atmos and without the noise around -90 dB that streams with more than two channels may ask for
    TrueHd,
    /// Meridian Lossless Packing, the sound of DVD-Audio
    Mlp,
    /// Speex, speech with 8, 16 or 32 kHz. [`Track::codec_config`] is the first packet of the stream as in Ogg; when it is empty, the sound is that of Flash, with 16 kHz and one channel.
    Speex,
    /// `WavPack`, versions 4 and 5. A packet is all blocks for the same time. The sound of hybrid files is only nearly exact, because their correction files are not read.
    WavPack,
    /// Monkey's Audio. A packet is one frame, whose bytes are in the order in which they are read, not in that of the file. [`Track::codec_config`] is the version of the format, 1000 times as large, and the number of the level, both with 16 bits, little endian.
    Ape,
    /// Musepack with a stream of version 7. [`Track::codec_config`] is the header of the file up to the version of the encoder, 24 bytes. A packet is one frame behind its length of 20 bits, in the order in which the bits are read; an empty one stands for the silence behind the last frame.
    Musepack7,
    /// Musepack with a stream of version 8. [`Track::codec_config`] is the content of the packet `SH` without its checksum. A packet is the content of a packet `AP`, up to 16384 frames.
    Musepack8,
    /// DSD, samples of one bit. The sample rate of the track is that of the output, 88.2 kHz for the usual DSD64: a 32th of the rate of the bits. A packet is some whole blocks of all channels.
    Dsd(DsdLayout),
    /// Not a codec that this library knows.
    Other(CodecId),
}

impl Codec {
    /// Samples of one channel in a whole number of blocks and a last one that may be cut, for codecs whose blocks have the same size.
    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "caf",
        feature = "mp4",
        feature = "matroska"
    ))]
    pub(crate) const fn samples_in(self, bytes: u64, block_bytes: u64, channels: u16) -> Option<u64> {
        if block_bytes == 0 {
            return None;
        }
        let blocks = bytes / block_bytes;
        match self {
            Self::Pcm(_) => Some(blocks),
            Self::Adpcm(kind) => {
                let whole = blocks.saturating_mul(kind.samples_in(block_bytes, channels));
                Some(whole.saturating_add(kind.samples_in(bytes % block_bytes, channels)))
            }
            Self::Dsd(_) => Some(DsdLayout::samples_in(blocks * block_bytes, channels)),
            Self::Gsm(packing) => {
                let packets = bytes / packing.packet_bytes() as u64;
                Some(packets.saturating_mul(packing.packet_samples() as u64))
            }
            _ => None,
        }
    }
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pcm(layout) => layout.fmt(f),
            Self::Adpcm(AdpcmKind::Microsoft) => f.write_str("adpcm_ms"),
            Self::Adpcm(AdpcmKind::Ima | AdpcmKind::ImaOf { .. }) => f.write_str("adpcm_ima_wav"),
            Self::Adpcm(AdpcmKind::QuickTime) => f.write_str("adpcm_ima_qt"),
            Self::Adpcm(AdpcmKind::Adx) => f.write_str("adpcm_adx"),
            Self::Adpcm(AdpcmKind::G722) => f.write_str("adpcm_g722"),
            Self::Adpcm(AdpcmKind::G726 { .. }) => f.write_str("adpcm_g726"),
            Self::Adpcm(AdpcmKind::Dfpwm) => f.write_str("dfpwm"),
            Self::Adpcm(AdpcmKind::Yamaha) => f.write_str("adpcm_yamaha"),
            Self::Adpcm(AdpcmKind::Creative) => f.write_str("adpcm_ct"),
            Self::Adpcm(AdpcmKind::Dialogic) => f.write_str("adpcm_ima_oki"),
            Self::Adpcm(AdpcmKind::Flash) => f.write_str("adpcm_swf"),
            Self::Flac => f.write_str("flac"),
            Self::Mp1 => f.write_str("mp1"),
            Self::Mp2 => f.write_str("mp2"),
            Self::Mp3 => f.write_str("mp3"),
            Self::Aac => f.write_str("aac"),
            Self::Alac => f.write_str("alac"),
            Self::Vorbis => f.write_str("vorbis"),
            Self::Opus => f.write_str("opus"),
            Self::Ac3 => f.write_str("ac3"),
            Self::Eac3 => f.write_str("eac3"),
            Self::Nellymoser => f.write_str("nellymoser"),
            Self::Gsm(GsmPacking::Bytes33) => f.write_str("gsm"),
            Self::Gsm(GsmPacking::Bytes65) => f.write_str("gsm_ms"),
            Self::Sbc => f.write_str("sbc"),
            Self::TrueHd => f.write_str("truehd"),
            Self::Mlp => f.write_str("mlp"),
            Self::Speex => f.write_str("speex"),
            Self::WavPack => f.write_str("wavpack"),
            Self::Ape => f.write_str("ape"),
            Self::Musepack7 => f.write_str("musepack7"),
            Self::Musepack8 => f.write_str("musepack8"),
            Self::Dsd(DsdLayout { is_lowest_first, .. }) => {
                f.write_str(if *is_lowest_first { "dsd_lsbf" } else { "dsd_msbf" })
            }
            Self::Other(CodecId::Wave(tag)) => write!(f, "wave_0x{tag:04x}"),
            Self::Other(CodecId::FourCc(id)) => write!(f, "{}", id.escape_ascii()),
            Self::Other(CodecId::Named(name)) => f.write_str(name),
        }
    }
}

/// Seconds per tick as a fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "crate::stored::StoredTimeBase"))]
pub struct TimeBase {
    numerator: u32,
    denominator: u32,
}

impl TimeBase {
    /// Zeros, which mean nothing, become ones.
    pub const fn new(numerator: u32, denominator: u32) -> Self {
        const fn at_least_one(value: u32) -> u32 {
            if value == 0 { 1 } else { value }
        }
        Self {
            numerator: at_least_one(numerator),
            denominator: at_least_one(denominator),
        }
    }

    /// One tick for each sample.
    pub const fn of_samples(sample_rate: u32) -> Self {
        Self::new(1, sample_rate)
    }

    /// Ticks in a second, for units that are a whole part of one.
    #[cfg(any(feature = "mp4", all(feature = "matroska", feature = "repair")))]
    pub(crate) const fn denominator(self) -> u32 {
        self.denominator
    }

    /// Nearest sample at `sample_rate`.
    pub fn to_samples(self, ticks: i64, sample_rate: u32) -> i64 {
        rescale(
            ticks,
            u64::from(self.numerator) * u64::from(sample_rate),
            u64::from(self.denominator),
        )
    }

    /// Time from the start of the sound; what lies before it counts as the start.
    pub(crate) fn to_time(self, ticks: i64, sample_rate: u32) -> Duration {
        let samples = u64::try_from(self.to_samples(ticks, sample_rate)).unwrap_or(0);
        samples_to_time(samples, sample_rate)
    }

    /// Nearest tick of another unit.
    #[cfg(feature = "mp4")]
    pub(crate) fn in_unit(self, ticks: i64, unit: Self) -> i64 {
        rescale(
            ticks,
            u64::from(self.numerator) * u64::from(unit.denominator),
            u64::from(self.denominator) * u64::from(unit.numerator),
        )
    }

    /// Nearest tick to a sample at `sample_rate`.
    pub fn ticks_of_samples(self, samples: i64, sample_rate: u32) -> i64 {
        rescale(
            samples,
            u64::from(self.denominator),
            u64::from(self.numerator) * u64::from(sample_rate.max(1)),
        )
    }
}

fn rescale(value: i64, numerator: u64, denominator: u64) -> i64 {
    let (denominator, half) = (i128::from(denominator), i128::from(denominator / 2));
    let scaled = i128::from(value) * i128::from(numerator) + half;
    scaled
        .div_euclid(denominator)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// How a file names a track of sound, as in films with several languages. Matroska, MP4 and MOV tell it, MPEG-TS the language and AVI the language and the title.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TrackLabel {
    /// As the file writes it: three letters of ISO 639-2 such as `pol`, or a tag of BCP 47 such as `pt-BR`. `None` when it is missing or undetermined.
    pub language: Option<String>,
    pub title: Option<String>,
    /// Whether players should choose the track by themselves; `None` when the file does not say it.
    pub is_default: Option<bool>,
}

impl TrackLabel {
    pub const NONE: Self = Self {
        language: None,
        title: None,
        is_default: None,
    };

    /// Texts that mean nothing are left out.
    #[cfg(any(feature = "mp4", feature = "matroska", feature = "mpegts"))]
    pub(crate) fn new(language: &[u8], title: &[u8], is_default: bool) -> Self {
        const UNDETERMINED: &str = "und";
        Self {
            language: Self::text(language).filter(|language| language != UNDETERMINED),
            title: Self::text(title),
            is_default: Some(is_default),
        }
    }

    #[cfg(feature = "avi")]
    pub(crate) fn set_title(&mut self, title: &[u8]) {
        self.title = Self::text(title);
    }

    #[cfg(any(feature = "mp4", feature = "matroska", feature = "mpegts", feature = "avi"))]
    fn text(bytes: &[u8]) -> Option<String> {
        // Texts may be filled up with zeros.
        let bytes = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
        let text = String::from_utf8_lossy(bytes).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Track {
    /// Unique within the file, matched by [`Packet::track`].
    pub id: u32,
    pub codec: Codec,
    /// Samples of one channel per second, never 0.
    pub sample_rate: u32,
    pub channels: Channels,
    /// What the decoder is expected to deliver; blocks tell what it did.
    pub sample_format: SampleFormat,
    /// Unit of the times of packets and of [`crate::containers::Demuxer::seek`].
    pub time_base: TimeBase,
    /// What the file says about the track to choose among several ones.
    pub label: TrackLabel,
    /// Samples of one channel that are to be played, without the delay and padding of the encoder. In Matroska it is the length that the file tells, which is rounded and may be wrong by some packets.
    pub samples: Option<u64>,
    /// Bytes of coded sound, when the file tells without being read to its end. In Ogg and Matroska with the headers of the pages and blocks.
    pub coded_bytes: Option<u64>,
    /// What the codec needs before the first packet, in the form that belongs to the codec.
    pub codec_config: Vec<u8>,
}

impl Track {
    pub const fn spec(&self) -> AudioSpec {
        AudioSpec {
            sample_rate: self.sample_rate,
            channels: self.channels,
            format: self.sample_format,
        }
    }

    pub fn duration(&self) -> Option<Duration> {
        self.samples.map(|samples| samples_to_time(samples, self.sample_rate))
    }

    /// Average bits per second of the coded sound. The delay and padding of the encoder have bytes too but do not count as time, so files of a few seconds come out higher than the rate they were made with.
    pub fn bit_rate(&self) -> Option<u64> {
        const BITS_PER_BYTE: u128 = 8;
        let (bytes, samples) = (self.coded_bytes?, self.samples.filter(|&samples| samples > 0)?);
        let rate = u128::from(bytes) * BITS_PER_BYTE * u128::from(self.sample_rate) / u128::from(samples);
        u64::try_from(rate).ok()
    }

    /// [`Self::bit_rate`] in whole kilobits, as players show it. Rounded, because frames of 320 kbit/s have an average of a little less.
    pub fn kilobits(&self) -> Option<u32> {
        const BITS: u64 = 1000;
        let rate = self.bit_rate()?;
        u32::try_from(rate.saturating_add(BITS / 2) / BITS).ok()
    }
}

/// Decoded samples of a packet, in each channel, that are not to be played.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Trim {
    pub start: u32,
    pub end: u32,
}

/// The smallest piece of coded sound that a decoder accepts, usually one frame of the codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet<'a> {
    pub track: u32,
    /// Position of `data` in the source, so that an error of a decoder becomes a place in the file.
    pub offset: u64,
    /// Time of the first decoded sample before trimming, in ticks of the track. The first sample to be played has the time 0, so the delay of an encoder lies before 0. A jump forward means that sound is missing. `None` when the container does not tell.
    pub time: Option<i64>,
    /// Length of the decoded sound before trimming, in ticks of the track.
    pub duration: Option<u64>,
    pub trim: Trim,
    /// Replaces the description of the track from this packet on, for chained streams and changing parameters.
    pub new_track: Option<Box<Track>>,
    pub data: Cow<'a, [u8]>,
}

impl Packet<'_> {
    /// Copies the data, so that the demuxer can go on.
    pub fn into_owned(self) -> Packet<'static> {
        Packet {
            data: Cow::Owned(self.data.into_owned()),
            track: self.track,
            offset: self.offset,
            time: self.time,
            duration: self.duration,
            trim: self.trim,
            new_track: self.new_track,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_bases_round_to_the_nearest() {
        let milliseconds = TimeBase::new(1, 1000);
        assert_eq!(milliseconds.to_samples(1001, 44_100), 44_144);
        assert_eq!(milliseconds.to_samples(-1, 44_100), -44);
        assert_eq!(milliseconds.ticks_of_samples(44_144, 44_100), 1001);
        assert_eq!(TimeBase::of_samples(48_000).to_samples(i64::MAX, 48_000), i64::MAX);
        assert_eq!(TimeBase::new(u32::MAX, 0).to_samples(i64::MIN, u32::MAX), i64::MIN);
    }

    #[test]
    fn pcm_has_the_names_of_ffmpeg() {
        let layout = |encoding, endian, bytes| PcmLayout {
            encoding,
            endian,
            bytes,
            bits: bytes * 8,
        };
        assert_eq!(layout(PcmEncoding::Signed, Endian::Little, 3).to_string(), "pcm_s24le");
        assert_eq!(layout(PcmEncoding::Unsigned, Endian::Big, 1).to_string(), "pcm_u8");
        assert_eq!(layout(PcmEncoding::Float, Endian::Big, 8).to_string(), "pcm_f64be");
    }
}
