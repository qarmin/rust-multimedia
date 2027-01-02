//! Silent packets.

use alloc::vec::Vec;

#[cfg(feature = "ogg")]
use super::{LowBitReader, headers::Setup};
use super::{Modes, codebook::bits_for};

impl Modes {
    /// Only tells short blocks from long ones.
    #[cfg(feature = "ogg")]
    pub(crate) fn of_tables(setup: &[u8], channels: u8) -> Option<Self> {
        let setup = Setup::parse(setup, channels.into()).ok()?;
        Some(Self {
            blocks: [0, 1],
            modes: setup.modes,
        })
    }

    #[cfg(feature = "ogg")]
    pub(crate) fn have_long(&self) -> bool {
        self.modes.iter().any(|mode| mode.is_long)
    }

    #[cfg(feature = "ogg")]
    pub(crate) fn is_long(&self, packet: &[u8]) -> Option<bool> {
        let start = self.start(&mut LowBitReader::new(packet)).ok()?;
        Some(start.is_long)
    }

    #[cfg(feature = "ogg")]
    pub(crate) const fn shortest_block(&self) -> u16 {
        self.blocks[0]
    }

    /// A packet whose floors are all unused. `neighbours` are the blocks before and behind it. `None` when the stream has no mode with such a block.
    pub(crate) fn silence(&self, block: u16, neighbours: [u16; 2], channels: u16) -> Option<Vec<u8>> {
        let is_long = |block: u16| block == self.blocks[1];
        let is_fitting = |is_long_mode: bool| block == if is_long_mode { self.blocks[1] } else { self.blocks[0] };
        let mode = self.modes.iter().position(|mode| is_fitting(mode.is_long))?;
        // The first bit is 0 for sound.
        let mut bits = (mode as u32) << 1;
        let mut count = 1 + bits_for(self.modes.len() as u32 - 1);
        if self.modes.get(mode)?.is_long {
            for block in neighbours {
                bits |= u32::from(is_long(block)) << count;
                count += 1;
            }
        }
        let bytes = (count as usize + usize::from(channels)).div_ceil(8);
        let mut packet = bits.to_le_bytes().to_vec();
        packet.resize(bytes, 0);
        Some(packet)
    }

    /// Silent packets that take `missing` samples between the block `last` and the packet `next`. What the block in front of `next` was is not known, so the one that fits best is taken.
    #[cfg(feature = "matroska")]
    pub(crate) fn fill(&self, last: Option<u16>, missing: i64, next: &[u8], channels: u16) -> Option<Vec<Vec<u8>>> {
        /// More than an hour of the shortest blocks that encoders use.
        const MAX_PACKETS: i64 = 1 << 20;
        let next = self.block(next)?;
        let [short, long] = self.blocks;
        let half = |block: u16| i64::from(block) / 2;
        let first = last.unwrap_or(long);
        let mut best = (missing.abs(), 0, 0, None);
        for end in [long, short] {
            // Every block gives half of its samples, but the first and the last one a quarter.
            let rest = missing - half(first) / 2 - half(end) / 2;
            let long_count = rest.max(0) / half(long);
            let left = rest - long_count * half(long);
            let short_count = (left.max(0) + half(short) / 2) / half(short);
            let error = (left - short_count * half(short)).abs();
            if error < best.0 {
                best = (error, long_count, short_count, Some(end));
            }
        }
        let (_, long_count, short_count, end) = best;
        if long_count + short_count > MAX_PACKETS {
            return None;
        }
        let mut blocks = Vec::new();
        blocks.extend(last.is_none().then_some(first));
        blocks.extend(core::iter::repeat_n(long, long_count as usize));
        blocks.extend(core::iter::repeat_n(short, short_count as usize));
        blocks.extend(end);
        let mut before = first;
        let behind = blocks.iter().copied().skip(1).chain([next]);
        let packets = blocks.iter().zip(behind).map(|(&block, behind)| {
            let packet = self.silence(block, [before, behind], channels);
            before = block;
            packet
        });
        packets.collect()
    }
}
