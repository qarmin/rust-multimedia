//! Frame and picture headers, SMPTE RDD 36, sections 5.1 and 5.2.

use super::codes::COEFFICIENTS;
use crate::decoders::common::{
    error::{Error, Result},
    media::{Chroma, ColorInfo, UNKNOWN_COLOR},
    reader::ByteReader,
};

const IDENTIFIER: [u8; 4] = *b"icpf";
/// Size and identifier, which Matroska leaves out.
const PREFIX: usize = 8;
const MAX_VERSION: u8 = 1;
const DEFAULT_WEIGHT: u8 = 4;
const HEADER: &str = "ProRes frame header";
const PICTURE: &str = "ProRes picture header";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fields {
    Progressive,
    TopFirst,
    BottomFirst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Alpha {
    None,
    Eight,
    Sixteen,
}

/// Quantizer weights row by row.
pub(super) type Weights = [u8; COEFFICIENTS];

#[derive(Clone, Debug)]
pub(super) struct FrameHeader {
    pub(super) size: (u32, u32),
    pub(super) chroma: Chroma,
    pub(super) fields: Fields,
    pub(super) color: ColorInfo,
    pub(super) alpha: Alpha,
    pub(super) luma_weights: Weights,
    pub(super) chroma_weights: Weights,
}

impl FrameHeader {
    /// Returns the header and the pictures behind it.
    pub(super) fn parse(data: &[u8], offset: u64) -> Result<(Self, ByteReader<'_>)> {
        let mut frame = data;
        let mut frame_offset = offset;
        if data.get(4..PREFIX) == Some(&IDENTIFIER) {
            let size = ByteReader::new(data, offset, HEADER).u32_be()? as usize;
            let frame_data = data.get(PREFIX..size).ok_or(Error::Truncated {
                what: "ProRes frame",
                offset,
            })?;
            frame = frame_data;
            frame_offset += PREFIX as u64;
        }
        let mut whole = ByteReader::new(frame, frame_offset, HEADER);
        let size = usize::from(whole.u16_be()?);
        let mut reader = ByteReader::new(whole.bytes(size.saturating_sub(2))?, frame_offset + 2, HEADER);
        reader.skip(1)?;
        if reader.u8()? > MAX_VERSION {
            return Err(Error::Unsupported("version of ProRes".to_owned()));
        }
        reader.skip(4)?;
        let size = (u32::from(reader.u16_be()?), u32::from(reader.u16_be()?));
        let flags = reader.u8()?;
        let chroma = match flags >> 6 {
            2 => Chroma::Yuv422,
            3 => Chroma::Yuv444,
            _ => return Err(reader.malformed()),
        };
        let fields = match flags >> 2 & 3 {
            0 => Fields::Progressive,
            1 => Fields::TopFirst,
            2 => Fields::BottomFirst,
            _ => return Err(reader.malformed()),
        };
        reader.skip(1)?;
        // zero means unknown here, unlike in H.273
        let mut codes = [reader.u8()?, reader.u8()?, reader.u8()?];
        for code in codes.iter_mut().filter(|code| **code == 0) {
            *code = UNKNOWN_COLOR;
        }
        let color = ColorInfo::from_h273(false, codes);
        let alpha = match reader.u8()? & 0xF {
            0 => Alpha::None,
            1 => Alpha::Eight,
            2 => Alpha::Sixteen,
            _ => return Err(reader.malformed()),
        };
        reader.skip(1)?;
        let loaded = reader.u8()?;
        let mut weights =
            |is_loaded, default| -> Result<Weights> { if is_loaded { reader.array() } else { Ok(default) } };
        let luma_weights = weights(loaded & 2 != 0, [DEFAULT_WEIGHT; COEFFICIENTS])?;
        let chroma_weights = weights(loaded & 1 != 0, luma_weights)?;
        if size.0 == 0 || size.1 == 0 {
            return Err(reader.malformed());
        }
        let header = Self {
            size,
            chroma,
            fields,
            color,
            alpha,
            luma_weights,
            chroma_weights,
        };
        Ok((header, whole))
    }
}

/// One frame or field.
pub(super) struct PictureData<'a> {
    /// Largest number of macroblocks in a slice.
    pub(super) slice_size: usize,
    /// Sizes of the slices, two bytes each, then the slices.
    pub(super) content: &'a [u8],
    pub(super) offset: u64,
}

impl<'a> PictureData<'a> {
    pub(super) fn parse(reader: &mut ByteReader<'a>) -> Result<Self> {
        let offset = reader.offset();
        let mut header = ByteReader::new(reader.clone().rest(), offset, PICTURE);
        let header_size = usize::from(header.u8()? >> 3);
        let size = header.u32_be()? as usize;
        header.skip(2)?;
        let slice_size = 1 << (header.u8()? >> 4 & 3);
        let picture = reader.bytes(size)?;
        Ok(Self {
            slice_size,
            content: picture
                .get(header_size..)
                .ok_or(Error::Malformed { what: PICTURE, offset })?,
            offset: offset + header_size as u64,
        })
    }
}
