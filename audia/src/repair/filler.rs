//! Makes silent packets of any length for the codecs that have them.

use crate::media::{AdpcmKind, Codec, PcmEncoding, PcmLayout, Track};
#[cfg(feature = "gsm")]
use crate::{codecs::gsm::rewrite::silence, media::GsmPacking};

/// Silence in one track, whose packets are told in the order of the new file.
pub(super) trait Filler {
    /// Silent packets are made like this one, until another good one comes.
    fn imitate(&mut self, _packet: &[u8]) {}

    /// Whether everything that a packet needs of earlier ones is there.
    fn has_all_of(&self, _packet: &[u8]) -> bool {
        true
    }

    /// Takes note of a good packet of the new file.
    fn went_on(&mut self, packet: &[u8]) {
        self.imitate(packet);
    }

    /// Silence in the place of a damaged packet that keeps what later ones need of it, or what is known to be good, for codecs that have such a thing.
    fn silence_in(&mut self, _packet: &[u8]) -> Option<Vec<u8>> {
        None
    }

    /// Earlier packets are not in the new file.
    #[cfg(feature = "flv")]
    fn forget(&mut self) {}

    /// A good packet follows the next silent one, or a silent one again.
    fn expect_good(&mut self, _is_good: bool) {}

    /// `None` when nothing can be made for a number of samples of one channel.
    fn silence(&mut self, len: u32) -> Option<Vec<u8>>;

    /// All silent packets in front of a good one, for codecs in which their lengths depend on their neighbours.
    #[cfg(feature = "matroska")]
    fn fill(&mut self, _missing: i64, _next: &[u8]) -> Option<Vec<Vec<u8>>> {
        None
    }
}

/// `None` for codecs without silence.
pub(super) fn filler_of(track: &Track) -> Option<Box<dyn Filler>> {
    match track.codec {
        #[cfg(feature = "aac")]
        Codec::Aac => Some(Box::new(aac::Aac::new(track)?)),
        #[cfg(feature = "ac3")]
        Codec::Ac3 | Codec::Eac3 => Some(Box::new(ac3::Ac3::default())),
        #[cfg(feature = "alac")]
        Codec::Alac => Some(Box::new(alac::Alac::new(track)?)),
        #[cfg(feature = "flac")]
        Codec::Flac => Some(Box::new(flac::Flac::new(track)?)),
        #[cfg(feature = "mp3")]
        Codec::Mp1 | Codec::Mp2 | Codec::Mp3 => Some(Box::new(mpeg::Mpeg::default())),
        #[cfg(feature = "opus")]
        Codec::Opus => Some(Box::new(opus::Opus::new(track))),
        #[cfg(feature = "truehd")]
        Codec::TrueHd | Codec::Mlp => Some(Box::new(TrueHd(None))),
        #[cfg(all(feature = "vorbis", feature = "matroska"))]
        Codec::Vorbis => Some(Box::new(vorbis::Vorbis::new(track)?)),
        #[cfg(all(feature = "wavpack", feature = "matroska"))]
        Codec::WavPack => Some(Box::new(wavpack::WavPack::default())),
        Codec::Pcm(layout) => Some(Box::new(Pcm {
            layout,
            channels: usize::from(track.channels.count()),
        })),
        Codec::Adpcm(AdpcmKind::Flash) => Some(Box::new(Flash::default())),
        Codec::Adpcm(kind) if !kind.is_stream() => Some(Box::new(Zeros(0))),
        #[cfg(feature = "gsm")]
        Codec::Gsm(packing) => Some(Box::new(Gsm(packing))),
        Codec::Nellymoser => Some(Box::new(Zeros(0))),
        _ => None,
    }
}

/// The configuration without what only fits the whole old sound; `None` when there is no such thing.
#[cfg_attr(
    not(feature = "flac"),
    allow(unused_variables, clippy::allow_attributes, reason = "only FLAC has a checksum")
)]
pub(super) fn forget_checksum(track: &Track) -> Option<Vec<u8>> {
    #[cfg(feature = "flac")]
    if track.codec == Codec::Flac {
        return crate::codecs::flac::rewrite::without_totals(&track.codec_config);
    }
    None
}

