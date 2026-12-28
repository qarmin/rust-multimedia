//! Layers I and II: scaled samples of 32 bands.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use super::{
    Fault,
    header::{ChannelMode, FrameHeader, Layer, Version},
    synthesis::{BANDS, SILENT_BANDS, Synthesis},
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Samples of a band that share a scalefactor.
const PART_SAMPLES: usize = 12;
const MAX_PARTS: usize = 3;
/// Samples of a band that are coded together in layer II.
const TRIPLE: usize = 3;
/// Bit rate of one channel from which on more bands are coded, in kbit/s.
const RATE_FOR_ALL_BANDS: u32 = 96_000;
const RATE_FOR_MOST_BANDS: u32 = 56_000;
/// Stands for the free format, which has high rates.
const FREE_RATE: u32 = 192_000;
const RATE_WITH_FEWEST_BANDS_AT_32_KHZ: u32 = 32_000;

/// How the samples of a band are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quantizer {
    Silent,
    /// One number of so many bits for each sample; the highest value is not used.
    Plain(u8),
    /// One number for three samples of 3, 5 or 9 steps.
    Triple(u8),
}

use Quantizer::{Plain, Silent, Triple};

const T3: Quantizer = Triple(3);
const T5: Quantizer = Triple(5);
const T9: Quantizer = Triple(9);

/// Choices of layer II that a band has; the number of them tells how many bits the choice takes.
type Choices = &'static [Quantizer];

const LOWEST: Choices = &[
    Silent,
    T3,
    Plain(3),
    Plain(4),
    Plain(5),
    Plain(6),
    Plain(7),
    Plain(8),
    Plain(9),
    Plain(10),
    Plain(11),
    Plain(12),
    Plain(13),
    Plain(14),
    Plain(15),
    Plain(16),
];
const LOW: Choices = &[
    Silent,
    T3,
    T5,
    Plain(3),
    T9,
    Plain(4),
    Plain(5),
    Plain(6),
    Plain(7),
    Plain(8),
    Plain(9),
    Plain(10),
    Plain(11),
    Plain(12),
    Plain(13),
    Plain(16),
];
const LOW_IN_MPEG_2: Choices = &[
    Silent,
    T3,
    T5,
    Plain(3),
    T9,
    Plain(4),
    Plain(5),
    Plain(6),
    Plain(7),
    Plain(8),
    Plain(9),
    Plain(10),
    Plain(11),
    Plain(12),
    Plain(13),
    Plain(14),
];
const MIDDLE: Choices = &[Silent, T3, T5, Plain(3), T9, Plain(4), Plain(5), Plain(16)];
const HIGH: Choices = &[Silent, T3, T5, Plain(16)];
/// For few bits, and in MPEG 2 for all but the lowest bands.
const SPARSE_LOW: Choices = &[
    Silent,
    T3,
    T5,
    T9,
    Plain(4),
    Plain(5),
    Plain(6),
    Plain(7),
    Plain(8),
    Plain(9),
    Plain(10),
    Plain(11),
    Plain(12),
    Plain(13),
    Plain(14),
    Plain(15),
];
const SPARSE: Choices = &[Silent, T3, T5, T9, Plain(4), Plain(5), Plain(6), Plain(7)];
const SPARSE_HIGH: Choices = &[Silent, T3, T5, T9];
const LAYER_1: Choices = &[
    Silent,
    Plain(2),
    Plain(3),
    Plain(4),
    Plain(5),
    Plain(6),
    Plain(7),
    Plain(8),
    Plain(9),
    Plain(10),
    Plain(11),
    Plain(12),
    Plain(13),
    Plain(14),
    Plain(15),
    Plain(16),
];

/// The choices for groups of bands from the lowest one on.
fn choices(header: FrameHeader) -> &'static [(usize, Choices)] {
    if header.layer == Layer::I {
        // The last value is forbidden, which `Allocation::read` checks.
        return &[(BANDS, LAYER_1)];
    }
    if header.version != Version::Mpeg1 {
        return &[(4, LOW_IN_MPEG_2), (7, SPARSE), (19, SPARSE_HIGH)];
    }
    let rate = match header.bit_rate() {
        0 => FREE_RATE,
        rate => rate / header.channel_count() as u32,
    };
    let sample_rate = header.sample_rate();
    match rate {
        ..RATE_FOR_MOST_BANDS if sample_rate == RATE_WITH_FEWEST_BANDS_AT_32_KHZ => &[(2, SPARSE_LOW), (10, SPARSE)],
        ..RATE_FOR_MOST_BANDS => &[(2, SPARSE_LOW), (6, SPARSE)],
        RATE_FOR_ALL_BANDS.. if sample_rate != 48_000 => &[(3, LOWEST), (8, LOW), (12, MIDDLE), (7, HIGH)],
        _ => &[(3, LOWEST), (8, LOW), (12, MIDDLE), (4, HIGH)],
    }
}

/// How the bands of both channels are coded.
struct Allocation {
    quantizers: [[Quantizer; 2]; BANDS],
    scales: [[[f32; MAX_PARTS]; 2]; BANDS],
    /// Bands from this one on have the same samples in both channels, but scalefactors of their own.
    first_shared: usize,
    /// Bits that the checksum covers.
    protected: usize,
}

