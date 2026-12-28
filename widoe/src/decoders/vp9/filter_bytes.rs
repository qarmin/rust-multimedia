//! The loop filter for two pieces of an edge at once with samples of 8 bits.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use wide::{i8x16, i16x8, u8x16};

use super::{
    block::TransformSize,
    filter::{self, Between, NEAR, Piece, REACH},
    picture::{Area, LANES},
};

/// Pieces that share a vector.
const PIECES: usize = 2;
/// Eight lanes for each piece.
type Lanes = u8x16;
/// `NEAR` samples on each side of an edge: either those next to it or, from the outside inwards and on, the others.
type Across = [Lanes; 2 * NEAR];
/// All bits set in the lanes where a condition holds.
type Mask = u8x16;

const ZERO: Lanes = Lanes::splat(0);
/// What turns samples into signed numbers around zero and back.
const SIGN: Lanes = Lanes::splat(0x80);

#[inline(always)]
fn joined([first, second]: [[u8; LANES]; PIECES]) -> Lanes {
    let mut lanes = [0; PIECES * LANES];
    lanes[..LANES].copy_from_slice(&first);
    lanes[LANES..].copy_from_slice(&second);
    Lanes::from(lanes)
}

#[inline(always)]
fn halves(lanes: Lanes) -> [[u8; LANES]; PIECES] {
    let lanes = lanes.to_array();
    let (halves, _) = lanes.as_chunks::<LANES>();
    [halves[0], halves[1]]
}

/// Something that is the same for all lanes of a piece.
#[inline(always)]
fn by_piece(pieces: [&Piece; PIECES], value: impl Fn(&Piece) -> u8) -> Lanes {
    joined([[value(pieces[0]); LANES], [value(pieces[1]); LANES]])
}

/// With the 128 samples numbered by vector and lane, this moves the highest bit of the number to its end.
#[inline(always)]
fn interleaved(from: Across) -> Across {
    let mut to = [ZERO; 2 * NEAR];
    for index in 0..NEAR {
        let (first, second) = (from[index], from[index + NEAR]);
        to[2 * index] = first.interleave_low(second);
        to[2 * index + 1] = first.interleave_high(second);
    }
    to
}

/// The samples of one piece in eight rows, or in eight columns.
#[inline(always)]
fn row(samples: &[u8], start: usize) -> [u8; LANES] {
    *samples[start..].first_chunk().expect("pieces are inside of planes")
}

/// Where the rows of samples lie: the distance of the first one to the edge and that of the second half to the first.
#[derive(Clone, Copy)]
struct Reach {
    before: usize,
    gap: usize,
}

const NEXT: Reach = Reach { before: NEAR, gap: 0 };
const FAR: Reach = Reach {
    before: REACH,
    gap: 2 * NEAR,
};

impl Reach {
    /// The number of the sample across the edge, counted from the first one.
    #[inline(always)]
    const fn offset(self, index: usize) -> usize {
        if index < NEAR { index } else { index + self.gap }
    }

    #[inline(always)]
    fn load(self, plane: &Area<'_, u8>, positions: [usize; PIECES], between: Between) -> Across {
        let (samples, stride) = (&plane.samples[..], plane.stride);
        let mut across = [ZERO; 2 * NEAR];
        if between == Between::Rows {
            for (index, lanes) in across.iter_mut().enumerate() {
                let start = |piece: usize| positions[piece] + self.offset(index) * stride - self.before * stride;
                *lanes = joined([row(samples, start(0)), row(samples, start(1))]);
            }
            return across;
        }
        let line = |piece: usize, index: usize| {
            let start = positions[piece] - self.before + index * stride;
            let mut line = row(samples, start);
            if self.gap > 0 {
                let behind = row(samples, start + self.gap);
                line[NEAR..].copy_from_slice(&behind[NEAR..]);
            }
            line
        };
        for (index, lanes) in across.iter_mut().enumerate() {
            let [first, second] = [line(0, index), line(1, index)];
            *lanes = joined([first, first]).interleave_low(joined([second, second]));
        }
        interleaved(interleaved(interleaved(across)))
    }

