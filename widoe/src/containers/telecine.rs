//! Film for television: 24 pictures a second are announced as 30, and every other one repeats a field (ITU-T H.262 section 6.3.10, `pic_struct` in ITU-T H.264 section D.2.3).

use super::units::START_CODE;
use crate::{
    codecs::order::Fields,
    decoders::common::nal::{Framing, NalUnits},
    limits::Cancel,
    media::VideoCodec,
};

const EXTENSION: u8 = 0xB5;
const SEQUENCE_EXTENSION: u8 = 1;
const PICTURE_EXTENSION: u8 = 8;

#[derive(Debug, Clone, Copy, Default)]
struct Count {
    pictures: usize,
    repeats: usize,
}

impl Count {
    /// Whether half of the pictures repeat a field, but for so many.
    const fn is_half(self, tolerance: usize) -> bool {
        (2 * self.repeats).abs_diff(self.pictures) <= tolerance
    }

    /// `None` when something in the headers of H.264 says that this is no film.
    fn of_h264(data: &[u8], stream: &mut Fields) -> Option<Self> {
        const USUAL: u32 = 2;
        const WITH_REPEAT: u32 = 3;
        let mut count = Self::default();
        let units = NalUnits::new(data, Framing::StartCodes, 0).flatten();
        for shown in units.filter_map(|(_, unit)| stream.shown_from(unit)) {
            if !matches!(shown, USUAL | WITH_REPEAT) {
                return None;
            }
            count.pictures += 1;
            count.repeats += usize::from(shown == WITH_REPEAT);
        }
        Some(count)
    }

    /// The same for MPEG-2.
    fn of_mpeg2(data: &[u8]) -> Option<Self> {
        let mut count = Self::default();
        for start in memchr::memmem::find_iter(data, START_CODE) {
            let unit = data.get(start + START_CODE.len()..).unwrap_or_default();
            let [EXTENSION, extension @ ..] = unit else {
                continue;
            };
            match *extension {
                // the mark of a sequence without fields, where whole frames are repeated
                [first, second, ..] if first >> 4 == SEQUENCE_EXTENSION && second & 1 << 3 != 0 => return None,
                [first, _, _, flags, kind, ..] if first >> 4 == PICTURE_EXTENSION => {
                    let is_progressive = kind & 1 << 7 != 0;
                    if !is_progressive {
                        return None;
                    }
                    count.pictures += 1;
                    count.repeats += usize::from(flags >> 1 & 1);
                }
                _ => {}
            }
        }
        Some(count)
    }
}

/// Whether pictures all over the file are such film. The parts are counted from the front to the back.
fn is_film(data: &[u8], cancel: &Cancel, mut count: impl FnMut(&[u8]) -> Option<Count>) -> bool {
    const PLACES: usize = 8;
    const PROBED: usize = 1 << 20;
    const LEAST_PICTURES: usize = 24;
    /// Pictures lie in another order than they are shown in, so a few may be too many or too few at both ends.
    const TOLERANCE: usize = 3;
    /// Of all pictures.
    const TOLERATED_PART: usize = 8;
    let step = data.len() / PLACES;
    let mut all = Count::default();
    for place in 0..PLACES {
        if cancel.check().is_err() {
            return false;
        }
        let start = place * step;
        let part = data.get(start..start + step.min(PROBED)).unwrap_or_default();
        let Some(count) = count(part).filter(|count| count.is_half(TOLERANCE)) else {
            return false;
        };
        all.pictures += count.pictures;
        all.repeats += count.repeats;
    }
    all.pictures >= LEAST_PICTURES && all.is_half(TOLERANCE + all.pictures / TOLERATED_PART)
}

/// Pictures in so many seconds, from what a stream announces.
pub(super) fn real_rate(codec: VideoCodec, announced: (u32, u32), data: &[u8], cancel: &Cancel) -> (u32, u32) {
    /// Five fields for two pictures, which would have four otherwise.
    const PICTURES: u32 = 4;
    const ANNOUNCED: u32 = 5;
    let (pictures, seconds) = announced;
    let is_film = || match codec {
        VideoCodec::Mpeg2 => is_film(data, cancel, Count::of_mpeg2),
        VideoCodec::H264 => {
            let mut stream = Fields::new();
            is_film(data, cancel, |part| Count::of_h264(part, &mut stream))
        }
        _ => false,
    };
    if pictures % ANNOUNCED == 0 && is_film() {
        (pictures / ANNOUNCED * PICTURES, seconds)
    } else {
        announced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNOUNCED: (u32, u32) = (30_000, 1001);

    fn pictures(count: usize, repeats: impl Fn(usize) -> bool, kind: u8) -> Vec<u8> {
        let picture = |number| {
            let flags = if repeats(number) { 0x82 } else { 0x80 };
            [0, 0, 1, EXTENSION, 0x8F, 0xFF, 0xF3, flags, kind, 0, 0, 1, 1, 7, 7]
        };
        (0..count).flat_map(picture).collect()
    }

    #[test]
    fn film_has_fewer_pictures_than_announced() {
        let cancel = Cancel::default();
        // I B B P in the order of the file
        let in_file = |number: usize| [true, false, true, false, false, true][number % 6];
        let film = pictures(96, in_file, 0x80);
        assert_eq!(real_rate(VideoCodec::Mpeg2, ANNOUNCED, &film, &cancel), (24_000, 1001));
        assert_eq!(
            real_rate(VideoCodec::Mpeg2, (25, 1), &pictures(96, |_| false, 0x80), &cancel),
            (25, 1)
        );
        assert_eq!(
            real_rate(VideoCodec::Mpeg2, ANNOUNCED, &film[..200], &cancel),
            ANNOUNCED
        );
        let interlaced = pictures(96, in_file, 0);
        assert_eq!(real_rate(VideoCodec::Mpeg2, ANNOUNCED, &interlaced, &cancel), ANNOUNCED);
        // only the beginning is film
        let mixed = [film.clone(), pictures(96, |_| false, 0x80)].concat();
        assert_eq!(real_rate(VideoCodec::Mpeg2, ANNOUNCED, &mixed, &cancel), ANNOUNCED);
        let whole_frames = [&[0, 0, 1, EXTENSION, 0x14, 0x8A][..], &film].concat();
        assert_eq!(
            real_rate(VideoCodec::Mpeg2, ANNOUNCED, &whole_frames, &cancel),
            ANNOUNCED
        );
    }

    #[test]
    fn film_in_h264_has_messages() {
        // a set of 16x16 samples that has messages about the lines, and the settings of the pictures
        let set = [
            0,
            0,
            1,
            0x67,
            66,
            0,
            30,
            0b1101_1010,
            0b0111_1010,
            0b0000_0010,
            0b1000_0000,
        ];
        let sets = [&set[..], &[0, 0, 1, 0x68, 0b1100_1000, 1]].concat();
        let stream = |lines: [u8; 2]| -> Vec<u8> {
            let picture = |number: usize| {
                let lines = lines[number % 2] << 4;
                [0, 0, 1, 6, 1, 1, lines, 0x80, 0, 0, 1, 0x41, 0xE1, 0x88, 7, 7]
            };
            sets.iter().copied().chain((0..96).flat_map(picture)).collect()
        };
        let rate = |lines| real_rate(VideoCodec::H264, (60_000, 2002), &stream(lines), &Cancel::default());
        assert_eq!(rate([0, 5]), (48_000, 2002));
        assert_eq!(rate([6, 0]), (48_000, 2002));
        for lines in [[0, 0], [5, 5], [5, 7]] {
            assert_eq!(rate(lines), (60_000, 2002));
        }
    }
}
