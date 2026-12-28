//! Finds the frequency at which the spectrum of a sound breaks off. Lossy codecs leave out everything above a limit, which stays visible when their sound is stored in a lossless file.

use alloc::{vec, vec::Vec};
use core::{f32::consts::TAU, slice::ChunksExact};

use crate::fft::Spectrum;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

const SIZE: usize = 4096;
/// Energies are compared in bands of this many Hz.
const BAND: f32 = 100.0;
/// Bands in front of the edge that all have to be loud, because single tones have no end.
const NEAR: usize = 20;
/// Bands in between, because no filter is infinitely steep.
const EDGE: usize = 12;
/// Decibels between the quietest band in front of the edge and the loudest one behind it.
const LEAST_DROP: f32 = 25.0;
/// Below it an end is part of the music.
const LOWEST_END: f32 = 5000.0;
/// Windows with less energy for each sample are silent.
const SILENCE: f32 = 1e-7;
/// So quiet that rounding to 16 bits hides an edge.
const NOTHING: f64 = 1e-20;

pub(super) struct Ending {
    spectrum: Spectrum,
    window: Vec<f32>,
    /// The mean of all channels.
    samples: Vec<f32>,
    windowed: Vec<f32>,
    energies: Vec<f32>,
    /// Of the rate that is measured, the first one of the sound.
    sums: Vec<f64>,
    count: u64,
    rate: Option<u32>,
    is_measured: bool,
}

impl Default for Ending {
    fn default() -> Self {
        let hann = |index: usize| 0.5 - 0.5 * (TAU * index as f32 / SIZE as f32).cos();
        Self {
            spectrum: Spectrum::new(SIZE),
            window: (0..SIZE).map(hann).collect(),
            samples: Vec::with_capacity(SIZE),
            windowed: Vec::with_capacity(SIZE),
            energies: vec![0.0; SIZE / 2 + 1],
            sums: vec![0.0; SIZE / 2 + 1],
            count: 0,
            rate: None,
            is_measured: false,
        }
    }
}

impl Ending {
    pub(super) fn start(&mut self, rate: u32) {
        self.samples.clear();
        self.is_measured = *self.rate.get_or_insert(rate) == rate;
    }

    pub(super) fn push(&mut self, frames: ChunksExact<'_, f32>) {
        if !self.is_measured {
            return;
        }
        for frame in frames {
            let sum: f32 = frame.iter().filter(|sample| sample.is_finite()).sum();
            self.samples.push(sum / frame.len() as f32);
            if self.samples.len() == SIZE {
                self.add();
                self.samples.clear();
            }
        }
    }

    fn add(&mut self) {
        let energy: f32 = self.samples.iter().map(|sample| sample * sample).sum();
        if energy < SILENCE * SIZE as f32 || !energy.is_finite() {
            return;
        }
        self.windowed.clear();
        let samples = self.samples.iter().zip(&self.window);
        self.windowed.extend(samples.map(|(sample, factor)| sample * factor));
        self.spectrum.run(self.windowed.iter().copied(), &mut self.energies);
        for (sum, &energy) in self.sums.iter_mut().zip(&self.energies) {
            *sum += f64::from(energy) / f64::from(SIZE as u32);
        }
        self.count += 1;
    }

    pub(super) fn finish(&self) -> Option<u32> {
        let rate = self.rate? as f32;
        if self.count == 0 {
            return None;
        }
        let line = |frequency: f32| (frequency / rate * SIZE as f32).round() as usize;
        // Never narrower than a line, whatever rate a damaged file claims.
        let width = BAND.max(rate / SIZE as f32);
        let bands = (rate / 2.0 / width) as usize;
        let level = |band: usize| {
            let start = line(band as f32 * width);
            let lines = self.sums.get(start..line((band + 1) as f32 * width).max(start + 1))?;
            let mean = lines.iter().sum::<f64>() / lines.len().max(1) as f64 / self.count as f64;
            Some(10.0 * (mean + NOTHING).log10() as f32)
        };
        let levels: Vec<_> = (0..bands).map_while(level).collect();
        // The loudest band from each one to the end.
        let mut above = levels.clone();
        let mut loudest = f32::MIN;
        for level in above.iter_mut().rev() {
            loudest = loudest.max(*level);
            *level = loudest;
        }
        let lowest = (LOWEST_END / width) as usize;
        let (edge, quiet) = (lowest..levels.len()).find_map(|edge| {
            let before = levels.get(edge.checked_sub(NEAR)?..edge)?;
            let quietest = before.iter().copied().fold(f32::MAX, f32::min);
            (quietest - above.get(edge + EDGE)? >= LEAST_DROP).then_some((edge, quietest - LEAST_DROP / 2.0))
        })?;
        let end = levels.iter().skip(edge).position(|&level| level < quiet)?;
        Some(((edge + end) as f32 * width) as u32)
    }
}
