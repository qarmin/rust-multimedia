//! Colours of a frame by their indices.

const COLOURS: usize = 256;

/// What every index looks like; black for those behind the end of the palette.
pub(super) struct Brush {
    /// RGBA, clear only for the transparent index.
    colours: [[u8; 4]; COLOURS],
    transparent: Option<u8>,
}

impl Brush {
    pub(super) fn new(palette: &[[u8; 3]], transparent: Option<u8>) -> Self {
        let mut colours = [[0, 0, 0, 255]; COLOURS];
        for (colour, &[r, g, b]) in colours.iter_mut().zip(palette) {
            *colour = [r, g, b, 255];
        }
        if let Some(index) = transparent {
            colours[usize::from(index)][3] = 0;
        }
        Self { colours, transparent }
    }

    fn colour(&self, index: u8) -> [u8; 4] {
        self.colours[usize::from(index)]
    }

    pub(super) fn gray(&self, indices: &[u8], out: &mut [u8]) {
        for (out, &index) in out.iter_mut().zip(indices) {
            *out = self.colour(index)[0];
        }
    }

    pub(super) fn rgb(&self, indices: &[u8], out: &mut [u8]) {
        let pixels = indices.len().min(out.len() / 3);
        let wide = pixels.saturating_sub(1);
        // four bytes at once, the fourth belongs to the next pixel
        for (x, &index) in indices[..wide].iter().enumerate() {
            out[x * 3..][..4].copy_from_slice(&self.colour(index));
        }
        for (out, &index) in out.as_chunks_mut::<3>().0.iter_mut().zip(indices).skip(wide) {
            out.copy_from_slice(&self.colour(index)[..3]);
        }
    }

    pub(super) fn rgba(&self, indices: &[u8], out: &mut [u8]) {
        for (out, &index) in out.as_chunks_mut::<4>().0.iter_mut().zip(indices) {
            *out = self.colour(index);
        }
    }

    /// RGBA pixels drawn over `out`, which shows through transparent ones.
    pub(super) fn over(&self, indices: &[u8], out: &mut [u8]) {
        let Some(transparent) = self.transparent else {
            return self.rgba(indices, out);
        };
        for (out, &index) in out.as_chunks_mut::<4>().0.iter_mut().zip(indices) {
            *out = if index == transparent { *out } else { self.colour(index) };
        }
    }
}
