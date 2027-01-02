//! The coarse shape of the spectrum.
#![expect(
    clippy::indexing_slicing,
    reason = "indexes come from tables that the setup has checked"
)]

use alloc::{vec, vec::Vec};
use core::f32::consts::PI;

use super::{
    Fault,
    codebook::{Codebook, bits_for},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{low_bits::LowBitReader, simd};

const MAX_POINTS: usize = 65;
/// Heights of a curve, 140 dB in all.
const STEPS: usize = 256;
/// Values that get their gains at once.
const LANES: usize = 8;

#[derive(Debug)]
pub(super) enum Floor {
    Curve(CurveFloor),
    Lines(LineFloor),
}

/// What a packet says about the floor of one channel.
#[derive(Debug, Clone)]
#[expect(clippy::large_enum_variant, reason = "nearly all streams use the large one")]
pub(super) enum Shape {
    Curve {
        /// Exponent of the loudest value.
        amplitude: f32,
        coefficients: Vec<f32>,
    },
    /// Heights of the points, `None` for those that lie on the line between others.
    Lines([Option<u16>; MAX_POINTS]),
}

impl Floor {
    pub(super) fn parse(reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Self, Fault> {
        match reader.bits(16) {
            0 => CurveFloor::parse(reader, books).map(Self::Curve),
            1 => LineFloor::parse(reader, books).map(Self::Lines),
            _ => Err("a floor of an unknown kind"),
        }
    }

    /// `None` when the channel is silent.
    pub(super) fn read(&self, reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Option<Shape>, Fault> {
        let shape = match self {
            Self::Curve(floor) => floor.read(reader, books)?,
            Self::Lines(floor) => floor.read(reader, books)?.map(Shape::Lines),
        };
        // The end of the packet inside of a floor means silence.
        Ok(shape.filter(|_| !reader.is_overrun()))
    }

    /// Multiplies the spectrum by the floor.
    pub(super) fn apply(&self, shape: &Shape, spectrum: &mut [f32]) {
        match (self, shape) {
            (Self::Lines(floor), Shape::Lines(points)) => floor.apply(points, spectrum),
            (
                Self::Curve(floor),
                Shape::Curve {
                    amplitude,
                    coefficients,
                },
            ) => floor.apply(*amplitude, coefficients, spectrum),
            _ => {}
        }
    }
}

/// Floor 1: straight lines between points.
#[derive(Debug)]
pub(super) struct LineFloor {
    /// The class of each partition of points.
    partitions: Vec<u8>,
    classes: Vec<Class>,
    multiplier: u16,
    points: Vec<Point>,
    /// Points from the lowest frequency to the highest.
    order: Vec<u8>,
}

#[derive(Debug, Default)]
struct Class {
    points: usize,
    choice_bits: u32,
    master_book: usize,
    books: Vec<Option<usize>>,
}

#[derive(Debug, Clone, Copy)]
struct Point {
    x: u16,
    /// The nearest earlier points on both sides.
    below: u8,
    above: u8,
}

impl LineFloor {
    fn parse(reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Self, Fault> {
        let count = reader.bits(5);
        let partitions: Vec<_> = (0..count).map(|_| reader.bits(4) as u8).collect();
        let class_count = partitions.iter().max().map_or(0, |&class| usize::from(class) + 1);
        let classes = (0..class_count).map(|_| Class::parse(reader, books));
        let classes: Vec<_> = classes.collect::<Result<_, _>>()?;
        let multiplier = reader.bits(2) as u16 + 1;
        let range_bits = reader.bits(4);
        let mut places = vec![0, 1 << range_bits];
        for &class in &partitions {
            for _ in 0..classes[usize::from(class)].points {
                places.push(reader.bits(range_bits) as u16);
            }
        }
        if places.len() > MAX_POINTS {
            return Err("a floor has too many points");
        }
        let mut order: Vec<_> = (0..places.len() as u8).collect();
        order.sort_by_key(|&index| places[usize::from(index)]);
        if order
            .windows(2)
            .any(|pair| places[usize::from(pair[0])] == places[usize::from(pair[1])])
        {
            return Err("a floor has two points at the same place");
        }
        let points = places.iter().enumerate().map(|(index, &x)| {
            let earlier = places[..index].iter().enumerate();
            let below = earlier
                .clone()
                .filter(|&(_, &other)| other < x)
                .max_by_key(|&(_, &other)| other);
            let above = earlier
                .filter(|&(_, &other)| other > x)
                .min_by_key(|&(_, &other)| other);
            Point {
                x,
                below: below.map_or(0, |(index, _)| index as u8),
                above: above.map_or(0, |(index, _)| index as u8),
            }
        });
        Ok(Self {
            points: points.collect(),
            partitions,
            classes,
            multiplier,
            order,
        })
    }

    /// Number of heights that a point can have.
    const fn range(&self) -> i32 {
        [256, 128, 86, 64][self.multiplier as usize - 1]
    }

    fn read(
        &self,
        reader: &mut LowBitReader<'_>,
        books: &[Codebook],
    ) -> Result<Option<[Option<u16>; MAX_POINTS]>, Fault> {
        if !reader.bit() {
            return Ok(None);
        }
        let mut values = [0; MAX_POINTS];
        let bits = bits_for(self.range().cast_unsigned() - 1);
        values[0] = reader.bits(bits).cast_signed();
        values[1] = reader.bits(bits).cast_signed();
        let mut next = 2;
        for &class in &self.partitions {
            let class = &self.classes[usize::from(class)];
            let mut choices = if class.choice_bits > 0 {
                books[class.master_book].read(reader)? as usize
            } else {
                0
            };
            for value in &mut values[next..next + class.points] {
                if let Some(book) = class.books[choices & (class.books.len() - 1)] {
                    *value = books[book].read(reader)?.cast_signed();
                }
                choices >>= class.choice_bits;
            }
            next += class.points;
        }
        Ok(Some(self.heights(&values)))
    }

    /// Every value corrects the height that earlier points predict.
    fn heights(&self, values: &[i32; MAX_POINTS]) -> [Option<u16>; MAX_POINTS] {
        let range = self.range();
        let mut heights = [0; MAX_POINTS];
        let mut is_used = [false; MAX_POINTS];
        heights[0] = values[0];
        heights[1] = values[1];
        is_used[0] = true;
        is_used[1] = true;
        for (index, point) in self.points.iter().enumerate().skip(2) {
            let (below, above) = (usize::from(point.below), usize::from(point.above));
            let start = (self.points[below].x, heights[below]);
            let predicted = height_on_line(start, (self.points[above].x, heights[above]), point.x);
            let value = values[index];
            if value == 0 {
                heights[index] = predicted;
                continue;
            }
            is_used[index] = true;
            is_used[below] = true;
            is_used[above] = true;
            let (room_above, room_below) = (range - predicted, predicted);
            let height = if value >= 2 * room_above.min(room_below) {
                if room_above > room_below {
                    value
                } else {
                    range - 1 - value
                }
            } else if value % 2 == 1 {
                predicted - (value + 1) / 2
            } else {
                predicted + value / 2
            };
            heights[index] = height.clamp(0, range - 1);
        }
        core::array::from_fn(|index| is_used[index].then_some(heights[index] as u16))
    }

    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    fn apply(&self, heights: &[Option<u16>; MAX_POINTS], spectrum: &mut [f32]) {
        let this = self;
        simd::dispatch!(
            LineFloor::draw,
            (this: &LineFloor, heights: &[Option<u16>; MAX_POINTS], spectrum: &mut [f32])
        );
    }

    #[inline(always)]
    fn draw(&self, heights: &[Option<u16>; MAX_POINTS], spectrum: &mut [f32]) {
        let gains = gains();
        let gain = |height: i32| gains[height.clamp(0, STEPS as i32 - 1) as usize];
        let (mut x, mut y) = (0, 0);
        for &index in &self.order {
            let index = usize::from(index);
            let Some(height) = heights[index] else {
                continue;
            };
            let next_x = usize::from(self.points[index].x);
            let next_y = i32::from(height * self.multiplier);
            draw_line((x, y), (next_x, next_y), spectrum, gain);
            (x, y) = (next_x, next_y);
        }
        let factor = gain(y);
        spectrum.iter_mut().skip(x).for_each(|value| *value *= factor);
    }
}

impl Class {
    fn parse(reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Self, Fault> {
        let points = reader.bits(3) as usize + 1;
        let choice_bits = reader.bits(2);
        let master_book = if choice_bits > 0 { reader.bits(8) as usize } else { 0 };
        let chosen = (0..1 << choice_bits).map(|_| (reader.bits(8) as usize).checked_sub(1));
        let class = Self {
            points,
            choice_bits,
            master_book,
            books: chosen.collect(),
        };
        let used = class.books.iter().flatten().chain([&class.master_book]);
        if used.copied().max().unwrap_or(0) >= books.len() {
            return Err("a floor uses a codebook that does not exist");
        }
        Ok(class)
    }
}

fn height_on_line((x0, y0): (u16, i32), (x1, y1): (u16, i32), x: u16) -> i32 {
    let (width, rise) = (i32::from(x1) - i32::from(x0), y1 - y0);
    let offset = rise.abs() * (i32::from(x) - i32::from(x0)) / width.max(1);
    if rise < 0 { y0 - offset } else { y0 + offset }
}

/// Multiplies the values from `x0` up to `x1` by the gains on a line, which is drawn with integers as the specification asks.
#[inline(always)]
fn draw_line((x0, y0): (usize, i32), (x1, y1): (usize, i32), spectrum: &mut [f32], gain: impl Fn(i32) -> f32) {
    let width = (x1 - x0) as i32;
    if width == 0 {
        return;
    }
    let rise = y1 - y0;
    let base = rise / width;
    let step = if rise < 0 { base - 1 } else { base + 1 };
    let slope = rise.abs() - base.abs() * width;
    let (mut y, mut error) = (y0, 0);
    let end = x1.min(spectrum.len());
    let part = spectrum.get_mut(x0..end).unwrap_or_default();
    if rise == 0 {
        let gain = gain(y);
        for value in part {
            *value *= gain;
        }
        return;
    }
    let mut next = || {
        let now = (y, error);
        error += slope;
        let is_step = error >= width;
        error -= if is_step { width } else { 0 };
        y += if is_step { step } else { base };
        now
    };
    let (wide, rest) = part.as_chunks_mut::<LANES>();
    if wide.is_empty() {
        for value in rest {
            *value *= gain(next().0);
        }
        return;
    }
    // Every lane goes on by as many places as there are lanes.
    let (mut heights, mut errors) = ([0; LANES], [0; LANES]);
    for (height, error) in heights.iter_mut().zip(&mut errors) {
        (*height, *error) = next();
    }
    let step_of_error = step - base;
    let (whole, slope) = (slope * LANES as i32 / width, slope * LANES as i32 % width);
    let base = base * LANES as i32 + whole * step_of_error;
    for values in wide {
        for (value, &height) in values.iter_mut().zip(&heights) {
            *value *= gain(height);
        }
        for (height, error) in heights.iter_mut().zip(&mut errors) {
            *error += slope;
            let is_step = *error >= width;
            *error -= if is_step { width } else { 0 };
            *height += base + if is_step { step_of_error } else { 0 };
        }
    }
    for (value, &height) in rest.iter_mut().zip(&heights) {
        *value *= gain(height);
    }
}

/// From -140 dB to 0 dB.
fn gains() -> &'static [f32; STEPS] {
    static GAINS: crate::lazy::LazyLock<[f32; STEPS]> = crate::lazy::LazyLock::new(|| {
        core::array::from_fn(|step| 10_f64.powf(7.0 * (step as f64 - 255.0) / 256.0) as f32)
    });
    &GAINS
}

/// Floor 0: a smooth curve from line spectral pairs.
#[derive(Debug)]
pub(super) struct CurveFloor {
    order: usize,
    sample_rate: f32,
    map_size: u32,
    amplitude_bits: u32,
    amplitude_offset: f32,
    books: Vec<usize>,
}

impl CurveFloor {
    fn parse(reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Self, Fault> {
        let order = reader.bits(8) as usize;
        let map_rate = reader.bits(16);
        let map_size = reader.bits(16);
        let amplitude_bits = reader.bits(6);
        let amplitude_offset = reader.bits(8) as f32;
        let count = reader.bits(4) + 1;
        let chosen: Vec<_> = (0..count).map(|_| reader.bits(8) as usize).collect();
        let is_usable = |&book: &usize| {
            books
                .get(book)
                .is_some_and(|book| book.has_vectors() && book.dimensions > 0)
        };
        if order == 0 || map_rate == 0 || map_size == 0 || amplitude_bits > 32 || !chosen.iter().all(is_usable) {
            return Err("a floor has values that make no sense");
        }
        Ok(Self {
            order,
            sample_rate: map_rate as f32,
            map_size,
            amplitude_bits,
            amplitude_offset,
            books: chosen,
        })
    }

    fn read(&self, reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Option<Shape>, Fault> {
        let amplitude = reader.bits(self.amplitude_bits);
        if amplitude == 0 {
            return Ok(None);
        }
        let book = reader.bits(bits_for(self.books.len() as u32)) as usize;
        let book = *self
            .books
            .get(book)
            .ok_or("a floor uses a codebook that does not exist")?;
        let mut coefficients = Vec::with_capacity(self.order);
        let mut last = 0.0;
        while coefficients.len() < self.order && !reader.is_overrun() {
            let vector = books[book].read_vector(reader)?;
            coefficients.extend(vector.iter().map(|value| value + last));
            last = coefficients.last().copied().unwrap_or(0.0);
        }
        coefficients.truncate(self.order);
        let full = (1_u64 << self.amplitude_bits) - 1;
        Ok(Some(Shape::Curve {
            amplitude: amplitude as f32 * self.amplitude_offset / full as f32,
            coefficients,
        }))
    }

    fn apply(&self, amplitude: f32, coefficients: &[f32], spectrum: &mut [f32]) {
        /// Decibels as an exponent of e.
        const DECIBEL: f32 = 0.115_129_25;
        let bark = |rate: f32| {
            13.1 * (0.000_74 * rate).atan() + 2.24 * (0.000_000_018_5 * rate * rate).atan() + 0.000_1 * rate
        };
        let count = spectrum.len() as f32;
        let scale = self.map_size as f32 / bark(self.sample_rate / 2.0);
        let place = |index: usize| {
            let place = (bark(self.sample_rate * index as f32 / (2.0 * count)) * scale) as u32;
            place.min(self.map_size - 1)
        };
        let cosines: Vec<_> = coefficients.iter().map(|value| 2.0 * value.cos()).collect();
        let (mut known, mut gain) = (None, 0.0);
        for (index, value) in spectrum.iter_mut().enumerate() {
            let place = place(index);
            if known != Some(place) {
                known = Some(place);
                let cosine = 2.0 * (PI * place as f32 / self.map_size as f32).cos();
                let product = |first: usize| -> f32 {
                    let factors = cosines.iter().skip(first).step_by(2);
                    factors.map(|value| (value - cosine) * (value - cosine)).product()
                };
                let (even, odd) = (product(0), product(1));
                let sum = if coefficients.len().is_multiple_of(2) {
                    odd * (2.0 - cosine) / 4.0 + even * (2.0 + cosine) / 4.0
                } else {
                    odd * (4.0 - cosine * cosine) / 4.0 + even / 4.0
                };
                gain = (DECIBEL * (amplitude / sum.sqrt() - self.amplitude_offset)).exp();
            }
            *value *= gain;
        }
    }
}
