//! Fewer channels made of many.

use alloc::{vec, vec::Vec};
use core::f32::consts::FRAC_1_SQRT_2;

use super::{AudioBuffer, AudioSpec, Channel, Channels, Sample, SampleFormat, Speakers};
use crate::error::{Error, ErrorKind, Result};

/// What [`crate::ReaderOptions::mix`] makes of the channels.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MixDown {
    /// Two channels as [`MixMatrix::stereo`] makes them. Sound with one channel keeps it.
    Stereo,
    /// One channel as [`MixMatrix::mono`] makes it.
    Mono,
    /// Own factors. Sound with another number of channels than the matrix expects is an error of the kind [`ErrorKind::InvalidRequest`].
    Matrix(MixMatrix),
}

/// How much of every channel goes into each new one.
#[derive(Debug, Clone, PartialEq)]
pub struct MixMatrix {
    from: u16,
    to: Channels,
    /// One row for each new channel.
    factors: Vec<f32>,
}

/// Shares of a loudspeaker in the left and the right channel, as ITU-R BS.775 gives them. The low frequencies are left out, and so are positions that are not known.
const SHARES: [(Speakers, [f32; 2]); 11] = [
    (Speakers::FRONT_LEFT, [1.0, 0.0]),
    (Speakers::FRONT_RIGHT, [0.0, 1.0]),
    (Speakers::FRONT_CENTER, [FRAC_1_SQRT_2; 2]),
    (Speakers::LOW_FREQUENCY, [0.0; 2]),
    (Speakers::BACK_LEFT, [FRAC_1_SQRT_2, 0.0]),
    (Speakers::BACK_RIGHT, [0.0, FRAC_1_SQRT_2]),
    (Speakers::FRONT_LEFT_OF_CENTER, [1.0, 0.0]),
    (Speakers::FRONT_RIGHT_OF_CENTER, [0.0, 1.0]),
    // It is shared out to both surrounds with 3 dB less, which lose 3 dB themselves.
    (Speakers::BACK_CENTER, [0.5; 2]),
    (Speakers::SIDE_LEFT, [FRAC_1_SQRT_2, 0.0]),
    (Speakers::SIDE_RIGHT, [0.0, FRAC_1_SQRT_2]),
];

impl MixMatrix {
    /// `factors` has one row for each new channel, with a factor for every old one in the order in which decoders deliver them.
    pub fn new(from: u16, to: Channels, factors: Vec<f32>) -> Result<Self> {
        let expected = usize::from(from) * usize::from(to.count());
        if expected == 0 || factors.len() != expected || !factors.iter().all(|factor| factor.is_finite()) {
            let message = "a matrix for mixing needs a finite factor for every pair of channels";
            return Err(Error::new(ErrorKind::InvalidRequest, message));
        }
        Ok(Self { from, to, factors })
    }

    /// The centre and the surrounds with 0.707 of their level, everything else as it is, and the channel of low frequencies with the given factor, usually 0. `None` when the places of the channels are not known.
    ///
    /// The sum may go beyond full scale, see [`Self::without_clipping`].
    pub fn stereo(from: Channels, low_frequency: f32) -> Option<Self> {
        let speakers = from.speakers()?;
        let mut sides = [Vec::new(), Vec::new()];
        for (speaker, mut shares) in SHARES {
            if !speakers.contains(speaker) {
                continue;
            }
            if speaker == Speakers::LOW_FREQUENCY {
                shares = [low_frequency; 2];
            }
            for (side, share) in sides.iter_mut().zip(shares) {
                side.push(share);
            }
        }
        // A single channel is the same on both sides, and nobody lowers it.
        if from == Channels::MONO {
            sides = [vec![1.0], vec![1.0]];
        }
        Self::new(from.count(), Channels::STEREO, sides.concat()).ok()
    }

