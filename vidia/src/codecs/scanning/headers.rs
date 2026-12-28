//! Codecs whose settings and pictures both have to be read to tell what the lines of a picture are.

use super::Scanning;
use crate::{
    codecs::{
        hevc_sequence::HevcSequence,
        sets::{messages, unescaped},
    },
    decoders::common::{
        bit_reader::BitReader,
        nal::{Framing, NalUnits},
    },
};

/// Follows the settings in a stream of HEVC, ITU-T H.265 sections 7.4.4, D.3.3 and E.3.1.
#[derive(Debug, Default)]
pub(super) struct Hevc {
    is_interlaced: bool,
    /// Messages in front of the pictures tell more.
    tells_lines: bool,
}

impl Hevc {
    pub(super) fn read(&mut self, data: &[u8], framing: Framing) -> Option<Scanning> {
        let mut units = NalUnits::new(data, framing, 0).flatten();
        units.find_map(|(_, unit)| self.read_unit(unit))
    }

    pub(super) fn read_unit(&mut self, unit: &[u8]) -> Option<Scanning> {
        const SEQUENCE: u8 = 33;
        const MESSAGES: u8 = 39;
        const TIMING_MESSAGE: usize = 1;
        let (&[first, second], rest) = unit.split_first_chunk()?;
        let is_of_other_layer = first & 1 != 0 || second >> 3 != 0;
        if is_of_other_layer {
            return None;
        }
        match first >> 1 & 0x3F {
            SEQUENCE => self.read_sequence(rest),
            MESSAGES if self.tells_lines => {
                let unit = unescaped(rest);
                let (_, timing) = messages(&unit).find(|&(kind, _)| kind == TIMING_MESSAGE)?;
                self.of_timing(*timing.first()?)
            }
            _ => None,
        }
    }

    /// Encoders that set neither or both flags about the source tell nothing by them.
    fn read_sequence(&mut self, unit: &[u8]) -> Option<Scanning> {
        /// Behind the numbers in front, the profile and the profiles it is compatible with.
        const SOURCE: usize = 6;
        const PROGRESSIVE: u8 = 0b10;
        const INTERLACED: u8 = 0b01;
        let sequence = HevcSequence::read(unit);
        if sequence.is_some_and(|sequence| sequence.has_fields) {
            return Some(Scanning::SeparateFields);
        }
        let source = unescaped(unit).get(SOURCE)? >> 6;
        if source == PROGRESSIVE {
            return Some(Scanning::Progressive);
        }
        self.is_interlaced = source == INTERLACED;
        self.tells_lines = sequence.is_some_and(|sequence| sequence.tells_lines);
        self.finish().filter(|_| !self.tells_lines)
    }

    /// `pic_struct` and `source_scan_type`, table D.2.
    fn of_timing(&self, lines: u8) -> Option<Scanning> {
        const PROGRESSIVE: u8 = 1;
        let top_first = match lines >> 4 {
            3 | 5 => Some(true),
            4 | 6 => Some(false),
            _ => None,
        };
        if top_first.is_some() {
            return Some(Scanning::Interlaced { top_first });
        }
        if lines >> 2 & 3 == PROGRESSIVE {
            return Some(Scanning::Progressive);
        }
        self.finish()
    }

    /// What is known without a message.
    pub(super) fn finish(&self) -> Option<Scanning> {
        self.is_interlaced.then_some(Scanning::Interlaced { top_first: None })
    }
}

/// Follows the settings in a stream of MPEG-4 Part 2, ISO/IEC 14496-2 sections 6.2.3 and 6.2.5.
#[derive(Debug, Default)]
pub(super) struct Mpeg4 {
    /// Bits of the time of a picture when the layer may have fields.
    interlaced_layer: Option<u32>,
}

