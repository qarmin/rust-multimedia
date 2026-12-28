//! Silent packets that take exactly the bytes of damaged ones.

#[cfg(any(feature = "aac", feature = "ac3", feature = "alac", feature = "gsm", feature = "mp3"))]
use crate::codecs;
#[cfg(feature = "mp3")]
use crate::codecs::mpeg::header::FrameHeader;
#[cfg(feature = "gsm")]
use crate::media::GsmPacking;
#[cfg(any(feature = "aac", feature = "mp3"))]
use crate::{codecs::Decoder, samples::AudioBuffer};
use crate::{
    containers::ContainerFormat,
    media::{AdpcmKind, Codec, Packet, Track},
};

/// Writes silent packets for a track.
pub(super) enum Silencer {
    #[cfg(feature = "aac")]
    Aac(Box<codecs::aac::AacDecoder>),
    /// With the last good packet, empty at the start.
    #[cfg(feature = "ac3")]
    Ac3(Vec<u8>),
    #[cfg(feature = "alac")]
    Alac(codecs::alac::AlacConfig),
    /// Decodes good frames until it is known whether their checksums are right.
    #[cfg(feature = "mp3")]
    Mpeg(Box<codecs::mpeg::MpegDecoder>),
    #[cfg(feature = "gsm")]
    Gsm(GsmPacking),
    /// Zeros are a silent block in all kinds of ADPCM that have blocks, but for IMA with few bits.
    Zeros(AdpcmKind),
}

