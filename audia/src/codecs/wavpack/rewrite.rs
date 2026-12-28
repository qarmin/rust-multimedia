//! Changes blocks without touching their sound, and writes silent ones.

use alloc::{vec, vec::Vec};

use super::block::{Block, PartKind, Parts, checksum_of, flag};
use crate::low_bits::LowBitWriter;

const SIZE_AT: usize = 4;
const INDEX_HIGH_AT: usize = 10;
const TOTAL_HIGH_AT: usize = 11;
const TOTAL_AT: usize = 12;
const INDEX_AT: usize = 16;
const SAMPLES_AT: usize = 20;
const FLAGS_AT: usize = 24;
const CHECKSUM_AT: usize = 28;

/// What tells how the original file looked around the sound.
const PARTS_OF_ORIGINAL: [PartKind; 2] = [PartKind::OriginalFile, PartKind::Hash];

fn put<const N: usize>(block: &mut [u8], at: usize, bytes: [u8; N]) {
    if let Some(target) = block.get_mut(at..).and_then(|rest| rest.first_chunk_mut()) {
        *target = bytes;
    }
}

/// Calls `change` for every whole block and corrects its checksum.
pub(super) fn for_blocks(packet: &mut [u8], mut change: impl FnMut(&Block, &mut [u8])) {
    let mut rest = packet;
    while let Some(header) = Block::parse(rest) {
        let Some((block, behind)) = rest.split_at_mut_checked(header.bytes as usize) else {
            return;
        };
        change(&header, block);
        seal(&header, block);
        rest = behind;
    }
}

