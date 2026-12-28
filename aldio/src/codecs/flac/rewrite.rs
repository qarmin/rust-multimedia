//! Frames made from other frames, without coding any sound again.

use alloc::vec::Vec;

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
/// Bit of the second byte that tells that numbers count samples.
const COUNTS_SAMPLES: u8 = 1;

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
    copy_with_number(frame, header, header.counts_samples, number, out);
}

/// Like [`renumber`] with the number of the first sample, whatever the frame counted before.
#[cfg(any(test, feature = "cut"))]
pub(crate) fn number_by_samples(frame: &[u8], header: &FrameHeader, number: u64, out: &mut Vec<u8>) {
    copy_with_number(frame, header, true, number, out);
}

fn copy_with_number(frame: &[u8], header: &FrameHeader, counts_samples: bool, number: u64, out: &mut Vec<u8>) {
    let old_number = frame
        .get(NUMBER_OFFSET)
        .map_or(0, |first| first.leading_ones().max(1) as usize);
    let (old_header, body) = frame.split_at_checked(header.bytes).unwrap_or((frame, &[]));
    let start = out.len();
    out.extend(old_header.get(..NUMBER_OFFSET).unwrap_or_default());
    if let Some(second) = out.get_mut(start + 1).filter(|_| counts_samples) {
        *second |= COUNTS_SAMPLES;
    }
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
    let start = out.len();
    if !plain_header(like, header, number, len, out) {
        return;
    }
    // For each channel a header of zeros, which stands for one constant sample, and the sample.
    let subframe_bits = u8::BITS as usize + usize::from(bits);
    let body = (usize::from(header.mode.channels()) * subframe_bits).div_ceil(u8::BITS as usize);
    out.resize(out.len() + body, 0);
    out.extend(Crc16::of(out.get(start..).unwrap_or_default()).to_bytes());
}

/// Appends a frame that holds a part of the samples of another one as they are, with its rate, bits and number. `channels` are all samples of that frame. `false` when there is nothing to write.
#[cfg(any(test, all(feature = "cut", feature = "flac")))]
pub(crate) fn verbatim(
    like: &[u8],
    header: &FrameHeader,
    bits: u8,
    channels: &[&[i32]],
    part: core::ops::Range<usize>,
    out: &mut Vec<u8>,
) -> bool {
    /// Samples without any prediction, and no bits that are always zero.
    const VERBATIM: u64 = 1 << 1;
    let start = out.len();
    let len = u16::try_from(part.len()).unwrap_or(0);
    if len == 0 || !plain_header(like, header, header.number, len, out) {
        return false;
    }
    let mask = u64::MAX >> (u64::BITS - u32::from(bits).clamp(1, i32::BITS));
    // Less than a byte is left between two values, so they always fit.
    let (mut waiting, mut count) = (0_u64, 0);
    let mut push = |value: u64, bits: u32| {
        waiting = waiting << bits | value;
        count += bits;
        while count >= u8::BITS {
            count -= u8::BITS;
            out.push((waiting >> count) as u8);
        }
        waiting &= (1 << count) - 1;
    };
    for channel in channels {
        push(VERBATIM, u8::BITS);
        for &sample in channel.get(part.clone()).unwrap_or_default() {
            push(i64::from(sample).cast_unsigned() & mask, bits.into());
        }
    }
    // Fills up the last byte.
    push(0, u8::BITS - 1);
    out.extend(Crc16::of(out.get(start..).unwrap_or_default()).to_bytes());
    true
}

/// The header of a frame whose channels are coded one by one, with the rate and bits of another one.
fn plain_header(like: &[u8], header: &FrameHeader, number: u64, len: u16, out: &mut Vec<u8>) -> bool {
    let &[sync0, sync1, sizes, layout, ..] = like else {
        return false;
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
    true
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
    fn verbatim_frames_hold_the_samples() {
        // 44.1 kHz given in two bytes, left and right, 20 bits
        let mut like = vec![0xff, 0xf8, 0x1d, 0x1a, 5, 0xac, 0x44];
        like.push(crc8(&like));
        let header = FrameHeader::parse(&like).unwrap();
        let left: Vec<_> = (0..100).map(|index| index * 5000 - 250_000).collect();
        let right: Vec<_> = left.iter().map(|sample| -sample - 1).collect();
        for part in [0..100, 7..40, 99..100] {
            let mut frame = Vec::new();
            assert!(verbatim(&like, &header, 20, &[&left, &right], part.clone(), &mut frame));
            let mut by_samples = Vec::new();
            number_by_samples(&frame, &FrameHeader::parse(&frame).unwrap(), 70_000, &mut by_samples);
            let new = FrameHeader::parse(&by_samples).unwrap();
            assert!(new.counts_samples && new.number == 70_000);
            for frame in [frame, by_samples] {
                let mut samples = AudioBuffer::default();
                let decoded = FrameDecoder::default().decode(&frame, None, None, &mut samples);
                assert_eq!(decoded, Ok(frame.len()));
                let mut bytes = Vec::new();
                samples.write_bytes(&mut bytes);
                let expected = part.clone().flat_map(|index| [left[index], right[index]]);
                let expected: Vec<_> = expected
                    .flat_map(|sample| sample.to_le_bytes().into_iter().take(3))
                    .collect();
                assert_eq!(bytes, expected);
            }
        }
        assert!(!verbatim(&like, &header, 20, &[&left, &right], 3..3, &mut Vec::new()));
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
