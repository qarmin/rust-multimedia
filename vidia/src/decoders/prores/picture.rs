//! Slices of one frame or field, SMPTE RDD 36, sections 5.3 and 7.

use std::iter;

use super::{
    codes::COEFFICIENTS,
    header::{Alpha, Fields, FrameHeader, PictureData},
    slice::{Band, Place, decode_slice},
};
use crate::decoders::common::{interrupt, parallel};

pub(super) const MACROBLOCK: usize = 16;
const SIZES: &str = "sizes of ProRes slices";

/// Position in the block in the order of the scan, by the position in the stream.
pub(super) type Scan = [u8; COEFFICIENTS];

/// The scan of figures 4 and 5: the place in the stream of every coefficient, row by row.
pub(super) static PROGRESSIVE: Scan = invert([
    0, 1, 4, 5, 16, 17, 21, 22, //
    2, 3, 6, 7, 18, 20, 23, 28, //
    8, 9, 12, 13, 19, 24, 27, 29, //
    10, 11, 14, 15, 25, 26, 30, 31, //
    32, 33, 37, 38, 45, 46, 53, 54, //
    34, 36, 39, 44, 47, 52, 55, 60, //
    35, 40, 43, 48, 51, 56, 59, 61, //
    41, 42, 49, 50, 57, 58, 62, 63, //
]);
pub(super) static INTERLACED: Scan = invert([
    0, 2, 8, 10, 32, 34, 35, 41, //
    1, 3, 9, 11, 33, 36, 40, 42, //
    4, 6, 12, 14, 37, 39, 43, 49, //
    5, 7, 13, 15, 38, 44, 48, 50, //
    16, 18, 19, 25, 45, 47, 51, 57, //
    17, 20, 24, 26, 46, 52, 56, 58, //
    21, 23, 27, 30, 53, 55, 59, 62, //
    22, 28, 29, 31, 54, 60, 61, 63, //
]);

const fn invert(places: Scan) -> Scan {
    let mut scan = [0; COEFFICIENTS];
    let mut position = 0;
    while position < COEFFICIENTS {
        scan[places[position] as usize] = position as u8;
        position += 1;
    }
    scan
}

/// Samples of a frame.
pub(super) struct Planes {
    pub(super) samples: [Vec<u16>; 3],
    pub(super) alpha: Option<Vec<u16>>,
    widths: [usize; 3],
    bits: u32,
}

impl Planes {
    pub(super) fn new(header: &FrameHeader, bits: u32, has_samples: bool) -> Self {
        let chroma = header.chroma.plane_size(header.size.0, header.size.1);
        let sizes = [header.size, chroma, chroma];
        let has_alpha = has_samples && header.alpha != Alpha::None;
        Self {
            // lost slices hide what is below them
            alpha: has_alpha.then(|| vec![(1 << bits) - 1; header.size.0 as usize * header.size.1 as usize]),
            // lost slices stay gray
            samples: sizes.map(|(width, height)| {
                let count = if has_samples {
                    width as usize * height as usize
                } else {
                    0
                };
                vec![1 << (bits - 1); count]
            }),
            widths: sizes.map(|(width, _)| width as usize),
            bits,
        }
    }

    /// Cuts the planes into parts of `rows` rows; no chroma format has fewer rows than luma.
    fn bands(&mut self, rows: usize) -> impl Iterator<Item = Band<'_>> {
        let (widths, bits) = (self.widths, self.bits);
        let alpha = self.alpha.as_deref_mut().unwrap_or_default();
        let alpha = alpha
            .chunks_mut(widths[0] * rows)
            .chain(iter::repeat_with(Default::default));
        let [luma, blue, red] = &mut self.samples;
        let [luma, blue, red] = [(luma, widths[0]), (blue, widths[1]), (red, widths[2])]
            .map(|(plane, width)| plane.chunks_mut(width * rows));
        let parts = luma.zip(blue).zip(red).map(|((luma, blue), red)| [luma, blue, red]);
        // a picture that is only checked has no samples
        parts
            .chain(iter::repeat_with(Default::default))
            .zip(alpha)
            .map(move |(planes, alpha)| Band {
                planes,
                alpha,
                widths,
                bits,
            })
    }
}

/// Decodes one frame or field. An error tells the first fault and where in the picture it is; other slices are decoded
/// all the same.
pub(super) fn decode(
    header: &FrameHeader,
    picture: &PictureData<'_>,
    is_bottom: bool,
    planes: &mut Planes,
    threads: usize,
) -> Result<(), (&'static str, usize)> {
    let is_interlaced = header.fields != Fields::Progressive;
    let height = header.size.1 as usize;
    let height = match (is_interlaced, is_bottom) {
        (false, _) => height,
        (true, false) => height.div_ceil(2),
        (true, true) => height / 2,
    };
    let columns = (header.size.0 as usize).div_ceil(MACROBLOCK);
    let slice_sizes = divide(columns, picture.slice_size);
    let count = height.div_ceil(MACROBLOCK) * slice_sizes.len();
    let (table, mut rest) = picture.content.split_at_checked(2 * count).ok_or((SIZES, 0))?;
    let step = 1 + usize::from(is_interlaced);
    let mut cut = Ok(());
    let mut jobs = Vec::new();
    let rows = table.as_chunks::<2>().0.chunks(slice_sizes.len());
    'rows: for (row, (sizes, band)) in rows.zip(planes.bands(MACROBLOCK * step)).enumerate() {
        let mut slices = Vec::with_capacity(sizes.len());
        for size in sizes {
            let at = picture.content.len() - rest.len();
            let Some((data, following)) = rest.split_at_checked(usize::from(u16::from_be_bytes(*size))) else {
                cut = Err((SIZES, at));
                jobs.push((row, slices, band));
                break 'rows;
            };
            rest = following;
            slices.push((at, data));
        }
        jobs.push((row, slices, band));
    }
    let results = parallel::map(threads, jobs, |(row, slices, mut band)| {
        let mut result = Ok(());
        if interrupt::requested() {
            return result;
        }
        let mut column = 0;
        for ((at, data), &size) in slices.into_iter().zip(&slice_sizes) {
            let place = Place {
                column,
                size,
                first_row: usize::from(is_bottom),
                step,
                visible_rows: (height - row * MACROBLOCK).min(MACROBLOCK),
            };
            column += size;
            result = result.and(decode_slice(header, data, &place, &mut band).map_err(|what| (what, at)));
        }
        result
    });
    results.into_iter().fold(cut, Result::and)
}

/// Macroblocks of the slices of a row.
fn divide(columns: usize, largest: usize) -> Vec<usize> {
    let mut sizes = vec![largest; columns / largest];
    let mut size = largest / 2;
    while size > 0 {
        if columns & size != 0 {
            sizes.push(size);
        }
        size /= 2;
    }
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_divided_into_slices() {
        assert_eq!(divide(45, 8), [8, 8, 8, 8, 8, 4, 1]);
        assert_eq!(divide(2, 8), [2]);
        assert_eq!(divide(3, 1), [1, 1, 1]);
    }
}
