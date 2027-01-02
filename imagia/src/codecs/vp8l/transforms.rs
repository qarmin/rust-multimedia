//! The transforms that are undone on the coded pixels, a row at a time.

#[cfg(target_arch = "x86_64")]
use super::transforms_avx2 as avx2;
use crate::prelude::*;

pub(super) const OPAQUE: u32 = 0xFF00_0000;

pub(super) enum Transform {
    /// The mode is in the second byte of each tile.
    Predictor {
        bits: u32,
        tiles: Vec<u32>,
    },
    /// The factors are in the lower three bytes of each tile.
    CrossColor {
        bits: u32,
        tiles: Vec<u32>,
    },
    SubtractGreen,
    /// A pixel holds the indices of `1 << bits` pixels.
    ColorIndexing {
        table: Box<[u32; 256]>,
        bits: u32,
    },
}

struct Stage {
    transform: Transform,
    /// Pixels of a row after it.
    width: usize,
    /// The row above after this stage and the first pixel of the current one, for [`Transform::Predictor`].
    above: Vec<u32>,
}

/// All transforms of a picture in the order of their undoing.
pub(super) struct Transforms {
    stages: Vec<Stage>,
    row: Vec<u32>,
    indices: Vec<u32>,
    next_row: usize,
}

impl Transforms {
    /// For `transforms` in the order of the file, each with the width of the rows before it was applied.
    pub(super) fn new(transforms: Vec<(Transform, usize)>) -> Self {
        let widest = transforms.first().map_or(0, |(_, width)| *width);
        let stages = transforms
            .into_iter()
            .rev()
            .map(|(transform, width)| {
                let above = if matches!(transform, Transform::Predictor { .. }) {
                    vec![0; width + 1]
                } else {
                    Vec::new()
                };
                Stage {
                    transform,
                    width,
                    above,
                }
            })
            .collect();
        Self {
            stages,
            row: vec![0; widest],
            indices: Vec::new(),
            next_row: 0,
        }
    }

    /// The colours of the next row with the given coded pixels.
    pub(super) fn undo<'a>(&'a mut self, coded: &'a [u32]) -> &'a [u32] {
        if self.stages.is_empty() {
            return coded;
        }
        self.row[..coded.len()].copy_from_slice(coded);
        let mut width = coded.len();
        let y = self.next_row;
        self.next_row += 1;
        for stage in &mut self.stages {
            let row = &mut self.row[..width];
            match &stage.transform {
                Transform::SubtractGreen => add_green(row),
                Transform::CrossColor { bits, tiles } => {
                    add_cross_color(row, tile_row(tiles, *bits, stage.width, y), *bits);
                }
                Transform::Predictor { bits, tiles } => {
                    predict_row(
                        row,
                        &mut stage.above,
                        tile_row(tiles, *bits, stage.width, y),
                        *bits,
                        y == 0,
                    );
                }
                Transform::ColorIndexing { table, bits } => {
                    self.indices.clear();
                    self.indices.extend_from_slice(row);
                    look_up(&mut self.row[..stage.width], &self.indices, table, *bits);
                }
            }
            width = stage.width;
        }
        &self.row[..width]
    }
}

/// The tiles that row `y` goes through.
fn tile_row(tiles: &[u32], bits: u32, width: usize, y: usize) -> &[u32] {
    let per_row = width.div_ceil(1 << bits);
    &tiles[(y >> bits) * per_row..][..per_row]
}

/// Runs the AVX2 version of a function when the processor has it.
macro_rules! try_avx2 {
    ($name:ident($($arg:expr),*)) => {
        #[cfg(target_arch = "x86_64")]
        if crate::cpu::cpu_has!("avx2") {
            // SAFETY: AVX2 was detected on this processor.
            return unsafe { avx2::$name($($arg),*) };
        }
    };
}

fn look_up(row: &mut [u32], indices: &[u32], table: &[u32; 256], bits: u32) {
    match bits {
        0 => {
            for (out, pixel) in row.iter_mut().zip(indices) {
                *out = table[usize::from((pixel >> 8) as u8)];
            }
        }
        1 => look_up_packed::<2>(row, indices, table),
        2 => look_up_packed::<4>(row, indices, table),
        _ => look_up_packed::<8>(row, indices, table),
    }
}

