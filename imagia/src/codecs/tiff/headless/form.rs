//! The form of the pixels and the length of a row, told from the samples.

use crate::{codecs::row_len::possible_lens, prelude::*};

/// How the samples of a pixel are stored, by the bytes of a pixel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pixel {
    Gray = 1,
    Gray16 = 2,
    Rgb = 3,
    /// Three colours and opacity, or four inks.
    Four = 4,
    Rgb16 = 6,
    Four16 = 8,
}

impl Pixel {
    pub(super) const fn bytes(self) -> usize {
        self as usize
    }

    pub(super) const fn is_wide(self) -> bool {
        matches!(self, Self::Gray16 | Self::Rgb16 | Self::Four16)
    }

    pub(super) const fn samples(self) -> usize {
        if self.is_wide() { self.bytes() / 2 } else { self.bytes() }
    }
}

/// What is known about the length of a row.
pub(super) enum RowLen {
    OneOf(Vec<usize>),
    /// Whole rows have this many bytes.
    Divides(usize),
    Unknown,
}

#[derive(Clone, Copy)]
pub(super) struct Form {
    pub(super) row_len: usize,
    pub(super) pixel: Pixel,
    /// Every sample is stored as the difference to the one before it.
    pub(super) has_predictor: bool,
}

const SHORTEST_ROW: usize = 16;
const LONGEST_ROW: usize = 1 << 19;

/// The distance between two samples of 8 bits, or of 16 when `is_wide`; the numbers go around, as differences do.
fn distance(a: u16, b: u16, is_wide: bool) -> u64 {
    if is_wide {
        u64::from(a.wrapping_sub(b).cast_signed().unsigned_abs())
    } else {
        u64::from((a as u8).wrapping_sub(b as u8).cast_signed().unsigned_abs())
    }
}

/// How samples differ from the ones a few places behind them. Those of one pixel have another relation to each other than to the next pixel.
#[derive(Default)]
struct Steps {
    /// By the distance.
    at: [u64; 5],
    /// To the next sample, by the place in groups of three and of four.
    by_three: [u64; 3],
    by_four: [u64; 4],
}

/// Every form of pixel fits into it.
const PIXEL_CYCLE: usize = 24;

/// Pieces of whole pixels from all over the samples.
fn pieces(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    const PIECES: usize = 256;
    const PIECE: usize = PIXEL_CYCLE * 200;
    let distance = (bytes.len() / PIECES).max(PIECE).next_multiple_of(PIXEL_CYCLE);
    (0..bytes.len())
        .step_by(distance)
        .map(|at| &bytes[at..bytes.len().min(at + PIECE)])
}

impl Steps {
    fn add(&mut self, samples: &[u16]) {
        for (start, group) in samples.windows(self.at.len()).enumerate() {
            for (sum, &later) in self.at.iter_mut().zip(group) {
                *sum += distance(group[0], later, true);
            }
            let next = distance(group[0], group[1], true);
            self.by_three[start % 3] += next;
            self.by_four[start % 4] += next;
        }
    }

    /// How clearly pixels have `by_place.len()` samples, 0 when nothing speaks for it.
    fn evidence(&self, by_place: &[u64]) -> f32 {
        let size = by_place.len();
        let mean = self.at[1].max(1) as f32 / size as f32;
        let most = by_place.iter().max().map_or(0.0, |&sum| sum as f32);
        let least = by_place.iter().min().map_or(0.0, |&sum| sum as f32);
        let inside = self.at[1..size].iter().min().map_or(1, |&sum| sum.max(1));
        ((most - least) / mean).max(1.0 - self.at[size] as f32 / inside as f32)
    }

    fn samples_per_pixel(&self) -> usize {
        const CLEAR: f32 = 0.4;
        let (three, four) = (self.evidence(&self.by_three), self.evidence(&self.by_four));
        if three.max(four) < CLEAR {
            1
        } else if three >= four {
            3
        } else {
            4
        }
    }
}

