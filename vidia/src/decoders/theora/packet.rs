//! What a packet says about its blocks in front of their coefficients (sections 7.1 to 7.6).

use super::{header::Headers, layout::Layout};
use crate::decoders::common::{
    bit_reader::BitReader,
    error::{Error, Result},
    media::Chroma,
};

type Fault = &'static str;
/// In half samples of luma.
pub(super) type Vector = [i8; 2];

const LEVEL_BITS: u32 = 6;
const MOST_LEVELS: usize = 3;

/// Picture that a block is predicted from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reference {
    None,
    Last,
    /// The last intra picture.
    Golden,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    InterStill,
    Intra,
    Inter,
    InterLast,
    InterBeforeLast,
    GoldenStill,
    Golden,
    InterFour,
}

/// By their number in the stream.
const MODES: [Mode; 8] = [
    Mode::InterStill,
    Mode::Intra,
    Mode::Inter,
    Mode::InterLast,
    Mode::InterBeforeLast,
    Mode::GoldenStill,
    Mode::Golden,
    Mode::InterFour,
];

/// Modes from the shortest code to the longest, for schemes 1 to 6 (table 7.19).
const ALPHABETS: [[usize; 8]; 6] = [
    [3, 4, 2, 0, 1, 5, 6, 7],
    [3, 4, 0, 2, 1, 5, 6, 7],
    [3, 2, 4, 0, 1, 5, 6, 7],
    [3, 2, 0, 4, 1, 5, 6, 7],
    [0, 3, 4, 2, 1, 5, 6, 7],
    [0, 5, 3, 4, 2, 1, 6, 7],
];

impl Mode {
    pub(super) const fn reference(self) -> Reference {
        match self {
            Self::Intra => Reference::None,
            Self::GoldenStill | Self::Golden => Reference::Golden,
            _ => Reference::Last,
        }
    }
}

/// Everything about a picture but its coefficients. Blocks and macroblocks are numbered by rows.
pub(super) struct Picture {
    pub(super) is_intra: bool,
    /// Levels of the quantizer that blocks choose from.
    pub(super) levels: Vec<usize>,
    pub(super) is_coded: Vec<bool>,
    pub(super) modes: Vec<Mode>,
    pub(super) vectors: Vec<Vector>,
    /// Which of the levels each block has.
    pub(super) choices: Vec<u8>,
}

/// Runs of equal bits (section 7.2).
struct Runs {
    is_long: bool,
    value: Option<bool>,
    left: usize,
    /// The next run does not simply have the other value.
    is_unrelated: bool,
}

impl Runs {
    const fn new(is_long: bool) -> Self {
        Self {
            is_long,
            value: None,
            left: 0,
            is_unrelated: false,
        }
    }

    fn next(&mut self, bits: &mut BitReader<'_>) -> bool {
        /// First length and number of bits behind each prefix of ones.
        const LONG: [(usize, u32); 7] = [(1, 0), (2, 1), (4, 1), (6, 2), (10, 3), (18, 4), (34, 12)];
        const SHORT: [(usize, u32); 6] = [(1, 1), (3, 1), (5, 1), (7, 2), (11, 2), (15, 4)];
        const LONGEST: usize = 4129;
        if self.left == 0 {
            self.value = Some(match self.value {
                Some(value) if !self.is_unrelated => !value,
                _ => bits.flag(),
            });
            let codes = if self.is_long { &LONG[..] } else { &SHORT[..] };
            let (first, size) = codes[read_ones(bits, codes.len() - 1)];
            self.left = first + bits.read(size) as usize;
            self.is_unrelated = self.is_long && self.left == LONGEST;
        }
        self.left -= 1;
        self.value == Some(true)
    }

    /// All runs have to end where the bits do.
    fn finish(&self) -> Result<(), Fault> {
        if self.left > 0 {
            return Err("runs of blocks in a picture");
        }
        Ok(())
    }
}

/// Counts ones up to a zero or the limit.
fn read_ones(bits: &mut BitReader<'_>, limit: usize) -> usize {
    (0..limit).find(|_| !bits.flag()).unwrap_or(limit)
}

fn read_component(bits: &mut BitReader<'_>, is_plain: bool) -> i8 {
    let (size, is_negative) = if is_plain {
        (bits.read(5), bits.flag())
    } else {
        match bits.read(3) {
            0 => return 0,
            code @ 1..=2 => (1, code == 2),
            code @ 3..=4 => (code - 1, bits.flag()),
            // sizes from 4, 8 and 16 on
            code => {
                let size = code - 3;
                (1 << size | bits.read(size), bits.flag())
            }
        }
    };
    if is_negative { -(size as i8) } else { size as i8 }
}

