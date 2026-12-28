//! In-loop deblocking filter (8.7.2) for pictures whose coding blocks are at least 8x8 on an 8x8 grid.

use crate::encoders::hevc::engine::{
    frame::{Cell, Frame, chroma_qp},
    inter::Motion,
    pixel::Pixel,
};

#[rustfmt::skip]
const BETA: [i32; 52] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 22, 24, 26, 28, 30, 32, 34, 36, 38,
    40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64,
];
#[rustfmt::skip]
const TC: [i32; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 9,
    10, 11, 13, 14, 16, 18, 20, 22, 24,
];

const GRID: usize = 8;
const MV_LIMIT: i32 = 4;

fn motion_differs(p: &Motion, q: &Motion) -> bool {
    if p.used != q.used {
        return true;
    }
    (0..2)
        .filter(|&l| p.used[l])
        .any(|l| (0..2).any(|c| (p.mv[l][c] - q.mv[l][c]).abs() >= MV_LIMIT))
}

fn boundary_strength(p: &Cell, q: &Cell) -> i32 {
    let transform_edge = p.tu != q.tu;
    if !p.inter || !q.inter {
        2
    } else {
        i32::from((transform_edge && (p.cbf || q.cbf)) || motion_differs(&p.motion, &q.motion))
    }
}

struct Line {
    base: usize,
    across: usize,
    along: usize,
}

impl Line {
    fn at<S: Pixel>(&self, plane: &[S], line: usize, i: isize) -> i32 {
        plane[idx(self, line, i)].get()
    }
}

fn idx(l: &Line, line: usize, i: isize) -> usize {
    (l.base as isize + (line * l.along) as isize + i * l.across as isize) as usize
}

fn filter_luma<S: Pixel>(plane: &mut [S], l: &Line, qp: i32, bs: i32) {
    let beta = BETA[qp.clamp(0, 51) as usize] << S::MORE_BITS;
    let tc = TC[(qp + 2 * (bs - 1)).clamp(0, 53) as usize] << S::MORE_BITS;
    let px = |plane: &[S], line: usize, i: isize| l.at(plane, line, i);
    let second = |plane: &[S], line: usize, side: isize| -> i32 {
        // side -1: p0..p2 are at -1, -2, -3; side 1: q0..q2 at 0, 1, 2
        let (a, b, c) = if side < 0 { (-1, -2, -3) } else { (0, 1, 2) };
        (px(plane, line, c) - 2 * px(plane, line, b) + px(plane, line, a)).abs()
    };
    let dp0 = second(plane, 0, -1);
    let dp3 = second(plane, 3, -1);
    let dq0 = second(plane, 0, 1);
    let dq3 = second(plane, 3, 1);
    let (dpq0, dpq3) = (dp0 + dq0, dp3 + dq3);
    let (dp, dq) = (dp0 + dp3, dq0 + dq3);
    if dpq0 + dpq3 >= beta {
        return;
    }
    let strong_line = |plane: &[S], line: usize, dpq: i32| -> bool {
        2 * dpq < (beta >> 2)
            && (px(plane, line, -4) - px(plane, line, -1)).abs() + (px(plane, line, 0) - px(plane, line, 3)).abs()
                < (beta >> 3)
            && (px(plane, line, -1) - px(plane, line, 0)).abs() < ((5 * tc + 1) >> 1)
    };
    let strong = strong_line(plane, 0, dpq0) && strong_line(plane, 3, dpq3);
    let side_threshold = (beta + (beta >> 1)) >> 3;
    let (de_p, de_q) = (dp < side_threshold, dq < side_threshold);
    for line in 0..4 {
        let p: [i32; 4] = std::array::from_fn(|i| px(plane, line, -(i as isize) - 1));
        let q: [i32; 4] = std::array::from_fn(|i| px(plane, line, i as isize));
        let mut set = |i: isize, v: i32| plane[idx(l, line, i)] = S::clipped(v);
        if strong {
            let c = |v: i32, o: i32| v.clamp(o - 2 * tc, o + 2 * tc);
            set(-1, c((p[2] + 2 * p[1] + 2 * p[0] + 2 * q[0] + q[1] + 4) >> 3, p[0]));
            set(-2, c((p[2] + p[1] + p[0] + q[0] + 2) >> 2, p[1]));
            set(-3, c((2 * p[3] + 3 * p[2] + p[1] + p[0] + q[0] + 4) >> 3, p[2]));
            set(0, c((p[1] + 2 * p[0] + 2 * q[0] + 2 * q[1] + q[2] + 4) >> 3, q[0]));
            set(1, c((p[0] + q[0] + q[1] + q[2] + 2) >> 2, q[1]));
            set(2, c((p[0] + q[0] + q[1] + 3 * q[2] + 2 * q[3] + 4) >> 3, q[2]));
        } else {
            let mut delta = (9 * (q[0] - p[0]) - 3 * (q[1] - p[1]) + 8) >> 4;
            if delta.abs() >= tc * 10 {
                continue;
            }
            delta = delta.clamp(-tc, tc);
            set(-1, p[0] + delta);
            set(0, q[0] - delta);
            let half = tc >> 1;
            if de_p {
                let dp = ((((p[2] + p[0] + 1) >> 1) - p[1] + delta) >> 1).clamp(-half, half);
                set(-2, p[1] + dp);
            }
            if de_q {
                let dq = ((((q[2] + q[0] + 1) >> 1) - q[1] - delta) >> 1).clamp(-half, half);
                set(1, q[1] + dq);
            }
        }
    }
}

