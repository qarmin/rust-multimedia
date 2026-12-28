//! From a [`Frame`] to the memory of a driver.

use crate::{
    decoders::common::error::Result,
    encoders::common::Frame,
    hw::{
        decoder::refused,
        frames::{Format, PlanePlace},
    },
};

/// A picture to encode, always 4:2:0.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Samples<'a> {
    /// Of 8 bits.
    Shallow(&'a Frame<u8>),
    /// Of the depth that the encoder was opened for.
    Deep(&'a Frame<u16>),
}

/// Memory of a driver that a picture is written to.
#[derive(Debug)]
pub(crate) struct TargetPicture<'a> {
    pub(crate) bytes: &'a mut [u8],
    pub(crate) format: Format,
    /// What the encoder reads, in whole blocks; both numbers are even.
    pub(crate) size: (u32, u32),
    pub(crate) luma: PlanePlace,
    pub(crate) chroma: PlanePlace,
}

impl TargetPicture<'_> {
    /// Writes the picture and repeats its last column and row up to the size of the target.
    pub(crate) fn fill(&mut self, samples: Samples<'_>) -> Result<()> {
        const UNUSED_BITS: u32 = 6;
        match (samples, self.format) {
            (Samples::Shallow(frame), Format::Nv12) => self.write(frame, |sample| [sample]),
            (Samples::Deep(frame), Format::P010) => self.write(frame, |sample| (sample << UNUSED_BITS).to_le_bytes()),
            _ => Err(refused("samples of another depth than the encoder was opened for")),
        }
    }

    fn write<S: Copy, const SIZE: usize>(
        &mut self,
        frame: &Frame<S>,
        to_bytes: impl Fn(S) -> [u8; SIZE],
    ) -> Result<()> {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let [luma, blue, red] = &frame.planes;
        let columns = frame.width as usize;
        for y in 0..height {
            let samples = repeated(row_of(luma, columns, y)?, width);
            put(self.row::<SIZE>(self.luma, y, width)?, samples.map(&to_bytes));
        }
        let (columns, _) = Frame::chroma_size(frame.width, frame.height);
        for y in 0..height / 2 {
            let blue = repeated(row_of(blue, columns, y)?, width / 2);
            let red = repeated(row_of(red, columns, y)?, width / 2);
            let samples = blue.zip(red).flat_map(<[_; 2]>::from);
            put(self.row::<SIZE>(self.chroma, y, width)?, samples.map(&to_bytes));
        }
        Ok(())
    }

    fn row<const SIZE: usize>(&mut self, plane: PlanePlace, y: usize, count: usize) -> Result<&mut [[u8; SIZE]]> {
        let start = plane.offset + y * plane.pitch;
        let row = self.bytes.get_mut(start..start + count * SIZE);
        row.map(|row| row.as_chunks_mut().0)
            .ok_or_else(|| refused("the surface of the driver is smaller than the picture"))
    }
}

fn put<const SIZE: usize>(row: &mut [[u8; SIZE]], samples: impl Iterator<Item = [u8; SIZE]>) {
    for (place, sample) in row.iter_mut().zip(samples) {
        *place = sample;
    }
}

/// The last row stands for all that are missing.
fn row_of<S>(plane: &[S], columns: usize, y: usize) -> Result<&[S]> {
    let rows = plane.len().checked_div(columns).unwrap_or(0);
    let start = y.min(rows.saturating_sub(1)) * columns;
    let row = plane.get(start..start + columns).filter(|row| !row.is_empty());
    row.ok_or_else(|| refused("a picture without samples"))
}

fn repeated<S: Copy>(row: &[S], width: usize) -> impl Iterator<Item = S> {
    row.iter().chain(row.last().into_iter().cycle()).take(width).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame<S>(samples: impl Fn(u8) -> S) -> Frame<S> {
        let plane = |values: &[u8]| values.iter().map(|&value| samples(value)).collect();
        Frame {
            width: 3,
            height: 2,
            planes: [plane(&[1, 2, 3, 4, 5, 6]), plane(&[10, 11]), plane(&[20, 21])],
            full_range: false,
            color_codes: [2; 3],
            alpha: None,
        }
    }

    fn target(bytes: &mut [u8], format: Format) -> TargetPicture<'_> {
        let pitch = match format {
            Format::Nv12 => 5,
            Format::P010 => 10,
        };
        TargetPicture {
            bytes,
            format,
            size: (4, 4),
            luma: PlanePlace { offset: 0, pitch },
            chroma: PlanePlace {
                offset: 4 * pitch,
                pitch,
            },
        }
    }

    #[rustfmt::skip]
    const FILLED: [u8; 30] = [
        1, 2, 3, 3, 0,
        4, 5, 6, 6, 0,
        4, 5, 6, 6, 0,
        4, 5, 6, 6, 0,
        10, 20, 11, 21, 0,
        10, 20, 11, 21, 0,
    ];

    #[test]
    fn the_last_samples_are_repeated() {
        let mut bytes = [0; 30];
        let frame = frame(|value| value);
        target(&mut bytes, Format::Nv12).fill(Samples::Shallow(&frame)).unwrap();
        assert_eq!(bytes, FILLED);
    }

    #[test]
    fn deep_samples_go_to_the_upper_bits() {
        let mut bytes = [0; 60];
        let frame = frame(u16::from);
        target(&mut bytes, Format::P010).fill(Samples::Deep(&frame)).unwrap();
        let samples: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        assert_eq!(samples, FILLED.map(|value| u16::from(value) << 6));
    }

    #[test]
    fn small_surfaces_and_other_depths_are_refused() {
        let mut bytes = [0; 28];
        let shallow = frame(|value| value);
        target(&mut bytes, Format::Nv12)
            .fill(Samples::Shallow(&shallow))
            .unwrap_err();
        let mut bytes = [0; 60];
        target(&mut bytes, Format::P010)
            .fill(Samples::Shallow(&shallow))
            .unwrap_err();
    }
}
