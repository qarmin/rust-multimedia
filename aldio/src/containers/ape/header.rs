//! The description at the start of a file of Monkey's Audio. It has two forms, the newer one since version 3.98.

use alloc::vec::Vec;
use core::ops::Range;

use crate::{
    bytes::ByteReader,
    codecs::ape::Version,
    error::{Error, Result},
    input::Input,
    media::Endian,
};

pub(super) const WHAT: &str = "the header of Monkey's Audio";
const MAGIC_BYTES: usize = 4;
/// The first version with the newer form.
const NEWER_FORM: Version = Version(3980);
pub(super) const DESCRIPTOR_BYTES: usize = 52;
pub(super) const HEADER_BYTES: usize = 24;
pub(super) const OFFSET_BYTES: usize = 4;
const OLD_HEADER_BYTES: usize = 32;
#[cfg(feature = "check")]
const MD5_BYTES: usize = 16;
/// Frames of the encoder have at most 1 179 648 samples.
const MOST_FRAME_SAMPLES: u32 = 10_000_000;

mod flag {
    pub(super) const BITS_8: u16 = 1;
    pub(super) const HAS_PEAK: u16 = 1 << 2;
    pub(super) const BITS_24: u16 = 1 << 3;
    pub(super) const HAS_TABLE_SIZE: u16 = 1 << 4;
    /// The header of the original WAV file is not kept.
    pub(super) const MAKES_HEADER: u16 = 1 << 5;
    /// The original file is AIFF, Wave64, SND or CAF, or its samples have another form than in WAV.
    #[cfg(feature = "repair")]
    pub(super) const HAS_OTHER_ORIGINAL: u16 = 0b1111 << 6 | 0b11 << 10;
    pub(super) const IS_FLOAT: u16 = 1 << 12;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Header {
    pub(super) magic: [u8; MAGIC_BYTES],
    pub(crate) version: Version,
    pub(crate) level: u16,
    pub(super) flags: u16,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    pub(crate) bits: u16,
    /// Samples of one channel in every frame but the last one.
    pub(super) frame_samples: u32,
    pub(super) last_frame_samples: u32,
    pub(super) frames: u32,
    /// Offsets of the frames in the file, counted from its own start.
    pub(super) table: Range<u64>,
    /// The start of the original file, up to its samples.
    pub(super) original_start: Range<u64>,
    /// Where the frames begin.
    pub(super) sound_start: u64,
    /// Bytes of all frames, which only the newer form tells.
    pub(super) sound_bytes: Option<u64>,
    /// Bytes behind the frames, which were behind the samples of the original file.
    pub(super) original_end_bytes: u32,
    #[cfg(feature = "check")]
    pub(super) stored_md5: Option<StoredMd5>,
}

/// The MD5 of nearly the whole file, which only the newer form has.
#[cfg(feature = "check")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StoredMd5 {
    pub(super) value: [u8; MD5_BYTES],
    /// The part of the header that is in it, last of all but the offsets.
    pub(super) header: Range<u64>,
}

/// What a new file has instead of what its header is taken from.
#[cfg(feature = "repair")]
pub(super) struct HeaderFields {
    pub(super) frames: u32,
    pub(super) last_frame_samples: u32,
    /// Bytes of the offsets, which may be more than the frames need.
    pub(super) room: u32,
    pub(super) sound_bytes: u64,
    pub(super) keeps_original: bool,
    pub(super) md5: [u8; 16],
}

#[cfg(feature = "repair")]
impl Header {
    pub(super) const fn is_newer(&self) -> bool {
        self.sound_bytes.is_some()
    }

    const fn new_flags(&self, fields: &HeaderFields) -> u16 {
        if fields.keeps_original {
            self.flags
        } else {
            self.flags & !flag::HAS_OTHER_ORIGINAL | flag::MAKES_HEADER
        }
    }

    fn original_bytes(&self, fields: &HeaderFields) -> (u32, u32) {
        if fields.keeps_original {
            let start = self.original_start.end - self.original_start.start;
            (start as u32, self.original_end_bytes)
        } else {
            (0, 0)
        }
    }

