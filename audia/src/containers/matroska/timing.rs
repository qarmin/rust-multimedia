//! How long the packets of a codec are, which is more exact than the rounded times of the container.

#[cfg(feature = "vorbis")]
use crate::codecs::vorbis::Modes;
use crate::media::Codec;

#[derive(Debug, Clone)]
pub(crate) enum Timing {
    /// Codecs whose blocks have the same size.
    Blocks {
        codec: Codec,
        block_bytes: u64,
        channels: u16,
    },
    /// Always the same number of samples.
    #[cfg(feature = "aac")]
    Same(u32),
    /// The same number of samples but in the last packet, which tells it.
    #[cfg(feature = "alac")]
    Alac(u32),
    #[cfg(feature = "flac")]
    Flac,
    #[cfg(feature = "mp3")]
    Mpeg,
    #[cfg(feature = "vorbis")]
    Vorbis {
        modes: Modes,
        last: Option<u16>,
    },
    #[cfg(feature = "opus")]
    Opus,
    #[cfg(feature = "ac3")]
    Ac3,
    #[cfg(feature = "wavpack")]
    WavPack,
    /// Samples of a unit.
    #[cfg(feature = "truehd")]
    TrueHd(u32),
    Unknown,
}

impl Timing {
    /// Enough of a packet for [`Self::duration`].
    pub(crate) const BYTES: usize = 16;

    /// Samples in a packet of `len` bytes that begins with `start`, `None` when it does not tell.
    #[cfg_attr(
        not(any(
            feature = "vorbis",
            feature = "flac",
            feature = "mp3",
            feature = "alac",
            feature = "opus",
            feature = "ac3",
            feature = "truehd",
            feature = "wavpack"
        )),
        allow(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            clippy::allow_attributes,
            reason = "only some codecs look at the packet"
        )
    )]
    pub(crate) fn duration(&mut self, start: &[u8], len: u64) -> Option<u32> {
        match self {
            Self::Blocks {
                codec,
                block_bytes,
                channels,
            } => codec.samples_in(len, *block_bytes, *channels)?.try_into().ok(),
            #[cfg(feature = "aac")]
            Self::Same(samples) => Some(*samples),
            #[cfg(feature = "alac")]
            Self::Alac(samples) => {
                /// Tag, number and unused bits in front of the flag.
                const FLAG: u64 = 1 << (63 - 19);
                /// Behind the flag come 2 bits and one more flag.
                const LENGTH_SHIFT: u32 = 64 - 23 - 32;
                let bits = u64::from_be_bytes(*start.first_chunk()?);
                let told = (bits >> LENGTH_SHIFT) as u32;
                Some(if bits & FLAG == 0 { *samples } else { told.min(*samples) })
            }
            #[cfg(feature = "flac")]
            Self::Flac => crate::codecs::flac::FrameHeader::parse(start).map(|header| u32::from(header.block_size)),
            #[cfg(feature = "mp3")]
            Self::Mpeg => crate::codecs::mpeg::header::FrameHeader::parse(start)
                .map(crate::codecs::mpeg::header::FrameHeader::samples),
            #[cfg(feature = "vorbis")]
            Self::Vorbis { modes, last } => {
                let block = modes.block(start)?;
                let before = last.replace(block);
                Some(before.map_or(0, |before| (u32::from(before) + u32::from(block)) / 4))
            }
            #[cfg(feature = "opus")]
            Self::Opus => crate::codecs::opus::duration(start),
            #[cfg(feature = "ac3")]
            Self::Ac3 => crate::codecs::ac3::header::samples_in_packet(start, len),
            #[cfg(feature = "wavpack")]
            Self::WavPack => crate::codecs::wavpack::stripped::samples(start),
            #[cfg(feature = "truehd")]
            Self::TrueHd(samples) => crate::codecs::truehd::is_one_unit(start, len).then_some(*samples),
            Self::Unknown => None,
        }
    }

    /// Blocks of PCM can be cut anywhere between two samples, and long ones are, so that no packet takes long to decode.
    pub(super) fn most_bytes(&self) -> Option<u64> {
        const MOST_SAMPLES: u64 = 1 << 16;
        match self {
            Self::Blocks {
                codec: Codec::Pcm(_),
                block_bytes,
                ..
            } => Some(block_bytes.checked_mul(MOST_SAMPLES)?.max(1)),
            _ => None,
        }
    }

    /// Whether the first packet gives no sound when the ones before it are missing.
    pub(super) const fn needs_two_packets(&self) -> bool {
        match self {
            #[cfg(feature = "vorbis")]
            Self::Vorbis { .. } => true,
            _ => false,
        }
    }

    #[cfg_attr(
        not(feature = "vorbis"),
        allow(
            clippy::needless_pass_by_ref_mut,
            clippy::allow_attributes,
            reason = "only Vorbis looks back"
        )
    )]
    pub(super) const fn reset(&mut self) {
        match self {
            #[cfg(feature = "vorbis")]
            Self::Vorbis { last, .. } => *last = None,
            _ => {}
        }
    }
}
