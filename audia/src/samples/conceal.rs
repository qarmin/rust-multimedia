//! Sound that goes on through short gaps.

use alloc::vec::Vec;

use super::{AudioSpec, Sample};

/// Below this a period has too few samples to be found.
const LEAST_RATE: u32 = 4000;
/// Limits the memory and the time that a senseless rate can ask for.
const MOST_RATE: u32 = 192_000;
/// The search for the period looks at about this many samples per second first.
const SEARCH_RATE: u32 = 16_000;

/// Lengths as parts of a second: the end of the sound that has to come again one period earlier.
const PATTERN: u32 = 100;
const SHORTEST_PERIOD: u32 = 400;
const LONGEST_PERIOD: u32 = 50;
/// How long the sound goes on at its full level.
const HOLD: u32 = 100;
/// How long it then takes to become silent.
const FADE: u32 = 20;
/// How long the sound behind a gap is mixed with what went on in it.
const BLEND: u32 = 200;

/// Repeats the last period of the sound in the place of silence that stands for lost sound, until it has faded away after 60 ms.
#[derive(Debug, Default)]
pub(crate) struct Concealer {
    is_on: bool,
    sample_rate: u32,
    channels: usize,
    /// The last interleaved samples, enough to find a period.
    recent: Vec<f32>,
    gap: Option<Gap>,
}

/// What goes on through a gap.
#[derive(Debug)]
struct Gap {
    /// One period of all channels, whose end leads to its start.
    cycle: Vec<f32>,
    /// What every channel would jump by at the start of the gap; it is taken back in `settling` samples.
    jump: Vec<f32>,
    settling: usize,
    hold: usize,
    fade: usize,
    blend: usize,
    /// Samples of one channel made so far.
    made: usize,
    /// Those of them that were mixed with sound behind the gap.
    blended: usize,
}

impl Concealer {
    pub(crate) fn new(is_on: bool) -> Self {
        Self {
            is_on,
            ..Self::default()
        }
    }

    /// Forgets all sound, because what follows does not go on from it.
    pub(crate) fn reset(&mut self) {
        self.recent.clear();
        self.gap = None;
    }

    /// Takes the next interleaved samples; `is_lost` when they are silence in the place of sound.
    pub(crate) fn pass<S: Sample>(&mut self, samples: &mut [S], spec: AudioSpec, is_lost: bool) {
        if !self.is_on {
            return;
        }
        let channels = usize::from(spec.channels.count()).max(1);
        if (self.sample_rate, self.channels) != (spec.sample_rate, channels) {
            self.reset();
            self.sample_rate = spec.sample_rate;
            self.channels = channels;
        }
        if is_lost {
            self.fill(samples);
        } else if let Some(mut gap) = self.gap.take()
            && gap.lead_over(samples, channels)
        {
            self.gap = Some(gap);
        }
        if !is_lost || self.gap.is_some() {
            self.remember(samples);
        }
    }

    fn fill<S: Sample>(&mut self, samples: &mut [S]) {
        if self.gap.as_ref().is_none_or(|gap| gap.blended > 0) {
            self.gap = Gap::behind(&self.recent, self.sample_rate, self.channels);
        }
        if let Some(gap) = &mut self.gap {
            for frame in samples.chunks_exact_mut(self.channels) {
                if gap.is_over() {
                    break;
                }
                gap.write(frame);
            }
        }
        if self.gap.as_ref().is_none_or(Gap::is_over) {
            self.reset();
        }
    }

    fn remember<S: Sample>(&mut self, samples: &[S]) {
        let rate = self.sample_rate.min(MOST_RATE);
        let most = (rate / PATTERN + rate / LONGEST_PERIOD) as usize * self.channels;
        let new = samples.get(samples.len().saturating_sub(most)..).unwrap_or_default();
        let kept = self.recent.len().min(most - new.len());
        self.recent.drain(..self.recent.len() - kept);
        self.recent.extend(new.iter().map(|sample| sample.into_f32()));
    }
}