    /// The mean of both channels of [`Self::stereo`].
    pub fn mono(from: Channels, low_frequency: f32) -> Option<Self> {
        let stereo = Self::stereo(from, low_frequency)?;
        let (left, right) = stereo.factors.split_at(stereo.factors.len() / 2);
        let factors = left.iter().zip(right).map(|(&a, &b)| f32::midpoint(a, b)).collect();
        Self::new(from.count(), Channels::MONO, factors).ok()
    }

    /// The same mixture, only quieter where all channels together could go beyond full scale.
    #[must_use]
    pub fn without_clipping(mut self) -> Self {
        let sums = self
            .rows()
            .map(|row| row.iter().map(|factor| factor.abs()).sum::<f32>());
        let loudest = sums.fold(1.0, f32::max);
        self.factors.iter_mut().for_each(|factor| *factor /= loudest);
        self
    }

    /// Channels of the mixture.
    pub const fn channels(&self) -> Channels {
        self.to
    }

    fn rows(&self) -> impl Iterator<Item = &[f32]> {
        self.factors.chunks_exact(usize::from(self.from).max(1))
    }

    /// Replaces the content of `out` by the mixture, whose values may lie beyond -1.0 and 1.0.
    pub fn apply(&self, sound: &AudioBuffer, out: &mut AudioBuffer) -> Result<()> {
        let spec = sound.spec();
        if spec.channels.count() != self.from {
            let message = "the matrix for mixing has another number of channels than the sound";
            return Err(Error::new(ErrorKind::InvalidRequest, message));
        }
        let planes = out.start_f32(spec.sample_rate, self.to, sound.len());
        for (plane, row) in planes.zip(self.rows()) {
            plane.fill(0.0);
            for (channel, &factor) in sound.channels().zip(row) {
                if factor != 0.0 {
                    add(plane, channel, spec.format, factor);
                }
            }
        }
        Ok(())
    }
}

fn add(plane: &mut [f32], channel: Channel<'_>, format: SampleFormat, factor: f32) {
    match (channel, format) {
        (Channel::Int(samples), SampleFormat::Int { bits }) => {
            let convert = f32::from_int(bits);
            for (to, &sample) in plane.iter_mut().zip(samples) {
                *to += convert(sample) * factor;
            }
        }
        (Channel::F32(samples), _) => {
            for (to, &sample) in plane.iter_mut().zip(samples) {
                *to += sample * factor;
            }
        }
        (Channel::F64(samples), _) => {
            for (to, &sample) in plane.iter_mut().zip(samples) {
                *to += f32::from_f64(sample) * factor;
            }
        }
        (Channel::Int(_), _) => {}
    }
}

/// Mixes blocks whose channels may change on the way.
#[derive(Debug, Default)]
pub(crate) struct Mixer {
    down: Option<MixDown>,
    /// For the channels of the last block, `None` when they stay as they are.
    matrix: Option<(Channels, Option<MixMatrix>)>,
    mixture: AudioBuffer,
}

impl Mixer {
    pub(crate) fn new(down: Option<MixDown>) -> Self {
        Self {
            down,
            ..Self::default()
        }
    }

    pub(crate) fn mix<'m>(&'m mut self, sound: &'m AudioBuffer) -> Result<&'m AudioBuffer> {
        let Some(down) = &self.down else {
            return Ok(sound);
        };
        let channels = sound.spec().channels;
        if self.matrix.as_ref().is_none_or(|(known, _)| *known != channels) {
            self.matrix = Some((channels, matrix_for(down, channels)?));
        }
        let Some((_, Some(matrix))) = &self.matrix else {
            return Ok(sound);
        };
        matrix.apply(sound, &mut self.mixture)?;
        Ok(&self.mixture)
    }

    /// What becomes of sound like this.
    pub(crate) fn spec_of(&self, spec: AudioSpec) -> AudioSpec {
        let matrix = self
            .down
            .as_ref()
            .and_then(|down| matrix_for(down, spec.channels).ok()?);
        matrix.map_or(spec, |matrix| AudioSpec {
            channels: matrix.to,
            format: SampleFormat::F32,
            ..spec
        })
    }
}

