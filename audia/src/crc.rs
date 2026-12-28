//! Checksums with the highest bit first, as audio formats use them.

const TABLES: usize = 8;

/// CRC of 8 bits with the polynomial x^8 + x^2 + x + 1.
#[expect(clippy::indexing_slicing, reason = "the table has an entry for every byte")]
pub(crate) fn crc8(data: &[u8]) -> u8 {
    const TABLE: [u8; 256] = {
        let mut table = [0; 256];
        let mut index = 0;
        while index < table.len() {
            let mut crc = index as u8;
            let mut bit = 0;
            while bit < 8 {
                crc = (crc << 1) ^ if crc & 0x80 == 0 { 0 } else { 0x07 };
                bit += 1;
            }
            table[index] = crc;
            index += 1;
        }
        table
    };
    data.iter().fold(0, |crc, &byte| TABLE[usize::from(crc ^ byte)])
}

/// Running CRC of 16 bits with the polynomial x^16 + x^15 + x^2 + 1, starting with 0. Data followed by its own checksum gives 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Crc16(u16);

#[expect(clippy::indexing_slicing, reason = "evaluated by the compiler")]
/// `CRC16_TABLES[n][byte]` is the CRC of the byte followed by `n` zeros.
static CRC16_TABLES: [[u16; 256]; TABLES] = {
    const POLYNOMIAL: u16 = 0x8005;
    let mut tables = [[0; 256]; TABLES];
    let mut index = 0;
    while index < 256 {
        let mut crc = (index as u16) << 8;
        let mut bit = 0;
        while bit < 8 * TABLES {
            crc = (crc << 1) ^ if crc & 0x8000 == 0 { 0 } else { POLYNOMIAL };
            bit += 1;
            if bit % 8 == 0 {
                tables[bit / 8 - 1][index] = crc;
            }
        }
        index += 1;
    }
    tables
};

impl Crc16 {
    pub(crate) fn of(data: &[u8]) -> Self {
        let mut crc = Self::default();
        crc.update(data);
        crc
    }

    #[expect(clippy::indexing_slicing, reason = "the tables have an entry for every byte")]
    pub(crate) fn update(&mut self, data: &[u8]) {
        let (words, rest) = data.as_chunks::<TABLES>();
        let mut crc = self.0;
        for word in words {
            let [high, low] = crc.to_be_bytes();
            crc = CRC16_TABLES[7][usize::from(word[0] ^ high)]
                ^ CRC16_TABLES[6][usize::from(word[1] ^ low)]
                ^ CRC16_TABLES[5][usize::from(word[2])]
                ^ CRC16_TABLES[4][usize::from(word[3])]
                ^ CRC16_TABLES[3][usize::from(word[4])]
                ^ CRC16_TABLES[2][usize::from(word[5])]
                ^ CRC16_TABLES[1][usize::from(word[6])]
                ^ CRC16_TABLES[0][usize::from(word[7])];
        }
        for &byte in rest {
            crc = (crc << 8) ^ CRC16_TABLES[0][usize::from((crc >> 8) as u8 ^ byte)];
        }
        self.0 = crc;
    }

    /// Starts with all bits set, as MPEG audio does.
    #[cfg(feature = "mp3")]
    pub(crate) const fn from_ones() -> Self {
        Self(u16::MAX)
    }

    /// Adds the first `count` bits of `data`.
    #[cfg(feature = "mp3")]
    pub(crate) fn update_bits(&mut self, data: &[u8], count: usize) {
        const POLYNOMIAL: u16 = 0x8005;
        let (whole, rest) = data.split_at(data.len().min(count / 8));
        self.update(whole);
        let last = rest.first().copied().unwrap_or(0);
        for bit in 0..count % 8 {
            let is_set = (self.0 >> 15) as u8 != last >> (7 - bit) & 1;
            self.0 = (self.0 << 1) ^ if is_set { POLYNOMIAL } else { 0 };
        }
    }

    /// The start from which `data` leads to 0.
    #[cfg(all(feature = "ac3", feature = "repair"))]
    pub(crate) fn before(data: &[u8]) -> Self {
        const POLYNOMIAL: u16 = 0x8005;
        let bits = data
            .iter()
            .rev()
            .flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1));
        Self(bits.fold(0, |crc, bit| {
            // The lowest bit of the polynomial tells whether it was added.
            let is_added = crc & 1;
            let crc = crc ^ if is_added == 0 { 0 } else { POLYNOMIAL };
            crc >> 1 | (is_added ^ u16::from(bit)) << 15
        }))
    }

    #[cfg(any(test, feature = "repair", feature = "mp3"))]
    pub(crate) const fn to_bytes(self) -> [u8; 2] {
        self.0.to_be_bytes()
    }

    pub(crate) const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_checksums() {
        assert_eq!(crc8(b"123456789"), 0xf4);
        assert_eq!(Crc16::of(b"123456789"), Crc16(0xfee8));
        assert!(Crc16::of(b"123456789\xfe\xe8").is_zero());
    }

    #[test]
    fn parts_give_the_same_as_the_whole() {
        let data: Vec<u8> = (0..100_u8).map(|index| index.wrapping_mul(37)).collect();
        for split in 0..data.len() {
            let mut crc = Crc16::of(&data[..split]);
            crc.update(&data[split..]);
            assert_eq!(crc, Crc16::of(&data));
        }
    }

    #[cfg(feature = "mp3")]
    #[test]
    fn whole_bytes_are_eight_bits_each() {
        let data = [0x12, 0xf0, 0x55, 0xaa];
        let mut whole = Crc16::from_ones();
        whole.update(&data[..3]);
        let mut parts = Crc16::from_ones();
        parts.update_bits(&data, 13);
        assert_ne!(parts, whole);
        parts.update_bits(&[data[1] << 5], 3);
        parts.update_bits(&data[2..], 8);
        assert_eq!(parts, whole);
    }
}
