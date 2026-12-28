//! Headers of ISO/IEC 13818-2: the sequence with its extension, the group of pictures and the picture with its extension.

use crate::encoders::{
    common::{
        DecoderBuffer, allowed_in_mpeg,
        blocks::{BitWriter, Kind, Vector},
    },
    mpeg2::{motion::range_of, quant::DcPrecision},
};

/// Largest quantity of the pictures a temporal reference counts.
const REFERENCE_MODULO: u64 = 1024;
const SEQUENCE_START: u8 = 0xB3;
const EXTENSION_START: u8 = 0xB5;
const GROUP_START: u8 = 0xB8;
const PICTURE_START: u8 = 0x00;
const SEQUENCE_EXTENSION_ID: u32 = 1;
const DISPLAY_EXTENSION_ID: u32 = 2;
const UNSPECIFIED_FORMAT: u32 = 5;
const DISPLAY_SIDE_BITS: u32 = 14;
const PICTURE_EXTENSION_ID: u32 = 8;
/// What a level of the Main Profile allows, tables 8-11 to 8-14.
struct Level {
    /// Together with the profile.
    code: u32,
    size: [u32; 2],
    frames_per_second: f64,
    buffer: DecoderBuffer,
}

/// Main, High 1440 and High.
const LEVELS: [Level; 3] = [
    Level {
        code: 0x48,
        size: [720, 576],
        frames_per_second: 30.0,
        buffer: DecoderBuffer {
            bits: 1_835_008,
            bits_per_second: 15_000_000,
        },
    },
    Level {
        code: 0x46,
        size: [1440, 1152],
        frames_per_second: 60.0,
        buffer: DecoderBuffer {
            bits: 7_340_032,
            bits_per_second: 60_000_000,
        },
    },
    Level {
        code: 0x44,
        size: [1920, 1152],
        frames_per_second: 60.0,
        buffer: DecoderBuffer {
            bits: 9_781_248,
            bits_per_second: 80_000_000,
        },
    },
];
const SQUARE_SAMPLES: u32 = 1;
const UNKNOWN_BIT_RATE: u32 = 0x3FFFF;
/// The largest buffer of the Main level.
const USUAL_BUFFER: u32 = 112;
/// The first header has the lower bits of these, its extension the upper ones.
const BIT_RATE_BITS: [u32; 2] = [18, 12];
const BUFFER_BITS: [u32; 2] = [10, 8];
const UNKNOWN_VBV_DELAY: u32 = 0xFFFF;
const INTRA_PICTURE: u32 = 1;
const PREDICTED_PICTURE: u32 = 2;
const BIDIRECTIONAL_PICTURE: u32 = 3;
/// Stands where MPEG-1 has the range of the vectors.
const RANGE_IN_EXTENSION: u32 = 7;
const UNUSED_CODE: u32 = 15;
const FRAME_STRUCTURE: u32 = 3;
const CHROMA_420: u32 = 1;
const FLAT_WEIGHT: u32 = 16;
const WEIGHT_BITS: u32 = 8;
const SIDE_BITS: u32 = 12;
const SIDE_MASK: u32 = (1 << SIDE_BITS) - 1;
const MATRIX_SIZE: usize = 64;

/// The standard frame rates as (code, frames per second).
const FRAME_RATES: [(u32, f64); 8] = [
    (1, 24000.0 / 1001.0),
    (2, 24.0),
    (3, 25.0),
    (4, 30000.0 / 1001.0),
    (5, 30.0),
    (6, 50.0),
    (7, 60000.0 / 1001.0),
    (8, 60.0),
];

#[derive(Clone, Copy)]
pub struct Sequence {
    pub width: u32,
    pub height: u32,
    pub frames_per_second: f64,
    /// Whether pictures come in another order than they are shown.
    pub reorder: bool,
    /// Of a player, when the pictures are made for one.
    pub buffer: Option<DecoderBuffer>,
}

impl Sequence {
    /// The largest bit rate and the size of the buffer in the units of the headers, sections 6.3.3 and 6.3.5.
    fn stated_buffer(&self) -> (u32, u32) {
        const BITS_PER_SECOND: u32 = 400;
        const BITS: u32 = 16 * 1024;
        let Some(buffer) = self.buffer else {
            return (UNKNOWN_BIT_RATE, USUAL_BUFFER);
        };
        let most = |[lower, upper]: [u32; 2]| (1 << (lower + upper)) - 1;
        (
            buffer
                .bits_per_second
                .div_ceil(BITS_PER_SECOND)
                .min(most(BIT_RATE_BITS)),
            buffer.bits.div_ceil(BITS).min(most(BUFFER_BITS)),
        )
    }
}

/// A standard rate times `(numerator + 1) / (denominator + 1)`.
#[derive(Clone, Copy)]
struct FrameRate {
    code: u32,
    numerator: u32,
    denominator: u32,
}

