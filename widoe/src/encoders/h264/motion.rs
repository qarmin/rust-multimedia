//! Motion vectors and what else the neighbours of a macroblock need to know of it (8.4.1 of ITU-T H.264).

pub(super) type Vector = (i32, i32);

/// Vectors are in quarter pixels, as in the standard.
pub(super) const QUARTER: i32 = 4;

/// The lists of pictures that a macroblock may be predicted from; P pictures have only the first.
pub(super) const LISTS: [usize; 2] = [0, 1];
/// Index of a list that is not used.
pub(super) const UNUSED: i8 = -1;

/// Where the samples of a part come from: one picture, or the average of one from each list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Motion {
    /// Index of the picture in each list.
    pub(super) refs: [i8; 2],
    pub(super) vectors: [Vector; 2],
}

impl Default for Motion {
    fn default() -> Self {
        Self::NONE
    }
}

impl Motion {
    pub(super) const NONE: Self = Self {
        refs: [UNUSED; 2],
        vectors: [(0, 0); 2],
    };

    pub(super) const fn one(list: usize, ref_idx: u8, vector: Vector) -> Self {
        let mut motion = Self::NONE;
        motion.refs[list] = ref_idx as i8;
        motion.vectors[list] = vector;
        motion
    }

    pub(super) const fn both(first: Self, second: Self) -> Self {
        Self {
            refs: [first.refs[0], second.refs[1]],
            vectors: [first.vectors[0], second.vectors[1]],
        }
    }

    pub(super) const fn uses(&self, list: usize) -> bool {
        self.refs[list] >= 0
    }

    /// The lists in use with the index of the picture and the vector.
    pub(super) fn sources(self) -> impl Iterator<Item = (usize, usize, Vector)> {
        LISTS
            .into_iter()
            .filter(move |&list| self.uses(list))
            .map(move |list| (list, self.refs[list] as usize, self.vectors[list]))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MbInfo {
    pub(super) inter: bool,
    pub(super) intra4: bool,
    /// Whether the luma levels are those of 8x8 blocks.
    pub(super) transform8: bool,
    /// Modes of the blocks of an Intra 4x4 macroblock, row after row.
    pub(super) modes: [u8; 16],
    /// Motion of every 8x8 quadrant, row after row.
    pub(super) motion: [Motion; 4],
    /// Quadrants whose motion the stream does not tell.
    pub(super) derived: [bool; 4],
    /// Magnitudes of the vector differences of every quadrant and list, which choose the contexts of the next ones.
    pub(super) mvds: Differences,
    pub(super) skipped: bool,
    /// Whether the whole macroblock is skipped or of the direct type.
    pub(super) direct: bool,
    /// Quantiser the macroblock is filtered with: its own when it carries a change, else that of the one before.
    pub(super) qp: i32,
    pub(super) intra16: bool,
    /// Luma pattern in the low four bits, chroma in the bits above.
    pub(super) cbp: u8,
    pub(super) chroma_mode: u8,
    /// Whether the DC block of luma, Cb and Cr has levels.
    pub(super) dc_cbf: [bool; 3],
    /// Number of coefficients of every 4x4 block, which decides about the code of the next block.
    pub(super) luma_total: [u8; 16],
    pub(super) chroma_total: [[u8; 4]; 2],
}

/// By list, then by quadrant.
pub(super) type Differences = [[Vector; 4]; 2];

/// The part of a macroblock that one vector covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Whole,
    Top,
    Bottom,
    Left,
    Right,
    /// An 8x8 quadrant, numbered row after row.
    Quadrant(u8),
}

impl Shape {
    /// Left, top and width of the part in pixels of a macroblock.
    pub(super) const fn rect(self) -> (i32, i32, i32) {
        match self {
            Self::Whole | Self::Top => (0, 0, 16),
            Self::Bottom => (0, 8, 16),
            Self::Left => (0, 0, 8),
            Self::Right => (8, 0, 8),
            Self::Quadrant(index) => ((index as i32 % 2) * 8, (index as i32 / 2) * 8, 8),
        }
    }

    pub(super) const fn size(self) -> (usize, usize) {
        match self {
            Self::Whole => (16, 16),
            Self::Top | Self::Bottom => (16, 8),
            Self::Left | Self::Right => (8, 16),
            Self::Quadrant(_) => (8, 8),
        }
    }

    pub(super) const fn first_quadrant(self) -> usize {
        match self {
            Self::Whole | Self::Top | Self::Left => 0,
            Self::Right => 1,
            Self::Bottom => 2,
            Self::Quadrant(index) => index as usize,
        }
    }