struct Pcm {
    layout: PcmLayout,
    channels: usize,
}

impl Filler for Pcm {
    fn silence(&mut self, len: u32) -> Option<Vec<u8>> {
        const MIDDLE: u8 = 0x80;
        let zero = match self.layout.encoding {
            PcmEncoding::Unsigned if self.layout.bytes == 1 => MIDDLE,
            PcmEncoding::Signed | PcmEncoding::Float => 0,
            _ => return None,
        };
        let bytes = usize::from(self.layout.bytes) * self.channels;
        Some(vec![zero; bytes.checked_mul(len as usize)?])
    }
}

/// Zeros are a silent block in all kinds of ADPCM that have blocks, and the lowest levels in Nellymoser. Holds the bytes of a packet.
struct Zeros(usize);

impl Filler for Zeros {
    fn imitate(&mut self, packet: &[u8]) {
        self.0 = packet.len();
    }

    fn silence_in(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        Some(vec![0; packet.len()])
    }

    fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
        (self.0 > 0).then(|| vec![0; self.0])
    }
}

/// Holds a silent unit.
#[cfg(feature = "truehd")]
struct TrueHd(Option<Vec<u8>>);

#[cfg(feature = "truehd")]
impl Filler for TrueHd {
    fn imitate(&mut self, packet: &[u8]) {
        if let Some(silent) = crate::codecs::truehd::rewrite::silent_unit(packet) {
            self.0 = Some(silent);
        }
    }

    fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
        self.0.clone()
    }
}

#[cfg(feature = "gsm")]
struct Gsm(GsmPacking);

#[cfg(feature = "gsm")]
impl Filler for Gsm {
    fn silence_in(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        silence(self.0, packet.len())
    }

    fn silence(&mut self, len: u32) -> Option<Vec<u8>> {
        let packets = len.div_ceil(self.0.packet_samples()) as usize;
        silence(self.0, packets.checked_mul(self.0.packet_bytes() as usize)?)
    }
}

/// Zeros with codes of 4 or 5 bits, whose smallest difference rounds to nothing. Holds the first byte and the length of a packet.
#[derive(Default)]
struct Flash(Option<(u8, usize)>);

impl Flash {
    fn silent(first: u8, bytes: usize) -> Option<Vec<u8>> {
        const LEAST_SILENT_BITS: u8 = 4;
        /// They tell the size of the codes.
        const SIZE_MASK: u8 = 0b1100_0000;
        let is_possible = AdpcmKind::flash_code_bits(first) >= LEAST_SILENT_BITS && bytes > 0;
        is_possible.then(|| {
            let mut packet = vec![0; bytes];
            packet.iter_mut().take(1).for_each(|byte| *byte = first & SIZE_MASK);
            packet
        })
    }
}

impl Filler for Flash {
    fn imitate(&mut self, packet: &[u8]) {
        self.0 = packet.first().map(|&first| (first, packet.len()));
    }

    fn silence_in(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        Self::silent(*packet.first()?, packet.len())
    }

    fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
        let (first, bytes) = self.0?;
        Self::silent(first, bytes)
    }
}

#[cfg(all(feature = "wavpack", feature = "matroska"))]
mod wavpack {
    use super::Filler;
    use crate::codecs::wavpack::rewrite::silent_packet;

    /// Holds the last good packet.
    #[derive(Default)]
    pub(super) struct WavPack(Vec<u8>);

    impl Filler for WavPack {
        fn imitate(&mut self, packet: &[u8]) {
            self.0.clear();
            self.0.extend_from_slice(packet);
        }

        fn silence(&mut self, len: u32) -> Option<Vec<u8>> {
            (len > 0 && !self.0.is_empty()).then(|| silent_packet(&self.0, len))
        }
    }
}

#[cfg(all(feature = "vorbis", feature = "matroska"))]
mod vorbis {
    use super::{Filler, Track};
    use crate::codecs::vorbis::Modes;

    pub(super) struct Vorbis {
        modes: Modes,
        channels: u16,
        /// Block of the last packet.
        last: Option<u16>,
    }

