//! Frames without sound.

use super::{
    header::{FrameHeader, SYNC, Stream},
    plan::{Plan, skip_information},
};
use crate::{
    bits::{BitReader, BitWriter},
    crc::Crc16,
};

const CHECKSUM_BYTES: usize = 2;

/// A packet with the frames of a good one, all of them silent and as long as before.
pub(crate) fn silent_packet(model: &[u8]) -> Option<Vec<u8>> {
    let mut packet = Vec::with_capacity(model.len());
    while let Some(rest) = model.get(packet.len()..).filter(|rest| !rest.is_empty()) {
        let Some(header) = FrameHeader::parse(rest) else {
            // Only what fills a packet up may follow the frames.
            let is_filling = !packet.is_empty() && rest.iter().all(|&byte| byte == 0);
            packet.resize(model.len(), 0);
            return is_filling.then_some(packet);
        };
        packet.extend_from_slice(&silent_frame(&header, rest.get(..header.bytes)?)?);
    }
    (!packet.is_empty()).then_some(packet)
}

/// Keeps the description in front of the blocks. None of the lines has any bits, and none is noise.
fn silent_frame(header: &FrameHeader, model: &[u8]) -> Option<Vec<u8>> {
    let mut reader = BitReader::new(model);
    if header.is_enhanced {
        skip_information(header, &mut reader);
    } else {
        Plan::plain(header, &mut reader);
    }
    let mut out = BitWriter::default();
    let mut description = BitReader::new(model);
    for _ in 0..reader.position() {
        out.push(description.bits(1) as u32, 1);
    }
    if header.is_enhanced {
        write_enhanced(header, &mut out);
    } else {
        write_plain(header, &mut out);
    }
    // Two flags stand in front of the checksum.
    if out.count + 2 > (header.bytes - CHECKSUM_BYTES) * 8 {
        return None;
    }
    let mut frame = out.bytes;
    frame.resize(header.bytes, 0);
    write_checksums(&mut frame, !header.is_enhanced);
    Some(frame)
}

/// Exponents that four lines share, for the narrowest channel. Their values do not matter.
fn write_exponents(header: &FrameHeader, out: &mut BitWriter) {
    const MIDDLE: u32 = 2 * 25 + 2 * 5 + 2;
    const HIGHEST_START: u32 = 15;
    const NARROWEST_GROUPS: usize = 6;
    const LOW_GROUPS: usize = 2;
    let write = |groups: usize, out: &mut BitWriter| {
        out.push(HIGHEST_START, 4);
        for _ in 0..groups {
            out.push(MIDDLE, 7);
        }
    };
    for _ in 0..header.full_channels() {
        write(NARROWEST_GROUPS, out);
        out.push(0, 2);
    }
    if header.has_low_channel {
        write(LOW_GROUPS, out);
    }
}

const FOUR_LINES: u32 = 3;

fn write_plain(header: &FrameHeader, out: &mut BitWriter) {
    let channels = header.full_channels() as u32;
    let low = u32::from(header.has_low_channel);
    let programs = if header.mode == 0 { 2 } else { 1 };
    for block in 0..header.blocks {
        let is_first = block == 0;
        // No split transform, no noise and no gain.
        out.push(0, 2 * channels + programs);
        // Channels are not joined.
        out.push(if is_first { 0b10 } else { 0 }, if is_first { 2 } else { 1 });
        if header.mode == 2 {
            out.push(if is_first { 0b1_0000 } else { 0 }, if is_first { 5 } else { 1 });
        }
        for _ in 0..channels {
            out.push(if is_first { FOUR_LINES } else { 0 }, 2);
        }
        out.push(u32::from(is_first), low);
        if is_first {
            out.push(0, 6 * channels);
            write_exponents(header, out);
            out.push(1, 1);
            out.push(0, 2 + 2 + 2 + 2 + 3);
            // All offsets are 0, which means that no line has bits.
            out.push(1, 1);
            out.push(0, 6);
            for _ in 0..channels + low {
                out.push(0, 4 + 3);
            }
        } else {
            out.push(0, 2);
        }
        // Neither corrections nor padding.
        out.push(0, 2);
    }
}

