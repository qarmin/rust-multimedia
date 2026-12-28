//! The description of the sound of a track, an entry of `stsd`.

use alloc::{format, vec::Vec};

use super::{
    boxes::{self, BoxPlace, Kind},
    tables::Units,
};
#[cfg(feature = "vorbis")]
use crate::codecs::vorbis::headers;
use crate::{
    bytes::ByteReader,
    containers::{
        apple::{MPEG_1_AUDIO, describe_aac, describe_alac, describe_flac, read_descriptors},
        channel_order::ChannelOrder,
    },
    error::{Error, Result},
    input::Input,
    media::{AdpcmKind, Codec, CodecId, Endian, GsmPacking, PcmEncoding, PcmLayout},
    samples::{Channels, SampleFormat},
};

#[derive(Debug, Clone)]
pub(crate) struct SoundEntry {
    pub(crate) codec: Codec,
    pub(crate) sample_rate: u32,
    pub(crate) channels: Channels,
    pub(crate) sample_format: SampleFormat,
    pub(crate) codec_config: Vec<u8>,
    /// Samples of one channel that the decoder gives for every packet, when that is always the same.
    pub(crate) packet_samples: Option<u32>,
    /// For codecs whose blocks have the same size.
    pub(crate) block: Option<Block>,
    /// Samples at the start that are not to be played when no edit says so.
    pub(crate) delay: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) bytes: u32,
    /// Samples of one channel.
    pub(crate) samples: u32,
}

/// Fields that all versions of the entry have.
const FIELDS_BYTES: u64 = 28;
/// What QuickTime adds in its versions 1 and 2.
const FIELDS_BYTES_1: u64 = 16;
const FIELDS_BYTES_2: u64 = 36;
const FULL_BOX_BYTES: usize = 4;
const WAVE: Kind = *b"wave";
/// Only QuickTime has it.
const CHANNELS: Kind = *b"chan";

/// Fields of version 2 for PCM.
#[derive(Debug, Clone, Copy)]
struct LinearPcm {
    bits: u32,
    flags: u32,
}