    impl Vorbis {
        pub(super) fn new(track: &Track) -> Option<Self> {
            Some(Self {
                modes: Modes::parse(&track.codec_config).ok()?,
                channels: track.channels.count(),
                last: None,
            })
        }
    }

    impl Filler for Vorbis {
        fn went_on(&mut self, packet: &[u8]) {
            self.last = self.modes.block(packet);
        }

        fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
            None
        }

        fn fill(&mut self, missing: i64, next: &[u8]) -> Option<Vec<Vec<u8>>> {
            self.modes.fill(self.last, missing, next, self.channels)
        }
    }
}

#[cfg(feature = "aac")]
mod aac {
    use std::borrow::Cow;

    use super::{Filler, Track};
    use crate::{
        codecs::{
            Decoder,
            aac::{AacDecoder, Ending},
        },
        media::{Packet, Trim},
        samples::AudioBuffer,
    };

    pub(super) struct Aac {
        decoder: AacDecoder,
        samples: AudioBuffer,
        ending: Ending,
    }

    impl Aac {
        pub(super) fn new(track: &Track) -> Option<Self> {
            Some(Self {
                decoder: AacDecoder::new(track).ok()?,
                samples: AudioBuffer::default(),
                ending: Ending::Quiet,
            })
        }
    }

    impl Filler for Aac {
        /// Silent packets go on from the high frequencies of the last good one.
        fn imitate(&mut self, packet: &[u8]) {
            if !self.decoder.has_high_bands() {
                return;
            }
            let packet = Packet {
                track: 0,
                offset: 0,
                time: None,
                duration: None,
                trim: Trim::default(),
                new_track: None,
                data: Cow::Borrowed(packet),
            };
            // Damage was already found by the one who decodes the sound, and leaves the levels as they were.
            drop(self.decoder.decode(&packet, &mut self.samples));
        }

        fn expect_good(&mut self, is_good: bool) {
            self.ending = if is_good { Ending::Remembered } else { Ending::Quiet };
        }

        fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
            self.decoder.shortest_silence(self.ending)
        }
    }
}

#[cfg(feature = "ac3")]
mod ac3 {
    use super::Filler;
    use crate::codecs::ac3::rewrite::{silent_packet, with_good_start};

    /// Holds the last good packet.
    #[derive(Default)]
    pub(super) struct Ac3(Vec<u8>);

    impl Filler for Ac3 {
        fn imitate(&mut self, packet: &[u8]) {
            self.0.clear();
            self.0.extend_from_slice(packet);
        }

        /// The good start of the packet stays.
        fn silence_in(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
            let (frame, _) = with_good_start(packet).filter(|_| !self.0.is_empty())?;
            (frame.len() == packet.len()).then_some(frame)
        }

        fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
            silent_packet(&self.0)
        }
    }
}

#[cfg(feature = "alac")]
mod alac {
    use super::{Filler, Track};
    use crate::codecs::alac::{AlacConfig, rewrite::silent_packet};

    pub(super) struct Alac(AlacConfig);

    impl Alac {
        pub(super) fn new(track: &Track) -> Option<Self> {
            AlacConfig::parse(&track.codec_config).ok().map(Self)
        }
    }

    impl Filler for Alac {
        fn silence(&mut self, len: u32) -> Option<Vec<u8>> {
            silent_packet(self.0, len, None)
        }
    }
}

#[cfg(feature = "flac")]
mod flac {
    use super::{Filler, Track};
    use crate::codecs::flac::{FrameHeader, StreamFormat, StreamInfo, rewrite};

    pub(super) struct Flac {
        format: StreamFormat,
        /// Start of a good frame and its header.
        model: Option<(Vec<u8>, FrameHeader)>,
        frames: u64,
        samples: u64,
    }

    impl Flac {
        pub(super) fn new(track: &Track) -> Option<Self> {
            Some(Self {
                format: StreamInfo::parse(&track.codec_config, 0).ok()?.format,
                model: None,
                frames: 0,
                samples: 0,
            })
        }