/// Whether two bytes make a sample: then the one that counts more hardly changes, or both are the same.
fn is_wide(bytes: &[u8], is_little: bool) -> bool {
    const MUCH_LESS: u64 = 2;
    const HARDLY: usize = 10;
    /// Two pixels of one and of four samples, and at least one of three.
    const DISTANCE: usize = 8;
    const PLACES: usize = 4;
    // the difference of two samples of two equal bytes can have a carry
    let is_change = |a: u8, b: u8| distance(u16::from(a), u16::from(b), false) > 1;
    let mut changes = [[0_u64; PLACES]; 2];
    let (mut inside, mut between) = (0_usize, 0_usize);
    for piece in pieces(bytes) {
        for (sums, distance_in_bytes) in changes.iter_mut().zip([DISTANCE - 2, DISTANCE]) {
            for (at, (&a, &b)) in piece.iter().zip(piece.iter().skip(distance_in_bytes)).enumerate() {
                sums[at % PLACES] += distance(u16::from(a), u16::from(b), false);
            }
        }
        for &[a, b, next, _] in piece.array_windows().step_by(2) {
            inside += usize::from(is_change(a, b));
            between += usize::from(is_change(b, next));
        }
    }
    let is_steadier = changes.iter().any(|sums| {
        let (even, odd) = ([sums[0], sums[2]], [sums[1], sums[3]]);
        let (high, low) = if is_little { (odd, even) } else { (even, odd) };
        high[0].max(high[1]) * MUCH_LESS < low[0].min(low[1])
    });
    is_steadier || inside * HARDLY < between
}

fn pixel_of(bytes: &[u8], is_little: bool) -> Pixel {
    let is_wide = is_wide(bytes, is_little);
    let mut steps = Steps::default();
    for piece in pieces(bytes) {
        // differences of 8 bits as those of the upper half go around in the same way
        let samples: Vec<u16> = if is_wide {
            read_wide(piece, is_little).collect()
        } else {
            piece.iter().map(|&byte| u16::from(byte) << 8).collect()
        };
        steps.add(&samples);
    }
    match (steps.samples_per_pixel(), is_wide) {
        (1, false) => Pixel::Gray,
        (1, true) => Pixel::Gray16,
        (3, false) => Pixel::Rgb,
        (3, true) => Pixel::Rgb16,
        (_, false) => Pixel::Four,
        (_, true) => Pixel::Four16,
    }
}

fn read_wide(bytes: &[u8], is_little: bool) -> impl Iterator<Item = u16> {
    let read = if is_little {
        u16::from_le_bytes
    } else {
        u16::from_be_bytes
    };
    bytes.as_chunks::<2>().0.iter().map(move |pair| read(*pair))
}

struct Samples<'a> {
    bytes: &'a [u8],
    is_little: bool,
}

impl Samples<'_> {
    fn row(&self, number: usize, form: Form) -> Option<Vec<u16>> {
        self.samples_at(number * form.row_len, form)
    }

    fn samples_at(&self, at: usize, form: Form) -> Option<Vec<u16>> {
        const MOST_BYTES: usize = 6144;
        let pixel = form.pixel;
        let len = form.row_len.min(MOST_BYTES) / pixel.bytes() * pixel.bytes();
        let bytes = self.bytes.get(at..)?.get(..len)?;
        let mut row: Vec<u16> = if pixel.is_wide() {
            read_wide(bytes, self.is_little).collect()
        } else {
            bytes.iter().map(|&byte| u16::from(byte)).collect()
        };
        if form.has_predictor {
            for at in pixel.samples()..row.len() {
                row[at] = row[at].wrapping_add(row[at - pixel.samples()]);
            }
        }
        Some(row)
    }

    /// How much neighbouring rows differ next to what they do at places that have nothing in common: near to 0 when the form is right, about 1 when it is not.
    fn difference_of_rows(&self, form: Form, most_bytes: usize) -> f32 {
        const LEAST_PAIRS: usize = 8;
        const SHARES: usize = 7;
        let is_wide = form.pixel.is_wide();
        let sum = |a: &[u16], b: &[u16]| -> u64 { a.iter().zip(b).map(|(&a, &b)| distance(a, b, is_wide)).sum() };
        let rows = self.bytes.len() / form.row_len;
        let pairs = rows.saturating_sub(1);
        let count = (most_bytes / form.row_len).max(LEAST_PAIRS).min(pairs);
        let (mut same, mut others) = (0, 0);
        for number in (0..count).map(|n| n * pairs / count) {
            let (Some(above), Some(row)) = (self.row(number, form), self.row(number + 1, form)) else {
                continue;
            };
            same += sum(&above, &row) * (SHARES as u64 - 1);
            for share in 1..SHARES {
                if form.has_predictor {
                    let shift = row.len() * share / SHARES;
                    let shift = shift.next_multiple_of(form.pixel.samples()).min(row.len());
                    others += sum(&above[shift..], &row) + sum(&above, &row[row.len() - shift..]);
                } else {
                    // the same distance for every length
                    let far = self.bytes.len() * share / SHARES;
                    let at = (number * form.row_len + far) % (self.bytes.len() - form.row_len);
                    let at = at / form.pixel.bytes() * form.pixel.bytes();
                    others += self.samples_at(at, form).map_or(0, |other| sum(&other, &row));
                }
            }
        }
        if others == 0 { 1.0 } else { same as f32 / others as f32 }
    }
}

