//! Objects of ASF: a name of 16 bytes, a length of 64 bits that counts both, and a body.

pub(crate) type Guid = [u8; 16];

pub(crate) const HEADER_BYTES: usize = size_of::<Guid>() + size_of::<u64>();
/// Of the object that holds all others up to the sound: behind its length their number and two fixed bytes.
pub(crate) const TOP_BYTES: usize = HEADER_BYTES + 6;
/// Of the object with extended ones: behind its length a fixed name, a fixed number and the length of what follows.
pub(crate) const EXTENSION_BYTES: usize = HEADER_BYTES + 22;

/// From the usual way to write such names. The first three of its numbers are stored with the lowest byte first.
const fn guid(name: u128) -> Guid {
    let first = ((name >> 96) as u32).swap_bytes() as u128;
    let second = ((name >> 80) as u16).swap_bytes() as u128;
    let third = ((name >> 64) as u16).swap_bytes() as u128;
    (first << 96 | second << 80 | third << 64 | name as u64 as u128).to_be_bytes()
}

pub(crate) const HEADER: Guid = guid(0x75B22630_668E_11CF_A6D9_00AA0062CE6C);
pub(crate) const DATA: Guid = guid(0x75B22636_668E_11CF_A6D9_00AA0062CE6C);
pub(crate) const FILE_PROPERTIES: Guid = guid(0x8CABDCA1_A947_11CF_8EE4_00C00C205365);
pub(crate) const STREAM_PROPERTIES: Guid = guid(0xB7DC0791_A9B7_11CF_8EE6_00C00C205365);
pub(crate) const EXTENSION: Guid = guid(0x5FBF03B5_A92E_11CF_8EE3_00C00C205365);
pub(crate) const EXTENDED_STREAM_PROPERTIES: Guid = guid(0x14E6A5CB_C672_4332_8399_A96952065B5A);
/// Type of a stream of sound.
pub(crate) const AUDIO: Guid = guid(0xF8699E40_5B4D_11CF_A8FD_00805F5C442B);

#[cfg(feature = "tags")]
pub(crate) use self::of_tags::*;

#[cfg(feature = "tags")]
mod of_tags {
    use super::{Guid, guid};

    pub(crate) const DESCRIPTION: Guid = guid(0x75B22633_668E_11CF_A6D9_00AA0062CE6C);
    pub(crate) const EXTENDED_DESCRIPTION: Guid = guid(0xD2D0A440_E307_11D2_97F0_00A0C95EA850);
    pub(crate) const METADATA: Guid = guid(0xC5F8CBEA_5BAF_4877_8467_AA8C44FA4CCA);
    pub(crate) const LIBRARY: Guid = guid(0x44231C94_9498_49D1_A141_1D134E457054);
    pub(crate) const PADDING: Guid = guid(0x1806D474_CADF_4509_A4BA_9AABCB96AAE8);
    /// Times with names.
    pub(crate) const MARKERS: Guid = guid(0xF487CD01_A951_11CF_8EE6_00C00C205365);
    /// Fixed part of the object with extended ones.
    pub(crate) const EXTENSION_MARK: Guid = guid(0xABD3D211_A9BA_11CF_8EE6_00C00C205365);
    /// A signature of the header, which no change survives.
    pub(crate) const SIGNATURE: Guid = guid(0x2211B3FC_BD23_11D2_B4B7_00A0C955FC6E);
    /// Index of places, which may count from the start of the file, unlike the simple one that counts packets.
    pub(crate) const INDEX: Guid = guid(0xD6E229D3_35DA_11D1_9034_00A0C90349BE);
    pub(crate) const MEDIA_OBJECT_INDEX: Guid = guid(0xFEB103F8_12AD_4C64_840F_2A1D2F7AD48C);
    pub(crate) const TIMECODE_INDEX: Guid = guid(0x3CB73FD0_0C4A_4803_953D_EDF7B6228F0C);
}

/// Name and whole length of an object.
pub(crate) fn split_header(data: &[u8]) -> Option<(Guid, u64)> {
    let (name, rest) = data.split_first_chunk::<{ size_of::<Guid>() }>()?;
    Some((*name, u64::from_le_bytes(*rest.first_chunk()?)))
}