fn filter_chroma<S: Pixel>(plane: &mut [S], l: &Line, lines: usize, qp_c: i32) {
    let tc = TC[(qp_c + 2).clamp(0, 53) as usize] << S::MORE_BITS;
    for line in 0..lines {
        let p0 = l.at(plane, line, -1);
        let p1 = l.at(plane, line, -2);
        let q0 = l.at(plane, line, 0);
        let q1 = l.at(plane, line, 1);
        let delta = ((((q0 - p0) << 2) + p1 - q1 + 4) >> 3).clamp(-tc, tc);
        plane[idx(l, line, -1)] = S::clipped(p0 + delta);
        plane[idx(l, line, 0)] = S::clipped(q0 - delta);
    }
}

pub fn deblock<S: Pixel>(f: &mut Frame<S>) {
    let (w, h) = (f.width, f.height);
    for vertical in [true, false] {
        let (edges_end, along_end) = if vertical { (w, h) } else { (h, w) };
        for e in (GRID..edges_end).step_by(GRID) {
            for a in (0..along_end).step_by(4) {
                let (x, y) = if vertical { (e, a) } else { (a, e) };
                let (px, py) = if vertical { (x - 1, y) } else { (x, y - 1) };
                let (p, q) = (f.cell(px, py), f.cell(x, y));
                if p.tu == q.tu && p.pu == q.pu {
                    continue;
                }
                let bs = boundary_strength(p, q);
                if bs == 0 {
                    continue;
                }
                let qp = (i32::from(p.qp) + i32::from(q.qp) + 1) >> 1;
                let luma = if vertical {
                    Line {
                        base: y * w + x,
                        across: 1,
                        along: w,
                    }
                } else {
                    Line {
                        base: y * w + x,
                        across: w,
                        along: 1,
                    }
                };
                filter_luma(&mut f.rec[0], &luma, qp, bs);
                if bs == 2 && e % (2 * GRID) == 0 {
                    let cw = w / 2;
                    let chroma = if vertical {
                        Line {
                            base: (y / 2) * cw + x / 2,
                            across: 1,
                            along: cw,
                        }
                    } else {
                        Line {
                            base: (y / 2) * cw + x / 2,
                            across: cw,
                            along: 1,
                        }
                    };
                    for plane in &mut f.rec[1..] {
                        filter_chroma(plane, &chroma, 2, chroma_qp(qp));
                    }
                }
            }
        }
    }
}