fn read_vector(bits: &mut BitReader<'_>, is_plain: bool) -> Vector {
    [(); 2].map(|()| read_component(bits, is_plain))
}

/// Halves away from zero.
fn mean<const COUNT: usize>(vectors: [Vector; COUNT]) -> Vector {
    std::array::from_fn(|axis| {
        let sum: i32 = vectors.iter().map(|vector| i32::from(vector[axis])).sum();
        let count = COUNT as i32;
        (sum.signum() * ((sum.abs() + count / 2) / count)) as i8
    })
}

impl Picture {
    /// A picture that repeats the last one.
    pub(super) fn repeating(layout: &Layout) -> Self {
        Self {
            is_intra: false,
            levels: vec![0],
            is_coded: vec![false; layout.blocks.len()],
            modes: vec![Mode::default(); layout.macroblocks.len()],
            vectors: vec![[0; 2]; layout.blocks.len()],
            choices: vec![0; layout.blocks.len()],
        }
    }

    pub(super) fn read(bits: &mut BitReader<'_>, layout: &Layout, headers: &Headers, offset: u64) -> Result<Self> {
        let malformed = |what| Error::Malformed { what, offset };
        let mut picture = Self::repeating(layout);
        if headers.is_vp3 {
            picture.read_vp3_header(bits)?;
        } else {
            picture.read_header(bits)?;
        }
        if picture.is_intra {
            picture.is_coded.fill(true);
            picture.modes.fill(Mode::Intra);
        } else {
            picture.read_coded(bits, layout).map_err(malformed)?;
            picture.read_modes(bits, layout);
            picture.read_vectors(bits, layout, headers.chroma);
        }
        picture.read_choices(bits, layout).map_err(malformed)?;
        if bits.is_overread() {
            return Err(Error::Truncated {
                what: "Theora picture",
                offset,
            });
        }
        Ok(picture)
    }

    fn read_header(&mut self, bits: &mut BitReader<'_>) -> Result<()> {
        // whether it is a header
        bits.skip(1);
        self.is_intra = !bits.flag();
        self.levels = vec![bits.read(LEVEL_BITS) as usize];
        while bits.flag() {
            self.levels.push(bits.read(LEVEL_BITS) as usize);
            if self.levels.len() == MOST_LEVELS {
                break;
            }
        }
        if self.is_intra && bits.read(3) != 0 {
            return Err(Error::Unsupported("unknown kind of Theora picture".to_owned()));
        }
        Ok(())
    }

    /// The specification only says that it differs; the fields were found in files.
    fn read_vp3_header(&mut self, bits: &mut BitReader<'_>) -> Result<()> {
        const VERSION: u32 = 1;
        self.is_intra = !bits.flag();
        bits.skip(1);
        self.levels = vec![bits.read(LEVEL_BITS) as usize];
        if self.is_intra {
            bits.skip(8);
            let version = bits.read(5);
            bits.skip(3);
            if version != VERSION {
                return Err(Error::Unsupported(format!("version {version} of VP3")));
            }
        }
        Ok(())
    }

    fn read_coded(&mut self, bits: &mut BitReader<'_>, layout: &Layout) -> Result<(), Fault> {
        let mut runs = Runs::new(true);
        let is_partial: Vec<bool> = layout.super_blocks.iter().map(|_| runs.next(bits)).collect();
        runs.finish()?;
        let mut runs = Runs::new(true);
        let is_full: Vec<bool> = is_partial.iter().map(|&partial| !partial && runs.next(bits)).collect();
        runs.finish()?;
        let (mut runs, mut start) = (Runs::new(false), 0);
        for ((&end, partial), full) in layout.super_blocks.iter().zip(is_partial).zip(is_full) {
            for &block in &layout.blocks[start..end as usize] {
                self.is_coded[block as usize] = if partial { runs.next(bits) } else { full };
            }
            start = end as usize;
        }
        runs.finish()
    }

