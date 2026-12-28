//! Measures the sound of a file: how loud it is, its peaks, clipping, silence, and where its spectrum ends.
//!
//! [`analyze`] works on a whole file, [`Analyzer`] on blocks that an application decodes anyway.

mod album;
mod levels;
mod loudness;
mod peak;
#[cfg(feature = "tags")]
mod replay_gain;
mod spectrum;
mod tops;
mod waveform;

use alloc::vec::Vec;
use core::{ops::Range, time::Duration};

#[cfg(feature = "tags")]
pub use self::replay_gain::replay_gain_edit;
pub use self::{
    album::Album,
    levels::Places,
    loudness::Loudness,
    waveform::{WaveLevel, Waveform, WaveformOptions, waveform},
};
use self::{
    levels::{Clipping, Silence},
    loudness::{Meter, Powers},
    peak::PeakMeter,
    spectrum::Ending,
    tops::FlatTops,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::Result,
    media::{Codec, PcmEncoding, Track},
    problem::Problems,
    reader::{AudioReader, Block, ReaderOptions},
    samples::{AudioSpec, samples_to_time},
    source::Source,
};

/// A sound that ends below this part of the highest possible frequency was probably coded by a lossy codec or had a lower sample rate before.
const EARLY_END: f32 = 0.93;
/// Of lossless files with lower rates, such as those of telephones, nothing can be said.
const LEAST_RATE: u32 = 32_000;

