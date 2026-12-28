//! Packets as Matroska holds them: without everything in the headers of the blocks that the container tells already.
//!
//! The number of samples is written once, then flags and checksum of every block, and the length of its body when there are several.

use alloc::vec::Vec;

use super::block::{Block, MAGIC, PartKind, Parts, flag};

const FLAGS_AT: usize = 24;
const SAMPLES_AT: usize = 20;
/// Lengths and positions that nothing tells.
const UNKNOWN_TOTAL: u32 = u32::MAX;

/// The version that the description of the track tells, `None` when it is not known.
pub(crate) fn version(config: &[u8]) -> Option<u16> {
    let version = u16::from_le_bytes(*config.first_chunk()?);
    Block::VERSIONS.contains(&version).then_some(version)
}

/// Samples of a packet, with or without its headers.
pub(crate) fn samples(start: &[u8]) -> Option<u32> {
    let at = if start.starts_with(&MAGIC) { SAMPLES_AT } else { 0 };
    let samples = u32::from_le_bytes(*start.get(at..)?.first_chunk()?);
    (samples <= Block::MAX_SAMPLES).then_some(samples)
}

fn number(rest: &mut &[u8]) -> Option<u32> {
    let (bytes, left) = rest.split_first_chunk()?;
    *rest = left;
    Some(u32::from_le_bytes(*bytes))
}

const fn is_alone(flags: u32) -> bool {
    flags & flag::FIRST != 0 && flags & flag::LAST != 0
}

/// Writes whole blocks again, `None` when the packet is damaged.
pub(crate) fn unpack(data: &[u8], version: u16) -> Option<Vec<u8>> {
    let mut rest = data;
    let samples = number(&mut rest)?;
    let mut packet = Vec::with_capacity(data.len() + Block::HEADER_BYTES);
    while !rest.is_empty() {
        let (flags, checksum) = (number(&mut rest)?, number(&mut rest)?);
        let len = if is_alone(flags) {
            rest.len()
        } else {
            number(&mut rest)? as usize
        };
        let (body, left) = rest.split_at_checked(len)?;
        rest = left;
        let start = packet.len();
        packet.extend_from_slice(&MAGIC);
        let bytes = (Block::HEADER_BYTES as u32 - Block::UNCOUNTED_BYTES).checked_add(body.len().try_into().ok()?)?;
        packet.extend(bytes.to_le_bytes());
        packet.extend(version.to_le_bytes());
        packet.extend([0; 2]);
        for value in [UNKNOWN_TOTAL, 0, samples, flags & !flag::HAS_CHECKSUM, checksum] {
            packet.extend(value.to_le_bytes());
        }
        packet.extend_from_slice(body);
        let block = packet.get_mut(start..)?;
        Block::parse(block)?;
        forget_checksum(block);
    }
    Some(packet)
}

/// The checksum of a whole block is one of its old header too, so it is turned into padding. That of the samples stays.
fn forget_checksum(block: &mut [u8]) {
    let mut place = None;
    let mut parts = Parts::new(block);
    loop {
        let before = parts.offset();
        match parts.next() {
            Some(Ok((PartKind::Checksum, _))) => place = Some(before),
            Some(Ok(_)) => {}
            Some(Err(_)) | None => break,
        }
    }
    if let Some(name) = place.and_then(|place| block.get_mut(place)) {
        *name = Parts::padding_like(*name);
    }
}

/// Takes the headers off whole blocks.
#[cfg(feature = "repair")]
pub(crate) fn pack(packet: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(packet.len());
    for block in super::blocks(packet) {
        let (block, data, _) = block.ok()?;
        if out.is_empty() {
            out.extend(block.samples.to_le_bytes());
        }
        let (header, body) = data.split_at_checked(Block::HEADER_BYTES)?;
        out.extend_from_slice(header.get(FLAGS_AT..)?);
        if !(block.has(flag::FIRST) && block.has(flag::LAST)) {
            out.extend((body.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(body);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: u16 = 0x410;

    fn stripped(samples: u32, blocks: &[(u32, &[u8])]) -> Vec<u8> {
        let mut data = samples.to_le_bytes().to_vec();
        for (flags, body) in blocks {
            data.extend(flags.to_le_bytes());
            data.extend([1, 2, 3, 4]);
            if !is_alone(*flags) {
                data.extend((body.len() as u32).to_le_bytes());
            }
            data.extend_from_slice(body);
        }
        data
    }

    #[test]
    fn headers_come_back_and_go_again() {
        let one = stripped(100, &[(flag::FIRST | flag::LAST, &[0x0a, 1, 5, 6])]);
        let two = stripped(
            100,
            &[(flag::FIRST, &[0x0a, 1, 5, 6]), (flag::LAST, &[0x0a, 2, 7, 8, 9, 9])],
        );
        for (data, count) in [(one, 1), (two, 2)] {
            let packet = unpack(&data, VERSION).unwrap();
            assert_eq!(
                packet.len(),
                super::super::blocks(&packet)
                    .map(|block| block.unwrap().1.len())
                    .sum::<usize>()
            );
            assert_eq!(super::super::blocks(&packet).count(), count);
            assert_eq!((samples(&data), samples(&packet)), (Some(100), Some(100)));
            #[cfg(feature = "repair")]
            assert_eq!(pack(&packet).unwrap(), data);
        }
    }

    #[test]
    fn the_checksum_of_the_old_header_is_forgotten() {
        let flags = flag::FIRST | flag::LAST | flag::HAS_CHECKSUM;
        let body = [0x0a, 1, 5, 6, 0x2f, 2, 1, 1, 1, 1];
        let packet = unpack(&stripped(10, &[(flags, &body)]), VERSION).unwrap();
        let block = Block::parse(&packet).unwrap();
        super::super::verify(&block, &packet).unwrap();
    }

    #[test]
    fn damaged_packets_are_none() {
        let data = stripped(100, &[(flag::FIRST, &[0x0a, 1, 5, 6])]);
        for len in [0, 3, 6, 12, data.len() - 1] {
            assert!(unpack(&data[..len], VERSION).is_none(), "{len}");
        }
        assert!(unpack(&stripped(u32::MAX, &[(flag::FIRST, &[])]), VERSION).is_none());
        assert_eq!(version(&[0x10, 4]), Some(VERSION));
        assert_eq!((version(&[1]), version(&[1, 1])), (None, None));
    }
}
