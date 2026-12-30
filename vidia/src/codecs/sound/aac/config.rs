//! What the syntax of the packets depends on.

use super::super::aac_tables::BANDS;
use crate::decoders::common::blocks::bits::BitReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Profile {
    Main,
    LowComplexity,
    LongTermPrediction,
}

/// The parts of an `AudioSpecificConfig` that the syntax depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Config {
    pub(super) profile: Profile,
    pub(super) bands: (&'static [u16], &'static [u16]),
}

impl Config {
    /// `None` for the kinds of AAC that have another syntax.
    pub(in super::super) fn parse(config: &[u8]) -> Option<Self> {
        const MAIN: u32 = 1;
        const LOW_COMPLEXITY: u32 = 2;
        const LONG_TERM_PREDICTION: u32 = 4;
        const BAND_REPLICATION: u32 = 5;
        const PARAMETRIC_STEREO: u32 = 29;
        let mut bits = BitReader::new(config);
        let mut kind = object_type(&mut bits);
        let bands = sampling_bands(&mut bits)?;
        bits.skip(4);
        if matches!(kind, BAND_REPLICATION | PARAMETRIC_STEREO) {
            sampling_bands(&mut bits)?;
            kind = object_type(&mut bits);
        }
        let has_short_frames = bits.flag();
        let profile = match kind {
            MAIN => Profile::Main,
            LOW_COMPLEXITY => Profile::LowComplexity,
            LONG_TERM_PREDICTION => Profile::LongTermPrediction,
            _ => return None,
        };
        (!has_short_frames && !bits.is_overread()).then_some(Self { profile, bands })
    }
}

impl Config {
    #[cfg(all(
        feature = "repair",
        feature = "sound",
        feature = "mp4",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    ))]
    /// The usual kind, with the index of the sampling frequency.
    pub(in super::super) const fn low_complexity(frequency: usize) -> Self {
        Self {
            profile: Profile::LowComplexity,
            #[expect(clippy::indexing_slicing, reason = "only for constants")]
            bands: BANDS[frequency],
        }
    }

    /// From the profile and the index of the sampling frequency in the header of a frame.
    pub(in super::super) fn of_adts(profile: u8, frequency: u8) -> Option<Self> {
        let profile = match profile {
            0 => Profile::Main,
            1 => Profile::LowComplexity,
            3 => Profile::LongTermPrediction,
            _ => return None,
        };
        let bands = *BANDS.get(usize::from(frequency))?;
        Some(Self { profile, bands })
    }
}

fn object_type(bits: &mut BitReader<'_>) -> u32 {
    const ESCAPE: u32 = 31;
    match bits.read(5) {
        ESCAPE => ESCAPE + 1 + bits.read(6),
        kind => kind,
    }
}

fn sampling_bands(bits: &mut BitReader<'_>) -> Option<(&'static [u16], &'static [u16])> {
    const EXPLICIT: u32 = 15;
    /// Lowest rates that the tables of each index serve, table 4.82.
    const LOWEST: [u32; 11] = [
        92017, 75132, 55426, 46009, 37566, 27713, 23004, 18783, 13856, 11502, 9391,
    ];
    let index = match bits.read(4) {
        EXPLICIT => {
            let rate = bits.read(24);
            LOWEST.iter().position(|&lowest| rate >= lowest).unwrap_or(LOWEST.len())
        }
        index => index as usize,
    };
    BANDS.get(index).copied()
}

impl Config {
    /// `PRED_SFB_MAX`, table 4.150, which goes by the sampling frequency.
    pub(super) fn predicted_bands(&self) -> usize {
        const BANDS_BY_COUNT: [(usize, usize); 7] =
            [(41, 33), (47, 38), (49, 40), (51, 40), (43, 37), (40, 34), (0, 0)];
        const BANDS_AT_24000: usize = 41;
        let count = self.bands.0.len() - 1;
        if count == 47 && self.bands.1.len() - 1 == 15 {
            return BANDS_AT_24000;
        }
        let bands = BANDS_BY_COUNT.iter().find(|(bands, _)| *bands == count);
        bands.map_or(0, |&(_, predicted)| predicted)
    }
}
