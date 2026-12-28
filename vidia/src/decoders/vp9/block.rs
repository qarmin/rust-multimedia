//! Sizes, modes and what is kept of every decoded block.

use super::tables::{HEIGHT_LOG2, MAX_TRANSFORM, WIDTH_LOG2};

/// In 8x8 units.
pub(super) const SUPERBLOCK: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(super) enum BlockSize {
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
    pub(super) const COUNT: usize = 13;
    pub(super) const ALL: [Self; Self::COUNT] = [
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
    pub(super) const fn divided(self, partition: Partition) -> Self {
        Self::ALL[self as usize - partition as usize]
    }

    /// In samples.
    pub(super) const fn width(self) -> usize {
        4 << WIDTH_LOG2[self as usize]
    }

    /// In samples.
    pub(super) const fn height(self) -> usize {
        4 << HEIGHT_LOG2[self as usize]
    }

    /// In 8x8 units, at least one.
    pub(super) const fn columns(self) -> usize {
        self.width().div_ceil(8)
    }

    /// In 8x8 units, at least one.
    pub(super) const fn rows(self) -> usize {
        self.height().div_ceil(8)
    }

    pub(super) fn is_below_8x8(self) -> bool {
        self < Self::B8x8
    }

    pub(super) const fn max_transform(self) -> TransformSize {
        MAX_TRANSFORM[self as usize]
    }

    /// Largest transform of a chroma plane, which has the size of this block with its sides halved where subsampled.
    pub(super) fn chroma_transform(self, luma: TransformSize, subsampling: [usize; 2]) -> TransformSize {
        if self.is_below_8x8() {
            return TransformSize::T4x4;
        }
        let side = (self.width() >> subsampling[0]).min(self.height() >> subsampling[1]);
        luma.min(TransformSize::of_side(side))
    }
}

/// How a square block is divided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Partition {
    None,
    Horizontal,
    Vertical,
    Split,
}

impl Partition {
    pub(super) const ALL: [Self; 4] = [Self::None, Self::Horizontal, Self::Vertical, Self::Split];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(super) enum TransformSize {
    #[default]
    T4x4,
    T8x8,
    T16x16,
    T32x32,
}

impl TransformSize {
    pub(super) const ALL: [Self; 4] = [Self::T4x4, Self::T8x8, Self::T16x16, Self::T32x32];

    /// Side in 4x4 units.
    pub(super) const fn units(self) -> usize {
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
pub(super) enum Mode {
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
    pub(super) const INTRA: [Self; 10] = [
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
    pub(super) const INTER: [Self; 4] = [Self::Nearest, Self::Near, Self::Zero, Self::New];
}

/// A frame a block is predicted from. As the first of a block `None` means intra prediction, as the second it means
/// prediction from one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(super) enum Reference {
    #[default]
    None,
    Last,
    Golden,
    Alternate,
}

impl Reference {
    pub(super) const COUNT: usize = 4;
    pub(super) const ALL: [Self; Self::COUNT] = [Self::None, Self::Last, Self::Golden, Self::Alternate];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Interpolation {
    #[default]
    Regular,
    Smooth,
    Sharp,
    Bilinear,
}

impl Interpolation {
    pub(super) const SWITCHABLE: [Self; 3] = [Self::Regular, Self::Smooth, Self::Sharp];
}

/// In eighths of a sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Vector {
    pub(super) row: i16,
    pub(super) column: i16,
}

/// Kept for every 8x8 unit, as the context of later blocks, for the loop filter and for the vectors of the next frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BlockInfo {
    pub(super) size: BlockSize,
    pub(super) transform: TransformSize,
    pub(super) segment: u8,
    pub(super) skip: bool,
    /// Of the last part, when the block is smaller than 8x8.
    pub(super) mode: Mode,
    /// Of the four quarters, set in intra blocks only.
    pub(super) intra_modes: [Mode; 4],
    pub(super) chroma_mode: Mode,
    pub(super) references: [Reference; 2],
    pub(super) interpolation: Interpolation,
    /// Of the four quarters for each of the references.
    pub(super) vectors: [[Vector; 4]; 2],
}

impl BlockInfo {
    pub(super) fn is_inter(&self) -> bool {
        self.references[0] != Reference::None
    }

    pub(super) fn is_compound(&self) -> bool {
        self.references[1] != Reference::None
    }

    pub(super) fn uses(&self, reference: Reference) -> bool {
        self.references.contains(&reference)
    }
}
