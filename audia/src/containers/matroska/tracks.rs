//! The description of the tracks.

use alloc::vec::Vec;

use super::{
    ebml::Element,
    ids::{
        AUDIO, BIT_DEPTH, CHANNELS, CODEC, CODEC_DELAY, CODEC_PRIVATE, COMPRESSION, COMPRESSION_ALGORITHM,
        COMPRESSION_SETTINGS, ENCODING, ENCODING_SCOPE, ENCODINGS, SAMPLE_RATE, TRACK, TRACK_IS_DEFAULT,
        TRACK_LANGUAGE, TRACK_LANGUAGE_TAG, TRACK_NAME, TRACK_NUMBER, TRACK_TYPE,
    },
    packing::Packing,
    timing::Timing,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    containers::apple::{describe_aac, describe_alac, describe_flac},
    error::{Error, Result},
    input::Input,
    media::{Codec, CodecId, Endian, PcmEncoding, PcmLayout, TimeBase, Track, TrackLabel},
    samples::{Channels, SampleFormat},
};

/// A track of sound and how its packets are to be read.
#[derive(Debug)]
pub(super) struct SoundTrack {
    pub(super) track: Track,
    pub(super) number: u64,
    /// Sound in front of the start that is not to be played, in nanoseconds.
    pub(super) delay: u64,
    pub(super) packing: Packing,
    pub(super) timing: Timing,
}

/// The fields of a track as they are written.
#[derive(Debug, Default)]
struct Fields {
    number: u64,
    kind: u64,
    codec: Vec<u8>,
    config: Vec<u8>,
    delay: u64,
    sample_rate: f64,
    channels: u64,
    bits: u64,
    packing: Packing,
    /// The configuration of the codec is compressed as well.
    has_packed_config: bool,
    is_unreadable: bool,
    name: Vec<u8>,
    language: Vec<u8>,
    language_tag: Vec<u8>,
    is_default: bool,
}

/// What else than sound a file has.
#[derive(Debug, Default)]
pub(super) struct Others {
    pub(super) are_there: bool,
    pub(super) videos: Vec<u64>,
}

/// Reads all tracks of sound and tells about others.
pub(super) fn read(input: &mut Input<'_>, tracks: Element, limit: u64) -> Result<(Vec<SoundTrack>, Others)> {
    const PICTURES: u64 = 1;
    const SOUND: u64 = 2;
    let mut found = Vec::new();
    let mut others = Others::default();
    for entry in tracks.children(input, limit)? {
        if entry.id != TRACK {
            continue;
        }
        let fields = Fields::read(input, entry, limit)?;
        if fields.kind == SOUND {
            found.push(fields.describe(found.len() as u32, input, entry.start)?);
        } else {
            others.are_there = true;
            if fields.kind == PICTURES {
                others.videos.push(fields.number);
            }
        }
    }
    Ok((found, others))
}

impl Fields {
    fn read(input: &mut Input<'_>, entry: Element, limit: u64) -> Result<Self> {
        const DEFAULT_RATE: f64 = 8000.0;
        let mut fields = Self {
            sample_rate: DEFAULT_RATE,
            channels: 1,
            // What RFC 9559 says when the elements are missing.
            language: b"eng".to_vec(),
            is_default: true,
            ..Self::default()
        };
        for field in entry.children(input, limit)? {
            match field.id {
                TRACK_NUMBER => fields.number = field.uint(input)?,
                TRACK_TYPE => fields.kind = field.uint(input)?,
                TRACK_NAME => fields.name = field.bytes(input)?.to_vec(),
                TRACK_LANGUAGE => fields.language = field.bytes(input)?.to_vec(),
                TRACK_LANGUAGE_TAG => fields.language_tag = field.bytes(input)?.to_vec(),
                TRACK_IS_DEFAULT => fields.is_default = field.uint(input)? != 0,
                CODEC => fields.codec = field.bytes(input)?.to_vec(),
                CODEC_PRIVATE => fields.config = field.bytes(input)?.to_vec(),
                CODEC_DELAY => fields.delay = field.uint(input)?,
                AUDIO => {
                    for field in field.children(input, limit)? {
                        match field.id {
                            SAMPLE_RATE => fields.sample_rate = field.float(input)?,
                            CHANNELS => fields.channels = field.uint(input)?,
                            BIT_DEPTH => fields.bits = field.uint(input)?,
                            _ => {}
                        }
                    }
                }
                ENCODINGS => fields.read_encodings(input, field, limit)?,
                _ => {}
            }
        }
        if fields.has_packed_config && !fields.is_unreadable {
            let control = input.control();
            let config = fields
                .packing
                .unpack(&fields.config, control.limits.max_packet_bytes, &control.cancel)?;
            let what = "the compressed configuration of a codec is damaged";
            let config = config.ok_or_else(|| Error::damaged(what, entry.start))?.into_owned();
            fields.config = config;
        }
        Ok(fields)
    }