const RATE_NUMERATORS: u32 = 4;
const RATE_DENOMINATORS: u32 = 32;
/// Relative difference of rates that count as the same.
const RATE_TOLERANCE: f64 = 1e-6;

/// The nearest rate, a standard one without factors if there is no exact one; only the container always knows the real rate.
fn frame_rate(frames_per_second: f64) -> FrameRate {
    let nearest = FrameRate {
        code: nearest_code(frames_per_second),
        numerator: 0,
        denominator: 0,
    };
    let factors = (0..RATE_DENOMINATORS).flat_map(|denominator| (0..RATE_NUMERATORS).map(move |n| (n, denominator)));
    factors
        .flat_map(|(numerator, denominator)| {
            let factor = f64::from(numerator + 1) / f64::from(denominator + 1);
            FRAME_RATES.iter().map(move |&(code, rate)| {
                let found = FrameRate {
                    code,
                    numerator,
                    denominator,
                };
                (found, rate * factor)
            })
        })
        .find(|(_, rate)| (rate / frames_per_second - 1.0).abs() < RATE_TOLERANCE)
        .map_or(nearest, |(found, _)| found)
}

fn nearest_code(frames_per_second: f64) -> u32 {
    FRAME_RATES
        .iter()
        .min_by(|a, b| {
            (a.1 - frames_per_second)
                .abs()
                .total_cmp(&(b.1 - frames_per_second).abs())
        })
        .map_or(FRAME_RATES[0].0, |entry| entry.0)
}

/// The lowest level that holds the pictures and the buffer, or the highest one.
fn level(sequence: Sequence) -> u32 {
    let holds = |most: DecoderBuffer| {
        sequence
            .buffer
            .is_none_or(|own| own.bits <= most.bits && own.bits_per_second <= most.bits_per_second)
    };
    let fits = |level: &&Level| {
        let [width, height] = level.size;
        sequence.width <= width
            && sequence.height <= height
            && sequence.frames_per_second <= level.frames_per_second
            && holds(level.buffer)
    };
    LEVELS.iter().find(fits).unwrap_or(&LEVELS[LEVELS.len() - 1]).code
}

/// Everything that comes before a group of pictures; `color_codes` are those of [`Frame`](crate::encoders::common::Frame).
pub fn sequence_header(sequence: Sequence, color_codes: [u8; 3]) -> Vec<u8> {
    let frame_rate = frame_rate(sequence.frames_per_second);
    let (bit_rate, buffer) = sequence.stated_buffer();
    let lower = |value: u32, [bits, _]: [u32; 2]| value & ((1 << bits) - 1);
    let mut out = BitWriter::default();
    out.start_code(SEQUENCE_START);
    out.put(sequence.width & SIDE_MASK, SIDE_BITS);
    out.put(sequence.height & SIDE_MASK, SIDE_BITS);
    out.put(SQUARE_SAMPLES, 4);
    out.put(frame_rate.code, 4);
    out.put(lower(bit_rate, BIT_RATE_BITS), BIT_RATE_BITS[0]);
    out.flag(true);
    out.put(lower(buffer, BUFFER_BITS), BUFFER_BITS[0]);
    out.flag(false);
    out.flag(true);
    for _ in 0..MATRIX_SIZE {
        out.put(FLAT_WEIGHT, WEIGHT_BITS);
    }
    out.flag(false);
    out.align();
    out.start_code(EXTENSION_START);
    out.put(SEQUENCE_EXTENSION_ID, 4);
    out.put(level(sequence), 8);
    out.flag(true);
    out.put(CHROMA_420, 2);
    out.put(sequence.width >> SIDE_BITS, 2);
    out.put(sequence.height >> SIDE_BITS, 2);
    out.put(bit_rate >> BIT_RATE_BITS[0], BIT_RATE_BITS[1]);
    out.flag(true);
    out.put(buffer >> BUFFER_BITS[0], BUFFER_BITS[1]);
    out.flag(!sequence.reorder); // low delay: nothing waits for its turn
    out.put(frame_rate.numerator, 2);
    out.put(frame_rate.denominator, 5);
    out.align();
    display_extension(&mut out, sequence, color_codes);
    out.into_bytes()
}

fn display_extension(out: &mut BitWriter, sequence: Sequence, color_codes: [u8; 3]) {
    out.start_code(EXTENSION_START);
    out.put(DISPLAY_EXTENSION_ID, 4);
    out.put(UNSPECIFIED_FORMAT, 3);
    out.flag(true);
    for code in allowed_in_mpeg(color_codes) {
        out.put(u32::from(code), 8);
    }
    out.put(sequence.width, DISPLAY_SIDE_BITS);
    out.flag(true);
    out.put(sequence.height, DISPLAY_SIDE_BITS);
    out.align();
}

