//! What containers and headers tell about AAC, ISO/IEC 14496-3.

/// By `samplingFrequencyIndex`.
pub(crate) const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350,
];

/// By `channelConfiguration`, zero when only the sound itself tells.
pub(crate) const fn channels(configuration: u8) -> u16 {
    const EIGHT_CHANNELS: u8 = 7;
    match configuration {
        EIGHT_CHANNELS => 8,
        count => count as u16,
    }
}

/// Rate and channels at the start of an `AudioSpecificConfig`. `None` for the rare forms with longer numbers.
#[cfg(any(
    feature = "flv",
    feature = "convert",
    all(
        feature = "repair",
        feature = "sound",
        feature = "mp4",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    )
))]
pub(crate) fn rate_and_channels(config: &[u8]) -> Option<(u32, u16)> {
    const LONG_NUMBER: u8 = 31;
    let &[first, second, ..] = config else { return None };
    if first >> 3 == LONG_NUMBER {
        return None;
    }
    let rate = *RATES.get(usize::from(first << 1 & 0xF | second >> 7))?;
    Some((rate, channels(second >> 3 & 0xF)))
}

#[cfg(all(test, feature = "flv"))]
mod tests {
    use super::*;

    #[test]
    fn settings_tell_rate_and_channels() {
        assert_eq!(rate_and_channels(&[0x12, 0x10]), Some((44_100, 2)));
        assert_eq!(rate_and_channels(&[0x11, 0x88, 0x56]), Some((48_000, 1)));
        assert_eq!(rate_and_channels(&[0x11, 0xB8]), Some((48_000, 8)));
        assert_eq!(rate_and_channels(&[0xF9, 0x46]), None);
        assert_eq!(rate_and_channels(&[0x12]), None);
    }
}
