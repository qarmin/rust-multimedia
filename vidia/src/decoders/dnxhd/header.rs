//! The header of a coding unit, SMPTE ST 2019-1, section 7.2 and annex C.

use super::{
    codes::COEFFICIENTS,
    tables::{self, Codes, Weights},
};
use crate::decoders::common::{
    error::{Error, Result},
    media::{Chroma, ColorInfo, Matrix},
};

pub(super) const MACROBLOCK: usize = 16;
const GEOMETRY: &str = "DNxHD header";
const MIN_HEADER: usize = 0x280;
const INDICES_AT: usize = 0x170;
/// The first bytes of a header: a size below 64 kilobytes and one of three versions.
const PREFIX: usize = 5;
const MAX_VERSION: u8 = 3;
const SIGNATURE: usize = END_OF_UNIT.len();
const END_OF_UNIT: [u8; 4] = [0x60, 0x0D, 0xC0, 0xDE];
/// Where the compression ID of a coding unit is.
pub const COMPRESSION_ID_AT: usize = 0x28;
const SCAN_AT: usize = 0x22;

/// What one compression ID stands for, tables C.1 and C.2.
pub(super) struct Profile {
    pub(super) codes: &'static Codes,
    pub(super) luma_weights: &'static Weights,
    pub(super) chroma_weights: &'static Weights,
    /// Shift of the inverse quantization.
    pub(super) shift: u32,
    /// Bytes of a coding unit, zero when they depend on the size of the picture.
    unit_size: usize,
}

const FINE: u32 = 3;
const COARSE: u32 = 5;

const fn profile(
    codes: &'static Codes,
    weights: [&'static [u8; COEFFICIENTS]; 2],
    shift: u32,
    unit_size: usize,
) -> Profile {
    let [luma_weights, chroma_weights] = weights;
    Profile {
        codes,
        luma_weights,
        chroma_weights,
        shift,
        unit_size,
    }
}

const ID_RGB_HD: u32 = 1256;
const ID_NARROW_FIELDS: u32 = 1244;
const ID_NARROW_720: u32 = 1258;
const ID_NARROW_1080: u32 = 1259;
const ID_ADAPTIVE_FIELDS: u32 = 1260;
const ID_444: u32 = 1270;

impl Profile {
    const fn of(id: u32) -> Option<Self> {
        use tables::{
            ALL_D11, CHROMA_D1, CHROMA_D2, CHROMA_D3, CHROMA_D4, CHROMA_D5, CHROMA_D6, CHROMA_D7, CHROMA_D8, CHROMA_D9,
            CHROMA_D10, CODES_E1, CODES_E4, CODES_E7, CODES_E10, CODES_E13, CODES_E16, LUMA_D1, LUMA_D2, LUMA_D3,
            LUMA_D4, LUMA_D5, LUMA_D6, LUMA_D7, LUMA_D8, LUMA_D9, LUMA_D10,
        };
        Some(match id {
            1235 => profile(&CODES_E1, [&LUMA_D1, &CHROMA_D1], FINE, 917_504),
            1237 => profile(&CODES_E4, [&LUMA_D2, &CHROMA_D2], COARSE, 606_208),
            1238 => profile(&CODES_E7, [&LUMA_D3, &CHROMA_D3], COARSE, 917_504),
            1241 => profile(&CODES_E1, [&LUMA_D4, &CHROMA_D4], FINE, 458_752),
            1242 => profile(&CODES_E4, [&LUMA_D5, &CHROMA_D5], COARSE, 303_104),
            1243 => profile(&CODES_E7, [&LUMA_D6, &CHROMA_D6], COARSE, 458_752),
            ID_NARROW_FIELDS => profile(&CODES_E4, [&LUMA_D7, &CHROMA_D7], COARSE, 303_104),
            1250 => profile(&CODES_E10, [&LUMA_D8, &CHROMA_D8], FINE, 458_752),
            1251 => profile(&CODES_E13, [&LUMA_D9, &CHROMA_D9], COARSE, 458_752),
            1252 => profile(&CODES_E16, [&LUMA_D10, &CHROMA_D10], COARSE, 303_104),
            1253 => profile(&CODES_E4, [&LUMA_D2, &CHROMA_D2], COARSE, 188_416),
            ID_RGB_HD => profile(&CODES_E1, [&ALL_D11, &ALL_D11], COARSE, 1_835_008),
            ID_NARROW_720 => profile(&CODES_E16, [&LUMA_D10, &CHROMA_D10], COARSE, 212_992),
            ID_NARROW_1080 => profile(&CODES_E4, [&LUMA_D2, &CHROMA_D2], COARSE, 417_792),
            ID_ADAPTIVE_FIELDS => profile(&CODES_E4, [&LUMA_D7, &CHROMA_D7], COARSE, 417_792),
            ID_444 => profile(&CODES_E1, [&ALL_D11, &ALL_D11], COARSE, 0),
            // table C.2 names D.1, but streams of independent encoders come out without ringing only with these
            1271 => profile(&CODES_E1, [&LUMA_D4, &CHROMA_D4], COARSE, 0),
            1272 => profile(&CODES_E7, [&LUMA_D3, &CHROMA_D3], COARSE, 0),
            1273 | 1274 => profile(&CODES_E4, [&LUMA_D2, &CHROMA_D2], COARSE, 0),
            _ => return None,
        })
    }
}

/// Some encoders give the width of the display where the samples are stored narrower than that.
const fn stored_width(id: u32, width: usize) -> usize {
    match id {
        ID_NARROW_720 => 960,
        ID_NARROW_FIELDS | ID_NARROW_1080 | ID_ADAPTIVE_FIELDS => 1440,
        _ => width,
    }
}

/// Which rows of the frame a coding unit has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rows {
    All,
    /// All, and macroblocks choose whether their blocks belong to one field.
    Adaptive,
    TopField,
    BottomField,
}

