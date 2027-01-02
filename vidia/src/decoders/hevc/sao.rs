//! Sample adaptive offset, ITU-T H.265 clause 8.7.3.

use crate::decoders::{
    common::with_avx2,
    hevc::{
        format::{Format, Sample},
        layout::Layout,
        picture::{EdgeClass, Exemption, LOG2_CELL, Offsets, Work, WorkPlane},
        picture_set::PictureSet,
        sequence::Sequence,
    },
};

const BANDS: usize = 32;

/// A part of a plane inside of one tree block.
#[derive(Clone, Copy)]
struct Area {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

/// What is added to a sample and what is taken away, one of them is zero.
#[derive(Clone, Copy, Default)]
struct Change<S> {
    up: S,
    down: S,
}

impl<S: Sample> Change<S> {
    fn new(offset: i16) -> Self {
        Self {
            up: S::new(i32::from(offset.max(0))),
            down: S::new(i32::from((-offset).max(0))),
        }
    }
}

/// Filters the rows `rows` of all planes, counted in luma, into the finished picture. `targets` begin with the first of
/// these rows. All rows down to one below the last must be through the deblocking filter.
pub fn filter_rows<F: Format>(
    work: &Work<F>,
    (sequence, set, layout): (&Sequence, &PictureSet, &Layout),
    rows: std::ops::Range<usize>,
    mut targets: [(&mut [F::Sample], usize); 3],
) {
    let log2_ctb = sequence.log2_ctb;
    for (plane, (target, stride)) in targets.iter_mut().enumerate() {
        let source = &work.planes[plane];
        let size = source.size;
        if size.width == 0 {
            continue;
        }
        let stride = *stride;
        let (first, last) = (rows.start >> size.down, rows.end >> size.down);
        if source.stride == stride {
            let length = (last - first) * stride;
            target[..length].copy_from_slice(&source.samples[first * stride..][..length]);
        } else {
            for (row, target) in (first..last).zip(target.chunks_mut(stride)) {
                let from = row * source.stride;
                target[..size.width].copy_from_slice(&source.samples[from..from + size.width]);
            }
        }
        let highest: i32 = (1 << sequence.depths[usize::from(plane > 0)]) - 1;
        for block_row in rows.start >> log2_ctb..rows.end.div_ceil(1 << log2_ctb) {
            let bound = |row: usize| ((row << log2_ctb) >> size.down).clamp(first, last);
            for column in 0..layout.columns {
                let block = &work.blocks[block_row * layout.columns + column];
                let side = |column: usize| ((column << log2_ctb) >> size.across).min(size.width);
                let area = Area {
                    left: side(column),
                    right: side(column + 1),
                    top: bound(block_row),
                    bottom: bound(block_row + 1),
                };
                if area.top == area.bottom {
                    continue;
                }
                match block.offsets[plane] {
                    Offsets::None => continue,
                    Offsets::Bands(band, offsets) => {
                        let shift = highest.count_ones() - BANDS.ilog2();
                        filter_bands(
                            source,
                            area,
                            (&mut *target, stride, first),
                            (band, shift),
                            offsets,
                            highest,
                        );
                    }
                    Offsets::Edges(class, offsets) => {
                        filter_edges(source, area, (&mut *target, stride, first), class, offsets, highest);
                        let borders = Borders::new(work, layout, set, (column, block_row));
                        if borders.has_closed() {
                            let whole = Area {
                                top: (block_row << log2_ctb) >> size.down,
                                bottom: (((block_row + 1) << log2_ctb) >> size.down).min(size.height),
                                ..area
                            };
                            borders.restore(source, (area, whole), (&mut *target, stride, first), class);
                        }
                    }
                }
                if work.has_exempt {
                    restore_exempt(work, plane, area, (&mut *target, stride, first));
                }
            }
        }
    }
}

/// Rows of the finished plane, the length of one and the number of the first.
type Target<'a, S> = (&'a mut [S], usize, usize);

