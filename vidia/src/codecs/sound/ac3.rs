//! Headers of AC-3 and E-AC-3 (ETSI TS 102 366).

pub(crate) const SYNC: [u8; 2] = [0x0B, 0x77];
/// Up to the byte with the version.
const HEADER: usize = 6;

/// Newer versions are E-AC-3.
pub(crate) const NEWEST_AC3: u8 = 10;

/// In bytes, at least the header.
pub(crate) fn frame_size(data: &[u8]) -> Option<usize> {
    const NEWEST: u8 = 16;
    /// In kbit/s, for two codes each.
    const RATES: [usize; 19] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
    ];
    let header = data.first_chunk::<HEADER>()?;
    if !header.starts_with(&SYNC) {
        return None;
    }
    let version = header[5] >> 3;
    let words = if version <= NEWEST_AC3 {
        let code = usize::from(header[4] & 0x3F);
        let rate = *RATES.get(code / 2)?;
        match header[4] >> 6 {
            0 => rate * 2,
            1 => rate * 320 / 147 + code % 2,
            2 => rate * 3,
            _ => return None,
        }
    } else if version <= NEWEST {
        usize::from(u16::from_be_bytes([header[2], header[3]]) & 0x7FF) + 1
    } else {
        return None;
    };
    Some(words * 2).filter(|&size| size >= HEADER)
}
