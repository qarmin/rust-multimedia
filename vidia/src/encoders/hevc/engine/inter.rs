//! Motion vector prediction of P and B slices: merge, AMVP and temporal candidates, and the types that describe motion.

use crate::encoders::hevc::engine::{
    frame::{CTB_LOG2, ColField, Frame, PartMode},
    pixel::Pixel,
};

pub type Mv = [i32; 2];

const UNI_ONLY_PERIMETER: usize = 12;

const COL_SHIFT: usize = 4;

pub const MAX_MERGE_CANDIDATES: usize = 4;
const COMBINED_ORDER: [(usize, usize); 12] = [
    (0, 1),
    (1, 0),
    (0, 2),
    (2, 0),
    (1, 2),
    (2, 1),
    (0, 3),
    (3, 0),
    (1, 3),
    (3, 1),
    (2, 3),
    (3, 2),
];
/// Motion of a block: which lists it uses and the vectors in quarter samples (unused vectors stay zero).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Motion {
    pub used: [bool; 2],
    pub mv: [Mv; 2],
}

impl Motion {
    pub fn uni(list: usize, mv: Mv) -> Self {
        let mut m = Self::default();
        m.used[list] = true;
        m.mv[list] = mv;
        m
    }

    pub fn bi(mv0: Mv, mv1: Mv) -> Self {
        Self {
            used: [true, true],
            mv: [mv0, mv1],
        }
    }
}

/// A prediction block: position and size in luma samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pu {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Pu {
    /// Blocks of 8x4 and 4x8 samples may not be predicted from both lists.
    pub fn uni_only(self) -> bool {
        self.w + self.h == UNI_ONLY_PERIMETER
    }

    pub fn square(x: usize, y: usize, size: usize) -> Self {
        Self { x, y, w: size, h: size }
    }

    /// The prediction blocks of a coding block, in coding order.
    pub fn split(cu: Self, part: PartMode) -> Vec<Self> {
        let (hw, hh) = (cu.w / 2, cu.h / 2);
        match part {
            PartMode::Whole => vec![cu],
            PartMode::Horizontal => vec![
                Self { h: hh, ..cu },
                Self {
                    y: cu.y + hh,
                    h: hh,
                    ..cu
                },
            ],
            PartMode::Vertical => vec![
                Self { w: hw, ..cu },
                Self {
                    x: cu.x + hw,
                    w: hw,
                    ..cu
                },
            ],
        }
    }
}

/// Neighbours a merge candidate list must not use because they belong to the first block of the same coding block.
#[derive(Clone, Copy, Default)]
pub struct Hidden {
    pub a1: bool,
    pub b1: bool,
}

fn scale_mv(mv: Mv, td: i32, tb: i32) -> Mv {
    let td = td.clamp(-128, 127);
    let tb = tb.clamp(-128, 127);
    if td == 0 {
        return mv;
    }
    let tx = (16384 + (td.abs() >> 1)) / td;
    let factor = ((tb * tx + 32) >> 6).clamp(-4096, 4095);
    mv.map(|c| {
        let p = factor * c;
        (p.signum() * ((p.abs() + 127) >> 8)).clamp(-32768, 32767)
    })
}

