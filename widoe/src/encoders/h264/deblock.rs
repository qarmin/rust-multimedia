//! The deblocking filter of ITU-T H.264 section 8.7 for frames of one slice, run over the reconstruction so that the
//! next picture is predicted from what a decoder shows.

use wide::i16x8;

use super::{
    motion::{MbInfo, Motion, QUARTER, UNUSED, Vector},
    picture::{CHROMA_MB, LUMA, MB, Picture},
    tables::filter::{ALPHA, BETA, CLIPS},
    transform::chroma_qp,
};
use crate::encoders::common::kernels::widen;

const BLOCKS: usize = 4;
const MAX_INDEX: i32 = 51;
const STRONG: u8 = 4;
const INTRA_INSIDE: u8 = 3;
const COEFFICIENTS: u8 = 2;
const MOTION: u8 = 1;
const LANES: usize = 8;
/// Offsets of the strength that are tried, in the units of the slice header.
const OFFSETS: std::ops::RangeInclusive<i32> = -3..=3;
/// The offset is chosen on bands of this many rows of macroblocks, one of `TRIED_BAND` in pictures that are not small.
const BAND: usize = 2;
const TRIED_BAND: usize = 3;
const ALL_BANDS_BELOW: usize = 12;
/// Samples on one side of an edge that take part.
const REACH: usize = 4;

const fn quadrant(block: usize) -> usize {
    block / (2 * BLOCKS) * 2 + block % BLOCKS / 2
}

/// Strength of the edge between the blocks `p` and `q` of two macroblocks (or of one, when `inside`).
fn strength(pictures: &Pictures, p: &MbInfo, p_block: usize, q: &MbInfo, q_block: usize, inside: bool) -> u8 {
    if !p.inter || !q.inter {
        return if inside { INTRA_INSIDE } else { STRONG };
    }
    if p.luma_total[p_block] != 0 || q.luma_total[q_block] != 0 {
        return COEFFICIENTS;
    }
    let (p, q) = (&p.motion[quadrant(p_block)], &q.motion[quadrant(q_block)]);
    if p != q && moves_apart(pictures, p, q) {
        MOTION
    } else {
        0
    }
}

/// Which picture an index of each list means.
pub(super) type Pictures = [Vec<i32>; 2];

/// Whether two parts are predicted from different pictures or with vectors at least a sample apart.
fn moves_apart(pictures: &Pictures, p: &Motion, q: &Motion) -> bool {
    let sources = |motion: &Motion| {
        [0, 1].map(|list: usize| {
            let ref_idx = motion.refs[list];
            (ref_idx != UNUSED).then(|| pictures[list][ref_idx as usize])
        })
    };
    let far = |a: Vector, b: Vector| (a.0 - b.0).abs() >= QUARTER || (a.1 - b.1).abs() >= QUARTER;
    // vectors of unused lists are zero
    let straight = far(p.vectors[0], q.vectors[0]) || far(p.vectors[1], q.vectors[1]);
    let crossed = far(p.vectors[0], q.vectors[1]) || far(p.vectors[1], q.vectors[0]);
    let (of_p, of_q) = (sources(p), sources(q));
    let (same, swapped) = (of_p == of_q, of_p == [of_q[1], of_q[0]]);
    match (same, swapped) {
        (true, true) => straight && crossed,
        (true, false) => straight,
        (false, true) => crossed,
        (false, false) => true,
    }
}

/// One edge of a macroblock: the strengths of its four parts and the mean quantisers of both sides for luma and chroma.
#[derive(Clone, Copy, Default)]
struct Edge {
    strengths: [u8; BLOCKS],
    qp: u8,
    chroma_qp: u8,
}

/// The edges of a macroblock at multiples of four samples, first the vertical ones.
type Edges = [[Edge; BLOCKS]; 2];