    /// The quadrants of a macroblock that the part covers.
    pub(super) const fn covered(self) -> &'static [usize] {
        match self {
            Self::Whole => &[0, 1, 2, 3],
            Self::Top => &[0, 1],
            Self::Bottom => &[2, 3],
            Self::Left => &[0, 2],
            Self::Right => &[1, 3],
            Self::Quadrant(0) => &[0],
            Self::Quadrant(1) => &[1],
            Self::Quadrant(2) => &[2],
            Self::Quadrant(_) => &[3],
        }
    }

    /// Stores `value` for the quadrants of a macroblock that the part covers.
    pub(super) fn fill<T: Copy>(self, quadrants: &mut [T; 4], value: T) {
        for &index in self.covered() {
            quadrants[index] = value;
        }
    }
}

/// How a macroblock is split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Split {
    /// Everything follows from the neighbours; only in B pictures.
    Direct,
    Whole,
    /// 16x8: top, bottom.
    Wide,
    /// 8x16: left, right.
    Tall,
    /// Four 8x8 quadrants.
    Quad,
}

impl Split {
    pub(super) const fn shapes(self) -> &'static [Shape] {
        match self {
            Self::Whole => &[Shape::Whole],
            Self::Wide => &[Shape::Top, Shape::Bottom],
            Self::Tall => &[Shape::Left, Shape::Right],
            Self::Direct | Self::Quad => &[
                Shape::Quadrant(0),
                Shape::Quadrant(1),
                Shape::Quadrant(2),
                Shape::Quadrant(3),
            ],
        }
    }
}

/// How an inter macroblock is predicted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Partition {
    pub(super) split: Split,
    /// By quadrant.
    pub(super) motion: [Motion; 4],
    /// Quadrants of a `Quad` in a B picture that take what `Direct` would give them.
    pub(super) derived: [bool; 4],
}

impl Partition {
    pub(super) const fn whole(motion: Motion) -> Self {
        Self::of(Split::Whole, [motion; 4])
    }

    pub(super) const fn of(split: Split, motion: [Motion; 4]) -> Self {
        Self {
            split,
            motion,
            derived: [matches!(split, Split::Direct); 4],
        }
    }

    pub(super) fn parts(&self) -> impl Iterator<Item = (Shape, Motion)> + Clone + '_ {
        self.split
            .shapes()
            .iter()
            .map(|&shape| (shape, self.motion[shape.first_quadrant()]))
    }

    /// The parts whose motion the stream tells.
    pub(super) fn told(&self) -> impl Iterator<Item = (Shape, Motion)> + Clone + '_ {
        self.parts().filter(|(shape, _)| !self.derived[shape.first_quadrant()])
    }
}

#[derive(Debug, Clone, Copy)]
enum Neighbour {
    Unavailable,
    /// Of another list or without motion.
    Other,
    Inter(Vector, i8),
}

impl Neighbour {
    const fn of(motion: &Motion, list: usize) -> Self {
        if motion.uses(list) {
            Self::Inter(motion.vectors[list], motion.refs[list])
        } else {
            Self::Other
        }
    }
}

/// What a macroblock knows of those around it; those outside of the picture are missing.
#[derive(Clone, Copy, Default)]
pub(super) struct Around<'a> {
    pub(super) left: Option<&'a MbInfo>,
    pub(super) top: Option<&'a MbInfo>,
    pub(super) top_left: Option<&'a MbInfo>,
    pub(super) top_right: Option<&'a MbInfo>,
}

impl<'a> Around<'a> {
    /// The neighbours of the macroblock (`mbx`, `mby`), which `find` gives for positions inside of a picture of `width` macroblocks a row.
    pub(super) fn of(mbx: usize, mby: usize, width: usize, find: impl Fn(usize, usize) -> Option<&'a MbInfo>) -> Self {
        let above = |x: usize| find(x, mby.checked_sub(1)?);
        Self {
            left: mbx.checked_sub(1).and_then(|x| find(x, mby)),
            top: above(mbx),
            top_left: mbx.checked_sub(1).and_then(above),
            top_right: (mbx + 1 < width).then(|| above(mbx + 1)).flatten(),
        }
    }

    /// The vector of a list covering the sample at (`px`, `py`) relative to the macroblock; `inside` holds the motion of the current macroblock
    /// coded so far.
    fn neighbour(&self, px: i32, py: i32, inside: &[Motion; 4], list: usize) -> Neighbour {
        let quadrant = (py.rem_euclid(16) / 8 * 2 + px.rem_euclid(16) / 8) as usize;
        let info = match (px.div_euclid(16), py.div_euclid(16)) {
            (0, 0) => return Neighbour::of(&inside[quadrant], list),
            (-1, 0) => self.left,
            (-1, -1) => self.top_left,
            (0, -1) => self.top,
            (1, -1) => self.top_right,
            _ => None,
        };
        info.map_or(Neighbour::Unavailable, |info| {
            Neighbour::of(&info.motion[quadrant], list)
        })
    }

