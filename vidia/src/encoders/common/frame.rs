//! The picture that every encoder takes: tight planes in 4:2:0, or with more chroma for a few, and samples of 8 bits, or of
//! more for a few.

use std::fmt;

/// Primaries, transfer and matrix of pictures of which only the matrix is known.
pub const BT601: [u8; 3] = [2, 2, 6];
#[cfg(test)]
pub const BT709: [u8; 3] = [1; 3];

/// The codes of colours with the one for "not told" where MPEG-2 and MPEG-4 forbid zero, as it could complete a start code.
pub fn allowed_in_mpeg(color_codes: [u8; 3]) -> [u8; 3] {
    const NOT_TOLD: u8 = 2;
    color_codes.map(|code| if code == 0 { NOT_TOLD } else { code })
}

/// How much chroma a picture has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Sampling {
    /// Half of the columns and half of the rows of luma, rounded up.
    #[default]
    Yuv420,
    /// Half of the columns.
    Yuv422,
    /// As much as luma.
    Yuv444,
}

impl Sampling {
    pub const ALL: [Self; 3] = [Self::Yuv420, Self::Yuv422, Self::Yuv444];

    /// Columns and rows of luma for each sample of chroma.
    pub const fn steps(self) -> (u32, u32) {
        match self {
            Self::Yuv420 => (2, 2),
            Self::Yuv422 => (2, 1),
            Self::Yuv444 => (1, 1),
        }
    }

    /// Size of a chroma plane for a picture of the given size.
    pub const fn chroma_size(self, width: u32, height: u32) -> (usize, usize) {
        let (across, down) = self.steps();
        (width.div_ceil(across) as usize, height.div_ceil(down) as usize)
    }
}

impl fmt::Display for Sampling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Yuv420 => "4:2:0",
            Self::Yuv422 => "4:2:2",
            Self::Yuv444 => "4:4:4",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<S = u8> {
    pub width: u32,
    pub height: u32,
    /// Luma, Cb and Cr without padding between rows; chroma has half the size, rounded up, unless [`Sampling`] says otherwise.
    pub planes: [Vec<S>; 3],
    pub full_range: bool,
    /// Primaries, transfer and matrix by the numbers of ITU-T H.273. They say how to turn the picture into RGB and change nothing about how it is encoded.
    pub color_codes: [u8; 3],
    /// Transparency in the size of luma, zero where nothing of the picture is seen; only for encoders that were made with
    /// [`EncoderConfig::has_alpha`](crate::encoders::common::EncoderConfig::has_alpha), and then in every picture.
    pub alpha: Option<Vec<S>>,
}

impl<S> Frame<S> {
    /// Whether the planes have the sizes that `width` and `height` ask for.
    pub fn has_planes_of(&self, sampling: Sampling) -> bool {
        let (chroma_width, chroma_height) = sampling.chroma_size(self.width, self.height);
        self.planes[0].len() == self.width as usize * self.height as usize
            && self.planes[1].len() == chroma_width * chroma_height
            && self.planes[2].len() == chroma_width * chroma_height
    }
}

impl Frame {
    /// Size of a chroma plane in 4:2:0 for a picture of the given size.
    pub const fn chroma_size(width: u32, height: u32) -> (usize, usize) {
        Sampling::Yuv420.chroma_size(width, height)
    }
}
