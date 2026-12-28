//! Pictures in macroblocks and the prediction of whole macroblocks from the samples around them (8.3.3 and 8.3.4 of ITU-T H.264).

use super::motion::Shape;

pub(super) const MB: usize = 16;
pub(super) const CHROMA_MB: usize = 8;
pub(super) const LUMA: usize = 0;
const MID_GREY: u8 = 128;

#[derive(Debug, Clone)]
pub(super) struct Picture {
    pub(super) mb_width: usize,
    pub(super) mb_height: usize,
    pub(super) planes: [Vec<u8>; 3],
}

impl Picture {
    pub(super) fn blank(mb_width: usize, mb_height: usize) -> Self {
        Self {
            mb_width,
            mb_height,
            planes: [
                vec![MID_GREY; mb_width * mb_height * MB * MB],
                vec![MID_GREY; mb_width * mb_height * CHROMA_MB * CHROMA_MB],
                vec![MID_GREY; mb_width * mb_height * CHROMA_MB * CHROMA_MB],
            ],
        }
    }

    pub(super) const fn size(plane: usize) -> usize {
        if plane == LUMA { MB } else { CHROMA_MB }
    }

    pub(super) const fn stride(&self, plane: usize) -> usize {
        self.mb_width * Self::size(plane)
    }

    pub(super) const fn rows(&self, plane: usize) -> usize {
        self.mb_height * Self::size(plane)
    }

    /// A copy of at most `count` rows of macroblocks from `first` on.
    pub(super) fn rows_of(&self, first: usize, count: usize) -> Self {
        let mb_height = count.min(self.mb_height - first);
        Self {
            mb_width: self.mb_width,
            mb_height,
            planes: [0, 1, 2].map(|plane| {
                let row = self.stride(plane) * Self::size(plane);
                self.planes[plane][first * row..(first + mb_height) * row].to_vec()
            }),
        }
    }

    /// The square of the macroblock `(mbx, mby)` of a plane; `N` is its side squared.
    pub(super) fn block<const N: usize>(&self, plane: usize, mbx: usize, mby: usize) -> [u8; N] {
        let side = Self::size(plane);
        let stride = self.stride(plane);
        let mut out = [0; N];
        let rows = self.planes[plane][(mby * stride + mbx) * side..].chunks(stride);
        for (to, row) in out.chunks_exact_mut(side).zip(rows) {
            to.copy_from_slice(&row[..side]);
        }
        out
    }
}

/// The samples of one macroblock of all planes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Samples {
    pub(super) luma: [u8; MB * MB],
    pub(super) chroma: [[u8; CHROMA_MB * CHROMA_MB]; 2],
}

impl Samples {
    pub(super) const EMPTY: Self = Self {
        luma: [0; MB * MB],
        chroma: [[0; CHROMA_MB * CHROMA_MB]; 2],
    };

    /// Averages a part with the same one of `other`.
    pub(super) fn mix(&mut self, other: &Self, shape: Shape) {
        let (left, top, _) = shape.rect();
        let (left, top) = (left as usize, top as usize);
        let (width, height) = shape.size();
        mix(&mut self.luma, &other.luma, MB, (left, top), (width, height));
        for (plane, other) in self.chroma.iter_mut().zip(&other.chroma) {
            mix(plane, other, CHROMA_MB, (left / 2, top / 2), (width / 2, height / 2));
        }
    }

    pub(super) fn of(picture: &Picture, mbx: usize, mby: usize) -> Self {
        Self {
            luma: picture.block(LUMA, mbx, mby),
            chroma: [1, 2].map(|plane| picture.block(plane, mbx, mby)),
        }
    }
}

fn mix(to: &mut [u8], from: &[u8], stride: usize, (left, top): (usize, usize), (width, height): (usize, usize)) {
    let rows = to.chunks_mut(stride).zip(from.chunks(stride));
    for (to, from) in rows.skip(top).take(height) {
        for (to, &from) in to[left..][..width].iter_mut().zip(&from[left..][..width]) {
            *to = ((u16::from(*to) + u16::from(from) + 1) >> 1) as u8;
        }
    }
}

