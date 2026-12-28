//! Prediction of `WMV2` where vectors may point to quarters of a sample beside each other: filters with four taps give the
//! halves, and means the quarters between those and their neighbours.

use super::super::{compensation::whole_to_chroma, motion::Vector};
use crate::decoders::common::blocks::picture::{
    HalfSamples, Lines, MACROBLOCK, PATCH, Plane, Target, fetch, predict_half,
};

/// Samples that the filter needs in front of a block, and all that it needs around it.
const BEFORE: usize = 1;
const AROUND: usize = 3;
const ROWS: usize = MACROBLOCK + AROUND;

type Row = [u8; MACROBLOCK];

#[inline]
fn between(samples: [&[u8]; 4]) -> Row {
    let [a, b, c, d] = samples.map(|samples| samples.first_chunk::<MACROBLOCK>().copied().unwrap_or_default());
    std::array::from_fn(|x| {
        let [a, b, c, d] = [a[x], b[x], c[x], d[x]].map(i16::from);
        ((9 * (b + c) - a - d + 8) >> 4).clamp(0, 255) as u8
    })
}

fn mean(a: &Row, b: &Row) -> Row {
    std::array::from_fn(|x| u8::midpoint(a[x], b[x]) + ((a[x] ^ b[x]) & 1))
}

/// Predicts the macroblock at (`column`, `row`). The vector counts halves of a sample, `is_shifted` tells of another
/// quarter to the right.
pub(super) fn predict(
    planes: &[Plane; 3],
    vector: Vector,
    is_shifted: bool,
    round_down: bool,
    (column, row): (usize, usize),
    [out, out_chroma @ ..]: &mut [Plane; 3],
) {
    let [luma, chroma @ ..] = planes;
    const HALF: usize = MACROBLOCK / 2;
    let chroma_vector = vector.map(whole_to_chroma);
    for (plane, out) in chroma.iter().zip(out_chroma) {
        let (x, y) = (column * HALF, row * HALF);
        let block = HalfSamples {
            position: (x as i32 + (chroma_vector[0] >> 1), y as i32 + (chroma_vector[1] >> 1)),
            fractions: (chroma_vector[0] & 1 != 0, chroma_vector[1] & 1 != 0),
            size: (HALF, HALF),
            round_down,
        };
        let mut target = Target {
            stride: out.width,
            samples: &mut out.samples[y * out.width + x..],
            averages: false,
        };
        predict_half(plane, Lines::Frame, &block, &mut target);
    }

    let (x, y) = (column * MACROBLOCK, row * MACROBLOCK);
    let corner = (
        x as i32 + (vector[0] >> 1) - BEFORE as i32,
        y as i32 + (vector[1] >> 1) - BEFORE as i32,
    );
    let mut patch = [[0; PATCH]; PATCH];
    fetch(luma, Lines::Frame, corner, (ROWS, ROWS), &mut patch);
    let (is_beside, is_below) = (vector[0] & 1 != 0, vector[1] & 1 != 0);
    let stride = out.width;
    let lines = out.samples[y * stride + x..].chunks_mut(stride).take(MACROBLOCK);
    if !is_beside && !is_below {
        for (line, row) in lines.zip(&patch[BEFORE..]) {
            line[..MACROBLOCK].copy_from_slice(&row[BEFORE..][..MACROBLOCK]);
        }
        return;
    }
    // the samples in the middle between two columns, if they count
    let needs_middle = is_beside || is_shifted;
    let mut middle = [[0; MACROBLOCK]; ROWS];
    if needs_middle {
        for (middle, row) in middle.iter_mut().zip(&patch) {
            *middle = between([0, 1, 2, 3].map(|tap| &row[tap..]));
        }
    }
    // those of the nearest column
    let nearest = BEFORE + usize::from(is_beside && is_shifted);
    let needs_nearest = !is_beside || is_shifted;
    for (index, line) in lines.enumerate() {
        let whole = |row: usize| &patch[row][nearest..];
        let (middle, column) = if is_below {
            let rows = [index, index + 1, index + 2, index + 3];
            (between(rows.map(|row| &middle[row][..])), between(rows.map(whole)))
        } else {
            let row = index + BEFORE;
            (middle[row], whole(row).first_chunk().copied().unwrap_or_default())
        };
        let samples = match (needs_middle, needs_nearest) {
            (true, true) => mean(&middle, &column),
            (true, false) => middle,
            _ => column,
        };
        line[..MACROBLOCK].copy_from_slice(&samples);
    }
}
