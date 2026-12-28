//! The shape of the sound for players, editors and web pages.

use alloc::vec::Vec;

#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::{Error, ErrorKind, Result},
    problem::Problems,
    reader::{AudioReader, Block, ReaderOptions},
    samples::AudioSpec,
    source::Source,
};

/// Pieces that are kept for every part, because the length of the sound is only known at its end.
const PIECES_PER_PART: usize = 16;

#[derive(Debug, Clone)]
pub struct WaveformOptions {
    pub reader: ReaderOptions,
    /// Number of parts, 1 to [`Self::MAX_PARTS`]. Sound with fewer samples gets one part for each.
    pub parts: usize,
}

impl WaveformOptions {
    pub const MAX_PARTS: usize = 1 << 16;
}

impl Default for WaveformOptions {
    fn default() -> Self {
        Self {
            reader: ReaderOptions::default(),
            parts: 1000,
        }
    }
}

/// All values are 1 for full scale. Lossy codecs may go beyond it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct WaveLevel {
    pub min: f32,
    pub max: f32,
    /// The root of the mean of the squares, which follows the loudness better than the peaks.
    pub rms: f32,
    /// The mean of all samples, far from 0 only when the sound has a DC offset. With a single part it is that of the whole channel.
    pub mean: f32,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Waveform {
    pub spec: AudioSpec,
    /// Of one channel.
    pub samples: u64,
    /// The levels of every channel, each with the same number of parts. The parts are equally long up to an eighth of their length.
    pub channels: Vec<Vec<WaveLevel>>,
    /// Damage that was passed over as silence.
    pub problems: Problems,
}

/// Decodes a track once and describes its wave in parts of equal length. The rate and the channels must not change on the way.
pub fn waveform(source: impl Source, options: &WaveformOptions) -> Result<Waveform> {
    if !(1..=WaveformOptions::MAX_PARTS).contains(&options.parts) {
        return Err(Error::new(ErrorKind::InvalidRequest, "a senseless number of parts"));
    }
    let mut reader = AudioReader::new(source, &options.reader)?;
    let mut spec = None;
    let mut pieces = Pieces::new(options.parts * PIECES_PER_PART);
    while let Some(block) = reader.next_block()? {
        let known: AudioSpec = *spec.get_or_insert(block.spec);
        if (known.sample_rate, known.channels) != (block.spec.sample_rate, block.spec.channels) {
            let what = "the wave of a track whose rate or channels change";
            return Err(Error::unsupported(what).at_time(block.time()));
        }
        pieces.push(&block);
    }
    Ok(Waveform {
        spec: spec.unwrap_or_else(|| reader.block_spec()),
        samples: pieces.samples(),
        channels: pieces.join(options.parts),
        problems: reader.problems().clone(),
    })
}

#[derive(Debug, Clone, Copy)]
struct Piece {
    min: f32,
    max: f32,
    squares: f64,
    sum: f64,
}

impl Piece {
    const EMPTY: Self = Self {
        min: f32::INFINITY,
        max: f32::NEG_INFINITY,
        squares: 0.0,
        sum: 0.0,
    };

    fn add(&mut self, sample: f32) {
        // A sample that is no number would spoil the whole piece.
        let sample = if sample.is_finite() { sample } else { 0.0 };
        self.min = self.min.min(sample);
        self.max = self.max.max(sample);
        self.squares += f64::from(sample) * f64::from(sample);
        self.sum += f64::from(sample);
    }

    fn with(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
            squares: self.squares + other.squares,
            sum: self.sum + other.sum,
        }
    }

    fn level(self, samples: u64) -> WaveLevel {
        let count = samples.max(1) as f64;
        WaveLevel {
            min: self.min,
            max: self.max,
            rms: (self.squares / count).sqrt() as f32,
            mean: (self.sum / count) as f32,
        }
    }
}

/// Levels of short pieces, which get twice as long whenever there are too many of them.
struct Pieces {
    channels: Vec<Vec<Piece>>,
    /// An even number.
    most: usize,
    /// Samples of one channel in every piece but the last one.
    step: usize,
    /// In the last piece.
    filled: usize,
}

