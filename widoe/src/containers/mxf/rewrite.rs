//! What other containers take over; new MXF files are not written.

use super::MxfDemuxer;
#[cfg(feature = "convert")]
use crate::containers::convert::{Pcm, PcmValue, SoundCodec, SoundSettings};
use crate::containers::rewrite::Rewrite;

impl<'a> Rewrite<'a> for MxfDemuxer<'a> {
    #[cfg(feature = "convert")]
    fn sample_name(&self, track: u32) -> Option<[u8; 4]> {
        let number = self.info.tracks.iter().position(|known| known.id == track)?;
        self.sources.get(number)?.described.sample_name
    }

    #[cfg(feature = "convert")]
    fn sound_settings(&self, track: u32) -> Option<SoundSettings> {
        const BITS: u32 = 8;
        let number = self.info.tracks.iter().position(|known| known.id == track)?;
        let crate::media::TrackKind::Audio { channels, .. } = self.info.tracks.get(number)?.kind else {
            return None;
        };
        let (_, block) = self.sources.get(number)?.described.samples?;
        let bits = u16::try_from(block.checked_mul(BITS)?.checked_div(channels.into())?).ok()?;
        let value = if u32::from(bits) == BITS {
            PcmValue::Unsigned
        } else {
            PcmValue::Signed
        };
        Pcm::new(bits, false, value).map(|pcm| SoundSettings::Codec(SoundCodec::Pcm(pcm)))
    }
}
