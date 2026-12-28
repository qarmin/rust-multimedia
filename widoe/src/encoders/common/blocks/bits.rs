//! Writing bits, most significant first.

#[derive(Debug, Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    accumulator: u64,
    count: u32,
}

impl BitWriter {
    pub fn put(&mut self, value: u32, length: u32) {
        debug_assert!(length <= 32 && (length == 32 || value >> length == 0));
        self.accumulator = (self.accumulator << length) | u64::from(value);
        self.count += length;
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.accumulator >> self.count) as u8);
        }
        self.accumulator &= (1 << self.count) - 1;
    }

    pub fn flag(&mut self, value: bool) {
        self.put(u32::from(value), 1);
    }

    /// Zeros up to the next byte, none when aligned already.
    pub fn align(&mut self) {
        let free = (8 - self.count) % 8;
        self.put(0, free);
    }

    /// The stuffing before a start code of MPEG-4: a zero bit and ones up to the next byte, a whole byte of them when aligned already.
    pub fn stuff(&mut self) {
        let free = 8 - self.count;
        self.put((1 << (free - 1)) - 1, free);
    }

    /// `code` after the prefix of zeros and a one; the writer must be at a byte boundary.
    pub fn start_code(&mut self, code: u8) {
        self.put(0x0000_0100 | u32::from(code), 32);
    }

    /// Everything written; the writer must be at a byte boundary.
    pub fn into_bytes(self) -> Vec<u8> {
        debug_assert_eq!(self.count, 0);
        self.bytes
    }
}