fn look_up_packed<const PER_BYTE: usize>(row: &mut [u32], indices: &[u32], table: &[u32; 256]) {
    let bits = u8::BITS as usize / PER_BYTE;
    let colors = |packed: u32| -> [u32; PER_BYTE] {
        core::array::from_fn(|i| table[(packed >> (8 + i * bits)) as usize & ((1 << bits) - 1)])
    };
    let (whole, rest) = row.as_chunks_mut::<PER_BYTE>();
    for (out, &packed) in whole.iter_mut().zip(indices) {
        *out = colors(packed);
    }
    if let Some(&packed) = indices.get(whole.len()) {
        rest.copy_from_slice(&colors(packed)[..rest.len()]);
    }
}

fn add_green(row: &mut [u32]) {
    try_avx2!(add_green(row));
    add_green_portable(row);
}

pub(super) fn add_green_portable(row: &mut [u32]) {
    for pixel in row {
        let green = *pixel >> 8 & 255;
        *pixel = add_pixels(*pixel, green << 16 | green);
    }
}

/// The factors of a tile of [`Transform::CrossColor`].
#[derive(Clone, Copy)]
pub(super) struct Factors {
    pub(super) green_to_red: i8,
    pub(super) green_to_blue: i8,
    pub(super) red_to_blue: i8,
}

impl Factors {
    pub(super) const fn of(tile: u32) -> Self {
        Self {
            green_to_red: tile as i8,
            green_to_blue: (tile >> 8) as i8,
            red_to_blue: (tile >> 16) as i8,
        }
    }
}

fn add_cross_color(row: &mut [u32], tiles: &[u32], bits: u32) {
    try_avx2!(add_cross_color(row, tiles, bits));
    for (pixels, &tile) in row.chunks_mut(1 << bits).zip(tiles) {
        add_cross_color_portable(pixels, Factors::of(tile));
    }
}

pub(super) fn add_cross_color_portable(pixels: &mut [u32], factors: Factors) {
    let product = |factor: i8, color: u32| (i32::from(factor) * i32::from(color as i8)) >> 5;
    for pixel in pixels {
        let green = *pixel >> 8;
        let red = (*pixel >> 16) as i32 + product(factors.green_to_red, green);
        let blue = *pixel as i32 + product(factors.green_to_blue, green) + product(factors.red_to_blue, red as u32);
        *pixel = *pixel & 0xFF00_FF00 | (red as u32 & 255) << 16 | blue as u32 & 255;
    }
}

/// Adds the predictions to a row and keeps it in `above`.
fn predict_row(row: &mut [u32], above: &mut [u32], tiles: &[u32], bits: u32, is_first: bool) {
    let Some(&first) = row.first() else { return };
    row[0] = add_pixels(first, if is_first { OPAQUE } else { above[0] });
    // the last pixel has no neighbour above it on the right, this one takes the place
    above[row.len()] = row[0];
    if is_first {
        predict_run(Mode::Left, row, above, 1, row.len());
    } else {
        predict_tiles(row, above, tiles, bits);
    }
    above[..row.len()].copy_from_slice(row);
}

fn predict_tiles(row: &mut [u32], above: &[u32], tiles: &[u32], bits: u32) {
    try_avx2!(predict_tiles(row, above, tiles, bits));
    for (mode, from, to) in runs(tiles, bits, row.len()) {
        predict_run(mode, row, above, from, to);
    }
}

/// Predictions from the pixel on the left and those above.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Opaque,
    Left,
    Above,
    AboveRight,
    AboveLeft,
    LeftAboveRightAbove,
    LeftAboveLeft,
    LeftAbove,
    AboveLeftAbove,
    AboveAboveRight,
    AllFour,
    Select,
    Gradient,
    HalfGradient,
}

