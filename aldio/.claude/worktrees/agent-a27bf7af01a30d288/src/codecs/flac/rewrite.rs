//! Frames made from other frames, without coding any sound again.

use super::{FrameHeader, StreamInfo};
use crate::crc::{Crc16, crc8};

const NUMBER_OFFSET: usize = 4;
const CHECKSUM_BYTES: usize = 2;
const CONTINUATION_BITS: usize = 6;
const MAX_CONTINUATIONS: usize = 6;
/// Code of a block size that follows the number in two bytes, less one.
const BLOCK_SIZE_IN_HEADER: u8 = 0x70;
const RATE_CODE: u8 = 0x0f;
const BITS_CODE: u8 = 0x0e;

/// Numbers are written in at most this many bits.
pub(crate) const MAX_NUMBER: u64 = (1 << (CONTINUATION_BITS * MAX_CONTINUATIONS)) - 1;

/// The description of a stream without what only fits the whole of its old sound.
pub(crate) fn without_totals(config: &[u8]) -> Option<Vec<u8>> {
    let info = StreamInfo {
        samples: None,
        md5: None,
        ..StreamInfo::parse(config, 0).ok()?
    };
    Some(info.to_bytes().to_vec())
}

/// Appends the frame with another number. A checksum that was right stays right, and one that was wrong stays wrong, so that damage is not hidden.
pub(crate) fn renumber(frame: &[u8], header: &FrameHeader, number: u64, out: &mut Vec<u8>) {
    if header.number == number {
        out.extend(frame);
        return;
    }
    let old_number = frame
        .get(NUMBER_OFFSET)
        .map_or(0, |first| first.leading_ones().max(1) as usize);
    let (old_header, body) = frame.split_at_checked(header.bytes).unwrap_or((frame, &[]));
    let start = out.len();
    out.extend(old_header.get(..NUMBER_OFFSET).unwrap_or_default());
    write_number(number, out);
    let sizes = NUMBER_OFFSET + old_number..header.bytes - 1;
    out.extend(old_header.get(sizes).unwrap_or_default());
    finish_header(start, out);
    let (samples, checksum) = body
        .split_last_chunk::<CHECKSUM_BYTES>()
        .unwrap_or((body, &[0; CHECKSUM_BYTES]));
    out.extend(samples);
    if body.len() < CHECKSUM_BYTES {
        return;
    }
    let new = Crc16::of(out.get(start..).unwrap_or_default()).to_bytes();
    let old = Crc16::of(frame.get(..frame.len() - CHECKSUM_BYTES).unwrap_or_default()).to_bytes();
    out.extend((0..CHECKSUM_BYTES).filter_map(|index| Some(new.get(index)? ^ old.get(index)? ^ checksum.get(index)?)));
}

/// Appends a frame of silence with the rate, channels and bits of a frame that starts with `like`.
pub(crate) fn silence(like: &[u8], header: &FrameHeader, bits: u8, number: u64, len: u16, out: &mut Vec<u8>) {
    let &[sync0, sync1, sizes, layout, ..] = like else {
        return;
    };
    let channels = header.mode.channels();
    let start = out.len();
    let rate = sizes & RATE_CODE;
    out.extend([
        sync0,
        sync1,
        BLOCK_SIZE_IN_HEADER | rate,
        (channels - 1) << 4 | layout & BITS_CODE,
    ]);
    write_number(number, out);
    out.extend((len - 1).to_be_bytes());
    let rate_bytes = match rate {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let end = header.bytes - 1;
    out.extend(like.get(end - rate_bytes..end).unwrap_or_default());
    finish_header(start, out);
    // For each channel a header of zeros, which stands for one constant sample, and the sample.
    let subframe_bits = u8::BITS as usize + usize::from(bits);
    let body = (usize::from(channels) * subframe_bits).div_ceil(u8::BITS as usize);
    out.resize(out.len() + body, 0);
    out.extend(Crc16::of(out.get(start..).unwrap_or_default()).to_bytes());
}

fn finish_header(start: usize, out: &mut Vec<u8>) {
    out.push(crc8(out.get(start..).unwrap_or_default()));
}

/// The code that `read_number` reads.
fn write_number(number: u64, out: &mut Vec<u8>) {
    if number < 0x80 {
        out.push(number as u8);
        return;
    }
    let bits_with = |continuations: usize| continuations * CONTINUATION_BITS + MAX_CONTINUATIONS - continuations;
    let continuations = (1..MAX_CONTINUATIONS)
        .find(|&count| number >> bits_with(count) == 0)
        .unwrap_or(MAX_CONTINUATIONS);
    let marker = u8::MAX << (7 - continuations);
    out.push(marker | (number >> (continuations * CONTINUATION_BITS)) as u8);
    for index in (0..continuations).rev() {
        out.push(0x80 | (number >> (index * CONTINUATION_BITS)) as u8 & 0x3f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codecs::flac::{FrameDecoder, header::read_number},
        samples::AudioBuffer,
    };

    #[test]
    fn numbers_survive_a_round_trip() {
        for bits in 0..36 {
            for number in [1 << bits, (1_u64 << bits) - 1, (2 << bits) - 1] {
                let mut data = Vec::new();
                write_number(number, &mut data);
                assert_eq!(read_number(&mut data.as_slice()), Some(number));
            }
        }
        let mut data = Vec::new();
        write_number(MAX_NUMBER, &mut data);
        assert_eq!(data, [0xfe, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf]);
    }

    #[test]
    fn silence_is_silent_and_can_be_renumbered() {
        // 44.1 kHz given in two bytes, middle and side, 20 bits
        let mut like = vec![0xff, 0xf9, 0x1d, 0xaa, 0xc4, 0x80, 0xac, 0x44];
        like.push(crc8(&like));
        let header = FrameHeader::parse(&like).unwrap();
        let mut frame = Vec::new();
        silence(&like, &header, 20, 70_000, 5000, &mut frame);
        let mut samples = AudioBuffer::default();
        let decoded = FrameDecoder::default().decode(&frame, None, None, &mut samples);
        assert_eq!(decoded, Ok(frame.len()));
        assert_eq!((samples.len(), samples.spec().sample_rate), (5000, 44_100));
        let mut bytes = Vec::new();
        samples.write_bytes(&mut bytes);
        assert_eq!(bytes, vec![0; 5000 * 2 * 3]);

        let old = FrameHeader::parse(&frame).unwrap();
        let mut renumbered = Vec::new();
        renumber(&frame, &old, 3, &mut renumbered);
        assert_eq!(FrameHeader::parse(&renumbered).unwrap().number, 3);
        assert!(Crc16::of(&renumbered).is_zero());
        frame[20] ^= 1;
        renumbered.clear();
        renumber(&frame, &old, 3, &mut renumbered);
        assert!(!Crc16::of(&renumbered).is_zero());
    }
}
