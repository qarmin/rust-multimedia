//! Constrained directional enhancement filter, AV1 specification, section 7.15.

use std::cmp;
use std::ffi::{c_int, c_uint};

use crate::decoders::av1::rav1d::align::AlignedVec64;
use crate::decoders::av1::rav1d::include::common::bitdepth::{AsPrimitive, BitDepth};
use crate::decoders::av1::rav1d::include::common::intops::apply_sign;
use crate::decoders::av1::rav1d::include::dav1d::picture::Rav1dPictureDataComponentOffset;
use crate::decoders::av1::rav1d::pic_or_buf::PicOrBuf;
use crate::decoders::av1::rav1d::strided::Strided as _;
use crate::decoders::av1::rav1d::tables::DAV1D_CDEF_DIRECTIONS;
use crate::decoders::av1::rav1d::with_offset::WithOffset;

/// Samples around a block that the filter looks at.
const BORDER: usize = 2;
const BLOCK_SIZE: usize = 8;
/// A large negative number when interpreted as signed, and a large positive one when interpreted as unsigned.
pub(crate) const MISSING: i16 = i16::MIN;

/// One row of blocks of a plane as it is before the filter, with what is around it. Samples outside of the picture are
/// [`MISSING`].
#[derive(Default)]
pub(crate) struct CdefRows {
    samples: Vec<i16>,
    stride: usize,
}

impl CdefRows {
    /// Index of a sample of the row of blocks.
    fn index(&self, x: usize, y: usize) -> usize {
        (y + BORDER) * self.stride + x + BORDER
    }

    /// Copies `width` samples of `height` rows and of the two rows above and below, where they exist.
    pub(crate) fn fill<BD: BitDepth>(
        &mut self,
        src: Rav1dPictureDataComponentOffset,
        above: Option<WithOffset<PicOrBuf<AlignedVec64<u8>>>>,
        below: Option<WithOffset<PicOrBuf<AlignedVec64<u8>>>>,
        width: usize,
        height: usize,
    ) {
        if self.stride != width + 2 * BORDER {
            self.stride = width + 2 * BORDER;
            self.samples.clear();
        }
        // samples beside the picture stay as they are
        self.samples.resize(self.stride * (height + 2 * BORDER), MISSING);
        let stride = src.pixel_stride::<BD>();
        let mut rows = self
            .samples
            .chunks_exact_mut(self.stride)
            .map(|row| &mut row[BORDER..][..width]);
        for (other, count) in [(above, BORDER), (Some(WithOffset::pic(src)), height), (below, BORDER)] {
            for (y, row) in rows.by_ref().take(count).enumerate() {
                let Some(other) = other.map(|other| other + y as isize * stride) else {
                    row.fill(MISSING);
                    continue;
                };
                match other.data {
                    PicOrBuf::Pic(pic) => widen::<BD>(row, &pic.slice::<BD, _>((other.offset.., ..width))),
                    PicOrBuf::Buf(buf) => widen::<BD>(row, &buf.slice_as((other.offset.., ..width))),
                }
            }
        }
    }
}

fn widen<BD: BitDepth>(to: &mut [i16], from: &[BD::Pixel]) {
    with_avx2!(widen_lanes::<BD>(to: &mut [i16], from: &[BD::Pixel]))
}

#[inline(always)]
fn widen_lanes<BD: BitDepth>(to: &mut [i16], from: &[BD::Pixel]) {
    for (to, from) in to.iter_mut().zip(from) {
        *to = (*from).as_::<i16>();
    }
}

/// Filter strength of one of the two kinds of taps and the shift that lets it fade with the distance.
#[derive(Clone, Copy)]
pub(crate) struct Strength {
    pub value: i32,
    pub shift: i32,
}

/// Everything about a block that does not change from sample to sample. At most one of the strengths is absent.
#[derive(Clone, Copy)]
pub(crate) struct Kernel {
    /// Along the direction, with the weights of the near and the far tap.
    pub primary: Option<(Strength, [i32; 2])>,
    /// Across it, with weights 2 and 1.
    pub secondary: Option<Strength>,
    /// Distances in samples of the near and the far tap; each is used forwards and backwards.
    pub primary_offsets: [isize; 2],
    pub secondary_offsets: [[isize; 2]; 2],
}

