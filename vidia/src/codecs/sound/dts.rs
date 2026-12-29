//! Frames of DTS, ETSI TS 102 114.

#[cfg(feature = "convert")]
use super::headers::Frame;

pub(crate) const SYNC: [u8; 4] = [0x7F, 0xFE, 0x80, 0x01];

/// The header of the core, which every frame begins with but those of DTS Express, section 5.3.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Core {
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    samples: u32,
    bytes: usize,
}

impl Core {
    #[cfg(feature = "convert")]
    const HEADER_BYTES: usize = 11;

    pub(crate) fn read(frame: &[u8]) -> Option<Self> {
        /// By `SFREQ`, zero for those that are not in use.
        const RATES: [u32; 16] = [
            0, 8000, 16_000, 32_000, 0, 0, 11_025, 22_050, 44_100, 0, 0, 12_000, 24_000, 48_000, 0, 0,
        ];
        /// By `AMODE`; larger ones are defined by whoever uses them.
        const CHANNELS: [u16; 16] = [1, 2, 2, 2, 2, 3, 3, 4, 4, 5, 6, 6, 6, 7, 8, 8];
        const BLOCK: u32 = 32;
        const LEAST_BLOCKS: u32 = 6;
        const LEAST_BYTES: usize = 96;
        let &[sizes, more, size, format, rate, _, low, ..] = frame.strip_prefix(&SYNC)? else {
            return None;
        };
        let blocks = (u32::from(sizes & 1) << 6 | u32::from(more >> 2)) + 1;
        let bytes = (usize::from(more & 3) << 12 | usize::from(size) << 4 | usize::from(format >> 4)) + 1;
        let mode = usize::from(format & 0xF) << 2 | usize::from(rate >> 6);
        let has_low = match low >> 1 & 3 {
            0 => 0,
            1 | 2 => 1,
            _ => return None,
        };
        let core = Self {
            rate: *RATES.get(usize::from(rate >> 2 & 0xF))?,
            channels: CHANNELS.get(mode)? + has_low,
            samples: blocks * BLOCK,
            bytes,
        };
        (core.rate > 0 && blocks >= LEAST_BLOCKS && bytes >= LEAST_BYTES).then_some(core)
    }
}

/// The core and the extensions behind it. When the data ends inside of a header, the frame is longer than the data.
#[cfg(feature = "convert")]
pub(crate) fn dts_frame(data: &[u8]) -> Option<Frame> {
    let is_cut_off = data.len() < Core::HEADER_BYTES && data.starts_with(&SYNC);
    let (core, mut bytes) = if is_cut_off {
        (None, data.len() + 1)
    } else {
        let core = Core::read(data)?;
        (Some(core), core.bytes)
    };
    while let Some(rest) = data.get(bytes..).filter(|rest| rest.starts_with(&EXTENSION)) {
        bytes += extension_bytes(rest).unwrap_or(rest.len() + 1);
    }
    Some(Frame {
        bytes,
        samples: core.map_or(0, |core| core.samples),
        rate: core.map_or(0, |core| core.rate),
    })
}

#[cfg(feature = "convert")]
const EXTENSION: [u8; 4] = [0x64, 0x58, 0x20, 0x25];

/// The header of an extension, section 7.4.1. `None` when it is cut off.
#[cfg(feature = "convert")]
fn extension_bytes(data: &[u8]) -> Option<usize> {
    let &[_, _, _, _, _, flags, first, second, third, fourth, ..] = data else {
        return None;
    };
    let fields = u32::from_be_bytes([flags, first, second, third]);
    let is_long = flags >> 5 & 1 == 1;
    let size = if is_long {
        (fields & 0x1_FFFF) << 3 | u32::from(fourth >> 5)
    } else {
        fields >> 5 & 0xFFFF
    };
    Some(size as usize + 1)
}

#[cfg(test)]
#[cfg(feature = "convert")]
mod tests {
    use super::*;

    const BYTES: usize = 2012;
    /// Three channels in front, two behind and one for low frequencies at 48 kHz.
    const HEADER: [u8; 11] = [0x7F, 0xFE, 0x80, 0x01, 0xFC, 0x3C, 0x7D, 0xB2, 0x77, 0, 0x02];

    fn core() -> Vec<u8> {
        let mut frame = vec![0; BYTES];
        frame[..HEADER.len()].copy_from_slice(&HEADER);
        frame
    }

    #[test]
    fn the_header_tells_the_size() {
        let frame = |bytes| Frame {
            bytes,
            samples: 512,
            rate: 48_000,
        };
        let core = core();
        assert_eq!(dts_frame(&core), Some(frame(BYTES)));
        assert_eq!(dts_frame(&[&core[..], &core].concat()), Some(frame(BYTES)));
        // 0x123 bytes more, told in 16 bits and in 20
        let short = [&EXTENSION[..], &[0, 0x01, 0xE0, 0x24, 0x40, 0]].concat();
        let long = [&EXTENSION[..], &[0, 0x20, 0x1E, 0, 0x24, 0x40]].concat();
        for extension in [short, long] {
            let whole = [&core[..], &extension].concat();
            assert_eq!(dts_frame(&whole), Some(frame(BYTES + 0x123)));
            assert_eq!(dts_frame(&whole[..BYTES + 7]), Some(frame(BYTES + 8)));
        }
        assert!(dts_frame(&core[1..]).is_none());
        assert!(dts_frame(&core[..7]).is_some_and(|frame| frame.bytes > 7));
    }
}