    /// The part of the newer form that is in the MD5 of the file, together with the offsets behind it.
    pub(super) fn digested(&self, fields: &HeaderFields) -> Vec<u8> {
        let mut data = [self.level, self.new_flags(fields)].map(u16::to_le_bytes).concat();
        data.extend(
            [self.frame_samples, fields.last_frame_samples, fields.frames]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        data.extend([self.bits, self.channels].map(u16::to_le_bytes).as_flattened());
        data.extend(self.sample_rate.to_le_bytes());
        data
    }

    /// Everything in front of the offsets of the newer form, and of the original header in the older one.
    pub(super) fn write(&self, fields: &HeaderFields) -> Vec<u8> {
        let (original_start, original_end) = self.original_bytes(fields);
        let mut data = self.magic.to_vec();
        if self.is_newer() {
            data.extend([self.version.0, 0].map(u16::to_le_bytes).as_flattened());
            let sizes = [
                DESCRIPTOR_BYTES as u32,
                HEADER_BYTES as u32,
                fields.room,
                original_start,
                fields.sound_bytes as u32,
                (fields.sound_bytes >> 32) as u32,
                original_end,
            ];
            data.extend(sizes.map(u32::to_le_bytes).as_flattened());
            data.extend(fields.md5);
            data.extend(self.digested(fields));
        } else {
            let flags = self.new_flags(fields) & !flag::HAS_PEAK | flag::HAS_TABLE_SIZE;
            data.extend(
                [self.version.0, self.level, flags, self.channels]
                    .map(u16::to_le_bytes)
                    .as_flattened(),
            );
            let numbers = [
                self.sample_rate,
                original_start,
                original_end,
                fields.frames,
                fields.last_frame_samples,
                fields.room / OFFSET_BYTES as u32,
            ];
            data.extend(numbers.map(u32::to_le_bytes).as_flattened());
        }
        data
    }
}

impl Header {
    pub(super) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let first = input.exactly(start, MAGIC_BYTES + size_of::<u16>(), WHAT)?;
        let magic = first.first_chunk().copied().unwrap_or_default();
        let version = first.last_chunk().map_or(0, |&version| u16::from_le_bytes(version));
        let version = Version(version);
        let mut header = if version >= NEWER_FORM {
            Self::read_newer(input, start, version)?
        } else {
            Self::read_older(input, start, version)?
        };
        header.magic = magic;
        let is_possible = header.channels > 0
            && header.sample_rate > 0
            && matches!(header.bits, 8 | 16 | 24 | 32)
            && (1..=MOST_FRAME_SAMPLES).contains(&header.frame_samples)
            && header.last_frame_samples <= header.frame_samples;
        if !is_possible {
            return Err(Error::damaged("the header of Monkey's Audio makes no sense", start));
        }
        Ok(header)
    }

    pub(crate) const fn is_float(&self) -> bool {
        self.flags & flag::IS_FLOAT != 0 && self.bits == 32
    }

    /// Of every frame but the last one.
    #[cfg(feature = "repair")]
    pub(crate) const fn frame_samples(&self) -> u32 {
        self.frame_samples
    }

    pub(crate) fn samples(&self) -> u64 {
        u64::from(self.frames.saturating_sub(1)) * u64::from(self.frame_samples)
            + u64::from(if self.frames > 0 { self.last_frame_samples } else { 0 })
    }

