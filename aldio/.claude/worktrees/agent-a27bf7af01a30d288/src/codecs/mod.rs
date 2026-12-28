//! Decoders of single packets.

#[cfg(feature = "aac")]
pub(crate) mod aac;
#[cfg(feature = "ac3")]
pub(crate) mod ac3;
#[cfg(feature = "adpcm")]
mod adpcm;
#[cfg(feature = "alac")]
pub(crate) mod alac;
#[cfg(feature = "ape")]
pub(crate) mod ape;
#[cfg(any(feature = "flac", feature = "ogg"))]
pub(crate) mod flac;
#[cfg(feature = "mp3")]
pub(crate) mod mpeg;
#[cfg(feature = "musepack")]
pub(crate) mod musepack;
#[cfg(feature = "nellymoser")]
pub(crate) mod nellymoser;
#[cfg(any(feature = "opus", feature = "ogg"))]
pub(crate) mod opus;
#[cfg(feature = "pcm")]
mod pcm;
#[cfg(feature = "sbc")]
pub(crate) mod sbc;
#[cfg(any(feature = "mp3", feature = "musepack"))]
mod synthesis;
#[cfg(any(feature = "vorbis", feature = "ogg"))]
pub(crate) mod vorbis;
#[cfg(feature = "wavpack")]
pub(crate) mod wavpack;

use crate::{
    control::Control,
    error::{Error, Result},
    media::{Codec, Packet, Track},
    samples::AudioBuffer,
};

/// Turns the packets of one track into samples.
///
/// An own implementation can be given to [`crate::AudioReader::with_decoder`].
pub trait Decoder: Send {
    /// Replaces the content of `out` by the sound that belongs to `packet`, which may be empty for the first packets of codecs whose packets overlap. After an error the content of `out` means nothing, and decoding may go on with the next packet.
    ///
    /// Offsets of errors are positions in the source, counted from [`Packet::offset`].
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()>;

    /// Forgets earlier packets, called when the next one does not follow the last one, after a seek or damage between packets.
    fn reset(&mut self);

    /// Samples that have to be decoded in front of a place before the output is exact there.
    fn preroll(&self) -> u32 {
        0
    }
}

/// Samples of a packet that tells itself that it is shorter than the others.
#[cfg(any(feature = "caf", feature = "cut"))]
pub(crate) fn told_samples(codec: Codec, packet: &[u8]) -> Option<u32> {
    match codec {
        #[cfg(feature = "alac")]
        Codec::Alac => alac::told_samples(packet),
        _ => {
            let _ = packet;
            None
        }
    }
}

/// MD5 that the coded sound carries of its native samples, in the form of [`AudioBuffer::write_bytes`].
#[cfg(feature = "check")]
pub(crate) fn stored_md5(track: &Track) -> Option<[u8; 16]> {
    match track.codec {
        #[cfg(feature = "flac")]
        Codec::Flac => flac::StreamInfo::parse(&track.codec_config, 0).ok()?.md5,
        _ => None,
    }
}

/// The decoder of this library for a track.
#[cfg_attr(
    not(any(feature = "ape", feature = "musepack")),
    expect(unused_variables, reason = "only packets of Monkey's Audio and Musepack are long")
)]
pub fn open(track: &Track, control: &Control) -> Result<Box<dyn Decoder>> {
    match track.codec {
        #[cfg(feature = "pcm")]
        Codec::Pcm(layout) => Ok(Box::new(pcm::PcmDecoder::new(track, layout)?)),
        #[cfg(feature = "adpcm")]
        Codec::Adpcm(kind) => Ok(Box::new(adpcm::AdpcmDecoder::new(track, kind)?)),
        #[cfg(feature = "flac")]
        Codec::Flac => Ok(Box::new(flac::FlacDecoder::new(track)?)),
        #[cfg(feature = "mp3")]
        Codec::Mp1 | Codec::Mp2 | Codec::Mp3 => Ok(Box::new(mpeg::MpegDecoder::new(track))),
        #[cfg(feature = "aac")]
        Codec::Aac => Ok(Box::new(aac::AacDecoder::new(track)?)),
        #[cfg(feature = "ac3")]
        Codec::Ac3 | Codec::Eac3 => Ok(Box::new(ac3::Ac3Decoder::default())),
        #[cfg(feature = "alac")]
        Codec::Alac => Ok(Box::new(alac::AlacDecoder::new(track)?)),
        #[cfg(feature = "vorbis")]
        Codec::Vorbis => Ok(Box::new(vorbis::VorbisDecoder::new(track)?)),
        #[cfg(feature = "opus")]
        Codec::Opus => Ok(Box::new(opus::OpusDecoder::new(track)?)),
        #[cfg(feature = "musepack")]
        Codec::Musepack7 => Ok(Box::new(musepack::Decoder7::new(track)?)),
        #[cfg(feature = "musepack")]
        Codec::Musepack8 => Ok(Box::new(musepack::Decoder8::new(track, &control.cancel)?)),
        #[cfg(feature = "nellymoser")]
        Codec::Nellymoser => Ok(Box::new(nellymoser::NellymoserDecoder::new(track))),
        #[cfg(feature = "sbc")]
        Codec::Sbc => Ok(Box::new(sbc::SbcDecoder::default())),
        #[cfg(feature = "wavpack")]
        Codec::WavPack => Ok(Box::new(wavpack::WavPackDecoder::new(track))),
        #[cfg(feature = "ape")]
        Codec::Ape => Ok(Box::new(ape::ApeDecoder::new(track, &control.cancel)?)),
        Codec::Other(_) => Err(Error::unsupported(format!("the codec {}", track.codec))),
        #[cfg(not(all(
            feature = "pcm",
            feature = "adpcm",
            feature = "flac",
            feature = "mp3",
            feature = "aac",
            feature = "ac3",
            feature = "alac",
            feature = "ape",
            feature = "vorbis",
            feature = "musepack",
            feature = "nellymoser",
            feature = "opus",
            feature = "sbc",
            feature = "wavpack"
        )))]
        _ => Err(Error::unsupported(format!(
            "the codec {} is not part of this build",
            track.codec
        ))),
    }
}
