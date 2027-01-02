//! Palettes of VP8L images.

use crate::prelude::*;

/// At most 256 colours and the way back from them, a hash table with open addressing.
pub(super) struct Palette {
    /// Sorted.
    pub(super) colours: Vec<u32>,
    /// Empty slots have no bit set above the colour.
    slots: Box<[(u64, u8); Self::SLOTS]>,
}

impl Palette {
    const MOST: usize = 256;
    const SLOTS: usize = 1024;

    /// The colours of an image that has few enough of them.
    pub(super) fn of(argb: &[u32]) -> Option<Self> {
        let mut palette = Self {
            colours: Vec::new(),
            slots: Box::new([(0, 0); Self::SLOTS]),
        };
        let mut last = None;
        for &colour in argb {
            if last == Some(colour) {
                continue;
            }
            last = Some(colour);
            let slot = palette.slot(colour);
            if palette.slots[slot].0 == 0 {
                if palette.colours.len() == Self::MOST {
                    return None;
                }
                palette.slots[slot].0 = Self::key(colour);
                palette.colours.push(colour);
            }
        }
        palette.colours.sort_unstable();
        for (index, &colour) in palette.colours.iter().enumerate() {
            let slot = palette.slot(colour);
            palette.slots[slot].1 = index as u8;
        }
        Some(palette)
    }

    fn key(colour: u32) -> u64 {
        u64::from(colour) | 1 << u32::BITS
    }

    /// Where the colour is or belongs.
    #[inline]
    fn slot(&self, colour: u32) -> usize {
        let mut slot = (colour.wrapping_mul(0x9E37_79B1) >> (u32::BITS - Self::SLOTS.ilog2())) as usize;
        while self.slots[slot].0 != 0 && self.slots[slot].0 != Self::key(colour) {
            slot = (slot + 1) % Self::SLOTS;
        }
        slot
    }

    #[inline]
    pub(super) fn index(&self, colour: u32) -> u32 {
        u32::from(self.slots[self.slot(colour)].1)
    }
}
