//! Bits made of the low frequencies of a picture or of a cube of pictures.

use std::{array, f32::consts::PI, sync::LazyLock};

use super::picture::{HASHED_SIDE, HashedPicture};

/// Pictures of one window.
pub(super) const WINDOW_PICTURES: usize = HASHED_SIDE;
/// Frequencies kept on each axis of a window.
const WINDOW_FREQUENCIES: usize = 10;
const WINDOW_BITS: usize = WINDOW_FREQUENCIES.pow(3);
const WINDOW_WORDS: usize = WINDOW_BITS.div_ceil(64);
/// Frequencies kept on both axes of a single picture.
const PICTURE_FREQUENCIES: usize = 8;

/// Weaker frequencies are noise: their sign differs between two encodes of the same picture.
const MIN_COEFFICIENT: f32 = 2.0;
/// Fewer strong frequencies than this, as in an even colour, tell nothing about the content.
const MIN_WINDOW_EVIDENCE: u32 = 48;
const MIN_PICTURE_EVIDENCE: u32 = 20;

/// Signs of the frequencies and which of them are strong enough to count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Bits<const WORDS: usize> {
    #[cfg_attr(feature = "serde", serde(with = "words"))]
    signs: [u64; WORDS],
    #[cfg_attr(feature = "serde", serde(with = "words"))]
    strong: [u64; WORDS],
}

pub(super) type WindowBits = Bits<WINDOW_WORDS>;
pub(super) type PictureBits = Bits<1>;

#[cfg(feature = "serde")]
mod words {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer, const N: usize>(words: &[u64; N], out: S) -> Result<S::Ok, S::Error> {
        words.as_slice().serialize(out)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>, const N: usize>(input: D) -> Result<[u64; N], D::Error> {
        let words = Vec::<u64>::deserialize(input)?;
        words.try_into().map_err(|_| D::Error::custom("wrong number of words"))
    }
}

impl<const WORDS: usize> Bits<WORDS> {
    fn new(coefficients: impl Iterator<Item = f32>) -> Self {
        let mut bits = Self {
            signs: [0; WORDS],
            strong: [0; WORDS],
        };
        for (index, coefficient) in coefficients.enumerate() {
            let (word, bit) = (index / 64, 1_u64 << (index % 64));
            if let (Some(signs), Some(strong)) = (bits.signs.get_mut(word), bits.strong.get_mut(word)) {
                *signs |= if coefficient > 0.0 { bit } else { 0 };
                *strong |= if coefficient.abs() >= MIN_COEFFICIENT { bit } else { 0 };
            }
        }
        bits
    }

    /// Share of frequencies that disagree, about 0.5 for unrelated content. A frequency strong in one of the two only
    /// counts as half a difference. `None` when there are too few strong ones to tell.
    fn distance(&self, other: &Self, flip: &[u64; WORDS], min_evidence: u32) -> Option<f32> {
        let mut different = 0;
        let mut one_sided = 0;
        let mut total = 0;
        for index in 0..WORDS {
            let (strong_a, strong_b) = (self.strong[index], other.strong[index]);
            let signs = self.signs[index] ^ other.signs[index] ^ flip[index];
            different += (signs & strong_a & strong_b).count_ones();
            one_sided += (strong_a ^ strong_b).count_ones();
            total += (strong_a | strong_b).count_ones();
        }
        (total >= min_evidence).then(|| (one_sided as f32).mul_add(0.5, different as f32) / total as f32)
    }
}

/// Frequencies that change their sign when a picture is mirrored left to right: the odd ones across.
const fn mirror_mask<const WORDS: usize>(frequencies: usize, count: usize) -> [u64; WORDS] {
    let mut mask = [0; WORDS];
    let mut index = 0;
    while index < count {
        if index % frequencies % 2 == 1 {
            mask[index / 64] |= 1 << (index % 64);
        }
        index += 1;
    }
    mask
}

static WINDOW_MIRROR: [u64; WINDOW_WORDS] = mirror_mask(WINDOW_FREQUENCIES, WINDOW_BITS);
static PICTURE_MIRROR: [u64; 1] = mirror_mask(PICTURE_FREQUENCIES, PICTURE_FREQUENCIES.pow(2));

impl WindowBits {
    pub(super) fn of_window(pictures: &[HashedPicture; WINDOW_PICTURES]) -> Self {
        let pictures: Vec<_> = pictures.iter().map(spatial_frequencies).collect();
        let coefficients = (0..WINDOW_FREQUENCIES).flat_map(|time| {
            let pictures = &pictures;
            (0..WINDOW_FREQUENCIES * WINDOW_FREQUENCIES).map(move |index| {
                let place = index / WINDOW_FREQUENCIES * HASHED_SIDE + index % WINDOW_FREQUENCIES;
                let is_brightness = time == 0 && index == 0;
                let factors = pictures.iter().zip(&BASIS[time]);
                let sum = factors.map(|(picture, factor)| picture[place] * factor).sum::<f32>();
                if is_brightness { 0.0 } else { sum }
            })
        });
        Self::new(coefficients)
    }