impl<S: Pixel> Frame<'_, S> {
    fn inter_neighbour(&self, x: isize, y: isize) -> Option<Motion> {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return None;
        }
        let c = self.cell(x as usize, y as usize);
        (c.done && c.inter).then_some(c.motion)
    }

    /// A1, B1, B0, A0, B2 in the order of the specification.
    fn corner_neighbours(&self, pu: Pu) -> [Option<Motion>; 5] {
        let (x, y, w, h) = (pu.x as isize, pu.y as isize, pu.w as isize, pu.h as isize);
        [
            self.inter_neighbour(x - 1, y + h - 1),
            self.inter_neighbour(x + w - 1, y - 1),
            self.inter_neighbour(x + w, y - 1),
            self.inter_neighbour(x - 1, y + h),
            self.inter_neighbour(x - 1, y - 1),
        ]
    }

    fn col_mv(&self, col: &ColField, x: usize, y: usize, list: usize) -> Option<Mv> {
        let m = col.blocks[(y >> COL_SHIFT) * col.w16 + (x >> COL_SHIFT)]?;
        let col_list = if !m.used[0] {
            1
        } else if !m.used[1] {
            0
        } else if self.no_backward {
            list
        } else {
            usize::from(self.col_from_l0)
        };
        let col_diff = col.poc - col.ref_poc[col_list];
        let cur_diff = self.poc - self.ref_poc[list];
        let mv = m.mv[col_list];
        Some(if col_diff == cur_diff || col_diff == 0 {
            mv
        } else {
            scale_mv(mv, col_diff, cur_diff)
        })
    }

    /// Temporal candidate of the collocated picture: the block below and right of the prediction block, else its centre.
    fn temporal_mv(&self, pu: Pu, list: usize) -> Option<Mv> {
        let col = self.col?;
        let (xb, yb) = (pu.x + pu.w, pu.y + pu.h);
        let same_row = (pu.y >> CTB_LOG2) == (yb >> CTB_LOG2);
        let bottom_right = if same_row && yb < self.height && xb < self.width {
            self.col_mv(col, xb, yb, list)
        } else {
            None
        };
        bottom_right.or_else(|| self.col_mv(col, pu.x + pu.w / 2, pu.y + pu.h / 2, list))
    }

    fn temporal_merge(&self, pu: Pu) -> Option<Motion> {
        let l0 = self.temporal_mv(pu, 0);
        let l1 = if self.b_slice { self.temporal_mv(pu, 1) } else { None };
        if l0.is_none() && l1.is_none() {
            return None;
        }
        Some(Motion {
            used: [l0.is_some(), l1.is_some()],
            mv: [l0.unwrap_or_default(), l1.unwrap_or_default()],
        })
    }

    /// Merge candidate list of a block: spatial candidates, combined bi-predictive ones (B slices), then zero vectors.
    pub fn merge_candidates(&self, pu: Pu, hidden: Hidden) -> Vec<Motion> {
        let [a1, b1, b0, a0, b2] = self.corner_neighbours(pu);
        let (a1, b1) = (a1.filter(|_| !hidden.a1), b1.filter(|_| !hidden.b1));
        let mut list: Vec<Motion> = Vec::with_capacity(MAX_MERGE_CANDIDATES);
        let differs = |c: Option<Motion>, other: Option<Motion>| other.is_none() || c != other;
        let take_a1 = a1.is_some();
        let take_b1 = b1.is_some() && differs(b1, a1);
        let take_b0 = b0.is_some() && differs(b0, b1);
        let take_a0 = a0.is_some() && differs(a0, a1);
        let count = [take_a1, take_b1, take_b0, take_a0].iter().filter(|&&t| t).count();
        let take_b2 = b2.is_some() && differs(b2, a1) && differs(b2, b1) && count != 4;
        for (take, m) in [
            (take_a1, a1),
            (take_b1, b1),
            (take_b0, b0),
            (take_a0, a0),
            (take_b2, b2),
        ] {
            if take {
                list.extend(m);
            }
        }
        list.truncate(MAX_MERGE_CANDIDATES);
        if list.len() < MAX_MERGE_CANDIDATES {
            list.extend(self.temporal_merge(pu));
        }
        let original = list.len();
        if self.b_slice && original > 1 && original < MAX_MERGE_CANDIDATES {
            for &(i0, i1) in COMBINED_ORDER.iter().take(original * (original - 1)) {
                if list.len() == MAX_MERGE_CANDIDATES {
                    break;
                }
                let (c0, c1) = (list[i0], list[i1]);
                if c0.used[0] && c1.used[1] && (self.ref_poc[0] != self.ref_poc[1] || c0.mv[0] != c1.mv[1]) {
                    list.push(Motion::bi(c0.mv[0], c1.mv[1]));
                }
            }
        }
        let zero = if self.b_slice {
            Motion::bi([0, 0], [0, 0])
        } else {
            Motion::uni(0, [0, 0])
        };
        while list.len() < MAX_MERGE_CANDIDATES {
            list.push(zero);
        }
        if pu.uni_only() {
            for m in &mut list {
                if m.used == [true, true] {
                    *m = Motion::uni(0, m.mv[0]);
                }
            }
        }
        list
    }

    /// Vector of a neighbour for target list `x`, scaled to the target reference when it points elsewhere.
    fn amvp_from(&self, m: &Motion, x: usize, scaled_pass: bool) -> Option<Mv> {
        let y = 1 - x;
        if !scaled_pass {
            if m.used[x] {
                return Some(m.mv[x]);
            }
            return (m.used[y] && self.ref_poc[y] == self.ref_poc[x]).then_some(m.mv[y]);
        }
        let list = if m.used[x] {
            x
        } else if m.used[y] {
            y
        } else {
            return None;
        };
        if self.ref_poc[list] == self.ref_poc[x] {
            Some(m.mv[list])
        } else {
            Some(scale_mv(
                m.mv[list],
                self.poc - self.ref_poc[list],
                self.poc - self.ref_poc[x],
            ))
        }
    }

    pub fn amvp_candidates(&self, pu: Pu, list: usize) -> [Mv; 2] {
        let [a1, b1, b0, a0, b2] = self.corner_neighbours(pu);
        let first = |cands: &[Option<Motion>], scaled: bool| {
            cands.iter().flatten().find_map(|m| self.amvp_from(m, list, scaled))
        };
        let a_pos = [a0, a1];
        let b_pos = [b0, b1, b2];
        let is_scaled = a0.is_some() || a1.is_some();
        let mut mv_a = first(&a_pos, false).or_else(|| first(&a_pos, true));
        let mut mv_b = first(&b_pos, false);
        if !is_scaled {
            if mv_b.is_some() {
                mv_a = mv_b;
            }
            mv_b = first(&b_pos, true);
        }
        let mut out: Vec<Mv> = Vec::with_capacity(2);
        out.extend(mv_a);
        if let Some(b) = mv_b.filter(|b| out.first() != Some(b)) {
            out.push(b);
        }
        if out.len() < 2 {
            out.extend(self.temporal_mv(pu, list));
        }
        while out.len() < 2 {
            out.push([0, 0]);
        }
        [out[0], out[1]]
    }
}
