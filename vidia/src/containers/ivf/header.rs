//! The header of the file, and what the frames tell in its place.

use super::frames::{Frame, has_frames};
use crate::{
    codecs::parameters,
    containers::fourcc,
    error::{Error, Result},
    media::{TimeBase, VideoCodec},
    reader::ByteReader,
};

pub(super) const MIN_HEADER: usize = 32;
#[cfg(feature = "rewrite")]
pub(super) const FRAME_COUNT_AT: usize = 24;
#[cfg(feature = "rewrite")]
const SIGNATURE: [u8; 4] = *b"DKIF";
/// Signature and version before the size of the header.
const HEADER_SIZE_AT: usize = 6;
/// For headers that lost it, as in streams without any.
const DEFAULT_TIME_BASE: TimeBase = TimeBase::new(1, 25);

const fn damaged() -> Error {
    Error::Malformed {
        what: "IVF header",
        offset: 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    /// Where the first frame is.
    pub(super) size: usize,
    pub(super) codec: VideoCodec,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) time_base: TimeBase,
}

impl Header {
    /// As it stands there, right or wrong.
    pub(super) fn read(data: &[u8]) -> Result<Self> {
        let mut header = ByteReader::new(data, 0, "IVF header");
        header.skip(HEADER_SIZE_AT)?;
        let size = usize::from(header.u16_le()?);
        let codec = fourcc::codec_of(header.array()?);
        let (width, height) = (u32::from(header.u16_le()?), u32::from(header.u16_le()?));
        let (denominator, numerator) = (header.u32_le()?, header.u32_le()?);
        header.skip(2 * size_of::<u32>())?;
        Ok(Self {
            size,
            codec,
            width,
            height,
            time_base: TimeBase::new(numerator, denominator),
        })
    }

    const fn has_times(&self) -> bool {
        self.time_base.numerator != 0 && self.time_base.denominator != 0
    }

    /// Replaces what cannot be right with what the frames tell, and returns what was damaged.
    pub(super) fn corrected(mut self, data: &[u8]) -> Result<(Self, Vec<Error>)> {
        let has_wrong_size = self.size != MIN_HEADER && !has_frames(data, self.size) && has_frames(data, MIN_HEADER);
        if has_wrong_size {
            self.size = MIN_HEADER;
        }
        let mut is_damaged = has_wrong_size;
        if self.size < MIN_HEADER {
            return Err(damaged());
        }
        if !self.has_times() {
            if !has_frames(data, self.size) {
                return Err(damaged());
            }
            self.time_base = DEFAULT_TIME_BASE;
            is_damaged = true;
        }
        let first = || Frame::at(data, self.size).and_then(|frame| recognised(data.get(frame.data())?));
        if let VideoCodec::Other(id) = self.codec
            && let Some((codec, size)) = first()
        {
            // an unusual name is no damage
            is_damaged |= !id.iter().all(u8::is_ascii_alphanumeric);
            self.codec = codec;
            (self.width, self.height) = size;
        }
        Ok((self, if is_damaged { vec![damaged()] } else { Vec::new() }))
    }

    /// For a file whose signature is lost: from its first picture that says what it is.
    #[cfg(feature = "repair")]
    pub(super) fn found(data: &[u8], start: usize) -> Option<Self> {
        /// Only a stream that begins in its middle has pictures in front of the first key picture.
        const MOST_FRAMES: usize = 1000;
        let frames = std::iter::successors(Frame::at(data, start), |frame| Frame::at(data, frame.end));
        let (codec, (width, height)) = frames
            .take(MOST_FRAMES)
            .find_map(|frame| recognised(data.get(frame.data())?))?;
        // when all else is as expected, only the signature was hit
        let is_whole = |header: &Self| {
            (header.size, header.codec, header.width, header.height) == (start, codec, width, height)
                && header.has_times()
        };
        let time_base = Self::read(data)
            .ok()
            .filter(is_whole)
            .map_or(DEFAULT_TIME_BASE, |header| header.time_base);
        Some(Self {
            size: start,
            codec,
            width,
            height,
            time_base,
        })
    }

    /// The bytes in front of the first frame of a new file.
    #[cfg(feature = "rewrite")]
    pub(super) fn to_bytes(self, data: &[u8]) -> Vec<u8> {
        const VERSION: u16 = 0;
        const ID_AT: usize = 8;
        if data.starts_with(&SIGNATURE) && Self::read(data).is_ok_and(|header| header == self) {
            return data.get(..self.size).unwrap_or_default().to_vec();
        }
        let id = match self.codec {
            VideoCodec::Vp8 => *b"VP80",
            VideoCodec::Vp9 => *b"VP90",
            VideoCodec::Av1 => *b"AV01",
            VideoCodec::Other(id) => id,
            // only the size or the times were wrong
            _ => data
                .get(ID_AT..)
                .and_then(<[u8]>::first_chunk)
                .copied()
                .unwrap_or_default(),
        };
        let side = |length: u32| u16::try_from(length).unwrap_or(u16::MAX).to_le_bytes();
        let mut header = Vec::with_capacity(MIN_HEADER);
        header.extend_from_slice(&SIGNATURE);
        header.extend_from_slice(&VERSION.to_le_bytes());
        header.extend_from_slice(&(MIN_HEADER as u16).to_le_bytes());
        header.extend_from_slice(&id);
        header.extend_from_slice(&side(self.width));
        header.extend_from_slice(&side(self.height));
        header.extend_from_slice(&self.time_base.denominator.to_le_bytes());
        header.extend_from_slice(&self.time_base.numerator.to_le_bytes());
        header.resize(MIN_HEADER, 0);
        header
    }
}

/// Codec and size when the frame is a key picture of one of the codecs that the format was made for.
fn recognised(frame: &[u8]) -> Option<(VideoCodec, (u32, u32))> {
    /// `temporal_delimiter_obu`, which every packet of AV1 begins with.
    const DELIMITER: [u8; 2] = [0x12, 0];
    if let Some(size) = size_of_vp8(frame) {
        return Some((VideoCodec::Vp8, size));
    }
    let codec = if frame.starts_with(&DELIMITER) {
        VideoCodec::Av1
    } else {
        VideoCodec::Vp9
    };
    let size = parameters::picture_size(codec, frame).filter(|&(width, height)| width > 0 && height > 0)?;
    Some((codec, size))
}

/// From a key frame, RFC 6386, section 9.1.
fn size_of_vp8(frame: &[u8]) -> Option<(u32, u32)> {
    const START_CODE: [u8; 3] = [0x9D, 0x01, 0x2A];
    const NO_KEY_FRAME: u8 = 1;
    /// The upper two bits tell how a player scales the picture.
    const SIZE_BITS: u16 = 0x3FFF;
    let start: &[u8; 10] = frame.first_chunk()?;
    let [tag, _, _, a, b, c, w0, w1, h0, h1] = *start;
    let side = |low: u8, high: u8| u32::from(u16::from_le_bytes([low, high]) & SIZE_BITS);
    let size = (side(w0, w1), side(h0, h1));
    (tag & NO_KEY_FRAME == 0 && [a, b, c] == START_CODE && size.0 > 0 && size.1 > 0).then_some(size)
}
