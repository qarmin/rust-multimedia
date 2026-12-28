//! Private data that no descriptor explains, as ffmpeg writes AAC and MPEG audio into files for Blu-ray and wrote DTS: the first bytes of a unit tell what they are.

use super::Codec;

/// `start` is the start of a unit behind its header. Other private data, such as subtitles, are nothing.
pub(super) fn codec_of(start: &[u8]) -> Option<Codec> {
    const LAYER: u8 = 0x06;
    const VERSION: u8 = 0x18;
    const RESERVED_VERSION: u8 = 0x08;
    const BIT_RATE: u8 = 0xf0;
    const SAMPLE_RATE: u8 = 0x0c;
    match *start {
        [0x0b, 0x77, ..] => Some(Codec::Ac3),
        [0x7f, 0xfe, 0x80, 0x01, ..] => Some(Codec::Dts),
        [0x56, second, ..] if second & 0xe0 == 0xe0 => Some(Codec::Latm),
        // The layer 0 of MPEG audio is what tells ADTS from it.
        [0xff, second, third, ..] if second & 0xf0 == 0xf0 && second & LAYER == 0 => {
            const MOST_RATE_INDEX: u8 = 12;
            (third >> 2 & 0x0f <= MOST_RATE_INDEX).then_some(Codec::Adts)
        }
        [0xff, second, third, ..]
            if second & 0xe0 == 0xe0
                && second & LAYER != 0
                && second & VERSION != RESERVED_VERSION
                && third & BIT_RATE != BIT_RATE
                && third & SAMPLE_RATE != SAMPLE_RATE =>
        {
            Some(Codec::Mpeg)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_bytes_tell_the_codec() {
        assert_eq!(codec_of(&[0x0b, 0x77, 0x62]), Some(Codec::Ac3));
        assert_eq!(codec_of(&[0xff, 0xf1, 0x50]), Some(Codec::Adts));
        assert_eq!(codec_of(&[0xff, 0xf1, 0x7c]), None);
        assert_eq!(codec_of(&[0xff, 0xfd, 0xe0]), Some(Codec::Mpeg));
        assert_eq!(codec_of(&[0xff, 0xfd, 0xf0]), None);
        assert_eq!(codec_of(&[0xff, 0xeb, 0x90]), None);
        assert_eq!(codec_of(&[0x56, 0xe1, 0]), Some(Codec::Latm));
        assert_eq!(codec_of(&[0x7f, 0xfe, 0x80, 0x01, 0xfc]), Some(Codec::Dts));
        assert_eq!(codec_of(&[0x20, 0, 0x0f]), None);
        assert_eq!(codec_of(&[0xff]), None);
    }
}
