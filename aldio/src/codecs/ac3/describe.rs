//! What MP4 says about a stream (clauses F.4 and F.6).

use alloc::vec::Vec;

use super::header::{FrameHeader, Group, Stream};
use crate::bits::BitWriter;

/// The body of the box `dac3` or `dec3` for sound that begins with `data`.
pub(crate) fn description_of(data: &[u8]) -> Option<Vec<u8>> {
    let group = Group::parse(data)?;
    let mut out = BitWriter::default();
    if group.first.is_enhanced {
        describe_enhanced(data.get(..group.bytes)?, &group, &mut out)?;
    } else {
        /// Two size codes stand for each bit rate.
        const RATE_CODE_SHIFT: u8 = 1;
        let size_code = data.get(4)? & 0x3f;
        let version_and_kind = *data.get(5)?;
        push_mode(&group.first, u32::from(version_and_kind), 8, &mut out);
        out.push(u32::from(size_code >> RATE_CODE_SHIFT), 5);
        out.push(0, 5);
    }
    Some(out.bytes)
}

/// `version` holds the version of the stream and what follows it, in `bits` bits.
fn push_mode(header: &FrameHeader, version: u32, bits: u32, out: &mut BitWriter) {
    out.push(header.rate_code as u32, 2);
    out.push(version, bits);
    out.push(u32::from(header.mode), 3);
    out.push(u32::from(header.has_low_channel), 1);
}

fn describe_enhanced(frames: &[u8], group: &Group, out: &mut BitWriter) -> Option<()> {
    /// In front of the pairs that the box knows as well there are five single channels.
    const FIRST_PLACE: u32 = 5;
    const PLACES: u32 = 8;
    const SECOND_LOW_CHANNEL: u32 = 14;
    // Version and number of dependent streams with the places of their channels, for each independent one.
    let mut programs: Vec<(FrameHeader, u8, u32, u32)> = Vec::new();
    let mut rest = frames;
    while !rest.is_empty() {
        let header = FrameHeader::parse(rest)?;
        if header.stream == Stream::Dependent {
            let (.., count, places) = programs.last_mut()?;
            *count += 1;
            let map = u32::from(header.map.unwrap_or_default()).reverse_bits() >> 16;
            *places |= map >> FIRST_PLACE & ((1 << PLACES) - 1);
            *places |= (map >> SECOND_LOW_CHANNEL & 1) << PLACES;
        } else {
            programs.push((header, rest.get(5)? >> 3, 0, 0));
        }
        rest = rest.get(header.bytes..)?;
    }
    let kilobits = group.bytes as u64 * 8 * u64::from(group.first.sample_rate) / group.first.samples() as u64 / 1000;
    out.push(kilobits as u32, 13);
    out.push((programs.len() as u32).checked_sub(1)?, 3);
    for (header, version, count, places) in programs {
        // A reserved bit, main sound, and the usual kind of it.
        push_mode(&header, u32::from(version) << 5, 10, out);
        out.push(0, 3);
        out.push(count, 4);
        out.push(places, if count > 0 { 9 } else { 1 });
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_are_those_of_ffmpeg() {
        // 5.1 with 448 kbit/s, and stereo of E-AC-3 with 192 kbit/s, both with 48 kHz.
        let plain = [0x0b, 0x77, 0, 0, 0x1e, 0x40, 0xe1, 0, 0, 0, 0, 0];
        assert_eq!(description_of(&plain).unwrap(), [0x10, 0x3d, 0xe0]);
        let mut enhanced = vec![0; 768];
        enhanced[..8].copy_from_slice(&[0x0b, 0x77, 0x01, 0x7f, 0x34, 0x80, 0, 0]);
        assert_eq!(description_of(&enhanced).unwrap(), [0x06, 0x00, 0x20, 0x04, 0x00]);
    }
}
