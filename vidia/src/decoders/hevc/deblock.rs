//! Deblocking filter for a row of coding tree blocks, ITU-T H.265 clause 8.7.2.5.

#[cfg(target_arch = "x86_64")]
mod avx2;

use crate::decoders::{
    common::with_avx2,
    hevc::{
        edges::INTRA_EDGE,
        format::{Format, Sample},
        picture::{Exemption, LOG2_CELL, LOG2_UNIT, PlaneSize, SliceFilter, Work},
        picture_set::PictureSet,
        sequence::Sequence,
        transform_unit::chroma_qp,
    },
};

/// `β′` by QP, table 8-12.
const BETA: [u8; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 22, 24, 26, 28,
    30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64,
];
/// `tC′` by QP, table 8-12.
const TC: [u8; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4,
    5, 5, 6, 6, 7, 8, 9, 10, 11, 13, 14, 16, 18, 20, 22, 24,
];
/// Lines of an edge that share one decision.
const LINES: usize = 1 << LOG2_UNIT;
const CELL: usize = 1 << LOG2_CELL;
const HIGHEST_QP: i32 = 51;

fn beta(qp: i32, depth: u32) -> i32 {
    i32::from(BETA[qp.clamp(0, BETA.len() as i32 - 1) as usize]) << (depth - 8)
}

fn tc(qp: i32, depth: u32) -> i32 {
    i32::from(TC[qp.clamp(0, TC.len() as i32 - 1) as usize]) << (depth - 8)
}

/// Where an edge lies in a plane: its first sample behind it, the way across it and the way along it.
#[derive(Clone, Copy)]
struct Edge {
    start: usize,
    across: usize,
    along: usize,
}

#[derive(Clone, Copy)]
struct Strength {
    beta: i32,
    tc: i32,
    highest: i32,
    /// Whether the samples in front of the edge and behind it may change.
    changes: [bool; 2],
}

