//! The packets in front of the pictures: sizes and formats, then loop filter, quantizers and codes (chapter 6).

use super::tokens::Tree;
use crate::decoders::common::{
    bit_reader::BitReader,
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, ColorInfo, Matrix, PixelAspect},
};

pub(super) const MACROBLOCK: usize = 16;
pub(super) const PLANES: usize = 3;
/// Quality levels, from the coarsest on.
pub(super) const LEVELS: usize = 64;
/// One for each group of coefficients and each choice of a picture.
pub(super) const TREES: usize = 80;
const MAGIC: &[u8] = b"theora";
const IDENTIFICATION: u8 = 0x80;
const COMMENT: u8 = 0x81;
const SETUP: u8 = 0x82;
const MAJOR_VERSION: u32 = 3;
const MINOR_VERSION: u32 = 2;
const LARGEST_MATRIX_COUNT: usize = 384;

pub(super) type Matrix8 = [i32; 64];

const fn malformed(what: &'static str) -> Error {
    Error::Malformed { what, offset: 0 }
}

/// The three packets, as Matroska and this library store them: the number of all but the last, their sizes, the data. MP4
/// and AVI files of ffmpeg have a size of two bytes in front of each instead.
fn packets(config: &[u8]) -> Option<[&[u8]; 3]> {
    const IDENTIFICATION_BYTES: [u8; 2] = [0, 42];
    if config.starts_with(&IDENTIFICATION_BYTES) {
        let mut rest = config;
        let mut packets = [&config[..0]; 3];
        for packet in &mut packets {
            let (size, data) = rest.split_first_chunk::<2>()?;
            (*packet, rest) = data.split_at_checked(usize::from(u16::from_be_bytes(*size)))?;
        }
        return Some(packets);
    }
    let mut rest = config.strip_prefix(&[2])?;
    let mut size = || {
        let last = rest.iter().position(|&part| part < u8::MAX)?;
        let (parts, after) = rest.split_at_checked(last + 1)?;
        rest = after;
        Some(parts.iter().map(|&part| usize::from(part)).sum())
    };
    let sizes: [usize; 2] = [size()?, size()?];
    let (first, rest) = rest.split_at_checked(sizes[0])?;
    let (second, third) = rest.split_at_checked(sizes[1])?;
    Some([first, second, third])
}

fn body(packet: &[u8], kind: u8) -> Option<BitReader<'_>> {
    let (&found, rest) = packet.split_first()?;
    let body = rest.strip_prefix(MAGIC)?;
    (found == kind).then(|| BitReader::new(body))
}

/// Matrices for a kind of blocks in one plane: each range of levels blends from one matrix to the next.
#[derive(Clone, Default)]
pub(super) struct Ranges {
    /// Size of each range.
    pub(super) sizes: Vec<usize>,
    /// Matrices at both ends of the ranges, one more than there are of these.
    pub(super) matrices: Vec<usize>,
}

pub(super) struct Headers {
    /// Size of the coded picture in macroblocks.
    pub(super) size: (usize, usize),
    pub(super) visible: (u32, u32),
    /// Of the visible part from the left and from the bottom.
    pub(super) offset: (usize, usize),
    pub(super) chroma: Chroma,
    pub(super) color: ColorInfo,
    pub(super) pixel_aspect: Option<PixelAspect>,
    /// By the first level of a picture.
    pub(super) filter_limits: [i32; LEVELS],
    /// By level, for the coefficient of zero frequency and for the others.
    pub(super) scales: [[i32; LEVELS]; 2],
    pub(super) matrices: Vec<[u8; 64]>,
    /// For intra blocks and for others, by plane.
    pub(super) ranges: [[Ranges; PLANES]; 2],
    pub(super) trees: Vec<Tree>,
    /// Packets start with the header of VP3.
    pub(super) is_vp3: bool,
}

