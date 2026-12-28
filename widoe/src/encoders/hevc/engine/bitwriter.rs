//! MSB first bit writer with Exp-Golomb codes and NAL unit framing.

#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    cur: u8,
    filled: u8,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bit(&mut self, b: bool) {
        self.cur = (self.cur << 1) | u8::from(b);
        self.filled += 1;
        if self.filled == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.filled = 0;
        }
    }

    pub fn bits(&mut self, value: u64, count: u32) {
        for i in (0..count).rev() {
            self.bit((value >> i) & 1 == 1);
        }
    }

    pub fn ue(&mut self, value: u32) {
        let v = u64::from(value) + 1;
        let len = 64 - v.leading_zeros();
        self.bits(0, len - 1);
        self.bits(v, len);
    }

    pub fn se(&mut self, value: i32) {
        let mapped = if value > 0 {
            2 * value as u32 - 1
        } else {
            (-2 * i64::from(value)) as u32
        };
        self.ue(mapped);
    }

    pub fn is_aligned(&self) -> bool {
        self.filled == 0
    }

    pub fn align_zero(&mut self) {
        while !self.is_aligned() {
            self.bit(false);
        }
    }

    /// `rbsp_trailing_bits` and `byte_alignment` share this form: a one, then zeros up to the byte.
    pub fn trailing_bits(&mut self) {
        self.bit(true);
        self.align_zero();
    }

    pub fn into_bytes(self) -> Vec<u8> {
        debug_assert!(self.is_aligned());
        self.bytes
    }
}

/// Wraps an RBSP into an Annex B NAL unit with start code and emulation prevention.
pub fn nal_unit(nal_type: u8, rbsp: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&[0, 0, 0, 1, nal_type << 1, 1]);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_ue(bytes: &[u8], pos: &mut usize) -> u32 {
        let bit = |p: usize| (bytes[p / 8] >> (7 - p % 8)) & 1;
        let mut zeros = 0;
        while bit(*pos) == 0 {
            zeros += 1;
            *pos += 1;
        }
        let mut v = 0u32;
        for _ in 0..=zeros {
            v = (v << 1) | u32::from(bit(*pos));
            *pos += 1;
        }
        v - 1
    }

    #[test]
    fn exp_golomb_round_trips() {
        let values = [0u32, 1, 2, 3, 7, 8, 255, 256, 65535, 1_000_000];
        let mut w = BitWriter::new();
        for &v in &values {
            w.ue(v);
        }
        w.trailing_bits();
        let bytes = w.into_bytes();
        let mut pos = 0;
        for &v in &values {
            assert_eq!(read_ue(&bytes, &mut pos), v);
        }
    }

    #[test]
    fn nal_unit_escapes_start_code_lookalikes() {
        let mut out = Vec::new();
        nal_unit(1, &[0, 0, 1, 0, 0, 0, 2], &mut out);
        assert_eq!(&out[6..], &[0, 0, 3, 1, 0, 0, 3, 0, 2]);
    }
}