impl Kernel {
    /// `None` if the filter does nothing. The strengths and `damping` are scaled by the bit depth.
    pub(crate) fn new(
        [primary, secondary]: [c_int; 2],
        direction: usize,
        damping: c_int,
        bitdepth_min_8: u8,
        stride: usize,
    ) -> Option<Self> {
        let strength = |value: c_int| {
            (value != 0).then(|| Strength {
                value,
                shift: cmp::max(0, damping - value.ilog2() as c_int),
            })
        };
        let near = 4 - (primary >> bitdepth_min_8 & 1);
        let offsets = |index: usize| {
            DAV1D_CDEF_DIRECTIONS[index].map(|[y, x]| y as isize * stride as isize + x as isize)
        };
        let kernel = Self {
            primary: strength(primary).map(|strength| (strength, [near, near & 3 | 2])),
            secondary: strength(secondary),
            primary_offsets: offsets(direction + 2),
            secondary_offsets: [offsets(direction + 4), offsets(direction)],
        };
        (primary != 0 || secondary != 0).then_some(kernel)
    }
}

fn constrain(diff: c_int, Strength { value, shift }: Strength) -> c_int {
    let adiff = diff.abs();
    apply_sign(cmp::min(adiff, cmp::max(0, value - (adiff >> shift))), diff)
}

/// The filter for one sample.
pub(crate) fn filter_sample(samples: &[i16], index: usize, kernel: &Kernel) -> i32 {
    let sample = samples[index] as c_int;
    let (mut sum, mut min, mut max) = (0, sample, sample);
    let mut add = |weight: i32, strength: Strength, offset: isize| {
        for offset in [offset, -offset] {
            let other = samples[index.wrapping_add_signed(offset)] as c_int;
            sum += weight * constrain(other - sample, strength);
            min = cmp::min(other as c_uint, min as c_uint) as c_int;
            max = cmp::max(other, max);
        }
    };
    if let Some((strength, weights)) = kernel.primary {
        for (weight, offset) in weights.into_iter().zip(kernel.primary_offsets) {
            add(weight, strength, offset);
        }
    }
    if let Some(strength) = kernel.secondary {
        for [near, far] in kernel.secondary_offsets {
            add(2, strength, near);
            add(1, strength, far);
        }
    }
    let filtered = sample + (sum - (sum < 0) as c_int + 8 >> 4);
    if kernel.primary.is_some() && kernel.secondary.is_some() {
        filtered.max(min).min(max)
    } else {
        filtered
    }
}

/// Filters a block that is `w` samples wide and `h` high and begins at column `x`. `strengths` are the primary and the
/// secondary one.
pub(crate) fn cdef_filter_block<BD: BitDepth>(
    rows: &CdefRows,
    x: usize,
    dst: Rav1dPictureDataComponentOffset,
    [w, h]: [usize; 2],
    strengths: [c_int; 2],
    direction: usize,
    damping: c_int,
    bd: BD,
) {
    let Some(kernel) = Kernel::new(strengths, direction, damping, bd.bitdepth() - 8, rows.stride) else {
        return;
    };
    match w {
        4 => filter_block::<BD, 4>(rows, x, dst, h, &kernel),
        BLOCK_SIZE => filter_block::<BD, BLOCK_SIZE>(rows, x, dst, h, &kernel),
        _ => panic!("invalid CDEF block size"),
    }
}

fn filter_block<BD: BitDepth, const W: usize>(
    rows: &CdefRows,
    x: usize,
    dst: Rav1dPictureDataComponentOffset,
    h: usize,
    kernel: &Kernel,
) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 support was just detected.
        return unsafe {
            crate::decoders::av1::simd::cdef_avx2::filter::<BD, W>(&rows.samples, rows.index(x, 0), rows.stride, h, kernel, dst)
        };
    }
    let stride = dst.pixel_stride::<BD>();
    for y in 0..h {
        let start = rows.index(x, y);
        let mut dst = (dst + y as isize * stride).slice_mut::<BD>(W);
        for (x, sample) in dst.iter_mut().enumerate() {
            *sample = (filter_sample(&rows.samples, start + x, kernel) as u16).as_::<BD::Pixel>();
        }
    }
}

/// Direction of the 8x8 block that begins at column `x`, and how clear it is.
pub(crate) fn cdef_find_direction<BD: BitDepth>(rows: &CdefRows, x: usize, bd: BD) -> (usize, c_uint) {
    let costs = direction_costs(&rows.samples[rows.index(x, 0)..], rows.stride, bd.bitdepth() - 8);
    let mut best = 0;
    for direction in 1..costs.len() {
        if costs[direction] > costs[best] {
            best = direction;
        }
    }
    (best, (costs[best] - costs[best ^ 4]) >> 10)
}