    pub(super) fn window_distance(&self, other: &Self, mirrored: bool) -> Option<f32> {
        let flip = if mirrored { &WINDOW_MIRROR } else { &[0; WINDOW_WORDS] };
        self.distance(other, flip, MIN_WINDOW_EVIDENCE)
    }
}

impl PictureBits {
    pub(super) fn of_picture(picture: &HashedPicture) -> Self {
        let frequencies = spatial_frequencies(picture);
        Self::new((0..PICTURE_FREQUENCIES * PICTURE_FREQUENCIES).map(|index| {
            let place = index / PICTURE_FREQUENCIES * HASHED_SIDE + index % PICTURE_FREQUENCIES;
            if index == 0 { 0.0 } else { frequencies[place] }
        }))
    }

    pub(super) fn tells_something(&self) -> bool {
        self.strong[0].count_ones() >= MIN_PICTURE_EVIDENCE
    }

    pub(super) fn picture_distance(&self, other: &Self, mirrored: bool) -> Option<f32> {
        let flip = if mirrored { &PICTURE_MIRROR } else { &[0] };
        self.distance(other, flip, MIN_PICTURE_EVIDENCE)
    }
}

/// Orthonormal DCT-II, `BASIS[frequency][position]`.
static BASIS: LazyLock<[[f32; HASHED_SIDE]; HASHED_SIDE]> = LazyLock::new(|| {
    let size = HASHED_SIDE as f32;
    array::from_fn(|frequency| {
        let scale = if frequency == 0 { 1.0 / size } else { 2.0 / size }.sqrt();
        array::from_fn(|position| scale * (PI / size * (position as f32 + 0.5) * frequency as f32).cos())
    })
});

fn spatial_frequencies(picture: &HashedPicture) -> HashedPicture {
    let mut rows = [0.0; HASHED_SIDE * HASHED_SIDE];
    for (line, out) in picture
        .as_chunks::<HASHED_SIDE>()
        .0
        .iter()
        .zip(rows.as_chunks_mut::<HASHED_SIDE>().0)
    {
        for (out, basis) in out.iter_mut().zip(BASIS.iter()) {
            *out = line.iter().zip(basis).map(|(sample, factor)| sample * factor).sum();
        }
    }
    let mut frequencies = [0.0; HASHED_SIDE * HASHED_SIDE];
    for (basis, out) in BASIS.iter().zip(frequencies.as_chunks_mut::<HASHED_SIDE>().0) {
        for (line, factor) in rows.as_chunks::<HASHED_SIDE>().0.iter().zip(basis) {
            for (out, sample) in out.iter_mut().zip(line) {
                *out += sample * factor;
            }
        }
    }
    frequencies
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(seed: usize) -> HashedPicture {
        array::from_fn(|index| ((index * index * 7 + seed * index * 13) % 251) as f32)
    }

    #[test]
    fn mirrored_pictures_are_recognized() {
        let original = picture(1);
        let mirrored = array::from_fn(|index| original[index / 16 * 16 + 15 - index % 16]);
        let (a, b) = (PictureBits::of_picture(&original), PictureBits::of_picture(&mirrored));
        assert!(a.picture_distance(&b, true).unwrap() < 0.02);
        assert!(a.picture_distance(&b, false).unwrap() > 0.3);
        let windows = [&original, &mirrored].map(|picture| WindowBits::of_window(&[*picture; WINDOW_PICTURES]));
        assert!(windows[0].window_distance(&windows[1], true).unwrap() < 0.02);
        assert!(windows[0].window_distance(&windows[1], false).unwrap() > 0.3);
    }

    #[test]
    fn noise_does_not_matter() {
        let original = picture(3);
        let noisy = array::from_fn(|index| original[index] + (index % 3) as f32 - 1.0);
        let window = |picture| WindowBits::of_window(&[picture; WINDOW_PICTURES]);
        assert!(window(original).window_distance(&window(noisy), false).unwrap() < 0.1);
    }

    #[test]
    fn even_pictures_tell_nothing() {
        let grey = [100.0; HASHED_SIDE * HASHED_SIDE];
        let window = WindowBits::of_window(&[grey; WINDOW_PICTURES]);
        assert_eq!(window.window_distance(&window, false), None);
        assert!(!PictureBits::of_picture(&grey).tells_something());
    }
}
