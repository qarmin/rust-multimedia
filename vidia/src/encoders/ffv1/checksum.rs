//! The checksum of slices and of the configuration record, RFC 9043, section 4.9.3.

const POLYNOMIAL: u32 = 0x04C1_1DB7;

const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut value = (byte as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            value = value << 1 ^ if value >> 31 == 1 { POLYNOMIAL } else { 0 };
            bit += 1;
        }
        table[byte] = value;
        byte += 1;
    }
    table
};

/// Appends the parity with which the remainder of everything becomes zero.
pub fn append(data: &mut Vec<u8>) {
    let parity = data.iter().fold(0, |crc: u32, &byte| {
        crc << 8 ^ TABLE[(crc >> 24) as usize ^ usize::from(byte)]
    });
    data.extend_from_slice(&parity.to_be_bytes());
}