impl Mpeg4 {
    pub(super) fn read(&mut self, data: &[u8]) -> Option<Scanning> {
        const FIRST_LAYER: u8 = 0x20;
        const LAST_LAYER: u8 = 0x2F;
        const PICTURE: u8 = 0xB6;
        for (_, unit) in NalUnits::new(data, Framing::StartCodes, 0).flatten() {
            let Some((&code, body)) = unit.split_first() else {
                continue;
            };
            match code {
                FIRST_LAYER..=LAST_LAYER => {
                    let (time_bits, is_interlaced) = read_layer(&mut BitReader::new(body))?;
                    if !is_interlaced {
                        return Some(Scanning::Progressive);
                    }
                    self.interlaced_layer = Some(time_bits);
                }
                PICTURE => {
                    let top_first = read_picture(&mut BitReader::new(body), self.interlaced_layer?);
                    return top_first.map(|top_first| Scanning::Interlaced {
                        top_first: Some(top_first),
                    });
                }
                _ => {}
            }
        }
        None
    }
}

/// Bits of the time of a picture, and whether there may be fields.
fn read_layer(bits: &mut BitReader<'_>) -> Option<(u32, bool)> {
    const OWN_ASPECT: u32 = 15;
    const ASPECT_BITS: u32 = 8 + 8;
    /// Bit rate, size and fill of the buffer.
    const BUFFER_BITS: u32 = 79;
    /// Width and height with the markers around them.
    const SIZE_BITS: u32 = 1 + 13 + 1 + 13 + 1;
    // random access, type of the object
    bits.skip(1 + 8);
    if bits.flag() {
        let _version_and_priority = bits.read(4 + 3);
    }
    if bits.read(4) == OWN_ASPECT {
        bits.skip(ASPECT_BITS);
    }
    if bits.flag() {
        let _chroma_and_delay = bits.read(2 + 1);
        if bits.flag() {
            bits.skip(BUFFER_BITS);
        }
    }
    let is_rectangular = bits.read(2) == 0;
    bits.skip(1);
    let resolution = bits.read(16);
    if !is_rectangular || resolution == 0 {
        return None;
    }
    let time_bits = (resolution - 1).bit_width().max(1);
    bits.skip(1);
    if bits.flag() {
        bits.skip(time_bits);
    }
    bits.skip(SIZE_BITS);
    let is_interlaced = bits.flag();
    (!bits.is_overread()).then_some((time_bits, is_interlaced))
}

/// Whether the top field comes first, `None` for a picture without content.
fn read_picture(bits: &mut BitReader<'_>, time_bits: u32) -> Option<bool> {
    const PREDICTED: u32 = 1;
    const WITH_GLOBAL_MOTION: u32 = 3;
    let kind = bits.read(2);
    while bits.flag() {}
    bits.skip(1 + time_bits + 1);
    let is_coded = bits.flag();
    if matches!(kind, PREDICTED | WITH_GLOBAL_MOTION) {
        let _rounds_down = bits.flag();
    }
    let _threshold = bits.read(3);
    let top_first = bits.flag();
    (is_coded && !bits.is_overread()).then_some(top_first)
}

/// Follows the settings in a stream of the advanced profile of VC-1, SMPTE 421M sections 6.1 and 7.1.1.
#[derive(Debug, Default)]
pub(super) struct Vc1 {
    may_have_fields: bool,
    /// Frames of two fields tell which one comes first.
    tells_order: bool,
    has_counter: bool,
}

pub(super) enum Vc1Lines {
    Certain(Scanning),
    /// In a sequence that may have fields too.
    ProgressiveFrame,
}

