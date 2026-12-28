//! Averages and weights of predictions, clause 8.4.2.3.

use crate::decoders::{
    common::{bytes::Bytes, with_avx2},
    h264::picture::Sample,
};

/// Factors and offsets of both lists; the denominator is `1 << shift`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Weighting {
    pub(crate) shift: u32,
    pub(crate) factors: [i32; 2],
    pub(crate) offsets: [i32; 2],
}

impl Weighting {
    /// Nothing but the average of two predictions.
    pub(crate) fn is_plain(&self) -> bool {
        self.factors == [1 << self.shift; 2] && self.offsets == [0; 2]
    }

    /// Whether predictions from this list alone stay as they are.
    pub(crate) const fn keeps(&self, list: usize) -> bool {
        self.factors[list] == 1 << self.shift && self.offsets[list] == 0
    }
}

type Size = (usize, usize);

/// Samples of a block and the distance of its rows.
pub(crate) type Patch<'a, S> = (&'a [S], usize);

/// The first samples of a row.
#[inline(always)]
fn row<S, const W: usize>((samples, stride): Patch<'_, S>, y: usize) -> Option<&[S; W]> {
    samples.get(y * stride..)?.first_chunk()
}

#[inline(always)]
fn row_mut<S, const W: usize>(samples: &mut [S], start: usize) -> Option<&mut [S; W]> {
    samples.get_mut(start..)?.first_chunk_mut()
}

#[inline(always)]
fn means<S: Sample, const W: usize>(first: &[S; W], second: &[S; W]) -> [S; W] {
    let mut means = [S::default(); W];
    for x in 0..W {
        means[x] = S::new((first[x].get() + second[x].get() + 1) >> 1);
    }
    means
}

#[inline(always)]
fn average_portable<S: Sample>(target: &mut [S], stride: usize, other: Patch<'_, S>, size: Size) {
    #[inline(always)]
    fn rows<S: Sample, const W: usize>(target: &mut [S], stride: usize, other: Patch<'_, S>, height: usize) {
        for y in 0..height {
            if let (Some(target), Some(other)) = (row_mut::<S, W>(target, y * stride), row::<S, W>(other, y)) {
                *target = means(target, other);
            }
        }
    }
    match size.0 {
        16 => rows::<S, 16>(target, stride, other, size.1),
        8 => rows::<S, 8>(target, stride, other, size.1),
        4 => rows::<S, 4>(target, stride, other, size.1),
        _ => rows::<S, 2>(target, stride, other, size.1),
    }
}

