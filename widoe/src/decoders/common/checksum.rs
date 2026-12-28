//! The CRC of Ethernet without inversions, RFC 9043, section 4.9.3, and SMPTE ST 2019-1, section 7.4.

#![expect(clippy::indexing_slicing, reason = "tables of 256 indexed by bytes")]

const POLYNOMIAL: u32 = 0x04C1_1DB7;

/// Bytes taken at once.
const BLOCK: usize = 16;

/// Checksums of every byte with 0 to 15 zeros behind it.
static TABLES: [[u32; 256]; BLOCK] = {
    let mut tables = [[0; 256]; BLOCK];
    let mut byte = 0;
    while byte < 256 {
        let mut value = (byte as u32) << 24;
        let mut zeros = 0;
        while zeros < BLOCK {
            let mut bit = 0;
            while bit < 8 {
                value = value << 1 ^ if value >> 31 == 1 { POLYNOMIAL } else { 0 };
                bit += 1;
            }
            tables[zeros][byte] = value;
            zeros += 1;
        }
        byte += 1;
    }
    tables
};

/// Zero for data that ends with its own checksum.
pub fn remainder(data: &[u8]) -> u32 {
    resume(0, data)
}

/// Goes on from the checksum of what comes before the data.
pub fn resume(start: u32, data: &[u8]) -> u32 {
    let (blocks, rest) = data.as_chunks::<BLOCK>();
    let crc = blocks.iter().fold(start, |crc, block| {
        let mut block = *block;
        for (byte, before) in block.iter_mut().zip(crc.to_be_bytes()) {
            *byte ^= before;
        }
        (0..BLOCK).fold(0, |sum, at| sum ^ TABLES[BLOCK - 1 - at][usize::from(block[at])])
    });
    rest.iter().fold(crc, |crc, &byte| {
        crc << 8 ^ TABLES[0][(crc >> 24) as usize ^ usize::from(byte)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_with_its_checksum_leaves_nothing() {
        let checksum = remainder(b"slice");
        assert_ne!(checksum, 0);
        assert_eq!(remainder(&[&b"slice"[..], &checksum.to_be_bytes()].concat()), 0);
    }

    #[test]
    fn blocks_give_the_same_as_bytes() {
        let data: Vec<u8> = (0..100_u8).map(|byte| byte.wrapping_mul(97) ^ 0x5A).collect();
        let by_bytes = data.iter().fold(7, |crc, byte| resume(crc, &[*byte]));
        for middle in [0, 1, 15, 16, 40, 100] {
            let (before, after) = data.split_at(middle);
            assert_eq!(resume(resume(7, before), after), by_bytes);
        }
    }
}
