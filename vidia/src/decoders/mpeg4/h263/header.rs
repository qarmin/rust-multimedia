//! Headers of the pictures of H.263 and of the variant of Sorenson.

use super::vectors::VectorRange;
use crate::decoders::{
    common::blocks::bits::BitReader,
    mpeg4::{
        block::{EscapedLevel, ShortCodes},
        header::Refusal,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// ITU-T H.263 with some of its optional modes.
    Itu,
    /// Sorenson H.263 (`FLV1`) of Flash.
    Sorenson,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) is_intra: bool,
    /// No other picture is predicted from this one.
    pub(super) is_disposable: bool,
    /// Averages of samples are rounded down.
    pub(super) round_down: bool,
    pub(super) quantizer: i32,
    /// Coefficients without a code say how long they are.
    pub(super) has_level_sizes: bool,
    /// The headers of groups of blocks name a bitstream.
    pub(super) has_streams: bool,
    pub(super) modes: Modes,
    /// What the longer headers of the next pictures may leave out.
    pub(super) lasting: Option<Lasting>,
}

/// Settings of a longer header that last until another one replaces them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Lasting {
    size: (u32, u32),
    has_own_clock: bool,
    modes: Modes,
}

/// The optional modes that a picture uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Modes {
    /// Annex D.
    pub(super) vectors: VectorRange,
    /// Annex F.
    pub(super) has_overlap: bool,
    /// Annex I.
    pub(super) predicts_intra: bool,
    /// Annex J.
    pub(super) has_deblocking: bool,
    /// Bits of the address of a macroblock if slices take the place of groups of blocks (annex K).
    pub(super) slice_address_bits: Option<u32>,
    /// Annex S.
    pub(super) has_alternative_codes: bool,
    /// Annex T.
    pub(super) has_modified_quantizer: bool,
}

/// Bits of the longer header of version 2 that switch modes on.
mod mode_flags {
    pub(super) const UNRESTRICTED_VECTORS: u32 = 1 << 9;
    pub(super) const ADVANCED_PREDICTION: u32 = 1 << 7;
    pub(super) const INTRA_PREDICTION: u32 = 1 << 6;
    pub(super) const DEBLOCKING: u32 = 1 << 5;
    pub(super) const SLICES: u32 = 1 << 4;
    pub(super) const ALTERNATIVE_CODES: u32 = 1 << 1;
    pub(super) const MODIFIED_QUANTIZER: u32 = 1;
    pub(super) const KNOWN: u32 = UNRESTRICTED_VECTORS
        | ADVANCED_PREDICTION
        | INTRA_PREDICTION
        | DEBLOCKING
        | SLICES
        | ALTERNATIVE_CODES
        | MODIFIED_QUANTIZER;
}

const START_CODE: u32 = 0b10_0000;
const START_CODE_BITS: u32 = 22;
const SORENSON_START_CODE_BITS: u32 = 17;

const SUB_QCIF: (u32, u32) = (128, 96);
const QCIF: (u32, u32) = (176, 144);
const CIF: (u32, u32) = (352, 288);
const CIF_4: (u32, u32) = (704, 576);
const CIF_16: (u32, u32) = (1408, 1152);

const NO_START: Refusal = Refusal::Malformed("H.263 packet without a start code");
const BAD_SIZE: Refusal = Refusal::Malformed("size of an H.263 picture");

impl Header {
    /// `lasting` are the settings of the picture before.
    pub(super) fn parse(bits: &mut BitReader<'_>, dialect: Dialect, lasting: Option<Lasting>) -> Result<Self, Refusal> {
        let header = match dialect {
            Dialect::Itu => Self::parse_itu(bits, lasting)?,
            Dialect::Sorenson => Self::parse_sorenson(bits)?,
        };
        // supplemental information
        while bits.flag() {
            if bits.is_overread() {
                break;
            }
            bits.skip(8);
        }
        if bits.is_overread() {
            return Err(Refusal::Malformed("end inside the header of an H.263 picture"));
        }
        if header.quantizer == 0 {
            return Err(Refusal::Malformed("quantizer of an H.263 picture"));
        }
        if header.width == 0 || header.height == 0 {
            return Err(BAD_SIZE);
        }
        Ok(header)
    }