impl Allocation {
    fn read(reader: &mut BitReader<'_>, header: FrameHeader) -> Result<Self, Fault> {
        let channels = header.channel_count();
        let first_shared = match header.mode {
            ChannelMode::Joint(joint) => 4 * (usize::from(joint) + 1),
            _ => BANDS,
        };
        let mut quantizers = [[Silent; 2]; BANDS];
        let mut band = 0;
        for &(count, choices) in choices(header) {
            for quantizers in &mut quantizers[band..band + count] {
                let coded = if band < first_shared { channels } else { 1 };
                for quantizer in &mut quantizers[..coded] {
                    let choice = reader.bits(choices.len().ilog2()) as usize;
                    *quantizer = choices[choice];
                }
                if band >= first_shared && channels == 2 {
                    quantizers[1] = quantizers[0];
                }
                band += 1;
            }
        }
        let is_forbidden = |quantizer: &Quantizer| header.layer == Layer::I && *quantizer == Plain(16);
        if quantizers.iter().flatten().any(is_forbidden) {
            return Err("a band is coded in a way that is forbidden");
        }

        let mut selections = [[0; 2]; BANDS];
        if header.layer == Layer::II {
            for (selections, quantizers) in selections.iter_mut().zip(&quantizers) {
                for (selection, _) in selections
                    .iter_mut()
                    .zip(quantizers)
                    .filter(|(_, quantizer)| **quantizer != Silent)
                {
                    *selection = reader.bits(2);
                }
            }
        }
        let protected = reader.position();
        let mut scales = [[[0.0; MAX_PARTS]; 2]; BANDS];
        for (band, quantizers) in quantizers.iter().enumerate() {
            for (channel, quantizer) in quantizers
                .iter()
                .enumerate()
                .filter(|(_, quantizer)| **quantizer != Silent)
            {
                let mut scale = || scale_of(reader.bits(6) as u8);
                let first = scale();
                scales[band][channel] = match selections[band][channel] {
                    _ if header.layer == Layer::I => [first; MAX_PARTS],
                    0 => [first, scale(), scale()],
                    1 => [first, first, scale()],
                    2 => [first; MAX_PARTS],
                    _ => {
                        let second = scale();
                        [first, second, second]
                    }
                }
                .map(|scale| scale * quantizer.step());
            }
        }
        Ok(Self {
            quantizers,
            scales,
            first_shared,
            protected,
        })
    }
}

/// Bits of a frame without sound that its checksum covers.
#[cfg(feature = "repair")]
pub(super) fn bits_of_silence(header: FrameHeader) -> usize {
    const MOST_BYTES: usize = 32;
    let zeros = [0; MOST_BYTES];
    Allocation::read(&mut BitReader::new(&zeros), header).map_or(0, |allocation| allocation.protected)
}

/// `2 ^ (1 - index / 3)`
fn scale_of(index: u8) -> f32 {
    ((3 - i32::from(index)) as f32 / 3.0).exp2()
}

impl Quantizer {
    /// Distance of two values when the lowest is near -1 and the highest near 1.
    fn step(self) -> f32 {
        match self {
            Silent => 0.0,
            Plain(bits) => 2.0 / ((1_u32 << bits) - 1) as f32,
            Triple(steps) => 2.0 / f32::from(steps),
        }
    }

    fn read_one(self, reader: &mut BitReader<'_>) -> f32 {
        match self {
            Plain(bits) => (reader.bits(u32::from(bits)) as i32 - ((1 << (bits - 1)) - 1)) as f32,
            Silent | Triple(_) => 0.0,
        }
    }

    fn read_three(self, reader: &mut BitReader<'_>) -> [f32; TRIPLE] {
        let Triple(steps) = self else {
            return core::array::from_fn(|_| self.read_one(reader));
        };
        let bits = match steps {
            3 => 5,
            5 => 7,
            _ => 10,
        };
        let steps = u32::from(steps);
        let mut code = reader.bits(bits) as u32;
        core::array::from_fn(|_| {
            let value = code % steps;
            code /= steps;
            value as f32 - (steps / 2) as f32
        })
    }
}

/// Decodes a frame of which `body` is what follows the header and the checksum. Without `filters` it is only read. Returns the bits of `body` that the checksum covers.
pub(super) fn decode(
    header: FrameHeader,
    body: &[u8],
    mut filters: Option<&mut [Synthesis; 2]>,
    out: &mut [&mut [f32]],
) -> Result<usize, Fault> {
    let mut reader = BitReader::new(body);
    let allocation = Allocation::read(&mut reader, header)?;
    let channels = header.channel_count();
    let (parts, together) = match header.layer {
        Layer::I => (1, 1),
        Layer::II | Layer::III => (MAX_PARTS, TRIPLE),
    };
    for part in 0..parts {
        let mut samples = [SILENT_BANDS; 2];
        for time in (0..PART_SAMPLES).step_by(together) {
            for (band, quantizers) in allocation.quantizers.iter().enumerate() {
                let mut values = [0.0; TRIPLE];
                for channel in 0..channels {
                    let quantizer = quantizers[channel];
                    if quantizer == Silent {
                        continue;
                    }
                    if channel == 0 || band < allocation.first_shared {
                        values = match together {
                            1 => [quantizer.read_one(&mut reader); TRIPLE],
                            _ => quantizer.read_three(&mut reader),
                        };
                    }
                    let scale = allocation.scales[band][channel][part];
                    for (sample, value) in samples[channel][band][time..time + together].iter_mut().zip(values) {
                        *sample = value * scale;
                    }
                }
            }
        }
        if reader.is_overrun() {
            return Err("a frame is too short for its samples");
        }
        let filters = filters.iter_mut().flat_map(|filters| filters.iter_mut());
        for ((samples, filter), out) in samples.iter().zip(filters).zip(&mut *out) {
            let len = PART_SAMPLES * BANDS;
            filter.run(samples, &mut out[part * len..(part + 1) * len]);
        }
    }
    Ok(allocation.protected)
}