impl SoundEntry {
    /// `is_quicktime` says that the versions of the entry mean what they do in QuickTime.
    pub(super) fn read(input: &mut Input<'_>, entry: &BoxPlace, is_quicktime: bool) -> Result<Self> {
        let mut fields = entry.read(input, "the description of a track")?;
        fields.bytes(8)?;
        let version = fields.u16()?;
        fields.bytes(6)?;
        let mut channels = u32::from(fields.u16()?);
        let bits = u32::from(fields.u16()?);
        fields.bytes(4)?;
        let mut sample_rate = fields.u32()? >> 16;
        let mut linear = None;
        let mut packet_samples = 0;
        let mut frame_bytes = 0;
        let version = if is_quicktime { version } else { 0 };
        let more = match version {
            0 => 0,
            1 => {
                packet_samples = fields.u32()?;
                fields.u32()?;
                frame_bytes = fields.u32()?;
                FIELDS_BYTES_1
            }
            _ => {
                fields.u32()?;
                sample_rate = f64::from_bits(fields.u64()?) as u32;
                channels = fields.u32()?;
                fields.u32()?;
                linear = Some(LinearPcm {
                    bits: fields.u32()?,
                    flags: fields.u32()?,
                });
                FIELDS_BYTES_2
            }
        };
        let limit = input.control().limits.max_channels;
        let channels = u16::try_from(channels).ok().filter(|&channels| channels <= limit);
        let channels = channels.ok_or_else(|| Error::limit("the number of channels", limit))?;
        let mut sound = Self {
            codec: Codec::Other(CodecId::FourCc(entry.kind)),
            sample_rate,
            channels: Channels::new(channels.max(1)),
            sample_format: SampleFormat::F32,
            codec_config: Vec::new(),
            packet_samples: None,
            block: None,
            delay: 0,
        };
        let start = (entry.body.start + FIELDS_BYTES + more).min(entry.body.end);
        let mut children = boxes::all(input, start..entry.body.end)?;
        if let Some(wave) = children.iter().find(|child| child.kind == WAVE).cloned() {
            children.extend(boxes::all(input, wave.body)?);
        }
        if let Some(layout) = pcm_layout(input, entry.kind, bits, linear, &children)? {
            sound.codec = Codec::Pcm(layout);
            sound.sample_format = layout.sample_format();
            if let Some(chan) = children.iter().find(|child| child.kind == CHANNELS) {
                let mut fields = chan.read(input, "the channel layout")?;
                let layout = fields.bytes(FULL_BOX_BYTES).and_then(|_| fields.bytes(fields.left()));
                if let Some(order) = layout.ok().and_then(ChannelOrder::parse) {
                    order.describe(true, &mut sound.channels, &mut sound.codec_config);
                }
            }
            return Ok(sound);
        }
        let adpcm = match &entry.kind {
            b"ima4" => Some(AdpcmKind::QuickTime),
            b"ms\0\x02" => Some(AdpcmKind::Microsoft),
            b"ms\0\x11" => Some(AdpcmKind::Ima),
            _ => None,
        };
        if let Some(kind) = adpcm {
            sound.set_adpcm(kind, frame_bytes);
        }
        let gsm = match &entry.kind {
            b"agsm" => Some(GsmPacking::Bytes33),
            b"ms\0\x31" => Some(GsmPacking::Bytes65),
            _ => None,
        };
        if let Some(packing) = gsm.filter(|_| sound.channels.count() == 1) {
            sound.set_blocks(
                Codec::Gsm(packing),
                packing.packet_bytes(),
                packing.packet_samples().into(),
            );
        }
        if matches!(&entry.kind, b".mp3" | b".mp2" | b"ms\0U" | b"ms\0P") {
            sound.set_mpeg4(MPEG_1_AUDIO, &[]);
        }
        let surround = match &entry.kind {
            b"ac-3" | b"sac3" | b"ms\x20\0" => Some(Codec::Ac3),
            b"ec-3" => Some(Codec::Eac3),
            _ => None,
        };
        if let Some(codec) = surround {
            const FRAME_SAMPLES: u32 = 1536;
            sound.codec = codec;
            sound.packet_samples = Some(FRAME_SAMPLES);
        }
        if entry.kind == *b"mlpa" {
            sound.codec = Codec::TrueHd;
            sound.sample_format = SampleFormat::Int { bits: 24 };
        }
        for child in &children {
            sound.add_config(
                entry.kind,
                child.kind,
                &mut child.read(input, "the description of a codec")?,
            )?;
        }
        if matches!(sound.codec, Codec::Other(_) | Codec::Mp3) && packet_samples > 0 && frame_bytes > 0 {
            sound.block = Some(Block {
                bytes: frame_bytes,
                samples: packet_samples,
            });
        }
        let mace_bytes = match &entry.kind {
            b"MAC3" => Some(2),
            b"MAC6" => Some(1),
            _ => None,
        };
        if let Some(bytes) = mace_bytes {
            const SAMPLES: u32 = 6;
            sound.block = Some(Block {
                bytes: bytes * u32::from(sound.channels.count()),
                samples: SAMPLES,
            });
        }
        Ok(sound)
    }

    /// Whether one decoder plays both.
    pub(super) fn is_same_sound(&self, other: &Self) -> bool {
        self.codec == other.codec
            && match self.codec {
                // Their frames tell everything.
                Codec::Mp1 | Codec::Mp2 | Codec::Mp3 | Codec::Ac3 | Codec::Eac3 | Codec::TrueHd => true,
                Codec::Aac | Codec::Alac | Codec::Flac | Codec::Opus | Codec::Vorbis => {
                    self.codec_config == other.codec_config
                }
                _ => {
                    (self.sample_rate, &self.channels, &self.codec_config, self.block)
                        == (other.sample_rate, &other.channels, &other.codec_config, other.block)
                }
            }
    }