impl Samples<'_> {
    /// Whether rows of `len` bytes begin with a whole sample and not with a difference: it is larger than the ones behind it.
    fn begins_rows(&self, len: usize, pixel: Pixel) -> bool {
        const BEHIND: usize = 16;
        /// Of ten rows.
        const MOST: usize = 6;
        const ROWS: usize = 4096;
        let size = |pixel_bytes: &[u8]| -> u16 {
            let bytes = pixel_bytes.iter().skip(usize::from(pixel.is_wide() && self.is_little));
            let bytes = bytes.step_by(pixel.bytes() / pixel.samples());
            bytes.map(|byte| u16::from(byte.cast_signed().unsigned_abs())).sum()
        };
        let (mut rows, mut whole) = (0, 0);
        for row in self.bytes.chunks_exact(len).take(ROWS) {
            let mut pixels = row.chunks_exact(pixel.bytes()).take(1 + BEHIND).map(size);
            let first = pixels.next().unwrap_or_default();
            rows += 1;
            whole += usize::from(pixels.all(|behind| behind < first));
        }
        whole * 10 >= rows * MOST
    }
}

/// What tells differences from samples.
struct Signs {
    /// Values other than 0 for which there is one of the other sign and about the same size.
    balanced: f32,
    /// Values other than 0 that are larger than a quarter of the range.
    large: f32,
}

impl Signs {
    fn of(bytes: &[u8], is_little: bool, is_wide: bool) -> Self {
        /// Sizes of numbers of 16 bits, by their number of bits.
        const SIZES: usize = 17;
        const LARGE: usize = 15;
        let mut counts = [[0_u32; SIZES]; 2];
        let mut add = |value: u16| {
            let value = value.cast_signed();
            let size = (u16::BITS - value.unsigned_abs().leading_zeros()) as usize;
            counts[usize::from(value < 0)][size] += 1;
        };
        for piece in pieces(bytes) {
            if is_wide {
                read_wide(piece, is_little).for_each(&mut add);
            } else {
                piece.iter().map(|&byte| u16::from(byte) << 8).for_each(&mut add);
            }
        }
        let [positive, negative] = &counts;
        let sizes = || positive.iter().zip(negative).skip(1);
        let all = sizes().map(|(a, b)| a + b).sum::<u32>().max(1) as f32;
        Self {
            balanced: 2.0 * sizes().map(|(a, b)| *a.min(b)).sum::<u32>() as f32 / all,
            large: sizes().skip(LARGE - 1).map(|(a, b)| a + b).sum::<u32>() as f32 / all,
        }
    }

    fn are_differences(&self) -> bool {
        const BALANCED: f32 = 0.78;
        const FEW: f32 = 0.3;
        self.balanced > BALANCED && self.large < FEW
    }
}

