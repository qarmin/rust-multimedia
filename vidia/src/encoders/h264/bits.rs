//! Bit writer with the Exp-Golomb codes of H.264 and the packing of NAL units.

const START_CODE_ZEROS: usize = 2;
const EMULATION_BYTE: u8 = 3;

#[derive(Debug, Default)]
pub(super) struct BitWriter {
    bytes: Vec<u8>,
    current: u64,
    used: u32,
}

impl BitWriter {
    pub(super) fn put(&mut self, value: u32, length: u32) {
        debug_assert!(length <= 32);
        if length == 0 {
            return;
        }
        self.current = (self.current << length) | (u64::from(value) & ((1_u64 << length) - 1));
        self.used += length;
        while self.used >= 8 {
            self.bytes.push((self.current >> (self.used - 8)) as u8);
            self.used -= 8;
        }
        self.current &= (1_u64 << self.used) - 1;
    }

    pub(super) fn flag(&mut self, value: bool) {
        self.put(u32::from(value), 1);
    }

    pub(super) fn ue(&mut self, value: u32) {
        let shifted = u64::from(value) + 1;
        let length = 64 - shifted.leading_zeros();
        self.put(0, length - 1);
        if length > 32 {
            self.put((shifted >> 32) as u32, length - 32);
            self.put(shifted as u32, 32);
        } else {
            self.put(shifted as u32, length);
        }
    }

    pub(super) fn se(&mut self, value: i32) {
        let code = if value > 0 {
            value as u32 * 2 - 1
        } else {
            value.unsigned_abs() * 2
        };
        self.ue(code);
    }

    /// Puts the bits written to `other` after those of this writer.
    pub(super) fn append(&mut self, other: &Self) {
        for &byte in &other.bytes {
            self.put(u32::from(byte), 8);
        }
        self.put(other.current as u32, other.used);
    }

    /// Pads with ones up to the byte, as before CABAC data.
    pub(super) fn align_with_ones(&mut self) {
        if self.used > 0 {
            self.put(0xFF, 8 - self.used);
        }
    }

    /// Ends data that already carries its stop bit, as CABAC data does.
    pub(super) fn finish_stopped(mut self) -> Vec<u8> {
        if self.used > 0 {
            self.put(0, 8 - self.used);
        }
        self.bytes
    }

    /// Ends the data with the stop bit and zeros up to the byte.
    pub(super) fn finish(mut self) -> Vec<u8> {
        self.put(1, 1);
        if self.used > 0 {
            self.put(0, 8 - self.used);
        }
        self.bytes
    }
}

/// One NAL unit of a packet: the 4 byte length, the header and the data with emulation prevention bytes.
pub(super) fn write_nal(out: &mut Vec<u8>, reference_idc: u8, unit_type: u8, rbsp: &[u8]) {
    let length_at = out.len();
    out.extend_from_slice(&[0; 4]);
    out.push((reference_idc << 5) | unit_type);
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros >= START_CODE_ZEROS && byte <= EMULATION_BYTE {
            out.push(EMULATION_BYTE);
            zeros = 0;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    let length = (out.len() - length_at - 4) as u32;
    out[length_at..length_at + 4].copy_from_slice(&length.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_codes() {
        let mut bits = BitWriter::default();
        bits.ue(0);
        bits.ue(1);
        bits.ue(2);
        bits.se(-1);
        bits.se(1);
        assert_eq!(bits.finish(), [0xA6, 0xD4]);
    }

    #[test]
    fn emulation_prevention() {
        let mut out = Vec::new();
        write_nal(&mut out, 3, 5, &[0, 0, 1, 0, 0, 0]);
        assert_eq!(out[4..], [0x65, 0, 0, 3, 1, 0, 0, 3, 0]);
    }
}