fn edges_of(infos: &[MbInfo], pictures: &Pictures, width: usize, mbx: usize, mby: usize) -> Edges {
    let at = mby * width + mbx;
    let current = &infos[at];
    let before = [
        (mbx > 0).then(|| &infos[at - 1]),
        mby.checked_sub(1).map(|above| &infos[above * width + mbx]),
    ];
    let mut out = Edges::default();
    let still = current.skipped && current.motion == [current.motion[0]; 4];
    if still
        && before
            .iter()
            .flatten()
            .all(|other| other.skipped && other.motion == current.motion)
    {
        return out;
    }
    for (direction, edges) in out.iter_mut().enumerate() {
        // position of a block from its place along the edge and across it
        let block = |along: usize, across: usize| {
            if direction == 0 {
                along * BLOCKS + across
            } else {
                across * BLOCKS + along
            }
        };
        for (index, edge) in edges.iter_mut().enumerate() {
            if index > 0 && (still || current.transform8 && index % 2 == 1) {
                continue;
            }
            let (other, across) = if index == 0 {
                (before[direction], BLOCKS - 1)
            } else {
                (Some(current), index - 1)
            };
            let Some(other) = other else { continue };
            edge.qp = ((other.qp + current.qp + 1) >> 1) as u8;
            edge.chroma_qp = ((chroma_qp(other.qp) + chroma_qp(current.qp) + 1) >> 1) as u8;
            edge.strengths = std::array::from_fn(|along| {
                strength(
                    pictures,
                    other,
                    block(along, across),
                    current,
                    block(along, index),
                    index > 0,
                )
            });
        }
    }
    out
}

/// Samples of eight lines across an edge, the ones nearest to it in the middle.
type Across = [i16x8; 2 * REACH];

struct Limits {
    alpha: i16x8,
    beta: i16x8,
    /// Largest change by lane, below zero where nothing is filtered.
    tc0: i16x8,
    strong: bool,
}

#[inline]
fn clamp(value: i16x8, limit: i16x8) -> i16x8 {
    value.min(limit).max(i16x8::ZERO - limit)
}

/// Filters eight lines of luma or chroma, 8.7.2.3 and 8.7.2.4.
#[inline]
fn filter(samples: &mut Across, limits: &Limits, luma: bool) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = *samples;
    let Limits {
        alpha,
        beta,
        tc0,
        strong,
    } = *limits;
    let near = |a: i16x8, b: i16x8, limit: i16x8| (a - b).abs().simd_lt(limit);
    let active = near(p0, q0, alpha) & near(p1, p0, beta) & near(q1, q0, beta) & tc0.simd_gt(i16x8::splat(-1));
    if active.to_bitmask() == 0 {
        return;
    }
    let (one, two, four) = (i16x8::splat(1), i16x8::splat(2), i16x8::splat(4));
    let sample = |value: i16x8| value.max(i16x8::ZERO).min(i16x8::splat(255));
    let (p_flat, q_flat) = (near(p2, p0, beta), near(q2, q0, beta));
    let mut out = [p3, p2, p1, p0, q0, q1, q2, q3];
    if strong {
        let weak = |outer: i16x8, inner: i16x8, other: i16x8| (outer + outer + inner + other + two) >> 2;
        let (p_weak, q_weak) = (weak(p1, p0, q1), weak(q1, q0, p1));
        if luma {
            let small_gap = near(p0, q0, (alpha >> 2) + two);
            // the three samples of a side from the edge on
            let long = |s3: i16x8, s2: i16x8, s1: i16x8, s0: i16x8, t0: i16x8, t1: i16x8| {
                let sum = s1 + s0 + t0;
                [
                    (s2 + sum + sum + t1 + four) >> 3,
                    (s2 + sum + two) >> 2,
                    (s3 + s3 + s2 + s2 + s2 + sum + four) >> 3,
                ]
            };
            let (p, q) = (long(p3, p2, p1, p0, q0, q1), long(q3, q2, q1, q0, p0, p1));
            let (p_long, q_long) = (p_flat & small_gap, q_flat & small_gap);
            out[3] = p_long.select(p[0], p_weak);
            out[2] = p_long.select(p[1], p1);
            out[1] = p_long.select(p[2], p2);
            out[4] = q_long.select(q[0], q_weak);
            out[5] = q_long.select(q[1], q1);
            out[6] = q_long.select(q[2], q2);
        } else {
            out[3] = p_weak;
            out[4] = q_weak;
        }
    } else {
        // a mask is minus one where it is set
        let tc = if luma { tc0 - p_flat - q_flat } else { tc0 + one };
        let gap = q0 - p0;
        let delta = clamp((gap + gap + gap + gap + (p1 - q1) + four) >> 3, tc);
        out[3] = sample(p0 + delta);
        out[4] = sample(q0 - delta);
        if luma {
            let middle = (p0 + q0 + one) >> 1;
            let limit = tc0.max(i16x8::ZERO);
            let moved = |s2: i16x8, s1: i16x8| s1 + clamp((s2 + middle - s1 - s1) >> 1, limit);
            out[2] = p_flat.select(moved(p2, p1), p1);
            out[5] = q_flat.select(moved(q2, q1), q1);
        }
    }
    for (to, new) in samples.iter_mut().zip(out) {
        *to = active.select(new, *to);
    }
}

