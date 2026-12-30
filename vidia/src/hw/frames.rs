//! From the memory of a driver to a [`Frame`].

use crate::{
    decoders::common::{
        accelerated::{Field, ShownPicture},
        error::Result,
        media::{Chroma, Frame, Plane},
    },
    hw::decoder::refused,
};

/// How samples lie in memory. Both formats have a plane of luma and one with Cb and Cr in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    /// 8 bits.
    Nv12,
    /// 10 bits in the upper part of 16.
    P010,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PlanePlace {
    pub(crate) offset: usize,
    /// Bytes from one row to the next.
    pub(crate) pitch: usize,
}

/// A decoded picture as the driver shows it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MappedPicture<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) format: Format,
    pub(crate) luma: PlanePlace,
    pub(crate) chroma: PlanePlace,
}

impl Format {
    /// Of a picture with 4:2:0 samples.
    pub(crate) fn of_depth(bit_depth: u8) -> Result<Self> {
        match bit_depth {
            8 => Ok(Self::Nv12),
            10 => Ok(Self::P010),
            _ => Err(refused(format_args!("samples of {bit_depth} bits"))),
        }
    }

    const fn sample_size(self) -> usize {
        match self {
            Self::Nv12 => 1,
            Self::P010 => 2,
        }
    }
}

impl MappedPicture<'_> {
    /// Copies the part that is shown.
    pub(crate) fn shown_part(&self, shown: &ShownPicture) -> Result<Frame> {
        let shape = &shown.shape;
        if shape.chroma != Chroma::Yuv420 || Format::of_depth(shape.bit_depth)? != self.format {
            return Err(refused("the driver decodes to another format than that of the stream"));
        }
        let planes = match self.format {
            Format::Nv12 => self.planes::<1, u8>(shown, |[sample]| sample)?.map(Plane::U8),
            Format::P010 => {
                const UNUSED_BITS: u32 = 6;
                self.planes::<2, u16>(shown, |bytes| u16::from_le_bytes(bytes) >> UNUSED_BITS)?
                    .map(Plane::U16)
            }
        };
        Ok(Frame {
            width: shape.width,
            height: shape.height,
            chroma: shape.chroma,
            bit_depth: shape.bit_depth,
            color: shape.color,
            pixel_aspect: shape.pixel_aspect,
            pts: shown.pts,
            damaged: shown.damaged,
            lost_blocks: None,
            planes,
            alpha: None,
        })
    }

    fn planes<const SIZE: usize, S>(
        &self,
        shown: &ShownPicture,
        sample: impl Fn([u8; SIZE]) -> S,
    ) -> Result<[Vec<S>; 3]> {
        const CHROMA_STEP: u32 = 2;
        let shape = &shown.shape;
        let (width, height) = (shape.width as usize, shape.height as usize);
        let mut luma = Vec::with_capacity(width * height);
        for y in rows(shape.top, shape.height, shown.only) {
            let row = self.row(self.luma, y, shape.left as usize, width)?;
            luma.extend(row.as_chunks::<SIZE>().0.iter().map(|&bytes| sample(bytes)));
        }
        let (columns, lines) = shape.chroma.plane_size(shape.width, shape.height);
        let size = columns as usize * lines as usize;
        let (mut blue, mut red) = (Vec::with_capacity(size), Vec::with_capacity(size));
        for y in rows(shape.top / CHROMA_STEP, lines, shown.only) {
            let first = (shape.left / CHROMA_STEP * CHROMA_STEP) as usize;
            let row = self.row(self.chroma, y, first, columns as usize * 2)?;
            for pair in row.as_chunks::<SIZE>().0.as_chunks::<2>().0 {
                let [cb, cr] = *pair;
                blue.push(sample(cb));
                red.push(sample(cr));
            }
        }
        Ok([luma, blue, red])
    }

    /// A copy, because the memory of a driver is often not cached, so that single bytes of it are slow to read.
    fn row(&self, plane: PlanePlace, y: usize, first: usize, count: usize) -> Result<Vec<u8>> {
        let size = self.format.sample_size();
        let start = plane.offset + y * plane.pitch + first * size;
        let row = self.bytes.get(start..start + count * size);
        row.map(<[u8]>::to_vec)
            .ok_or_else(|| refused("the picture of the driver is smaller than that of the stream"))
    }
}

