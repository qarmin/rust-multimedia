//! The deblocking filter, clause 8.7, which goes over a row of macroblocks when that is complete.

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(target_arch = "x86_64")]
mod bytes;
mod kernel;
mod strength;

use self::{
    kernel::{LANES, Lanes, Offsets, Rows, STRONGEST, Thresholds},
    strength::{Far, Side, Strengths},
};
use super::canvas::{BLOCKS, Canvas, Info, SliceFilter};
use crate::decoders::{
    common::media::Chroma,
    h264::{
        picture::{Band, Picture, Sample, Shape},
        slice_header::FilterEdges,
    },
};

/// Samples on each side of an edge that the filter looks at.
const REACH: usize = 4;

/// Filters all rows that can be, and hands those out that nothing changes any more.
pub(super) fn advance<S: Sample>(canvas: &mut Canvas<S>, target: &Picture<S>) {
    let whole = canvas.shape.width * canvas.shape.band_height;
    while canvas.done.get(canvas.filtered) == Some(&whole) {
        let index = canvas.filtered;
        if canvas.has_samples {
            filter_band(canvas, index);
        }
        if index > 0 {
            canvas.publish(target, index - 1);
        }
        canvas.filtered += 1;
        if canvas.filtered == canvas.done.len() {
            canvas.publish(target, index);
        }
    }
}

fn filter_band<S: Sample>(canvas: &mut Canvas<S>, index: usize) {
    if canvas
        .filters
        .iter()
        .all(|slice| slice.filter.edges == FilterEdges::None)
    {
        return;
    }
    let Some(band) = canvas.bands[index].take() else { return };
    let above = index.checked_sub(1).and_then(|above| canvas.bands[above].take());
    let mut filter = BandFilter {
        canvas,
        shape: canvas.shape,
        #[cfg(target_arch = "x86_64")]
        is_of_bytes: bytes::is_possible::<S>(&canvas.shape),
        index,
        has_above: above.is_some(),
        above: above.unwrap_or_else(Band::empty),
        band,
    };
    for x in 0..filter.shape.width {
        for lower in 0..filter.shape.band_height {
            filter.macroblock(x, lower);
        }
    }
    let BandFilter {
        above, band, has_above, ..
    } = filter;
    if has_above {
        canvas.bands[index - 1] = Some(above);
    }
    canvas.bands[index] = Some(band);
}

struct BandFilter<'a, S> {
    canvas: &'a Canvas<S>,
    shape: Shape,
    /// Most edges are for [`bytes`].
    #[cfg(target_arch = "x86_64")]
    is_of_bytes: bool,
    index: usize,
    has_above: bool,
    above: Band<S>,
    band: Band<S>,
}

/// The macroblock whose edges are filtered.
#[derive(Clone, Copy)]
struct Current<'a> {
    info: &'a Info,
    slice: &'a SliceFilter,
    x: usize,
    /// Row in the pair.
    lower: usize,
    index: usize,
    far: Far,
}

/// Rows of samples next to a horizontal edge: that of `q0`, which may lie in the upper band, and their distance.
#[derive(Clone, Copy)]
struct Lines {
    first: usize,
    step: usize,
}

/// Quantisers on both sides of an edge, by plane.
type Quantisers = [i32; 3];

fn averaged(first: &Info, second: &Info) -> Quantisers {
    std::array::from_fn(|plane| (i32::from(first.quantisers[plane]) + i32::from(second.quantisers[plane]) + 1) >> 1)
}