fn load(plane: &[u8], at: usize) -> i16x8 {
    plane[at..].first_chunk().map_or(i16x8::ZERO, widen)
}

fn store(plane: &mut [u8], at: usize, samples: i16x8) {
    plane[at..at + LANES].copy_from_slice(&samples.to_array().map(|sample| sample as u8));
}

/// Filters eight lines across the edge in front of the sample at `at`, which is vertical or horizontal.
fn filter_lines(plane: &mut [u8], stride: usize, at: usize, vertical: bool, limits: &Limits, luma: bool) {
    if vertical {
        let place = |line: usize| at + line * stride - REACH;
        let mut samples = i16x8::transpose(std::array::from_fn(|line| load(plane, place(line))));
        filter(&mut samples, limits, luma);
        for (line, samples) in i16x8::transpose(samples).into_iter().enumerate() {
            store(plane, place(line), samples);
        }
        return;
    }
    let place = |row: usize| at + row * stride - REACH * stride;
    // chroma may have only two rows in front of the edge that count, but four are always there
    let mut samples = std::array::from_fn(|row| load(plane, place(row)));
    filter(&mut samples, limits, luma);
    let changed = if luma { 1..2 * REACH - 1 } else { REACH - 1..REACH + 1 };
    for row in changed {
        store(plane, place(row), samples[row]);
    }
}

fn limits(qp: u8, offset_div2: i32, strengths: [u8; LANES]) -> Option<Limits> {
    let index = (i32::from(qp) + 2 * offset_div2).clamp(0, MAX_INDEX) as usize;
    let (alpha, beta) = (ALPHA[index], BETA[index]);
    if alpha == 0 || strengths == [0; LANES] {
        return None;
    }
    let tc0 = strengths.map(|strength| match strength {
        0 => -1,
        STRONG => 0,
        _ => i16::from(CLIPS[usize::from(strength) - 1][index]),
    });
    Some(Limits {
        alpha: i16x8::splat(i16::from(alpha)),
        beta: i16x8::splat(i16::from(beta)),
        tc0: i16x8::from_array(tc0),
        strong: strengths[0] == STRONG,
    })
}

pub(super) fn squared_error(a: &Picture, b: &Picture) -> u64 {
    const RUN: usize = 1024;
    a.planes
        .iter()
        .zip(&b.planes)
        .flat_map(|(a, b)| a.chunks(RUN).zip(b.chunks(RUN)))
        .map(|(a, b)| {
            let sum = |(&a, &b): (&u8, &u8)| u32::from(a.abs_diff(b)) * u32::from(a.abs_diff(b));
            u64::from(a.iter().zip(b).map(sum).sum::<u32>())
        })
        .sum()
}