    /// What the table of samples counts.
    pub(crate) fn units(&self) -> Units {
        match (self.codec, self.block) {
            (Codec::Pcm(layout), _) => Units::Samples {
                bytes: u32::from(layout.bytes) * u32::from(self.channels.count()),
            },
            (Codec::Mp3, _) | (_, None) => Units::Packets,
            (_, Some(Block { bytes, samples })) => Units::Blocks { bytes, samples },
        }
    }

    fn add_config(&mut self, entry_kind: Kind, kind: Kind, data: &mut ByteReader<'_>) -> Result<()> {
        match &kind {
            b"esds" => {
                data.bytes(FULL_BOX_BYTES)?;
                if let Some((object_type, config)) = read_descriptors(data)? {
                    self.set_mpeg4(object_type, config);
                }
            }
            b"alac" => {
                data.bytes(FULL_BOX_BYTES)?;
                let config = data.bytes(data.left())?;
                self.codec = Codec::Alac;
                self.codec_config = config.to_vec();
                if let Some((rate, channels, bits)) = describe_alac(config) {
                    (self.sample_rate, self.channels) = (rate, channels);
                    self.sample_format = SampleFormat::Int { bits };
                }
            }
            b"dfLa" => {
                /// STREAMINFO is always the first block.
                const BLOCK_HEADER_BYTES: usize = 4;
                const STREAM_INFO_BYTES: usize = 34;
                data.bytes(FULL_BOX_BYTES + BLOCK_HEADER_BYTES)?;
                let config = data.bytes(STREAM_INFO_BYTES)?;
                self.codec = Codec::Flac;
                self.codec_config = config.to_vec();
                if let Some((rate, channels, bits)) = describe_flac(config) {
                    (self.sample_rate, self.channels) = (rate, channels);
                    self.sample_format = SampleFormat::Int { bits };
                }
            }
            b"dOps" => self.set_opus(data)?,
            _ if kind == entry_kind && self.codec == Codec::Adpcm(AdpcmKind::Microsoft) => {
                /// `WAVEFORMATEX`, in front of what belongs to the codec.
                const WAVE_FORMAT_BYTES: usize = 18;
                data.bytes(WAVE_FORMAT_BYTES.min(data.left()))?;
                self.codec_config = data.bytes(data.left())?.to_vec();
            }
            _ => {}
        }
        Ok(())
    }

    /// The box has the fields of `OpusHead` in the other order of bytes.
    fn set_opus(&mut self, data: &mut ByteReader<'_>) -> Result<()> {
        const RATE: u32 = 48_000;
        const VERSION: u8 = 0;
        const VERSION_OF_HEAD: u8 = 1;
        let [version, channels] = data.array()?;
        if version != VERSION {
            return Ok(());
        }
        let (skip, input_rate, gain) = (data.u16()?, data.u32()?, data.u16()?);
        self.codec = Codec::Opus;
        self.sample_rate = RATE;
        self.delay = skip.into();
        self.codec_config = [
            &b"OpusHead"[..],
            &[VERSION_OF_HEAD, channels],
            &skip.to_le_bytes(),
            &input_rate.to_le_bytes(),
            &gain.to_le_bytes(),
            data.bytes(data.left())?,
        ]
        .concat();
        #[cfg(feature = "opus")]
        if let Ok(head) = crate::codecs::opus::Head::parse(&self.codec_config) {
            self.channels = head.layout();
        }
        Ok(())
    }

    /// The codecs of WAV need the size of their blocks, `ima4` has only one.
    fn set_adpcm(&mut self, kind: AdpcmKind, frame_bytes: u32) {
        let channels = self.channels.count();
        let bytes = match kind {
            AdpcmKind::QuickTime => AdpcmKind::QUICKTIME_BLOCK_BYTES as u32 * u32::from(channels),
            _ => frame_bytes,
        };
        let samples = kind.samples_in(u64::from(bytes), channels);
        self.set_blocks(Codec::Adpcm(kind), bytes, samples);
    }

    fn set_blocks(&mut self, codec: Codec, bytes: u32, samples: u64) {
        self.codec = codec;
        self.sample_format = SampleFormat::I16;
        self.block = u32::try_from(samples)
            .ok()
            .filter(|&samples| samples > 0)
            .map(|samples| Block { bytes, samples });
    }