/// The upper bytes of all samples, or of their differences to the sample a few pixels before: those are more alike from row to row than the ones to the next sample.
fn comparable_bytes(bytes: &[u8], is_little: bool, pixel: Pixel, are_differences: bool) -> Vec<u8> {
    const PIXELS: usize = 8;
    /// The middle, so that small differences of both signs are near to each other.
    const ZERO: u8 = 128;
    let samples: Vec<u16> = if pixel.is_wide() {
        read_wide(bytes, is_little).collect()
    } else {
        bytes.iter().map(|&byte| u16::from(byte) << 8).collect()
    };
    if !are_differences {
        return samples.iter().map(|sample| (sample >> 8) as u8).collect();
    }
    let step = pixel.samples();
    let mut sums = samples;
    for at in step..sums.len() {
        sums[at] = sums[at].wrapping_add(sums[at - step]);
    }
    let differences = sums.iter().zip(&sums[(step * PIXELS).min(sums.len())..]);
    differences
        .map(|(a, b)| (b.wrapping_sub(*a) >> 8) as u8 ^ ZERO)
        .collect()
}

/// Lengths at which the samples repeat, and what the length is if several rows were taken for one.
fn likely_lens(bytes: &[u8], is_little: bool, pixel: Pixel, are_differences: bool) -> Vec<usize> {
    const MOST_ROWS: usize = 5;
    let lens = possible_lens(&comparable_bytes(bytes, is_little, pixel, are_differences));
    let parts = lens.iter().flat_map(|len| {
        let len = len * pixel.bytes() / pixel.samples();
        let rows = (1..=MOST_ROWS).filter(move |&rows| len.is_multiple_of(rows));
        rows.map(move |rows| len / rows)
    });
    let mut all: Vec<usize> = parts.filter(|&len| len >= SHORTEST_ROW).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The most likely form, `None` when nothing can be told.
pub(super) fn guessed(bytes: &[u8], is_little: bool, row_len: RowLen, may_have_predictor: bool) -> Option<Form> {
    /// Bytes that are compared for the choice among all lengths and among the best ones.
    const COMPARED: [usize; 2] = [1 << 17, 1 << 19];
    const KEPT: usize = 32;
    const MOST_DIFFERENCE: f32 = 0.85;
    /// Several rows are nearly as alike as two.
    const NEARLY: f32 = 1.3;
    /// Pixels of one patch of colour are alike at any distance, which makes very narrow pictures look right.
    const NARROW: f32 = 32.0;
    let pixel = pixel_of(bytes, is_little);
    let has_predictor = may_have_predictor && Signs::of(bytes, is_little, pixel.is_wide()).are_differences();
    let lens = match row_len {
        RowLen::OneOf(lens) => lens,
        RowLen::Divides(len) => (SHORTEST_ROW..=len.min(LONGEST_ROW))
            .filter(|&row| len.is_multiple_of(row))
            .collect(),
        RowLen::Unknown => likely_lens(bytes, is_little, pixel, has_predictor),
    };
    let samples = Samples { bytes, is_little };
    let lens = lens.into_iter().filter(|len| len.is_multiple_of(pixel.bytes()));
    let mut rated: Vec<(f32, Form)> = lens
        .map(|row_len| Form {
            row_len,
            pixel,
            has_predictor,
        })
        .map(|form| (0.0, form))
        .collect();
    for compared in COMPARED {
        for (difference, form) in &mut rated {
            let width = form.row_len / pixel.bytes();
            *difference = samples.difference_of_rows(*form, compared) * (1.0 + NARROW / width as f32);
        }
        rated.sort_by(|a, b| a.0.total_cmp(&b.0));
        rated.truncate(KEPT);
    }
    let &(difference, best) = rated.first()?;
    if difference > MOST_DIFFERENCE {
        return None;
    }
    if has_predictor
        && let Some(row_len) = (SHORTEST_ROW..best.row_len)
            .filter(|&len| best.row_len.is_multiple_of(len) && len.is_multiple_of(pixel.bytes()))
            .find(|&len| samples.begins_rows(len, pixel))
    {
        return Some(Form { row_len, ..best });
    }
    let is_as_good =
        |(other, form): &&(f32, Form)| best.row_len.is_multiple_of(form.row_len) && *other <= difference * NEARLY;
    let as_good = rated.iter().filter(is_as_good).map(|&(_, form)| form);
    as_good.min_by_key(|form| form.row_len)
}