/// The samples next to a macroblock of one plane, as far as they are inside of the picture.
#[derive(Debug, Clone, Copy)]
pub(super) struct Border<const N: usize> {
    pub(super) top: Option<[u8; N]>,
    pub(super) left: Option<[u8; N]>,
    pub(super) corner: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LumaMode {
    Vertical = 0,
    Horizontal = 1,
    Dc = 2,
    Plane = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChromaMode {
    Dc = 0,
    Horizontal = 1,
    Vertical = 2,
    Plane = 3,
}

pub(super) const LUMA_MODES: [LumaMode; 4] = [LumaMode::Dc, LumaMode::Vertical, LumaMode::Horizontal, LumaMode::Plane];
pub(super) const CHROMA_MODES: [ChromaMode; 4] = [
    ChromaMode::Dc,
    ChromaMode::Vertical,
    ChromaMode::Horizontal,
    ChromaMode::Plane,
];

fn sum(samples: &[u8]) -> u32 {
    samples.iter().map(|&sample| u32::from(sample)).sum()
}

/// `None` when the mode needs samples that are not there.
pub(super) fn predict_luma(border: &Border<MB>, mode: LumaMode) -> Option<[u8; MB * MB]> {
    Some(match mode {
        LumaMode::Vertical => vertical(border)?,
        LumaMode::Horizontal => horizontal(border)?,
        LumaMode::Plane => plane(border, 5)?,
        LumaMode::Dc => {
            const SIDE: u32 = MB as u32;
            [match (&border.top, &border.left) {
                (Some(top), Some(left)) => ((sum(top) + sum(left) + SIDE) / (2 * SIDE)) as u8,
                (Some(edge), None) | (None, Some(edge)) => ((sum(edge) + SIDE / 2) / SIDE) as u8,
                (None, None) => MID_GREY,
            }; MB * MB]
        }
    })
}

pub(super) fn predict_chroma(border: &Border<CHROMA_MB>, mode: ChromaMode) -> Option<[u8; CHROMA_MB * CHROMA_MB]> {
    Some(match mode {
        ChromaMode::Vertical => vertical(border)?,
        ChromaMode::Horizontal => horizontal(border)?,
        ChromaMode::Plane => plane(border, 34)?,
        ChromaMode::Dc => {
            let blocks = [(0, 0), (4, 0), (0, 4), (4, 4)].map(|(x, y)| chroma_dc(border, x, y));
            std::array::from_fn(|index| blocks[index / CHROMA_MB / 4 * 2 + index % CHROMA_MB / 4])
        }
    })
}

fn vertical<const N: usize, const M: usize>(border: &Border<N>) -> Option<[u8; M]> {
    let top = border.top?;
    Some(std::array::from_fn(|index| top[index % N]))
}

fn horizontal<const N: usize, const M: usize>(border: &Border<N>) -> Option<[u8; M]> {
    let left = border.left?;
    Some(std::array::from_fn(|index| left[index / N]))
}

/// Plane prediction of 8.3.3.4 and 8.3.4.4; `gain` is 5 for luma and 34 for 4:2:0 chroma.
fn plane<const N: usize, const M: usize>(border: &Border<N>, gain: i32) -> Option<[u8; M]> {
    let (top, left) = (border.top?, border.left?);
    let half = N / 2;
    let slope = |edge: &[u8; N]| {
        (0..half)
            .map(|k| {
                let before = if k + 1 == half {
                    border.corner
                } else {
                    edge[half - 2 - k]
                };
                (k as i32 + 1) * (i32::from(edge[half + k]) - i32::from(before))
            })
            .sum::<i32>()
    };
    let (b, c) = ((gain * slope(&top) + 32) >> 6, (gain * slope(&left) + 32) >> 6);
    let a = 16 * (i32::from(left[N - 1]) + i32::from(top[N - 1]));
    let centre = half as i32 - 1;
    Some(std::array::from_fn(|index| {
        let (x, y) = ((index % N) as i32, (index / N) as i32);
        ((a + b * (x - centre) + c * (y - centre) + 16) >> 5).clamp(0, 255) as u8
    }))
}

/// DC of the 4x4 block at `(x, y)` of a chroma macroblock; blocks on the edges prefer the neighbour next to them.
fn chroma_dc(border: &Border<CHROMA_MB>, x: usize, y: usize) -> u8 {
    let top = border.top.map(|top| sum(&top[x..x + 4]));
    let left = border.left.map(|left| sum(&left[y..y + 4]));
    let (first, second) = match (x > 0, y > 0) {
        (true, false) => (top, left),
        (false, true) => (left, top),
        _ => {
            if let (Some(top), Some(left)) = (top, left) {
                return ((top + left + 4) >> 3) as u8;
            }
            (top, left)
        }
    };
    first.or(second).map_or(MID_GREY, |sum| ((sum + 2) >> 2) as u8)
}
