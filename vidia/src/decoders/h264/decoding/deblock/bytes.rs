//! Edges that [`super::avx2`] filters: those of a strength below the strongest one in pictures of 8 bits whose chroma, if
//! there is any, has half of the rows and columns.

use super::{
    BandFilter, Current, Lines, Quantisers, REACH,
    avx2::{self, Sides},
    strength::Strengths,
};
use crate::decoders::{
    common::{media::Chroma, simd::has_avx2},
    h264::picture::{Sample, Shape},
};

/// Whether the processor and the picture have what it takes.
pub(super) fn is_possible<S: Sample>(shape: &Shape) -> bool {
    S::bytes(&[]).is_some() && matches!(shape.chroma, Chroma::Monochrome | Chroma::Yuv420) && has_avx2()
}

/// Where the rows next to a horizontal edge lie in a plane.
#[derive(Clone, Copy)]
struct Place {
    upper: usize,
    lower: usize,
    /// The upper ones are in the band above.
    is_split: bool,
}

/// Parts the rows of a plane that begins at `start`.
fn sides<'a>(above: &'a mut [u8], band: &'a mut [u8], start: usize, place: Place) -> Sides<'a> {
    let (upper, lower) = (start + place.upper, start + place.lower);
    if place.is_split {
        return Sides {
            upper: &mut above[upper..],
            lower: &mut band[lower..],
        };
    }
    let (before, lower) = band.split_at_mut(lower);
    Sides {
        upper: &mut before[upper..],
        lower,
    }
}

impl<S: Sample> BandFilter<'_, S> {
    /// An edge between columns of blocks in all planes.
    pub(super) fn vertical_bytes(
        &mut self,
        current: &Current<'_>,
        edge: usize,
        strengths: Strengths,
        quantisers: Quantisers,
    ) {
        let offsets = self.offsets(current.slice);
        let shape = self.shape;
        let Some(samples) = S::bytes_mut(&mut self.band.samples) else {
            return;
        };
        let place = |plane: usize, column: usize| {
            let (width, height) = shape.block(plane);
            let row = if current.info.is_field {
                current.lower
            } else {
                current.lower * height
            };
            let distance = Lines::of(current).step * shape.stride(plane);
            (row * shape.stride(plane) + current.x * width + column - REACH, distance)
        };
        if edge.is_multiple_of(2) || !current.info.has_large_transform {
            let (start, distance) = place(0, edge * 4);
            // SAFETY: there only are such filters when the processor was asked for these features.
            unsafe { avx2::vertical_luma(&mut samples[start..], distance, strengths, quantisers[0], offsets) };
        }
        if edge.is_multiple_of(2) && shape.planes() > 1 {
            let (start, distance) = place(1, edge * 2);
            let (first, second) = samples.split_at_mut(shape.plane_start(2));
            let planes = [&mut first[shape.plane_start(1) + start..], &mut second[start..]];
            let quantisers = [quantisers[1], quantisers[2]];
            // SAFETY: as above.
            unsafe { avx2::vertical_chroma(planes, distance, strengths, quantisers, offsets) };
        }
    }

    /// An edge between rows of blocks in all planes.
    pub(super) fn horizontal_bytes(
        &mut self,
        current: &Current<'_>,
        edge: usize,
        lines: Lines,
        strengths: Strengths,
        quantisers: Quantisers,
        is_large: bool,
    ) {
        /// Rows that are read on each side.
        const OF_LUMA: usize = 3;
        const OF_CHROMA: usize = 2;
        let offsets = self.offsets(current.slice);
        let shape = self.shape;
        let samples = (
            S::bytes_mut(&mut self.above.samples),
            S::bytes_mut(&mut self.band.samples),
        );
        let (Some(above), Some(band)) = samples else { return };
        let place = |plane: usize, row: usize, reach: usize| {
            let (width, height) = shape.block(plane);
            let stride = shape.stride(plane);
            let first = if lines.step == 2 {
                lines.first
            } else {
                lines.first * height
            };
            let lower = (first + row * lines.step) * stride + current.x * width;
            // the upper side lies in this band or as a whole in the one above
            let is_split = row == 0 && (lines.step == 2 || lines.first == 0);
            let end = if is_split {
                lower + shape.band_rows(plane) * stride
            } else {
                lower
            };
            let distance = lines.step * stride;
            let upper = end - reach * distance;
            (Place { upper, lower, is_split }, distance)
        };
        if edge.is_multiple_of(2) || !is_large {
            let (place, distance) = place(0, edge * 4, OF_LUMA);
            let sides = sides(above, band, 0, place);
            // SAFETY: there only are such filters when the processor was asked for these features.
            unsafe { avx2::horizontal_luma(sides, distance, strengths, quantisers[0], offsets) };
        }
        if edge.is_multiple_of(2) && shape.planes() > 1 {
            let (place, distance) = place(1, edge * 2, OF_CHROMA);
            let second = shape.plane_start(2);
            // there is no band above the first one
            let (above, second_above) = above.split_at_mut(second.min(above.len()));
            let (band, second_band) = band.split_at_mut(second);
            let planes = [
                sides(above, band, shape.plane_start(1), place),
                sides(second_above, second_band, 0, place),
            ];
            let quantisers = [quantisers[1], quantisers[2]];
            // SAFETY: as above.
            unsafe { avx2::horizontal_chroma(planes, distance, strengths, quantisers, offsets) };
        }
    }
}
