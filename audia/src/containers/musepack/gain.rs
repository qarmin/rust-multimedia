//! Loudness and peaks that both versions tell in front of the sound, apart from the tags.

use super::sv8;
use crate::{error::Result, input::Input};

/// Place of the four numbers in the header of version 7, behind its magic, the number of frames and the form.
const PLACE_7: u64 = 12;
const BYTES: usize = 8;
const GAINS_8: [u8; 2] = *b"RG";
const GAIN_VERSION: u8 = 1;
/// Version 8 tells the loudness instead of the change that brings the music to this level, in decibels.
const LEVEL: f64 = 64.82;
/// Version 7 counts in hundredths of a decibel, version 8 in these parts.
const STEPS_7: f64 = 100.0;
const STEPS_8: f64 = 256.0;
/// A peak of version 7, and before its logarithm one of version 8, that reaches the end of the scale.
const FULL_SCALE: f64 = 32768.0;

/// What was not measured is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Gain {
    /// Change of the level in decibels.
    pub(crate) gain: Option<f64>,
    /// 1 is the end of the scale.
    pub(crate) peak: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Gains {
    pub(crate) track: Gain,
    pub(crate) album: Gain,
}

/// The form of the four numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GainForm {
    Version7,
    Version8,
}

impl Gains {
    /// `start` is the place of the magic.
    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let Some((place, form)) = Self::find(input, start)? else {
            return Ok(Self::default());
        };
        let data = input.exactly(place, BYTES, "the gains")?.first_chunk();
        Ok(data.map_or_else(Self::default, |data| Self::parse(*data, form)))
    }

    /// Place of the four numbers. `None` for files of version 8 that do not have them.
    pub(crate) fn find(input: &mut Input<'_>, start: u64) -> Result<Option<(u64, GainForm)>> {
        if input.up_to(start, sv8::MAGIC.len())? != sv8::MAGIC {
            let place = start.saturating_add(PLACE_7);
            let is_there = input.up_to(place, BYTES)?.len() == BYTES;
            return Ok(is_there.then_some((place, GainForm::Version7)));
        }
        let end = input.size();
        let mut offset = start + sv8::MAGIC.len() as u64;
        loop {
            let (name, content) = sv8::read_header(input, offset, end)?;
            match name {
                GAINS_8 => {
                    let len = usize::try_from(content.end - content.start).unwrap_or(usize::MAX);
                    // Behind its own version of one byte.
                    let data = input.up_to(content.start, len.min(BYTES + 1))?;
                    let is_known = data.len() > BYTES && data.first() == Some(&GAIN_VERSION);
                    return Ok(is_known.then_some((content.start + 1, GainForm::Version8)));
                }
                sv8::SOUND | sv8::END => return Ok(None),
                _ => offset = content.end,
            }
        }
    }

    /// Version 7 has two words with the lowest byte first, each with the gain in its upper half.
    fn parse(data: [u8; BYTES], form: GainForm) -> Self {
        let ([track, album], _) = data.as_chunks::<{ BYTES / 2 }>() else {
            return Self::default();
        };
        let part = |&[a, b, c, d]: &[u8; BYTES / 2]| match (form, [a, b], [c, d]) {
            (GainForm::Version7, first, second) => {
                let (gain, peak) = (i16::from_le_bytes(second), u16::from_le_bytes(first));
                Gain {
                    gain: (gain != 0).then(|| f64::from(gain) / STEPS_7),
                    peak: (peak != 0).then(|| f64::from(peak) / FULL_SCALE),
                }
            }
            (GainForm::Version8, first, second) => {
                let (loudness, peak) = (u16::from_be_bytes(first), u16::from_be_bytes(second));
                Gain {
                    gain: (loudness != 0).then(|| LEVEL - f64::from(loudness) / STEPS_8),
                    peak: (peak != 0).then(|| 10_f64.powf(f64::from(peak) / STEPS_8 / 20.0) / FULL_SCALE),
                }
            }
        };
        Self {
            track: part(track),
            album: part(album),
        }
    }

    /// Numbers beyond the scale become the nearest one on it.
    #[cfg(feature = "tags")]
    pub(crate) fn to_bytes(self, form: GainForm) -> [u8; BYTES] {
        let part = |Gain { gain, peak }: Gain| match form {
            GainForm::Version7 => {
                let gain = gain.map_or(0, |gain| (gain * STEPS_7).round() as i16);
                let peak = peak.map_or(0, |peak| (peak * FULL_SCALE).round() as u16);
                [peak.to_le_bytes(), gain.to_le_bytes()]
            }
            GainForm::Version8 => {
                let loudness = gain.map_or(0, |gain| ((LEVEL - gain) * STEPS_8).round() as u16);
                let peak = peak.map_or(0, |peak| ((peak * FULL_SCALE).log10() * 20.0 * STEPS_8).round() as u16);
                [loudness.to_be_bytes(), peak.to_be_bytes()]
            }
        };
        let mut data = [0; BYTES];
        for (to, from) in data
            .iter_mut()
            .zip([part(self.track), part(self.album)].as_flattened().as_flattened())
        {
            *to = *from;
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_versions_tell_the_same() {
        let old = Gains::parse([0xff, 0x7f, 0x18, 0xfc, 0, 0, 0, 0], GainForm::Version7);
        assert_eq!(old.track.gain, Some(-10.0));
        assert!((old.track.peak.unwrap() - 1.0).abs() < 1e-3);
        assert_eq!(old.album, Gain::default());
        // The examples of the specification: 78.56 dB, and a peak of 0.96.
        let new = Gains::parse([0x4e, 0x8f, 0x59, 0xf5, 0, 0, 0, 0], GainForm::Version8);
        assert!((new.track.gain.unwrap() - (LEVEL - 78.56)).abs() < 0.01);
        assert!((new.track.peak.unwrap() - 0.96).abs() < 1e-3);
        assert_eq!(new.album, Gain::default());
    }

    #[cfg(feature = "tags")]
    #[test]
    fn written_gains_come_back() {
        for form in [GainForm::Version7, GainForm::Version8] {
            let bytes = [0x4e, 0x0f, 0x59, 0x15, 0, 0, 0, 0];
            assert_eq!(Gains::parse(bytes, form).to_bytes(form), bytes, "{form:?}");
        }
        let loud = Gain {
            gain: Some(-1000.0),
            peak: Some(5.0),
        };
        let gains = Gains {
            track: loud,
            album: Gain::default(),
        };
        assert_eq!(gains.to_bytes(GainForm::Version7), [0xff, 0xff, 0, 0x80, 0, 0, 0, 0]);
    }
}