    /// Reads how packets are packed. Encryption, old ways of compression and several ways at once cannot be undone.
    fn read_encodings(&mut self, input: &mut Input<'_>, encodings: Element, limit: u64) -> Result<()> {
        const ZLIB: u64 = 0;
        const LEFT_OUT_BYTES: u64 = 3;
        const PACKETS: u64 = 1;
        const CONFIG: u64 = 2;
        for encoding in encodings.children(input, limit)? {
            if encoding.id != ENCODING {
                continue;
            }
            let parts = encoding.children(input, limit)?;
            let Some(compression) = parts.iter().find(|part| part.id == COMPRESSION) else {
                self.is_unreadable = true;
                continue;
            };
            let scope = match parts.iter().find(|part| part.id == ENCODING_SCOPE) {
                Some(scope) => scope.uint(input)?,
                None => PACKETS,
            };
            let mut algorithm = ZLIB;
            let mut settings = Vec::new();
            for field in compression.children(input, limit)? {
                match field.id {
                    COMPRESSION_ALGORITHM => algorithm = field.uint(input)?,
                    COMPRESSION_SETTINGS => settings = field.bytes(input)?.to_vec(),
                    _ => {}
                }
            }
            let packing = match algorithm {
                ZLIB => Packing::Zlib,
                LEFT_OUT_BYTES if settings.is_empty() => continue,
                LEFT_OUT_BYTES => Packing::LeftOut(settings),
                _ => {
                    self.is_unreadable = true;
                    continue;
                }
            };
            let is_first = matches!(self.packing, Packing::Plain) && !self.has_packed_config;
            self.is_unreadable |= !is_first || scope & PACKETS == 0;
            self.has_packed_config = scope & CONFIG != 0;
            self.packing = packing;
        }
        Ok(())
    }

    fn describe(self, id: u32, input: &Input<'_>, offset: u64) -> Result<SoundTrack> {
        let limits = input.control().limits;
        let sample_rate = self.sample_rate.round() as u32;
        if sample_rate == 0 || self.channels == 0 {
            let what = "a track has no channels or a senseless sample rate";
            return Err(Error::damaged(what, offset));
        }
        let channels = u16::try_from(self.channels).ok();
        let channels = channels.filter(|&channels| channels <= limits.max_channels);
        let channels = channels.ok_or_else(|| Error::limit("the number of channels", limits.max_channels))?;
        let language = if self.language_tag.is_empty() {
            &self.language
        } else {
            &self.language_tag
        };
        let label = TrackLabel::new(language, &self.name, self.is_default);
        let mut sound = SoundTrack {
            track: Track {
                id,
                codec: Codec::Other(CodecId::Named("unknown")),
                sample_rate,
                channels: Channels::new(channels),
                sample_format: SampleFormat::F32,
                time_base: TimeBase::of_samples(sample_rate),
                samples: None,
                label,
                coded_bytes: None,
                codec_config: Vec::new(),
            },
            number: self.number,
            delay: self.delay,
            packing: self.packing,
            timing: Timing::Unknown,
        };
        if self.is_unreadable {
            sound.track.codec = Codec::Other(CodecId::Named("compressed or encrypted packets"));
            return Ok(sound);
        }
        // Strings may be filled up with zeros.
        let name = self.codec.split(|&byte| byte == 0).next().unwrap_or_default();
        sound.set_codec(name, &self.config, self.bits, &limits, offset)?;
        sound.track.time_base = TimeBase::of_samples(sound.track.sample_rate);
        Ok(sound)
    }
}

