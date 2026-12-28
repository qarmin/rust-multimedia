//! Frames of ID3v2: how they are written and what their flags do to them.

use std::borrow::Cow;

use super::data::{Parts, Shared};
use crate::{
    control::{Cancel, PIECE_BYTES},
    error::{ErrorKind, Result},
    inflate,
};

/// Flags of version 2.4.
const HAS_LENGTH: u16 = 1;
const UNSYNCHRONISED: u16 = 2;
/// What may stand in front of the content or change it, in the order in which its bytes stand there.
const CODINGS_4: Codings = Codings {
    compressed: 0x08,
    encrypted: 0x04,
    grouped: 0x40,
};
const CODINGS_3: Codings = Codings {
    compressed: 0x80,
    encrypted: 0x40,
    grouped: 0x20,
};
/// Longest content of a compressed frame.
const MAX_UNPACKED: usize = 1 << 26;
const LENGTH_BYTES: usize = 4;

struct Codings {
    compressed: u16,
    encrypted: u16,
    grouped: u16,
}

impl Codings {
    const fn all(&self) -> u16 {
        self.compressed | self.encrypted | self.grouped
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Version {
    V2,
    V3,
    V4,
}

#[derive(Debug, Clone)]
pub(super) struct Frame {
    /// Names of version 2.2 have three letters and a zero.
    pub(super) id: [u8; 4],
    pub(super) flags: u16,
    pub(super) body: Shared,
}

impl Frame {
    /// The content without what is coded, `None` when it is encrypted or damaged.
    pub(super) fn content(&self, version: Version, cancel: &Cancel) -> Result<Option<Cow<'_, [u8]>>> {
        let codings = match version {
            Version::V2 => return Ok(Some(Cow::Borrowed(self.body.bytes()))),
            Version::V3 => CODINGS_3,
            Version::V4 => CODINGS_4,
        };
        if self.flags & codings.all() == 0 {
            return Ok(Some(Cow::Borrowed(self.body.bytes())));
        }
        if self.flags & codings.encrypted != 0 {
            return Ok(None);
        }
        let is_compressed = self.flags & codings.compressed != 0;
        let is_grouped = self.flags & codings.grouped != 0;
        let plain;
        let mut data = self.body.bytes();
        let has_length = match version {
            Version::V4 => {
                if self.flags & UNSYNCHRONISED != 0 {
                    plain = synchronise(data, cancel)?;
                    data = plain.bytes();
                }
                self.flags & HAS_LENGTH != 0
            }
            _ => is_compressed,
        };
        // The order of both does not matter, because only their length is needed.
        let ahead = usize::from(is_grouped) + if has_length { LENGTH_BYTES } else { 0 };
        let Some(data) = data.get(ahead..) else {
            return Ok(None);
        };
        if !is_compressed {
            return Ok(Some(Cow::Owned(data.to_vec())));
        }
        match inflate::unpack(data, MAX_UNPACKED, cancel) {
            Ok(content) => Ok(Some(Cow::Owned(content))),
            Err(error) if error.kind() == ErrorKind::Cancelled => Err(error),
            Err(_) => Ok(None),
        }
    }
}

/// A frame with its header.
pub(super) fn push_frame(out: &mut Parts, version: Version, frame: &Frame) {
    let size = frame.body.bytes().len();
    if version == Version::V2 {
        let [_, sizes @ ..] = (size as u32).to_be_bytes();
        let [a, b, c, _] = frame.id;
        out.push(&[a, b, c]);
        out.push(&sizes);
    } else {
        out.push(&frame.id);
        out.push(&if version == Version::V4 {
            to_seven_bits(size)
        } else {
            (size as u32).to_be_bytes()
        });
        out.push(&frame.flags.to_be_bytes());
    }
    out.push_shared(&frame.body);
}

/// Undoes the zeros that keep a tag from looking like sound.
pub(super) fn synchronise(data: &[u8], cancel: &Cancel) -> Result<Shared> {
    let mut last = 0;
    let mut plain = Vec::with_capacity(data.len());
    for piece in data.chunks(PIECE_BYTES) {
        cancel.check()?;
        plain.extend(piece.iter().filter_map(|&byte| {
            let is_stuffing = last == u8::MAX && byte == 0;
            last = byte;
            (!is_stuffing).then_some(byte)
        }));
    }
    Ok(plain.into())
}

/// Seven bits in each byte.
pub(super) fn from_seven_bits(bytes: [u8; 4]) -> usize {
    bytes.iter().fold(0, |size, &byte| size << 7 | usize::from(byte & 0x7f))
}

pub(super) fn to_seven_bits(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| (size >> shift & 0x7f) as u8)
}

/// The first frame of `data`, a part of `whole`, and what is behind it.
pub(super) fn read_frame<'d>(
    version: Version,
    whole: &Shared,
    data: &'d [u8],
    cancel: &Cancel,
) -> Result<Option<(Frame, &'d [u8])>> {
    let Some((id, mut flags, mut body, rest)) = split_frame(version, data) else {
        return Ok(None);
    };
    let mut is_stuffed = false;
    if version == Version::V4 && flags & CODINGS_4.all() == 0 {
        if flags & HAS_LENGTH != 0 {
            let Some(behind) = body.get(LENGTH_BYTES..) else {
                return Ok(None);
            };
            body = behind;
        }
        is_stuffed = flags & UNSYNCHRONISED != 0;
        flags &= !(HAS_LENGTH | UNSYNCHRONISED);
    }
    let body = if is_stuffed {
        synchronise(body, cancel)?
    } else {
        whole.part(body)
    };
    Ok(Some((Frame { id, flags, body }, rest)))
}

type RawFrame<'d> = ([u8; 4], u16, &'d [u8], &'d [u8]);

/// Name, flags and body of a frame, and what is behind it.
fn split_frame(version: Version, data: &[u8]) -> Option<RawFrame<'_>> {
    let is_id = |id: &[u8]| id.iter().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    if version == Version::V2 {
        let (&[a, b, c, s2, s1, s0], rest) = data.split_first_chunk()?;
        let (body, rest) = rest.split_at_checked(u32::from_be_bytes([0, s2, s1, s0]) as usize)?;
        return is_id(&[a, b, c]).then_some(([a, b, c, 0], 0, body, rest));
    }
    let (&id, rest) = data.split_first_chunk::<4>()?;
    let (&size, rest) = rest.split_first_chunk::<4>()?;
    let (&flags, rest) = rest.split_first_chunk::<2>()?;
    if !is_id(&id) {
        return None;
    }
    let flags = u16::from_be_bytes(flags);
    let ends_well = |size: usize| {
        let behind = rest.get(size..)?;
        let is_end = behind.first().is_none_or(|&byte| byte == 0) || behind.get(..4).is_some_and(is_id);
        is_end.then_some(size)
    };
    let plain = u32::from_be_bytes(size) as usize;
    let size = if version == Version::V4 {
        // Some versions of iTunes wrote plain sizes.
        let right = from_seven_bits(size);
        ends_well(right).or_else(|| ends_well(plain)).unwrap_or(right)
    } else {
        plain
    };
    let (body, rest) = rest.split_at_checked(size)?;
    Some((id, flags, body, rest))
}
