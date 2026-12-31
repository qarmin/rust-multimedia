//! `DNxHD` and `DNxHR`, standardized as VC-3, written from SMPTE ST 2019-1. Every frame stands on its own.

#![expect(
    clippy::indexing_slicing,
    reason = "indices come from tables and from sizes checked before; a mistake is caught by `Guarded`"
)]
#![expect(
    clippy::inline_always,
    reason = "what a row needs has to be a part of the function that is compiled for AVX2"
)]

mod codes;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod frame;
mod header;
mod picture;
mod tables;

use std::collections::VecDeque;

pub use frame::{CodedLines, coded_frame};
pub use header::COMPRESSION_ID_AT;
use header::Header;
use picture::Planes;

use crate::decoders::common::{
    VideoDecoder,
    checksum::remainder,
    error::{Error, Result},
    limits::Limits,
    media::{ColorInfo, Frame, Matrix, Packet, Plane},
};

pub struct DnxhdDecoder {
    limits: Limits,
    threads: usize,
    ready: VecDeque<Frame>,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
}

impl DnxhdDecoder {
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            threads: 1,
            ready: VecDeque::new(),
            only_checks: false,
        }
    }
}

fn decode_unit(header: &Header<'_>, planes: &mut Planes, offset: u64, threads: usize) -> Result<()> {
    if header.has_checksum && remainder(header.unit) != 0 {
        return Err(Error::Malformed {
            what: "DNxHD frame, checksum",
            offset,
        });
    }
    picture::decode(header, planes, offset, threads)
}

