//! The header of band replication and the bands that follow from it (ISO/IEC 14496-3, 4.6.18.3).

use alloc::{vec, vec::Vec};

use super::{super::Fault, qmf::BANDS};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Highest number of bands of an envelope.
pub(super) const MAX_ENVELOPE_BANDS: usize = 48;
/// Highest number of bands with a level of noise.
pub(super) const MAX_NOISE_BANDS: usize = 5;
/// Encoders use up to six, although the standard allows only five.
const MAX_PATCHES: usize = 6;
/// Highest band that the core may reach.
const MAX_START: usize = 32;

const BAD_BANDS: Fault = "the bands of high frequencies make no sense";

/// Fields that decide about the bands. When they change, everything begins anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    start: usize,
    stop: usize,
    /// Bands of the table that the core keeps.
    crossover: usize,
    /// 0 for bands of one width, otherwise the number tells how many are in an octave.
    scale: usize,
    is_altered: bool,
    /// Bands of noise in an octave.
    noise: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    /// Levels have steps of 3 dB, not 1.5 dB.
    pub(super) is_coarse: bool,
    range: Range,
    /// Limiter bands in an octave, as a number of a table.
    limiter_bands: usize,
    /// How far gains may go beyond the mean, as a number of a table.
    pub(super) limiter_gain: usize,
    /// Gains are found for every band, not for every band of the envelope.
    pub(super) is_interpolated: bool,
    /// Gains change slowly.
    pub(super) is_smooth: bool,
}

impl Header {
    pub(super) fn read(reader: &mut BitReader<'_>) -> Self {
        let mut bits = |count| reader.bits(count) as usize;
        let is_coarse = bits(1) == 1;
        let [start, stop, crossover] = [bits(4), bits(4), bits(3)];
        bits(2);
        let [has_scale, has_limiter] = [bits(1) == 1, bits(1) == 1];
        let [scale, is_altered, noise] = if has_scale {
            [bits(2), bits(1), bits(2)]
        } else {
            [2, 1, 2]
        };
        let [limiter_bands, limiter_gain, is_interpolated, is_constant] = if has_limiter {
            [bits(2), bits(2), bits(1), bits(1)]
        } else {
            [2, 2, 1, 1]
        };
        Self {
            is_coarse,
            range: Range {
                start,
                stop,
                crossover,
                scale,
                is_altered: is_altered == 1,
                noise,
            },
            limiter_bands,
            limiter_gain,
            is_interpolated: is_interpolated == 1,
            is_smooth: is_constant == 0,
        }
    }

    #[cfg(feature = "repair")]
    pub(super) fn write(&self, bits: &mut crate::bits::BitWriter) {
        let Range {
            start,
            stop,
            crossover,
            scale,
            is_altered,
            noise,
        } = self.range;
        // The two reserved bits are 0, and both groups of further fields are there.
        let fields = [
            (usize::from(self.is_coarse), 1),
            (start, 4),
            (stop, 4),
            (crossover, 3),
            (0, 2),
            (1, 1),
            (1, 1),
            (scale, 2),
            (usize::from(is_altered), 1),
            (noise, 2),
            (self.limiter_bands, 2),
            (self.limiter_gain, 2),
            (usize::from(self.is_interpolated), 1),
            (usize::from(!self.is_smooth), 1),
        ];
        for (value, count) in fields {
            bits.push(value as u32, count);
        }
    }
}

/// Bands that are copied up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Patch {
    pub(super) source: usize,
    pub(super) count: usize,
}

/// Edges of the bands, counted in bands of the filter bank.
#[derive(Debug)]
pub(super) struct Bands {
    header: Header,
    /// The first band that is made.
    pub(super) start: usize,
    pub(super) end: usize,
    /// Of envelopes with few and with many bands.
    edges: [Vec<usize>; 2],
    pub(super) noise: Vec<usize>,
    pub(super) limiter: Vec<usize>,
    pub(super) patches: Vec<Patch>,
}

impl Bands {
    /// `rate` is twice the one of the core.
    pub(super) fn new(header: Header, rate: u32) -> Result<Self, Fault> {
        Self::find(header, rate).ok_or(BAD_BANDS)
    }

    /// Whether another header leaves the bands as they are.
    pub(super) fn is_same_range(&self, header: &Header) -> bool {
        self.header.range == header.range
    }

    pub(super) fn change_limiter(&mut self, header: Header) {
        if self.header.limiter_bands != header.limiter_bands {
            self.limiter = limiter(&self.edges[0], &self.patches, header.limiter_bands);
        }
        self.header = header;
    }

    pub(super) fn envelope(&self, is_fine: bool) -> &[usize] {
        let [coarse, fine] = &self.edges;
        if is_fine { fine } else { coarse }
    }

