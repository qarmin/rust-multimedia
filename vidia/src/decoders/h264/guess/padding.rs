//! Finding lines that only fill up the last macroblocks. Encoders repeat the last line of the picture there or leave one colour.

use super::settings::MACROBLOCK;

/// The luma of a whole decoded picture, in 8 bits.
pub(super) struct Luma {
    pub(super) samples: Vec<u8>,
    pub(super) width: usize,
}

/// The last lines of a picture that are looked at: those that may be padding and as many as show what the picture is like.
const LINES: usize = MACROBLOCK as usize + 1;

/// Mean differences of the last lines of a picture, the last one at the end.
#[derive(Default)]
struct Profile {
    /// To the line before.
    across: [f64; LINES],
    /// Between neighbours in the line.
    along: [f64; LINES],
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

impl Profile {
    /// `sample` gives one by its line, from the first of those looked at with the one before, and the place in the line.
    fn add(&mut self, length: usize, sample: impl Fn(usize, usize) -> u8) {
        for line in 0..LINES {
            let of = |other: &dyn Fn(usize) -> u8, places: std::ops::Range<usize>| {
                let count = places.len().max(1) as f64;
                places
                    .map(|place| f64::from(sample(line + 1, place).abs_diff(other(place))))
                    .sum::<f64>()
                    / count
            };
            self.across[line] += of(&|place| sample(line, place), 0..length);
            self.along[line] += of(&|place| sample(line + 1, place - 1), 1..length);
        }
    }

    /// Whether the last lines repeat the one before them, which is told from a flat picture by what is in the lines.
    fn repeats(&self, count: usize) -> bool {
        const MOST: f64 = 0.2;
        const MOST_OF_LINE: f64 = 0.45;
        const FLAT: f64 = 4.0;
        let (picture, padding) = self.across.split_at(LINES - count);
        let usual = mean(picture);
        mean(padding) < MOST * usual
            && padding.iter().all(|&line| line < MOST_OF_LINE * usual)
            && mean(&self.along[LINES - count..]) > FLAT * mean(padding)
    }

    /// Whether the last lines have one colour that is far from that of the picture.
    fn is_filled(&self, count: usize) -> bool {
        const STEP: f64 = 20.0;
        const RELATIVE_STEP: f64 = 4.0;
        const FLAT: f64 = 4.0;
        let first = LINES - count;
        let step = self.across[first];
        step > STEP
            && step > RELATIVE_STEP * mean(&self.across[..first])
            && mean(&self.across[first + 1..]) < FLAT
            && mean(&self.along[first..]) < FLAT
    }

    /// How many of the last lines are padding.
    fn padding(&self) -> Option<u32> {
        // sizes are even as chroma has half the lines
        let counts = || (2..MACROBLOCK as usize).step_by(2).rev();
        let found = counts().find(|&count| self.is_filled(count));
        // a blurred edge looks like two lines, and most sizes can be divided by four
        let repeated = || {
            let count = counts().find(|&count| self.repeats(count))? & !3;
            (count > 0).then_some(count)
        };
        found.or_else(repeated).map(|count| count as u32)
    }
}

/// Columns on the right and rows at the bottom of whole decoded pictures that do not belong to them, where it can be seen.
pub(super) fn padding(pictures: &[Luma]) -> [Option<u32>; 2] {
    let mut profiles = [Profile::default(), Profile::default()];
    for Luma { samples, width } in pictures {
        let height = samples.len() / (*width).max(1);
        if *width > LINES && height > LINES {
            let sample = |x: usize, y: usize| samples[y * width + x];
            profiles[0].add(height, |line, place| sample(width - LINES - 1 + line, place));
            profiles[1].add(*width, |line, place| sample(place, height - LINES - 1 + line));
        }
    }
    profiles.map(|profile| profile.padding())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(sample: impl Fn(usize, usize) -> u8) -> [Luma; 1] {
        const SIDE: usize = 64;
        let samples = (0..SIDE * SIDE)
            .map(|index| sample(index % SIDE, index / SIDE))
            .collect();
        [Luma { samples, width: SIDE }]
    }

    fn texture(x: usize, y: usize) -> u8 {
        100 + (x * 7 + y * 13 + x * y) as u8 % 50
    }

    #[test]
    fn repeated_columns_and_filled_rows_are_found() {
        let picture = picture(|x, y| if y < 58 { texture(x.min(59), y) } else { 0 });
        assert_eq!(padding(&picture), [Some(4), Some(6)]);
    }

    #[test]
    fn neither_a_whole_nor_a_flat_picture_has_padding() {
        assert_eq!(padding(&picture(texture)), [None, None]);
        assert_eq!(padding(&picture(|_, _| 16)), [None, None]);
        assert_eq!(padding(&[]), [None, None]);
    }
}