    #[inline(always)]
    fn store(self, plane: &mut Area<'_, u8>, pieces: &[Piece], between: Between, across: &Across) {
        let (samples, stride) = (&mut plane.samples[..], plane.stride);
        let mut put = |start: usize, from: &[u8]| samples[start..][..from.len()].copy_from_slice(from);
        if between == Between::Rows {
            for index in 0..2 * NEAR {
                for (piece, half) in pieces.iter().zip(halves(across[index])) {
                    put(
                        piece.position + self.offset(index) * stride - self.before * stride,
                        &half,
                    );
                }
            }
            return;
        }
        let lines = interleaved(interleaved(interleaved(*across)));
        for (piece, lines) in pieces.iter().zip(lines.as_chunks::<{ LANES / 2 }>().0) {
            for (index, &pair) in lines.iter().enumerate() {
                for (below, line) in halves(pair).iter().enumerate() {
                    let start = piece.position - self.before + (2 * index + below) * stride;
                    if self.gap == 0 {
                        put(start, line);
                    } else {
                        put(start, &line[..NEAR]);
                        put(start + NEAR + self.gap, &line[NEAR..]);
                    }
                }
            }
        }
    }
}

#[inline(always)]
fn distance(a: Lanes, b: Lanes) -> Lanes {
    a.saturating_sub(b) | b.saturating_sub(a)
}

#[inline(always)]
fn is_within(values: Lanes, limit: Lanes) -> Mask {
    values.saturating_sub(limit).simd_eq(ZERO)
}

#[inline(always)]
fn signed(samples: Lanes) -> i8x16 {
    (samples ^ SIGN).cast_signed()
}

#[inline(always)]
fn unsigned(values: i8x16) -> Lanes {
    values.cast_unsigned() ^ SIGN
}

/// Shifts to the right; there is no such instruction for signed bytes.
#[inline(always)]
fn shifted<const BITS: u32>(values: i8x16) -> i8x16 {
    (unsigned(values) >> BITS).cast_signed() - i8x16::splat((0x80_u8 >> BITS).cast_signed())
}

/// Changes up to two samples on each side of the selected lanes.
#[inline(always)]
fn sharpen(s: &mut Across, is_selected: Mask, is_varied: Mask) {
    let [p1, p0, q0, q1] = [signed(s[2]), signed(s[3]), signed(s[4]), signed(s[5])];
    let (is_selected, is_varied) = (is_selected.cast_signed(), is_varied.cast_signed());
    let outer = p1.saturating_sub(q1) & is_varied;
    let step = q0.saturating_sub(p0);
    // the same as with a single cut at the end, as all additions go in one direction
    let value = outer.saturating_add(step).saturating_add(step).saturating_add(step) & is_selected;
    let first = shifted::<3>(value.saturating_add(i8x16::splat(4)));
    let second = shifted::<3>(value.saturating_add(i8x16::splat(3)));
    let change = shifted::<1>(first + i8x16::splat(1)) & !is_varied;
    s[2] = unsigned(p1.saturating_add(change));
    s[3] = unsigned(p0.saturating_add(second));
    s[4] = unsigned(q0.saturating_sub(first));
    s[5] = unsigned(q1.saturating_sub(change));
}

/// Samples from the outermost one on one side to that on the other, of one piece.
#[inline(always)]
fn widened(near: &Across, far: &Across, piece: usize) -> filter::Across {
    let mut wide = [i16x8::ZERO; 2 * REACH];
    for (index, wide) in wide.iter_mut().enumerate() {
        let lanes = match index {
            0..NEAR => far[index],
            NEAR..12 => near[index - NEAR],
            _ => far[index - 2 * NEAR],
        };
        *wide = if piece == 0 {
            i16x8::from_u8x16_low(lanes)
        } else {
            i16x8::from_u8x16_high(lanes)
        };
    }
    wide
}

