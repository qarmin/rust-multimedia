//! Frames that carry a checksum: AC-3 and E-AC-3 (ETSI TS 102 366), FLAC (RFC 9639).

use std::sync::LazyLock;

use super::ac3::{SYNC, frame_size};

/// Bits of the CRC-16 that all of these formats use.
pub(super) const POLYNOMIAL: u16 = 0x8005;

static CRC: LazyLock<[u16; 256]> = LazyLock::new(|| {
    std::array::from_fn(|byte| {
        (0..8).fold((byte as u16) << 8, |crc, _| {
            crc << 1 ^ if crc >> 15 != 0 { POLYNOMIAL } else { 0 }
        })
    })
});

/// CRC-16 of the data behind something that has the checksum `start`.
#[expect(clippy::indexing_slicing, reason = "the table has an entry for every byte")]
pub(super) fn checksum(start: u16, data: &[u8]) -> u16 {
    let table = &*CRC;
    data.iter().fold(start, |crc, &byte| {
        crc << 8 ^ table[usize::from((crc >> 8) as u8 ^ byte)]
    })
}

/// Over data and its checksum together it is zero.
fn is_checksum_right(data: &[u8]) -> bool {
    checksum(0, data) == 0
}

/// What is wrong with a packet and at which byte of it.
pub(super) type Checked = Result<(), (super::Fault, usize)>;

/// A packet of one or more frames.
pub(super) fn check_ac3(packet: &[u8]) -> Checked {
    let mut at = 0;
    while let Some(rest) = packet.get(at..).filter(|rest| !rest.is_empty()) {
        // some programs fill packets up with zeros
        if at > 0 && rest.iter().all(|&byte| byte == 0) {
            break;
        }
        let size = frame_size(rest).ok_or(("AC-3 packet: no header of a frame", at))?;
        let frame = rest.get(..size).ok_or(("AC-3 packet: it ends too early", at))?;
        if !is_checksum_right(frame.get(SYNC.len()..).unwrap_or_default()) {
            return Err(("AC-3 packet: wrong checksum", at));
        }
        at += size;
    }
    Ok(())
}

/// One frame; the headers at the start of an Ogg stream are no frames.
pub(super) fn check_flac(packet: &[u8]) -> Checked {
    const SYNC: u16 = 0b11_1111_1111_1110;
    const NATIVE_HEADER: u8 = 0x7F;
    const LAST_METADATA: u8 = 0x86;
    let Some(&[first, second]) = packet.first_chunk() else {
        return Ok(());
    };
    if u16::from_be_bytes([first, second]) >> 2 != SYNC {
        let is_metadata = first <= LAST_METADATA && (first <= NATIVE_HEADER || first >= 0x80);
        return if is_metadata {
            Ok(())
        } else {
            Err(("FLAC packet: no header of a frame", 0))
        };
    }
    if is_checksum_right(packet) {
        Ok(())
    } else {
        Err(("FLAC packet: wrong checksum", 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Completes a frame with its checksum.
    fn closed(mut frame: Vec<u8>, start: usize) -> Vec<u8> {
        let checksum = (0..=u16::MAX).find(|checksum| {
            let bytes = [&frame[start..], &checksum.to_be_bytes()[..]].concat();
            is_checksum_right(&bytes)
        });
        frame.extend_from_slice(&checksum.unwrap().to_be_bytes());
        frame
    }

    #[test]
    fn frames_have_to_fill_the_packet() {
        // E-AC-3, 16 bytes
        let frame = closed([&[0x0B, 0x77, 0, 7, 0, 16 << 3][..], &[0x5A; 8]].concat(), 2);
        assert_eq!(check_ac3(&frame), Ok(()));
        assert_eq!(check_ac3(&[&frame[..], &frame, &[0, 0]].concat()), Ok(()));
        assert_eq!(
            check_ac3(&[&frame[..], &frame[..15]].concat()),
            Err(("AC-3 packet: it ends too early", 16))
        );
        assert_eq!(check_ac3(&frame[1..]), Err(("AC-3 packet: no header of a frame", 0)));
        let mut damaged = frame;
        damaged[9] ^= 1;
        assert_eq!(check_ac3(&damaged), Err(("AC-3 packet: wrong checksum", 0)));
    }

    #[test]
    fn sizes_of_ac3() {
        let size = |code: u8| frame_size(&[0x0B, 0x77, 0, 0, code, 8 << 3]);
        assert_eq!(size(0b00_010100), Some(768));
        assert_eq!(size(0b01_010100), Some(834));
        assert_eq!(size(0b01_010101), Some(836));
        assert_eq!(size(0b10_010100), Some(1152));
        assert_eq!(size(0b11_010100), None);
        assert_eq!(size(0b00_100110), None);
    }

    #[test]
    fn flac_headers_are_no_frames() {
        assert_eq!(check_flac(b"\x7FFLAC"), Ok(()));
        assert_eq!(check_flac(&[0x84, 0, 0]), Ok(()));
        let frame = closed(vec![0xFF, 0xF8, 1, 2, 3], 0);
        assert_eq!(check_flac(&frame), Ok(()));
        assert!(check_flac(&frame[..6]).is_err());
        assert!(check_flac(&[0xA0, 0]).is_err());
    }
}