/// Makes `target` the average of itself and the other prediction.
pub(crate) fn average<S: Sample>(target: &mut [S], stride: usize, other: Patch<'_, S>, size: Size) {
    /// Sixteen or eight samples; the compiler does not find the instruction for eight by itself.
    #[inline(always)]
    fn rows<const W: usize>(target: &mut [u8], stride: usize, other: Patch<'_, u8>, height: usize) {
        for y in 0..height {
            if let (Some(target), Some(other)) = (row_mut::<u8, W>(target, y * stride), row(other, y)) {
                Bytes::load(target).mean(Bytes::load::<W>(other)).store(target);
            }
        }
    }
    if let (Some(target), Some(samples)) = (S::bytes_mut(target), S::bytes(other.0)) {
        match size.0 {
            16 => return rows::<16>(target, stride, (samples, other.1), size.1),
            8 => return rows::<8>(target, stride, (samples, other.1), size.1),
            _ => {}
        }
    }
    with_avx2!(average_portable::<S: Sample>(target: &mut [S], stride: usize, other: Patch<'_, S>, size: Size));
}

#[inline(always)]
fn average_of_portable<S: Sample>(target: &mut [S], stride: usize, sources: [Patch<'_, S>; 2], size: Size) {
    #[inline(always)]
    fn rows<S: Sample, const W: usize>(
        target: &mut [S],
        stride: usize,
        [first, second]: [Patch<'_, S>; 2],
        height: usize,
    ) {
        for y in 0..height {
            if let (Some(target), Some(first), Some(second)) = (
                row_mut::<S, W>(target, y * stride),
                row::<S, W>(first, y),
                row::<S, W>(second, y),
            ) {
                *target = means(first, second);
            }
        }
    }
    match size.0 {
        16 => rows::<S, 16>(target, stride, sources, size.1),
        8 => rows::<S, 8>(target, stride, sources, size.1),
        4 => rows::<S, 4>(target, stride, sources, size.1),
        _ => rows::<S, 2>(target, stride, sources, size.1),
    }
}

/// The average of two predictions.
pub(crate) fn average_of<S: Sample>(target: &mut [S], stride: usize, sources: [Patch<'_, S>; 2], size: Size) {
    #[inline(always)]
    fn rows<const W: usize>(target: &mut [u8], stride: usize, sources: [Patch<'_, u8>; 2], height: usize) {
        for y in 0..height {
            let [first, second] = sources.map(|source| row::<u8, W>(source, y));
            if let (Some(target), Some(first), Some(second)) = (row_mut::<u8, W>(target, y * stride), first, second) {
                Bytes::load(first).mean(Bytes::load(second)).store(target);
            }
        }
    }
    let [first, second] = sources;
    if let (Some(target), Some(a), Some(b)) = (S::bytes_mut(target), S::bytes(first.0), S::bytes(second.0)) {
        let sources = [(a, first.1), (b, second.1)];
        match size.0 {
            16 => return rows::<16>(target, stride, sources, size.1),
            8 => return rows::<8>(target, stride, sources, size.1),
            _ => {}
        }
    }
    with_avx2!(average_of_portable::<S: Sample>(
        target: &mut [S],
        stride: usize,
        sources: [Patch<'_, S>; 2],
        size: Size,
    ));
}

/// Copies a prediction that needs no filter.
pub(crate) fn copy<S: Sample>(target: &mut [S], stride: usize, source: Patch<'_, S>, size: Size) {
    #[inline(always)]
    fn rows<S: Sample, const W: usize>(target: &mut [S], stride: usize, source: Patch<'_, S>, height: usize) {
        for y in 0..height {
            if let (Some(target), Some(source)) = (row_mut::<S, W>(target, y * stride), row::<S, W>(source, y)) {
                *target = *source;
            }
        }
    }
    match size.0 {
        16 => rows::<S, 16>(target, stride, source, size.1),
        8 => rows::<S, 8>(target, stride, source, size.1),
        4 => rows::<S, 4>(target, stride, source, size.1),
        _ => rows::<S, 2>(target, stride, source, size.1),
    }
}

#[inline(always)]
fn weigh_portable<S: Sample>(
    target: &mut [S],
    stride: usize,
    size: Size,
    weighting: &Weighting,
    list: usize,
    largest: i32,
) {
    let (factor, offset, shift) = (weighting.factors[list], weighting.offsets[list], weighting.shift);
    let half = if shift == 0 { 0 } else { 1 << (shift - 1) };
    #[inline(always)]
    fn rows<S: Sample, const W: usize>(
        target: &mut [S],
        stride: usize,
        height: usize,
        [factor, half, shift, offset]: [i32; 4],
        largest: i32,
    ) {
        for target in target.chunks_mut(stride).take(height) {
            let Some(target) = target.first_chunk_mut::<W>() else {
                return;
            };
            for sample in target {
                *sample = S::new((((sample.get() * factor + half) >> shift) + offset).clamp(0, largest));
            }
        }
    }
    let change = [factor, half, shift as i32, offset];
    match size.0 {
        16 => rows::<S, 16>(target, stride, size.1, change, largest),
        8 => rows::<S, 8>(target, stride, size.1, change, largest),
        4 => rows::<S, 4>(target, stride, size.1, change, largest),
        _ => rows::<S, 2>(target, stride, size.1, change, largest),
    }
}

/// Weighs a prediction from one list.
pub(crate) fn weigh<S: Sample>(
    target: &mut [S],
    stride: usize,
    size: Size,
    weighting: &Weighting,
    list: usize,
    largest: i32,
) {
    with_avx2!(weigh_portable::<S: Sample>(
        target: &mut [S],
        stride: usize,
        size: Size,
        weighting: &Weighting,
        list: usize,
        largest: i32,
    ));
}

#[inline(always)]
fn weigh_both_portable<S: Sample>(
    target: &mut [S],
    stride: usize,
    other: Patch<'_, S>,
    size: Size,
    weighting: &Weighting,
    largest: i32,
) {
    let [first, second] = weighting.factors;
    let half = 1 << weighting.shift;
    let shift = weighting.shift + 1;
    let offset = (weighting.offsets[0] + weighting.offsets[1] + 1) >> 1;
    for (target, other) in target.chunks_mut(stride).zip(other.0.chunks(other.1)).take(size.1) {
        for (sample, other) in target[..size.0].iter_mut().zip(&other[..size.0]) {
            let sum = sample.get() * first + other.get() * second + half;
            *sample = S::new(((sum >> shift) + offset).clamp(0, largest));
        }
    }
}

/// Weighs `target`, predicted from the first list, and the other prediction and adds them.
pub(crate) fn weigh_both<S: Sample>(
    target: &mut [S],
    stride: usize,
    other: Patch<'_, S>,
    size: Size,
    weighting: &Weighting,
    largest: i32,
) {
    with_avx2!(weigh_both_portable::<S: Sample>(
        target: &mut [S],
        stride: usize,
        other: Patch<'_, S>,
        size: Size,
        weighting: &Weighting,
        largest: i32,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_of_one_and_of_two_predictions() {
        let weighting = Weighting {
            shift: 5,
            factors: [32, 16],
            offsets: [0, 3],
        };
        let mut samples = [100_u8; 8];
        weigh(&mut samples, 4, (4, 1), &weighting, 1, 255);
        assert_eq!(samples, [53, 53, 53, 53, 100, 100, 100, 100]);
        weigh_both(&mut samples, 4, (&[200; 8], 4), (4, 2), &weighting, 255);
        assert_eq!(samples, [79, 79, 79, 79, 102, 102, 102, 102]);
        average(&mut samples, 4, (&[80; 8], 4), (4, 1));
        assert_eq!(samples[..5], [80, 80, 80, 80, 102]);
        average_of(&mut samples, 4, [(&[1; 8], 4), (&[4; 8], 4)], (2, 2));
        assert_eq!(samples, [3, 3, 80, 80, 3, 3, 102, 102]);
    }
}
