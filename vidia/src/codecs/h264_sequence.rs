//! What a sequence parameter set of H.264 tells about the pictures: ITU-T H.264 sections 7.3.2.1.1 and E.1.1.

use super::{
    cycle::Cycle,
    sets::{golomb, signed_golomb, unescaped},
};
use crate::{decoders::common::bit_reader::BitReader, media::Scanning};

/// How the place of a picture in the order of display is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Counting {
    /// Slices have the lower part of the count in so many bits.
    Told(u32),
    ByCycle(Cycle),
    /// Pictures are shown as they are decoded.
    AsDecoded,
}

/// What the set says about the look of the pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Usability {
    pub(crate) pixel_aspect: Option<(u16, u16)>,
    pub(crate) is_full_range: bool,
    /// Primaries, transfer and matrix by the numbers of ITU-T H.273.
    pub(crate) color_codes: Option<[u8; 3]>,
}

/// How to read what messages in front of the pictures tell about their lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimingMessages {
    /// Bits of the times for the buffer in front of that.
    delay_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct H264Sequence {
    pub(crate) number: u32,
    pub(crate) has_separate_planes: bool,
    pub(crate) chroma: u32,
    /// Bits of the samples above eight, of luma and chroma.
    pub(crate) more_depth: (u32, u32),
    pub(crate) frame_number_bits: u32,
    pub(crate) counting: Counting,
    /// Macroblocks across, and down in a frame or a field.
    pub(crate) blocks: (u32, u32),
    pub(crate) may_have_fields: bool,
    /// Left, right, top and bottom, in units that depend on the chroma.
    pub(crate) crop: [u32; 4],
    /// Where they are told, in bits behind the profile.
    #[cfg(feature = "convert")]
    pub(crate) crop_place: (usize, usize),
    pub(crate) usability: Usability,
    /// How many pictures a decoder has to keep back to show them in order; most encoders tell it.
    pub(crate) kept_back: Option<u32>,
    /// `None` when messages tell nothing about the lines of the pictures.
    pub(crate) timing: Option<TimingMessages>,
}

/// More bits than this no field that is read has.
const MOST_BITS: u32 = 16;

pub(super) fn bits_from(reader: &mut BitReader<'_>) -> Option<u32> {
    const LEAST: u32 = 4;
    Some(golomb(reader).checked_add(LEAST)?).filter(|&bits| bits <= MOST_BITS)
}

impl H264Sequence {
    /// `unit` is without the byte that tells its type.
    pub(crate) fn read(unit: &[u8]) -> Option<Self> {
        /// The profiles that tell the format of the samples.
        const WITH_SAMPLES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
        const FULL_CHROMA: u32 = 3;
        const SMALL_LISTS: u32 = 6;
        const BEFORE_NUMBER: u32 = 16;
        const USUAL_CHROMA: u32 = 1;
        let (&profile, rest) = unit.split_first()?;
        let bytes = unescaped(rest);
        let mut reader = BitReader::new(&bytes);
        reader.skip(BEFORE_NUMBER);
        let number = golomb(&mut reader);
        let mut has_separate_planes = false;
        let mut chroma = USUAL_CHROMA;
        let mut more_depth = (0, 0);
        if WITH_SAMPLES.contains(&profile) {
            chroma = golomb(&mut reader);
            has_separate_planes = chroma == FULL_CHROMA && reader.flag();
            more_depth = (golomb(&mut reader), golomb(&mut reader));
            let _is_lossless = reader.flag();
            if reader.flag() {
                for list in 0..if chroma == FULL_CHROMA { 12 } else { 8 } {
                    if reader.flag() {
                        skip_scaling_list(&mut reader, if list < SMALL_LISTS { 16 } else { 64 });
                    }
                }
            }
        }
        let frame_number_bits = bits_from(&mut reader)?;
        let counting = match golomb(&mut reader) {
            0 => Counting::Told(bits_from(&mut reader)?),
            1 => Counting::ByCycle(Cycle::read(&mut reader)?),
            _ => Counting::AsDecoded,
        };
        let _references = golomb(&mut reader);
        let _may_have_gaps = reader.flag();
        let less_one = |count: u32| count.saturating_add(1);
        let blocks = (less_one(golomb(&mut reader)), less_one(golomb(&mut reader)));
        let may_have_fields = !reader.flag();
        if may_have_fields {
            let _changes_in_frame = reader.flag();
        }
        let _infers_direct = reader.flag();
        #[cfg(feature = "convert")]
        let before_crop = reader.position();
        let crop = if reader.flag() {
            [0; 4].map(|_| golomb(&mut reader))
        } else {
            [0; 4]
        };
        #[cfg(feature = "convert")]
        let crop_place = (before_crop, reader.position());
        if reader.is_overread() {
            return None;
        }
        let (usability, timing, kept_back) = if reader.flag() {
            let usability = Usability::read(&mut reader);
            (
                usability,
                TimingMessages::read(&mut reader),
                read_kept_back(&mut reader),
            )
        } else {
            (Usability::default(), None, None)
        };
        Some(Self {
            number,
            has_separate_planes,
            chroma,
            more_depth,
            frame_number_bits,
            counting,
            blocks,
            may_have_fields,
            crop,
            #[cfg(feature = "convert")]
            crop_place,
            usability: if reader.is_overread() {
                Usability::default()
            } else {
                usability
            },
            kept_back: kept_back.filter(|_| !reader.is_overread()),
            timing: timing.filter(|_| !reader.is_overread()),
        })
    }
}