pub(super) struct Header<'a> {
    pub(super) profile: Profile,
    /// Of the whole frame.
    pub(super) size: (u32, u32),
    pub(super) rows: Rows,
    pub(super) bits: u32,
    pub(super) chroma: Chroma,
    pub(super) color: ColorInfo,
    /// Macroblocks may hold YCbCr all the same.
    pub(super) is_rgb: bool,
    pub(super) macroblock_rows: usize,
    pub(super) has_alpha: bool,
    /// As runs of differences, where the standard contradicts itself: section 7.3.1.2 and figure 50 disagree on which blocks have them.
    pub(super) is_alpha_lossless: bool,
    pub(super) has_checksum: bool,
    /// Where the rows of macroblocks begin in `payload`, four bytes each.
    indices: &'a [u8],
    pub(super) payload: &'a [u8],
    /// The whole unit.
    pub(super) unit: &'a [u8],
}

fn unsupported<T>(what: &str) -> Result<T> {
    Err(Error::Unsupported(format!("{what} of DNxHD")))
}

impl<'a> Header<'a> {
    /// `data` starts with the unit and may go on behind it.
    pub(super) fn parse(data: &'a [u8], offset: u64) -> Result<Self> {
        let malformed = || Error::Malformed { what: GEOMETRY, offset };
        let truncated = || Error::Truncated {
            what: "DNxHD frame",
            offset,
        };
        let start = data.get(..MIN_HEADER).ok_or_else(truncated)?;
        let half = |at: usize| usize::from(u16::from_be_bytes([start[at], start[at + 1]]));
        let header_size = half(2);
        if start[..2] != [0; 2] || header_size < MIN_HEADER || !(1..=MAX_VERSION).contains(&start[PREFIX - 1]) {
            return Err(malformed());
        }
        let id = (half(COMPRESSION_ID_AT) as u32) << 16 | half(COMPRESSION_ID_AT + 2) as u32;
        let Some(profile) = Profile::of(id) else {
            return unsupported(&format!("compression ID {id}"));
        };
        let (coding, alpha, depth, scan, control) = (start[6], start[7], start[0x21], start[SCAN_AT], start[0x2C]);
        let bits = match depth >> 5 {
            1 => 8,
            2 => 10,
            3 => 12,
            _ => return Err(malformed()),
        };
        let chroma = match control >> 5 & 3 {
            _ if id == ID_RGB_HD => Chroma::Yuv444,
            0 => Chroma::Yuv422,
            1 => Chroma::Yuv420,
            2 => Chroma::Yuv444,
            _ => return Err(malformed()),
        };
        let is_rgb = control & 1 != 0;
        if is_rgb && chroma != Chroma::Yuv444 {
            return Err(malformed());
        }
        let matrix = match control >> 1 & 3 {
            _ if is_rgb => Matrix::Identity,
            0 => Matrix::Bt709,
            3 => Matrix::Unspecified,
            _ => Matrix::Bt2020,
        };
        let macroblock_rows = half(0x16C);
        let (lines, width) = (half(0x18), stored_width(id, half(0x1A)));
        let is_interlaced = scan & 4 != 0;
        let has_fields = is_interlaced && control & 0x80 == 0 && id != ID_ADAPTIVE_FIELDS;
        // the lines are those of a field, but some encoders write those of the frame
        let covered = macroblock_rows * MACROBLOCK * (1 + usize::from(has_fields));
        let height = [2 * lines, lines]
            .into_iter()
            .skip(usize::from(!is_interlaced))
            .find(|height| (*height..height + MACROBLOCK * (1 + usize::from(has_fields))).contains(&covered))
            .filter(|&height| height > 0 && width > 0)
            .ok_or_else(malformed)?;
        let rows = match (has_fields, start[5] & 3) {
            (false, _) if id == ID_ADAPTIVE_FIELDS || coding & 0x20 != 0 => Rows::Adaptive,
            (false, _) => Rows::All,
            (true, 3) => Rows::BottomField,
            (true, _) => Rows::TopField,
        };
        let unit_size = if profile.unit_size == 0 {
            data.len()
        } else {
            profile.unit_size
        };
        let unit = data.get(..unit_size).ok_or_else(truncated)?;
        let indices = unit
            .get(INDICES_AT..header_size)
            .and_then(|indices| indices.get(..4 * macroblock_rows))
            .ok_or_else(malformed)?;
        let payload = unit
            .get(header_size..unit_size.saturating_sub(SIGNATURE))
            .ok_or_else(truncated)?;
        Ok(Self {
            profile,
            size: (width as u32, height as u32),
            rows,
            bits,
            chroma,
            color: ColorInfo::of_matrix(false, matrix),
            is_rgb,
            macroblock_rows,
            has_alpha: alpha & 1 != 0,
            is_alpha_lossless: alpha & 2 != 0,
            has_checksum: coding & 0x10 != 0,
            indices,
            payload,
            unit,
        })
    }