impl<S: Sample> BandFilter<'_, S> {
    fn info(&self, index: usize) -> (&Info, &SliceFilter) {
        let info = &self.canvas.infos[index];
        (info, self.canvas.filter_of(info.slice))
    }

    /// A macroblock of this band or of the one above, by its row relative to the first one of this band.
    fn side(&self, index: usize) -> Side<'_> {
        let (info, slice) = self.info(index);
        let width = self.shape.width;
        let first = self.index * self.shape.band_height * width;
        let motion = match index.checked_sub(first) {
            Some(index) => &self.band.motion[index],
            None => &self.above.motion[index + self.shape.band_height * width - first],
        };
        Side {
            info,
            motion,
            is_intra: info.kind.is_intra() || slice.is_switching,
        }
    }

    const fn is_field_picture(&self) -> bool {
        self.canvas.is_field
    }

    fn macroblock(&mut self, x: usize, lower: usize) {
        let width = self.shape.width;
        let index = (self.index * self.shape.band_height + lower) * width + x;
        let canvas = self.canvas;
        let info = &canvas.infos[index];
        let slice = canvas.filter_of(info.slice);
        if slice.filter.edges == FilterEdges::None {
            return;
        }
        let current = Current {
            info,
            slice,
            x,
            lower,
            index,
            far: Far::new(info.is_field || self.is_field_picture()),
        };
        let inside = strength::inside(&self.side(index), current.far);
        if x > 0 && self.is_reached(info, index - lower * width - 1) {
            self.left_edge(&current);
        }
        let own = averaged(info, info);
        for (edge, &strengths) in inside[0].iter().enumerate() {
            self.vertical(&current, edge + 1, strengths, own);
        }
        self.upper_edge(&current);
        let lines = Lines::of(&current);
        for (edge, &strengths) in inside[1].iter().enumerate() {
            self.horizontal(&current, edge + 1, lines, strengths, own, info.has_large_transform);
        }
    }

    /// Whether the edge to this neighbour is filtered.
    fn is_reached(&self, info: &Info, other: usize) -> bool {
        let slice = self.canvas.filter_of(info.slice);
        slice.filter.edges == FilterEdges::All || self.canvas.infos[other].slice == info.slice
    }

    fn offsets(&self, slice: &SliceFilter) -> Offsets {
        Offsets {
            alpha: slice.filter.alpha_offset,
            beta: slice.filter.beta_offset,
            bit_depth: self.shape.bit_depth,
        }
    }

    const fn largest(&self) -> i32 {
        (1 << self.shape.bit_depth) - 1
    }

    fn left_edge(&mut self, current: &Current<'_>) {
        let width = self.shape.width;
        let upper = current.index - current.lower * width - 1;
        let is_other_field = self.canvas.infos[upper].is_field;
        if is_other_field == current.info.is_field {
            let other = current.index - 1;
            let strengths = strength::left(&self.side(other), &self.side(current.index), current.far);
            let quantisers = averaged(&self.canvas.infos[other], current.info);
            self.vertical(current, 0, strengths, quantisers);
        } else {
            self.mixed_left_edge(current, upper);
        }
    }

    /// Between a pair of fields and a pair of parts of the frame, where every row has another neighbour.
    fn mixed_left_edge(&mut self, current: &Current<'_>, upper: usize) {
        const ROWS: usize = 16;
        let sides = [upper, upper + self.shape.width].map(|index| self.side(index));
        let side = self.side(current.index);
        let mut strengths = [0; ROWS];
        let mut quantisers = [[0; ROWS]; 3];
        for row in 0..ROWS {
            let (which, other_row) = if current.info.is_field {
                let row = 2 * row + current.lower;
                (row / ROWS, row % ROWS)
            } else {
                (row % 2, usize::midpoint(row, current.lower * ROWS))
            };
            let other = &sides[which];
            strengths[row] = strength::mixed(other, other_row / 4 * BLOCKS + 3, &side, row / 4 * BLOCKS, true);
            let averages = averaged(other.info, current.info);
            for (of_plane, average) in quantisers.iter_mut().zip(averages) {
                of_plane[row] = average;
            }
        }
        for plane in 0..self.shape.planes() {
            let rows = self.shape.block(plane).1;
            let lanes: [usize; LANES] = std::array::from_fn(|row| match (rows == LANES, current.info.is_field) {
                (true, _) => row,
                // rows of chroma belong to those of luma in the same field
                (false, true) => 2 * row % LANES,
                (false, false) => (row / 2 * 4 + row % 2) % LANES,
            });
            let strengths = lanes.map(|lane| strengths[lane]);
            let quantisers = lanes.map(|lane| quantisers[plane][lane]);
            for is_strong in [false, true] {
                let mut strengths = strengths.map(|strength| {
                    if (strength == STRONGEST) == is_strong {
                        strength
                    } else {
                        0
                    }
                });
                strengths[rows..].fill(0);
                self.vertical_lanes(current, &[plane], 0, &strengths, &quantisers, is_strong);
            }
        }
    }

    /// An edge between columns of blocks in all planes.
    fn vertical(&mut self, current: &Current<'_>, edge: usize, strengths: Strengths, quantisers: Quantisers) {
        if strengths == [0; BLOCKS] {
            return;
        }
        let is_strong = strengths[0] == STRONGEST;
        #[cfg(target_arch = "x86_64")]
        if self.is_of_bytes && !is_strong {
            return self.vertical_bytes(current, edge, strengths, quantisers);
        }
        for plane in 0..self.shape.planes() {
            let (width, height) = self.shape.block(plane);
            if width == LANES {
                if current.info.has_large_transform && edge % 2 == 1 {
                    return;
                }
                let of_plane = [quantisers[plane]; BLOCKS];
                self.vertical_lanes(current, &[plane], edge * 4, &strengths, &of_plane, is_strong);
            } else if edge % 2 == 1 {
                return;
            } else if height == LANES {
                let of_plane = [quantisers[plane]; BLOCKS];
                self.vertical_lanes(current, &[plane], edge * 2, &strengths, &of_plane, is_strong);
            } else {
                // both planes together
                let strengths: [u8; 8] = std::array::from_fn(|piece| strengths[piece % BLOCKS]);
                let quantisers: [i32; 8] = std::array::from_fn(|piece| quantisers[1 + piece / BLOCKS]);
                self.vertical_lanes(current, &[1, 2], edge * 2, &strengths, &quantisers, is_strong);
                return;
            }
        }
    }

    /// Filters an edge in front of `column`, in planes that share the lanes.
    fn vertical_lanes<const PIECES: usize>(
        &mut self,
        current: &Current<'_>,
        planes: &[usize],
        column: usize,
        strengths: &[u8; PIECES],
        quantisers: &[i32; PIECES],
        is_strong: bool,
    ) {
        let Some(thresholds) = Thresholds::new(strengths, quantisers, self.offsets(current.slice)) else {
            return;
        };
        let (width, height) = self.shape.block(planes[0]);
        let stride = self.shape.stride(planes[0]);
        let distance = Lines::of(current).step * stride;
        let first_row = if current.info.is_field {
            current.lower
        } else {
            current.lower * height
        };
        let start = first_row * stride + current.x * width + column - REACH;
        let mut lines: Lanes<S> = [[S::default(); 2 * REACH]; LANES];
        for (&plane, lines) in planes.iter().zip(lines.chunks_exact_mut(height)) {
            let samples = &self.band.samples[self.shape.plane_start(plane) + start..];
            for (line, samples) in lines.iter_mut().zip(samples.chunks(distance)) {
                if let Some(samples) = samples.first_chunk() {
                    *line = *samples;
                }
            }
        }
        kernel::filter_lanes(&mut lines, &thresholds, is_strong, width < LANES, self.largest());
        for (&plane, lines) in planes.iter().zip(lines.chunks_exact(height)) {
            let samples = &mut self.band.samples[self.shape.plane_start(plane) + start..];
            for (line, samples) in lines.iter().zip(samples.chunks_mut(distance)) {
                if let Some(samples) = samples.first_chunk_mut() {
                    *samples = *line;
                }
            }
        }
    }

    fn upper_edge(&mut self, current: &Current<'_>) {
        let width = self.shape.width;
        let is_field = current.info.is_field;
        let lines = Lines::of(current);
        let is_large = current.info.has_large_transform;
        if current.lower == 1 && !is_field {
            let other = current.index - width;
            let strengths = strength::upper(&self.side(other), &self.side(current.index), current.far, true);
            let quantisers = averaged(&self.canvas.infos[other], current.info);
            self.horizontal(current, 0, lines, strengths, quantisers, is_large);
            return;
        }
        if !self.has_above {
            return;
        }
        // the lowest macroblock above
        let nearest = (self.index * self.shape.band_height - 1) * width + current.x;
        if !self.is_reached(current.info, nearest) {
            return;
        }
        let is_other_field = self.canvas.infos[nearest].is_field;
        match (is_field, is_other_field) {
            (false, true) => {
                // the frame macroblock is filtered as if it were two fields
                for (parity, other) in [nearest - width, nearest].into_iter().enumerate() {
                    let lines = Lines { first: parity, step: 2 };
                    self.mixed_upper_edge(current, other, lines);
                }
            }
            (true, false) => self.mixed_upper_edge(current, nearest, lines),
            _ => {
                let other = if is_field && current.lower == 0 {
                    nearest - width
                } else {
                    nearest
                };
                let is_frame = !is_field && !self.is_field_picture();
                let strengths = strength::upper(&self.side(other), &self.side(current.index), current.far, is_frame);
                let quantisers = averaged(&self.canvas.infos[other], current.info);
                self.horizontal(current, 0, lines, strengths, quantisers, is_large);
            }
        }
    }

    fn mixed_upper_edge(&mut self, current: &Current<'_>, other: usize, lines: Lines) {
        let side = self.side(current.index);
        let above = self.side(other);
        let strengths =
            std::array::from_fn(|column| strength::mixed(&above, 3 * BLOCKS + column, &side, column, false));
        let quantisers = averaged(above.info, current.info);
        self.horizontal(current, 0, lines, strengths, quantisers, false);
    }

    /// An edge between rows of blocks in all planes.
    fn horizontal(
        &mut self,
        current: &Current<'_>,
        edge: usize,
        lines: Lines,
        strengths: Strengths,
        quantisers: Quantisers,
        is_large: bool,
    ) {
        if strengths == [0; BLOCKS] {
            return;
        }
        let is_strong = strengths[0] == STRONGEST;
        #[cfg(target_arch = "x86_64")]
        if self.is_of_bytes && !is_strong {
            return self.horizontal_bytes(current, edge, lines, strengths, quantisers, is_large);
        }
        let is_inside_block = is_large && edge % 2 == 1;
        if !is_inside_block {
            let of_plane = [quantisers[0]; BLOCKS];
            self.horizontal_lanes::<LANES, _>(current, &[0], edge * 4, lines, &strengths, &of_plane, is_strong);
        }
        match self.shape.chroma {
            Chroma::Monochrome => {}
            Chroma::Yuv444 => {
                if !is_inside_block {
                    for plane in 1..3 {
                        let of_plane = [quantisers[plane]; BLOCKS];
                        self.horizontal_lanes::<LANES, _>(
                            current,
                            &[plane],
                            edge * 4,
                            lines,
                            &strengths,
                            &of_plane,
                            is_strong,
                        );
                    }
                }
            }
            chroma => {
                let row = match chroma {
                    Chroma::Yuv422 => edge * 4,
                    _ if edge % 2 == 1 => return,
                    _ => edge * 2,
                };
                // both planes together
                let strengths: [u8; 8] = std::array::from_fn(|piece| strengths[piece % BLOCKS]);
                let quantisers: [i32; 8] = std::array::from_fn(|piece| quantisers[1 + piece / BLOCKS]);
                self.horizontal_lanes::<8, _>(current, &[1, 2], row, lines, &strengths, &quantisers, is_strong);
            }
        }
    }

    /// Filters an edge above `row`, in planes that share the lanes, `WIDTH` for each.
    fn horizontal_lanes<const WIDTH: usize, const PIECES: usize>(
        &mut self,
        current: &Current<'_>,
        planes: &[usize],
        row: usize,
        lines: Lines,
        strengths: &[u8; PIECES],
        quantisers: &[i32; PIECES],
        is_strong: bool,
    ) {
        let Some(thresholds) = Thresholds::new(strengths, quantisers, self.offsets(current.slice)) else {
            return;
        };
        let is_chroma = WIDTH < LANES;
        let (height, band_rows) = (self.shape.block(planes[0]).1, self.shape.band_rows(planes[0]));
        let stride = self.shape.stride(planes[0]);
        let distance = lines.step * stride;
        let first = if lines.step == 2 {
            lines.first
        } else {
            lines.first * height
        };
        let below = (first + row * lines.step) * stride + current.x * WIDTH;
        // the upper side lies in this band or as a whole in the one above
        let is_split = row == 0 && (lines.step == 2 || lines.first == 0);
        let above = if is_split { below + band_rows * stride } else { below } - REACH * distance;
        let place = |plane: usize, index: usize| {
            let side = if index < REACH {
                above + index * distance
            } else {
                below + (index - REACH) * distance
            };
            self.shape.plane_start(plane) + side
        };
        let mut rows: Rows<S> = [[S::default(); LANES]; 2 * REACH];
        for (index, to) in rows.iter_mut().enumerate() {
            let band = if is_split && index < REACH {
                &self.above
            } else {
                &self.band
            };
            for (&plane, to) in planes.iter().zip(to.as_chunks_mut::<WIDTH>().0) {
                if let Some(from) = band.samples[place(plane, index)..].first_chunk() {
                    *to = *from;
                }
            }
        }
        kernel::filter(&mut rows, &thresholds, is_strong, is_chroma, self.largest());
        let changed = if is_chroma {
            REACH - 1..REACH + 1
        } else {
            1..2 * REACH - 1
        };
        for index in changed {
            let band = if is_split && index < REACH {
                &mut self.above
            } else {
                &mut self.band
            };
            for (&plane, from) in planes.iter().zip(rows[index].as_chunks::<WIDTH>().0) {
                if let Some(to) = band.samples[place(plane, index)..].first_chunk_mut() {
                    *to = *from;
                }
            }
        }
    }
}

impl Lines {
    const fn of(current: &Current<'_>) -> Self {
        Self {
            first: current.lower,
            step: if current.info.is_field { 2 } else { 1 },
        }
    }
}
