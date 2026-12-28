//! Weighted prediction (7.3.3.2 and 8.4.2.3 of ITU-T H.264): a picture that is brighter or darker than the one it is predicted from, as in a
//! fade, takes its samples scaled and moved by an offset.

use super::{
    bits::BitWriter,
    picture::{LUMA, Picture},
};

/// Weights count in parts of 64.
const SCALE_BITS: u32 = 6;
const ONE: i32 = 1 << SCALE_BITS;
const LARGEST_SCALE: i32 = 127;
const OFFSETS: std::ops::RangeInclusive<i32> = -128..=127;
/// Weights must take away at least this share of the differences between two pictures.
const WORTH_SHARE: u64 = 8;
const PLANES: usize = 3;
/// One of so many rows is looked at.
const SPARSE: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Weight {
    scale: i32,
    offset: i32,
}

impl Weight {
    const NONE: Self = Self { scale: ONE, offset: 0 };

    /// The weight that gives `from` the mean and the spread of `to`.
    fn between(from: &Spread, to: &Spread) -> Self {
        let ratio = if from.deviation > 0.0 {
            to.deviation / from.deviation
        } else {
            1.0
        };
        let scale = ((ratio * f64::from(ONE)).round() as i32).clamp(0, LARGEST_SCALE);
        let offset = (to.mean - from.mean * f64::from(scale) / f64::from(ONE)).round() as i32;
        Self {
            scale,
            offset: offset.clamp(*OFFSETS.start(), *OFFSETS.end()),
        }
    }

    fn table(self) -> [u8; 256] {
        std::array::from_fn(|sample| {
            let scaled = (sample as i32 * self.scale + ONE / 2) >> SCALE_BITS;
            (scaled + self.offset).clamp(0, 255) as u8
        })
    }
}

struct Spread {
    mean: f64,
    deviation: f64,
}

impl Spread {
    fn of<'a>(rows: impl Iterator<Item = &'a [u8]>) -> Self {
        let (mut sum, mut squares, mut count) = (0_u64, 0_u64, 0_usize);
        for row in rows {
            sum += u64::from(row.iter().map(|&sample| u32::from(sample)).sum::<u32>());
            squares += u64::from(
                row.iter()
                    .map(|&sample| u32::from(sample) * u32::from(sample))
                    .sum::<u32>(),
            );
            count += row.len();
        }
        let (mean, mean_square) = (sum as f64 / count as f64, squares as f64 / count as f64);
        Self {
            mean,
            deviation: (mean_square - mean.powi(2)).max(0.0).sqrt(),
        }
    }
}

fn sparse_rows(picture: &Picture, plane: usize) -> impl Iterator<Item = &[u8]> {
    picture.planes[plane].chunks(picture.stride(plane)).step_by(SPARSE)
}

/// The weights of all planes of one picture that others are predicted from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Weights([Weight; PLANES]);

impl Weights {
    /// The weights for predicting `picture` from `reference`, where they make a difference.
    pub(super) fn find(picture: &Picture, reference: &Picture) -> Option<Self> {
        let weights = [0, 1, 2].map(|plane| {
            let [from, to] = [reference, picture].map(|picture| Spread::of(sparse_rows(picture, plane)));
            Weight::between(&from, &to)
        });
        let mut found = Self(weights);
        for (plane, weight) in found.0.iter_mut().enumerate() {
            if *weight == Weight::NONE {
                continue;
            }
            let table = weight.table();
            let (mut plain, mut weighted) = (0_u64, 0_u64);
            for (wanted, samples) in sparse_rows(picture, plane).zip(sparse_rows(reference, plane)) {
                for (&wanted, &sample) in wanted.iter().zip(samples) {
                    plain += u64::from(wanted.abs_diff(sample));
                    weighted += u64::from(wanted.abs_diff(table[usize::from(sample)]));
                }
            }
            if weighted >= plain - plain / WORTH_SHARE {
                *weight = Weight::NONE;
            }
        }
        (found.0 != [Weight::NONE; PLANES]).then_some(found)
    }

    /// How much larger differences of luma become.
    pub(super) fn luma_scale(&self) -> f32 {
        self.0[LUMA].scale as f32 / ONE as f32
    }

    /// What every sample becomes, by plane.
    pub(super) fn tables(&self) -> [[u8; 256]; PLANES] {
        self.0.map(Weight::table)
    }
}

/// `pred_weight_table` for the pictures of the first list.
pub(super) fn write_weights(bits: &mut BitWriter, list: &[Option<Weights>]) {
    bits.ue(SCALE_BITS);
    bits.ue(SCALE_BITS);
    for weights in list {
        let [luma, chroma @ ..] = weights.map_or([Weight::NONE; PLANES], |weights| weights.0);
        for planes in [&[luma][..], &chroma[..]] {
            let used = planes.iter().any(|&weight| weight != Weight::NONE);
            bits.flag(used);
            if used {
                for weight in planes {
                    bits.se(weight.scale);
                    bits.se(weight.offset);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shaded(picture: impl Fn(usize) -> u8) -> Picture {
        let mut out = Picture::blank(4, 4);
        for plane in &mut out.planes {
            for (index, sample) in plane.iter_mut().enumerate() {
                *sample = picture(index);
            }
        }
        out
    }

    #[test]
    fn a_fade_is_found_and_movement_is_not() {
        let full = shaded(|index| (index * 37 % 200) as u8);
        let half = shaded(|index| (index * 37 % 200 / 2) as u8);
        let moved = shaded(|index| ((index + 5) * 37 % 200) as u8);
        let Weights(weights) = Weights::find(&half, &full).unwrap();
        assert!(
            weights
                .iter()
                .all(|weight| (weight.scale - ONE / 2).abs() <= 1 && weight.offset.abs() <= 1)
        );
        assert_eq!(Weights::find(&moved, &full), None);
        assert_eq!(Weights::find(&full, &full), None);
    }

    #[test]
    fn flat_pictures_take_an_offset() {
        let weights = Weights::find(&shaded(|_| 90), &shaded(|_| 100)).unwrap();
        assert!(weights.tables().iter().all(|table| table[100] == 90));
    }
}