impl Usability {
    /// The beginning of `vui_parameters()`, which is the same in HEVC.
    pub(super) fn read(reader: &mut BitReader<'_>) -> Self {
        /// Table E-1.
        const ASPECTS: [(u16, u16); 16] = [
            (1, 1),
            (12, 11),
            (10, 11),
            (16, 11),
            (40, 33),
            (24, 11),
            (20, 11),
            (32, 11),
            (80, 33),
            (18, 11),
            (15, 11),
            (64, 33),
            (160, 99),
            (4, 3),
            (3, 2),
            (2, 1),
        ];
        const OWN_ASPECT: u32 = 255;
        let mut usability = Self::default();
        if reader.flag() {
            usability.pixel_aspect = match reader.read(8) {
                OWN_ASPECT => Some((reader.read(16) as u16, reader.read(16) as u16)),
                number => (number as usize)
                    .checked_sub(1)
                    .and_then(|index| ASPECTS.get(index).copied()),
            };
        }
        if reader.flag() {
            let _is_overscan_right = reader.flag();
        }
        if reader.flag() {
            let _format = reader.read(3);
            usability.is_full_range = reader.flag();
            usability.color_codes = reader.flag().then(|| [0; 3].map(|_| reader.read(8) as u8));
        }
        usability
    }
}

impl TimingMessages {
    /// Reads `vui_parameters()` from where [`Usability`] ends up to `pic_struct_present_flag`.
    fn read(reader: &mut BitReader<'_>) -> Option<Self> {
        const TIMING_BITS: u32 = 32 + 32 + 1;
        if reader.flag() {
            let _place_of_chroma = (golomb(reader), golomb(reader));
        }
        if reader.flag() {
            reader.skip(TIMING_BITS);
        }
        let buffer_models = [(); 2].map(|()| {
            let is_there = reader.flag();
            is_there.then(|| read_buffer_model(reader))
        });
        let delay_bits = buffer_models.into_iter().flatten().next_back();
        if delay_bits.is_some() {
            let _has_low_delay = reader.flag();
        }
        reader.flag().then_some(Self {
            delay_bits: delay_bits.unwrap_or(0),
        })
    }

    /// For how many fields a picture is shown, from `pic_struct` by table E-6.
    pub(super) fn fields_shown(self, message: &[u8]) -> Option<u32> {
        let mut reader = BitReader::new(message);
        reader.skip(self.delay_bits);
        let lines = reader.read(4);
        if reader.is_overread() {
            return None;
        }
        match lines {
            1 | 2 => Some(1),
            0 | 3 | 4 => Some(2),
            5 | 6 => Some(3),
            7 => Some(4),
            8 => Some(6),
            _ => None,
        }
    }

    /// `pic_struct` and `ct_type` of a frame, tables D-1 and D-2. `None` when the message leaves it open.
    pub(super) fn scanning(self, message: &[u8]) -> Option<Scanning> {
        const PROGRESSIVE: u32 = 0;
        const INTERLACED: u32 = 1;
        let mut reader = BitReader::new(message);
        reader.skip(self.delay_bits);
        let lines = reader.read(4);
        let source = reader.flag().then(|| reader.read(2));
        if reader.is_overread() {
            return None;
        }
        match (source, lines) {
            (Some(PROGRESSIVE), _) => Some(Scanning::Progressive),
            (_, 3) | (Some(INTERLACED), 5) => Some(Scanning::Interlaced { top_first: Some(true) }),
            (_, 4) | (Some(INTERLACED), 6) => Some(Scanning::Interlaced { top_first: Some(false) }),
            (Some(INTERLACED), _) => Some(Scanning::Interlaced { top_first: None }),
            // a field that is shown once more belongs to a film, whose frames have no fields
            _ => None,
        }
    }
}

/// `max_num_reorder_frames` from the end of `vui_parameters()`, behind what [`TimingMessages`] reads.
fn read_kept_back(reader: &mut BitReader<'_>) -> Option<u32> {
    if !reader.flag() {
        return None;
    }
    let _vectors_leave_picture = reader.flag();
    let _limits = [(); 4].map(|()| golomb(reader));
    Some(golomb(reader))
}

