//! What the frames of MPEG sound (ISO/IEC 11172-3 and 13818-3) say in front of the sound itself. The sound is not read, so damage in it
//! goes unnoticed.

use super::{
    Fault,
    frames::{Checked, POLYNOMIAL, checksum},
    headers::{LAYER_2, mpeg_frame},
    stream::Frames,
};
use crate::decoders::common::bit_reader::BitReader;

const HEADER: usize = 4;
const CHECKSUM: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    First,
    Second,
    Third,
}

/// The fields of the header that say what follows it.
#[derive(Debug, Clone, Copy)]
struct Shape {
    layer: Layer,
    is_first_version: bool,
    has_checksum: bool,
    channels: usize,
    /// Bands of layer II from here on are told once for both channels.
    first_shared: usize,
}

impl Shape {
    /// Of a header that [`mpeg_frame`] has accepted.
    fn parse(frame: &[u8]) -> Option<Self> {
        const JOINT: u8 = 1;
        const MONO: u8 = 3;
        const FIRST_VERSION: u8 = 0b11;
        let &[_, flags, _, mode, ..] = frame else { return None };
        Some(Self {
            layer: match flags >> 1 & 3 {
                0b11 => Layer::First,
                0b10 => Layer::Second,
                _ => Layer::Third,
            },
            is_first_version: flags >> 3 & 3 == FIRST_VERSION,
            has_checksum: flags & 1 == 0,
            channels: if mode >> 6 == MONO { 1 } else { 2 },
            first_shared: if mode >> 6 == JOINT {
                4 * (usize::from(mode >> 4 & 3) + 1)
            } else {
                usize::MAX
            },
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct Mpeg {
    /// Some encoders write wrong checksums, so they only count after a right one was seen.
    has_right_checksums: bool,
}

impl Mpeg {
    /// A packet of whole frames.
    pub(super) fn check_packet(&mut self, packet: &[u8]) -> Checked {
        let mut at = 0;
        while let Some(rest) = packet.get(at..).filter(|rest| !rest.is_empty()) {
            // some programs fill packets up with zeros
            if at > 0 && rest.iter().all(|&byte| byte == 0) {
                break;
            }
            let size = self.size(rest).ok_or(("MPEG sound: no header of a frame", at))?;
            let frame = rest.get(..size).ok_or(("MPEG sound: a frame ends too early", at))?;
            self.check(frame).map_err(|what| (what, at))?;
            at += size;
        }
        Ok(())
    }

    fn check_sum(&mut self, frame: &[u8], stored: [u8; CHECKSUM], covered: usize) -> Result<(), Fault> {
        const START: u16 = 0xFFFF;
        const COVERED_HEADER: std::ops::Range<usize> = 2..HEADER;
        let body = frame.get(HEADER + CHECKSUM..).unwrap_or_default();
        let (bytes, rest) = body.split_at_checked(covered / 8).unwrap_or((body, &[]));
        let mut sum = checksum(START, frame.get(COVERED_HEADER).unwrap_or_default());
        sum = checksum(sum, bytes);
        let last = u16::from(rest.first().copied().unwrap_or(0));
        for bit in 0..covered % 8 {
            let is_set = (sum >> 15) ^ (last >> (7 - bit) & 1) == 1;
            sum = sum << 1 ^ if is_set { POLYNOMIAL } else { 0 };
        }
        let is_right = sum.to_be_bytes() == stored;
        self.has_right_checksums |= is_right;
        if self.has_right_checksums && !is_right {
            return Err("MPEG sound: wrong checksum");
        }
        Ok(())
    }
}

impl Frames for Mpeg {
    fn size(&self, data: &[u8]) -> Option<usize> {
        mpeg_frame(data).map(|frame| frame.bytes)
    }

    fn check(&mut self, frame: &[u8]) -> Result<(), Fault> {
        let Some(shape) = Shape::parse(frame) else {
            return Ok(());
        };
        let behind = frame.get(HEADER..).unwrap_or_default();
        let (stored, body) = match behind.split_first_chunk() {
            Some((stored, body)) if shape.has_checksum => (Some(*stored), body),
            _ => (None, behind),
        };
        let covered = match shape.layer {
            Layer::First => return Ok(()),
            Layer::Second => bits_of_allocation(frame, shape, body),
            Layer::Third => {
                let size = side_info_bytes(shape);
                let (side_info, sound) = body
                    .split_at_checked(size)
                    .ok_or("MPEG sound: a frame is too short for its description")?;
                check_side_info(shape, side_info, sound.len())?;
                Some(size * 8)
            }
        };
        match (stored, covered) {
            (Some(stored), Some(covered)) => self.check_sum(frame, stored, covered),
            _ => Ok(()),
        }
    }
}

const fn side_info_bytes(shape: Shape) -> usize {
    match (shape.is_first_version, shape.channels) {
        (true, 1) => 17,
        (true, _) => 32,
        (false, 1) => 9,
        (false, _) => 17,
    }
}

/// `audio_data` of layer III up to the sound, section 2.4.1.7. The sound may begin in earlier frames, but it ends in this one.
fn check_side_info(shape: Shape, side_info: &[u8], sound: usize) -> Result<(), Fault> {
    /// Values come in pairs, and a spectrum has 576.
    const MOST_PAIRS: u32 = 288;
    let mut bits = BitReader::new(side_info);
    let channels = shape.channels as u32;
    let (back, granules) = if shape.is_first_version {
        const SHARED_SCALES: u32 = 4;
        let back = bits.read(9);
        // private bits, 5 for one channel and 3 for two
        bits.skip(7 - 2 * channels + SHARED_SCALES * channels);
        (back, 2)
    } else {
        let back = bits.read(8);
        bits.skip(channels);
        (back, 1)
    };
    // the compression of scales, and at the end three or two flags
    let (compression, flags) = if shape.is_first_version { (4, 3) } else { (9, 2) };
    let mut used = 0;
    for _ in 0..granules * channels {
        const GAIN: u32 = 8;
        const TABLES_AND_REGIONS: u32 = 22;
        const AFTER_KIND_OF_BLOCK: u32 = 20;
        used += bits.read(12) as usize;
        if bits.read(9) > MOST_PAIRS {
            return Err("MPEG sound: a granule has more values than its spectrum");
        }
        bits.skip(GAIN + compression);
        let has_other_window = bits.flag();
        if !has_other_window {
            bits.skip(TABLES_AND_REGIONS);
        } else if bits.read(2) == 0 {
            return Err("MPEG sound: a kind of block that does not exist");
        } else {
            bits.skip(AFTER_KIND_OF_BLOCK);
        }
        bits.skip(flags);
    }
    if used > (back as usize + sound) * 8 {
        return Err("MPEG sound: a granule is longer than its frame");
    }
    Ok(())
}

/// Bits of layer II that its checksum covers: how the bands are coded, tables B.2 of ISO/IEC 11172-3 and B.1 of 13818-3, and which of
/// them share scales.
fn bits_of_allocation(frame: &[u8], shape: Shape, body: &[u8]) -> Option<usize> {
    const SCALES_OF_BAND: usize = 2;
    let mut bits = BitReader::new(body);
    let mut coded = 0;
    let mut band = 0;
    for &(count, size) in bands(frame, shape)? {
        for _ in 0..count {
            let is_shared = band >= shape.first_shared;
            for _ in 0..if is_shared { 1 } else { shape.channels } {
                if bits.read(size) != 0 {
                    coded += if is_shared { shape.channels } else { 1 };
                }
            }
            band += 1;
        }
    }
    Some(bits.position() + SCALES_OF_BAND * coded)
}

/// Groups of bands with the same number of bits for their coding.
fn bands(frame: &[u8], shape: Shape) -> Option<&'static [(usize, u32)]> {
    /// In kbit/s for each channel.
    const FEW: u32 = 56;
    const MANY: u32 = 96;
    const RATE_WITH_FEWEST: u32 = 32_000;
    const RATE_WITHOUT_HIGHEST: u32 = 48_000;
    if !shape.is_first_version {
        return Some(&[(4, 4), (7, 3), (19, 2)]);
    }
    let header = mpeg_frame(frame)?;
    let code = usize::from(frame.get(2)? >> 4);
    let rate = LAYER_2.get(code.checked_sub(1)?)? / shape.channels as u32;
    Some(match rate {
        ..FEW if header.rate == RATE_WITH_FEWEST => &[(2, 4), (10, 3)],
        ..FEW => &[(2, 4), (6, 3)],
        MANY.. if header.rate != RATE_WITHOUT_HIGHEST => &[(11, 4), (12, 3), (7, 2)],
        _ => &[(11, 4), (12, 3), (4, 2)],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32 kbit/s, 44.1 kHz, one channel, 104 bytes; the first with a checksum.
    const THIRD: [u8; 4] = [0xFF, 0xFA, 0x10, 0xC0];
    const THIRD_PLAIN: [u8; 4] = [0xFF, 0xFB, 0x10, 0xC0];
    /// 192 kbit/s, 48 kHz, two channels, 576 bytes.
    const SECOND: [u8; 4] = [0xFF, 0xFC, 0xA4, 0x00];

    fn frame(header: [u8; 4], size: usize) -> Vec<u8> {
        let mut frame = header.to_vec();
        frame.resize(size, 0);
        frame
    }

    /// Finds the checksum by trying all.
    fn closed(mut frame: Vec<u8>) -> Vec<u8> {
        let sum = (0..=u16::MAX).find(|sum| {
            frame[4..6].copy_from_slice(&sum.to_be_bytes());
            let mut rules = Mpeg::default();
            rules.check(&frame).unwrap();
            rules.has_right_checksums
        });
        frame[4..6].copy_from_slice(&sum.unwrap().to_be_bytes());
        frame
    }

    #[test]
    fn frames_have_to_fill_the_packet() {
        let frame = frame(THIRD_PLAIN, 104);
        let check = |packet: &[u8]| Mpeg::default().check_packet(packet);
        assert_eq!(check(&[&frame[..], &frame, &[0, 0]].concat()), Ok(()));
        assert_eq!(
            check(&[&frame[..], &frame[..90]].concat()),
            Err(("MPEG sound: a frame ends too early", 104))
        );
        assert_eq!(check(&frame[1..]), Err(("MPEG sound: no header of a frame", 0)));
        assert_eq!(check(&[0; 104]), Err(("MPEG sound: no header of a frame", 0)));
    }

    #[test]
    fn checksums_count_after_a_right_one() {
        for (header, size) in [(THIRD, 104), (SECOND, 576)] {
            let mut frame = frame(header, size);
            // something in the last byte that is covered
            frame[if size == 104 { 22 } else { 28 }] = 0x10;
            let right = closed(frame);
            let mut wrong = right.clone();
            wrong[6] ^= 0x80;
            let mut rules = Mpeg::default();
            assert_eq!(rules.check(&wrong), Ok(()));
            assert_eq!(rules.check(&right), Ok(()));
            assert_eq!(rules.check(&wrong), Err("MPEG sound: wrong checksum"));
        }
    }

    #[test]
    fn descriptions_have_rules() {
        let mut rules = Mpeg::default();
        let healthy = frame(THIRD_PLAIN, 104);
        assert_eq!(rules.check(&healthy), Ok(()));
        // the first granule begins behind 9 + 5 + 4 bits
        let mut long = healthy.clone();
        long[4 + 2..4 + 4].copy_from_slice(&[0x3F, 0xF0]);
        assert_eq!(
            rules.check(&long),
            Err("MPEG sound: a granule is longer than its frame")
        );
        // bytes of earlier frames
        long[4] = 0xFF;
        assert_eq!(rules.check(&long), Ok(()));
        let mut many = healthy;
        many[4 + 3..4 + 5].copy_from_slice(&[0x03, 0xFF]);
        assert_eq!(
            rules.check(&many),
            Err("MPEG sound: a granule has more values than its spectrum")
        );
    }
}
