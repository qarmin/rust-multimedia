//! Blocks of a few colours: a list of them and the number of one for every sample (sections 5.11.46, 5.11.49 and 7.11.4 of the specification). Only luma uses it.

use super::{
    cdf::CdfContext,
    grid::{Cell, Grid, SUPERBLOCK},
    picture::Plane,
    pixel::Pixel,
    shape::Shape,
    symbols::Sink,
};
use crate::encoders::common::kernels::Block;

pub const MOST_COLORS: usize = 8;
const LEAST_COLORS: usize = 2;
const LUMA: usize = 0;
/// Of samples of the largest depth.
const SAMPLE_VALUES: usize = 1 << 10;
/// The fewest bits for the distance of a colour to the one before it are so many less than those of a sample.
const FEWER_DISTANCE_BITS: u32 = 3;
/// Blocks with more values than this are not reduced to a few.
const MOST_VALUES: usize = 40;
const ROUNDS: usize = 6;

/// The colours of a block, which the blocks around it refer to.
#[derive(Clone, Copy, Default, Debug)]
pub struct Colors {
    /// In rising order.
    values: [u16; MOST_COLORS],
    count: u8,
}

impl Colors {
    fn list(&self) -> &[u16] {
        &self.values[..usize::from(self.count)]
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn from_sorted(sorted: &[u16]) -> Self {
        let mut colors = Self::default();
        for (to, &from) in colors.values.iter_mut().zip(sorted) {
            *to = from;
            colors.count += 1;
        }
        colors
    }
}

#[derive(Debug)]
pub struct Palette {
    pub colors: Colors,
    /// Numbers of the colours, row after row.
    map: Vec<u8>,
    /// Bits of a colour.
    depth: u32,
}

fn histogram<S: Pixel>((samples, stride): Block<'_, S>, (width, height): (usize, usize)) -> [u32; SAMPLE_VALUES] {
    let mut counts = [0; SAMPLE_VALUES];
    for row in samples.chunks(stride).take(height) {
        for &sample in &row[..width] {
            counts[sample.get() as usize] += 1;
        }
    }
    counts
}

/// Moves `count` colours to the means of the values that are nearest to them.
fn gathered(values: &[(u16, u32)], count: usize) -> Vec<u16> {
    let total: u32 = values.iter().map(|value| value.1).sum();
    let mut colors: Vec<u16> = Vec::with_capacity(count);
    let mut seen = 0;
    for &(value, number) in values {
        seen += number;
        if u64::from(seen) * count as u64 > colors.len() as u64 * u64::from(total) {
            colors.push(value);
        }
    }
    for _ in 0..ROUNDS {
        let mut sums = [(0_u32, 0_u32); MOST_COLORS];
        for &(value, number) in values {
            let sum = &mut sums[nearest(&colors, value)];
            *sum = (sum.0 + u32::from(value) * number, sum.1 + number);
        }
        let means = sums.iter().take(colors.len()).filter(|sum| sum.1 > 0);
        let mut moved: Vec<u16> = means.map(|sum| ((sum.0 + sum.1 / 2) / sum.1) as u16).collect();
        moved.dedup();
        if moved == colors {
            break;
        }
        colors = moved;
    }
    colors
}

fn nearest(colors: &[u16], value: u16) -> usize {
    let distance = |index: &usize| colors[*index].abs_diff(value);
    (0..colors.len()).min_by_key(distance).unwrap_or(0)
}

impl Palette {
    /// Palettes that may suit a block of the source.
    pub fn of<S: Pixel>(source: Block<'_, S>, shape: Shape) -> Vec<Self> {
        let size = (shape.width(), shape.height());
        let values: Vec<(u16, u32)> = (0..=S::HIGHEST as u16)
            .zip(histogram(source, size))
            .filter(|value| value.1 > 0)
            .collect();
        let lists: Vec<Vec<u16>> = match values.len() {
            LEAST_COLORS..=MOST_COLORS => vec![values.iter().map(|value| value.0).collect()],
            0..=MOST_VALUES if values.len() > MOST_COLORS => [MOST_COLORS, MOST_COLORS / 2]
                .map(|count| gathered(&values, count))
                .into(),
            _ => Vec::new(),
        };
        lists
            .into_iter()
            .filter(|colors| colors.len() >= LEAST_COLORS)
            .map(|colors| {
                let mut numbers = [0; SAMPLE_VALUES];
                for &(value, _) in &values {
                    numbers[usize::from(value)] = nearest(&colors, value) as u8;
                }
                let rows = source.0.chunks(source.1).take(size.1);
                Self {
                    colors: Colors::from_sorted(&colors),
                    map: rows
                        .flat_map(|row| row[..size.0].iter().map(|&sample| numbers[sample.get() as usize]))
                        .collect(),
                    depth: S::DEPTH,
                }
            })
            .collect()
    }

