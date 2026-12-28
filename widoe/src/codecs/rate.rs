//! How many pictures a second a stream announces.

#[cfg(feature = "mpeg4")]
pub(crate) use super::mpeg4::frame_rate as rate_of_times;
use super::sets::unescaped;
use crate::{decoders::common::bit_reader::BitReader, media::VideoCodec};

/// Pictures in a time and that time in seconds, from a unit with the settings of a sequence or, for HEVC, those of the video, the start code left out.
/// `None` when it is another unit or does not tell.
pub(crate) fn frame_rate(codec: VideoCodec, unit: &[u8]) -> Option<(u32, u32)> {
    match codec {
        #[cfg(feature = "h264")]
        VideoCodec::H264 => super::h264::frame_rate(unit),
        VideoCodec::Hevc => super::hevc_sequence::frame_rate(unit),
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => mpeg2(unit),
        VideoCodec::Vc1 => vc1(unit),
        _ => None,
    }
}

/// `num_units_in_tick` and `time_scale` where the usability information of H.264 and HEVC has them.
pub(super) fn timing(reader: &mut BitReader<'_>) -> Option<(u32, u32)> {
    const BITS: u32 = 16;
    let mut long = || reader.read(BITS) << BITS | reader.read(BITS);
    let (ticks, scale) = (long(), long());
    (!reader.is_overread() && ticks > 0).then_some((scale, ticks))
}

/// `frame_rate_code` of ITU-T H.262 table 6-4.
fn mpeg2(unit: &[u8]) -> Option<(u32, u32)> {
    const SEQUENCE: u8 = 0xB3;
    const RATES: [(u32, u32); 8] = [
        (24_000, 1001),
        (24, 1),
        (25, 1),
        (30_000, 1001),
        (30, 1),
        (50, 1),
        (60_000, 1001),
        (60, 1),
    ];
    let [SEQUENCE, _, _, _, codes, ..] = unit else {
        return None;
    };
    RATES.get(usize::from(codes & 0xF).checked_sub(1)?).copied()
}

/// The sequence header of the advanced profile, SMPTE ST 421 section 6.1.
fn vc1(unit: &[u8]) -> Option<(u32, u32)> {
    const SEQUENCE: u8 = 0x0F;
    /// More than all fields up to the rate take.
    const MOST_BYTES: usize = 24;
    const ADVANCED: u32 = 3;
    /// Level, chroma, hints for filters and the largest size.
    const BEFORE_FLAGS: u32 = 3 + 2 + 3 + 5 + 1 + 12 + 12;
    const FLAGS: u32 = 6;
    const SIZE_ON_SCREEN: u32 = 14 + 14;
    const OWN_ASPECT: u32 = 15;
    const ASPECT_BITS: u32 = 8 + 8;
    /// Tables 8 and 9.
    const NUMERATORS: [u32; 7] = [24_000, 25_000, 30_000, 50_000, 60_000, 48_000, 72_000];
    const DENOMINATORS: [u32; 2] = [1000, 1001];
    const PARTS_OF_ONE: u32 = 32;
    let (&SEQUENCE, body) = unit.split_first()? else {
        return None;
    };
    let bytes = unescaped(body.get(..MOST_BYTES).unwrap_or(body));
    let mut reader = BitReader::new(&bytes);
    if reader.read(2) != ADVANCED {
        return None;
    }
    reader.skip(BEFORE_FLAGS + FLAGS);
    if !reader.flag() {
        return None;
    }
    reader.skip(SIZE_ON_SCREEN);
    if reader.flag() && reader.read(4) == OWN_ASPECT {
        reader.skip(ASPECT_BITS);
    }
    if !reader.flag() {
        return None;
    }
    let rate = if reader.flag() {
        (reader.read(16) + 1, PARTS_OF_ONE)
    } else {
        let (numerator, denominator) = (reader.read(8) as usize, reader.read(4) as usize);
        (
            *NUMERATORS.get(numerator.checked_sub(1)?)?,
            *DENOMINATORS.get(denominator.checked_sub(1)?)?,
        )
    };
    (!reader.is_overread()).then_some(rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_of_vc1() {
        // 1920x1080 with square samples, 30000 pictures in 1001 seconds
        let unit = [
            0x0F, 0xDB, 0xFE, 0x3B, 0xF2, 0x1B, 0xCA, 0x3B, 0xF8, 0x86, 0xF1, 0x80, 0xC9, 0x0A, 0x2C,
        ];
        assert_eq!(vc1(&unit), Some((30_000, 1001)));
        assert_eq!(vc1(&unit[..10]), None);
        // nothing is told about the rate, and nothing about the screen at all
        assert_eq!(
            vc1(&[
                0x0F, 0xC2, 0xC0, 0x05, 0x70, 0x47, 0x8A, 0x05, 0x78, 0x11, 0xE3, 0x13, 0xE0
            ]),
            None
        );
        assert_eq!(vc1(&[0x0F, 0xCA, 0x86, 0x13, 0xF0, 0xEF, 0x88, 0x80]), None);
        // the settings of a picture
        assert_eq!(vc1(&[0x0D, 0xDB, 0xFE]), None);
    }
}
