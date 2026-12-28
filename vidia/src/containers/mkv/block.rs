//! Blocks: header and lacing, RFC 9559 section 10.

use super::element::{read_signed, read_size};

const FLAG_KEY: u8 = 0x80;
const LACING_SHIFT: u8 = 1;
const LACING_MASK: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Block {
    pub(super) track: u64,
    /// Relative to the cluster.
    pub(super) time: i16,
    pub(super) key: bool,
    /// Ranges inside the block.
    pub(super) frames: Vec<(usize, usize)>,
}

impl Block {
    /// `None` when the block contradicts itself.
    pub(super) fn parse(data: &[u8]) -> Option<Self> {
        let (track, mut position) = read_size(data)?;
        let header = data.get(position..)?.first_chunk::<3>()?;
        let [time_high, time_low, flags] = *header;
        position += header.len();
        let sizes = match flags >> LACING_SHIFT & LACING_MASK {
            0 => Vec::new(),
            lacing => {
                let extra = usize::from(*data.get(position)?);
                position += 1;
                let rest = data.get(position..)?;
                let (sizes, used) = match lacing {
                    1 => xiph_sizes(rest, extra)?,
                    3 => ebml_sizes(rest, extra)?,
                    _ => {
                        let count = extra + 1;
                        if !rest.len().is_multiple_of(count) {
                            return None;
                        }
                        (vec![rest.len() / count; extra], 0)
                    }
                };
                position += used;
                sizes
            }
        };
        let mut frames = Vec::with_capacity(sizes.len() + 1);
        for size in sizes {
            let end = position.checked_add(size).filter(|&end| end <= data.len())?;
            frames.push((position, end));
            position = end;
        }
        frames.push((position, data.len()));
        Some(Self {
            track,
            time: i16::from_be_bytes([time_high, time_low]),
            key: flags & FLAG_KEY != 0,
            frames,
        })
    }
}

/// Sizes of all frames but the last, and the bytes they take.
fn xiph_sizes(data: &[u8], count: usize) -> Option<(Vec<usize>, usize)> {
    let mut position = 0;
    let mut sizes = Vec::with_capacity(count);
    for _ in 0..count {
        let mut size = 0;
        loop {
            let byte = *data.get(position)?;
            position += 1;
            size += usize::from(byte);
            if byte != u8::MAX {
                break;
            }
        }
        sizes.push(size);
    }
    Some((sizes, position))
}

fn ebml_sizes(data: &[u8], count: usize) -> Option<(Vec<usize>, usize)> {
    let mut sizes = Vec::with_capacity(count);
    let mut position = 0;
    let mut size = 0_i64;
    for index in 0..count {
        let rest = data.get(position..)?;
        let used = if index == 0 {
            let (first, used) = read_size(rest)?;
            size = i64::try_from(first).ok()?;
            used
        } else {
            let (difference, used) = read_signed(rest)?;
            size = size.checked_add(difference)?;
            used
        };
        position += used;
        sizes.push(usize::try_from(size).ok()?);
    }
    Some((sizes, position))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlaced_block_is_one_frame() {
        let block = Block::parse(&[0x81, 0xFF, 0xFE, 0x80, 1, 2, 3]).unwrap();
        assert_eq!((block.track, block.time, block.key), (1, -2, true));
        assert_eq!(block.frames, [(4, 7)]);
    }

    #[test]
    fn every_lacing_splits_the_frames() {
        let xiph = Block::parse(&[0x81, 0, 0, 0x02, 2, 1, 2, 9, 8, 8, 7]).unwrap();
        assert_eq!(xiph.frames, [(7, 8), (8, 10), (10, 11)]);
        let fixed = Block::parse(&[0x81, 0, 0, 0x04, 1, 9, 8, 7, 6]).unwrap();
        assert_eq!(fixed.frames, [(5, 7), (7, 9)]);
        let ebml = Block::parse(&[0x81, 0, 0, 0x06, 2, 0x81, 0xC0, 9, 8, 8, 7]).unwrap();
        assert_eq!(ebml.frames, [(7, 8), (8, 10), (10, 11)]);
        assert!(Block::parse(&[0x81, 0, 0, 0x04, 1, 9, 8, 7]).is_none());
        assert!(Block::parse(&[0x81, 0, 0, 0x02, 1, 200, 7]).is_none());
    }
}