        fn count(&mut self, samples: u16) {
            self.frames += 1;
            self.samples += u64::from(samples);
        }
    }

    impl Filler for Flac {
        fn imitate(&mut self, packet: &[u8]) {
            if let Some(header) = FrameHeader::parse(packet) {
                let start = packet.iter().copied().take(FrameHeader::MAX_BYTES).collect();
                self.model = Some((start, header));
            }
        }

        fn went_on(&mut self, packet: &[u8]) {
            self.imitate(packet);
            let samples = self.model.as_ref().map_or(0, |(_, header)| header.block_size);
            self.count(samples);
        }

        fn silence(&mut self, len: u32) -> Option<Vec<u8>> {
            let (start, header) = self.model.as_ref()?;
            // The frame tells it better than a damaged description.
            let bits = header.format(Some(self.format))?.bits;
            let len = u16::try_from(len).ok().filter(|&len| len > 0)?;
            let number = if header.counts_samples {
                self.samples
            } else {
                self.frames
            };
            let mut frame = Vec::new();
            rewrite::silence(start, header, bits, number, len, &mut frame);
            self.count(len);
            Some(frame)
        }
    }
}

#[cfg(feature = "mp3")]
mod mpeg {
    use super::Filler;
    use crate::codecs::mpeg::{header::FrameHeader, layer3::MAX_BACK, rewrite};

    pub(super) struct Mpeg {
        model: Option<(Vec<u8>, FrameHeader)>,
        /// Bytes behind the last place where sound was lost, as far as frames can reach back.
        kept: usize,
    }

    impl Default for Mpeg {
        fn default() -> Self {
            Self {
                model: None,
                kept: MAX_BACK,
            }
        }
    }

    impl Mpeg {
        fn keep(&mut self, header: FrameHeader, packet: &[u8]) {
            self.kept = MAX_BACK.min(self.kept + rewrite::sound_bytes(header, packet));
        }
    }

    impl Filler for Mpeg {
        fn imitate(&mut self, packet: &[u8]) {
            if let Some(header) = FrameHeader::parse(packet) {
                self.model = Some((packet.to_vec(), header));
            }
        }

        fn has_all_of(&self, packet: &[u8]) -> bool {
            FrameHeader::parse(packet).is_none_or(|header| rewrite::back(header, packet) <= self.kept)
        }

        fn went_on(&mut self, packet: &[u8]) {
            self.imitate(packet);
            if let Some(header) = FrameHeader::parse(packet) {
                self.keep(header, packet);
            }
        }

        #[cfg(feature = "flv")]
        fn forget(&mut self) {
            self.kept = 0;
        }

        fn silence_in(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
            let header = FrameHeader::parse(packet)?;
            let (_, model) = self.model.as_ref()?;
            if !header.is_same_stream(*model) || header.frame_bytes(None) != Some(packet.len()) {
                return None;
            }
            let mut frame = packet.to_vec();
            rewrite::silence(header, &mut frame, true);
            self.keep(header, packet);
            Some(frame)
        }

        fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
            let (packet, header) = self.model.as_ref()?;
            let mut frame = vec![0; packet.len()];
            let start = FrameHeader::BYTES.min(packet.len());
            frame.get_mut(..start)?.copy_from_slice(packet.get(..start)?);
            rewrite::silence(*header, &mut frame, true);
            self.kept = 0;
            Some(frame)
        }
    }
}

#[cfg(feature = "opus")]
mod opus {
    use super::{Filler, Track};
    use crate::codecs::opus::{Head, empty};

    pub(super) struct Opus {
        model: Vec<u8>,
        streams: usize,
    }

    impl Opus {
        pub(super) fn new(track: &Track) -> Self {
            Self {
                model: Vec::new(),
                streams: Head::parse(&track.codec_config).map_or(1, |head| head.streams),
            }
        }
    }

    impl Filler for Opus {
        fn imitate(&mut self, packet: &[u8]) {
            self.model.clear();
            self.model.extend(packet);
        }

        fn silence(&mut self, _len: u32) -> Option<Vec<u8>> {
            empty(&self.model, self.streams)
        }
    }
}