    /// Object types are registered at mp4ra.org.
    fn set_mpeg4(&mut self, object_type: u8, config: &[u8]) {
        const AAC_FRAME_SAMPLES: u32 = 1024;
        /// Not registered, but written by the programs that put Vorbis into MP4, with the headers as Matroska has them.
        const VORBIS: u8 = 0xdd;
        match object_type {
            0x40 | 0x67 => {
                self.codec = Codec::Aac;
                self.packet_samples = Some(AAC_FRAME_SAMPLES);
                self.codec_config = config.to_vec();
                if let Some((rate, channels)) = describe_aac(config) {
                    (self.sample_rate, self.channels) = (rate, channels);
                }
            }
            0x69 | MPEG_1_AUDIO => {
                const LOWEST_RATE_OF_LONG_FRAMES: u32 = 32_000;
                self.codec = Codec::Mp3;
                self.packet_samples = Some(if self.sample_rate < LOWEST_RATE_OF_LONG_FRAMES {
                    576
                } else {
                    1152
                });
            }
            VORBIS => {
                self.codec = Codec::Vorbis;
                self.codec_config = config.to_vec();
                #[cfg(feature = "vorbis")]
                if let Some((rate, channels)) = headers::describe(config) {
                    (self.sample_rate, self.channels) = (rate, channels);
                }
            }
            _ => {}
        }
    }
}

/// `None` for kinds that are no PCM.
fn pcm_layout(
    input: &mut Input<'_>,
    kind: Kind,
    bits: u32,
    linear: Option<LinearPcm>,
    children: &[BoxPlace],
) -> Result<Option<PcmLayout>> {
    const IS_FLOAT: u32 = 1;
    const IS_BIG_ENDIAN: u32 = 1 << 1;
    const IS_SIGNED: u32 = 1 << 2;
    use Endian::{Big, Little};
    use PcmEncoding::{ALaw, Float, MuLaw, Signed, Unsigned};
    let mut has_little_endian = false;
    let mut iso_bits = bits;
    for child in children {
        match &child.kind {
            b"enda" => has_little_endian = child.read(input, "the order of bytes")?.u16()? == 1,
            b"pcmC" => {
                let mut fields = child.read(input, "the description of PCM")?;
                fields.bytes(FULL_BOX_BYTES)?;
                let [flags, size] = fields.array()?;
                has_little_endian = flags & 1 == 1;
                iso_bits = u32::from(size);
            }
            _ => {}
        }
    }
    let named = if has_little_endian { Little } else { Big };
    let (encoding, endian, bits) = match &kind {
        b"sowt" => (Signed, Little, bits),
        b"twos" => (Signed, Big, bits),
        b"raw " | b"NONE" => (if bits > 8 { Signed } else { Unsigned }, Big, bits),
        b"in24" => (Signed, named, 24),
        b"in32" => (Signed, named, 32),
        b"fl32" => (Float, named, 32),
        b"fl64" => (Float, named, 64),
        b"alaw" => (ALaw, Little, 8),
        b"ulaw" => (MuLaw, Little, 8),
        b"ipcm" => (Signed, named, iso_bits),
        b"fpcm" => (Float, named, iso_bits),
        b"lpcm" => {
            let Some(LinearPcm { bits, flags }) = linear else {
                return Ok(None);
            };
            let encoding = if flags & IS_FLOAT != 0 {
                Float
            } else if flags & IS_SIGNED != 0 {
                Signed
            } else {
                Unsigned
            };
            let endian = if flags & IS_BIG_ENDIAN != 0 { Big } else { Little };
            (encoding, endian, bits)
        }
        _ => return Ok(None),
    };
    if !matches!(bits, 8 | 16 | 24 | 32 | 64) || encoding == Float && bits < 32 {
        return Err(Error::unsupported(format!("PCM with {bits} bits in MP4")));
    }
    Ok(Some(PcmLayout {
        encoding,
        endian,
        bytes: (bits / 8) as u8,
        bits: bits as u8,
    }))
}