impl VideoDecoder for DnxhdDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if packet.data.is_empty() {
            return Ok(());
        }
        let header = Header::parse(&packet.data, packet.offset)?;
        self.limits.check_frame_size(header.size.0, header.size.1)?;
        let mut planes = Planes::new(&header, !self.only_checks);
        let mut result = decode_unit(&header, &mut planes, packet.offset, self.threads);
        if header.is_field() {
            let first = header.unit.len();
            let offset = packet.offset + first as u64;
            let second = Header::parse(&packet.data[first..], offset).and_then(|second| {
                if second.rows == header.rows || !second.is_field() || !planes.fits(&second) {
                    return Err(Error::Malformed {
                        what: "second field of a DNxHD frame",
                        offset,
                    });
                }
                decode_unit(&second, &mut planes, offset, self.threads)
            });
            result = result.and(second);
        }
        if matches!(result, Err(Error::Unsupported(_))) {
            return result;
        }
        let bits = planes.bits;
        let plane_of = |samples: Vec<u16>| {
            if bits > 8 {
                Plane::U16(samples)
            } else {
                Plane::U8(samples.into_iter().map(|sample| sample as u8).collect())
            }
        };
        self.ready.push_back(Frame {
            width: planes.size.0,
            height: planes.size.1,
            chroma: planes.chroma,
            bit_depth: bits as u8,
            color: if planes.is_rgb_as_ycbcr() {
                ColorInfo {
                    matrix: Matrix::Bt709,
                    ..header.color
                }
            } else {
                header.color
            },
            pixel_aspect: None,
            pts: packet.pts,
            damaged: result.is_err(),
            lost_blocks: None,
            planes: planes.samples.map(plane_of),
            alpha: planes.alpha.map(plane_of),
        });
        result
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{
        tables::{CODES_E1, CODES_E4},
        *,
    };

    const NARROW_FIELDS: u16 = 1244;
    const UNIT: usize = 303_104;
    const PAYLOAD: usize = 0x280;
    const MACROBLOCK_ROWS: usize = 34;
    const MACROBLOCKS_ACROSS: usize = 90;
    const BLOCKS: usize = 8;

    fn push(bits: &mut Vec<bool>, (code, length): (u32, u32)) {
        bits.extend((0..length).rev().map(|bit| code >> bit & 1 == 1));
    }

    /// The bytes of a row, which ends at a multiple of four of them.
    fn padded(mut row: Vec<bool>) -> Vec<u8> {
        row.resize(row.len().next_multiple_of(32), false);
        let bytes = row.chunks(8);
        bytes
            .map(|bits| bits.iter().fold(0, |byte, &bit| byte << 1 | u8::from(bit)))
            .collect()
    }

    fn send(data: Vec<u8>) -> Result<Frame> {
        let mut decoder = DnxhdDecoder::new(Limits::default());
        let result = decoder.send(&Packet {
            track: 1,
            offset: 0,
            pts: None,
            dts: None,
            key: true,
            new_config: None,
            data: Cow::Owned(data),
        });
        result.map(|()| decoder.receive().unwrap())
    }

    /// A field whose blocks are all black, or white.
    fn field(number: u8, is_white: bool) -> Vec<u8> {
        let mut row = Vec::new();
        for column in 0..MACROBLOCKS_ACROSS {
            push(&mut row, (1 << 1, 12));
            for block in 0..BLOCKS {
                // half of the range times eight, for the first block of a plane
                if column == 0 && matches!(block, 0 | 2 | 3) {
                    push(&mut row, CODES_E4.dc_lengths.find(10));
                    push(&mut row, (if is_white { 1023 } else { 0 }, 10));
                } else {
                    push(&mut row, CODES_E4.dc_lengths.find(0));
                }
                push(&mut row, CODES_E4.amplitudes.find(0));
            }
        }
        let row = padded(row);
        let mut unit = vec![0; UNIT];
        unit[2..4].copy_from_slice(&(PAYLOAD as u16).to_be_bytes());
        unit[4] = 1;
        unit[5] = number;
        unit[0x18..0x1A].copy_from_slice(&540_u16.to_be_bytes());
        // the width of the display, as some encoders write it
        unit[0x1A..0x1C].copy_from_slice(&1920_u16.to_be_bytes());
        unit[0x21] = 1 << 5;
        unit[0x22] = 1 << 2;
        unit[0x2A..0x2C].copy_from_slice(&NARROW_FIELDS.to_be_bytes());
        unit[0x16C..0x16E].copy_from_slice(&(MACROBLOCK_ROWS as u16).to_be_bytes());
        for index in 0..MACROBLOCK_ROWS {
            let start = index * row.len();
            unit[0x170 + 4 * index..][..4].copy_from_slice(&(start as u32).to_be_bytes());
            unit[PAYLOAD + start..][..row.len()].copy_from_slice(&row);
        }
        unit
    }

    #[test]
    fn fields_alternate() {
        let frame = send([field(2, true), field(3, false)].concat()).unwrap();
        assert_eq!((frame.width, frame.height), (1440, 1080));
        let Plane::U8(luma) = &frame.planes[0] else {
            panic!("8 bits expected");
        };
        for (y, row) in luma.as_chunks::<1440>().0.iter().enumerate() {
            assert!(
                row.iter().all(|&sample| sample == if y % 2 == 0 { 255 } else { 0 }),
                "row {y}"
            );
        }
        send([field(2, true), field(2, false)].concat()).unwrap_err();
        send(field(2, true)).unwrap_err();
    }

    #[test]
    fn a_frame_ends_behind_both_fields() {
        let frame = [field(2, true), field(3, false)].concat();
        let found = coded_frame(&[&frame[..], &field(2, true)].concat()).unwrap();
        assert_eq!((found.size, found.width, found.height), (frame.len(), 1440, 1080));
        assert_eq!(found.lines, CodedLines::TopFieldFirst);
        assert!(!found.is_of_any_size);
        assert!(coded_frame(&frame[..frame.len() - 1]).is_none());
    }

    #[test]
    fn a_unit_of_any_size_ends_with_its_signature() {
        let mut unit = vec![0; PAYLOAD + 100];
        unit[2..4].copy_from_slice(&(PAYLOAD as u16).to_be_bytes());
        unit[4] = 3;
        unit[0x18..0x1A].copy_from_slice(&16_u16.to_be_bytes());
        unit[0x1A..0x1C].copy_from_slice(&32_u16.to_be_bytes());
        unit[0x21] = 1 << 5;
        unit[0x2A..0x2C].copy_from_slice(&1274_u16.to_be_bytes());
        unit[0x16C..0x16E].copy_from_slice(&1_u16.to_be_bytes());
        let endless = [&unit[..], &unit].concat();
        assert!(coded_frame(&endless).is_none());
        unit.extend([0x60, 0x0D, 0xC0, 0xDE]);
        let found = coded_frame(&[&unit[..], &unit].concat()).unwrap();
        assert_eq!((found.size, found.width, found.height), (unit.len(), 32, 16));
        assert_eq!(found.lines, CodedLines::Progressive);
        assert!(found.is_of_any_size);
    }

    #[test]
    fn transparency_follows_the_macroblocks_of_a_row() {
        const HIGH_QUALITY: u16 = 1271;
        const SIDE: usize = 16;
        const DARKER: Option<u32> = Some(0);
        const BRIGHTER: Option<u32> = Some(1023);
        let mut row = Vec::new();
        for differences in [&[None; BLOCKS][..], &[BRIGHTER, DARKER, DARKER, None]] {
            push(&mut row, (1 << 1, 12));
            for difference in differences {
                push(
                    &mut row,
                    CODES_E1.dc_lengths.find(if difference.is_some() { 10 } else { 0 }),
                );
                if let Some(difference) = *difference {
                    push(&mut row, (difference, 10));
                }
                push(&mut row, CODES_E1.amplitudes.find(0));
            }
        }
        let row = padded(row);
        let mut unit = vec![0; PAYLOAD];
        unit[2..4].copy_from_slice(&(PAYLOAD as u16).to_be_bytes());
        unit[4] = 3;
        unit[5] = 1;
        unit[7] = 1;
        unit[0x18..0x1A].copy_from_slice(&(SIDE as u16).to_be_bytes());
        unit[0x1A..0x1C].copy_from_slice(&(SIDE as u16).to_be_bytes());
        unit[0x21] = 1 << 5;
        unit[0x2A..0x2C].copy_from_slice(&HIGH_QUALITY.to_be_bytes());
        unit[0x16C..0x16E].copy_from_slice(&1_u16.to_be_bytes());
        unit.extend(&row);
        let end = unit.len();
        unit.extend([0; 4]);

        let frame = send(unit.clone()).unwrap();
        assert_eq!(frame.planes[0], Plane::U8(vec![128; SIDE * SIDE]));
        let expected = |index: usize| match (index % SIDE < SIDE / 2, index / SIDE < SIDE / 2) {
            (true, true) => 255,
            (false, true) => 128,
            (_, false) => 0,
        };
        let expected = Plane::U8((0..SIDE * SIDE).map(expected).collect());
        assert_eq!(frame.alpha, Some(expected));
        // not what this decoder knows, but not damaged either
        unit[end - 1] |= 1;
        assert_eq!(send(unit.clone()).unwrap().alpha, None);
        unit[end - 1] &= !1;
        unit[7] |= 2;
        assert_eq!(send(unit).unwrap().alpha, None);
    }
}