    fn parse_itu(bits: &mut BitReader<'_>, lasting: Option<Lasting>) -> Result<Self, Refusal> {
        const EXTENDED: u32 = 7;
        const OPTIONAL_MODES: Refusal = Refusal::Unsupported("H.263 with optional modes");
        if bits.read(START_CODE_BITS) != START_CODE {
            return Err(NO_START);
        }
        bits.skip(8);
        if bits.read(2) != 0b10 {
            return Err(Refusal::Malformed("type of an H.263 picture"));
        }
        // split screen, document camera, release of a frozen picture
        bits.skip(3);
        let format = bits.read(3);
        if format == EXTENDED {
            return Self::parse_extended(bits, lasting);
        }
        let (width, height) = standard_size(format)?;
        let is_intra = !bits.flag();
        let vectors = if bits.flag() {
            VectorRange::Double
        } else {
            VectorRange::Short
        };
        let has_arithmetic_coding = bits.flag();
        let has_overlap = bits.flag();
        let has_pairs_of_pictures = bits.flag();
        if has_arithmetic_coding || has_pairs_of_pictures {
            return Err(OPTIONAL_MODES);
        }
        let quantizer = bits.read(5) as i32;
        let has_streams = bits.flag();
        if has_streams {
            bits.skip(2);
        }
        Ok(Self {
            width,
            height,
            is_intra,
            is_disposable: false,
            round_down: false,
            quantizer,
            has_level_sizes: false,
            has_streams,
            modes: Modes {
                vectors,
                has_overlap,
                ..Modes::default()
            },
            lasting: None,
        })
    }

    /// The longer header of version 2, which is also needed for sizes that have no number.
    fn parse_extended(bits: &mut BitReader<'_>, lasting: Option<Lasting>) -> Result<Self, Refusal> {
        const CUSTOM_SIZE: u32 = 6;
        const OWN_ASPECT_RATIO: u32 = 15;
        const SHORT_HEADER: u32 = 0;
        const FULL_HEADER: u32 = 1;
        const OPTIONAL_MODES: Refusal = Refusal::Unsupported("H.263 with optional modes");
        const BAD_TYPE: Refusal = Refusal::Malformed("extended type of an H.263 picture");
        let is_full = match bits.read(3) {
            SHORT_HEADER => false,
            FULL_HEADER => true,
            _ => return Err(BAD_TYPE),
        };
        let (format, has_own_clock, flags) = if is_full {
            let settings = (bits.read(3), bits.flag(), bits.read(10));
            // a one and three zeros that keep start codes out
            if bits.read(4) != 0b1000 {
                return Err(BAD_TYPE);
            }
            settings
        } else {
            (0, false, 0)
        };
        let is_intra = match bits.read(3) {
            0 => true,
            1 => false,
            2..=5 => return Err(OPTIONAL_MODES),
            _ => return Err(BAD_TYPE),
        };
        let changes_reference = bits.read(2) != 0;
        let round_down = bits.flag();
        if bits.read(3) != 1 {
            return Err(BAD_TYPE);
        }
        if flags & !mode_flags::KNOWN != 0 || changes_reference {
            return Err(OPTIONAL_MODES);
        }
        let has_streams = bits.flag();
        if has_streams {
            bits.skip(2);
        }
        if !is_full {
            let lasting = lasting.ok_or(Refusal::Unsupported(
                "H.263 picture that takes its settings from one that is missing",
            ))?;
            if lasting.has_own_clock {
                // the upper bits of the time
                bits.skip(2);
            }
            return Ok(Self::of_extended(bits, lasting, is_intra, round_down, has_streams));
        }
        let size = if format == CUSTOM_SIZE {
            let aspect_ratio = bits.read(4);
            let width = (bits.read(9) + 1) * 4;
            bits.skip(1);
            let height = bits.read(9) * 4;
            if aspect_ratio == OWN_ASPECT_RATIO {
                bits.skip(16);
            }
            (width, height)
        } else {
            standard_size(format)?
        };
        if has_own_clock {
            // its rate and the upper bits of the time
            bits.skip(8 + 2);
        }
        let lasting = Lasting {
            size,
            has_own_clock,
            modes: Modes::parse(bits, flags, size)?,
        };
        Ok(Self::of_extended(bits, lasting, is_intra, round_down, has_streams))
    }

    /// Reads the quantizer, which comes behind all settings.
    fn of_extended(
        bits: &mut BitReader<'_>,
        lasting: Lasting,
        is_intra: bool,
        round_down: bool,
        has_streams: bool,
    ) -> Self {
        Self {
            width: lasting.size.0,
            height: lasting.size.1,
            is_intra,
            is_disposable: false,
            round_down,
            quantizer: bits.read(5) as i32,
            has_level_sizes: false,
            has_streams,
            modes: lasting.modes,
            lasting: Some(lasting),
        }
    }