    /// Paints a part of a block with this shape, whose place is in units.
    pub fn paint<S: Pixel>(&self, block: Shape, place: (usize, usize), part: Shape, (out, stride): (&mut [S], usize)) {
        let rows = self.map.chunks_exact(block.width()).skip(4 * place.1);
        for (to, numbers) in out.chunks_mut(stride).zip(rows).take(part.height()) {
            for (to, &number) in to.iter_mut().zip(&numbers[4 * place.0..][..part.width()]) {
                *to = S::cut(self.colors.values[usize::from(number)].into());
            }
        }
    }
}

/// Colours of the blocks around, in rising order and each once. Those of another row of superblocks are not used.
fn known_colors(grid: &Grid, (x, y): (usize, usize)) -> Vec<u16> {
    let above = grid.above(x, y).filter(|_| !y.is_multiple_of(SUPERBLOCK));
    let mut known: Vec<u16> = above
        .into_iter()
        .chain(grid.left(x, y))
        .flat_map(|cell: &Cell| cell.palette.list())
        .copied()
        .collect();
    known.sort_unstable();
    known.dedup();
    known
}

/// Bits that can hold every number below `count`.
const fn bits_below(count: u32) -> u32 {
    if count < 2 { 0 } else { (count - 1).bit_width() }
}

fn write_colors(sink: &mut impl Sink, known: &[u16], colors: &[u16], depth: u32) {
    let mut left = colors.len();
    for color in known {
        if left == 0 {
            break;
        }
        let is_used = colors.contains(color);
        sink.raw(u32::from(is_used), 1);
        left -= usize::from(is_used);
    }
    let mut new = colors.iter().filter(|color| !known.contains(color)).copied();
    let Some(mut before) = new.next() else { return };
    sink.raw(u32::from(before), depth);
    let rest: Vec<u16> = new.collect();
    if rest.is_empty() {
        return;
    }
    // a distance of zero does not exist
    let steps = std::iter::once(&before).chain(&rest).zip(&rest);
    let largest = steps.map(|(a, b)| u32::from(b - a)).max().unwrap_or(1);
    let least = depth - FEWER_DISTANCE_BITS;
    let mut bits = bits_below(largest).max(least);
    sink.raw(bits - least, 2);
    for color in rest {
        sink.raw(u32::from(color - before) - 1, bits);
        bits = bits.min(bits_below((1 << depth) - 1 - u32::from(color)));
        before = color;
    }
}

/// A number below `count`, all of which are as likely.
fn write_uniform(sink: &mut impl Sink, value: u32, count: u32) {
    let bits = count.bit_width();
    let short = (1 << bits) - count;
    if value < short {
        sink.raw(value, bits - 1);
    } else {
        sink.raw(value + short, bits);
    }
}

/// The context of a sample and the place of its colour among those that its neighbours make likely.
fn place_of(map: &[u8], width: usize, (x, y): (usize, usize)) -> (usize, usize) {
    const SIDE_WEIGHT: u8 = 2;
    let at = y * width + x;
    let mut weights = [0_u8; MOST_COLORS];
    if x > 0 {
        weights[usize::from(map[at - 1])] += SIDE_WEIGHT;
    }
    if y > 0 {
        weights[usize::from(map[at - width])] += SIDE_WEIGHT;
    }
    if x > 0 && y > 0 {
        weights[usize::from(map[at - width - 1])] += 1;
    }
    let own = usize::from(map[at]);
    let before = weights
        .iter()
        .enumerate()
        .filter(|&(color, &weight)| weight > weights[own] || weight == weights[own] && color < own);
    let context = match weights.iter().max() {
        Some(5) => 4,
        Some(4) => 3,
        Some(3) => 2,
        // two different sides without a corner like one of them, or a single side
        _ => usize::from(x > 0 && y > 0),
    };
    (context, before.count())
}

/// Writes whether a block with the mode `DC` has a palette, and its colours.
pub fn write_palette(
    sink: &mut impl Sink,
    cdf: &mut CdfContext,
    grid: &Grid,
    place: (usize, usize),
    shape: Shape,
    palette: Option<&Palette>,
) {
    let size = usize::from(shape.across + shape.down) - 2;
    let neighbours = grid.neighbours(place.0, place.1);
    let context = neighbours.iter().filter(|cell| !cell.palette.is_empty()).count();
    sink.flag(&mut cdf.m.pal_y[size][context], palette.is_some());
    if let Some(palette) = palette {
        let colors = palette.colors.list();
        let last = MOST_COLORS - LEAST_COLORS;
        sink.symbol(&mut cdf.m.pal_sz[LUMA][size], last, colors.len() - LEAST_COLORS);
        write_colors(sink, &known_colors(grid, place), colors, palette.depth);
    }
}

/// Tells that chroma with the mode `DC` has no palette.
pub fn write_no_chroma(sink: &mut impl Sink, cdf: &mut CdfContext, luma_has_one: bool) {
    sink.flag(&mut cdf.m.pal_uv[usize::from(luma_has_one)], false);
}

/// Writes the number of the colour of every sample, along diagonals from the right to the left.
pub fn write_map(sink: &mut impl Sink, cdf: &mut CdfContext, shape: Shape, palette: &Palette) {
    let (width, height, count) = (shape.width(), shape.height(), palette.colors.list().len());
    let map = &palette.map;
    write_uniform(sink, map[0].into(), count as u32);
    let cdf = &mut cdf.m.color_map[LUMA][count - LEAST_COLORS];
    for diagonal in 1..width + height - 1 {
        for x in ((diagonal + 1).saturating_sub(height)..=diagonal.min(width - 1)).rev() {
            let (context, place) = place_of(map, width, (x, diagonal - x));
            sink.symbol(&mut cdf[context], count - 1, place);
        }
    }
}

/// Whether so many squares of the picture have a few clearly different values that it looks drawn and not filmed.
pub fn suits<S: Pixel>(luma: &Plane<S>, width: usize, height: usize) -> bool {
    const SIDE: usize = 16;
    const LEAST_CONTRAST: usize = 40;
    const LEAST_SHARE: usize = 16;
    let mut drawn = 0;
    let places = (0..height / SIDE).flat_map(|y| (0..width / SIDE).map(move |x| (SIDE * x, SIDE * y)));
    for (x, y) in places {
        let counts = histogram(luma.samples(x, y), (SIDE, SIDE));
        let mut used = (0..=S::HIGHEST as usize).filter(|&value| counts[value] > 0);
        let count = used.clone().count();
        let contrast = used.next_back().unwrap_or(0) - used.next().unwrap_or(0);
        drawn += usize::from(count <= MOST_COLORS && contrast >= LEAST_CONTRAST << S::MORE_BITS);
    }
    drawn * LEAST_SHARE > (width / SIDE) * (height / SIDE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contexts_follow_the_neighbours() {
        // corner, above, left and the sample itself
        for (map, wanted) in [
            ([1, 1, 1, 1], (4, 0)),
            ([0, 1, 1, 1], (3, 0)),
            ([0, 1, 1, 0], (3, 1)),
            ([2, 2, 1, 2], (2, 0)),
            ([2, 1, 2, 1], (2, 1)),
            ([2, 1, 0, 2], (1, 2)),
            ([2, 1, 0, 1], (1, 1)),
            ([2, 1, 0, 3], (1, 3)),
        ] {
            assert_eq!(place_of(&map, 2, (1, 1)), wanted, "{map:?}");
        }
        assert_eq!(place_of(&[1, 0], 2, (1, 0)), (0, 1));
    }

    #[test]
    fn many_values_are_gathered_around_their_means() {
        let values: Vec<(u16, u32)> = (10..20).chain(200..210).map(|value| (value, 3)).collect();
        assert_eq!(gathered(&values, 2), [15, 205]);
    }
}
