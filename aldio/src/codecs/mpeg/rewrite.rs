//! Changes coded frames without decoding them.

use super::{
    checksum,
    header::{FrameHeader, Layer, Version},
    layer12,
};
use crate::bits::BitReader;

const CHECKSUM_BYTES: usize = 2;

/// Bytes of a frame that the sound of later ones may begin in.
pub(crate) fn sound_bytes(header: FrameHeader, frame: &[u8]) -> usize {
    frame.len().saturating_sub(description_end(header))
}

/// How many bytes in front of the frame its sound begins, without headers.
pub(crate) fn back(header: FrameHeader, frame: &[u8]) -> usize {
    if header.layer != Layer::III {
        return 0;
    }
    let start = description_end(header) - header.side_info_bytes();
    let bits = if header.version == Version::Mpeg1 { 9 } else { 8 };
    BitReader::new(frame.get(start..).unwrap_or_default()).bits(bits) as usize
}

fn description_end(header: FrameHeader) -> usize {
    let checksum = if header.has_crc { CHECKSUM_BYTES } else { 0 };
    let side_info = if header.layer == Layer::III {
        header.side_info_bytes()
    } else {
        0
    };
    FrameHeader::BYTES + checksum + side_info
}

/// Makes a frame silent. What later frames may need of it stays, and so does its length. Its checksum becomes a wrong one when `has_right_checksum` is false, for files in which all are wrong.
pub(crate) fn silence(header: FrameHeader, frame: &mut [u8], has_right_checksum: bool) {
    let end = if header.layer == Layer::III {
        description_end(header).min(frame.len())
    } else {
        frame.len()
    };
    if let Some(description) = frame.get_mut(FrameHeader::BYTES..end) {
        description.fill(0);
    }
    if !header.has_crc {
        return;
    }
    let body = frame.get(FrameHeader::BYTES + CHECKSUM_BYTES..).unwrap_or_default();
    let protected = if header.layer == Layer::III {
        header.side_info_bytes() * 8
    } else {
        layer12::bits_of_silence(header)
    };
    let mut checksum = checksum(frame, body, protected);
    if !has_right_checksum {
        checksum[0] ^= 0xff;
    }
    if let Some(field) = frame.get_mut(FrameHeader::BYTES..FrameHeader::BYTES + CHECKSUM_BYTES) {
        field.copy_from_slice(&checksum);
    }
}
