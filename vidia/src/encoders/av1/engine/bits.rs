//! MSB first bit writer for headers.

#[derive(Default)]
pub struct BitWriter {
    pub bytes: Vec<u8>,
    nbits: usize,
}

impl BitWriter {
    pub fn put(&mut self, value: u64, n: u32) {
        for i in (0..n).rev() {
            let bit = ((value >> i) & 1) as u8;
            if self.nbits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let last = self.bytes.len() - 1;
            self.bytes[last] |= bit << (7 - self.nbits % 8);
            self.nbits += 1;
        }
    }

    pub fn flag(&mut self, v: bool) {
        self.put(u64::from(v), 1);
    }

    pub fn trailing_bits(&mut self) {
        self.put(1, 1);
        self.align();
    }

    pub fn align(&mut self) {
        while !self.nbits.is_multiple_of(8) {
            self.put(0, 1);
        }
    }
}

pub fn leb128(mut v: usize, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            break;
        }
        out.push(b | 0x80);
    }
}