/// `None` when nothing has to be mixed.
fn matrix_for(down: &MixDown, channels: Channels) -> Result<Option<MixMatrix>> {
    let is_ready = match down {
        MixDown::Stereo => matches!(channels, Channels::MONO | Channels::STEREO),
        MixDown::Mono => channels == Channels::MONO,
        MixDown::Matrix(matrix) => return Ok(Some(matrix.clone())),
    };
    if is_ready {
        return Ok(None);
    }
    let matrix = if *down == MixDown::Stereo {
        MixMatrix::stereo(channels, 0.0)
    } else {
        MixMatrix::mono(channels, 0.0)
    };
    let unknown = || Error::unsupported("mixing channels whose places are not known");
    matrix.map(Some).ok_or_else(unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const SURROUND: Channels = Channels::with_mask(6, 0x3f);

    fn sound(channels: Channels, values: &[f32]) -> AudioBuffer {
        let mut sound = AudioBuffer::default();
        for (plane, &value) in sound.start_f32(RATE, channels, 3).zip(values) {
            plane.fill(value);
        }
        sound
    }

    fn mixed(down: MixDown, sound: &AudioBuffer) -> (AudioSpec, Vec<f32>) {
        let mut mixer = Mixer::new(Some(down));
        let mut samples = Vec::new();
        let mixture = mixer.mix(sound).unwrap();
        mixture.interleave(&mut samples);
        let spec = mixture.spec();
        assert_eq!(mixer.spec_of(sound.spec()), spec);
        (spec, samples)
    }

    #[test]
    fn surround_becomes_stereo_and_mono() {
        let sound = sound(SURROUND, &[0.5, 0.25, 0.1, 0.9, 0.2, 0.0]);
        let (left, right) = (0.5 + FRAC_1_SQRT_2 * (0.1 + 0.2), 0.25 + FRAC_1_SQRT_2 * 0.1);
        let (spec, samples) = mixed(MixDown::Stereo, &sound);
        assert_eq!((spec.channels, samples.len()), (Channels::STEREO, 6));
        assert!((samples[0] - left).abs() < 1e-6 && (samples[1] - right).abs() < 1e-6);
        let (spec, samples) = mixed(MixDown::Mono, &sound);
        assert_eq!((spec.channels, samples.len()), (Channels::MONO, 3));
        assert!((samples[2] - f32::midpoint(left, right)).abs() < 1e-6);
    }

    #[test]
    fn stereo_and_mono_stay_as_they_are() {
        let stereo = sound(Channels::STEREO, &[0.1, 0.2]);
        assert_eq!(mixed(MixDown::Stereo, &stereo).1, [0.1, 0.2, 0.1, 0.2, 0.1, 0.2]);
        let mono = sound(Channels::MONO, &[0.3]);
        for down in [MixDown::Stereo, MixDown::Mono] {
            assert_eq!(mixed(down, &mono).1, [0.3; 3]);
        }
    }

    #[test]
    fn a_matrix_without_clipping_stays_below_full_scale() {
        let matrix = MixMatrix::stereo(SURROUND, 0.5).unwrap().without_clipping();
        let loud = sound(SURROUND, &[1.0; 6]);
        let (_, samples) = mixed(MixDown::Matrix(matrix), &loud);
        assert!(samples.iter().all(|value| (value - 1.0).abs() < 1e-6));
    }

    #[test]
    fn senseless_requests_are_refused() {
        MixMatrix::new(2, Channels::MONO, vec![1.0]).unwrap_err();
        MixMatrix::new(1, Channels::MONO, vec![f32::NAN]).unwrap_err();
        assert_eq!(MixMatrix::stereo(Channels::new(5), 0.0), None);
        let own = MixMatrix::new(2, Channels::MONO, vec![0.5, 0.5]).unwrap();
        let mut mixer = Mixer::new(Some(MixDown::Matrix(own)));
        let error = mixer.mix(&sound(Channels::MONO, &[0.1])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    }
}