/// Rows of a plane to show. Those of a field that never came show the other one.
fn rows(first: u32, count: u32, only: Option<Field>) -> impl Iterator<Item = usize> {
    (first..first + count).map(move |y| {
        let y = match only {
            None => y,
            Some(Field::Top) => y & !1,
            Some(Field::Bottom) => y | 1,
        };
        y as usize
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::{accelerated::FrameShape, media::ColorInfo};

    fn shown(bit_depth: u8, only: Option<Field>) -> ShownPicture {
        ShownPicture {
            surface: 1,
            shape: FrameShape {
                left: 2,
                top: 2,
                width: 3,
                height: 2,
                chroma: Chroma::Yuv420,
                bit_depth,
                color: ColorInfo::default(),
                pixel_aspect: None,
            },
            pts: Some(5),
            damaged: false,
            only,
        }
    }

    /// 6x4 samples with rows of 8, each sample its row and column; chroma rows begin with 10 and 11.
    fn narrow() -> Vec<u8> {
        let sample = |row: usize, column: usize| (row * 10 + column) as u8;
        let luma = (0..4).flat_map(|row| (0..8).map(move |column| sample(row, column)));
        let chroma = (0..2).flat_map(|row| (0..8).map(move |column| sample(row + 10, column)));
        luma.chain(chroma).collect()
    }

    fn picture(bytes: &[u8], format: Format) -> MappedPicture<'_> {
        let pitch = 8 * format.sample_size();
        MappedPicture {
            bytes,
            format,
            luma: PlanePlace { offset: 0, pitch },
            chroma: PlanePlace {
                offset: 4 * pitch,
                pitch,
            },
        }
    }

    #[test]
    fn the_shown_part_is_cut_out() {
        let bytes = narrow();
        let frame = picture(&bytes, Format::Nv12).shown_part(&shown(8, None)).unwrap();
        assert_eq!((frame.width, frame.height, frame.pts), (3, 2, Some(5)));
        let expected = [
            Plane::U8(vec![22, 23, 24, 32, 33, 34]),
            Plane::U8(vec![112, 114]),
            Plane::U8(vec![113, 115]),
        ];
        assert_eq!(frame.planes, expected);
    }

    #[test]
    fn deep_samples_lose_their_empty_bits() {
        let bytes: Vec<u8> = narrow()
            .into_iter()
            .flat_map(|sample| (u16::from(sample) << 6).to_le_bytes())
            .collect();
        let frame = picture(&bytes, Format::P010).shown_part(&shown(10, None)).unwrap();
        assert_eq!(frame.planes[0], Plane::U16(vec![22, 23, 24, 32, 33, 34]));
        assert_eq!(frame.planes[2], Plane::U16(vec![113, 115]));
    }

    #[test]
    fn a_single_field_fills_the_frame() {
        let bytes = narrow();
        let picture = picture(&bytes, Format::Nv12);
        let planes = |only| picture.shown_part(&shown(8, Some(only))).unwrap().planes;
        assert_eq!(planes(Field::Top)[0], Plane::U8(vec![22, 23, 24, 22, 23, 24]));
        assert_eq!(planes(Field::Bottom)[0], Plane::U8(vec![32, 33, 34, 32, 33, 34]));
    }

    #[test]
    fn too_small_pictures_and_other_formats_are_refused() {
        let bytes = narrow();
        let picture_of = |length: usize| picture(&bytes[..length], Format::Nv12).shown_part(&shown(8, None));
        picture_of(48).unwrap();
        picture_of(40).unwrap_err();
        picture(&bytes, Format::Nv12).shown_part(&shown(10, None)).unwrap_err();
    }
}