impl SoundTrack {
    fn set_codec(&mut self, name: &[u8], config: &[u8], bits: u64, limits: &crate::Limits, offset: u64) -> Result<()> {
        const SIGNED: PcmEncoding = PcmEncoding::Signed;
        match name {
            b"A_PCM/INT/LIT" if bits == 8 => self.set_pcm(PcmEncoding::Unsigned, Endian::Little, bits),
            b"A_PCM/INT/LIT" => self.set_pcm(SIGNED, Endian::Little, bits),
            b"A_PCM/INT/BIG" => self.set_pcm(SIGNED, Endian::Big, bits),
            b"A_PCM/FLOAT/IEEE" => self.set_pcm(PcmEncoding::Float, Endian::Little, bits),
            b"A_FLAC" => {
                /// `fLaC` and the header of the first block.
                const START_BYTES: usize = 8;
                const INFO_BYTES: usize = 34;
                let info = config.get(START_BYTES..START_BYTES + INFO_BYTES).unwrap_or_default();
                self.set(Codec::Flac, info, describe_flac(info));
                #[cfg(feature = "flac")]
                {
                    self.timing = Timing::Flac;
                }
            }
            b"A_ALAC" => {
                self.set(Codec::Alac, config, describe_alac(config));
                #[cfg(feature = "alac")]
                if let Ok(config) = crate::codecs::alac::AlacConfig::parse(config) {
                    self.timing = Timing::Alac(config.frame_samples);
                }
            }
            b"A_VORBIS" => {
                self.set(Codec::Vorbis, config, None);
                #[cfg(feature = "vorbis")]
                self.describe_vorbis(config);
            }
            b"A_MPEG/L1" | b"A_MPEG/L2" | b"A_MPEG/L3" => {
                self.track.codec = match name {
                    b"A_MPEG/L1" => Codec::Mp1,
                    b"A_MPEG/L2" => Codec::Mp2,
                    _ => Codec::Mp3,
                };
                #[cfg(feature = "mp3")]
                {
                    self.timing = Timing::Mpeg;
                }
            }
            // Some names go on with the version of the stream.
            name if name.starts_with(b"A_AC3") || name.starts_with(b"A_EAC3") => {
                self.track.codec = if name.starts_with(b"A_AC3") {
                    Codec::Ac3
                } else {
                    Codec::Eac3
                };
                #[cfg(feature = "ac3")]
                {
                    self.timing = Timing::Ac3;
                }
            }
            b"A_TRUEHD" | b"A_MLP" => {
                // TrueHD does not tell its bits, so all of them are decoded, whatever the original had.
                (self.track.codec, self.track.sample_format) = match (name, bits) {
                    (b"A_MLP", 16) => (Codec::Mlp, SampleFormat::I16),
                    (b"A_MLP", 20) => (Codec::Mlp, SampleFormat::Int { bits: 20 }),
                    (b"A_MLP", _) => (Codec::Mlp, SampleFormat::Int { bits: 24 }),
                    _ => (Codec::TrueHd, SampleFormat::Int { bits: 24 }),
                };
                #[cfg(feature = "truehd")]
                {
                    self.timing = Timing::TrueHd(crate::codecs::truehd::unit_samples(self.track.sample_rate) as u32);
                }
            }
            b"A_MS/ACM" => self.set_wave(config, limits, offset)?,
            name if name.starts_with(b"A_AAC") => {
                let old;
                let config = if config.is_empty() {
                    old = self.config_of_old_aac();
                    &old[..]
                } else {
                    config
                };
                self.set(Codec::Aac, config, None);
                if let Some(known) = describe_aac(config) {
                    (self.track.sample_rate, self.track.channels) = known;
                }
                #[cfg(feature = "aac")]
                {
                    const FRAME_SAMPLES: u32 = 1024;
                    self.timing = Timing::Same(FRAME_SAMPLES);
                }
            }
            #[cfg(feature = "wavpack")]
            b"A_WAVPACK4" if matches!(self.packing, Packing::Plain) => {
                self.track.codec = Codec::Other(CodecId::Named("wavpack of an unknown version"));
                if let Some(version) = crate::codecs::wavpack::stripped::version(config) {
                    self.track.codec = Codec::WavPack;
                    self.packing = Packing::WavPack(version);
                    self.timing = Timing::WavPack;
                    // The packets tell more.
                    self.track.sample_format = SampleFormat::Int {
                        bits: u8::try_from(bits)
                            .ok()
                            .filter(|bits| (1..=32).contains(bits))
                            .unwrap_or(16),
                    };
                }
            }
            b"A_OPUS" => {
                self.set(Codec::Opus, config, None);
                #[cfg(feature = "opus")]
                self.describe_opus(config);
            }
            name => {
                const OTHERS: [(&[u8], &str); 4] = [
                    (b"A_DTS", "dts"),
                    (b"A_TTA1", "tta"),
                    (b"A_WAVPACK4", "wavpack"),
                    (b"A_QUICKTIME", "quicktime"),
                ];
                if let Some((_, known)) = OTHERS.iter().find(|(id, _)| name.starts_with(id)) {
                    self.track.codec = Codec::Other(CodecId::Named(known));
                }
            }
        }
        Ok(())
    }