impl Gap {
    /// `None` when there is too little sound to go on from.
    fn behind(recent: &[f32], sample_rate: u32, channels: usize) -> Option<Self> {
        if sample_rate < LEAST_RATE {
            return None;
        }
        let rate = sample_rate.min(MOST_RATE);
        let period = find_period(recent, rate, channels)?;
        let settling = period / 4;
        let (earlier, last) = recent.split_at_checked(recent.len().checked_sub(period * channels)?)?;
        let mut cycle = last.to_vec();
        let in_front = earlier.get(earlier.len().saturating_sub(settling * channels)..)?;
        let end = cycle.get_mut((period - settling) * channels..)?;
        for (index, (end, in_front)) in end
            .chunks_exact_mut(channels)
            .zip(in_front.chunks_exact(channels))
            .enumerate()
        {
            let share = (index + 1) as f32 / (settling + 1) as f32;
            for (end, in_front) in end.iter_mut().zip(in_front) {
                *end += (in_front - *end) * share;
            }
        }
        let jump = last
            .iter()
            .skip(last.len().saturating_sub(channels))
            .zip(earlier.iter().skip(earlier.len().saturating_sub(channels)))
            .map(|(last, earlier)| last - earlier)
            .collect();
        Some(Self {
            cycle,
            jump,
            settling,
            hold: (rate / HOLD) as usize,
            fade: (rate / FADE) as usize,
            blend: (rate / BLEND) as usize,
            made: 0,
            blended: 0,
        })
    }

    const fn is_over(&self) -> bool {
        self.made >= self.hold + self.fade
    }

    /// One sample of every channel; the caller counts it in `made`.
    fn frame(&self) -> impl Iterator<Item = f32> {
        let faded = self.made.saturating_sub(self.hold) as f32 / self.fade as f32;
        let level = (1.0 - faded).max(0.0);
        let unsettled = self.settling.saturating_sub(self.made) as f32 / self.settling.max(1) as f32;
        let channels = self.jump.len().max(1);
        let start = self.made * channels % self.cycle.len().max(1);
        let frame = self.cycle.get(start..).unwrap_or_default();
        frame
            .iter()
            .zip(&self.jump)
            .map(move |(sample, jump)| (sample + jump * unsettled) * level)
    }

    fn write<S: Sample>(&mut self, out: &mut [S]) {
        for (out, sample) in out.iter_mut().zip(self.frame()) {
            *out = S::from_f32(sample);
        }
        self.made += 1;
    }

    /// Mixes the start of the sound behind the gap with what went on in it; false when nothing is left to mix.
    fn lead_over<S: Sample>(&mut self, samples: &mut [S], channels: usize) -> bool {
        for frame in samples.chunks_exact_mut(channels) {
            if self.is_over() || self.blended >= self.blend {
                return false;
            }
            self.blended += 1;
            let share = self.blended as f32 / (self.blend + 1) as f32;
            for (out, old) in frame.iter_mut().zip(self.frame()) {
                *out = S::from_f32(old + (out.into_f32() - old) * share);
            }
            self.made += 1;
        }
        true
    }
}

/// The distance, in samples of one channel, at which the end of the sound looks most like what was in front of it.
fn find_period(recent: &[f32], rate: u32, channels: usize) -> Option<usize> {
    let mixed: Vec<f32> = recent
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>())
        .collect();
    let pattern_len = (rate / PATTERN) as usize;
    let shortest = (rate / SHORTEST_PERIOD) as usize;
    let longest = ((rate / LONGEST_PERIOD) as usize).min(mixed.len().checked_sub(pattern_len)?);
    if longest < shortest {
        return None;
    }
    let best = |periods: &mut dyn Iterator<Item = usize>, step: usize| {
        let mut best = (0.0, longest);
        for period in periods {
            let likeness = likeness(&mixed, period, pattern_len, step);
            if likeness > best.0 {
                best = (likeness, period);
            }
        }
        best.1
    };
    let step = (rate / SEARCH_RATE).max(1) as usize;
    let about = best(&mut (shortest..=longest).step_by(step), step);
    let mut near = about.saturating_sub(step).max(shortest)..=(about + step).min(longest);
    Some(best(&mut near, 1))
}

