//! Decoders of single packets.

#[cfg(feature = "aac")]
pub(crate) mod aac;
#[cfg(feature = "ac3")]
pub(crate) mod ac3;
#[cfg(feature = "adpcm")]
pub(crate) mod adpcm;
#[cfg(feature = "alac")]
pub(crate) mod alac;
#[cfg(feature = "ape")]
pub(crate) mod ape;
#[cfg(feature = "dsd")]
mod dsd;
#[cfg(any(feature = "flac", feature = "ogg"))]
pub(crate) mod flac;
#[cfg(feature = "gsm")]
pub(crate) mod gsm;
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
#[cfg(any(feature = "speex", feature = "ogg"))]
pub(crate) mod speex;
#[cfg(any(feature = "mp3", feature = "musepack"))]
mod synthesis;
#[cfg(feature = "truehd")]
pub(crate) mod truehd;
#[cfg(any(feature = "vorbis", feature = "ogg"))]
pub(crate) mod vorbis;
#[cfg(feature = "wavpack")]
pub(crate) mod wavpack;

use alloc::{boxed::Box, format};

use crate::{
    control::Control,
    error::{Error, Result},
    media::{Codec, Packet, Track},
    samples::AudioBuffer,
};

/// Turns the packets of one track into samples.
///
/// An own implementation can be given to [`crate::AudioReader::with_decoder`] and [`crate::AudioReader::with_decoders`].
pub trait Decoder: Send {
    /// Replaces the content of `out` by the sound that belongs to `packet`, which may be empty for the first packets of codecs whose packets overlap. After an error the content of `out` means nothing, and decoding may go on with the next packet.
    ///
    /// Offsets of errors are positions in the source, counted from [`Packet::offset`].
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()>;

    /// Like [`Self::decode`] for a packet whose sound nobody hears, because it lies in front of the place of a seek by at least `ahead` samples. `out` gets the right length, but what it holds means nothing. Decoders whose packets depend on many others can save work here.
    fn prepare(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer, ahead: u64) -> Result<()> {
        let _ = ahead;
        self.decode(packet, out)
    }

    /// Like [`Self::decode`] when it only matters whether the packet is good: the errors are the same and `out` gets the right length, but what it holds means nothing. Sound is only right again behind [`Self::reset`] and [`Self::preroll`]. Decoders of lossy codecs, whose sound tells nothing about damage, can save most of their work here.
    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode(packet, out)
    }

    /// Fills `out` with the sound that was lost right in front of `packet`, when `packet` has a copy of it, and says whether it did. It is called before [`Self::decode`] of the same packet, and only with [`crate::ReaderOptions::conceal`]. What came before and could not be decoded may have changed the state in any way.
    fn recover(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<bool> {
        let _ = (packet, out);
        Ok(false)
    }

    /// Fills `out` with what is known to be good of a damaged packet and silence behind it, as long as the whole packet, and says whether anything is. It is called right after [`Self::decode`] of the same packet returned an error of damage.
    fn salvage(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> bool {
        let _ = (packet, out);
        false
    }

    /// Forgets earlier packets, called when the next one does not follow the last one, after a seek or damage between packets.
    fn reset(&mut self);

    /// Whether the sound keeps all of its range of levels, see [`crate::ReaderOptions::full_range`]. Decoders of codecs without gains for a smaller range have nothing to do.
    fn set_full_range(&mut self, is_full: bool) {
        let _ = is_full;
    }

    /// Samples that have to be decoded in front of a place before the output is exact there.
    fn preroll(&self) -> u32 {
        0
    }
}

/// Decodes a packet whose sound goes into an MD5, and only verifies all others.
#[cfg(feature = "check")]
pub(crate) fn judge(
    decoder: &mut dyn Decoder,
    packet: &Packet<'_>,
    out: &mut AudioBuffer,
    has_md5: bool,
) -> Result<()> {
    if has_md5 {
        decoder.decode(packet, out)
    } else {
        decoder.verify(packet, out)
    }
}

/// Samples of a packet that tells itself that it is shorter than the others.
#[cfg(any(feature = "caf", feature = "mp4", feature = "cut"))]
pub(crate) fn told_samples(codec: Codec, packet: &[u8]) -> Option<u32> {
    match codec {
        #[cfg(feature = "alac")]
        Codec::Alac => alac::told_samples(packet),
        #[cfg(feature = "flac")]
        Codec::Flac => flac::FrameHeader::parse(packet).map(|header| header.block_size.into()),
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
        #[cfg(feature = "gsm")]
        Codec::Gsm(packing) => Ok(Box::new(gsm::GsmDecoder::new(track, packing))),
        #[cfg(feature = "nellymoser")]
        Codec::Nellymoser => Ok(Box::new(nellymoser::NellymoserDecoder::new(track))),
        #[cfg(feature = "sbc")]
        Codec::Sbc => Ok(Box::new(sbc::SbcDecoder::default())),
        #[cfg(feature = "truehd")]
        Codec::TrueHd | Codec::Mlp => Ok(Box::new(truehd::TrueHdDecoder::new(track))),
        #[cfg(feature = "speex")]
        Codec::Speex => Ok(Box::new(speex::SpeexDecoder::new(track)?)),
        #[cfg(feature = "wavpack")]
        Codec::WavPack => Ok(Box::new(wavpack::WavPackDecoder::new(track))),
        #[cfg(feature = "ape")]
        Codec::Ape => Ok(Box::new(ape::ApeDecoder::new(track, &control.cancel)?)),
        #[cfg(feature = "dsd")]
        Codec::Dsd(layout) => Ok(Box::new(dsd::DsdDecoder::new(track, layout)?)),
        Codec::Other(_) => Err(Error::unsupported(format!("the codec {}", track.codec))),
        #[cfg(not(all(
            feature = "pcm",
            feature = "adpcm",
            feature = "dsd",
            feature = "flac",
            feature = "gsm",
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
            feature = "speex",
            feature = "truehd",
            feature = "wavpack"
        )))]
        _ => Err(Error::unsupported(format!(
            "the codec {} is not part of this build",
            track.codec
        ))),
    }
}