/// Replaces the samples of the selected lanes by the means of those around them.
#[inline(always)]
fn smooth<const SIDE: usize>(
    before: [&filter::Across; PIECES],
    near: &mut Across,
    far: &mut Across,
    is_selected: Mask,
) {
    let [low, high] = [filter::means::<SIDE>(before[0]), filter::means::<SIDE>(before[1])];
    for index in REACH - SIDE..REACH + SIDE {
        let to = match index {
            0..NEAR => &mut far[index],
            NEAR..12 => &mut near[index - NEAR],
            _ => &mut far[index - 2 * NEAR],
        };
        *to = is_selected.bitselect(Lanes::narrow_i16x8(low[index], high[index]), *to);
    }
}

#[inline(always)]
pub(super) fn filter_pieces(plane: &mut Area<'_, u8>, pieces: &[Piece], between: Between) {
    for pieces in pieces.chunks(PIECES) {
        filter_pair(plane, pieces, between);
    }
}

/// Filters one or two pieces.
#[inline(always)]
fn filter_pair(plane: &mut Area<'_, u8>, pieces: &[Piece], between: Between) {
    let [Some(first), Some(last)] = [pieces.first(), pieces.last()] else {
        return;
    };
    let (both, positions) = ([first, last], [first.position, last.position]);
    let mut near = NEXT.load(plane, positions, between);
    let [p3, p2, p1, p0, q0, q1, q2, q3] = near;
    let next_to_edge = distance(p1, p0).max(distance(q1, q0));
    let largest = next_to_edge
        .max(distance(p3, p2))
        .max(distance(p2, p1))
        .max(distance(q2, q1))
        .max(distance(q3, q2));
    let step = distance(p0, q0);
    let step = step.saturating_add(step).saturating_add(distance(p1, q1) >> 1_u32);
    let is_filtered = is_within(largest, by_piece(both, |piece| piece.strength.limit as u8))
        & is_within(step, by_piece(both, |piece| piece.strength.edge_limit as u8));
    if is_filtered == ZERO {
        return;
    }
    let is_varied = !is_within(next_to_edge, by_piece(both, |piece| piece.strength.variance as u8));
    let reaches = |size: TransformSize| by_piece(both, |piece| if piece.size >= size { u8::MAX } else { 0 });
    let is_even = |[p3, p2, p1, q1, q2, q3]: [Lanes; 6]| {
        let largest = distance(p3, p0)
            .max(distance(p2, p0))
            .max(distance(p1, p0))
            .max(distance(q1, q0))
            .max(distance(q2, q0))
            .max(distance(q3, q0));
        is_within(largest, Lanes::splat(1))
    };
    let is_flat = is_filtered & reaches(TransformSize::T8x8) & is_even([p3, p2, p1, q1, q2, q3]);
    if is_flat == ZERO {
        sharpen(&mut near, is_filtered, is_varied);
        NEXT.store(plane, pieces, between, &near);
        return;
    }
    let may_be_wide = is_flat & reaches(TransformSize::T16x16);
    let (mut far, is_wide) = if may_be_wide == ZERO {
        ([ZERO; 2 * NEAR], ZERO)
    } else {
        let far = FAR.load(plane, positions, between);
        let [p7, p6, p5, p4, q4, q5, q6, q7] = far;
        let end = is_within(distance(p7, p0).max(distance(q7, q0)), Lanes::splat(1));
        (far, may_be_wide & end & is_even([p6, p5, p4, q4, q5, q6]))
    };
    let before = [widened(&near, &far, 0), widened(&near, &far, 1)];
    let before = [&before[0], &before[1]];
    sharpen(&mut near, is_filtered & !is_flat, is_varied);
    smooth::<3>(before, &mut near, &mut far, is_flat);
    if is_wide != ZERO {
        smooth::<7>(before, &mut near, &mut far, is_wide);
        FAR.store(plane, pieces, between, &far);
    }
    NEXT.store(plane, pieces, between, &near);
}