    /// First and last byte of a row of macroblocks in the payload.
    pub(super) fn row(&self, row: usize) -> Option<(usize, &'a [u8])> {
        let index = |row: usize| {
            let index = self.indices.as_chunks::<4>().0.get(row)?;
            Some(u32::from_be_bytes(*index) as usize)
        };
        let start = index(row)?;
        let end = index(row + 1).unwrap_or(self.payload.len());
        Some((start, self.payload.get(start..end)?))
    }

    /// Bytes of the unit when other data may follow it, `None` when its end cannot be found.
    pub(super) fn size_of_unit(&self) -> Option<usize> {
        if !self.is_of_any_size() {
            return Some(self.unit.len());
        }
        let (last_row, _) = self.row(self.macroblock_rows.checked_sub(1)?)?;
        let payload_at = self.unit.len() - SIGNATURE - self.payload.len();
        let id = &self.unit[COMPRESSION_ID_AT..][..4];
        // stopping at the next header keeps the search short where many units have no end
        for (at, bytes) in self.unit.windows(4).enumerate().skip(payload_at + last_row) {
            if bytes == END_OF_UNIT {
                return Some(at + SIGNATURE);
            }
            let is_header = || {
                let start = &self.unit[at - COMPRESSION_ID_AT..];
                start[..2] == [0; 2] && (1..=MAX_VERSION).contains(&start[PREFIX - 1])
            };
            if bytes == id && is_header() {
                return None;
            }
        }
        None
    }

    /// `DNxHR`, whose units have no fixed size.
    pub(super) const fn is_of_any_size(&self) -> bool {
        self.profile.unit_size == 0
    }

    /// Whether the lines were taken at two times, even if both fields are in this unit.
    pub(super) const fn is_interlaced(&self) -> bool {
        self.unit[SCAN_AT] & 4 != 0
    }

    /// Whether only one of two fields is here.
    pub(super) const fn is_field(&self) -> bool {
        matches!(self.rows, Rows::TopField | Rows::BottomField)
    }
}