/// The same with a weight for every macroblock.
pub(super) fn weighted_error(a: &Picture, b: &Picture, weights: &[f32]) -> f64 {
    let (mut sum, mb_width) = (0.0, a.mb_width);
    for (plane, (a_plane, b_plane)) in a.planes.iter().zip(&b.planes).enumerate() {
        let (side, stride) = (Picture::size(plane), a.stride(plane));
        let rows = a_plane.chunks_exact(stride).zip(b_plane.chunks_exact(stride));
        for (y, (a, b)) in rows.enumerate() {
            let weights = &weights[y / side * mb_width..];
            for ((a, b), weight) in a.chunks_exact(side).zip(b.chunks_exact(side)).zip(weights) {
                let square = |(&a, &b): (&u8, &u8)| u32::from(a.abs_diff(b)).pow(2);
                sum += f64::from(a.iter().zip(b).map(square).sum::<u32>() as f32 * weight);
            }
        }
    }
    sum
}

/// How the edges of a picture are filtered but for the offset of the strength.
pub(super) struct Filter {
    edges: Vec<Edges>,
    width: usize,
}

impl Filter {
    pub(super) fn new(infos: &[MbInfo], pictures: &Pictures, width: usize) -> Self {
        Self {
            edges: (0..infos.len())
                .map(|at| edges_of(infos, pictures, width, at % width, at / width))
                .collect(),
            width,
        }
    }

    /// The offset with which the picture comes closest to the source, looked for from `start` on; it costs a few bits per picture, nothing else.
    pub(super) fn best_offset(&self, source: &Picture, recon: &Picture, start: i32) -> i32 {
        let error = |offset: i32| -> u64 {
            let step = if recon.mb_height < ALL_BANDS_BELOW {
                BAND
            } else {
                BAND * TRIED_BAND
            };
            (0..recon.mb_height)
                .step_by(step)
                .map(|first| {
                    let mut band = recon.rows_of(first, BAND);
                    self.apply(&mut band, first, offset);
                    squared_error(&source.rows_of(first, BAND), &band)
                })
                .sum()
        };
        let mut best = (error(start), start);
        for step in [1, -1] {
            let before = best;
            while OFFSETS.contains(&(best.1 + step)) {
                let found = error(best.1 + step);
                if found >= best.0 {
                    break;
                }
                best = (found, best.1 + step);
            }
            if best != before {
                break;
            }
        }
        best.1
    }

    /// Filters the rows of macroblocks from `first` on, as many as the picture has; the edge above the first one is left out.
    pub(super) fn apply(&self, recon: &mut Picture, first: usize, offset_div2: i32) {
        for mby in 0..recon.mb_height {
            for mbx in 0..recon.mb_width {
                self.filter_macroblock(recon, (mbx, mby), first, offset_div2);
            }
        }
    }

    fn filter_macroblock(&self, recon: &mut Picture, (mbx, mby): (usize, usize), first: usize, offset_div2: i32) {
        let edges = &self.edges[(mby + first) * self.width + mbx];
        for (vertical, edges) in [true, false].into_iter().zip(edges) {
            for (index, edge) in edges.iter().enumerate() {
                if edge.strengths == [0; BLOCKS] || !vertical && index == 0 && mby == 0 {
                    continue;
                }
                let stride = recon.stride(LUMA);
                let start = (mby * stride + mbx) * MB + index * BLOCKS * if vertical { 1 } else { stride };
                for half in 0..2 {
                    let strengths = std::array::from_fn(|line| edge.strengths[half * 2 + line / BLOCKS]);
                    if let Some(limits) = limits(edge.qp, offset_div2, strengths) {
                        let at = start + half * LANES * if vertical { stride } else { 1 };
                        filter_lines(&mut recon.planes[LUMA], stride, at, vertical, &limits, true);
                    }
                }
                if index % 2 == 1 {
                    continue;
                }
                let stride = recon.stride(1);
                let start = (mby * stride + mbx) * CHROMA_MB + index * 2 * if vertical { 1 } else { stride };
                let strengths = std::array::from_fn(|line| edge.strengths[line / 2]);
                if let Some(limits) = limits(edge.chroma_qp, offset_div2, strengths) {
                    for plane in &mut recon.planes[1..] {
                        filter_lines(plane, stride, start, vertical, &limits, false);
                    }
                }
            }
        }
    }
}