fn filter_bands<S: Sample>(
    source: &WorkPlane<S>,
    area: Area,
    (target, stride, first): Target<'_, S>,
    (band, shift): (u8, u32),
    offsets: [i16; 4],
    highest: i32,
) {
    let changes = offsets.map(Change::new);
    let highest = S::new(highest);
    for row in area.top..area.bottom {
        let from = row * source.stride;
        let samples = &source.samples[from + area.left..from + area.right];
        let start = (row - first) * stride;
        let target = &mut target[start + area.left..start + area.right];
        filter_band_line(target, samples, (S::new(band.into()), shift), changes, highest);
    }
}

fn filter_band_line<S: Sample>(target: &mut [S], samples: &[S], band: (S, u32), changes: [Change<S>; 4], highest: S) {
    with_avx2!(change_band_line::<S: Sample>(
        target: &mut [S],
        samples: &[S],
        band: (S, u32),
        changes: [Change<S>; 4],
        highest: S,
    ));
}

#[inline(always)]
fn change_band_line<S: Sample>(
    target: &mut [S],
    samples: &[S],
    (band, shift): (S, u32),
    changes: [Change<S>; 4],
    highest: S,
) {
    for (target, &sample) in target.iter_mut().zip(samples) {
        let index = sample.band(shift, band);
        let (mut up, mut down) = (S::default(), S::default());
        // no table, for which the compiler finds no vectors
        for (offset, change) in changes.iter().enumerate() {
            let is_hit = index == S::new(offset as i32);
            up = up.or(change.up.when(is_hit));
            down = down.or(change.down.when(is_hit));
        }
        *target = sample.changed(up, down, highest);
    }
}

/// Changes samples that stick out from their neighbours in one direction. Those at the border of the picture stay.
fn filter_edges<S: Sample>(
    source: &WorkPlane<S>,
    area: Area,
    (target, stride, first): Target<'_, S>,
    class: EdgeClass,
    offsets: [i16; 4],
    highest: i32,
) {
    let size = source.size;
    let is_across = class != EdgeClass::Vertical;
    let (left, right) = if is_across {
        (area.left.max(1), area.right.min(size.width - 1))
    } else {
        (area.left, area.right)
    };
    let is_down = class != EdgeClass::Horizontal;
    let (top, bottom) = if is_down {
        (area.top.max(1), area.bottom.min(size.height - 1))
    } else {
        (area.top, area.bottom)
    };
    if left >= right {
        return;
    }
    let back = match class {
        EdgeClass::Horizontal => 1,
        EdgeClass::Vertical => source.stride,
        EdgeClass::Falling => source.stride + 1,
        EdgeClass::Rising => source.stride - 1,
    };
    // offsets of a minimum and an inner corner go up, those of an outer corner and a maximum go down
    let changes = offsets.map(|offset| S::new(i32::from(offset.unsigned_abs())));
    for row in top..bottom {
        let from = row * source.stride + left;
        let width = right - left;
        let samples = &source.samples;
        let lines = [
            &samples[from..from + width],
            &samples[from - back..from - back + width],
            &samples[from + back..from + back + width],
        ];
        let start = (row - first) * stride + left;
        filter_edge_line(&mut target[start..start + width], lines, changes, S::new(highest));
    }
}

fn filter_edge_line<S: Sample>(target: &mut [S], lines: [&[S]; 3], changes: [S; 4], highest: S) {
    with_avx2!(
        change_edge_line::<S: Sample>(target: &mut [S], lines: [&[S]; 3], changes: [S; 4], highest: S)
    );
}

#[inline(always)]
fn change_edge_line<S: Sample>(target: &mut [S], lines: [&[S]; 3], changes: [S; 4], highest: S) {
    let [samples, before, after] = lines;
    let [minimum, inner, outer, maximum] = changes;
    for (((target, &sample), &before), &after) in target.iter_mut().zip(samples).zip(before).zip(after) {
        let above = [sample.is_above(before), sample.is_above(after)];
        let below = [before.is_above(sample), after.is_above(sample)];
        let (is_above_any, is_below_any) = (above[0] | above[1], below[0] | below[1]);
        let up = minimum
            .when(below[0] & below[1])
            .or(inner.when(below[0] != below[1] && !is_above_any));
        let down = maximum
            .when(above[0] & above[1])
            .or(outer.when(above[0] != above[1] && !is_below_any));
        *target = sample.changed(up, down, highest);
    }
}

/// Which of the tree blocks around one may be looked at, by row and column.
struct Borders {
    is_open: [[bool; 3]; 3],
}

