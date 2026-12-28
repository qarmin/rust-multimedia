//! The lowest band, 160 samples at 8 kHz: a voice as pulses that repeat, shaped by a filter.

use super::{
    Band, SUBFRAMES,
    enhance::{SPAN, enhance},
    filter::{HighPass, Random, Voice, level},
    lines::{between, read_low, to_filter},
    shapes::Shapes,
    tables::{COARSE_GAINS, COARSE_TAPS, FINE_GAINS, TAPS},
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

pub(super) const FRAME: usize = SUBFRAMES * SUBFRAME;
pub(super) const SUBFRAME: usize = 40;
const LEAST_PITCH: usize = 17;
const MOST_PITCH: usize = 144;
const PITCH_BITS: u32 = 7;
/// Kept in front of the frame: what the enhancer looks back to, twice the pitch with some samples around it, and the subframe by which the sound is delayed.
const PAST: usize = 2 * MOST_PITCH + SUBFRAME + AROUND;
const AROUND: usize = 6;
/// Behind the frame are zeros for the enhancer, which looks a little ahead.
pub(super) const EXCITATION: usize = PAST + FRAME + AROUND;
const MARGIN: f32 = 0.002;
/// Of the prediction, which only damaged packets exceed.
const MOST_PREDICTED: f32 = 32000.0;

/// How the pitch of a subframe is told.
#[derive(Debug, Clone, Copy)]
enum Pitch {
    /// Once for the frame, together with its strength.
    WithStrength,
    /// Once for the frame, with a coarse filter in every subframe.
    Once,
    /// In every subframe.
    Each { is_fine: bool },
}

/// How the level of a subframe differs from that of the frame.
#[derive(Debug, Clone, Copy)]
enum Gain {
    Same,
    Coarse,
    Fine,
}

/// One of the ways to code a frame.
struct Kind {
    pitch: Pitch,
    gain: Gain,
    has_fine_lines: bool,
    /// Noise without them.
    shapes: Option<&'static Shapes>,
    has_two_layers: bool,
    enhancement: Option<f32>,
}

const fn kind(pitch: Pitch, gain: Gain, shapes: &'static Shapes, enhancement: f32) -> Kind {
    Kind {
        pitch,
        gain,
        has_fine_lines: matches!(gain, Gain::Fine),
        shapes: Some(shapes),
        has_two_layers: false,
        enhancement: Some(enhancement),
    }
}

const COARSE_PITCH: Pitch = Pitch::Each { is_fine: false };
const FINE_PITCH: Pitch = Pitch::Each { is_fine: true };
/// Modes 1 to 8, in mode 0 nothing is sent.
const KINDS: [Kind; 8] = [
    Kind {
        pitch: Pitch::WithStrength,
        gain: Gain::Same,
        has_fine_lines: false,
        shapes: None,
        has_two_layers: false,
        enhancement: None,
    },
    kind(Pitch::Once, Gain::Same, &Shapes::FEW, 0.6),
    kind(COARSE_PITCH, Gain::Coarse, &Shapes::SOME, 0.55),
    kind(COARSE_PITCH, Gain::Coarse, &Shapes::MEDIUM, 0.45),
    kind(FINE_PITCH, Gain::Fine, &Shapes::SHORT, 0.25),
    kind(FINE_PITCH, Gain::Fine, &Shapes::MANY_SHORT, 0.15),
    Kind {
        has_two_layers: true,
        ..kind(FINE_PITCH, Gain::Fine, &Shapes::SHORT, 0.05)
    },
    kind(Pitch::WithStrength, Gain::Same, &Shapes::FEW_LONG, 0.5),
];
/// In which the voice is made of nothing but pulses and noise.
const VOCODER: u8 = 1;

/// What the whole frame tells about the pitch.
#[derive(Clone, Copy)]
struct FramePitch {
    distance: usize,
    strength: f32,
}

/// The pitch of a subframe and how strongly the sound repeats.
#[derive(Clone, Copy)]
struct Found {
    distance: usize,
    strength: f32,
}

/// Makes pulses at the distance of the pitch.
#[derive(Debug, Clone, Default)]
struct Pulses {
    /// Samples up to the next one, in the next subframe.
    wait: usize,
    last_pulse: f32,
    last_noise: f32,
    mean: f32,
}

impl Pulses {
    fn run(&mut self, subframe: &mut [f32], noise: &[f32], pitch: FramePitch, level: f32) {
        let strength = (1.5 * (pitch.strength - 0.2)).clamp(0.0, 1.0);
        let height = (2.0 * pitch.distance as f32).sqrt() * (strength * level);
        for (sample, &noise) in subframe.iter_mut().zip(noise) {
            let pulse = if self.wait == 0 { height } else { 0.0 };
            self.wait = self.wait.checked_sub(1).unwrap_or(pitch.distance - 1);
            let voiced = 0.7 * pulse + 0.3 * self.last_pulse;
            let mixed = voiced + (1.0 - 0.85 * strength) * noise - 0.15 * strength * self.last_noise;
            self.last_pulse = pulse;
            self.last_noise = noise;
            self.mean = 0.8 * self.mean + 0.2 * mixed;
            *sample = mixed - self.mean;
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Narrow {
    /// The sound before the filter of the voice.
    excitation: [f32; EXCITATION],
    lines: [f32; 10],
    voice: Voice<10>,
    high_pass: HighPass,
    random: Random,
    pulses: Pulses,
    /// Nothing was sent before, so that `lines` do not count.
    is_first: bool,
    is_paused: bool,
    ends: [f32; SUBFRAMES],
}

impl Narrow {
    pub(super) fn new(is_wide: bool) -> Self {
        Self {
            excitation: [0.0; EXCITATION],
            lines: [0.0; 10],
            voice: Voice::default(),
            high_pass: HighPass::new(is_wide),
            random: Random::default(),
            pulses: Pulses::default(),
            is_first: true,
            is_paused: false,
            ends: [0.0; SUBFRAMES],
        }
    }

    /// Fills the lowest band for one frame. `mode` was read before.
    pub(super) fn decode(&mut self, reader: &mut BitReader<'_>, mode: u8, band: &mut Band) {
        self.excitation.copy_within(FRAME.., 0);
        match KINDS.get(usize::from(mode).wrapping_sub(1)) {
            Some(kind) => self.decode_voice(reader, kind, mode == VOCODER, band),
            None => self.make_noise(band),
        }
        band.ends = self.ends;
        band.is_paused = self.is_paused;
        let new = self.excitation.get(PAST..PAST + FRAME).unwrap_or_default();
        for (value, subframe) in band.levels.iter_mut().zip(new.as_chunks::<SUBFRAME>().0) {
            *value = level(subframe);
        }
    }

    pub(super) fn is_broken(&self) -> bool {
        self.voice.is_broken()
    }

    /// Nothing was sent: noise as loud as the last frame.
    fn make_noise(&mut self, band: &mut Band) {
        let new = self.excitation.get_mut(PAST..PAST + FRAME).unwrap_or_default();
        let loudness = level(new);
        for (sample, out) in new.iter_mut().zip(&mut band.sound) {
            *sample = self.random.next(loudness);
            *out = *sample;
        }
        let filter = self.voice.widened(0.93);
        let kept = core::mem::replace(&mut self.voice.filter, filter);
        self.voice.run(band.sound.get_mut(..FRAME).unwrap_or_default());
        self.voice.filter = kept;
        band.innovation.fill(0.0);
        self.is_first = true;
    }

    fn decode_voice(&mut self, reader: &mut BitReader<'_>, kind: &Kind, is_vocoder: bool, band: &mut Band) {
        const PAUSE: u64 = 15;
        let lines = read_low(reader, kind.has_fine_lines);
        if self.is_first {
            self.lines = lines;
        }
        let distance = match kind.pitch {
            Pitch::Each { .. } => 0,
            Pitch::WithStrength | Pitch::Once => LEAST_PITCH + reader.bits(PITCH_BITS) as usize,
        };
        let strength = match kind.pitch {
            Pitch::WithStrength => 0.066_667 * reader.bits(4) as f32,
            Pitch::Each { .. } | Pitch::Once => 0.0,
        };
        let pitch = FramePitch { distance, strength };
        let loudness = (reader.bits(5) as f32 / 3.5).exp();
        self.is_paused = is_vocoder && reader.bits(4) == PAUSE;

        let mut best = Found {
            distance: 40,
            strength: 0.0,
        };
        for (index, noise) in band
            .innovation
            .as_chunks_mut::<SUBFRAME>()
            .0
            .iter_mut()
            .take(SUBFRAMES)
            .enumerate()
        {
            let place = PAST + index * SUBFRAME;
            let mut predicted = [0.0; SUBFRAME];
            let found = match kind.pitch {
                Pitch::WithStrength => self.repeat(place, pitch, &mut predicted),
                Pitch::Once => self.predict(reader, place, Some(distance), &COARSE_TAPS, &mut predicted),
                Pitch::Each { is_fine: false } => self.predict(reader, place, None, &COARSE_TAPS, &mut predicted),
                Pitch::Each { is_fine: true } => self.predict(reader, place, None, &TAPS, &mut predicted),
            };
            best = better(best, found);

            let gain = match kind.gain {
                Gain::Same => Some(&1.0),
                Gain::Coarse => COARSE_GAINS.get(reader.bits(1) as usize),
                Gain::Fine => FINE_GAINS.get(reader.bits(3) as usize),
            };
            let loudness_here = gain.copied().unwrap_or(1.0) * loudness;
            noise.fill(0.0);
            if let Some(shapes) = kind.shapes {
                shapes.add(reader, loudness_here, noise);
                if kind.has_two_layers {
                    shapes.add(reader, 0.454_545 * loudness_here, noise);
                }
            } else {
                noise.fill_with(|| self.random.next(1.0) * loudness_here);
            }
            let new = self.excitation.get_mut(place..place + SUBFRAME).unwrap_or_default();
            if is_vocoder {
                self.pulses.run(new, noise, pitch, loudness);
            } else {
                for (sample, (predicted, noise)) in new.iter_mut().zip(predicted.iter().zip(&*noise)) {
                    *sample = predicted + noise;
                }
            }
        }
        self.shape(&lines, best.distance, kind.enhancement, band);
    }

    /// Repeats the sound with one factor.
    fn repeat(&mut self, place: usize, pitch: FramePitch, predicted: &mut [f32; SUBFRAME]) -> Found {
        let strength = pitch.strength.min(0.99);
        for (index, sample) in predicted.iter_mut().enumerate() {
            let last = self.excitation.get(place + index - pitch.distance).copied();
            *sample = limited(last.unwrap_or(0.0) * strength);
            // The next ones may repeat this one.
            if let Some(new) = self.excitation.get_mut(place + index) {
                *new = *sample;
            }
        }
        Found {
            distance: pitch.distance,
            strength,
        }
    }

    /// Repeats the sound with a filter of three taps.
    fn predict(
        &self,
        reader: &mut BitReader<'_>,
        place: usize,
        distance: Option<usize>,
        table: &[i8],
        predicted: &mut [f32; SUBFRAME],
    ) -> Found {
        const TAPS: usize = 3;
        let distance = distance.unwrap_or_else(|| LEAST_PITCH + reader.bits(PITCH_BITS) as usize);
        let rows = table.len() / TAPS;
        let row = reader.bits(rows.ilog2()) as usize;
        let taps = table.as_chunks::<TAPS>().0.get(row).copied().unwrap_or_default();
        let taps = taps.map(|tap| f32::from(tap) / 64.0 + 0.5);
        // Behind the last known sample the distance counts twice, and what is not known even then is left out.
        for (tap, back) in taps.into_iter().zip([distance - 1, distance, distance + 1]) {
            for (index, sample) in predicted.iter_mut().enumerate().take(back + distance) {
                let back = if index < back { back } else { back + distance };
                *sample += tap * self.excitation.get(place + index - back).copied().unwrap_or(0.0);
            }
        }
        for sample in predicted {
            *sample = limited(*sample);
        }
        let [before, center, behind] = taps;
        let outer = |tap: f32| if tap > 0.0 { tap } else { -0.5 * tap };
        Found {
            distance,
            strength: center.abs() + outer(before) + outer(behind),
        }
    }

    /// Makes the sound from the excitation, one subframe late.
    fn shape(&mut self, lines: &[f32; 10], pitch: usize, enhancement: Option<f32>, band: &mut Band) {
        let sound = band.sound.get_mut(..FRAME).unwrap_or_default();
        for (index, out) in sound.as_chunks_mut::<SPAN>().0.iter_mut().enumerate() {
            let place = PAST - SUBFRAME + index * SPAN;
            if let Some(strength) = enhancement {
                out.copy_from_slice(&enhance(&self.excitation, place, pitch, strength));
            } else if let Some(plain) = self.excitation.get(place..place + SPAN) {
                out.copy_from_slice(plain);
            }
        }
        for (index, (subframe, end)) in sound
            .as_chunks_mut::<SUBFRAME>()
            .0
            .iter_mut()
            .zip(&mut self.ends)
            .enumerate()
        {
            self.voice.run(subframe);
            let share = (index + 1) as f32 / SUBFRAMES as f32;
            self.voice.filter = to_filter(&between(&self.lines, lines, share, MARGIN));
            let pairs = self.voice.filter.as_chunks::<2>().0.iter();
            *end = pairs.fold(1.0, |sum, [odd, even]| sum + (even - odd));
        }
        self.high_pass.run(sound);
        self.lines = *lines;
        self.is_first = false;
    }
}

/// Never outside of what the encoder can mean, and never without a value.
fn limited(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(-MOST_PREDICTED, MOST_PREDICTED)
    }
}

/// The pitch of the frame: the strongest one, but rather a part of a distance than a multiple.
fn better(best: Found, new: Found) -> Found {
    let is_multiple = |long: usize, short: usize| {
        [(2, 3), (3, 4), (4, 5)]
            .into_iter()
            .any(|(times, tolerance)| long.abs_diff(times * short) < tolerance)
    };
    let is_new_multiple = is_multiple(new.distance, best.distance);
    let is_new_part = is_multiple(best.distance, new.distance);
    let is_better = (new.strength > best.strength && !is_new_multiple)
        || (new.strength > 0.6 * best.strength && is_new_part)
        || (0.67 * new.strength > best.strength && is_new_multiple);
    if !is_better {
        return best;
    }
    Found {
        distance: new.distance,
        strength: new.strength.max(best.strength),
    }
}