    fn read_newer(input: &mut Input<'_>, start: u64, version: Version) -> Result<Self> {
        /// Behind the version, of the program that wrote the file.
        const PROGRAM_BYTES: usize = 2;
        let data = input.exactly(start, DESCRIPTOR_BYTES, WHAT)?;
        let mut reader = ByteReader::new(data, start, Endian::Little, WHAT);
        reader.bytes(MAGIC_BYTES + size_of::<u16>() + PROGRAM_BYTES)?;
        let (descriptor_bytes, header_bytes) = (reader.u32()?, reader.u32()?);
        let (table_bytes, original_start_bytes) = (reader.u32()?, reader.u32()?);
        let (sound_bytes, sound_bytes_high) = (reader.u32()?, reader.u32()?);
        let original_end_bytes = reader.u32()?;
        #[cfg(feature = "check")]
        let md5: [u8; MD5_BYTES] = reader.array()?;

        let header_start = start + u64::from(descriptor_bytes);
        let table_start = header_start + u64::from(header_bytes);
        let table_end = table_start + u64::from(table_bytes);
        let sound_start = table_end + u64::from(original_start_bytes);
        let data = input.exactly(header_start, HEADER_BYTES, WHAT)?;
        let mut reader = ByteReader::new(data, header_start, Endian::Little, WHAT);
        Ok(Self {
            magic: *b"MAC ",
            version,
            level: reader.u16()?,
            flags: reader.u16()?,
            frame_samples: reader.u32()?,
            last_frame_samples: reader.u32()?,
            frames: reader.u32()?,
            bits: reader.u16()?,
            channels: reader.u16()?,
            sample_rate: reader.u32()?,
            table: table_start..table_end,
            original_start: table_end..sound_start,
            sound_start,
            sound_bytes: Some(u64::from(sound_bytes_high) << 32 | u64::from(sound_bytes)),
            original_end_bytes,
            #[cfg(feature = "check")]
            stored_md5: (md5 != [0; MD5_BYTES]).then_some(StoredMd5 {
                value: md5,
                header: header_start..table_start,
            }),
        })
    }

    fn read_older(input: &mut Input<'_>, start: u64, version: Version) -> Result<Self> {
        const FIELD_BYTES: usize = 4;
        let data = input.exactly(start, OLD_HEADER_BYTES, WHAT)?;
        let mut reader = ByteReader::new(data, start, Endian::Little, WHAT);
        reader.bytes(MAGIC_BYTES + size_of::<u16>())?;
        let (level, flags, channels) = (reader.u16()?, reader.u16()?, reader.u16()?);
        let (sample_rate, original_start_bytes) = (reader.u32()?, reader.u32()?);
        let (original_end_bytes, frames, last_frame_samples) = (reader.u32()?, reader.u32()?, reader.u32()?);

        // Files made of sound whose length was not known have the highest number.
        let is_possible = u64::from(original_end_bytes) < input.size();
        let original_end_bytes = if is_possible { original_end_bytes } else { 0 };

        let mut place = start + OLD_HEADER_BYTES as u64;
        if flags & flag::HAS_PEAK != 0 {
            place += FIELD_BYTES as u64;
        }
        let mut offsets = frames;
        if flags & flag::HAS_TABLE_SIZE != 0 {
            let data = input.exactly(place, FIELD_BYTES, WHAT)?;
            offsets = ByteReader::new(data, place, Endian::Little, WHAT).u32()?;
            place += FIELD_BYTES as u64;
        }
        let original_start_bytes = if flags & flag::MAKES_HEADER == 0 {
            original_start_bytes
        } else {
            0
        };
        let table_start = place + u64::from(original_start_bytes);
        let table_end = table_start + u64::from(offsets) * OFFSET_BYTES as u64;
        Ok(Self {
            magic: *b"MAC ",
            version,
            level,
            flags,
            channels,
            sample_rate,
            bits: match flags {
                _ if flags & flag::BITS_8 != 0 => 8,
                _ if flags & flag::BITS_24 != 0 => 24,
                _ => 16,
            },
            frame_samples: Self::old_frame_samples(version, level),
            last_frame_samples,
            frames,
            table: table_start..table_end,
            original_start: place..table_start,
            sound_start: table_end,
            sound_bytes: None,
            original_end_bytes,
            #[cfg(feature = "check")]
            stored_md5: None,
        })
    }

    const fn old_frame_samples(version: Version, level: u16) -> u32 {
        const SHORT: u32 = 9216;
        const EXTRA_HIGH: u16 = 4000;
        match (version.0, level) {
            (3950.., _) => SHORT * 32,
            (3900.., _) | (3800.., EXTRA_HIGH) => SHORT * 8,
            _ => SHORT,
        }
    }
}