/// Filters four lines across an edge, clauses 8.7.2.5.3, 8.7.2.5.4, 8.7.2.5.6 and 8.7.2.5.7.
#[inline(always)]
fn filter_luma<S: Sample>(samples: &mut [S], edge: Edge, strength: Strength) {
    let Edge { start, across, along } = edge;
    let Strength {
        beta,
        tc,
        highest,
        changes,
    } = strength;
    // the sample `place` steps behind the edge, or in front of it
    let samples = &mut samples[start - 4 * across..=start + 3 * across + (LINES - 1) * along];
    let line = |samples: &[S], index: usize| -> [i32; 8] {
        std::array::from_fn(|place| samples[place * across + index * along].get())
    };
    let (first, last) = (line(samples, 0), line(samples, LINES - 1));
    let bend = |a: i32, b: i32, c: i32| (a - 2 * b + c).abs();
    let bends = |[_, p2, p1, p0, q0, q1, q2, _]: [i32; 8]| [bend(p2, p1, p0), bend(q2, q1, q0)];
    let ([p_first, q_first], [p_last, q_last]) = (bends(first), bends(last));
    if p_first + q_first + p_last + q_last >= beta {
        return;
    }
    let is_flat = |[p3, _, _, p0, q0, _, _, q3]: [i32; 8], bends: i32| {
        2 * bends < beta >> 2 && (p3 - p0).abs() + (q0 - q3).abs() < beta >> 3 && (p0 - q0).abs() < (5 * tc + 1) >> 1
    };
    if is_flat(first, p_first + q_first) && is_flat(last, p_last + q_last) {
        for index in 0..LINES {
            let [p3, p2, p1, p0, q0, q1, q2, q3] = line(samples, index);
            let near = |value: i32, old: i32| S::new(value.clamp(old - 2 * tc, old + 2 * tc).clamp(0, highest));
            let at = index * along;
            if changes[0] {
                samples[at + 3 * across] = near((p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3, p0);
                samples[at + 2 * across] = near((p2 + p1 + p0 + q0 + 2) >> 2, p1);
                samples[at + across] = near((2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3, p2);
            }
            if changes[1] {
                samples[at + 4 * across] = near((p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3, q0);
                samples[at + 5 * across] = near((p0 + q0 + q1 + q2 + 2) >> 2, q1);
                samples[at + 6 * across] = near((p0 + q0 + q1 + 3 * q2 + 2 * q3 + 4) >> 3, q2);
            }
        }
        return;
    }
    let side = (beta + (beta >> 1)) >> 3;
    let widens = [p_first + p_last < side, q_first + q_last < side];
    for index in 0..LINES {
        let [_, p2, p1, p0, q0, q1, q2, _] = line(samples, index);
        let delta = (9 * (q0 - p0) - 3 * (q1 - p1) + 8) >> 4;
        if delta.abs() >= tc * 10 {
            continue;
        }
        let delta = delta.clamp(-tc, tc);
        let limited = |value: i32| S::new(value.clamp(0, highest));
        let half = tc >> 1;
        let at = index * along;
        if changes[0] {
            samples[at + 3 * across] = limited(p0 + delta);
            if widens[0] {
                let change = ((((p2 + p0 + 1) >> 1) - p1 + delta) >> 1).clamp(-half, half);
                samples[at + 2 * across] = limited(p1 + change);
            }
        }
        if changes[1] {
            samples[at + 4 * across] = limited(q0 - delta);
            if widens[1] {
                let change = ((((q2 + q0 + 1) >> 1) - q1 - delta) >> 1).clamp(-half, half);
                samples[at + 5 * across] = limited(q1 + change);
            }
        }
    }
}

/// Clause 8.7.2.5.8
#[inline(always)]
fn filter_chroma<S: Sample>(samples: &mut [S], edge: Edge, lines: usize, strength: Strength) {
    let Edge { start, across, along } = edge;
    let Strength {
        tc, highest, changes, ..
    } = strength;
    let samples = &mut samples[start - 2 * across..=start + across + (lines - 1) * along];
    for index in 0..lines {
        let at = index * along;
        let [p1, p0, q0, q1]: [i32; 4] = std::array::from_fn(|place| samples[at + place * across].get());
        let delta = ((((q0 - p0) << 2) + p1 - q1 + 4) >> 3).clamp(-tc, tc);
        if changes[0] {
            samples[at + across] = S::new((p0 + delta).clamp(0, highest));
        }
        if changes[1] {
            samples[at + 2 * across] = S::new((q0 - delta).clamp(0, highest));
        }
    }
}

/// One edge of a cell with what the filters need to know about both sides.
struct CellEdge {
    strengths: [u8; 2],
    qp: i32,
    changes: [bool; 2],
    filter: SliceFilter,
}

fn cell_edge<F: Format>(work: &Work<F>, sequence: &Sequence, (x, y): (usize, usize), is_vertical: bool) -> CellEdge {
    let cell = y * work.cells + x;
    let edges = if is_vertical {
        &work.vertical_edges
    } else {
        &work.horizontal_edges
    };
    let other = cell - if is_vertical { 1 } else { work.cells };
    let log2_cells = sequence.log2_ctb - LOG2_CELL;
    let block = (y >> log2_cells) * sequence.columns() as usize + (x >> log2_cells);
    let slice = usize::from(work.blocks[block].slice).saturating_sub(1);
    CellEdge {
        strengths: edges[cell],
        qp: (i32::from(work.qp[cell]) + i32::from(work.qp[other]) + 1) >> 1,
        changes: [other, cell].map(|cell| work.exemptions[cell] == Exemption::None),
        filter: work.slices[slice],
    }
}

#[inline(always)]
fn filter_cell<F: Format>(
    work: &mut Work<F>,
    sequence: &Sequence,
    set: &PictureSet,
    (x, y): (usize, usize),
    is_vertical: bool,
) {
    let edge = cell_edge(work, sequence, (x, y), is_vertical);
    let CellEdge {
        strengths,
        qp,
        changes,
        filter,
    } = edge;
    let plane = &mut work.planes[0];
    let depth = sequence.depths[0];
    let start = (y * plane.stride + x) << LOG2_CELL;
    let (across, along) = if is_vertical {
        (1, plane.stride)
    } else {
        (plane.stride, 1)
    };
    let strength_of = |strength: u8| Strength {
        beta: beta(qp + filter.beta_offset, depth),
        tc: tc(qp + 2 * (i32::from(strength) - 1) + filter.tc_offset, depth),
        highest: (1 << depth) - 1,
        changes,
    };
    let edge = Edge { start, across, along };
    #[cfg(target_arch = "x86_64")]
    let is_done = depth <= avx2::MOST_BITS && crate::decoders::common::simd::has_avx2() && {
        let parts = strengths.map(|strength| (strength > 0).then(|| strength_of(strength)));
        // SAFETY: the processor was just asked for these features.
        unsafe { avx2::filter_luma(&mut plane.samples, edge, parts) };
        true
    };
    #[cfg(not(target_arch = "x86_64"))]
    let is_done = false;
    if !is_done {
        for (part, &strength) in strengths.iter().enumerate().filter(|&(_, &strength)| strength > 0) {
            let start = start + part * LINES * along;
            filter_luma(&mut plane.samples, Edge { start, ..edge }, strength_of(strength));
        }
    }
    // coding units are no smaller than a cell, so intra prediction reaches along the whole edge
    if !strengths.contains(&INTRA_EDGE) || sequence.chroma_format == 0 {
        return;
    }
    let depth = sequence.depths[1];
    for (plane, offset) in work.planes[1..].iter_mut().zip(set.chroma_qp_offsets) {
        let PlaneSize {
            across: shift_x,
            down: shift_y,
            ..
        } = plane.size;
        let (x, y) = (x << LOG2_CELL >> shift_x, y << LOG2_CELL >> shift_y);
        let place = if is_vertical { x } else { y };
        if place % CELL != 0 {
            return;
        }
        let (across, along, lines) = if is_vertical {
            (1, plane.stride, CELL >> shift_y)
        } else {
            (plane.stride, 1, CELL >> shift_x)
        };
        let edge = Edge {
            start: y * plane.stride + x,
            across,
            along,
        };
        // table 8-10 goes on to 57 here, but x265 ends at the highest QP, which the hashes in its streams show
        let qp = chroma_qp(qp + offset, sequence.chroma_format).min(HIGHEST_QP);
        let strength = Strength {
            beta: 0,
            tc: tc(qp + 2 + filter.tc_offset, depth),
            highest: (1 << depth) - 1,
            changes,
        };
        filter_chroma(&mut plane.samples, edge, lines, strength);
    }
}

/// Filters all edges of a row of tree blocks, with the one above it. The row above has to be filtered already.
pub fn filter_row<F: Format>(work: &mut Work<F>, sequence: &Sequence, set: &PictureSet, row: usize) {
    with_avx2!(filter_edges::<F: Format>(work: &mut Work<F>, sequence: &Sequence, set: &PictureSet, row: usize));
}

#[inline(always)]
fn filter_edges<F: Format>(work: &mut Work<F>, sequence: &Sequence, set: &PictureSet, row: usize) {
    let log2_cells = sequence.log2_ctb - LOG2_CELL;
    let rows = row << log2_cells..((row + 1) << log2_cells).min(work.vertical_edges.len() / work.cells);
    for is_vertical in [true, false] {
        for y in rows.clone() {
            let line = y * work.cells..(y + 1) * work.cells;
            let mut x = 0;
            loop {
                let edges = if is_vertical {
                    &work.vertical_edges
                } else {
                    &work.horizontal_edges
                };
                let Some(distance) = next_edge(&edges[line.clone()][x..]) else {
                    break;
                };
                x += distance;
                filter_cell(work, sequence, set, (x, y), is_vertical);
                x += 1;
            }
        }
    }
}

/// How many cells without an edge come first.
#[inline(always)]
fn next_edge(edges: &[[u8; 2]]) -> Option<usize> {
    const TOGETHER: usize = 4;
    const NONE: [u8; 2] = [0; 2];
    let (groups, _) = edges.as_chunks::<TOGETHER>();
    let empty = groups.iter().take_while(|group| **group == [NONE; TOGETHER]).count() * TOGETHER;
    edges[empty..]
        .iter()
        .position(|edge| *edge != NONE)
        .map(|found| empty + found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRENGTH: Strength = Strength {
        beta: 64,
        tc: 10,
        highest: 255,
        changes: [true, true],
    };

    #[test]
    fn a_small_step_becomes_a_ramp() {
        let mut samples: Vec<u8> = [100, 100, 100, 100, 110, 110, 110, 110].repeat(4);
        let edge = Edge {
            start: 4,
            across: 1,
            along: 8,
        };
        filter_luma(&mut samples, edge, STRENGTH);
        for line in samples.chunks(8) {
            assert_eq!(line, [100, 101, 103, 104, 106, 108, 109, 110]);
        }
    }

    #[test]
    fn finds_every_edge() {
        let mut edges = [[0; 2]; 11];
        assert_eq!(next_edge(&edges), None);
        for place in (0..11).rev() {
            edges[place][place % 2] = 1;
            assert_eq!(next_edge(&edges), Some(place));
        }
    }

    #[test]
    fn lossless_blocks_stay() {
        let mut samples: Vec<u8> = [100, 100, 100, 100, 110, 110, 110, 110].repeat(4);
        let edge = Edge {
            start: 4,
            across: 1,
            along: 8,
        };
        let strength = Strength {
            changes: [false, true],
            ..STRENGTH
        };
        filter_luma(&mut samples, edge, strength);
        assert_eq!(samples[..8], [100, 100, 100, 100, 106, 108, 109, 110]);
    }

    #[test]
    fn chroma_changes_one_sample_on_each_side() {
        let mut samples = vec![100_u16, 100, 120, 120];
        let edge = Edge {
            start: 2,
            across: 1,
            along: 4,
        };
        filter_chroma(&mut samples, edge, 1, STRENGTH);
        assert_eq!(samples, [100, 108, 112, 120]);
    }
}
