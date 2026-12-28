//! Writing bits, most significant first.

#[derive(Default)]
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

    pub fn into_bytes(mut self) -> Vec<u8> {
        let free = (8 - self.count) % 8;
        self.put(0, free);
        self.bytes
    }
}
