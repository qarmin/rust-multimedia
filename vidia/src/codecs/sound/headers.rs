//! Headers of the frames of coded sound.

#[cfg(any(
    feature = "convert",
    all(feature = "rewrite", any(feature = "mpegts", feature = "mpegps")),
    all(feature = "repair", feature = "sound", feature = "mp4")
))]
use super::ac3;

/// What the header of a frame tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) bytes: usize,
    pub(crate) samples: u32,
    pub(crate) rate: u32,
}

/// Enough for the headers of all formats.
#[cfg(any(
    feature = "convert",
    all(feature = "rewrite", any(feature = "mpegts", feature = "mpegps"))
))]
pub(crate) const LONGEST_HEADER: usize = 7;

/// Bit rates of layer II in kbit/s, for the codes from 1 on.
pub(super) const LAYER_2: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];

/// `frame` of ISO/IEC 11172-3 section 2.4.1.3, and of 13818-3 with its lower rates.
pub(crate) fn mpeg_frame(data: &[u8]) -> Option<Frame> {
    const RATES: [u32; 3] = [44_100, 48_000, 32_000];
    /// In kbit/s, for the codes from 1 on.
    const LAYER_1: [u32; 14] = [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
    const LAYER_3: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const LOW_LAYER_1: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
    const LOW_LAYERS: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    const BITS_PER_KILOBYTE: u32 = 8;
    let &[0xFF, flags, rates, ..] = data else { return None };
    if flags >> 5 != 0b111 {
        return None;
    }
    let slower = match flags >> 3 & 3 {
        0b11 => 1,
        0b10 => 2,
        0b00 => 4,
        _ => return None,
    };
    let is_low = slower > 1;
    let (table, samples, slot) = match (flags >> 1 & 3, is_low) {
        (0b11, false) => (&LAYER_1, 384, 4),
        (0b11, true) => (&LOW_LAYER_1, 384, 4),
        (0b10, false) => (&LAYER_2, 1152, 1),
        (0b01, false) => (&LAYER_3, 1152, 1),
        (0b10, true) => (&LOW_LAYERS, 1152, 1),
        (0b01, true) => (&LOW_LAYERS, 576, 1),
        _ => return None,
    };
    let bits = table.get(usize::from(rates >> 4).checked_sub(1)?)? * 1000;
    let rate = RATES.get(usize::from(rates >> 2 & 3))? / slower;
    let padding = u32::from(rates >> 1 & 1);
    let slots = samples / BITS_PER_KILOBYTE * bits / rate / slot + padding;
    Some(Frame {
        bytes: (slots * slot) as usize,
        samples,
        rate,
    })
}

/// `adts_frame`, ISO/IEC 14496-3 section 1.A.2.2.
#[cfg(any(
    feature = "convert",
    all(feature = "rewrite", any(feature = "mpegts", feature = "mpegps"))
))]
pub(crate) fn adts_frame(data: &[u8]) -> Option<Frame> {
    const SAMPLES: u32 = 1024;
    let &[0xFF, flags, format, channels, length, rest, last, ..] = data else {
        return None;
    };
    if flags >> 4 != 0xF || flags >> 1 & 3 != 0 {
        return None;
    }
    let bytes = usize::from(channels & 3) << 11 | usize::from(length) << 3 | usize::from(rest >> 5);
    let blocks = u32::from(last & 3) + 1;
    Some(Frame {
        bytes,
        samples: SAMPLES * blocks,
        rate: *crate::codecs::aac::RATES.get(usize::from(format >> 2 & 0xF))?,
    })
    .filter(|frame| frame.bytes > LONGEST_HEADER)
}

/// `syncframe` of ETSI TS 102 366. One that adds channels to the one before has no time of its own, so such streams are
/// not taken apart.
#[cfg(any(
    feature = "convert",
    all(feature = "rewrite", any(feature = "mpegts", feature = "mpegps")),
    all(feature = "repair", feature = "sound", feature = "mp4")
))]
pub(crate) fn ac3_frame(data: &[u8]) -> Option<Frame> {
    const BLOCK: u32 = 256;
    const BLOCKS: [u32; 4] = [1, 2, 3, 6];
    const RATES: [u32; 3] = [48_000, 44_100, 32_000];
    let bytes = ac3::frame_size(data)?;
    let &[_, _, kind, _, codes, version, ..] = data else {
        return None;
    };
    let rate = RATES.get(usize::from(codes >> 6)).copied();
    let is_enhanced = version >> 3 > ac3::NEWEST_AC3;
    let (rate, blocks) = match rate {
        _ if is_enhanced && kind >> 3 != 0 => return None,
        Some(rate) if is_enhanced => (rate, *BLOCKS.get(usize::from(codes >> 4 & 3))?),
        Some(rate) => (rate, 6),
        None if is_enhanced => (RATES.get(usize::from(codes >> 4 & 3))? / 2, 6),
        None => return None,
    };
    Some(Frame {
        bytes,
        samples: BLOCK * blocks,
        rate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_frames() {
        let size = |header: [u8; 3]| mpeg_frame(&header).map(|frame| (frame.bytes, frame.samples, frame.rate));
        assert_eq!(size([0xFF, 0xFB, 0x90]), Some((417, 1152, 44_100)));
        assert_eq!(size([0xFF, 0xFB, 0x92]), Some((418, 1152, 44_100)));
        assert_eq!(size([0xFF, 0xF3, 0x80]), Some((208, 576, 22_050)));
        assert_eq!(size([0xFF, 0xFF, 0xC4]), Some((384, 384, 48_000)));
        assert_eq!(size([0xFF, 0xFB, 0x0]), None);
        assert_eq!(size([0xFF, 0xFB, 0xF0]), None);
    }
}
