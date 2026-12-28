//! The quantisation table and the order of the scan.

/// Steps at quality 50 for all planes. They rise with the frequency, but far less than those of ITU-T T.81, annex K.1, which need more bytes at equal PSNR.
pub(super) const QUANTIZATION: [u8; 64] = {
    const LOWEST: u8 = 16;
    const RISE: u8 = 2;
    let mut table = [0; 64];
    let mut place = 0;
    while place < table.len() {
        table[place] = LOWEST + RISE * (place / 8 + place % 8) as u8;
        place += 1;
    }
    table
};

pub(super) const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];
