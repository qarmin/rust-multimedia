//! Reference pictures of a slice, as frames and field macroblocks see them.

use std::sync::Arc;

use crate::decoders::h264::{
    order::Orders,
    parameters::picture_set::BidirectionalWeights,
    picture::{FrameBuffer, Key, Layout, Picture, Sample, Shape, key},
    prediction::weights::{Patch, Weighting},
    references::lists::{List, Listed, Presence},
    slice_header::{Parity, SliceHeader, SliceKind},
};

/// Rows of a picture that is coded as a frame or as two fields, seen as a frame or as a field.
#[derive(Clone, Copy)]
pub(super) struct View<'a, S> {
    /// Both fields, or twice the same picture.
    pictures: [&'a Picture<S>; 2],
    /// The rows come from both pictures in turn.
    is_woven: bool,
    /// Distance and first of the rows of a field in a frame.
    step: usize,
    first: usize,
}

impl<'a, S: Sample> View<'a, S> {
    pub(super) fn new(layout: &'a Layout<S>, field: Option<Parity>) -> Self {
        match (layout, field) {
            (Layout::Frame(picture), None) => Self::plain(picture),
            (Layout::Frame(picture), Some(field)) => Self {
                step: 2,
                first: field as usize,
                ..Self::plain(picture)
            },
            (Layout::Fields(fields), Some(field)) => Self::plain(&fields[field as usize]),
            (Layout::Fields([top, bottom]), None) => Self {
                pictures: [top, bottom],
                is_woven: true,
                step: 1,
                first: 0,
            },
        }
    }

    const fn plain(picture: &'a Picture<S>) -> Self {
        Self {
            pictures: [picture; 2],
            is_woven: false,
            step: 1,
            first: 0,
        }
    }

    /// Whether it has as many samples as a picture of this shape.
    pub(super) fn shape_matches(&self, shape: &Shape) -> bool {
        let own = &self.pictures[0].shape;
        own.width == shape.width && own.chroma == shape.chroma && self.rows(0) == shape.rows(0)
    }

    pub(super) const fn rows(&self, plane: usize) -> usize {
        let rows = self.pictures[0].shape.rows(plane);
        if self.is_woven { 2 * rows } else { rows / self.step }
    }

