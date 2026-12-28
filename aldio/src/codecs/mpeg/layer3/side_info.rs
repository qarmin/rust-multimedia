//! What a frame says about its granules in front of the coded spectrum.

use super::{
    Fault,
    bands::{Blocks, LINES, Layout, layout},
};
use crate::{
    bits::BitReader,
    codecs::mpeg::header::{FrameHeader, Version},
};

/// Scalefactor bands in the first two regions of a granule with a window of its own.
const REGION_BANDS: usize = 8;
const REGION_BANDS_OF_SHORT_BLOCKS: usize = 9;
/// From this value on, the second channel of MPEG 2 has the scalefactors in which high frequencies are raised.
const FIRST_RAISED_COMPRESSION: u16 = 500;

/// Shape of the window of long blocks; short blocks have one of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Window {
    #[default]
    Normal,
    /// In front of short blocks.
    Start,
    Short,
    /// Behind short blocks.
    Stop,
}

/// One channel of one granule.
#[derive(Debug, Clone, Copy)]
pub(super) struct Granule {
    /// Bits of scalefactors and spectrum.
    pub(super) bits: usize,
    /// Pairs of values in front of the part whose values are at most 1.
    pub(super) pairs: usize,
    pub(super) global_gain: u8,
    pub(super) scalefactor_compression: u16,
    pub(super) window: Window,
    /// The two lowest bands have the normal window, whatever the others have.
    pub(super) is_mixed: bool,
    pub(super) blocks: Blocks,
    pub(super) layout: &'static Layout,
    pub(super) tables: [u8; 3],
    /// How many bands the first two regions have, the third one takes the rest.
    pub(super) region_bands: [usize; 2],
    /// Steps of 12 dB by which the short windows are lowered.
    pub(super) window_gains: [u8; 3],
    pub(super) is_raised: bool,
    /// Scalefactors count in steps of 6 dB instead of 3 dB.
    pub(super) has_large_steps: bool,
    pub(super) second_quads: bool,
    /// Which of the four groups of scalefactors are those of the first granule, the first group on top.
    pub(super) reused: u8,
}

#[derive(Debug)]
pub(super) struct SideInfo {
    /// How many bytes in front of this frame its sound begins, without headers and side information.
    pub(super) back: usize,
    /// First by granule, then by channel. MPEG 2 has only one granule.
    pub(super) granules: [[Option<Granule>; 2]; 2],
}

impl SideInfo {
    pub(super) fn parse(header: FrameHeader, data: &[u8]) -> Result<Self, Fault> {
        let mut reader = BitReader::new(data);
        let channels = header.channel_count();
        let is_first_version = header.version == Version::Mpeg1;
        let mut reused = [0; 2];
        let back;
        if is_first_version {
            back = reader.bits(9) as usize;
            reader.bits(if channels == 1 { 5 } else { 3 });
            for reused in reused.iter_mut().take(channels) {
                *reused = reader.bits(4) as u8;
            }
        } else {
            back = reader.bits(8) as usize;
            reader.bits(channels as u32);
        }
        let mut granules = [[None; 2]; 2];
        let count = if is_first_version { 2 } else { 1 };
        for (index, granule) in granules.iter_mut().take(count).enumerate() {
            for (part, reused) in granule.iter_mut().zip(reused).take(channels) {
                let reused = if index == 0 { 0 } else { reused };
                *part = Some(Granule::parse(header, &mut reader, reused)?);
            }
        }
        Ok(Self { back, granules })
    }
}

impl Granule {
    fn parse(header: FrameHeader, reader: &mut BitReader<'_>, reused: u8) -> Result<Self, Fault> {
        let is_first_version = header.version == Version::Mpeg1;
        let bits = reader.bits(12) as usize;
        let pairs = reader.bits(9) as usize;
        if pairs > LINES / 2 {
            return Err("a granule has more values than its spectrum");
        }
        let global_gain = reader.bits(8) as u8;
        let scalefactor_compression = reader.bits(if is_first_version { 4 } else { 9 }) as u16;
        let mut window = Window::Normal;
        let mut is_mixed = false;
        let mut blocks = Blocks::Long;
        let mut tables = [0; 3];
        let mut window_gains = [0; 3];
        let region_bands = if reader.bit() {
            window = match reader.bits(2) {
                1 => Window::Start,
                2 => Window::Short,
                3 => Window::Stop,
                _ => return Err("a granule has a kind of block that does not exist"),
            };
            is_mixed = reader.bit();
            blocks = match (window, is_mixed) {
                (Window::Short, true) => Blocks::Mixed,
                (Window::Short, false) => Blocks::Short,
                _ => Blocks::Long,
            };
            for table in tables.iter_mut().take(2) {
                *table = reader.bits(5) as u8;
            }
            window_gains = core::array::from_fn(|_| reader.bits(3) as u8);
            let first = match blocks {
                Blocks::Short => REGION_BANDS_OF_SHORT_BLOCKS,
                Blocks::Long | Blocks::Mixed => REGION_BANDS,
            };
            [first, usize::MAX]
        } else {
            tables = core::array::from_fn(|_| reader.bits(5) as u8);
            [reader.bits(4) as usize + 1, reader.bits(3) as usize + 1]
        };
        let is_raised = if is_first_version {
            reader.bit()
        } else {
            scalefactor_compression >= FIRST_RAISED_COMPRESSION
        };
        Ok(Self {
            bits,
            pairs,
            global_gain,
            scalefactor_compression,
            window,
            is_mixed,
            blocks,
            layout: layout(header, blocks),
            tables,
            region_bands,
            window_gains,
            is_raised,
            has_large_steps: reader.bit(),
            second_quads: reader.bit(),
            // Short blocks share nothing with the granule in front of them.
            reused: if blocks == Blocks::Long { reused } else { 0 },
        })
    }
}