impl Silencer {
    #[cfg_attr(
        not(feature = "mp3"),
        expect(unused_variables, reason = "only MPEG audio depends on the container")
    )]
    pub(super) fn new(track: &Track, format: ContainerFormat) -> Option<Self> {
        match track.codec {
            #[cfg(feature = "aac")]
            Codec::Aac => codecs::aac::AacDecoder::new(track)
                .ok()
                .map(|decoder| Self::Aac(Box::new(decoder))),
            #[cfg(feature = "ac3")]
            Codec::Ac3 | Codec::Eac3 => Some(Self::Ac3(Vec::new())),
            #[cfg(feature = "alac")]
            Codec::Alac => codecs::alac::AlacConfig::parse(&track.codec_config)
                .ok()
                .map(Self::Alac),
            // The other containers with packets are written anew, which also mends what later frames miss.
            #[cfg(feature = "mp3")]
            Codec::Mp1 | Codec::Mp2 | Codec::Mp3
                if matches!(
                    format,
                    ContainerFormat::Avi | ContainerFormat::MpegPs | ContainerFormat::Wav | ContainerFormat::Wave64
                ) =>
            {
                Some(Self::Mpeg(Box::new(codecs::mpeg::MpegDecoder::new(track))))
            }
            #[cfg(feature = "gsm")]
            Codec::Gsm(packing) => Some(Self::Gsm(packing)),
            Codec::Adpcm(kind) if !kind.is_stream() => Some(Self::Zeros(kind)),
            _ => None,
        }
    }

    /// Whether something is nothing but whole packets of the codec.
    #[cfg(feature = "avi")]
    pub(super) fn is_whole(&self, data: &[u8]) -> bool {
        match self {
            #[cfg(feature = "ac3")]
            Self::Ac3(_) => codecs::ac3::rewrite::silent_packet(data).is_some(),
            #[cfg(feature = "mp3")]
            Self::Mpeg(_) => FrameHeader::parse(data).and_then(|header| header.frame_bytes(None)) == Some(data.len()),
            #[cfg(feature = "aac")]
            Self::Aac(_) => true,
            _ => false,
        }
    }

    /// Takes note of a good packet.
    #[cfg_attr(
        not(any(feature = "aac", feature = "ac3", feature = "mp3")),
        expect(
            clippy::unused_self,
            clippy::needless_pass_by_ref_mut,
            unused_variables,
            reason = "only HE-AAC, AC-3 and MPEG audio need it"
        )
    )]
    pub(super) fn went_on(&mut self, packet: &Packet<'_>) {
        #[cfg(feature = "ac3")]
        if let Self::Ac3(good) = self {
            good.clear();
            good.extend_from_slice(&packet.data);
        }
        #[cfg(feature = "aac")]
        if let Self::Aac(decoder) = self
            && (decoder.has_high_bands() || !decoder.is_described())
        {
            // The other decoder has already found the packet to be right.
            drop(decoder.verify(packet, &mut AudioBuffer::default()));
        }
        #[cfg(feature = "mp3")]
        if let Self::Mpeg(decoder) = self
            && !decoder.trusts_checksums()
            && FrameHeader::parse(&packet.data).is_some_and(|header| header.has_crc)
        {
            drop(decoder.verify(packet, &mut AudioBuffer::default()));
        }
    }

    /// A packet with the good start of a damaged one and silence behind it, and the ticks that are kept. `None` when nothing of it is known to be good.
    #[cfg_attr(
        not(feature = "ac3"),
        allow(
            clippy::unused_self,
            clippy::missing_const_for_fn,
            unused_variables,
            clippy::allow_attributes,
            reason = "only AC-3 has a checksum for a part of a frame"
        )
    )]
    pub(super) fn save_start(&self, packet: &Packet<'_>) -> Option<(Vec<u8>, i64)> {
        #[cfg(feature = "ac3")]
        if let Self::Ac3(good) = self
            && !good.is_empty()
        {
            let duration = i64::try_from(packet.duration?).ok()?;
            let (frame, share) = codecs::ac3::rewrite::with_good_start(&packet.data)?;
            // Behind the first frame of a longer packet others would be lost.
            return (frame.len() == packet.data.len()).then(|| (frame, share.of_duration(duration)));
        }
        None
    }

    pub(super) fn silence(&self, track: &Track, packet: &Packet<'_>) -> Option<Vec<u8>> {
        let len = packet.data.len();
        match self {
            #[cfg(feature = "aac")]
            Self::Aac(decoder) => decoder.silent_frame(&packet.data),
            #[cfg(feature = "ac3")]
            Self::Ac3(good) => {
                // The header of the damaged packet may be wrong.
                let model = if good.len() == len { good } else { &*packet.data };
                codecs::ac3::rewrite::silent_packet(model)
            }
            #[cfg(feature = "alac")]
            Self::Alac(config) => {
                let ticks = i64::try_from(packet.duration?).ok()?;
                let samples = track.time_base.to_samples(ticks, track.sample_rate);
                codecs::alac::rewrite::silent_packet(*config, u32::try_from(samples).ok()?, Some(len))
            }
            #[cfg(feature = "mp3")]
            Self::Mpeg(decoder) => {
                let header = FrameHeader::parse(&packet.data)?;
                let mut frame = packet.data.to_vec();
                codecs::mpeg::rewrite::silence(header, &mut frame, decoder.trusts_checksums());
                Some(frame)
            }
            #[cfg(feature = "gsm")]
            Self::Gsm(packing) => codecs::gsm::rewrite::silence(*packing, len),
            Self::Zeros(kind) => {
                let has_header = kind.samples_in(len as u64, track.channels.count()) > 0;
                has_header.then(|| match *kind {
                    AdpcmKind::ImaOf { bits } => silent_ima(bits, track.channels.count().into(), len),
                    _ => vec![0; len],
                })
            }
        }
    }
}

/// The smallest step is not 0 with 2 and 3 bits, so every second code has the other sign and takes it back.
fn silent_ima(bits: u8, channels: usize, len: usize) -> Vec<u8> {
    let pair_bits = usize::from(bits) * 2;
    let mut block = vec![0; len];
    let words = block.as_chunks_mut::<4>().0.iter_mut().skip(channels);
    for (index, word) in words.enumerate() {
        let start = index / channels.max(1) * u32::BITS as usize;
        let signs = (0..u32::BITS).filter(|&bit| (start + bit as usize + 1).is_multiple_of(pair_bits));
        *word = signs.fold(0_u32, |word, bit| word | 1 << bit).to_le_bytes();
    }
    block
}
