//! Sizes, modes and what is kept of every decoded block.

use crate::encoders::vp9::tables::{HEIGHT_LOG2, MAX_TRANSFORM, WIDTH_LOG2};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum BlockSize {
    #[default]
    B4x4,
    B4x8,
    B8x4,
    B8x8,
    B8x16,
    B16x8,
    B16x16,
    B16x32,
    B32x16,
    B32x32,
    B32x64,
    B64x32,
    B64x64,
}

impl BlockSize {
    pub const COUNT: usize = 13;
    const ALL: [Self; Self::COUNT] = [
        Self::B4x4,
        Self::B4x8,
        Self::B8x4,
        Self::B8x8,
        Self::B8x16,
        Self::B16x8,
        Self::B16x16,
        Self::B16x32,
        Self::B32x16,
        Self::B32x32,
        Self::B32x64,
        Self::B64x32,
        Self::B64x64,
    ];

    /// The blocks that a square one is divided into. In front of it come those of half its height, half its width and
    /// both.
    pub const fn divided(self, partition: Partition) -> Self {
        Self::ALL[self as usize - partition as usize]
    }

    /// In samples.
    pub const fn width(self) -> usize {
        4 << WIDTH_LOG2[self as usize]
    }

    /// In samples.
    pub const fn height(self) -> usize {
        4 << HEIGHT_LOG2[self as usize]
    }

    /// In 8x8 units, at least one.
    pub const fn columns(self) -> usize {
        self.width().div_ceil(8)
    }

    /// In 8x8 units, at least one.
    pub const fn rows(self) -> usize {
        self.height().div_ceil(8)
    }

    pub const fn max_transform(self) -> TransformSize {
        MAX_TRANSFORM[self as usize]
    }

    /// The transform of the chroma planes, whose blocks have half the sides, next to one of the luma plane.
    pub const fn chroma_transform(self, luma: TransformSize) -> TransformSize {
        let (width, height) = (self.width() / 2, self.height() / 2);
        let largest = TransformSize::of_side(if width < height { width } else { height });
        if (luma as u8) < largest as u8 { luma } else { largest }
    }
}

/// How a square block is divided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Partition {
    None = 0,
    Horizontal = 1,
    Vertical = 2,
    Split = 3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum TransformSize {
    #[default]
    T4x4,
    T8x8,
    T16x16,
    T32x32,
}

impl TransformSize {
    pub const ALL: [Self; 4] = [Self::T4x4, Self::T8x8, Self::T16x16, Self::T32x32];

    /// Side in 4x4 units.
    pub const fn units(self) -> usize {
        1 << self as usize
    }

    const fn of_side(samples: usize) -> Self {
        match samples {
            0..8 => Self::T4x4,
            8..16 => Self::T8x8,
            16..32 => Self::T16x16,
            _ => Self::T32x32,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    #[default]
    Dc,
    Vertical,
    Horizontal,
    D45,
    D135,
    D117,
    D153,
    D207,
    D63,
    TrueMotion,
    Nearest,
    Near,
    Zero,
    New,
}

impl Mode {
    pub const INTRA: [Self; 10] = [
        Self::Dc,
        Self::Vertical,
        Self::Horizontal,
        Self::D45,
        Self::D135,
        Self::D117,
        Self::D153,
        Self::D207,
        Self::D63,
        Self::TrueMotion,
    ];
    pub const INTER: [Self; 4] = [Self::Nearest, Self::Near, Self::Zero, Self::New];
}

/// The frames that a block may be predicted from, by what they are for the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RefKind {
    /// The nearest one that is shown before.
    Last,
    /// An older one.
    Golden,
    /// One that is shown later.
    Later,
}

impl RefKind {
    pub const ALL: [Self; 3] = [Self::Last, Self::Golden, Self::Later];
}

/// One frame or two whose predictions are averaged; none where a block is predicted from its own frame.
pub type Refs = [Option<RefKind>; 2];

/// How samples between those of the reference are made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Interpolation {
    #[default]
    Regular,
    Smooth,
    Sharp,
}

impl Interpolation {
    pub const ALL: [Self; 3] = [Self::Regular, Self::Smooth, Self::Sharp];
}

/// In eighths of a sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vector {
    pub row: i16,
    pub column: i16,
}

impl Vector {
    pub const fn turned(self) -> Self {
        Self {
            row: -self.row,
            column: -self.column,
        }
    }

    /// Whether it points to whole samples of the luma and chroma planes.
    pub const fn is_whole(self) -> bool {
        self.row % 16 == 0 && self.column % 16 == 0
    }
}

/// Which of the two transforms is used on rows and on columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformType {
    /// Cosine on both.
    Cosine,
    /// Cosine on rows and sine on columns.
    SineColumns,
    /// Sine on rows and cosine on columns.
    SineRows,
    /// Sine on both.
    Sine,
}

impl TransformType {
    const fn of_mode(mode: Mode) -> Self {
        match mode {
            Mode::Vertical | Mode::D117 | Mode::D63 => Self::SineColumns,
            Mode::Horizontal | Mode::D153 | Mode::D207 => Self::SineRows,
            Mode::D135 | Mode::TrueMotion => Self::Sine,
            _ => Self::Cosine,
        }
    }

    /// Of a luma block of an intra picture that is not below 8x8.
    pub fn of_luma(mode: Mode, size: TransformSize) -> Self {
        match size {
            TransformSize::T32x32 => Self::Cosine,
            _ => Self::of_mode(mode),
        }
    }
}