fn write_enhanced(header: &FrameHeader, out: &mut BitWriter) {
    const LONG: usize = 6;
    let channels = header.full_channels() as u32;
    let blocks = header.blocks as u32;
    let is_long = header.blocks == LONG;
    let has_conversion = header.stream == Stream::Independent;
    if is_long {
        out.push(0b10, 2);
    }
    // One offset for the frame, no transients, no split transforms; flags for noise, and nothing else.
    out.push(0, 2 + 1 + 1);
    out.push(1, 1);
    out.push(0, 5);
    if header.mode > 1 {
        out.push(0, blocks);
    }
    for block in 0..blocks {
        for _ in 0..channels {
            out.push(if block == 0 { FOUR_LINES } else { 0 }, 2);
        }
    }
    if header.has_low_channel {
        for block in 0..blocks {
            out.push(u32::from(block == 0), 1);
        }
    }
    if has_conversion {
        out.push(0, if is_long { 5 * channels } else { 1 });
    }
    out.push(0, 6 + 4);
    if blocks > 1 {
        out.push(0, 1);
    }
    for block in 0..blocks {
        let is_first = block == 0;
        let programs = if header.mode == 0 { 2 } else { 1 };
        // No noise, no gain, no extension.
        out.push(0, channels + programs + 1);
        if header.mode == 2 {
            out.push(0, if is_first { 4 } else { 1 });
        }
        if is_first {
            out.push(0, 6 * channels);
            write_exponents(header, out);
        }
        out.push(0, u32::from(has_conversion));
    }
}

/// `is_double` tells whether there is another one over the first 5/8 of the frame, which stands in front of them.
fn write_checksums(frame: &mut [u8], is_double: bool) {
    let sync = SYNC.len();
    if is_double {
        let words = frame.len() / 2;
        let part = (words / 2 + words / 8) * 2;
        let place = sync..sync + CHECKSUM_BYTES;
        let behind = frame.get(place.end..part).unwrap_or_default();
        // Two bytes from the start 0 on are the same as this start and two zeros.
        let found = Crc16::before(&[&[0; CHECKSUM_BYTES], behind].concat()).to_bytes();
        if let Some(checksum) = frame.get_mut(place) {
            checksum.copy_from_slice(&found);
        }
    }
    let end = frame.len() - CHECKSUM_BYTES;
    let checksum_of = |frame: &[u8]| Crc16::of(frame.get(sync..end).unwrap_or_default()).to_bytes();
    let mut checksum = checksum_of(frame);
    if checksum == SYNC {
        // The bit in front of it is there to avoid a false start of a frame.
        if let Some(last) = frame.get_mut(end - 1) {
            *last ^= 1;
        }
        checksum = checksum_of(frame);
    }
    if let Some(place) = frame.get_mut(end..) {
        place.copy_from_slice(&checksum);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_right(data: &[u8]) -> bool {
        Crc16::of(data).is_zero()
    }

    /// Stereo with 192 kbit/s and nothing but a header.
    fn plain() -> Vec<u8> {
        let mut frame = vec![0x0b, 0x77, 0, 0, 20, 8 << 3, 2 << 5, 0];
        frame.resize(768, 0);
        frame
    }

    #[test]
    fn both_checksums_are_right() {
        let model = plain();
        let frame = silent_packet(&model).unwrap();
        assert_eq!(frame.len(), model.len());
        assert!(is_right(&frame[2..480]));
        assert!(is_right(&frame[2..]));
    }

    #[test]
    fn a_silent_frame_is_silence() {
        use crate::{
            codecs::{Decoder, ac3::Ac3Decoder},
            media::{Packet, Trim},
            samples::AudioBuffer,
        };
        // Three streams of E-AC-3: 5.1, two more channels, another program. Then one block of stereo.
        let enhanced = |bytes: &[u8], len: usize| {
            let mut frame = bytes.to_vec();
            frame.resize(len, 0);
            frame
        };
        let whole = [
            enhanced(&[0x0b, 0x77, 0x00, 0xff, 0x3f, 16 << 3, 0, 0], 512),
            enhanced(&[0x0b, 0x77, 0x40, 0x7f, 0x34, 16 << 3, 0, 0], 256),
            enhanced(&[0x0b, 0x77, 0x08, 0x7f, 0x34, 16 << 3, 0, 0], 256),
        ]
        .concat();
        let short = enhanced(&[0x0b, 0x77, 0x00, 0x3f, 0x04, 16 << 3, 0, 0], 128);
        for (model, channels, samples) in [(whole, 6, 1536), (short, 2, 256), (plain(), 2, 1536)] {
            let packet = Packet {
                track: 0,
                offset: 0,
                time: None,
                duration: None,
                trim: Trim::default(),
                new_track: None,
                data: silent_packet(&model).unwrap().into(),
            };
            let mut out = AudioBuffer::default();
            Ac3Decoder::default().decode(&packet, &mut out).unwrap();
            assert_eq!((out.spec().channels.count(), out.len()), (channels, samples));
            let mut sound = Vec::<f32>::new();
            out.interleave(&mut sound);
            assert!(sound.iter().all(|&sample| sample == 0.0));
        }
    }
}