impl Vc1 {
    pub(super) fn read(&mut self, data: &[u8]) -> Option<Vc1Lines> {
        const SEQUENCE: u8 = 0x0F;
        const FRAME: u8 = 0x0D;
        /// Behind profile, sizes and the like.
        const FLAGS: usize = 5;
        const PULLDOWN: u8 = 0x80;
        const INTERLACED: u8 = 0x40;
        const COUNTER: u8 = 0x20;
        const SEGMENTED: u8 = 0x04;
        const ZEROS: [u8; 2] = [0, 0];
        // ASF and Matroska may leave out the code of a frame
        if self.may_have_fields && !data.starts_with(&ZEROS) {
            return self.of_frame(data);
        }
        for (_, unit) in NalUnits::new(data, Framing::StartCodes, 0).flatten() {
            match unit.split_first()? {
                (&SEQUENCE, body) => {
                    let start = unescaped(body.get(..body.len().min(16))?);
                    let flags = start.get(FLAGS)?;
                    if flags & INTERLACED == 0 {
                        return Some(Vc1Lines::Certain(Scanning::Progressive));
                    }
                    self.may_have_fields = true;
                    self.tells_order = flags & (PULLDOWN | SEGMENTED) == PULLDOWN;
                    self.has_counter = flags & COUNTER != 0;
                }
                (&FRAME, body) if self.may_have_fields => return self.of_frame(body),
                _ => {}
            }
        }
        None
    }

    /// SMPTE ST 421 section 9.1.1, up to `TFF`.
    fn of_frame(&self, body: &[u8]) -> Option<Vc1Lines> {
        const FIRST_BIT: u16 = 0x8000;
        const KIND_OF_FIELDS: u32 = 3;
        /// Ones in front of a zero tell the kind of a frame, and so many without it that it repeats the one before.
        const REPEATED: u32 = 4;
        const COUNTER: u32 = 8;
        let has_fields = *body.first()? & 0x80 != 0;
        if !has_fields {
            return Some(Vc1Lines::ProgressiveFrame);
        }
        let top_first = body.first_chunk().filter(|_| self.tells_order).map(|&start| {
            let bits = u16::from_be_bytes(start) << 1;
            let are_separate = bits & FIRST_BIT != 0;
            let bits = bits << 1;
            let ones = bits.leading_ones().min(REPEATED);
            let kind = if are_separate {
                KIND_OF_FIELDS
            } else {
                (ones + 1).min(REPEATED)
            };
            let has_counter = self.has_counter && (are_separate || ones < REPEATED);
            let skipped = kind + if has_counter { COUNTER } else { 0 };
            (bits << skipped) & FIRST_BIT != 0
        });
        Some(Vc1Lines::Certain(Scanning::Interlaced { top_first }))
    }
}