    fn set(&mut self, codec: Codec, config: &[u8], known: Option<(u32, Channels, u8)>) {
        self.track.codec = codec;
        self.track.codec_config = config.to_vec();
        if let Some((sample_rate, channels, bits)) = known {
            (self.track.sample_rate, self.track.channels) = (sample_rate, channels);
            self.track.sample_format = SampleFormat::Int { bits };
        }
    }

    fn set_pcm(&mut self, encoding: PcmEncoding, endian: Endian, bits: u64) {
        let Some(bits) = u8::try_from(bits).ok().filter(|&bits| (1..=64).contains(&bits)) else {
            return;
        };
        self.set_blocks(
            Codec::Pcm(PcmLayout {
                encoding,
                endian,
                bytes: bits.div_ceil(8),
                bits,
            }),
            u64::from(bits.div_ceil(8)) * u64::from(self.track.channels.count()),
        );
    }

    fn set_blocks(&mut self, codec: Codec, block_bytes: u64) {
        self.track.codec = codec;
        self.track.sample_format = match codec {
            Codec::Pcm(layout) => layout.sample_format(),
            _ => SampleFormat::I16,
        };
        self.timing = Timing::Blocks {
            codec,
            block_bytes,
            channels: self.track.channels.count(),
        };
    }

    #[cfg(feature = "wav")]
    fn set_wave(&mut self, config: &[u8], limits: &crate::Limits, offset: u64) -> Result<()> {
        let format = crate::containers::wav::parse_format(config, offset, limits)?;
        self.track.channels = format.channels;
        self.track.sample_rate = format.sample_rate;
        self.track.codec_config = format.codec_config;
        self.track.codec = format.codec;
        if matches!(format.codec, Codec::Pcm(_) | Codec::Adpcm(_) | Codec::Gsm(_)) {
            self.set_blocks(format.codec, u64::from(format.block_bytes));
        }
        Ok(())
    }

    #[cfg(not(feature = "wav"))]
    #[expect(clippy::unnecessary_wraps, reason = "reading the description of WAV may fail")]
    const fn set_wave(&mut self, _config: &[u8], _limits: &crate::Limits, _offset: u64) -> Result<()> {
        self.track.codec = Codec::Other(CodecId::Named("wave"));
        Ok(())
    }

    /// Old files only name the kind of AAC. The core is the same for all kinds that can be decoded.
    fn config_of_old_aac(&self) -> [u8; 2] {
        const RATES: [u32; 13] = [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350,
        ];
        const LOW_COMPLEXITY: u16 = 2;
        let rate = RATES
            .iter()
            .position(|&rate| rate == self.track.sample_rate)
            .unwrap_or(4) as u16;
        let channels = match self.track.channels.count() {
            8 => 7,
            count => count.min(7),
        };
        (LOW_COMPLEXITY << 11 | rate << 7 | channels << 3).to_be_bytes()
    }

    #[cfg(feature = "opus")]
    fn describe_opus(&mut self, config: &[u8]) {
        use crate::codecs::opus;
        self.track.sample_rate = opus::SAMPLE_RATE;
        if let Ok(head) = opus::Head::parse(config) {
            self.track.channels = head.layout();
        }
        self.timing = Timing::Opus;
    }

    #[cfg(feature = "vorbis")]
    fn describe_vorbis(&mut self, config: &[u8]) {
        use crate::codecs::vorbis::{Modes, headers};
        if let Some(form) = headers::describe(config) {
            (self.track.sample_rate, self.track.channels) = form;
        }
        if let Ok(modes) = Modes::parse(config) {
            self.timing = Timing::Vorbis { modes, last: None };
        }
    }
}