    fn read_modes(&mut self, bits: &mut BitReader<'_>, layout: &Layout) {
        const OWN_ALPHABET: usize = 0;
        const PLAIN: usize = 7;
        let scheme = bits.read(3) as usize;
        let mut alphabet = [0; 8];
        match scheme {
            OWN_ALPHABET => (0..MODES.len()).for_each(|mode| alphabet[bits.read(3) as usize] = mode),
            PLAIN => {}
            fixed => alphabet = ALPHABETS[fixed - 1],
        }
        for &(column, row) in &layout.macroblocks {
            let (column, row) = (column as usize, row as usize);
            if layout
                .luma_of_macroblock((column, row))
                .iter()
                .any(|&block| self.is_coded[block])
            {
                let mode = if scheme == PLAIN {
                    bits.read(3) as usize
                } else {
                    alphabet[read_ones(bits, MODES.len() - 1)]
                };
                self.modes[row * layout.columns + column] = MODES[mode];
            }
        }
    }

    fn read_vectors(&mut self, bits: &mut BitReader<'_>, layout: &Layout, chroma: Chroma) {
        let is_plain = bits.flag();
        let (mut last, mut before_last) = ([0; 2], [0; 2]);
        for &(column, row) in &layout.macroblocks {
            let place = (column as usize, row as usize);
            let vector = match self.modes[place.1 * layout.columns + place.0] {
                Mode::InterStill | Mode::Intra | Mode::GoldenStill => continue,
                Mode::Golden => read_vector(bits, is_plain),
                Mode::InterLast => last,
                Mode::InterBeforeLast => {
                    (last, before_last) = (before_last, last);
                    last
                }
                Mode::Inter => {
                    (last, before_last) = (read_vector(bits, is_plain), last);
                    last
                }
                Mode::InterFour => {
                    before_last = last;
                    let blocks = layout.luma_of_macroblock(place);
                    let vectors = blocks.map(|block| {
                        if !self.is_coded[block] {
                            return [0; 2];
                        }
                        last = read_vector(bits, is_plain);
                        last
                    });
                    self.set_four_vectors(layout, chroma, place, vectors);
                    continue;
                }
            };
            for plane in &layout.planes {
                let (across, down) = plane.in_macroblock;
                for (x, y) in (0..down).flat_map(|y| (0..across).map(move |x| (x, y))) {
                    self.vectors[plane.block_at(place.0 * across + x, place.1 * down + y)] = vector;
                }
            }
        }
    }

    fn set_four_vectors(&mut self, layout: &Layout, chroma: Chroma, place: (usize, usize), vectors: [Vector; 4]) {
        let [a, b, c, d] = vectors;
        let of_chroma = match chroma {
            Chroma::Yuv444 => vectors,
            Chroma::Yuv422 => [mean([a, b]), mean([c, d]), [0; 2], [0; 2]],
            _ => [mean([a, b, c, d]), [0; 2], [0; 2], [0; 2]],
        };
        for (plane, vectors) in layout.planes.iter().zip([vectors, of_chroma, of_chroma]) {
            let (across, down) = plane.in_macroblock;
            let places = (0..down).flat_map(|y| (0..across).map(move |x| (x, y)));
            for ((x, y), vector) in places.zip(vectors) {
                self.vectors[plane.block_at(place.0 * across + x, place.1 * down + y)] = vector;
            }
        }
    }

    fn read_choices(&mut self, bits: &mut BitReader<'_>, layout: &Layout) -> Result<(), Fault> {
        for level in 1..self.levels.len() as u8 {
            let mut runs = Runs::new(true);
            for &block in &layout.blocks {
                let block = block as usize;
                if self.is_coded[block] && self.choices[block] == level - 1 {
                    self.choices[block] += u8::from(runs.next(bits));
                }
            }
            runs.finish()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_of_vectors() {
        let read = |byte| read_component(&mut BitReader::new(&[byte]), false);
        assert_eq!(
            [0b0010_0000, 0b0100_0000, 0b0111_0000, 0b1000_0000].map(read),
            [1, -1, -2, 3]
        );
        assert_eq!(
            [0b1010_0000, 0b1011_1100, 0b1100_0010, 0b1111_1111].map(read),
            [4, -7, -8, -31]
        );
    }

    #[test]
    fn means_round_away_from_zero() {
        assert_eq!(mean([[1, -1], [0, 0]]), [1, -1]);
        assert_eq!(mean([[1, -3], [0, -3], [0, 0], [0, 0]]), [0, -2]);
    }

    #[test]
    fn runs_change_their_value() {
        // three ones, one zero, two ones
        let mut bits = BitReader::new(&[0b1101_0100]);
        let mut runs = Runs::new(true);
        let values = [(); 6].map(|()| runs.next(&mut bits));
        assert_eq!(values, [true, true, true, false, true, true]);
        runs.finish().unwrap();
    }
}