fn seal(header: &Block, block: &mut [u8]) {
    if !header.has(flag::HAS_CHECKSUM) {
        return;
    }
    let mut parts = Parts::new(block);
    loop {
        let start = parts.offset();
        match parts.next() {
            Some(Ok((PartKind::Checksum, body))) => {
                let len = body.len();
                let sum = checksum_of(block.get(..start).unwrap_or_default());
                let at = start + Parts::SHORT_HEADER_BYTES;
                match len {
                    4 => put(block, at, sum.to_le_bytes()),
                    2 => put(block, at, ((sum ^ sum >> 16) as u16).to_le_bytes()),
                    _ => {}
                }
                return;
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return,
        }
    }
}

/// Single bits, as a place and a mask, that explain a wrong checksum at the end of a block, which is where all programs put it.
pub(crate) fn wrong_bits(block: &[u8]) -> impl Iterator<Item = (usize, u8)> {
    const START: [u8; 2] = [PartKind::Checksum.to_byte(), 2];
    /// Takes back a multiplication by 3.
    const THIRD: u32 = 0xaaaa_aaab;
    let parts = block.split_last_chunk::<4>();
    let parts = parts.filter(|(covered, _)| covered.ends_with(&START));
    let sealed = parts.map(|(covered, stored)| {
        let covered = covered.strip_suffix(&START).unwrap_or_default();
        (covered, u32::from_le_bytes(*stored), checksum_of(covered))
    });
    let sealed = sealed.filter(|(_, stored, sum)| stored != sum);
    let in_checksum = sealed.and_then(|(covered, stored, sum)| {
        let bit = stored ^ sum;
        let place = covered.len() + START.len() + bit.trailing_zeros() as usize / 8;
        bit.is_power_of_two().then(|| (place, 1 << (bit.trailing_zeros() % 8)))
    });
    let in_words = sealed.into_iter().flat_map(|(covered, stored, sum)| {
        let mut difference = stored.wrapping_sub(sum);
        let words = covered.as_chunks::<2>().0.iter().enumerate().rev();
        words.filter_map(move |(index, &word)| {
            let here = difference;
            difference = difference.wrapping_mul(THIRD);
            // A bit that should be set makes the sum larger, one that should not makes it smaller.
            [(here, false), (here.wrapping_neg(), true)]
                .into_iter()
                .find_map(|(bit, is_set)| {
                    let mask = u16::try_from(bit).ok().filter(|mask| mask.is_power_of_two())?;
                    let is_possible = (u16::from_le_bytes(word) & mask != 0) == is_set;
                    let bit = mask.trailing_zeros();
                    is_possible.then(|| (2 * index + bit as usize / 8, 1 << (bit % 8)))
                })
        })
    });
    in_checksum.into_iter().chain(in_words)
}

/// Moves a packet to another place of the sound.
pub(crate) fn set_index(packet: &mut [u8], index: u64) {
    for_blocks(packet, |_, block| {
        put(block, INDEX_AT, (index as u32).to_le_bytes());
        put(block, INDEX_HIGH_AT, [(index >> 32) as u8]);
    });
}

/// Lets a block end earlier, with the checksum of the samples that are left. What follows them in it is never read.
pub(super) fn shorten(block: &mut [u8], samples: u32, checksum: u32) {
    put(block, SAMPLES_AT, samples.to_le_bytes());
    put(block, CHECKSUM_AT, checksum.to_le_bytes());
}

/// Makes a whole block of one whose end is missing. `None` when its sound did not begin yet, or when low bits of the samples may be missing.
pub(super) fn end_block(data: &[u8]) -> Option<Vec<u8>> {
    const LONG_HEADER_BYTES: usize = 4;
    let header = Block::parse(data)?;
    let mut parts = Parts::new(data);
    let mut has_sound = false;
    let (start, kind) = loop {
        let start = parts.offset();
        match parts.next() {
            Some(Ok((kind, _))) => has_sound |= kind == PartKind::Sound,
            Some(Err(_)) => break (start, data.get(start).map(|&name| PartKind::from_byte(name))),
            None => break (start, None),
        }
    };
    let mut new = if has_sound {
        let may_miss_bits = header.is_float() || header.has(flag::HAS_LOW_BITS);
        if may_miss_bits && kind != Some(PartKind::Checksum) {
            return None;
        }
        data.get(..start)?.to_vec()
    } else {
        let is_sound = kind == Some(PartKind::Sound) && !header.is_float() && !header.has(flag::HAS_LOW_BITS);
        let body = data.get(start + LONG_HEADER_BYTES..).filter(|_| is_sound)?;
        let words = body.len() / 2;
        let mut new = data.get(..start + LONG_HEADER_BYTES + 2 * words)?.to_vec();
        let [low, middle, high, _] = (words as u32).to_le_bytes();
        put(
            &mut new,
            start,
            [PartKind::Sound.to_byte() | Parts::IS_LONG, low, middle, high],
        );
        new
    };
    let size = (new.len() as u32).checked_sub(Block::UNCOUNTED_BYTES)?;
    put(&mut new, SIZE_AT, size.to_le_bytes());
    put(&mut new, FLAGS_AT, (header.flags & !flag::HAS_CHECKSUM).to_le_bytes());
    Some(new)
}

/// Tells the length of the whole sound, which players only read in the first packet.
pub(crate) fn set_total(packet: &mut [u8], total: u64) {
    /// The lower half never has all bits set, because that means that nobody knows.
    const LOW_VALUES: u64 = u32::MAX as u64;
    for_blocks(packet, |_, block| {
        put(block, TOTAL_AT, ((total % LOW_VALUES) as u32).to_le_bytes());
        put(block, TOTAL_HIGH_AT, [(total / LOW_VALUES) as u8]);
    });
}

/// Turns the headers of the original file and the MD5 of its sound into padding.
pub(crate) fn forget_original(packet: &mut [u8]) {
    for_blocks(packet, |_, block| {
        let mut places = Vec::new();
        let mut parts = Parts::new(block);
        loop {
            let start = parts.offset();
            match parts.next() {
                Some(Ok((kind, _))) if PARTS_OF_ORIGINAL.contains(&kind) => places.push(start),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            }
        }
        for place in places {
            if let Some(name) = block.get_mut(place) {
                *name = Parts::padding_like(*name);
            }
        }
    });
}

/// A packet for the same channels as a good one, with `samples` that are zero.
pub(crate) fn silent_packet(model: &[u8], samples: u32) -> Vec<u8> {
    let mut packet = Vec::new();
    for (header, block, _) in super::blocks(model).map_while(Result::ok) {
        let start = packet.len();
        packet.extend_from_slice(block.get(..Block::HEADER_BYTES).unwrap_or_default());
        write_silence(&header, block, samples, &mut packet);
        let bytes = (packet.len() - start) as u32 - Block::UNCOUNTED_BYTES;
        let count = samples * u32::from(header.coded_channels());
        // Every zero makes the sum of the samples three times as large.
        let checksum = u32::MAX.wrapping_mul(3_u32.wrapping_pow(count));
        let Some(new) = packet.get_mut(start..) else {
            break;
        };
        put(new, SIZE_AT, bytes.to_le_bytes());
        put(new, SAMPLES_AT, samples.to_le_bytes());
        put(new, FLAGS_AT, header.flags_of_silence().to_le_bytes());
        put(new, CHECKSUM_AT, checksum.to_le_bytes());
    }
    packet
}

fn write_silence(header: &Block, model: &[u8], samples: u32, out: &mut Vec<u8>) {
    /// Two predictors from the last sample. One would be enough, but some decoders want all parts, and an even number needs no padding.
    const TERMS: [u8; 2] = [6; 2];
    const LEVEL_BYTES: usize = 2 * 3;
    /// Any exponent will do.
    const FLOAT: [u8; 4] = [0, 0, 127, 127];
    for (kind, body) in Parts::new(model).map_while(Result::ok) {
        if matches!(kind, PartKind::Channels | PartKind::SampleRate) {
            Parts::write(kind, body, out);
        }
    }
    let channels = usize::from(header.coded_channels());
    Parts::write(PartKind::Terms, &TERMS, out);
    Parts::write(PartKind::Weights, &vec![0; TERMS.len() * channels], out);
    Parts::write(PartKind::History, &vec![0; 2 * TERMS.len() * channels], out);
    Parts::write(PartKind::Levels, &vec![0; LEVEL_BYTES * channels], out);
    if header.is_float() {
        Parts::write(PartKind::Float, &FLOAT, out);
    }
    let count = samples * u32::from(header.coded_channels());
    let bits = u32::BITS - count.leading_zeros();
    let mut sound = LowBitWriter::default();
    // How many zeros follow: the number of its bits in unary, then all but the highest one.
    sound.push(u32::MAX >> (u32::BITS - bits), bits);
    sound.push(0, 1);
    sound.push(count & !(1 << (bits - 1)), bits - 1);
    Parts::write(PartKind::Sound, &sound.into_words(), out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codecs::wavpack::{Room, verify};

    #[test]
    fn silence_is_a_healthy_packet() {
        let mut model = vec![0; Block::HEADER_BYTES];
        put(&mut model, 0, *b"wvpk");
        put(
            &mut model,
            SIZE_AT,
            (Block::HEADER_BYTES as u32 - Block::UNCOUNTED_BYTES).to_le_bytes(),
        );
        put(&mut model, 8, 0x410_u16.to_le_bytes());
        put(&mut model, SAMPLES_AT, 5_u32.to_le_bytes());
        for samples in [1, 2, 1000, 1 << 16] {
            let mut packet = silent_packet(&model, samples);
            set_index(&mut packet, 77 << 30);
            set_total(&mut packet, u64::from(u32::MAX) + 5);
            let header = Block::parse(&packet).unwrap();
            assert_eq!((header.bytes as usize, header.samples), (packet.len(), samples));
            assert_eq!((header.index, header.total), (77 << 30, Some(u64::from(u32::MAX) + 5)));
            verify(&header, &packet).unwrap();
            let mut room = Room::<2>::default();
            assert_eq!(room.decode(&header, &packet), Ok(0));
            assert_eq!(room.0, vec![[0; 2]; samples as usize]);
        }
    }
}
