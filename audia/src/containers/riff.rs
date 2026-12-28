//! Chunks of RIFF and the formats that descend from it: an identifier, a size and a body padded to a multiple of some bytes.

use crate::{bytes::ByteReader, error::Result, input::Input, media::Endian};

pub(super) type ChunkId = [u8; 4];

/// Stands for a size that was not known when the file was written, for example into a pipe.
pub(super) const UNKNOWN_SIZE: u64 = u64::MAX;
/// Longest header, that of Wave64.
const MAX_HEADER_BYTES: usize = 24;
/// End of the GUIDs that Wave64 uses for the chunks of WAV; before it come the four letters.
pub(crate) const WAVE64_GUID_TAIL: [u8; 12] = [0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a];
/// Sizes near the largest number are written instead of [`UNKNOWN_SIZE`] by some programs.
const WAVE64_MAX_SIZE: u64 = 1 << 62;

/// How the headers of chunks look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Chunks {
    /// Four letters and a size of 32 bits, padded to an even length.
    Riff(Endian),
    /// A GUID and a size of 64 bits that counts the header, padded to a multiple of 8.
    Wave64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Chunk {
    pub(super) id: ChunkId,
    /// Offset of the body.
    pub(super) start: u64,
    /// Size of the body as written, which may reach beyond the file.
    pub(super) size: u64,
}

impl Chunk {
    pub(super) const fn end(self) -> u64 {
        self.start.saturating_add(self.size)
    }
}

impl Chunks {
    pub(super) const fn endian(self) -> Endian {
        match self {
            Self::Riff(endian) => endian,
            Self::Wave64 => Endian::Little,
        }
    }

    pub(super) const fn header_bytes(self) -> usize {
        match self {
            Self::Riff(_) => 8,
            Self::Wave64 => MAX_HEADER_BYTES,
        }
    }

    /// Length of the size field, which ends the header.
    pub(super) const fn size_bytes(self) -> u8 {
        match self {
            Self::Riff(_) => 4,
            Self::Wave64 => 8,
        }
    }

    pub(super) const fn alignment(self) -> u64 {
        match self {
            Self::Riff(_) => 2,
            Self::Wave64 => 8,
        }
    }

    /// Reads the header at `offset`; `None` when fewer bytes are left than a header takes.
    pub(super) fn read(self, input: &mut Input<'_>, offset: u64) -> Result<Option<Chunk>> {
        let bytes = input.up_to(offset, self.header_bytes())?;
        if bytes.len() < self.header_bytes() {
            return Ok(None);
        }
        let mut reader = ByteReader::new(bytes, offset, self.endian(), "a chunk header");
        let mut id = reader.array()?;
        let size = match self {
            Self::Riff(_) => match reader.u32()? {
                u32::MAX => UNKNOWN_SIZE,
                size => u64::from(size),
            },
            Self::Wave64 => {
                if reader.array()? != WAVE64_GUID_TAIL {
                    id = ChunkId::default();
                }
                match reader.u64()? {
                    WAVE64_MAX_SIZE.. => UNKNOWN_SIZE,
                    size => size.saturating_sub(MAX_HEADER_BYTES as u64),
                }
            }
        };
        let start = reader.offset();
        Ok(Some(Chunk { id, start, size }))
    }

    /// The chunk behind `chunk`. Some programs forget to pad a body of odd length, so in RIFF the header is looked for without the padding when there is none with it.
    pub(super) fn next(self, input: &mut Input<'_>, chunk: Chunk) -> Result<Option<Chunk>> {
        let padding = chunk.size.wrapping_neg() % self.alignment();
        let padded = self.read(input, chunk.end().saturating_add(padding))?;
        if padding == 0 || self == Self::Wave64 || padded.is_some_and(|next| is_plausible_id(next.id)) {
            return Ok(padded);
        }
        let unpadded = self.read(input, chunk.end())?;
        Ok(unpadded.filter(|next| is_plausible_id(next.id)).or(padded))
    }
}

pub(super) fn is_plausible_id(id: ChunkId) -> bool {
    id.iter().all(|byte| (b' '..=b'~').contains(byte))
}