/// Square of the correlation of the last `len` samples with those `period` earlier, 0 when they run against each other. It is not divided by the energy of the last samples, which is the same for all periods.
fn likeness(samples: &[f32], period: usize, len: usize, step: usize) -> f32 {
    let start = samples.len().saturating_sub(len);
    let last = samples.get(start..).unwrap_or_default();
    let earlier = samples.get(start.saturating_sub(period)..).unwrap_or_default();
    let (mut product, mut energy) = (0.0_f32, 0.0_f32);
    for (last, earlier) in last.iter().zip(earlier).step_by(step) {
        product += last * earlier;
        energy += earlier * earlier;
    }
    if product > 0.0 && energy > 0.0 {
        product / energy * product
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use core::f32::consts::TAU;

    use super::*;
    use crate::samples::{Channels, SampleFormat};

    const RATE: u32 = 48_000;

    fn spec(channels: Channels) -> AudioSpec {
        AudioSpec {
            sample_rate: RATE,
            channels,
            format: SampleFormat::F32,
        }
    }

    fn tone(hertz: f32, count: usize) -> Vec<f32> {
        (0..count)
            .map(|index| 0.5 * (TAU * hertz * index as f32 / RATE as f32).sin())
            .collect()
    }

    /// Passes the sound on in packets, of which those in `lost` are silent.
    fn concealed(sound: &[f32], channels: Channels, packet: usize, lost: &[usize]) -> Vec<f32> {
        let mut concealer = Concealer::new(true);
        let mut out = sound.to_vec();
        let len = packet * usize::from(channels.count());
        for (index, samples) in out.chunks_mut(len).enumerate() {
            let is_lost = lost.contains(&index);
            if is_lost {
                samples.fill(0.0);
            }
            concealer.pass(samples, spec(channels), is_lost);
        }
        out
    }

    #[test]
    fn a_tone_goes_on() {
        for hertz in [100.0, 220.0, 440.0, 1000.0, 3000.0] {
            let sound = tone(hertz, 9600);
            let out = concealed(&sound, Channels::MONO, 480, &[5, 9]);
            for (index, (a, b)) in out.iter().zip(&sound).enumerate() {
                assert!((a - b).abs() < 0.1, "{hertz}: {index}, {a} {b}");
            }
            assert_eq!(out[..2400], sound[..2400]);
            assert_eq!(out[3200..4320], sound[3200..4320]);
        }
    }

    #[test]
    fn a_long_gap_becomes_silent() {
        let sound = tone(440.0, 19_200);
        let out = concealed(&sound, Channels::MONO, 960, &[2, 3, 4, 5, 6, 7]);
        let gap = &out[1920..7680];
        assert!(gap[..480].iter().any(|sample| sample.abs() > 0.4));
        assert!(gap[2880..].iter().all(|&sample| sample == 0.0));
        assert_eq!(out[7680..], sound[7680..]);
    }

    #[test]
    fn channels_stay_apart() {
        let sound: Vec<f32> = tone(500.0, 4800).into_iter().flat_map(|sample| [sample, 0.0]).collect();
        let out = concealed(&sound, Channels::STEREO, 480, &[4]);
        let (frames, _) = out.as_chunks::<2>();
        assert!(frames.iter().all(|frame| frame[1] == 0.0));
        assert!(frames[1920..2400].iter().any(|frame| frame[0].abs() > 0.4));
    }

    #[test]
    fn a_gap_without_sound_in_front_of_it_stays_silent() {
        let sound = tone(440.0, 4800);
        let out = concealed(&sound, Channels::MONO, 480, &[0, 1]);
        assert!(out[..960].iter().all(|&sample| sample == 0.0));
        assert_eq!(out[960..], sound[960..]);
    }

    #[test]
    fn nothing_changes_when_it_is_off_or_without_gaps() {
        let sound = tone(440.0, 4800);
        assert_eq!(concealed(&sound, Channels::MONO, 100, &[]), sound);
        let mut silence = [0_i16; 480];
        let mut concealer = Concealer::new(false);
        concealer.pass(&mut [1000_i16; 4800], spec(Channels::MONO), false);
        concealer.pass(&mut silence, spec(Channels::MONO), true);
        assert_eq!(silence, [0; 480]);
    }

    #[test]
    fn senseless_rates_and_short_blocks_do_no_harm() {
        for sample_rate in [1, 399, 4000, 11_025, u32::MAX] {
            let mut concealer = Concealer::new(true);
            for index in 0..5000 {
                let spec = AudioSpec {
                    sample_rate,
                    ..spec(Channels::STEREO)
                };
                concealer.pass(&mut [0.5_f32, f32::NAN], spec, index % 7 == 6);
            }
        }
    }
}
