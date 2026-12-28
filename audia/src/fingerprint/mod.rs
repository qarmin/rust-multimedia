//! Acoustic fingerprints: files that sound the same have nearly the same ones, whatever their format. They are those of Chromaprint, so they can be compared with fingerprints of AcoustID.
//!
//! ```no_run
//! # fn main() -> audia::Result<()> {
//! use audia::{FileSource, fingerprint::{
//!     CompareOptions, FingerprintOptions, Relation, RelationLimits, Shared, compare, fingerprint,
//! }};
//!
//! let options = FingerprintOptions::default();
//! let first = fingerprint(FileSource::open("song.flac")?, &options)?;
//! let second = fingerprint(FileSource::open("album.mp3")?, &options)?;
//! let parts = compare(&first, &second, &CompareOptions::default())?;
//! for part in &parts {
//!     println!("{:?} of the first is at {:?} of the second", part.first, part.second);
//! }
//! match Shared::new(&first, &second, &parts).relation(&RelationLimits::default()) {
//!     Relation::Same => println!("the same song"),
//!     Relation::FirstContainsSecond | Relation::SecondContainsFirst => println!("one is a part of the other"),
//!     Relation::Overlap => println!("some sound is in both"),
//!     Relation::Different => println!("nothing in common"),
//! }
//! # Ok(())
//! # }
//! ```

mod classifiers;
mod code;
mod compare;
mod index;
mod relation;
mod resample;

use alloc::{string::String, vec, vec::Vec};
use core::{f64::consts::PI, time::Duration};

use self::{
    classifiers::{Image, NOTES},
    resample::{RATE, Resampler},
};
pub use self::{
    compare::{CompareOptions, Match, compare},
    index::{Index, Similar},
    relation::{Relation, RelationLimits, Shared},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::{Error, Result},
    fft::Spectrum,
    reader::{AudioReader, ReaderOptions},
    source::Source,
};

/// Samples that are looked at together.
const FRAME: usize = 4096;
/// Samples from one moment to the next.
const STEP: usize = FRAME / 3;
const LOWEST: f64 = 28.0;
const HIGHEST: f64 = 3520.0;
/// The lowest A, with which an octave begins.
const LOWEST_A: f64 = 27.5;
/// Weights of five moments that are mixed.
const MIX: [f64; 5] = [0.25, 0.75, 1.0, 0.75, 0.25];
/// Moments with less energy are silent.
const SILENCE: f64 = 0.01;

/// Words of 32 bits, one for every eighth of a second.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Fingerprint {
    pub words: Vec<u32>,
}

impl Fingerprint {
    /// Time from one word to the next.
    pub const STEP: Duration = Duration::from_nanos(STEP as u64 * 1_000_000_000 / RATE as u64);

    /// The text that Chromaprint and AcoustID use.
    pub fn to_text(&self) -> String {
        code::encode(&self.words)
    }

    pub fn from_text(text: &str) -> Result<Self> {
        Ok(Self {
            words: code::decode(text)?,
        })
    }

    /// Length of the sound, up to about three seconds too short, because each word covers more than its own time.
    pub fn duration(&self) -> Duration {
        Self::time_of(self.words.len())
    }

    const fn bytes(&self) -> u64 {
        (self.words.len() * size_of::<u32>()) as u64
    }

    fn time_of(words: usize) -> Duration {
        Self::STEP.saturating_mul(u32::try_from(words).unwrap_or(u32::MAX))
    }
}

#[derive(Debug, Clone, Default)]
pub struct FingerprintOptions {
    pub reader: ReaderOptions,
    /// Only the first part of the sound. `None` takes all of it.
    pub max_duration: Option<Duration>,
}

/// Decodes a track and computes its fingerprint. It is empty when the sound is shorter than three seconds.
pub fn fingerprint(source: impl Source, options: &FingerprintOptions) -> Result<Fingerprint> {
    Ok(analyze(source, options)?.fingerprint)
}

/// Peak and RMS (of samples between -1 and 1) below which sound counts as silence.
const SILENT_PEAK: f64 = 0.01;
const SILENT_RMS: f64 = 0.001;

/// A fingerprint together with what the same pass over the sound tells about it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Analysis {
    pub fingerprint: Fingerprint,
    /// Exact length of the decoded sound, which [`Fingerprint::duration`] only approaches.
    pub duration: Duration,
    /// Root mean square of all samples.
    pub rms: f64,
    pub peak: f64,
}

impl Analysis {
    /// The whole track is practically silent, so that its fingerprint says nothing.
    pub fn is_silent(&self) -> bool {
        self.rms < SILENT_RMS && self.peak < SILENT_PEAK
    }
}

