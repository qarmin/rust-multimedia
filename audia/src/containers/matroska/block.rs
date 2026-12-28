//! Blocks: packets of one track that lie together.

use alloc::vec::Vec;

use super::ebml::number;

/// How the sizes of several packets are written.
#[derive(Debug, Clone, Copy)]
enum Lacing {
    None,
    Xiph,
    Same,
    Ebml,
}

/// Longest header without the sizes of packets.
const MAX_FIXED_BYTES: usize = 12;
/// Enough for the header of any block: 256 sizes, of which the longest are written in many bytes.
pub(super) const MAX_HEADER_BYTES: usize = 1 << 14;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Block {
    pub(super) track: u64,
    /// Ticks since the start of the cluster.
    pub(super) time: i16,
    /// Bytes in front of the time.
    pub(super) time_place: usize,
    /// Bytes in front of the first packet.
    pub(super) header_bytes: u64,
    pub(super) packets: Vec<u64>,
}

impl Block {
    /// Reads the start of a block of `len` bytes, `None` when it makes no sense.
    pub(super) fn parse(start: &[u8], len: u64) -> Option<Self> {
        const FLAGS_BYTES: usize = 3;
        let (track, number_bytes) = number(start.get(..start.len().min(MAX_FIXED_BYTES))?)?;
        let [high, low, flags] = *start.get(number_bytes..)?.first_chunk::<FLAGS_BYTES>()?;
        let mut position = number_bytes + FLAGS_BYTES;
        let lacing = match flags >> 1 & 3 {
            0 => Lacing::None,
            1 => Lacing::Xiph,
            2 => Lacing::Same,
            _ => Lacing::Ebml,
        };
        let mut packets = Vec::new();
        if !matches!(lacing, Lacing::None) {
            // The last size is not written, it is what is left.
            let written = usize::from(*start.get(position)?);
            position += 1;
            let mut before = 0_i64;
            for index in 0..written {
                let size = match lacing {
                    Lacing::None => 0,
                    Lacing::Xiph => read_xiph(start, &mut position)?,
                    Lacing::Same => {
                        let sound = len.checked_sub(position as u64)?;
                        let count = written as u64 + 1;
                        sound.is_multiple_of(count).then_some(sound / count)?
                    }
                    Lacing::Ebml => {
                        let (value, bytes) = number(start.get(position..)?)?;
                        position += bytes;
                        // All but the first one are differences, moved so that they are positive.
                        let half = (1_i64 << (7 * bytes - 1)) - 1;
                        before = if index == 0 {
                            value.cast_signed()
                        } else {
                            before.checked_add(value.cast_signed() - half)?
                        };
                        u64::try_from(before).ok()?
                    }
                };
                packets.push(size);
            }
        }
        let header_bytes = position as u64;
        let written = packets
            .iter()
            .try_fold(header_bytes, |sum, &size| sum.checked_add(size))?;
        packets.push(len.checked_sub(written)?);
        Some(Self {
            track,
            time: i16::from_be_bytes([high, low]),
            time_place: number_bytes,
            header_bytes,
            packets,
        })
    }
}

/// A sum of bytes, of which the first below 255 is the last.
fn read_xiph(data: &[u8], position: &mut usize) -> Option<u64> {
    let mut sum = 0;
    loop {
        let byte = *data.get(*position)?;
        *position += 1;
        sum += u64::from(byte);
        if byte < u8::MAX {
            return Some(sum);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packets(data: &[u8], len: u64) -> Option<(u64, Vec<u64>)> {
        Block::parse(data, len).map(|block| (block.header_bytes, block.packets))
    }

    #[test]
    fn all_kinds_of_lacing() {
        let block = Block::parse(&[0x81, 0xff, 0xfe, 0x80], 104).unwrap();
        assert_eq!((block.track, block.time, block.packets), (1, -2, vec![100]));
        assert_eq!(
            packets(&[0x81, 0, 0, 2, 2, 255, 1, 7], 300),
            Some((8, vec![256, 7, 29]))
        );
        assert_eq!(packets(&[0x81, 0, 0, 4, 3], 45), Some((5, vec![10; 4])));
        assert_eq!(packets(&[0x81, 0, 0, 4, 3], 46), None);
        // 800, 500, 1000 as in RFC 9559.
        let sizes = [0x81, 0, 0, 6, 2, 0x43, 0x20, 0x5e, 0xd3];
        assert_eq!(packets(&sizes, 9 + 2300), Some((9, vec![800, 500, 1000])));
        assert_eq!(packets(&sizes, 1000), None);
        assert_eq!(packets(&[0x81, 0, 0, 2, 2, 255], 300), None);
        assert_eq!(packets(&[0x81, 0], 2), None);
    }
}
