//! Blocks at the sample rate that the application asks for.

use alloc::{collections::VecDeque, vec::Vec};
use core::mem;

use crate::{
    error::Result,
    samples::{AudioBuffer, AudioSpec, Concealer, Ratio, Resampler, SampleFormat, check_rate},
};

#[derive(Debug, Default)]
pub(super) struct Rates {
    wanted: Option<u32>,
    current: Option<Current>,
    /// The first new sample behind a seek and the old rate that its number was computed for.
    first: Option<(u64, u32)>,
    interleaved: Vec<f32>,
    ready: VecDeque<Made>,
}

/// Interleaved samples of the new rate.
#[derive(Debug)]
pub(super) struct Made {
    pub(super) samples: Vec<f32>,
    pub(super) spec: AudioSpec,
    /// Samples of one channel in front of them.
    pub(super) position: u64,
}

/// Sound whose rate and channels stay the same.
#[derive(Debug)]
struct Current {
    /// Of the old sound.
    spec: AudioSpec,
    change: Change,
}

#[derive(Debug)]
enum Change {
    /// The sound has the wanted rate.
    None,
    Resampled(Resampler),
}

impl Rates {
    pub(super) fn new(wanted: Option<u32>) -> Result<Self> {
        wanted.map_or(Ok(()), check_rate)?;
        Ok(Self {
            wanted,
            ..Self::default()
        })
    }

    pub(super) const fn is_wanted(&self) -> bool {
        self.wanted.is_some()
    }

    /// What becomes of sound like this.
    pub(super) fn spec_of(&self, spec: AudioSpec) -> AudioSpec {
        self.wanted.map_or(spec, |sample_rate| AudioSpec {
            sample_rate,
            format: SampleFormat::F32,
            ..spec
        })
    }

    /// Forgets all sound and says where to seek, so that the next new sample is the first one at or behind `sample`.
    pub(super) fn seek(&mut self, sample: u64, old_rate: u32) -> u64 {
        self.current = None;
        self.first = None;
        self.ready.clear();
        let Some(ratio) = self.ratio_from(old_rate) else {
            return sample;
        };
        let first = ratio.first_behind(sample);
        self.first = Some((first, old_rate));
        ratio.needed(first)
    }

    /// `None` when nothing changes, or when the change will be refused.
    fn ratio_from(&self, old_rate: u32) -> Option<Ratio> {
        let wanted = self.wanted.filter(|&wanted| wanted != old_rate)?;
        Ratio::new(old_rate, wanted).ok()
    }

    pub(super) fn next_ready(&mut self) -> Option<Made> {
        self.ready.pop_front()
    }

    /// Takes the next old sound; `is_lost` when it is silence in the place of sound.
    pub(super) fn push(
        &mut self,
        sound: &AudioBuffer,
        position: u64,
        concealer: &mut Concealer,
        is_lost: bool,
    ) -> Result<()> {
        let spec = sound.spec();
        let is_same = |known: AudioSpec| (known.sample_rate, known.channels) == (spec.sample_rate, spec.channels);
        if !self.current.as_ref().is_some_and(|current| is_same(current.spec)) {
            self.finish();
            let change = self.change_from(spec, position)?;
            self.current = Some(Current { spec, change });
        }
        self.interleaved.clear();
        sound.interleave(&mut self.interleaved);
        concealer.pass(&mut self.interleaved, spec, is_lost);
        let made = match self.current.as_mut().map(|current| &mut current.change) {
            Some(Change::Resampled(resampler)) => {
                let position = resampler.next();
                let mut samples = Vec::new();
                resampler.push(&self.interleaved, &mut samples);
                (samples, position)
            }
            Some(Change::None) | None => (mem::take(&mut self.interleaved), position),
        };
        self.add(made, spec);
        Ok(())
    }

    fn change_from(&mut self, spec: AudioSpec, position: u64) -> Result<Change> {
        let first = self.first.take();
        let Some(wanted) = self.wanted.filter(|&wanted| wanted != spec.sample_rate) else {
            return Ok(Change::None);
        };
        let ratio = Ratio::new(spec.sample_rate, wanted)?;
        let next = first
            .filter(|&(first, rate)| rate == spec.sample_rate && ratio.place(first).0 >= position)
            .map_or_else(|| ratio.first_behind(position), |(first, _)| first);
        let mut resampler = Resampler::new(spec.sample_rate, wanted, spec.channels.count())?;
        resampler.start_at(next, position);
        Ok(Change::Resampled(resampler))
    }

    /// Makes the last samples of the sound that was pushed; false when there is none.
    pub(super) fn finish(&mut self) -> bool {
        let Some(current) = self.current.take() else {
            return false;
        };
        if let Change::Resampled(mut resampler) = current.change {
            let position = resampler.next();
            let mut samples = Vec::new();
            resampler.finish(&mut samples);
            self.add((samples, position), current.spec);
        }
        true
    }

    fn add(&mut self, (samples, position): (Vec<f32>, u64), old: AudioSpec) {
        if !samples.is_empty() {
            let spec = self.spec_of(old);
            self.ready.push_back(Made {
                samples,
                spec,
                position,
            });
        }
    }
}