impl Headers {
    pub(super) fn parse(config: &[u8], limits: Limits) -> Result<Self> {
        let [identification, comment, setup] = packets(config).ok_or(malformed("headers of Theora"))?;
        let mut bits = body(identification, IDENTIFICATION).ok_or(malformed("first header of Theora"))?;
        body(comment, COMMENT).ok_or(malformed("comment header of Theora"))?;
        let mut setup = body(setup, SETUP).ok_or(malformed("setup header of Theora"))?;
        if (bits.read(8), bits.read(8)) != (MAJOR_VERSION, MINOR_VERSION) {
            return Err(Error::Unsupported("version of Theora".to_owned()));
        }
        // revision
        bits.skip(8);
        let size = (bits.read(16) as usize, bits.read(16) as usize);
        let visible = (bits.read(24), bits.read(24));
        let offset = (bits.read(8) as usize, bits.read(8) as usize);
        // rate of pictures
        bits.skip(2 * 32);
        let pixel_aspect = PixelAspect::new(bits.read(24), bits.read(24));
        let color = ColorInfo::of_matrix(
            false,
            match bits.read(8) {
                1 | 2 => Matrix::Bt601,
                _ => Matrix::Unspecified,
            },
        );
        // bit rate, quality and distance of key pictures
        bits.skip(24 + 6 + 5);
        let chroma = match bits.read(2) {
            0 => Chroma::Yuv420,
            2 => Chroma::Yuv422,
            3 => Chroma::Yuv444,
            _ => return Err(Error::Unsupported("chroma format of Theora".to_owned())),
        };
        let is_inside =
            |visible: u32, offset, coded: usize| visible > 0 && visible as usize + offset <= coded * MACROBLOCK;
        if bits.is_overread() || !is_inside(visible.0, offset.0, size.0) || !is_inside(visible.1, offset.1, size.1) {
            return Err(malformed("size of a Theora picture"));
        }
        limits.check_frame_size((size.0 * MACROBLOCK) as u32, (size.1 * MACROBLOCK) as u32)?;

        let filter_limits = read_levels(&mut setup, 3, 0);
        let scales = [(); 2].map(|()| read_levels(&mut setup, 4, 1));
        // that of zero frequency comes second
        let scales = [scales[1], scales[0]];
        let count = setup.read(9) as usize + 1;
        if count > LARGEST_MATRIX_COUNT || setup.is_overread() {
            return Err(malformed("quantizer matrices of Theora"));
        }
        let read_matrix = |_| std::array::from_fn(|_| setup.read(8) as u8);
        let matrices = (0..count).map(read_matrix).collect();
        let ranges = read_all_ranges(&mut setup, count).ok_or(malformed("quantizer ranges of Theora"))?;
        let trees = (0..TREES).map(|_| Tree::read(&mut setup)).collect::<Option<_>>();
        let trees = trees.filter(|_| !setup.is_overread());
        Ok(Self {
            size,
            visible,
            offset,
            chroma,
            color,
            pixel_aspect,
            filter_limits,
            scales,
            matrices,
            ranges,
            trees: trees.ok_or(malformed("codes of Theora"))?,
            is_vp3: false,
        })
    }

    /// Factors of the coefficients in the order of rows (section 6.4.3).
    pub(super) fn matrix(&self, is_intra: bool, plane: usize, level: usize) -> Matrix8 {
        const LARGEST: i32 = 4096;
        let ranges = &self.ranges[usize::from(!is_intra)][plane];
        let (mut start, mut range) = (0, 0);
        while range + 1 < ranges.sizes.len() && start + ranges.sizes[range] <= level {
            start += ranges.sizes[range];
            range += 1;
        }
        let size = ranges.sizes[range] as i32;
        let above = (level - start) as i32;
        let [from, to] = [0, 1].map(|end| &self.matrices[ranges.matrices[range + end]]);
        std::array::from_fn(|place| {
            let (from, to) = (i32::from(from[place]), i32::from(to[place]));
            let base = (2 * (size - above) * from + 2 * above * to + size) / (2 * size);
            let scale = self.scales[usize::from(place != 0)][level];
            let smallest = match (is_intra, place) {
                (true, 0) | (false, 1..) => 16,
                (true, _) => 8,
                (false, 0) => 32,
            };
            (scale * base / 100 * 4).min(LARGEST).max(smallest)
        })
    }
}

/// A value for each level; the number of their bits comes first.
fn read_levels(bits: &mut BitReader<'_>, size_bits: u32, more: u32) -> [i32; LEVELS] {
    let size = bits.read(size_bits) + more;
    std::array::from_fn(|_| bits.read(size) as i32)
}

const fn bits_of(value: usize) -> u32 {
    value.bit_width()
}

fn read_all_ranges(bits: &mut BitReader<'_>, matrices: usize) -> Option<[[Ranges; PLANES]; 2]> {
    let mut all = <[[Ranges; PLANES]; 2]>::default();
    for index in 0..2 * PLANES {
        let (kind, plane) = (index / PLANES, index % PLANES);
        all[kind][plane] = if index == 0 || bits.flag() {
            read_ranges(bits, matrices)?
        } else if kind > 0 && bits.flag() {
            all[kind - 1][plane].clone()
        } else {
            all[(index - 1) / PLANES][(index - 1) % PLANES].clone()
        };
    }
    Some(all)
}

fn read_ranges(bits: &mut BitReader<'_>, matrices: usize) -> Option<Ranges> {
    const LAST: usize = LEVELS - 1;
    let read_index =
        |bits: &mut BitReader<'_>| Some(bits.read(bits_of(matrices - 1)) as usize).filter(|&at| at < matrices);
    let mut ranges = Ranges::default();
    ranges.matrices.push(read_index(bits)?);
    let mut level = 0;
    while level < LAST {
        let size = bits.read(bits_of(LAST - 1 - level)) as usize + 1;
        ranges.sizes.push(size);
        ranges.matrices.push(read_index(bits)?);
        level += size;
    }
    (level == LAST).then_some(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_of_both_layouts() {
        let mut laced = vec![2, 1, 255, 3];
        laced.extend([7; 1 + 258 + 2]);
        let sizes = packets(&laced).unwrap().map(<[u8]>::len);
        assert_eq!(sizes, [1, 258, 2]);
        assert!(packets(&laced[..100]).is_none());
        let mut sized = vec![0, 42];
        sized.extend([7; 42]);
        sized.extend([0, 1, 7, 0, 2, 7, 7]);
        assert_eq!(packets(&sized).unwrap().map(<[u8]>::len), [42, 1, 2]);
        assert!(packets(&[]).is_none());
    }
}