impl Mode {
    pub(super) const fn of(tile: u32) -> Self {
        match tile >> 8 & 15 {
            1 => Self::Left,
            2 => Self::Above,
            3 => Self::AboveRight,
            4 => Self::AboveLeft,
            5 => Self::LeftAboveRightAbove,
            6 => Self::LeftAboveLeft,
            7 => Self::LeftAbove,
            8 => Self::AboveLeftAbove,
            9 => Self::AboveAboveRight,
            10 => Self::AllFour,
            11 => Self::Select,
            12 => Self::Gradient,
            13 => Self::HalfGradient,
            _ => Self::Opaque,
        }
    }
}

/// The mode of each tile with the pixels it is for, without the first pixel of the row.
pub(super) fn runs(tiles: &[u32], bits: u32, width: usize) -> impl Iterator<Item = (Mode, usize, usize)> {
    tiles.iter().enumerate().filter_map(move |(i, &tile)| {
        let (from, to) = ((i << bits).max(1), ((i + 1) << bits).min(width));
        (from < to).then_some((Mode::of(tile), from, to))
    })
}

fn average2(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xFEFE_FEFE) >> 1) + (a & b)
}

pub(super) fn add_pixels(a: u32, b: u32) -> u32 {
    let alpha_green = (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00;
    let red_blue = (a & 0x00FF_00FF).wrapping_add(b & 0x00FF_00FF) & 0x00FF_00FF;
    alpha_green | red_blue
}

fn sum_abs_diff(a: u32, b: u32) -> u32 {
    a.to_le_bytes()
        .into_iter()
        .zip(b.to_le_bytes())
        .map(|(x, y)| u32::from(x.abs_diff(y)))
        .sum()
}

fn select(l: u32, t: u32, tl: u32) -> u32 {
    if sum_abs_diff(t, tl) < sum_abs_diff(l, tl) {
        l
    } else {
        t
    }
}

fn clamped_gradient(l: u32, t: u32, tl: u32) -> u32 {
    let (l, t, tl) = (l.to_le_bytes(), t.to_le_bytes(), tl.to_le_bytes());
    u32::from_le_bytes(core::array::from_fn(|i| {
        (i32::from(l[i]) + i32::from(t[i]) - i32::from(tl[i])).clamp(0, 255) as u8
    }))
}

fn clamped_add_subtract_half(avg: u32, tl: u32) -> u32 {
    let (a, b) = (avg.to_le_bytes(), tl.to_le_bytes());
    u32::from_le_bytes(core::array::from_fn(|i| {
        let a = i32::from(a[i]);
        (a + (a - i32::from(b[i])) / 2).clamp(0, 255) as u8
    }))
}

/// Adds the prediction to the pixels `from..to`, of which `from` is not 0. `above` is the row above with one more pixel.
pub(super) fn predict_run(mode: Mode, row: &mut [u32], above: &[u32], from: usize, to: usize) {
    macro_rules! run {
        (|$l:ident, $t:ident, $tr:ident, $tl:ident| $e:expr) => {{
            let mut last = row[from - 1];
            for (neighbours, pixel) in above[from - 1..=to].windows(3).zip(&mut row[from..to]) {
                let ($l, $t, $tr, $tl) = (last, neighbours[1], neighbours[2], neighbours[0]);
                last = add_pixels(*pixel, $e);
                *pixel = last;
            }
        }};
    }
    if from >= to {
        return;
    }
    match mode {
        Mode::Opaque => run!(|_l, _t, _tr, _tl| OPAQUE),
        Mode::Left => run!(|l, _t, _tr, _tl| l),
        Mode::Above => run!(|_l, t, _tr, _tl| t),
        Mode::AboveRight => run!(|_l, _t, tr, _tl| tr),
        Mode::AboveLeft => run!(|_l, _t, _tr, tl| tl),
        Mode::LeftAboveRightAbove => run!(|l, t, tr, _tl| average2(average2(l, tr), t)),
        Mode::LeftAboveLeft => run!(|l, _t, _tr, tl| average2(l, tl)),
        Mode::LeftAbove => run!(|l, t, _tr, _tl| average2(l, t)),
        Mode::AboveLeftAbove => run!(|_l, t, _tr, tl| average2(tl, t)),
        Mode::AboveAboveRight => run!(|_l, t, tr, _tl| average2(t, tr)),
        Mode::AllFour => run!(|l, t, tr, tl| average2(average2(l, tl), average2(t, tr))),
        Mode::Select => run!(|l, t, _tr, tl| select(l, t, tl)),
        Mode::Gradient => run!(|l, t, _tr, tl| clamped_gradient(l, t, tl)),
        Mode::HalfGradient => run!(|l, t, _tr, tl| clamped_add_subtract_half(average2(l, t), tl)),
    }
}

/// Opaque pixels as RGB.
pub(super) fn store_rgb(out: &mut [[u8; 3]], row: &[u32]) {
    try_avx2!(store_rgb(out, row));
    store_rgb_portable(out, row);
}

pub(super) fn store_rgb_portable(out: &mut [[u8; 3]], row: &[u32]) {
    for (out, pixel) in out.iter_mut().zip(row) {
        *out = [(pixel >> 16) as u8, (pixel >> 8) as u8, *pixel as u8];
    }
}

/// Pixels as RGBA, with the bits of `mask` set.
pub(super) fn store_rgba(out: &mut [[u8; 4]], row: &[u32], mask: u32) {
    try_avx2!(store_rgba(out, row, mask));
    store_rgba_portable(out, row, mask);
}

pub(super) fn store_rgba_portable(out: &mut [[u8; 4]], row: &[u32], mask: u32) {
    for (out, pixel) in out.iter_mut().zip(row) {
        *out = (pixel | mask).rotate_left(8).to_be_bytes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: u32 = 16;

    fn noise(seed: u32) -> impl Iterator<Item = u32> {
        let mut state = seed.wrapping_mul(0x9E37_79B9) | 1;
        core::iter::repeat_with(move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        })
    }

    /// Small differences now and then, so that both ways of a choice occur.
    fn pixels(seed: u32, n: usize) -> Vec<u32> {
        noise(seed)
            .take(n)
            .map(|x| if x & 0x300 == 0 { x & 0x0303_0303 } else { x })
            .collect()
    }

    #[test]
    fn vectors_give_the_same_as_the_portable_code() {
        for width in [1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 33, 64, 100] {
            for seed in 1..40 {
                let (row, mut above) = (pixels(seed, width), pixels(seed + 50, width + 1));
                above[width] = row[0];
                for bits in 2..5 {
                    for first_mode in 0..MODES {
                        let tiles: Vec<u32> = (0..width.div_ceil(1 << bits) as u32)
                            .map(|i| ((first_mode + i) % MODES) << 8)
                            .collect();
                        let (mut expected, mut fast) = (row.clone(), row.clone());
                        for (mode, from, to) in runs(&tiles, bits, width) {
                            predict_run(mode, &mut expected, &above, from, to);
                        }
                        predict_tiles(&mut fast, &above, &tiles, bits);
                        assert_eq!(
                            fast, expected,
                            "width {width}, seed {seed}, bits {bits}, mode {first_mode}"
                        );
                    }
                    let tiles = pixels(seed + 99, width.div_ceil(1 << bits));
                    let (mut expected, mut fast) = (row.clone(), row.clone());
                    for (pixels, &tile) in expected.chunks_mut(1 << bits).zip(&tiles) {
                        add_cross_color_portable(pixels, Factors::of(tile));
                    }
                    add_cross_color(&mut fast, &tiles, bits);
                    assert_eq!(fast, expected);
                }
                let (mut expected, mut fast) = (row.clone(), row.clone());
                add_green_portable(&mut expected);
                add_green(&mut fast);
                assert_eq!(fast, expected);

                let (mut expected, mut fast) = (vec![[0; 3]; width], vec![[0; 3]; width]);
                store_rgb_portable(&mut expected, &row);
                store_rgb(&mut fast, &row);
                assert_eq!(fast, expected);
                for mask in [0, OPAQUE] {
                    let (mut expected, mut fast) = (vec![[0; 4]; width], vec![[0; 4]; width]);
                    store_rgba_portable(&mut expected, &row, mask);
                    store_rgba(&mut fast, &row, mask);
                    assert_eq!(fast, expected);
                }
            }
        }
    }
}