pub fn group_header(out: &mut BitWriter) {
    out.start_code(GROUP_START);
    // time code of zeros with its marker bit, then a closed group
    out.put(1 << 12, 25);
    out.flag(true);
    out.flag(false);
    out.align();
}

/// Codes of the ranges of vectors, horizontal and vertical ones into the pictures before and after.
#[derive(Clone, Copy)]
pub struct Ranges(pub [[u32; 2]; 2]);

impl Ranges {
    pub fn of(fields: &[Vec<Vector>; 2]) -> Self {
        Self(std::array::from_fn(|direction| {
            std::array::from_fn(|axis| range_of(&fields[direction], axis))
        }))
    }
}

pub struct PictureHeader<'a> {
    /// Number since the header of the group, in the order of showing.
    pub index: u64,
    pub kind: Kind<'a>,
    pub ranges: Ranges,
    pub dc_precision: DcPrecision,
    /// Intra blocks have codes of the second table.
    pub has_second_table: bool,
    /// The quantiser scale is not linear.
    pub has_coarse_scale: bool,
}

impl PictureHeader<'_> {
    pub fn write(&self, out: &mut BitWriter) {
        let (kind, directions) = match self.kind {
            Kind::Key => (INTRA_PICTURE, 0),
            Kind::Predicted(_) => (PREDICTED_PICTURE, 1),
            Kind::Between(_) => (BIDIRECTIONAL_PICTURE, 2),
        };
        out.start_code(PICTURE_START);
        out.put((self.index % REFERENCE_MODULO) as u32, 10);
        out.put(kind, 3);
        out.put(UNKNOWN_VBV_DELAY, 16);
        for _ in 0..directions {
            out.flag(false);
            out.put(RANGE_IN_EXTENSION, 3);
        }
        out.align();
        out.start_code(EXTENSION_START);
        out.put(PICTURE_EXTENSION_ID, 4);
        for (direction, ranges) in self.ranges.0.into_iter().enumerate() {
            for range in ranges {
                out.put(if direction < directions { range } else { UNUSED_CODE }, 4);
            }
        }
        out.put(self.dc_precision.0, 2);
        out.put(FRAME_STRUCTURE, 2);
        out.flag(true); // top field first
        out.flag(true); // only frame prediction and frame transforms
        out.flag(false); // concealment vectors
        out.flag(self.has_coarse_scale);
        out.flag(self.has_second_table);
        out.flag(false); // zigzag scan
        out.flag(false); // repeat first field
        out.flag(true); // 4:2:0 chroma
        out.flag(true); // progressive frame
        out.flag(false); // composite display
        out.align();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_colours_make_no_start_code() {
        let sequence = Sequence {
            width: 720,
            height: 480,
            frames_per_second: 24.0,
            reorder: false,
            buffer: None,
        };
        let header = sequence_header(sequence, [0, 0, 1]);
        let codes: Vec<u8> = header
            .windows(4)
            .filter(|bytes| bytes.starts_with(&[0, 0, 1]))
            .map(|bytes| bytes[3])
            .collect();
        assert_eq!(codes, [SEQUENCE_START, EXTENSION_START, EXTENSION_START]);
    }

    #[test]
    fn headers_tell_the_buffer() {
        /// Bits from a place of the header, the first one behind its start code.
        fn read(header: &[u8], start: usize, places: std::ops::Range<usize>) -> u32 {
            places.fold(0, |value, place| {
                let byte = header[start + 4 + place / 8];
                value << 1 | u32::from(byte >> (7 - place % 8) & 1)
            })
        }

        let mut sequence = Sequence {
            width: 720,
            height: 576,
            frames_per_second: 25.0,
            reorder: true,
            buffer: None,
        };
        let stated = |sequence: Sequence| {
            let header = sequence_header(sequence, [1; 3]);
            let extension = (4..header.len()).find(|&at| header[at..].starts_with(&[0, 0, 1, EXTENSION_START]));
            let extension = extension.unwrap();
            let bit_rate = read(&header, extension, 19..31) << 18 | read(&header, 0, 32..50);
            let buffer = read(&header, extension, 32..40) << 10 | read(&header, 0, 51..61);
            (bit_rate, buffer, read(&header, extension, 4..12))
        };
        assert_eq!(stated(sequence), (0x3FFFF, 112, 0x48));
        let of = |bits, bits_per_second| Some(DecoderBuffer { bits, bits_per_second });
        sequence.buffer = of(1_835_008, 8_000_001);
        assert_eq!(stated(sequence), (20_001, 112, 0x48));
        sequence.buffer = of(1_835_008, 15_000_001);
        assert_eq!(stated(sequence), (37_501, 112, 0x46));
        sequence.buffer = of(20_000_000, 200_000_000);
        assert_eq!(stated(sequence), (500_000, 1221, 0x44));
    }
}