impl Borders {
    fn new<F: Format>(work: &Work<F>, layout: &Layout, set: &PictureSet, (column, row): (usize, usize)) -> Self {
        let own = row * layout.columns + column;
        let crosses_tiles = set.tiles.as_ref().is_none_or(|tiles| tiles.filters_across);
        let slice = |raster: usize| work.slices.get(usize::from(work.blocks[raster].slice).wrapping_sub(1));
        let is_open = |down: usize, across: usize| {
            let (row, column) = (row + down, column + across);
            if row == 0 || column == 0 || row > layout.rows || column > layout.columns {
                // the filter itself stops there
                return true;
            }
            let other = (row - 1) * layout.columns + column - 1;
            if !crosses_tiles && layout.tile[other] != layout.tile[own] {
                return false;
            }
            let (Some(own_slice), Some(other_slice)) = (slice(own), slice(other)) else {
                return true;
            };
            if own_slice.address == other_slice.address {
                return true;
            }
            let later = if layout.order[other] > layout.order[own] {
                other_slice
            } else {
                own_slice
            };
            later.filters_across
        };
        Self {
            is_open: std::array::from_fn(|down| std::array::from_fn(|across| is_open(down, across))),
        }
    }

    fn has_closed(&self) -> bool {
        self.is_open != [[true; 3]; 3]
    }

    /// Takes back changes of samples at the borders, `whole` is the tree block around the area.
    fn restore<S: Sample>(
        &self,
        source: &WorkPlane<S>,
        (area, whole): (Area, Area),
        (target, stride, first): Target<'_, S>,
        class: EdgeClass,
    ) {
        let (across, down): (isize, isize) = match class {
            EdgeClass::Horizontal => (1, 0),
            EdgeClass::Vertical => (0, 1),
            EdgeClass::Falling => (1, 1),
            EdgeClass::Rising => (-1, 1),
        };
        let zone = |place: isize, start: usize, end: usize| {
            if place < start as isize {
                0
            } else {
                1 + usize::from(place >= end as isize)
            }
        };
        let mut check = |x: usize, y: usize| {
            let is_open = |sign: isize| {
                let (x, y) = (x as isize + sign * across, y as isize + sign * down);
                self.is_open[zone(y, whole.top, whole.bottom)][zone(x, whole.left, whole.right)]
            };
            if !(is_open(1) && is_open(-1)) {
                target[(y - first) * stride + x] = source.samples[y * source.stride + x];
            }
        };
        for y in area.top..area.bottom {
            if y == whole.top || y + 1 == whole.bottom {
                (area.left..area.right).for_each(|x| check(x, y));
            } else {
                check(area.left, y);
                check(area.right - 1, y);
            }
        }
    }
}

/// Lossless blocks and samples that were stored as they are keep their values.
fn restore_exempt<F: Format>(work: &Work<F>, plane: usize, area: Area, (target, stride, first): Target<'_, F::Sample>) {
    let source = &work.planes[plane];
    let size = source.size;
    let cell = 1 << (LOG2_CELL - size.across);
    for y in area.top..area.bottom {
        let cells = ((y << size.down) >> LOG2_CELL) * work.cells;
        for x in (area.left..area.right).step_by(cell) {
            if work.exemptions[cells + (x << size.across >> LOG2_CELL)] == Exemption::All {
                let from = y * source.stride + x;
                let to = (y - first) * stride + x;
                target[to..to + cell].copy_from_slice(&source.samples[from..from + cell]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_change_by_their_shape() {
        let samples = [10_u8, 10, 10, 10, 10, 0, 255];
        let before = [11, 11, 9, 9, 11, 1, 254];
        let after = [11, 10, 10, 9, 9, 1, 254];
        let mut target = [0; 7];
        filter_edge_line(&mut target, [&samples, &before, &after], [4, 3, 2, 1], 255);
        assert_eq!(target, [14, 13, 8, 9, 10, 4, 254]);
    }

    #[test]
    fn sums_stay_in_the_range_of_the_depth() {
        let mut target = [0_u16; 2];
        filter_edge_line(&mut target, [&[1022, 1], &[1023, 0], &[1023, 0]], [28, 0, 0, 28], 1023);
        assert_eq!(target, [1023, 0]);
    }
}
