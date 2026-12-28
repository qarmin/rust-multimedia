//! What containers and codecs exchange: tracks and packets.

use std::{borrow::Cow, fmt, time::Duration};

use crate::samples::{AudioSpec, Channels, SampleFormat, samples_to_time};

/// Order of the bytes of a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endian {
    Little,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
pub struct PcmLayout {
    pub encoding: PcmEncoding,
    pub endian: Endian,
    /// Bytes that one sample takes.
    pub bytes: u8,
    /// Significant bits; the others are the lowest ones of the sample and are dropped.
    pub bits: u8,
}

impl PcmLayout {
    pub const fn sample_format(self) -> SampleFormat {
        match self.encoding {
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

/// Codecs that store the difference of every sample to a predicted one in a few bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdpcmKind {
    /// Microsoft ADPCM. [`Track::codec_config`] is what follows the size of the extension in the format of a WAV file; when it is empty, the usual coefficients count.
    Microsoft,
    /// IMA ADPCM as in WAV files.
    Ima,
    /// IMA ADPCM of QuickTime, called `ima4`.
    QuickTime,
    /// CRI ADX. [`Track::codec_config`] is the start of the file, at least the 18 bytes up to the frequency of the filter.
    Adx,
    /// ITU-T G.722 with 64 kbit/s. A packet is any number of bytes.
    G722,
    /// ITU-T G.726, which contains G.721 and parts of G.723, with 2 to 5 bits for a sample, the first one in the highest bits of a byte. A packet begins with a whole sample.
    G726 { bits: u8 },
    /// DFPWM 1a, one bit for a sample, the first one in the lowest bit of a byte. A packet is any number of bytes.
    Dfpwm,
}

impl AdpcmKind {
    /// Bytes that a channel takes in a block of QuickTime.
    pub(crate) const QUICKTIME_BLOCK_BYTES: u64 = 34;
    /// The same for ADX: a step and 32 samples.
    pub(crate) const ADX_BLOCK_BYTES: u64 = 18;
    /// The encoding of ADX in which every block chooses its filter.
    #[cfg(any(feature = "adx", feature = "adpcm"))]
    pub(crate) const ADX_WITH_FILTERS: u8 = 2;
    #[cfg(any(feature = "wav", feature = "adpcm"))]
    pub(crate) const MAX_G726_BITS: u8 = 5;
    #[cfg(any(feature = "wav", feature = "adpcm"))]
    pub(crate) const G726_BITS: std::ops::RangeInclusive<u8> = 2..=Self::MAX_G726_BITS;

    /// Whether the codec has no blocks, so that any bytes are sound.
    pub(crate) const fn is_stream(self) -> bool {
        matches!(self, Self::G722 | Self::G726 { .. } | Self::Dfpwm)
    }

    /// Of every decoded sample.
    pub(crate) const fn sample_bits(self) -> u8 {
        if matches!(self, Self::Dfpwm) { 8 } else { 16 }
    }

    /// Samples of one channel in a block, which may be cut short.
    pub(crate) const fn samples_in(self, bytes: u64, channels: u16) -> u64 {
        const HEADER_BYTES: u64 = 7;
        const GROUP_BYTES: u64 = 4;
        let channels = if channels == 0 { 1 } else { channels as u64 };
        match self {
            Self::Microsoft => match bytes.checked_sub(HEADER_BYTES * channels) {
                Some(bytes) => 2 + bytes * 2 / channels,
                None => 0,
            },
            Self::Ima => match (bytes / (GROUP_BYTES * channels)).checked_sub(1) {
                Some(groups) => 1 + groups * GROUP_BYTES * 2,
                None => 0,
            },
            Self::QuickTime => bytes / (Self::QUICKTIME_BLOCK_BYTES * channels) * (Self::QUICKTIME_BLOCK_BYTES - 2) * 2,
            Self::Adx => bytes / (Self::ADX_BLOCK_BYTES * channels) * (Self::ADX_BLOCK_BYTES - 2) * 2,
            Self::G722 => bytes.saturating_mul(2) / channels,
            Self::Dfpwm => bytes.saturating_mul(8) / channels,
            Self::G726 { bits } => {
                let bits = if bits == 0 { 1 } else { bits as u64 };
                bytes.saturating_mul(8) / bits / channels
            }
        }
    }
}

/// Identifier of a codec as a container writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CodecId {
    /// `wFormatTag` of RIFF and ASF
    Wave(u16),
    FourCc([u8; 4]),
    /// Of Ogg and Matroska, whose names are too long
    Named(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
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
    /// SBC (Bluetooth). A packet is one frame.
    Sbc,
    /// `WavPack`, versions 4 and 5. A packet is all blocks for the same time. The sound of hybrid files is only nearly exact, because their correction files are not read.
    WavPack,
    /// Monkey's Audio. A packet is one frame, whose bytes are in the order in which they are read, not in that of the file. [`Track::codec_config`] is the version of the format, 1000 times as large, and the number of the level, both with 16 bits, little endian.
    Ape,
    /// Musepack with a stream of version 7. [`Track::codec_config`] is the header of the file up to the version of the encoder, 24 bytes. A packet is one frame behind its length of 20 bits, in the order in which the bits are read; an empty one stands for the silence behind the last frame.
    Musepack7,
    /// Musepack with a stream of version 8. [`Track::codec_config`] is the content of the packet `SH` without its checksum. A packet is the content of a packet `AP`, up to 16384 frames.
    Musepack8,
    /// Not a codec that this library knows.
    Other(CodecId),
}

impl Codec {
    /// Samples of one channel in a whole number of blocks and a last one that may be cut, for codecs whose blocks have the same size.
    #[cfg(any(
        feature = "adx",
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
            _ => None,
        }
    }
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pcm(layout) => layout.fmt(f),
            Self::Adpcm(AdpcmKind::Microsoft) => f.write_str("adpcm_ms"),
            Self::Adpcm(AdpcmKind::Ima) => f.write_str("adpcm_ima_wav"),
            Self::Adpcm(AdpcmKind::QuickTime) => f.write_str("adpcm_ima_qt"),
            Self::Adpcm(AdpcmKind::Adx) => f.write_str("adpcm_adx"),
            Self::Adpcm(AdpcmKind::G722) => f.write_str("adpcm_g722"),
            Self::Adpcm(AdpcmKind::G726 { .. }) => f.write_str("adpcm_g726"),
            Self::Adpcm(AdpcmKind::Dfpwm) => f.write_str("dfpwm"),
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
            Self::Sbc => f.write_str("sbc"),
            Self::WavPack => f.write_str("wavpack"),
            Self::Ape => f.write_str("ape"),
            Self::Musepack7 => f.write_str("musepack7"),
            Self::Musepack8 => f.write_str("musepack8"),
            Self::Other(CodecId::Wave(tag)) => write!(f, "wave_0x{tag:04x}"),
            Self::Other(CodecId::FourCc(id)) => write!(f, "{}", id.escape_ascii()),
            Self::Other(CodecId::Named(name)) => f.write_str(name),
        }
    }
}

/// Seconds per tick as a fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    #[cfg(all(any(feature = "mp4", feature = "matroska"), feature = "repair"))]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Samples of one channel that are to be played, without the delay and padding of the encoder. In Matroska it is the length that the file tells, which is rounded and may be wrong by some packets.
    pub samples: Option<u64>,
    /// Bytes of coded sound, when the container tells.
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

    /// Average bits per second of the coded sound.
    pub fn bit_rate(&self) -> Option<u64> {
        const BITS_PER_BYTE: u128 = 8;
        let (bytes, samples) = (self.coded_bytes?, self.samples.filter(|&samples| samples > 0)?);
        let rate = u128::from(bytes) * BITS_PER_BYTE * u128::from(self.sample_rate) / u128::from(samples);
        u64::try_from(rate).ok()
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