/// `hrd_parameters()`, section E.1.2. Tells the bits of `cpb_removal_delay` and `dpb_output_delay` together.
fn read_buffer_model(reader: &mut BitReader<'_>) -> u32 {
    const MOST_SCHEDULES: u32 = 32;
    const SCALES_BITS: u32 = 4 + 4;
    const LENGTH_BITS: u32 = 5;
    let schedules = golomb(reader).saturating_add(1).min(MOST_SCHEDULES);
    reader.skip(SCALES_BITS);
    for _ in 0..schedules {
        let _rate_and_size = (golomb(reader), golomb(reader));
        let _is_constant = reader.flag();
    }
    let [_first_delay, removal, output, _time_offset] = [(); 4].map(|()| reader.read(LENGTH_BITS));
    removal + 1 + output + 1
}

/// Section 7.3.2.1.1.1.
fn skip_scaling_list(reader: &mut BitReader<'_>, size: u32) {
    const RANGE: i64 = 256;
    let mut last = 8;
    for _ in 0..size {
        last = (last + signed_golomb(reader)).rem_euclid(RANGE);
        if last == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unit without its header of a Baseline stream of 16x16 samples, whose usability is `usability`.
    fn with_usability(usability: &str) -> Vec<u8> {
        const PROFILE_AND_LEVEL: [u8; 3] = [66, 0, 30];
        // number, bits of the frame number, order as decoded, one reference, no gaps, size, frames only, inferred, no crop
        const SETTINGS: &str = "1 1 011 010 0 1 1 1 1 0 1";
        let bits: Vec<u32> = SETTINGS
            .chars()
            .chain(usability.chars())
            .chain("1".chars())
            .filter_map(|bit| bit.to_digit(2))
            .collect();
        let bytes = bits.chunks(8).map(|bits| {
            bits.iter()
                .enumerate()
                .fold(0, |byte, (at, &bit)| byte | (bit << (7 - at)) as u8)
        });
        PROFILE_AND_LEVEL.into_iter().chain(bytes).collect()
    }

    #[test]
    fn delay_is_read_behind_everything_else() {
        let kept_back = |usability: &str| H264Sequence::read(&with_usability(usability)).unwrap().kept_back;
        assert_eq!(kept_back("0 0 0 0 0 0 0 0 0"), None);
        let limits = "1 1 1 1 1 1 011 011";
        assert_eq!(kept_back(&format!("0 0 0 0 0 0 0 0 {limits}")), Some(2));
        let timing = format!("1 {} {} 1", "01".repeat(16), "01".repeat(16));
        let buffer = format!("1 010 {} {} {}", "0".repeat(8), "010 011 0".repeat(2), "01".repeat(10));
        assert_eq!(kept_back(&format!("0 0 0 0 {timing} {buffer} 0 0 0 {limits}")), Some(2));
    }

    #[test]
    fn messages_tell_the_lines_behind_the_delays() {
        let timing = |usability: &str| H264Sequence::read(&with_usability(usability)).unwrap().timing;
        assert_eq!(timing("0 0 0 0 0 0 0 0 0"), None);
        assert_eq!(timing("0 0 0 0 0 0 0 1 0"), Some(TimingMessages { delay_bits: 0 }));
        // one schedule, lengths of 24, 3, 6 and 0 bits
        let buffer = format!("1 1 {} 1 1 0 10111 00010 00101 00000", "0".repeat(8));
        let settings = timing(&format!("0 0 0 0 0 {buffer} 0 0 1 0")).unwrap();
        assert_eq!(settings.delay_bits, 9);
        let of = |lines: u8, source: Option<u8>| {
            let behind = source.map_or(0, |source| 1 << 2 | source);
            let bits = u32::from(lines) << 11 | u32::from(behind) << 8;
            settings.scanning(&bits.to_be_bytes()[1..])
        };
        let fields = |top_first| Some(Scanning::Interlaced { top_first });
        assert_eq!([of(3, None), of(4, None)], [Some(true), Some(false)].map(fields));
        assert_eq!(of(3, Some(0)), Some(Scanning::Progressive));
        assert_eq!([of(5, Some(1)), of(0, Some(1))], [Some(true), None].map(fields));
        assert_eq!([of(5, None), of(0, None), of(0, Some(2))], [None; 3]);
        assert_eq!(settings.scanning(&[0]), None);
        let shown = |lines: u8| settings.fields_shown(&(u32::from(lines) << 11).to_be_bytes()[1..]);
        assert_eq!(
            [0, 1, 4, 5, 6, 7, 8, 9].map(shown),
            [2, 1, 2, 3, 3, 4, 6, 0].map(|fields| (fields > 0).then_some(fields))
        );
    }
}