impl Pieces {
    const fn new(most: usize) -> Self {
        Self {
            channels: Vec::new(),
            most,
            step: 1,
            filled: 0,
        }
    }

    fn count(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    fn samples(&self) -> u64 {
        let whole = self.count().saturating_sub(1) as u64;
        whole * self.step as u64 + self.filled as u64
    }

    fn push(&mut self, block: &Block<'_>) {
        let count = usize::from(block.spec.channels.count());
        if count == 0 {
            return;
        }
        self.channels.resize_with(count, Vec::new);
        let mut rest = block.samples;
        while !rest.is_empty() {
            if self.filled == self.step || self.count() == 0 {
                self.begin_piece();
            }
            let len = (self.step - self.filled).min(rest.len().div_ceil(count));
            let (now, later) = rest.split_at_checked(len * count).unwrap_or((rest, &[]));
            for (index, pieces) in self.channels.iter_mut().enumerate() {
                if let Some(piece) = pieces.last_mut() {
                    now.iter()
                        .skip(index)
                        .step_by(count)
                        .for_each(|&sample| piece.add(sample));
                }
            }
            self.filled += len;
            rest = later;
        }
    }

    fn begin_piece(&mut self) {
        if self.count() == self.most {
            for pieces in &mut self.channels {
                let pairs = pieces.as_chunks::<2>().0;
                *pieces = pairs.iter().map(|&[first, second]| first.with(second)).collect();
            }
            self.step *= 2;
        }
        for pieces in &mut self.channels {
            pieces.push(Piece::EMPTY);
        }
        self.filled = 0;
    }

    fn join(&self, parts: usize) -> Vec<Vec<WaveLevel>> {
        let count = self.count();
        let parts = parts.min(count);
        let samples = self.samples();
        let start_of = |piece: usize| (piece as u64 * self.step as u64).min(samples);
        let part_of = |pieces: &Vec<Piece>, part: usize| {
            let (start, end) = (part * count / parts, (part + 1) * count / parts);
            let pieces = pieces.get(start..end).unwrap_or_default();
            let whole = pieces.iter().fold(Piece::EMPTY, |whole, &piece| whole.with(piece));
            whole.level(start_of(end) - start_of(start))
        };
        self.channels
            .iter()
            .map(|pieces| (0..parts).map(|part| part_of(pieces, part)).collect())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::{Channels, SampleFormat};

    fn pieces(samples: &[f32], block: usize, parts: usize) -> Pieces {
        let spec = AudioSpec {
            sample_rate: 8000,
            channels: Channels::STEREO,
            format: SampleFormat::F32,
        };
        let mut pieces = Pieces::new(parts * PIECES_PER_PART);
        for samples in samples.chunks(2 * block) {
            pieces.push(&Block {
                samples,
                spec,
                position: 0,
            });
        }
        pieces
    }

    #[test]
    fn every_sample_counts_once_whatever_the_blocks_are() {
        const FRAMES: usize = 5003;
        let samples: Vec<f32> = (0..FRAMES).flat_map(|index| [index as f32, -1.0]).collect();
        let expected = pieces(&samples, FRAMES, 10).join(10);
        for block in [1, 7, 1000] {
            let pieces = pieces(&samples, block, 10);
            assert_eq!(pieces.samples(), FRAMES as u64);
            assert_eq!(pieces.join(10), expected);
        }
        let [rising, constant] = &expected[..] else {
            panic!("two channels")
        };
        assert_eq!((rising.len(), constant.len()), (10, 10));
        assert_eq!((rising[0].min, rising[9].max), (0.0, 5002.0));
        for pair in rising.windows(2) {
            assert_eq!(pair[0].max + 1.0, pair[1].min);
        }
        for level in constant {
            assert_eq!((level.min, level.max, level.rms, level.mean), (-1.0, -1.0, 1.0, -1.0));
        }
    }

    #[test]
    fn short_sound_has_fewer_parts() {
        let levels = pieces(&[0.5, 0.0, -0.5, 0.0, 0.25, 0.0], 2, 10).join(10);
        let left: Vec<_> = levels[0].iter().map(|level| level.max).collect();
        assert_eq!(left, [0.5, -0.5, 0.25]);
        assert!(pieces(&[], 1, 10).join(10).is_empty());
    }
}