/// Costs of the block at the start of the samples, which have `more_bits` than 8.
fn direction_costs(samples: &[i16], stride: usize, more_bits: u8) -> [c_uint; 8] {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        // SAFETY: AVX2 support was just detected.
        return unsafe { crate::decoders::av1::simd::cdef_avx2::direction_costs(samples, stride, more_bits) };
    }
    let mut block = [[0; BLOCK_SIZE]; BLOCK_SIZE];
    for (row, samples) in block.iter_mut().zip(samples.chunks(stride)) {
        if let Some(samples) = samples.first_chunk::<BLOCK_SIZE>() {
            *row = samples.map(|sample| (sample >> more_bits) - 128);
        }
    }
    portable_direction_costs(&block)
}

/// Rows of 8 numbers with at least 8 zeros before and behind each.
struct PaddedRows([i16; 17 * 8]);

impl PaddedRows {
    fn set(&mut self, y: usize, row: [i16; 8]) {
        self.0[8 + 16 * y..][..8].copy_from_slice(&row);
    }

    /// Adds a row that is moved to the right by up to 8 places.
    fn add_moved(&self, sums: &mut [i16; 16], y: usize, places: usize) {
        if let Some(row) = self.0[8 + 16 * y - places..].first_chunk::<16>() {
            for (sum, number) in sums.iter_mut().zip(row) {
                *sum += number;
            }
        }
    }
}

/// 840 divided by the number of samples in each line of a direction, for the diagonal ones and for those between a
/// diagonal and an axis.
const DIAGONAL_WEIGHTS: [i32; 16] = [840, 420, 280, 210, 168, 140, 120, 105, 120, 140, 168, 210, 280, 420, 840, 0];
const STEEP_WEIGHTS: [i32; 16] = [420, 210, 140, 105, 105, 105, 105, 105, 140, 210, 420, 0, 0, 0, 0, 0];

fn weighted_squares<const N: usize>(sums: &[i16; N], weights: &[i32; N]) -> c_uint {
    let mut cost = 0;
    for n in 0..N {
        let sum = sums[n] as i32;
        cost += (sum * sum * weights[n]) as c_uint;
    }
    cost
}

/// How well each direction describes the block, whose samples have 8 bits around zero.
pub(crate) fn portable_direction_costs(rows: &[[i16; BLOCK_SIZE]; BLOCK_SIZE]) -> [c_uint; 8] {
    let mut padded_rows = PaddedRows([0; 17 * 8]);
    let mut pairs = PaddedRows([0; 17 * 8]);
    let mut sums_hv = [[0; 8]; 2];
    for (y, row) in rows.iter().enumerate() {
        let mut row_pairs = [0; 8];
        for x in 0..4 {
            row_pairs[x] = row[2 * x] + row[2 * x + 1];
        }
        for x in 0..8 {
            sums_hv[1][x] += row[x];
        }
        sums_hv[0][y] = row_pairs[0] + row_pairs[1] + row_pairs[2] + row_pairs[3];
        padded_rows.set(y, *row);
        pairs.set(y, row_pairs);
    }
    // The costs below are the same for sums in the opposite order, so directions that mirror each other differ only in
    // how far the rows move.
    let mut sums_diag = [[0; 16]; 2];
    let mut sums_alt = [[0; 16]; 4];
    for y in 0..8 {
        padded_rows.add_moved(&mut sums_diag[0], y, y);
        padded_rows.add_moved(&mut sums_diag[1], y, 7 - y);
        pairs.add_moved(&mut sums_alt[0], y, y);
        pairs.add_moved(&mut sums_alt[1], y, 7 - y);
        padded_rows.add_moved(&mut sums_alt[2], y, 3 - (y >> 1));
        padded_rows.add_moved(&mut sums_alt[3], y, y >> 1);
    }
    let mut cost = [0; 8];
    for n in 0..2 {
        cost[4 * n] = weighted_squares(&sums_diag[n], &DIAGONAL_WEIGHTS);
        cost[4 * n + 2] = weighted_squares(&sums_hv[n], &[105; 8]);
    }
    for n in 0..4 {
        cost[2 * n + 1] = weighted_squares(&sums_alt[n], &STEEP_WEIGHTS);
    }
    cost
}