/// Like [`fingerprint`], and in the same pass measures the length and the loudness of the sound.  A track that gives no sound at all has an empty [`Analysis`].
pub fn analyze(source: impl Source, options: &FingerprintOptions) -> Result<Analysis> {
    let mut reader = AudioReader::new(source, &options.reader)?;
    let mut state = None::<(Fingerprinter, (u32, u16))>;
    let (mut seconds, mut samples, mut sum_squares, mut peak) = (0.0_f64, 0_u64, 0.0_f64, 0.0_f64);
    while let Some(block) = reader.next_block()? {
        if options.max_duration.is_some_and(|max| block.time() >= max) {
            break;
        }
        let form = (block.spec.sample_rate, block.spec.channels.count());
        let fingerprinter = match &mut state {
            Some((fingerprinter, old)) if *old == form => fingerprinter,
            Some((fingerprinter, old)) => {
                fingerprinter.change(form.0, form.1)?;
                *old = form;
                fingerprinter
            }
            None => &mut state.insert((Fingerprinter::new(form.0, form.1)?, form)).0,
        };
        fingerprinter.push(block.samples);
        seconds += block.samples.len() as f64 / f64::from(form.1.max(1)) / f64::from(form.0.max(1));
        samples += block.samples.len() as u64;
        for &sample in block.samples {
            let value = f64::from(sample);
            sum_squares += value * value;
            peak = peak.max(value.abs());
        }
    }
    let Some((fingerprinter, _)) = state else {
        return Ok(Analysis::default());
    };
    Ok(Analysis {
        fingerprint: fingerprinter.finish(),
        duration: Duration::try_from_secs_f64(seconds).unwrap_or_default(),
        rms: if samples > 0 {
            (sum_squares / samples as f64).sqrt()
        } else {
            0.0
        },
        peak,
    })
}

/// Computes a fingerprint piece by piece.
#[derive(Debug)]
pub struct Fingerprinter {
    channels: usize,
    resampler: Resampler,
    /// Sound of which no whole frame was made yet.
    samples: Vec<f32>,
    window: Vec<f32>,
    spectrum: Spectrum,
    energies: Vec<f32>,
    /// Note of each frequency from the lowest one on.
    notes: Vec<usize>,
    first_frequency: usize,
    /// Notes of the last moments.
    recent: [[f64; NOTES]; MIX.len()],
    moments: usize,
    image: Image,
    words: Vec<u32>,
}

impl Fingerprinter {
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self> {
        let width = f64::from(RATE) / FRAME as f64;
        let index = |frequency: f64| (frequency / width).round() as usize;
        let note = |index: usize| {
            let octave = (index as f64 * width / LOWEST_A).log2();
            ((octave - octave.floor()) * NOTES as f64) as usize
        };
        let window = |index: usize| 0.54 - 0.46 * (2.0 * PI * index as f64 / (FRAME - 1) as f64).cos();
        Ok(Self {
            channels: usize::from(channels).max(1),
            resampler: Resampler::new(sample_rate)?,
            samples: Vec::new(),
            window: (0..FRAME).map(|index| window(index) as f32).collect(),
            spectrum: Spectrum::new(FRAME),
            energies: vec![0.0; FRAME / 2 + 1],
            notes: (index(LOWEST)..index(HIGHEST)).map(note).collect(),
            first_frequency: index(LOWEST),
            recent: Default::default(),
            moments: 0,
            image: Image::default(),
            words: Vec::new(),
        })
    }

    /// The following samples have another form.
    pub fn change(&mut self, sample_rate: u32, channels: u16) -> Result<()> {
        self.resampler = Resampler::new(sample_rate)?;
        self.channels = usize::from(channels).max(1);
        Ok(())
    }

    /// Takes interleaved samples of all channels.
    pub fn push(&mut self, samples: &[f32]) {
        let factor = 1.0 / self.channels as f32;
        // A sample that is no number would silence everything behind it.
        let clean = |sample: f32| {
            if sample.is_finite() {
                sample.clamp(-8.0, 8.0)
            } else {
                0.0
            }
        };
        let mono = samples
            .chunks_exact(self.channels)
            .map(|moment| clean(moment.iter().sum::<f32>() * factor));
        self.resampler.push(mono, &mut self.samples);
        let mut start = 0;
        while let Some(frame) = self.samples.get(start..start + FRAME) {
            let windowed = frame.iter().zip(&self.window).map(|(sample, factor)| sample * factor);
            self.spectrum.run(windowed, &mut self.energies);
            let mut notes = [0.0; NOTES];
            let energies = self.energies.iter().skip(self.first_frequency);
            for (&note, &energy) in self.notes.iter().zip(energies) {
                if let Some(sum) = notes.get_mut(note) {
                    *sum += f64::from(energy);
                }
            }
            self.add_moment(notes);
            start += STEP;
        }
        self.samples.drain(..start);
    }

    fn add_moment(&mut self, notes: [f64; NOTES]) {
        self.recent.rotate_left(1);
        if let Some(last) = self.recent.last_mut() {
            *last = notes;
        }
        self.moments += 1;
        if self.moments < MIX.len() {
            return;
        }
        let mut mixed = [0.0; NOTES];
        for (notes, weight) in self.recent.iter().zip(MIX) {
            for (to, from) in mixed.iter_mut().zip(notes) {
                *to += from * weight;
            }
        }
        let length = mixed.iter().map(|value| value * value).sum::<f64>().sqrt();
        let factor = if length < SILENCE { 0.0 } else { 1.0 / length };
        for value in &mut mixed {
            *value *= factor;
        }
        self.words.extend(self.image.push(&mixed));
    }

    pub fn finish(self) -> Fingerprint {
        Fingerprint { words: self.words }
    }
}

/// A place in the sound, given in words.
fn range_of(start: usize, len: usize) -> core::ops::Range<Duration> {
    Fingerprint::time_of(start)..Fingerprint::time_of(start + len)
}

impl core::str::FromStr for Fingerprint {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        Self::from_text(text)
    }
}