    /// A block with the distance of its rows, when all of it lies in the picture and in one band.
    #[inline(always)]
    pub(super) fn patch(
        &self,
        plane: usize,
        (x, y): (i32, i32),
        (width, height): (usize, usize),
    ) -> Option<Patch<'a, S>> {
        let shape = &self.pictures[0].shape;
        // a power of two
        let (stride, rows) = (shape.stride(plane), shape.band_rows(plane));
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        let at = y & (rows - 1);
        if self.is_woven || self.step > 1 || x + width > stride || at + height > rows || y >= shape.rows(plane) {
            return None;
        }
        let start = shape.plane_start(plane) + at * stride + x;
        let samples = &self.pictures[0].band(y >> rows.trailing_zeros()).samples;
        Some((&samples[start..start + (height - 1) * stride + width], stride))
    }

    /// Hands out `count` rows from `first` on. The nearest ones inside of the picture stand for those outside.
    #[inline(always)]
    pub(super) fn each_row(&self, plane: usize, first: i32, count: usize, mut visit: impl FnMut(usize, &'a [S])) {
        let shape = &self.pictures[0].shape;
        let (stride, start) = (shape.stride(plane), shape.plane_start(plane));
        // a power of two
        let rows = shape.band_rows(plane);
        let last = self.rows(plane) as i32 - 1;
        if self.step == 1 && !self.is_woven && first >= 0 && first + count as i32 <= last + 1 {
            // nearly all blocks: whole pieces of rows that lie one behind the other
            let mut row = 0;
            while row < count {
                let y = first as usize + row;
                let at = y & (rows - 1);
                let together = (rows - at).min(count - row);
                let samples = &self.pictures[0].band(y >> rows.trailing_zeros()).samples;
                let samples = &samples[start + at * stride..start + (at + together) * stride];
                for from in samples.chunks_exact(stride) {
                    visit(row, from);
                    row += 1;
                }
            }
            return;
        }
        const NONE: usize = usize::MAX;
        let mut bands: [(usize, &[S]); 2] = [(NONE, &[]); 2];
        for row in 0..count {
            let y = (first + row as i32).clamp(0, last) as usize;
            let (which, y) = if self.is_woven {
                (y % 2, y / 2)
            } else {
                (0, y * self.step + self.first)
            };
            let index = y >> rows.trailing_zeros();
            if bands[which].0 != index {
                let samples = &self.pictures[which].band(index).samples;
                bands[which] = (index, &samples[start..start + rows * stride]);
            }
            let at = (y & (rows - 1)) * stride;
            visit(row, &bands[which].1[at..at + stride]);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Reference<'a, S> {
    pub(super) view: View<'a, S>,
    pub(super) key: Key,
    order: i32,
    pub(super) is_long: bool,
    /// Something else stands in the place of what the stream lacks.
    pub(super) presence: Presence,
}

/// Where motion of the first picture of the second list comes from, table 8-6.
#[derive(Clone, Copy)]
pub(super) enum Colocated<'a, S> {
    Frame(&'a Picture<S>),
    /// Of a field picture.
    Field(&'a Picture<S>),
    /// Of a frame, which chooses one of its fields.
    Fields([&'a Picture<S>; 2]),
}

/// What the units of a macroblock are: those of the picture, or of one of the fields in it.
pub(super) const WHOLE: usize = 0;
const VIEWS: usize = 3;

pub(super) struct ReferenceTables<'a, S> {
    /// By view and list.
    lists: [[Vec<Reference<'a, S>>; 2]; VIEWS],
    /// `DistScaleFactor` by view and first reference, `None` where vectors are not scaled.
    scales: [Vec<Option<i32>>; VIEWS],
    /// Weights of the second list for implicit weighting, by view, first and second reference.
    implicit: [Vec<i32>; VIEWS],
    pub(super) colocated: Option<Colocated<'a, S>>,
    /// Which field of the colocated frame is closer in time.
    pub(super) nearest_field: usize,
}

/// `DistScaleFactor`, clause 8.4.1.2.3.
fn distance_scale(current: i32, first: i32, second: i32) -> Option<i32> {
    let clip = |difference: i32| difference.clamp(-128, 127);
    let to_first = clip(current.wrapping_sub(first));
    let between = clip(second.wrapping_sub(first));
    if between == 0 {
        return None;
    }
    let inverse = (16_384 + (between / 2).abs()) / between;
    Some(((to_first * inverse + 32) >> 6).clamp(-1024, 1023))
}

pub(super) const IMPLICIT_SHIFT: u32 = 5;
const EQUAL_WEIGHT: i32 = 1 << IMPLICIT_SHIFT;

/// Clause 8.4.2.3 for implicit weights.
fn implicit_weight<S>(current: i32, first: &Reference<'_, S>, second: &Reference<'_, S>) -> i32 {
    if first.is_long || second.is_long {
        return EQUAL_WEIGHT;
    }
    distance_scale(current, first.order, second.order)
        .map(|scale| scale >> 2)
        .filter(|weight| (-64..=128).contains(weight))
        .unwrap_or(EQUAL_WEIGHT)
}

pub(super) type BufferList = List<Arc<FrameBuffer>>;

impl<'a, S: Sample> ReferenceTables<'a, S> {
    /// `lists` have a picture everywhere, those that were lost are marked in `lost`.
    pub(super) fn new(
        header: &SliceHeader,
        orders: Orders,
        lists: &'a [BufferList; 2],
        component: usize,
        is_adaptive: bool,
    ) -> Option<Self> {
        let mut tables = Self {
            lists: Default::default(),
            scales: Default::default(),
            implicit: Default::default(),
            colocated: None,
            nearest_field: 0,
        };
        for (index, list) in lists.iter().enumerate() {
            for listed in list {
                let listed = listed.as_ref()?;
                let layout = S::components(&listed.picture)?.get(component)?;
                tables.lists[WHOLE][index].push(reference(listed, layout, listed.field));
                if is_adaptive {
                    for parity in Parity::BOTH {
                        for field in [parity, parity.opposite()] {
                            tables.lists[1 + parity as usize][index].push(reference(listed, layout, Some(field)));
                        }
                    }
                }
            }
        }
        if header.kind == SliceKind::B {
            let whole = header
                .field
                .map_or(orders[0].min(orders[1]), |field| orders[field as usize]);
            let views = if is_adaptive { VIEWS } else { 1 };
            for (view, current) in [whole, orders[0], orders[1]].into_iter().enumerate().take(views) {
                tables.relate(view, current, header);
            }
            let first = lists[1].first()?.as_ref()?;
            tables.colocated = Some(colocated(S::components(&first.picture)?.get(component)?, first.field));
            let distance = first.orders.map(|order| order.wrapping_sub(whole).unsigned_abs());
            tables.nearest_field = usize::from(distance[0] >= distance[1]);
        }
        Some(tables)
    }

    fn relate(&mut self, view: usize, current: i32, header: &SliceHeader) {
        let [firsts, seconds] = &self.lists[view];
        if !header.direct_spatial
            && let Some(second) = seconds.first()
        {
            self.scales[view] = (firsts.iter())
                .map(|first| distance_scale(current, first.order, second.order).filter(|_| !first.is_long))
                .collect();
        }
        if header.set.bidirectional_weights == BidirectionalWeights::Implicit {
            self.implicit[view] = (firsts.iter())
                .flat_map(|first| seconds.iter().map(|second| implicit_weight(current, first, second)))
                .collect();
        }
    }

    #[inline(always)]
    pub(super) fn get(&self, view: usize, list: usize, index: i8) -> &Reference<'a, S> {
        &self.lists[view][list][index as usize]
    }

    pub(super) fn first(&self, view: usize, list: usize) -> Option<&Reference<'a, S>> {
        self.lists[view][list].first()
    }

    pub(super) fn scale(&self, view: usize, index: i8) -> Option<i32> {
        self.scales[view].get(index as usize).copied().flatten()
    }

    /// The lowest index in the first list with this picture.
    pub(super) fn find(&self, view: usize, key: Key) -> Option<i8> {
        let index = self.lists[view][0].iter().position(|reference| reference.key == key)?;
        Some(index as i8)
    }

    pub(super) fn implicit(&self, view: usize, first: i8, second: i8) -> Weighting {
        let seconds = self.lists[view][1].len();
        let second = self.implicit[view][first as usize * seconds + second as usize];
        Weighting {
            shift: IMPLICIT_SHIFT,
            factors: [2 * EQUAL_WEIGHT - second, second],
            offsets: [0; 2],
        }
    }
}

fn reference<'a, S: Sample>(
    listed: &Listed<Arc<FrameBuffer>>,
    layout: &'a Layout<S>,
    field: Option<Parity>,
) -> Reference<'a, S> {
    Reference {
        view: View::new(layout, field),
        key: key(listed.picture.number, field),
        order: field.map_or(listed.orders[0].min(listed.orders[1]), |field| {
            listed.orders[field as usize]
        }),
        is_long: listed.is_long,
        presence: listed.presence,
    }
}

fn colocated<S>(layout: &Layout<S>, field: Option<Parity>) -> Colocated<'_, S> {
    match (layout, field) {
        (Layout::Frame(picture), _) => Colocated::Frame(picture),
        (Layout::Fields(fields), Some(field)) => Colocated::Field(&fields[field as usize]),
        (Layout::Fields([top, bottom]), None) => Colocated::Fields([top, bottom]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_scale_vectors() {
        assert_eq!(distance_scale(4, 0, 8), Some(128));
        assert_eq!(distance_scale(2, 0, 8), Some(64));
        assert_eq!(distance_scale(2, 8, 8), None);
    }
}