    fn parse_sorenson(bits: &mut BitReader<'_>) -> Result<Self, Refusal> {
        const DISPOSABLE: u32 = 2;
        if bits.read(SORENSON_START_CODE_BITS) != 1 {
            return Err(NO_START);
        }
        let version = bits.read(5);
        if version > 1 {
            return Err(Refusal::Malformed("version of a Sorenson H.263 picture"));
        }
        bits.skip(8);
        let (width, height) = match bits.read(3) {
            0 => (bits.read(8), bits.read(8)),
            1 => (bits.read(16), bits.read(16)),
            2 => CIF,
            3 => QCIF,
            4 => SUB_QCIF,
            5 => (320, 240),
            6 => (160, 120),
            _ => return Err(BAD_SIZE),
        };
        let kind = bits.read(2);
        if kind > DISPOSABLE {
            return Err(Refusal::Malformed("type of a Sorenson H.263 picture"));
        }
        // whether a player should smooth the edges of the blocks
        bits.skip(1);
        Ok(Self {
            width,
            height,
            is_intra: kind == 0,
            is_disposable: kind == DISPOSABLE,
            round_down: false,
            quantizer: bits.read(5) as i32,
            has_level_sizes: version == 1,
            has_streams: false,
            modes: Modes::default(),
            lasting: None,
        })
    }

    pub(super) const fn codes(&self) -> ShortCodes {
        ShortCodes {
            escapes: if self.has_level_sizes {
                EscapedLevel::Sized
            } else if self.modes.has_modified_quantizer {
                EscapedLevel::ByteOrLonger
            } else {
                EscapedLevel::Byte
            },
            has_alternative: self.modes.has_alternative_codes,
        }
    }

    pub(super) const fn columns(&self) -> usize {
        self.width.div_ceil(16) as usize
    }

    pub(super) const fn rows(&self) -> usize {
        self.height.div_ceil(16) as usize
    }

    /// Rows of macroblocks in a group of blocks, which may start with a header.
    pub(super) const fn group_rows(&self) -> usize {
        match self.height {
            ..=400 => 1,
            401..=800 => 2,
            _ => 4,
        }
    }
}

impl Modes {
    /// Reads what the longer header says about the modes that `flags` switches on.
    fn parse(bits: &mut BitReader<'_>, flags: u32, (width, height): (u32, u32)) -> Result<Self, Refusal> {
        let has = |flag: u32| flags & flag != 0;
        let vectors = if has(mode_flags::UNRESTRICTED_VECTORS) {
            // whether tables D.1 and D.2 limit the vectors or only the size of the picture does
            if !bits.flag() && !bits.flag() {
                return Err(Refusal::Malformed("range of the vectors of an H.263 picture"));
            }
            VectorRange::Long
        } else {
            VectorRange::Short
        };
        let slice_address_bits = if has(mode_flags::SLICES) {
            if bits.read(2) != 0 {
                return Err(Refusal::Unsupported(
                    "H.263 with rectangular slices or slices in any order",
                ));
            }
            Some(address_bits(width.div_ceil(16) * height.div_ceil(16))?)
        } else {
            None
        };
        Ok(Self {
            vectors,
            has_overlap: has(mode_flags::ADVANCED_PREDICTION),
            predicts_intra: has(mode_flags::INTRA_PREDICTION),
            has_deblocking: has(mode_flags::DEBLOCKING),
            slice_address_bits,
            has_alternative_codes: has(mode_flags::ALTERNATIVE_CODES),
            has_modified_quantizer: has(mode_flags::MODIFIED_QUANTIZER),
        })
    }
}

/// Table K.2, by the number of macroblocks.
const fn address_bits(macroblocks: u32) -> Result<u32, Refusal> {
    Ok(match macroblocks {
        ..=48 => 6,
        49..=99 => 7,
        100..=396 => 9,
        397..=1584 => 11,
        1585..=6336 => 13,
        6337..=9216 => 14,
        _ => return Err(Refusal::Unsupported("size of an H.263 picture with slices")),
    })
}