#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    pub reader: ReaderOptions,
    /// Sound below this level counts as silence, in decibels of full scale.
    pub silence_level: f32,
    /// Shorter silence is not listed.
    pub min_silence: Duration,
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self {
            reader: ReaderOptions::default(),
            silence_level: -60.0,
            min_silence: Duration::from_secs(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Analysis {
    pub duration: Duration,
    pub loudness: Loudness,
    /// The largest sample, 1 for full scale. Lossy codecs may go beyond it.
    pub sample_peak: f32,
    /// The highest point of the wave between the samples, never less than [`Self::sample_peak`].
    pub true_peak: f32,
    /// How far the middle of the wave is from zero, 1 for full scale, in the channel where it is the farthest. A cheap converter leaves such an offset, which takes room from the sound and clicks at cuts.
    pub dc_offset: f32,
    /// Places where several samples in a row have the largest value.
    pub clipping: Places,
    /// Highest level of sound that was cut off at full scale and made quieter afterwards, `None` when nothing looks like that. A guess: sound that was made of square waves looks the same, and low tones or noise that was added later hide it.
    pub earlier_clipping: Option<f32>,
    pub silence: Places,
    /// Frequency in Hz above which there is suddenly nothing. `None` when the sound fades out towards high frequencies or goes up to the end.
    pub spectrum_end: Option<u32>,
    /// A lossless file whose spectrum ends early, so it was probably made from a lossy one or from one with a lower sample rate. A guess, never a proof; [`Analyzer`] does not know the codec and leaves it false.
    pub is_lossy_suspected: bool,
    /// Several channels, and the same sound in all of them, so that one would be enough. False for silence.
    pub is_mono_in_all_channels: bool,
    /// Of the track; [`Analyzer`] does not know it.
    pub codec: Option<Codec>,
    /// Damage that was passed over as silence.
    pub problems: Problems,
    powers: Powers,
}

/// Decodes a track and measures it.
pub fn analyze(source: impl Source, options: &AnalyzeOptions) -> Result<Analysis> {
    let mut reader = AudioReader::new(source, &options.reader)?;
    let mut analyzer = Analyzer::new(options);
    while let Some(block) = reader.next_block()? {
        analyzer.push(&block);
    }
    let mut analysis = analyzer.finish();
    analysis.is_lossy_suspected = is_suspected(reader.track(), analysis.spectrum_end);
    analysis.codec = Some(reader.track().codec);
    analysis.problems = reader.problems().clone();
    options.reader.control.cancel.check()?;
    Ok(analysis)
}

fn is_suspected(track: &Track, end: Option<u32>) -> bool {
    let is_lossless = match track.codec {
        Codec::Pcm(layout) => matches!(
            layout.encoding,
            PcmEncoding::Signed | PcmEncoding::Unsigned | PcmEncoding::Float
        ),
        Codec::Flac | Codec::Alac => true,
        _ => false,
    };
    let highest = track.sample_rate as f32 / 2.0;
    is_lossless && track.sample_rate >= LEAST_RATE && end.is_some_and(|end| (end as f32) < highest * EARLY_END)
}

/// Measures sound piece by piece.
pub struct Analyzer {
    silence_level: f32,
    min_silence: Duration,
    /// Everything that depends on the rate and the channels.
    current: Option<(AudioSpec, Meters)>,
    loudness: Meter,
    peak: f32,
    true_peak: f32,
    /// One for each channel, over all parts.
    offsets: Vec<Offset>,
    clipping: Places,
    tops: FlatTops,
    silence: Places,
    /// Of the parts that are finished.
    duration: Duration,
    ending: Ending,
    /// Every part so far had several channels with the same sound.
    are_channels_equal: bool,
    channel: Vec<f32>,
}

/// The sum of the samples of a channel.
#[derive(Clone, Default)]
struct Offset {
    sum: f64,
    samples: u64,
}

impl Offset {
    fn push(&mut self, samples: &[f32]) {
        self.sum += samples.iter().map(|&sample| f64::from(sample)).sum::<f64>();
        self.samples += samples.len() as u64;
    }

    fn mean(&self) -> f32 {
        (self.sum / self.samples.max(1) as f64) as f32
    }
}

struct Meters {
    peaks: Vec<PeakMeter>,
    clipping: Clipping,
    silence: Silence,
    samples: u64,
}

impl Analyzer {
    /// Of the options only those about silence matter here.
    pub fn new(options: &AnalyzeOptions) -> Self {
        Self {
            silence_level: 10_f32.powf(options.silence_level / 20.0),
            min_silence: options.min_silence,
            current: None,
            loudness: Meter::default(),
            peak: 0.0,
            true_peak: 0.0,
            offsets: Vec::new(),
            clipping: Places::default(),
            tops: FlatTops::default(),
            silence: Places::default(),
            duration: Duration::ZERO,
            ending: Ending::default(),
            are_channels_equal: true,
            channel: Vec::new(),
        }
    }

    /// Takes the next block. Its position does not matter, blocks follow each other.
    pub fn push(&mut self, block: &Block<'_>) {
        let count = usize::from(block.spec.channels.count());
        if count == 0 {
            return;
        }
        if self.current.as_ref().is_none_or(|(spec, _)| *spec != block.spec) {
            self.end_part();
            self.loudness.start(block.spec);
            if self.offsets.len() < count {
                self.offsets.resize(count, Offset::default());
            }
            self.ending.start(block.spec.sample_rate);
            self.tops.start(count);
            let meters = Meters {
                peaks: (0..count).map(|_| PeakMeter::default()).collect(),
                clipping: Clipping::new(block.spec),
                silence: Silence::new(self.silence_level),
                samples: 0,
            };
            self.current = Some((block.spec, meters));
        }
        let Some((spec, meters)) = &mut self.current else {
            return;
        };
        let place = PartPlace {
            start: self.duration,
            rate: spec.sample_rate,
        };
        let mut block_peak = 0.0_f32;
        for (number, peaks) in meters.peaks.iter_mut().enumerate() {
            self.channel.clear();
            let samples = block.samples.iter().skip(number).step_by(count);
            // A sample that is no number would spoil everything behind it.
            self.channel
                .extend(samples.map(|sample| if sample.is_finite() { *sample } else { 0.0 }));
            let peak = self.channel.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            self.true_peak = self.true_peak.max(peak);
            peaks.push(&self.channel, &mut self.true_peak);
            self.loudness.push(number, &self.channel);
            if let Some(offset) = self.offsets.get_mut(number) {
                offset.push(&self.channel);
            }
            block_peak = block_peak.max(peak);
        }
        self.peak = self.peak.max(block_peak);
        self.loudness.end_block();
        let frames = block.samples.chunks_exact(count);
        self.are_channels_equal &= count > 1 && frames.clone().all(is_same_everywhere);
        meters
            .clipping
            .push(frames.clone(), block_peak, meters.samples, place, &mut self.clipping);
        self.tops.push(frames.clone(), block_peak);
        meters.silence.push(
            frames.clone(),
            meters.samples,
            place,
            self.min_silence,
            &mut self.silence,
        );
        meters.samples += frames.len() as u64;
        self.ending.push(frames);
    }

    /// Ends whatever goes on when the form of the sound changes.
    fn end_part(&mut self) {
        let Some((spec, mut meters)) = self.current.take() else {
            return;
        };
        let place = PartPlace {
            start: self.duration,
            rate: spec.sample_rate,
        };
        for peaks in &mut meters.peaks {
            peaks.finish(&mut self.true_peak);
        }
        meters.clipping.finish(meters.samples, place, &mut self.clipping);
        meters
            .silence
            .finish(meters.samples, place, self.min_silence, &mut self.silence);
        self.duration = place.end(meters.samples);
    }

    pub fn finish(mut self) -> Analysis {
        self.end_part();
        let (loudness, powers) = self.loudness.finish();
        let farthest = |farthest: f32, mean: f32| if mean.abs() > farthest.abs() { mean } else { farthest };
        Analysis {
            duration: self.duration,
            loudness,
            sample_peak: self.peak,
            true_peak: self.true_peak,
            dc_offset: self.offsets.iter().map(Offset::mean).fold(0.0, farthest),
            clipping: self.clipping,
            earlier_clipping: self.tops.finish(),
            silence: self.silence,
            spectrum_end: self.ending.finish(),
            is_lossy_suspected: false,
            is_mono_in_all_channels: self.are_channels_equal && self.peak > 0.0,
            codec: None,
            problems: Problems::default(),
            powers,
        }
    }
}

#[expect(clippy::float_cmp, reason = "only the very same samples count")]
fn is_same_everywhere(frame: &[f32]) -> bool {
    frame
        .split_first()
        .is_none_or(|(first, others)| others.iter().all(|other| other == first))
}

/// Turns samples of a part of the sound with one rate into times of the whole.
#[derive(Clone, Copy)]
struct PartPlace {
    start: Duration,
    rate: u32,
}

impl PartPlace {
    fn time(self, samples: u64) -> Duration {
        self.start.saturating_add(samples_to_time(samples, self.rate))
    }

    fn times(self, samples: Range<u64>) -> Range<Duration> {
        self.time(samples.start)..self.end(samples.end)
    }

    /// Behind the last of these samples, by at least a nanosecond, although a sample is shorter when a hostile file has a rate above 1 GHz.
    fn end(self, samples: u64) -> Duration {
        let Some(last) = samples.checked_sub(1) else {
            return self.start;
        };
        let after_last = self.time(last).saturating_add(Duration::from_nanos(1));
        self.time(samples).max(after_last)
    }
}