    fn find(header: Header, rate: u32) -> Option<Self> {
        let range = header.range;
        let (first, stop) = limits(range, rate)?;
        let master = if range.scale == 0 {
            equal_bands(range, first, stop)?
        } else {
            growing_bands(range, first, stop)?
        };
        let fine = master.get(range.crossover..).filter(|edges| edges.len() > 1)?.to_vec();
        // Every second edge, counted from the end.
        let is_odd = fine.len().is_multiple_of(2);
        let skipped = usize::from(is_odd);
        let coarse: Vec<_> = fine
            .iter()
            .enumerate()
            .filter(|&(index, _)| index == 0 || (index + skipped).is_multiple_of(2))
            .map(|(_, &edge)| edge)
            .collect();
        let (&start, &end) = (fine.first()?, fine.last()?);
        if fine.len() > MAX_ENVELOPE_BANDS + 1 || start > MAX_START || end > BANDS {
            return None;
        }
        let octaves = (stop as f64 / start as f64).log2();
        let noise_bands = ((range.noise as f64 * octaves).round() as usize).max(1);
        if noise_bands > MAX_NOISE_BANDS || noise_bands >= coarse.len() {
            return None;
        }
        let mut noise = vec![start];
        let mut place = 0;
        for left in (1..=noise_bands).rev() {
            place += (coarse.len() - 1 - place) / left;
            noise.push(*coarse.get(place)?);
        }
        let patches = patches(&master, first, start..end, rate)?;
        Some(Self {
            header,
            start,
            end,
            noise,
            limiter: limiter(&coarse, &patches, header.limiter_bands),
            patches,
            edges: [coarse, fine],
        })
    }
}

/// The first band of the table and its end.
fn limits(range: Range, rate: u32) -> Option<(usize, usize)> {
    const OFFSETS: [[i32; 16]; 6] = [
        [-8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7],
        [-5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13],
        [-5, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16],
        [-6, -4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16],
        [-4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 20],
        [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 20, 24],
    ];
    const STOP_STEPS: usize = 13;
    let offsets = match rate {
        0..19_000 => OFFSETS[0],
        19_000..23_000 => OFFSETS[1],
        23_000..27_000 => OFFSETS[2],
        27_000..38_000 => OFFSETS[3],
        38_000..76_000 => OFFSETS[4],
        _ => OFFSETS[5],
    };
    let (start_hertz, stop_hertz) = match rate {
        0..32_000 => (3000, 6000),
        32_000..64_000 => (4000, 8000),
        _ => (5000, 10_000),
    };
    let band_of = |hertz: u32| ((hertz * 2 * BANDS as u32 + rate / 2) / rate) as usize;
    let first = band_of(start_hertz).checked_add_signed(*offsets.get(range.start)? as isize)?;
    let stop = match range.stop {
        14 => 2 * first,
        15 => 3 * first,
        steps => {
            let start = band_of(stop_hertz);
            let widths = split(start, BANDS, STOP_STEPS)?;
            start + widths.iter().take(steps).sum::<usize>()
        }
    };
    let stop = stop.min(BANDS);
    let most = match rate {
        0..=32_000 => 48,
        32_001..=44_100 => 35,
        _ => 32,
    };
    (first > 0 && stop > first && stop - first <= most).then_some((first, stop))
}

/// Widths of `count` bands between two edges, each wider than the last one by the same factor before rounding. The narrow ones come first.
fn split(from: usize, to: usize, count: usize) -> Option<Vec<usize>> {
    let ratio = to as f64 / from as f64;
    let edge = |index: usize| (from as f64 * ratio.powf(index as f64 / count as f64)).round() as usize;
    let mut widths: Vec<_> = (0..count)
        .map(|index| edge(index + 1).checked_sub(edge(index)))
        .collect::<Option<_>>()?;
    widths.sort_unstable();
    Some(widths)
}

fn edges_of(first: usize, widths: &[usize]) -> Option<Vec<usize>> {
    if widths.is_empty() || widths.contains(&0) {
        return None;
    }
    let mut edge = first;
    let edges = widths.iter().map(|width| {
        edge += width;
        edge
    });
    Some(core::iter::once(first).chain(edges).collect())
}

/// Bands of one or two bands of the filter bank; the first or last ones take what is left.
fn equal_bands(range: Range, first: usize, stop: usize) -> Option<Vec<usize>> {
    let span = stop - first;
    let (width, count) = if range.is_altered {
        (2, (span + 2) / 4 * 2)
    } else {
        (1, span / 2 * 2)
    };
    let mut widths = vec![width; count];
    let sum = width * count;
    for width in widths.iter_mut().take(sum.saturating_sub(span)) {
        *width -= 1;
    }
    for width in widths.iter_mut().rev().take(span.saturating_sub(sum)) {
        *width += 1;
    }
    edges_of(first, &widths).filter(|edges| edges.last() == Some(&stop))
}