const fn standard_size(format: u32) -> Result<(u32, u32), Refusal> {
    Ok(match format {
        1 => SUB_QCIF,
        2 => QCIF,
        3 => CIF,
        4 => CIF_4,
        5 => CIF_16,
        _ => return Err(BAD_SIZE),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Packs fields of a value and a number of bits.
    pub(in crate::decoders::mpeg4::h263) fn pack(fields: &[(u64, u32)]) -> Vec<u8> {
        let bits: Vec<u8> = fields
            .iter()
            .flat_map(|&(value, count)| (0..count).rev().map(move |bit| (value >> bit & 1) as u8))
            .collect();
        bits.chunks(8)
            .map(|chunk| (0..8).fold(0, |byte, bit| byte << 1 | chunk.get(bit).copied().unwrap_or(0)))
            .collect()
    }

    /// Fields up to the size, with these optional modes.
    fn extended(modes: u64) -> Vec<(u64, u32)> {
        let start = [(0b10_0000, 22), (0, 8), (0b10, 2), (0, 3), (7, 3)];
        let kind = [
            (1, 3),
            (6, 3),
            (0, 1),
            (modes, 10),
            (0b1000, 4),
            (1, 3),
            (0, 2),
            (1, 1),
            (1, 3),
        ];
        // one bitstream, square samples, 200x100
        let size = [(0, 1), (1, 4), (49, 9), (1, 1), (25, 9)];
        [&start[..], &kind, &size, &[(9, 5), (0, 1)]].concat()
    }

    #[test]
    fn extended_header_has_a_size_of_its_own() {
        let header = Header::parse(&mut BitReader::new(&pack(&extended(0))), Dialect::Itu, None).unwrap();
        assert_eq!((header.width, header.height, header.quantizer), (200, 100, 9));
        assert!(!header.is_intra && header.round_down);
    }

    #[test]
    fn optional_modes_are_unsupported_not_damage() {
        let refusal = Header::parse(&mut BitReader::new(&pack(&extended(1 << 8))), Dialect::Itu, None);
        assert!(matches!(refusal, Err(Refusal::Unsupported(_))));
    }

    #[test]
    fn modes_tell_their_settings_behind_the_size() {
        let modes = mode_flags::KNOWN;
        let mut fields = extended(modes.into());
        let settings = fields.len() - 2;
        // vectors of any length, slices in their order
        fields.insert(settings, (0b01, 2));
        fields.insert(settings + 1, (0, 2));
        let header = Header::parse(&mut BitReader::new(&pack(&fields)), Dialect::Itu, None).unwrap();
        assert_eq!((header.width, header.height, header.quantizer), (200, 100, 9));
        let expected = Modes {
            vectors: VectorRange::Long,
            has_overlap: true,
            predicts_intra: true,
            has_deblocking: true,
            slice_address_bits: Some(7),
            has_alternative_codes: true,
            has_modified_quantizer: true,
        };
        assert_eq!(header.modes, expected);
        fields[settings + 1] = (0b10, 2);
        let refusal = Header::parse(&mut BitReader::new(&pack(&fields)), Dialect::Itu, None);
        assert!(matches!(refusal, Err(Refusal::Unsupported(_))));
    }

    #[test]
    fn short_headers_keep_the_settings_of_a_full_one() {
        let start = [(0b10_0000, 22), (0, 8), (0b10, 2), (0, 3), (7, 3)];
        let kind = [(0, 3), (1, 3), (0, 2), (0, 1), (1, 3)];
        let data = pack(&[&start[..], &kind, &[(0, 1), (12, 5), (0, 1)]].concat());
        let parse = |data: &[u8], lasting| Header::parse(&mut BitReader::new(data), Dialect::Itu, lasting);
        let full = parse(&pack(&extended(mode_flags::DEBLOCKING.into())), None).unwrap();
        let short = parse(&data, full.lasting).unwrap();
        assert_eq!((short.width, short.height, short.quantizer), (200, 100, 12));
        assert!(short.modes.has_deblocking && !short.is_intra && !short.round_down);
        assert_eq!(short.lasting, full.lasting);
        assert!(matches!(parse(&data, None), Err(Refusal::Unsupported(_))));
    }

    #[test]
    fn sorenson_header_tells_the_size_in_bytes_or_words() {
        let fields = |kind, size: [(u64, u32); 2]| {
            pack(
                &[
                    &[(1, 17), (1, 5), (0, 8), (kind, 3)],
                    &size[..],
                    &[(2, 2), (0, 1), (5, 5), (0, 1)],
                ]
                .concat(),
            )
        };
        for data in [fields(0, [(150, 8), (86, 8)]), fields(1, [(150, 16), (86, 16)])] {
            let header = Header::parse(&mut BitReader::new(&data), Dialect::Sorenson, None).unwrap();
            assert_eq!((header.width, header.height), (150, 86));
            assert!(header.is_disposable && header.has_level_sizes);
            assert!(super::super::is_sorenson_disposable(&data));
        }
    }
}
