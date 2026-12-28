//! The checksum of the tables in MPEG streams.

/// CRC of 32 bits with the polynomial of Ethernet, starting with ones, which the tables of MPEG streams have.
pub(crate) fn crc32_mpeg(data: &[u8]) -> u32 {
    const POLYNOMIAL: u32 = 0x04c1_1db7;
    data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte) << 24, |crc, _| {
            (crc << 1) ^ if crc >> 31 == 0 { 0 } else { POLYNOMIAL }
        })
    })
}