/// Bands that get wider, with other widths above an octave.
fn growing_bands(range: Range, first: usize, stop: usize) -> Option<Vec<usize>> {
    const MOST_OF_ONE_REGION: f64 = 2.2449;
    const ALTERED: f64 = 1.3;
    let half_octave = (7 - range.scale) as f64;
    let count = |bands: f64, from: usize, to: usize| 2 * (bands * (to as f64 / from as f64).log2()).round() as usize;
    let has_two = stop as f64 / first as f64 > MOST_OF_ONE_REGION;
    let middle = if has_two { 2 * first } else { stop };
    let mut widths = split(first, middle, count(half_octave, first, middle))?;
    if has_two {
        let factor = if range.is_altered { ALTERED } else { 1.0 };
        let mut above = split(middle, stop, count(half_octave / factor, middle, stop))?;
        let widest = *widths.last()?;
        let (narrow, wide) = (*above.first()?, *above.last()?);
        if narrow < widest {
            let moved = (widest - narrow).min((wide - narrow) / 2);
            *above.first_mut()? += moved;
            *above.last_mut()? -= moved;
            above.sort_unstable();
        }
        widths.append(&mut above);
    }
    edges_of(first, &widths)
}

/// Which bands of the core are copied to where, beginning at `made.start`.
fn patches(master: &[usize], first: usize, made: core::ops::Range<usize>, rate: u32) -> Option<Vec<Patch>> {
    /// 2.048 MHz: patches begin near to 16 kHz.
    const GOAL: u32 = 2_048_000;
    const LEAST: usize = 3;
    const MOST_ROUNDS: usize = 4 * MAX_PATCHES;
    let last = master.len() - 1;
    let goal = ((GOAL + rate / 2) / rate) as usize;
    let mut limit = if goal < made.end {
        master.iter().position(|&edge| edge >= goal)?
    } else {
        last
    };
    let (mut below, mut reached) = (first, made.start);
    let mut patches = Vec::new();
    // Tables that make no sense do not come to an end.
    for _ in 0..MOST_ROUNDS {
        let is_odd = |edge: usize| (edge + first) % 2;
        // What lies between has to fit in below, and a band keeps being odd or even.
        let mut edges = master.get(..=limit)?.iter().copied().rev();
        let edge = edges.find(|&edge| edge + is_odd(edge) < first + below)?;
        let count = edge.saturating_sub(reached);
        if count > 0 {
            let source = first.checked_sub(is_odd(edge) + count)?;
            patches.push(Patch { source, count });
            (below, reached) = (edge, edge);
        } else {
            below = made.start;
        }
        if master.get(limit)? - edge.min(*master.get(limit)?) < LEAST {
            limit = last;
        }
        if edge == made.end {
            if patches.len() > 1 && patches.last()?.count < LEAST {
                patches.pop();
            }
            return (patches.len() <= MAX_PATCHES && !patches.is_empty()).then_some(patches);
        }
    }
    None
}

/// Bands in which gains are held near to their mean. They end where patches do and are not much narrower than asked for.
fn limiter(coarse: &[usize], patches: &[Patch], number: usize) -> Vec<usize> {
    const LEAST_OCTAVES: f64 = 0.49;
    const BANDS_OF_OCTAVE: [f64; 3] = [1.2, 2.0, 3.0];
    let (Some(&start), Some(&end)) = (coarse.first(), coarse.last()) else {
        return Vec::new();
    };
    let Some(&wanted) = number.checked_sub(1).and_then(|index| BANDS_OF_OCTAVE.get(index)) else {
        return vec![start, end];
    };
    let mut border = start;
    let mut borders: Vec<_> = patches
        .iter()
        .map(|patch| {
            border += patch.count;
            border
        })
        .collect();
    borders.pop();
    let mut all = [coarse, &borders].concat();
    all.sort_unstable();
    all.dedup();
    borders.extend([start, end, border]);
    let mut limits = vec![start];
    for &edge in all.iter().skip(1) {
        let last = limits.last().copied().unwrap_or(start);
        let is_wide = (edge as f64 / last as f64).log2() * wanted >= LEAST_OCTAVES;
        if !is_wide && !borders.contains(&edge) {
            continue;
        }
        if !is_wide && !borders.contains(&last) {
            limits.pop();
        }
        limits.push(edge);
    }
    limits
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever a header says, the bands are in order and patches fill them from below without leaving the core.
    #[test]
    fn all_headers_give_bands_in_order_or_none() {
        let mut valid = 0;
        for rate in [16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200, 96_000] {
            for number in 0..1_u32 << 17 {
                let bytes = (u64::from(number >> 6) << 52 | 3 << 50 | u64::from(number & 63) << 44).to_be_bytes();
                let header = Header::read(&mut BitReader::new(&bytes));
                let Ok(bands) = Bands::new(header, rate) else {
                    continue;
                };
                valid += 1;
                for edges in [&bands.edges[0], &bands.edges[1], &bands.noise, &bands.limiter] {
                    assert!(edges.is_sorted_by(|a, b| a < b), "{header:?} {bands:?}");
                    assert_eq!((edges[0], *edges.last().unwrap()), (bands.start, bands.end));
                }
                let mut place = bands.start;
                for patch in &bands.patches {
                    place += patch.count;
                    assert!(patch.source > 0 && patch.source + patch.count <= bands.start);
                }
                assert!(place <= bands.end, "{header:?} {bands:?}");
            }
        }
        assert!(valid > 10_000, "{valid}");
    }
}
