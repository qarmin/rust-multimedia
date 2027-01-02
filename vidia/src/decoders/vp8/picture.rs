//! Pictures and prediction, RFC 6386 sections 12 and 18.

use super::{
    interpolation::interpolate,
    modes::{BlockMode, LumaMode, Macroblock, Vector},
    residual::{LUMA_BLOCKS, Residual, add_inverse_dct},
    tables::{BILINEAR, SIX_TAP, TAPS},
};

/// Samples assumed above and to the left of the picture.
const ABOVE_PICTURE: u8 = 127;
const LEFT_OF_PICTURE: u8 = 129;
pub(super) const LUMA_SIZE: usize = 16;

/// Samples of whole macroblocks.
#[derive(Clone, Default)]
pub struct Plane {
    pub samples: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

impl Plane {
    fn new(width: usize, height: usize) -> Self {
        Self {
            samples: vec![0; width * height],
            width,
            height,
        }
    }
}

#[derive(Clone, Default)]
pub struct Picture {
    pub planes: [Plane; 3],
    /// Whether the data tells what each macroblock shows, where a decoder only checks.
    pub known: Vec<bool>,
}

impl Picture {
    pub(super) fn new(columns: usize, rows: usize) -> Self {
        let chroma = Plane::new(columns * LUMA_SIZE / 2, rows * LUMA_SIZE / 2);
        Self {
            planes: [
                Plane::new(columns * LUMA_SIZE, rows * LUMA_SIZE),
                chroma.clone(),
                chroma,
            ],
            known: Vec::new(),
        }
    }
}

/// How the frame interpolates between samples.
#[derive(Clone, Copy)]
pub(super) struct Interpolation {
    filters: &'static [[i16; TAPS]; 8],
    whole_chroma: bool,
}

impl Interpolation {
    pub(super) const fn of_version(version: u8) -> Self {
        Self {
            filters: if version == 0 { &SIX_TAP } else { &BILINEAR },
            whole_chroma: version == 3,
        }
    }
}

/// Predicts an intra macroblock from the not yet filtered samples around it and adds the residual.
pub(super) fn reconstruct_intra(
    picture: &mut Picture,
    block: &Macroblock,
    residual: &Residual,
    column: usize,
    row: usize,
) {
    let [luma, chroma @ ..] = &mut picture.planes;
    if block.luma == LumaMode::Blocks {
        predict_blocks(luma, block, residual, column, row);
    } else {
        predict_whole(luma, block.luma, LUMA_SIZE, column, row);
        add_residual(luma, residual, 0..LUMA_BLOCKS, 4, column * LUMA_SIZE, row * LUMA_SIZE);
    }
    for (index, plane) in chroma.iter_mut().enumerate() {
        predict_whole(plane, block.chroma, LUMA_SIZE / 2, column, row);
        add_chroma_residual(plane, residual, index, column, row);
    }
}

fn add_chroma_residual(plane: &mut Plane, residual: &Residual, index: usize, column: usize, row: usize) {
    let first = LUMA_BLOCKS + index * 4;
    add_residual(
        plane,
        residual,
        first..first + 4,
        2,
        column * LUMA_SIZE / 2,
        row * LUMA_SIZE / 2,
    );
}

fn add_residual(
    plane: &mut Plane,
    residual: &Residual,
    blocks: std::ops::Range<usize>,
    per_row: usize,
    x: usize,
    y: usize,
) {
    let first = blocks.start;
    for index in blocks.filter(|&index| residual.is_coded[index]) {
        let (column, row) = ((index - first) % per_row, (index - first) / per_row);
        let offset = (y + row * 4) * plane.width + x + column * 4;
        add_inverse_dct(&residual.blocks[index], &mut plane.samples, offset, plane.width);
    }
}

/// Row above, column to the left and the sample between them.
fn edges<const N: usize>(plane: &Plane, x: usize, y: usize) -> ([u8; N], [u8; N], u8) {
    let mut above = [ABOVE_PICTURE; N];
    let mut left = [LEFT_OF_PICTURE; N];
    if y > 0 {
        let start = (y - 1) * plane.width + x;
        above.copy_from_slice(&plane.samples[start..start + N]);
    }
    if x > 0 {
        for (index, sample) in left.iter_mut().enumerate() {
            *sample = plane.samples[(y + index) * plane.width + x - 1];
        }
    }
    let corner = match (x, y) {
        (_, 0) => ABOVE_PICTURE,
        (0, _) => LEFT_OF_PICTURE,
        _ => plane.samples[(y - 1) * plane.width + x - 1],
    };
    (above, left, corner)
}

fn predict_whole(plane: &mut Plane, mode: LumaMode, size: usize, column: usize, row: usize) {
    if size == LUMA_SIZE {
        predict_square::<LUMA_SIZE>(plane, mode, column, row);
    } else {
        predict_square::<{ LUMA_SIZE / 2 }>(plane, mode, column, row);
    }
}

fn predict_square<const N: usize>(plane: &mut Plane, mode: LumaMode, column: usize, row: usize) {
    const EMPTY_DC: u8 = 128;
    let (x, y) = (column * N, row * N);
    let (above, left, corner) = edges::<N>(plane, x, y);
    let sum = |samples: &[u8; N]| samples.iter().map(|&sample| u32::from(sample)).sum::<u32>();
    let dc = match (y > 0, x > 0) {
        (false, false) => EMPTY_DC,
        (true, true) => ((sum(&above) + sum(&left) + N as u32) / (2 * N as u32)) as u8,
        (has_above, _) => ((sum(if has_above { &above } else { &left }) + N as u32 / 2) / N as u32) as u8,
    };
    for (index, left) in left.into_iter().enumerate() {
        let start = (y + index) * plane.width + x;
        let target = &mut plane.samples[start..start + N];
        match mode {
            LumaMode::Dc | LumaMode::Blocks => target.fill(dc),
            LumaMode::Vertical => target.copy_from_slice(&above),
            LumaMode::Horizontal => target.fill(left),
            LumaMode::TrueMotion => {
                let difference = i32::from(left) - i32::from(corner);
                for (sample, above) in target.iter_mut().zip(above) {
                    *sample = (i32::from(above) + difference).clamp(0, 255) as u8;
                }
            }
        }
    }
}

fn predict_blocks(plane: &mut Plane, block: &Macroblock, residual: &Residual, column: usize, row: usize) {
    let (x, y) = (column * LUMA_SIZE, row * LUMA_SIZE);
    // the blocks on the right edge all use the samples above the next macroblock
    let mut above_right = [ABOVE_PICTURE; 4];
    if y > 0 {
        let start = (y - 1) * plane.width + x + LUMA_SIZE;
        if x + LUMA_SIZE < plane.width {
            above_right.copy_from_slice(&plane.samples[start..start + 4]);
        } else {
            above_right = [plane.samples[start - 1]; 4];
        }
    }
    for (index, &mode) in block.blocks.iter().enumerate() {
        let (block_x, block_y) = (x + index % 4 * 4, y + index / 4 * 4);
        let (above, left, corner) = edges::<4>(plane, block_x, block_y);
        let following = if index % 4 == 3 {
            above_right
        } else if block_y == 0 {
            [ABOVE_PICTURE; 4]
        } else {
            let start = (block_y - 1) * plane.width + block_x + 4;
            std::array::from_fn(|index| plane.samples[start + index])
        };
        let predicted = predict_block(mode, above, following, left, corner);
        let offset = block_y * plane.width + block_x;
        for (row, samples) in predicted.iter().enumerate() {
            let start = offset + row * plane.width;
            plane.samples[start..start + 4].copy_from_slice(samples);
        }
        if residual.is_coded[index] {
            add_inverse_dct(&residual.blocks[index], &mut plane.samples, offset, plane.width);
        }
    }
}

/// A block of 4x4 samples from those around it; `following` are the four behind `above`.
pub fn predict_block(mode: BlockMode, above: [u8; 4], following: [u8; 4], left: [u8; 4], corner: u8) -> [[u8; 4]; 4] {
    // from the bottom of the left column over the corner to the end of the row above
    let mut edge = [0; 13];
    for (index, sample) in edge.iter_mut().enumerate() {
        *sample = u32::from(match index {
            0..=3 => left[3 - index],
            4 => corner,
            5..=8 => above[index - 5],
            _ => following[index - 9],
        });
    }
    let pair = |at: usize| ((edge[at] + edge[at + 1] + 1) >> 1) as u8;
    // weighted 1:2:1 around `at`
    let triple = |at: usize| ((edge[at - 1] + 2 * edge[at] + edge[at + 1] + 2) >> 2) as u8;
    // the last sample of an edge counts twice at its end
    let ending = |before: usize, last: usize| ((edge[before] + 3 * edge[last] + 2) >> 2) as u8;
    let table =
        |cell: &dyn Fn(usize, usize) -> u8| std::array::from_fn(|row| std::array::from_fn(|column| cell(row, column)));
    match mode {
        BlockMode::Dc => {
            let sum: u32 = above.iter().chain(&left).map(|&sample| u32::from(sample)).sum();
            [[((sum + 4) >> 3) as u8; 4]; 4]
        }
        BlockMode::TrueMotion => table(&|row, column| {
            (i32::from(left[row]) + i32::from(above[column]) - i32::from(corner)).clamp(0, 255) as u8
        }),
        BlockMode::Vertical => table(&|_, column| triple(5 + column)),
        BlockMode::Horizontal => table(&|row, _| if row == 3 { ending(1, 0) } else { triple(3 - row) }),
        BlockMode::DownLeft => table(&|row, column| match row + column {
            6 => ending(11, 12),
            sum => triple(6 + sum),
        }),
        BlockMode::DownRight => table(&|row, column| triple(4 + column - row)),
        BlockMode::VerticalRight => table(&|row, column| match (row, column) {
            (3, 0) => triple(2),
            (2, 0) => triple(3),
            (1 | 3, _) => triple(4 + column - row / 2),
            _ => pair(4 + column - row / 2),
        }),
        BlockMode::VerticalLeft => table(&|row, column| match (row, column) {
            (2, 3) => triple(10),
            (3, 3) => triple(11),
            (0 | 2, _) => pair(5 + column + row / 2),
            _ => triple(6 + column + row / 2),
        }),
        BlockMode::HorizontalDown => table(&|row, column| match (row, column) {
            (_, 0) => pair(3 - row),
            (_, 1) => triple(4 - row),
            (0, _) => triple(3 + column),
            (_, 2) => pair(4 - row),
            _ => triple(5 - row),
        }),
        BlockMode::HorizontalUp => table(&|row, column| match 2 * row + column {
            sum @ (0 | 2 | 4) => pair(2 - sum / 2),
            sum @ (1 | 3) => triple(2 - sum / 2),
            5 => ending(1, 0),
            _ => left[3],
        }),
    }
}

/// Predicts a macroblock from a reference picture and adds the residual.
pub(super) fn reconstruct_inter(
    picture: &mut Picture,
    reference: &Picture,
    block: &Macroblock,
    residual: &Residual,
    interpolation: Interpolation,
    column: usize,
    row: usize,
) {
    let (x, y) = (column * LUMA_SIZE, row * LUMA_SIZE);
    let filters = interpolation.filters;
    let [luma, chroma @ ..] = &mut picture.planes;
    let [luma_reference, chroma_references @ ..] = &reference.planes;
    if block.is_split {
        for (index, &vector) in block.vectors.iter().enumerate() {
            let (block_x, block_y) = (x + index % 4 * 4, y + index / 4 * 4);
            interpolate::<4>(luma, luma_reference, filters, vector, block_x, block_y);
        }
    } else {
        interpolate::<LUMA_SIZE>(luma, luma_reference, filters, block.vectors[0], x, y);
    }
    add_residual(luma, residual, 0..LUMA_BLOCKS, 4, x, y);
    for (index, (plane, reference)) in chroma.iter_mut().zip(chroma_references).enumerate() {
        if block.is_split {
            for part in 0..4 {
                let (part_column, part_row) = (part % 2, part / 2);
                let first = part_row * 8 + part_column * 2;
                let vectors = [first, first + 1, first + 4, first + 5].map(|index| block.vectors[index]);
                let vector = average_vector(vectors, interpolation.whole_chroma);
                let (part_x, part_y) = (x / 2 + part_column * 4, y / 2 + part_row * 4);
                interpolate::<4>(plane, reference, filters, vector, part_x, part_y);
            }
        } else {
            let vector = halved_vector(block.vectors[0], interpolation.whole_chroma);
            interpolate::<{ LUMA_SIZE / 2 }>(plane, reference, filters, vector, x / 2, y / 2);
        }
        add_chroma_residual(plane, residual, index, column, row);
    }
}

const WHOLE_SAMPLES: i32 = !7;

fn chroma_vector(row: i32, column: i32, whole: bool) -> Vector {
    let mask = if whole { WHOLE_SAMPLES } else { !0 };
    Vector {
        row: (row & mask) as i16,
        column: (column & mask) as i16,
    }
}

/// Rounded away from zero.
fn halved_vector(vector: Vector, whole: bool) -> Vector {
    let half = |value: i16| i32::midpoint(i32::from(value), if value < 0 { -1 } else { 1 });
    chroma_vector(half(vector.row), half(vector.column), whole)
}

fn average_vector(vectors: [Vector; 4], whole: bool) -> Vector {
    let average = |component: fn(&Vector) -> i16| {
        let sum: i32 = vectors.iter().map(|vector| i32::from(component(vector))).sum();
        (sum + if sum < 0 { -4 } else { 4 }) / 8
    };
    chroma_vector(average(|vector| vector.row), average(|vector| vector.column), whole)
}
