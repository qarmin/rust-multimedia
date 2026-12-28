//! The picture that is being coded, before its loop filter, because intra prediction takes the samples around a block from there.

/// Samples assumed above and to the left of the picture.
const ABOVE_PICTURE: u8 = 127;
const LEFT_OF_PICTURE: u8 = 129;
/// The blocks of 4x4 samples on the right edge look this far to the right of the picture.
const BEHIND: usize = 4;

/// Rows of samples of a square block.
pub type Square<const N: usize> = [[u8; N]; N];

/// What a block is predicted from.
pub struct Edges<const N: usize> {
    pub above: [u8; N],
    pub left: [u8; N],
    pub corner: u8,
}

/// A row of macroblocks of one plane with one row of samples above it, one column before it and [`BEHIND`] columns behind it.
pub struct Canvas {
    samples: Vec<u8>,
    stride: usize,
}

impl Canvas {
    /// `is_first` for the row at the top of the picture.
    pub fn new(width: usize, height: usize, is_first: bool) -> Self {
        let stride = 1 + width + BEHIND;
        let mut samples = vec![ABOVE_PICTURE; stride * (height + 1)];
        for row in samples.chunks_mut(stride).skip(usize::from(is_first)) {
            row[0] = LEFT_OF_PICTURE;
        }
        Self { samples, stride }
    }

    /// Takes over samples of the row above from `x` on. The last ones of the picture are repeated behind it.
    pub fn set_above(&mut self, x: usize, samples: &[u8]) {
        let start = 1 + x;
        let end = start + samples.len();
        self.samples[start..end].copy_from_slice(samples);
        if end + BEHIND == self.stride {
            let last = self.samples[end - 1];
            self.samples[end..end + BEHIND].fill(last);
        }
    }

    /// The samples from the one above and to the left of `x`, `y` on.
    fn around(&self, x: usize, y: usize) -> &[u8] {
        &self.samples[y * self.stride + x..]
    }

    pub fn edges<const N: usize>(&self, x: usize, y: usize) -> Edges<N> {
        let around = self.around(x, y);
        Edges {
            above: std::array::from_fn(|index| around[1 + index]),
            left: std::array::from_fn(|index| around[(1 + index) * self.stride]),
            corner: around[0],
        }
    }

    /// The four samples that follow those above a block of 4x4.
    pub fn following(&self, x: usize, y: usize) -> [u8; BEHIND] {
        let around = self.around(x, y);
        std::array::from_fn(|index| around[1 + BEHIND + index])
    }

    pub fn store<const N: usize>(&mut self, x: usize, y: usize, block: &Square<N>) {
        let start = (y + 1) * self.stride + x + 1;
        for (row, samples) in self.samples[start..].chunks_mut(self.stride).zip(block) {
            row[..N].copy_from_slice(samples);
        }
    }

    /// Copies the samples of the picture into the rows of a plane.
    pub fn copy_to(&self, plane: &mut [u8]) {
        let width = self.stride - 1 - BEHIND;
        let rows = self.samples.chunks(self.stride).skip(1);
        for (target, row) in plane.chunks_mut(width).zip(rows) {
            target.copy_from_slice(&row[1..=width]);
        }
    }
}