    fn neighbours(&self, shape: Shape, inside: &[Motion; 4], list: usize) -> [Neighbour; 3] {
        let (left, top, width) = shape.rect();
        let c = match self.neighbour(left + width, top - 1, inside, list) {
            Neighbour::Unavailable => self.neighbour(left - 1, top - 1, inside, list),
            available => available,
        };
        [
            self.neighbour(left - 1, top, inside, list),
            self.neighbour(left, top - 1, inside, list),
            c,
        ]
    }

    /// Predicted vector of a part, 8.4.1.3 of the standard; `inside` is needed for the second part of a macroblock.
    pub(super) fn predict(&self, shape: Shape, inside: &[Motion; 4], list: usize, ref_idx: i8) -> Vector {
        predicted(shape, self.neighbours(shape, inside, list), ref_idx)
    }

    pub(super) fn predict_whole(&self, list: usize, ref_idx: i8) -> Vector {
        self.predict(Shape::Whole, &[Motion::NONE; 4], list, ref_idx)
    }

    /// The vector that a skipped macroblock of a P picture gets, 8.4.1.1.
    pub(super) fn skip_vector(&self) -> Vector {
        let [a, b, _] = self.neighbours(Shape::Whole, &[Motion::NONE; 4], 0);
        let zero_or_missing = |neighbour: Neighbour| match neighbour {
            Neighbour::Unavailable => true,
            Neighbour::Inter(mv, found) => found == 0 && mv == (0, 0),
            Neighbour::Other => false,
        };
        if zero_or_missing(a) || zero_or_missing(b) {
            (0, 0)
        } else {
            self.predict_whole(0, 0)
        }
    }

    /// The motion that a skipped macroblock of a B picture gets, 8.4.1.2.2. `resting` tells of every quadrant whether the picture that comes next
    /// has hardly moved there.
    pub(super) fn direct(&self, resting: [bool; 4]) -> [Motion; 4] {
        let mut whole = Motion::NONE;
        for list in LISTS {
            let neighbours = self.neighbours(Shape::Whole, &[Motion::NONE; 4], list);
            let nearest = neighbours.iter().filter_map(|neighbour| match neighbour {
                Neighbour::Inter(_, found) => Some(*found),
                _ => None,
            });
            if let Some(ref_idx) = nearest.min() {
                whole.refs[list] = ref_idx;
                whole.vectors[list] = predicted(Shape::Whole, neighbours, ref_idx);
            }
        }
        if whole.refs == [UNUSED; 2] {
            return [Motion {
                refs: [0; 2],
                vectors: [(0, 0); 2],
            }; 4];
        }
        resting.map(|resting| {
            let mut motion = whole;
            for list in LISTS {
                if resting && whole.refs[list] == 0 {
                    motion.vectors[list] = (0, 0);
                }
            }
            motion
        })
    }
}

fn predicted(shape: Shape, [a, b, c]: [Neighbour; 3], ref_idx: i8) -> Vector {
    let vector = |neighbour: Neighbour| match neighbour {
        Neighbour::Inter(mv, _) => mv,
        _ => (0, 0),
    };
    let directional = match shape {
        Shape::Whole | Shape::Quadrant(_) => None,
        Shape::Top => Some(b),
        Shape::Bottom | Shape::Left => Some(a),
        Shape::Right => Some(c),
    };
    if let Some(Neighbour::Inter(mv, found)) = directional
        && found == ref_idx
    {
        return mv;
    }
    if matches!((b, c), (Neighbour::Unavailable, Neighbour::Unavailable)) && !matches!(a, Neighbour::Unavailable) {
        return vector(a);
    }
    let mut same = [a, b, c]
        .into_iter()
        .filter(|neighbour| matches!(neighbour, Neighbour::Inter(_, found) if *found == ref_idx));
    if let (Some(only), None) = (same.next(), same.next()) {
        return vector(only);
    }
    let median = |pick: fn(&Vector) -> i32| {
        let mut values = [a, b, c].map(|neighbour| pick(&vector(neighbour)));
        values.sort_unstable();
        values[1]
    };
    (median(|mv| mv.0), median(|mv| mv.1))
}

pub(super) fn component_bits(value: i32) -> u32 {
    let code = if value > 0 { value * 2 - 1 } else { -value * 2 } as u32;
    2 * (32 - (code + 1).leading_zeros()) - 1
}