/// SMPTE ST 2019-1 section 7.2.
pub(super) fn of_dnxhd(data: &[u8]) -> Option<Scanning> {
    const VERSION: usize = 4;
    const MOST_VERSION: u8 = 3;
    const FIELD: usize = 5;
    const BOTTOM: u8 = 3;
    const SCAN: usize = 0x22;
    const CONTROL: usize = 0x2C;
    let byte = |at: usize| data.get(at).copied();
    if !data.starts_with(&[0, 0]) || !(1..=MOST_VERSION).contains(&byte(VERSION)?) {
        return None;
    }
    if byte(SCAN)? & 4 == 0 {
        return Some(Scanning::Progressive);
    }
    let holds_whole_frame = byte(CONTROL)? & 0x80 != 0;
    let is_top = byte(FIELD)? & 3 != BOTTOM;
    Some(Scanning::Interlaced {
        top_first: (!holds_whole_frame).then_some(is_top),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(bits: &str) -> Vec<u8> {
        let bits: Vec<u32> = bits.chars().filter_map(|bit| bit.to_digit(2)).collect();
        let byte = |bits: &[u32]| {
            let places = bits.iter().enumerate();
            places.fold(0, |byte, (at, &bit)| byte | (bit << (7 - at)) as u8)
        };
        bits.chunks(8).map(byte).collect()
    }

    #[test]
    fn messages_of_hevc() {
        let fields = |top_first| Some(Scanning::Interlaced { top_first });
        let of = |is_interlaced: bool, lines: u8| {
            let mut stream = Hevc {
                is_interlaced,
                tells_lines: true,
            };
            // another message comes first
            stream.read(
                &[0, 0, 1, 39 << 1, 1, 0, 1, 0x55, 1, 2, lines, 0x80, 0x80],
                Framing::StartCodes,
            )
        };
        assert_eq!(of(true, 0x30), fields(Some(true)));
        assert_eq!(of(false, 0x48), fields(Some(false)));
        assert_eq!(of(true, 0x00), fields(None));
        assert_eq!(of(false, 0x04), Some(Scanning::Progressive));
        assert_eq!(of(false, 0x08), None);
        // the same message without the settings that explain it
        assert_eq!(Hevc::default().read_unit(&[39 << 1, 1, 1, 1, 0x30, 0x80]), None);
    }

    #[test]
    fn layers_and_pictures_of_mpeg4() {
        let layer = |interlaced: u8| {
            // random access, type, no version, square, no control, rectangular, 25 ticks, no fixed rate, 16x16
            let settings = format!(
                "0 00000001 0 0001 0 00 1 0000000000011001 1 0 1 0000000010000 1 0000000010000 1 {interlaced} 1 1"
            );
            [&[0, 0, 1, 0x20][..], &bytes(&settings)].concat()
        };
        // predicted, the same second, tick 3, coded, no rounding, threshold
        let picture = |top_first: u8| {
            let header = format!("01 0 1 00011 1 1 0 000 {top_first} 0 1");
            [&[0, 0, 1, 0xB6][..], &bytes(&header)].concat()
        };
        assert_eq!(Mpeg4::default().read(&layer(0)), Some(Scanning::Progressive));
        for (bit, top_first) in [(0, false), (1, true)] {
            let mut stream = Mpeg4::default();
            assert_eq!(stream.read(&layer(1)), None);
            assert_eq!(
                stream.read(&picture(bit)),
                Some(Scanning::Interlaced {
                    top_first: Some(top_first)
                })
            );
        }
    }

    #[test]
    fn frames_of_vc1() {
        let sequence = |interlaced: u8| [0, 0, 1, 0x0F, 0xC8, 0x08, 0x13, 0x07, 0x7F, interlaced, 0x80];
        assert!(matches!(
            Vc1::default().read(&sequence(0)),
            Some(Vc1Lines::Certain(Scanning::Progressive))
        ));
        let mut stream = Vc1::default();
        assert!(stream.read(&sequence(0x40)).is_none());
        assert!(matches!(stream.read(&[0x45, 1, 2]), Some(Vc1Lines::ProgressiveFrame)));
        assert!(matches!(
            stream.read(&[0, 0, 1, 0x0D, 0xC5, 1]),
            Some(Vc1Lines::Certain(Scanning::Interlaced { top_first: None }))
        ));
        // the third frame has its lines in turn, the next two repeat the one before
        let cases = [
            (0xC0, [0xC4, 0], Some(true)),
            (0xC0, [0xC0, 0xFF], Some(false)),
            (0xE0, [0x80, 0x10], Some(true)),
            (0xE0, [0xBE, 0], Some(true)),
            (0xE0, [0xBC, 0xFF], Some(false)),
            (0xC4, [0xC4, 0], None),
        ];
        for (flags, frame, expected) in cases {
            let mut stream = Vc1::default();
            assert!(stream.read(&sequence(flags)).is_none());
            let Some(Vc1Lines::Certain(Scanning::Interlaced { top_first })) = stream.read(&frame) else {
                panic!("{frame:?} has no fields");
            };
            assert_eq!(top_first, expected, "{frame:?} behind {flags:x}");
        }
    }

    #[test]
    fn units_of_dnxhd() {
        let mut unit = vec![0; 0x30];
        unit[4] = 1;
        assert_eq!(of_dnxhd(&unit), Some(Scanning::Progressive));
        unit[0x22] = 4;
        assert_eq!(of_dnxhd(&unit), Some(Scanning::Interlaced { top_first: Some(true) }));
        unit[5] = 3;
        assert_eq!(of_dnxhd(&unit), Some(Scanning::Interlaced { top_first: Some(false) }));
        assert_eq!(of_dnxhd(&unit[..8]), None);
    }
}
